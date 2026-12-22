//! Input capture where a program sees nothing until the pointer is pushed
//! over an edge of the screen and then gets relative motion: the
//! InputCapture portal and edge windows on Wayland. [`Edge`] turns that into
//! what the hooks of the other systems report, a cursor that proposes
//! positions around the point where the core parked it, so the core needs to
//! know nothing of it. [`Over`] does the same for a window that shows a peer's
//! screen. Pure, so the tests run on every OS.

use std::sync::Arc;
use std::time::{Duration, Instant};

use wsf_core::keymap;
use wsf_core::kvm::{CaptureFilter, Captured, Lease, Side};
use wsf_core::protocol::{Button, ScreenInfo};

/// How long the peer may take to accept before the input is given back.
const ACCEPT: Duration = Duration::from_secs(2);
/// How long the core may take to ask the peer.
const ASK: Duration = Duration::from_millis(150);
/// Largest step reported at once. The core takes a larger one for a cursor
/// that something else moved.
const STEP: f64 = 100.0;
/// When a held key starts to repeat, and how often it does then. The hooks of
/// Windows and macOS see the repeats of the system. X11 tells of a held key
/// once in its raw events, Wayland leaves the repeats to each program, and the
/// computers that get our keys do not repeat them.
// ponytail: not the user's own setting, which `wl_keyboard.repeat_info` and XKB
// would tell, should anybody miss it.
const REPEAT_AFTER: Duration = Duration::from_millis(400);
const REPEAT_EVERY: Duration = Duration::from_millis(33);
/// How long the core may take to see that the pointer left a picture.
const LEFT: Duration = Duration::from_millis(50);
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

/// Repeats the key pressed last while it is down.
#[derive(Debug, Default)]
pub struct Repeat(Option<(u16, Instant)>);

impl Repeat {
    /// Takes note of a key event that goes to the peer.
    pub fn note(&mut self, event: Option<Captured>) {
        match event {
            Some(Captured::Key { usage, down: true }) if !is_modifier(usage) => {
                self.0 = Some((usage, Instant::now() + REPEAT_AFTER));
            }
            Some(Captured::Key { usage, down: false })
                if self.0.is_some_and(|(held, _)| held == usage) =>
            {
                self.0 = None;
            }
            Some(Captured::Key { .. }) | None => {}
            Some(_) => self.0 = None,
        }
    }

    /// The key again, if it is time.
    pub fn next(&mut self, lease: &Lease) -> Option<Captured> {
        let (usage, at) = self.0.filter(|_| lease.active())?;
        let now = Instant::now();
        if now < at {
            return None;
        }
        self.0 = Some((usage, now + REPEAT_EVERY));
        Some(Captured::Key { usage, down: true })
    }
}

/// Shift, Control, Alt, the logo keys and the locks, which nobody repeats.
fn is_modifier(usage: u16) -> bool {
    const LOCKS: [u16; 3] = [0x39, 0x47, 0x53];
    (keymap::LEFT_CTRL..=keymap::RIGHT_META).contains(&usage) || LOCKS.contains(&usage)
}

/// A button that was down when the input went elsewhere was let go unseen.
fn no_buttons() -> impl Iterator<Item = Captured> {
    use Button::{Back, Forward, Left, Middle, Right};
    [Left, Right, Middle, Back, Forward]
        .into_iter()
        .map(|button| Captured::Button {
            button,
            down: false,
            suppressed: false,
        })
}

