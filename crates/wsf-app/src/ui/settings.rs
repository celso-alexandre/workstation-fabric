//! The Settings page: the appearance, what this device does, safety, files,
//! the network and updates.

use gpui::{AnyElement, Context, Div, SharedString, Stateful, div, prelude::*, relative};

use super::devices::WAITING;
use super::icons::Icon;
use super::kit::{COLUMN, Kind, Tone, Type, Ui, eid, px};
use super::shell::Choice;
use super::{MainWindow, Page, Store, install_buttons, on_run};
use crate::appearance::Mode;
use crate::bridge::ToService;
use crate::i18n::{self, Language};
use crate::{model, tr};

impl MainWindow {
    pub(super) fn settings(&self, ui: &Ui, cx: &Context<Self>) -> AnyElement {
        let os = std::env::consts::OS;
        let kind = model::device_kind(os);
        // These are the app's own and work without the service.
        let start = self.start_switch(ui, cx);
        let updates = self.updates(ui, cx);
        let appearance = self.appearance_row(ui, cx);
        let language = self.language_row(ui, cx);
        let quit = self.quit_row(ui, cx);
        let store = self.store.read(cx);
        let detail = tr!("For this {kind}.", kind);
        let page = div().child(ui.header(tr!("Settings"), Some(detail), None));
        let appearance = ui.group().child(appearance).child(language);
        let this_label = tr!("This {kind}", kind);
        let updates = ui.part("updates-label", tr!("Updates"), updates);
        let Some(s) = store.snapshot.clone() else {
            let rest = ui
                .muted(
                    "no-data",
                    tr!("The rest of the settings needs the background service."),
                )
                .mt(px(10.));
            let start = div().child(ui.group().child(start(true))).child(rest);
            let this_pc = ui.part("this-pc-label", this_label, start);
            let parts = vec![(2, appearance), (2, this_pc), (2, updates), (1, quit)];
            return page.child(ui.flow(COLUMN, parts)).into_any_element();
        };
        let live = store.live().is_some();
        let bridge = store.bridge.clone();
        let rows = model::settings_rows(&s, os);
        let count = rows.len();
        let restart = rows.iter().any(|r| r.restart);
        let value = |id: &str, text: String| {
            ui.text(eid(id.to_string()), text)
                .max_w(relative(0.5))
                .text_right()
                .text_color(ui.t.muted)
        };

        let mut this_pc = ui
            .group()
            .child(ui.setting(
                true,
                tr!("Name"),
                tr!(
                    "What other devices show. Change it with `{command}`. Identity {id}",
                    command = "wsf service --name <name>",
                    id = model::short_id(&s.device.id)
                ),
                value("name-value", s.device.name.clone()),
            ))
            .child(start(false));
        for (i, row) in rows.iter().enumerate() {
            let command = row.toggle();
            let waiting = store.is_waiting(&command);
            let off = waiting || !live;
            let detail = match row.restart {
                true => tr!("Applies after the service restarts").to_string(),
                false => row.detail.clone(),
            };
            let spoken = if waiting {
                i18n::text(WAITING).to_string()
            } else {
                detail.clone()
            };
            let switch = ui
                .switch(
                    eid(format!("setting-{i}")),
                    row.title.clone(),
                    spoken,
                    row.on,
                    off,
                )
                .when(!off, |d| d.on_click(on_run(&self.store, command)));
            let tone = if row.restart { Tone::Warn } else { Tone::Muted };
            this_pc = this_pc.child(
                ui.item(false)
                    .child(ui.words(&format!("setting-{i}"), row.title.clone(), detail, tone))
                    .child(switch),
            );
        }
        if let Some(row) = model::lock_screen_row(&store.lock_screen, os) {
            this_pc = this_pc.child(
                ui.item(false)
                    .child(ui.words(
                        "lock-screen",
                        i18n::text(model::LOCK_SCREEN),
                        row.detail.clone(),
                        Tone::Muted,
                    ))
                    .children(install_buttons(
                        ui,
                        "lock-screen",
                        &row,
                        Store::change_lock_screen,
                        cx,
                    )),
            );
        }
        let restart = restart.then(|| {
            let button = ui.action(
                "restart-service",
                Icon::Refresh,
                tr!("Restart the service"),
                Kind::Normal,
            );
            let button = match live {
                true => button.on_click(move |_, _, _| bridge.send(ToService::Restart)),
                false => ui.off(button, tr!("The background service is not connected")),
            };
            ui.banner(
                "restart-note",
                tr!("Some changes apply after a restart"),
                Some(tr!("Connections close for a moment and come back by themselves.").into()),
                true,
            )
            .mt(px(10.))
            .mb(px(0.))
            .child(button)
        });

        let safe = |i: usize, title: &'static str, detail: String, end: AnyElement| {
            ui.item(i == 0)
                .child(ui.tile(Icon::Shield, false))
                .child(ui.words(&format!("safety-{i}"), title, detail, Tone::Muted))
                .child(end)
        };
        // Not a switch: nothing turns these off.
        let always = |id: &'static str| {
            ui.text(id, tr!("Always on"))
                .flex_none()
                .text_size(ui.size(Type::Small))
                .text_color(ui.t.ok)
                .into_any_element()
        };
        let safety = ui
            .group()
            .child(safe(
                0,
                tr!("Emergency release"),
                tr!(
                    "Gives this {kind} its input back, without the network",
                    kind
                ),
                ui.keys("hotkey", model::hotkey(os)).into_any_element(),
            ))
            .child(safe(
                1,
                tr!("End control when the lock or security screen opens"),
                tr!("What is typed there stays on this device").into(),
                always("secure-screen"),
            ))
            .child(safe(
                2,
                tr!("Keep copied passwords private"),
                tr!("Content a password manager marks as private is never sent").into(),
                always("private-clipboard"),
            ));

        let change = ui
            .button("files-folder", tr!("Change…"), Kind::Normal)
            .aria_label(tr!("Change the folder received files are saved in"));
        let limits = ui
            .segments("files-limit", tr!("Largest file a device may send"))
            .children(
                model::limit_choices(&s)
                    .into_iter()
                    .map(|(gb, on, command)| {
                        ui.segment(eid(format!("limit-{gb}")), tr!("{n} GB", n = gb), on)
                            .when(live && s.files, |d| {
                                d.on_click(on_run(&self.store, command))
                            })
                    }),
            );
        let can_change = live && s.files;
        let change = match can_change {
            true => change.on_click(cx.listener(|this, _, _, cx| this.choose_folder(cx))),
            false => ui.off(change, tr!("The background service cannot receive files")),
        };
        let files = ui
            .group()
            .child(ui.setting(
                true,
                tr!("Save received files in"),
                model::folder_detail(&s),
                change,
            ))
            .child(ui.setting(
                false,
                tr!("Largest file a device may send"),
                model::limit_detail(),
                limits,
            ));
        let network = ui
            .group()
            .child(ui.setting(
                true,
                tr!("Port"),
                "UDP (QUIC)",
                value("port-value", s.device.listen.port().to_string()),
            ))
            .child(ui.setting(
                false,
                tr!("Address"),
                tr!("The address the service listens on"),
                value("bind-value", s.device.listen.ip().to_string()),
            ));

        let this_pc = div().child(this_pc).children(restart);
        let parts = vec![
            (2, appearance),
            (2 + count, ui.part("this-pc-label", this_label, this_pc)),
            (3, ui.part("safety-label", tr!("Safety"), safety)),
            (2, ui.part("files-settings-label", tr!("Files"), files)),
            (2, ui.part("network-label", tr!("Network"), network)),
            (2, updates),
            (1, quit),
        ];
        page.child(ui.flow(COLUMN, parts)).into_any_element()
    }

    /// Quit, also without a tray icon (GNOME shows none by itself) and without the service.
    fn quit_row(&self, ui: &Ui, cx: &Context<Self>) -> Div {
        let quit = ui
            .button("quit", tr!("Quit"), Kind::Normal)
            .debug_selector(|| "quit".into())
            .aria_label(tr!("Quit Workstation Fabric"))
            .on_click(cx.listener(|this, _, _, cx| super::quit(&this.store.clone(), cx)));
        ui.group().child(ui.setting(
            true,
            tr!("Quit Workstation Fabric"),
            tr!("Closing the window keeps the connections running. This ends them"),
            quit,
        ))
    }

    /// The way to the Appearance page, with what is picked there.
    fn appearance_row(&self, ui: &Ui, cx: &Context<Self>) -> Div {
        let look = &self.store.read(cx).appearance;
        let detail = match look.mode {
            Mode::Dark => look.theme(true).name,
            Mode::Light => look.theme(false).name,
            Mode::System => tr!(
                "Follows the system: {dark} and {light}",
                dark = look.theme(true).name,
                light = look.theme(false).name
            ),
        };
        let open = ui
            .button("open-appearance", tr!("Customize"), Kind::Normal)
            .debug_selector(|| "open-appearance".into())
            .aria_label(tr!("Customize the appearance"))
            .on_click(cx.listener(|this, _, _, cx| this.go(Page::Appearance, cx)));
        ui.item(true)
            .child(ui.tile(Icon::Sun, false))
            .child(ui.words("appearance", tr!("Appearance"), detail, Tone::Muted))
            .child(open)
    }

    /// The language of the app. Each is offered under its own name, so it is
    /// found by those who cannot read the others.
    fn language_row(&self, ui: &Ui, cx: &Context<Self>) -> Div {
        let picked = self.store.read(cx).appearance.language;
        let system = tr!("Same as the system");
        let title = |language: Option<Language>| language.map_or(system, Language::name);
        let choice = |to: Option<Language>| {
            Choice::new(title(to), move |this: &mut Self, _, cx| {
                this.store.update(cx, |s, cx| {
                    s.set_language(to);
                    cx.notify();
                });
            })
            .picked(to == picked)
        };
        let own = Language::ALL.into_iter().map(Some);
        let choices = std::iter::once(None).chain(own).map(choice).collect();
        let button = ui
            .button("language-pick", title(picked), Kind::Normal)
            .aria_label(tr!("Language: {name}", name = title(picked)));
        let detail = match picked {
            Some(_) => tr!("For this app, whatever the system uses"),
            None => Language::of_system().name(),
        };
        ui.item(false)
            .child(ui.tile(Icon::Globe, false))
            .child(ui.words("language", tr!("Language"), detail, Tone::Muted))
            .child(self.menu(ui, "language", ui.opens(button), true, choices, cx))
    }

    /// "Start when I sign in", which the OS keeps. The argument says whether it
    /// is the first row of its group.
    fn start_switch(&self, ui: &Ui, cx: &Context<Self>) -> impl FnOnce(bool) -> Div + use<> {
        let start = model::start_row(&self.store.read(cx).start);
        let switch: Stateful<Div> = ui
            .switch(
                "setting-start",
                start.title,
                start.detail.clone(),
                start.on,
                !start.usable,
            )
            .when(start.usable, |d| {
                d.on_click(cx.listener(|this, _, _, cx| {
                    this.store.update(cx, |s, cx| {
                        s.toggle_start_at_sign_in();
                        cx.notify();
                    });
                }))
            });
        let ui = ui.clone();
        move |first| {
            ui.item(first)
                .child(ui.words("setting-start", start.title, start.detail, Tone::Muted))
                .child(switch)
        }
    }

    /// Updates: works without the service, goes online only on a click.
    fn updates(&self, ui: &Ui, cx: &Context<Self>) -> Div {
        let t = ui.t;
        let card = model::update_card(&self.store.read(cx).updates);
        let check = ui.action(
            "check-updates",
            Icon::Refresh,
            tr!("Check for updates"),
            Kind::Normal,
        );
        let check = match card.check {
            _ if !wsf_update::ONLINE => ui.off(check, tr!("Updates are left out of this build")),
            false => ui.off(check, tr!("Checking or installing")),
            true => check.on_click(cx.listener(|this, _, _, cx| {
                this.store.update(cx, |s, cx| {
                    s.check_for_updates(cx);
                    cx.notify();
                });
            })),
        };
        let mut body = div().flex().flex_col().gap(px(6.)).pb(px(12.));
        for (i, line) in card.lines.iter().enumerate() {
            body = body.child(ui.text(eid(format!("update-line-{i}")), line.clone()));
        }
        if !card.notes.is_empty() {
            body = body.child(
                ui.muted("update-notes", card.notes.join("\n"))
                    .whitespace_normal()
                    .pl(px(10.))
                    .border_l_2()
                    .border_color(t.line),
            );
        }
        if let Some((label, enabled)) = card.install {
            let install = ui.button("install-update", SharedString::from(label), Kind::Primary);
            let install = match enabled {
                false => ui.off(install, tr!("Checking or installing")),
                true => install.on_click(cx.listener(|this, _, _, cx| {
                    this.store.update(cx, |s, cx| {
                        s.install_update(cx);
                        cx.notify();
                    });
                })),
            };
            body = body
                .child(
                    ui.text("update-warning", i18n::text(model::INSTALL_WARNING))
                        .text_color(t.warn),
                )
                .child(div().flex().child(install));
        }
        ui.group()
            .child(ui.setting(true, card.title, card.detail, check))
            .child(body)
    }
}
