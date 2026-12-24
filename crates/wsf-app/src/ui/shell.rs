//! The window around a page: the sidebar, the banners above the page, the
//! messages at its foot, dialogs, menus and the parts of pages that fold.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    Anchor, AnyElement, Bounds, Context, Div, FocusHandle, FontWeight, KeyDownEvent,
    MouseDownEvent, Pixels, Role, SharedString, Stateful, Window, anchored, canvas, deferred, div,
    img, prelude::*, relative, rgba,
};
use wsf_core::DeviceId;
use wsf_core::control::{PeerInfo, Snapshot};

use super::art;
use super::icons::Icon;
use super::kit::{Kind, MEDIUM, Scroll, Slide, Tone, Type, Ui, eid, px};
use super::{FocusNext, FocusPrev, MainWindow, Page, on_run};
use crate::bridge::{ServiceState, ToService};
use crate::model::{self, Command};
use crate::{i18n, tr, trn};

pub type Act = Rc<dyn Fn(&mut MainWindow, &mut Window, &mut Context<MainWindow>)>;

/// An entry of a menu.
pub struct Choice {
    pub label: SharedString,
    /// Whether it is the current one, for a menu that picks one of several.
    pub on: Option<bool>,
    pub danger: bool,
    pub act: Act,
}

impl Choice {
    pub fn new(
        label: impl Into<SharedString>,
        act: impl Fn(&mut MainWindow, &mut Window, &mut Context<MainWindow>) + 'static,
    ) -> Choice {
        Choice {
            label: label.into(),
            on: None,
            danger: false,
            act: Rc::new(act),
        }
    }

    pub fn picked(self, on: bool) -> Choice {
        Choice {
            on: Some(on),
            ..self
        }
    }

    pub fn danger(self) -> Choice {
        Choice {
            danger: true,
            ..self
        }
    }
}

/// The open menu: which one, and the entry the arrow keys are on.
pub struct OpenMenu {
    pub id: SharedString,
    pub at: usize,
    pub opener: Option<FocusHandle>,
    pub scroll: Scroll,
}

/// The icon of a page in the sidebar.
fn page_icon(page: Page) -> Icon {
    match page {
        Page::Devices => Icon::Devices,
        Page::Clipboard => Icon::Clipboard,
        Page::Arrangement => Icon::Arrangement,
        Page::Displays => Icon::Display,
        Page::Sound => Icon::Sound,
        Page::KeyMaps => Icon::Keyboard,
        Page::Contexts => Icon::Layers,
        Page::Guide => Icon::Help,
        Page::Diagnostics => Icon::Pulse,
        Page::Settings | Page::Appearance => Icon::Sliders,
    }
}

