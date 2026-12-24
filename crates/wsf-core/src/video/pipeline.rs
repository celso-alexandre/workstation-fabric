//! The adapter traits (D30) and the two types that join them: [`Pipeline`]
//! (capture and encoder) and [`Player`] (decoder and presenter). Frames are
//! surfaces whose type only the adapter knows.

use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::send::{EncodeRequest, Refresh};
use super::stats::PlayStats;
use super::{CodecCaps, DisplayMode, EncodedFrame, ReadyFrame, StreamConfig};
use crate::protocol::ScreenInfo;
use crate::{Error, Result};

/// How often an unchanged picture is encoded again so that it becomes sharp.
const STILL_REFINEMENTS: u32 = 10;
/// Without frames for this long the last picture is shown again: only that
/// tells whether the window is still open.
pub const STILL_PRESENT: Duration = Duration::from_millis(500);

#[derive(Debug)]
pub struct Captured<F> {
    pub frame: F,
    /// When the picture was taken.
    pub at: Instant,
}

pub trait Capture {
    type Frame;

    /// Waits at most `timeout` for a change. `None`: nothing changed. A camera,
    /// where every picture is new, may wait longer than a late one takes.
    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Captured<Self::Frame>>>;

    /// Where the captured screen is now in this device's pointer units, for
    /// adapters that notice when it moves.
    fn screen(&self) -> Option<ScreenInfo> {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Encoded {
    pub data: Vec<u8>,
    /// The frame it predicts from; `None` for a keyframe.
    pub reference: Option<u32>,
}

pub trait Encoder {
    type Frame;

    /// `None`: the encoder skipped the frame.
    fn encode(&mut self, frame: &Self::Frame, request: &EncodeRequest) -> Result<Option<Encoded>>;
}

/// An encoded frame with its capture time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFrame {
    /// For an unchanged picture encoded again: when that started.
    pub captured: Instant,
    pub encoded: Encoded,
}

/// What the node streams from. Runs on its own thread.
pub trait VideoSource: Send {
    /// Waits at most one frame interval, a camera a little longer. `None`:
    /// nothing to send.
    fn next(&mut self, request: &EncodeRequest) -> Result<Option<SourceFrame>>;

    /// See [`Capture::screen`].
    fn screen(&self) -> Option<ScreenInfo> {
        None
    }
}

pub struct Pipeline<C: Capture, E> {
    capture: C,
    encoder: E,
    frame_interval: Duration,
    /// The latest picture and how often it was encoded unchanged.
    last: Option<(C::Frame, u32)>,
}

impl<C: Capture, E> Pipeline<C, E> {
    pub fn new(capture: C, encoder: E, mode: &DisplayMode) -> Pipeline<C, E> {
        Pipeline {
            capture,
            encoder,
            frame_interval: mode.frame_interval(),
            last: None,
        }
    }
}

impl<C, E> VideoSource for Pipeline<C, E>
where
    C: Capture<Frame: Send> + Send,
    E: Encoder<Frame = C::Frame> + Send,
{
    fn next(&mut self, request: &EncodeRequest) -> Result<Option<SourceFrame>> {
        let new = self.capture.next_frame(self.frame_interval)?;
        let changed_at = new.map(|new| {
            self.last = Some((new.frame, 0));
            new.at
        });
        let Some((frame, again)) = &mut self.last else {
            return Ok(None);
        };
        let captured = match changed_at {
            Some(at) => at,
            None if *again < STILL_REFINEMENTS || request.refresh != Refresh::None => {
                *again += 1;
                Instant::now()
            }
            None => return Ok(None),
        };
        let encoded = self.encoder.encode(frame, request)?;
        Ok(encoded.map(|encoded| SourceFrame { captured, encoded }))
    }

    fn screen(&self) -> Option<ScreenInfo> {
        self.capture.screen()
    }
}

pub trait Decoder {
    type Frame;