/// The input goes back to the desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Back {
    /// Where the cursor belongs.
    pub to: (i32, i32),
    /// To report first.
    pub event: Option<Captured>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum State {
    /// The input is this computer's.
    Here,
    /// The desktop gave the input away at `at`; the peer is asked.
    Asked { at: (i32, i32), since: Instant },
    /// The peer has it.
    Away { at: (i32, i32) },
    /// A peer is controlled already, through a picture: the pointer came to
    /// the edge of that, and goes back at once.
    Refused { at: (i32, i32) },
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
    repeat: Repeat,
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
            repeat: Repeat::default(),
        }
    }

    /// Whether the desktop's input goes to this program.
    pub fn is_held(&self) -> bool {
        self.state != State::Here
    }

    /// The desktop gave the input away with the cursor at `at`, on or beyond
    /// an edge.
    pub fn enter(&mut self, at: (i32, i32)) -> Vec<Captured> {
        (self.parked, self.back, self.left) = (None, None, (0.0, 0.0));
        if self.lease.active() {
            self.state = State::Refused { at };
            return Vec::new();
        }
        self.state = State::Asked {
            at,
            since: Instant::now(),
        };
        // The core crosses only after the cursor was away from the edge, and
        // that it was is why the desktop reported it.
        no_buttons()
            .chain([Captured::Elsewhere])
            .chain(self.filter.motion(at.0, at.1, &self.lease).report)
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
        let event = self.filter.key(usage, down, &self.lease).report;
        self.repeat.note(event);
        event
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

    /// A key that was down already when the keyboard came.
    pub fn already_down(&mut self, usage: u16) {
        self.filter.already_down(usage);
    }

    /// The held key again, asked every few milliseconds.
    pub fn repeat(&mut self) -> Option<Captured> {
        self.repeat.next(&self.lease)
    }

    /// Asked every few milliseconds while the input is held, with whether the
    /// core controls or asks a peer. Says once that the input has to go back.
    pub fn check(&mut self, away: bool, screens: &[ScreenInfo]) -> Option<Back> {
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
            State::Asked { at, .. } | State::Away { at } | State::Refused { at } => at,
        };
        // The peer may still accept, and then nobody would be there to use it.
        let late = away && matches!(self.state, State::Asked { .. });
        let event = late.then(|| self.filter.interrupt(&self.lease).report);
        let to = inside(screens, self.back.unwrap_or(at));
        self.end();
        let event = event.flatten();
        Some(Back { to, event })
    }

    /// The desktop took the input back by itself: its own shortcut for that,
    /// the lock screen. Control ends if a peer has it.
    pub fn taken(&mut self) -> Option<Captured> {
        let held = self.is_held() && !matches!(self.state, State::Refused { .. });
        self.end();
        held.then(|| self.filter.interrupt(&self.lease).report)
            .flatten()
    }

    fn end(&mut self) {
        self.state = State::Here;
        // Releases of what is held now go to the desktop, unseen.
        self.filter = CaptureFilter::default();
        self.repeat = Repeat::default();
    }
}

/// The input of a window that shows a peer's screen over all of `monitor`.
pub struct Over {
    filter: CaptureFilter,
    lease: Arc<Lease>,
    monitor: ScreenInfo,
    /// Where the pointer is on the window, while it is over it.
    at: Option<(f64, f64)>,
    /// Where it was when it was reported last.
    told: (i32, i32),
    parked: Option<(i32, i32)>,
    /// When the pointer left while a peer was controlled.
    left: Option<Instant>,
    repeat: Repeat,
}

impl Over {
    pub fn new(lease: Arc<Lease>, monitor: ScreenInfo) -> Over {
        Over {
            filter: CaptureFilter::default(),
            lease,
            monitor,
            at: None,
            told: (0, 0),
            parked: None,
            left: None,
            repeat: Repeat::default(),
        }
    }

    pub fn is_over(&self) -> bool {
        self.at.is_some()
    }

    /// Whether a peer has the input that this window gets.
    pub fn is_away(&self) -> bool {
        self.is_over() && self.lease.active()
    }

    /// Where the core parked the cursor.
    pub fn parked(&mut self, at: Option<(i32, i32)>) {
        self.parked = at;
    }

    fn spot(&self, x: f64, y: f64) -> (i32, i32) {
        let on = |v: f64, from: i32| from.saturating_add(v.floor() as i32);
        (on(x, self.monitor.x), on(y, self.monitor.y))
    }

