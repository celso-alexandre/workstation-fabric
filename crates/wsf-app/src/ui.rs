//! The main window: the left rail, the pages, the banners and the pairing
//! dialog, drawn from the [`Store`] with GPUI. What it says comes from
//! [`crate::model`].

use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, Context, ElementId, Entity, FocusHandle, FontWeight, KeyBinding, Rgba,
    SharedString, Stateful, Subscription, Task, TitlebarOptions, Toggled, Window, WindowAppearance,
    WindowBounds, WindowHandle, WindowOptions, actions, div, prelude::*, px, rgb, rgba, size,
};
use gpui::{Div, Role};
use wsf_core::DeviceId;
use wsf_core::control::{MAX_LINES, OwnershipInfo, PairingPrompt, PeerInfo, Snapshot};

use crate::bridge::{Bridge, FromService, ServiceState, ToService};
use crate::model::{self, Command};

actions!(wsf_app, [FocusNext, FocusPrev]);

/// Tab and Shift+Tab move the focus through the window.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", FocusNext, None),
        KeyBinding::new("shift-tab", FocusPrev, None),
    ]);
}

/// The colours of the mockups (`--w-*`), light and dark.
#[derive(Clone, Copy)]
struct Theme {
    bg: Rgba,
    side: Rgba,
    card: Rgba,
    fg: Rgba,
    muted: Rgba,
    line: Rgba,
    hover: Rgba,
    accent: Rgba,
    accent_fg: Rgba,
    accent_soft: Rgba,
    ok: Rgba,

    warn: Rgba,
    warn_soft: Rgba,
    off: Rgba,
    bad: Rgba,
    bad_soft: Rgba,
}

impl Theme {
    fn new(dark: bool) -> Theme {
        if dark {
            Theme {
                bg: rgb(0x1b1e25),
                side: rgb(0x16181e),
                card: rgb(0x22262e),
                fg: rgb(0xe7e9ee),
                muted: rgb(0x98a0ae),
                line: rgb(0x2d323c),
                hover: rgb(0x2a2f38),
                accent: rgb(0x5b8cff),
                accent_fg: rgb(0xffffff),
                accent_soft: rgb(0x233357),
                ok: rgb(0x3ecf73),

                warn: rgb(0xf0a83a),
                warn_soft: rgb(0x3a2c14),
                off: rgb(0x6b7280),
                bad: rgb(0xf26b6b),
                bad_soft: rgb(0x3d1e1e),
            }
        } else {
            Theme {
                bg: rgb(0xf7f8fa),
                side: rgb(0xeef0f4),
                card: rgb(0xffffff),
                fg: rgb(0x1b1f27),
                muted: rgb(0x687080),
                line: rgb(0xe1e4ea),
                hover: rgb(0xe7eaf0),
                accent: rgb(0x2563eb),
                accent_fg: rgb(0xffffff),
                accent_soft: rgb(0xe3ebfd),
                ok: rgb(0x16a34a),

                warn: rgb(0xb45309),
                warn_soft: rgb(0xfdf0d9),
                off: rgb(0x9aa1ad),
                bad: rgb(0xdc2626),
                bad_soft: rgb(0xfde2e2),
            }
        }
    }
}

fn is_dark(appearance: WindowAppearance) -> bool {
    matches!(
        appearance,
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    )
}

/// A message about the last action, shown under the banners.
#[derive(Clone)]
pub struct Notice {
    pub error: bool,
    pub text: String,
}

/// What the app knows about the service, shared by the window and the tray.
pub struct Store {
    pub snapshot: Option<Snapshot>,
    /// When the snapshot arrived, for the pairing countdown.
    pub received: Instant,
    pub state: ServiceState,
    pub bridge: Bridge,
    pub notice: Option<Notice>,
    pub window: Option<WindowHandle<MainWindow>>,
    opening: bool,
    /// Index into `cx.displays()` for the window; `None`: the primary one.
    pub display: Option<usize>,
    /// Whether opened windows take the focus.
    pub focus: bool,
}

impl Store {
    pub fn new(bridge: Bridge, display: Option<usize>, focus: bool) -> Store {
        Store {
            snapshot: None,
            received: Instant::now(),
            state: ServiceState::Connecting,
            bridge,
            notice: None,
            window: None,
            opening: false,
            display,
            focus,
        }
    }

    /// Takes in what the bridge sent; `Raise` and `Quit` are the caller's.
    pub fn apply(&mut self, msg: FromService) {
        match msg {
            FromService::State(state) => {
                if state != ServiceState::Connected
                    && let Some(s) = self.snapshot.as_mut()
                {
                    s.pairing.prompt = None;
                }
                self.state = state;
            }
            FromService::Snapshot(snapshot) => {
                self.snapshot = Some(*snapshot);
                self.received = Instant::now();
            }
            FromService::Line(line) => {
                if let Some(s) = self.snapshot.as_mut() {
                    if s.lines.len() >= MAX_LINES {
                        s.lines.remove(0);
                    }
                    s.lines.push(line);
                }
            }
            FromService::Prompt(prompt) => {
                if let Some(s) = self.snapshot.as_mut() {
                    s.pairing.prompt = prompt;
                }
            }
            FromService::Reply { result, .. } => {
                self.notice = match result {
                    Ok(text) if text.trim().is_empty() => None,
                    Ok(text) => Some(Notice {
                        error: false,
                        text: text.trim().to_string(),
                    }),
                    Err(text) => Some(Notice { error: true, text }),
                };
            }
            FromService::Raise | FromService::Quit => {}
        }
    }

