//! The "Sound and camera" page: per device what plays here, whether its camera
//! is used here, and who hears and sees this one, each direction under its own
//! title, with the counters folded away (D51, D87).

use gpui::{AnyElement, Context, Div, FontWeight, SharedString, Stateful, div, prelude::*};
use wsf_core::Capability;
use wsf_core::audio::{AudioSource, Destination};
use wsf_core::control::{PeerInfo, Snapshot};

use super::devices::{WAITING, permission_icon};
use super::icons::Icon;
use super::kit::{Kind, Slide, Tone, Ui, eid, px};
use super::shell::Choice;
use super::{Dialog, MainWindow, Page, Store, install_buttons, on_run};
use crate::model::{self, CameraRow, SoundRow};

impl MainWindow {
    pub(super) fn sound(&self, ui: &Ui, cx: &Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let Some(s) = store.snapshot.clone() else {
            return self.waiting(ui, Page::Sound, cx);
        };
        let os = std::env::consts::OS;
        let kind = model::device_kind(os);
        let mut page = div().child(ui.header(
            Page::Sound.title(),
            Some(format!(
                "Choose what plays here, which camera you use, and who can hear and see this \
                 {kind}."
            )),
            None,
        ));
        let paired = model::paired_in_order(&s);
        if paired.is_empty() {
            page = page
                .child(ui.text("played-none", "Nothing is paired."))
                .child(
                    ui.alone(
                        ui.more("go-devices", "Pair a device")
                            .ml(px(-8.))
                            .on_click(cx.listener(|this, _, _, cx| this.go(Page::Devices, cx))),
                    ),
                );
        }
        for (n, peer) in paired.into_iter().enumerate() {
            if peer.session.is_some() {
                page = page.children(self.sound_of(ui, &s, n, peer, cx));
                continue;
            }
            // An offline device keeps its settings, folded until it is needed.
            let title = format!("{} · Offline", peer.peer.name);
            let (head, open) = self.fold(ui, format!("sound-{}", peer.peer.id), title, cx);
            page = page
                .child(head.mt(px(18.)))
                .when(open, |d| d.children(self.sound_of(ui, &s, n, peer, cx)));
        }
        page.children(camera_setup(ui, &s, os))
            .child(self.sound_diagnostics(ui, &s, cx))
            .into_any_element()
    }

    /// Both directions between this device and one other.
    fn sound_of(
        &self,
        ui: &Ui,
        s: &Snapshot,
        n: usize,
        peer: &PeerInfo,
        cx: &Context<Self>,
    ) -> [Div; 2] {
        let os = std::env::consts::OS;
        let kind = model::device_kind(os);
        let (id, name) = (peer.peer.id, peer.peer.name.clone());
        let here = format!("This {kind}");
        let route = |key: &str, from: &str, to: &str| {
            div()
                .id(eid(format!("route-{key}-{n}")))
                .role(gpui::Role::Heading)
                .aria_level(2)
                .aria_label(format!("From {from} to {to}"))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(12.))
                .mt(px(if n == 0 && key == "in" { 4. } else { 26. }))
                .mb(px(8.))
                .text_size(ui.size(super::kit::Type::Heading))
                .font_weight(FontWeight::SEMIBOLD)
                .child(div().min_w(px(0.)).child(from.to_string()))
                .child(ui.icon(Icon::Arrow, 18., ui.t.link))
                .child(div().min_w(px(0.)).child(to.to_string()))
        };
        let rows = model::sound_rows(s).into_iter().filter(|r| r.peer == id);
        let played = rows.enumerate().map(|(i, row)| {
            let key = format!("sound-{id}-{}", row.source.word());
            self.played(ui, &key, s, row, i == 0, cx)
        });
        let played = div().child(route("in", &name, &here)).child(
            ui.group().children(played).child(self.camera(
                ui,
                &model::camera_row(s, peer, os),
                &name,
                cx,
            )),
        );

