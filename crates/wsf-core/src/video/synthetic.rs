//! Adapters without a screen or a codec: generated pictures "encoded" as
//! checksummed bytes. Used by tests and by `wsf run --test-display`.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use super::pipeline::{
    Capture, Captured, Decoder, DisplayHost, DisplayTarget, DisplayViewer, Encoded, Encoder,
    Pipeline, Player, Presented, Presenter, VideoSink, VideoSource,
};
use super::receive::REFERENCES;
use super::send::{EncodeRequest, Refresh};
use super::{
    Chroma, Codec, CodecCaps, DisplayMode, EncodedFrame, LongTerm, MAX_FRAME_BYTES, StreamConfig,
};
use crate::protocol::ScreenInfo;
use crate::{Error, Result};

/// One picture every frame interval. The picture is its number, from 1.
#[derive(Debug)]
pub struct SyntheticCapture {
    frame_interval: Duration,
    /// Pictures before the screen stays still; `None`: it never does.
    changes: Option<u32>,
    picture: u32,
    due: Instant,
}

impl SyntheticCapture {
    pub fn new(mode: &DisplayMode, changes: Option<u32>) -> SyntheticCapture {
        SyntheticCapture {
            frame_interval: mode.frame_interval(),
            changes,
            picture: 0,
            due: Instant::now(),
        }
    }
}

impl Capture for SyntheticCapture {
    type Frame = u32;

    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Captured<u32>>> {
        let wait = self.due.saturating_duration_since(Instant::now());
        if wait > timeout || self.changes == Some(self.picture) {
            std::thread::sleep(timeout);
            return Ok(None);
        }
        std::thread::sleep(wait);
        self.picture += 1;
        let at = Instant::now();
        // After a pause it goes on from now instead of catching up.
        self.due = at.max(self.due + self.frame_interval);
        Ok(Some(Captured {
            frame: self.picture,
            at,
        }))
    }
}

/// Frame, reference (`u32::MAX`: none) and picture, then filler, then a
/// checksum.
const HEADER: usize = 12;
const CHECKSUM: usize = 8;
const KEYFRAME_FACTOR: f64 = 6.0;

