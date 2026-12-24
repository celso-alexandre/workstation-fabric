//! How the app looks: the themes, the colors derived from them and the choices
//! of Settings > Appearance, kept in `appearance.json` in the node home. Only
//! the app reads and writes that file; the service does not know it.
//!
//! A theme names seven colors. Everything else (secondary text, lines, hover,
//! selection, the color on a button) is derived in [`Theme::tones`], which also
//! lifts every color used as text until it can be read. No GPUI types here.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::i18n::{self, Language};
use crate::{tr, trn};

pub type Rgb = [u8; 3];

/// The contrast normal text needs on what is behind it (WCAG 2, AA).
pub const TEXT_CONTRAST: f32 = 4.5;
/// The contrast of large marks: a button's fill, a focus ring, a status dot.
pub const MARK_CONTRAST: f32 = 3.0;

const VERSION: u32 = 1;
pub const FILE: &str = "appearance.json";
/// What a file this app cannot read is kept as; a number is added while that
/// name is taken.
const SET_ASIDE: &str = "appearance.invalid";
const MAX_FILE: u64 = 256 * 1024;
/// The largest theme file that is imported.
pub const MAX_THEME_FILE: u64 = 16 * 1024;
const MAX_THEMES: usize = 64;
pub const MAX_THEME_NAME: usize = 40;

/// The colors a theme names, in the order of [`Theme::colors`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Accent,
    Background,
    Sidebar,
    Text,
    Connected,
    Warning,
    Error,
}

impl Role {
    pub const ALL: [Role; 7] = [
        Role::Accent,
        Role::Background,
        Role::Sidebar,
        Role::Text,
        Role::Connected,
        Role::Warning,
        Role::Error,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Role::Accent => tr!("color|Accent"),
            Role::Background => tr!("color|Background"),
            Role::Sidebar => tr!("color|Sidebar"),
            Role::Text => tr!("color|Text"),
            Role::Connected => tr!("color|Connected"),
            Role::Warning => tr!("color|Warning"),
            Role::Error => tr!("color|Error"),
        }
    }

    /// Its name in a theme file.
    fn key(self) -> String {
        format!("{self:?}").to_lowercase()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    pub id: String,
    pub name: String,
    pub dark: bool,
    /// 0 to 100; 50 is what the built-in themes use.
    pub contrast: u8,
    pub colors: [Rgb; 7],
}

/// ID, name, dark, then the colors in the order of [`Role::ALL`]. Where each
/// comes from, and which colors differ from their source so that they can be
/// read, is in `THIRD_PARTY_NOTICES.md`.
type Preset = (&'static str, &'static str, bool, [u32; 7]);
#[rustfmt::skip]
const PRESETS: [Preset; 19] = [
    ("graphite", "Graphite", true, [0x8bbcff, 0x141921, 0x10151c, 0xedf2fa, 0x59d5ae, 0xffc57c, 0xff8f8f]),
    ("black", "Black", true, [0xc4ee89, 0x070708, 0x000000, 0xf2f2f2, 0x96e3b4, 0xfdc56b, 0xff8a80]),
    ("midnight", "Midnight", true, [0x78c2ff, 0x111726, 0x0a1020, 0xdce7ff, 0x78decf, 0xffce8a, 0xff8fa0]),
    ("github-dark", "GitHub Dark", true, [0x58a6ff, 0x0d1117, 0x010409, 0xe6edf3, 0x7ee787, 0xe3b341, 0xf85149]),
    ("one-dark", "One Dark", true, [0x61afef, 0x282c34, 0x21252b, 0xd9e1ec, 0x98c379, 0xe5c07b, 0xe06c75]),
    ("tokyo-night", "Tokyo Night", true, [0x7aa2f7, 0x1a1b26, 0x16161e, 0xc0caf5, 0x9ece6a, 0xe0af68, 0xf7768e]),
    ("catppuccin-mocha", "Catppuccin Mocha", true, [0xcba6f7, 0x1e1e2e, 0x181825, 0xcdd6f4, 0xa6e3a1, 0xf9e2af, 0xf38ba8]),
    ("dracula", "Dracula", true, [0xbd93f9, 0x282a36, 0x21222c, 0xf8f8f2, 0x50fa7b, 0xffb86c, 0xff5555]),
    ("nord", "Nord", true, [0x88c0d0, 0x2e3440, 0x242933, 0xeceff4, 0xa3be8c, 0xebcb8b, 0xd0747d]),
    ("rose-pine", "Rosé Pine", true, [0xc4a7e7, 0x191724, 0x16141f, 0xe0def4, 0x9ccfd8, 0xf6c177, 0xeb6f92]),
    ("gruvbox-dark", "Gruvbox Dark", true, [0xfabd2f, 0x282828, 0x1d2021, 0xebdbb2, 0xb8bb26, 0xfe8019, 0xfb4934]),
    ("everforest-dark", "Everforest Dark", true, [0xa7c080, 0x2d353b, 0x232a2e, 0xd3c6aa, 0x83c092, 0xdbbc7f, 0xe67e80]),
    ("solarized-dark", "Solarized Dark", true, [0x5bb6ee, 0x002b36, 0x00212b, 0xd3e0df, 0xa3bb32, 0xebbd53, 0xf0625f]),
    ("fabric-light", "Fabric Light", false, [0x1858cb, 0xfcfdff, 0xf1f4f8, 0x172335, 0x087353, 0x965009, 0xb3261e]),
    ("catppuccin-latte", "Catppuccin Latte", false, [0x8839ef, 0xeff1f5, 0xe6e9ef, 0x4c4f69, 0x447d20, 0x995300, 0xd20f39]),
    ("github-light", "GitHub Light", false, [0x0969da, 0xffffff, 0xf6f8fa, 0x1f2328, 0x116329, 0x855200, 0xd1242f]),
    ("rose-pine-dawn", "Rosé Pine Dawn", false, [0x854379, 0xfaf4ed, 0xf2e9e1, 0x575279, 0x286983, 0x995219, 0xb4637a]),
    ("solarized-light", "Solarized Light", false, [0x08649f, 0xfdf6e3, 0xeee8d5, 0x364f56, 0x4a6b00, 0x925c00, 0xc42a27]),
    ("paper", "Paper", false, [0x735031, 0xfaf9f6, 0xeeede8, 0x252421, 0x366338, 0x864d10, 0xa8332a]),
];
const DEFAULT_DARK: &str = "graphite";
const DEFAULT_LIGHT: &str = "fabric-light";

