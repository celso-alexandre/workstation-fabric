//! Edge crossing and pointer mapping between this device and its peers,
//! without I/O. [`KvmController`] consumes captured events, screens and the
//! layout and emits [`Action`]s for the node to carry out.
//!
//! - Only the outer edges of the union of local screens count.
//! - Entry is proportional: the fraction along the bounding box of our
//!   screens on that axis maps to the same fraction along the peer's.
//! - While controlling, local motion (offset from the parking point at the
//!   centre of the primary screen) is converted through logical pixels into
//!   a virtual cursor in the peer's pointer units, clamped to its screens.
//! - Crossing is blocked while a mouse button is held (no cross-machine
//!   drag) and disarmed after control ends until the cursor leaves the edge.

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

#[derive(Debug, Clone, Copy, PartialEq)]
enum Mode {
    Local,
    Pending {
        peer: DeviceId,
        at: (i32, i32),
    },
    Controlling {
        peer: DeviceId,
        /// Virtual cursor in the peer's pointer units.
        x: f64,
        y: f64,
        sent: (i32, i32),
    },
}

#[derive(Debug)]
pub struct KvmController {
    local: Vec<ScreenInfo>,
    layout: Vec<Placement>,
    peers: HashMap<DeviceId, Vec<ScreenInfo>>,
    mode: Mode,
    buttons: BTreeSet<Button>,
    armed: bool,
}

impl Default for KvmController {
    fn default() -> Self {
        KvmController {
            local: Vec::new(),
            layout: Vec::new(),
            peers: HashMap::new(),
            mode: Mode::Local,
            buttons: BTreeSet::new(),
            armed: true,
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

    fn side_of(&self, peer: DeviceId) -> Option<Side> {
        self.layout.iter().find(|p| p.id == peer).map(|p| p.side)
    }

    /// The parking point: centre of the primary local screen.
    fn park(&self) -> Option<(i32, i32)> {
        primary(&self.local).map(center)
    }

    pub fn on_captured(&mut self, event: Captured) -> Vec<Action> {
        let controlling = match self.mode {
            Mode::Controlling { sent, .. } => Some(sent),
            _ => None,
        };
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
                if down {
                    self.buttons.insert(button);
                } else {
                    self.buttons.remove(&button);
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
            Captured::Hotkey => self.stop("emergency hotkey"),
        }
    }

    /// Edge detection while input is local.
    fn local_motion(&mut self, x: i32, y: i32) -> Vec<Action> {
        let Some((x, y)) = nearest(&self.local, x, y) else {
            return Vec::new();
        };
        let mut crossing = None;
        for side in Side::ALL {
            let Some(placement) = self.layout.iter().find(|p| p.side == side) else {
                continue;
            };
            let Some(screens) = self.peers.get(&placement.id) else {
                continue;
            };
            if outer_edge(&self.local, x, y, side) {
                let frac = fraction(&self.local, x, y, side);
                if let Some(at) = edge_point(screens, side.opposite(), frac) {
                    crossing = Some((placement.id, at));
                    break;
                }
            }
        }
        if !self.armed {
            self.armed = crossing.is_none();
            return Vec::new();
        }
        match crossing {
            Some((peer, at)) if self.buttons.is_empty() => {
                self.mode = Mode::Pending { peer, at };
                vec![Action::StartControl { peer, at }]
            }
            _ => Vec::new(),
        }
    }

    /// Pointer motion while controlling.
    fn remote_motion(&mut self, x: i32, y: i32) -> Vec<Action> {
        let Mode::Controlling {
            peer,
            x: vx,
            y: vy,
            sent,
        } = self.mode
        else {
            return Vec::new();
        };
        let (Some(park), Some(screens)) = (self.park(), self.peers.get(&peer)) else {
            return Vec::new();
        };
        let (dx, dy) = (x - park.0, y - park.1);
        if (dx, dy) == (0, 0) {
            return Vec::new();
        }
        let local_screen = primary(&self.local).copied();
        if let Some(s) = local_screen
            && (dx.unsigned_abs() > s.width / 4 || dy.unsigned_abs() > s.height / 4)
        {
            // The cursor is not where we parked it (not yet warped, or moved
            // by something else): park again and drop this sample.
            return vec![Action::Warp {
                x: park.0,
                y: park.1,
            }];
        }
        let local_scale = local_screen.map_or(1000, |s| s.scale_milli);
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
                    let warp = edge_point(&self.local, side, frac);
                    self.mode = Mode::Local;
                    self.armed = false;
                    return vec![
                        Action::SetSuppress(false),
                        Action::StopControl {
                            warp_local_to: warp,
                            reason: "returned",
                        },
                    ];
                }
            }
            (nx, ny, f64::from(nx), f64::from(ny))
        };
        self.mode = Mode::Controlling {
            peer,
            x: cx,
            y: cy,
            sent: (nx, ny),
        };
        if (nx, ny) == sent {
            return Vec::new();
        }
        vec![Action::Pointer { x: nx, y: ny }]
    }

    /// Starts controlling `peer` at the centre of its primary screen (the
    /// `control` command).
    pub fn start_manual(&mut self, peer: DeviceId) -> Result<(i32, i32), &'static str> {
        if self.mode != Mode::Local {
            return Err("control is already active");
        }
        let at = self
            .peers
            .get(&peer)
            .and_then(|s| primary(s))
            .map(center)
            .ok_or("the peer has not announced any screens")?;
        self.mode = Mode::Pending { peer, at };
        Ok(at)
    }

    /// The peer we control, once it accepted.
    pub fn controlling(&self) -> Option<DeviceId> {
        match self.mode {
            Mode::Controlling { peer, .. } => Some(peer),
            _ => None,
        }
    }

    /// The peer accepted our request.
    pub fn accepted(&mut self, peer: DeviceId) -> Vec<Action> {
        let Mode::Pending { peer: p, at } = self.mode else {
            return Vec::new();
        };
        if p != peer {
            return Vec::new();
        }
        self.mode = Mode::Controlling {
            peer,
            x: f64::from(at.0),
            y: f64::from(at.1),
            sent: at,
        };
        let mut actions = vec![Action::SetSuppress(true)];
        if let Some((x, y)) = self.park() {
            actions.push(Action::Warp { x, y });
        }
        actions.push(Action::Pointer { x: at.0, y: at.1 });
        actions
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

    /// The episode ended (rejected, revoked, lost).
    pub fn ended(&mut self) {
        self.mode = Mode::Local;
        self.armed = false;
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
        // Pending requests can be stopped too.
        motion(&mut k, 4400, 540, false);
        motion(&mut k, 4479, 540, false);
        assert_eq!(k.stop("stopped").len(), 2);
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
