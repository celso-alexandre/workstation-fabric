//! Input capture on Linux, for controlling peers from here. X11 shows a
//! program all input, as the hooks of the other systems do (`x11`). Wayland
//! shows it none until the compositor gives it away at an edge of the screen:
//! through the InputCapture portal (`portal`; GNOME, KDE Plasma, Hyprland), or
//! to a strip of this program on that edge (`layer`; sway, niri and others). A
//! window that shows a peer's screen gets its input like any other (`picture`).

mod layer;
pub(super) mod lock;
pub(super) mod picture;
mod portal;
mod x11;

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use tokio::sync::mpsc;
use wsf_core::kvm::{Captured, Crossings, Lease, Side};
use wsf_core::{Error, Result};

use super::{SessionKind, no_session, session};
use crate::CAPTURE_QUEUE;

/// What the core and the caller ask of the capture's thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    /// Move the cursor, or remember where it should be.
    Warp(i32, i32),
    /// The screen was locked: the input goes back at once, and nothing is given
    /// to a peer until it is unlocked.
    Lock(bool),
    Stop,
}

/// Reaches the thread of the running capture, wherever it waits.
type Tell = Box<dyn Fn(Ask) + Send + Sync>;

/// For [`warp_cursor`] and the windows with pictures, which have no capture at
/// hand.
static RUNNING: Mutex<Option<(Arc<Tell>, Arc<Task>)>> = Mutex::new(None);

fn running() -> Option<(Arc<Tell>, Arc<Task>)> {
    let running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
    running.clone()
}

fn task() -> Option<Arc<Task>> {
    running().map(|(_, task)| task)
}

/// What each way of capturing gets.
struct Task {
    lease: Arc<Lease>,
    crossings: Box<dyn Fn() -> Option<Crossings> + Send + Sync>,
    events: mpsc::Sender<Captured>,
    dropped: Arc<AtomicU64>,
    /// Where the core put the cursor last.
    parked: Mutex<Option<(i32, i32)>>,
}

impl Task {
    /// Where control can start now. A node that is busy says nothing, and
    /// nobody here waits for it: then it is as `before`, and a peer counts as
    /// asked, which an edge gives only so long.
    fn crossings(&self, before: &[Side]) -> Crossings {
        (self.crossings)().unwrap_or_else(|| Crossings {
            sides: before.to_vec(),
            away: true,
        })
    }

    fn parked(&self) -> Option<(i32, i32)> {
        *self.parked.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn report(&self, events: impl IntoIterator<Item = Captured>) {
        for event in events {
            if self.events.try_send(event).is_err() {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// The running capture; dropping it gives the input back and ends it.
pub struct Capture {
    /// First, as it calls `tell`.
    lock: Option<lock::LockWatch>,
    tell: Arc<Tell>,
    thread: Option<JoinHandle<()>>,
    dropped: Arc<AtomicU64>,
    at_edges: bool,
}

impl Capture {
    /// Starts capturing. Events arrive on the returned queue; input is kept
    /// from this desktop only while `lease` is active. `crossings` says where
    /// control can start, and `home` keeps what lets a desktop ask only once.
    pub fn start(
        home: &Path,
        lease: Arc<Lease>,
        crossings: impl Fn() -> Option<Crossings> + Send + Sync + 'static,
    ) -> Result<(Capture, mpsc::Receiver<Captured>)> {
        let (events, queue) = mpsc::channel(CAPTURE_QUEUE);
        let dropped = Arc::new(AtomicU64::new(0));
        let task = Arc::new(Task {
            lease,
            crossings: Box::new(crossings),
            events,
            dropped: dropped.clone(),
            parked: Mutex::new(None),
        });
        let (at_edges, (tell, thread)) = match session() {
            Some(SessionKind::X11) => (false, x11::start(task.clone())?),
            Some(SessionKind::Wayland) if !hyprland() && portal::available() => {
                (true, portal::start(home, task.clone())?)
            }
            Some(SessionKind::Wayland) => (true, layer::start(task.clone())?),
            None => return Err(no_session()),
        };
        let tell = Arc::new(tell);
        *RUNNING.lock().unwrap_or_else(PoisonError::into_inner) = Some((tell.clone(), task));
        let locks = tell.clone();
        let lock = lock::LockWatch::start(move |locked| locks(Ask::Lock(locked)))?;
        let capture = Capture {
            lock: Some(lock),
            tell,
            thread: Some(thread),
            dropped,
            at_edges,
        };
        Ok((capture, queue))
    }

    /// Whether control can start only at an edge or a picture.
    pub fn starts_at_edges(&self) -> bool {
        self.at_edges
    }

    /// Ends the capture. Returns how many events were dropped because the
    /// queue was full.
    pub fn stop(self) -> u64 {
        let dropped = self.dropped.clone();
        drop(self);
        dropped.load(Ordering::Relaxed)
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        *RUNNING.lock().unwrap_or_else(PoisonError::into_inner) = None;
        drop(self.lock.take());
        (self.tell)(Ask::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A Hyprland with the portal makes a new EI keyboard in it whenever
/// another keyboard is used, the virtual one of `wsf` included, and does not
/// start it before the next capture: until then every key is lost, the
/// emergency hotkey too (seen on 0.57.2). The strips do not have that.
fn hyprland() -> bool {
    std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some()
}

/// Moves the local cursor: at once on X11, on Wayland when the compositor
/// gets the input back, which is where it takes a wish for it.
pub fn warp_cursor(x: i32, y: i32) -> Result<()> {
    let none = || Error::Unsupported("no input capture runs".into());
    let (tell, task) = running().ok_or_else(none)?;
    *task.parked.lock().unwrap_or_else(PoisonError::into_inner) = Some((x, y));
    tell(Ask::Warp(x, y));
    Ok(())
}
