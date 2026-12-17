//! Draws decoded pictures, and the fullscreen window that shows them. See
//! `docs/DECISIONS.md` D26.

use std::cell::OnceCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile};
use windows::Win32::Graphics::Direct3D::{
    D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_SRV_DIMENSION_TEXTURE2DARRAY, ID3DBlob,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BUFFER_DESC, D3D11_FILTER, D3D11_FILTER_MIN_MAG_MIP_LINEAR,
    D3D11_FILTER_MIN_MAG_MIP_POINT, D3D11_SAMPLER_DESC, D3D11_SHADER_RESOURCE_VIEW_DESC,
    D3D11_SHADER_RESOURCE_VIEW_DESC_0, D3D11_TEX2D_ARRAY_SRV, D3D11_TEXTURE_ADDRESS_CLAMP,
    D3D11_USAGE_DEFAULT, D3D11_VIEWPORT, ID3D11Buffer, ID3D11PixelShader, ID3D11RenderTargetView,
    ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8_UNORM,
    DXGI_FORMAT_R8G8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_PRESENT, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_DISCARD,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIDevice, IDXGIFactory2, IDXGISwapChain1,
};
use windows::Win32::Graphics::Gdi::{
    BLACK_BRUSH, GetMonitorInfoW, GetStockObject, HBRUSH, MONITOR_DEFAULTTONULL, MONITORINFO,
    MonitorFromRect,
};
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, HWND_TOPMOST,
    MA_NOACTIVATE, MSG, PostThreadMessageW, RegisterClassExW, SET_WINDOW_POS_FLAGS, SWP_HIDEWINDOW,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SetCursor, SetWindowPos, WM_CLOSE,
    WM_DISPLAYCHANGE, WM_MOUSEACTIVATE, WM_QUIT, WM_SETCURSOR, WNDCLASSEXW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{Error, HSTRING, Interface, PCSTR, PCWSTR, Result, s, w};
use wsf_core::protocol::ScreenInfo;
use wsf_core::video::{Presented, Presenter};

use super::decode::{Area, Color, Matrix, Picture};
use super::gpu::{Gpu, create};

/// Positions are in pixels of the source, with pixel centres at halves.
/// Chroma samples sit on the left luma column and between two rows, as in
/// MPEG-2.
const SHADER: &str = "
Texture2DArray<float> luma : register(t0);
Texture2DArray<float2> chroma : register(t1);
SamplerState luma_sampler : register(s0);
SamplerState chroma_sampler : register(s1);

cbuffer Constants : register(b0) {
    float4 to_rgb[3];
    float2 scale;
    float2 offset;
    float2 first;
    float2 last;
};

float4 vertex(uint id : SV_VertexID) : SV_Position {
    return float4(id == 1 ? 3 : -1, id == 2 ? -3 : 1, 0, 1);
}

float4 pixel(float4 at : SV_Position) : SV_Target {
    float2 size;
    float slices;
    luma.GetDimensions(size.x, size.y, slices);
    float2 position = at.xy * scale + offset;
    float2 y_at = clamp(position, first, last);
    float2 uv_at = clamp(position / 2 + float2(0.25, 0), first / 2 + 0.25, last / 2 - 0.25);
    float4 yuv = float4(
        luma.Sample(luma_sampler, float3(y_at / size, 0)),
        chroma.Sample(chroma_sampler, float3(uv_at / (size / 2), 0)),
        1);
    return float4(dot(to_rgb[0], yuv), dot(to_rgb[1], yuv), dot(to_rgb[2], yuv), 1);
}
";

/// The shader's constants. Made of `f32` only, so without padding.
#[repr(C)]
struct Constants {
    to_rgb: [[f32; 4]; 3],
    scale: [f32; 2],
    offset: [f32; 2],
    first: [f32; 2],
    last: [f32; 2],
}

/// Rows that turn (Y, Cb, Cr, 1), each from 0 to 1, into R, G and B.
fn to_rgb(color: Color) -> [[f32; 4]; 3] {
    let (kr, kb) = match color.matrix {
        Matrix::Bt601 => (0.299, 0.114),
        Matrix::Bt709 => (0.2126, 0.0722),
    };
    let kg = 1.0 - kr - kb;
    let (y, black, c) = if color.full_range {
        (1.0, 0.0, 1.0)
    } else {
        (255.0 / 219.0, 16.0 / 219.0, 255.0 / 224.0)
    };
    let row = |cb: f32, cr: f32| {
        let (cb, cr) = (cb * c, cr * c);
        [y, cb, cr, -black - (cb + cr) * 128.0 / 255.0]
    };
    [
        row(0.0, 2.0 * (1.0 - kr)),
        row(-2.0 * (1.0 - kb) * kb / kg, -2.0 * (1.0 - kr) * kr / kg),
        row(2.0 * (1.0 - kb), 0.0),
    ]
}

