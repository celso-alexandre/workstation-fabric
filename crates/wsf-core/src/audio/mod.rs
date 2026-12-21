//! Audio streaming without I/O: Opus frames and their datagrams, the jitter
//! buffer, drift compensation, the resampler, the mixer and the thread that
//! plays it, the adapter traits and synthetic adapters. See
//! `docs/PROTOCOL.md` ("Audio streams") and `docs/DECISIONS.md` D48 to D53.
//!
//! The *source* captures one of its sounds (system audio or the microphone),
//! the *listener* plays it. Streams run at 48 kHz in 10 ms frames. Times are
//! `Duration`s on a monotonic clock of the local device; the two devices'
//! clocks are never compared directly.

mod codec;
mod drift;
mod gaps;
mod jitter;
mod mixer;
mod packet;
mod play;
mod resample;
mod ring;
mod send;
#[cfg(test)]
mod sim;
mod synthetic;

use std::time::Duration;

use serde::{Deserialize, Serialize};

pub use codec::{Decoder, Encoder, MAX_PACKET, toc_ok};
pub use drift::{DriftController, KI, KP, MAX_CORRECTION, SMOOTHING};
pub use gaps::Gaps;
pub use jitter::{JitterBuffer, JitterStats, Playout};
pub use mixer::{Mixer, TrackStats, gain};
pub use packet::{ArrivalLimit, AudioDatagram, AudioFeedback, FEEDBACK_INTERVAL, MAX_DATAGRAM};
pub use play::{POLL, PlayRing, Playback, Renderer};
pub use resample::Resampler;
pub use ring::Ring;
pub use send::{AudioSender, SenderStats};
pub use synthetic::{AudioCounters, SyntheticAudioHost, TONE_AMPLITUDE};

use crate::{Error, Result};

/// The stream's sample rate.
pub const SAMPLE_RATE: u32 = 48_000;
/// Samples per channel in one frame.
pub const FRAME_SAMPLES: usize = 480;
/// The length of one frame.
pub const FRAME: Duration = Duration::from_millis(10);

/// What a listener asks to hear. On the wire; append new variants only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioSource {
    /// What the device plays, except what `wsf` plays itself.
    System,
    Microphone,
}

impl AudioSource {
    /// The word of the console: `audio` or `microphone`.
    pub fn word(self) -> &'static str {
        match self {
            AudioSource::System => "audio",
            AudioSource::Microphone => "microphone",
        }
    }
}

impl std::str::FromStr for AudioSource {
    type Err = Error;

    fn from_str(s: &str) -> Result<AudioSource> {
        match s {
            "audio" => Ok(AudioSource::System),
            "microphone" => Ok(AudioSource::Microphone),
            _ => Err(Error::Config(format!(
                "unknown audio source {s:?}; use audio or microphone"
            ))),
        }
    }
}

/// "sound" or "microphone", for sentences.
impl std::fmt::Display for AudioSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            AudioSource::System => "sound",
            AudioSource::Microphone => "microphone",
        })
    }
}

/// The echo guard (D53): whether playing `heard` of a peer while sending it
/// `sent` of this device could make a loop. Only microphones hear what a
/// device plays; system audio leaves out what `wsf` plays.
pub fn loops(heard: AudioSource, sent: AudioSource) -> bool {
    heard == AudioSource::Microphone && sent == AudioSource::Microphone
}

/// Where a listener plays a sound of a peer (D51).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Destination {
    /// The default output.
    #[default]
    Speakers,
    /// An input device that other apps of this device can pick.
    VirtualMicrophone,
}

impl Destination {
    pub const ALL: [Destination; 2] = [Destination::Speakers, Destination::VirtualMicrophone];

    /// The word of the console: `speakers` or `virtual-mic`.
    pub fn word(self) -> &'static str {
        match self {
            Destination::Speakers => "speakers",
            Destination::VirtualMicrophone => "virtual-mic",
        }
    }
}

impl std::str::FromStr for Destination {
    type Err = Error;

    fn from_str(s: &str) -> Result<Destination> {
        match s {
            "speakers" => Ok(Destination::Speakers),
            "virtual-mic" => Ok(Destination::VirtualMicrophone),
            _ => Err(Error::Config(format!(
                "unknown destination {s:?}; use speakers or virtual-mic"
            ))),
        }
    }
}

/// "the speakers" or "the virtual microphone", for sentences.
impl std::fmt::Display for Destination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Destination::Speakers => "the speakers",
            Destination::VirtualMicrophone => "the virtual microphone",
        })
    }
}

/// Whether this device has a virtual microphone that sounds of peers can be
/// played into (D51).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VirtualMicrophone {
    Ready,
    /// It can be installed (the macOS plug-in, later).
    NotInstalled,
    /// Not on this device, with the reason in plain words.
    Unsupported(String),
}

impl Default for VirtualMicrophone {
    fn default() -> VirtualMicrophone {
        VirtualMicrophone::Unsupported("not available on this device".into())
    }
}

