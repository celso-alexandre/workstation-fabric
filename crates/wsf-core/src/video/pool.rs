//! Keeps virtual displays alive across short interruptions, so that a network
//! blip does not move the source's windows around, and limits how many there
//! are and how fast they are created.

use std::sync::Arc;
use std::time::Duration;

use super::{DisplayMode, VirtualDisplay, VirtualDisplayDriver};
use crate::{Error, Result};

const MAX_DISPLAYS: usize = 4;
/// How long a released display stays.
pub const LINGER: Duration = Duration::from_secs(60);
const CREATE_INTERVAL: Duration = Duration::from_secs(1);

/// Keeps a display of the pool in use until it is dropped.
#[derive(Debug)]
pub struct Lease(#[allow(dead_code)] Arc<()>);

#[derive(Debug)]
pub enum Acquired<'a, T> {
    Ready(&'a T, Lease),
    /// Displays are being created too fast. Ask again at this time.
    Wait(Duration),
}

struct Entry<T> {
    key: u64,
    mode: DisplayMode,
    display: T,
    lease: Arc<()>,
    released: Option<Duration>,
}

impl<T> Entry<T> {
    fn in_use(&self) -> bool {
        Arc::strong_count(&self.lease) > 1
    }
}

/// `now` is any monotonic clock, the same for all calls.
pub struct DisplayPool<D: VirtualDisplayDriver> {
    driver: D,
    entries: Vec<Entry<D::Display>>,
    created: Option<Duration>,
}

impl<D: VirtualDisplayDriver> DisplayPool<D> {
    pub fn new(driver: D) -> DisplayPool<D> {
        DisplayPool {
            driver,
            entries: Vec::new(),
            created: None,
        }
    }

    /// The display `key` in this mode: the existing one while it is alive,
    /// else a new one. A key stands for one display; in another mode it is
    /// replaced. Displays shown at the same time need different keys.
    pub fn acquire(
        &mut self,
        now: Duration,
        key: u64,
        mode: &DisplayMode,
    ) -> Result<Acquired<'_, D::Display>> {
        let alive =
            |e: &Entry<D::Display>| e.key == key && e.mode == *mode && e.display.screen().is_ok();
        let index = match self.entries.iter().position(alive) {
            Some(index) => index,
            None => {
                if let Some(next) = self.created.map(|at| at + CREATE_INTERVAL)
                    && now < next
                {
                    return Ok(Acquired::Wait(next));
                }
                self.entries.retain(|e| e.key != key);
                if self.entries.len() >= MAX_DISPLAYS {
                    let Some(spare) = self.entries.iter().position(|e| !e.in_use()) else {
                        return Err(Error::Video(format!(
                            "already {MAX_DISPLAYS} virtual displays"
                        )));
                    };
                    self.entries.remove(spare);
                }
                self.created = Some(now);
                self.entries.push(Entry {
                    key,
                    mode: *mode,
                    display: self.driver.create(key, mode)?,
                    lease: Arc::new(()),
                    released: None,
                });
                self.entries.len() - 1
            }
        };
        let entry = &mut self.entries[index];
        entry.released = None;
        let lease = Lease(Arc::clone(&entry.lease));
        Ok(Acquired::Ready(&entry.display, lease))
    }

    /// Removes displays released for 60 s. Call it about once a second: a
    /// release is noticed here.
    pub fn expire(&mut self, now: Duration) {
        self.entries.retain_mut(|e| {
            if e.in_use() {
                return true;
            }
            now < *e.released.get_or_insert(now) + LINGER
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ScreenInfo;
    use std::collections::BTreeSet;
    use std::sync::Mutex;

    const MODE: DisplayMode = DisplayMode {
        width: 2560,
        height: 1440,
        refresh_mhz: 60_000,
        scale_milli: 1000,
    };

    /// Numbers the displays it creates and tracks which exist.
    #[derive(Default)]
    struct Driver {
        alive: Arc<Mutex<BTreeSet<u32>>>,
        created: u32,
    }

    struct Display {
        id: u32,
        alive: Arc<Mutex<BTreeSet<u32>>>,
    }

    impl Drop for Display {
        fn drop(&mut self) {
            self.alive.lock().unwrap().remove(&self.id);
        }
    }

    impl VirtualDisplay for Display {
        fn screen(&self) -> Result<ScreenInfo> {
            if !self.alive.lock().unwrap().contains(&self.id) {
                return Err(Error::Video("removed by the OS".into()));
            }
            Ok(ScreenInfo {
                x: 0,
                y: 0,
                width: MODE.width,
                height: MODE.height,
                scale_milli: 1000,
                primary: false,
            })
        }
    }

    impl VirtualDisplayDriver for Driver {
        type Display = Display;

        fn create(&mut self, _: u64, _: &DisplayMode) -> Result<Display> {
            self.created += 1;
            self.alive.lock().unwrap().insert(self.created);
            Ok(Display {
                id: self.created,
                alive: Arc::clone(&self.alive),
            })
        }
    }

    const fn s(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    fn pool() -> (DisplayPool<Driver>, Arc<Mutex<BTreeSet<u32>>>) {
        let driver = Driver::default();
        let alive = Arc::clone(&driver.alive);
        (DisplayPool::new(driver), alive)
    }

    /// The number of the display for `key` and its lease.
    fn get(
        pool: &mut DisplayPool<Driver>,
        now: Duration,
        key: u64,
        mode: &DisplayMode,
    ) -> (u32, Lease) {
        match pool.acquire(now, key, mode).unwrap() {
            Acquired::Ready(display, lease) => (display.id, lease),
            Acquired::Wait(at) => panic!("wait until {at:?}"),
        }
    }

    #[test]
    fn a_released_display_lingers_for_a_minute() {
        let (mut pool, alive) = pool();
        let (id, lease) = get(&mut pool, s(0), 1, &MODE);
        pool.expire(s(100));
        drop(lease);
        pool.expire(s(101));
        pool.expire(s(160));
        let (again, lease) = get(&mut pool, s(160), 1, &MODE);
        assert_eq!(id, again);
        drop(lease);
        // The minute starts again at the new release.
        pool.expire(s(162));
        pool.expire(s(221));
        assert_eq!(alive.lock().unwrap().len(), 1);
        pool.expire(s(222));
        assert!(alive.lock().unwrap().is_empty());
    }

    #[test]
    fn another_mode_or_a_dead_display_is_replaced() {
        let (mut pool, alive) = pool();
        let (first, _lease) = get(&mut pool, s(0), 1, &MODE);
        let taller = DisplayMode {
            height: 1600,
            ..MODE
        };
        let (second, _lease) = get(&mut pool, s(5), 1, &taller);
        assert_eq!(*alive.lock().unwrap(), BTreeSet::from([second]));
        assert_ne!(first, second);
        alive.lock().unwrap().clear();
        let (third, _lease) = get(&mut pool, s(9), 1, &taller);
        assert_eq!(*alive.lock().unwrap(), BTreeSet::from([third]));
    }

    #[test]
    fn creation_is_limited_in_number_and_rate() {
        let (mut pool, alive) = pool();
        let soon = Duration::from_millis(400);
        let first = get(&mut pool, s(0), 1, &MODE);
        let wait = pool.acquire(soon, 2, &MODE).unwrap();
        assert!(matches!(wait, Acquired::Wait(at) if at == s(1)));
        // Using an existing display is not a creation.
        assert_eq!(get(&mut pool, soon, 1, &MODE).0, first.0);
        let others: Vec<_> = (2..=4)
            .map(|key| get(&mut pool, s(key), key, &MODE))
            .collect();
        assert!(pool.acquire(s(9), 5, &MODE).is_err());
        // A lingering display makes room.
        drop(others);
        let fifth = get(&mut pool, s(9), 5, &MODE);
        let alive = alive.lock().unwrap();
        assert_eq!(alive.len(), 4);
        assert!(alive.contains(&first.0) && alive.contains(&fifth.0));
    }
}
