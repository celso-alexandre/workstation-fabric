//! The Devices page: the paired devices as tabs, who controls whom, what runs
//! with the chosen device now, and what it may do here.

use gpui::{
    AnyElement, Context, Div, FontWeight, SharedString, Stateful, div, prelude::*, relative,
};
use wsf_core::control::{OwnershipInfo, PeerInfo, Snapshot};
use wsf_core::kvm::Side;
use wsf_core::{Capability, DeviceId};

use super::art::Link;
use super::icons::Icon;
use super::kit::{Kind, MEDIUM, Tone, Type, Ui, eid, px};
use super::shell::picture;
use super::{Dialog, MainWindow, Page, on_run, send_files};
use crate::model::{self, ActivityKind, Command, PermissionRow};
use crate::{i18n, msg, tr, trn};

/// What a control says while the service has not confirmed its last change.
pub const WAITING: &str = msg!("Waiting for the service to confirm");

pub fn permission_icon(what: Capability) -> Icon {
    match what {
        Capability::Control => Icon::Pointer,
        Capability::View => Icon::Display,
        Capability::Extend => Icon::Plus,
        Capability::Clipboard => Icon::Clipboard,
        Capability::Audio => Icon::Sound,
        Capability::Microphone => Icon::Microphone,
        Capability::Files => Icon::Receive,
        Capability::Contexts => Icon::Layers,
        Capability::Awake => Icon::Sun,
        Capability::Camera => Icon::Camera,
    }
}

/// The link to the dialog with every permission.
pub fn all_permissions(count: usize) -> String {
    trn!("All {n} permissions", "All {n} permissions", n = count)
}