impl std::fmt::Display for VirtualMicrophone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VirtualMicrophone::Ready => f.write_str("ready"),
            VirtualMicrophone::NotInstalled => f.write_str("not installed"),
            VirtualMicrophone::Unsupported(why) => write!(f, "unsupported ({why})"),
        }
    }
}

/// On the wire; append new variants only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioCodec {
    Opus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioConfig {
    pub codec: AudioCodec,
    pub channels: u8,
    pub bitrate_kbps: u32,
    pub frame_ms: u8,
}

impl AudioConfig {
    /// System audio in stereo at 128 kbit/s, the microphone in mono at
    /// 64 kbit/s (D48).
    pub fn for_source(source: AudioSource) -> AudioConfig {
        let (channels, bitrate_kbps) = match source {
            AudioSource::System => (2, 128),
            AudioSource::Microphone => (1, 64),
        };
        AudioConfig {
            codec: AudioCodec::Opus,
            channels,
            bitrate_kbps,
            frame_ms: 10,
        }
    }

    /// What a listener plays: Opus, one or two channels, 10 ms frames, 6 to
    /// 510 kbit/s.
    pub fn is_valid(&self) -> bool {
        self.codec == AudioCodec::Opus
            && (1..=2).contains(&self.channels)
            && self.frame_ms == 10
            && (6..=510).contains(&self.bitrate_kbps)
    }
}

/// The format of a device: samples per second and channels, interleaved f32.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioFormat {
    pub rate: u32,
    pub channels: u16,
}

impl AudioFormat {
    /// 8 to 384 kHz, 1 to 32 channels.
    pub fn is_valid(&self) -> bool {
        (8_000..=384_000).contains(&self.rate) && (1..=32).contains(&self.channels)
    }
}

/// Gets every chunk of a capture, interleaved, on the adapter's thread.
pub type CaptureFn = Box<dyn FnMut(AudioFormat, &[f32]) + Send>;
/// Fills every buffer of an output, interleaved, on the adapter's thread.
pub type OutputFn = Box<dyn FnMut(AudioFormat, &mut [f32]) + Send>;
/// Called at most once, on any thread, when a stream stops by itself, as when
/// its device disappears.
pub type FailedFn = Box<dyn FnOnce(Error) + Send>;
/// A running capture or output. Dropping it stops it; no callback runs after
/// the drop has returned. Dropping may block.
pub type AudioStream = Box<dyn Send>;

/// The part of a platform that captures and plays audio. Shared, so that the
/// node opens captures and its output from any thread.
pub trait AudioHost: Send + Sync {
    /// The sources it can capture. A source it cannot keep apart from what
    /// `wsf` plays is not offered (no loops).
    fn sources(&self) -> Vec<AudioSource>;
    /// Starts capturing `source` in the device's format.
    ///
    /// A capture delivers continuously at its device's rate, because the
    /// source numbers its frames by the samples it captured: a gap that is
    /// not filled makes every later frame late at the listener. When the
    /// device gives nothing for longer than one period (WASAPI loopback while
    /// nothing plays, a stalled tap), the capture delivers silence for the
    /// time that passed on its own clock, as the device would have; a packet
    /// marked silent is silence of its length, and frames the device reports
    /// as skipped are silence too. [`Gaps`] does the arithmetic.
    fn capture(
        &self,
        source: AudioSource,
        chunk: CaptureFn,
        failed: FailedFn,
    ) -> Result<AudioStream>;
    /// Starts playing what `fill` gives, in the device's format.
    fn output(&self, fill: OutputFn, failed: FailedFn) -> Result<AudioStream>;
    /// Whether [`AudioHost::open_virtual_microphone`] can work here.
    fn virtual_microphone(&self) -> VirtualMicrophone {
        VirtualMicrophone::default()
    }
    /// Starts the virtual microphone: an input device that other apps can
    /// pick, which plays what `fill` gives, as an output does.
    fn open_virtual_microphone(&self, fill: OutputFn, failed: FailedFn) -> Result<AudioStream> {
        let _ = (fill, failed);
        Err(Error::Unsupported("the virtual microphone".into()))
    }
}

/// Interleaved samples from `from` channels to `to` channels: mono goes to
/// every channel, stereo to mono is averaged, other channels are dropped or
/// silent.
pub fn remix(input: &[f32], from: usize, to: usize, output: &mut Vec<f32>) {
    output.clear();
    for frame in input.chunks_exact(from) {
        match (from, to) {
            (from, to) if from == to => output.extend_from_slice(frame),
            (1, to) => output.extend(std::iter::repeat_n(frame[0], to)),
            (from, 1) => output.push(frame[..from.min(2)].iter().sum::<f32>() / from.min(2) as f32),
            (from, to) => {
                let kept = from.min(to);
                output.extend_from_slice(&frame[..kept]);
                output.extend(std::iter::repeat_n(0.0, to - kept));
            }
        }
    }
}