    /// `None`: no picture to show for this frame.
    fn decode(&mut self, frame: &EncodedFrame) -> Result<Option<Self::Frame>>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presented {
    Shown,
    /// The window is gone. The display opens again when it can.
    Closed,
    /// The window was closed on purpose, and the display ends with it. `forget`: for good, as
    /// with `unview`. Otherwise the next start shows it again: a desktop closes every window at
    /// the end of its session, and says no more than when the user closes one.
    Dismissed {
        forget: bool,
    },
}

pub trait Presenter {
    type Frame;

    fn present(&mut self, frame: &Self::Frame) -> Result<Presented>;
    /// Handles the window's events while there is no picture yet.
    fn poll(&mut self) -> Result<Presented> {
        Ok(Presented::Shown)
    }
    /// See [`VideoSink::repeat_after`].
    fn repeat_after(&self) -> Duration {
        STILL_PRESENT
    }
}

/// What the node plays into. Runs on its own thread.
pub trait VideoSink: Send {
    /// Decodes a frame. Returns whether there is a new picture to present.
    fn decode(&mut self, frame: &EncodedFrame) -> Result<bool>;
    /// Shows the picture decoded last.
    fn present(&mut self) -> Result<Presented>;
    /// Without frames for this long the last picture is shown again.
    fn repeat_after(&self) -> Duration {
        STILL_PRESENT
    }
}

pub struct Player<D: Decoder, P> {
    decoder: D,
    presenter: P,
    picture: Option<D::Frame>,
}

impl<D: Decoder, P> Player<D, P> {
    pub fn new(decoder: D, presenter: P) -> Player<D, P> {
        Player {
            decoder,
            presenter,
            picture: None,
        }
    }
}

impl<D, P> VideoSink for Player<D, P>
where
    D: Decoder<Frame: Send> + Send,
    P: Presenter<Frame = D::Frame> + Send,
{
    fn decode(&mut self, frame: &EncodedFrame) -> Result<bool> {
        let Some(picture) = self.decoder.decode(frame)? else {
            return Ok(false);
        };
        self.picture = Some(picture);
        Ok(true)
    }

    fn present(&mut self) -> Result<Presented> {
        match &self.picture {
            Some(picture) => self.presenter.present(picture),
            None => self.presenter.poll(),
        }
    }

    fn repeat_after(&self) -> Duration {
        self.presenter.repeat_after()
    }
}

/// The loop of the viewer's playing thread: decodes every frame in order and
/// shows it at its time, unless the next one is already due. `start` is the
/// zero of the stream clock. After a decode error it calls `failed` with the
/// frame number, for [`Receiver::decode_failed`](super::Receiver::decode_failed),
/// and skips to the next keyframe. Returns when the channel or the window is
/// closed, or with the presenter's error.
pub fn play(
    sink: &mut dyn VideoSink,
    frames: &mpsc::Receiver<ReadyFrame>,
    start: Instant,
    stats: &Mutex<PlayStats>,
    mut failed: impl FnMut(u32),
) -> Result<()> {
    let stats = || stats.lock().unwrap_or_else(|e| e.into_inner());
    let mut broken = false;
    let mut last_shown: Option<Duration> = None;
    let mut next: Option<ReadyFrame> = None;
    loop {
        let ready = match next.take() {
            Some(ready) => ready,
            None => match frames.recv_timeout(sink.repeat_after()) {
                Ok(ready) => ready,
                Err(mpsc::RecvTimeoutError::Timeout) => match sink.present()? {
                    Presented::Shown => continue,
                    Presented::Closed => break,
                    Presented::Dismissed { forget } => return Err(Error::WindowClosed { forget }),
                },
                Err(_) => break,
            },
        };
        if broken && ready.frame.reference.is_some() {
            continue;
        }
        let new_picture = match sink.decode(&ready.frame) {
            Ok(new) => new,
            Err(e) => {
                tracing::debug!("cannot decode frame {}: {e}", ready.frame.frame);
                broken = true;
                failed(ready.frame.frame);
                continue;
            }
        };
        broken = false;
        let decoded = start.elapsed();
        stats().decode.push(decoded.saturating_sub(ready.completed));
        if !new_picture {
            continue;
        }
        std::thread::sleep(ready.present_at.saturating_sub(decoded));
        next = frames.try_recv().ok();
        if let Some(next) = &next
            && next.present_at <= start.elapsed()
        {
            stats().skipped += 1;
            continue;
        }
        match sink.present()? {
            Presented::Shown => {}
            Presented::Closed => break,
            Presented::Dismissed { forget } => return Err(Error::WindowClosed { forget }),
        }
        let shown = start.elapsed();
        let mut stats = stats();
        stats.shown += 1;
        stats.present.push(shown.saturating_sub(decoded));
        if let Some(last) = last_shown.replace(shown) {
            stats.interval.push(shown.saturating_sub(last));
        }
    }
    Ok(())
}

/// A virtual display. Dropping it removes the display.
pub trait VirtualDisplay: Send {
    fn screen(&self) -> Result<ScreenInfo>;
}

pub trait VirtualDisplayDriver {
    type Display: VirtualDisplay;

