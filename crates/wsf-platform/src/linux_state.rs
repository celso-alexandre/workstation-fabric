//! Pure helpers of the Linux adapter, without OS calls. Compiled and tested
//! on every OS, so this logic runs in the Windows and macOS test runs too.

use std::collections::BTreeSet;
use std::path::Path;

use wsf_core::keymap;
use wsf_core::protocol::{Button, ScreenInfo};
use wsf_core::video::{CodecCaps, DisplayMode, StreamConfig};
use wsf_core::{Result, write_atomic};

/// File in the node home holding the RemoteDesktop portal restore token.
pub const TOKEN_FILE: &str = "portal-restore-token";

/// Longest token accepted from the file; real ones are UUID-sized.
const MAX_TOKEN: usize = 1024;

/// Wheel clicks sent for one scroll event at most, so a huge delta cannot
/// flood the X server.
pub const MAX_WHEEL_CLICKS: u32 = 64;

/// The kind of graphical session wsf runs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionKind {
    Wayland,
    X11,
}

/// The session from `XDG_SESSION_TYPE`, `WAYLAND_DISPLAY` and `DISPLAY`
/// (empty counts as unset). `XDG_SESSION_TYPE` wins; without it a Wayland
/// display wins over an X display, which on a Wayland desktop is Xwayland.
pub fn session_kind(
    xdg_session_type: Option<&str>,
    wayland_display: Option<&str>,
    display: Option<&str>,
) -> Option<SessionKind> {
    let set = |v: Option<&str>| v.is_some_and(|v| !v.is_empty());
    match xdg_session_type {
        Some("wayland") => Some(SessionKind::Wayland),
        Some("x11") => Some(SessionKind::X11),
        _ if set(wayland_display) => Some(SessionKind::Wayland),
        _ if set(display) => Some(SessionKind::X11),
        _ => None,
    }
}

/// evdev `KEY_*` code of a HID usage: the key table, and the media keys
/// (D69; `KEY_PLAYPAUSE` and the others of linux/input-event-codes.h).
/// The other Mac functions have none.
pub fn evdev_key(usage: u16) -> Option<u16> {
    let media = match usage {
        keymap::MUTE => 113,
        keymap::VOLUME_DOWN => 114,
        keymap::VOLUME_UP => 115,
        keymap::NEXT_TRACK => 163,
        keymap::PLAY_PAUSE => 164,
        keymap::PREVIOUS_TRACK => 165,
        keymap::STOP => 166,
        _ => return keymap::hid_to_evdev(usage),
    };
    Some(media)
}

/// X keycode (evdev code + 8) of a HID usage.
pub fn x_keycode(usage: u16) -> Option<u8> {
    evdev_key(usage).and_then(|code| u8::try_from(code.checked_add(8)?).ok())
}

/// X core pointer button.
pub fn x_button(button: Button) -> u8 {
    match button {
        Button::Left => 1,
        Button::Middle => 2,
        Button::Right => 3,
        Button::Back => 8,
        Button::Forward => 9,
    }
}

/// evdev `BTN_*` code (linux/input-event-codes.h), as EI takes it.
pub fn evdev_button(button: Button) -> u32 {
    match button {
        Button::Left => 0x110,
        Button::Right => 0x111,
        Button::Middle => 0x112,
        Button::Back => 0x113,
        Button::Forward => 0x114,
    }
}

/// HID usage of an evdev `KEY_*` code: [`evdev_key`] the other way.
pub fn usage_of(code: u32) -> Option<u16> {
    let code = u16::try_from(code).ok()?;
    Some(match code {
        113 => keymap::MUTE,
        114 => keymap::VOLUME_DOWN,
        115 => keymap::VOLUME_UP,
        163 => keymap::NEXT_TRACK,
        164 => keymap::PLAY_PAUSE,
        165 => keymap::PREVIOUS_TRACK,
        166 => keymap::STOP,
        _ => return keymap::evdev_to_hid(code),
    })
}

/// The button of an evdev `BTN_*` code. Mice send either pair for the two
/// buttons at the side.
pub fn button_of(code: u32) -> Option<Button> {
    Some(match code {
        0x110 => Button::Left,
        0x111 => Button::Right,
        0x112 => Button::Middle,
        0x113 | 0x116 => Button::Back,
        0x114 | 0x115 => Button::Forward,
        _ => return None,
    })
}

