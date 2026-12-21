//! State of the macOS adapter without OS calls. Compiled and tested on every
//! OS, so this logic runs in the Windows and Linux test runs too.
//!
//! Flag values are Quartz's `CGEventFlags` masks and IOKit's
//! device-dependent `NX_DEVICE*KEYMASK` bits (`IOLLEvent.h`), which tell
//! left and right modifiers apart.

use wsf_core::keymap;
use wsf_core::protocol::Button;
use wsf_core::video::DisplayMode;

pub const ALPHA_SHIFT: u64 = 0x01_0000;
pub const SHIFT: u64 = 0x02_0000;
pub const CONTROL: u64 = 0x04_0000;
pub const ALTERNATE: u64 = 0x08_0000;
pub const COMMAND: u64 = 0x10_0000;
/// `kCGEventFlagMaskNumericPad`.
pub const NUMERIC_PAD: u64 = 0x20_0000;
/// `kCGEventFlagMaskSecondaryFn`.
pub const SECONDARY_FN: u64 = 0x80_0000;

/// Flags a real keyboard event of the macOS key `kvk` carries besides the
/// modifiers: Fn on F keys, the navigation block and the arrows, Numeric Pad
/// on keypad keys and the arrows. macOS registers shortcuts such as Ctrl+Up
/// (Mission Control) with these bits, so a key posted without them does not
/// match.
pub fn key_flags(kvk: u16) -> u64 {
    match kvk {
        // Arrows: Left, Right, Down, Up.
        0x7b..=0x7e => SECONDARY_FN | NUMERIC_PAD,
        // F1 to F20, from the key table.
        0x7a | 0x78 | 0x63 | 0x76 | 0x60 | 0x61 | 0x62 | 0x64 | 0x65 | 0x6d | 0x67 | 0x6f
        | 0x69 | 0x6b | 0x71 | 0x6a | 0x40 | 0x4f | 0x50 | 0x5a => SECONDARY_FN,
        // Help (Insert), Home, Page Up, Forward Delete, End, Page Down.
        0x72..=0x75 | 0x77 | 0x79 => SECONDARY_FN,
        // Apple top-row keys: Mission Control, Spotlight, Dictation, Do Not
        // Disturb. A real F3, F5 and F6 carry Fn (seen by the Mac probe);
        // Spotlight's real code was not seen.
        0xa0 | 0x81 | 0xb0 | 0xb2 => SECONDARY_FN,
        // Keypad keys.
        0x41 | 0x43 | 0x45 | 0x47 | 0x4b | 0x4c | 0x4e | 0x51..=0x59 | 0x5b | 0x5c | 0x5f => {
            NUMERIC_PAD
        }
        _ => 0,
    }
}

/// A macOS key code for keys the table has none for. A PC keyboard on a Mac
/// sends Print Screen, Scroll Lock and Pause, and macOS turns them into F13,
/// F14 and F15: a probe on a Mac saw Print Screen arrive as F13 (0x69). This
/// does the same; `wsf` posting them has not been tried.
pub fn mac_fallback(usage: u16) -> Option<u16> {
    match usage {
        0x46 => Some(0x69),
        0x47 => Some(0x6b),
        0x48 => Some(0x71),
        _ => None,
    }
}

/// How the injector performs a Mac function (`keymap::MISSION_CONTROL` and
/// the others), which only a controller's key map sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacFunction {
    /// A key event with this key code.
    Key(u16),
    /// A system-defined event (`NSEvent` type 14, subtype 8) for this
    /// `NX_KEYTYPE_*` key of IOKit's `ev_keymap.h`.
    System(u8),
}