/// The sine of `cycles` per sample fitted to `signal` (amplitude and phase):
/// its amplitude, and the ratio of its power to the rest in dB.
#[cfg(test)]
pub(crate) fn sine_fit(signal: &[f32], cycles: f64) -> (f64, f64) {
    let w = std::f64::consts::TAU * cycles;
    let (mut cc, mut ss, mut cs, mut yc, mut ys) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (n, &y) in signal.iter().enumerate() {
        let (s, c) = (w * n as f64).sin_cos();
        let y = f64::from(y);
        cc += c * c;
        ss += s * s;
        cs += c * s;
        yc += y * c;
        ys += y * s;
    }
    let det = cc * ss - cs * cs;
    let a = (yc * ss - ys * cs) / det;
    let b = (ys * cc - yc * cs) / det;
    let (mut fit, mut noise) = (0.0, 0.0);
    for (n, &y) in signal.iter().enumerate() {
        let (s, c) = (w * n as f64).sin_cos();
        let model = a * c + b * s;
        fit += model * model;
        noise += (f64::from(y) - model).powi(2);
    }
    (a.hypot(b), 10.0 * (fit / noise.max(1e-30)).log10())
}

/// The signal to noise ratio of [`sine_fit`], in dB.
#[cfg(test)]
pub(crate) fn sine_snr_db(signal: &[f32], cycles: f64) -> f64 {
    sine_fit(signal, cycles).1
}

/// The frequency of the sine in `signal`, in cycles per sample, searched
/// within 1 % of `near`.
#[cfg(test)]
pub(crate) fn sine_cycles(signal: &[f32], near: f64) -> f64 {
    let (mut low, mut high) = (near * 0.99, near * 1.01);
    for _ in 0..60 {
        let (a, b) = (low + (high - low) / 3.0, high - (high - low) / 3.0);
        if sine_snr_db(signal, a) < sine_snr_db(signal, b) {
            low = a;
        } else {
            high = b;
        }
    }
    (low + high) / 2.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configs_and_formats_have_limits() {
        for source in [AudioSource::System, AudioSource::Microphone] {
            assert!(AudioConfig::for_source(source).is_valid());
            assert_eq!(source.word().parse::<AudioSource>().unwrap(), source);
        }
        let good = AudioConfig::for_source(AudioSource::System);
        for bad in [
            AudioConfig {
                channels: 0,
                ..good
            },
            AudioConfig {
                channels: 3,
                ..good
            },
            AudioConfig {
                frame_ms: 20,
                ..good
            },
            AudioConfig {
                bitrate_kbps: 511,
                ..good
            },
            AudioConfig {
                bitrate_kbps: 5,
                ..good
            },
        ] {
            assert!(!bad.is_valid(), "{bad:?}");
        }
        assert!("system".parse::<AudioSource>().is_err());
    }

    /// Only a microphone heard and a microphone sent make a loop.
    #[test]
    fn only_two_microphones_make_a_loop() {
        use AudioSource::{Microphone, System};
        assert!(loops(Microphone, Microphone));
        assert!(!loops(Microphone, System));
        assert!(!loops(System, Microphone));
        assert!(!loops(System, System));
        for to in Destination::ALL {
            assert_eq!(to.word().parse::<Destination>().unwrap(), to);
        }
        assert!("speaker".parse::<Destination>().is_err());
    }

    #[test]
    fn remix_maps_channels() {
        let mut out = Vec::new();
        remix(&[0.5, -0.5], 1, 2, &mut out);
        assert_eq!(out, [0.5, 0.5, -0.5, -0.5]);
        remix(&[1.0, 0.0, 0.2, 0.4], 2, 1, &mut out);
        assert_eq!(out, [0.5, 0.3]);
        remix(&[1.0, 2.0, 3.0], 3, 2, &mut out);
        assert_eq!(out, [1.0, 2.0]);
        remix(&[1.0, 2.0], 2, 4, &mut out);
        assert_eq!(out, [1.0, 2.0, 0.0, 0.0]);
        remix(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0], 3, 1, &mut out);
        assert_eq!(out, [1.5, 4.5]);
    }

    #[test]
    fn the_snr_helper_finds_noise_and_frequency() {
        let cycles = 1000.0 / 48_000.0;
        let sine: Vec<f32> = (0..4800)
            .map(|n| (std::f64::consts::TAU * cycles * n as f64 + 0.3).sin() as f32)
            .collect();
        assert!(sine_snr_db(&sine, cycles) > 120.0);
        let noisy: Vec<f32> = (sine.iter().enumerate())
            .map(|(n, s)| s + if n % 2 == 0 { 0.01 } else { -0.01 })
            .collect();
        let snr = sine_snr_db(&noisy, cycles);
        assert!((snr - 37.0).abs() < 0.5, "{snr}");
        let found = sine_cycles(&sine, cycles * 1.005);
        assert!((found / cycles - 1.0).abs() < 1e-6, "{found}");
    }
}