    /// `key` identifies the display to the OS, so that it finds its place in
    /// the arrangement again.
    fn create(&mut self, key: u64, mode: &DisplayMode) -> Result<Self::Display>;
}

/// What a stream shows. On the wire; append new variants only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DisplayTarget {
    /// A virtual display of this mode.
    Virtual(DisplayMode),
    /// An existing screen of the source.
    Screen(ScreenInfo),
    /// The source's camera. Minor version 6: asked only of a peer for which
    /// [`camera_supported`](crate::protocol::camera_supported) holds.
    Camera,
}

/// Opens sources: the part of a platform that streams displays.
pub trait DisplayHost: Send {
    fn encoders(&self) -> Vec<CodecCaps>;
    /// Whether virtual displays can be created.
    fn can_extend(&self) -> bool;
    /// Pixel size and refresh rate of an existing screen.
    fn mode(&self, screen: &ScreenInfo) -> Result<DisplayMode>;
    /// Returns the screen that is streamed and its source. `key` is the key
    /// of a virtual display, see [`DisplayPool`](super::DisplayPool).
    fn open(
        &mut self,
        target: &DisplayTarget,
        config: &StreamConfig,
        key: u64,
    ) -> Result<(ScreenInfo, Box<dyn VideoSource>)>;
}

/// A virtual display of the monitor's size at 60 Hz: shown one to one where
/// screens are measured in pixels, as on Windows.
pub fn monitor_mode(monitor: &ScreenInfo) -> DisplayMode {
    DisplayMode {
        width: monitor.width,
        height: monitor.height,
        refresh_mhz: 60_000,
        scale_milli: 1000,
    }
}

/// Opens sinks: the part of a platform that shows displays.
/// Shared, so that asking for modes never waits for a window that opens.
pub trait DisplayViewer: Send + Sync {
    fn decoders(&self) -> Vec<CodecCaps>;
    /// The virtual display that `monitor` shows one to one: its size in
    /// pixels, which differs from its size in pointer units where those are
    /// logical (Wayland, macOS).
    fn native_mode(&self, monitor: &ScreenInfo) -> DisplayMode {
        monitor_mode(monitor)
    }
    /// Opens a window that covers `monitor`. The node opens one at a time.
    fn open(
        &self,
        config: &StreamConfig,
        monitor: &ScreenInfo,
        title: &str,
    ) -> Result<Box<dyn VideoSink>>;
    /// As [`open`](Self::open), with a bar of `bar` percent of its usual size to minimize,
    /// restore and close the window, 0 for none. An adapter without a bar ignores it.
    fn open_with_bar(
        &self,
        config: &StreamConfig,
        monitor: &ScreenInfo,
        title: &str,
        _bar: u16,
    ) -> Result<Box<dyn VideoSink>> {
        self.open(config, monitor, title)
    }
}

/// Opens this device's camera for a peer.
pub trait CameraHost: Send {
    fn encoders(&self) -> Vec<CodecCaps>;
    /// The size and rate of its pictures, without turning it on. `None`:
    /// there is no camera.
    fn mode(&self) -> Result<Option<DisplayMode>>;
    /// Turns the camera on. Dropping the source turns it off before the drop
    /// returns.
    fn open(&mut self, config: &StreamConfig) -> Result<Box<dyn VideoSource>>;
}

/// Whether there is a virtual camera that call apps can pick.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VirtualCameraState {
    Ready,
    /// The program that brings it can be installed.
    NotInstalled,
    /// Not on this device, with the reason in plain words.
    Unsupported(String),
}

