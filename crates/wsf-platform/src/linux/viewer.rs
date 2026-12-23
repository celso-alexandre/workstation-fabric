//! Shows displays of peers: NVDEC, or VA-API, and a wgpu window on Wayland or
//! X11 behind the core's traits.

use wsf_core::protocol::ScreenInfo;
use wsf_core::trust::USUAL_BAR;
use wsf_core::video::{
    Chroma, CodecCaps, DisplayMode, DisplayViewer, Player, StreamConfig, VideoSink, monitor_mode,
};
use wsf_core::{Error, Result};

use super::nvdec::{self, NvDecoder};
use super::present::WindowPresenter;
use super::vaapi::decode::{self as vaapi, VaDecoder};
use super::{session, wayland};
use crate::linux_state::SessionKind;

/// Shows displays of peers. Needs a graphical session and a GPU with NVDEC or
/// VA-API.
pub fn display_viewer() -> Result<Box<dyn DisplayViewer>> {
    session().ok_or_else(super::no_session)?;
    backend()?;
    Ok(Box::new(LinuxViewer))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backend {
    Nvdec,
    Vaapi,
}

/// NVDEC where it decodes anything, else VA-API for AMD and Intel GPUs. The
/// latter has not run on a GPU of the project yet (D47, D80).
fn backend() -> Result<(Backend, Vec<CodecCaps>)> {
    let nvdec = match nvdec::decoders() {
        Ok(found) if !found.is_empty() => return Ok((Backend::Nvdec, found)),
        Ok(_) => "NVDEC decodes neither H.264 nor HEVC on this GPU".to_string(),
        Err(why) => format!("no NVDEC ({why})"),
    };
    let found = vaapi::decoders()
        .map_err(|why| Error::Unsupported(format!("showing displays of peers: {nvdec}; {why}")))?;
    Ok((Backend::Vaapi, found))
}

struct LinuxViewer;

impl DisplayViewer for LinuxViewer {
    fn decoders(&self) -> Vec<CodecCaps> {
        backend().map(|(_, found)| found).unwrap_or_default()
    }

    /// The pixels of the output that shows `monitor`, whose size is in
    /// logical units on Wayland, and in pixels on X11.
    fn native_mode(&self, monitor: &ScreenInfo) -> DisplayMode {
        let outputs = match session() {
            Some(SessionKind::Wayland) => wayland::outputs().unwrap_or_default(),
            _ => Vec::new(),
        };
        let found = wayland::pick(&outputs, monitor).map(|i| outputs[i].pixels);
        let (width, height) = found.unwrap_or((monitor.width, monitor.height));
        DisplayMode {
            width,
            height,
            ..monitor_mode(monitor)
        }
    }

    fn open(
        &self,
        config: &StreamConfig,
        monitor: &ScreenInfo,
        title: &str,
    ) -> Result<Box<dyn VideoSink>> {
        self.open_with_bar(config, monitor, title, USUAL_BAR)
    }

    fn open_with_bar(
        &self,
        config: &StreamConfig,
        monitor: &ScreenInfo,
        title: &str,
        bar: u16,
    ) -> Result<Box<dyn VideoSink>> {
        if config.chroma != Chroma::Yuv420 {
            return Err(Error::Unsupported("decoding 4:4:4".into()));
        }
        let (codec, chroma) = (config.codec, config.chroma);
        Ok(match backend()?.0 {
            Backend::Nvdec => {
                let decoder = NvDecoder::new(codec, chroma)?;
                let presenter = WindowPresenter::open_with_bar(monitor, title, bar)?;
                Box::new(Player::new(decoder, presenter))
            }
            Backend::Vaapi => {
                let decoder = VaDecoder::new(codec, chroma)?;
                let presenter = WindowPresenter::open_with_bar(monitor, title, bar)?;
                Box::new(Player::new(decoder, presenter))
            }
        })
    }
}
