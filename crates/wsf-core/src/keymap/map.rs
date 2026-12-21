//! The key map a controlling device applies to the keys it sends to one peer:
//! one key to one key, and F1 to F12 as the Mac's functions with
//! `fkeys mac`. It maps captured keys, so the emergency hotkey and the capture
//! filter keep working on the physical keys. Stored by name in layout.json.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::table::KEYS;
use super::*;
use crate::{Error, Result};

/// What F1 to F12 send when the map has no entry for them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FKeys {
    /// F1 to F12.
    #[default]
    Plain,
    /// The Mac's top-row functions, see [`MAC_FKEYS`].
    Mac,
}

impl std::str::FromStr for FKeys {
    type Err = Error;

    fn from_str(s: &str) -> Result<FKeys> {
        match s {
            "plain" => Ok(FKeys::Plain),
            "mac" => Ok(FKeys::Mac),
            _ => Err(Error::Config(format!(
                "unknown fkeys {s:?}; use plain or mac"
            ))),
        }
    }
}

impl std::fmt::Display for FKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            FKeys::Plain => "plain",
            FKeys::Mac => "mac",
        })
    }
}

/// F1 to F12 with `fkeys mac`, as on a MacBook keyboard's top row.
const MAC_FKEYS: [(u16, u16); 12] = [
    (0x3a, BRIGHTNESS_DOWN),
    (0x3b, BRIGHTNESS_UP),
    (0x3c, MISSION_CONTROL),
    (0x3d, SPOTLIGHT),
    (0x3e, DICTATION),
    (0x3f, DO_NOT_DISTURB),
    (0x40, PREVIOUS_TRACK),
    (0x41, PLAY_PAUSE),
    (0x42, NEXT_TRACK),
    (0x43, MUTE),
    (0x44, VOLUME_DOWN),
    (0x45, VOLUME_UP),
];

/// Ready-made maps: name and description.
pub const PRESETS: [(&str, &str); 5] = [
    (
        "swap-ctrl-command",
        "Ctrl and Windows/Command swap places, on both sides",
    ),
    (
        "ctrl-is-command",
        "Left Ctrl sends Windows/Command, Left Windows/Command sends Alt/Option, Left Alt sends Ctrl; the right side is unchanged",
    ),
    (
        "mac-positions",
        "Alt/Option and Windows/Command swap places, on both sides",
    ),
    (
        "mac-functions",
        "F1 to F12 send the Mac's top-row functions (fkeys mac)",
    ),
    (
        "media-keys",
        "Play/Pause, Next, Previous, Stop, Mute and the volume keys act on the controlled device instead of this one",
    ),
];

