//! The dialogs of the window, and the pairing question of the service.

use gpui::{
    AnyElement, App, Context, Div, FontWeight, Role, SharedString, Stateful, Window, div,
    prelude::*,
};
use wsf_core::control::PairingPrompt;
use wsf_core::{Capability, DeviceId};

use super::devices::WAITING;
use super::icons::Icon;
use super::kit::{Kind, Tone, Type, Ui, eid, px};
use super::shell::device_icon;
use super::{Dialog, MainWindow, on_run};
use crate::bridge::ToService;
use crate::model::{self, Command};
use crate::{i18n, tr, trn};

/// How long pairing requests are accepted, in seconds.
const ACCEPT_SECS: u64 = 120;

impl MainWindow {
    pub(super) fn dialog_sheet(
        &self,
        ui: &Ui,
        dialog: Dialog,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        let snapshot = self.store.read(cx).live().cloned();
        let peer = |id: DeviceId| {
            let s = snapshot.as_ref()?;
            Some((s, s.peers.iter().find(|p| p.peer.id == id)?))
        };
        Some(match dialog {
            Dialog::Pair => self.pair_dialog(ui, cx),
            Dialog::Access(id) => {
                let (s, peer) = peer(id)?;
                self.access_dialog(ui, s, peer, cx)
            }
            Dialog::Connection(id) => {
                let (s, peer) = peer(id)?;
                self.connection_dialog(ui, s, peer, cx)
            }
            Dialog::Unpair(id) => {
                let (_, peer) = peer(id)?;
                let name = &peer.peer.name;
                let text = tr!(
                    "{name} loses its access here, and this device loses its access there. Pair \
                     the two again to undo it.",
                    name
                );
                let action = (tr!("Cancel"), tr!("Unpair"), Kind::Danger);
                self.question(
                    ui,
                    tr!("Unpair {name}?", name),
                    text,
                    action,
                    cx,
                    move |this, cx| {
                        this.send(Command::Unpair(id), cx);
                    },
                )
            }
            Dialog::Echo(id) => {
                let (_, peer) = peer(id)?;
                let kind = model::device_kind(std::env::consts::OS);
                let name = &peer.peer.name;
                let text = tr!(
                    "{name} listens to this {kind}'s microphone. Playing its microphone here at \
                     the same time would send each back to the other. Turn off its access to this \
                     {kind}'s microphone to hear it here.",
                    name,
                    kind
                );
                let command = Command::Allow {
                    peer: id,
                    what: Capability::Microphone,
                    on: false,
                };
                let action = (tr!("Keep paused"), tr!("Turn off access"), Kind::Primary);
                self.question(
                    ui,
                    tr!("Why it is paused").into(),
                    text,
                    action,
                    cx,
                    move |this, cx| {
                        this.send(command.clone(), cx);
                    },
                )
            }
            Dialog::Show => self.show_dialog(ui, snapshot.as_ref()?, cx)?,
            Dialog::RenameTheme => self.rename_theme_dialog(ui, window, cx),
            Dialog::DeleteTheme => self.delete_theme_dialog(ui, cx),
        })
    }

    /// A dialog with a text, a way out and one action. Both close it. The three
    /// words are the way out, the action and the action's kind.
    pub(super) fn question(
        &self,
        ui: &Ui,
        title: String,
        text: String,
        (keep, act, kind): (&'static str, &'static str, Kind),
        cx: &Context<Self>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let keep = ui
            .button("question-keep", keep, Kind::Normal)
            .on_click(cx.listener(|this, _, window, cx| this.close_dialog(window, cx)));
        let act = ui
            .button("question-act", act, kind)
            .debug_selector(|| "question-act".into())
            .on_click(cx.listener(move |this, _, window, cx| {
                action(this, cx);
                this.close_dialog(window, cx);
            }));
        self.frame(ui, title, 480., cx)
            .child(ui.text("question-text", text).text_color(ui.t.muted))
            .child(self.dialog_buttons().child(keep).child(act))
    }

