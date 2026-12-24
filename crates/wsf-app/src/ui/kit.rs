//! The design system of the window: the colors, sizes and shapes every page
//! draws with, and the components built from them. A page names a role
//! ("secondary text", "a section title") and never a color or a font size of
//! its own, so a theme, the text size, the density, the corners and the zoom
//! reach all of them.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AccessibleAction, Animation, AnimationExt, AnyElement, AnyView, App, Bounds, BoxShadow, Canvas,
    Context, Div, ElementId, FontFallbacks, FontFeatures, FontWeight, HitboxBehavior, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Rgba, Role, ScrollHandle,
    SharedString, Size, SpringAnimation, SpringConfig, Stateful, StyleRefinement, Svg, Toggled,
    Window, canvas, div, ease_out_quint, fill, linear_color_stop, linear_gradient, point,
    prelude::*, relative, size,
};

use super::Page;
use super::icons::Icon;
use crate::appearance::{Appearance, Corners, Density, Rgb, Tones, mix, ratio};
use crate::model::Status;

thread_local! {
    static ZOOM: Cell<f32> = const { Cell::new(1.) };
}

/// A length times the interface zoom. The pages take every length through it;
/// the window itself is sized with GPUI's own `px`.
pub fn px(value: f32) -> Pixels {
    gpui::px(value * ZOOM.get())
}

/// The space between columns of a page.
const COLUMN_GAP: f32 = 28.;
/// The least width of a column with a group of rows, for [`Ui::flow`].
pub const COLUMN: f32 = 560.;
pub const MEDIUM: FontWeight = FontWeight(550.);

pub fn rgba([r, g, b]: Rgb) -> Rgba {
    let part = |c| f32::from(c) / 255.;
    Rgba {
        r: part(r),
        g: part(g),
        b: part(b),
        a: 1.,
    }
}

/// The colors by what they are for. Pages use nothing else.
#[derive(Clone, Copy)]
pub struct Theme {
    pub bg: Rgba,
    pub side: Rgba,
    /// A raised surface.
    pub card: Rgba,
    pub fg: Rgba,
    /// Secondary text.
    pub muted: Rgba,
    pub line: Rgba,
    pub hover: Rgba,
    /// Behind the selected entry of a list.
    pub select: Rgba,
    pub accent: Rgba,
    pub accent_hover: Rgba,
    pub accent_fg: Rgba,
    /// A tinted surface, for what is live.
    pub accent_soft: Rgba,
    /// The accent as text.
    pub link: Rgba,
    /// Dots and the outline on a tinted surface.
    pub grid: Rgba,
    pub focus: Rgba,
    pub ok: Rgba,
    pub warn: Rgba,
    pub warn_soft: Rgba,
    pub off: Rgba,
    /// The knob of a switch that is off.
    pub knob: Rgba,
    pub bad: Rgba,
    pub bad_soft: Rgba,
}

impl Theme {
    pub fn new(t: &Tones) -> Theme {
        Theme {
            bg: rgba(t.bg),
            side: rgba(t.side),
            card: rgba(t.panel),
            fg: rgba(t.fg),
            muted: rgba(t.muted),
            line: rgba(t.line),
            hover: rgba(t.hover),
            select: rgba(t.select),
            accent: rgba(t.accent),
            accent_hover: rgba(mix(t.accent, t.on_accent, 0.1)),
            accent_fg: rgba(t.on_accent),
            accent_soft: rgba(t.field),
            link: rgba(t.link),
            grid: rgba(t.grid),
            focus: rgba(t.focus),
            ok: rgba(t.ok),
            warn: rgba(t.warn),
            warn_soft: rgba(t.warn_soft),
            off: rgba(t.off),
            knob: match ratio([255; 3], t.off) >= 2.5 {
                true => rgba([255; 3]),
                false => rgba(t.bg),
            },
            bad: rgba(t.bad),
            bad_soft: rgba(t.bad_soft),
        }
    }
}

/// The type scale, by role. All of it follows the text size and the zoom.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Type {
    Title,
    Hero,
    Dialog,
    Heading,
    Body,
    Control,
    Small,
    Caption,
    Code,
}

/// How a text under a title reads.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Muted,
    Ok,
    Warn,
    Bad,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The one main action of a page or dialog.
    Primary,
    Normal,
    Danger,
    /// Without a frame, for actions beside a list or a title.
    Quiet,
    /// Without a frame, in the link color.
    Link,
}

pub fn eid(text: impl Into<SharedString>) -> ElementId {
    ElementId::Name(text.into())
}

/// Everything the builders need from the window and the settings.
#[derive(Clone)]
pub struct Ui {
    pub t: Theme,
    /// A dialog is open: controls behind it leave the tab order.
    pub modal: bool,
    /// The interface font, if the user picked one that is installed.
    pub font: Option<SharedString>,
    /// The font of codes and measurements.
    pub mono: SharedString,
    /// The installed fonts for Chinese, Japanese and Korean, in the order of the
    /// language.
    pub fallbacks: FontFallbacks,
    /// The window without the zoom.
    pub window: Size<f32>,
    text: f32,
    /// The width of the sidebar at the default text size.
    rail: f32,
    pub leading: f32,
    density: f32,
    corner: f32,
}

