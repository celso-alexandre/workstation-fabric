//! Playback through a thread of `wsf` (D52): the thread decodes, resamples
//! and mixes with [`Mixer::fill`] into a [`Ring`]; the device's callback only
//! copies from it, without a lock, an allocation, a wake or a call into the
//! OS. On a shortfall the callback plays zeros and counts a gap.
//!
//! The callback publishes the format it was called with and the size of its
//! last request through atomics. When the format changes, what the ring holds
//! is dropped for as much silence, and the thread renders in the new format;
//! until it has, the callback plays silence that is not counted as a gap.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::{AudioFormat, FailedFn, Mixer, OutputFn, Ring};
use crate::{Error, Result};

/// How often the thread tops the ring up. `std::thread::sleep` keeps this on
/// Windows (high-resolution waitable timers since Rust 1.75), macOS and
/// Linux.
pub const POLL: Duration = Duration::from_millis(5);
/// The least the ring keeps, whatever the device asks for at once.
const MIN_FILL: Duration = Duration::from_millis(20);
/// Samples the ring can hold: 2.7 s of 48 kHz stereo. Formats so large that
/// their target does not fit keep the ring full instead.
const CAPACITY: usize = 1 << 18;

/// A format as one number; 0 is none.
fn key(format: AudioFormat) -> u64 {
    (u64::from(format.rate) << 16) | u64::from(format.channels)
}

fn format_of(key: u64) -> Option<AudioFormat> {
    let format = AudioFormat {
        rate: u32::try_from(key >> 16).ok()?,
        channels: (key & 0xffff) as u16,
    };
    format.is_valid().then_some(format)
}

/// The frames the ring keeps for a device that asks for `request` frames at
/// once: two requests and two polls, at least 20 ms. Between two refills a
/// poll passes, and the callbacks of that time take up to a poll's frames
/// plus one request (one may fall just after a refill); one request must be
/// left for the call just before the next refill; a second poll covers a
/// thread that wakes a poll late. 20 ms covers a longer delay for devices
/// that ask little at once. Named constants, to tune on hardware.
fn target(rate: u32, request: usize) -> usize {
    let frames = |d: Duration| (d.as_secs_f64() * f64::from(rate)).ceil() as usize;
    (2 * request + frames(2 * POLL)).max(frames(MIN_FILL))
}

/// What the playback thread and the device's callback share.
pub struct PlayRing {
    ring: Ring,
    /// The format of the callback's last call.
    wanted: AtomicU64,
    /// The format of what the ring holds.
    ready: AtomicU64,
    /// Frames of the callback's last request.
    request: AtomicUsize,
    gaps: AtomicU64,
}

impl Default for PlayRing {
    fn default() -> PlayRing {
        PlayRing {
            ring: Ring::new(CAPACITY),
            wanted: AtomicU64::new(0),
            ready: AtomicU64::new(0),
            request: AtomicUsize::new(0),
            gaps: AtomicU64::new(0),
        }
    }
}

