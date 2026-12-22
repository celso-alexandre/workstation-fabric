//! The clipboard on Linux: the data-control protocol on Wayland (KDE Plasma,
//! sway, Hyprland and others), which gives it to a program without a window,
//! and X11's `CLIPBOARD` selection in X11 sessions. GNOME has no data-control;
//! there the X11 way is used through Xwayland, whose selection GNOME keeps
//! equal to the desktop's.
//!
//! What programs call the content is in [`crate::linux_clip`].

mod data_control;
mod x11;

use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use wsf_core::clip::Clip;
use wsf_core::{Clipboard, Error, Result};

use super::{SessionKind, no_session, session};
use crate::linux_clip::{Formats, clip_from, formats};

/// How long another program may take to go on giving or taking content.
const PATIENCE: Duration = Duration::from_secs(3);
/// How long it may take altogether to give it.
const READ_LIMIT: Duration = Duration::from_secs(20);
/// How long the system may take to say that the clipboard is ours now.
const TAKEN: Duration = Duration::from_secs(1);

/// A way to the system's clipboard.
trait Selection: Send {
    fn news(&self) -> &News;
    /// The names of what is on the clipboard now; empty when nothing is.
    fn types(&mut self) -> Result<Vec<String>>;
    /// The data under one of them, at most `max` bytes and one more. `None`:
    /// the program that has it did not give it.
    fn fetch(&mut self, name: &str, max: usize) -> Option<Vec<u8>>;
    /// Puts content there, given to whoever asks for it until another
    /// program puts something there.
    fn own(&mut self, formats: Formats) -> Result<()>;
}

/// Counts the changes the listening thread sees.
#[derive(Debug, Default)]
struct News {
    now: Mutex<Now>,
    changed: Condvar,
}

#[derive(Debug, Default)]
struct Now {
    changes: u64,
    /// The connection ended: nothing is seen any more.
    lost: bool,
}

impl News {
    fn lock(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self) {
        self.lock().changes += 1;
        self.changed.notify_all();
    }

    fn lose(&self) {
        self.lock().lost = true;
        self.changed.notify_all();
    }

    fn check(&self) -> Result<()> {
        match self.lock().lost {
            true => Err(Error::Clipboard(
                "the connection to the desktop ended; restart wsf".into(),
            )),
            false => Ok(()),
        }
    }

    /// Waits until there are more changes than `before`.
    fn wait(&self, before: u64) {
        let same = |now: &mut Now| now.changes <= before && !now.lost;
        drop(self.changed.wait_timeout_while(self.lock(), TAKEN, same));
    }
}

struct LinuxClipboard<S>(S);

impl<S: Selection> Clipboard for LinuxClipboard<S> {
    fn changes(&mut self) -> u64 {
        self.0.news().lock().changes
    }

    fn read(&mut self) -> Result<Option<Clip>> {
        self.0.news().check()?;
        let types = self.0.types()?;
        clip_from(&types, |name, max| self.0.fetch(name, max))
    }

    fn write(&mut self, clip: &Clip) -> Result<()> {
        self.0.news().check()?;
        let before = self.changes();
        self.0.own(formats(clip))?;
        // The caller takes the counter now as that of its own change.
        self.0.news().wait(before);
        Ok(())
    }
}

/// The desktop's clipboard.
pub fn clipboard() -> Result<Box<dyn Clipboard>> {
    let x11 = || Ok(Box::new(LinuxClipboard(x11::X11::connect()?)) as Box<dyn Clipboard>);
    match session() {
        Some(SessionKind::Wayland) => match data_control::connect() {
            Ok(Some(found)) => Ok(found),
            Ok(None) if std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty()) => x11(),
            Ok(None) => Err(Error::Unsupported(
                "this Wayland compositor has no data-control protocol, and there is no Xwayland"
                    .into(),
            )),
            Err(e) => Err(e),
        },
        Some(SessionKind::X11) => x11(),
        None => Err(no_session()),
    }
}

/// Waits until `fd` is ready, at most [`PATIENCE`] and until `deadline`.
fn ready(fd: impl AsFd, flags: PollFlags, deadline: Instant) -> bool {
    let left = deadline.saturating_duration_since(Instant::now());
    let Ok(timeout) = Timespec::try_from(left.min(PATIENCE)) else {
        return false;
    };
    let mut fds = [PollFd::new(&fd, flags)];
    !left.is_zero() && matches!(poll(&mut fds, Some(&timeout)), Ok(1..))
}

/// What a program writes into a pipe, at most `max` bytes and one more.
fn read_pipe(mut pipe: std::io::PipeReader, max: usize) -> Option<Vec<u8>> {
    let deadline = Instant::now() + READ_LIMIT;
    let mut data = Vec::new();
    let mut part = vec![0; 1 << 16];
    while data.len() <= max {
        if !ready(&pipe, PollFlags::IN, deadline) {
            return None;
        }
        match pipe.read(&mut part) {
            Ok(0) => break,
            Ok(n) => data.extend_from_slice(&part[..n.min(max + 1 - data.len())]),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    Some(data)
}

/// Programs that are given content at one time, at most. One that asks and
/// never reads costs a thread and a pipe for [`PATIENCE`].
const GIVEN: usize = 32;
static GIVING: AtomicUsize = AtomicUsize::new(0);

/// One of them.
struct Giving;

impl Giving {
    fn start() -> Option<Giving> {
        let more = |n| (n < GIVEN).then_some(n + 1);
        let order = Ordering::Relaxed;
        GIVING.try_update(order, order, more).ok().map(|_| Giving)
    }
}

impl Drop for Giving {
    fn drop(&mut self) {
        GIVING.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Gives a program content through its pipe, on a thread of its own: the
/// program reads when it likes, or never.
fn give(pipe: OwnedFd, content: &Arc<Formats>, name: &str) {
    let Some(giving) = Giving::start() else {
        return;
    };
    let content = content.clone();
    let name = name.to_owned();
    let write = move || {
        let _giving = giving;
        let Some((_, mut data)) = content
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(n, d)| (n, d.as_slice()))
        else {
            return;
        };
        // Else one large write could wait forever.
        if rustix::fs::fcntl_setfl(&pipe, rustix::fs::OFlags::NONBLOCK).is_err() {
            return;
        }
        let mut pipe = File::from(pipe);
        while !data.is_empty() {
            // Only patience ends it: a slow reader of a large image is fine.
            if !ready(&pipe, PollFlags::OUT, Instant::now() + PATIENCE) {
                return;
            }
            match pipe.write(data) {
                Ok(n) => data = &data[n..],
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
                Err(_) => return,
            }
        }
    };
    // Without a thread the program gets nothing, and its pipe closes.
    let _ = std::thread::Builder::new().spawn(write);
}

#[cfg(test)]
mod tests;
