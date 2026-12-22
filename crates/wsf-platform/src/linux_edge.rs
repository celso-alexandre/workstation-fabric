//! Input capture where a program sees nothing until the pointer is pushed
//! over an edge of the screen and then gets relative motion: the
//! InputCapture portal and edge windows on Wayland. [`Edge`] turns that into
//! what the hooks of the other systems report, a cursor that proposes
//! positions around the point where the core parked it, so the core needs to
//! know nothing of it. Pure, so the tests run on every OS.

use std::sync::Arc;
use std::time::{Duration, Instant};

use wsf_core::kvm::{CaptureFilter, Captured, Lease, Side};
use wsf_core::protocol::{Button, ScreenInfo};

/// How long the peer may take to accept before the input is given back.
const ACCEPT: Duration = Duration::from_secs(2);
/// How long the core may take to ask the peer.
const ASK: Duration = Duration::from_millis(150);
/// Largest step reported at once. The core takes a larger one for a cursor
/// that something else moved.
const STEP: f64 = 100.0;
/// How far from the edge the cursor comes back, so that a hand that is still
/// moving does not cross again at once.
const INSET: i32 = 12;

/// The outer edges facing `side` of the union of `screens`, one line for each
/// stretch that belongs to one screen: from and to, the last pixel included,
/// as `x1, y1, x2, y2`. Right and lower edges lie one pixel outside.
pub fn outer_lines(screens: &[ScreenInfo], side: Side) -> Vec<(i32, i32, i32, i32)> {
    let mut lines = Vec::new();
    for s in screens {
        let vertical = matches!(side, Side::Left | Side::Right);
        // Just outside the edge, and the stretch along it.
        let (beyond, at) = match side {
            Side::Left => (s.x - 1, s.x),
            Side::Right => (s.right(), s.right()),
            Side::Above => (s.y - 1, s.y),
            Side::Below => (s.bottom(), s.bottom()),
        };
        let span = |s: &ScreenInfo| match vertical {
            true => (s.y, s.bottom()),
            false => (s.x, s.right()),
        };
        let covers = |o: &&ScreenInfo| match vertical {
            true => (o.x..o.right()).contains(&beyond),
            false => (o.y..o.bottom()).contains(&beyond),
        };
        let mut free = vec![span(s)];
        for (from, to) in screens.iter().filter(covers).map(span) {
            free = free
                .into_iter()
                .flat_map(|(a, b)| [(a, b.min(from)), (a.max(to), b)])
                .filter(|(a, b)| a < b)
                .collect();
        }
        lines.extend(free.into_iter().map(|(a, b)| match vertical {
            true => (at, a, at, b - 1),
            false => (a, at, b - 1, at),
        }));
    }
    lines
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum State {
    /// The input is this computer's.
    Here,
    /// The desktop gave the input away at `at`; the peer is asked.
    Asked { at: (i32, i32), since: Instant },
    /// The peer has it.
    Away { at: (i32, i32) },
}

/// One capture of the input, from an edge until it is given back.
pub struct Edge {
    filter: CaptureFilter,
    lease: Arc<Lease>,
    state: State,
    /// Where the core parked the cursor, then where it wants it back.
    parked: Option<(i32, i32)>,
    back: Option<(i32, i32)>,
    /// Motion not reported yet.
    left: (f64, f64),
}

impl Edge {
    pub fn new(lease: Arc<Lease>) -> Edge {
        Edge {
            filter: CaptureFilter::default(),
            lease,
            state: State::Here,
            parked: None,
            back: None,
            left: (0.0, 0.0),
        }
    }

    /// Whether the desktop's input goes to this program.
    pub fn is_held(&self) -> bool {
        self.state != State::Here
    }

    /// The desktop gave the input away with the cursor at `at`, on or beyond
    /// an edge of `screens`.
    pub fn enter(&mut self, at: (i32, i32), screens: &[ScreenInfo]) -> Vec<Captured> {
        self.state = State::Asked {
            at,
            since: Instant::now(),
        };
        (self.parked, self.back, self.left) = (None, None, (0.0, 0.0));
        // The core crosses only after the cursor was away from the edge, and
        // that it was is why the desktop reported it.
        let inside = screens.iter().find(|s| s.primary).or(screens.first());
        let inside = inside.map(|s| (s.x + s.width as i32 / 2, s.y + s.height as i32 / 2));
        [inside, Some(at)]
            .into_iter()
            .flatten()
            .filter_map(|(x, y)| self.filter.motion(x, y, &self.lease).report)
            .collect()
    }

    /// The core moved the cursor: to the parking point when control began,
    /// then to where it comes back.
    pub fn warped(&mut self, to: (i32, i32)) {
        match self.parked {
            None if self.is_held() => self.parked = Some(to),
            Some(parked) if parked != to => self.back = Some(to),
            _ => {}
        }
    }

    pub fn motion(&mut self, dx: f64, dy: f64) -> Vec<Captured> {
        // While the peer is asked, and until the core said where from.
        let (Some(park), true) = (self.parked, self.lease.active()) else {
            return Vec::new();
        };
        if !dx.is_finite() || !dy.is_finite() {
            return Vec::new();
        }
        self.left = (self.left.0 + dx, self.left.1 + dy);
        let mut events = Vec::new();
        // A bound against nonsense from outside, far above any hand.
        for _ in 0..100 {
            let step = |v: f64| v.trunc().clamp(-STEP, STEP);
            let (x, y) = (step(self.left.0), step(self.left.1));
            if (x, y) == (0.0, 0.0) {
                return events;
            }
            self.left = (self.left.0 - x, self.left.1 - y);
            let at = (park.0 + x as i32, park.1 + y as i32);
            events.extend(self.filter.motion(at.0, at.1, &self.lease).report);
        }
        self.left = (0.0, 0.0);
        events
    }

    pub fn key(&mut self, usage: u16, down: bool) -> Option<Captured> {
        self.filter.key(usage, down, &self.lease).report
    }

    pub fn button(&mut self, button: Button, down: bool) -> Option<Captured> {
        // Only what goes to the peer: the core would else take a button that
        // was pressed here for one that is still held.
        let verdict = self.filter.button(button, down, &self.lease);
        verdict.report.filter(|_| verdict.suppress)
    }

    /// In 1/120 notches, positive right and up.
    pub fn scroll(&mut self, dx: i32, dy: i32) -> Option<Captured> {
        self.filter.scroll(dx, dy, &self.lease).report
    }

    /// Asked every few milliseconds while the input is held, with whether the
    /// core controls or asks a peer. Gives where the cursor belongs once the
    /// input has to be given back.
    pub fn check(&mut self, away: bool, screens: &[ScreenInfo]) -> Option<(i32, i32)> {
        let active = self.lease.active();
        let at = match self.state {
            State::Here => return None,
            State::Asked { at, .. } if active => {
                self.state = State::Away { at };
                return None;
            }
            State::Asked { since, .. } if since.elapsed() < ASK => return None,
            State::Asked { since, .. } if away && since.elapsed() < ACCEPT => return None,
            State::Away { .. } if active => return None,
            State::Asked { at, .. } | State::Away { at } => at,
        };
        let to = inside(screens, self.back.unwrap_or(at));
        self.end();
        Some(to)
    }

    /// The desktop took the input back by itself: its own shortcut for that,
    /// the lock screen. Control ends if a peer has it.
    pub fn taken(&mut self) -> Option<Captured> {
        let held = self.is_held();
        self.end();
        held.then(|| self.filter.interrupt(&self.lease).report)
            .flatten()
    }

    fn end(&mut self) {
        self.state = State::Here;
        // Releases of what is held now go to the desktop, unseen.
        self.filter = CaptureFilter::default();
    }
}

/// The point nearest to `at` that is [`INSET`] away from the edges of its
/// screen.
fn inside(screens: &[ScreenInfo], at: (i32, i32)) -> (i32, i32) {
    let near = |v: i32, from: i32, to: i32| {
        let inset = INSET.min((to - from) / 4);
        v.clamp(from + inset, (to - 1 - inset).max(from + inset))
    };
    screens
        .iter()
        .map(|s| (near(at.0, s.x, s.right()), near(at.1, s.y, s.bottom())))
        .min_by_key(|p| {
            let (dx, dy) = (i64::from(p.0 - at.0), i64::from(p.1 - at.1));
            dx * dx + dy * dy
        })
        .unwrap_or(at)
}

#[cfg(test)]
mod tests {
    use wsf_core::DeviceId;
    use wsf_core::kvm::Placement;
    use wsf_core::topology::{Action, KvmController};

    use super::*;

    const PEER: DeviceId = DeviceId([7; 32]);

    fn screen(x: i32, y: i32, width: u32, height: u32) -> ScreenInfo {
        ScreenInfo {
            x,
            y,
            width,
            height,
            scale_milli: 1000,
            primary: (x, y) == (0, 0),
        }
    }

    /// The portal's own example: two screens of 1920x1080 side by side.
    #[test]
    fn lines_lie_on_the_outside_of_all_screens() {
        let two = [screen(0, 0, 1920, 1080), screen(1920, 0, 1920, 1080)];
        assert_eq!(outer_lines(&two, Side::Left), [(0, 0, 0, 1079)]);
        assert_eq!(outer_lines(&two, Side::Right), [(3840, 0, 3840, 1079)]);
        let above = [(0, 0, 1919, 0), (1920, 0, 3839, 0)];
        assert_eq!(outer_lines(&two, Side::Above), above);
        let below = [(0, 1080, 1919, 1080), (1920, 1080, 3839, 1080)];
        assert_eq!(outer_lines(&two, Side::Below), below);
        // The right one is higher and starts above: the part of its left edge
        // that has no neighbour is an outer edge too.
        let uneven = [screen(0, 0, 1920, 1080), screen(1920, -180, 2560, 1440)];
        let left = [
            (0, 0, 0, 1079),
            (1920, -180, 1920, -1),
            (1920, 1080, 1920, 1259),
        ];
        assert_eq!(outer_lines(&uneven, Side::Left), left);
    }

    /// The edge with the real controller behind it, as the node joins them.
    struct Rig {
        edge: Edge,
        core: KvmController,
        lease: Arc<Lease>,
        screens: Vec<ScreenInfo>,
        /// Where the peer's pointer went last.
        peer: Option<(i32, i32)>,
        /// Keys and buttons the peer got.
        sent: usize,
    }

    impl Rig {
        fn new() -> Rig {
            let screens = vec![screen(0, 0, 1920, 1080)];
            let mut core = KvmController::default();
            core.set_local_screens(screens.clone());
            core.set_peer_screens(PEER, vec![screen(0, 0, 1920, 1080)]);
            let side = Side::Right;
            core.set_layout(&[Placement { id: PEER, side }]);
            let lease = Arc::new(Lease::default());
            Rig {
                edge: Edge::new(lease.clone()),
                core,
                lease,
                screens,
                peer: None,
                sent: 0,
            }
        }

        fn carry_out(&mut self, actions: Vec<Action>) {
            for action in actions {
                match action {
                    Action::SetSuppress(true) => {
                        self.lease.renew(Duration::from_secs(60));
                    }
                    Action::SetSuppress(false) => {}
                    Action::Warp { x, y } => self.edge.warped((x, y)),
                    Action::Pointer { x, y } => self.peer = Some((x, y)),
                    Action::Forward(_) => self.sent += 1,
                    Action::StopControl { warp_local_to, .. } => {
                        if let Some(to) = warp_local_to {
                            self.edge.warped(to);
                        }
                        self.lease.clear();
                    }
                    Action::StartControl { .. } => {}
                }
            }
        }

        fn report(&mut self, events: impl IntoIterator<Item = Captured>) {
            for event in events {
                let actions = self.core.on_captured(event);
                self.carry_out(actions);
            }
        }

        fn enter(&mut self, at: (i32, i32)) {
            let events = self.edge.enter(at, &self.screens);
            self.report(events);
        }

        fn cross(&mut self) {
            // Beyond the edge, as the portal gives it for a fast move.
            self.enter((1990, 540));
            assert!(self.core.is_away(), "the core asks the peer");
            self.lease.unlatch();
            let actions = self.core.accepted(PEER);
            self.carry_out(actions);
            assert_eq!(self.check(), None);
        }

        fn motion(&mut self, dx: f64, dy: f64) {
            let events = self.edge.motion(dx, dy);
            self.report(events);
        }

        fn check(&mut self) -> Option<(i32, i32)> {
            self.edge.check(self.core.is_away(), &self.screens)
        }
    }

    #[test]
    fn crosses_moves_and_comes_back() {
        let mut rig = Rig::new();
        rig.cross();
        assert_eq!(rig.peer, Some((0, 540)));
        rig.motion(10.4, -5.0);
        assert_eq!(rig.peer, Some((10, 535)));
        // What is less than a pixel adds up.
        rig.motion(0.7, 0.0);
        assert_eq!(rig.peer, Some((11, 535)));
        // A fast move arrives whole.
        rig.motion(750.0, 200.0);
        assert_eq!(rig.peer, Some((761, 735)));
        let key = rig.edge.key(4, true);
        rig.report(key);
        assert_eq!(rig.sent, 1);
        assert_eq!(rig.check(), None);
        // Back over the peer's left edge: the cursor comes to the right edge
        // here, at the same height, a little inside.
        rig.motion(-800.0, 0.0);
        assert!(!rig.core.is_away());
        assert_eq!(rig.check(), Some((1907, 735)));
        assert!(!rig.edge.is_held());
        // And over again.
        rig.cross();
    }

    #[test]
    fn input_comes_back_when_nothing_takes_it() {
        // No peer there any more.
        let mut rig = Rig::new();
        rig.core.set_layout(&[]);
        rig.enter((1920, 300));
        assert!(!rig.core.is_away());
        assert_eq!(rig.check(), None, "the core may still ask");
        std::thread::sleep(ASK);
        assert_eq!(rig.check(), Some((1907, 300)));

        // The peer refuses.
        let mut rig = Rig::new();
        rig.enter((1920, 300));
        std::thread::sleep(ASK);
        assert_eq!(rig.check(), None, "the peer was asked");
        rig.core.ended();
        assert_eq!(rig.check(), Some((1907, 300)));

        // The peer goes away while it is controlled.
        let mut rig = Rig::new();
        rig.cross();
        rig.motion(30.0, 0.0);
        let stop = rig.core.stop("lost");
        rig.carry_out(stop);
        assert_eq!(rig.check(), Some((1907, 540)), "where it left");
    }

    #[test]
    fn the_emergency_hotkey_gives_the_input_back() {
        use wsf_core::keymap::{F12, LEFT_ALT, LEFT_CTRL, LEFT_SHIFT};
        let mut rig = Rig::new();
        rig.cross();
        for usage in [LEFT_CTRL, LEFT_ALT, LEFT_SHIFT, F12] {
            let event = rig.edge.key(usage, true);
            rig.report(event);
        }
        assert!(!rig.lease.active() && !rig.core.is_away());
        assert_eq!(rig.check(), Some((1907, 540)));
    }

    #[test]
    fn the_desktop_can_take_the_input_back() {
        let mut rig = Rig::new();
        rig.cross();
        let event = rig.edge.taken();
        assert_eq!(event, Some(Captured::Interrupted));
        rig.report(event);
        assert!(!rig.core.is_away() && !rig.edge.is_held());
        assert_eq!(rig.edge.taken(), None, "nothing to take");
        rig.cross();
    }

    #[test]
    fn nonsense_from_outside_does_not_run_away() {
        let mut rig = Rig::new();
        rig.cross();
        for (dx, dy) in [(f64::NAN, 0.0), (0.0, f64::INFINITY)] {
            assert!(rig.edge.motion(dx, dy).is_empty());
        }
        assert!(rig.edge.motion(1e300, -1e300).len() <= 100);
    }
}
