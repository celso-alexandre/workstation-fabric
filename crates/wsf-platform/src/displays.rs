//! The virtual displays of a host, shared by its streams.

use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use wsf_core::Result;
use wsf_core::video::{Acquired, DisplayMode, DisplayPool, LINGER, Lease, VirtualDisplayDriver};

/// Until a display released just now is due for removal.
const EXPIRY: Duration = LINGER.saturating_add(Duration::from_secs(1));

#[derive(Debug, Clone, Copy)]
struct Clock {
    start: Instant,
    /// Faster than real time in tests.
    speed: u32,
}

impl Clock {
    fn now(&self) -> Duration {
        self.start.elapsed() * self.speed
    }
}

/// A [`DisplayPool`] and a thread that removes the displays nobody uses any
/// more. The thread sleeps until a display is released, then for a minute.
pub struct Displays<D: VirtualDisplayDriver> {
    pool: Arc<Mutex<DisplayPool<D>>>,
    clock: Clock,
    released: mpsc::Sender<()>,
}

/// Keeps a display in use until it is dropped.
pub struct Held {
    lease: Option<Lease>,
    released: mpsc::Sender<()>,
}

impl Drop for Held {
    fn drop(&mut self) {
        // The pool must see the display unused when it is told to look.
        self.lease = None;
        let _ = self.released.send(());
    }
}

impl<D> Displays<D>
where
    D: VirtualDisplayDriver + Send + 'static,
{
    pub fn new(driver: D) -> Result<Displays<D>> {
        Displays::with_speed(driver, 1)
    }

    fn with_speed(driver: D, speed: u32) -> Result<Displays<D>> {
        let pool = Arc::new(Mutex::new(DisplayPool::new(driver)));
        let start = Instant::now();
        let clock = Clock { start, speed };
        let (released, releases) = mpsc::channel();
        let expiring = pool.clone();
        std::thread::Builder::new()
            .name("wsf-displays".into())
            .spawn(move || expire(&expiring, clock, &releases))?;
        Ok(Displays {
            pool,
            clock,
            released,
        })
    }

    /// The display `key` in this mode, created if necessary, and what `read`
    /// says about it.
    pub fn acquire<T>(
        &self,
        key: u64,
        mode: &DisplayMode,
        read: impl FnOnce(&D::Display) -> Result<T>,
    ) -> Result<(T, Held)> {
        loop {
            let now = self.clock.now();
            let wait = match lock(&self.pool).acquire(now, key, mode)? {
                Acquired::Ready(display, lease) => {
                    let held = Held {
                        lease: Some(lease),
                        released: self.released.clone(),
                    };
                    return Ok((read(display)?, held));
                }
                Acquired::Wait(until) => until.saturating_sub(now),
            };
            std::thread::sleep(wait / self.clock.speed);
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Ends when the host and all its streams are gone, and with it the displays.
fn expire<D: VirtualDisplayDriver>(
    pool: &Mutex<DisplayPool<D>>,
    clock: Clock,
    releases: &mpsc::Receiver<()>,
) {
    while releases.recv().is_ok() {
        loop {
            // The first call after a release starts its minute, one after the
            // minute removes the display.
            lock(pool).expire(clock.now());
            match releases.recv_timeout(EXPIRY / clock.speed) {
                Ok(()) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
        lock(pool).expire(clock.now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wsf_core::protocol::ScreenInfo;
    use wsf_core::video::VirtualDisplay;

    struct Driver(mpsc::Sender<()>);

    /// Reports its removal.
    struct Display(mpsc::Sender<()>);

    impl Drop for Display {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }

    impl VirtualDisplay for Display {
        fn screen(&self) -> Result<ScreenInfo> {
            Ok(ScreenInfo {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
                scale_milli: 1000,
                primary: false,
            })
        }
    }

    impl VirtualDisplayDriver for Driver {
        type Display = Display;

        fn create(&mut self, _: u64, _: &DisplayMode) -> Result<Display> {
            Ok(Display(self.0.clone()))
        }
    }

    const MODE: DisplayMode = DisplayMode {
        width: 1920,
        height: 1080,
        refresh_mhz: 60_000,
        scale_milli: 1000,
    };

    #[test]
    fn a_display_is_removed_a_minute_after_its_last_stream() {
        let (removed, removals) = mpsc::channel();
        let displays = Displays::with_speed(Driver(removed), 1_000).unwrap();
        let get = |key| {
            let read = |display: &Display| display.screen();
            displays.acquire(key, &MODE, read).unwrap().1
        };
        let first = get(1);
        let used = get(2);
        let released = displays.clock.now();
        drop(first);
        removals.recv_timeout(Duration::from_secs(30)).unwrap();
        assert!(displays.clock.now() - released >= Duration::from_secs(60));
        // The other one is in use, and goes with the host and its stream.
        assert!(removals.try_recv().is_err());
        drop(displays);
        drop(used);
        removals.recv_timeout(Duration::from_secs(30)).unwrap();
    }
}
