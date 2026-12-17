//! The Direct3D 11 device that capture, codecs and drawing share.

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, ID3DBlob,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_FLAG, D3D11_BIND_SHADER_RESOURCE, D3D11_BUFFER_DESC,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_FLAG, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11CreateDevice, ID3D11Buffer,
    ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11PixelShader,
    ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_OUTPUT_DESC, IDXGIAdapter, IDXGIFactory1, IDXGIOutput,
};
use windows::core::{Error, Interface, PCSTR, Result, s};
use wsf_core::protocol::ScreenInfo;

/// Multithread protected, so the decoder's own threads and ours may use it
/// at the same time.
#[derive(Clone)]
pub struct Gpu {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    /// Whether decoders may be offered this device.
    pub video: bool,
}

impl Gpu {
    /// The device of the adapter that drives `monitor`, so that presenting
    /// needs no copy between adapters.
    pub fn driving(monitor: &ScreenInfo) -> wsf_core::Result<Gpu> {
        let error = |e| super::os_error("Direct3D 11 device", e);
        let bounds = super::rect(monitor);
        let outputs = outputs().map_err(error)?;
        let output = outputs
            .into_iter()
            .find(|output| output.desc.DesktopCoordinates == bounds)
            .ok_or_else(|| super::os_error("monitor", "no longer connected"))?;
        Gpu::hardware(Some(&output.adapter)).map_err(error)
    }

    /// On `adapter`, by default the first one.
    pub fn hardware(adapter: Option<&IDXGIAdapter>) -> Result<Gpu> {
        let driver = match adapter {
            Some(_) => D3D_DRIVER_TYPE_UNKNOWN,
            None => D3D_DRIVER_TYPE_HARDWARE,
        };
        Gpu::new(adapter, driver, true).or_else(|_| Gpu::new(adapter, driver, false))
    }

    fn new(adapter: Option<&IDXGIAdapter>, driver: D3D_DRIVER_TYPE, video: bool) -> Result<Gpu> {
        let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT
            | if video {
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT
            } else {
                D3D11_CREATE_DEVICE_FLAG::default()
            };
        let mut context = None;
        // SAFETY: the pointers are to live locals of the declared types.
        let device = create(|device| unsafe {
            D3D11CreateDevice(
                adapter,
                driver,
                HMODULE::default(),
                flags,
                None,
                D3D11_SDK_VERSION,
                Some(device),
                None,
                Some(&mut context),
            )
        })?;
        let context: ID3D11DeviceContext = context.ok_or_else(Error::empty)?;
        // SAFETY: plain call.
        let _ = unsafe {
            context
                .cast::<ID3D11Multithread>()?
                .SetMultithreadProtected(true)
        };
        Ok(Gpu {
            device,
            context,
            video,
        })
    }

    /// Microsoft's software rasterizer.
    #[cfg(test)]
    pub fn warp() -> Gpu {
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
        Gpu::new(None, D3D_DRIVER_TYPE_WARP, false).unwrap()
    }

    /// The reason if the device was removed: a driver update or reset.
    pub fn check(&self) -> wsf_core::Result<()> {
        // SAFETY: plain call.
        unsafe { self.device.GetDeviceRemovedReason() }
            .map_err(|e| super::os_error("Direct3D 11 device lost", e))
    }

    /// A texture of one picture that shaders can read.
    pub fn picture(
        &self,
        format: DXGI_FORMAT,
        (width, height): (u32, u32),
        bind: D3D11_BIND_FLAG,
    ) -> Result<ID3D11Texture2D> {
        self.texture(&D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE | bind).0 as u32,
            ..Default::default()
        })
    }

    /// An NV12 texture that shaders can read.
    pub fn nv12(&self, width: u32, height: u32) -> Result<ID3D11Texture2D> {
        self.picture(DXGI_FORMAT_NV12, (width, height), Default::default())
    }

    /// All of a texture, for a shader to read.
    pub fn view(&self, texture: &ID3D11Texture2D) -> Result<ID3D11ShaderResourceView> {
        let device = &self.device;
        // SAFETY: both pointers are to live values of the declared types.
        create(|view| unsafe { device.CreateShaderResourceView(texture, None, Some(view)) })
    }

    pub fn texture(&self, desc: &D3D11_TEXTURE2D_DESC) -> Result<ID3D11Texture2D> {
        // SAFETY: both pointers are to live values of the declared types.
        create(|texture| unsafe { self.device.CreateTexture2D(desc, None, Some(texture)) })
    }
}

/// Draws one triangle that covers the whole target.
pub const TRIANGLE: &str = "
float4 triangle_vertex(uint id : SV_VertexID) : SV_Position {
    return float4(id == 1 ? 3 : -1, id == 2 ? -3 : 1, 0, 1);
}
";

impl Gpu {
    /// The shader in [`TRIANGLE`].
    pub fn triangle(&self) -> Result<ID3D11VertexShader> {
        let code = compile(TRIANGLE, s!("triangle_vertex"), s!("vs_4_0"))?;
        // SAFETY: the byte code is what the compiler returned.
        create(|new| unsafe {
            self.device
                .CreateVertexShader(bytes(&code), None, Some(new))
        })
    }

    pub fn pixel_shader(&self, source: &str, entry: PCSTR) -> Result<ID3D11PixelShader> {
        let code = compile(source, entry, s!("ps_4_0"))?;
        // SAFETY: as above.
        create(|new| unsafe { self.device.CreatePixelShader(bytes(&code), None, Some(new)) })
    }

    /// A buffer for shader constants of `size` bytes, a multiple of 16.
    pub fn constants(&self, size: usize) -> Result<ID3D11Buffer> {
        let desc = D3D11_BUFFER_DESC {
            ByteWidth: size as u32,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            ..Default::default()
        };
        // SAFETY: both pointers are to live values of the declared types.
        create(|new| unsafe { self.device.CreateBuffer(&desc, None, Some(new)) })
    }
}

fn compile(source: &str, entry: PCSTR, target: PCSTR) -> Result<ID3DBlob> {
    // SAFETY: the source is a live string and its length.
    create(|code| unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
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

/// A monitor of the desktop and the adapter that drives it.
pub struct Output {
    pub adapter: IDXGIAdapter,
    pub output: IDXGIOutput,
    pub desc: DXGI_OUTPUT_DESC,
}

/// The monitors as they are now.
pub fn outputs() -> Result<Vec<Output>> {
    let mut list = Vec::new();
    // SAFETY: the enumerations return owned objects; a failure ends them.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        for adapter in (0..).map_while(|i| factory.EnumAdapters1(i).ok()) {
            for output in (0..).map_while(|i| adapter.EnumOutputs(i).ok()) {
                list.push(Output {
                    adapter: adapter.cast()?,
                    desc: output.GetDesc()?,
                    output,
                });
            }
        }
    }
    Ok(list)
}

/// Calls a function that returns a new object through a pointer.
pub fn create<T>(f: impl FnOnce(*mut Option<T>) -> Result<()>) -> Result<T> {
    let mut object = None;
    f(&mut object)?;
    object.ok_or_else(Error::empty)
}
