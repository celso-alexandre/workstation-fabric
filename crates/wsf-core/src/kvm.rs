//! Software KVM logic without I/O: input types, the injector interface,
//! the suppression lease, the capture filter run inside platform hooks, the
//! held-input tracker, the ownership state machine and the persisted layout.
//! The edge-crossing controller lives in [`crate::topology`].

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::audio::{AudioSource, Destination};
use crate::keymap::{self, KeyMap};
use crate::protocol::{Button, RejectReason, ScreenInfo};
use crate::video::DisplayTarget;
use crate::{DeviceId, Result, read_json, write_json};

/// What an injector performs on the controlled device. Coordinates are
/// absolute, in this device's pointer units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InjectEvent {
    /// USB HID keyboard page usage, or a Mac function (see `keymap`).
    Key {
        usage: u16,
        down: bool,
    },
    Button {
        button: Button,
        down: bool,
    },
    /// 1/120 notch units, positive is right and up.
    Scroll {
        dx: i32,
        dy: i32,
    },
    MoveTo {
        x: i32,
        y: i32,
    },
}

/// Injects input into the local OS. Implementations stay dumb: the core
/// tracks what is held and releases it.
pub trait InputInjector: Send + std::fmt::Debug {
    fn inject(&mut self, event: &InjectEvent) -> Result<()>;
}

/// An event from a platform capture hook.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Captured {
    /// Swallowed locally, to forward.
    Key { usage: u16, down: bool },
    Button {
        button: Button,
        down: bool,
        suppressed: bool,
    },
    /// Swallowed locally, to forward.
    Scroll { dx: i32, dy: i32 },
    /// Proposed cursor position. While suppressed the cursor stays parked and
    /// the core takes the offset from the parking point as the motion.
    Motion { x: i32, y: i32, suppressed: bool },
    /// The cursor was away from every edge and picture, from a capture that sees
    /// it only at those: the next crossing counts.
    Elsewhere,
    /// The emergency hotkey (Ctrl+Alt+Shift+F12). Suppression is already off.
    Hotkey,
    /// Local input moved to another desktop, such as the security screen of
    /// Ctrl+Alt+Del or the lock screen. Suppression is already off.
    Interrupted,
}

/// Where control can start now ([`Node::crossings`](crate::Node::crossings)).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Crossings {
    /// The outer edges of the local screens with a peer beyond them.
    pub sides: Vec<Side>,
    /// A peer is controlled, or was asked.
    pub away: bool,
}

static EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Milliseconds on a monotonic clock, starting at 1 (0 means "never").
fn now_ms() -> u64 {
    EPOCH.elapsed().as_millis() as u64 + 1
}

/// Whether a lease with `deadline` is active at `now` (both in ms).
pub fn lease_active(deadline: u64, now: u64) -> bool {
    now < deadline
}

/// Local input suppression as a lease: capture hooks swallow input only
/// until the deadline. The core renews it on every keepalive tick, so if the
/// runtime hangs, suppression lapses on its own and local input returns.
///
/// The emergency hotkey [`trip`](Lease::trip)s it: cleared and latched, so no
/// renewal can re-arm it until the core starts a new controller episode
/// ([`unlatch`](Lease::unlatch)). The hotkey therefore holds even if its
/// report to the core is lost.
#[derive(Debug, Default)]
pub struct Lease {
    deadline: AtomicU64,
    latched: AtomicBool,
    /// Media keys go to the peer in this episode (its key map's
    /// `media-keys`); otherwise they stay local while suppressing.
    media: AtomicBool,
}

impl Lease {
    /// Extends the lease. Returns `false` (and changes nothing) while the
    /// hotkey latch is set.
    pub fn renew(&self, length: Duration) -> bool {
        if self.latched.load(Ordering::SeqCst) {
            return false;
        }
        let deadline = now_ms() + length.as_millis() as u64;
        self.deadline.store(deadline, Ordering::SeqCst);
        // A trip between the check and the store must still win.
        if self.latched.load(Ordering::SeqCst) {
            self.clear();
            return false;
        }
        true
    }

    pub fn clear(&self) {
        self.deadline.store(0, Ordering::SeqCst);
    }

    /// Clears the lease and latches it off (emergency hotkey).
    pub fn trip(&self) {
        self.latched.store(true, Ordering::SeqCst);
        self.clear();
    }

    /// Allows renewals again; called when a new controller episode begins.
    pub fn unlatch(&self) {
        self.latched.store(false, Ordering::SeqCst);
    }

    pub fn active(&self) -> bool {
        !self.latched.load(Ordering::SeqCst)
            && lease_active(self.deadline.load(Ordering::SeqCst), now_ms())
    }

    /// Whether media keys go to the peer; set when an episode starts.
    pub fn set_forward_media(&self, on: bool) {
        self.media.store(on, Ordering::SeqCst);
    }

    pub fn forwards_media(&self) -> bool {
        self.media.load(Ordering::SeqCst)
    }
}

/// What a capture hook does with one event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verdict {
    /// Swallow the event instead of passing it to the local OS.
    pub suppress: bool,
    /// Report this to the core.
    pub report: Option<Captured>,
}

const PASS: Verdict = Verdict {
    suppress: false,
    report: None,
};