    pub fn enter(&mut self, x: f64, y: f64) -> Vec<Captured> {
        self.at = Some((x, y));
        self.left = None;
        self.told = self.spot(x, y);
        let mut events = Vec::new();
        if !self.lease.active() {
            // The core takes control of a picture only for a cursor that came
            // from elsewhere, as this one did, or after a click.
            events.extend(no_buttons().chain([Captured::Elsewhere]));
        }
        events.extend(self.motion(x, y));
        events
    }

    pub fn motion(&mut self, x: f64, y: f64) -> Vec<Captured> {
        if !x.is_finite() || !y.is_finite() {
            return Vec::new();
        }
        self.at = Some((x, y));
        let now = self.spot(x, y);
        let by = (now.0 - self.told.0, now.1 - self.told.1);
        self.told = now;
        match self.parked.filter(|_| self.lease.active()) {
            None => {
                let verdict = self.filter.motion(now.0, now.1, &self.lease);
                verdict.report.into_iter().collect()
            }
            Some(park) => self.steps(park, by),
        }
    }

    /// Motion around the parking point, in steps the core takes for a hand's.
    /// One that it drops would leave the peer's pointer beside ours for good.
    fn steps(&mut self, park: (i32, i32), by: (i32, i32)) -> Vec<Captured> {
        const MOST: i32 = STEP as i32;
        let (mut dx, mut dy) = by;
        let mut events = Vec::new();
        // No monitor is wider than this many steps.
        while (dx, dy) != (0, 0) && events.len() < 400 {
            let (x, y) = (dx.clamp(-MOST, MOST), dy.clamp(-MOST, MOST));
            (dx, dy) = (dx - x, dy - y);
            let verdict = self.filter.motion(park.0 + x, park.1 + y, &self.lease);
            events.extend(verdict.report);
        }
        events
    }

    /// The pointer went to something else: another monitor, or a window over
    /// this one. Where is not said, so a peer that is controlled gets the
    /// pointer over the nearest edge, which is where it most likely went.
    pub fn leave(&mut self) -> Vec<Captured> {
        if self.at.take().is_none() {
            return Vec::new();
        }
        self.repeat = Repeat::default();
        let Some(park) = self.parked.filter(|_| self.lease.active()) else {
            // A peer that was asked may still accept.
            return self
                .filter
                .interrupt(&self.lease)
                .report
                .into_iter()
                .collect();
        };
        self.left = Some(Instant::now());
        let m = &self.monitor;
        let beyond = [
            (self.told.0 - m.x, (-1, 0)),
            (m.right() - 1 - self.told.0, (1, 0)),
            (self.told.1 - m.y, (0, -1)),
            (m.bottom() - 1 - self.told.1, (0, 1)),
        ];
        let nearest = beyond.into_iter().min_by_key(|(far, _)| *far);
        let (far, (x, y)) = nearest.unwrap_or_default();
        let far = far.max(0) + 1;
        self.steps(park, (x * far, y * far))
    }

    /// Asked now and then: if a peer is still controlled after the pointer
    /// left, it was over something on this very monitor, and control ends.
    pub fn check(&mut self) -> Option<Captured> {
        if self.left.is_none_or(|at| at.elapsed() < LEFT) {
            return None;
        }
        self.left = None;
        let active = self.lease.active();
        active
            .then(|| self.filter.interrupt(&self.lease).report)
            .flatten()
    }

    /// The window closes: what is held goes elsewhere.
    pub fn close(&mut self) -> Vec<Captured> {
        let mut events = self.unfocused();
        events.extend(self.leave());
        events.extend(no_buttons());
        events
    }

    /// A key that was down already when the keyboard came.
    pub fn already_down(&mut self, usage: u16) {
        self.filter.already_down(usage);
    }

    /// The held key again, asked every few milliseconds.
    pub fn repeat(&mut self) -> Option<Captured> {
        self.repeat.next(&self.lease)
    }

    /// The window lost the keyboard: the releases of what is held go
    /// elsewhere, so they are made up.
    pub fn unfocused(&mut self) -> Vec<Captured> {
        let held: Vec<u16> = self.filter.held_keys().collect();
        let releases = held.into_iter();
        releases
            .filter_map(|usage| self.key(usage, false))
            .collect()
    }