impl Default for VirtualCameraState {
    fn default() -> VirtualCameraState {
        VirtualCameraState::Unsupported("not available on this device".into())
    }
}

impl std::fmt::Display for VirtualCameraState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VirtualCameraState::Ready => f.write_str("ready"),
            VirtualCameraState::NotInstalled => f.write_str("not installed"),
            VirtualCameraState::Unsupported(why) => write!(f, "unsupported ({why})"),
        }
    }
}

/// Feeds the camera of a peer to the virtual camera of this device.
pub trait VirtualCamera: Send + Sync {
    /// Asked for every snapshot, so it must be cheap.
    fn state(&self) -> VirtualCameraState;
    /// The reason in plain words if opening it now would fail. Asked before
    /// the peer is, so that its camera does not turn on for nothing.
    fn check(&self) -> Result<()>;
    /// Bounds the size that a peer may send.
    fn decoders(&self) -> Vec<CodecCaps>;
    fn open(&self, config: &StreamConfig) -> Result<Box<dyn VideoSink>>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::{Recovery, SyntheticDecoder, SyntheticEncoder};

    const MODE: DisplayMode = DisplayMode {
        width: 640,
        height: 480,
        refresh_mhz: 60_000,
        scale_milli: 1000,
    };

    fn request(frame: u32, refresh: Refresh) -> EncodeRequest {
        EncodeRequest {
            frame,
            bitrate_kbps: 1_000,
            refresh,
            acked: None,
        }
    }

    fn numbered(frame: u32, encoded: Encoded) -> EncodedFrame {
        EncodedFrame {
            frame,
            capture: Duration::ZERO,
            reference: encoded.reference,
            data: encoded.data,
        }
    }

    /// Pictures 1 to 3, then nothing changes.
    struct ThreeChanges(u32);

    impl Capture for ThreeChanges {
        type Frame = u32;

        fn next_frame(&mut self, _: Duration) -> Result<Option<Captured<u32>>> {
            if self.0 == 3 {
                return Ok(None);
            }
            self.0 += 1;
            let at = Instant::now();
            Ok(Some(Captured { frame: self.0, at }))
        }
    }

    #[test]
    fn a_still_picture_is_refined_ten_times_and_on_refresh() {
        let encoder = SyntheticEncoder::new(&MODE, false);
        let mut source = Pipeline::new(ThreeChanges(0), encoder, &MODE);
        let mut decoder = SyntheticDecoder::default();
        let mut pictures = Vec::new();
        let mut next = |refresh| {
            let number = pictures.len() as u32;
            let Some(frame) = source.next(&request(number, refresh)).unwrap() else {
                return false;
            };
            let frame = numbered(number, frame.encoded);
            pictures.extend(decoder.decode(&frame).unwrap());
            true
        };
        while next(Refresh::None) {}
        assert!(next(Refresh::From(5)));
        assert!(!next(Refresh::None));
        let mut expected = vec![1, 2];
        expected.extend([3; 1 + 10 + 1]);
        assert_eq!(pictures, expected);
    }