/// Decision logic of a capture hook, run on the hook thread for every
/// physical (not injected) event:
///
/// - suppresses only while the lease is active;
/// - keys and buttons already down when suppression starts stay local: their
///   repeats and releases pass to the OS and are not forwarded;
/// - media keys stay local unless the lease forwards them (D69);
/// - tracks Ctrl, Alt and Shift from the events it sees (swallowed ones
///   included) and on Ctrl+Alt+Shift+F12 trips the lease itself (cleared and
///   latched), swallows the F12 press and reports [`Captured::Hotkey`];
/// - [`interrupt`](CaptureFilter::interrupt) does the same when the platform
///   sees local input move to another desktop.
#[derive(Debug, Default)]
pub struct CaptureFilter {
    keys_down: BTreeSet<u16>,
    buttons_down: BTreeSet<Button>,
    local_keys: BTreeSet<u16>,
    local_buttons: BTreeSet<Button>,
    was_active: bool,
}

impl CaptureFilter {
    /// Updates the lease state; snapshots what is held when suppression
    /// starts.
    fn active(&mut self, lease: &Lease) -> bool {
        let active = lease.active();
        if active && !self.was_active {
            self.local_keys = self.keys_down.clone();
            self.local_buttons = self.buttons_down.clone();
        } else if !active {
            self.local_keys.clear();
            self.local_buttons.clear();
        }
        self.was_active = active;
        active
    }

    /// A key that was down already when this capture got the keyboard. It stays
    /// local, and counts for the hotkey.
    pub fn already_down(&mut self, usage: u16) {
        self.keys_down.insert(usage);
        self.local_keys.insert(usage);
    }

    /// The keys that are down, as far as the hook saw.
    pub fn held_keys(&self) -> impl Iterator<Item = u16> + '_ {
        self.keys_down.iter().copied()
    }

    fn modifiers_held(&self) -> bool {
        let held = |l, r| self.keys_down.contains(&l) || self.keys_down.contains(&r);
        held(keymap::LEFT_CTRL, keymap::RIGHT_CTRL)
            && held(keymap::LEFT_ALT, keymap::RIGHT_ALT)
            && held(keymap::LEFT_SHIFT, keymap::RIGHT_SHIFT)
    }

    pub fn key(&mut self, usage: u16, down: bool, lease: &Lease) -> Verdict {
        if down && usage == keymap::F12 && self.modifiers_held() {
            lease.trip();
            self.active(lease);
            return Verdict {
                suppress: true,
                report: Some(Captured::Hotkey),
            };
        }
        let active = self.active(lease);
        if down {
            self.keys_down.insert(usage);
        } else {
            self.keys_down.remove(&usage);
        }
        let local = if down {
            self.local_keys.contains(&usage)
        } else {
            self.local_keys.remove(&usage)
        };
        let media_here = keymap::is_media(usage) && !lease.forwards_media();
        if !active || local || media_here {
            return PASS;
        }
        Verdict {
            suppress: true,
            report: Some(Captured::Key { usage, down }),
        }
    }

    /// Local input moved to another desktop (Ctrl+Alt+Del, lock screen,
    /// secure prompt): trips the lease like the hotkey and forgets every held
    /// key and button, whose releases went to the other desktop.
    pub fn interrupt(&mut self, lease: &Lease) -> Verdict {
        lease.trip();
        self.keys_down.clear();
        self.buttons_down.clear();
        self.active(lease);
        Verdict {
            suppress: false,
            report: Some(Captured::Interrupted),
        }
    }

    pub fn button(&mut self, button: Button, down: bool, lease: &Lease) -> Verdict {
        let active = self.active(lease);
        if down {
            self.buttons_down.insert(button);
        } else {
            self.buttons_down.remove(&button);
        }
        let local = if down {
            self.local_buttons.contains(&button)
        } else {
            self.local_buttons.remove(&button)
        };
        let suppress = active && !local;
        Verdict {
            suppress,
            report: Some(Captured::Button {
                button,
                down,
                suppressed: suppress,
            }),
        }
    }

    pub fn scroll(&mut self, dx: i32, dy: i32, lease: &Lease) -> Verdict {
        if !self.active(lease) {
            return PASS;
        }
        Verdict {
            suppress: true,
            report: Some(Captured::Scroll { dx, dy }),
        }
    }

    pub fn motion(&mut self, x: i32, y: i32, lease: &Lease) -> Verdict {
        let suppress = self.active(lease);
        Verdict {
            suppress,
            report: Some(Captured::Motion {
                x,
                y,
                suppressed: suppress,
            }),
        }
    }
}

/// Keys and buttons held down through one side of a control episode. The
/// receiver uses it to release everything it injected; the controller to
/// send releases for what it forwarded.
#[derive(Debug, Default)]
pub struct Held {
    keys: BTreeSet<u16>,
    buttons: BTreeSet<Button>,
}

impl Held {
    /// Records a key event. Returns whether to apply it: presses always
    /// (repeats included), releases only of keys held.
    pub fn key(&mut self, usage: u16, down: bool) -> bool {
        if down {
            self.keys.insert(usage);
            true
        } else {
            self.keys.remove(&usage)
        }
    }

    pub fn button(&mut self, button: Button, down: bool) -> bool {
        if down {
            self.buttons.insert(button);
            true
        } else {
            self.buttons.remove(&button)
        }
    }

