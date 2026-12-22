//! Edge crossing and pointer mapping between this device and its peers,
//! without I/O. [`KvmController`] consumes captured events, screens, the
//! layout and the projections and emits [`Action`]s for the node to carry out.
//!
//! Over an edge, to a peer placed beside this device:
//!
//! - Only the outer edges of the union of local screens count.
//! - Entry is proportional: the fraction along the bounding box of our
//!   screens on that axis maps to the same fraction along the peer's.
//! - While controlling, local motion (offset from the parking point at the
//!   centre of the primary screen) is converted through logical pixels into
//!   a virtual cursor in the peer's pointer units, clamped to its screens.
//! - Crossing is blocked while a mouse button is held (no cross-machine
//!   drag) and disarmed after control ends until the cursor leaves the edge.
//!
//! Through a [`Projection`], a local monitor that shows a peer's screen (D28):
//!
//! - The pointer on that monitor controls the peer at the matching point.
//! - The virtual cursor moves in local coordinates, so the arrangement of the
//!   local monitors decides where it goes. The real cursor is parked in the
//!   middle of the monitor where control was entered.
//! - Screens shown here are left out of the edge geometry above.

use std::collections::{BTreeSet, HashMap};

use crate::DeviceId;
use crate::kvm::{Captured, Placement, Side};
use crate::protocol::{Button, InputFrame, ScreenInfo};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Request control of `peer`; `at` is the entry point in its units.
    StartControl {
        peer: DeviceId,
        at: (i32, i32),
    },
    /// Turn local suppression on (lease) or off.
    SetSuppress(bool),
    /// Move the local cursor (parking).
    Warp {
        x: i32,
        y: i32,
    },
    /// New pointer position on the controlled peer.
    Pointer {
        x: i32,
        y: i32,
    },
    Forward(InputFrame),
    /// End the episode. Local suppression is already off.
    StopControl {
        warp_local_to: Option<(i32, i32)>,
        reason: &'static str,
    },
}

/// A local monitor that shows a peer's screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Projection {
    pub monitor: ScreenInfo,
    pub peer: DeviceId,
    /// In the peer's pointer units.
    pub screen: ScreenInfo,
}

impl Projection {
    /// The point of the peer's screen shown at `x`, `y` on the monitor: the
    /// first pixel maps to the first, the last to the last.
    fn map(&self, (x, y): (i32, i32)) -> (i32, i32) {
        let axis = |v: i32, from: i32, from_len: u32, to: i32, to_len: u32| {
            let steps = f64::from(from_len.max(2) - 1);
            let fraction = (f64::from(v - from) / steps).clamp(0.0, 1.0);
            to + (fraction * f64::from(to_len.max(1) - 1)).round() as i32
        };
        let (m, s) = (&self.monitor, &self.screen);
        (
            axis(x, m.x, m.width, s.x, s.width),
            axis(y, m.y, m.height, s.y, s.height),
        )
    }
}

/// The virtual cursor of a control episode.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Remote {
    peer: DeviceId,
    /// The projected monitor where control was entered. `x` and `y` are local
    /// coordinates then, and the peer's pointer units without it.
    through: Option<ScreenInfo>,
    x: f64,
    y: f64,
    /// Position on the peer, as sent last.
    sent: (i32, i32),
}

impl Remote {
    fn through(p: &Projection, at: (i32, i32)) -> Remote {
        Remote {
            peer: p.peer,
            through: Some(p.monitor),
            x: at.0.into(),
            y: at.1.into(),
            sent: p.map(at),
        }
    }

