//! State of the macOS adapter without OS calls. Compiled and tested on every
//! OS, so this logic runs in the Windows and Linux test runs too.
//!
//! Flag values are Quartz's `CGEventFlags` masks and IOKit's
//! device-dependent `NX_DEVICE*KEYMASK` bits (`IOLLEvent.h`), which tell
//! left and right modifiers apart.

use wsf_core::keymap;
use wsf_core::protocol::Button;

pub const ALPHA_SHIFT: u64 = 0x01_0000;
pub const SHIFT: u64 = 0x02_0000;
pub const CONTROL: u64 = 0x04_0000;
pub const ALTERNATE: u64 = 0x08_0000;
pub const COMMAND: u64 = 0x10_0000;

const CAPS_LOCK: u16 = 0x39;
const LEFT_GUI: u16 = 0xe3;
const RIGHT_GUI: u16 = 0xe7;

/// Modifier keys: HID usage, device-dependent bit, device-independent flag.
const MODIFIERS: [(u16, u64, u64); 8] = [
    (keymap::LEFT_CTRL, 0x0001, CONTROL),
    (keymap::LEFT_SHIFT, 0x0002, SHIFT),
    (keymap::RIGHT_SHIFT, 0x0004, SHIFT),
    (LEFT_GUI, 0x0008, COMMAND),
    (RIGHT_GUI, 0x0010, COMMAND),
    (keymap::LEFT_ALT, 0x0020, ALTERNATE),
    (keymap::RIGHT_ALT, 0x0040, ALTERNATE),
    (keymap::RIGHT_CTRL, 0x2000, CONTROL),
];

const DEVICE_BITS: u64 = 0x207f;

/// Longest gap between presses of a double-click, and how far the pointer
/// may move between them (points).
// ponytail: fixed 500 ms (the macOS default); read the user's setting
// (NSEvent.doubleClickInterval) if a slower setting matters.
pub const DOUBLE_CLICK_MS: u64 = 500;
pub const DOUBLE_CLICK_SLOP: u32 = 4;

fn modifier(usage: u16) -> Option<(u64, u64)> {
    MODIFIERS
        .iter()
        .find(|m| m.0 == usage)
        .map(|&(_, device, flag)| (device, flag))
}

/// What a flags-changed event (macOS reports modifier keys only as these)
/// means for the key it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlagsChange {
    Key {
        down: bool,
    },
    /// Caps Lock: one event per press that flips the lock, no release. Sent
    /// on as a press and a release.
    Toggle,
}

/// Decodes a flags-changed event for the key with HID `usage`. `None` for
/// keys that are not modifiers.
pub fn flags_changed(usage: u16, flags: u64) -> Option<FlagsChange> {
    if usage == CAPS_LOCK {
        return Some(FlagsChange::Toggle);
    }
    let (device, flag) = modifier(usage)?;
    // Keyboards set the device bit of each held modifier. Events without
    // any (some synthetic ones) only have the shared flag.
    let down = if flags & DEVICE_BITS != 0 {
        flags & device != 0
    } else {
        flags & flag != 0
    };
    Some(FlagsChange::Key { down })
}

/// Modifier state of the injector: posted events do not reliably pick up
/// modifiers from earlier posted events, so every event carries these flags.
#[derive(Debug, Default)]
pub struct Modifiers {
    held: u64,
    caps: bool,
}

impl Modifiers {
    /// Starts with Caps Lock as the system reports it.
    pub fn new(caps: bool) -> Self {
        Modifiers { held: 0, caps }
    }

    /// Records an injected key. Returns whether it is a modifier, which is
    /// posted as a flags-changed event.
    pub fn key(&mut self, usage: u16, down: bool) -> bool {
        if usage == CAPS_LOCK {
            if down {
                self.caps = !self.caps;
            }
            return true;
        }
        let Some((device, _)) = modifier(usage) else {
            return false;
        };
        if down {
            self.held |= device;
        } else {
            self.held &= !device;
        }
        true
    }

    /// `CGEventFlags` bits for the next posted event.
    pub fn flags(&self) -> u64 {
        let shared = MODIFIERS
            .iter()
            .filter(|m| self.held & m.1 != 0)
            .fold(0, |acc, m| acc | m.2);
        let caps = if self.caps { ALPHA_SHIFT } else { 0 };
        self.held | shared | caps
    }
}

