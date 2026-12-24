//! Draws decoded NV12 pictures with wgpu into any texture: the window's
//! surface, or a texture in memory in the tests. The shader is the one of
//! the Windows renderer (`windows/present.rs`, D26) in WGSL.

use std::future::Future;
use std::num::NonZeroU64;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, RawDisplayHandle, RawWindowHandle,
};
use wsf_core::protocol::ScreenInfo;
use wsf_core::video::{Presented, Presenter, STILL_PRESENT};
use wsf_core::{Error, Result};

use super::{session, wayland, x11_window};
use crate::linux_state::SessionKind;
use crate::picture::{Area, Color, fit, to_rgb};

/// A decoded picture in host memory: the luma plane, then the chroma plane
/// with Cb and Cr in turn, each row as wide as the picture.
#[derive(Debug, Clone)]
pub struct Picture {
    pub nv12: Arc<Vec<u8>>,
    pub width: u32,
    pub height: u32,
    /// The part to show.
    pub crop: Area,
    pub color: Color,
}

/// Host buffers a decoder keeps for reuse: the one shown, the one being
/// filled.
const BUFFERS: usize = 2;

/// A buffer of `buffers` that nothing else holds: the presenter keeps the one
/// shown.
pub fn free_buffer(buffers: &mut Vec<Arc<Vec<u8>>>) -> &mut Arc<Vec<u8>> {
    let free = buffers.iter_mut().position(|b| Arc::get_mut(b).is_some());
    let index = match free {
        Some(index) => index,
        None if buffers.len() < BUFFERS => {
            buffers.push(Arc::default());
            buffers.len() - 1
        }
        None => {
            buffers[0] = Arc::default();
            0
        }
    };
    &mut buffers[index]
}

/// Positions are in pixels of the source, with pixel centres at halves.
/// Chroma samples sit on the left luma column and between two rows, as in
/// MPEG-2.
const SHADER: &str = "
struct Constants {
    to_rgb: array<vec4<f32>, 3>,
    scale: vec2<f32>,
    offset: vec2<f32>,
    first: vec2<f32>,
    last: vec2<f32>,
};

@group(0) @binding(0) var<uniform> constants: Constants;
@group(0) @binding(1) var luma: texture_2d<f32>;
@group(0) @binding(2) var chroma: texture_2d<f32>;
@group(0) @binding(3) var luma_sampler: sampler;
@group(0) @binding(4) var chroma_sampler: sampler;

// One triangle that covers the viewport.
@vertex
fn corner(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let at = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(at * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn pixel(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(luma));
    let position = at.xy * constants.scale + constants.offset;
    let y_at = clamp(position, constants.first, constants.last);
    let uv_at = clamp(
        position / 2.0 + vec2<f32>(0.25, 0.0),
        constants.first / 2.0 + 0.25,
        constants.last / 2.0 - 0.25);
    let yuv = vec4<f32>(
        textureSampleLevel(luma, luma_sampler, y_at / size, 0.0).r,
        textureSampleLevel(chroma, chroma_sampler, uv_at / (size / 2.0), 0.0).rg,
        1.0);
    return vec4<f32>(
        dot(constants.to_rgb[0], yuv),
        dot(constants.to_rgb[1], yuv),
        dot(constants.to_rgb[2], yuv),
        1.0);
}
";

/// The shader's constants: twenty `f32`, laid out as WGSL's uniform rules
/// place them (the array of three `vec4` first, then four `vec2`).
const CONSTANTS: u64 = 80;

/// The planes of the last picture, kept while its size stays.
struct Planes {
    size: (u32, u32),
    luma: wgpu::Texture,
    chroma: wgpu::Texture,
}

/// Draws pictures into texture views of one format.
pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    constants: wgpu::Buffer,
    point: wgpu::Sampler,
    linear: wgpu::Sampler,
    planes: Option<Planes>,
}