/// A preset's key entries, its `fkeys` and whether it forwards media keys.
type Preset = (&'static [(u16, u16)], FKeys, bool);

fn preset(name: &str) -> Option<Preset> {
    if name == "media-keys" {
        return Some((&[], FKeys::Plain, true));
    }
    let (keys, fkeys): (&'static [(u16, u16)], FKeys) = match name {
        "swap-ctrl-command" => (
            &[
                (LEFT_CTRL, LEFT_META),
                (LEFT_META, LEFT_CTRL),
                (RIGHT_CTRL, RIGHT_META),
                (RIGHT_META, RIGHT_CTRL),
            ],
            FKeys::Plain,
        ),
        "ctrl-is-command" => (
            &[
                (LEFT_CTRL, LEFT_META),
                (LEFT_META, LEFT_ALT),
                (LEFT_ALT, LEFT_CTRL),
            ],
            FKeys::Plain,
        ),
        "mac-positions" => (
            &[
                (LEFT_ALT, LEFT_META),
                (LEFT_META, LEFT_ALT),
                (RIGHT_ALT, RIGHT_META),
                (RIGHT_META, RIGHT_ALT),
            ],
            FKeys::Plain,
        ),
        "mac-functions" => (&[], FKeys::Mac),
        _ => return None,
    };
    Some((keys, fkeys, false))
}

/// Which key goes out for which captured key. Keys without an entry go out
/// as they are, F1 to F12 as `fkeys` says.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Stored", into = "Stored")]
pub struct KeyMap {
    keys: BTreeMap<u16, u16>,
    pub fkeys: FKeys,
    /// Media keys ([`is_media`]) go to the peer. Without it the capture
    /// leaves them to this device, also while it controls the peer.
    pub media: bool,
}

impl KeyMap {
    /// The presets `names` merged in order: later entries replace earlier
    /// ones, `fkeys` is `mac` and `media` on if any preset sets them.
    pub fn presets(names: &[&str]) -> Result<KeyMap> {
        let mut map = KeyMap::default();
        for name in names {
            let Some((keys, fkeys, media)) = preset(name) else {
                let known: Vec<&str> = PRESETS.iter().map(|p| p.0).collect();
                return Err(Error::Config(format!(
                    "unknown preset {name:?}; use {}",
                    known.join(", ")
                )));
            };
            for &(from, to) in keys {
                map.set(from, to)?;
            }
            if fkeys == FKeys::Mac {
                map.fkeys = FKeys::Mac;
            }
            map.media |= media;
        }
        Ok(map)
    }

    /// Sends `to` for the key `from`. Setting a key to itself removes its
    /// entry. A function cannot be the key pressed.
    pub fn set(&mut self, from: u16, to: u16) -> Result<()> {
        if is_function(from) {
            let name = key_name(from, None);
            return Err(Error::Config(format!(
                "{name} is a function; it can only be what a key sends"
            )));
        }
        for usage in [from, to] {
            if !is_known(usage) {
                return Err(Error::Config(format!("unknown key {usage:#06x}")));
            }
        }
        if from == to {
            self.keys.remove(&from);
        } else {
            self.keys.insert(from, to);
        }
        Ok(())
    }

    pub fn unset(&mut self, from: u16) {
        self.keys.remove(&from);
    }

    /// The entries, by the key pressed.
    pub fn entries(&self) -> impl Iterator<Item = (u16, u16)> + '_ {
        self.keys.iter().map(|(k, v)| (*k, *v))
    }

    /// The presets whose every entry this map has, and `fkeys mac` and
    /// `media` if the preset sets them.
    pub fn contained_presets(&self) -> Vec<&'static str> {
        let contains = |name| {
            let Some((keys, fkeys, media)) = preset(name) else {
                return false;
            };
            let mac = fkeys == FKeys::Plain || self.fkeys == FKeys::Mac;
            mac && (!media || self.media)
                && keys
                    .iter()
                    .all(|(from, to)| self.keys.get(from) == Some(to))
        };
        PRESETS
            .iter()
            .map(|p| p.0)
            .filter(|n| contains(n))
            .collect()
    }

    /// Whether the map changes nothing.
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty() && self.fkeys == FKeys::Plain && !self.media
    }

    /// The usage to send for the captured key `usage`.
    pub fn apply(&self, usage: u16) -> u16 {
        let fkey = || {
            let found = MAC_FKEYS.iter().find(|f| f.0 == usage);
            found.filter(|_| self.fkeys == FKeys::Mac).map(|f| f.1)
        };
        self.keys
            .get(&usage)
            .copied()
            .or_else(fkey)
            .unwrap_or(usage)
    }
}

/// A key map as layout.json stores it, by name.
#[derive(Serialize, Deserialize)]
struct Stored {
    #[serde(default)]
    fkeys: String,
    #[serde(default)]
    map: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    media: bool,
}

/// Names the program does not know (a newer version, a typing error) are
/// skipped with a warning instead of failing the load.
impl From<Stored> for KeyMap {
    fn from(stored: Stored) -> KeyMap {
        let mut map = KeyMap {
            media: stored.media,
            ..KeyMap::default()
        };
        if !stored.fkeys.is_empty() {
            match stored.fkeys.parse() {
                Ok(fkeys) => map.fkeys = fkeys,
                Err(e) => tracing::warn!("layout.json: {e}; using plain"),
            }
        }
        for (from, to) in &stored.map {
            let set = parse_key(from).and_then(|f| map.set(f, parse_key(to)?));
            if let Err(e) = set {
                tracing::warn!("layout.json: skipping key map entry {from:?}: {to:?}: {e}");
            }
        }
        map
    }
}