    pub fn key(&mut self, usage: u16, down: bool) -> Option<Captured> {
        let event = self.filter.key(usage, down, &self.lease).report;
        self.repeat.note(event);
        event
    }

    pub fn button(&mut self, button: Button, down: bool) -> Option<Captured> {
        self.filter.button(button, down, &self.lease).report
    }

    /// In 1/120 notches, positive right and up.
    pub fn scroll(&mut self, dx: i32, dy: i32) -> Option<Captured> {
        self.filter.scroll(dx, dy, &self.lease).report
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
    use wsf_core::protocol::InputFrame;
    use wsf_core::topology::{Action, KvmController, Projection};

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
            let events = self.edge.enter(at);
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
            let back = self.edge.check(self.core.is_away(), &self.screens)?;
            self.report(back.event);
            Some(back.to)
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

    /// The peer accepts after the input went back: nobody would use it, and
    /// every edge would be closed.
    #[test]
    fn a_peer_that_accepts_too_late_gets_nothing() {
        let mut rig = Rig::new();
        rig.enter((1920, 300));
        rig.edge.state = State::Asked {
            at: (1920, 300),
            since: Instant::now().checked_sub(ACCEPT).unwrap(),
        };
        assert_eq!(rig.check(), Some((1907, 300)));
        assert!(rig.core.accepted(PEER).is_empty());
        assert!(!rig.core.is_away());
        rig.cross();
    }

    #[test]
    fn a_button_held_when_control_ends_does_not_close_the_edges() {
        let mut rig = Rig::new();
        rig.cross();
        let press = rig.edge.button(Button::Left, true);
        rig.report(press);
        let stop = rig.core.stop("lost");
        rig.carry_out(stop);
        assert!(rig.check().is_some());
        // It is let go over this desktop, which nobody here sees.
        rig.cross();
    }

    /// The primary screen, whose middle a crossing must not touch, shows
    /// another peer.
    #[test]
    fn an_edge_leads_only_to_the_peer_beyond_it() {
        let other = DeviceId([8; 32]);
        let mut rig = Rig::new();
        let monitor = rig.screens[0];
        rig.screens.push(screen(1920, 0, 1920, 1080));
        rig.core.set_local_screens(rig.screens.clone());
        rig.core.set_peer_screens(other, vec![monitor]);
        rig.core.set_projections(vec![Projection {
            monitor,
            peer: other,
            screen: monitor,
        }]);
        let events = rig.edge.enter((3840, 300));
        let mut asked = Vec::new();
        for event in events {
            asked.extend(rig.core.on_captured(event));
        }
        assert!(matches!(
            asked[..],
            [Action::StartControl { peer: PEER, .. }]
        ));
    }

    #[test]
    fn a_held_key_repeats_until_it_is_let_go() {
        let mut rig = Rig::new();
        rig.cross();
        assert_eq!(
            rig.edge.key(4, true),
            Some(Captured::Key {
                usage: 4,
                down: true
            })
        );
        // Shift does not take its place.
        rig.edge.key(keymap::LEFT_SHIFT, true);
        assert_eq!(rig.edge.repeat(), None, "not at once");
        std::thread::sleep(REPEAT_AFTER);
        assert_eq!(
            rig.edge.repeat(),
            Some(Captured::Key {
                usage: 4,
                down: true
            })
        );
        assert_eq!(rig.edge.repeat(), None);
        rig.edge.key(4, false);
        std::thread::sleep(REPEAT_EVERY);
        assert_eq!(rig.edge.repeat(), None);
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

    /// The pointer over a picture comes to an outer edge that leads to a peer.
    #[test]
    fn an_edge_does_not_hold_a_pointer_that_controls_already() {
        let mut rig = Rig::new();
        rig.lease.renew(Duration::from_secs(60));
        rig.enter((1920, 300));
        assert!(rig.edge.is_held());
        assert_eq!(rig.check(), Some((1907, 300)), "at once");
        assert!(rig.lease.active() && !rig.edge.is_held(), "control goes on");
    }

    /// Two monitors, the right one of which shows the peer's screen at half
    /// the size.
    struct Shown {
        over: Over,
        core: KvmController,
        lease: Arc<Lease>,
        peer: Option<(i32, i32)>,
        ended: Vec<&'static str>,
        sent: Vec<InputFrame>,
    }

    impl Shown {
        fn new() -> Shown {
            let screens = vec![screen(0, 0, 1920, 1080), screen(1920, 0, 1920, 1080)];
            let mut core = KvmController::default();
            core.set_local_screens(screens.clone());
            let theirs = screen(0, 0, 3840, 2160);
            core.set_peer_screens(PEER, vec![theirs]);
            core.set_projections(vec![Projection {
                monitor: screens[1],
                peer: PEER,
                screen: theirs,
            }]);
            let lease = Arc::new(Lease::default());
            Shown {
                over: Over::new(lease.clone(), screens[1]),
                core,
                lease,
                peer: None,
                ended: Vec::new(),
                sent: Vec::new(),
            }
        }

        fn report(&mut self, events: impl IntoIterator<Item = Captured>) {
            for event in events {
                let mut actions = self.core.on_captured(event);
                if actions
                    .iter()
                    .any(|a| matches!(a, Action::StartControl { .. }))
                {
                    self.lease.unlatch();
                    actions = self.core.accepted(PEER);
                }
                for action in actions {
                    match action {
                        Action::SetSuppress(true) => {
                            self.lease.renew(Duration::from_secs(60));
                        }
                        Action::Warp { x, y } => self.over.parked(Some((x, y))),
                        Action::Pointer { x, y } => self.peer = Some((x, y)),
                        Action::Forward(frame) => self.sent.push(frame),
                        Action::StopControl { reason, .. } => {
                            self.ended.push(reason);
                            self.lease.clear();
                        }
                        _ => {}
                    }
                }
            }
        }

        fn enter(&mut self, x: f64, y: f64) {
            let events = self.over.enter(x, y);
            self.report(events);
        }

        fn motion(&mut self, x: f64, y: f64) {
            let event = self.over.motion(x, y);
            self.report(event);
        }

        fn leave(&mut self) {
            let event = self.over.leave();
            self.report(event);
            std::thread::sleep(LEFT);
            let event = self.over.check();
            self.report(event);
        }
    }

    #[test]
    fn the_pointer_over_a_picture_is_the_peers() {
        let mut shown = Shown::new();
        shown.enter(0.0, 540.0);
        assert!(shown.over.is_away());
        assert_eq!(shown.peer, Some((0, 1081)));
        // Where the pointer is on the picture, there it is on the peer, also
        // after many small steps.
        for step in 1..=959 {
            shown.motion(f64::from(step) + 0.4, 540.0);
        }
        assert_eq!(shown.peer, Some((1918, 1081)));
        shown.motion(1919.9, 1079.9);
        assert_eq!(shown.peer, Some((3839, 2159)));
        let key = shown.over.key(4, true);
        shown.report(key);
        assert_eq!(
            shown.sent,
            [InputFrame::Key {
                usage: 4,
                down: true
            }]
        );
        // The window loses the keyboard with the key down.
        let released = shown.over.unfocused();
        shown.report(released);
        assert_eq!(
            shown.sent[1],
            InputFrame::Key {
                usage: 4,
                down: false
            }
        );
    }

    #[test]
    fn the_pointer_that_leaves_a_picture_is_ours_again() {
        let mut shown = Shown::new();
        shown.enter(5.0, 540.0);
        // To the monitor on the left.
        shown.leave();
        assert_eq!(shown.ended, ["returned"]);
        assert!(!shown.lease.active());
        // And back, which takes control again without a click.
        shown.enter(0.0, 300.0);
        assert!(shown.over.is_away());
        // Over a window on top of the picture, where no monitor is near.
        shown.motion(1900.0, 540.0);
        shown.leave();
        assert_eq!(shown.ended, ["returned", "secure screen"]);
        assert!(!shown.lease.active());
        shown.enter(1900.0, 540.0);
        assert!(shown.over.is_away(), "and back from it");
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