/// Click count of injected presses (`kCGMouseEventClickState`): many apps
/// see a double-click only through it.
#[derive(Debug, Default)]
pub struct Clicks {
    last: Option<(Button, u64, i32, i32)>,
    count: i64,
}

impl Clicks {
    /// Click state of a press at (`x`, `y`) at `now_ms`.
    pub fn press(&mut self, button: Button, x: i32, y: i32, now_ms: u64) -> i64 {
        let repeat = self.last.is_some_and(|(b, at, lx, ly)| {
            b == button
                && now_ms.saturating_sub(at) <= DOUBLE_CLICK_MS
                && x.abs_diff(lx) <= DOUBLE_CLICK_SLOP
                && y.abs_diff(ly) <= DOUBLE_CLICK_SLOP
        });
        self.count = if repeat {
            self.count.saturating_add(1)
        } else {
            1
        };
        self.last = Some((button, now_ms, x, y));
        self.count
    }

    /// Click state of a release: that of its press.
    pub fn release(&self, button: Button) -> i64 {
        match self.last {
            Some((b, ..)) if b == button => self.count,
            _ => 1,
        }
    }
}

/// Turns 1/120-notch scroll deltas into whole lines, keeping the remainder
/// so high-resolution wheels are not lost. A reversal drops the remainder.
#[derive(Debug, Default)]
pub struct Scroll {
    x: i32,
    y: i32,
}

impl Scroll {
    pub fn lines(&mut self, dx: i32, dy: i32) -> (i32, i32) {
        (step(&mut self.x, dx), step(&mut self.y, dy))
    }
}

fn step(acc: &mut i32, delta: i32) -> i32 {
    if (*acc > 0 && delta < 0) || (*acc < 0 && delta > 0) {
        *acc = 0;
    }
    *acc = acc.saturating_add(delta);
    let lines = *acc / 120;
    *acc -= lines * 120;
    lines
}

/// Quartz mouse button number (`kCGMouseEventButtonNumber`).
pub fn button_number(button: Button) -> u32 {
    match button {
        Button::Left => 0,
        Button::Right => 1,
        Button::Middle => 2,
        Button::Back => 3,
        Button::Forward => 4,
    }
}

pub fn button_from_number(number: i64) -> Option<Button> {
    Some(match number {
        0 => Button::Left,
        1 => Button::Right,
        2 => Button::Middle,
        3 => Button::Back,
        4 => Button::Forward,
        _ => return None,
    })
}