/// The events a MacBook's own top row sends, as a listen-only event tap on the
/// Mac saw them: key codes 0xA0 (Mission Control), 0xB0 (Dictation) and 0xB2
/// (Do Not Disturb), all with Fn, and every NX key type (`ev_keymap.h`). Next
/// and previous track are fast and rewind, like the real F9 and F7.
/// Karabiner-Elements hid F4, so Spotlight's 0x81 comes from community key code
/// lists. Posting the system-defined events worked for brightness. A probe that
/// posted key events from its own script, not through `wsf`, opened Mission
/// Control with 0xA0 and Fn; 0x81 with Fn brought up a window owned by Siri,
/// not confirmed as Spotlight. The other key events are unconfirmed.
pub fn mac_function(usage: u16) -> Option<MacFunction> {
    use MacFunction::{Key, System};
    Some(match usage {
        keymap::MISSION_CONTROL => Key(0xa0),
        keymap::SPOTLIGHT => Key(0x81),
        keymap::DICTATION => Key(0xb0),
        keymap::DO_NOT_DISTURB => Key(0xb2),
        keymap::VOLUME_UP => System(0),
        keymap::VOLUME_DOWN => System(1),
        keymap::BRIGHTNESS_UP => System(2),
        keymap::BRIGHTNESS_DOWN => System(3),
        keymap::MUTE => System(7),
        keymap::PLAY_PAUSE => System(16),
        keymap::NEXT_TRACK => System(19),
        keymap::PREVIOUS_TRACK => System(20),
        _ => return None,
    })
}

/// `data1` of a system-defined event for an NX key: the key type in bits 16
/// and up, 0xa (down) or 0xb (up) in bits 8 to 15.
pub fn system_data1(key_type: u8, down: bool) -> isize {
    let state = if down { 0xa } else { 0xb };
    (isize::from(key_type) << 16) | (state << 8)
}

/// `NX_SUBTYPE_AUX_CONTROL_BUTTONS`: a system-defined event of a media,
/// volume or brightness key.
pub const AUX_CONTROL_BUTTONS: i16 = 8;

/// The media key a captured system-defined event (`NX_SYSDEFINED`) carries,
/// and whether it is down: the `NX_KEYTYPE_*` key in bits 16 to 23 of
/// `data1`, 0xa (down) or 0xb (up) in bits 8 to 15. Fast and rewind count as
/// next and previous, as [`mac_function`] sends them. Other keys
/// (brightness, Caps Lock, eject) are `None` and stay local.
pub fn system_media_key(subtype: i16, data1: isize) -> Option<(u16, bool)> {
    if subtype != AUX_CONTROL_BUTTONS {
        return None;
    }
    let down = match (data1 >> 8) & 0xff {
        0xa => true,
        0xb => false,
        _ => return None,
    };
    let usage = match (data1 >> 16) & 0xff {
        0 => keymap::VOLUME_UP,
        1 => keymap::VOLUME_DOWN,
        7 => keymap::MUTE,
        16 => keymap::PLAY_PAUSE,
        17 | 19 => keymap::NEXT_TRACK,
        18 | 20 => keymap::PREVIOUS_TRACK,
        _ => return None,
    };
    Some((usage, down))
}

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

/// Whether this login session is away from its user: the screen is locked or
/// another user took the console. A value macOS did not give counts as
/// present.
pub fn session_away(locked: Option<bool>, on_console: Option<bool>) -> bool {
    locked == Some(true) || on_console == Some(false)
}

/// Whether the encoder must hear about a new target bitrate: at once when it
/// falls, else when it grew by more than 5 %.
pub fn bitrate_changed(set: u32, wanted: u32) -> bool {
    wanted < set || wanted - set > set / 20
}

/// What identifies a virtual display to macOS, never 0. It remembers the place
/// and the resolution of a monitor under this number, so it must not change
/// between versions of this program. `attempt` gives the same display another
/// identity.
pub fn serial_number(key: u64, mode: &DisplayMode, attempt: u32) -> u32 {
    let numbers = [
        key as u32,
        (key >> 32) as u32,
        mode.width,
        mode.height,
        mode.refresh_mhz,
        mode.scale_milli,
        attempt,
    ];
    // FNV-1a
    let bytes = numbers.into_iter().flat_map(u32::to_le_bytes);
    let hash = bytes.fold(0x811c_9dc5_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    });
    hash.max(1)
}