/// The derived colors a page draws with, beside the seven of the theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tones {
    pub bg: Rgb,
    pub side: Rgb,
    pub fg: Rgb,
    pub accent: Rgb,
    /// Secondary text.
    pub muted: Rgb,
    pub line: Rgb,
    pub hover: Rgb,
    /// Behind the selected entry of a list.
    pub select: Rgb,
    /// The accent as text.
    pub link: Rgb,
    /// A tinted surface: the connection panel, a code, an icon's tile.
    pub field: Rgb,
    /// Dots and the outline on [`Tones::field`].
    pub grid: Rgb,
    /// The outline of a control that is off.
    pub off: Rgb,
    pub focus: Rgb,
    pub warn_soft: Rgb,
    pub bad_soft: Rgb,
    /// A raised surface.
    pub panel: Rgb,
    /// Text on the accent.
    pub on_accent: Rgb,
    pub ok: Rgb,
    pub warn: Rgb,
    pub bad: Rgb,
}

/// The derived colors as the approved design gives them for the two default
/// themes, in the order of [`Theme::derived`].
const REFERENCE: [(&str, [u32; 11]); 2] = [
    (
        DEFAULT_DARK,
        [
            0xa8b6ca, 0x303b49, 0x242e3c, 0x1b3355, 0x91bdff, 0x182b46, 0x395780, 0x8394ac,
            0x70cfff, 0x392b1c, 0x1c232d,
        ],
    ),
    (
        DEFAULT_LIGHT,
        [
            0x526177, 0xd9e0ea, 0xe8edf5, 0xdae8ff, 0x124fb6, 0xeaf2fe, 0xb1c9ed, 0x687990,
            0x0765d7, 0xfff3dc, 0xffffff,
        ],
    ),
];

impl Theme {
    fn preset(&(id, name, dark, colors): &Preset) -> Theme {
        Theme {
            id: id.into(),
            name: name.into(),
            dark,
            contrast: 50,
            colors: colors.map(hex),
        }
    }

    pub fn color(&self, role: Role) -> Rgb {
        self.colors[role as usize]
    }

    pub fn is_builtin(&self) -> bool {
        PRESETS.iter().any(|p| p.0 == self.id)
    }

    /// Secondary text, line, hover, selection, link, field, grid, off, focus,
    /// warning surface and raised surface, by the rules every theme shares.
    fn derived(&self) -> [Rgb; 11] {
        let [accent, bg, side, fg, _, warn, _] = self.colors;
        let p = f32::from(self.contrast) / 100.0;
        let field = mix(bg, accent, 0.105);
        [
            mix(bg, fg, 0.64 + 0.28 * p),
            mix(bg, fg, 0.095 + 0.18 * p),
            mix(bg, fg, 0.09),
            mix(side, accent, 0.15),
            accent,
            field,
            mix(field, accent, 0.27),
            mix(bg, fg, 0.59),
            accent,
            mix(bg, warn, 0.1),
            mix(bg, fg, if self.dark { 0.048 } else { 0.013 }),
        ]
    }

    /// How far each derived color of the design lies from the rules, faded out
    /// as this theme's colors leave those of the default theme it is close to.
    /// Without the fade, the first small change of a copy would change the look
    /// of every page.
    fn toward_reference(&self, mut tones: [Rgb; 11]) -> [Rgb; 11] {
        for (id, reference) in REFERENCE {
            let Some(base) = preset(id).filter(|base| base.dark == self.dark) else {
                continue;
            };
            let apart = (base.colors[..4].iter().flatten())
                .zip(self.colors[..4].iter().flatten())
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap_or(0);
            let weight = 1.0 - f32::from(apart) / 64.0;
            if weight <= 0.0 {
                continue;
            }
            let derived = base.derived();
            for (i, tone) in tones.iter_mut().enumerate() {
                let reference = hex(reference[i]);
                *tone = std::array::from_fn(|c| {
                    let offset = f32::from(reference[c]) - f32::from(derived[i][c]);
                    (f32::from(tone[c]) + offset * weight).round() as u8
                });
            }
        }
        tones
    }