/// The largest area with the picture's aspect ratio, centred in the target.
fn fit(picture: &Area, width: u32, height: u32) -> Area {
    let [w, h, tw, th] = [picture.width, picture.height, width, height].map(u64::from);
    let (w, h) = if w * th >= h * tw {
        (width, ((h * tw + w / 2) / w).max(1) as u32)
    } else {
        (((w * th + h / 2) / h).max(1) as u32, height)
    };
    Area {
        x: (width - w) / 2,
        y: (height - h) / 2,
        width: w,
        height: h,
    }
}

/// Draws pictures into any render target of its device.
pub struct Renderer {
    gpu: Gpu,
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    constants: ID3D11Buffer,
    point: ID3D11SamplerState,
    linear: ID3D11SamplerState,
}

impl Renderer {
    pub fn new(gpu: Gpu) -> Result<Renderer> {
        let vertex = compile(s!("vertex"), s!("vs_4_0"))?;
        let pixel = compile(s!("pixel"), s!("ps_4_0"))?;
        let buffer = D3D11_BUFFER_DESC {
            ByteWidth: size_of::<Constants>() as u32,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            ..Default::default()
        };
        let sampler = |filter: D3D11_FILTER| D3D11_SAMPLER_DESC {
            Filter: filter,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            ..Default::default()
        };
        let point = sampler(D3D11_FILTER_MIN_MAG_MIP_POINT);
        let linear = sampler(D3D11_FILTER_MIN_MAG_MIP_LINEAR);
        let device = gpu.device.clone();
        // SAFETY: all descriptions are live values, and the byte code is what
        // the compiler returned.
        unsafe {
            Ok(Renderer {
                gpu,
                vertex: create(|new| device.CreateVertexShader(bytes(&vertex), None, Some(new)))?,
                pixel: create(|new| device.CreatePixelShader(bytes(&pixel), None, Some(new)))?,
                constants: create(|new| device.CreateBuffer(&buffer, None, Some(new)))?,
                point: create(|new| device.CreateSamplerState(&point, Some(new)))?,
                linear: create(|new| device.CreateSamplerState(&linear, Some(new)))?,
            })
        }
    }

    /// Fills the target: the picture pixel for pixel when the sizes match,
    /// else scaled, on black.
    pub fn draw(
        &self,
        picture: &Picture,
        target: &ID3D11RenderTargetView,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let luma = self.plane(picture, DXGI_FORMAT_R8_UNORM)?;
        let chroma = self.plane(picture, DXGI_FORMAT_R8G8_UNORM)?;
        let crop = &picture.crop;
        let area = fit(crop, width, height);
        let same_size = (crop.width, crop.height) == (area.width, area.height);
        let luma_sampler = if same_size { &self.point } else { &self.linear };

        let [x, y, w, h] = [area.x, area.y, area.width, area.height].map(|v| v as f32);
        let [cx, cy, cw, ch] = [crop.x, crop.y, crop.width, crop.height].map(|v| v as f32);
        let scale = [cw / w, ch / h];
        let constants = Constants {
            to_rgb: to_rgb(picture.color),
            scale,
            offset: [cx - x * scale[0], cy - y * scale[1]],
            first: [cx + 0.5, cy + 0.5],
            last: [cx + cw - 0.5, cy + ch - 0.5],
        };
        let viewport = D3D11_VIEWPORT {
            TopLeftX: x,
            TopLeftY: y,
            Width: w,
            Height: h,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        let context = &self.gpu.context;
        // SAFETY: all objects belong to this context's device; the constants
        // fill their buffer. The views are unbound again so that the decoder
        // may write to the texture.
        unsafe {
            let data = (&raw const constants).cast();
            context.UpdateSubresource(&self.constants, 0, None, data, 0, 0);
            context.ClearRenderTargetView(target, &[0.0, 0.0, 0.0, 1.0]);
            context.OMSetRenderTargets(Some(&[Some(target.clone())]), None);
            context.RSSetViewports(Some(&[viewport]));
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.VSSetShader(&self.vertex, None);
            context.PSSetShader(&self.pixel, None);
            context.PSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            let samplers = [Some(luma_sampler.clone()), Some(self.linear.clone())];
            context.PSSetSamplers(0, Some(&samplers));
            context.PSSetShaderResources(0, Some(&[Some(luma), Some(chroma)]));
            context.Draw(3, 0);
            context.PSSetShaderResources(0, Some(&[None, None]));
        }
        Ok(())
    }

    /// A view of one plane of an NV12 texture; the format selects the plane.
    fn plane(&self, picture: &Picture, format: DXGI_FORMAT) -> Result<ID3D11ShaderResourceView> {
        let desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: format,
            ViewDimension: D3D_SRV_DIMENSION_TEXTURE2DARRAY,
            Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2DArray: D3D11_TEX2D_ARRAY_SRV {
                    MostDetailedMip: 0,
                    MipLevels: 1,
                    FirstArraySlice: picture.slice,
                    ArraySize: 1,
                },
            },
        };
        let device = &self.gpu.device;
        // SAFETY: the description is a live value for a view of this kind.
        create(|view| unsafe {
            device.CreateShaderResourceView(&picture.texture, Some(&desc), Some(view))
        })
    }
}

