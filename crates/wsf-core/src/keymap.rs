//! Key code tables: USB HID keyboard page (0x07) usages, which travel on the
//! wire, and the native codes of each OS. Pure data, compiled and tested on
//! every platform. The table is generated from Chromium, see `keymap/table.rs`.
//! Besides the keys, thirteen functions travel as HID usages, all but Do Not
//! Disturb from the consumer page: the Mac's twelve top-row functions (see
//! [`MISSION_CONTROL`] and the others) and Stop. Seven of them are media keys
//! ([`is_media`]), which every receiver performs and Windows and macOS also
//! capture; the others only the macOS receiver performs.
//! The key map a controller applies, its presets and the key names are in
//! `keymap/map.rs`.
//!
//! Windows codes are set-1 scan codes with `0xe0` in the high byte for
//! E0-prefixed (extended) keys. macOS codes are `kVK_*` virtual key codes.
//! Linux codes are evdev `KEY_*` codes (XKB keycode = evdev + 8).

mod map;
mod table;

pub(crate) use map::Mapping;
pub use map::{FKeys, KeyMap, PRESETS, key_name, parse_key};
use table::KEYS;

/// HID usage of F12, part of the emergency hotkey.
pub const F12: u16 = 0x45;
pub const LEFT_CTRL: u16 = 0xe0;
pub const LEFT_SHIFT: u16 = 0xe1;
pub const LEFT_ALT: u16 = 0xe2;
pub const LEFT_META: u16 = 0xe3;
pub const RIGHT_CTRL: u16 = 0xe4;
pub const RIGHT_SHIFT: u16 = 0xe5;
pub const RIGHT_ALT: u16 = 0xe6;
pub const RIGHT_META: u16 = 0xe7;

// Functions: `0xc000 |` a HID consumer page (0x0c) usage, except
// `DO_NOT_DISTURB`. A key map produces them, and the media keys also come
// from the capture on Windows and macOS. Only the macOS receiver performs
// the ones that are not media keys.
pub const BRIGHTNESS_UP: u16 = 0xc06f;
pub const BRIGHTNESS_DOWN: u16 = 0xc070;
pub const NEXT_TRACK: u16 = 0xc0b5;
pub const PREVIOUS_TRACK: u16 = 0xc0b6;
/// Not on a Mac's top row; macOS has no system-defined event for it.
pub const STOP: u16 = 0xc0b7;
pub const PLAY_PAUSE: u16 = 0xc0cd;
pub const MUTE: u16 = 0xc0e2;
pub const VOLUME_UP: u16 = 0xc0e9;
pub const VOLUME_DOWN: u16 = 0xc0ea;
/// AC Search.
pub const SPOTLIGHT: u16 = 0xc221;
/// AC Desktop Show All Windows.
pub const MISSION_CONTROL: u16 = 0xc29f;
/// Start or Stop Voice Dictation Session (Linux maps it to `KEY_DICTATE`).
pub const DICTATION: u16 = 0xc0d8;
/// The one exception to `0xc000 |`: the consumer page has no Do Not Disturb,
/// so it is the generic desktop page (0x01) usage System Do Not Disturb (0x9b),
/// the page in the high byte. Keyboard page usages are all below 0x100 and the
/// consumer ones start at 0xc000, so it collides with neither.
pub const DO_NOT_DISTURB: u16 = 0x019b;

/// Function usage, names (the first is the one stored), label.
const FUNCTIONS: [(u16, &[&str], &str); 13] = [
    (BRIGHTNESS_DOWN, &["brightness-down"], "Brightness Down"),
    (BRIGHTNESS_UP, &["brightness-up"], "Brightness Up"),
    (MISSION_CONTROL, &["mission-control"], "Mission Control"),
    (SPOTLIGHT, &["spotlight"], "Spotlight"),
    (DICTATION, &["dictation"], "Dictation"),
    (DO_NOT_DISTURB, &["do-not-disturb", "dnd"], "Do Not Disturb"),
    (
        PREVIOUS_TRACK,
        &["previous", "media-previous", "previous-track"],
        "Previous Track",
    ),
    (PLAY_PAUSE, &["play-pause", "play/pause"], "Play/Pause"),
    (
        NEXT_TRACK,
        &["next", "media-next", "next-track"],
        "Next Track",
    ),
    (STOP, &["stop", "media-stop"], "Stop"),
    (MUTE, &["mute"], "Mute"),
    (VOLUME_DOWN, &["volume-down"], "Volume Down"),
    (VOLUME_UP, &["volume-up"], "Volume Up"),
];