/// Fonts for codes and measurements, the first installed one is used.
pub const MONO_FONTS: [&str; 12] = [
    "Consolas",
    "Cascadia Mono",
    "SF Mono",
    "Menlo",
    "JetBrains Mono",
    "Fira Code",
    "DejaVu Sans Mono",
    "Ubuntu Mono",
    "Liberation Mono",
    "Noto Sans Mono",
    "Monaco",
    "Courier New",
];

/// Interface fonts offered beside the system's, where installed.
pub const FONTS: [&str; 14] = [
    "Segoe UI",
    "Segoe UI Variable",
    "Helvetica Neue",
    "Avenir Next",
    "Inter",
    "Noto Sans",
    "Ubuntu",
    "Cantarell",
    "DejaVu Sans",
    "Liberation Sans",
    "Arial",
    "Verdana",
    "Trebuchet MS",
    "Georgia",
];

impl Ui {
    /// `fonts`: the installed ones.
    pub fn new(
        tones: &Tones,
        look: &Appearance,
        fonts: &[String],
        viewport: Size<Pixels>,
        modal: bool,
    ) -> Ui {
        let zoom = f32::from(look.layout.zoom) / 100.;
        ZOOM.set(zoom);
        let installed = |name: &str| fonts.iter().any(|f| f == name);
        let picked = |name: &Option<String>| name.clone().filter(|name| installed(name));
        let mono = MONO_FONTS.into_iter().find(|name| installed(name));
        Ui {
            t: Theme::new(tones),
            modal,
            font: picked(&look.text.font).map(SharedString::from),
            mono: picked(&look.text.mono)
                .map_or_else(|| mono.unwrap_or("monospace").into(), SharedString::from),
            fallbacks: FontFallbacks::from_fonts(
                (crate::i18n::fonts().into_iter())
                    .filter(|name| installed(name))
                    .collect(),
            ),
            window: size(
                f32::from(viewport.width) / zoom,
                f32::from(viewport.height) / zoom,
            ),
            text: f32::from(look.text.size) / 14.,
            // Room for "Sound and camera" when it is chosen, and for longer names
            // in other languages. Those with wide characters have short names.
            rail: {
                let long = Page::ALL.map(|page| page.title().chars().count());
                let long = long.into_iter().max().unwrap_or(0) as f32;
                (214. + 7.5 * (long - 16.)).clamp(214., 264.)
            },
            leading: f32::from(look.text.leading) / 100.,
            density: match look.layout.density {
                Density::Compact => 0.66,
                Density::Default => 1.,
                Density::Roomy => 1.4,
            },
            corner: match look.layout.corners {
                Corners::Square => 1.,
                Corners::Subtle => 4.,
                Corners::Default => 8.,
                Corners::Round => 14.,
            },
        }
    }

    /// The same for the inside of a dialog, whose controls can be reached.
    pub fn in_dialog(&self) -> Ui {
        Ui {
            modal: false,
            ..self.clone()
        }
    }

    // Measures.

    pub fn narrow(&self) -> bool {
        self.window.width <= 1020.
    }

    /// A window so narrow that the sidebar shows its icons only and labels
    /// stand above what they are for.
    pub fn compact(&self) -> bool {
        self.window.width < 760. * self.text.clamp(1., 1.2)
    }

    /// A window so low that the sidebar and the pages close up.
    pub fn low(&self) -> bool {
        self.window.height <= 680.
    }

    pub fn rail_width(&self) -> f32 {
        if self.compact() {
            return 58.;
        }
        let base = if self.narrow() {
            self.rail - 6.
        } else {
            self.rail
        };
        // With large text also for the hotkey.
        base * self.text.clamp(1., 1.2)
    }

    /// The least width of a row's words, before what stands beside them goes to a
    /// line of its own.
    pub fn least_words(&self) -> Pixels {
        px(if self.compact() { 110. } else { 160. })
    }

    pub fn gutter(&self) -> f32 {
        match (self.compact(), self.narrow()) {
            (true, _) => 16.,
            (_, true) => 24.,
            _ => 32.,
        }
    }

    /// The width of a page's content: all the window has beside the sidebar.
    pub fn page_width(&self) -> f32 {
        (self.window.width - self.rail_width() - 2. * self.gutter()).max(100.)
    }

    /// How many columns of at least this width a page has room for.
    pub fn columns(&self, least: f32) -> usize {
        let fit = (self.text_room() + COLUMN_GAP) / (least + COLUMN_GAP);
        (fit as usize).clamp(1, 4)
    }