    /// Releases for everything held, emptying the tracker.
    pub fn release(&mut self) -> Vec<InjectEvent> {
        let keys = std::mem::take(&mut self.keys).into_iter();
        let buttons = std::mem::take(&mut self.buttons).into_iter();
        keys.map(|usage| InjectEvent::Key { usage, down: false })
            .chain(buttons.map(|button| InjectEvent::Button {
                button,
                down: false,
            }))
            .collect()
    }
}

/// Who owns this device's input. A node is exactly one of these; chains
/// (controlling while controlled) are refused, which prevents routing loops.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Ownership {
    #[default]
    Local,
    /// This device sends its input to `peer` (also while the request is
    /// pending).
    Controlling { peer: DeviceId, episode: u32 },
    /// `peer` sends its input to this device.
    ControlledBy { peer: DeviceId, episode: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum StartError {
    #[error("this device is being controlled")]
    BeingControlled,
    #[error("this device already controls a peer")]
    AlreadyControlling,
}

impl Ownership {
    /// Local starts controlling `peer`.
    pub fn start_controlling(&mut self, peer: DeviceId, episode: u32) -> Result<(), StartError> {
        match self {
            Ownership::Local => {
                *self = Ownership::Controlling { peer, episode };
                Ok(())
            }
            Ownership::Controlling { .. } => Err(StartError::AlreadyControlling),
            Ownership::ControlledBy { .. } => Err(StartError::BeingControlled),
        }
    }

    /// An `InputOpen` from `peer`. `allowed`: the peer has control
    /// permission; `supported`: this device can inject.
    pub fn accept(
        &mut self,
        peer: DeviceId,
        episode: u32,
        allowed: bool,
        supported: bool,
    ) -> Result<(), RejectReason> {
        if !supported {
            return Err(RejectReason::Unsupported);
        }
        if !allowed {
            return Err(RejectReason::NotAllowed);
        }
        if *self != Ownership::Local {
            return Err(RejectReason::Busy);
        }
        *self = Ownership::ControlledBy { peer, episode };
        Ok(())
    }

    /// Ends our controlling episode `episode`. Returns whether it was current.
    pub fn end_controlling(&mut self, episode: u32) -> bool {
        let current = matches!(*self, Ownership::Controlling { episode: e, .. } if e == episode);
        if current {
            *self = Ownership::Local;
        }
        current
    }

    /// Ends `peer`'s episode `episode` controlling us.
    pub fn end_controlled(&mut self, peer: DeviceId, episode: u32) -> bool {
        let current = *self == Ownership::ControlledBy { peer, episode };
        if current {
            *self = Ownership::Local;
        }
        current
    }

    pub fn peer(&self) -> Option<DeviceId> {
        match *self {
            Ownership::Local => None,
            Ownership::Controlling { peer, .. } | Ownership::ControlledBy { peer, .. } => {
                Some(peer)
            }
        }
    }
}

/// Where a peer sits relative to this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Left,
    Right,
    Above,
    Below,
}

impl Side {
    pub const ALL: [Side; 4] = [Side::Left, Side::Right, Side::Above, Side::Below];

    pub fn opposite(self) -> Side {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
            Side::Above => Side::Below,
            Side::Below => Side::Above,
        }
    }
}

impl std::str::FromStr for Side {
    type Err = crate::Error;

    fn from_str(s: &str) -> Result<Side> {
        match s {
            "left" => Ok(Side::Left),
            "right" => Ok(Side::Right),
            "above" => Ok(Side::Above),
            "below" => Ok(Side::Below),
            _ => Err(crate::Error::Config(format!(
                "unknown side {s:?}; use left, right, above or below"
            ))),
        }
    }
}

impl std::fmt::Display for Side {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Side::Left => "left",
            Side::Right => "right",
            Side::Above => "above",
            Side::Below => "below",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placement {
    pub id: DeviceId,
    pub side: Side,
}

/// What a local monitor shows of a peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewAssignment {
    /// See [`DisplayRequest::slot`](crate::protocol::DisplayRequest::slot).
    pub slot: u32,
    pub peer: DeviceId,
    /// Applies while a local screen has this position and size.
    pub monitor: ScreenInfo,
    pub target: DisplayTarget,
}

/// A sound of a peer that this device plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioListen {
    pub peer: DeviceId,
    pub source: AudioSource,
    /// 0 to 100.
    #[serde(default = "full_volume")]
    pub volume: u8,
    #[serde(default)]
    pub muted: bool,
    /// Where it plays. Missing from files written before destinations.
    #[serde(default)]
    pub to: Destination,
}

fn full_volume() -> u8 {
    100
}

/// Sounds of peers this device plays, in total. One per peer and source.
pub const MAX_LISTENS: usize = 16;
/// Placed peers: one per side.
pub const MAX_PLACEMENTS: usize = 4;
/// Local monitors that show a peer.
pub const MAX_VIEWS: usize = 16;
/// The [`DisplayRequest::slot`](crate::protocol::DisplayRequest::slot) of a
/// camera, which no assignment gets.
pub const CAMERA_SLOT: u32 = u32::MAX;
/// Key maps, one per peer.
pub const MAX_KEYMAPS: usize = 64;