    /// Pairing from either side: ask a device that was found, or wait for one
    /// to ask.
    fn pair_dialog(&self, ui: &Ui, cx: &Context<Self>) -> Stateful<Div> {
        let store = self.store.read(cx);
        let kind = model::device_kind(std::env::consts::OS);
        let secs_left = store.window_secs_left();
        let snapshot = store.live();
        let found = snapshot.map(model::unpaired_discovered).unwrap_or_default();
        let count = found.len();
        let rows = found.iter().enumerate().map(|(i, d)| {
            let id = d.id;
            let status = model::discovered_status(d);
            let button = ui
                .button(eid(format!("pair-{id}")), tr!("Pair"), Kind::Primary)
                .aria_label(tr!("Pair with {name}", name = d.name));
            let command = Command::Pair(id);
            let button = match store.is_waiting(&command) {
                true => ui.off(button, i18n::text(WAITING)),
                false => button.on_click(on_run(&self.store, command)),
            };
            ui.item(i == 0)
                .id(eid(format!("found-{id}")))
                .role(Role::ListItem)
                .aria_label([d.name.as_str(), &status].join(tr!("list|, ")))
                .aria_position_in_set(i + 1)
                .aria_size_of_set(count)
                .child(ui.tile(device_icon(&d.name), false))
                .child(ui.words(&format!("found-{i}"), d.name.clone(), status, Tone::Muted))
                .child(button)
        });
        let none = match snapshot {
            None => tr!("The background service is not connected."),
            Some(s) if s.running.discovery => tr!("No other devices found on this network yet."),
            Some(_) => tr!("Finding devices is off. Turn it on in Settings."),
        };
        let accept = match secs_left {
            Some(left) => ui
                .chip(
                    "accepting",
                    tr!(
                        "Accepting requests for {time}",
                        time = model::countdown(left)
                    ),
                )
                .into_any_element(),
            None => {
                let button = ui
                    .button("pair-accept-window", accept_label(), Kind::Normal)
                    .debug_selector(|| "pair-accept-window".into());
                match snapshot {
                    Some(_) => button.on_click(on_run(&self.store, Command::Accept(ACCEPT_SECS))),
                    None => ui.off(button, tr!("The background service is not connected")),
                }
                .into_any_element()
            }
        };
        self.frame(ui, tr!("Pair a device"), 500., cx)
            .child(
                ui.text(
                    "pair-text",
                    tr!(
                        "Open Workstation Fabric on the other computer. Both then show a code to \
                         compare."
                    ),
                )
                .text_color(ui.t.muted),
            )
            .child(ui.label("network-label", tr!("On this network")))
            .child(
                div()
                    .id("discovered")
                    .role(Role::List)
                    .aria_label(tr!("Devices on this network"))
                    .children(rows)
                    .when(count == 0, |d| {
                        d.child(ui.muted("no-found", none).my(px(8.)))
                    }),
            )
            .child(ui.label("accept-label", tr!("Or let the other computer ask")))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        ui.muted(
                            "accept-text",
                            tr!(
                                "This {kind} answers pairing requests only while you allow it.",
                                kind
                            ),
                        )
                        .flex_1()
                        .min_w(px(180.)),
                    )
                    .child(accept),
            )
    }

    /// The service asks whether the codes match. Only an answer closes it: the
    /// code expires by itself.
    pub(super) fn pairing_dialog(
        &self,
        ui: &Ui,
        prompt: &PairingPrompt,
        cx: &Context<Self>,
    ) -> AnyElement {
        let t = ui.t;
        let texts = model::pairing_texts(prompt);
        let store = self.store.read(cx);
        let bridge = store.bridge.clone();
        let here = store.snapshot.as_ref().map(|s| s.device.name.clone());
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
        let accept = ui
            .button("pair-accept", texts.accept, Kind::Primary)
            .on_click(answer(true));
        let reject = ui
            .button("pair-reject", texts.reject, Kind::Normal)
            .on_click(answer(false));
        let code = div()
            .id("pair-code")
            .role(Role::Label)
            .aria_label(SharedString::from(tr!(
                "Code {digits}",
                digits = spoken.join(", ")
            )))
            .flex()
            .justify_center()
            .gap(px(24.))
            .my(px(18.))
            .py(px(16.))
            .rounded(ui.group_radius())
            .bg(t.accent_soft)
            .text_color(t.link)
            .font_family(ui.mono.clone())
            .text_size(ui.size(Type::Code))
            .children(groups.iter().map(|digits| {
                // Digits stand apart, so none is skipped when it is read aloud.
                let digits = digits.iter().map(|digit| div().child(digit.to_string()));
                div().flex().gap(px(5.)).children(digits)
            }));
        let side = |icon: Icon, id: &'static str, name: String, about: String| {
            div()
                .flex()
                .flex_1()
                .items_center()
                .gap(px(9.))
                .min_w(px(0.))
                .child(ui.icon(icon, 20., t.muted))
                .child(
                    div()
                        .min_w(px(0.))
                        .child(
                            ui.text(id, name)
                                .font_weight(FontWeight::SEMIBOLD)
                                .line_clamp(2),
                        )
                        .child(ui.muted(eid(format!("{id}-about")), about)),
                )
        };
        let kind = model::device_kind(std::env::consts::OS);
        let platform = model::platform_label(&prompt.platform);
        let sides = div()
            .flex()
            .items_center()
            .gap(px(14.))
            .mt(px(14.))
            .child(side(
                Icon::Display,
                "pair-here",
                here.unwrap_or_default(),
                tr!("This {kind}", kind),
            ))
            .child(ui.icon(Icon::Arrow, 17., t.link))
            .child(side(
                device_icon(&prompt.name),
                "pair-peer",
                prompt.name.clone(),
                platform,
            ));
        let sheet = self
            .sheet(ui, texts.title.clone(), 500.)
            .child(
                ui.heading("pair-title", texts.title, 2)
                    .text_size(ui.size(Type::Dialog)),
            )
            .child(sides)
            .child(
                ui.text("pair-body", texts.body)
                    .mt(px(14.))
                    .text_color(t.muted),
            )
            .child(code)
            .child(ui.muted("pair-note", texts.note))
            .child(self.dialog_buttons().child(reject).child(accept));
        self.over_page(ui, format!("pairing-{}", prompt.id), sheet)
    }
}

/// The button that lets the other computer ask to pair.
pub fn accept_label() -> String {
    trn!(
        "Accept requests for {n} min",
        "Accept requests for {n} min",
        n = ACCEPT_SECS / 60
    )
}