/// The button of an X button number, the wheel's not among them.
pub fn button_of_x(number: u32) -> Option<Button> {
    Some(match number {
        1 => Button::Left,
        2 => Button::Middle,
        3 => Button::Right,
        8 => Button::Back,
        9 => Button::Forward,
        _ => return None,
    })
}

/// X's wheel buttons, each with what one notch of it scrolls in 1/120
/// notches, positive right and up.
pub const X_WHEEL: [(u32, i32, i32); 4] = [(4, 0, 120), (5, 0, -120), (6, -120, 0), (7, 120, 0)];

/// Pixels a touchpad scrolled (positive right and down) as 1/120 notches,
/// positive right and up. `left` keeps what is less than one.
pub fn wheel_from_pixels(left: &mut (f64, f64), dx: f64, dy: f64) -> (i32, i32) {
    // Compositors count a notch of a wheel as 15 pixels.
    const PER_PIXEL: f64 = 120.0 / 15.0;
    if !dx.is_finite() || !dy.is_finite() {
        return (0, 0);
    }
    let whole = |left: &mut f64, by: f64| {
        *left += by * PER_PIXEL;
        let whole = left.trunc();
        *left -= whole;
        whole as i32
    };
    (whole(&mut left.0, dx), whole(&mut left.1, -dy))
}

/// X wheel buttons and click counts for whole scroll lines, positive right
/// and up: 4 up, 5 down, 6 left, 7 right. Counts are capped at
/// [`MAX_WHEEL_CLICKS`].
pub fn wheel_clicks(x: i32, y: i32) -> [(u8, u32); 2] {
    let clicks = |v: i32| v.unsigned_abs().min(MAX_WHEEL_CLICKS);
    let vertical = if y >= 0 { 4 } else { 5 };
    let horizontal = if x >= 0 { 7 } else { 6 };
    [(vertical, clicks(y)), (horizontal, clicks(x))]
}

/// A coordinate for X11's 16-bit protocol fields.
pub fn to_i16(v: i32) -> i16 {
    v.clamp(i16::MIN.into(), i16::MAX.into()) as i16
}

/// The keymap a virtual keyboard gets when the seat has no keyboard to take
/// one from: evdev key codes and a US layout, which the compositor compiles.
pub const FALLBACK_KEYMAP: &str = "xkb_keymap { xkb_keycodes { include \"evdev+aliases(qwerty)\" }; xkb_types { include \"complete\" }; xkb_compat { include \"complete\" }; xkb_symbols { include \"pc+us+inet(evdev)\" }; };";

/// Whether an XKB keymap (as text) makes the right Alt key
/// `ISO_Level3_Shift` (AltGr), which XKB puts on Mod5, instead of an Alt.
pub fn ralt_is_level3(keymap: &str) -> bool {
    keymap.match_indices("<RALT>").any(|(at, _)| {
        let is_key = keymap[..at].trim_end().ends_with("key");
        let block = &keymap[at..];
        let block = &block[..block.find('}').unwrap_or(block.len())];
        is_key && block.contains("ISO_Level3_Shift")
    })
}

// Real modifier masks of XKB keymaps (`Shift`, `Lock`, `Control`, `Mod1`
// to `Mod5`), in which a virtual keyboard reports its modifiers.
pub const MOD_SHIFT: u32 = 0x01;
pub const MOD_LOCK: u32 = 0x02;
pub const MOD_CONTROL: u32 = 0x04;
pub const MOD_ALT: u32 = 0x08;
pub const MOD_NUM_LOCK: u32 = 0x10;
pub const MOD_SUPER: u32 = 0x40;
pub const MOD_LEVEL3: u32 = 0x80;

const KEY_LEFTCTRL: u32 = 29;
const KEY_LEFTSHIFT: u32 = 42;
const KEY_RIGHTSHIFT: u32 = 54;
const KEY_LEFTALT: u32 = 56;
const KEY_CAPSLOCK: u32 = 58;
const KEY_NUMLOCK: u32 = 69;
const KEY_RIGHTCTRL: u32 = 97;
const KEY_RIGHTALT: u32 = 100;
const KEY_LEFTMETA: u32 = 125;
const KEY_RIGHTMETA: u32 = 126;

/// The keys a wlroots virtual keyboard holds and the modifier state it must
/// send itself: wlroots and Hyprland never derive it from its keys (D67).
#[derive(Debug, Default)]
pub struct VirtualKeys {
    held: BTreeSet<u32>,
    locked: u32,
    ralt_level3: bool,
}