    fn beside(peer: DeviceId, at: (i32, i32)) -> Remote {
        Remote {
            peer,
            through: None,
            x: at.0.into(),
            y: at.1.into(),
            sent: at,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Mode {
    Local,
    /// Waiting for the peer to accept.
    Pending(Remote),
    Controlling(Remote),
}

#[derive(Debug)]
pub struct KvmController {
    local: Vec<ScreenInfo>,
    layout: Vec<Placement>,
    peers: HashMap<DeviceId, Vec<ScreenInfo>>,
    projections: Vec<Projection>,
    mode: Mode,
    buttons: BTreeSet<Button>,
    armed: bool,
    /// Where the local cursor was last.
    cursor: Option<(i32, i32)>,
    /// The button pressed last, if input was local then.
    pressed: Option<Button>,
}

impl Default for KvmController {
    fn default() -> Self {
        KvmController {
            local: Vec::new(),
            layout: Vec::new(),
            peers: HashMap::new(),
            projections: Vec::new(),
            mode: Mode::Local,
            buttons: BTreeSet::new(),
            armed: true,
            cursor: None,
            pressed: None,
        }
    }
}

impl KvmController {
    pub fn set_local_screens(&mut self, screens: Vec<ScreenInfo>) {
        self.local = screens;
    }

    /// An empty list forgets the peer (disconnected).
    pub fn set_peer_screens(&mut self, peer: DeviceId, screens: Vec<ScreenInfo>) {
        if screens.is_empty() {
            self.peers.remove(&peer);
        } else {
            self.peers.insert(peer, screens);
        }
    }

    pub fn set_layout(&mut self, layout: &[Placement]) {
        self.layout = layout.to_vec();
    }

    /// Sets which local monitors show a peer. Control through a monitor that
    /// no longer shows the peer ends; a screen that moved only remaps.
    pub fn set_projections(&mut self, projections: Vec<Projection>) -> Vec<Action> {
        self.projections = projections;
        let (Mode::Pending(mut remote) | Mode::Controlling(mut remote)) = self.mode else {
            return Vec::new();
        };
        let Some(through) = remote.through else {
            return Vec::new();
        };
        let controlling = matches!(self.mode, Mode::Controlling(_));
        let at = (remote.x as i32, remote.y as i32);
        let shows_peer = |p: &&Projection| p.peer == remote.peer;
        let Some(here) = self.projection_at(at).filter(shows_peer) else {
            return if controlling {
                self.leave(at, "display closed")
            } else {
                self.stop("display closed")
            };
        };
        let mut actions = Vec::new();
        let mut shown = self.projections.iter().filter(shows_peer);
        if !shown.any(|p| p.monitor.same_place(&through)) {
            // No window hides the parked cursor there any more.
            let (x, y) = center(&here.monitor);
            remote.through = Some(here.monitor);
            actions.push(Action::Warp { x, y });
        }
        let (x, y) = here.map(at);
        if (x, y) != remote.sent {
            remote.sent = (x, y);
            actions.push(Action::Pointer { x, y });
        }
        if controlling {
            self.mode = Mode::Controlling(remote);
            actions
        } else {
            self.mode = Mode::Pending(remote);
            Vec::new()
        }
    }

    fn projection_at(&self, (x, y): (i32, i32)) -> Option<&Projection> {
        self.projections.iter().find(|p| p.monitor.contains(x, y))
    }

    /// The peer's screens that are not shown here.
    fn beside(&self, peer: DeviceId) -> Vec<ScreenInfo> {
        let shown = |s: &ScreenInfo| {
            let mut own = self.projections.iter().filter(|p| p.peer == peer);
            own.any(|p| p.screen.same_place(s))
        };
        let screens = self.peers.get(&peer).into_iter().flatten();
        screens.filter(|s| !shown(s)).copied().collect()
    }

    /// The sides of the local screens beyond which a peer can be controlled now, for a capture
    /// that must say beforehand where it wants to be told.
    pub fn sides(&self) -> Vec<Side> {
        let leads = |p: &&Placement| !self.beside(p.id).is_empty();
        self.layout.iter().filter(leads).map(|p| p.side).collect()
    }

    /// Whether a peer is controlled or asked for control.
    pub fn is_away(&self) -> bool {
        self.mode != Mode::Local
    }

    fn side_of(&self, peer: DeviceId) -> Option<Side> {
        self.layout.iter().find(|p| p.id == peer).map(|p| p.side)
    }

    /// The monitor in whose centre the cursor is parked: where a projection
    /// was entered, else the primary one.
    fn parking(&self, remote: &Remote) -> Option<ScreenInfo> {
        remote.through.or(primary(&self.local).copied())
    }

    pub fn on_captured(&mut self, event: Captured) -> Vec<Action> {
        let controlling = match self.mode {
            Mode::Controlling(remote) => Some(remote.sent),
            _ => None,
        };
        if let Captured::Motion {
            x,
            y,
            suppressed: false,
        } = event
        {
            self.cursor = nearest(&self.local, x, y);
        }
        match event {
            Captured::Key { usage, down } => controlling
                .map(|_| Action::Forward(InputFrame::Key { usage, down }))
                .into_iter()
                .collect(),
            Captured::Button {
                button,
                down,
                suppressed,
            } => {
                let local = self.mode == Mode::Local;
                if down {
                    self.buttons.insert(button);
                    self.pressed = local.then_some(button);
                } else {
                    self.buttons.remove(&button);
                    let over = self.cursor.and_then(|at| self.projection_at(at));
                    // A click on the picture takes control again. The end of a
                    // drag that the hotkey cut off is none.
                    if local && self.pressed == Some(button) && over.is_some() {
                        self.armed = true;
                    }
                }
                match controlling {
                    Some((x, y)) if suppressed => {
                        vec![Action::Forward(InputFrame::Button { button, down, x, y })]
                    }
                    _ => Vec::new(),
                }
            }
            Captured::Scroll { dx, dy } => controlling
                .map(|(x, y)| Action::Forward(InputFrame::Scroll { dx, dy, x, y }))
                .into_iter()
                .collect(),
            Captured::Motion {
                x,
                y,
                suppressed: true,
            } if controlling.is_some() => self.remote_motion(x, y),
            Captured::Motion {
                x,
                y,
                suppressed: false,
            } if self.mode == Mode::Local => self.local_motion(x, y),
            Captured::Motion { .. } => Vec::new(),
            Captured::Elsewhere => {
                self.armed = true;
                Vec::new()
            }
            Captured::Hotkey | Captured::Interrupted => {
                let reason = if event == Captured::Hotkey {
                    "emergency hotkey"
                } else {
                    "secure screen"
                };
                let actions = self.stop(reason);
                // Also between two episodes, when the next motion would start
                // one.
                self.armed = false;
                actions
            }
        }
    }

    /// What the cursor at `x`, `y` crosses into: the peer shown there, else
    /// the peer placed beyond that edge.
    fn crossing(&self, (x, y): (i32, i32)) -> Option<Remote> {
        if let Some(p) = self.projection_at((x, y)) {
            return Some(Remote::through(p, (x, y)));
        }
        Side::ALL.into_iter().find_map(|side| {
            let placement = self.layout.iter().find(|p| p.side == side)?;
            if !outer_edge(&self.local, x, y, side) {
                return None;
            }
            let frac = fraction(&self.local, x, y, side);
            let at = edge_point(&self.beside(placement.id), side.opposite(), frac)?;
            Some(Remote::beside(placement.id, at))
        })
    }

    /// Looks for a crossing while input is local.
    fn local_motion(&mut self, x: i32, y: i32) -> Vec<Action> {
        let Some(at) = nearest(&self.local, x, y) else {
            return Vec::new();
        };
        let crossing = self.crossing(at);
        if !self.armed {
            self.armed = crossing.is_none();
            return Vec::new();
        }
        match crossing {
            Some(remote) if self.buttons.is_empty() => {
                self.mode = Mode::Pending(remote);
                vec![Action::StartControl {
                    peer: remote.peer,
                    at: remote.sent,
                }]
            }
            _ => Vec::new(),
        }
    }

    /// Pointer motion while controlling.
    fn remote_motion(&mut self, x: i32, y: i32) -> Vec<Action> {
        let Mode::Controlling(remote) = self.mode else {
            return Vec::new();
        };
        let Some(parking) = self.parking(&remote) else {
            return Vec::new();
        };
        let park = center(&parking);
        let (dx, dy) = (x - park.0, y - park.1);
        if (dx, dy) == (0, 0) {
            return Vec::new();
        }
        if dx.unsigned_abs() > parking.width / 4 || dy.unsigned_abs() > parking.height / 4 {
            // The cursor is not where we parked it (not yet warped, or moved
            // by something else): park again and drop this sample.
            return vec![Action::Warp {
                x: park.0,
                y: park.1,
            }];
        }
        match remote.through {
            Some(_) => self.motion_through(remote, dx, dy),
            None => self.motion_beside(remote, dx, dy, parking.scale_milli),
        }
    }

    /// Motion of a virtual cursor in local coordinates.
    fn motion_through(&mut self, mut remote: Remote, dx: i32, dy: i32) -> Vec<Action> {
        let to = (remote.x as i32 + dx, remote.y as i32 + dy);
        let there = self.projection_at(to);
        let (at, p) = match there.filter(|p| p.peer == remote.peer) {
            Some(p) => (to, *p),
            // An ordinary monitor, or one that shows another peer.
            None if self.buttons.is_empty() && contains(&self.local, to.0, to.1) => {
                return self.leave(to, "returned");
            }
            None => {
                let own = self.projections.iter().filter(|p| p.peer == remote.peer);
                let monitors: Vec<ScreenInfo> = own.map(|p| p.monitor).collect();
                let Some(at) = nearest(&monitors, to.0, to.1) else {
                    return Vec::new();
                };
                let Some(p) = self.projection_at(at) else {
                    return Vec::new();
                };
                (at, *p)
            }
        };
        let (x, y) = p.map(at);
        let moved = (x, y) != remote.sent;
        (remote.x, remote.y) = (at.0.into(), at.1.into());
        remote.sent = (x, y);
        self.mode = Mode::Controlling(remote);
        if moved {
            vec![Action::Pointer { x, y }]
        } else {
            Vec::new()
        }
    }

    /// Motion of a virtual cursor in the peer's pointer units.
    fn motion_beside(
        &mut self,
        mut remote: Remote,
        dx: i32,
        dy: i32,
        local_scale: u32,
    ) -> Vec<Action> {
        let peer = remote.peer;
        let mut screens = self.beside(peer);
        if screens.is_empty() {
            // All of them are shown here since control started. The way back
            // over the edge must stay.
            screens = self.peers.get(&peer).cloned().unwrap_or_default();
        }
        let screens = screens.as_slice();
        let (vx, vy) = (remote.x, remote.y);
        let (rx, ry) = (vx.round() as i32, vy.round() as i32);
        let peer_scale = screen_at(screens, rx, ry).map_or(1000, |s| s.scale_milli);
        let k = f64::from(peer_scale) / f64::from(local_scale);
        let limit = 4_000_000.0;
        let (cx, cy) = (
            (vx + f64::from(dx) * k).clamp(-limit, limit),
            (vy + f64::from(dy) * k).clamp(-limit, limit),
        );
        let (tx, ty) = (cx.round() as i32, cy.round() as i32);
        let (nx, ny, cx, cy) = if contains(screens, tx, ty) {
            (tx, ty, cx, cy)
        } else {
            let Some((nx, ny)) = nearest(screens, tx, ty) else {
                return Vec::new();
            };
            if let Some(side) = self.side_of(peer) {
                let back = side.opposite();
                let past = match back {
                    Side::Left => tx < nx,
                    Side::Right => tx > nx,
                    Side::Above => ty < ny,
                    Side::Below => ty > ny,
                };
                if past && self.buttons.is_empty() && outer_edge(screens, nx, ny, back) {
                    let frac = fraction(screens, nx, ny, back);
                    if let Some(to) = edge_point(&self.local, side, frac) {
                        return self.leave(to, "returned");
                    }
                }
            }
            (nx, ny, f64::from(nx), f64::from(ny))
        };
        let moved = (nx, ny) != remote.sent;
        (remote.x, remote.y) = (cx, cy);
        remote.sent = (nx, ny);
        self.mode = Mode::Controlling(remote);
        if !moved {
            return Vec::new();
        }
        vec![Action::Pointer { x: nx, y: ny }]
    }

    /// Ends control with the local cursor at `to`. Armed unless that is an
    /// edge which would cross right back.
    fn leave(&mut self, to: (i32, i32), reason: &'static str) -> Vec<Action> {
        self.mode = Mode::Local;
        self.cursor = Some(to);
        self.armed = self.crossing(to).is_none_or(|r| r.through.is_some());
        vec![
            Action::SetSuppress(false),
            Action::StopControl {
                warp_local_to: Some(to),
                reason,
            },
        ]
    }

    /// Starts controlling `peer` at the centre of the first monitor that shows
    /// it, else of its primary screen (the `control` command).
    pub fn start_manual(&mut self, peer: DeviceId) -> Result<(i32, i32), &'static str> {
        if self.mode != Mode::Local {
            return Err("control is already active");
        }
        let shown = self.projections.iter().find(|p| p.peer == peer);
        let remote = match shown {
            Some(p) => Remote::through(p, center(&p.monitor)),
            None => {
                let screens = self.peers.get(&peer);
                let screen = screens.and_then(|s| primary(s));
                let at = center(screen.ok_or("the peer has not announced any screens")?);
                Remote::beside(peer, at)
            }
        };
        self.mode = Mode::Pending(remote);
        Ok(remote.sent)
    }

    /// The peer we control, once it accepted.
    pub fn controlling(&self) -> Option<DeviceId> {
        match self.mode {
            Mode::Controlling(remote) => Some(remote.peer),
            _ => None,
        }
    }

    /// The peer accepted our request.
    pub fn accepted(&mut self, peer: DeviceId) -> Vec<Action> {
        let Mode::Pending(remote) = self.mode else {
            return Vec::new();
        };
        if remote.peer != peer {
            return Vec::new();
        }
        self.mode = Mode::Controlling(remote);
        let mut actions = vec![Action::SetSuppress(true)];
        if let Some(parking) = self.parking(&remote) {
            let (x, y) = center(&parking);
            self.cursor = Some((x, y));
            actions.push(Action::Warp { x, y });
        }
        let (x, y) = remote.sent;
        actions.push(Action::Pointer { x, y });
        actions
    }

    /// The request could not be made because the last episode has not ended
    /// yet. The next motion tries again.
    pub fn postponed(&mut self) {
        self.mode = Mode::Local;
    }

    /// Ends control locally (command or hotkey).
    pub fn stop(&mut self, reason: &'static str) -> Vec<Action> {
        if self.mode == Mode::Local {
            return Vec::new();
        }
        self.ended();
        vec![
            Action::SetSuppress(false),
            Action::StopControl {
                warp_local_to: None,
                reason,
            },
        ]
    }

    /// The episode ended (rejected, revoked, lost). Nothing changes if control
    /// was already left here.
    pub fn ended(&mut self) {
        if self.mode != Mode::Local {
            self.mode = Mode::Local;
            self.armed = false;
        }
    }
}

fn primary(screens: &[ScreenInfo]) -> Option<&ScreenInfo> {
    screens.iter().find(|s| s.primary).or(screens.first())
}

fn center(s: &ScreenInfo) -> (i32, i32) {
    (s.x + (s.width / 2) as i32, s.y + (s.height / 2) as i32)
}

fn contains(screens: &[ScreenInfo], x: i32, y: i32) -> bool {
    screens.iter().any(|s| s.contains(x, y))
}

fn screen_at(screens: &[ScreenInfo], x: i32, y: i32) -> Option<&ScreenInfo> {
    screens.iter().find(|s| s.contains(x, y))
}

/// The point of the screen union nearest to `x`, `y`; unchanged without
/// screens.
pub fn clamp_to_screens(screens: &[ScreenInfo], x: i32, y: i32) -> (i32, i32) {
    nearest(screens, x, y).unwrap_or((x, y))
}

/// The point of the screen union nearest to `x`, `y`.
fn nearest(screens: &[ScreenInfo], x: i32, y: i32) -> Option<(i32, i32)> {
    screens
        .iter()
        .map(|s| (x.clamp(s.x, s.right() - 1), y.clamp(s.y, s.bottom() - 1)))
        .min_by_key(|&(cx, cy)| {
            let (dx, dy) = (i64::from(cx - x), i64::from(cy - y));
            dx * dx + dy * dy
        })
}

/// Whether `x`, `y` (inside the union) is on its outer edge facing `side`.
fn outer_edge(screens: &[ScreenInfo], x: i32, y: i32, side: Side) -> bool {
    let (nx, ny) = match side {
        Side::Left => (x - 1, y),
        Side::Right => (x + 1, y),
        Side::Above => (x, y - 1),
        Side::Below => (x, y + 1),
    };
    contains(screens, x, y) && !contains(screens, nx, ny)
}

/// Bounding box of the union: left, top, right, bottom (exclusive).
fn bbox(screens: &[ScreenInfo]) -> (i32, i32, i32, i32) {
    screens.iter().fold(
        (i32::MAX, i32::MAX, i32::MIN, i32::MIN),
        |(l, t, r, b), s| (l.min(s.x), t.min(s.y), r.max(s.right()), b.max(s.bottom())),
    )
}

/// Position of `x`, `y` along the bounding box on the axis of an edge
/// facing `side`, from 0 to 1.
fn fraction(screens: &[ScreenInfo], x: i32, y: i32, side: Side) -> f64 {
    let (l, t, r, b) = bbox(screens);
    let (v, lo, hi) = match side {
        Side::Left | Side::Right => (y, t, b),
        Side::Above | Side::Below => (x, l, r),
    };
    if hi - lo <= 1 {
        return 0.5;
    }
    (f64::from(v - lo) / f64::from(hi - 1 - lo)).clamp(0.0, 1.0)
}

/// The point at `frac` along the outer edge of the union facing `side`.
fn edge_point(screens: &[ScreenInfo], side: Side, frac: f64) -> Option<(i32, i32)> {
    if screens.is_empty() {
        return None;
    }
    let (l, t, r, b) = bbox(screens);
    let vertical = matches!(side, Side::Left | Side::Right);
    let (lo, hi) = if vertical { (t, b) } else { (l, r) };
    let mut v = lo + (frac * f64::from(hi - 1 - lo)).round() as i32;
    let span = |s: &ScreenInfo| {
        if vertical {
            (s.y, s.bottom() - 1)
        } else {
            (s.x, s.right() - 1)
        }
    };
    if !screens.iter().any(|s| (span(s).0..=span(s).1).contains(&v)) {
        // A gap in an irregular layout: move to the nearest screen.
        v = screens
            .iter()
            .map(|s| v.clamp(span(s).0, span(s).1))
            .min_by_key(|c| (c - v).abs())?;
    }
    let covering = screens
        .iter()
        .filter(|s| (span(s).0..=span(s).1).contains(&v));
    let across = match side {
        Side::Left => covering.map(|s| s.x).min(),
        Side::Right => covering.map(|s| s.right() - 1).max(),
        Side::Above => covering.map(|s| s.y).min(),
        Side::Below => covering.map(|s| s.bottom() - 1).max(),
    }?;
    Some(if vertical { (across, v) } else { (v, across) })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PEER: DeviceId = DeviceId([7; 32]);
    const OTHER: DeviceId = DeviceId([8; 32]);

    fn screen(x: i32, y: i32, width: u32, height: u32, scale: u32, primary: bool) -> ScreenInfo {
        ScreenInfo {
            x,
            y,
            width,
            height,
            scale_milli: scale,
            primary,
        }
    }

    /// Local: 1920x1080 at 100 % (primary) and, to its right, 2560x1440 at
    /// 150 % whose top is 180 px higher.
    fn local() -> Vec<ScreenInfo> {
        vec![
            screen(0, 0, 1920, 1080, 1000, true),
            screen(1920, -180, 2560, 1440, 1500, false),
        ]
    }

    /// Peer: one 3840x2160 screen at 200 %.
    fn peer() -> Vec<ScreenInfo> {
        vec![screen(0, 0, 3840, 2160, 2000, true)]
    }

    fn controller(side: Side) -> KvmController {
        let mut k = KvmController::default();
        k.set_local_screens(local());
        k.set_peer_screens(PEER, peer());
        k.set_layout(&[Placement { id: PEER, side }]);
        k
    }

    fn motion(k: &mut KvmController, x: i32, y: i32, suppressed: bool) -> Vec<Action> {
        k.on_captured(Captured::Motion { x, y, suppressed })
    }

    /// Crosses to the peer at (x, y) and accepts. Returns the entry point.
    fn cross(k: &mut KvmController, x: i32, y: i32) -> (i32, i32) {
        let actions = motion(k, x, y, false);
        let [Action::StartControl { peer, at }] = actions[..] else {
            panic!("no crossing: {actions:?}");
        };
        assert_eq!(peer, PEER);
        k.accepted(PEER);
        at
    }

    #[test]
    fn crosses_only_at_outer_edges() {
        let mut k = controller(Side::Right);
        assert!(motion(&mut k, 1000, 500, false).is_empty());
        // The inner edge between the two local screens does not count.
        assert!(motion(&mut k, 1919, 500, false).is_empty());
        // Right edge of the rightmost screen: crossing, proportional entry.
        // Union spans y -180..1260; y 540 is half way: peer y 1080 of 2160.
        let actions = motion(&mut k, 4479, 540, false);
        assert_eq!(
            actions,
            vec![Action::StartControl {
                peer: PEER,
                at: (0, 1080)
            }]
        );
        // While pending nothing else is emitted.
        assert!(motion(&mut k, 4479, 541, false).is_empty());
    }

    #[test]
    fn positions_beyond_the_union_count_as_the_edge() {
        let mut k = controller(Side::Right);
        let actions = motion(&mut k, 5000, -180, false);
        assert_eq!(
            actions,
            vec![Action::StartControl {
                peer: PEER,
                at: (0, 0)
            }]
        );
    }

    #[test]
    fn left_edge_with_irregular_union() {
        // The left screen of the local union is only 1080 high; at y -100
        // the leftmost local pixel is on the second screen (x 1920).
        let mut k = controller(Side::Left);
        assert!(motion(&mut k, 1920, 500, false).is_empty(), "inner edge");
        let actions = motion(&mut k, 1920, -100, false);
        let [Action::StartControl { at, .. }] = actions[..] else {
            panic!("{actions:?}");
        };
        // Entry on the peer's right edge, near its top.
        assert_eq!(at.0, 3839);
        assert_eq!(at.1, (80.0 / 1439.0 * 2159.0_f64).round() as i32);
    }

    #[test]
    fn vertical_layouts_and_corners() {
        let mut k = controller(Side::Below);
        // Bottom edge of the primary screen (y 1079) is outer; at x 1919 the
        // corner is also the inner vertical edge.
        let actions = motion(&mut k, 960, 1079, false);
        let [Action::StartControl { at, .. }] = actions[..] else {
            panic!("{actions:?}");
        };
        assert_eq!(at.1, 0, "enters at the peer's top edge");
        assert_eq!(at.0, (960.0 / 4479.0 * 3839.0_f64).round() as i32);

        // Bottom-right corner with peers on the right and below: the first
        // side in Left, Right, Above, Below order wins.
        let mut k = controller(Side::Below);
        k.set_peer_screens(OTHER, peer());
        k.set_layout(&[
            Placement {
                id: PEER,
                side: Side::Below,
            },
            Placement {
                id: OTHER,
                side: Side::Right,
            },
        ]);
        let actions = motion(&mut k, 4479, 1259, false);
        assert!(
            matches!(actions[..], [Action::StartControl { peer, .. }] if peer == OTHER),
            "{actions:?}"
        );
    }

    #[test]
    fn held_button_blocks_crossing() {
        let mut k = controller(Side::Right);
        k.on_captured(Captured::Button {
            button: Button::Left,
            down: true,
            suppressed: false,
        });
        assert!(motion(&mut k, 4479, 540, false).is_empty());
        k.on_captured(Captured::Button {
            button: Button::Left,
            down: false,
            suppressed: false,
        });
        assert_eq!(motion(&mut k, 4479, 540, false).len(), 1);
    }

    #[test]
    fn no_crossing_without_peer_screens_or_placement() {
        let mut k = controller(Side::Right);
        k.set_peer_screens(PEER, vec![]);
        assert!(motion(&mut k, 4479, 540, false).is_empty());
        let mut k = controller(Side::Above);
        assert!(motion(&mut k, 4479, 540, false).is_empty());
    }

    #[test]
    fn disarmed_after_control_ends_until_cursor_leaves_edge() {
        let mut k = controller(Side::Right);
        assert_eq!(motion(&mut k, 4479, 540, false).len(), 1);
        k.ended(); // rejected
        assert!(motion(&mut k, 4479, 540, false).is_empty());
        assert!(motion(&mut k, 4479, 600, false).is_empty());
        assert!(motion(&mut k, 4470, 600, false).is_empty(), "re-arms");
        assert_eq!(motion(&mut k, 4479, 600, false).len(), 1);
    }

    #[test]
    fn accept_suppresses_parks_and_positions() {
        let mut k = controller(Side::Right);
        motion(&mut k, 4479, 540, false);
        assert!(k.accepted(OTHER).is_empty(), "wrong peer");
        assert_eq!(
            k.accepted(PEER),
            vec![
                Action::SetSuppress(true),
                Action::Warp { x: 960, y: 540 },
                Action::Pointer { x: 0, y: 1080 },
            ]
        );
    }

    #[test]
    fn deltas_convert_through_logical_pixels() {
        // Local primary at 100 %, peer at 200 %: 10 local px = 20 peer px.
        let mut k = controller(Side::Right);
        cross(&mut k, 4479, 540);
        assert_eq!(
            motion(&mut k, 970, 545, true),
            vec![Action::Pointer { x: 20, y: 1090 }]
        );
        assert!(motion(&mut k, 960, 540, true).is_empty(), "no motion");

        // Local primary at 150 %, peer at 100 %: 15 local px = 10 peer px.
        let mut k = KvmController::default();
        k.set_local_screens(vec![screen(0, 0, 3000, 2000, 1500, true)]);
        k.set_peer_screens(PEER, vec![screen(0, 0, 1920, 1080, 1000, true)]);
        k.set_layout(&[Placement {
            id: PEER,
            side: Side::Right,
        }]);
        cross(&mut k, 2999, 1000);
        assert_eq!(
            motion(&mut k, 1515, 1000, true),
            vec![Action::Pointer { x: 10, y: 540 }]
        );
        // Sub-pixel motion accumulates: 2/3 px per sample.
        assert_eq!(
            motion(&mut k, 1501, 1000, true),
            vec![Action::Pointer { x: 11, y: 540 }]
        );
        assert!(motion(&mut k, 1501, 1000, true).is_empty());
        assert_eq!(
            motion(&mut k, 1501, 1000, true),
            vec![Action::Pointer { x: 12, y: 540 }]
        );
    }

    #[test]
    fn cursor_clamps_to_peer_screens() {
        let mut k = controller(Side::Right);
        cross(&mut k, 4479, 540);
        for _ in 0..20 {
            motion(&mut k, 960 + 200, 540 + 200, true);
        }
        assert_eq!(
            motion(&mut k, 960 + 200, 540, true),
            Vec::<Action>::new(),
            "pinned in the corner"
        );
        // Moving back from the corner starts from the clamped position.
        assert_eq!(
            motion(&mut k, 950, 540, true),
            vec![Action::Pointer { x: 3819, y: 2159 }]
        );
    }

    #[test]
    fn drift_from_the_parking_point_reparks() {
        let mut k = controller(Side::Right);
        cross(&mut k, 4479, 540);
        // Before the warp lands the cursor is still at the edge.
        assert_eq!(
            motion(&mut k, 4479, 540, true),
            vec![Action::Warp { x: 960, y: 540 }]
        );
    }

    #[test]
    fn crossing_back_returns_and_warps_proportionally() {
        let mut k = controller(Side::Right);
        cross(&mut k, 4479, 540);
        // At the peer's left edge (x 0), moving left returns. Peer y 1080 is
        // half way, so the local cursor lands half way down our right edge.
        assert_eq!(
            motion(&mut k, 959, 540, true),
            vec![
                Action::SetSuppress(false),
                Action::StopControl {
                    warp_local_to: Some((4479, 540)),
                    reason: "returned"
                }
            ]
        );
        // Disarmed: the warp target on the edge does not cross again.
        assert!(motion(&mut k, 4479, 540, false).is_empty());
        // Suppressed motion after the return is ignored.
        assert!(motion(&mut k, 900, 540, true).is_empty());
    }

    #[test]
    fn crossing_back_is_blocked_while_a_button_is_held() {
        let mut k = controller(Side::Right);
        cross(&mut k, 4479, 540);
        let down = k.on_captured(Captured::Button {
            button: Button::Left,
            down: true,
            suppressed: true,
        });
        assert_eq!(
            down,
            vec![Action::Forward(InputFrame::Button {
                button: Button::Left,
                down: true,
                x: 0,
                y: 1080
            })]
        );
        assert!(motion(&mut k, 900, 540, true).is_empty(), "clamped, stays");
        k.on_captured(Captured::Button {
            button: Button::Left,
            down: false,
            suppressed: true,
        });
        assert_eq!(motion(&mut k, 900, 540, true).len(), 2, "now returns");
    }

    #[test]
    fn manual_control_has_no_return_edge() {
        let mut k = controller(Side::Right);
        k.set_layout(&[]);
        assert_eq!(k.start_manual(PEER), Ok((1920, 1080)));
        assert!(k.start_manual(PEER).is_err(), "already pending");
        k.accepted(PEER);
        for _ in 0..30 {
            motion(&mut k, 700, 540, true);
        }
        assert!(motion(&mut k, 700, 540, true).is_empty(), "pinned at x 0");
        assert_eq!(
            KvmController::default().start_manual(PEER),
            Err("the peer has not announced any screens")
        );
    }

    #[test]
    fn forwards_input_only_while_controlling() {
        let mut k = controller(Side::Right);
        let key = Captured::Key {
            usage: 0x04,
            down: true,
        };
        let scroll = Captured::Scroll { dx: 0, dy: -120 };
        assert!(k.on_captured(key).is_empty());
        assert!(k.on_captured(scroll).is_empty());
        cross(&mut k, 4479, 540);
        assert_eq!(
            k.on_captured(key),
            vec![Action::Forward(InputFrame::Key {
                usage: 0x04,
                down: true
            })]
        );
        assert_eq!(
            k.on_captured(scroll),
            vec![Action::Forward(InputFrame::Scroll {
                dx: 0,
                dy: -120,
                x: 0,
                y: 1080
            })]
        );
        // An unsuppressed button (released after it was held locally) is
        // not forwarded.
        assert!(
            k.on_captured(Captured::Button {
                button: Button::Right,
                down: false,
                suppressed: false
            })
            .is_empty()
        );
    }

    #[test]
    fn hotkey_and_stop_restore_local_first() {
        let mut k = controller(Side::Right);
        cross(&mut k, 4479, 540);
        assert_eq!(
            k.on_captured(Captured::Hotkey),
            vec![
                Action::SetSuppress(false),
                Action::StopControl {
                    warp_local_to: None,
                    reason: "emergency hotkey"
                }
            ]
        );
        assert!(k.on_captured(Captured::Hotkey).is_empty());
        assert!(k.stop("stopped").is_empty());
        // Input that moved to the security screen ends control the same way.
        let mut k = controller(Side::Right);
        cross(&mut k, 4479, 540);
        assert_eq!(
            k.on_captured(Captured::Interrupted),
            vec![
                Action::SetSuppress(false),
                Action::StopControl {
                    warp_local_to: None,
                    reason: "secure screen"
                }
            ]
        );
        // Pending requests can be stopped too.
        motion(&mut k, 4400, 540, false);
        motion(&mut k, 4479, 540, false);
        assert_eq!(k.stop("stopped").len(), 2);
    }

    // Projections. The monitor on the right shows the peer, a Mac: its own
    // screen is at the origin, its virtual display to the right of that, at
    // twice the pixels of our monitor.

    /// A third local monitor, above the first.
    const ABOVE: (i32, i32) = (0, -1440);

    fn monitors() -> Vec<ScreenInfo> {
        vec![
            screen(0, 0, 1920, 1080, 1000, true),
            screen(1920, -180, 2560, 1440, 1500, false),
            screen(ABOVE.0, ABOVE.1, 1920, 1440, 1000, false),
        ]
    }

    fn mac() -> Vec<ScreenInfo> {
        vec![
            screen(0, 0, 1512, 982, 1000, true),
            screen(1512, 0, 5120, 2880, 1000, false),
        ]
    }

    fn projection(monitor: usize, peer: DeviceId, screen: ScreenInfo) -> Projection {
        Projection {
            monitor: monitors()[monitor],
            peer,
            screen,
        }
    }

    fn projected() -> KvmController {
        let mut k = KvmController::default();
        k.set_local_screens(monitors());
        k.set_peer_screens(PEER, mac());
        assert!(
            k.set_projections(vec![projection(1, PEER, mac()[1])])
                .is_empty()
        );
        k
    }

    /// Centre of the projected monitor.
    const PARK: (i32, i32) = (1920 + 1280, -180 + 720);

    fn click(k: &mut KvmController, down: bool, suppressed: bool) {
        k.on_captured(Captured::Button {
            button: Button::Left,
            down,
            suppressed,
        });
    }

    fn stop_at(to: (i32, i32), reason: &'static str) -> Vec<Action> {
        vec![
            Action::SetSuppress(false),
            Action::StopControl {
                warp_local_to: Some(to),
                reason,
            },
        ]
    }

    #[test]
    fn entering_a_projected_monitor_controls_the_peer_at_the_matching_point() {
        // First pixel to first, last to last, in between in proportion.
        for (at, mapped) in [
            ((1920, -180), (1512, 0)),
            ((4479, 1259), (1512 + 5119, 2879)),
            (
                (1920 + 853, -180 + 480),
                (1512 + 1706, (480.0 / 1439.0 * 2879.0_f64).round() as i32),
            ),
        ] {
            let mut k = projected();
            assert!(motion(&mut k, 1900, 500, false).is_empty());
            assert_eq!(
                motion(&mut k, at.0, at.1, false),
                vec![Action::StartControl {
                    peer: PEER,
                    at: mapped
                }]
            );
            assert_eq!(
                k.accepted(PEER),
                vec![
                    Action::SetSuppress(true),
                    Action::Warp {
                        x: PARK.0,
                        y: PARK.1
                    },
                    Action::Pointer {
                        x: mapped.0,
                        y: mapped.1
                    },
                ]
            );
        }
        // A held button blocks it, as at an edge.
        let mut k = projected();
        click(&mut k, true, false);
        assert!(motion(&mut k, 2000, 0, false).is_empty());
        click(&mut k, false, false);
        assert_eq!(motion(&mut k, 2000, 0, false).len(), 1);
    }

    #[test]
    fn projected_motion_is_local_and_returns_on_an_ordinary_monitor() {
        let mut k = projected();
        motion(&mut k, 1920, 500, false);
        k.accepted(PEER);
        // One local pixel per unit of motion, whatever the scales: two pixels
        // of the peer here.
        assert_eq!(
            motion(&mut k, PARK.0 + 10, PARK.1, true),
            vec![Action::Pointer {
                x: 1512 + 20,
                y: (680.0 / 1439.0 * 2879.0_f64).round() as i32
            }]
        );
        // Back over the border by 15: 5 pixels into the left monitor.
        assert_eq!(
            motion(&mut k, PARK.0 - 15, PARK.1, true),
            stop_at((1915, 500), "returned")
        );
        // The pointer has been on an ordinary monitor: straight in again.
        assert_eq!(motion(&mut k, 1925, 500, false).len(), 1);
    }

    #[test]
    fn projected_motion_stops_at_the_outer_border_and_while_dragging() {
        let mut k = projected();
        motion(&mut k, 4470, 0, false);
        k.accepted(PEER);
        // Nothing beyond the right border.
        assert_eq!(
            motion(&mut k, PARK.0 + 500, PARK.1, true),
            vec![Action::Pointer {
                x: 1512 + 5119,
                y: (180.0 / 1439.0 * 2879.0_f64).round() as i32
            }]
        );
        // It moves back from the border, not from beyond it.
        assert_eq!(
            motion(&mut k, PARK.0 - 1, PARK.1, true),
            vec![Action::Pointer {
                x: 1512 + 5117,
                y: (180.0 / 1439.0 * 2879.0_f64).round() as i32
            }]
        );
        // A drag does not leave for an ordinary monitor. It stops at the
        // border until the button is up.
        click(&mut k, true, true);
        for _ in 0..6 {
            motion(&mut k, PARK.0 - 600, PARK.1, true);
        }
        assert_eq!(k.controlling(), Some(PEER));
        click(&mut k, false, true);
        assert_eq!(
            motion(&mut k, PARK.0 - 1, PARK.1, true),
            stop_at((1919, 0), "returned")
        );
    }

    #[test]
    fn a_stray_cursor_is_parked_again_by_the_size_of_its_monitor() {
        let mut k = projected();
        motion(&mut k, 2000, 0, false);
        k.accepted(PEER);
        // A quarter of 2560 is 640, of the primary monitor only 480.
        assert!(matches!(
            motion(&mut k, PARK.0 + 640, PARK.1, true)[..],
            [Action::Pointer { .. }]
        ));
        assert_eq!(
            motion(&mut k, PARK.0 + 641, PARK.1, true),
            vec![Action::Warp {
                x: PARK.0,
                y: PARK.1
            }]
        );
    }

    #[test]
    fn another_peers_monitor_takes_control_over() {
        let mut k = projected();
        k.set_projections(vec![
            projection(1, PEER, mac()[1]),
            projection(0, OTHER, peer()[0]),
        ]);
        motion(&mut k, 1920, 500, false);
        k.accepted(PEER);
        assert_eq!(
            motion(&mut k, PARK.0 - 20, PARK.1, true),
            stop_at((1900, 500), "returned")
        );
        // The episode with the first peer has not ended yet: the node cannot
        // start, and the next motion tries again.
        for _ in 0..2 {
            let start = motion(&mut k, 1900, 500, false);
            assert!(
                matches!(start[..], [Action::StartControl { peer, .. }] if peer == OTHER),
                "{start:?}"
            );
            k.postponed();
        }
        // Its end changes nothing either.
        k.ended();
        assert_eq!(motion(&mut k, 1900, 500, false).len(), 1);
        // The hotkey holds between two episodes as well.
        k.postponed();
        k.on_captured(Captured::Hotkey);
        assert!(motion(&mut k, 1900, 500, false).is_empty());
    }

    #[test]
    fn two_monitors_of_one_peer_are_one_surface() {
        let mut k = projected();
        // The peer's virtual displays are arranged the other way round.
        let shown = [
            projection(1, PEER, screen(-5000, 900, 2560, 1440, 1000, false)),
            projection(0, PEER, screen(3000, -70, 1920, 1080, 1000, false)),
        ];
        k.set_projections(shown.to_vec());
        motion(&mut k, 1920, 0, false);
        k.accepted(PEER);
        assert_eq!(
            motion(&mut k, PARK.0 - 1, PARK.1, true),
            vec![Action::Pointer {
                x: 3000 + 1919,
                y: -70
            }]
        );
        // Still parked where control was entered. When that monitor stops
        // showing the peer, the cursor moves under the other picture.
        assert_eq!(
            k.set_projections(shown[1..].to_vec()),
            vec![Action::Warp { x: 960, y: 540 }]
        );
        assert_eq!(
            motion(&mut k, 959, 540, true),
            vec![Action::Pointer {
                x: 3000 + 1918,
                y: -70
            }]
        );
    }

    #[test]
    fn the_peers_own_screen_is_reached_over_the_edge_without_the_shown_one() {
        // The Mac sits on the left; its virtual display is between its own
        // screen and ours in its arrangement.
        let mut k = projected();
        k.set_layout(&[Placement {
            id: PEER,
            side: Side::Left,
        }]);
        let actions = motion(&mut k, 0, 540, false);
        let [Action::StartControl { at, .. }] = actions[..] else {
            panic!("{actions:?}");
        };
        assert_eq!(at.0, 1511, "right edge of its own screen");
        k.accepted(PEER);
        // The edge towards the virtual display leads back to us.
        let actions = motion(&mut k, 961, 540, true);
        assert!(
            matches!(
                actions[..],
                [
                    Action::SetSuppress(false),
                    Action::StopControl {
                        warp_local_to: Some((0, _)),
                        reason: "returned"
                    }
                ]
            ),
            "{actions:?}"
        );
        // Only its shown display left: nothing is beyond the edge.
        k.set_peer_screens(PEER, mac()[1..].to_vec());
        motion(&mut k, 100, 540, false);
        assert!(motion(&mut k, 0, 540, false).is_empty());
    }

    #[test]
    fn the_way_back_over_the_edge_stays_when_all_screens_are_shown() {
        let mut k = KvmController::default();
        k.set_local_screens(local());
        k.set_peer_screens(PEER, peer());
        k.set_layout(&[Placement {
            id: PEER,
            side: Side::Left,
        }]);
        cross(&mut k, 0, 540);
        let shown = projection(1, PEER, peer()[0]);
        assert!(k.set_projections(vec![shown]).is_empty());
        assert_eq!(motion(&mut k, 961, 540, true).len(), 2, "returns");
    }

    #[test]
    fn after_a_refusal_or_the_hotkey_input_stays_local_until_leave_or_click() {
        let ends: [fn(&mut KvmController); 2] = [
            |k| k.ended(),
            |k| {
                k.accepted(PEER);
                k.on_captured(Captured::Hotkey);
            },
        ];
        for end in ends {
            let mut k = projected();
            motion(&mut k, 2000, 0, false);
            end(&mut k);
            assert!(motion(&mut k, 2010, 0, false).is_empty());
            assert!(motion(&mut k, 2020, 0, false).is_empty(), "view only");
            // Leaving for an ordinary monitor arms it again.
            assert!(motion(&mut k, 1900, 0, false).is_empty());
            assert_eq!(motion(&mut k, 2000, 0, false).len(), 1);
            // So does a click on the picture.
            end(&mut k);
            click(&mut k, true, false);
            assert!(motion(&mut k, 2000, 0, false).is_empty());
            click(&mut k, false, false);
            assert_eq!(motion(&mut k, 2000, 0, false).len(), 1);
        }
        // A click elsewhere does not.
        let mut k = projected();
        motion(&mut k, 2000, 0, false);
        k.ended();
        k.set_layout(&[Placement {
            id: PEER,
            side: Side::Left,
        }]);
        motion(&mut k, 0, 540, false);
        click(&mut k, true, false);
        click(&mut k, false, false);
        assert!(motion(&mut k, 0, 541, false).is_empty());
    }

    #[test]
    fn releasing_a_drag_after_the_hotkey_is_no_click() {
        let mut k = projected();
        motion(&mut k, 2000, 0, false);
        k.accepted(PEER);
        click(&mut k, true, true);
        k.on_captured(Captured::Hotkey);
        click(&mut k, false, false);
        assert!(motion(&mut k, PARK.0, PARK.1, false).is_empty());
    }

    #[test]
    fn manual_control_enters_at_the_centre_of_the_picture() {
        let mut k = projected();
        // (1280, 720) of 2560x1440, on 5120x2880.
        let centre = (
            1512 + (1280.0 / 2559.0 * 5119.0_f64).round() as i32,
            (720.0 / 1439.0 * 2879.0_f64).round() as i32,
        );
        assert_eq!(k.start_manual(PEER), Ok(centre));
        k.accepted(PEER);
        assert_eq!(
            motion(&mut k, PARK.0 - 640, PARK.1, true).len(),
            1,
            "moves in local coordinates"
        );
        for _ in 0..2 {
            motion(&mut k, PARK.0 - 640, PARK.1, true);
        }
        assert_eq!(k.controlling(), None, "and can leave");
    }

    #[test]
    fn closing_the_picture_ends_control_at_the_pointer() {
        let mut k = projected();
        motion(&mut k, 2000, 100, false);
        k.accepted(PEER);
        motion(&mut k, PARK.0 + 30, PARK.1, true);
        assert_eq!(
            k.set_projections(vec![]),
            stop_at((2030, 100), "display closed")
        );
        // While the peer has not accepted yet, the cursor stays where it is.
        let mut k = projected();
        motion(&mut k, 2000, 100, false);
        assert_eq!(
            k.set_projections(vec![]),
            vec![
                Action::SetSuppress(false),
                Action::StopControl {
                    warp_local_to: None,
                    reason: "display closed"
                }
            ]
        );
        assert!(k.accepted(PEER).is_empty());
        // Control over an edge is not affected.
        let mut k = controller(Side::Right);
        k.set_projections(vec![Projection {
            monitor: local()[0],
            peer: PEER,
            screen: mac()[1],
        }]);
        cross(&mut k, 4479, 540);
        assert!(k.set_projections(vec![]).is_empty());
        assert_eq!(k.controlling(), Some(PEER));
    }

    #[test]
    fn a_moved_remote_screen_only_remaps() {
        let mut k = projected();
        motion(&mut k, 1920, -180, false);
        k.accepted(PEER);
        let moved = ScreenInfo {
            x: -5120,
            y: 40,
            ..mac()[1]
        };
        assert_eq!(
            k.set_projections(vec![projection(1, PEER, moved)]),
            vec![Action::Pointer { x: -5120, y: 40 }]
        );
        assert_eq!(
            motion(&mut k, PARK.0 + 1, PARK.1, true),
            vec![Action::Pointer { x: -5118, y: 40 }]
        );
    }

    #[test]
    fn edge_point_handles_gaps() {
        // Two screens with a vertical gap: rows 1080..1200 are empty.
        let screens = vec![
            screen(0, 0, 1920, 1080, 1000, true),
            screen(0, 1200, 1920, 1080, 1000, false),
        ];
        let (_, y) = edge_point(&screens, Side::Left, 0.48).unwrap();
        assert!(y == 1079 || y == 1200, "{y}");
        assert_eq!(edge_point(&screens, Side::Right, 1.0), Some((1919, 2279)));
        assert_eq!(edge_point(&[], Side::Right, 0.5), None);
    }
}
