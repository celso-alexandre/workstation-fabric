//! The Direct3D 11 device that decoding and drawing share.

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_SHADER_RESOURCE, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_FLAG,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
    ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory1};
use windows::core::{Error, Interface, Result};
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
        // SAFETY: the enumerations return owned objects; a failure ends them.
        let adapter = unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(error)?;
            (0..)
                .map_while(|i| factory.EnumAdapters1(i).ok())
                .find(|adapter| {
                    (0..)
                        .map_while(|i| adapter.EnumOutputs(i).ok())
                        .filter_map(|output| output.GetDesc().ok())
                        .any(|output| output.DesktopCoordinates == bounds)
                })
        };
        let adapter = adapter.ok_or_else(|| super::os_error("monitor", "no longer connected"))?;
        let adapter: IDXGIAdapter = adapter.cast().map_err(error)?;
        Gpu::hardware(Some(&adapter)).map_err(error)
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

    /// An NV12 texture that shaders can read.
    pub fn nv12(&self, width: u32, height: u32) -> Result<ID3D11Texture2D> {
        self.texture(&D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        })
    }

    pub fn texture(&self, desc: &D3D11_TEXTURE2D_DESC) -> Result<ID3D11Texture2D> {
        // SAFETY: both pointers are to live values of the declared types.
        create(|texture| unsafe { self.device.CreateTexture2D(desc, None, Some(texture)) })
    }
}

/// Calls a function that returns a new object through a pointer.
pub fn create<T>(f: impl FnOnce(*mut Option<T>) -> Result<()>) -> Result<T> {
    let mut object = None;
    f(&mut object)?;
    object.ok_or_else(Error::empty)
}