impl VirtualKeys {
    /// `ralt_level3`: the keymap makes the right Alt AltGr
    /// ([`ralt_is_level3`]). `seat_locked`: the locked modifiers the seat
    /// keyboard reported, of which Caps Lock and Num Lock are kept; 0 when
    /// it reported none, and both start off.
    pub fn new(ralt_level3: bool, seat_locked: u32) -> VirtualKeys {
        VirtualKeys {
            ralt_level3,
            locked: seat_locked & (MOD_LOCK | MOD_NUM_LOCK),
            ..VirtualKeys::default()
        }
    }

    fn mask(&self, code: u32) -> u32 {
        match code {
            KEY_LEFTSHIFT | KEY_RIGHTSHIFT => MOD_SHIFT,
            KEY_LEFTCTRL | KEY_RIGHTCTRL => MOD_CONTROL,
            KEY_RIGHTALT if self.ralt_level3 => MOD_LEVEL3,
            KEY_LEFTALT | KEY_RIGHTALT => MOD_ALT,
            KEY_LEFTMETA | KEY_RIGHTMETA => MOD_SUPER,
            _ => 0,
        }
    }

    /// Records an evdev key event. For a modifier or lock key, the modifiers
    /// to send after it: depressed and locked masks. Caps Lock and Num Lock
    /// toggle their lock on a press, not on a repeat.
    pub fn key(&mut self, code: u32, down: bool) -> Option<(u32, u32)> {
        let repeat = down && !self.held.insert(code);
        if !down {
            self.held.remove(&code);
        }
        let lock = match code {
            KEY_CAPSLOCK => MOD_LOCK,
            KEY_NUMLOCK => MOD_NUM_LOCK,
            _ => 0,
        };
        if down && !repeat {
            self.locked ^= lock;
        }
        (lock != 0 || self.mask(code) != 0).then(|| (self.depressed(), self.locked))
    }

    fn depressed(&self) -> u32 {
        self.held
            .iter()
            .fold(0, |mods, &code| mods | self.mask(code))
    }

    /// Forgets every held key and returns them, to release.
    pub fn release_all(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.held).into_iter().collect()
    }

    pub fn locked(&self) -> u32 {
        self.locked
    }
}

/// The rectangle around `screens` (x, y, width, height), `None` without one.
pub fn bounding_box(screens: &[ScreenInfo]) -> Option<(i32, i32, u32, u32)> {
    let left = screens.iter().map(|s| i64::from(s.x)).min()?;
    let top = screens.iter().map(|s| i64::from(s.y)).min()?;
    let right = screens.iter().map(|s| i64::from(s.right())).max()?;
    let bottom = screens
        .iter()
        .map(|s| i64::from(s.y) + i64::from(s.height))
        .max()?;
    let side = |v: i64| u32::try_from(v).ok().filter(|&v| v > 0);
    Some((
        i32::try_from(left).ok()?,
        i32::try_from(top).ok()?,
        side(right - left)?,
        side(bottom - top)?,
    ))
}

/// `motion_absolute`'s position and extents for a point in a bounding box,
/// clamped into it.
pub fn absolute_in(bbox: (i32, i32, u32, u32), x: i32, y: i32) -> (u32, u32, u32, u32) {
    let (left, top, width, height) = bbox;
    let at = |v: i32, origin: i32, side: u32| {
        let offset = i64::from(v) - i64::from(origin);
        offset.clamp(0, i64::from(side.max(1)) - 1) as u32
    };
    (at(x, left, width), at(y, top, height), width, height)
}

/// Wheel steps for whole scroll lines (positive right and up on the wire),
/// as Wayland axes count them (positive right and down): vertical, then
/// horizontal, each capped at [`MAX_WHEEL_CLICKS`].
pub fn wheel_steps(x: i32, y: i32) -> (i32, i32) {
    let cap = MAX_WHEEL_CLICKS as i32;
    (y.saturating_neg().clamp(-cap, cap), x.clamp(-cap, cap))
}

/// Screens from EI absolute-pointer regions (x, y, width, height in logical
/// pixels, the units of EI absolute motion). Empty and repeated regions are
/// skipped.
pub fn region_screens(regions: impl IntoIterator<Item = (u32, u32, u32, u32)>) -> Vec<ScreenInfo> {
    let coord = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
    let mut screens: Vec<ScreenInfo> = Vec::new();
    for (x, y, width, height) in regions {
        let screen = ScreenInfo {
            x: coord(x),
            y: coord(y),
            width,
            height,
            scale_milli: 1000,
            primary: false,
        };
        if width > 0 && height > 0 && !screens.contains(&screen) {
            screens.push(screen);
        }
    }
    mark_primary(&mut screens);
    screens
}

