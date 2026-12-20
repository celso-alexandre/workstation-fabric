//! Shows displays of peers on Wayland: NVDEC, or VA-API when asked for, and a
//! wgpu window behind the core's traits.

use wsf_core::protocol::ScreenInfo;
use wsf_core::video::{
    Chroma, CodecCaps, DisplayMode, DisplayViewer, Player, StreamConfig, VideoSink, monitor_mode,
};
use wsf_core::{Error, Result};

use super::nvdec::{self, NvDecoder};
use super::present::WindowPresenter;
use super::vaapi::decode::{self as vaapi, VaDecoder};
use super::{session, wayland};
use crate::linux_state::SessionKind;

/// Shows displays of peers. Needs a Wayland session and an NVIDIA GPU, or
/// VA-API with `WSF_VAAPI_DECODE=1`.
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
    backend()?;
    Ok(Box::new(LinuxViewer))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backend {
    Nvdec,
    Vaapi,
}

/// NVDEC where it decodes anything. Else VA-API, but only when asked for: it
/// has not run on a GPU yet (D47).
fn backend() -> Result<(Backend, Vec<CodecCaps>)> {
    let nvdec = match nvdec::decoders() {
        Ok(found) if !found.is_empty() => return Ok((Backend::Nvdec, found)),
        Ok(_) => "NVDEC decodes neither H.264 nor HEVC on this GPU".to_string(),
        Err(why) => format!("no NVDEC ({why})"),
    };
    if std::env::var("WSF_VAAPI_DECODE").as_deref() != Ok("1") {
        return Err(Error::Unsupported(format!(
            "showing displays of peers: {nvdec}; decoding with VA-API for AMD and Intel GPUs has not run on a GPU yet, set WSF_VAAPI_DECODE=1 to try it"
        )));
    }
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
        &self,
        config: &StreamConfig,
        monitor: &ScreenInfo,
        title: &str,
    ) -> Result<Box<dyn VideoSink>> {
        if config.chroma != Chroma::Yuv420 {
            return Err(Error::Unsupported("decoding 4:4:4".into()));
        }
        let (codec, chroma) = (config.codec, config.chroma);
        Ok(match backend()?.0 {
            Backend::Nvdec => {
                let decoder = NvDecoder::new(codec, chroma)?;
                let presenter = WindowPresenter::open(monitor, title)?;
                Box::new(Player::new(decoder, presenter))
            }
            Backend::Vaapi => {
                let decoder = VaDecoder::new(codec, chroma)?;
                let presenter = WindowPresenter::open(monitor, title)?;
                Box::new(Player::new(decoder, presenter))
            }
        })
    }
}