    /// The colors to draw with. `high_contrast` is the system's setting: it
    /// outranks the theme's contrast and draws lines and secondary text strong.
    pub fn tones(&self, high_contrast: bool) -> Tones {
        let [accent, bg, side, fg, ok, warn, bad] = self.colors;
        let tones = self.toward_reference(self.derived());
        let [
            muted,
            line,
            hover,
            select,
            link,
            field,
            grid,
            off,
            focus,
            warn_soft,
            panel,
        ] = tones;
        let bad_soft = mix(bg, bad, 0.12);
        let grounds = [bg, side, panel, field];
        let (muted, line, off, grid) = match high_contrast {
            true => (fg, mix(bg, fg, 0.6), fg, mix(field, fg, 0.6)),
            false => (muted, line, off, grid),
        };
        let marks = |color| grounds.iter().all(|g| ratio(color, *g) >= MARK_CONTRAST);
        Tones {
            bg,
            side,
            fg,
            accent,
            muted: readable(muted, &grounds, fg),
            line,
            hover,
            select,
            link: readable(link, &[bg, side, panel, field, select], fg),
            field,
            grid,
            off: if marks(off) { off } else { fg },
            focus: if marks(focus) { focus } else { fg },
            warn_soft,
            bad_soft,
            panel,
            on_accent: on(accent),
            ok: readable(ok, &grounds, fg),
            warn: readable(warn, &[bg, side, panel, field, warn_soft], fg),
            bad: readable(bad, &[bg, side, panel, field, bad_soft], fg),
        }
    }

    /// Why this theme cannot be used, if it cannot be read.
    pub fn problem(&self) -> Option<&'static str> {
        let [accent, bg, side, fg, ok, warn, bad] = self.colors;
        let tones = self.derived();
        let (field, panel) = (tones[5], tones[10]);
        if ratio(fg, side) < TEXT_CONTRAST {
            return Some(tr!("The text is hard to read on the sidebar"));
        }
        if [bg, panel, field]
            .iter()
            .any(|g| ratio(fg, *g) < TEXT_CONTRAST)
        {
            return Some(tr!("The text is hard to read on the background"));
        }
        if ratio(accent, bg) < MARK_CONTRAST {
            return Some(tr!("The accent is too close to the background"));
        }
        if ratio(on(accent), accent) < TEXT_CONTRAST {
            return Some(tr!("No text can be read on this accent"));
        }
        if [ok, warn, bad]
            .iter()
            .any(|c| ratio(*c, bg) < MARK_CONTRAST)
        {
            return Some(tr!("A status color is too close to the background"));
        }
        None
    }

    /// The theme as a file to share.
    pub fn export(&self) -> String {
        let colors = Role::ALL.map(|r| (r.key(), hex_text(self.color(r))));
        let file = ThemeFile {
            version: Some(VERSION),
            id: None,
            name: self.name.clone(),
            dark: self.dark,
            contrast: self.contrast,
            colors: colors.into(),
        };
        serde_json::to_string_pretty(&file).unwrap_or_default() + "\n"
    }
}

fn preset(id: &str) -> Option<Theme> {
    PRESETS.iter().find(|p| p.0 == id).map(Theme::preset)
}

/// A theme in a file: exported alone, or a copy in `appearance.json`.
#[derive(Serialize, Deserialize)]
struct ThemeFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    name: String,
    dark: bool,
    contrast: u8,
    colors: BTreeMap<String, String>,
}

impl ThemeFile {
    /// The theme if every value is in range and it can be read.
    fn check(self, id: String) -> Result<Theme, &'static str> {
        let name = clean_name(&self.name)?;
        if self.contrast > 100 {
            return Err(tr!("The contrast is not between 0 and 100"));
        }
        let mut colors = [[0; 3]; 7];
        for (color, role) in colors.iter_mut().zip(Role::ALL) {
            let text = self.colors.get(&role.key());
            *color = text
                .and_then(|text| parse_hex(text))
                .ok_or(tr!("A color is missing or not written as #rrggbb"))?;
        }
        let theme = Theme {
            id,
            name,
            dark: self.dark,
            contrast: self.contrast,
            colors,
        };
        theme.problem().map_or(Ok(theme), Err)
    }
}