/// Makes sure one screen is primary when none is: the one at the origin,
/// else the first. EI reports no primary; X11 may have none set.
pub fn mark_primary(screens: &mut [ScreenInfo]) {
    if screens.iter().any(|s| s.primary) {
        return;
    }
    let at_origin = screens.iter().position(|s| s.x == 0 && s.y == 0);
    if let Some(screen) = at_origin.or((!screens.is_empty()).then_some(0)) {
        screens[screen].primary = true;
    }
}

/// The screens of a remote desktop session.
#[derive(Debug, Clone, Default)]
pub struct Regions {
    pub screens: Vec<ScreenInfo>,
    /// What a screen cast calls some of them, and where they are.
    pub mappings: Vec<(String, ScreenInfo)>,
}

/// What a screen cast says about the screen it shows, in logical pixels. None
/// of it is certain to be there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Place {
    pub mapping_id: Option<String>,
    pub position: Option<(i32, i32)>,
    pub size: Option<(i32, i32)>,
}

impl Regions {
    /// The screen at this place.
    pub fn find(&self, place: &Place) -> Option<ScreenInfo> {
        let named = self.mappings.iter().find_map(|(id, screen)| {
            let same = place.mapping_id.as_ref() == Some(id);
            same.then_some(*screen)
        });
        let wanted = |s: &&ScreenInfo| match (named, place.position, place.size) {
            (Some(named), ..) => s.same_place(&named),
            // A fractional scale may be rounded in two ways.
            (None, Some(position), Some(size)) => {
                let near = |a: i64, b: i32| (a - i64::from(b)).abs() <= 1;
                near(s.x.into(), position.0)
                    && near(s.y.into(), position.1)
                    && near(s.width.into(), size.0)
                    && near(s.height.into(), size.1)
            }
            _ => false,
        };
        self.screens.iter().find(wanted).copied()
    }

    /// A screen that is not in `before`.
    pub fn new_since(&self, before: &Regions) -> Option<ScreenInfo> {
        let known = |s: &ScreenInfo| before.screens.iter().any(|b| b.same_place(s));
        self.screens.iter().find(|s| !known(s)).copied()
    }

    /// Stands for a screen that is none of these, `size` in pixels: where the
    /// portal says it is, else to the right of all others, so that a pointer on
    /// it does not move about on them.
    pub fn made_up(&self, place: &Place, size: (u32, u32)) -> ScreenInfo {
        let right = self.screens.iter().map(ScreenInfo::right).max();
        let (x, y) = place.position.unwrap_or((right.unwrap_or(0), 0));
        let side = |side: i32, pixels| match u32::try_from(side) {
            Ok(side) if side > 0 => side,
            _ => pixels,
        };
        let (width, height) = place.size.unwrap_or_default();
        ScreenInfo {
            x,
            y,
            width: side(width, size.0),
            height: side(height, size.1),
            scale_milli: 1000,
            primary: false,
        }
    }
}

/// The mode of a screen of this size in logical pixels, from the size and the
/// highest rate of its pictures.
pub fn cast_mode(screen: &ScreenInfo, size: (u32, u32), refresh_mhz: Option<u32>) -> DisplayMode {
    let scale = u64::from(size.0) * 1000 / u64::from(screen.width.max(1));
    DisplayMode {
        width: size.0,
        height: size.1,
        refresh_mhz: refresh_mhz.unwrap_or(60_000).clamp(1_000, 500_000),
        scale_milli: scale.clamp(1_000, 4_000) as u32,
    }
}

/// The two ways to encode on Linux.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncoderKind {
    Nvenc,
    VaApi,
}

/// The encoder for a stream: NVENC if it can, else VA-API.
pub fn pick_encoder(
    config: &StreamConfig,
    nvenc: &[CodecCaps],
    vaapi: &[CodecCaps],
) -> Option<EncoderKind> {
    let can = |caps: &[CodecCaps]| {
        caps.iter().any(|c| {
            (c.codec, c.chroma) == (config.codec, config.chroma)
                && config.mode.width <= c.max_width
                && config.mode.height <= c.max_height
        })
    };
    match (can(nvenc), can(vaapi)) {
        (true, _) => Some(EncoderKind::Nvenc),
        (false, true) => Some(EncoderKind::VaApi),
        (false, false) => None,
    }
}

