//! Keeps a capture continuous where its device calls back on a thread of its
//! own (PipeWire, Core Audio), as `AudioHost::capture` demands: the device's
//! callback only copies its samples into a ring, and a thread of `wsf` hands
//! them on (and the encoding with them) or, while the device gives nothing,
//! silence for the time that passed. The callback takes no lock and allocates
//! nothing, so a real-time thread of the device never waits for the encoder.
//! Plain `std`, so it is tested on every OS.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{JoinHandle, Thread};
use std::time::{Duration, Instant};

use wsf_core::audio::{AudioFormat, CaptureFn, FailedFn, Gaps};
use wsf_core::{Error, Result};

/// How often the thread looks without being woken, and how long the device
/// may give nothing before silence is made up.
const WATCH: Duration = Duration::from_millis(20);

/// A stream's `failed`, called once by whichever of its threads fails first.
#[derive(Clone)]
pub struct Failure(Arc<Mutex<Option<FailedFn>>>);

impl Failure {
    pub fn new(failed: FailedFn) -> Failure {
        Failure(Arc::new(Mutex::new(Some(failed))))
    }

    pub fn fail(&self, error: Error) {
        let failed = self.0.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(failed) = failed {
            failed(error);
        }
    }
}

/// Samples from one writer to one reader, as the bits of `f32`s.
struct Ring {
    samples: Box<[AtomicU32]>,
    /// Samples written and read since the start; what lies between waits.
    written: AtomicUsize,
    read: AtomicUsize,
}

impl Ring {
    fn new(capacity: usize) -> Ring {
        Ring {
            samples: (0..capacity).map(|_| AtomicU32::new(0)).collect(),
            written: AtomicUsize::new(0),
            read: AtomicUsize::new(0),
        }
    }

    /// The writer's side. Returns false, writing nothing, when there is no
    /// room for all of `samples`.
    fn push(&self, samples: &[f32]) -> bool {
        let capacity = self.samples.len();
        let written = self.written.load(Ordering::Relaxed);
        let read = self.read.load(Ordering::Acquire);
        if written - read + samples.len() > capacity {
            return false;
        }
        for (n, sample) in samples.iter().enumerate() {
            let slot = &self.samples[(written + n) % capacity];
            slot.store(sample.to_bits(), Ordering::Relaxed);
        }
        self.written
            .store(written + samples.len(), Ordering::Release);
        true
    }

    /// The reader's side: everything written so far, into `out`.
    fn pop(&self, out: &mut Vec<f32>) {
        let capacity = self.samples.len();
        let read = self.read.load(Ordering::Relaxed);
        let written = self.written.load(Ordering::Acquire);
        out.clear();
        let slots = (read..written).map(|n| &self.samples[n % capacity]);
        out.extend(slots.map(|s| f32::from_bits(s.load(Ordering::Relaxed))));
        self.read.store(written, Ordering::Release);
    }
}

struct Shared {
    ring: Ring,
    format: AudioFormat,
    stop: AtomicBool,
}

/// What the device's callback hands its samples to. Cloned into it.
#[derive(Clone)]
pub struct Delivery {
    shared: Arc<Shared>,
    thread: Thread,
}

impl Delivery {
    /// Whole frames from the device, in the format of [`Steady::start`]. If
    /// the thread fell half a second behind, they are dropped.
    pub fn deliver(&self, samples: &[f32]) {
        let channels = usize::from(self.shared.format.channels);
        if samples.len().is_multiple_of(channels) && self.shared.ring.push(samples) {
            self.thread.unpark();
        }
    }
}