/// The mode of a screen of this size in points, from the pixel size of its
/// display mode (for a rotated screen that of the panel) and its refresh rate
/// in Hz, 0 if macOS does not know it.
pub fn screen_mode(points: (u32, u32), pixels: (usize, usize), refresh: f64) -> DisplayMode {
    let side = points.0.max(points.1).max(1);
    let scale = (pixels.0.max(pixels.1) as f64 / f64::from(side)).max(1.0);
    let in_pixels = |points: u32| (f64::from(points) * scale).round() as u32;
    DisplayMode {
        width: in_pixels(points.0),
        height: in_pixels(points.1),
        refresh_mhz: match (refresh * 1000.0).round() as u32 {
            0 => 60_000,
            refresh => refresh,
        },
        scale_milli: (scale * 1000.0).round() as u32,
    }
}

/// Process taps, which capture system audio without `wsf`'s own sound, came
/// with macOS 14.2.
pub fn process_taps(major: isize, minor: isize) -> bool {
    (major, minor) >= (14, 2)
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
    fn keys_carry_the_flags_of_real_ones() {
        // F3, then the arrows Left, Right, Down, Up.
        assert_eq!(key_flags(0x63), SECONDARY_FN);
        for arrow in [0x7b, 0x7c, 0x7d, 0x7e] {
            assert_eq!(key_flags(arrow), SECONDARY_FN | NUMERIC_PAD, "{arrow:#x}");
        }
        // A real F3, F5 and F6 of a MacBook: 0xA0, 0xB0 and 0xB2 with Fn.
        // Spotlight, 0x81, like them.
        for top_row in [0xa0, 0x81, 0xb0, 0xb2] {
            assert_eq!(key_flags(top_row), SECONDARY_FN, "{top_row:#x}");
        }
        assert_eq!(key_flags(0x53), NUMERIC_PAD, "keypad 1");
        assert_eq!(key_flags(0x00), 0, "A");
        assert_eq!(key_flags(0x24), 0, "Return");
    }

    #[test]
    fn pc_keys_without_a_mac_code_become_f13_to_f15() {
        assert_eq!(mac_fallback(0x46), Some(0x69), "Print Screen");
        assert_eq!(mac_fallback(0x47), Some(0x6b), "Scroll Lock");
        assert_eq!(mac_fallback(0x48), Some(0x71), "Pause");
        assert_eq!(mac_fallback(0x04), None);
    }

    #[test]
    fn mac_functions_and_their_events() {
        use MacFunction::{Key, System};
        let expected = [
            (keymap::MISSION_CONTROL, Key(0xa0)),
            (keymap::SPOTLIGHT, Key(0x81)),
            (keymap::DICTATION, Key(0xb0)),
            (keymap::DO_NOT_DISTURB, Key(0xb2)),
            (keymap::VOLUME_UP, System(0)),
            (keymap::VOLUME_DOWN, System(1)),
            (keymap::BRIGHTNESS_UP, System(2)),
            (keymap::BRIGHTNESS_DOWN, System(3)),
            (keymap::MUTE, System(7)),
            (keymap::PLAY_PAUSE, System(16)),
            // NX_KEYTYPE_FAST and NX_KEYTYPE_REWIND, as the real F9 and F7.
            (keymap::NEXT_TRACK, System(19)),
            (keymap::PREVIOUS_TRACK, System(20)),
        ];
        for (usage, function) in expected {
            assert!(keymap::is_function(usage), "{usage:#x}");
            assert_eq!(mac_function(usage), Some(function), "{usage:#x}");
        }
        assert_eq!(mac_function(0x3c), None, "plain F3");
        // NX_KEYTYPE_PLAY (16) down and up.
        assert_eq!(system_data1(16, true), 0x10_0a00);
        assert_eq!(system_data1(16, false), 0x10_0b00);
        assert_eq!(system_data1(0, true), 0x0a00);
    }

    #[test]
    fn captured_system_events_become_media_keys() {
        let event = |key_type: isize, state: isize| (key_type << 16) | (state << 8);
        // NX_KEYTYPE_PLAY down, with the repeat bit, and up.
        assert_eq!(
            system_media_key(8, event(16, 0xa) | 1),
            Some((keymap::PLAY_PAUSE, true))
        );
        assert_eq!(
            system_media_key(8, event(16, 0xb)),
            Some((keymap::PLAY_PAUSE, false))
        );
        for (key_type, usage) in [
            (0, keymap::VOLUME_UP),
            (1, keymap::VOLUME_DOWN),
            (7, keymap::MUTE),
            (17, keymap::NEXT_TRACK),
            (18, keymap::PREVIOUS_TRACK),
            (19, keymap::NEXT_TRACK),
            (20, keymap::PREVIOUS_TRACK),
        ] {
            assert_eq!(
                system_media_key(8, event(key_type, 0xa)),
                Some((usage, true))
            );
        }
        // What the injector posts decodes back to the same key.
        for usage in [keymap::PLAY_PAUSE, keymap::MUTE, keymap::NEXT_TRACK] {
            let Some(MacFunction::System(key_type)) = mac_function(usage) else {
                panic!("{usage:#x}");
            };
            assert_eq!(
                system_media_key(8, system_data1(key_type, false)),
                Some((usage, false))
            );
        }
        // Brightness up stays local; another subtype; no key state.
        assert_eq!(system_media_key(8, event(2, 0xa)), None);
        assert_eq!(system_media_key(7, event(16, 0xa)), None);
        assert_eq!(system_media_key(8, event(16, 0)), None);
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
    fn small_rises_of_the_bitrate_wait() {
        assert!(bitrate_changed(0, 2_000));
        assert!(!bitrate_changed(20_000, 20_000));
        assert!(!bitrate_changed(20_000, 21_000));
        assert!(bitrate_changed(20_000, 21_001));
        assert!(bitrate_changed(20_000, 19_999));
    }

    #[test]
    fn a_virtual_display_keeps_its_serial_number() {
        let mode = screen_mode((2560, 1440), (2560, 1440), 60.0);
        let serial = serial_number(7, &mode, 0);
        // Another number would make macOS forget where the display was.
        assert_eq!(serial, 2_110_103_208);
        let hidpi = screen_mode((1280, 720), (2560, 1440), 60.0);
        let others = [
            serial_number(8, &mode, 0),
            serial_number(7 << 32, &mode, 0),
            serial_number(7, &hidpi, 0),
            serial_number(7, &mode, 1),
        ];
        assert!(!others.contains(&serial));
    }

    #[test]
    fn screen_modes_are_in_pixels() {
        // A 14" MacBook Pro, whose pixels do not divide evenly.
        let built_in = screen_mode((1512, 982), (3024, 1964), 120.0);
        assert_eq!(
            built_in,
            DisplayMode {
                width: 3024,
                height: 1964,
                refresh_mhz: 120_000,
                scale_milli: 2000,
            }
        );
        // Rotated by 90 degrees, without a known refresh rate.
        let rotated = screen_mode((1440, 2560), (2560, 1440), 0.0);
        assert_eq!((rotated.width, rotated.height), (1440, 2560));
        assert_eq!((rotated.refresh_mhz, rotated.scale_milli), (60_000, 1000));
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
    fn a_locked_or_switched_session_is_away() {
        assert!(
            !session_away(Some(false), Some(true)),
            "unlocked, on console"
        );
        assert!(session_away(Some(true), Some(true)), "locked");
        assert!(session_away(None, Some(false)), "switched away");
        assert!(!session_away(None, None), "nothing known");
    }

    #[test]
    fn wheel_lines_become_notch_units() {
        assert_eq!(notch_units(1.0), 120);
        assert_eq!(notch_units(-0.25), -30);
        assert_eq!(notch_units(f64::NAN), 0);
        assert_eq!(notch_units(1e300), i32::MAX);
    }
}

#[cfg(test)]
mod audio_tests {
    use super::*;

    #[test]
    fn taps_need_macos_14_2() {
        assert!(!process_taps(13, 6));
        assert!(!process_taps(14, 1));
        assert!(process_taps(14, 2));
        assert!(process_taps(15, 0));
        assert!(process_taps(26, 1));
    }
}
