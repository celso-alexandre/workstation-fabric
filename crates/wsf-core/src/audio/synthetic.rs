//! An audio host without a device: a tone per source and an output that only
//! counts, both paced in real time. Used by tests and `wsf run --test-audio`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tokio::sync::Notify;

use super::{
    AudioFormat, AudioHost, AudioSource, AudioStream, CaptureFn, FailedFn, OutputFn,
    VirtualMicrophone,
};
use crate::Result;

/// Amplitude of the tones.
pub const TONE_AMPLITUDE: f32 = 0.25;
/// A sample above this counts as audible.
const AUDIBLE: f32 = 1e-3;
const PERIOD: Duration = Duration::from_millis(10);

/// What the synthetic host did.
#[derive(Debug, Default)]
pub struct AudioCounters {
    samples: AtomicU64,
    audible: AtomicU64,
    outputs: AtomicUsize,
    captures: AtomicUsize,
    /// Notified after every buffer played and whenever a stream opens or
    /// closes.
    pub changed: Notify,
}

impl AudioCounters {
    /// Outputs open now.
    pub fn outputs(&self) -> usize {
        self.outputs.load(Ordering::SeqCst)
    }

    /// Captures open now.
    pub fn captures(&self) -> usize {
        self.captures.load(Ordering::SeqCst)
    }

    /// Samples per channel played.
    pub fn samples(&self) -> u64 {
        self.samples.load(Ordering::SeqCst)
    }

    /// Samples per channel in which a channel was above silence.
    pub fn audible(&self) -> u64 {
        self.audible.load(Ordering::SeqCst)
    }
}

/// System audio is a 440 Hz tone in stereo at 48 kHz, the microphone 1 kHz in
/// mono at 44.1 kHz; the output pulls stereo at 44.1 kHz. So both sides
/// resample. The virtual microphone is ready and pulls as the output does,
/// but counts into its own counters, so tests can tell where sound went.
#[derive(Debug, Default)]
pub struct SyntheticAudioHost {
    pub counters: Arc<AudioCounters>,
    /// What the virtual microphone played; its `outputs` count it open.
    pub virtual_microphone: Arc<AudioCounters>,
}

/// Runs `tick` every 10 ms on its own thread until dropped. After a pause it
/// goes on from now instead of catching up. Counts itself in `open`.
struct Paced {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    counters: Arc<AudioCounters>,
    open: fn(&AudioCounters) -> &AtomicUsize,
}

impl Paced {
    fn start(
        name: &str,
        counters: &Arc<AudioCounters>,
        open: fn(&AudioCounters) -> &AtomicUsize,
        mut tick: impl FnMut() + Send + 'static,
    ) -> Result<Paced> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let mut due = Instant::now();
                while !stopped.load(Ordering::SeqCst) {
                    std::thread::sleep(due.saturating_duration_since(Instant::now()));
                    tick();
                    let now = Instant::now();
                    due += PERIOD;
                    if due + PERIOD < now {
                        due = now;
                    }
                }
            })?;
        open(counters).fetch_add(1, Ordering::SeqCst);
        counters.changed.notify_waiters();
        Ok(Paced {
            stop,
            thread: Some(thread),
            counters: counters.clone(),
            open,
        })
    }
}

impl Drop for Paced {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        (self.open)(&self.counters).fetch_sub(1, Ordering::SeqCst);
        self.counters.changed.notify_waiters();
    }
}

impl AudioHost for SyntheticAudioHost {
    fn sources(&self) -> Vec<AudioSource> {
        vec![AudioSource::System, AudioSource::Microphone]
    }

    fn capture(
        &self,
        source: AudioSource,
        mut chunk: CaptureFn,
        _failed: FailedFn,
    ) -> Result<AudioStream> {
        let (rate, channels, hz) = match source {
            AudioSource::System => (48_000, 2, 440.0),
            AudioSource::Microphone => (44_100, 1, 1000.0),
        };
        let format = AudioFormat { rate, channels };
        let w = std::f64::consts::TAU * hz / f64::from(rate);
        let channels = usize::from(channels);
        let mut samples = vec![0.0; rate as usize / 100 * channels];
        let mut n = 0u64;
        let paced = Paced::start(
            "wsf-test-capture",
            &self.counters,
            |c| &c.captures,
            move || {
                for frame in samples.chunks_exact_mut(channels) {
                    frame.fill(TONE_AMPLITUDE * (w * n as f64).sin() as f32);
                    n += 1;
                }
                chunk(format, &samples);
            },
        )?;
        Ok(Box::new(paced))
    }

    fn output(&self, fill: OutputFn, _failed: FailedFn) -> Result<AudioStream> {
        play(&self.counters, fill)
    }

    fn virtual_microphone(&self) -> VirtualMicrophone {
        VirtualMicrophone::Ready
    }

    fn open_virtual_microphone(&self, fill: OutputFn, _failed: FailedFn) -> Result<AudioStream> {
        play(&self.virtual_microphone, fill)
    }
}

/// An output at 44.1 kHz stereo that counts into `counters`.
fn play(counters: &Arc<AudioCounters>, mut fill: OutputFn) -> Result<AudioStream> {
    let format = AudioFormat {
        rate: 44_100,
        channels: 2,
    };
    let counted = counters.clone();
    let mut buffer = vec![0.0; 441 * 2];
    let paced = Paced::start(
        "wsf-test-output",
        counters,
        |c| &c.outputs,
        move || {
            fill(format, &mut buffer);
            let (frames, _) = buffer.as_chunks::<2>();
            let audible = frames
                .iter()
                .filter(|f| f.iter().any(|s| s.abs() > AUDIBLE));
            let audible = audible.count() as u64;
            counted.audible.fetch_add(audible, Ordering::SeqCst);
            counted.samples.fetch_add(441, Ordering::SeqCst);
            counted.changed.notify_waiters();
        },
    )?;
    Ok(Box::new(paced))
}
