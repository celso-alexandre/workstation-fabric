//! Pure helpers of the Linux adapter, without OS calls. Compiled and tested
//! on every OS, so this logic runs in the Windows and macOS test runs too.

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

/// X keycode (evdev code + 8) of a HID usage.
pub fn x_keycode(usage: u16) -> Option<u8> {
    keymap::hid_to_evdev(usage).and_then(|code| u8::try_from(code.checked_add(8)?).ok())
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
