//! The viewer's renderer on the CPU (lavapipe, every run), the twins of the
//! Windows tests in `windows/video_tests.rs`, and NVDEC with streams of NVENC
//! (gated, on the GPU).

use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use wsf_core::video::{
    Chroma, Codec, Decoder, DisplayMode, EncodeRequest, EncodedFrame, Encoder, Refresh,
    StreamConfig,
};

use super::nvdec::{self, NvDecoder};
use super::nvenc::NvEncoder;
use super::pipewire;
use super::present::{Picture, Renderer, ready};
use crate::convert::test_picture;
use crate::picture::{Area, Color, Matrix};

/// Mesa's Vulkan on the CPU. Where this file exists the tests must run.
const LAVAPIPE: &str = "/usr/share/vulkan/icd.d/lvp_icd.json";

type Gpu = (wgpu::Device, wgpu::Queue);

/// The CPU's Vulkan device, found by its type. `None`, with a printed line,
/// only on a machine without lavapipe.
fn cpu() -> Option<Gpu> {
    // One for all tests: Vulkan instances made on several threads at once
    // crashed the test process in 5 of 60 runs in WSL, one at a time never.
    static CPU: OnceLock<Option<Gpu>> = OnceLock::new();
    let found = CPU.get_or_init(find_cpu).clone();
    if found.is_none() {
        println!("skipped: no CPU Vulkan device (Mesa's lavapipe, mesa-vulkan-drivers)");
    }
    found
}

fn find_cpu() -> Option<Gpu> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapters = ready(instance.enumerate_adapters(wgpu::Backends::VULKAN));
    let cpu = adapters
        .into_iter()
        .find(|a| a.get_info().device_type == wgpu::DeviceType::Cpu);
    let Some(adapter) = cpu else {
        assert!(
            !Path::new(LAVAPIPE).exists(),
            "{LAVAPIPE} exists, but Vulkan offers no CPU device"
        );
        return None;
    };
    Some(ready(adapter.request_device(&Default::default())).unwrap())
}

/// An NV12 picture. `luma` and `chroma` get positions in their plane.
fn picture(
    (width, height): (u32, u32),
    crop: Area,
    color: Color,
    luma: impl Fn(u32, u32) -> u8,
    chroma: impl Fn(u32, u32) -> [u8; 2],
) -> Picture {
    let mut data: Vec<u8> = Vec::new();
    for y in 0..height {
        data.extend((0..width).map(|x| luma(x, y)));
    }
    for y in 0..height / 2 {
        data.extend((0..width / 2).flat_map(|x| chroma(x, y)));
    }
    Picture {
        nv12: Arc::new(data),
        width,
        height,
        crop,
        color,
    }
}

/// A render target in memory.
struct Canvas {
    gpu: Gpu,
    renderer: Renderer,
    texture: wgpu::Texture,
}

impl Canvas {
    fn new(gpu: &Gpu, width: u32, height: u32) -> Canvas {
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let texture = gpu.0.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        Canvas {
            renderer: Renderer::new(&gpu.0, &gpu.1, format),
            gpu: gpu.clone(),
            texture,
        }
    }

    /// Draws the picture and returns the pixels as (R, G, B).
    fn draw(&mut self, picture: &Picture) -> impl Fn(u32, u32) -> [u8; 3] + use<> {
        let (device, queue) = &self.gpu;
        let size = self.texture.size();
        let view = self.texture.create_view(&Default::default());
        let drawn = self.renderer.draw(picture, &view, size.width, size.height);
        drawn.unwrap();
        let row = (size.width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(row * size.height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            self.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(size.height),
                },
            },
            size,
        );
        queue.submit([encoder.finish()]);
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, |mapped| mapped.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let pixels = buffer.slice(..).get_mapped_range().unwrap().to_vec();
        move |x, y| {
            let at = (y * row + x * 4) as usize;
            [pixels[at], pixels[at + 1], pixels[at + 2]]
        }
    }
}

