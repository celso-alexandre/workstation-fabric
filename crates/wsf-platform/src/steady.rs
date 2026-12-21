//! Keeps a capture continuous where its device calls back on a thread of its
//! own (PipeWire, Core Audio), as `AudioHost::capture` demands: the device's
//! callback only copies its samples into a ring, and a thread of `wsf` hands
//! them on (and the encoding with them) or, while the device gives nothing,
//! silence for the time that passed. The callback takes no lock, allocates
//! nothing and wakes nobody: the thread looks every [`POLL`], so a real-time
//! thread of the device never waits for the encoder (D52). A passthrough
//! hands on only what arrives, for a device thread that fills its own gaps
//! (Windows). Plain `std`, so it is tested on every OS.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use wsf_core::audio::{AudioFormat, CaptureFn, FailedFn, Gaps, POLL, Ring};
use wsf_core::{Error, Result};

/// How long the device may give nothing before silence is made up.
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

struct Shared {
    ring: Ring,
    format: AudioFormat,
    stop: AtomicBool,
}

/// What the device's callback hands its samples to. Cloned into it.
#[derive(Clone)]
pub struct Delivery {
    shared: Arc<Shared>,
}

impl Delivery {
    /// Whole frames from the device, in the format of [`Steady::start`].
    /// Returns false, dropping them, if they are not whole frames or the
    /// thread fell half a second behind.
    pub fn deliver(&self, samples: &[f32]) -> bool {
        let channels = usize::from(self.shared.format.channels);
        samples.len().is_multiple_of(channels) && self.shared.ring.push(samples)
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
    #[cfg_attr(windows, allow(dead_code))]
    pub fn start(
        format: AudioFormat,
        chunk: CaptureFn,
        failure: Failure,
    ) -> Result<(Steady, Delivery)> {
        Steady::spawn(format, chunk, failure, true)
    }

    /// Hands on what the device delivers and nothing else.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn passthrough(
        format: AudioFormat,
        chunk: CaptureFn,
        failure: Failure,
    ) -> Result<(Steady, Delivery)> {
        Steady::spawn(format, chunk, failure, false)
    }

    fn spawn(
        format: AudioFormat,
        mut chunk: CaptureFn,
        failure: Failure,
        fill: bool,
    ) -> Result<(Steady, Delivery)> {
        let channels = usize::from(format.channels);
        let shared = Arc::new(Shared {
            // Half a second; a passthrough also takes the 2 s of silence that
            // its device thread makes up at once after a stall (`Gaps`).
            ring: Ring::new(format.rate as usize * if fill { 1 } else { 5 } / 2 * channels),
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
                        std::thread::sleep(POLL);
                        watched.ring.pop(&mut samples);
                        let now = start.elapsed();
                        if !samples.is_empty() {
                            gaps.packet(now, None, samples.len() / channels, false);
                        } else if fill {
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

    /// A passthrough hands on exactly what arrives and makes up no silence:
    /// the Windows capture thread fills its gaps itself, and silence made up
    /// here as well would count twice.
    #[test]
    fn a_passthrough_makes_up_nothing() {
        let (tx, rx) = mpsc::channel();
        let chunk: CaptureFn = Box::new(move |_, samples| {
            let _ = tx.send(samples.to_vec());
        });
        let (_steady, delivery) = Steady::passthrough(FORMAT, chunk, failure().0).unwrap();
        let sent: Vec<f32> = (1..=200).map(|n| n as f32).collect();
        assert!(delivery.deliver(&sent));
        let mut got = Vec::new();
        while got.len() < sent.len() {
            got.extend(rx.recv_timeout(Duration::from_secs(10)).unwrap());
        }
        assert_eq!(got, sent);
        // A quiet device would get silence after 20 ms without passthrough.
        let more = rx.recv_timeout(WATCH * 5);
        assert!(more.is_err(), "{more:?}");
        // The 2 s of silence that the Windows thread makes up at once after a
        // stall fit; a ring of half a second dropped them.
        assert!(delivery.deliver(&vec![0.0; 2 * 48_000 * 2]));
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