impl Renderer {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
    ) -> Renderer {
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let sampler = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("wsf picture"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(CONSTANTS),
                    },
                    count: None,
                },
                texture(1),
                texture(2),
                sampler(3),
                sampler(4),
            ],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("wsf picture"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("wsf picture"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("wsf picture"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("corner"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("pixel"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = |filter| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("wsf picture"),
                mag_filter: filter,
                min_filter: filter,
                ..Default::default()
            })
        };
        Renderer {
            constants: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("wsf picture"),
                size: CONSTANTS,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            point: sampler(wgpu::FilterMode::Nearest),
            linear: sampler(wgpu::FilterMode::Linear),
            device: device.clone(),
            queue: queue.clone(),
            pipeline,
            layout,
            planes: None,
        }
    }

    /// Fills the target of `width` by `height`: the picture pixel for pixel
    /// when the sizes match, else scaled, on black.
    pub fn draw(
        &mut self,
        picture: &Picture,
        target: &wgpu::TextureView,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let drawn = self.record(picture, target, width, height);
        if let Some(e) = ready(scope.pop()) {
            return Err(Error::Video(format!("drawing a picture: {e}")));
        }
        drawn
    }

    fn record(
        &mut self,
        picture: &Picture,
        target: &wgpu::TextureView,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let (luma, chroma) = self.upload(picture)?;
        let crop = &picture.crop;
        let area = fit(crop, width, height);
        let same_size = (crop.width, crop.height) == (area.width, area.height);
        let luma_sampler = if same_size { &self.point } else { &self.linear };

        let [x, y, w, h] = [area.x, area.y, area.width, area.height].map(|v| v as f32);
        let [cx, cy, cw, ch] = [crop.x, crop.y, crop.width, crop.height].map(|v| v as f32);
        let scale = [cw / w, ch / h];
        let mut constants: Vec<f32> = to_rgb(picture.color).concat();
        constants.extend(scale);
        constants.extend([cx - x * scale[0], cy - y * scale[1]]);
        constants.extend([cx + 0.5, cy + 0.5]);
        constants.extend([cx + cw - 0.5, cy + ch - 0.5]);
        let bytes: Vec<u8> = constants.iter().flat_map(|v| v.to_le_bytes()).collect();
        self.queue.write_buffer(&self.constants, 0, &bytes);

        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("wsf picture"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.constants.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&luma),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&chroma),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(luma_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(&self.linear),
                },
            ],
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("wsf picture"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                ..Default::default()
            });
            pass.set_viewport(x, y, w, h, 0.0, 1.0);
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit([encoder.finish()]);
        Ok(())
    }

    /// Copies both planes into textures; new ones when the size changed.
    fn upload(&mut self, picture: &Picture) -> Result<(wgpu::TextureView, wgpu::TextureView)> {
        let Picture {
            width,
            height,
            crop,
            ..
        } = *picture;
        let (half_width, half_height) = (width / 2, height / 2);
        let luma_len = width as usize * height as usize;
        let chroma_len = half_width as usize * half_height as usize * 2;
        let inside = |start: u32, len: u32, side: u32| {
            len > 0 && start.checked_add(len).is_some_and(|end| end <= side)
        };
        let fits = width % 2 == 0
            && height % 2 == 0
            && inside(crop.x, crop.width, width)
            && inside(crop.y, crop.height, height)
            && picture.nv12.len() == luma_len + chroma_len;
        if !fits {
            return Err(Error::Video(format!(
                "a picture of {width}x{height} with {} bytes",
                picture.nv12.len()
            )));
        }
        let planes = match self.planes.take() {
            Some(planes) if planes.size == (width, height) => planes,
            _ => {
                let plane = |format, width, height| {
                    self.device.create_texture(&wgpu::TextureDescriptor {
                        label: Some("wsf picture"),
                        size: wgpu::Extent3d {
                            width,
                            height,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format,
                        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                        view_formats: &[],
                        texture_binding_view_dimension: None,
                    })
                };
                Planes {
                    size: (width, height),
                    luma: plane(wgpu::TextureFormat::R8Unorm, width, height),
                    chroma: plane(wgpu::TextureFormat::Rg8Unorm, half_width, half_height),
                }
            }
        };
        let (luma, chroma) = picture.nv12.split_at(luma_len);
        for (texture, data, row, rows) in [
            (&planes.luma, luma, width, height),
            (&planes.chroma, chroma, half_width * 2, half_height),
        ] {
            self.queue.write_texture(
                texture.as_image_copy(),
                data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(rows),
                },
                texture.size(),
            );
        }
        let views = (
            planes.luma.create_view(&Default::default()),
            planes.chroma.create_view(&Default::default()),
        );
        self.planes = Some(planes);
        Ok(views)
    }
}