fn whole(width: u32, height: u32) -> Area {
    Area {
        x: 0,
        y: 0,
        width,
        height,
    }
}

const FULL_709: Color = Color {
    matrix: Matrix::Bt709,
    full_range: true,
};

/// Y, Cb and Cr are computed by hand from the luma coefficients of BT.601
/// (0.299, 0.587, 0.114) and BT.709 (0.2126, 0.7152, 0.0722) and rounded.
#[test]
fn colors_match_the_standards() {
    let Some(gpu) = cpu() else { return };
    const RGB: [[u8; 3]; 6] = [
        [255, 0, 0],
        [0, 255, 0],
        [0, 0, 255],
        [255, 255, 255],
        [0, 0, 0],
        [128, 128, 128],
    ];
    let limited_601 = [
        [81, 90, 240],
        [145, 54, 34],
        [41, 240, 110],
        [235, 128, 128],
        [16, 128, 128],
        [126, 128, 128],
    ];
    let limited_709 = [
        [63, 102, 240],
        [173, 42, 26],
        [32, 240, 118],
        [235, 128, 128],
        [16, 128, 128],
        [126, 128, 128],
    ];
    let full_601 = [
        [76, 85, 255],
        [150, 44, 21],
        [29, 255, 107],
        [255, 128, 128],
        [0, 128, 128],
        [128, 128, 128],
    ];
    let full_709 = [
        [54, 99, 255],
        [182, 30, 12],
        [18, 255, 116],
        [255, 128, 128],
        [0, 128, 128],
        [128, 128, 128],
    ];
    // Six columns of 16 pixels.
    let mut canvas = Canvas::new(&gpu, 96, 16);
    for (matrix, full_range, patches) in [
        (Matrix::Bt601, false, limited_601),
        (Matrix::Bt709, false, limited_709),
        (Matrix::Bt601, true, full_601),
        (Matrix::Bt709, true, full_709),
    ] {
        let color = Color { matrix, full_range };
        let luma = |x: u32, _| patches[x as usize / 16][0];
        let chroma = |x: u32, _| {
            let [_, cb, cr] = patches[x as usize / 8];
            [cb, cr]
        };
        let pixel = canvas.draw(&picture((96, 16), whole(96, 16), color, luma, chroma));
        for (i, rgb) in RGB.into_iter().enumerate() {
            let drawn = pixel(i as u32 * 16 + 8, 8);
            let close = drawn.iter().zip(rgb).all(|(a, b)| a.abs_diff(b) <= 2);
            assert!(close, "{color:?} {:?}: {drawn:?}, not {rgb:?}", patches[i]);
        }
    }
}

#[test]
fn equal_sizes_are_drawn_pixel_for_pixel() {
    let Some(gpu) = cpu() else { return };
    // The visible part starts inside the coded one; the rest is bright.
    let crop = Area {
        x: 4,
        y: 2,
        width: 120,
        height: 52,
    };
    let luma = |x: u32, y: u32| match (4..124).contains(&x) && (2..54).contains(&y) {
        true if (x + y).is_multiple_of(2) => 200,
        true => 10,
        false => 255,
    };
    let gray = |_, _| [128, 128];
    let pixel = Canvas::new(&gpu, 120, 52).draw(&picture((128, 64), crop, FULL_709, luma, gray));
    for y in 0..52 {
        for x in 0..120 {
            assert_eq!(pixel(x, y), [luma(x + 4, y + 2); 3], "({x}, {y})");
        }
    }
}

/// The red difference grows by 16 per chroma column. Even luma columns have
/// their own sample, odd ones lie halfway to the next.
#[test]
fn chroma_sits_on_the_left_luma_column() {
    let Some(gpu) = cpu() else { return };
    let cr = |x: u32| 48 + 16 * x as u8;
    let chroma = |x, _| [128, cr(x)];
    let drawn = picture((20, 8), whole(20, 8), FULL_709, |_, _| 128, chroma);
    let pixel = Canvas::new(&gpu, 20, 8).draw(&drawn);
    for x in 0..18 {
        let cr = (f64::from(cr(x / 2)) + f64::from(cr(x.div_ceil(2)))) / 2.0;
        let red = (128.0 + 1.5748 * (cr - 128.0)).clamp(0.0, 255.0);
        let drawn = f64::from(pixel(x, 4)[0]);
        assert!((drawn - red).abs() <= 2.0, "column {x}: {drawn}, not {red}");
    }
}