/// A scroll delta in lines (Quartz's fixed-point wheel fields) as 1/120
/// notch units. Saturates; NaN is 0.
pub fn notch_units(lines: f64) -> i32 {
    (lines * 120.0).round() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    const L_SHIFT: u64 = 0x0002;
    const R_SHIFT: u64 = 0x0004;
    const L_CMD: u64 = 0x0008;

    #[test]
    fn flags_changed_tells_presses_from_releases() {
        let key = |down| Some(FlagsChange::Key { down });
        // Left Shift down, then Right Shift down while it is held.
        assert_eq!(
            flags_changed(keymap::LEFT_SHIFT, SHIFT | L_SHIFT),
            key(true)
        );
        let both = SHIFT | L_SHIFT | R_SHIFT;
        assert_eq!(flags_changed(keymap::RIGHT_SHIFT, both), key(true));
        // Left released while Right is still held: the shared Shift flag
        // stays set, the device bit tells.
        assert_eq!(
            flags_changed(keymap::LEFT_SHIFT, SHIFT | R_SHIFT),
            key(false)
        );
        assert_eq!(flags_changed(keymap::RIGHT_SHIFT, 0), key(false));
        // Command released while Shift is held.
        assert_eq!(flags_changed(LEFT_GUI, SHIFT | L_SHIFT), key(false));
        assert_eq!(flags_changed(LEFT_GUI, COMMAND | L_CMD), key(true));
        // Without device bits the shared flag decides.
        assert_eq!(flags_changed(keymap::RIGHT_CTRL, CONTROL), key(true));
        assert_eq!(flags_changed(keymap::RIGHT_CTRL, SHIFT), key(false));
        assert_eq!(
            flags_changed(keymap::RIGHT_CTRL, CONTROL | 0x2000),
            key(true)
        );
        assert_eq!(flags_changed(CAPS_LOCK, 0), Some(FlagsChange::Toggle));
        assert_eq!(
            flags_changed(CAPS_LOCK, ALPHA_SHIFT),
            Some(FlagsChange::Toggle)
        );
        assert_eq!(flags_changed(0x04, SHIFT), None, "not a modifier");
    }

    #[test]
    fn injected_modifiers_set_the_flags() {
        let mut m = Modifiers::default();
        assert_eq!(m.flags(), 0);
        assert!(m.key(keymap::LEFT_SHIFT, true));
        assert!(m.key(keymap::RIGHT_SHIFT, true));
        assert_eq!(m.flags(), SHIFT | L_SHIFT | R_SHIFT);
        assert!(m.key(keymap::LEFT_SHIFT, false));
        assert_eq!(m.flags(), SHIFT | R_SHIFT, "Right Shift still held");
        assert!(m.key(keymap::RIGHT_SHIFT, false));
        assert!(m.key(keymap::LEFT_CTRL, true));
        assert!(m.key(keymap::RIGHT_ALT, true));
        assert!(m.key(RIGHT_GUI, true));
        assert_eq!(
            m.flags(),
            CONTROL | ALTERNATE | COMMAND | 0x0001 | 0x0040 | 0x0010
        );
        assert!(!m.key(0x04, true), "letters are not modifiers");
        for usage in [keymap::LEFT_CTRL, keymap::RIGHT_ALT, RIGHT_GUI] {
            m.key(usage, false);
        }
        assert_eq!(m.flags(), 0);
        // Caps Lock flips on each press, from the state it started in.
        let mut m = Modifiers::new(true);
        assert_eq!(m.flags(), ALPHA_SHIFT);
        assert!(m.key(CAPS_LOCK, true));
        assert!(m.key(CAPS_LOCK, false));
        assert_eq!(m.flags(), 0);
        m.key(CAPS_LOCK, true);
        assert_eq!(m.flags(), ALPHA_SHIFT);
    }

    #[test]
    fn presses_close_in_time_and_place_count_up() {
        let mut c = Clicks::default();
        assert_eq!(c.press(Button::Left, 100, 100, 1_000), 1);
        assert_eq!(c.release(Button::Left), 1);
        assert_eq!(c.press(Button::Left, 102, 99, 1_300), 2);
        assert_eq!(c.release(Button::Left), 2);
        assert_eq!(c.press(Button::Left, 102, 99, 1_700), 3, "triple-click");
        // Too slow, too far, or another button: a new single click.
        assert_eq!(c.press(Button::Left, 102, 99, 2_201), 1);
        assert_eq!(c.press(Button::Left, 110, 99, 2_300), 1);
        assert_eq!(c.press(Button::Right, 110, 99, 2_400), 1);
        assert_eq!(c.release(Button::Left), 1);
        assert_eq!(c.press(Button::Right, 110, 99, 2_500), 2);
        // Extreme coordinates do not overflow.
        assert_eq!(c.press(Button::Right, i32::MIN, i32::MAX, 2_600), 1);
    }

    #[test]
    fn scroll_accumulates_to_lines() {
        let mut s = Scroll::default();
        assert_eq!(s.lines(0, 120), (0, 1));
        assert_eq!(s.lines(0, -240), (0, -2));
        // A high-resolution wheel: 30 units per event, one line per four.
        let lines: i32 = (0..8).map(|_| s.lines(0, 30).1).sum();
        assert_eq!(lines, 2);
        assert_eq!(s.lines(0, 90), (0, 0));
        // Reversing drops the remainder instead of eating the first notch.
        assert_eq!(s.lines(0, -120), (0, -1));
        assert_eq!(s.lines(60, 0), (0, 0));
        assert_eq!(s.lines(60, 0), (1, 0));
        assert_eq!(
            s.lines(i32::MAX, i32::MIN),
            (i32::MAX / 120, i32::MIN / 120)
        );
    }

    #[test]
    fn button_numbers_round_trip() {
        for button in [
            Button::Left,
            Button::Right,
            Button::Middle,
            Button::Back,
            Button::Forward,
        ] {
            assert_eq!(
                button_from_number(i64::from(button_number(button))),
                Some(button)
            );
        }
        assert_eq!(button_from_number(5), None);
        assert_eq!(button_from_number(-1), None);
    }

    #[test]
    fn wheel_lines_become_notch_units() {
        assert_eq!(notch_units(1.0), 120);
        assert_eq!(notch_units(-0.25), -30);
        assert_eq!(notch_units(f64::NAN), 0);
        assert_eq!(notch_units(1e300), i32::MAX);
    }
}