impl MainWindow {
    pub(super) fn devices(&mut self, ui: &Ui, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        // Without its service nothing here would be true.
        let Some(s) = store.live().cloned() else {
            return self.waiting(ui, Page::Devices, cx);
        };
        let secs_left = store.window_secs_left();
        let label = match secs_left {
            Some(left) => format!("{} · {}", tr!("Accepting requests"), model::countdown(left)),
            None => tr!("Pair device").into(),
        };
        let pair = ui
            .action("pair-window", Icon::Plus, label, Kind::Normal)
            .debug_selector(|| "pair-window".into())
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_dialog(Dialog::Pair, window, cx);
            }));
        let Some(selected) = self.select_valid(&s) else {
            let start = ui
                .action(
                    "pair-first",
                    Icon::Plus,
                    tr!("Find a device"),
                    Kind::Primary,
                )
                .mt(px(12.))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_dialog(Dialog::Pair, window, cx);
                }));
            return div()
                .child(ui.header(tr!("Devices"), None, None))
                .child(
                    self.panel(ui, false)
                        .flex()
                        .flex_col()
                        .items_center()
                        .text_center()
                        .py(px(34.))
                        .child(picture(Link::None, 300.))
                        .child(
                            ui.heading("first-title", tr!("Connect your first computer"), 2)
                                .mt(px(14.)),
                        )
                        .child(
                            ui.text(
                                "first-text",
                                tr!(
                                    "Open Workstation Fabric on both computers and connect them \
                                     to the same network."
                                ),
                            )
                            .max_w(px(400.))
                            .mt(px(6.))
                            .text_color(ui.t.muted),
                        )
                        .child(start),
                )
                .into_any_element();
        };
        let Some(peer) = s.peers.iter().find(|p| p.peer.id == selected) else {
            return self.waiting(ui, Page::Devices, cx);
        };

        let activity = self.activity(ui, &s, peer, cx);
        let access = self.access(ui, &s, peer, cx);
        let columns = match ui.wide() {
            true => div()
                .flex()
                .child(div().flex_1().min_w(px(0.)).pr(px(26.)).child(activity))
                .child(
                    div()
                        .w(relative(0.47))
                        .flex_none()
                        .pl(px(26.))
                        .border_l_1()
                        .border_color(ui.t.line)
                        .child(access),
                ),
            false => div()
                .flex()
                .flex_col()
                .gap(px(24.))
                .child(activity)
                .child(access),
        };
        let details = ui
            .action(
                "connection-details",
                Icon::Pulse,
                tr!("Connection details"),
                Kind::Quiet,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_dialog(Dialog::Connection(selected), window, cx);
            }));
        let arrange = ui
            .action(
                "edit-arrangement",
                Icon::Arrangement,
                tr!("Edit arrangement"),
                Kind::Link,
            )
            .on_click(cx.listener(|this, _, _, cx| this.go(Page::Arrangement, cx)));
        div()
            .child(ui.header(tr!("Devices"), None, [pair.into_any_element()]))
            .child(self.device_tabs(ui, &s, selected, cx))
            .child(self.connection(ui, &s, peer, cx))
            .child(columns.mt(px(if ui.low() { 18. } else { 24. })))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_between()
                    .mt(px(20.))
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(ui.t.line)
                    .child(details)
                    .child(arrange),
            )
            .into_any_element()
    }

    /// The tinted, dotted surface that carries the state of a connection.
    fn panel(&self, ui: &Ui, live: bool) -> Div {
        let (ground, edge) = match live {
            true => (ui.t.accent_soft, ui.t.grid),
            false => (ui.t.side, ui.t.line),
        };
        div()
            .relative()
            .overflow_hidden()
            .rounded(ui.panel_radius())
            .border_1()
            .border_color(edge)
            .bg(ground)
            .child(ui.dots(true))
    }

    /// Who controls whom, how good the connection is, and the actions on the
    /// device.
    fn connection(&self, ui: &Ui, s: &Snapshot, peer: &PeerInfo, cx: &Context<Self>) -> Div {
        let t = ui.t;
        let (id, name) = (peer.peer.id, peer.peer.name.clone());
        let kind = model::device_kind(std::env::consts::OS);
        let session = peer.session.as_ref();
        let link = match s.ownership {
            OwnershipInfo::Controlling { peer } if peer == id => Link::There,
            _ if model::controllers(s).contains(&id) => Link::Here,
            _ => Link::None,
        };
        let (cap, title) = match (session, link) {
            (None, _) => (tr!("Offline"), name.clone()),
            (_, Link::There) => (tr!("Keyboard & mouse"), tr!("Controlling {name}", name)),
            (_, Link::Here) => (
                tr!("Keyboard & mouse"),
                tr!("{name} controls this {kind}", name, kind),
            ),
            _ => (tr!("Connected"), name.clone()),
        };
        let edge = match peer.placement {
            Some(Side::Left) => tr!("Left edge"),
            Some(Side::Right) => tr!("Right edge"),
            Some(Side::Above) => tr!("Above edge"),
            Some(Side::Below) => tr!("Below edge"),
            None => tr!("No edge assigned"),
        };
        let about = match session {
            Some(session) => format!(
                "{}  ·  {}  ·  {edge}",
                model::platform_label(&session.platform),
                tr!("{time} round trip", time = model::rtt_label(session.rtt_ms))
            ),
            None => tr!("Open Workstation Fabric on {name} to reconnect.", name),
        };

        let store = self.store.read(cx);
        let capture = s.running.capture;
        let (label, icon, command, spoken) = match link {
            Link::There => (
                tr!("Stop control"),
                Icon::Stop,
                Command::Stop,
                tr!("Stop controlling {name}", name),
            ),
            Link::Here => (
                tr!("Release"),
                Icon::Stop,
                Command::Release,
                tr!(
                    "Take control back from {name}",
                    name = model::controllers_words(s)
                ),
            ),
            Link::None => (
                tr!("Control"),
                Icon::Pointer,
                Command::Control(id),
                tr!("Control {name}", name),
            ),
        };
        let blocked = if store.is_waiting(&command) {
            Some(i18n::text(WAITING))
        } else if link != Link::None {
            None
        } else if session.is_none() {
            Some(tr!("The device is offline"))
        } else if !capture {
            // Without local capture an episode would start but carry no input.
            Some(tr!(
                "Needs Settings: Control other devices from this keyboard and mouse"
            ))
        } else {
            None
        };
        let control = ui
            .action("control", icon, label, Kind::Primary)
            .debug_selector(|| "control".into())
            .aria_label(spoken);
        let control = match blocked {
            Some(why) => ui.off(control, why),
            None => control.on_click(on_run(&self.store, command)),
        };
        let send = ui
            .action("send-file", Icon::Send, tr!("Send file"), Kind::Normal)
            .aria_label(tr!("Send a file to {name}", name));
        let send = match model::send_file_block(s, peer) {
            Some(why) => ui.off(send, why),
            None => {
                let store = self.store.clone();
                send.on_click(move |_, _, cx| send_files(&store, id, cx))
            }
        };
        let wake = ui
            .action("wake", Icon::Sun, tr!("Wake"), Kind::Normal)
            .aria_label(match peer.session {
                Some(_) => tr!("Turn the display of {name} on", name),
                None => tr!("Start {name}", name),
            });
        let wake = match model::wake_block(peer) {
            Some(why) => ui.off(wake, why),
            None => wake.on_click(on_run(&self.store, Command::Wake(id))),
        };
        // Control has its display on already.
        let wake = (link == Link::None).then_some(wake);
        let tight = ui.narrow() || wake.is_some();
        let show = ui
            .action(
                "show-display",
                Icon::Display,
                tr!("Show display"),
                Kind::Normal,
            )
            .aria_label(tr!("Show a display of {name}", name));
        let show = match session {
            None => ui.off(show, tr!("The device is offline")),
            Some(_) => show.on_click(cx.listener(move |this, _, window, cx| {
                this.open_chooser(Some(id), window, cx);
            })),
        };
        let hint = (session.is_some() && !capture && link == Link::None).then(|| {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(4.))
                .mt(px(8.))
                .child(ui.muted(
                    "control-needs-capture",
                    tr!(
                        "To control it, turn on \u{201c}Control other devices from this keyboard \
                         and mouse\u{201d}."
                    ),
                ))
                .child(
                    ui.button("capture-settings", tr!("Open Settings"), Kind::Link)
                        .ml(px(-8.))
                        .on_click(cx.listener(|this, _, _, cx| this.go(Page::Settings, cx))),
                )
        });

        let live = session.is_some();
        let accent = if live { t.link } else { t.muted };
        let room = ui.page_width();
        let art = ui.wide().then(|| {
            let width = (room * if ui.low() { 0.345 } else { 0.39 }).min(330.);
            div()
                .absolute()
                .right(px(12.))
                .top_0()
                .bottom_0()
                .flex()
                .items_center()
                .child(picture(link, width).when(!live, |i| i.grayscale(true).opacity(0.58)))
        });
        let low = ui.low();
        self.panel(ui, live)
            .flex()
            .items_center()
            .min_h(px(if low { 156. } else { 182. }))
            .px(px(if low { 19. } else { 26. }))
            .py(px(if low { 14. } else { 20. }))
            .children(art)
            .child(
                div()
                    .relative()
                    .when(ui.wide(), |d| {
                        d.w(relative(if ui.narrow() { 0.65 } else { 0.62 }))
                    })
                    .min_w(px(0.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .when(link != Link::None, |d| {
                                d.child(ui.icon(Icon::Pointer, 15., accent))
                            })
                            .child(ui.cap(cap).text_color(accent)),
                    )
                    .child(
                        ui.heading("device-name", title, 2)
                            .debug_selector(|| "device-name".into())
                            .text_size(ui.size(Type::Hero))
                            .line_clamp(3)
                            .mt(px(5.))
                            .mb(px(4.)),
                    )
                    .child(ui.muted("device-about", about))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(8.))
                            .mt(px(if low { 14. } else { 21. }))
                            .children([control, send, show].into_iter().chain(wake).map(
                                // In one line where they fit.
                                |button| button.when(tight, |b| b.px(px(9.)).gap(px(6.))),
                            )),
                    )
                    .children(hint),
            )
    }

    /// What runs now. It comes from the sessions, never from permissions.
    fn activity(&self, ui: &Ui, s: &Snapshot, peer: &PeerInfo, cx: &Context<Self>) -> Div {
        let rows = model::activity_rows(s, peer, std::env::consts::OS);
        let none = match peer.session {
            None => {
                tr!("No active connections. Saved permissions apply when this device returns.")
            }
            Some(_) => tr!("Nothing runs with this device right now."),
        };
        let empty = rows.is_empty();
        div()
            .child(
                ui.heading("activity-title", tr!("Live activity"), 2)
                    .mb(px(4.)),
            )
            .when(empty, |d| {
                d.child(
                    ui.text("activity-none", none)
                        .mt(px(12.))
                        .text_color(ui.t.muted),
                )
            })
            .children(rows.into_iter().enumerate().map(|(i, row)| {
                let (icon, page) = match row.kind {
                    ActivityKind::Shown => (Icon::Display, Page::Displays),
                    ActivityKind::Viewed => (Icon::Eye, Page::Displays),
                    ActivityKind::Sound => (Icon::Sound, Page::Sound),
                    ActivityKind::Microphone => (Icon::Microphone, Page::Sound),
                    ActivityKind::Camera => (Icon::Camera, Page::Sound),
                    ActivityKind::Clipboard => (Icon::Clipboard, Page::Clipboard),
                };
                let tone = if row.warn { Tone::Warn } else { Tone::Muted };
                let detail = (row.detail, tone);
                self.lead(ui, format!("activity-{i}"), icon, row.title, detail, i == 0)
                    .on_click(cx.listener(move |this, _, _, cx| this.go(page, cx)))
            }))
    }

    /// The four permissions that matter most, and the way to all of them.
    fn access(&self, ui: &Ui, s: &Snapshot, peer: &PeerInfo, cx: &Context<Self>) -> Div {
        let os = std::env::consts::OS;
        let kind = model::device_kind(os);
        let (id, name) = (peer.peer.id, &peer.peer.name);
        let rows = model::permission_rows(s, peer, os);
        let count = rows.len();
        let mut access = div()
            .child(ui.heading("access-title", tr!("Access to this {kind}", kind), 2))
            .child(
                ui.muted("access-detail", tr!("What {name} can do here", name))
                    .mt(px(2.))
                    .mb(px(4.)),
            );
        let short = rows.iter().filter_map(|row| {
            let title = model::permission_in_short(row.what)?;
            Some((row, title))
        });
        for (i, (row, title)) in short.enumerate() {
            access = access.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .min_h(ui.pad(if ui.low() { 48. } else { 54. }))
                    .when(i > 0, |d| d.border_t_1().border_color(ui.t.line))
                    .child(div().px(px(2.)).child(ui.icon(
                        permission_icon(row.what),
                        18.,
                        ui.t.muted,
                    )))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .child(div().font_weight(MEDIUM).child(title))
                            // Why it cannot be changed here.
                            .when(row.locked, |d| {
                                d.child(ui.muted(eid(format!("locked-{i}")), row.detail.clone()))
                            }),
                    )
                    .child(self.permission_switch(ui, "allow", i, row, id, name, cx)),
            );
        }
        access.child(
            ui.alone(
                ui.more("all-permissions", all_permissions(count))
                    .debug_selector(|| "all-permissions".into())
                    .mt(px(8.))
                    .ml(px(-8.))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_dialog(Dialog::Access(id), window, cx);
                    })),
            ),
        )
    }

    /// The switch of a permission. It shows what the service last confirmed,
    /// and is dimmed while a change waits.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn permission_switch(
        &self,
        ui: &Ui,
        key: &str,
        i: usize,
        row: &PermissionRow,
        id: DeviceId,
        name: &str,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let command = row.toggle(id);
        let store = self.store.read(cx);
        let waiting = store.is_waiting(&command);
        let live = store.live().is_some();
        let detail = match waiting {
            true => SharedString::from(i18n::text(WAITING)),
            false => row.detail.clone().into(),
        };
        let label = i18n::labeled(&row.title, name);
        let off = row.locked || waiting || !live;
        // By the device's ID: the switch of one never becomes that of another.
        ui.switch(eid(format!("{key}-{id}-{i}")), label, detail, row.on, off)
            .debug_selector(|| format!("{key}-{i}"))
            .when(!off, |d| d.on_click(on_run(&self.store, command)))
    }

    /// Everything the device may do here, with what each permission means.
    pub(super) fn access_dialog(
        &self,
        ui: &Ui,
        s: &Snapshot,
        peer: &PeerInfo,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let os = std::env::consts::OS;
        let kind = model::device_kind(os);
        let (id, name) = (peer.peer.id, &peer.peer.name);
        let rows = model::permission_rows(s, peer, os);
        let mut sheet = self
            .frame(ui, tr!("Access to this {kind}", kind), 560., cx)
            .child(
                ui.text(
                    "access-text",
                    tr!(
                        "Allow {name} to use these features on {me}.",
                        name,
                        me = s.device.name
                    ),
                )
                .text_color(ui.t.muted)
                .mb(px(6.)),
            );
        for (i, row) in rows.iter().enumerate() {
            let words = ui.words(
                &format!("access-{i}"),
                row.title.clone(),
                row.detail.clone(),
                Tone::Muted,
            );
            sheet = sheet.child(
                ui.item(i == 0)
                    .py(ui.pad(9.))
                    .child(div().px(px(2.)).child(ui.icon(
                        permission_icon(row.what),
                        18.,
                        ui.t.muted,
                    )))
                    .child(words)
                    .child(self.permission_switch(ui, "access-allow", i, row, id, name, cx)),
            );
        }
        let done = ui
            .button("access-done", tr!("Done"), Kind::Primary)
            .on_click(cx.listener(|this, _, window, cx| this.close_dialog(window, cx)));
        sheet.child(self.dialog_buttons().child(done))
    }

    /// The connection in full: both identities, the address, the round trip,
    /// and what one does rarely.
    pub(super) fn connection_dialog(
        &self,
        ui: &Ui,
        s: &Snapshot,
        peer: &PeerInfo,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = &peer.peer;
        let id = p.id;
        let session = peer.session.as_ref();
        let kind = model::device_kind(std::env::consts::OS);
        let address = session
            .map(|s| s.addr.to_string())
            .or_else(|| {
                p.addrs
                    .first()
                    .map(|address| tr!("{address} (last)", address))
            })
            .unwrap_or_else(|| tr!("Unknown").into());
        let by = session.map_or("-".to_string(), |session| match session.dialed_by_self {
            true => s.device.name.clone(),
            false => p.name.clone(),
        });
        let rows = [
            (tr!("Name"), p.name.clone(), false),
            (
                tr!("System"),
                session.map_or(tr!("Offline").into(), |s| {
                    model::platform_label(&s.platform)
                }),
                false,
            ),
            (tr!("Address"), address, true),
            (
                tr!("Round trip"),
                session.map_or(tr!("Offline").into(), |s| model::rtt_label(s.rtt_ms)),
                true,
            ),
            (tr!("Connected by"), by, false),
            (tr!("Paired since"), model::date_label(p.paired_at), false),
            (tr!("Its identity"), id.to_string(), true),
            (tr!("Identity here"), s.device.id.to_string(), true),
        ];
        let ping = model::last_ping(&s.lines, &id).map(model::ping_summary);
        let ping_button = ui
            .button("ping", tr!("Ping"), Kind::Normal)
            .aria_label(tr!("Ping {name}", name = p.name));
        let ping_button = match session {
            Some(_) => ping_button.on_click(on_run(&self.store, Command::Ping(id))),
            None => ui.off(ping_button, tr!("The device is offline")),
        };
        self.frame(ui, tr!("Connection details"), 560., cx)
            .children(rows.into_iter().enumerate().map(|(i, (key, value, mono))| {
                let spoken = SharedString::from(i18n::labeled(key, &value));
                let value = ui
                    .text(eid(format!("kv-{i}")), value)
                    .aria_label(spoken)
                    .when(mono, |d| {
                        d.font_family(ui.mono.clone())
                            .text_size(ui.size(Type::Small))
                    });
                ui.labeled(132., key, value)
                    .py(ui.pad(6.))
                    .when(i > 0, |d| d.border_t_1().border_color(ui.t.line))
            }))
            .children(ping.map(|text| ui.muted("ping-result", text).mt(px(8.))))
            .child(
                self.dialog_buttons()
                    .justify_start()
                    .child(ping_button)
                    .child(
                        ui.button("keymap", tr!("Key map…"), Kind::Normal)
                            .aria_label(tr!("Key map for {name}", name = p.name))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.close_dialog(window, cx);
                                this.selected = Some(id);
                                this.go(Page::KeyMaps, cx);
                            })),
                    )
                    .child(
                        ui.button("diagnostics", tr!("Diagnostics"), Kind::Normal)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_dialog(window, cx);
                                this.go(Page::Diagnostics, cx);
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        ui.button("unpair", tr!("Unpair…"), Kind::Danger)
                            .aria_label(tr!("Unpair {name}", name = p.name))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_dialog(Dialog::Unpair(id), window, cx);
                            })),
                    ),
            )
            .child(
                ui.muted(
                    "identity-note",
                    tr!(
                        "Two devices can have one name. The identity of this {kind} and of the \
                         other device never repeats.",
                        kind
                    ),
                )
                .font_weight(FontWeight::NORMAL)
                .mt(px(12.)),
            )
    }
}