impl From<KeyMap> for Stored {
    fn from(map: KeyMap) -> Stored {
        let name = |usage| code_name(usage).map(String::from);
        Stored {
            fkeys: map.fkeys.to_string(),
            media: map.media,
            map: map
                .entries()
                .filter_map(|(from, to)| Some((name(from)?, name(to)?)))
                .collect(),
        }
    }
}

/// The key map of one control episode: a snapshot of the peer's map, so an
/// edit applies from the next episode, plus the keys down with what they sent.
pub(crate) struct Mapping {
    map: KeyMap,
    down: BTreeMap<u16, u16>,
}

impl Mapping {
    pub(crate) fn new(map: KeyMap) -> Mapping {
        Mapping {
            map,
            down: BTreeMap::new(),
        }
    }

    /// The usage to send for a captured key event, or `None` to drop it.
    /// Presses always go out (repeats included). A release goes out only
    /// for a key pressed in this episode, and only once no other key held
    /// sends the same usage.
    pub(crate) fn key(&mut self, usage: u16, down: bool) -> Option<u16> {
        if down {
            let to = self.map.apply(usage);
            self.down.insert(usage, to);
            return Some(to);
        }
        let to = self.down.remove(&usage)?;
        (!self.down.values().any(|v| *v == to)).then_some(to)
    }
}

/// The name of a key or function in layout.json: the W3C code name (`KeyA`,
/// `ControlLeft`) or the function's first name.
fn code_name(usage: u16) -> Option<&'static str> {
    let key = KEYS.iter().find(|row| row.0 == usage).map(|row| row.4);
    key.or_else(|| FUNCTIONS.iter().find(|f| f.0 == usage).map(|f| f.1[0]))
}

/// A name for people: modifiers as `os` (`std::env::consts::OS`) calls them
/// ("Left Command" on macOS), functions by their label ("Mission Control"),
/// other keys, and modifiers of an unknown OS, by their W3C code name.
pub fn key_name(usage: u16, os: Option<&str>) -> String {
    if let Some(f) = FUNCTIONS.iter().find(|f| f.0 == usage) {
        return f.2.to_string();
    }
    if (LEFT_CTRL..=RIGHT_META).contains(&usage) {
        let side = if usage >= RIGHT_CTRL { "Right" } else { "Left" };
        let word = match ((usage - LEFT_CTRL) % 4, os) {
            (0, Some("macos")) => Some("Control"),
            (0, Some("windows" | "linux")) => Some("Ctrl"),
            (1, Some("macos" | "windows" | "linux")) => Some("Shift"),
            (2, Some("macos")) => Some("Option"),
            (2, Some("windows" | "linux")) => Some("Alt"),
            (3, Some("macos")) => Some("Command"),
            (3, Some("windows")) => Some("Windows"),
            (3, Some("linux")) => Some("Super"),
            _ => None,
        };
        if let Some(word) = word {
            return format!("{side} {word}");
        }
    }
    code_name(usage).map_or_else(|| format!("{usage:#06x}"), String::from)
}

/// A modifier alias: a side (`left`, `right`, `l`, `r`) before or after
/// ctrl, shift, alt or win and their other names.
fn modifier(name: &str) -> Option<u16> {
    [("left", 0), ("right", 4), ("l", 0), ("r", 4)]
        .into_iter()
        .find_map(|(side, offset)| {
            let base = name
                .strip_prefix(side)
                .or_else(|| name.strip_suffix(side))?;
            let left = match base {
                "ctrl" | "control" => LEFT_CTRL,
                "shift" => LEFT_SHIFT,
                "alt" | "option" | "opt" => LEFT_ALT,
                "win" | "windows" | "cmd" | "command" | "super" | "meta" | "gui" => LEFT_META,
                _ => return None,
            };
            Some(left + offset)
        })
}