/// Whether `usage` is one of the functions.
pub fn is_function(usage: u16) -> bool {
    FUNCTIONS.iter().any(|f| f.0 == usage)
}

/// Whether `usage` is a media key: Play/Pause, Next, Previous, Stop, Mute,
/// Volume Up or Volume Down. They act on the controlling device unless its
/// key map for the peer has `media-keys` (DECISIONS.md D69).
pub fn is_media(usage: u16) -> bool {
    matches!(
        usage,
        PLAY_PAUSE | NEXT_TRACK | PREVIOUS_TRACK | STOP | MUTE | VOLUME_UP | VOLUME_DOWN
    )
}

/// Whether `usage` is a key or function this product forwards.
pub fn is_known(usage: u16) -> bool {
    KEYS.iter().any(|row| row.0 == usage) || is_function(usage)
}

/// USB HID usage, evdev, Windows, macOS, W3C code name.
type Row = (u16, Option<u16>, Option<u16>, Option<u16>, &'static str);
type Column = fn(&Row) -> Option<u16>;

const EVDEV: Column = |row| row.1;
const WINDOWS: Column = |row| row.2;
const MAC: Column = |row| row.3;

// ponytail: linear scans over ~130 rows; a lookup table if profiling ever
// shows them.
fn to_native(usage: u16, column: Column) -> Option<u16> {
    KEYS.iter().find(|row| row.0 == usage).and_then(column)
}

fn to_hid(code: u16, column: Column) -> Option<u16> {
    KEYS.iter()
        .find(|row| column(row) == Some(code))
        .map(|row| row.0)
}

pub fn hid_to_windows(usage: u16) -> Option<u16> {
    to_native(usage, WINDOWS)
}

pub fn windows_to_hid(scan: u16) -> Option<u16> {
    to_hid(scan, WINDOWS)
}

pub fn hid_to_mac(usage: u16) -> Option<u16> {
    to_native(usage, MAC)
}

pub fn mac_to_hid(code: u16) -> Option<u16> {
    to_hid(code, MAC)
}

pub fn hid_to_evdev(usage: u16) -> Option<u16> {
    to_native(usage, EVDEV)
}

pub fn evdev_to_hid(code: u16) -> Option<u16> {
    to_hid(code, EVDEV)
}

#[cfg(test)]
mod tests {
    use super::*;

    type Case = (
        &'static str,
        Column,
        fn(u16) -> Option<u16>,
        fn(u16) -> Option<u16>,
    );

    const COLUMNS: [Case; 3] = [
        ("evdev", EVDEV, hid_to_evdev, evdev_to_hid),
        ("windows", WINDOWS, hid_to_windows, windows_to_hid),
        ("mac", MAC, hid_to_mac, mac_to_hid),
    ];

    #[test]
    fn every_entry_round_trips() {
        for (name, column, to, from) in COLUMNS {
            for row in KEYS {
                if let Some(code) = column(row) {
                    assert_eq!(to(row.0), Some(code), "{name} {:#x}", row.0);
                    assert_eq!(from(code), Some(row.0), "{name} {code:#x}");
                }
            }
        }
    }

    #[test]
    fn no_duplicate_mappings() {
        let mut usages: Vec<u16> = KEYS.iter().map(|r| r.0).collect();
        usages.sort_unstable();
        usages.dedup();
        assert_eq!(usages.len(), KEYS.len(), "duplicate usage");
        for (name, column, _, _) in COLUMNS {
            let mut codes: Vec<u16> = KEYS.iter().filter_map(column).collect();
            let n = codes.len();
            codes.sort_unstable();
            codes.dedup();
            assert_eq!(codes.len(), n, "duplicate {name} code");
        }
    }

    #[test]
    fn covers_the_required_keys() {
        let required = (0x04..=0x65) // letters to Application/Menu
            .filter(|u| *u != 0x32) // Non-US #: OSes report it as Backslash
            .chain(0x67..=0x73) // keypad =, F13 to F24
            .chain([0x85, 0x87, 0x88, 0x89, 0x8a, 0x8b, 0x90, 0x91]) // JIS, Lang1/2
            .chain(0xe0..=0xe7); // modifiers
        for usage in required {
            assert!(is_known(usage), "{usage:#x} missing");
        }
        assert!(!is_known(0x66), "Power is out of scope");
        assert!(!is_known(0x7f), "media keys are out of scope");
    }

    /// Spot checks against rows of Chromium's dom_code_data.inc (commit
    /// 863ae6f, see table.rs), which cites the USB HID usage tables, Linux
    /// input.h, macOS HIToolbox Events.h and Microsoft's scan code
    /// translation table.
    #[test]
    fn known_values_match_the_source() {
        // KeyA: evdev KEY_A 0x1e, Windows 0x1e, kVK_ANSI_A 0x00.
        assert_eq!(hid_to_evdev(0x04), Some(0x1e));
        assert_eq!(hid_to_windows(0x04), Some(0x1e));
        assert_eq!(hid_to_mac(0x04), Some(0x00));
        // IntlBackslash (ISO key): evdev KEY_102ND 0x56, Windows 0x56, kVK_ISO_Section 0x0a.
        assert_eq!(hid_to_evdev(0x64), Some(0x56));
        assert_eq!(hid_to_windows(0x64), Some(0x56));
        assert_eq!(hid_to_mac(0x64), Some(0x0a));
        // AltRight (AltGr): evdev KEY_RIGHTALT 0x64, Windows E0 38, kVK_RightOption 0x3d.
        assert_eq!(hid_to_evdev(RIGHT_ALT), Some(0x64));
        assert_eq!(hid_to_windows(RIGHT_ALT), Some(0xe038));
        assert_eq!(hid_to_mac(RIGHT_ALT), Some(0x3d));
        // Pause is 0x45, NumLock is E0 45 in Windows' low-level hook codes.
        assert_eq!(hid_to_windows(0x48), Some(0x0045));
        assert_eq!(hid_to_windows(0x53), Some(0xe045));
        // PrintScreen E0 37; macOS has no PrintScreen key.
        assert_eq!(hid_to_windows(0x46), Some(0xe037));
        assert_eq!(hid_to_mac(0x46), None);
        // F24 shares Windows 0x76 with Lang5, which the table leaves out.
        assert_eq!(windows_to_hid(0x76), Some(0x73));
        // IntlRo (International1): evdev KEY_RO 0x59, Windows 0x73, kVK_JIS_Underscore 0x5e.
        assert_eq!(hid_to_evdev(0x87), Some(0x59));
        assert_eq!(hid_to_windows(0x87), Some(0x73));
        assert_eq!(hid_to_mac(0x87), Some(0x5e));
        // Lang1 (Hangul / Kana): evdev KEY_HANGEUL 0x7a, Windows 0x72, kVK_JIS_Kana 0x68.
        assert_eq!(hid_to_evdev(0x90), Some(0x7a));
        assert_eq!(hid_to_windows(0x90), Some(0x72));
        assert_eq!(hid_to_mac(0x90), Some(0x68));
        // ContextMenu (Application): evdev KEY_COMPOSE 0x7f, Windows E0 5D, kVK 0x6e.
        assert_eq!(hid_to_evdev(0x65), Some(0x7f));
        assert_eq!(hid_to_windows(0x65), Some(0xe05d));
        assert_eq!(hid_to_mac(0x65), Some(0x6e));
        assert_eq!(hid_to_windows(F12), Some(0x58));
    }
}