/// A paired device's icon: a laptop where the name says so.
pub fn device_icon(name: &str) -> Icon {
    let name = name.to_lowercase();
    let laptop = ["book", "laptop", "notebook", "thinkpad", "zenbook"];
    match laptop.iter().any(|word| name.contains(word)) {
        true => Icon::Laptop,
        false => Icon::Tower,
    }
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_name) {
            window.focus(&self.name_focus, cx);
        }
        self.tick_if_needed(cx);
        self.poll_if_needed(cx);
        let dark = self.is_dark(window, cx);
        if std::mem::replace(&mut self.dark, dark) != dark {
            self.other_scheme(window, cx);
        }
        let store = self.store.read(cx);
        let prompt = store.prompt().cloned();
        let look = &store.appearance;
        let tones = look.theme(dark).tones(store.system.high_contrast);
        let modal = prompt.is_some() || self.dialog.is_some();
        let ui = Ui::new(&tones, look, &self.fonts, window.viewport_size(), modal);
        let still = !look.layout.motion || store.system.reduced_motion;
        cx.set_reduce_motion(still);
        let t = ui.t;
        let page = match self.page {
            Page::Devices => self.devices(&ui, cx),
            Page::Clipboard => self.clipboard(&ui, cx),
            Page::Arrangement => self.arrangement(&ui, cx),
            Page::Displays => self.displays(&ui, cx),
            Page::Sound => self.sound(&ui, cx),
            Page::KeyMaps => self.keymaps(&ui, cx),
            Page::Contexts => self.contexts(&ui, window, cx),
            Page::Guide => self.guide(&ui, cx),
            Page::Diagnostics => self.diagnostics(&ui, cx),
            Page::Settings => self.settings(&ui, cx),
            Page::Appearance => self.appearance(&ui, window, cx),
        };
        let (messages, count) = self.messages(&ui, cx);
        let content = div()
            .id("content")
            .w_full()
            .flex_1()
            .min_h(px(0.))
            .px(px(ui.gutter()))
            .pt(px(if ui.low() { 20. } else { 28. }))
            // Room to scroll the page's end out from under the messages.
            .pb(px(36. + 58. * count as f32))
            .child(div().debug_selector(|| "page".into()).child(page));
        let content = ui.scrolls(content, &self.scroll);
        // Above the scrolling page, so a problem is seen wherever one reads.
        let banners = self.banners(&ui, cx);
        let banners = (!banners.is_empty()).then(|| {
            let banners = div()
                .id("banners")
                .flex_none()
                // Many of them scroll instead of pushing the page away.
                .max_h(relative(0.45))
                .px(px(ui.gutter()))
                .pt(px(14.))
                .children(banners);
            ui.scrolls(banners, &self.banner_scroll)
        });
        let dialog = match &prompt {
            Some(prompt) => Some(self.pairing_dialog(&ui.in_dialog(), prompt, cx)),
            None => self.open_dialog_element(&ui.in_dialog(), window, cx),
        };
        let mut root = div()
            .id("root")
            .role(Role::Application)
            .aria_label("Workstation Fabric")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &FocusNext, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &FocusPrev, window, cx| window.focus_prev(cx)))
            .relative()
            .size_full()
            .flex()
            .bg(t.bg)
            .text_color(t.fg)
            .text_size(ui.size(Type::Body))
            .line_height(relative(ui.leading))
            .font_features(Ui::tabular());
        root.text_style().font_fallbacks = Some(ui.fallbacks.clone());
        if let Some(font) = &ui.font {
            root = root.font_family(font.clone());
        }
        root.child(self.rail(&ui, cx))
            .child(
                div()
                    // Without it the column is as wide as its widest content and
                    // runs past the window's right edge.
                    .min_w(px(0.))
                    .flex_1()
                    .h_full()
                    .relative()
                    .flex()
                    .flex_col()
                    .children(banners)
                    .child(content)
                    .child(messages),
            )
            .children(dialog)
    }
}