/// SplitMix64: a well mixed number for every `n`.
pub(crate) fn mix(n: u64) -> u64 {
    let n = n.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let n = (n ^ (n >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let n = (n ^ (n >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    n ^ (n >> 31)
}

fn checksum(bytes: &[u8]) -> [u8; CHECKSUM] {
    let sum = bytes.chunks(8).fold(bytes.len() as u64, |sum, chunk| {
        let mut word = [0; 8];
        word[..chunk.len()].copy_from_slice(chunk);
        mix(sum ^ u64::from_le_bytes(word))
    });
    sum.to_le_bytes()
}

/// Frame sizes follow the requested bitrate within a quarter; keyframes are
/// six times larger.
#[derive(Debug)]
pub struct SyntheticEncoder {
    frames_per_s: f64,
    /// Every how many frames one is a long-term reference; `None`: it can
    /// predict from any frame.
    long_term: Option<u32>,
    references: LongTerm<()>,
}

impl SyntheticEncoder {
    /// `keyframes_only`: it answers every refresh with a keyframe, like an
    /// encoder without long-term references. Else it predicts from the very
    /// frame that the viewer reported last.
    pub fn new(mode: &DisplayMode, keyframes_only: bool) -> SyntheticEncoder {
        SyntheticEncoder {
            frames_per_s: f64::from(mode.refresh_mhz) / 1000.0,
            long_term: keyframes_only.then_some(0),
            references: LongTerm::default(),
        }
    }

    /// Like VideoToolbox: every `interval`th frame is a long-term reference,
    /// and a refresh predicts from the newest one that the viewer has.
    pub fn with_long_term(mode: &DisplayMode, interval: u32) -> SyntheticEncoder {
        SyntheticEncoder {
            long_term: Some(interval),
            ..SyntheticEncoder::new(mode, false)
        }
    }
}

impl Encoder for SyntheticEncoder {
    type Frame = u32;

    fn encode(&mut self, picture: &u32, request: &EncodeRequest) -> Result<Option<Encoded>> {
        let (_, long_term) = self.references.prepare(request);
        let refresh = match self.long_term {
            Some(_) => long_term,
            None => request.refresh,
        };
        let keyframe = refresh == Refresh::Keyframe;
        let due = |interval| interval > 0 && request.frame.is_multiple_of(interval);
        let token = self.long_term.is_some_and(due).then_some(());
        let reference = self
            .references
            .encoded(request.frame, refresh, keyframe, token);

        let seed = u64::from(request.frame) << 32;
        let average = f64::from(request.bitrate_kbps) * 1000.0 / 8.0 / self.frames_per_s;
        let variation = 0.75 + 0.5 * (mix(seed) % 1000) as f64 / 1000.0;
        let factor = match reference {
            Some(_) => 1.0,
            None => KEYFRAME_FACTOR,
        };
        let len = (average * variation * factor) as usize;
        let len = len.clamp(HEADER + CHECKSUM, MAX_FRAME_BYTES);

        let mut data = Vec::with_capacity(len + 8);
        for word in [request.frame, reference.unwrap_or(u32::MAX), *picture] {
            data.extend_from_slice(&word.to_le_bytes());
        }
        let filler = (len - HEADER - CHECKSUM).div_ceil(8) as u64;
        for n in 0..filler {
            data.extend_from_slice(&mix(seed + n).to_le_bytes());
        }
        data.truncate(len - CHECKSUM);
        data.extend_from_slice(&checksum(&data));
        Ok(Some(Encoded { data, reference }))
    }
}

/// Fails on a damaged frame and on one whose reference was not decoded.
#[derive(Debug, Default)]
pub struct SyntheticDecoder {
    decoded: VecDeque<u32>,
}

impl Decoder for SyntheticDecoder {
    type Frame = u32;

    fn decode(&mut self, frame: &EncodedFrame) -> Result<Option<u32>> {
        let error = |what: &str| Error::Video(format!("synthetic frame {}: {what}", frame.frame));
        let (body, sum) = frame
            .data
            .split_last_chunk::<CHECKSUM>()
            .filter(|(body, _)| body.len() >= HEADER)
            .ok_or_else(|| error("too short"))?;
        if checksum(body) != *sum {
            return Err(error("wrong checksum"));
        }
        let word = |i: usize| u32::from_le_bytes([body[i], body[i + 1], body[i + 2], body[i + 3]]);
        if word(0) != frame.frame || word(4) != frame.reference.unwrap_or(u32::MAX) {
            return Err(error("labelled as another frame"));
        }
        match frame.reference {
            None => self.decoded.clear(),
            Some(r) if !self.decoded.contains(&r) => return Err(error("missing reference")),
            Some(_) => {}
        }
        if self.decoded.len() == REFERENCES {
            self.decoded.pop_front();
        }
        self.decoded.push_back(frame.frame);
        Ok(Some(word(8)))
    }
}

/// Shows nothing and counts. Clones share the count.
#[derive(Debug, Clone, Default)]
pub struct CountingPresenter(Arc<AtomicU32>);

impl CountingPresenter {
    pub fn shown(&self) -> u32 {
        self.0.load(Ordering::Relaxed)
    }
}

impl Presenter for CountingPresenter {
    type Frame = u32;

    fn present(&mut self, _: &u32) -> Result<Presented> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(Presented::Shown)
    }
}

const CAPS: CodecCaps = CodecCaps {
    codec: Codec::Synthetic,
    chroma: Chroma::Yuv420,
    max_width: 16_384,
    max_height: 16_384,
    hardware: false,
};

/// Streams generated pictures, whatever the target.
#[derive(Debug, Clone, Default)]
pub struct SyntheticHost {
    /// See [`SyntheticCapture::new`].
    pub changes: Option<u32>,
}

impl DisplayHost for SyntheticHost {
    fn encoders(&self) -> Vec<CodecCaps> {
        vec![CAPS]
    }

    fn can_extend(&self) -> bool {
        true
    }

    fn mode(&self, screen: &ScreenInfo) -> Result<DisplayMode> {
        Ok(DisplayMode {
            width: screen.width,
            height: screen.height,
            refresh_mhz: 60_000,
            scale_milli: 1000,
        })
    }

    fn open(
        &mut self,
        target: &DisplayTarget,
        config: &StreamConfig,
        _key: u64,
    ) -> Result<(ScreenInfo, Box<dyn VideoSource>)> {
        let screen = match *target {
            DisplayTarget::Screen(screen) => screen,
            DisplayTarget::Virtual(mode) => ScreenInfo {
                x: 0,
                y: 0,
                width: mode.width,
                height: mode.height,
                scale_milli: mode.scale_milli,
                primary: false,
            },
            DisplayTarget::Camera => {
                return Err(Error::Unsupported("a camera as a display".into()));
            }
        };
        let capture = SyntheticCapture::new(&config.mode, self.changes);
        let encoder = SyntheticEncoder::new(&config.mode, false);
        let source = Pipeline::new(capture, encoder, &config.mode);
        Ok((screen, Box::new(source)))
    }
}

/// Decodes and counts. All its sinks share `presenter`.
#[derive(Debug, Clone, Default)]
pub struct SyntheticViewer {
    pub presenter: CountingPresenter,
}

impl DisplayViewer for SyntheticViewer {
    fn decoders(&self) -> Vec<CodecCaps> {
        vec![CAPS]
    }

    fn open(
        &self,
        _config: &StreamConfig,
        _monitor: &ScreenInfo,
        _title: &str,
    ) -> Result<Box<dyn VideoSink>> {
        let player = Player::new(SyntheticDecoder::default(), self.presenter.clone());
        Ok(Box::new(player))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::negotiate;

    /// Through the traits the node uses.
    #[test]
    fn host_and_viewer_play_a_display_until_it_is_still() {
        let mut host: Box<dyn DisplayHost> = Box::new(SyntheticHost { changes: Some(3) });
        let viewer = SyntheticViewer::default();
        let presenter = viewer.presenter.clone();
        let viewer: Box<dyn DisplayViewer> = Box::new(viewer);
        let mode = DisplayMode {
            width: 320,
            height: 200,
            refresh_mhz: 500_000,
            scale_milli: 1000,
        };
        let (codec, chroma) = negotiate(&host.encoders(), &viewer.decoders(), &mode).unwrap();
        let config = StreamConfig {
            codec,
            chroma,
            mode,
            max_bitrate_kbps: 5_000,
        };
        let target = DisplayTarget::Virtual(mode);
        let (screen, mut source) = host.open(&target, &config, 1).unwrap();
        assert_eq!((screen.width, screen.height), (320, 200));
        let mut sink = viewer.open(&config, &screen, "test").unwrap();
        let mut request = EncodeRequest {
            frame: 0,
            bitrate_kbps: 5_000,
            refresh: Refresh::Keyframe,
            acked: None,
        };
        while let Some(frame) = source.next(&request).unwrap() {
            let frame = EncodedFrame {
                frame: request.frame,
                capture: Duration::ZERO,
                reference: frame.encoded.reference,
                data: frame.encoded.data,
            };
            assert!(sink.decode(&frame).unwrap());
            assert_eq!(sink.present().unwrap(), Presented::Shown);
            request.frame += 1;
            request.refresh = Refresh::None;
        }
        // Three changes and ten refinements of the last one.
        assert_eq!(presenter.shown(), 13);
    }
}
