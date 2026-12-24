//! The "Sound and camera" page: per device what plays here, whether its camera
//! is used here, and who hears and sees this one, each direction under its own
//! title, with the counters folded away (D51, D87).

use gpui::{AnyElement, Context, Div, FontWeight, SharedString, Stateful, div, prelude::*};
use wsf_core::Capability;
use wsf_core::audio::{AudioSource, Destination};
use wsf_core::control::{PeerInfo, Snapshot};

use super::devices::{WAITING, permission_icon};
use super::icons::Icon;
use super::kit::{COLUMN, Kind, Slide, Tone, Ui, eid, px};
use super::shell::Choice;
use super::{Dialog, MainWindow, Page, Store, install_buttons, on_run};
use crate::model::{self, CameraRow, SoundRow};
use crate::{i18n, tr};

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
            Some(tr!(
                "Choose what plays here, which camera you use, and who can hear and see this \
                 {kind}.",
                kind
            )),
            None,
        ));
        let paired = model::paired_in_order(&s);
        if paired.is_empty() {
            page = page
                .child(ui.text("played-none", tr!("Nothing is paired.")))
                .child(
                    ui.alone(
                        ui.more("go-devices", tr!("Pair a device"))
                            .ml(px(-8.))
                            .on_click(cx.listener(|this, _, _, cx| this.go(Page::Devices, cx))),
                    ),
                );
        }
        for (n, peer) in paired.into_iter().enumerate() {
            let both = || {
                let [played, heard] = self.sound_of(ui, &s, n, peer, cx);
                ui.flow(COLUMN, vec![(1, played), (1, heard)])
            };
            if peer.session.is_some() {
                page = page.child(both().mt(px(if n == 0 { 4. } else { 26. })));
                continue;
            }
            // An offline device keeps its settings, folded until it is needed.
            let title = format!("{} · {}", peer.peer.name, tr!("Offline"));
            let (head, open) = self.fold(ui, format!("sound-{}", peer.peer.id), title, cx);
            page = page
                .child(head.mt(px(18.)))
                .when(open, |d| d.child(both().mt(px(8.))));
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
        let here = tr!("This {kind}", kind);
        let route = |key: &str, spoken: String, from: &str, to: &str| {
            div()
                .id(eid(format!("route-{key}-{n}")))
                .role(gpui::Role::Heading)
                .aria_level(2)
                .aria_label(spoken)
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(12.))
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
        let way = tr!("From {name} to this {kind}", name, kind);
        let played = div().child(route("in", way, &name, &here)).child(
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
        let way = tr!("From this {kind} to {name}", kind, name);
        let heard = div().child(route("out", way, &here, &name)).child(heard);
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
        let (title, spoken) = match source {
            AudioSource::System => (tr!("System sound"), tr!("Play {name}'s sound here", name)),
            AudioSource::Microphone => (
                tr!("Microphone"),
                tr!("Play {name}'s microphone here", name),
            ),
        };
        let playing = row.running;
        let (detail, tone) = match (&row.state, row.locked) {
            _ if row.echo => (
                tr!(
                    "Paused to prevent echo: {name} listens to this {kind}'s microphone",
                    name,
                    kind
                ),
                Tone::Warn,
            ),
            (Some(_), _) if playing && row.muted => (tr!("Muted").to_string(), Tone::Muted),
            (Some(state), _) => (state.clone(), Tone::Muted),
            (None, true) => (tr!("This {kind} cannot play sound", kind), Tone::Muted),
            (None, false) => (tr!("Playback off").into(), Tone::Muted),
        };
        let icon = match source {
            AudioSource::System => Icon::Volume,
            AudioSource::Microphone => Icon::Microphone,
        };
        let toggle = row.toggle();
        let waiting = store.is_waiting(&toggle);
        let off = row.locked || waiting || !live;
        let state = if waiting {
            i18n::text(WAITING).to_string()
        } else {
            detail.clone()
        };
        let switch = ui
            .switch(eid(format!("{key}-play")), spoken, state, row.on, off)
            .debug_selector(|| format!("{key}-play"))
            .when(!off, |d| d.on_click(on_run(&self.store, toggle)));
        let review = row.echo.then(|| {
            ui.button(eid(format!("{key}-review")), tr!("Review"), Kind::Link)
                .aria_label(tr!("Why {name}'s microphone is paused", name))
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
                d.child(self.volume_row(ui, key, &row, &name, live, cx))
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
            true => i18n::text(WAITING).to_string(),
            false => row.detail.clone(),
        };
        let spoken = tr!("Use {name}'s camera here", name);
        let switch = ui
            .switch(eid(format!("{key}-use")), spoken, state, row.on, off)
            .debug_selector(|| format!("{key}-use"))
            .when(!off, |d| d.on_click(on_run(&self.store, toggle)));
        let words = ui.words(&key, tr!("Camera"), row.detail.clone(), Tone::Muted);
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
        name: &str,
        live: bool,
        cx: &Context<Self>,
    ) -> Div {
        let store = self.store.read(cx);
        let (peer, source) = (row.peer, row.source);
        let (label, icon) = match row.muted {
            true => (tr!("Unmute"), Icon::Muted),
            false => (tr!("Mute"), Icon::Volume),
        };
        let (mutes, volume_of) = match (source, row.muted) {
            (AudioSource::System, true) => (
                tr!("Unmute {name}'s sound", name),
                tr!("Volume of {name}'s sound", name),
            ),
            (AudioSource::System, false) => (
                tr!("Mute {name}'s sound", name),
                tr!("Volume of {name}'s sound", name),
            ),
            (AudioSource::Microphone, true) => (
                tr!("Unmute {name}'s microphone", name),
                tr!("Volume of {name}'s microphone", name),
            ),
            (AudioSource::Microphone, false) => (
                tr!("Mute {name}'s microphone", name),
                tr!("Volume of {name}'s microphone", name),
            ),
        };
        let command = row.mute();
        let mute = ui
            .action(eid(format!("{key}-mute")), icon, label, Kind::Normal)
            .aria_label(mutes);
        let mute = match live && !store.is_waiting(&command) {
            true => mute.on_click(on_run(&self.store, command)),
            false => ui.off(mute, i18n::text(WAITING)),
        };
        let volume = store.volume(peer, source, row.volume);
        let slide = Slide {
            id: format!("{key}-volume").into(),
            label: volume_of.into(),
            value: f32::from(volume),
            range: (0., 100.),
            step: 5.,
            fine: 1.,
            text: tr!("{n}%", n = volume).into(),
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
            .text(eid(format!("{key}-percent")), tr!("{n}%", n = volume))
            .min_w(px(48.))
            .flex_none()
            .whitespace_nowrap()
            .text_right()
            .font_weight(FontWeight::SEMIBOLD);
        let output = row.play_on.clone().map(|locked| {
            let current = model::destination_title(row.to);
            let button = ui
                .button(eid(format!("{key}-to")), current, Kind::Normal)
                .aria_label(match source {
                    AudioSource::System => {
                        tr!("Play {name}'s sound on: {output}", name, output = current)
                    }
                    AudioSource::Microphone => tr!(
                        "Play {name}'s microphone on: {output}",
                        name,
                        output = current
                    ),
                });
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
                    let why = why.unwrap_or_else(|| i18n::text(WAITING).into());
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
            let ready = s.virtual_microphone == wsf_core::audio::VirtualMicrophone::Ready;
            let state = if ready {
                tr!("Ready")
            } else {
                tr!("Not ready")
            };
            let actions = install_buttons(ui, "microphone", &row, Store::change_microphone, cx);
            let detail = format!("{} {}", tr!("{why}.", why = state), row.detail);
            ui.group().mt(px(26.)).child(
                ui.item(true)
                    .child(ui.tile(Icon::Microphone, ready))
                    .child(ui.words(
                        "microphone",
                        i18n::text(model::VIRTUAL_MICROPHONE),
                        detail,
                        Tone::Muted,
                    ))
                    .children(actions),
            )
        });
        let (head, open) = self.fold(ui, "sound-diagnostics", tr!("Audio diagnostics"), cx);
        let line = |i: usize, title: String, value: String| -> Stateful<Div> {
            let spoken = SharedString::from(i18n::labeled(&title, &value));
            ui.labeled(190., title, div().child(value))
                .id(eid(format!("this-{i}")))
                .role(gpui::Role::Label)
                .aria_label(spoken)
                .py(px(3.))
                .text_size(ui.size(super::kit::Type::Small))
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
    let title = i18n::text(model::VIRTUAL_CAMERA);
    let words = ui.words("camera-setup", title, text, Tone::Muted);
    Some(
        ui.group().mt(px(26.)).child(
            ui.item(true)
                .child(ui.tile(Icon::Camera, false))
                .child(words),
        ),
    )
}