    /// Records the pictures it shows; closed after that many.
    struct Screen<'a> {
        shown: &'a Mutex<Vec<u32>>,
        closed_after: usize,
    }

    impl Presenter for Screen<'_> {
        type Frame = u32;

        fn present(&mut self, picture: &u32) -> Result<Presented> {
            let mut shown = self.shown.lock().unwrap();
            if shown.len() == self.closed_after {
                return Ok(Presented::Closed);
            }
            shown.push(*picture);
            Ok(Presented::Shown)
        }
    }

    /// Plays frames 0 to 7 (6 is a keyframe) showing pictures 0, 10, 20 and
    /// so on, all of them late. Returns the pictures shown, the frames that
    /// failed and the number of skipped ones.
    fn play_late(damaged: Option<u32>, closed_after: usize) -> (Vec<u32>, Vec<u32>, u32) {
        let mut encoder = SyntheticEncoder::new(&MODE, false);
        let (tx, rx) = mpsc::channel();
        for n in 0..8 {
            let refresh = if n == 6 {
                Refresh::Keyframe
            } else {
                Refresh::None
            };
            let encoded = encoder.encode(&(n * 10), &request(n, refresh));
            let mut frame = numbered(n, encoded.unwrap().unwrap());
            if damaged == Some(n) {
                frame.data[20] ^= 1;
            }
            let ready = ReadyFrame {
                frame,
                present_at: Duration::ZERO,
                first_packet: Duration::ZERO,
                completed: Duration::ZERO,
                recovered: Recovery::None,
            };
            tx.send(ready).unwrap();
        }
        drop(tx);
        let shown = Mutex::new(Vec::new());
        let stats = Mutex::new(PlayStats::default());
        let mut failed = Vec::new();
        let screen = Screen {
            shown: &shown,
            closed_after,
        };
        let mut player = Player::new(SyntheticDecoder::default(), screen);
        play(&mut player, &rx, Instant::now(), &stats, |f| failed.push(f)).unwrap();
        let skipped = stats.lock().unwrap().skipped;
        (shown.into_inner().unwrap(), failed, skipped)
    }

    #[test]
    fn of_late_frames_only_the_latest_is_shown() {
        assert_eq!(play_late(None, 9), (vec![70], vec![], 7));
        assert_eq!(play_late(None, 0), (vec![], vec![], 7));
    }

    #[test]
    fn a_window_closed_over_a_still_picture_ends_the_loop() {
        struct Closed;
        impl VideoSink for Closed {
            fn decode(&mut self, _: &EncodedFrame) -> Result<bool> {
                Ok(true)
            }
            fn present(&mut self) -> Result<Presented> {
                Ok(Presented::Closed)
            }
        }
        // The source has nothing new, but the stream goes on.
        let (_frames, queue) = mpsc::channel();
        let stats = Mutex::new(PlayStats::default());
        play(&mut Closed, &queue, Instant::now(), &stats, |_| {}).unwrap();
        assert_eq!(stats.lock().unwrap().shown, 0);
    }

    #[test]
    fn a_sink_chooses_how_soon_a_still_picture_is_shown_again() {
        struct Impatient(u32);
        impl VideoSink for Impatient {
            fn decode(&mut self, _: &EncodedFrame) -> Result<bool> {
                Ok(true)
            }
            fn present(&mut self) -> Result<Presented> {
                self.0 += 1;
                Ok(match self.0 {
                    4 => Presented::Closed,
                    _ => Presented::Shown,
                })
            }
            fn repeat_after(&self) -> Duration {
                Duration::from_millis(10)
            }
        }
        let (_frames, queue) = mpsc::channel();
        let stats = Mutex::new(PlayStats::default());
        let start = Instant::now();
        play(&mut Impatient(0), &queue, start, &stats, |_| {}).unwrap();
        // Four times at the usual pace take two seconds.
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_decode_error_is_reported_once_and_skips_to_the_keyframe() {
        // 0 to 2 and 6 are skipped as late, 4 and 5 are not decoded.
        assert_eq!(play_late(Some(3), 9), (vec![70], vec![3], 4));
    }
}