    /// Parts of a page in as many columns as fit. A part goes where the page is
    /// shortest so far; its number says about how many rows it has.
    pub fn flow(&self, least: f32, parts: Vec<(usize, Div)>) -> Div {
        let count = self.columns(least).min(parts.len()).max(1);
        let mut columns: Vec<(usize, Vec<Div>)> = (0..count).map(|_| (0, Vec::new())).collect();
        for (rows, part) in parts {
            let shortest = columns.iter_mut().min_by_key(|(filled, _)| *filled);
            if let Some((filled, column)) = shortest {
                *filled += rows + 1;
                column.push(part);
            }
        }
        let columns = columns.into_iter().map(|(_, parts)| {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.))
                .gap(px(26.))
                .children(parts)
        });
        div()
            .flex()
            .items_start()
            .gap(px(COLUMN_GAP))
            .children(columns)
    }

    /// A part of a page for [`Ui::flow`]: its title and what is under it.
    pub fn part(
        &self,
        id: impl Into<ElementId>,
        title: impl Into<SharedString>,
        body: impl IntoElement,
    ) -> Div {
        div().child(self.section(id, title).mt(px(0.))).child(body)
    }

    /// A page's width in the lengths of the default text size, for what depends
    /// on how much text fits.
    pub fn text_room(&self) -> f32 {
        self.page_width() / self.text
    }

    /// Whether two columns fit beside each other at this text size.
    pub fn wide(&self) -> bool {
        self.text_room() >= 560.
    }

    pub fn size(&self, what: Type) -> Pixels {
        let base = match what {
            Type::Title => 27.,
            Type::Hero => 23.5,
            Type::Dialog => 20.,
            Type::Heading => 17.,
            Type::Body => 14.4,
            Type::Control => 13.6,
            Type::Small => 12.9,
            Type::Caption => 11.3,
            Type::Code => 32.,
        };
        px(base * self.text)
    }

    /// Vertical space inside rows, which the density changes.
    pub fn pad(&self, value: f32) -> Pixels {
        px(value * self.density)
    }

    pub fn radius(&self) -> Pixels {
        px(self.corner)
    }

    /// The corners of a group around rows, and of panels and dialogs.
    pub fn group_radius(&self) -> Pixels {
        px(self.corner * 1.25)
    }

    pub fn panel_radius(&self) -> Pixels {
        px(self.corner * 1.6)
    }

    pub fn tabular() -> FontFeatures {
        FontFeatures(Arc::new(vec![("tnum".into(), 1)]))
    }

    /// The focus ring: the focus color inside the edge, then a gap in the
    /// page's color, so it shows on a filled button as well.
    pub fn ring(&self) -> impl FnOnce(StyleRefinement) -> StyleRefinement + use<> {
        let ring = |color: Rgba, width: f32| {
            BoxShadow::new(gpui::px(0.), gpui::px(0.), color.into())
                .spread_radius(px(width))
                .inset()
        };
        let rings = vec![ring(self.t.bg, 4.), ring(self.t.focus, 2.5)];
        move |s| s.shadow(rings)
    }

    /// Something that opens over the page fades in and rises a little. With
    /// reduced motion it is just there.
    pub fn enter(&self, id: impl Into<SharedString>, element: Stateful<Div>) -> impl IntoElement {
        let short = Animation::new(Duration::from_millis(140)).with_easing(ease_out_quint());
        element.with_animation(eid(id), short, |element, at| {
            element.opacity(at).mt(px(6. * (1. - at)))
        })
    }

    fn lift() -> Vec<BoxShadow> {
        let shade = Rgba {
            r: 0.,
            g: 0.02,
            b: 0.06,
            a: 0.38,
        };
        vec![BoxShadow::new(gpui::px(0.), px(14.), shade.into()).blur_radius(px(42.))]
    }

    /// Words under the pointer, for what shows only an icon.
    pub fn tip(&self, text: &'static str) -> impl Fn(&mut Window, &mut App) -> AnyView + use<> {
        let ui = self.clone();
        move |_, cx| {
            let ui = ui.clone();
            cx.new(|_| Tip { ui, text }).into()
        }
    }

    /// A surface above the page: a dialog, a menu, a message.
    pub fn raised(&self) -> Div {
        div()
            .bg(self.t.card)
            .border_1()
            .border_color(self.t.line)
            .rounded(self.group_radius())
            .shadow(Ui::lift())
    }

    // Text.

    pub fn heading(
        &self,
        id: impl Into<ElementId>,
        text: impl Into<SharedString>,
        level: usize,
    ) -> Stateful<Div> {
        let text = text.into();
        let size = match level {
            1 => Type::Title,
            2 => Type::Heading,
            _ => Type::Body,
        };
        div()
            .id(id)
            .role(Role::Heading)
            .aria_level(level)
            .aria_label(text.clone())
            .min_w(px(0.))
            .text_size(self.size(size))
            .line_height(relative(1.3))
            .font_weight(FontWeight::SEMIBOLD)
            .child(text)
    }

    /// The title of a part of a page.
    pub fn section(
        &self,
        id: impl Into<ElementId>,
        text: impl Into<SharedString>,
    ) -> Stateful<Div> {
        self.heading(id, text, 2).mt(px(26.)).mb(px(8.))
    }

    /// Small capitals above a group.
    pub fn cap(&self, text: &str) -> Div {
        div()
            .text_size(self.size(Type::Caption))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(self.t.muted)
            .child(text.to_uppercase())
    }

    /// Small capitals as a level 3 heading.
    pub fn label(&self, id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
        let text: SharedString = text.into();
        self.cap(&text)
            .id(id)
            .role(Role::Heading)
            .aria_level(3)
            .aria_label(text)
            .mt(px(18.))
            .mb(px(6.))
    }

    /// Text that screen readers read.
    pub fn text(&self, id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
        let text = text.into();
        div()
            .id(id)
            .role(Role::Label)
            .aria_label(text.clone())
            .child(text)
    }

    pub fn muted(&self, id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
        self.text(id, text)
            .text_size(self.size(Type::Small))
            .text_color(self.t.muted)
    }

    pub fn tone(&self, tone: Tone) -> Rgba {
        match tone {
            Tone::Muted => self.t.muted,
            Tone::Ok => self.t.ok,
            Tone::Warn => self.t.warn,
            Tone::Bad => self.t.bad,
        }
    }

    /// Title, detail and actions at the top of a page.
    pub fn header(
        &self,
        title: impl Into<SharedString>,
        detail: Option<String>,
        actions: impl IntoIterator<Item = AnyElement>,
    ) -> Div {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .min_h(px(38.))
            .mb(px(if self.low() { 12. } else { 18. }))
            .child(
                div()
                    .flex_1()
                    .min_w(px(180.))
                    .child(self.heading("page-title", title, 1))
                    .children(detail.map(|d| {
                        self.text("page-detail", d)
                            .mt(px(4.))
                            .text_color(self.t.muted)
                    })),
            )
            .children(actions)
    }

    // Icons and marks.

    pub fn icon(&self, icon: Icon, size: f32, color: Rgba) -> Svg {
        icon.draw().size(px(size)).text_color(color)
    }

    /// An icon on a tile at the start of a row; `live` tints it.
    pub fn tile(&self, icon: Icon, live: bool) -> Div {
        let (ground, color) = match live {
            true => (self.t.accent_soft, self.t.link),
            false => (self.t.side, self.t.muted),
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(36.))
            .rounded(self.radius())
            .bg(ground)
            .child(self.icon(icon, 19., color))
    }

    /// Filled for connected, an outline for offline: the shape says it too.
    pub fn dot(&self, online: bool) -> Div {
        let dot = div().flex_none().size(px(8.)).rounded_full();
        match online {
            true => dot.bg(self.t.ok),
            false => dot.border(px(1.5)).border_color(self.t.off),
        }
    }

    /// A hotkey such as `Ctrl+Alt+F12` as keys.
    pub fn keys(&self, id: impl Into<ElementId>, hotkey: &'static str) -> Stateful<Div> {
        div()
            .id(id)
            .role(Role::Label)
            .aria_label(hotkey)
            .flex()
            .flex_none()
            .flex_wrap()
            .gap(px(3.))
            .children(hotkey.split('+').map(|key| {
                div()
                    .px(px(5.))
                    .py(px(1.))
                    .rounded(px(self.corner.min(4.)))
                    .border_1()
                    .border_b_2()
                    .border_color(self.t.line)
                    .bg(self.t.card)
                    .text_color(self.t.fg)
                    .text_size(self.size(Type::Caption))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(key)
            }))
    }

    pub fn chip(&self, id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
        self.text(id, text)
            .flex_none()
            .max_w_full()
            .px(px(9.))
            .py(px(2.))
            .rounded_full()
            .text_size(self.size(Type::Small))
            .bg(self.t.accent_soft)
            .text_color(self.t.link)
    }

    /// A state in words, colored to match.
    pub fn status(&self, id: impl Into<ElementId>, status: Status) -> Stateful<Div> {
        let tone = match status {
            Status::Ok => Tone::Ok,
            Status::Missing => Tone::Warn,
            Status::Off => Tone::Muted,
        };
        self.text(id, status.word())
            .flex_none()
            .text_color(self.tone(tone))
    }

    // Controls.

    pub fn button(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        kind: Kind,
    ) -> Stateful<Div> {
        let label = label.into();
        self.frame(id, kind).aria_label(label.clone()).child(label)
    }

    /// A button with an icon before its label.
    pub fn action(
        &self,
        id: impl Into<ElementId>,
        icon: Icon,
        label: impl Into<SharedString>,
        kind: Kind,
    ) -> Stateful<Div> {
        let label = label.into();
        self.frame(id, kind)
            .aria_label(label.clone())
            .child(self.icon(icon, 17., self.ink(kind)))
            .child(label)
    }

    /// A button that shows only an icon; `label` is its accessible name.
    pub fn icon_button(
        &self,
        id: impl Into<ElementId>,
        icon: Icon,
        label: impl Into<SharedString>,
    ) -> Stateful<Div> {
        self.frame(id, Kind::Quiet)
            .aria_label(label)
            .px(px(8.))
            .child(self.icon(icon, 18., self.t.fg))
    }

    /// Marks a button that opens a menu.
    pub fn opens(&self, button: Stateful<Div>) -> Stateful<Div> {
        button.child(self.icon(Icon::Down, 14., self.t.muted))
    }

    /// A link to another page or dialog.
    pub fn more(&self, id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
        self.button(id, label, Kind::Link)
            .child(self.icon(Icon::Right, 15., self.t.link))
    }

    /// Keeps a control at its own width at the start of a line.
    pub fn alone(&self, control: Stateful<Div>) -> Div {
        div().flex().child(control)
    }

    fn ink(&self, kind: Kind) -> Rgba {
        match kind {
            Kind::Primary => self.t.accent_fg,
            Kind::Normal => self.t.fg,
            Kind::Danger => self.t.bad,
            Kind::Quiet => self.t.muted,
            Kind::Link => self.t.link,
        }
    }

    fn frame(&self, id: impl Into<ElementId>, kind: Kind) -> Stateful<Div> {
        self.face(kind)
            .id(id)
            .role(Role::Button)
            .focusable()
            .tab_stop(!self.modal)
            .active(|s| s.opacity(0.8))
            .focus_visible(self.ring())
    }

    /// How a button looks, for the button and for pictures of it.
    pub fn face(&self, kind: Kind) -> Div {
        let t = self.t;
        let clear = gpui::transparent_black();
        div()
            .flex()
            .flex_none()
            // A label longer than the place it has goes over two lines.
            .max_w_full()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .min_h(px(36.))
            .px(px(13.))
            .py(px(5.))
            .rounded(self.radius())
            .border_1()
            .cursor_pointer()
            .text_center()
            .line_height(relative(1.25))
            .text_size(self.size(Type::Control))
            .font_weight(MEDIUM)
            .text_color(self.ink(kind))
            .map(|d| match kind {
                Kind::Primary => d
                    .bg(t.accent)
                    .border_color(t.accent)
                    .hover(|s| s.bg(t.accent_hover)),
                Kind::Normal => d.bg(t.card).border_color(t.line).hover(|s| s.bg(t.hover)),
                Kind::Danger => d
                    .bg(t.card)
                    .border_color(t.line)
                    .hover(|s| s.bg(t.bad_soft)),
                Kind::Quiet | Kind::Link => {
                    d.px(px(8.)).border_color(clear).hover(|s| s.bg(t.hover))
                }
            })
    }

    /// A control that cannot be used now, with the reason for screen readers.
    /// The caller leaves its click out.
    pub fn off(&self, control: Stateful<Div>, why: impl Into<SharedString>) -> Stateful<Div> {
        control.opacity(0.5).cursor_default().aria_description(why)
    }

    /// A switch; the caller adds the click unless it is locked.
    pub fn switch(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        detail: impl Into<SharedString>,
        on: bool,
        locked: bool,
    ) -> Stateful<Div> {
        // The knob keeps its place when the switch is drawn again, and moves
        // only when the value changed. With reduced motion it jumps.
        let track = self.track(on, |knob| {
            knob.with_spring(
                "knob",
                SpringAnimation::new(SpringConfig::new(1400., 56., 1.)).to(on),
                |knob, at| knob.left(px(at.interpolate(3., 19.))),
            )
        });
        div()
            .id(id)
            .role(Role::Switch)
            .aria_label(label)
            .aria_description(detail)
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .focusable()
            .tab_stop(!self.modal)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(px(48.))
            .h(px(40.))
            .rounded(self.radius())
            .when(locked, |d| d.opacity(0.5))
            .when(!locked, |d| d.cursor_pointer())
            .focus_visible(self.ring())
            .child(track)
    }

    /// How a switch looks, for the switch and for pictures of it. `place` puts
    /// the knob at 3 for off and 19 for on.
    pub fn track<E: IntoElement>(&self, on: bool, place: impl FnOnce(Div) -> E) -> Div {
        let t = self.t;
        let knob = div()
            .absolute()
            .top(px(3.))
            .size(px(14.))
            .rounded_full()
            .bg(if on { t.accent_fg } else { t.knob });
        div()
            .relative()
            .flex_none()
            .w(px(36.))
            .h(px(20.))
            .rounded_full()
            .bg(if on { t.accent } else { t.off })
            .child(place(knob))
    }

    /// The frame of a segmented control, a radio group.
    pub fn segments(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Stateful<Div> {
        self.well().id(id).role(Role::RadioGroup).aria_label(label)
    }

    /// How the frame of a segmented control looks.
    pub fn well(&self) -> Div {
        div()
            .flex()
            .flex_wrap()
            .flex_shrink_1()
            .min_w(px(0.))
            .gap(px(4.))
            .p(px(4.))
            .rounded(self.group_radius())
            .bg(self.t.side)
    }

    /// One choice of a segmented control; the caller adds the click.
    pub fn segment(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        on: bool,
    ) -> Stateful<Div> {
        let label = label.into();
        self.option(on)
            .id(id)
            .role(Role::RadioButton)
            .aria_label(label.clone())
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .focusable()
            .tab_stop(!self.modal)
            .focus_visible(self.ring())
            .child(label)
    }

    /// How a choice of a segmented control looks.
    pub fn option(&self, on: bool) -> Div {
        let t = self.t;
        div()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .min_h(px(34.))
            .min_w(px(0.))
            .px(px(11.))
            .py(px(4.))
            .rounded(self.radius())
            .border_1()
            .cursor_pointer()
            .text_size(self.size(Type::Control))
            .font_weight(MEDIUM)
            .map(|d| {
                if on {
                    d.bg(t.card).border_color(t.link).text_color(t.link)
                } else {
                    d.border_color(t.side).hover(|s| s.bg(t.hover))
                }
            })
    }

    /// A slider with a pointer, the arrow keys (Shift for the smallest step),
    /// Page Up, Page Down, Home and End. `change` gets each value, and whether
    /// it is the last one of a movement.
    pub fn slider(
        &self,
        s: Slide,
        change: impl Fn(f32, bool, &mut App) + 'static,
    ) -> Stateful<Div> {
        let t = self.t;
        let Slide {
            id,
            label,
            value,
            range: (least, most),
            step,
            fine,
            text,
            track,
            held,
        } = s;
        let change = Rc::new(change);
        let span = (most - least).max(f32::EPSILON);
        let at = ((value - least) / span).clamp(0., 1.);
        let snap = move |v: f32, step: f32| ((v / step).round() * step).clamp(least, most);
        let bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let knob = 16.;
        let half = px(knob / 2.);
        let value_at = {
            let bounds = bounds.clone();
            move |x: Pixels| {
                let b = bounds.get();
                let room = (b.size.width - half * 2.).max(gpui::px(1.));
                snap(least + (x - b.left() - half) / room * span, step)
            }
        };
        // The pointer is followed outside the slider too, until it lets go.
        let follow = {
            let (change, value_at) = (change.clone(), value_at.clone());
            let (held, id) = (held.clone(), id.clone());
            canvas(
                move |b, _, _| bounds.set(b),
                move |_, _, window, _| {
                    let (moved, put) = (change.clone(), value_at.clone());
                    let (holds, this) = (held.clone(), id.clone());
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                        if phase.capture() && *holds.borrow() == Some(this.clone()) {
                            if e.pressed_button == Some(MouseButton::Left) {
                                moved(put(e.position.x), false, cx);
                            } else {
                                // Let go where the window did not see it: the
                                // value stays where it was last.
                                holds.take();
                                moved(value, true, cx);
                            }
                        }
                    });
                    window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                        if phase.capture() && *held.borrow() == Some(id.clone()) {
                            held.take();
                            change(value_at(e.position.x), true, cx);
                        }
                    });
                },
            )
            .absolute()
            .inset_0()
        };
        let track = match track {
            None => div()
                .bg(t.line)
                .child(div().h_full().rounded_full().w(relative(at)).bg(t.accent)),
            // The colors along the way, for the color editor.
            Some(colors) => {
                let pairs = colors.windows(2).map(|p| (p[0], p[1])).collect::<Vec<_>>();
                div()
                    .flex()
                    .overflow_hidden()
                    .children(pairs.into_iter().map(|(a, b)| {
                        div().flex_1().h_full().bg(linear_gradient(
                            90.,
                            linear_color_stop(rgba(a), 0.),
                            linear_color_stop(rgba(b), 1.),
                        ))
                    }))
            }
        };
        let (press, this) = (change.clone(), id.clone());
        let keys = change.clone();
        let (up, down) = (change.clone(), change);
        div()
            .id(eid(id.clone()))
            .debug_selector(move || format!("slider-{id}"))
            .role(Role::Slider)
            .aria_label(label)
            .aria_value(text)
            .aria_numeric_value(f64::from(value))
            .aria_min_numeric_value(f64::from(least))
            .aria_max_numeric_value(f64::from(most))
            .aria_numeric_value_step(f64::from(step))
            .on_a11y_action(AccessibleAction::Increment, move |_, _, cx| {
                up(snap(value + step, step), true, cx)
            })
            .on_a11y_action(AccessibleAction::Decrement, move |_, _, cx| {
                down(snap(value - step, step), true, cx)
            })
            .focusable()
            .tab_stop(!self.modal)
            .relative()
            .flex()
            .flex_1()
            .items_center()
            .min_w(px(90.))
            .h(px(36.))
            .px(half)
            .rounded(self.radius())
            .cursor_pointer()
            .focus_visible(self.ring())
            .on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, _, cx| {
                held.replace(Some(this.clone()));
                press(value_at(e.position.x), false, cx)
            })
            .on_key_down(move |e: &KeyDownEvent, _, cx| {
                let small = if e.keystroke.modifiers.shift {
                    fine
                } else {
                    step
                };
                let next = match e.keystroke.key.as_str() {
                    "left" | "down" => snap(value - small, small),
                    "right" | "up" => snap(value + small, small),
                    "pagedown" => snap(value - 2. * step, step),
                    "pageup" => snap(value + 2. * step, step),
                    "home" => least,
                    "end" => most,
                    _ => return,
                };
                cx.stop_propagation();
                keys(next, true, cx);
            })
            .child(track.w_full().h(px(6.)).rounded_full())
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(half)
                    .right(half)
                    .child(
                        div()
                            .absolute()
                            .top(px((36. - knob) / 2.))
                            .left(relative(at))
                            .ml(-half)
                            .size(px(knob))
                            .rounded_full()
                            .bg(t.accent)
                            .border_2()
                            .border_color(t.bg),
                    ),
            )
            .child(follow)
    }

    /// How far something is, `done` from 0 to 1.
    pub fn progress(&self, id: String, label: &str, done: f32) -> Stateful<Div> {
        let done = done.clamp(0.0, 1.0);
        div()
            .id(eid(id))
            .role(Role::ProgressIndicator)
            .aria_label(SharedString::from(label.to_string()))
            .aria_min_numeric_value(0.0)
            .aria_max_numeric_value(100.0)
            .aria_numeric_value(f64::from((done * 100.0).round()))
            .mt(px(9.))
            .h(px(5.))
            .rounded_full()
            .bg(self.t.line)
            .child(
                div()
                    .h_full()
                    .rounded_full()
                    .bg(self.t.accent)
                    .w(relative(done)),
            )
    }

    /// Lets an area scroll, with a bar at its right edge while it holds more
    /// than fits. Goes after the area's children, so the bar is above them.
    pub fn scrolls(&self, area: Stateful<Div>, scroll: &Scroll) -> Stateful<Div> {
        let (rest, lit) = (self.t.off, self.t.muted);
        // Clear of the round corners of dialogs and menus.
        let inset = self.panel_radius() / 2. + px(3.);
        let Scroll { handle, grab } = scroll.clone();
        let measured = handle.clone();
        let bar = canvas(
            move |_, window, _| {
                // From the area, because the canvas moves with what is in it.
                let area = measured.bounds();
                let most = measured.max_offset().y;
                let room = area.size.height - inset * 2.;
                let least = px(28.);
                if most < gpui::px(1.) || room <= least {
                    return None;
                }
                let long = (room * (area.size.height / (area.size.height + most))).max(least);
                let width = px(14.);
                let track = Bounds::new(
                    point(area.right() - width, area.top()),
                    size(width, area.size.height),
                );
                let hitbox = window.insert_hitbox(track, HitboxBehavior::BlockMouseExceptScroll);
                Some((hitbox, area.top() + inset, room - long, long, most))
            },
            move |_, bar, window, _| {
                let Some((hitbox, top, travel, long, most)) = bar else {
                    return;
                };
                let at = top + travel * (-handle.offset().y / most);
                let hovered = hitbox.is_hovered(window);
                let thumb = Bounds::new(point(hitbox.right() - px(9.), at), size(px(6.), long));
                let color = match hovered || grab.get().is_some() {
                    true => lit,
                    false => rest,
                };
                window.paint_quad(fill(thumb, color).corner_radii(px(3.)));

                let view = window.current_view();
                let follow = {
                    let grab = grab.clone();
                    move |y: Pixels| {
                        if let Some(held_at) = grab.get() {
                            let part = (y - held_at - top) / travel.max(gpui::px(1.));
                            let y = -most * part.clamp(0., 1.);
                            handle.set_offset(point(handle.offset().x, y));
                        }
                    }
                };
                window.on_mouse_event({
                    let (grab, follow, hitbox) = (grab.clone(), follow.clone(), hitbox.clone());
                    move |e: &MouseDownEvent, phase, window, cx| {
                        let y = e.position.y;
                        if phase.bubble()
                            && e.button == MouseButton::Left
                            && hitbox.is_hovered(window)
                        {
                            // Beside the thumb, its middle comes to the pointer.
                            let on_thumb = (at..at + long).contains(&y);
                            grab.set(Some(if on_thumb { y - at } else { long / 2. }));
                            follow(y);
                            cx.notify(view);
                        }
                    }
                });
                // The pointer is followed outside the bar too, until it lets go.
                window.on_mouse_event({
                    let grab = grab.clone();
                    move |e: &MouseMoveEvent, phase, window, cx| {
                        if !phase.capture() {
                            return;
                        }
                        if grab.get().is_some() {
                            match e.pressed_button {
                                Some(MouseButton::Left) => follow(e.position.y),
                                // Let go where the window did not see it.
                                _ => grab.set(None),
                            }
                            cx.notify(view);
                        } else if hitbox.is_hovered(window) != hovered {
                            cx.notify(view);
                        }
                    }
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase.capture() && grab.take().is_some() {
                        cx.notify(view);
                    }
                });
            },
        )
        // Without a place of its own: at the area's edge it would count as
        // content and add the padding to what scrolls.
        .absolute();
        area.overflow_y_scroll()
            .track_scroll(&scroll.handle)
            .child(bar)
    }

    // Groups and rows.

    pub fn card(&self) -> Div {
        div()
            .bg(self.t.card)
            .border_1()
            .border_color(self.t.line)
            .rounded(self.group_radius())
    }

    /// A card around rows made with [`Ui::item`].
    pub fn group(&self) -> Div {
        self.card()
            .px(px(if self.compact() { 14. } else { 20. }))
            .py(self.pad(6.))
    }

    /// A row of a group or list: an icon, words and an action, under a line
    /// unless it is the first. An action that does not fit beside the words goes
    /// under them.
    pub fn item(&self, first: bool) -> Div {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(12.))
            .gap_y(px(8.))
            .py(self.pad(13.))
            .when(!first, |d| d.border_t_1().border_color(self.t.line))
    }

    /// The title and detail of a row; they wrap instead of pushing the action
    /// out of the window.
    pub fn words(
        &self,
        id: &str,
        title: impl Into<SharedString>,
        detail: impl Into<SharedString>,
        tone: Tone,
    ) -> Div {
        let detail: SharedString = detail.into();
        div()
            .flex_1()
            .min_w(self.least_words())
            .child(
                self.text(eid(format!("{id}-title")), title)
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .when(!detail.is_empty(), |d| {
                d.child(
                    self.muted(eid(format!("{id}-detail")), detail)
                        .mt(px(1.))
                        .text_color(self.tone(tone)),
                )
            })
    }

    /// A row of a settings group: title and detail left, the control right.
    pub fn setting(
        &self,
        first: bool,
        title: impl Into<SharedString>,
        detail: impl Into<SharedString>,
        control: impl IntoElement,
    ) -> Div {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_x(px(16.))
            .gap_y(px(8.))
            .py(self.pad(13.))
            .when(!first, |d| d.border_t_1().border_color(self.t.line))
            .child(
                div()
                    .flex_1()
                    .min_w(px(220.))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title.into()))
                    .child(
                        div()
                            .mt(px(1.))
                            .text_size(self.size(Type::Small))
                            .text_color(self.t.muted)
                            .child(detail.into()),
                    ),
            )
            .child(control)
    }

    /// A row of a form: a muted label left, the control right of it.
    pub fn field(&self, label: impl Into<SharedString>, control: impl IntoElement) -> Div {
        let control = div().flex().child(control);
        self.labeled(132., label, control)
            .when(!self.compact(), |d| d.items_center())
    }

    /// A muted label of this width and what belongs to it: beside it, or under
    /// it in a compact window.
    pub fn labeled(
        &self,
        width: f32,
        label: impl Into<SharedString>,
        value: impl Styled + IntoElement,
    ) -> Div {
        let label = div().text_color(self.t.muted).child(label.into());
        match self.compact() {
            true => div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(label)
                .child(value.min_w(px(0.))),
            false => div()
                .flex()
                .gap(px(12.))
                .child(label.w(px(width)).flex_none())
                .child(value.flex_1().min_w(px(0.))),
        }
    }

    /// An explanation or a problem inside a page.
    pub fn notice(&self, id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
        self.text(id, text)
            .px(px(16.))
            .py(px(12.))
            .rounded(self.radius())
            .bg(self.t.warn_soft)
            .text_color(self.t.warn)
    }

    pub fn banner(
        &self,
        id: &str,
        text: impl Into<SharedString>,
        detail: Option<String>,
        warn: bool,
    ) -> Div {
        let t = self.t;
        let (ground, color) = match warn {
            true => (t.warn_soft, t.warn),
            false => (t.accent_soft, t.link),
        };
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(12.))
            .px(px(16.))
            .py(px(10.))
            .mb(px(14.))
            .rounded(self.radius())
            .bg(ground)
            .when(warn, |d| d.child(self.icon(Icon::Warning, 18., color)))
            .child(
                div()
                    .flex_1()
                    .min_w(px(200.))
                    .child(
                        self.text(eid(format!("{id}-text")), text)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color),
                    )
                    .children(detail.map(|detail| {
                        self.muted(eid(format!("{id}-detail")), detail)
                            .text_color(t.fg)
                    })),
            )
    }

    /// The dotted ground of the connection panel and the arrangement. With
    /// `fade` it starts behind the text and ends at full strength.
    pub fn dots(&self, fade: bool) -> Canvas<()> {
        let color = self.t.grid;
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let (step, dot) = (px(16.), px(2.));
                let mut x = step / 2.;
                while x < bounds.size.width {
                    let along = x / bounds.size.width;
                    let strength = match fade {
                        true => ((along - 0.36) / 0.42).clamp(0., 1.),
                        false => 1.,
                    };
                    let mut y = step / 2.;
                    while strength > 0. && y < bounds.size.height {
                        let color = Rgba {
                            a: 0.75 * strength,
                            ..color
                        };
                        let at = Bounds::new(bounds.origin + point(x, y), size(dot, dot));
                        window.paint_quad(fill(at, color).corner_radii(dot / 2.));
                        y += step;
                    }
                    x += step;
                }
            },
        )
        .absolute()
        .inset_0()
    }
}

