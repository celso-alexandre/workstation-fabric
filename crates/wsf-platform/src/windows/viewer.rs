//! Shows displays of peers: decoder and window behind the core's traits.

use std::sync::OnceLock;
use std::time::Duration;

use windows::Win32::Graphics::Direct3D11::{
    D3D11_DECODER_PROFILE_H264_VLD_NOFGT, D3D11_DECODER_PROFILE_HEVC_VLD_MAIN,
    D3D11_VIDEO_DECODER_DESC, ID3D11VideoDevice,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;
use windows::core::{GUID, Interface};
use wsf_core::protocol::ScreenInfo;
use wsf_core::video::{
    Chroma, Codec, CodecCaps, DisplayMode, DisplayViewer, EncodedFrame, Player, Presented,
    Presenter, StreamConfig, VideoSink,
};
use wsf_core::{Error, Result};

use super::decode::{MAX_SIDE, MfDecoder, Picture};
use super::gpu::Gpu;
use super::mf::MediaFoundation;
use super::present::WindowPresenter;

/// Sizes that decoders and encoders are usually limited to, largest first.
pub const SIZES: [(u32, u32); 5] = [
    (MAX_SIDE, MAX_SIDE),
    (8192, 4320),
    (4096, 4096),
    (4096, 2304),
    (1920, 1088),
];

/// Shows displays of peers.
pub fn display_viewer() -> Result<Box<dyn DisplayViewer>> {
    MediaFoundation::get()?;
    Ok(Box::new(WindowsViewer))
}

struct WindowsViewer;

impl DisplayViewer for WindowsViewer {
    fn decoders(&self) -> Vec<CodecCaps> {
        decoders()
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
        super::dpi_aware();
        let gpu = Gpu::driving(monitor)?;
        let decoder = MfDecoder::new(gpu.clone(), config.codec, &config.mode)?;
        let presenter = WindowPresenter::open(gpu.clone(), monitor, title)?;
        Ok(Box::new(Sink::new(gpu, decoder, presenter)))
    }
}

/// `play` takes every decoding error for a damaged frame and waits for a
/// keyframe, which does not help when the device is lost. This reports it
/// from `present`, which ends the stream.
pub struct Sink<P> {
    player: Player<MfDecoder, P>,
    gpu: Gpu,
}

impl<P> Sink<P> {
    pub fn new(gpu: Gpu, decoder: MfDecoder, presenter: P) -> Sink<P> {
        let player = Player::new(decoder, presenter);
        Sink { player, gpu }
    }
}

impl<P: Presenter<Frame = Picture> + Send> VideoSink for Sink<P> {
    fn decode(&mut self, frame: &EncodedFrame) -> Result<bool> {
        let decoded = self.player.decode(frame);
        if decoded.is_err() && self.gpu.check().is_err() {
            return Ok(true);
        }
        decoded
    }

    fn present(&mut self) -> Result<Presented> {
        self.gpu.check()?;
        self.player.present()
    }

    fn repeat_after(&self) -> Duration {
        self.player.repeat_after()
    }
}

/// What the first adapter decodes. On a monitor of another one, the decoder
/// falls back to the CPU if it must.
pub fn decoders() -> Vec<CodecCaps> {
    static DECODERS: OnceLock<Vec<CodecCaps>> = OnceLock::new();
    DECODERS.get_or_init(probe).clone()
}

fn probe() -> Vec<CodecCaps> {
    let Ok(gpu) = Gpu::hardware(None) else {
        return Vec::new();
    };
    let profiles = [
        (Codec::Hevc, D3D11_DECODER_PROFILE_HEVC_VLD_MAIN),
        (Codec::H264, D3D11_DECODER_PROFILE_H264_VLD_NOFGT),
    ];
    profiles
        .into_iter()
        .filter_map(|(codec, profile)| {
            let caps = |hardware| {
                let usable = |&(width, height): &(u32, u32)| {
                    let mode = DisplayMode {
                        width,
                        height,
                        refresh_mhz: 60_000,
                        scale_milli: 1000,
                    };
                    let offered = match hardware {
                        true => offers(&gpu, &profile, width, height),
                        // The CPU is too slow for more.
                        false => width <= 4096,
                    };
                    offered && MfDecoder::open(gpu.clone(), codec, &mode, hardware).is_ok()
                };
                let (max_width, max_height) = SIZES.into_iter().find(usable)?;
                Some(CodecCaps {
                    codec,
                    chroma: Chroma::Yuv420,
                    max_width,
                    max_height,
                    hardware,
                })
            };
            caps(true).or_else(|| caps(false))
        })
        .collect()
}

/// Whether the GPU decodes this profile to NV12 at this size.
fn offers(gpu: &Gpu, profile: &GUID, width: u32, height: u32) -> bool {
    let desc = D3D11_VIDEO_DECODER_DESC {
        Guid: *profile,
        SampleWidth: width,
        SampleHeight: height,
        OutputFormat: DXGI_FORMAT_NV12,
    };
    gpu.device.cast::<ID3D11VideoDevice>().is_ok_and(|video| {
        // SAFETY: both calls only read live values.
        unsafe {
            video
                .CheckVideoDecoderFormat(profile, DXGI_FORMAT_NV12)
                .is_ok_and(|supported| supported.as_bool())
                && video
                    .GetVideoDecoderConfigCount(&desc)
                    .is_ok_and(|count| count > 0)
        }
    })
}