/// A window over one monitor, of the kind of the session.
enum Window {
    Wayland(Box<wayland::Window>),
    X11(Box<x11_window::Window>),
}

impl Window {
    fn open(monitor: &ScreenInfo, title: &str, bar: u16) -> Result<Window> {
        Ok(match session() {
            Some(SessionKind::X11) => {
                Window::X11(Box::new(x11_window::Window::open(monitor, title)?))
            }
            _ => Window::Wayland(Box::new(wayland::Window::open(monitor, title, bar)?)),
        })
    }

    /// The display and the window, valid while this lives.
    fn handles(&self) -> Option<(RawDisplayHandle, RawWindowHandle)> {
        match self {
            Window::Wayland(window) => window.handles(),
            Window::X11(window) => window.handles(),
        }
    }

    /// The size of the swapchain in physical pixels.
    fn size(&self) -> (u32, u32) {
        match self {
            Window::Wayland(window) => window.size(),
            Window::X11(window) => window.size(),
        }
    }

    /// Reads what the desktop sent, without waiting, and says whether the
    /// window is still there.
    fn poll(&mut self) -> Result<Presented> {
        match self {
            Window::Wayland(window) => window.poll(),
            Window::X11(window) => Ok(match window.poll()? {
                true => Presented::Closed,
                false => Presented::Shown,
            }),
        }
    }
}

/// The window's display, for wgpu's instance.
#[derive(Debug)]
struct DisplayPointer(RawDisplayHandle);

// SAFETY: libwayland-client's `wl_display` and libxcb's connection may be
// used from any thread.
unsafe impl Send for DisplayPointer {}
// SAFETY: as above.
unsafe impl Sync for DisplayPointer {}

impl HasDisplayHandle for DisplayPointer {
    fn display_handle(&self) -> std::result::Result<DisplayHandle<'_>, HandleError> {
        // SAFETY: the window that gave the handle outlives the instance that
        // holds this (field order in the presenter).
        Ok(unsafe { DisplayHandle::borrow_raw(self.0) })
    }
}

/// Shows pictures in a window over one monitor.
pub struct WindowPresenter {
    // Dropped in this order: the surface before the window it draws into,
    // and the instance, which holds the display, before the window too.
    surface: wgpu::Surface<'static>,
    renderer: Renderer,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    _instance: wgpu::Instance,
    window: Window,
}

impl WindowPresenter {
    #[cfg(test)]
    pub fn open(monitor: &ScreenInfo, title: &str) -> Result<WindowPresenter> {
        Self::open_with_bar(monitor, title, 0)
    }