        let mut heard = ui.group();
        for (i, row) in model::heard_rows(s, peer, os).into_iter().enumerate() {
            let p = &row.permission;
            let tone = match (row.live, p.what) {
                (true, Capability::Microphone | Capability::Camera) => Tone::Warn,
                (true, _) => Tone::Ok,
                _ => Tone::Muted,
            };
            let key = format!("heard-{n}");
            let switch = self.permission_switch(ui, &format!("{key}-allow"), i, p, id, &name, cx);
            heard = heard.child(
                ui.item(i == 0)
                    .child(ui.tile(permission_icon(p.what), row.live))
                    .child(ui.words(&format!("{key}-{i}"), row.title, row.detail, tone))
                    .child(switch),
            );
        }
        let heard = div().child(route("out", &here, &name)).child(heard);
        [played, heard]
    }

    /// One sound of a device: whether it plays here, and while it does its
    /// volume, mute and output.
    fn played(
        &self,
        ui: &Ui,
        key: &str,
        s: &Snapshot,
        row: SoundRow,
        first: bool,
        cx: &Context<Self>,
    ) -> Div {
        let store = self.store.read(cx);
        let live = store.live().is_some();
        let (peer, source) = (row.peer, row.source);
        let name = model::peer_name(s, &peer);
        let kind = model::device_kind(std::env::consts::OS);
        let title = match source {
            AudioSource::System => "System sound",
            AudioSource::Microphone => "Microphone",
        };
        let playing = row.on && row.state.as_deref() == Some("Playing");
        let (detail, tone) = match (&row.state, row.locked) {
            _ if row.echo => (
                format!("Paused to prevent echo: {name} listens to this {kind}'s microphone"),
                Tone::Warn,
            ),
            (Some(_), _) if playing && row.muted => ("Muted".to_string(), Tone::Muted),
            (Some(state), _) => (state.clone(), Tone::Muted),
            (None, true) => (format!("This {kind} cannot play sound"), Tone::Muted),
            (None, false) => ("Playback off".into(), Tone::Muted),
        };
        let icon = match source {
            AudioSource::System => Icon::Volume,
            AudioSource::Microphone => Icon::Microphone,
        };
        let toggle = row.toggle();
        let waiting = store.is_waiting(&toggle);
        let off = row.locked || waiting || !live;
        let spoken = format!("Play {} here", row.title);
        let state = if waiting {
            WAITING.to_string()
        } else {
            detail.clone()
        };
        let switch = ui
            .switch(eid(format!("{key}-play")), spoken, state, row.on, off)
            .debug_selector(|| format!("{key}-play"))
            .when(!off, |d| d.on_click(on_run(&self.store, toggle)));
        let review = row.echo.then(|| {
            ui.button(eid(format!("{key}-review")), "Review", Kind::Link)
                .aria_label(format!("Why {} is paused", row.title))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_dialog(Dialog::Echo(peer), window, cx);
                }))
        });
        let top = ui
            .item(true)
            .child(ui.tile(icon, playing))
            .child(ui.words(key, title, detail, tone))
            .children(review)
            .child(switch);
        div()
            .when(!first, |d| d.border_t_1().border_color(ui.t.line))
            .child(top)
            .when(row.on, |d| {
                d.child(self.volume_row(ui, key, &row, live, cx))
            })
    }

    /// Whether the camera of a device is used here.
    fn camera(&self, ui: &Ui, row: &CameraRow, name: &str, cx: &Context<Self>) -> Div {
        let store = self.store.read(cx);
        let key = format!("camera-{}", row.peer);
        let toggle = row.toggle();
        let waiting = store.is_waiting(&toggle);
        let off = row.locked || waiting || store.live().is_none();
        let state = match waiting {
            true => WAITING.to_string(),
            false => row.detail.clone(),
        };
        let spoken = format!("Use {name}'s camera here");
        let switch = ui
            .switch(eid(format!("{key}-use")), spoken, state, row.on, off)
            .debug_selector(|| format!("{key}-use"))
            .when(!off, |d| d.on_click(on_run(&self.store, toggle)));
        let words = ui.words(&key, "Camera", row.detail.clone(), Tone::Muted);
        let note = (row.note).map(|note| ui.muted(eid(format!("{key}-note")), note).mt(px(2.)));
        ui.item(false)
            .child(ui.tile(Icon::Camera, row.running))
            .child(words.children(note))
            .child(switch)
    }

    fn volume_row(
        &self,
        ui: &Ui,
        key: &str,
        row: &SoundRow,
        live: bool,
        cx: &Context<Self>,
    ) -> Div {
        let store = self.store.read(cx);
        let (peer, source) = (row.peer, row.source);
        let (label, icon) = match row.muted {
            true => ("Unmute", Icon::Muted),
            false => ("Mute", Icon::Volume),
        };
        let command = row.mute();
        let mute = ui
            .action(eid(format!("{key}-mute")), icon, label, Kind::Normal)
            .aria_label(format!("{label} {}", row.title));
        let mute = match live && !store.is_waiting(&command) {
            true => mute.on_click(on_run(&self.store, command)),
            false => ui.off(mute, WAITING),
        };
        let volume = store.volume(peer, source, row.volume);
        let slide = Slide {
            id: format!("{key}-volume").into(),
            label: format!("Volume of {}", row.title).into(),
            value: f32::from(volume),
            range: (0., 100.),
            step: 5.,
            fine: 1.,
            text: format!("{volume}%").into(),
            track: None,
            held: self.held.clone(),
        };
        let slider = self.slider(ui, slide, cx, move |this, value, _, cx| {
            let value = value as u8;
            this.store.update(cx, |s, cx| {
                let known = s.live().and_then(|snapshot| {
                    model::listen_of(snapshot, &peer, source).map(|l| l.volume)
                });
                // Each new step goes out, so the ear follows the hand.
                if known.is_some_and(|known| s.volume(peer, source, known) != value) {
                    s.set_volume(peer, source, value);
                    cx.notify();
                }
            });
        });
        let number = ui
            .text(eid(format!("{key}-percent")), format!("{volume}%"))
            .w(px(48.))
            .flex_none()
            .text_right()
            .font_weight(FontWeight::SEMIBOLD);
        let output = row.play_on.clone().map(|locked| {
            let current = model::destination_title(row.to);
            let button = ui
                .button(eid(format!("{key}-to")), current.clone(), Kind::Normal)
                .aria_label(format!("Play {} on: {current}", row.title));
            let choice = |to: Destination| {
                let command = row.play_on(to);
                Choice::new(
                    model::destination_title(to),
                    move |this: &mut MainWindow, _, cx| {
                        this.send(command.clone(), cx);
                    },
                )
                .picked(row.to == to)
            };
            match (locked, live) {
                (None, true) => {
                    let choices = vec![
                        choice(Destination::Speakers),
                        choice(Destination::VirtualMicrophone),
                    ];
                    let id = SharedString::from(format!("{key}-to"));
                    self.menu_named(ui, id, ui.opens(button), true, choices, cx)
                        .into_any_element()
                }
                (why, _) => {
                    let why = why.unwrap_or_else(|| WAITING.into());
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.))
                        .child(ui.off(button, why.clone()))
                        .child(ui.muted(eid(format!("{key}-to-why")), why))
                        .into_any_element()
                }
            }
        });
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(12.))
            .pb(ui.pad(14.))
            .child(mute)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .min_w(px(190.))
                    .gap(px(8.))
                    .child(slider)
                    .child(number),
            )
            .children(output)
    }

    /// What this device can do with sound, and the counters of what runs. On
    /// macOS the virtual microphone's plug-in is managed here (D56), outside the
    /// fold.
    fn sound_diagnostics(&self, ui: &Ui, s: &Snapshot, cx: &Context<Self>) -> Div {
        let os = std::env::consts::OS;
        let plugin = {
            let store = self.store.read(cx);
            model::microphone_row(&store.microphone, &s.virtual_microphone, os)
        };
        let plugin = plugin.map(|row| {
            let state = match s.virtual_microphone {
                wsf_core::audio::VirtualMicrophone::Ready => "Ready",
                _ => "Not ready",
            };
            let actions = install_buttons(ui, "microphone", &row, Store::change_microphone, cx);
            let detail = format!("{state}. {}", row.detail);
            ui.group().mt(px(26.)).child(
                ui.item(true)
                    .flex_wrap()
                    .child(ui.tile(Icon::Microphone, state == "Ready"))
                    .child(
                        ui.words("microphone", model::VIRTUAL_MICROPHONE, detail, Tone::Muted)
                            .min_w(px(220.)),
                    )
                    .children(actions),
            )
        });
        let (head, open) = self.fold(ui, "sound-diagnostics", "Audio diagnostics", cx);
        let line = |i: usize, title: String, value: String| -> Stateful<Div> {
            let spoken = SharedString::from(format!("{title}: {value}"));
            div()
                .id(eid(format!("this-{i}")))
                .role(gpui::Role::Label)
                .aria_label(spoken)
                .flex()
                .gap(px(12.))
                .py(px(3.))
                .text_size(ui.size(super::kit::Type::Small))
                .child(
                    div()
                        .w(px(190.))
                        .flex_none()
                        .text_color(ui.t.muted)
                        .child(title),
                )
                .child(div().flex_1().min_w(px(0.)).child(value))
        };
        let abilities = model::sound_abilities(s, os).into_iter();
        let lines = abilities.chain(model::sound_counters(s)).enumerate();
        let lines: Vec<_> = lines
            .map(|(i, (title, value))| line(i, title, value))
            .collect();
        div().children(plugin).child(
            div()
                .mt(px(22.))
                .border_b_1()
                .border_color(ui.t.line)
                .child(head)
                .when(open, |d| d.child(div().pb(px(12.)).children(lines))),
        )
    }
}

/// How to get the virtual camera, while it is missing.
fn camera_setup(ui: &Ui, s: &Snapshot, os: &str) -> Option<Div> {
    let text = model::camera_setup(s, os)?;
    let words = ui.words("camera-setup", model::VIRTUAL_CAMERA, text, Tone::Muted);
    Some(
        ui.group().mt(px(26.)).child(
            ui.item(true)
                .child(ui.tile(Icon::Camera, false))
                .child(words),
        ),
    )
}