/// A theme's name as it is kept, or why it cannot be one.
fn clean_name(name: &str) -> Result<String, &'static str> {
    let name = name.trim();
    if name.is_empty() {
        return Err(tr!("Enter a name"));
    }
    if name.chars().count() > MAX_THEME_NAME || name.chars().any(char::is_control) {
        return Err(tr!(
            "The name is too long or has characters that cannot be shown"
        ));
    }
    Ok(name.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Dark,
    Light,
    #[default]
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Density {
    Compact,
    #[default]
    Default,
    Roomy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Corners {
    Square,
    Subtle,
    #[default]
    Default,
    Round,
}

/// The sizes the Text and Layout sliders can take: least, most and step.
pub const TEXT_SIZE: (u8, u8, u8) = (13, 19, 1);
pub const LEADING: (u8, u8, u8) = (125, 180, 5);
pub const ZOOM: (u8, u8, u8) = (90, 125, 5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextStyle {
    /// `None`: the system's font.
    pub font: Option<String>,
    /// The font of measurements and codes; `None`: the first one found.
    pub mono: Option<String>,
    pub size: u8,
    /// The line height in percent of the text size.
    pub leading: u8,
}

impl Default for TextStyle {
    fn default() -> TextStyle {
        TextStyle {
            font: None,
            mono: None,
            size: 14,
            leading: 145,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub density: Density,
    pub corners: Corners,
    /// Percent.
    pub zoom: u8,
    pub motion: bool,
}

impl Default for Layout {
    fn default() -> Layout {
        Layout {
            density: Density::Default,
            corners: Corners::Default,
            zoom: 100,
            motion: true,
        }
    }
}

/// Everything Settings > Appearance keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Appearance {
    pub mode: Mode,
    /// The IDs of the themes picked for dark and for light.
    dark: String,
    light: String,
    /// Personal copies and imported themes.
    themes: Vec<Theme>,
    pub text: TextStyle,
    pub layout: Layout,
    /// The language picked in Settings; `None`: the system's.
    pub language: Option<Language>,
}

impl Default for Appearance {
    fn default() -> Appearance {
        Appearance {
            mode: Mode::default(),
            dark: DEFAULT_DARK.into(),
            light: DEFAULT_LIGHT.into(),
            themes: Vec::new(),
            text: TextStyle::default(),
            layout: Layout::default(),
            language: None,
        }
    }
}

impl Appearance {
    /// Whether the dark theme shows, for a system that is dark or not.
    pub fn is_dark(&self, system_dark: bool) -> bool {
        match self.mode {
            Mode::Dark => true,
            Mode::Light => false,
            Mode::System => system_dark,
        }
    }

    /// The themes for dark or for light: the built-in ones, then the copies.
    pub fn themes(&self, dark: bool) -> Vec<Theme> {
        let own = self.themes.iter().cloned();
        let all = PRESETS.iter().map(Theme::preset).chain(own);
        all.filter(|t| t.dark == dark).collect()
    }

    /// The theme picked for dark or for light. A pick that is gone falls back
    /// to the default.
    pub fn theme(&self, dark: bool) -> Theme {
        let (picked, default) = match dark {
            true => (&self.dark, DEFAULT_DARK),
            false => (&self.light, DEFAULT_LIGHT),
        };
        let own = self.themes.iter().find(|t| t.id == *picked).cloned();
        own.or_else(|| preset(picked))
            .filter(|t| t.dark == dark)
            .or_else(|| preset(default))
            .expect("the default themes are built in")
    }

    /// Picks a theme for the scheme it is made for; the other pick stays.
    pub fn pick(&mut self, theme: &Theme) {
        let slot = if theme.dark {
            &mut self.dark
        } else {
            &mut self.light
        };
        *slot = theme.id.clone();
    }

    fn unique_name(&self, name: &str) -> String {
        let taken = |name: &str| {
            PRESETS.iter().any(|p| p.1 == name) || self.themes.iter().any(|t| t.name == name)
        };
        // Leaves room for the number.
        let stem: String = name.chars().take(MAX_THEME_NAME - 4).collect();
        let numbered = (2..).map(|n| format!("{stem} {n}"));
        std::iter::once(name.to_string())
            .chain(numbered)
            .find(|name| !taken(name))
            .expect("some number is free")
    }

    /// Keeps `theme` under a new ID and a free name, and picks it.
    fn add(&mut self, mut theme: Theme) -> Result<(), &'static str> {
        if self.themes.len() >= MAX_THEMES {
            return Err(tr!(
                "There are 64 personal themes already. Delete one first"
            ));
        }
        theme.name = self.unique_name(&theme.name);
        theme.id = (1..)
            .map(|n| format!("own-{n}"))
            .find(|id| self.themes.iter().all(|t| t.id != *id))
            .expect("some number is free");
        self.pick(&theme);
        self.themes.push(theme);
        Ok(())
    }

    fn copy_name(name: &str) -> String {
        // Leaves room for the words, whatever the language, and for a number.
        let words = tr!("{name} copy", name = "").chars().count();
        let room = (MAX_THEME_NAME - 4).saturating_sub(words);
        let stem: String = name.chars().take(room).collect();
        tr!("{name} copy", name = stem.trim_end())
    }

    pub fn duplicate(&mut self, dark: bool) -> Result<(), &'static str> {
        let mut theme = self.theme(dark);
        theme.name = Appearance::copy_name(&theme.name);
        self.add(theme)
    }

    /// Changes the picked theme. A built-in one stays as it is: the change goes
    /// to a new copy. A change that cannot be read is refused, and the theme
    /// stays as it was.
    pub fn edit(
        &mut self,
        dark: bool,
        change: impl FnOnce(&mut Theme),
    ) -> Result<(), &'static str> {
        let before = self.theme(dark);
        let mut theme = before.clone();
        change(&mut theme);
        if theme == before {
            return Ok(());
        }
        if let Some(why) = theme.problem() {
            return Err(why);
        }
        if before.is_builtin() {
            theme.name = Appearance::copy_name(&theme.name);
            return self.add(theme);
        }
        if let Some(own) = self.themes.iter_mut().find(|t| t.id == before.id) {
            *own = theme;
        }
        Ok(())
    }

    /// Renames the picked theme, one of the user's own.
    pub fn rename(&mut self, dark: bool, name: &str) -> Result<(), &'static str> {
        let name = clean_name(name)?;
        let picked = self.theme(dark);
        if name != picked.name && self.unique_name(&name) != name {
            return Err(tr!("Another theme has this name"));
        }
        if let Some(own) = self.themes.iter_mut().find(|t| t.id == picked.id) {
            own.name = name;
        }
        Ok(())
    }

    /// Deletes the picked theme if it is one of the user's own.
    pub fn delete(&mut self, dark: bool) {
        let picked = self.theme(dark).id;
        self.themes.retain(|t| t.id != picked);
        let slot = if dark {
            &mut self.dark
        } else {
            &mut self.light
        };
        *slot = if dark { DEFAULT_DARK } else { DEFAULT_LIGHT }.into();
    }

    /// Everything back to how it came, except the user's own themes and the
    /// language, which is not picked on that page.
    pub fn restore(&mut self) {
        let themes = std::mem::take(&mut self.themes);
        *self = Appearance {
            themes,
            language: self.language,
            ..Appearance::default()
        };
    }

    /// Adds a theme from an exported file, picks it and shows its scheme.
    pub fn import(&mut self, data: &[u8]) -> Result<(), &'static str> {
        if data.len() as u64 > MAX_THEME_FILE {
            return Err(tr!("The file is too large for a theme"));
        }
        let file: ThemeFile =
            serde_json::from_slice(data).map_err(|_| tr!("The file is not a theme of this app"))?;
        if file.version != Some(VERSION) {
            return Err(tr!("The theme is from another version of this app"));
        }
        let theme = file.check(String::new())?;
        let dark = theme.dark;
        self.add(theme)?;
        self.mode = if dark { Mode::Dark } else { Mode::Light };
        Ok(())
    }

    fn to_json(&self) -> String {
        let themes: Vec<Value> = (self.themes.iter())
            .filter_map(|t| {
                let mut value: Value = serde_json::from_str(&t.export()).ok()?;
                value["id"] = t.id.clone().into();
                Some(value)
            })
            .collect();
        let value = serde_json::json!({
            "version": VERSION,
            "mode": self.mode,
            "dark": self.dark,
            "light": self.light,
            "themes": themes,
            "text": {
                "font": self.text.font,
                "mono": self.text.mono,
                "size": self.text.size,
                "leading": self.text.leading,
            },
            "layout": {
                "density": self.layout.density,
                "corners": self.layout.corners,
                "zoom": self.layout.zoom,
                "motion": self.layout.motion,
            },
            "language": self.language,
        });
        format!("{value:#}\n")
    }

    /// Takes each value that is one and leaves the default for the rest, with
    /// how many of the user's own themes could not be read. `None`: not a file
    /// of this app, or of a later version.
    fn from_json(data: &[u8]) -> Option<(Appearance, usize)> {
        fn read<T: DeserializeOwned>(value: &Value, key: &str) -> Option<T> {
            T::deserialize(value.get(key)?).ok()
        }
        let sized = |value: &Value, key, (least, most, _): (u8, u8, u8), default| {
            read(value, key).map_or(default, |n: u8| n.clamp(least, most))
        };
        let font = |value: &Value, key| {
            read(value, key).filter(|name: &String| !name.is_empty() && name.len() <= 100)
        };
        let file: Value = serde_json::from_slice(data).ok()?;
        if read::<u32>(&file, "version")? != VERSION {
            return None;
        }
        let mut found = Appearance::default();
        let own: Option<Vec<Value>> = read(&file, "themes");
        // A list that is none counts as one theme that cannot be read.
        let mut lost = usize::from(own.is_none());
        for value in own.unwrap_or_default() {
            let Ok(theme) = ThemeFile::deserialize(value) else {
                lost += 1;
                continue;
            };
            let id = theme.id.clone().unwrap_or_default();
            let free = id.starts_with("own-")
                && found.themes.len() < MAX_THEMES
                && found.themes.iter().all(|t| t.id != id);
            match (free, theme.check(id)) {
                (true, Ok(theme)) => found.themes.push(theme),
                _ => lost += 1,
            }
        }
        found.mode = read(&file, "mode").unwrap_or_default();
        found.dark = read(&file, "dark").unwrap_or(found.dark);
        found.light = read(&file, "light").unwrap_or(found.light);
        let text = &file["text"];
        let layout = &file["layout"];
        let default = Appearance::default();
        found.text = TextStyle {
            font: font(text, "font"),
            mono: font(text, "mono"),
            size: sized(text, "size", TEXT_SIZE, default.text.size),
            leading: sized(text, "leading", LEADING, default.text.leading),
        };
        found.layout = Layout {
            density: read(layout, "density").unwrap_or_default(),
            corners: read(layout, "corners").unwrap_or_default(),
            zoom: sized(layout, "zoom", ZOOM, default.layout.zoom),
            motion: read(layout, "motion").unwrap_or(true),
        };
        found.language = read(&file, "language");
        Some((found, lost))
    }

    /// The saved choices, or the defaults, and shows the language in them from now
    /// on, so that the note is in it. What cannot be read is copied aside before
    /// anything can overwrite it.
    pub fn load(home: &Path) -> Loaded {
        let path = home.join(FILE);
        let data = match read_bounded(&path, MAX_FILE) {
            Ok(data) => data,
            Err(e) => {
                i18n::set(None);
                return match e.kind() {
                    std::io::ErrorKind::NotFound => Loaded::default(),
                    _ => Loaded::beside(Appearance::default(), &path, &e.to_string()),
                };
            }
        };
        let found = Appearance::from_json(&data);
        i18n::set(found.as_ref().and_then(|(look, _)| look.language));
        match found {
            Some((look, 0)) => Loaded {
                look,
                ..Loaded::default()
            },
            Some((look, lost)) => {
                let why = trn!(
                    "one of your themes is damaged or cannot be read",
                    "{n} of your themes are damaged or cannot be read",
                    n = lost
                );
                Loaded::beside(look, &path, &why)
            }
            None => {
                let why = tr!("the file is damaged or from a later version");
                Loaded::beside(Appearance::default(), &path, why)
            }
        }
    }

    pub fn save(&self, home: &Path) -> Result<(), String> {
        wsf_core::write_atomic(&home.join(FILE), self.to_json().as_bytes(), false)
            .map_err(|e| tr!("Cannot save the appearance settings: {why}.", why = e))
    }
}