fn compile(entry: PCSTR, target: PCSTR) -> Result<ID3DBlob> {
    // SAFETY: the source is a live string and its length.
    create(|code| unsafe {
        D3DCompile(
            SHADER.as_ptr().cast(),
            SHADER.len(),
            None,
            None,
            None,
            entry,
            target,
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            code,
            None,
        )
    })
}

fn bytes(blob: &ID3DBlob) -> &[u8] {
    // SAFETY: a blob is immutable and owns this many bytes at this address.
    unsafe {
        std::slice::from_raw_parts(
            blob.GetBufferPointer().cast_const().cast(),
            blob.GetBufferSize(),
        )
    }
}

/// Shows pictures in a window that covers one monitor.
pub struct WindowPresenter {
    renderer: Renderer,
    swapchain: IDXGISwapChain1,
    target: ID3D11RenderTargetView,
    width: u32,
    height: u32,
    window: Window,
    _timers: FineTimers,
}

impl WindowPresenter {
    pub fn open(gpu: Gpu, monitor: &ScreenInfo, title: &str) -> wsf_core::Result<WindowPresenter> {
        let window = Window::open(super::rect(monitor), title)?;
        let error = |e| super::os_error("Direct3D 11 window", e);
        let (width, height) = (monitor.width, monitor.height);
        let (swapchain, target) = swapchain(&gpu, window.handle(), width, height).map_err(error)?;
        Ok(WindowPresenter {
            renderer: Renderer::new(gpu).map_err(error)?,
            swapchain,
            target,
            width,
            height,
            window,
            _timers: FineTimers::new(),
        })
    }
}

impl Presenter for WindowPresenter {
    type Frame = Picture;

    /// Replaces the picture at the next refresh, without waiting for it.
    fn present(&mut self, picture: &Picture) -> wsf_core::Result<Presented> {
        if self.window.closed.load(Ordering::Relaxed) {
            return Ok(Presented::Closed);
        }
        let Self { width, height, .. } = *self;
        self.renderer
            .draw(picture, &self.target, width, height)
            // SAFETY: plain call. Occlusion is a success code.
            .and_then(|()| unsafe { self.swapchain.Present(0, DXGI_PRESENT(0)) }.ok())
            .map_err(|e| super::os_error("cannot present", e))?;
        Ok(Presented::Shown)
    }
}

fn swapchain(
    gpu: &Gpu,
    window: HWND,
    width: u32,
    height: u32,
) -> Result<(IDXGISwapChain1, ID3D11RenderTargetView)> {
    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: width,
        Height: height,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        // One on screen, one waiting for the refresh, one to draw into.
        BufferCount: 3,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        AlphaMode: DXGI_ALPHA_MODE_IGNORE,
        ..Default::default()
    };
    // SAFETY: the window lives longer than the swapchain (field order in
    // `WindowPresenter`); all pointers are to live values. In Direct3D 11,
    // buffer 0 always stands for the one to draw next.
    unsafe {
        let factory: IDXGIFactory2 = gpu
            .device
            .cast::<IDXGIDevice>()?
            .GetAdapter()?
            .GetParent()?;
        let swapchain = factory.CreateSwapChainForHwnd(&gpu.device, window, &desc, None, None)?;
        let buffer: ID3D11Texture2D = swapchain.GetBuffer(0)?;
        let target = create(|view| gpu.device.CreateRenderTargetView(&buffer, None, Some(view)))?;
        Ok((swapchain, target))
    }
}

/// While it exists, this process's timers fire within 1 ms instead of
/// 15.6 ms, which the core's threads and tokio need at these frame rates.
struct FineTimers;

impl FineTimers {
    fn new() -> FineTimers {
        // SAFETY: plain call, undone in `drop`.
        unsafe { timeBeginPeriod(1) };
        FineTimers
    }
}