#[test]
fn other_sizes_are_scaled_and_centred_on_black() {
    let Some(gpu) = cpu() else { return };
    // 2:1 in a square: 25 black rows, 50 of picture, 25 black. Then 1:2.
    let mut canvas = Canvas::new(&gpu, 100, 100);
    let [wide, tall] = [(64, 32), (32, 64)].map(|size| {
        // What lies beside the visible part must not bleed into it.
        let visible = whole(size.0, size.1);
        let luma = |x, y| if x < size.0 && y < size.1 { 255 } else { 0 };
        let chroma = |x, y| match x < size.0 / 2 && y < size.1 / 2 {
            true => [128, 128],
            false => [0, 0],
        };
        let coded = (size.0 + 8, size.1 + 8);
        canvas.draw(&picture(coded, visible, FULL_709, luma, chroma))
    });
    for along in [0, 50, 99] {
        for across in 0..100 {
            let expected = match (25..75).contains(&across) {
                true => [255; 3],
                false => [0; 3],
            };
            assert_eq!(wide(along, across), expected, "row {across}");
            assert_eq!(tall(across, along), expected, "column {across}");
        }
    }

    // Twice as large, each pixel lies a quarter from one column to the next.
    let (ramp, gray) = (|x, _| 20 * x as u8, |_, _| [128, 128]);
    let small = picture((10, 10), whole(10, 10), FULL_709, ramp, gray);
    let pixel = Canvas::new(&gpu, 20, 20).draw(&small);
    for x in 0..20 {
        let expected = 20.0 * ((x as f64 + 0.5) / 2.0 - 0.5).clamp(0.0, 9.0);
        let drawn = f64::from(pixel(x, 10)[1]);
        assert!(
            (drawn - expected).abs() <= 1.0,
            "column {x}: {drawn}, not {expected}"
        );
    }
}

/// Peak signal to noise ratio in dB.
fn psnr(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    let sum: f64 = a
        .iter()
        .zip(b)
        .map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2))
        .sum();
    10.0 * (255.0 * 255.0 * a.len() as f64 / f64::max(sum, 1e-9)).log10()
}

const FRAMES: u32 = 40;
/// A refresh in the middle, as the source sends one after a loss.
const REFRESH: u32 = 20;

/// Generated pictures, encoded with NVENC.
fn nvenc_stream(codec: Codec, width: u32, height: u32) -> Vec<EncodedFrame> {
    let mode = DisplayMode {
        width,
        height,
        refresh_mhz: 60_000,
        scale_milli: 1000,
    };
    // Enough bits that the pictures show decoding, not the encoder's limits.
    let kbps = 30_000;
    let config = StreamConfig {
        codec,
        chroma: Chroma::Yuv420,
        mode,
        max_bitrate_kbps: kbps,
    };
    let mut encoder = NvEncoder::new(&config).unwrap();
    (0..FRAMES)
        .map(|n| {
            let request = EncodeRequest {
                frame: n,
                bitrate_kbps: kbps,
                refresh: match n {
                    0 | REFRESH => Refresh::Keyframe,
                    _ => Refresh::None,
                },
                acked: None,
            };
            let source = Arc::new(pipewire::Picture(test_picture(width, height, n)));
            let encoded = encoder.encode(&source, &request).unwrap().unwrap();
            assert_eq!(encoded.reference.is_none(), n == 0 || n == REFRESH);
            EncodedFrame {
                frame: n,
                capture: Duration::from_millis(16) * n,
                reference: encoded.reference,
                data: encoded.data,
            }
        })
        .collect()
}