impl PlayRing {
    /// The device's callback: what the ring holds, then zeros and a gap if
    /// that was not enough.
    pub fn play(&self, format: AudioFormat, out: &mut [f32]) {
        if !format.is_valid() {
            out.fill(0.0);
            return;
        }
        let key = key(format);
        if self.wanted.load(Ordering::Relaxed) != key {
            self.wanted.store(key, Ordering::Release);
        }
        let frames = out.len() / usize::from(format.channels);
        self.request.store(frames, Ordering::Relaxed);
        if self.ready.load(Ordering::Acquire) != key {
            out.fill(0.0);
            return;
        }
        let got = self.ring.pop_into(out);
        if got < out.len() {
            out[got..].fill(0.0);
            self.gaps.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Callbacks that found less than they needed.
    pub fn gaps(&self) -> u64 {
        self.gaps.load(Ordering::Relaxed)
    }
}

/// The thread's side of a [`PlayRing`].
pub struct Renderer {
    ring: Arc<PlayRing>,
    /// The format the ring holds, by key.
    key: u64,
    buffer: Vec<f32>,
}

impl Renderer {
    pub fn new(ring: Arc<PlayRing>) -> Renderer {
        Renderer {
            ring,
            key: 0,
            buffer: Vec::new(),
        }
    }

    /// One step at `now`: drops what the ring holds if the device's format
    /// changed, then renders the frames missing to the target. They play
    /// after what the ring holds, so the mixer renders for `now` plus that:
    /// the jitter buffer's delay and the drift loop keep measuring what the
    /// listener hears.
    pub fn refill(&mut self, now: Duration, mixer: &Mutex<Mixer>) {
        let wanted = self.ring.wanted.load(Ordering::Acquire);
        let Some(format) = format_of(wanted) else {
            return;
        };
        let ring = &self.ring.ring;
        let channels = usize::from(format.channels);
        if wanted != self.key {
            // As much silence in the new format replaces what the ring held, so
            // the mixer goes on from the time it rendered up to. From the time
            // of the refill it would ask for frames it already played, and
            // conceal until the jitter buffer starts again.
            let held = format_of(self.key).map_or(0.0, |old| {
                let frames = ring.len() / usize::from(old.channels);
                frames as f64 / f64::from(old.rate)
            });
            ring.discard();
            self.key = wanted;
            let frames = (held * f64::from(format.rate)).round() as usize;
            self.buffer.clear();
            self.buffer
                .resize(frames.min(ring.capacity() / channels) * channels, 0.0);
            ring.push(&self.buffer);
        }
        let request = self.ring.request.load(Ordering::Relaxed);
        let target = target(format.rate, request).min(ring.capacity() / channels);
        let queued = ring.len() / channels;
        let missing = target.saturating_sub(queued);
        if missing > 0 {
            Mixer::prepare(format);
            self.buffer.resize(missing * channels, 0.0);
            let plays = now + Duration::from_secs_f64(queued as f64 / f64::from(format.rate));
            let mut mixer = mixer.lock().unwrap_or_else(|e| e.into_inner());
            mixer.fill(plays, format, &mut self.buffer);
            drop(mixer);
            ring.push(&self.buffer);
        }
        self.ring.ready.store(self.key, Ordering::Release);
    }
}

/// The thread that renders a mixer for one device. Dropping it stops it.
pub struct Playback {
    ring: Arc<PlayRing>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Playback {
    /// Renders `mixer` on the time of `clock` every [`POLL`], and returns the
    /// callback for the device, which plays what it rendered. A panic on the
    /// thread goes to `failed`.
    pub fn start(
        mixer: Arc<Mutex<Mixer>>,
        clock: Instant,
        failed: FailedFn,
    ) -> Result<(Playback, OutputFn)> {
        let ring = Arc::new(PlayRing::default());
        let stop = Arc::new(AtomicBool::new(false));
        let (stopped, mut renderer) = (stop.clone(), Renderer::new(ring.clone()));
        let thread = std::thread::Builder::new()
            .name("wsf-audio-play".into())
            .spawn(move || {
                let ran = catch_unwind(AssertUnwindSafe(|| {
                    while !stopped.load(Ordering::SeqCst) {
                        renderer.refill(clock.elapsed(), &mixer);
                        std::thread::sleep(POLL);
                    }
                }));
                if ran.is_err() {
                    failed(Error::Audio("a panic while mixing".into()));
                }
            })?;
        let played = ring.clone();
        let fill: OutputFn = Box::new(move |format, out| played.play(format, out));
        let playback = Playback {
            ring,
            stop,
            thread: Some(thread),
        };
        Ok((playback, fill))
    }

    pub fn gaps(&self) -> u64 {
        self.ring.gaps()
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{
        AudioConfig, AudioSource, Encoder, FRAME_SAMPLES, sine_cycles, sine_snr_db,
    };

    const STEREO: AudioFormat = AudioFormat {
        rate: 48_000,
        channels: 2,
    };
    const MS: Duration = Duration::from_millis(1);

    /// A mono track whose frames from number 100 on carry a 1 kHz tone of
    /// amplitude 0.3, silence before; frame `n` arrives at `n` × 10 ms.
    struct Source {
        mixer: Mutex<Mixer>,
        encoder: Encoder,
    }

    impl Source {
        fn new() -> Source {
            let config = AudioConfig::for_source(AudioSource::Microphone);
            let mut mixer = Mixer::default();
            mixer.add(1, &config, 100, false).unwrap();
            Source {
                mixer: Mutex::new(mixer),
                encoder: Encoder::new(&config).unwrap(),
            }
        }

        fn arrive(&mut self, n: u32) {
            let w = std::f32::consts::TAU * 1000.0 / 48_000.0;
            let first = n as usize * FRAME_SAMPLES;
            let level = if n >= 100 { 0.3 } else { 0.0 };
            let pcm: Vec<f32> = (first..first + FRAME_SAMPLES)
                .map(|i| level * (w * i as f32).sin())
                .collect();
            let packet = self.encoder.encode(&pcm).unwrap();
            let now = super::super::FRAME * n;
            self.mixer.lock().unwrap().arrive(1, now, n, &packet, None);
        }
    }

    /// How the device's callback gets its samples in [`run`].
    #[derive(Clone, Copy, PartialEq)]
    enum Via {
        Ring,
        /// The ring, but the thread stalls.
        Stalled,
        /// [`Mixer::fill`] in the callback, as before the ring.
        Direct,
    }

    /// Runs `ms` milliseconds of virtual time from `start`: a frame every
    /// 10 ms, a refill every 5 ms, and a callback of 10 ms in `format` every
    /// 10 ms, after the refill. Returns each callback's time and samples.
    fn run(
        source: &mut Source,
        renderer: &mut Renderer,
        format: AudioFormat,
        (start, ms): (u32, u32),
        via: Via,
    ) -> Vec<(Duration, Vec<f32>)> {
        let mut played = Vec::new();
        for t in start..start + ms {
            let now = MS * t;
            if t % 10 == 0 {
                source.arrive(t / 10);
            }
            if t % 5 == 0 && via == Via::Ring {
                renderer.refill(now, &source.mixer);
            }
            if t % 10 == 0 {
                let mut out = vec![1.0; format.rate as usize / 100 * usize::from(format.channels)];
                match via {
                    Via::Direct => source.mixer.lock().unwrap().fill(now, format, &mut out),
                    _ => renderer.ring.play(format, &mut out),
                }
                played.push((now, out));
            }
        }
        played
    }

    /// How much later than the jitter buffer's delay the tone of frame 100,
    /// which arrives at 1 s, starts to play, in seconds.
    fn late_onset(source: &mut Source, via: Via) -> f64 {
        let mut renderer = Renderer::new(Arc::default());
        let played = run(source, &mut renderer, STEREO, (0, 3000), via);
        let onset = played.iter().find_map(|(at, out)| {
            let first = out.chunks(2).position(|f| f[0].abs() > 0.05)?;
            Some(*at + Duration::from_secs_f64(first as f64 / 48_000.0))
        });
        let latency = onset.expect("the tone played") - Duration::from_secs(1);
        let stats = source.mixer.lock().unwrap().stats(1).unwrap();
        latency.as_secs_f64() - stats.delay.unwrap().as_secs_f64()
    }

    /// The jitter buffer's delay and the drift loop keep measuring what the
    /// listener hears: through the ring the tone starts as long after the
    /// delay as when the callback mixed itself, within the 5 ms between a
    /// refill and the next call. Rendering for the time of the refill instead
    /// of after what the ring holds plays it 20 ms later than that.
    #[test]
    fn the_ring_plays_when_the_mixer_says() {
        let direct = late_onset(&mut Source::new(), Via::Direct);
        let ring = late_onset(&mut Source::new(), Via::Ring);
        assert!((0.0..0.006).contains(&(ring - direct)), "{ring} {direct}");
    }

    /// No gap at the start or while the thread keeps up; a gap for each call
    /// while it stalls.
    #[test]
    fn a_stalled_thread_makes_gaps() {
        let mut source = Source::new();
        let mut renderer = Renderer::new(Arc::default());
        run(&mut source, &mut renderer, STEREO, (0, 1000), Via::Ring);
        assert_eq!(renderer.ring.gaps(), 0);
        run(
            &mut source,
            &mut renderer,
            STEREO,
            (1000, 100),
            Via::Stalled,
        );
        // The ring held 20 to 30 ms: the rest of the ten calls found too little.
        let gaps = renderer.ring.gaps();
        assert!((7..=8).contains(&gaps), "{gaps}");
        run(&mut source, &mut renderer, STEREO, (1100, 500), Via::Ring);
        assert_eq!(renderer.ring.gaps(), gaps);
    }

    /// A device that changes its format hears nothing of what the ring held
    /// in the old one: as long a silence, then the tone at the new rate, on
    /// from where it stood.
    #[test]
    fn a_new_format_drops_what_the_ring_held() {
        let mut source = Source::new();
        let mut renderer = Renderer::new(Arc::default());
        run(&mut source, &mut renderer, STEREO, (0, 2000), Via::Ring);
        let mono = AudioFormat {
            rate: 44_100,
            channels: 1,
        };
        let played = run(&mut source, &mut renderer, mono, (2000, 500), Via::Ring);
        // The first call finds nothing in the new format yet: silence, no gap.
        assert!(played[0].1.iter().all(|s| *s == 0.0));
        assert_eq!(renderer.ring.gaps(), 0);
        // 30 ms of silence for what the ring held, rendered after 20 ms.
        assert!(
            played[1..4]
                .iter()
                .all(|(_, s)| s.iter().all(|s| *s == 0.0))
        );
        let window: Vec<f32> = played[5..8].iter().flat_map(|(_, s)| s.clone()).collect();
        // Within the drift correction's 0.5 % of 1 kHz.
        let cycles = sine_cycles(&window, 1000.0 / 44_100.0);
        let snr = sine_snr_db(&window, cycles);
        assert!(snr > 30.0, "{snr} dB");
    }
}