impl Drop for FineTimers {
    fn drop(&mut self) {
        // SAFETY: matches the call in `new`.
        unsafe { timeEndPeriod(1) };
    }
}

/// A black window on its own thread. It never takes the focus. Dropping it
/// removes it.
struct Window {
    /// The `HWND`; only a number, so that it can move between threads.
    handle: isize,
    /// Closed by the user or the OS, or its monitor is gone.
    closed: Arc<AtomicBool>,
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

struct WindowState {
    closed: Arc<AtomicBool>,
    bounds: RECT,
}

thread_local! {
    static WINDOW: OnceCell<WindowState> = const { OnceCell::new() };
}

impl Window {
    fn open(bounds: RECT, title: &str) -> wsf_core::Result<Window> {
        let closed = Arc::new(AtomicBool::new(false));
        let state = WindowState {
            closed: closed.clone(),
            bounds,
        };
        let title = HSTRING::from(title);
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("wsf-viewer".into())
            .spawn(move || window_thread(state, &title, &ready_tx))?;
        let (handle, thread_id) = ready_rx
            .recv()
            .unwrap_or_else(|_| Err(Error::empty()))
            .map_err(|e| super::os_error("viewer window", e))?;
        Ok(Window {
            handle,
            closed,
            thread_id,
            thread: Some(thread),
        })
    }

    fn handle(&self) -> HWND {
        HWND(self.handle as *mut _)
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: plain call; the thread that owns a window has a queue.
        let _ = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn window_thread(state: WindowState, title: &HSTRING, ready: &mpsc::Sender<Result<(isize, u32)>>) {
    let bounds = state.bounds;
    WINDOW.with(|cell| cell.set(state).ok());
    let window = match create_window(&bounds, title) {
        Ok(window) => window,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    // SAFETY: plain call.
    let _ = ready.send(Ok((window.0 as isize, unsafe { GetCurrentThreadId() })));
    let mut message = MSG::default();
    // SAFETY: `message` is a writable MSG. The loop ends at WM_QUIT (0) or an
    // error (-1); the window was made by this thread.
    unsafe {
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            DispatchMessageW(&message);
        }
        let _ = DestroyWindow(window);
    }
}

fn create_window(bounds: &RECT, title: &HSTRING) -> Result<HWND> {
    const CLASS: PCWSTR = w!("wsf-viewer");
    // SAFETY: the class and its procedure live as long as the program;
    // registering it again fails, which is fine. The other calls get live
    // values. `ShowWindow` would not do: its first call in a process may
    // follow the parent's start-up settings instead of the argument.
    unsafe {
        let module = HINSTANCE::from(GetModuleHandleW(None)?);
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: module,
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            lpszClassName: CLASS,
            ..Default::default()
        });
        let window = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            CLASS,
            title,
            WS_POPUP,
            bounds.left,
            bounds.top,
            bounds.right - bounds.left,
            bounds.bottom - bounds.top,
            None,
            None,
            Some(module),
            None,
        )?;
        set_visible(window, SWP_SHOWWINDOW);
        Ok(window)
    }
}

fn set_visible(window: HWND, how: SET_WINDOW_POS_FLAGS) {
    let flags = how | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE;
    // SAFETY: plain call on a window of this thread.
    let _ = unsafe { SetWindowPos(window, Some(HWND_TOPMOST), 0, 0, 0, 0, flags) };
}

/// Whether a monitor has exactly these bounds.
fn monitor_exists(bounds: &RECT) -> bool {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: both structures are live, and `cbSize` is set.
    let found = unsafe {
        GetMonitorInfoW(MonitorFromRect(bounds, MONITOR_DEFAULTTONULL), &mut info).as_bool()
    };
    found && info.rcMonitor == *bounds
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let closes = match message {
        // The window covers nothing but the picture: no cursor over it.
        WM_SETCURSOR => {
            // SAFETY: plain call.
            unsafe { SetCursor(None) };
            return LRESULT(1);
        }
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_CLOSE => true,
        WM_DISPLAYCHANGE => {
            WINDOW.with(|state| state.get().is_some_and(|s| !monitor_exists(&s.bounds)))
        }
        _ => false,
    };
    if closes {
        // Hidden at once; destroyed when the presenter, which still draws
        // into it, is dropped.
        WINDOW.with(|state| {
            if let Some(state) = state.get() {
                state.closed.store(true, Ordering::Relaxed);
            }
        });
        set_visible(window, SWP_HIDEWINDOW);
        return LRESULT(0);
    }
    // SAFETY: passes the unchanged arguments on.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}