/// Parses a key or function name, ignoring case, `-`, `_` and spaces: W3C
/// code names (`ControlLeft`, `KeyA`, `F4`, `ArrowUp`), single letters and
/// digits, modifier aliases (`left-ctrl`, `cmd-right`, `ropt`) and function
/// names (`mission-control`).
pub fn parse_key(name: &str) -> Result<u16> {
    let flat: String = name
        .chars()
        .filter(|c| !matches!(c, '-' | '_' | ' '))
        .collect::<String>()
        .to_ascii_lowercase();
    let flat = match flat.as_bytes() {
        [c] if c.is_ascii_alphabetic() => format!("key{flat}"),
        [c] if c.is_ascii_digit() => format!("digit{flat}"),
        _ => flat,
    };
    let key = KEYS.iter().find(|row| row.4.eq_ignore_ascii_case(&flat));
    let function = || {
        let same = |n: &&str| n.replace('-', "") == flat;
        FUNCTIONS.iter().find(|f| f.1.iter().any(same)).map(|f| f.0)
    };
    key.map(|row| row.0)
        .or_else(function)
        .or_else(|| modifier(&flat))
        .ok_or_else(|| {
            Error::Config(format!(
                "unknown key {name:?}; try names such as KeyA, 1, F4, ArrowUp, PrintScreen, left-ctrl, right-cmd or mission-control"
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY_A: u16 = 0x04;
    const CAPS_LOCK: u16 = 0x39;
    const F3: u16 = 0x3c;
    const F5: u16 = 0x3e;
    const F6: u16 = 0x3f;

    #[test]
    fn names_parse() {
        for (name, usage) in [
            ("ControlLeft", LEFT_CTRL),
            ("controlleft", LEFT_CTRL),
            ("KeyA", KEY_A),
            ("a", KEY_A),
            ("Z", 0x1d),
            ("1", 0x1e),
            ("Digit0", 0x27),
            ("F4", 0x3d),
            ("print_screen", 0x46),
            ("Arrow Up", 0x52),
            ("left-ctrl", LEFT_CTRL),
            ("ctrl-left", LEFT_CTRL),
            ("LCtrl", LEFT_CTRL),
            ("right control", RIGHT_CTRL),
            ("ctrl_r", RIGHT_CTRL),
            ("left-shift", LEFT_SHIFT),
            ("left-option", LEFT_ALT),
            ("opt-r", RIGHT_ALT),
            ("lalt", LEFT_ALT),
            ("left-win", LEFT_META),
            ("cmd-left", LEFT_META),
            ("right-command", RIGHT_META),
            ("super_l", LEFT_META),
            ("rgui", RIGHT_META),
            ("meta-right", RIGHT_META),
            ("mission-control", MISSION_CONTROL),
            ("Mission Control", MISSION_CONTROL),
            ("media-previous", PREVIOUS_TRACK),
            ("previous", PREVIOUS_TRACK),
            ("next", NEXT_TRACK),
            ("play-pause", PLAY_PAUSE),
            ("volume_up", VOLUME_UP),
            ("brightness-down", BRIGHTNESS_DOWN),
            ("spotlight", SPOTLIGHT),
            ("dictation", DICTATION),
            ("Do Not Disturb", DO_NOT_DISTURB),
            ("dnd", DO_NOT_DISTURB),
            ("stop", STOP),
            ("Media Stop", STOP),
        ] {
            assert_eq!(parse_key(name).ok(), Some(usage), "{name}");
        }
        for name in [
            "",
            "ctrl",
            "shift",
            "middle-ctrl",
            "KeyAA",
            "F25",
            "mediaplay",
        ] {
            assert!(parse_key(name).is_err(), "{name}");
        }
        let mut map = KeyMap::default();
        assert!(
            map.set(MISSION_CONTROL, KEY_A).is_err(),
            "function as the source"
        );
        assert!(map.set(KEY_A, MISSION_CONTROL).is_ok());
    }

    #[test]
    fn names_for_people_follow_the_os() {
        let name = |usage, os| key_name(usage, os);
        assert_eq!(name(LEFT_CTRL, Some("windows")), "Left Ctrl");
        assert_eq!(name(RIGHT_CTRL, Some("macos")), "Right Control");
        assert_eq!(name(LEFT_META, Some("windows")), "Left Windows");
        assert_eq!(name(LEFT_META, Some("macos")), "Left Command");
        assert_eq!(name(RIGHT_META, Some("linux")), "Right Super");
        assert_eq!(name(LEFT_ALT, Some("macos")), "Left Option");
        assert_eq!(name(RIGHT_ALT, Some("linux")), "Right Alt");
        assert_eq!(name(LEFT_SHIFT, Some("macos")), "Left Shift");
        assert_eq!(name(LEFT_META, None), "MetaLeft");
        assert_eq!(name(KEY_A, Some("macos")), "KeyA");
        assert_eq!(name(MISSION_CONTROL, None), "Mission Control");
        assert_eq!(name(DICTATION, None), "Dictation");
        assert_eq!(name(DO_NOT_DISTURB, None), "Do Not Disturb");
        // Every key and function has a name that parses back to it.
        let usages = KEYS
            .iter()
            .map(|r| r.0)
            .chain(FUNCTIONS.iter().map(|f| f.0));
        for usage in usages {
            let stored = code_name(usage).unwrap();
            assert_eq!(parse_key(stored).ok(), Some(usage), "{stored}");
            for os in ["windows", "macos", "linux"] {
                let shown = key_name(usage, Some(os));
                assert_eq!(parse_key(&shown).ok(), Some(usage), "{shown}");
            }
        }
    }

    #[test]
    fn presets_merge_in_order() {
        let ctrl_is_command = KeyMap::presets(&["ctrl-is-command"]).unwrap();
        assert_eq!(ctrl_is_command.apply(LEFT_CTRL), LEFT_META);
        assert_eq!(ctrl_is_command.apply(LEFT_META), LEFT_ALT);
        assert_eq!(ctrl_is_command.apply(LEFT_ALT), LEFT_CTRL);
        assert_eq!(ctrl_is_command.apply(RIGHT_CTRL), RIGHT_CTRL);
        // The later preset wins for Left Alt and Left Meta; Left Ctrl keeps
        // the earlier entry; mac-functions turns fkeys on.
        let merged =
            KeyMap::presets(&["ctrl-is-command", "mac-positions", "mac-functions"]).unwrap();
        assert_eq!(merged.apply(LEFT_CTRL), LEFT_META);
        assert_eq!(merged.apply(LEFT_ALT), LEFT_META);
        assert_eq!(merged.apply(LEFT_META), LEFT_ALT);
        assert_eq!(merged.apply(RIGHT_ALT), RIGHT_META);
        assert_eq!(merged.fkeys, FKeys::Mac);
        // ctrl-is-command lost its Left Alt entry to mac-positions.
        assert_eq!(ctrl_is_command.contained_presets(), ["ctrl-is-command"]);
        assert_eq!(
            merged.contained_presets(),
            ["mac-positions", "mac-functions"]
        );
        assert!(KeyMap::default().contained_presets().is_empty());
        // media-keys forwards the media keys and maps nothing.
        let media = KeyMap::presets(&["ctrl-is-command", "media-keys"]).unwrap();
        assert!(media.media && !ctrl_is_command.media);
        assert_eq!(media.apply(LEFT_CTRL), LEFT_META);
        assert_eq!(media.apply(PLAY_PAUSE), PLAY_PAUSE);
        assert_eq!(media.contained_presets(), ["ctrl-is-command", "media-keys"]);
        assert!(KeyMap::presets(&["no-such-preset"]).is_err());
        for (name, _) in PRESETS {
            assert!(!KeyMap::presets(&[name]).unwrap().is_empty(), "{name}");
        }
    }

    #[test]
    fn mac_fkeys_apply_unless_a_key_has_an_entry() {
        let mut map = KeyMap {
            fkeys: FKeys::Mac,
            ..KeyMap::default()
        };
        assert_eq!(map.apply(0x3a), BRIGHTNESS_DOWN);
        assert_eq!(map.apply(F3), MISSION_CONTROL);
        assert_eq!(map.apply(0x45), VOLUME_UP);
        assert_eq!(map.apply(F5), DICTATION);
        assert_eq!(map.apply(F6), DO_NOT_DISTURB);
        assert_eq!(map.apply(KEY_A), KEY_A);
        map.set(F3, 0x46).unwrap();
        assert_eq!(map.apply(F3), 0x46, "an explicit entry wins");
        map.set(F5, KEY_A).unwrap();
        assert_eq!(map.apply(F5), KEY_A, "an explicit entry wins");
        map.unset(F5);
        map.fkeys = FKeys::Plain;
        assert_eq!(map.apply(0x3a), 0x3a);
        map.set(F3, F3).unwrap();
        assert!(map.is_empty(), "a key set to itself has no entry");
    }

    #[test]
    fn a_shared_target_is_released_after_both_keys() {
        // Caps Lock sends Left Ctrl, Left Ctrl itself is unmapped.
        let mut map = KeyMap::default();
        map.set(CAPS_LOCK, LEFT_CTRL).unwrap();
        let mut keys = Mapping::new(map);
        assert_eq!(keys.key(CAPS_LOCK, true), Some(LEFT_CTRL));
        assert_eq!(keys.key(LEFT_CTRL, true), Some(LEFT_CTRL));
        assert_eq!(keys.key(CAPS_LOCK, true), Some(LEFT_CTRL), "repeat");
        assert_eq!(keys.key(CAPS_LOCK, false), None, "Left Ctrl still held");
        assert_eq!(keys.key(LEFT_CTRL, false), Some(LEFT_CTRL));
        assert_eq!(keys.key(LEFT_CTRL, false), None, "not down");
        assert_eq!(keys.key(KEY_A, false), None, "pressed before the episode");
    }

    #[test]
    fn layout_json_stores_names_and_skips_unknown_ones() {
        let mut map = KeyMap::presets(&["ctrl-is-command"]).unwrap();
        map.set(F3, MISSION_CONTROL).unwrap();
        map.set(F5, DO_NOT_DISTURB).unwrap();
        map.set(F6, DICTATION).unwrap();
        let plain = serde_json::to_value(&map).unwrap();
        assert!(
            plain.get("media").is_none(),
            "files without it stay as they were"
        );
        map.fkeys = FKeys::Mac;
        map.media = true;
        let json = serde_json::to_value(&map).unwrap();
        assert_eq!(json["fkeys"], "mac");
        assert_eq!(json["media"], true);
        assert_eq!(json["map"]["ControlLeft"], "MetaLeft");
        assert_eq!(json["map"]["F3"], "mission-control");
        assert_eq!(json["map"]["F5"], "do-not-disturb");
        assert_eq!(json["map"]["F6"], "dictation");
        let back: KeyMap = serde_json::from_value(json).unwrap();
        assert_eq!(back, map);

        let edited = r#"{"fkeys": "fancy", "map": {"left-ctrl": "left-cmd",
            "KeyQ": "NoSuchKey", "spotlight": "KeyA", "Hyper": "KeyB"}}"#;
        let loaded: KeyMap = serde_json::from_str(edited).unwrap();
        assert_eq!(loaded.fkeys, FKeys::Plain);
        assert_eq!(
            loaded.entries().collect::<Vec<_>>(),
            [(LEFT_CTRL, LEFT_META)]
        );
        let empty: KeyMap = serde_json::from_str("{}").unwrap();
        assert!(empty.is_empty());
    }
}
