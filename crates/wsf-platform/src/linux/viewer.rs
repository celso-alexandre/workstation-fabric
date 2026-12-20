//! Shows displays of peers on Wayland: NVDEC and a wgpu window behind the
//! core's traits.

use wsf_core::protocol::ScreenInfo;
use wsf_core::video::{
    Chroma, CodecCaps, DisplayMode, DisplayViewer, Player, StreamConfig, VideoSink, monitor_mode,
};
use wsf_core::{Error, Result};

use super::nvdec::{self, NvDecoder};
use super::present::WindowPresenter;
use super::{session, wayland};
use crate::linux_state::SessionKind;

/// Shows displays of peers. Needs a Wayland session and an NVIDIA GPU.
pub fn display_viewer() -> Result<Box<dyn DisplayViewer>> {
    match session() {
        Some(SessionKind::Wayland) => {}
        Some(SessionKind::X11) => {
            return Err(Error::Unsupported(
                "showing displays of peers in an X11 session; log in to a Wayland session".into(),
            ));
        }
        None => return Err(super::no_session()),
    }
    let found = nvdec::decoders().map_err(|e| {
        Error::Unsupported(format!(
            "showing displays of peers without NVDEC ({e}); AMD and Intel GPUs have no decoder here yet (VA-API decoding is not built)"
        ))
    })?;
    if found.is_empty() {
        return Err(Error::Unsupported(
            "showing displays of peers: NVDEC decodes neither H.264 nor HEVC on this GPU".into(),
        ));
    }
    Ok(Box::new(LinuxViewer))
}

struct LinuxViewer;

impl DisplayViewer for LinuxViewer {
    fn decoders(&self) -> Vec<CodecCaps> {
        nvdec::decoders().unwrap_or_default()
    }

    /// The pixels of the output that shows `monitor`, whose size is in
    /// logical units.
    fn native_mode(&self, monitor: &ScreenInfo) -> DisplayMode {
        let outputs = wayland::outputs().unwrap_or_default();
        let found = wayland::pick(&outputs, monitor).map(|i| outputs[i].pixels);
        let (width, height) = found.unwrap_or((monitor.width, monitor.height));
        DisplayMode {
            width,
            height,
            ..monitor_mode(monitor)
        }
    }

    fn open(
        &mut self,
        config: &StreamConfig,
        monitor: &ScreenInfo,
        title: &str,
    ) -> Result<Box<dyn VideoSink>> {
        if config.chroma != Chroma::Yuv420 {
            return Err(Error::Unsupported("decoding 4:4:4".into()));
        }
        let decoder = NvDecoder::new(config.codec, config.chroma)?;
        let presenter = WindowPresenter::open(monitor, title)?;
        Ok(Box::new(Player::new(decoder, presenter)))
    }
}
