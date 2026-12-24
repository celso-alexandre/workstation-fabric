//! Settings > Appearance: the themes, their colors, the text and the layout.
//! Every change shows at once in the whole app and is kept in the node home.

use std::path::PathBuf;

use gpui::{
    AnyElement, Context, Div, FontWeight, PathPromptOptions, Role, SharedString, Stateful, Toggled,
    Window, div, prelude::*, relative,
};

use super::icons::Icon;
use super::kit::{FONTS, Kind, MEDIUM, MONO_FONTS, Slide, Tone, Type, Ui, eid, px, rgba};
use super::shell::Choice;
use super::{ColorEdit, Dialog, EditFor, MainWindow, Notice, Page};
use crate::appearance::{
    Appearance, Corners, Density, LEADING, Layout, MAX_THEME_FILE, Mode, Rgb, Role as ColorRole,
    TEXT_SIZE, TextStyle, Theme, ZOOM, from_hsv, hex_text, mix, parse_hex, ratio, read_bounded,
    to_hsv,
};
use crate::field::NameText;
use crate::i18n::{self, decimal};
use crate::{model, tr};

impl MainWindow {
    pub(super) fn appearance(&self, ui: &Ui, window: &Window, cx: &Context<Self>) -> AnyElement {
        let look = self.store.read(cx).appearance.clone();
        let theme = look.theme(self.dark);
        let back = ui
            .action("appearance-back", Icon::Back, tr!("Settings"), Kind::Quiet)
            .ml(px(-8.))
            .on_click(cx.listener(|this, _, _, cx| this.go(Page::Settings, cx)));
        let restore = ui
            .action(
                "appearance-restore",
                Icon::Refresh,
                tr!("Restore defaults"),
                Kind::Quiet,
            )
            .aria_description(tr!("Your own themes stay"))
            .on_click(cx.listener(|this, _, _, cx| {
                this.color = None;
                this.change_look(true, cx, Appearance::restore);
            }));
        let colors = self.color_part(ui, &theme, window, cx);
        let text = self.text_part(ui, &look.text, cx);
        let layout = self.layout_part(ui, &look.layout, cx);
        let preview = self.preview(ui, &theme, cx);
        let three = ui.columns(400.) > 2;
        let editor = match three {
            true => div()
                .flex()
                .gap(px(28.))
                .child(div().flex_1().min_w(px(0.)).child(colors))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(text.mt(px(0.)).pt(px(0.)).border_t_0())
                        .child(layout),
                ),
            false => div().child(colors).child(text).child(layout),
        };
        let share = if three { 0.33 } else { 0.47 };
        let columns = match ui.wide() {
            true => div()
                .flex()
                .items_start()
                .gap(px(28.))
                .child(div().flex_1().min_w(px(0.)).child(editor))
                .child(div().w(relative(share)).flex_none().child(preview)),
            false => div()
                .flex()
                .flex_col()
                .gap(px(20.))
                .child(preview)
                .child(editor),
        };
        div()
            .child(div().flex().child(back))
            .child(ui.header(tr!("Appearance"), None, [restore.into_any_element()]))
            .child(self.mode_row(ui, look.mode, cx))
            .child(self.gallery(ui, &look, &theme, cx))
            .child(self.theme_bar(ui, cx))
            .child(
                columns
                    .mt(px(12.))
                    .pt(px(20.))
                    .border_t_1()
                    .border_color(ui.t.line),
            )
            .into_any_element()
    }

    fn mode_row(&self, ui: &Ui, mode: Mode, cx: &Context<Self>) -> Div {
        let choice = |to: Mode, title: &'static str, icon: Icon| {
            let on = mode == to;
            let ink = if on { ui.t.link } else { ui.t.fg };
            // The icon stands before the label.
            ui.segment(eid(format!("mode-{to:?}")), title, on)
                .debug_selector(move || format!("mode-{to:?}"))
                .flex_row_reverse()
                .child(ui.icon(icon, 15., ink))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.color = None;
                    this.name = None;
                    this.change_look(true, cx, |look| look.mode = to);
                }))
        };
        let follows = (mode == Mode::System).then(|| {
            let now = match self.dark {
                true => tr!("Dark now"),
                false => tr!("Light now"),
            };
            ui.muted("mode-now", format!("{} · {now}", tr!("Follows the system")))
        });
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(14.))
            .child(
                ui.segments("mode", tr!("Dark or light"))
                    .child(choice(Mode::Dark, tr!("Dark"), Icon::Moon))
                    .child(choice(Mode::Light, tr!("Light"), Icon::Sun))
                    .child(choice(Mode::System, tr!("System"), Icon::Display)),
            )
            .children(follows)
    }

    /// The themes of the scheme that shows, drawn as small windows.
    fn gallery(
        &self,
        ui: &Ui,
        look: &Appearance,
        picked: &Theme,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let columns = ((ui.page_width() + 10.) / 134.).clamp(3., 12.) as u16;
        let themes = look.themes(self.dark);
        let count = themes.len();
        let tiles = themes.into_iter().enumerate().map(|(i, theme)| {
            let on = theme.id == picked.id;
            let name = SharedString::from(theme.name.clone());
            let edge = if on {
                ui.t.accent
            } else {
                gpui::transparent_black().into()
            };
            div()
                .id(eid(format!("theme-{}", theme.id)))
                .debug_selector({
                    let id = theme.id.clone();
                    move || format!("theme-{id}")
                })
                .role(Role::RadioButton)
                .aria_label(name.clone())
                .aria_toggled(if on { Toggled::True } else { Toggled::False })
                .aria_position_in_set(i + 1)
                .aria_size_of_set(count)
                .focusable()
                .tab_stop(!ui.modal)
                .min_w(px(0.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .rounded(ui.radius())
                .cursor_pointer()
                .text_size(ui.size(Type::Small))
                .line_height(relative(1.25))
                .text_center()
                .map(|d| match on {
                    true => d.font_weight(FontWeight::SEMIBOLD),
                    false => d.text_color(ui.t.muted).hover(|s| s.text_color(ui.t.fg)),
                })
                .focus_visible(ui.ring())
                .on_click(cx.listener({
                    let theme = theme.clone();
                    move |this, _, _, cx| {
                        this.color = None;
                        this.name = None;
                        this.change_look(true, cx, |look| look.pick(&theme));
                    }
                }))
                .child(
                    div()
                        .p(px(2.))
                        .border_2()
                        .border_color(edge)
                        .rounded(ui.radius() + px(4.))
                        .child(thumbnail(ui, &theme, on)),
                )
                .child(div().px(px(2.)).line_clamp(2).child(name))
        });
        div()
            .id("themes")
            .role(Role::RadioGroup)
            .aria_label(tr!("Themes"))
            .grid()
            .grid_cols(columns)
            .gap_x(px(8.))
            .gap_y(px(12.))
            .mt(px(16.))
            .children(tiles)
    }

    fn theme_bar(&self, ui: &Ui, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .mt(px(12.))
            .child(
                ui.action(
                    "theme-import",
                    Icon::Receive,
                    tr!("Import theme…"),
                    Kind::Link,
                )
                .ml(px(-8.))
                .on_click(cx.listener(|this, _, _, cx| this.import_theme(cx))),
            )
            .child(
                ui.action("theme-export", Icon::Send, tr!("Export…"), Kind::Quiet)
                    .on_click(cx.listener(|this, _, _, cx| this.export_theme(cx))),
            )
            .child(div().flex_1())
            .child(
                ui.action("theme-duplicate", Icon::Copy, tr!("Duplicate"), Kind::Quiet)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let dark = this.dark;
                        this.try_look(cx, |look| look.duplicate(dark));
                    })),
            )
    }

    /// A change that can be refused; the reason is shown as an error.
    fn try_look(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Appearance) -> Result<(), &'static str>,
    ) {
        let mut result = Ok(());
        self.change_look(true, cx, |look| result = change(look));
        self.color = None;
        self.refused(result, cx);
    }

    /// The system went from dark to light or back: what was open was about the
    /// other theme.
    pub(super) fn other_scheme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.color.take().is_some() {
            self.name = None;
        }
        self.sizing = None;
        if matches!(self.dialog, Some(Dialog::RenameTheme | Dialog::DeleteTheme)) {
            self.close_dialog(window, cx);
        }
    }

    fn refused(&mut self, result: Result<(), &'static str>, cx: &mut Context<Self>) {
        if let Err(why) = result {
            self.store.update(cx, |s, cx| {
                s.notice = Some(Notice::new(
                    true,
                    format!("{} {}", tr!("{why}.", why), tr!("Nothing changed.")),
                ));
                cx.notify();
            });
        }
    }

    // Colors.

    fn color_part(&self, ui: &Ui, theme: &Theme, window: &Window, cx: &Context<Self>) -> Div {
        let own = !theme.is_builtin();
        let head = part_head(ui, "colors", tr!("Colors")).child(
            ui.muted("theme-name", theme.name.clone())
                .flex_1()
                .min_w(px(0.))
                .truncate(),
        );
        let head = head.when(own, |d| {
            d.child(
                ui.button("theme-rename", tr!("Rename"), Kind::Link)
                    .on_click(cx.listener(|this, _, window, cx| {
                        let name = this.store.read(cx).appearance.theme(this.dark).name;
                        this.color = None;
                        this.open_dialog(Dialog::RenameTheme, window, cx);
                        this.edit_text(EditFor::ThemeName, &name);
                    })),
            )
            .child(
                ui.button("theme-delete", tr!("Delete"), Kind::Link)
                    .text_color(ui.t.bad)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_dialog(Dialog::DeleteTheme, window, cx);
                    })),
            )
        });
        let grid = |roles: &[ColorRole]| {
            let swatches: Vec<_> = (roles.iter())
                .map(|role| self.swatch(ui, theme, *role, cx))
                .collect();
            div().grid().grid_cols(2).gap(px(4.)).children(swatches)
        };
        let main = [
            ColorRole::Accent,
            ColorRole::Background,
            ColorRole::Sidebar,
            ColorRole::Text,
        ];
        let status = [ColorRole::Connected, ColorRole::Warning, ColorRole::Error];
        let editing = self.color.as_ref().map(|c| c.role);
        let editor = |roles: &[ColorRole]| {
            let open = editing.is_some_and(|role| roles.contains(&role));
            open.then(|| self.color_editor(ui, window, cx))
        };
        let contrast = self.adjust(
            ui,
            "contrast",
            tr!("Contrast"),
            f32::from(theme.contrast),
            (0, 100, 5),
            |v| format!("{v:.0}"),
            cx,
            |this, value, done, cx| {
                let dark = this.dark;
                let mut result = Ok(());
                this.change_look(done, cx, |look| {
                    result = look.edit(dark, |t| t.contrast = value as u8);
                });
                this.refused(result, cx);
            },
        );
        let (more, open) = self.fold(ui, "more-colors", tr!("More colors"), cx);
        let more_editor = open.then(|| editor(&status)).flatten();
        let note = match own {
            true => tr!("Changes affect this theme only."),
            false => {
                tr!("Changing a color makes a copy of your own. The built-in theme stays.")
            }
        };
        div()
            .child(head)
            .child(grid(&main))
            .children(editor(&main))
            .child(contrast)
            .child(
                more.text_size(ui.size(Type::Control))
                    .text_color(ui.t.muted),
            )
            .when(open, |d| d.child(grid(&status)).children(more_editor))
            .child(ui.muted("copy-note", note).mt(px(4.)))
    }

    fn swatch(&self, ui: &Ui, theme: &Theme, role: ColorRole, cx: &Context<Self>) -> Stateful<Div> {
        let color = theme.color(role);
        let code = hex_text(color);
        let open = self.color.as_ref().is_some_and(|c| c.role == role);
        div()
            .id(eid(format!("color-{role:?}")))
            .debug_selector(move || format!("color-{role:?}"))
            .role(Role::Button)
            .aria_label([role.title(), &code].join(tr!("list|, ")))
            .aria_expanded(open)
            .focusable()
            .tab_stop(!ui.modal)
            .flex()
            .items_center()
            .gap(px(10.))
            .min_w(px(0.))
            .p(px(5.))
            .rounded(ui.radius())
            .cursor_pointer()
            .hover(|s| s.bg(ui.t.hover))
            .when(open, |d| d.bg(ui.t.hover))
            .focus_visible(ui.ring())
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.color.as_ref().is_some_and(|c| c.role == role) {
                    this.color = None;
                    this.name = None;
                } else {
                    this.edit_color(role, cx);
                }
                cx.notify();
            }))
            .child(
                div()
                    .flex_none()
                    .size(px(29.))
                    .rounded(ui.radius())
                    .border_1()
                    .border_color(ui.t.off)
                    .bg(rgba(color)),
            )
            .child(
                div()
                    .min_w(px(0.))
                    .line_height(relative(1.3))
                    .child(
                        div()
                            .font_weight(MEDIUM)
                            .text_size(ui.size(Type::Control))
                            .child(role.title()),
                    )
                    .child(
                        div()
                            .font_family(ui.mono.clone())
                            .text_size(ui.size(Type::Small))
                            .text_color(ui.t.muted)
                            .child(code),
                    ),
            )
    }

    pub(super) fn edit_color(&mut self, role: ColorRole, cx: &mut Context<Self>) {
        let color = self.store.read(cx).appearance.theme(self.dark).color(role);
        self.color = Some(ColorEdit {
            role,
            hsv: to_hsv(color),
            problem: None,
        });
        self.edit_text(EditFor::Color, &hex_text(color));
        cx.notify();
    }

    /// The open color: its code to type or paste, and a slider for its hue,
    /// saturation and brightness.
    fn color_editor(&self, ui: &Ui, window: &Window, cx: &Context<Self>) -> Div {
        let (Some(edit), Some(name)) = (&self.color, &self.name) else {
            return div();
        };
        let [hue, saturation, brightness] = edit.hsv;
        let hues = (0..=6)
            .map(|i| from_hsv([i as f32 * 60., 100., 100.]))
            .collect();
        let ends = |low: [f32; 3], high: [f32; 3]| vec![from_hsv(low), from_hsv(high)];
        let sliders = [
            (tr!("Hue"), hue, 359., hues),
            (
                tr!("Saturation"),
                saturation,
                100.,
                ends([hue, 0., brightness], [hue, 100., brightness]),
            ),
            (
                tr!("Brightness"),
                brightness,
                100.,
                ends([hue, saturation, 0.], [hue, saturation, 100.]),
            ),
        ];
        let title = edit.role.title();
        let sliders = sliders
            .into_iter()
            .enumerate()
            .map(|(i, (label, value, most, track))| {
                let number = format!("{value:.0}");
                let text = match i {
                    0 => tr!("{n}°", n = number),
                    _ => tr!("{n}%", n = number),
                };
                let slide = Slide {
                    id: format!("hsv-{i}").into(),
                    label: i18n::labeled(label, title).into(),
                    value,
                    range: (0., most),
                    step: if i == 0 { 2. } else { 1. },
                    fine: 1.,
                    text: text.clone().into(),
                    track: Some(track),
                    held: self.held.clone(),
                };
                let slider = self.slider(ui, slide, cx, move |this, value, done, cx| {
                    let Some(edit) = this.color.as_mut() else {
                        return;
                    };
                    edit.hsv[i] = value;
                    let color = from_hsv(edit.hsv);
                    if let Some(name) = this.name.as_mut().filter(|n| n.name_for == EditFor::Color)
                    {
                        name.text = NameText::with_limit(&hex_text(color), 7);
                    }
                    this.set_color(color, done, cx);
                });
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .w(px(100.))
                            .flex_none()
                            .text_color(ui.t.muted)
                            .child(label),
                    )
                    .child(slider)
                    .child(div().w(px(40.)).flex_none().text_right().child(text))
            });
        let problem = edit.problem.map(|why| {
            ui.notice(
                "color-problem",
                format!(
                    "{} {}",
                    tr!("{why}.", why),
                    tr!("The last readable color stays.")
                ),
            )
            .mt(px(8.))
        });
        ui.card()
            .p(px(14.))
            .mt(px(8.))
            .text_size(ui.size(Type::Control))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .mb(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(
                        self.name_field(ui, "color-code", name, window, cx)
                            .font_family(ui.mono.clone()),
                    )
                    .child(ui.button("color-done", tr!("Done"), Kind::Quiet).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.color = None;
                            this.name = None;
                            cx.notify();
                        }),
                    )),
            )
            .children(sliders)
            .children(problem)
    }

    /// Uses a color, or says why not. The theme keeps its last readable one.
    fn set_color(&mut self, color: Rgb, done: bool, cx: &mut Context<Self>) {
        let Some(role) = self.color.as_ref().map(|c| c.role) else {
            return;
        };
        let dark = self.dark;
        let mut result = Ok(());
        self.change_look(done, cx, |look| {
            result = look.edit(dark, |t| t.colors[role as usize] = color);
        });
        if let Some(edit) = self.color.as_mut() {
            edit.problem = result.err();
        }
    }

    /// The typed code, as soon as it is a whole one.
    pub(super) fn apply_typed_color(&mut self, cx: &mut Context<Self>) {
        let typed = self.name.as_ref().filter(|n| n.name_for == EditFor::Color);
        let Some(color) = typed.and_then(|n| parse_hex(&n.text.text)) else {
            return;
        };
        if let Some(edit) = self.color.as_mut() {
            edit.hsv = to_hsv(color);
        }
        self.set_color(color, true, cx);
    }

    // Text and layout.

    fn text_part(&self, ui: &Ui, text: &TextStyle, cx: &Context<Self>) -> Div {
        let font = self.font_menu(
            ui,
            "font",
            tr!("Interface font"),
            &FONTS,
            &text.font,
            cx,
            |t, f| {
                t.font = f;
            },
        );
        let mono = self.font_menu(
            ui,
            "mono",
            tr!("Diagnostics font"),
            &MONO_FONTS,
            &text.mono,
            cx,
            |t, f| {
                t.mono = f;
            },
        );
        let size = self.adjust(
            ui,
            "text-size",
            tr!("Text size"),
            f32::from(text.size),
            TEXT_SIZE,
            |v| tr!("{n} px", n = format!("{v:.0}")),
            cx,
            |this, value, done, cx| {
                // While it moves, the text under the pointer must stay put.
                this.sizing = (!done).then_some(("text-size", value));
                if done {
                    this.change_look(true, cx, |look| look.text.size = value as u8);
                }
            },
        );
        let leading = self.adjust(
            ui,
            "leading",
            tr!("Line spacing"),
            f32::from(text.leading),
            LEADING,
            |v| tr!("{n}%", n = format!("{v:.0}")),
            cx,
            |this, value, done, cx| {
                this.sizing = (!done).then_some(("leading", value));
                if done {
                    this.change_look(true, cx, |look| look.text.leading = value as u8);
                }
            },
        );
        let reset = ui
            .button("text-reset", tr!("Reset"), Kind::Link)
            .aria_label(tr!("Reset the text"))
            .on_click(cx.listener(|this, _, _, cx| {
                this.change_look(true, cx, |look| look.text = TextStyle::default());
            }));
        part(ui)
            .child(
                part_head(ui, "text", tr!("Text"))
                    .child(div().flex_1())
                    .child(reset),
            )
            .child(font)
            .child(mono)
            .child(size)
            .child(leading)
    }

    fn layout_part(&self, ui: &Ui, layout: &Layout, cx: &Context<Self>) -> Div {
        let densities = [
            (Density::Compact, tr!("density|Compact")),
            (Density::Default, tr!("density|Default")),
            (Density::Roomy, tr!("density|Roomy")),
        ];
        let density = ui
            .segments("density", tr!("Density"))
            .children(densities.map(|(to, title)| {
                ui.segment(eid(format!("density-{to:?}")), title, layout.density == to)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.change_look(true, cx, |look| look.layout.density = to);
                    }))
            }));
        let shapes = [
            (Corners::Square, tr!("corners|Square")),
            (Corners::Subtle, tr!("corners|Subtle")),
            (Corners::Default, tr!("corners|Default")),
            (Corners::Round, tr!("corners|Round")),
        ];
        let corners = ui
            .segments("corners", tr!("Corners"))
            .children(shapes.map(|(to, title)| {
                ui.segment(eid(format!("corners-{to:?}")), title, layout.corners == to)
                    .px(px(9.))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.change_look(true, cx, |look| look.layout.corners = to);
                    }))
            }));
        let zoom = self.adjust(
            ui,
            "zoom",
            tr!("Zoom"),
            f32::from(layout.zoom),
            ZOOM,
            |v| tr!("{n}%", n = format!("{v:.0}")),
            cx,
            |this, value, done, cx| {
                this.sizing = (!done).then_some(("zoom", value));
                if done {
                    this.change_look(true, cx, |look| look.layout.zoom = value as u8);
                }
            },
        );
        let reduced = self.store.read(cx).system.reduced_motion;
        let motion_note = match reduced {
            true => tr!("The system asks for reduced motion, so nothing moves."),
            false => tr!("The reduced motion setting of the system goes first."),
        };
        let motion = ui
            .switch(
                "motion",
                tr!("Animations"),
                motion_note,
                layout.motion && !reduced,
                reduced,
            )
            .when(!reduced, |d| {
                d.on_click(cx.listener(|this, _, _, cx| {
                    this.change_look(true, cx, |look| look.layout.motion = !look.layout.motion);
                }))
            });
        let reset = ui
            .button("layout-reset", tr!("Reset"), Kind::Link)
            .aria_label(tr!("Reset the layout"))
            .on_click(cx.listener(|this, _, _, cx| {
                this.change_look(true, cx, |look| look.layout = Layout::default());
            }));
        part(ui)
            .child(
                part_head(ui, "layout", tr!("Layout"))
                    .child(div().flex_1())
                    .child(reset),
            )
            .child(line(ui, tr!("Density"), density))
            .child(line(ui, tr!("Corners"), corners))
            .child(zoom)
            .child(line(ui, tr!("Animations"), motion))
            .child(ui.muted("motion-note", motion_note))
    }

    /// A label, a slider and its value in words.
    #[allow(clippy::too_many_arguments)]
    fn adjust(
        &self,
        ui: &Ui,
        id: &'static str,
        label: &'static str,
        value: f32,
        (least, most, step): (u8, u8, u8),
        text: impl Fn(f32) -> String,
        cx: &Context<Self>,
        change: impl Fn(&mut Self, f32, bool, &mut Context<Self>) + 'static,
    ) -> Div {
        // The value under the pointer, for what applies when it lets go.
        let value = match self.sizing {
            Some((moving, at)) if moving == id => at,
            _ => value,
        };
        let text = SharedString::from(text(value));
        let slide = Slide {
            id: id.into(),
            label: label.into(),
            value,
            range: (f32::from(least), f32::from(most)),
            step: f32::from(step),
            fine: 1.,
            text: text.clone(),
            track: None,
            held: self.held.clone(),
        };
        let slider = self.slider(ui, slide, cx, change);
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .min_h(px(42.))
            .text_size(ui.size(Type::Control))
            .child(
                div()
                    .flex_none()
                    .w(px(120.))
                    .font_weight(MEDIUM)
                    .child(label),
            )
            .child(slider)
            .child(
                div()
                    .flex_none()
                    .min_w(px(48.))
                    .whitespace_nowrap()
                    .text_right()
                    .font_family(ui.mono.clone())
                    .text_size(ui.size(Type::Small))
                    .text_color(ui.t.muted)
                    .child(text),
            )
    }

    /// The installed ones of `offered`, and the system's own choice.
    #[allow(clippy::too_many_arguments)]
    fn font_menu(
        &self,
        ui: &Ui,
        id: &'static str,
        label: &'static str,
        offered: &[&'static str],
        picked: &Option<String>,
        cx: &Context<Self>,
        set: fn(&mut TextStyle, Option<String>),
    ) -> Div {
        let installed = |name: &str| self.fonts.iter().any(|f| f == name);
        let here = picked.clone().filter(|name| installed(name));
        let automatic = if id == "mono" {
            ui.mono.to_string()
        } else {
            tr!("System").into()
        };
        let shown = here.clone().unwrap_or(automatic);
        let choice = |title: String, font: Option<String>| {
            let on = font == here;
            Choice::new(title, move |this: &mut Self, _, cx| {
                let font = font.clone();
                this.change_look(true, cx, |look| set(&mut look.text, font));
            })
            .picked(on)
        };
        let first = match id {
            "mono" => tr!("Automatic"),
            _ => tr!("System"),
        };
        let named = offered.iter().filter(|name| installed(name));
        let choices = std::iter::once(choice(first.into(), None))
            .chain(named.map(|name| choice(name.to_string(), Some(name.to_string()))))
            .collect();
        let button = ui
            .button(eid(format!("{id}-pick")), shown.clone(), Kind::Normal)
            .aria_label(i18n::labeled(label, &shown));
        let button = ui.opens(button);
        line(ui, label, self.menu(ui, id, button, true, choices, cx))
    }

    // The preview.

    /// The app's own components with sample data. Nothing in it does anything.
    fn preview(&self, ui: &Ui, theme: &Theme, cx: &Context<Self>) -> Div {
        // Out of the tab order: there is nothing to press.
        let mut still = ui.clone();
        still.modal = true;
        let t = ui.t;
        let contrast = ratio(
            theme.color(ColorRole::Text),
            theme.color(ColorRole::Background),
        );
        let device = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(12.))
            .child(ui.tile(Icon::Laptop, true).size(px(42.)))
            .child(
                div()
                    .flex_1()
                    .min_w(ui.least_words())
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Laptop"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .text_size(ui.size(Type::Small))
                            .text_color(t.muted)
                            .child(ui.dot(true))
                            .child(tr!("Connected")),
                    ),
            )
            .child(
                still
                    .button("sample-button", tr!("View"), Kind::Primary)
                    .cursor_default(),
            );
        let file = div()
            .py(ui.pad(13.))
            .my(ui.pad(13.))
            .border_t_1()
            .border_b_1()
            .border_color(t.line)
            .child(
                div()
                    .flex()
                    .justify_between()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("holiday.mov")
                    .child(div().text_color(t.link).child(tr!("{n}%", n = 35))),
            )
            .child(
                div()
                    .text_size(ui.size(Type::Small))
                    .text_color(t.muted)
                    .child(tr!("Receiving from {name}", name = "Laptop")),
            )
            .child(ui.progress("sample-progress".into(), tr!("Sample transfer"), 0.35));
        let share = div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr!("Share clipboard")),
                    )
                    .child(
                        div()
                            .text_size(ui.size(Type::Small))
                            .text_color(t.muted)
                            .child(tr!("Both directions")),
                    ),
            )
            .child(
                still
                    .switch(
                        "sample-switch",
                        tr!("Sample switch"),
                        tr!("Does nothing"),
                        true,
                        false,
                    )
                    .cursor_default(),
            );
        let state = |icon: Icon, tone: Tone, text: &'static str| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(ui.size(Type::Control))
                .text_color(ui.tone(tone))
                .child(ui.icon(icon, 16., ui.tone(tone)))
                .child(text)
        };
        let sample = div()
            .id("preview")
            .role(Role::Group)
            .aria_label(tr!("Preview of the theme with sample data"))
            .p(px(16.))
            .my(px(12.))
            .rounded(ui.group_radius())
            .border_1()
            .border_color(t.line)
            .bg(t.bg)
            .child(device)
            .child(file)
            .child(share);
        div()
            .p(px(18.))
            .rounded(ui.panel_radius())
            .border_1()
            .border_color(t.line)
            .bg(t.side)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(ui.cap(tr!("Live preview")))
                    .child(
                        ui.muted(
                            "contrast-ratio",
                            tr!("{ratio}:1 text", ratio = decimal(contrast.into(), 1)),
                        )
                        .font_family(ui.mono.clone()),
                    ),
            )
            .child(sample)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(state(Icon::Warning, Tone::Warn, tr!("Microphone live")))
                    .child(state(Icon::Close, Tone::Bad, tr!("File not sent"))),
            )
            .child(
                ui.muted(
                    "sample-numbers",
                    format!(
                        "2560 × 1440 · {} · {}",
                        tr!("{n} Hz", n = 60),
                        model::rtt_label(2.7)
                    ),
                )
                .font_family(ui.mono.clone())
                .mt(px(9.)),
            )
            .child(
                div()
                    .mt(px(12.))
                    .pt(px(6.))
                    .border_t_1()
                    .border_color(t.line)
                    .child(
                        div().flex().child(
                            ui.more("see-devices", tr!("See the theme on Devices"))
                                .ml(px(-8.))
                                .on_click(cx.listener(|this, _, _, cx| this.go(Page::Devices, cx))),
                        ),
                    ),
            )
    }

    // Theme files, and the dialogs about a theme.

    fn import_theme(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr!("Import").into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let read = async move { read_bounded(&path, MAX_THEME_FILE) };
            let data = cx.background_executor().spawn(read).await;
            let _ = this.update(cx, |this, cx| {
                this.try_look(cx, |look| match &data {
                    Ok(data) => look.import(data),
                    Err(_) => Err(tr!("The file cannot be read or is too large for a theme")),
                });
            });
        })
        .detach();
    }

    fn export_theme(&mut self, cx: &mut Context<Self>) {
        let theme = self.store.read(cx).appearance.theme(self.dark);
        // A name can have characters that no file name takes.
        let plain = |c: char| {
            if c.is_alphanumeric() || " -_".contains(c) {
                c
            } else {
                '_'
            }
        };
        let file = format!(
            "{}.wsf-theme.json",
            theme.name.chars().map(plain).collect::<String>()
        );
        let folder = wsf_platform::files::downloads_dir().unwrap_or_else(|| PathBuf::from("."));
        let chosen = cx.prompt_for_new_path(&folder, Some(&file));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = chosen.await else {
                return;
            };
            let write = async move { std::fs::write(&path, theme.export()).map(|()| path) };
            let written = cx.background_executor().spawn(write).await;
            let _ = this.update(cx, |this, cx| {
                this.store.update(cx, |s, cx| {
                    s.notice = Some(match written {
                        Ok(path) => {
                            let path = path.display();
                            Notice::new(false, tr!("Exported the theme to {path}", path))
                        }
                        Err(e) => Notice::new(true, tr!("Cannot write the theme: {why}.", why = e)),
                    });
                    cx.notify();
                });
            });
        })
        .detach();
    }

    pub(super) fn rename_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.name.as_ref().map(|n| n.text.text.clone()) else {
            return;
        };
        let dark = self.dark;
        let mut result = Ok(());
        self.change_look(true, cx, |look| result = look.rename(dark, &name));
        match result {
            Ok(()) => self.close_dialog(window, cx),
            Err(why) => {
                if let Some(name) = self.name.as_mut() {
                    name.error = Some(why);
                }
            }
        }
    }

    pub(super) fn rename_theme_dialog(
        &self,
        ui: &Ui,
        window: &Window,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        self.frame(ui, tr!("Rename theme"), 520., cx)
            .child(self.name_row(ui, "theme-name-field", tr!("Rename"), true, window, cx))
    }

    pub(super) fn delete_theme_dialog(&self, ui: &Ui, cx: &Context<Self>) -> Stateful<Div> {
        let name = self.store.read(cx).appearance.theme(self.dark).name;
        let text = tr!("The built-in themes stay. Export it first to keep a copy.").to_string();
        let action = (tr!("Cancel"), tr!("Delete"), Kind::Danger);
        self.question(
            ui,
            tr!("Delete {name}?", name),
            text,
            action,
            cx,
            |this, cx| {
                let dark = this.dark;
                this.color = None;
                this.change_look(true, cx, |look| look.delete(dark));
            },
        )
    }
}