impl MainWindow {
    fn rail(&self, ui: &Ui, cx: &Context<Self>) -> impl IntoElement + use<> {
        let t = ui.t;
        let store = self.store.read(cx);
        let os = std::env::consts::OS;
        let me = store.snapshot.as_ref().map(|s| {
            let kind = model::device_kind(os);
            let platform = model::platform_label(&s.device.platform);
            (
                s.device.name.clone(),
                format!("{} · {platform}", tr!("This {kind}", kind)),
            )
        });
        let moving = store.live().is_some_and(model::files_running);
        let low = ui.low();
        let compact = ui.compact();
        let shown = match self.page {
            Page::Appearance => Page::Settings,
            page => page,
        };
        let item = |page: Page| {
            let on = shown == page;
            let ink = if on { t.link } else { t.muted };
            div()
                .id(eid(format!("rail-{}", page.slug())))
                .debug_selector(move || format!("rail-{}", page.slug()))
                .role(Role::Tab)
                .aria_label(page.title())
                .aria_selected(on)
                .focusable()
                .tab_stop(!ui.modal)
                .flex()
                .items_center()
                .gap(px(12.))
                .min_h(px(if low { 33. } else { 37. }))
                .px(px(if compact { 10. } else { 11. }))
                .rounded(ui.radius())
                .cursor_pointer()
                .font_weight(if on {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .focus_visible(ui.ring())
                .map(|d| match on {
                    true => d.bg(t.select).text_color(t.link),
                    false => d.hover(|s| s.bg(t.hover)),
                })
                .on_click(cx.listener(move |this, _, _, cx| this.go(page, cx)))
                .child(ui.icon(page_icon(page), 18., ink))
                .map(|d| match compact {
                    // Without its words an icon says them under the pointer.
                    true => d.relative().tooltip(ui.tip(page.title())),
                    false => d.child(div().flex_1().min_w(px(0.)).child(page.title())),
                })
                .when(page == Page::Clipboard && moving, |d| {
                    let dot = ui.dot(true);
                    d.aria_description(tr!("A file is on its way"))
                        .child(match compact {
                            true => dot.absolute().top(px(5.)).right(px(4.)),
                            false => dot,
                        })
                })
        };
        let (system, workspace): (Vec<Page>, Vec<Page>) = (Page::ALL.into_iter())
            .partition(|p| matches!(p, Page::Guide | Page::Diagnostics | Page::Settings));
        let group = |title: &str| {
            let room = px(if low { 9. } else { 18. });
            match compact {
                true => div().h(room).flex_none(),
                false => ui
                    .cap(title)
                    .mx(px(12.))
                    .mt(room)
                    .mb(px(if low { 3. } else { 6. })),
            }
        };
        let brand = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(11.))
            .px(px(if compact { 3. } else { 8. }))
            .child(
                img(app_icon())
                    .flex_none()
                    .size(px(if low || compact { 32. } else { 37. })),
            )
            .when(!compact, |d| {
                d.child(
                    div()
                        .line_height(relative(1.2))
                        .font_weight(FontWeight::BOLD)
                        .child("Workstation")
                        .child("Fabric"),
                )
            });
        let rail = div()
            .id("rail")
            .role(Role::TabList)
            .aria_label(tr!("Pages"))
            .flex_none()
            .w(px(ui.rail_width()))
            .h_full()
            .flex()
            .flex_col()
            .px(px(if compact { 10. } else { 12. }))
            .pt(px(if low { 12. } else { 18. }))
            .pb(px(8.))
            .bg(t.side)
            .border_r_1()
            .border_color(t.line)
            .child(brand)
            .child(group(tr!("Workspace")))
            .children(workspace.into_iter().map(&item))
            .child(group(tr!("System")))
            .children(system.into_iter().map(&item))
            .child(div().flex_1().min_h(px(10.)))
            .when_some(me.filter(|_| !compact), |d, (name, about)| {
                d.child(
                    div()
                        .px(px(9.))
                        .pb(px(if low { 8. } else { 12. }))
                        .text_size(ui.size(Type::Small))
                        .text_color(t.muted)
                        .child(tr!("Emergency release"))
                        .child(ui.keys("rail-hotkey", model::hotkey(os)).mt(px(5.))),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(9.))
                        .py(px(if low { 7. } else { 12. }))
                        .border_t_1()
                        .border_color(t.line)
                        .child(ui.icon(Icon::Display, 22., t.fg))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .child(
                                    ui.text("me-name", name)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .line_clamp(2),
                                )
                                .child(ui.muted("me-about", about)),
                        ),
                )
            });
        ui.scrolls(rail, &self.rail_scroll)
    }

    /// What stays above the page until it is dealt with: the state of the
    /// service, another device in control, and errors.
    fn banners(&self, ui: &Ui, cx: &Context<Self>) -> Vec<AnyElement> {
        let store = self.store.read(cx);
        let bridge = store.bridge.clone();
        let send = |msg: ToService| {
            let bridge = bridge.clone();
            move |_: &gpui::ClickEvent, _: &mut Window, _: &mut gpui::App| bridge.send(msg.clone())
        };
        // The Devices page says these two itself, in its own place.
        let quiet = self.page == Page::Devices;
        let mut banners = Vec::new();
        let mut key_problem = None;
        match &store.state {
            ServiceState::Connected => {}
            // Built last: its buttons need the context the store borrows.
            ServiceState::KeyProblem(line) => key_problem = Some(line.clone()),
            ServiceState::Connecting if quiet => {}
            ServiceState::Stopped(_) if quiet => {}
            ServiceState::Connecting => {
                let text = tr!("Connecting to the background service…");
                banners.push(
                    ui.banner("connecting", text, None, false)
                        .into_any_element(),
                );
            }
            ServiceState::Stopped(reason) => {
                let title = tr!("The background service stopped");
                banners.push(
                    ui.banner("stopped", title, Some(reason.clone()), true)
                        // Not while an update replaces the files the service runs from.
                        .when(!store.updates.installing, |d| {
                            d.child(
                                ui.button("start-service", tr!("Start service"), Kind::Primary)
                                    .on_click(send(ToService::Reconnect)),
                            )
                        })
                        .into_any_element(),
                );
            }
            ServiceState::Mismatch(text) => {
                let title = tr!("The background service is another version");
                let restart = tr!("Restart the service");
                banners.push(
                    ui.banner("mismatch", title, Some(i18n::service(text)), true)
                        .child(
                            ui.button("restart-mismatch", restart, Kind::Primary)
                                .on_click(send(ToService::Restart)),
                        )
                        .into_any_element(),
                );
            }
        }
        if let Some(s) = store.live()
            && let controllers = model::controllers(s)
            && !controllers.is_empty()
            // The page of the only one says it already.
            && !(quiet && self.selected.as_slice() == controllers)
        {
            let names = model::controllers_words(s);
            let kind = model::device_kind(std::env::consts::OS);
            let text = match controllers.len() {
                1 => tr!("{name} controls this {kind}", name = names, kind),
                _ => tr!("{names} control this {kind}", names, kind),
            };
            banners.push(
                ui.banner("controlled", text, None, false)
                    .child(
                        ui.button("release", tr!("Release"), Kind::Primary)
                            .on_click(on_run(&self.store, Command::Release)),
                    )
                    .into_any_element(),
            );
        }
        let now = Instant::now();
        for (i, notice) in store.send_notices(self.page, now) {
            if notice.error {
                banners.push(
                    ui.banner(&format!("sent-{i}"), notice.text, notice.detail, true)
                        .child(self.dismiss_sent(ui, i, cx))
                        .into_any_element(),
                );
            }
        }
        if let Some(notice) = store.notice.clone().filter(|n| n.error) {
            banners.push(
                ui.banner("notice", notice.text, None, true)
                    .child(self.dismiss_notice(ui, cx))
                    .into_any_element(),
            );
        }
        if let Some(line) = key_problem {
            banners.insert(0, self.key_card(ui, line, cx));
        }
        banners
    }

    fn dismiss_sent(&self, ui: &Ui, i: usize, cx: &Context<Self>) -> Stateful<Div> {
        ui.button(eid(format!("sent-{i}-close")), tr!("Dismiss"), Kind::Quiet)
            .debug_selector(|| format!("sent-{i}-close"))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.store.update(cx, |s, cx| {
                    if i < s.sent.len() {
                        s.sent.remove(i);
                    }
                    cx.notify();
                });
            }))
    }

    fn dismiss_notice(&self, ui: &Ui, cx: &Context<Self>) -> Stateful<Div> {
        ui.button("notice-close", tr!("Dismiss"), Kind::Quiet)
            .on_click(cx.listener(|this, _, _, cx| {
                this.store.update(cx, |s, cx| {
                    s.notice = None;
                    cx.notify();
                });
            }))
    }

    /// What went well or is on its way, at the foot of the window: it comes and
    /// goes without moving the page.
    fn messages(&self, ui: &Ui, cx: &Context<Self>) -> (Div, usize) {
        let store = self.store.read(cx);
        let now = Instant::now();
        let mut messages = Vec::new();
        let message = |id: &str, icon: Icon, text: String, detail: Option<String>| {
            ui.raised()
                .id(eid(format!("{id}-message")))
                .role(Role::Status)
                .aria_label(text.clone())
                .occlude()
                .flex()
                .items_center()
                .gap(px(10.))
                .max_w_full()
                .pl(px(14.))
                .pr(px(6.))
                .py(px(5.))
                .child(ui.icon(icon, 17., ui.t.link))
                .child(
                    div()
                        .min_w(px(0.))
                        .child(
                            ui.text(eid(format!("{id}-text")), text)
                                .line_clamp(4)
                                .font_weight(MEDIUM),
                        )
                        .children(detail.map(|d| ui.muted(eid(format!("{id}-detail")), d))),
                )
        };
        for (i, notice) in store.send_notices(self.page, now) {
            if notice.error {
                continue;
            }
            let show = notice.running.then(|| {
                ui.button(eid(format!("sent-{i}-show")), tr!("Show"), Kind::Link)
                    .aria_description(tr!("Opens the Clipboard page"))
                    .on_click(cx.listener(|this, _, _, cx| this.go(Page::Clipboard, cx)))
            });
            let icon = if notice.running {
                Icon::Send
            } else {
                Icon::Check
            };
            messages.push(
                message(&format!("sent-{i}"), icon, notice.text, notice.detail)
                    .children(show)
                    .child(self.dismiss_sent(ui, i, cx)),
            );
        }
        let notice = store.notice.clone();
        if let Some(notice) = notice.filter(|n| !n.error && !n.expired(now)) {
            let undo = notice.undo.map(|back| {
                ui.action("undo", Icon::Undo, tr!("Undo"), Kind::Link)
                    .debug_selector(|| "undo".into())
                    .on_click(on_run(&self.store, back))
            });
            messages.push(
                message("notice", Icon::Check, notice.text, None)
                    .children(undo)
                    .child(self.dismiss_notice(ui, cx)),
            );
        }
        let count = messages.len();
        let messages = div()
            .absolute()
            .bottom(px(18.))
            .left(px(ui.gutter()))
            .right(px(ui.gutter()))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.))
            .children(messages);
        (messages, count)
    }

    /// The service stopped over its identity key: the last line of its log,
    /// "Try again", and "Make a new identity…", which asks in place first.
    fn key_card(&self, ui: &Ui, line: String, cx: &Context<Self>) -> AnyElement {
        let title = model::key_problem_title(&line);
        let card = ui.banner("key", title, Some(i18n::service(&line)), true);
        let actions = div().flex().flex_wrap().items_center().gap(px(10.));
        let actions = if self.confirm_new_identity {
            actions
                .child(ui.text(
                    "new-identity-question",
                    i18n::text(model::NEW_IDENTITY_QUESTION),
                ))
                .child(
                    ui.button(
                        "new-identity-confirm",
                        tr!("Make a new identity"),
                        Kind::Danger,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.confirm_new_identity = false;
                        this.bridge.send(ToService::NewIdentity);
                        cx.notify();
                    })),
                )
                .child(
                    ui.button("new-identity-cancel", tr!("Cancel"), Kind::Normal)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_new_identity = false;
                            cx.notify();
                        })),
                )
        } else {
            let bridge = self.bridge.clone();
            actions
                .child(
                    ui.button("key-retry", tr!("Try again"), Kind::Primary)
                        .on_click(move |_, _, _| bridge.send(ToService::Reconnect)),
                )
                .child(
                    ui.button("new-identity", tr!("Make a new identity…"), Kind::Normal)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_new_identity = true;
                            cx.notify();
                        })),
                )
        };
        card.child(actions).into_any_element()
    }

    /// What a page shows until the first answer of the service.
    pub(super) fn waiting(&self, ui: &Ui, page: Page, cx: &Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let body = match &store.state {
            ServiceState::Stopped(reason) if page == Page::Devices => {
                self.service_stopped(ui, reason.clone(), cx)
            }
            ServiceState::Connected | ServiceState::Connecting => {
                let bone = |height: f32| div().h(px(height)).rounded(ui.radius()).bg(ui.t.hover);
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(
                        ui.text("no-data", tr!("Connecting to the background service…"))
                            .text_color(ui.t.muted),
                    )
                    .child(bone(180.))
                    .child(bone(56.))
                    .child(bone(56.).w(relative(0.65)))
            }
            // The banner above says what is wrong and what to do.
            _ => div().child(
                ui.text(
                    "no-data",
                    tr!("Nothing to show without the background service."),
                )
                .text_color(ui.t.muted),
            ),
        };
        div()
            .child(ui.header(page.title(), None, None))
            .child(body)
            .into_any_element()
    }

    /// The Devices page without its service: nothing on it would be true.
    pub(super) fn service_stopped(&self, ui: &Ui, reason: String, cx: &Context<Self>) -> Div {
        let store = self.store.read(cx);
        let bridge = store.bridge.clone();
        ui.card()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.))
            .p(px(34.))
            .text_center()
            .child(ui.icon(Icon::Warning, 26., ui.t.warn))
            .child(ui.heading("stopped-title", tr!("The background service stopped"), 2))
            .child(
                ui.text(
                    "stopped-text",
                    tr!("Device status is unavailable. Start the service to reconnect to your computers."),
                )
                .max_w(px(420.))
                .text_color(ui.t.muted),
            )
            .child(ui.muted("stopped-detail", reason).max_w(px(560.)))
            .when(!store.updates.installing, |d| {
                d.child(
                    ui.action("start-service", Icon::Refresh, tr!("Start service"), Kind::Primary)
                        .mt(px(10.))
                        .on_click(move |_, _, _| bridge.send(ToService::Reconnect)),
                )
            })
    }

    /// The paired devices as tabs, the ones that do not fit in a menu.
    pub(super) fn device_tabs(
        &self,
        ui: &Ui,
        s: &Snapshot,
        selected: DeviceId,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let t = ui.t;
        let paired = model::paired_in_order(s);
        let count = paired.len();
        // About what a tab takes with a name of usual length.
        const TAB: f32 = 215.;
        let fits = count as f32 * TAB <= ui.text_room();
        let room = ((ui.text_room() - 130.) / TAB).max(1.) as usize;
        // The selected one is always among the tabs.
        let mut shown: Vec<(usize, &PeerInfo)> = paired.iter().copied().enumerate().collect();
        if !fits {
            let at = shown.iter().position(|(_, p)| p.peer.id == selected);
            let at = at.unwrap_or(0);
            let chosen = shown.remove(at);
            shown.truncate(room - 1);
            shown.insert(at.min(room - 1), chosen);
        }
        let pick = |id: DeviceId| {
            move |this: &mut MainWindow, _: &mut Window, cx: &mut Context<MainWindow>| {
                this.selected = Some(id);
                cx.notify();
            }
        };
        let tabs = shown.into_iter().map(|(i, p)| {
            let id = p.peer.id;
            let on = id == selected;
            let online = p.session.is_some();
            let status = connected_word(online);
            let pick = pick(id);
            div()
                .id(eid(format!("peer-{id}")))
                .role(Role::Tab)
                .aria_label(SharedString::from(
                    [p.peer.name.as_str(), status].join(tr!("list|, ")),
                ))
                .aria_selected(on)
                .aria_position_in_set(i + 1)
                .aria_size_of_set(count)
                .focusable()
                .tab_stop(!ui.modal)
                .relative()
                .flex()
                .items_center()
                .gap(px(9.))
                .min_w(px(0.))
                .px(px(4.))
                .pt(px(6.))
                .pb(px(12.))
                .cursor_pointer()
                .text_color(if on { t.fg } else { t.muted })
                .font_weight(if on { FontWeight::SEMIBOLD } else { MEDIUM })
                .hover(|s| s.text_color(t.fg))
                .focus_visible(ui.ring())
                .on_click(cx.listener(move |this, _, window, cx| pick(this, window, cx)))
                .child(ui.icon(
                    device_icon(&p.peer.name),
                    18.,
                    if on { t.fg } else { t.muted },
                ))
                .child(
                    div()
                        .min_w(px(0.))
                        .max_w(px(250.))
                        .truncate()
                        .child(model::peer_label(s, p)),
                )
                .child(ui.dot(online))
                // In a compact window the dot says it.
                .when(!ui.compact(), |d| {
                    d.child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::NORMAL)
                            .text_size(ui.size(Type::Small))
                            .text_color(t.muted)
                            .child(status),
                    )
                })
                .when(on, |d| {
                    d.child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom(gpui::px(-1.))
                            .h(px(3.))
                            .rounded_full()
                            .bg(t.accent),
                    )
                })
        });
        let more = (!fits).then(|| {
            let label = trn!("All {n} devices", "All {n} devices", n = count);
            let choices = (paired.iter()).map(|p| {
                let label = format!("{} · {}", model::peer_label(s, p), model::peer_status(p));
                Choice::new(label, pick(p.peer.id)).picked(p.peer.id == selected)
            });
            let button = ui.opens(ui.button("all-devices", label, Kind::Quiet));
            self.menu(ui, "all-devices", button, true, choices.collect(), cx)
                .flex_none()
        });
        div()
            .id("paired")
            .role(Role::TabList)
            .aria_label(tr!("Paired devices"))
            .flex()
            .items_center()
            .gap(px(20.))
            .mb(px(if ui.low() { 13. } else { 18. }))
            .border_b_1()
            .border_color(t.line)
            .children(tabs)
            .child(div().flex_1())
            .children(more)
    }

    /// A button with a menu under it. `right`: the menu ends where the button
    /// ends. Arrow keys move, Enter picks, Escape closes.
    pub(super) fn menu(
        &self,
        ui: &Ui,
        id: &'static str,
        button: Stateful<Div>,
        right: bool,
        choices: Vec<Choice>,
        cx: &Context<Self>,
    ) -> Div {
        self.menu_named(ui, id.into(), button, right, choices, cx)
    }

    pub(super) fn menu_named(
        &self,
        ui: &Ui,
        id: SharedString,
        button: Stateful<Div>,
        right: bool,
        choices: Vec<Choice>,
        cx: &Context<Self>,
    ) -> Div {
        let t = ui.t;
        let open = self.menu.as_ref().filter(|m| m.id == id);
        let start = choices.iter().position(|c| c.on == Some(true)).unwrap_or(0);
        let place = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let button = button
            .debug_selector(|| format!("menu-{id}"))
            .aria_expanded(open.is_some())
            .child(
                canvas(
                    {
                        let place = place.clone();
                        move |bounds, _, _| place.set(bounds)
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .relative()
            .on_click(cx.listener({
                let id = id.clone();
                move |this, _, window, cx| {
                    if this.menu.as_ref().is_some_and(|m| m.id == id) {
                        return this.close_menu(window, cx);
                    }
                    this.menu = Some(OpenMenu {
                        id: id.clone(),
                        at: start,
                        opener: window.focused(cx),
                        scroll: Scroll::default(),
                    });
                    window.focus(&this.menu_focus, cx);
                    cx.notify();
                }
            }));
        let list = open.map(|menu| {
            let acts: Rc<Vec<Act>> = Rc::new(choices.iter().map(|c| c.act.clone()).collect());
            let count = choices.len();
            let entries = choices.into_iter().enumerate().map(|(i, c)| {
                let at = menu.at == i;
                let ink = if c.danger { t.bad } else { t.fg };
                let act = c.act;
                div()
                    .id(eid(format!("{id}-{i}")))
                    .role(if c.on.is_some() {
                        Role::MenuItemRadio
                    } else {
                        Role::MenuItem
                    })
                    .aria_label(c.label.clone())
                    .aria_selected(at)
                    .when(at, |d| d.aria_active_descendant().bg(t.hover))
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .min_h(px(34.))
                    .px(px(10.))
                    .rounded(ui.radius())
                    .cursor_pointer()
                    .text_color(ink)
                    .hover(|s| s.bg(t.hover))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_menu(window, cx);
                        act(this, window, cx);
                    }))
                    .when_some(c.on, |d, on| {
                        d.child(
                            div()
                                .flex_none()
                                .size(px(15.))
                                .when(on, |d| d.child(ui.icon(Icon::Check, 15., t.link))),
                        )
                    })
                    .child(c.label)
            });
            let list = ui
                .raised()
                .id(eid(format!("{id}-menu")))
                .role(Role::Menu)
                .track_focus(&self.menu_focus)
                .occlude()
                .min_w(px(170.))
                .max_w(px(420.))
                .max_h(px(352.))
                .p(px(4.))
                .text_size(ui.size(Type::Control))
                .on_mouse_down_out(cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    // The button closes its own menu.
                    if !place.get().contains(&e.position) {
                        this.close_menu(window, cx);
                    }
                }))
                .on_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
                    let Some(menu) = this.menu.as_mut() else {
                        return;
                    };
                    match e.keystroke.key.as_str() {
                        "down" => menu.at = (menu.at + 1) % count,
                        "up" => menu.at = (menu.at + count - 1) % count,
                        "home" => menu.at = 0,
                        "end" => menu.at = count - 1,
                        "enter" | "space" => {
                            let act = acts[menu.at.min(count - 1)].clone();
                            this.close_menu(window, cx);
                            act(this, window, cx);
                        }
                        "escape" | "tab" => this.close_menu(window, cx),
                        _ => return,
                    }
                    cx.stop_propagation();
                    cx.notify();
                }))
                .children(entries);
            let list = ui.scrolls(list, &menu.scroll);
            let anchor = if right {
                Anchor::TopRight
            } else {
                Anchor::TopLeft
            };
            let list = anchored()
                .anchor(anchor)
                .snap_to_window_with_margin(px(8.))
                .child(list);
            div()
                .absolute()
                .top_full()
                .mt(px(4.))
                .map(|d| if right { d.right_0() } else { d.left_0() })
                .child(deferred(list).with_priority(1))
        });
        div().relative().child(button).children(list)
    }

    fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = self.menu.take() {
            let back = menu.opener.unwrap_or_else(|| self.focus.clone());
            window.focus(&back, cx);
        }
        cx.notify();
    }

    /// The title of a part that folds, and whether it is open.
    pub(super) fn fold(
        &self,
        ui: &Ui,
        key: impl Into<SharedString>,
        title: impl Into<SharedString>,
        cx: &Context<Self>,
    ) -> (Stateful<Div>, bool) {
        let (key, title) = (key.into(), title.into());
        let open = self.unfolded.contains(&key);
        let icon = if open { Icon::Down } else { Icon::Right };
        let head = div()
            .id(eid(format!("fold-{key}")))
            .debug_selector(|| format!("fold-{key}"))
            .role(Role::Button)
            .aria_label(title.clone())
            .aria_expanded(open)
            .focusable()
            .tab_stop(!ui.modal)
            .flex()
            .items_center()
            .gap(px(9.))
            .py(ui.pad(11.))
            .rounded(ui.radius())
            .cursor_pointer()
            .font_weight(MEDIUM)
            .focus_visible(ui.ring())
            .hover(|s| s.text_color(ui.t.link))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.unfolded.remove(&key) {
                    this.unfolded.insert(key.clone());
                }
                cx.notify();
            }))
            .child(title)
            .child(ui.icon(icon, 16., ui.t.muted));
        (head, open)
    }

    /// A slider of this window; `change` gets each value and whether the
    /// movement ended with it.
    pub(super) fn slider(
        &self,
        ui: &Ui,
        slide: Slide,
        cx: &Context<Self>,
        change: impl Fn(&mut Self, f32, bool, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let this = cx.weak_entity();
        ui.slider(slide, move |value, done, cx| {
            let _ = this.update(cx, |this, cx| {
                change(this, value, done, cx);
                cx.notify();
            });
        })
    }

    /// The frame of a dialog: a title, Close and what is in it. Escape closes.
    pub(super) fn frame(
        &self,
        ui: &Ui,
        title: impl Into<SharedString>,
        width: f32,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let title = title.into();
        let close = ui
            .icon_button("dialog-close", Icon::Close, tr!("Close"))
            .debug_selector(|| "dialog-close".into())
            .on_click(cx.listener(|this, _, window, cx| this.close_dialog(window, cx)));
        self.sheet(ui, title.clone(), width)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if e.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.close_dialog(window, cx);
                }
            }))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(10.))
                    .mb(px(6.))
                    .child(
                        ui.heading("dialog-title", title, 2)
                            .flex_1()
                            .pt(px(4.))
                            .text_size(ui.size(Type::Dialog)),
                    )
                    .child(close),
            )
    }

    /// A dialog's surface, which holds the focus.
    pub(super) fn sheet(
        &self,
        ui: &Ui,
        title: impl Into<SharedString>,
        width: f32,
    ) -> Stateful<Div> {
        let (room, height) = (ui.window.width - 40., ui.window.height - 40.);
        ui.raised()
            .id("dialog")
            .role(Role::Dialog)
            .aria_label(title)
            .track_focus(&self.dialog_focus)
            .w(px(width.min(room)))
            .max_h(px(height))
            .p(px(22.))
            .rounded(ui.panel_radius())
    }

    /// Puts a dialog over the window. The page behind it takes no input.
    /// `name` tells one dialog from the next, so each one enters.
    pub(super) fn over_page(&self, ui: &Ui, name: String, sheet: Stateful<Div>) -> AnyElement {
        let sheet = ui.scrolls(sheet, &self.dialog_scroll);
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x08132473))
            .occlude()
            .child(ui.enter(format!("enter-{name}"), sheet))
            .into_any_element()
    }

    /// The buttons at the end of a dialog.
    pub(super) fn dialog_buttons(&self) -> Div {
        div()
            .flex()
            .flex_wrap()
            .justify_end()
            .gap(px(8.))
            .mt(px(20.))
    }

    fn open_dialog_element(
        &self,
        ui: &Ui,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let dialog = self.dialog?;
        let sheet = self.dialog_sheet(ui, dialog, window, cx)?;
        Some(self.over_page(ui, format!("{dialog:?}"), sheet))
    }

    /// A row that leads to another page.
    pub(super) fn lead(
        &self,
        ui: &Ui,
        id: String,
        icon: Icon,
        title: String,
        detail: (String, Tone),
        first: bool,
    ) -> Stateful<Div> {
        let spoken = SharedString::from(format!("{} {}", tr!("{why}.", why = title), detail.0));
        ui.item(first)
            .id(eid(id.clone()))
            .role(Role::Button)
            .aria_label(spoken)
            .focusable()
            .tab_stop(!ui.modal)
            .py(ui.pad(9.))
            .cursor_pointer()
            .hover(|s| s.bg(ui.t.side))
            .focus_visible(ui.ring())
            .child(ui.tile(icon, true))
            .child(ui.words(&id, title, detail.0, detail.1))
            .child(ui.icon(Icon::Right, 16., ui.t.muted))
    }
}

/// The word beside a device's dot.
pub fn connected_word(online: bool) -> &'static str {
    match online {
        true => tr!("Connected"),
        false => tr!("Offline"),
    }
}

/// The app's icon, as the tray and the installers show it.
fn app_icon() -> std::sync::Arc<gpui::Image> {
    use std::sync::{Arc, LazyLock};
    static ICON: LazyLock<Arc<gpui::Image>> = LazyLock::new(|| {
        let png = include_bytes!("../../icons/png/workstation-fabric-128.png");
        Arc::new(gpui::Image::from_bytes(
            gpui::ImageFormat::Png,
            png.to_vec(),
        ))
    });
    ICON.clone()
}

/// The device picture of the connection panel.
pub fn picture(link: art::Link, width: f32) -> gpui::Img {
    art::devices(link).w(px(width)).h(px(width / art::ASPECT))
}