/// What `layout.json` holds, and what a workstation context keeps as this
/// device's part of a setup.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct Setup {
    pub peers: Vec<Placement>,
    #[serde(default)]
    pub views: Vec<ViewAssignment>,
    #[serde(default)]
    pub keys: Vec<PeerKeys>,
    #[serde(default)]
    pub listens: Vec<AudioListen>,
}

impl Setup {
    /// Bounds a setup from a file that may have been edited by hand: no camera
    /// among the views, because one must never turn on by itself, at most
    /// [`MAX_PLACEMENTS`], [`MAX_VIEWS`] and [`MAX_KEYMAPS`], no empty key
    /// maps, one listen per peer and source (the first), at most
    /// [`MAX_LISTENS`], volumes up to 100.
    pub fn normalize(&mut self) {
        self.peers.truncate(MAX_PLACEMENTS);
        let display = |v: &ViewAssignment| v.target != DisplayTarget::Camera;
        self.views.retain(|v| display(v) && v.slot != CAMERA_SLOT);
        self.views.truncate(MAX_VIEWS);
        // Left empty by names that were skipped.
        self.keys.retain(|k| !k.map.is_empty());
        self.keys.truncate(MAX_KEYMAPS);
        let mut seen = Vec::new();
        self.listens.retain(|l| {
            let new = !seen.contains(&(l.peer, l.source));
            seen.push((l.peer, l.source));
            new
        });
        self.listens.truncate(MAX_LISTENS);
        for listen in &mut self.listens {
            listen.volume = listen.volume.min(100);
        }
    }

    /// Removes everything about a peer.
    pub fn forget(&mut self, id: DeviceId) {
        self.peers.retain(|p| p.id != id);
        self.views.retain(|v| v.peer != id);
        self.keys.retain(|k| k.peer != id);
        self.listens.retain(|l| l.peer != id);
    }
}

/// The key map for keys sent to `peer`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeerKeys {
    pub peer: DeviceId,
    #[serde(flatten)]
    pub map: KeyMap,
}

/// Where peers sit relative to this device (at most one per side), which
/// monitors show them (at most one thing each), the key maps for keys sent to them
/// and the sounds of theirs that it plays, persisted as `layout.json`.
pub struct Layout {
    path: PathBuf,
    file: Setup,
}

impl Layout {
    pub fn load(home: &Path) -> Result<Layout> {
        let path = home.join("layout.json");
        let mut file: Setup = read_json(&path)?.unwrap_or_default();
        file.normalize();
        Ok(Layout { path, file })
    }

    /// Everything `layout.json` holds.
    pub fn setup(&self) -> &Setup {
        &self.file
    }

    pub fn keymap(&self, id: DeviceId) -> Option<&KeyMap> {
        self.file.keys.iter().find(|k| k.peer == id).map(|k| &k.map)
    }

    /// Sets the key map for `id`, or removes it with `None` or a map that
    /// changes nothing, and saves if something changed.
    pub fn set_keymap(&mut self, id: DeviceId, map: Option<KeyMap>) -> Result<()> {
        let mut file = self.file.clone();
        file.keys.retain(|k| k.peer != id);
        if let Some(map) = map.filter(|m| !m.is_empty()) {
            if file.keys.len() >= MAX_KEYMAPS {
                return Err(crate::Error::Config(format!(
                    "at most {MAX_KEYMAPS} devices can have a key map"
                )));
            }
            file.keys.push(PeerKeys { peer: id, map });
        }
        self.set(file)
    }

    pub fn placements(&self) -> &[Placement] {
        &self.file.peers
    }

    pub fn views(&self) -> &[ViewAssignment] {
        &self.file.views
    }

    pub fn listens(&self) -> &[AudioListen] {
        &self.file.listens
    }

    /// Plays `source` of `peer` on `to` from now on and saves. Returns the
    /// entry as it was if it was there already.
    pub fn listen(
        &mut self,
        peer: DeviceId,
        source: AudioSource,
        to: Destination,
    ) -> Result<AudioListen> {
        let same = |l: &&AudioListen| (l.peer, l.source) == (peer, source);
        if let Some(listen) = self.file.listens.iter().find(same) {
            return Ok(*listen);
        }
        let mut file = self.file.clone();
        let listen = AudioListen {
            peer,
            source,
            volume: full_volume(),
            muted: false,
            to,
        };
        file.listens.push(listen);
        self.set(file)?;
        Ok(listen)
    }

    /// Stops playing `source` of `peer` and saves. Returns whether it played.
    pub fn unlisten(&mut self, peer: DeviceId, source: AudioSource) -> Result<bool> {
        let mut file = self.file.clone();
        file.listens
            .retain(|l| (l.peer, l.source) != (peer, source));
        let found = file != self.file;
        self.set(file)?;
        Ok(found)
    }

    /// Replaces the volume, mute and destination of a listen and saves. Returns whether
    /// it is there.
    pub fn set_listen(&mut self, listen: AudioListen) -> Result<bool> {
        let mut file = self.file.clone();
        let same = |l: &&mut AudioListen| (l.peer, l.source) == (listen.peer, listen.source);
        let Some(entry) = file.listens.iter_mut().find(same) else {
            return Ok(false);
        };
        *entry = listen;
        self.set(file)?;
        Ok(true)
    }