    /// The snapshot while the service is connected.
    pub fn live(&self) -> Option<&Snapshot> {
        self.snapshot
            .as_ref()
            .filter(|_| self.state == ServiceState::Connected)
    }

    fn prompt(&self) -> Option<&PairingPrompt> {
        self.live()?.pairing.prompt.as_ref()
    }

    /// Seconds left of the pairing window, counted down since the snapshot.
    fn window_secs_left(&self) -> Option<u64> {
        let s = self.live()?;
        let left = s
            .pairing
            .window_secs_left
            .saturating_sub(self.received.elapsed().as_secs());
        (s.pairing.window_open && left > 0).then_some(left)
    }
}

/// Opens the main window, or brings the open one forward.
pub fn open_main_window(store: &Entity<Store>, cx: &mut App) {
    let (existing, opening, index, focus) = {
        let s = store.read(cx);
        (s.window, s.opening, s.display, s.focus)
    };
    if let Some(handle) = existing {
        let shown = handle.update(cx, |_, window, _| {
            if focus {
                window.activate_window();
            }
        });
        if shown.is_ok() {
            return;
        }
    }
    if opening {
        return;
    }
    let displays = cx.displays();
    let display = match index {
        Some(i) => displays.get(i).map(|d| d.id()),
        None => cx.primary_display().map(|d| d.id()),
    };
    let bounds = Bounds::centered(display, size(px(1100.), px(720.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Workstation Fabric".into()),
            ..Default::default()
        }),
        focus,
        show: true,
        display_id: display,
        window_min_size: Some(size(px(900.), px(600.))),
        app_id: Some("workstation-fabric".into()),
        ..Default::default()
    };
    store.update(cx, |s, _| s.opening = true);
    let view_store = store.clone();
    let opened = cx.open_window(options, move |window, cx| {
        cx.new(|cx| MainWindow::new(view_store, window, cx))
    });
    let store = store.clone();
    cx.spawn(async move |cx| {
        let handle = opened.await.ok();
        cx.update(|cx| {
            store.update(cx, |s, _| {
                s.opening = false;
                s.window = handle;
            });
        });
    })
    .detach();
}

/// The pages of the left rail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Devices,
    Arrangement,
    Displays,
    KeyMaps,
    Diagnostics,
    Settings,
}

impl Page {
    pub const ALL: [Page; 6] = [
        Page::Devices,
        Page::Arrangement,
        Page::Displays,
        Page::KeyMaps,
        Page::Diagnostics,
        Page::Settings,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Page::Devices => "Devices",
            Page::Arrangement => "Arrangement",
            Page::Displays => "Displays",
            Page::KeyMaps => "Key maps",
            Page::Diagnostics => "Diagnostics",
            Page::Settings => "Settings",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Page::Devices => "devices",
            Page::Arrangement => "arrangement",
            Page::Displays => "displays",
            Page::KeyMaps => "keymaps",
            Page::Diagnostics => "diagnostics",
            Page::Settings => "settings",
        }
    }

    /// The one line the pages of the next slice show for now.
    fn placeholder(self) -> &'static str {
        match self {
            Page::Arrangement => {
                "Where each device sits comes in the next version. Meanwhile: `wsf console place <id> left`."
            }
            Page::Displays => {
                "Showing displays from here comes in the next version. Meanwhile: the tray menu, or `wsf console view <id> on <n>`."
            }
            Page::KeyMaps => {
                "Key maps come in the next version. Meanwhile: `wsf console keymap <id> use <preset>`."
            }
            Page::Diagnostics => {
                "Checks and events come in the next version. Meanwhile: `wsf console displays` and `wsf console status`."
            }
            Page::Devices | Page::Settings => "",
        }
    }
}

pub struct MainWindow {
    store: Entity<Store>,
    page: Page,
    selected: Option<DeviceId>,
    confirm_unpair: bool,
    focus: FocusHandle,
    dialog_focus: FocusHandle,
    /// A theme forced for renders; `None`: the system's appearance.
    theme_override: Option<bool>,
    shown_prompt: Option<u64>,
    tick: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl MainWindow {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<MainWindow>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let subscriptions = vec![
            // `render` reads the appearance; a change only needs a redraw.
            cx.observe_window_appearance(window, |_, _, cx| cx.notify()),
            cx.observe_in(&store, window, |this, _, window, cx| {
                this.store_changed(window, cx);
                cx.notify();
            }),
        ];
        let mut view = MainWindow {
            store,
            page: Page::Devices,
            selected: None,
            confirm_unpair: false,
            focus,
            dialog_focus: cx.focus_handle(),
            theme_override: None,
            shown_prompt: None,
            tick: None,
            _subscriptions: subscriptions,
        };
        view.store_changed(window, cx);
        view
    }