/// The thread that hands samples on; dropping it stops it. Drop it after the
/// device's callbacks ended.
pub struct Steady {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Steady {
    /// Hands what the device delivers in `format` to `chunk`, and silence
    /// while it delivers nothing. A panic in `chunk` goes to `failure`.
    pub fn start(
        format: AudioFormat,
        mut chunk: CaptureFn,
        failure: Failure,
    ) -> Result<(Steady, Delivery)> {
        let channels = usize::from(format.channels);
        let shared = Arc::new(Shared {
            ring: Ring::new(format.rate as usize / 2 * channels),
            format,
            stop: AtomicBool::new(false),
        });
        let watched = shared.clone();
        let thread = std::thread::Builder::new()
            .name("wsf-audio-capture".into())
            .spawn(move || {
                let start = Instant::now();
                let mut gaps = Gaps::new(format.rate, WATCH);
                let mut samples = Vec::new();
                let handed = catch_unwind(AssertUnwindSafe(|| {
                    while !watched.stop.load(Ordering::SeqCst) {
                        std::thread::park_timeout(WATCH);
                        watched.ring.pop(&mut samples);
                        let now = start.elapsed();
                        if !samples.is_empty() {
                            gaps.packet(now, None, samples.len() / channels, false);
                        } else {
                            let frames = gaps.quiet(now);
                            samples.resize(frames * channels, 0.0);
                        }
                        if !samples.is_empty() {
                            chunk(format, &samples);
                        }
                    }
                }));
                if handed.is_err() {
                    failure.fail(Error::Audio("a panic while handing on a capture".into()));
                }
            })?;
        let delivery = Delivery {
            shared: shared.clone(),
            thread: thread.thread().clone(),
        };
        let steady = Steady {
            shared,
            thread: Some(thread),
        };
        Ok((steady, delivery))
    }
}

impl Drop for Steady {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    const FORMAT: AudioFormat = AudioFormat {
        rate: 48_000,
        channels: 2,
    };

    fn failure() -> (Failure, mpsc::Receiver<String>) {
        let (tx, rx) = mpsc::channel();
        let failed: FailedFn = Box::new(move |e| {
            let _ = tx.send(e.to_string());
        });
        (Failure::new(failed), rx)
    }

    /// What a device delivers comes out in order, all of it; one that
    /// delivers nothing gets silence at its rate.
    #[test]
    fn samples_pass_and_a_quiet_device_becomes_silence() {
        let (tx, rx) = mpsc::channel();
        let chunk: CaptureFn = Box::new(move |format, samples| {
            let _ = tx.send((format, samples.to_vec()));
        });
        let (steady, delivery) = Steady::start(FORMAT, chunk, failure().0).unwrap();
        let sent: Vec<f32> = (1..=2000).map(|n| n as f32).collect();
        for frames in sent.chunks(20) {
            delivery.deliver(frames);
        }
        // Not whole frames: dropped.
        delivery.deliver(&[1.0]);
        let mut got = Vec::new();
        while got.len() < sent.len() {
            let (format, samples) = rx.recv_timeout(Duration::from_secs(10)).unwrap();
            assert_eq!(format, FORMAT);
            // Silence where the test thread was slow to deliver.
            got.extend(samples.into_iter().filter(|s| *s != 0.0));
        }
        assert_eq!(got, sent);
        let (mut frames, started) = (0, Instant::now());
        while frames < 4800 {
            let (_, samples) = rx.recv_timeout(Duration::from_secs(10)).unwrap();
            assert!(samples.iter().all(|s| *s == 0.0));
            frames += samples.len() / 2;
        }
        // No more than the time that passed, give or take one watch.
        let most = (started.elapsed() + WATCH * 2).as_secs_f64() * 48_000.0;
        assert!((frames as f64) <= most, "{frames} frames");
        // The thread is gone: with the delivery the last sender goes.
        drop((steady, delivery));
        while rx.try_recv().is_ok() {}
        assert!(rx.recv().is_err());
    }

    /// A panic in the encoder reaches the stream's `failed`, so the node ends
    /// it; before, the thread died and the listener heard nothing for good.
    #[test]
    fn a_panic_while_handing_on_is_a_failure() {
        let (failure, failed) = failure();
        let chunk: CaptureFn = Box::new(|_, _| panic!("an encoder bug"));
        let (_steady, delivery) = Steady::start(FORMAT, chunk, failure).unwrap();
        delivery.deliver(&[0.0, 0.0]);
        let why = failed.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(why, "audio error: a panic while handing on a capture");
    }
}
