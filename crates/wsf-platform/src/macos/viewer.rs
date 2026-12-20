//! Shows displays of peers: VideoToolbox and a panel per monitor behind the
//! core's traits.

use objc2_video_toolbox::VTIsHardwareDecodeSupported;
use wsf_core::protocol::ScreenInfo;
use wsf_core::video::{
    Chroma, Codec, CodecCaps, DisplayMode, DisplayViewer, Player, StreamConfig, VideoSink,
    monitor_mode,
};
use wsf_core::{Error, Result};

use super::decode::VtDecoder;
use super::encode::codec_type;
use super::host;
use super::present::{PanelPresenter, app_runs};
use crate::picture::MAX_SIDE;

/// Shows displays of peers. Needs AppKit's loop on the main thread, which
/// `wsf run` and `wsf service` run ([`with_app`](super::present::with_app)).
pub fn display_viewer() -> Result<Box<dyn DisplayViewer>> {
    if !app_runs() {
        return Err(Error::Unsupported(
            "showing displays of peers without AppKit on the main thread".into(),
        ));
    }
    if decoders().is_empty() {
        return Err(Error::Unsupported(
            "showing displays of peers: VideoToolbox decodes neither H.264 nor HEVC in hardware on this Mac".into(),
        ));
    }
    Ok(Box::new(MacViewer))
}

/// What VideoToolbox decodes in hardware. It tells no sizes; above what the
/// hardware takes it decodes in software.
pub(super) fn decoders() -> Vec<CodecCaps> {
    let hardware = |codec| {
        // SAFETY: plain call.
        codec_type(codec).is_ok_and(|codec| unsafe { VTIsHardwareDecodeSupported(codec) })
    };
    [Codec::Hevc, Codec::H264]
        .into_iter()
        .filter(|&codec| hardware(codec))
        .map(|codec| CodecCaps {
            codec,
            chroma: Chroma::Yuv420,
            max_width: MAX_SIDE,
            max_height: MAX_SIDE,
            hardware: true,
        })
        .collect()
}

struct MacViewer;

impl DisplayViewer for MacViewer {
    fn decoders(&self) -> Vec<CodecCaps> {
        decoders()
    }

    /// The pixels of the display that shows `monitor`, whose size is in
    /// points: on a Retina display twice as many per side.
    fn native_mode(&self, monitor: &ScreenInfo) -> DisplayMode {
        let pixels = host::mode(monitor).map(|mode| (mode.width, mode.height));
        let (width, height) = pixels.unwrap_or((monitor.width, monitor.height));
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
        let decoder = VtDecoder::new(config.codec)?;
        let presenter = PanelPresenter::open(monitor, title)?;
        Ok(Box::new(Player::new(decoder, presenter)))
    }
}