    pub fn open_with_bar(monitor: &ScreenInfo, title: &str, bar: u16) -> Result<WindowPresenter> {
        let window = Window::open(monitor, title, bar)?;
        let failed = |what: &str, e: &dyn std::fmt::Display| {
            Error::Unsupported(format!("viewer window: {what}: {e}"))
        };
        let (display, target) = window
            .handles()
            .ok_or_else(|| failed("no handles", &"null"))?;
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            // wgpu's GL offers only FIFO on Wayland, which `present_mode`
            // refuses.
            backends: wgpu::Backends::VULKAN,
            ..wgpu::InstanceDescriptor::new_with_display_handle(Box::new(DisplayPointer(display)))
        });
        // SAFETY: the display and the surface belong to the window, which
        // outlives the instance and the surface (field order).
        let surface = unsafe {
            instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(display),
                raw_window_handle: target,
            })
        }
        .map_err(|e| failed("no surface", &e))?;
        let adapter = ready(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .map_err(|e| failed("no GPU", &e))?;
        let (device, queue) = ready(adapter.request_device(&Default::default()))
            .map_err(|e| failed("no device", &e))?;
        // Errors in drawing are caught in `Renderer::draw`; the rest is
        // logged instead of ending the process.
        device.on_uncaptured_error(Arc::new(|e| tracing::warn!("wgpu: {e}")));
        let caps = surface.get_capabilities(&adapter);
        // The shader writes the stream's values, which are already gamma
        // encoded.
        let format = caps
            .formats
            .iter()
            .find(|&&f| f.remove_srgb_suffix() == f)
            .copied();
        let format = format.ok_or_else(|| failed("no format", &format!("{:?}", caps.formats)))?;
        let (width, height) = window.size();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width,
            height,
            present_mode: present_mode(&caps.present_modes).ok_or_else(|| {
                let offered = format!("{:?}", caps.present_modes);
                failed(
                    "only present modes that can wait for the compositor",
                    &offered,
                )
            })?,
            desired_maximum_frame_latency: 1,
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            view_formats: Vec::new(),
        };
        surface.configure(&device, &config);
        tracing::info!(
            "viewer window on {}: {width}x{height} pixels, {format:?}, {:?}",
            adapter.get_info().name,
            config.present_mode
        );
        Ok(WindowPresenter {
            surface,
            renderer: Renderer::new(&device, &queue, format),
            queue,
            device,
            config,
            _instance: instance,
            window,
        })
    }

    fn reconfigure(&mut self) {
        let (width, height) = self.window.size();
        (self.config.width, self.config.height) = (width, height);
        self.surface.configure(&self.device, &self.config);
    }
}

/// One that never waits for the compositor. FIFO waits for a frame callback,
/// which a hidden window never gets, and would stop the playing thread for as
/// long, so a driver that offers only FIFO cannot show displays.
fn present_mode(offered: &[wgpu::PresentMode]) -> Option<wgpu::PresentMode> {
    let modes = [wgpu::PresentMode::Mailbox, wgpu::PresentMode::Immediate];
    modes.into_iter().find(|mode| offered.contains(mode))
}

impl Presenter for WindowPresenter {
    type Frame = Picture;

    fn poll(&mut self) -> Result<Presented> {
        self.window.poll()
    }

    fn repeat_after(&self) -> Duration {
        match self.window {
            // The user can change its size, and sees it drawn anew soon.
            Window::Wayland(_) => Duration::from_millis(100),
            Window::X11(_) => STILL_PRESENT,
        }
    }

    fn present(&mut self, picture: &Picture) -> Result<Presented> {
        let still = self.window.poll()?;
        if still != Presented::Shown {
            return Ok(still);
        }
        if self.window.size() != (self.config.width, self.config.height) {
            self.reconfigure();
        }
        // A suboptimal frame is still shown; the surface is configured again
        // for the next one, after this one is given back.
        let (frame, suboptimal) = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => (frame, false),
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => (frame, true),
            // Nothing to draw into now; the next picture tries again.
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(Presented::Shown);
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.reconfigure();
                return Ok(Presented::Shown);
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                return Err(Error::Video("the window's surface is unusable".into()));
            }
        };
        let view = frame.texture.create_view(&Default::default());
        let (width, height) = (self.config.width, self.config.height);
        self.renderer.draw(picture, &view, width, height)?;
        if let Window::Wayland(window) = &self.window {
            window.set_picture((picture.crop.width, picture.crop.height));
        }
        self.queue.present(frame);
        if suboptimal {
            self.reconfigure();
        }
        Ok(Presented::Shown)
    }
}

/// Waits for a future of wgpu. On its native backends they are ready at once,
/// so this does not spin.
pub fn ready<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
        std::thread::yield_now();
    }
}