    /// For renders: shows a page in a theme.
    pub fn show(&mut self, page: Page, dark: bool) {
        self.page = page;
        self.theme_override = Some(dark);
    }

    /// Moves the focus into a new pairing dialog, and back when it closes.
    fn store_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = self.store.read(cx).prompt().map(|p| p.id);
        if prompt != self.shown_prompt {
            match prompt {
                Some(_) => window.focus(&self.dialog_focus, cx),
                None => window.focus(&self.focus, cx),
            }
            self.shown_prompt = prompt;
        }
    }

    fn go(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        self.confirm_unpair = false;
        cx.notify();
    }

    /// Keeps one 1 s timer while the Devices page shows a pairing countdown.
    fn tick_if_needed(&mut self, cx: &mut Context<Self>) {
        if self.tick.is_some() || !self.needs_tick(cx) {
            return;
        }
        self.tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let keep = this.update(cx, |this, cx| {
                    cx.notify();
                    let keep = this.needs_tick(cx);
                    if !keep {
                        this.tick = None;
                    }
                    keep
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
            }
        }));
    }

    fn needs_tick(&self, cx: &App) -> bool {
        self.page == Page::Devices && self.store.read(cx).window_secs_left().is_some()
    }
}

/// Everything the builders need from the view.
struct Ui {
    t: Theme,
    /// A dialog is open: controls behind it leave the tab order.
    modal: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Primary,
    Normal,
    Danger,
}

fn eid(text: impl Into<SharedString>) -> ElementId {
    ElementId::Name(text.into())
}

impl Ui {
    fn button(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        kind: Kind,
    ) -> Stateful<Div> {
        let label = label.into();
        let t = self.t;
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label.clone())
            .focusable()
            .tab_stop(!self.modal)
            .flex()
            .flex_none()
            .items_center()
            .px(px(13.))
            .py(px(6.))
            .rounded(px(6.))
            .border_1()
            .cursor_pointer()
            .whitespace_nowrap()
            .map(|d| match kind {
                Kind::Primary => d
                    .bg(t.accent)
                    .border_color(t.accent)
                    .text_color(t.accent_fg),
                Kind::Normal => d
                    .bg(t.card)
                    .border_color(t.line)
                    .text_color(t.fg)
                    .hover(|s| s.bg(t.hover)),
                Kind::Danger => d
                    .bg(t.card)
                    .border_color(t.line)
                    .text_color(t.bad)
                    .hover(|s| s.bg(t.bad_soft)),
            })
            .focus_visible(|s| s.border_color(t.fg))
            .child(label)
    }

    /// A switch; the caller adds the click unless it is locked.
    fn switch(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        detail: impl Into<SharedString>,
        on: bool,
        locked: bool,
    ) -> Stateful<Div> {
        let t = self.t;
        div()
            .id(id)
            .role(Role::Switch)
            .aria_label(label)
            .aria_description(detail)
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .focusable()
            .tab_stop(!self.modal)
            .flex_none()
            .w(px(38.))
            .h(px(20.))
            .rounded_full()
            .border_1()
            .map(|d| {
                if on {
                    d.bg(t.accent).border_color(t.accent)
                } else {
                    d.border_color(t.muted)
                }
            })
            .when(locked, |d| d.opacity(0.55))
            .when(!locked, |d| d.cursor_pointer())
            .focus_visible(|s| s.border_color(t.fg))
            .child(
                div()
                    .size(px(12.))
                    .mt(px(3.))
                    .ml(if on { px(21.) } else { px(4.) })
                    .rounded_full()
                    .bg(if on { rgb(0xffffff) } else { t.muted }),
            )
    }

    fn heading(
        &self,
        id: impl Into<ElementId>,
        text: impl Into<SharedString>,
        level: usize,
    ) -> Stateful<Div> {
        let text = text.into();
        let size = match level {
            1 => px(20.),
            2 => px(17.),
            _ => px(15.),
        };
        div()
            .id(id)
            .role(Role::Heading)
            .aria_level(level)
            .aria_label(text.clone())
            .text_size(size)
            .font_weight(FontWeight::SEMIBOLD)
            .child(text)
    }

    /// The small capitals above a card, as a level 3 heading.
    fn label(&self, id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
        let text: SharedString = text.into();
        div()
            .id(id)
            .role(Role::Heading)
            .aria_level(3)
            .aria_label(text.clone())
            .mt(px(18.))
            .mb(px(8.))
            .text_size(px(11.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(self.t.muted)
            .child(SharedString::from(text.to_uppercase()))
    }

    /// Text that screen readers read.
    fn text(&self, id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
        let text = text.into();
        div()
            .id(id)
            .role(Role::Label)
            .aria_label(text.clone())
            .child(text)
    }

    fn muted(&self, id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
        self.text(id, text)
            .text_size(px(12.))
            .text_color(self.t.muted)
    }

    fn card(&self) -> Div {
        div()
            .bg(self.t.card)
            .border_1()
            .border_color(self.t.line)
            .rounded(px(8.))
    }

    fn chip(&self, id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
        self.text(id, text)
            .flex_none()
            .px(px(9.))
            .py(px(2.))
            .rounded_full()
            .text_size(px(12.))
            .bg(self.t.accent_soft)
            .text_color(self.t.accent)
    }

    fn dot(&self, online: bool) -> Div {
        div().flex_none().size(px(8.)).rounded_full().bg(if online {
            self.t.ok
        } else {
            self.t.off
        })
    }

    /// A row of a settings card: title and detail left, the control right.
    fn setting(
        &self,
        first: bool,
        title: impl Into<SharedString>,
        detail: impl Into<SharedString>,
        control: impl IntoElement,
    ) -> Div {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .px(px(16.))
            .py(px(11.))
            .when(!first, |d| d.border_t_1().border_color(self.t.line))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title.into()))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(self.t.muted)
                            .child(detail.into()),
                    ),
            )
            .child(control)
    }

    fn banner(
        &self,
        id: &str,
        text: impl Into<SharedString>,
        detail: Option<String>,
        warn: bool,
    ) -> Div {
        let t = self.t;
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .px(px(14.))
            .py(px(10.))
            .mb(px(14.))
            .rounded(px(8.))
            .bg(if warn { t.warn_soft } else { t.accent_soft })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        self.text(eid(format!("{id}-text")), text)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if warn { t.warn } else { t.accent }),
                    )
                    .when_some(detail, |d, detail| {
                        d.child(self.muted(eid(format!("{id}-detail")), detail))
                    }),
            )
    }
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.tick_if_needed(cx);
        let dark = self
            .theme_override
            .unwrap_or_else(|| is_dark(window.appearance()));
        let store = self.store.read(cx);
        let ui = Ui {
            t: Theme::new(dark),
            modal: store.prompt().is_some(),
        };
        let t = ui.t;
        let prompt = store.prompt().cloned();
        let content = div()
            .id("content")
            .flex_1()
            // Without it the column is as wide as its widest content and
            // runs past the window's right edge.
            .min_w(px(0.))
            .h_full()
            .overflow_y_scroll()
            .px(px(26.))
            .py(px(22.))
            .children(self.banners(&ui, cx))
            .child(match self.page {
                Page::Devices => self.devices(&ui, cx).into_any_element(),
                Page::Settings => self.settings(&ui, cx).into_any_element(),
                page => self.placeholder(&ui, page).into_any_element(),
            });
        div()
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
            .text_size(px(13.))
            .child(self.rail(&ui, cx))
            .child(content)
            .when_some(prompt, |d, prompt| d.child(self.dialog(&ui, &prompt, cx)))
    }
}