/// NVENC encodes generated pictures, NVDEC decodes them: every frame gives
/// its own picture at once, each is compared with the one it came from, and
/// one is drawn on the CPU. At 1278x722 the coded height (736) differs from
/// the one shown, so chroma read from the wrong place fails the comparison.
/// Uses the GPU; shows and records nothing.
#[test]
#[ignore = "uses the GPU; set WSF_LIVE_GPU_TESTS=1"]
fn gpu_nvdec_decodes() {
    if std::env::var("WSF_LIVE_GPU_TESTS").as_deref() != Ok("1") {
        eprintln!("skipped: set WSF_LIVE_GPU_TESTS=1 to use the GPU");
        return;
    }
    println!("{:?}", nvdec::decoders());
    let mut last = None;
    for codec in [Codec::H264, Codec::Hevc] {
        for (width, height) in [(1280, 720), (1278, 722)] {
            let frames = nvenc_stream(codec, width, height);
            let mut decoder = NvDecoder::new(codec, Chroma::Yuv420).unwrap();
            // Refused before it reaches NVDEC; the keyframe after it decodes.
            let refused = decoder.decode(&frames[1]).unwrap_err().to_string();
            assert!(refused.contains("no keyframe"), "{refused}");
            let luma_len = (width * height) as usize;
            let (mut luma, mut chroma, mut before) = (f64::MAX, f64::MAX, 0.0_f64);
            let mut previous: Option<Vec<u8>> = None;
            for frame in &frames {
                let decoded = decoder.decode(frame).unwrap();
                let picture = decoded.expect("a picture for every frame");
                let name = format!("{codec:?} {width}x{height}, frame {}", frame.frame);
                assert_eq!((picture.width, picture.height), (width, height), "{name}");
                assert_eq!(picture.crop, whole(width, height), "{name}");
                assert_eq!(picture.color, FULL_709, "{name}");
                let original = test_picture(width, height, frame.frame);
                let (decoded_luma, decoded_chroma) = picture.nv12.split_at(luma_len);
                let (original_luma, original_chroma) = original.split_at(luma_len);
                luma = luma.min(psnr(decoded_luma, original_luma));
                chroma = chroma.min(psnr(decoded_chroma, original_chroma));
                if let Some(previous) = previous.replace(original) {
                    before = before.max(psnr(&picture.nv12, &previous));
                }
                last = Some((frame.frame, picture));
            }
            println!(
                "{codec:?} {width}x{height}: {FRAMES} pictures, one per frame; worst luma {luma:.1} dB, chroma {chroma:.1} dB; the picture before at most {before:.1} dB"
            );
            assert!(luma > 32.0 && chroma > 32.0, "{codec:?} {width}x{height}");
            assert!(before < 20.0, "{codec:?} {width}x{height}");
        }
    }

    // The last picture (HEVC, 1278x722) drawn pixel for pixel on the CPU.
    let Some(gpu) = cpu() else { return };
    let (n, picture) = last.unwrap();
    let pixel = Canvas::new(&gpu, picture.width, picture.height).draw(&picture);
    // Inside the orange box of `test_picture`: its color.
    let (width, height) = (picture.width, picture.height);
    let (left, top) = (n * 8 % (width - 64), n * 2 % (height - 64));
    let boxed = pixel(left + 32, top + 32);
    let near = boxed
        .iter()
        .zip([250, 120, 30])
        .all(|(a, b)| a.abs_diff(b) <= 12);
    assert!(near, "box: {boxed:?}");
    // On the gray stripes below it: the decoded luma, in every channel.
    let y = height * 3 / 4 + 3;
    for x in (1..width).step_by(4).take(30) {
        let luma = picture.nv12[(y * width + x) as usize];
        let drawn = pixel(x, y);
        let gray = drawn.iter().all(|v| v.abs_diff(luma) <= 6);
        assert!(gray, "({x}, {y}): {drawn:?}, not {luma}");
    }
    println!("picture {n} drawn on {width}x{height}: box {boxed:?}");
}