/// What [`Appearance::load`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    pub look: Appearance,
    /// What could not be read, and where the file is now.
    pub note: Option<String>,
    /// Whether a save may replace the file. Not while it holds something that
    /// could not be read and could not be copied aside either.
    pub may_save: bool,
}

impl Default for Loaded {
    fn default() -> Loaded {
        Loaded {
            look: Appearance::default(),
            note: None,
            may_save: true,
        }
    }
}

impl Loaded {
    /// Copies the file at `path` aside under a free name. A copy of the same
    /// content means that the user was told at an earlier start.
    fn beside(look: Appearance, path: &Path, why: &str) -> Loaded {
        let now = std::fs::read(path).ok();
        let names = std::iter::once(format!("{SET_ASIDE}.json"))
            .chain((2..100).map(|n| format!("{SET_ASIDE}-{n}.json")));
        let start = tr!("Not all appearance settings could be read: {why}.", why);
        for name in names.map(|name| path.with_file_name(name)) {
            if name.exists() {
                if now.is_some() && std::fs::read(&name).ok() == now {
                    return Loaded {
                        look,
                        ..Loaded::default()
                    };
                }
                continue;
            }
            if std::fs::copy(path, &name).is_err() {
                break;
            }
            return Loaded {
                look,
                note: Some(format!(
                    "{start} {}",
                    tr!("The file is kept as {path}.", path = name.display())
                )),
                may_save: true,
            };
        }
        Loaded {
            look,
            note: Some(format!(
                "{start} {}",
                tr!("Changes are not saved until the app starts again.")
            )),
            may_save: false,
        }
    }
}