    pub fn side_of(&self, id: DeviceId) -> Option<Side> {
        let placement = self.file.peers.iter().find(|p| p.id == id);
        placement.map(|p| p.side)
    }

    /// Saves and takes over `file` if it differs.
    fn set(&mut self, file: Setup) -> Result<()> {
        if self.file != file {
            write_json(&self.path, &file)?;
            self.file = file;
        }
        Ok(())
    }

    /// Places `id` on `side` (replacing any peer there), or removes it with
    /// `None`, and saves if something changed.
    pub fn place(&mut self, id: DeviceId, side: Option<Side>) -> Result<()> {
        let mut file = self.file.clone();
        file.peers.retain(|p| p.id != id && Some(p.side) != side);
        if let Some(side) = side {
            file.peers.push(Placement { id, side });
        }
        self.set(file)
    }

    /// Shows `target` of `peer` on `monitor`, instead of what it shows now,
    /// and saves. A replacement keeps the slot, so that the peer replaces its
    /// virtual display as well.
    pub fn view(
        &mut self,
        peer: DeviceId,
        monitor: ScreenInfo,
        target: DisplayTarget,
    ) -> Result<ViewAssignment> {
        let mut file = self.file.clone();
        let views = &mut file.views;
        let old = views.iter().position(|v| v.monitor.same_place(&monitor));
        let slot = match old.map(|i| views.remove(i)) {
            Some(old) => old.slot,
            None => (0..)
                .find(|slot| views.iter().all(|v| v.slot != *slot))
                .unwrap_or_default(),
        };
        let view = ViewAssignment {
            slot,
            peer,
            monitor,
            target,
        };
        views.push(view);
        self.set(file)?;
        Ok(view)
    }

    /// Removes what `monitor` shows and saves. Returns whether there was
    /// something.
    pub fn unview(&mut self, monitor: &ScreenInfo) -> Result<bool> {
        let mut file = self.file.clone();
        file.views.retain(|v| !v.monitor.same_place(monitor));
        let found = file != self.file;
        self.set(file)?;
        Ok(found)
    }