/// A part of the editor under a line.
fn part(ui: &Ui) -> Div {
    div()
        .mt(px(16.))
        .pt(px(14.))
        .border_t_1()
        .border_color(ui.t.line)
}

fn part_head(ui: &Ui, id: &'static str, title: &'static str) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .min_h(px(36.))
        .mb(px(4.))
        .child(ui.heading(id, title, 2).flex_none())
}

/// A label left and its control right.
fn line(ui: &Ui, label: &'static str, control: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(10.))
        .min_h(px(46.))
        .text_size(ui.size(Type::Control))
        .child(div().font_weight(MEDIUM).child(label))
        .child(control)
}

/// A theme as a small window: the sidebar, a title, a live panel, its text and
/// its status colors.
fn thumbnail(ui: &Ui, theme: &Theme, picked: bool) -> Div {
    let color = |role| theme.color(role);
    let (bg, text) = (color(ColorRole::Background), color(ColorRole::Text));
    let accent = color(ColorRole::Accent);
    let side = color(ColorRole::Sidebar);
    let bar = |x: f32, y: f32, w: f32, h: f32, color: Rgb| {
        div()
            .absolute()
            .left(relative(x / 130.))
            .top(relative(y / 64.))
            .w(relative(w / 130.))
            .h(relative(h / 64.))
            .rounded_full()
            .bg(rgba(color))
    };
    let faint = mix(side, text, 0.45);
    let soft = mix(bg, text, 0.65);
    let tones = theme.tones(false);
    div()
        .relative()
        .w_full()
        .aspect_ratio(2.05)
        .overflow_hidden()
        .rounded(ui.radius())
        .border_1()
        .border_color(ui.t.line)
        .bg(rgba(bg))
        .child(bar(0., 0., 34., 64., side).rounded_none())
        .child(bar(6., 8., 15., 4., accent))
        .child(bar(7., 18., 19., 3., faint))
        .child(bar(7., 26., 13., 3., faint))
        .child(bar(7., 34., 16., 3., faint))
        .child(bar(42., 9., 36., 4., text))
        .child(bar(42., 21., 78., 18., tones.field).rounded(px(3.)))
        .child(bar(48., 27., 22., 5., accent))
        .child(bar(107., 27., 6., 6., color(ColorRole::Connected)))
        .child(bar(42., 46., 30., 3., soft))
        .child(bar(42., 53., 18., 3., soft))
        .child(bar(80., 46., 20., 3., color(ColorRole::Warning)))
        .child(bar(105., 52., 15., 6., accent))
        .when(picked, |d| {
            d.child(
                div()
                    .absolute()
                    .top(px(4.))
                    .right(px(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(18.))
                    .rounded_full()
                    .bg(ui.t.accent)
                    .child(ui.icon(Icon::Check, 12., ui.t.accent_fg)),
            )
        })
}