/// A file's bytes, refused beyond `most`.
pub fn read_bounded(path: &Path, most: u64) -> std::io::Result<Vec<u8>> {
    let mut data = Vec::new();
    std::fs::File::open(path)?
        .take(most + 1)
        .read_to_end(&mut data)?;
    if data.len() as u64 > most {
        return Err(std::io::Error::other(tr!("the file is too large")));
    }
    Ok(data)
}

fn hex(value: u32) -> Rgb {
    let [_, r, g, b] = value.to_be_bytes();
    [r, g, b]
}

/// `#rrggbb`.
pub fn hex_text([r, g, b]: Rgb) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// Six hex digits, with or without the `#`.
pub fn parse_hex(text: &str) -> Option<Rgb> {
    let digits = text.trim();
    let digits = digits.strip_prefix('#').unwrap_or(digits);
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok().map(hex)
}

pub fn mix(from: Rgb, to: Rgb, t: f32) -> Rgb {
    std::array::from_fn(|i| {
        let (from, to) = (f32::from(from[i]), f32::from(to[i]));
        (from + (to - from) * t).round() as u8
    })
}

fn luminance(color: Rgb) -> f32 {
    let [r, g, b] = color.map(|c| {
        let c = f32::from(c) / 255.0;
        match c <= 0.04045 {
            true => c / 12.92,
            false => ((c + 0.055) / 1.055).powf(2.4),
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// The contrast ratio of two colors, 1 to 21.
pub fn ratio(a: Rgb, b: Rgb) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Black or white text, whichever reads better on `color`.
fn on(color: Rgb) -> Rgb {
    let (dark, light) = ([0x07, 0x1b, 0x34], [0xff; 3]);
    // The design's dark ink, unless plain black is needed.
    let dark = match ratio(color, dark) >= TEXT_CONTRAST {
        true => dark,
        false => [0; 3],
    };
    match ratio(color, light) > ratio(color, dark) {
        true => light,
        false => dark,
    }
}

/// `color`, moved toward `text` until it reads on every ground.
fn readable(color: Rgb, grounds: &[Rgb], text: Rgb) -> Rgb {
    (0..=20)
        .map(|step| mix(color, text, step as f32 / 20.0))
        .find(|c| grounds.iter().all(|g| ratio(*c, *g) >= TEXT_CONTRAST))
        .unwrap_or(text)
}

/// Hue in degrees, saturation and brightness in percent, for the sliders of the
/// color editor.
pub fn to_hsv(color: Rgb) -> [f32; 3] {
    let [r, g, b] = color.map(|c| f32::from(c) / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let span = max - min;
    let hue = if span == 0.0 {
        0.0
    } else if max == r {
        60.0 * ((g - b) / span).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / span + 2.0)
    } else {
        60.0 * ((r - g) / span + 4.0)
    };
    let saturation = if max == 0.0 { 0.0 } else { span / max };
    [hue, saturation * 100.0, max * 100.0]
}

pub fn from_hsv([hue, saturation, brightness]: [f32; 3]) -> Rgb {
    let (s, v) = (saturation / 100.0, brightness / 100.0);
    [5.0, 3.0, 1.0].map(|n| {
        let k = (n + hue / 60.0).rem_euclid(6.0);
        let c = v - v * s * k.min(4.0 - k).clamp(0.0, 1.0);
        (c * 255.0).round() as u8
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text and marks can be told apart in every built-in theme and with the
    /// contrast slider at both ends, on each surface they are drawn on.
    #[test]
    fn every_theme_can_be_read() {
        for preset in &PRESETS {
            for contrast in [0, 50, 100] {
                let theme = Theme {
                    contrast,
                    ..Theme::preset(preset)
                };
                assert_eq!(theme.problem(), None, "{} at {contrast}", theme.name);
                for high in [false, true] {
                    let t = theme.tones(high);
                    let texts = [t.fg, t.muted, t.link, t.ok, t.warn, t.bad];
                    for (i, text) in texts.into_iter().enumerate() {
                        for ground in [t.bg, t.side, t.panel, t.field] {
                            let r = ratio(text, ground);
                            assert!(r >= TEXT_CONTRAST, "{} text {i}: {r}", theme.name);
                        }
                    }
                    let pairs = [
                        (t.link, t.select),
                        (t.warn, t.warn_soft),
                        (t.bad, t.bad_soft),
                        (t.on_accent, t.accent),
                    ];
                    for (i, (text, ground)) in pairs.into_iter().enumerate() {
                        let r = ratio(text, ground);
                        assert!(r >= TEXT_CONTRAST, "{} pair {i}: {r}", theme.name);
                    }
                    for ground in [t.bg, t.side, t.panel] {
                        let r = ratio(t.focus, ground).min(ratio(t.off, ground));
                        assert!(r >= MARK_CONTRAST, "{} marks: {r}", theme.name);
                    }
                }
            }
        }
    }

    /// The two default themes are drawn with the approved colors, and a small
    /// change of a copy does not jump away from them.
    #[test]
    fn the_default_themes_look_as_designed() {
        let graphite = Appearance::default().theme(true);
        let t = graphite.tones(false);
        assert_eq!(hex_text(t.field), "#182b46");
        assert_eq!(hex_text(t.select), "#1b3355");
        assert_eq!(hex_text(t.muted), "#a8b6ca");
        assert_eq!(hex_text(t.on_accent), "#071b34");
        let light = Appearance::default().theme(false).tones(false);
        assert_eq!(hex_text(light.panel), "#ffffff");
        assert_eq!(hex_text(light.link), "#124fb6");

        let nudged = Theme {
            contrast: 52,
            ..graphite
        };
        let near = nudged.tones(false);
        for (a, b) in [
            (t.line, near.line),
            (t.field, near.field),
            (t.muted, near.muted),
        ] {
            let apart = a.iter().zip(b).map(|(a, b)| a.abs_diff(b)).max();
            assert!(apart <= Some(4), "{a:?} to {b:?}");
        }
    }

    #[test]
    fn a_built_in_theme_is_never_changed_and_a_copy_can_be() {
        let mut look = Appearance::default();
        let accent = |color| move |t: &mut Theme| t.colors[Role::Accent as usize] = color;
        look.edit(true, accent([0xff, 0x9d, 0x5c])).unwrap();
        let copy = look.theme(true);
        assert_eq!(
            (copy.name.as_str(), copy.is_builtin()),
            ("Graphite copy", false)
        );
        assert_eq!(
            preset("graphite").unwrap().color(Role::Accent),
            [0x8b, 0xbc, 0xff]
        );
        // The next change goes to the same copy.
        look.edit(true, accent([0xff, 0xaa, 0x77])).unwrap();
        assert_eq!(look.themes(true).len(), 14);

        // One that hides the text is refused; the last readable one stays.
        let before = look.clone();
        let hide = |t: &mut Theme| t.colors[Role::Text as usize] = t.color(Role::Background);
        assert!(look.edit(true, hide).is_err());
        assert_eq!(look, before);

        assert!(
            look.rename(true, "Dracula").is_err(),
            "a name of a built-in theme"
        );
        look.rename(true, "  Sunset ").unwrap();
        assert_eq!(look.theme(true).name, "Sunset");
        look.delete(true);
        assert_eq!(look.theme(true).name, "Graphite");
        assert_eq!(look.themes(true).len(), 13);
    }

    /// Dark and light keep a choice each, and System follows the OS between them.
    #[test]
    fn dark_and_light_each_remember_their_theme() {
        let mut look = Appearance::default();
        look.pick(&preset("catppuccin-mocha").unwrap());
        look.pick(&preset("paper").unwrap());
        assert_eq!(look.mode, Mode::System);
        let shown = |look: &Appearance, os| look.theme(look.is_dark(os)).name;
        assert_eq!(shown(&look, true), "Catppuccin Mocha");
        assert_eq!(shown(&look, false), "Paper");
        look.mode = Mode::Light;
        assert_eq!(shown(&look, true), "Paper");

        look.duplicate(true).unwrap();
        look.restore();
        assert_eq!(shown(&look, false), "Fabric Light");
        assert_eq!(look.themes(true).len(), 14, "own themes survive a restore");
    }

    #[test]
    fn the_choices_survive_a_restart_and_a_damaged_file_does_not_stop_the_app() {
        let home = std::env::temp_dir().join(format!("wsf-appearance-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let mut look = Appearance::default();
        look.pick(&preset("nord").unwrap());
        look.edit(true, |t| t.contrast = 80).unwrap();
        look.mode = Mode::Dark;
        look.text.size = 18;
        look.text.font = Some("Georgia".into());
        look.layout.density = Density::Roomy;
        look.layout.motion = false;
        look.save(&home).unwrap();
        let load = || Appearance::load(&home);
        assert_eq!((load().look, load().note), (look.clone(), None));

        // Single bad values fall back alone.
        let text = look.to_json();
        let odd = text
            .replace("\"size\": 18", "\"size\": 200")
            .replace("\"roomy\"", "\"huge\"")
            .replace("\"#88c0d0\"", "\"red\"");
        assert_ne!(text, odd);
        std::fs::write(home.join(FILE), &odd).unwrap();
        let Loaded {
            look: found, note, ..
        } = load();
        assert_eq!(
            (found.text.size, found.layout.density),
            (19, Density::Default)
        );
        assert_eq!(
            found.theme(true).name,
            "Graphite",
            "its own theme was damaged"
        );
        assert_eq!(found.mode, Mode::Dark);
        // The damaged theme is not lost: the file is kept, and the user is told.
        assert!(note.unwrap().contains("one of your themes"));
        let kept = |name: &str| std::fs::read_to_string(home.join(name)).unwrap();
        assert_eq!(kept("appearance.invalid.json"), odd);
        // Told once, and one copy, however often the app starts.
        assert_eq!((load().note, load().may_save), (None, true));
        assert!(!home.join("appearance.invalid-2.json").exists());

        // A file that is not one, or from a later version, is kept.
        for (bad, name) in [
            ("not json", "appearance.invalid-2.json"),
            ("{\"version\": 9}", "appearance.invalid-3.json"),
        ] {
            std::fs::write(home.join(FILE), bad).unwrap();
            let loaded = load();
            assert_eq!(loaded.look, Appearance::default());
            assert!(loaded.note.unwrap().contains(name) && loaded.may_save);
            assert_eq!(kept(name), bad);
        }
        assert_eq!(
            kept("appearance.invalid.json"),
            odd,
            "no copy replaces another"
        );
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_theme_goes_out_and_in_and_a_bad_file_changes_nothing() {
        let mut look = Appearance::default();
        look.pick(&preset("dracula").unwrap());
        look.edit(true, |t| t.contrast = 70).unwrap();
        let sent = look.theme(true);
        let file = sent.export();

        let mut other = Appearance::default();
        other.import(file.as_bytes()).unwrap();
        let got = other.theme(true);
        assert_eq!(
            (&got.name, got.contrast, got.colors),
            (&sent.name, 70, sent.colors)
        );
        assert_eq!(other.mode, Mode::Dark);
        other.import(file.as_bytes()).unwrap();
        assert_eq!(other.theme(true).name, "Dracula copy 2");

        let before = other.clone();
        let bad = [
            file.replace("#bd93f9", "url(x)"),
            file.replace("#f8f8f2", "#282a36"),
            file.replace("\"version\": 1", "\"version\": 2"),
            file.replace("70", "101"),
            file.replace("Dracula copy", &"x".repeat(41)),
            file.replace("Dracula copy", "a\\u0007"),
            format!("{file}{}", " ".repeat(MAX_THEME_FILE as usize)),
            "[]".into(),
        ];
        for data in bad {
            assert!(other.import(data.as_bytes()).is_err(), "{data}");
        }
        assert_eq!(other, before);
    }

    #[test]
    fn the_color_sliders_come_back_to_the_same_color() {
        for preset in &PRESETS {
            for color in Theme::preset(preset).colors {
                assert_eq!(from_hsv(to_hsv(color)), color);
            }
        }
        assert_eq!(parse_hex(" CBA6F7 "), Some([0xcb, 0xa6, 0xf7]));
        assert_eq!(parse_hex("#cba6f"), None);
        assert_eq!(parse_hex("#+ba6f7"), None);
    }
}