struct Tip {
    ui: Ui,
    text: &'static str,
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let mut tip = self.ui.raised().px(px(10.)).py(px(5.));
        tip.text_style().font_fallbacks = Some(self.ui.fallbacks.clone());
        let tip = tip
            .text_size(self.ui.size(Type::Small))
            .text_color(self.ui.t.fg);
        let tip = tip.child(self.text);
        match &self.ui.font {
            Some(font) => tip.font_family(font.clone()),
            None => tip,
        }
    }
}

/// Where an area is scrolled to, kept by the window between frames.
#[derive(Clone, Default)]
pub struct Scroll {
    pub handle: ScrollHandle,
    /// Where the pointer holds the bar's thumb, from the thumb's top.
    grab: Rc<Cell<Option<Pixels>>>,
}

/// The ID of the slider the pointer holds, if any.
pub type Held = Rc<RefCell<Option<SharedString>>>;

/// A slider's value and how it is written.
pub struct Slide {
    pub id: SharedString,
    pub label: SharedString,
    pub value: f32,
    pub range: (f32, f32),
    pub step: f32,
    /// The step with Shift.
    pub fine: f32,
    /// The value in words.
    pub text: SharedString,
    pub track: Option<Vec<Rgb>>,
    /// The slider the pointer holds, kept by the window between frames.
    pub held: Held,
}
