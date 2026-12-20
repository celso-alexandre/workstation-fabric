//! Keeps a capture continuous where its device calls back on a thread of its
//! own (PipeWire, Core Audio), as `AudioHost::capture` demands: a watch thread
//! delivers silence for the time the device gives nothing. Plain `std`, so it
//! is tested on every OS.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use wsf_core::Result;
use wsf_core::audio::{AudioFormat, CaptureFn, Gaps};

struct State {
    chunk: CaptureFn,
    format: AudioFormat,
    gaps: Gaps,
    zeros: Vec<f32>,
}

struct Shared {
    state: Mutex<State>,
    start: Instant,
    stop: AtomicBool,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// What the device's callback hands its samples to. Cloned into it.
#[derive(Clone)]
pub struct Delivery(Arc<Shared>);

impl Delivery {
    /// Samples from the device, in `format`.
    pub fn deliver(&self, format: AudioFormat, samples: &[f32]) {
        let mut state = self.0.lock();
        if format != state.format {
            let period = WATCH;
            (state.format, state.gaps) = (format, Gaps::new(format.rate, period));
        }
        let frames = samples.len() / usize::from(format.channels.max(1));
        let now = self.0.start.elapsed();
        state.gaps.packet(now, None, frames, false);
        (state.chunk)(format, samples);
    }
}

/// How often the watch thread looks, and how long the device may give nothing
/// before silence is made up.
const WATCH: Duration = Duration::from_millis(20);

/// The watch thread; dropping it stops it. Drop it after the device's
/// callbacks ended.
pub struct Steady {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Steady {
    /// Delivers to `chunk`, from the device in `format` as long as it does, else
    /// silence in `format`.
    pub fn start(format: AudioFormat, chunk: CaptureFn) -> Result<(Steady, Delivery)> {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                chunk,
                format,
                gaps: Gaps::new(format.rate, WATCH),
                zeros: Vec::new(),
            }),
            start: Instant::now(),
            stop: AtomicBool::new(false),
        });
        let watched = shared.clone();
        let thread = std::thread::Builder::new()
            .name("wsf-audio-watch".into())
            .spawn(move || {
                while !watched.stop.load(Ordering::SeqCst) {
                    std::thread::sleep(WATCH);
                    let mut state = watched.lock();
                    let frames = state.gaps.quiet(watched.start.elapsed());
                    if frames == 0 {
                        continue;
                    }
                    let format = state.format;
                    let state = &mut *state;
                    state.zeros.clear();
                    state
                        .zeros
                        .resize(frames * usize::from(format.channels), 0.0);
                    (state.chunk)(format, &state.zeros);
                }
            })?;
        let steady = Steady {
            shared: shared.clone(),
            thread: Some(thread),
        };
        Ok((steady, Delivery(shared)))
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

    /// A device that never delivers gets silence at its rate; one that does
    /// gets its own samples through.
    #[test]
    fn a_quiet_device_becomes_silence() {
        let format = AudioFormat {
            rate: 48_000,
            channels: 2,
        };
        let (tx, rx) = mpsc::channel();
        let chunk: CaptureFn = Box::new(move |format, samples| {
            let _ = tx.send((format, samples.to_vec()));
        });
        let (steady, delivery) = Steady::start(format, chunk).unwrap();
        delivery.deliver(format, &[0.5, -0.5]);
        assert_eq!(rx.recv().unwrap(), (format, vec![0.5, -0.5]));
        let (mut frames, started) = (0, Instant::now());
        while frames < 4800 {
            let (got, samples) = rx.recv_timeout(Duration::from_secs(10)).unwrap();
            assert_eq!(got, format);
            assert!(samples.iter().all(|s| *s == 0.0));
            frames += samples.len() / 2;
        }
        // No more than the time that passed, give or take one watch.
        let most = (started.elapsed() + WATCH * 2).as_secs_f64() * 48_000.0;
        assert!((frames as f64) <= most, "{frames} frames");
        // The watch thread is gone: with the delivery the last sender goes.
        drop((steady, delivery));
        while rx.try_recv().is_ok() {}
        assert!(rx.recv().is_err());
    }
}