/// The stored restore token, `None` if missing, empty or implausible.
pub fn read_token(home: &Path, file: &str) -> Option<String> {
    let token = std::fs::read_to_string(home.join(file)).ok()?;
    let token = token.trim();
    let plausible = !token.is_empty()
        && token.len() <= MAX_TOKEN
        && !token.chars().any(|c| c.is_control() || c.is_whitespace());
    plausible.then(|| token.to_owned())
}

/// Replaces the stored restore token atomically, readable by the owner only
/// (mode 0600 on Unix).
pub fn write_token(home: &Path, file: &str, token: &str) -> Result<()> {
    std::fs::create_dir_all(home)?;
    write_atomic(&home.join(file), format!("{token}\n").as_bytes(), true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_kind_prefers_the_declared_type() {
        use SessionKind::*;
        assert_eq!(
            session_kind(Some("wayland"), None, Some(":0")),
            Some(Wayland)
        );
        assert_eq!(
            session_kind(Some("x11"), Some("wayland-0"), None),
            Some(X11)
        );
        // Xwayland sets DISPLAY next to WAYLAND_DISPLAY.
        assert_eq!(
            session_kind(None, Some("wayland-0"), Some(":0")),
            Some(Wayland)
        );
        assert_eq!(session_kind(Some("tty"), None, Some(":1")), Some(X11));
        assert_eq!(session_kind(None, Some(""), Some(":0")), Some(X11));
        assert_eq!(session_kind(Some("tty"), Some(""), Some("")), None);
        assert_eq!(session_kind(None, None, None), None);
    }

    #[test]
    fn x_keycodes_are_evdev_plus_8() {
        // A: evdev KEY_A = 30, X keycode 38.
        assert_eq!(x_keycode(0x04), Some(38));
        // Left Shift: KEY_LEFTSHIFT = 42.
        assert_eq!(x_keycode(keymap::LEFT_SHIFT), Some(50));
        assert_eq!(x_keycode(keymap::F12), Some(96));
        assert_eq!(x_keycode(0xffff), None, "unknown usage");
    }

    #[test]
    fn media_keys_have_evdev_codes() {
        // linux/input-event-codes.h: KEY_MUTE 113, KEY_VOLUMEDOWN 114,
        // KEY_VOLUMEUP 115, KEY_NEXTSONG 163, KEY_PLAYPAUSE 164,
        // KEY_PREVIOUSSONG 165, KEY_STOPCD 166.
        for (usage, code) in [
            (keymap::MUTE, 113),
            (keymap::VOLUME_DOWN, 114),
            (keymap::VOLUME_UP, 115),
            (keymap::NEXT_TRACK, 163),
            (keymap::PLAY_PAUSE, 164),
            (keymap::PREVIOUS_TRACK, 165),
            (keymap::STOP, 166),
        ] {
            assert_eq!(evdev_key(usage), Some(code), "{usage:#x}");
            assert_eq!(keymap::evdev_to_hid(code), None, "{code} is no table key");
        }
        assert_eq!(x_keycode(keymap::PLAY_PAUSE), Some(172), "XF86AudioPlay");
        assert_eq!(evdev_key(0x04), Some(30), "KeyA from the table");
        assert_eq!(evdev_key(keymap::MISSION_CONTROL), None);
        assert_eq!(evdev_key(keymap::BRIGHTNESS_UP), None);
    }

    /// The right Alt's block as xkbcommon writes a compiled keymap.
    #[test]
    fn altgr_is_found_in_the_keymap() {
        let us = "xkb_keycodes \"(unnamed)\" {\n\t<RALT> = 108;\n};\nxkb_symbols \"(unnamed)\" {\n\tkey <RALT>                {\n\t\ttype= \"TWO_LEVEL\",\n\t\tsymbols[1]= [           Alt_R,          Meta_R ]\n\t};\n\tkey <LVL3>                {\t[ ISO_Level3_Shift ] };\n\tmodifier_map Mod5 { <LVL3> };\n};";
        let de = us.replace(
            "type= \"TWO_LEVEL\",\n\t\tsymbols[1]= [           Alt_R,          Meta_R ]",
            "type= \"ONE_LEVEL\",\n\t\tsymbols[1]= [ ISO_Level3_Shift ]",
        );
        assert!(!ralt_is_level3(us), "US: right Alt is an Alt");
        assert!(ralt_is_level3(&de), "German: AltGr");
        assert!(!ralt_is_level3(FALLBACK_KEYMAP));
    }

    #[test]
    fn a_virtual_keyboard_reports_its_modifiers() {
        let mut keys = VirtualKeys::new(false, 0);
        assert_eq!(keys.key(30, true), None, "A is no modifier");
        assert_eq!(keys.key(KEY_LEFTSHIFT, true), Some((MOD_SHIFT, 0)));
        assert_eq!(
            keys.key(KEY_LEFTSHIFT, true),
            Some((MOD_SHIFT, 0)),
            "repeat"
        );
        assert_eq!(
            keys.key(KEY_RIGHTCTRL, true),
            Some((MOD_SHIFT | MOD_CONTROL, 0))
        );
        assert_eq!(keys.key(KEY_LEFTSHIFT, false), Some((MOD_CONTROL, 0)));
        assert_eq!(keys.key(KEY_RIGHTCTRL, false), Some((0, 0)));
        // Caps Lock locks on its press; a repeat does not toggle it back.
        assert_eq!(keys.key(KEY_CAPSLOCK, true), Some((0, MOD_LOCK)));
        assert_eq!(keys.key(KEY_CAPSLOCK, true), Some((0, MOD_LOCK)));
        assert_eq!(keys.key(KEY_CAPSLOCK, false), Some((0, MOD_LOCK)));
        assert_eq!(
            keys.key(KEY_NUMLOCK, true),
            Some((0, MOD_LOCK | MOD_NUM_LOCK))
        );
        keys.key(KEY_NUMLOCK, false);
        assert_eq!(keys.key(KEY_CAPSLOCK, true), Some((0, MOD_NUM_LOCK)));
        keys.key(KEY_CAPSLOCK, false);
        for (code, mask) in [
            (KEY_LEFTALT, MOD_ALT),
            (KEY_RIGHTALT, MOD_ALT),
            (KEY_LEFTMETA, MOD_SUPER),
            (KEY_RIGHTMETA, MOD_SUPER),
        ] {
            assert_eq!(keys.key(code, true), Some((mask, MOD_NUM_LOCK)));
            keys.key(code, false);
        }
        let mut altgr = VirtualKeys::new(true, 0);
        assert_eq!(altgr.key(KEY_RIGHTALT, true), Some((MOD_LEVEL3, 0)));
        altgr.key(30, true);
        let mut held = altgr.release_all();
        held.sort_unstable();
        assert_eq!(held, [30, KEY_RIGHTALT]);
        assert!(altgr.release_all().is_empty());
    }

    /// Caps Lock and Num Lock on at the seat (with Mod3 locked by some
    /// layout): the first Caps Lock press turns Caps Lock off, not on.
    #[test]
    fn locks_start_as_the_seat_reported_them() {
        let mut keys = VirtualKeys::new(false, MOD_LOCK | MOD_NUM_LOCK | 0x20);
        assert_eq!(keys.locked(), MOD_LOCK | MOD_NUM_LOCK, "only the two locks");
        assert_eq!(keys.key(KEY_CAPSLOCK, true), Some((0, MOD_NUM_LOCK)));
        assert_eq!(
            keys.key(KEY_LEFTSHIFT, true),
            Some((MOD_SHIFT, MOD_NUM_LOCK))
        );
        assert_eq!(
            VirtualKeys::new(false, 0).locked(),
            0,
            "no report: both off"
        );
    }

    #[test]
    fn absolute_motion_covers_the_outputs() {
        let screen = |x, y, width, height| ScreenInfo {
            x,
            y,
            width,
            height,
            scale_milli: 1000,
            primary: false,
        };
        let bbox = bounding_box(&[screen(0, 0, 1920, 1080), screen(-1280, 200, 1280, 1024)]);
        assert_eq!(bbox, Some((-1280, 0, 3200, 1224)));
        let bbox = bbox.unwrap();
        assert_eq!(absolute_in(bbox, 0, 0), (1280, 0, 3200, 1224));
        assert_eq!(absolute_in(bbox, -5000, 5000), (0, 1223, 3200, 1224));
        assert_eq!(absolute_in(bbox, 1919, 1079), (3199, 1079, 3200, 1224));
        assert_eq!(bounding_box(&[]), None);
        // One notch up is one step up on Wayland's axis (negative).
        assert_eq!(wheel_steps(0, 1), (-1, 0));
        assert_eq!(wheel_steps(2, -3), (3, 2));
        assert_eq!(
            wheel_steps(i32::MAX, i32::MIN),
            (MAX_WHEEL_CLICKS as i32, MAX_WHEEL_CLICKS as i32)
        );
    }

    #[test]
    fn buttons_map_to_x_and_evdev() {
        let all = [
            Button::Left,
            Button::Right,
            Button::Middle,
            Button::Back,
            Button::Forward,
        ];
        let x: Vec<u8> = all.iter().map(|&b| x_button(b)).collect();
        assert_eq!(x, [1, 3, 2, 8, 9]);
        let evdev: Vec<u32> = all.iter().map(|&b| evdev_button(b)).collect();
        assert_eq!(evdev, [0x110, 0x111, 0x112, 0x113, 0x114]);
    }

    #[test]
    fn wheel_lines_become_x_buttons() {
        assert_eq!(wheel_clicks(0, 2), [(4, 2), (7, 0)]);
        assert_eq!(wheel_clicks(0, -1), [(5, 1), (7, 0)]);
        assert_eq!(wheel_clicks(3, 0), [(4, 0), (7, 3)]);
        assert_eq!(wheel_clicks(-1, 1), [(4, 1), (6, 1)]);
        assert_eq!(
            wheel_clicks(i32::MIN, i32::MAX),
            [(4, MAX_WHEEL_CLICKS), (6, MAX_WHEEL_CLICKS)]
        );
    }

    #[test]
    fn coordinates_saturate_to_16_bits() {
        assert_eq!(to_i16(1920), 1920);
        assert_eq!(to_i16(-5), -5);
        assert_eq!(to_i16(100_000), i16::MAX);
        assert_eq!(to_i16(i32::MIN), i16::MIN);
    }

    #[test]
    fn regions_become_screens() {
        let screens = region_screens([
            (1920, 0, 1280, 1024),
            (0, 0, 1920, 1080),
            (0, 0, 1920, 1080),
            (5000, 0, 0, 1080),
            (u32::MAX, 0, 10, 10),
        ]);
        let rect = |s: &ScreenInfo| (s.x, s.y, s.width, s.height, s.primary);
        let got: Vec<_> = screens.iter().map(rect).collect();
        assert_eq!(
            got,
            [
                (1920, 0, 1280, 1024, false),
                (0, 0, 1920, 1080, true),
                (i32::MAX, 0, 10, 10, false),
            ]
        );
        assert!(screens.iter().all(|s| s.scale_milli == 1000));
        assert!(region_screens([]).is_empty());
    }

    fn screen(x: i32, width: u32) -> ScreenInfo {
        ScreenInfo {
            x,
            y: 0,
            width,
            height: 1080,
            scale_milli: 1000,
            primary: false,
        }
    }

    #[test]
    fn a_screen_cast_is_matched_with_a_screen() {
        let (left, right) = (screen(0, 1920), screen(1920, 1707));
        let regions = Regions {
            screens: vec![left, right],
            mappings: vec![("right".into(), right)],
        };
        let place = |id: Option<&str>, position, size| Place {
            mapping_id: id.map(Into::into),
            position,
            size,
        };
        let at_left = (Some((0, 0)), Some((1920, 1080)));
        // The name counts more than the position.
        let find = |id, (position, size)| regions.find(&place(id, position, size));
        assert_eq!(find(Some("right"), at_left), Some(right));
        assert_eq!(find(Some("other"), at_left), Some(left));
        assert_eq!(
            find(None, (Some((1920, 0)), Some((1706, 1080)))),
            Some(right)
        );
        assert_eq!(find(None, (Some((1920, 0)), Some((1920, 1080)))), None);
        assert_eq!(find(None, (None, Some((1920, 1080)))), None);

        let before = Regions {
            screens: vec![left],
            mappings: Vec::new(),
        };
        assert_eq!(regions.new_since(&before), Some(right));
        assert_eq!(regions.new_since(&regions), None);

        // Without a match nothing of it may be on another screen.
        let unknown = regions.made_up(&Place::default(), (2560, 1440));
        assert_eq!(
            (unknown.x, unknown.width, unknown.height),
            (3627, 2560, 1440)
        );
        assert!(unknown.is_valid());
        let placed = regions.made_up(&place(None, Some((0, 1080)), Some((1280, 0))), (2560, 1440));
        assert_eq!(
            (placed.x, placed.y, placed.width, placed.height),
            (0, 1080, 1280, 1440)
        );
    }

    #[test]
    fn modes_of_screen_casts_are_in_pixels() {
        let mode = cast_mode(&screen(0, 1707), (2560, 1440), Some(143_998));
        assert_eq!((mode.width, mode.height), (2560, 1440));
        assert_eq!((mode.refresh_mhz, mode.scale_milli), (143_998, 1499));
        let mode = cast_mode(&screen(0, 1920), (1920, 1080), None);
        assert_eq!((mode.refresh_mhz, mode.scale_milli), (60_000, 1000));
    }

    #[test]
    fn a_primary_screen_is_chosen_when_none_is() {
        let screen = |x, primary| ScreenInfo {
            x,
            y: 0,
            width: 100,
            height: 100,
            scale_milli: 1000,
            primary,
        };
        let mut s = [screen(-100, false), screen(100, false)];
        mark_primary(&mut s);
        assert!(s[0].primary && !s[1].primary, "first without one at origin");
        let mut s = [screen(100, false), screen(0, false)];
        mark_primary(&mut s);
        assert!(!s[0].primary && s[1].primary, "the one at the origin");
        let mut s = [screen(0, false), screen(100, true)];
        mark_primary(&mut s);
        assert!(!s[0].primary && s[1].primary, "an existing primary stays");
        mark_primary(&mut []);
    }

    #[test]
    fn nvenc_encodes_if_it_can_else_vaapi() {
        use wsf_core::video::{Chroma, Codec};
        let caps = |codec, max_width| CodecCaps {
            codec,
            chroma: Chroma::Yuv420,
            max_width,
            max_height: 4096,
            hardware: true,
        };
        let config = |codec, width| StreamConfig {
            codec,
            chroma: Chroma::Yuv420,
            mode: DisplayMode {
                width,
                height: 1440,
                refresh_mhz: 60_000,
                scale_milli: 1000,
            },
            max_bitrate_kbps: 20_000,
        };
        let h264 = config(Codec::H264, 2560);
        let nvenc = [caps(Codec::H264, 4096), caps(Codec::Hevc, 8192)];
        let vaapi = [caps(Codec::H264, 4096)];
        // Both can: NVENC.
        assert_eq!(
            pick_encoder(&h264, &nvenc, &vaapi),
            Some(EncoderKind::Nvenc)
        );
        // No NVIDIA GPU, or one without that codec or that size.
        assert_eq!(pick_encoder(&h264, &[], &vaapi), Some(EncoderKind::VaApi));
        let hevc_only = [caps(Codec::Hevc, 8192)];
        assert_eq!(
            pick_encoder(&h264, &hevc_only, &vaapi),
            Some(EncoderKind::VaApi)
        );
        let small = [caps(Codec::H264, 1920)];
        assert_eq!(
            pick_encoder(&h264, &small, &vaapi),
            Some(EncoderKind::VaApi)
        );
        // Neither.
        assert_eq!(pick_encoder(&h264, &[], &[]), None);
        assert_eq!(pick_encoder(&config(Codec::Hevc, 2560), &[], &vaapi), None);
        let wide = config(Codec::H264, 5120);
        assert_eq!(pick_encoder(&wide, &nvenc, &vaapi), None);
        let yuv444 = StreamConfig {
            chroma: Chroma::Yuv444,
            ..h264
        };
        assert_eq!(pick_encoder(&yuv444, &nvenc, &vaapi), None);
    }

    #[test]
    fn restore_token_round_trips_privately() {
        let home = std::env::temp_dir().join(format!("wsf-token-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(read_token(&home, TOKEN_FILE), None, "missing");
        write_token(&home, TOKEN_FILE, "4b1c-old").unwrap();
        write_token(&home, TOKEN_FILE, "9f3e-new").unwrap();
        assert_eq!(read_token(&home, TOKEN_FILE).as_deref(), Some("9f3e-new"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(home.join(TOKEN_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        for junk in ["", " \n", "a b", "a\u{7}b", &"x".repeat(MAX_TOKEN + 1)] {
            std::fs::write(home.join(TOKEN_FILE), junk).unwrap();
            assert_eq!(read_token(&home, TOKEN_FILE), None, "{junk:?}");
        }
        std::fs::remove_dir_all(home).unwrap();
    }
}