impl MainWindow {
    fn rail(&self, ui: &Ui, cx: &mut Context<Self>) -> impl IntoElement {
        let t = ui.t;
        let me = self.store.read(cx).snapshot.as_ref().map(|s| {
            (
                s.device.name.clone(),
                format!(
                    "{} · {}",
                    model::platform_label(&s.device.platform),
                    model::short_id(&s.device.id)
                ),
            )
        });
        let item = |page: Page, cx: &mut Context<Self>| {
            let on = self.page == page;
            div()
                .id(eid(format!("rail-{}", page.slug())))
                .role(Role::Tab)
                .aria_label(page.title())
                .aria_selected(on)
                .focusable()
                .tab_stop(!ui.modal)
                .relative()
                .flex()
                .items_center()
                .px(px(10.))
                .py(px(7.))
                .rounded(px(6.))
                .cursor_pointer()
                .border_1()
                .border_color(t.side)
                .hover(|s| s.bg(t.hover))
                .focus_visible(|s| s.border_color(t.fg))
                .when(on, |d| {
                    d.bg(t.hover).font_weight(FontWeight::SEMIBOLD).child(
                        div()
                            .absolute()
                            .left(px(0.))
                            .top(px(8.))
                            .bottom(px(8.))
                            .w(px(3.))
                            .rounded(px(3.))
                            .bg(t.accent),
                    )
                })
                .on_click(cx.listener(move |this, _, _, cx| this.go(page, cx)))
                .child(page.title())
        };
        let (main, settings): (Vec<Page>, Vec<Page>) =
            Page::ALL.into_iter().partition(|p| *p != Page::Settings);
        div()
            .id("rail")
            .role(Role::TabList)
            .aria_label("Pages")
            .flex_none()
            .w(px(196.))
            .h_full()
            .flex()
            .flex_col()
            .gap(px(2.))
            .px(px(8.))
            .py(px(10.))
            .bg(t.side)
            .border_r_1()
            .border_color(t.line)
            .children(main.into_iter().map(|p| item(p, cx)))
            .child(div().flex_1())
            .children(settings.into_iter().map(|p| item(p, cx)))
            .when_some(me, |d, (name, about)| {
                d.child(
                    div()
                        .mt(px(4.))
                        .p(px(10.))
                        .border_t_1()
                        .border_color(t.line)
                        .text_size(px(12.))
                        .text_color(t.muted)
                        .child(
                            ui.text("me-name", name)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.fg),
                        )
                        .child(ui.text("me-about", about)),
                )
            })
    }

    fn banners(&self, ui: &Ui, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let store = self.store.read(cx);
        let bridge = store.bridge.clone();
        let mut banners = Vec::new();
        match &store.state {
            ServiceState::Connected => {}
            ServiceState::Connecting => banners.push(
                ui.banner(
                    "connecting",
                    "Connecting to the background service…",
                    None,
                    false,
                )
                .into_any_element(),
            ),
            ServiceState::Stopped(reason) => banners.push(
                ui.banner(
                    "stopped",
                    "The background service stopped",
                    Some(reason.clone()),
                    true,
                )
                .child(
                    ui.button("start-service", "Start", Kind::Primary)
                        .on_click({
                            let bridge = bridge.clone();
                            move |_, _, _| bridge.send(ToService::Reconnect)
                        }),
                )
                .into_any_element(),
            ),
            ServiceState::Mismatch(text) => banners.push(
                ui.banner(
                    "mismatch",
                    "The background service is another version",
                    Some(text.clone()),
                    true,
                )
                .child(
                    ui.button("restart-mismatch", "Restart the service", Kind::Primary)
                        .on_click({
                            let bridge = bridge.clone();
                            move |_, _, _| bridge.send(ToService::Restart)
                        }),
                )
                .into_any_element(),
            ),
        }
        if let Some(s) = store.live()
            && let OwnershipInfo::ControlledBy { peer } = s.ownership
        {
            let name = model::peer_name(s, &peer);
            let kind = model::device_kind(std::env::consts::OS);
            banners.push(
                ui.banner(
                    "controlled",
                    format!("{name} controls this {kind}"),
                    None,
                    false,
                )
                .child(ui.button("release", "Release", Kind::Primary).on_click({
                    let bridge = bridge.clone();
                    move |_, _, _| bridge.run(&Command::Release)
                }))
                .into_any_element(),
            );
        }
        if let Some(notice) = store.notice.clone() {
            banners.push(
                ui.banner("notice", notice.text, None, notice.error)
                    .child(ui.button("notice-close", "Dismiss", Kind::Normal).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.store.update(cx, |s, cx| {
                                s.notice = None;
                                cx.notify();
                            });
                        }),
                    ))
                    .into_any_element(),
            );
        }
        banners
    }

    fn placeholder(&self, ui: &Ui, page: Page) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(ui.heading("page-title", page.title(), 1))
            .child(
                ui.text("placeholder", page.placeholder())
                    .text_color(ui.t.muted),
            )
    }

    fn devices(&mut self, ui: &Ui, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let Some(s) = store.snapshot.clone() else {
            return div().child(ui.heading("page-title", "Devices", 1)).child(
                ui.text("no-data", "Waiting for the background service.")
                    .text_color(ui.t.muted),
            );
        };
        let live = store.state == ServiceState::Connected;
        let secs_left = store.window_secs_left();
        let bridge = store.bridge.clone();
        let t = ui.t;
        let paired = model::paired_in_order(&s);
        if self
            .selected
            .is_none_or(|id| !s.peers.iter().any(|p| p.peer.id == id))
        {
            self.selected = paired.first().map(|p| p.peer.id);
            self.confirm_unpair = false;
        }
        let selected = self.selected;

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .child(ui.heading("page-title", "Devices", 1))
            .child(match secs_left {
                Some(left) => ui
                    .chip(
                        "accepting",
                        format!("Accepting for {}", model::countdown(left)),
                    )
                    .into_any_element(),
                None => ui
                    .button("pair-window", "Pair…", Kind::Primary)
                    .when(live, |d| {
                        let bridge = bridge.clone();
                        d.on_click(move |_, _, _| bridge.run(&Command::Accept(120)))
                    })
                    .into_any_element(),
            });

        let count = paired.len();
        let paired_list = div()
            .id("paired")
            .role(Role::List)
            .aria_label("Paired devices")
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(paired.iter().enumerate().map(|(i, p)| {
                let id = p.peer.id;
                let on = selected == Some(id);
                let status = model::peer_status(p);
                div()
                    .id(eid(format!("peer-{id}")))
                    .role(Role::ListItem)
                    .aria_label(SharedString::from(format!("{}, {status}", p.peer.name)))
                    .aria_selected(on)
                    .aria_position_in_set(i + 1)
                    .aria_size_of_set(count)
                    .focusable()
                    .tab_stop(!ui.modal)
                    .flex()
                    .items_center()
                    .gap(px(11.))
                    .px(px(11.))
                    .py(px(10.))
                    .rounded(px(7.))
                    .border_1()
                    .border_color(if on { t.accent_soft } else { t.bg })
                    .cursor_pointer()
                    .when(on, |d| d.bg(t.accent_soft))
                    .when(!on, |d| d.hover(|s| s.bg(t.hover)))
                    .focus_visible(|s| s.border_color(t.fg))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = Some(id);
                        this.confirm_unpair = false;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(p.peer.name.clone()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .text_size(px(12.))
                                    .text_color(t.muted)
                                    .child(ui.dot(p.session.is_some()))
                                    .child(status),
                            ),
                    )
            }))
            .when(paired.is_empty(), |d| {
                d.child(ui.muted("no-paired", "No paired devices yet."))
            });

        let found = model::unpaired_discovered(&s);
        let found_count = found.len();
        let network_list = div()
            .id("discovered")
            .role(Role::List)
            .aria_label("Devices on this network")
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(found.iter().enumerate().map(|(i, d)| {
                let id = d.id;
                let status = model::discovered_status(d);
                div()
                    .id(eid(format!("found-{id}")))
                    .role(Role::ListItem)
                    .aria_label(SharedString::from(format!("{}, {status}", d.name)))
                    .aria_position_in_set(i + 1)
                    .aria_size_of_set(found_count)
                    .flex()
                    .items_center()
                    .gap(px(11.))
                    .px(px(11.))
                    .py(px(10.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(d.name.clone()),
                            )
                            .child(div().text_size(px(12.)).text_color(t.muted).child(status)),
                    )
                    .child(
                        ui.button(eid(format!("pair-{id}")), "Pair", Kind::Normal)
                            .aria_label(SharedString::from(format!("Pair with {}", d.name)))
                            .when(live, |b| {
                                let bridge = bridge.clone();
                                b.on_click(move |_, _, _| bridge.run(&Command::Pair(id)))
                            }),
                    )
            }))
            .when(found.is_empty(), |d| {
                let text = if s.running.discovery {
                    "No other devices found."
                } else {
                    "Finding devices is off (Settings)."
                };
                d.child(ui.muted("no-found", text))
            });

        let left = div()
            .flex_none()
            .w(px(300.))
            .flex()
            .flex_col()
            .child(header)
            .child(ui.label("paired-label", "Paired"))
            .child(paired_list)
            .child(ui.label("network-label", "On this network"))
            .child(network_list);

        let peer = selected.and_then(|id| s.peers.iter().find(|p| p.peer.id == id));
        let right = match peer {
            Some(peer) => self.details(ui, &s, peer, live, cx).into_any_element(),
            None => ui
                .card()
                .p(px(16.))
                .child(ui.text(
                    "no-selection",
                    "Choose Pair… here and on the other device, or Pair beside a device on this network.",
                ))
                .into_any_element(),
        };
        div()
            .flex()
            .items_start()
            .gap(px(18.))
            .child(left)
            .child(div().flex_1().min_w(px(0.)).overflow_hidden().child(right))
    }

    fn details(
        &self,
        ui: &Ui,
        s: &Snapshot,
        peer: &PeerInfo,
        live: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = ui.t;
        let bridge = self.store.read(cx).bridge.clone();
        let os = std::env::consts::OS;
        let kind = model::device_kind(os);
        let p = &peer.peer;
        let id = p.id;
        let platform = peer.session.as_ref().map_or("Offline".to_string(), |s| {
            model::platform_label(&s.platform)
        });
        let controlling = s.ownership == (OwnershipInfo::Controlling { peer: id });
        let online = peer.session.is_some();
        let run = |command: Command| {
            let bridge = bridge.clone();
            move |_: &gpui::ClickEvent, _: &mut Window, _: &mut App| bridge.run(&command)
        };

        // Without local capture an episode would start but carry no input.
        let capture = s.running.capture;
        let control = if controlling {
            ui.button("control", "Stop", Kind::Primary)
                .aria_label(SharedString::from(format!("Stop controlling {}", p.name)))
                .when(live, |b| b.on_click(run(Command::Stop)))
        } else {
            let why = if !capture {
                Some(format!("Needs Settings: {}", model::CAPTURE_SETTING))
            } else if !online {
                Some("The device is offline".to_string())
            } else {
                None
            };
            ui.button("control", "Control", Kind::Primary)
                .aria_label(SharedString::from(format!("Control {}", p.name)))
                .when_some(why, |b, why| b.opacity(0.55).aria_description(why))
                .when(live && online && capture, |b| {
                    b.on_click(run(Command::Control(id)))
                })
        };
        let top = ui
            .card()
            .p(px(16.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .child(ui.heading("device-name", p.name.clone(), 2))
                            .child(ui.muted(
                                "device-about",
                                format!("{platform} · {}", model::short_id(&id)),
                            )),
                    )
                    .child(
                        div().flex().flex_none().gap(px(10.)).child(control).child(
                            ui.button("show-display", "Show a display…", Kind::Normal)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.go(Page::Displays, cx)),
                                ),
                        ),
                    ),
            )
            .when(!capture && !controlling, |d| {
                d.child(
                    ui.muted(
                        "control-needs-capture",
                        format!(
                            "To control it, turn on \u{201c}{}\u{201d} in Settings.",
                            model::CAPTURE_SETTING
                        ),
                    )
                    .mt(px(10.)),
                )
            });

        let rows = model::permission_rows(s, peer, os);
        let permissions = ui.card().children(rows.iter().enumerate().map(|(i, row)| {
            let switch = ui
                .switch(
                    eid(format!("allow-{}", i)),
                    row.title.clone(),
                    row.detail.clone(),
                    row.on,
                    row.locked,
                )
                .when(live && !row.locked, |d| d.on_click(run(row.toggle(id))));
            ui.setting(i == 0, row.title.clone(), row.detail.clone(), switch)
        }));

        let session = peer.session.as_ref();
        let address = session
            .map(|s| s.addr.to_string())
            .or_else(|| p.addrs.first().map(|a| format!("{a} (last)")))
            .unwrap_or_else(|| "Unknown".into());
        let rtt = session.map_or("Offline".into(), |s| model::rtt_label(s.rtt_ms));
        let by = session.map_or("-".to_string(), |session| {
            if session.dialed_by_self {
                s.device.name.clone()
            } else {
                p.name.clone()
            }
        });
        let kv = [
            ("Address", address),
            ("Round trip", rtt),
            ("Connected by", by),
            ("Paired since", model::date_label(p.paired_at)),
        ];
        let ping = model::last_ping(&s.lines, &id).map(model::ping_summary);
        let actions = if self.confirm_unpair {
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .mt(px(12.))
                .child(ui.text(
                    "unpair-question",
                    format!("Unpair {}? Pair again to undo.", p.name),
                ))
                .child(
                    ui.button("unpair-confirm", "Unpair", Kind::Danger)
                        .when(live, |b| b.on_click(run(Command::Unpair(id)))),
                )
                .child(
                    ui.button("unpair-cancel", "Cancel", Kind::Normal)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_unpair = false;
                            cx.notify();
                        })),
                )
        } else {
            div()
                .flex()
                .gap(px(10.))
                .mt(px(12.))
                .child(
                    ui.button("ping", "Ping", Kind::Normal)
                        .aria_label(SharedString::from(format!("Ping {}", p.name)))
                        .when(live && online, |b| b.on_click(run(Command::Ping(id)))),
                )
                .child(
                    ui.button("keymap", "Key map…", Kind::Normal)
                        .on_click(cx.listener(|this, _, _, cx| this.go(Page::KeyMaps, cx))),
                )
                .child(
                    ui.button("unpair", "Unpair", Kind::Danger)
                        .aria_label(SharedString::from(format!("Unpair {}", p.name)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_unpair = true;
                            cx.notify();
                        })),
                )
        };
        let connection = ui
            .card()
            .p(px(16.))
            .children(kv.into_iter().enumerate().map(|(i, (key, value))| {
                let spoken = SharedString::from(format!("{key}: {value}"));
                div()
                    .flex()
                    .py(px(3.))
                    .text_size(px(12.5))
                    .child(div().w(px(130.)).flex_none().text_color(t.muted).child(key))
                    .child(ui.text(eid(format!("kv-{i}")), value).aria_label(spoken))
            }))
            .when_some(ping, |d, ping| {
                d.child(ui.muted("ping-result", ping).mt(px(8.)))
            })
            .child(actions);

        div()
            .flex()
            .flex_col()
            .child(top)
            .child(ui.label(
                "permissions-label",
                format!("What {} may do on this {kind}", p.name),
            ))
            .child(permissions)
            .child(ui.label("connection-label", "Connection"))
            .child(connection)
    }

    fn settings(&self, ui: &Ui, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let title = ui.heading("page-title", "Settings", 1);
        let Some(s) = store.snapshot.clone() else {
            return div().child(title).child(
                ui.text("no-data", "Waiting for the background service.")
                    .text_color(ui.t.muted),
            );
        };
        let live = store.state == ServiceState::Connected;
        let bridge = store.bridge.clone();
        let os = std::env::consts::OS;
        let kind = model::device_kind(os);
        let t = ui.t;
        let rows = model::settings_rows(&s, os);
        let restart = rows.iter().any(|r| r.restart);
        let value = |id: &str, text: String| {
            ui.text(eid(id.to_string()), text)
                .flex_none()
                .px(px(10.))
                .py(px(5.))
                .min_w(px(110.))
                .rounded(px(6.))
                .border_1()
                .border_color(t.line)
                .bg(t.card)
        };

        let mut this_pc = vec![
            ui.setting(
                true,
                "Name",
                "What other devices show. Change with `wsf service --name <name>`",
                value("name-value", s.device.name.clone()),
            )
            .into_any_element(),
        ];
        for (i, row) in rows.iter().enumerate() {
            let detail = if row.restart {
                format!("{}. Applies after a restart", row.detail)
            } else {
                row.detail.clone()
            };
            let switch = ui
                .switch(
                    eid(format!("setting-{i}")),
                    row.title.clone(),
                    detail.clone(),
                    row.on,
                    false,
                )
                .when(live, |d| {
                    let bridge = bridge.clone();
                    let command = row.toggle();
                    d.on_click(move |_, _, _| bridge.run(&command))
                });
            this_pc.push(
                ui.setting(false, row.title.clone(), detail, switch)
                    .into_any_element(),
            );
        }

        let locked = |id: &str, on: bool, title: &str, detail: &str| {
            ui.switch(
                eid(id.to_string()),
                title.to_string(),
                detail.to_string(),
                on,
                true,
            )
        };
        let hotkey = model::hotkey(os);
        let safety = ui
            .card()
            .child(ui.setting(
                true,
                "Emergency release",
                format!("Gives this {kind} its input back, without the network"),
                ui.chip("hotkey", hotkey),
            ))
            .child(ui.setting(
                false,
                "End control on the security screen and lock screen",
                "Always on",
                locked(
                    "secure-screen",
                    true,
                    "End control on the security screen and lock screen",
                    "Always on",
                ),
            ))
            .child(ui.setting(
                false,
                "Keep copied passwords private",
                "Content a password manager marks as private is never sent. Always on",
                locked(
                    "private-clipboard",
                    true,
                    "Keep copied passwords private",
                    "Content a password manager marks as private is never sent. Always on",
                ),
            ));
        let network = ui
            .card()
            .child(ui.setting(
                true,
                "Port",
                "UDP (QUIC)",
                value("port-value", s.device.listen.port().to_string()),
            ))
            .child(ui.setting(
                false,
                "Address",
                "The address the service listens on",
                value("bind-value", s.device.listen.ip().to_string()),
            ));

        div()
            .flex()
            .flex_col()
            .max_w(px(760.))
            .child(title)
            .child(
                ui.muted("settings-sub", format!("For this {kind}."))
                    .mt(px(2.)),
            )
            .child(ui.label("this-pc-label", format!("This {kind}")))
            .child(ui.card().children(this_pc))
            .when(restart, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .mt(px(10.))
                        .child(
                            ui.text("restart-note", "Some changes apply after a restart.")
                                .text_color(t.warn),
                        )
                        .child(
                            ui.button("restart-service", "Restart the service", Kind::Normal)
                                .when(live, |b| {
                                    let bridge = bridge.clone();
                                    b.on_click(move |_, _, _| bridge.send(ToService::Restart))
                                }),
                        ),
                )
            })
            .child(ui.label("safety-label", "Safety"))
            .child(safety)
            .child(ui.label("network-label", "Network"))
            .child(network)
    }

    fn dialog(&self, ui: &Ui, prompt: &PairingPrompt, cx: &mut Context<Self>) -> impl IntoElement {
        let t = ui.t;
        let texts = model::pairing_texts(prompt);
        let store = self.store.read(cx);
        let bridge = store.bridge.clone();
        let here = store
            .snapshot
            .as_ref()
            .map(|s| s.device.name.clone())
            .unwrap_or_default();
        let groups = model::code_groups(&prompt.code);
        let spoken: Vec<String> = groups
            .iter()
            .map(|g| g.iter().map(char::to_string).collect::<Vec<_>>().join(" "))
            .collect();
        let answer = |accept: bool| {
            let bridge = bridge.clone();
            let id = prompt.id;
            move |_: &gpui::ClickEvent, _: &mut Window, _: &mut App| {
                bridge.send(ToService::Answer { prompt: id, accept });
            }
        };
        // In the dialog the buttons are the only tab stops.
        let button = |id: &str, label: &'static str, kind: Kind| {
            ui.button(eid(id.to_string()), label, kind).tab_stop(true)
        };
        let accept = button("pair-accept", texts.accept, Kind::Primary).on_click(answer(true));
        let reject = button("pair-reject", texts.reject, Kind::Normal).on_click(answer(false));
        let code = div()
            .id("pair-code")
            .role(Role::Label)
            .aria_label(SharedString::from(format!("Code {}", spoken.join(", "))))
            .flex()
            .gap(px(8.))
            .my(px(18.))
            .children(groups.iter().enumerate().flat_map(|(g, digits)| {
                let gap = (g > 0).then(|| div().w(px(10.)).into_any_element());
                gap.into_iter().chain(digits.iter().map(|digit| {
                    div()
                        .w(px(52.))
                        .h(px(64.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(9.))
                        .bg(t.card)
                        .border_1()
                        .border_color(t.line)
                        .text_size(px(30.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(digit.to_string())
                        .into_any_element()
                }))
            }));
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x0a0f1a80))
            .occlude()
            .child(
                div()
                    .id("pairing-dialog")
                    .role(Role::Dialog)
                    .aria_label(SharedString::from(texts.title.clone()))
                    .track_focus(&self.dialog_focus)
                    .w(px(480.))
                    .p(px(26.))
                    .rounded(px(12.))
                    .bg(t.bg)
                    .border_1()
                    .border_color(t.line)
                    .text_color(t.fg)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(ui.text("pair-here", here).font_weight(FontWeight::SEMIBOLD))
                            .child(ui.muted(
                                "pair-peer",
                                format!(
                                    "{} · {}",
                                    prompt.name,
                                    model::platform_label(&prompt.platform)
                                ),
                            )),
                    )
                    .child(ui.heading("pair-title", texts.title, 2).mt(px(14.)))
                    .child(ui.text("pair-body", texts.body).text_color(t.muted))
                    .child(code)
                    .child(ui.muted("pair-note", texts.note).mb(px(16.)))
                    .child(div().flex().gap(px(10.)).map(|d| {
                        if prompt.initiated {
                            d.child(accept).child(reject)
                        } else {
                            d.justify_end().child(reject).child(accept)
                        }
                    })),
            )
    }
}