    /// Removes everything about a peer and saves.
    pub fn forget(&mut self, id: DeviceId) -> Result<()> {
        let mut file = self.file.clone();
        file.forget(id);
        self.set(file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: u16 = 0x04;
    const ENTER: u16 = 0x28;

    fn on() -> Lease {
        let lease = Lease::default();
        lease.renew(Duration::from_secs(600));
        lease
    }

    fn swallowed_key(usage: u16, down: bool) -> Verdict {
        Verdict {
            suppress: true,
            report: Some(Captured::Key { usage, down }),
        }
    }

    #[test]
    fn lease_is_a_pure_deadline() {
        assert!(lease_active(100, 99));
        assert!(!lease_active(100, 100));
        assert!(!lease_active(0, 1), "a cleared lease is never active");
        let lease = Lease::default();
        assert!(!lease.active());
        lease.renew(Duration::from_secs(600));
        assert!(lease.active());
        lease.clear();
        assert!(!lease.active());
        lease.renew(Duration::ZERO);
        assert!(!lease.active(), "an expired lease lapses by itself");
    }

    #[test]
    fn tripped_lease_stays_off_until_unlatched() {
        let lease = Lease::default();
        assert!(lease.renew(Duration::from_secs(600)));
        lease.trip();
        assert!(!lease.active());
        assert!(!lease.renew(Duration::from_secs(600)), "renewal refused");
        assert!(!lease.active(), "the hotkey holds");
        lease.clear();
        assert!(!lease.renew(Duration::from_secs(600)));
        // A new controller episode begins.
        lease.unlatch();
        assert!(lease.renew(Duration::from_secs(600)));
        assert!(lease.active());
    }

    #[test]
    fn hotkey_in_the_filter_latches_the_lease() {
        let mut f = CaptureFilter::default();
        let lease = on();
        for m in [keymap::LEFT_CTRL, keymap::LEFT_ALT, keymap::LEFT_SHIFT] {
            f.key(m, true, &lease);
        }
        f.key(keymap::F12, true, &lease);
        assert!(!lease.renew(Duration::from_secs(600)));
        assert!(!lease.active());
        assert_eq!(f.key(A, true, &lease), PASS);
        lease.unlatch();
        assert!(lease.renew(Duration::from_secs(600)));
        assert!(lease.active());
    }

    #[test]
    fn filter_passes_everything_without_lease() {
        let mut f = CaptureFilter::default();
        let lease = Lease::default();
        assert_eq!(f.key(A, true, &lease), PASS);
        assert_eq!(f.scroll(0, 120, &lease), PASS);
        let v = f.motion(5, 6, &lease);
        assert!(!v.suppress);
        assert_eq!(
            v.report,
            Some(Captured::Motion {
                x: 5,
                y: 6,
                suppressed: false
            })
        );
        let v = f.button(Button::Left, true, &lease);
        assert!(!v.suppress);
    }

    #[test]
    fn filter_suppresses_while_leased() {
        let mut f = CaptureFilter::default();
        let lease = on();
        assert_eq!(f.key(A, true, &lease), swallowed_key(A, true));
        assert_eq!(f.key(A, false, &lease), swallowed_key(A, false));
        assert_eq!(
            f.scroll(-120, 0, &lease).report,
            Some(Captured::Scroll { dx: -120, dy: 0 })
        );
        assert!(f.button(Button::Right, true, &lease).suppress);
        assert!(f.motion(1, 1, &lease).suppress);
        lease.clear();
        assert_eq!(f.key(A, true, &lease), PASS);
    }

    /// Enter held while typing `control <peer>`: its repeats and release go
    /// to the local OS, never to the peer.
    #[test]
    fn keys_held_when_control_starts_stay_local() {
        let mut f = CaptureFilter::default();
        let lease = Lease::default();
        assert_eq!(f.key(ENTER, true, &lease), PASS);
        assert!(!f.button(Button::Left, true, &lease).suppress);
        lease.renew(Duration::from_secs(600));
        assert_eq!(f.key(ENTER, true, &lease), PASS, "repeat stays local");
        assert_eq!(f.key(A, true, &lease), swallowed_key(A, true));
        assert_eq!(f.key(ENTER, false, &lease), PASS, "release stays local");
        let v = f.button(Button::Left, false, &lease);
        assert!(!v.suppress, "button release stays local");
        // Pressed again during control: now it is forwarded.
        assert_eq!(f.key(ENTER, true, &lease), swallowed_key(ENTER, true));
        assert!(f.button(Button::Left, true, &lease).suppress);
    }

    /// Keys pressed during control and released after it ended pass locally
    /// (the peer gets its releases from the controller and receiver).
    #[test]
    fn release_after_control_ends_is_local() {
        let mut f = CaptureFilter::default();
        let lease = on();
        assert!(f.key(A, true, &lease).suppress);
        lease.clear();
        assert_eq!(f.key(A, false, &lease), PASS);
    }

    #[test]
    fn hotkey_clears_lease_in_the_hook() {
        for (ctrl, alt, shift) in [
            (keymap::LEFT_CTRL, keymap::LEFT_ALT, keymap::LEFT_SHIFT),
            (keymap::RIGHT_CTRL, keymap::RIGHT_ALT, keymap::RIGHT_SHIFT),
        ] {
            let mut f = CaptureFilter::default();
            let lease = on();
            // The modifiers are swallowed (forwarded) but still tracked.
            for m in [ctrl, alt, shift] {
                assert!(f.key(m, true, &lease).suppress);
            }
            let v = f.key(keymap::F12, true, &lease);
            assert_eq!(
                v,
                Verdict {
                    suppress: true,
                    report: Some(Captured::Hotkey)
                }
            );
            assert!(!lease.active());
            // Local input is back at once.
            assert_eq!(f.key(A, true, &lease), PASS);
            assert_eq!(f.key(keymap::F12, false, &lease), PASS);
        }
        // F12 without all three modifiers is an ordinary key.
        let mut f = CaptureFilter::default();
        let lease = on();
        f.key(keymap::LEFT_CTRL, true, &lease);
        f.key(keymap::LEFT_ALT, true, &lease);
        assert_eq!(
            f.key(keymap::F12, true, &lease),
            swallowed_key(keymap::F12, true)
        );
        // A released modifier no longer counts.
        f.key(keymap::LEFT_SHIFT, true, &lease);
        f.key(keymap::LEFT_SHIFT, false, &lease);
        assert!(lease.active());
        assert_eq!(
            f.key(keymap::F12, true, &lease),
            swallowed_key(keymap::F12, true)
        );
    }

    /// Ctrl and Alt were down when Ctrl+Alt+Del took input away; their
    /// releases never came back.
    #[test]
    fn interrupt_latches_the_lease_and_forgets_held_input() {
        let mut f = CaptureFilter::default();
        let lease = on();
        f.key(keymap::LEFT_CTRL, true, &lease);
        f.key(keymap::LEFT_ALT, true, &lease);
        f.button(Button::Left, true, &lease);
        assert_eq!(
            f.interrupt(&lease),
            Verdict {
                suppress: false,
                report: Some(Captured::Interrupted)
            }
        );
        assert!(!lease.active());
        assert!(!lease.renew(Duration::from_secs(600)), "latched");
        lease.unlatch();
        assert!(lease.renew(Duration::from_secs(600)));
        // Ctrl and Alt are no longer held, so this is no hotkey.
        assert_eq!(
            f.key(keymap::LEFT_SHIFT, true, &lease),
            swallowed_key(keymap::LEFT_SHIFT, true)
        );
        assert_eq!(
            f.key(keymap::F12, true, &lease),
            swallowed_key(keymap::F12, true)
        );
        // Nor do they stay local as if held since before.
        assert_eq!(
            f.key(keymap::LEFT_CTRL, true, &lease),
            swallowed_key(keymap::LEFT_CTRL, true)
        );
        assert!(f.button(Button::Left, true, &lease).suppress);
    }

    #[test]
    fn media_keys_stay_local_unless_the_key_map_forwards_them() {
        let mut f = CaptureFilter::default();
        let lease = on();
        for usage in [keymap::PLAY_PAUSE, keymap::STOP, keymap::VOLUME_DOWN] {
            assert_eq!(f.key(usage, true, &lease), PASS, "{usage:#x}");
            assert_eq!(f.key(usage, false, &lease), PASS, "{usage:#x}");
        }
        assert_eq!(f.key(A, true, &lease), swallowed_key(A, true));
        lease.set_forward_media(true);
        for usage in [keymap::PLAY_PAUSE, keymap::MUTE, keymap::NEXT_TRACK] {
            assert_eq!(f.key(usage, true, &lease), swallowed_key(usage, true));
            assert_eq!(f.key(usage, false, &lease), swallowed_key(usage, false));
        }
        // Not suppressing: local either way.
        lease.clear();
        assert_eq!(f.key(keymap::PLAY_PAUSE, true, &lease), PASS);
    }

    #[test]
    fn hotkey_works_when_not_suppressing() {
        let mut f = CaptureFilter::default();
        let lease = Lease::default();
        for m in [keymap::LEFT_CTRL, keymap::RIGHT_ALT, keymap::LEFT_SHIFT] {
            assert_eq!(f.key(m, true, &lease), PASS);
        }
        assert_eq!(
            f.key(keymap::F12, true, &lease).report,
            Some(Captured::Hotkey)
        );
    }

    #[test]
    fn held_releases_what_was_pressed() {
        let mut h = Held::default();
        assert!(h.key(A, true));
        assert!(h.key(A, true), "repeats apply");
        assert!(h.key(ENTER, true));
        assert!(h.key(ENTER, false));
        assert!(!h.key(ENTER, false), "stray release is dropped");
        assert!(h.button(Button::Back, true));
        assert_eq!(
            h.release(),
            vec![
                InjectEvent::Key {
                    usage: A,
                    down: false
                },
                InjectEvent::Button {
                    button: Button::Back,
                    down: false
                }
            ]
        );
        assert!(h.release().is_empty());
    }

    #[test]
    fn ownership_transitions() {
        let (a, b) = (DeviceId([1; 32]), DeviceId([2; 32]));
        let mut o = Ownership::Local;
        o.start_controlling(a, 1).unwrap();
        assert_eq!(o.peer(), Some(a));
        assert_eq!(
            o.start_controlling(b, 2),
            Err(StartError::AlreadyControlling)
        );
        // A controlling node rejects controllers: no chains.
        assert_eq!(o.accept(b, 7, true, true), Err(RejectReason::Busy));
        assert!(!o.end_controlling(2), "stale episode");
        assert!(!o.end_controlled(a, 1), "wrong role");
        assert!(o.end_controlling(1));
        assert_eq!(o, Ownership::Local);

        o.accept(a, 5, true, true).unwrap();
        assert_eq!(
            o,
            Ownership::ControlledBy {
                peer: a,
                episode: 5
            }
        );
        // A controlled node cannot start controlling: no chains.
        assert_eq!(o.start_controlling(b, 3), Err(StartError::BeingControlled));
        // A second controller gets Busy.
        assert_eq!(o.accept(b, 1, true, true), Err(RejectReason::Busy));
        assert!(!o.end_controlled(b, 5));
        assert!(!o.end_controlled(a, 4));
        assert!(!o.end_controlling(5), "wrong role");
        assert!(o.end_controlled(a, 5));
        assert_eq!(o, Ownership::Local);
        assert_eq!(o.peer(), None);
    }

    #[test]
    fn ownership_rejections_in_order() {
        let a = DeviceId([1; 32]);
        let mut o = Ownership::Local;
        assert_eq!(o.accept(a, 1, true, false), Err(RejectReason::Unsupported));
        assert_eq!(o.accept(a, 1, false, true), Err(RejectReason::NotAllowed));
        assert_eq!(o, Ownership::Local, "rejections change nothing");
        o.start_controlling(DeviceId([2; 32]), 1).unwrap();
        assert_eq!(o.accept(a, 1, false, true), Err(RejectReason::NotAllowed));
    }

    #[test]
    fn layout_stores_one_view_per_monitor() {
        let home = crate::temp_dir("layout-views");
        let (a, b) = (DeviceId([1; 32]), DeviceId([2; 32]));
        // A file from before there were views.
        let old = format!(r#"{{"peers":[{{"id":"{a}","side":"left"}}]}}"#);
        std::fs::write(home.join("layout.json"), old).unwrap();
        let mut layout = Layout::load(&home).unwrap();
        assert_eq!(layout.side_of(a), Some(Side::Left));
        assert!(layout.views().is_empty());
        assert!(layout.listens().is_empty());

        let monitor = |x, scale_milli| ScreenInfo {
            x,
            y: 0,
            width: 2560,
            height: 1440,
            scale_milli,
            primary: x == 0,
        };
        let target = DisplayTarget::Screen(monitor(0, 2000));
        let first = layout.view(a, monitor(0, 1000), target).unwrap();
        let second = layout.view(a, monitor(2560, 1000), target).unwrap();
        assert_ne!(first.slot, second.slot);
        // The same place at another scale is the same monitor. The slot stays,
        // so the source replaces its virtual display too.
        let replaced = layout.view(b, monitor(0, 1250), target).unwrap();
        assert_eq!(replaced.slot, first.slot);
        let stored = Layout::load(&home).unwrap();
        assert_eq!(stored.views(), [second, replaced]);

        assert!(layout.unview(&monitor(0, 1000)).unwrap());
        assert!(!layout.unview(&monitor(0, 1000)).unwrap());
        let third = layout.view(b, monitor(0, 1000), target).unwrap();
        assert_ne!(third.slot, second.slot);
        // Unpairing forgets both what it shows and where it sits.
        layout.forget(a).unwrap();
        let stored = Layout::load(&home).unwrap();
        assert_eq!(stored.views(), [third]);
        assert_eq!(stored.side_of(a), None);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn layout_listens_from_a_file_edited_by_hand_are_bounded() {
        let home = crate::temp_dir("layout-listens");
        let peers: Vec<DeviceId> = (0..20).map(|n| DeviceId([n; 32])).collect();
        let listen = |peer: &DeviceId, source, volume| {
            format!(r#"{{"peer":"{peer}","source":"{source}","volume":{volume}}}"#)
        };
        // A duplicate with another volume, a volume above 100 played on the
        // virtual microphone, then more than the limit. Listens from before
        // destinations play on the speakers.
        let mut listens = vec![
            listen(&peers[0], "system", 40),
            listen(&peers[0], "system", 90),
            listen(&peers[0], "microphone", 250).replace('}', r#","to":"virtual_microphone"}"#),
        ];
        listens.extend(peers[1..].iter().map(|p| listen(p, "system", 100)));
        let file = format!(r#"{{"peers":[],"listens":[{}]}}"#, listens.join(","));
        std::fs::write(home.join("layout.json"), file).unwrap();
        let layout = Layout::load(&home).unwrap();
        let listens = layout.listens();
        assert_eq!(listens.len(), MAX_LISTENS);
        assert_eq!(
            (listens[0].source, listens[0].volume),
            (AudioSource::System, 40)
        );
        assert_eq!(
            (listens[1].source, listens[1].volume),
            (AudioSource::Microphone, 100)
        );
        assert_eq!(
            (listens[0].to, listens[1].to),
            (Destination::Speakers, Destination::VirtualMicrophone)
        );
        assert_eq!(listens[2].peer, peers[1]);
    }

    #[test]
    fn layout_keeps_key_maps_by_name() {
        let home = crate::temp_dir("layout-keys");
        let (a, b, c) = (DeviceId([1; 32]), DeviceId([2; 32]), DeviceId([3; 32]));
        // Edited by hand: an unknown name, and a map with nothing it knows.
        let edited = format!(
            r#"{{"peers":[],"keys":[
                {{"peer":"{a}","fkeys":"mac","map":{{"ControlLeft":"MetaLeft","KeyQ":"Hyper"}}}},
                {{"peer":"{b}","map":{{"Hyper":"KeyA"}}}}]}}"#
        );
        std::fs::write(home.join("layout.json"), edited).unwrap();
        let mut layout = Layout::load(&home).unwrap();
        let mut expected = KeyMap::default();
        expected.set(keymap::LEFT_CTRL, keymap::LEFT_META).unwrap();
        expected.fkeys = keymap::FKeys::Mac;
        assert_eq!(layout.keymap(a), Some(&expected));
        assert_eq!(layout.keymap(b), None);

        let ctrl_is_command = KeyMap::presets(&["ctrl-is-command"]).unwrap();
        layout.set_keymap(c, Some(ctrl_is_command.clone())).unwrap();
        let text = std::fs::read_to_string(home.join("layout.json")).unwrap();
        assert!(text.contains(r#""AltLeft": "ControlLeft""#), "{text}");
        let mut layout = Layout::load(&home).unwrap();
        assert_eq!(layout.keymap(c), Some(&ctrl_is_command));
        layout.set_keymap(c, Some(KeyMap::default())).unwrap();
        assert_eq!(
            Layout::load(&home).unwrap().keymap(c),
            None,
            "empty map removed"
        );
        layout.forget(a).unwrap();
        assert_eq!(Layout::load(&home).unwrap().keymap(a), None);
        // The bound of a file edited by hand holds when maps are set too.
        for n in 0..MAX_KEYMAPS as u8 {
            let map = Some(ctrl_is_command.clone());
            layout
                .set_keymap(DeviceId([100u8.wrapping_add(n); 32]), map)
                .unwrap();
        }
        assert!(layout.set_keymap(a, Some(ctrl_is_command.clone())).is_err());
        // Replacing a map that exists is no new one.
        let first = DeviceId([100; 32]);
        layout.set_keymap(first, Some(ctrl_is_command)).unwrap();
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn layout_places_one_peer_per_side_and_persists() {
        let home = crate::temp_dir("layout");
        let (a, b) = (DeviceId([1; 32]), DeviceId([2; 32]));
        let mut layout = Layout::load(&home).unwrap();
        layout.place(a, Some(Side::Right)).unwrap();
        layout.place(b, Some(Side::Left)).unwrap();
        layout.place(b, Some(Side::Right)).unwrap();
        assert_eq!(layout.side_of(a), None, "b replaced a on the right");
        let reloaded = Layout::load(&home).unwrap();
        assert_eq!(
            reloaded.placements(),
            &[Placement {
                id: b,
                side: Side::Right
            }]
        );
        let mut layout = reloaded;
        layout.place(b, None).unwrap();
        assert!(Layout::load(&home).unwrap().placements().is_empty());
        assert!("up".parse::<Side>().is_err());
        assert_eq!("below".parse::<Side>().unwrap(), Side::Below);
        std::fs::remove_dir_all(home).unwrap();
    }
}
