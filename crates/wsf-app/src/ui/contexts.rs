//! The Contexts page: saved setups of this device and the devices they name.

use std::path::{Path, PathBuf};

use gpui::{AnyElement, Context, Div, SharedString, Window, div, prelude::*};
use wsf_core::control::Snapshot;
use wsf_core::desktop::Area;

use super::icons::Icon;
use super::kit::{COLUMN, Kind, Tone, Ui, eid, px};
use super::shell::{Choice, connected_word, device_icon};
use super::{ActionChooser, EditFor, MainWindow, NameEdit, Page};
use crate::model::{self, Command, NameFor};
use crate::{i18n, tr};

impl MainWindow {
    /// The saved setups, the active one first, each with what the last switch
    /// to it did (D61).
    pub(super) fn contexts(
        &mut self,
        ui: &Ui,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let store = self.store.read(cx);
        let Some(s) = store.snapshot.clone() else {
            return self.waiting(ui, Page::Contexts, cx);
        };
        let live = store.live().is_some();
        let busy = model::context_busy(&s, store.context_sent.as_ref());
        let can_send = live && !s.context_busy;
        let os = std::env::consts::OS;
        let kind = model::device_kind(os);

        let save = ui.action(
            "context-save-open",
            Icon::Plus,
            tr!("Save current setup"),
            Kind::Normal,
        );
        let save = match can_send {
            false => ui.off(save, tr!("Another change of a context is on its way")),
            true => {
                save.on_click(cx.listener(|this, _, _, cx| this.open_name(NameFor::Save, "", cx)))
            }
        };
        let detail = tr!(
            "Saved setups of this {kind} and the devices they name. Switching applies each \
             device's own part.",
            kind
        );
        let saving = matches!(
            self.name.as_ref(),
            Some(n) if n.name_for == EditFor::Line(NameFor::Save)
        );
        let save_row = saving.then(|| {
            let note = tr!(
                "Saves this {kind}'s setup and asks every connected device to save its own.",
                kind
            );
            ui.card()
                .p(px(16.))
                .mb(px(14.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(self.name_row(ui, "context-save", tr!("Save"), can_send, window, cx))
                .child(ui.muted("context-save-note", note))
        });
        let busy = busy.map(|text| ui.banner("context-busy", text, None, false));

        // The last operation is shown with its context, or alone if that is gone.
        let reported = s.context_report.as_ref().map(|r| r.id.to_string());
        let mut report = model::context_report(&s, os);
        let mut cards = Vec::new();
        for card in model::context_cards(&s, os) {
            let last = match reported.as_ref() == Some(&card.id) {
                true => report.take(),
                false => None,
            };
            let open = self
                .unfolded
                .contains(format!("context-{}", card.id).as_str());
            let rows = 1 + 6 * usize::from(open) + last.as_ref().map_or(0, |(_, r)| r.len());
            let card = self.context_card(ui, card, last, &s, can_send, live, window, cx);
            cards.push((rows, card));
        }
        let report = report.map(|(title, rows)| {
            div()
                .child(ui.section("report-label", title))
                .child(ui.group().children(report_rows(ui, rows)))
        });
        let none = cards.is_empty().then(|| {
            ui.card().p(px(20.)).child(ui.text(
                "contexts-none",
                tr!(
                    "No contexts yet. \u{201c}Save current setup\u{201d} keeps what this {kind} \
                     shows and plays and where its devices sit, to switch back to later.",
                    kind
                ),
            ))
        });
        div()
            .child(ui.header(tr!("Contexts"), Some(detail), [save.into_any_element()]))
            .children(save_row)
            .children(busy)
            .children(none)
            .child(ui.flow(COLUMN, cards))
            .children(report)
            .into_any_element()
    }

    /// One context: its state, its buttons, what the last switch did on each
    /// device, and folded under it everything it sets.
    #[allow(clippy::too_many_arguments)]
    fn context_card(
        &self,
        ui: &Ui,
        c: model::ContextCard,
        last: Option<(String, Vec<model::ReportRow>)>,
        s: &Snapshot,
        can_send: bool,
        live: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let t = ui.t;
        let kind = model::device_kind(std::env::consts::OS);
        // By its ID: the order changes while a menu is open.
        let key = format!("context-{}", c.id);
        let id = c.id.clone();
        let failed = (last.iter().flat_map(|(_, rows)| rows)).any(|r| !r.failures.is_empty());

        let devices: Vec<String> = (c.devices.iter())
            .map(|d| match d.connected {
                true => d.name.clone(),
                false => tr!("{name} (offline)", name = d.name),
            })
            .collect();
        let devices = match devices.is_empty() {
            true => tr!("This {kind} only", kind),
            false => tr!("With {names}", names = devices.join(tr!("list|, "))),
        };
        let (detail, tone) = match c.state {
            Some(state) if failed => (
                format!("{state} · {}", tr!("Some changes were not applied")),
                Tone::Warn,
            ),
            Some(state) => (format!("{state} · {devices}"), Tone::Muted),
            None => (devices, Tone::Muted),
        };

        let (switch, update) = (c.switch(), c.update());
        let (label, style) = match c.active {
            true => (tr!("Reapply"), Kind::Normal),
            false => (tr!("Switch"), Kind::Primary),
        };
        let button = ui
            .button(eid(format!("{key}-switch")), label, style)
            .aria_label(i18n::labeled(label, &c.name));
        let busy = tr!("Another change of a context is on its way");
        let button = match can_send {
            false => ui.off(button, busy),
            true => {
                button.on_click(cx.listener(move |this, _, _, cx| this.send(switch.clone(), cx)))
            }
        };
        let more = ui.icon_button(
            eid(format!("{key}-more")),
            Icon::More,
            tr!("More for {name}", name = c.name),
        );
        let more = match can_send {
            false => ui.off(more, busy).into_any_element(),
            true => {
                let (rename, name, delete) = (id.clone(), c.name.clone(), id.clone());
                let choices = vec![
                    Choice::new(
                        tr!("Update from current setup"),
                        move |this: &mut Self, _, cx| this.send(update.clone(), cx),
                    ),
                    Choice::new(tr!("Rename"), move |this: &mut Self, _, cx| {
                        this.open_name(NameFor::Rename(rename.clone()), &name, cx)
                    }),
                    Choice::new(tr!("Delete"), move |this: &mut Self, _, cx| {
                        this.confirm_delete = Some(delete.clone());
                        this.name = None;
                        cx.notify();
                    })
                    .danger(),
                ];
                self.menu_named(ui, format!("{key}-more").into(), more, true, choices, cx)
                    .into_any_element()
            }
        };
        let top = ui
            .item(true)
            .child(ui.tile(Icon::Layers, c.active))
            .child(ui.words(&key, c.name.clone(), detail, tone))
            .child(button)
            .child(more);

        let renaming = matches!(
            self.name.as_ref(),
            Some(NameEdit { name_for: EditFor::Line(NameFor::Rename(r)), .. }) if *r == c.id
        );
        let rename = renaming.then(|| {
            let field = format!("{key}-rename-field");
            self.name_row(ui, &field, tr!("Rename"), can_send, window, cx)
                .pb(px(14.))
        });
        let confirm = (self.confirm_delete.as_ref() == Some(&c.id)).then(|| {
            let delete = c.delete();
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(10.))
                .pb(px(14.))
                .child(ui.text(
                    eid(format!("{key}-delete-question")),
                    tr!("Delete {name} on every device?", name = c.name),
                ))
                .child(
                    ui.button(
                        eid(format!("{key}-delete-confirm")),
                        tr!("Delete"),
                        Kind::Danger,
                    )
                    .when(can_send, |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            this.confirm_delete = None;
                            this.send(delete.clone(), cx);
                        }))
                    }),
                )
                .child(
                    ui.button(
                        eid(format!("{key}-delete-cancel")),
                        tr!("Cancel"),
                        Kind::Normal,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.confirm_delete = None;
                        cx.notify();
                    })),
                )
        });
        let last = last.map(|(title, rows)| {
            div()
                .border_t_1()
                .border_color(t.line)
                .pt(px(12.))
                .child(ui.cap(&title))
                .children(report_rows(ui, rows))
        });
        let (head, open) = self.fold(ui, format!("context-{id}"), tr!("What it sets"), cx);
        let details = open.then(|| self.context_details(ui, &key, &c, s, live, window, cx));
        ui.group()
            .when(c.active, |d| d.border_color(t.link))
            .child(top)
            .children(rename)
            .children(confirm)
            .children(last)
            .child(
                div()
                    .border_t_1()
                    .border_color(t.line)
                    .child(head)
                    .children(details),
            )
    }

    /// Everything a context sets: its items on this device, the clipboard, the
    /// devices it names, its actions and the quiet switch.
    #[allow(clippy::too_many_arguments)]
    fn context_details(
        &self,
        ui: &Ui,
        key: &str,
        c: &model::ContextCard,
        s: &Snapshot,
        live: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let t = ui.t;
        let kind = model::device_kind(std::env::consts::OS);
        let row = |i: usize| ui.item(i == 0).py(ui.pad(7.));
        let items = div()
            .children(c.items.iter().enumerate().map(|(i, item)| {
                row(i)
                    .child(
                        ui.text(eid(format!("{key}-item-{i}")), item.text.clone())
                            .flex_1()
                            .min_w(px(0.)),
                    )
                    .when_some(item.state.clone(), |d, state| {
                        let tone = if item.running { Tone::Ok } else { Tone::Warn };
                        d.child(
                            ui.muted(eid(format!("{key}-item-{i}-state")), state)
                                .max_w(gpui::relative(0.45))
                                .text_right()
                                .text_color(ui.tone(tone)),
                        )
                    })
            }))
            .when(c.items.is_empty(), |d| {
                d.child(ui.muted(
                    eid(format!("{key}-no-items")),
                    tr!("Nothing: switching to it removes everything set here."),
                ))
            });
        let clipboard = div().children(c.clipboard.iter().enumerate().map(|(i, r)| {
            let off = r.locked || !live;
            let switch = ui
                .switch(
                    eid(format!("{key}-clipboard-{i}")),
                    r.title.clone(),
                    r.detail.clone(),
                    r.on,
                    off,
                )
                .when(!off, |d| {
                    let command = r.command.clone();
                    d.on_click(cx.listener(move |this, _, _, cx| this.send(command.clone(), cx)))
                });
            row(i)
                .child(ui.words(
                    &format!("{key}-clipboard-{i}"),
                    r.title.clone(),
                    r.detail.clone(),
                    Tone::Muted,
                ))
                .child(switch)
        }));
        let devices = div()
            .children(c.devices.iter().enumerate().map(|(i, d)| {
                let forget = d.forget.clone();
                let status = connected_word(d.connected);
                row(i)
                    .child(ui.icon(device_icon(&d.name), 18., t.muted))
                    .child(ui.words(
                        &format!("{key}-member-{i}"),
                        d.name.clone(),
                        status,
                        Tone::Muted,
                    ))
                    .child(
                        ui.button(
                            eid(format!("{key}-forget-{i}")),
                            tr!("Remove"),
                            Kind::Normal,
                        )
                        .aria_label(tr!(
                            "Remove {name} from {context}",
                            name = d.name,
                            context = c.name
                        ))
                        .when(live, |b| {
                            b.on_click(
                                cx.listener(move |this, _, _, cx| this.send(forget.clone(), cx)),
                            )
                        }),
                    )
            }))
            .when(c.devices.is_empty(), |d| {
                d.child(ui.muted(eid(format!("{key}-no-members")), tr!("No other devices.")))
            });
        div()
            .pb(px(12.))
            .child(
                ui.label(
                    eid(format!("{key}-items-label")),
                    tr!("On this {kind}", kind),
                )
                .mt(px(4.)),
            )
            .child(items)
            .child(ui.label(
                eid(format!("{key}-clipboard-label")),
                tr!("Clipboard while active"),
            ))
            .child(clipboard)
            .child(ui.label(eid(format!("{key}-devices-label")), tr!("Devices")))
            .child(devices)
            .child(self.actions_section(ui, key, c, s, live, window, cx))
    }

    /// "Actions on this PC" of an open card: the numbered actions with
    /// Remove, the three ways to add one (each locked with the reason where
    /// this OS cannot), the Arguments field or the open chooser, and the
    /// quiet switch.
    #[allow(clippy::too_many_arguments)]
    fn actions_section(
        &self,
        ui: &Ui,
        key: &str,
        c: &model::ContextCard,
        s: &Snapshot,
        live: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let t = ui.t;
        let kind = model::device_kind(std::env::consts::OS);
        let row = |i: usize| ui.item(i == 0).py(ui.pad(7.));
        let actions = div()
            .children(c.actions.iter().enumerate().map(|(i, a)| {
                let remove = a.remove.clone();
                row(i)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .child(ui.text(eid(format!("{key}-action-{i}")), a.text.clone()))
                            .when_some(a.cannot.clone(), |d, why| {
                                d.child(
                                    ui.muted(eid(format!("{key}-action-{i}-cannot")), why)
                                        .text_color(t.warn),
                                )
                            }),
                    )
                    .child(
                        ui.button(
                            eid(format!("{key}-action-{i}-remove")),
                            tr!("Remove"),
                            Kind::Normal,
                        )
                        .aria_label(tr!(
                            "Remove action {n} from {context}",
                            n = i + 1,
                            context = c.name
                        ))
                        .when(live, |b| {
                            b.on_click(
                                cx.listener(move |this, _, _, cx| this.send(remove.clone(), cx)),
                            )
                        }),
                    )
            }))
            .when(c.actions.is_empty(), |d| {
                d.child(ui.muted(
                    eid(format!("{key}-no-actions")),
                    tr!(
                        "None. They run after the setup, in order, on this {kind} only.",
                        kind
                    ),
                ))
            });

        let can = &s.desktop;
        let id = c.id.clone();
        let add = |what: &str, label: &str, why: &Option<String>| {
            let locked = why.is_some() || !live;
            ui.button(
                eid(format!("{key}-add-{what}")),
                label.to_string(),
                Kind::Normal,
            )
            .aria_label(SharedString::from(format!("{label} {}", c.name)))
            .when_some(model::reason(why), |b, why| b.aria_description(why))
            .when(locked, |b| b.opacity(0.5))
        };
        let open_app = add("launch", tr!("Open an app…"), &can.launch).when(
            can.launch.is_none() && live,
            |b| {
                let id = id.clone();
                b.on_click(cx.listener(move |this, _, _, cx| {
                    let id = id.clone();
                    this.choose_program(cx, move |this, path, cx| {
                        match model::launch_field(&id, &path) {
                            Ok(field) => this.open_name(field, "", cx),
                            Err(why) => this.send_or_refuse(Err(why), cx),
                        }
                    })
                }))
            },
        );
        let first_program = c.programs.first().map(PathBuf::from);
        let place = add("place", tr!("Place an app's windows…"), &can.place).when(
            can.place.is_none() && live,
            |b| {
                let id = id.clone();
                b.on_click(cx.listener(move |this, _, _, cx| {
                    let chooser = ActionChooser::Place {
                        program: first_program.clone(),
                        screen: 1,
                        area: Area::Full,
                    };
                    this.action_chooser = Some((id.clone(), chooser));
                    cx.notify();
                }))
            },
        );
        let first_monitor = s.monitors.first().map(|m| m.key.clone());
        let input = add("input", tr!("Switch a monitor's input…"), &can.monitors).when(
            can.monitors.is_none() && live,
            |b| {
                let id = id.clone();
                b.on_click(cx.listener(move |this, _, _, cx| {
                    let chooser = ActionChooser::Input {
                        monitor: first_monitor.clone(),
                        input: None,
                    };
                    this.action_chooser = Some((id.clone(), chooser));
                    cx.notify();
                }))
            },
        );
        let reasons = [
            (tr!("Open an app"), &can.launch),
            (tr!("Place an app's windows"), &can.place),
            (tr!("Switch a monitor's input"), &can.monitors),
        ];
        let reasons = reasons
            .into_iter()
            .enumerate()
            .filter_map(|(i, (what, why))| {
                let why = model::reason(why)?;
                Some(ui.muted(eid(format!("{key}-cannot-{i}")), i18n::labeled(what, &why)))
            });
        let chooser = match &self.action_chooser {
            Some((open, chooser)) if *open == c.id => {
                Some(self.action_chooser_card(ui, key, c, chooser.clone(), s, live, cx))
            }
            _ => None,
        };
        // The Arguments field of a program just chosen with tr!("Open an app…").
        let arguments = match self.name.as_ref().map(|n| &n.name_for) {
            Some(EditFor::Line(NameFor::Launch { id, program })) if *id == c.id => {
                let file = Path::new(program)
                    .file_name()
                    .map_or_else(|| program.clone(), |n| n.to_string_lossy().into_owned());
                let field = self.name_row(
                    ui,
                    &format!("{key}-arguments"),
                    tr!("Add"),
                    live,
                    window,
                    cx,
                );
                Some(
                    div()
                        .mt(px(12.))
                        .p(px(14.))
                        .rounded(ui.radius())
                        .border_1()
                        .border_color(t.line)
                        .bg(t.bg)
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(ui.heading(
                            eid(format!("{key}-arguments-title")),
                            tr!("Open {file}", file),
                            3,
                        ))
                        .child(ui.muted(eid(format!("{key}-arguments-path")), program.clone()))
                        .child(field),
                )
            }
            _ => None,
        };

        let q = &c.quiet;
        let quiet_switch = ui
            .switch(
                eid(format!("{key}-quiet")),
                q.title.clone(),
                q.detail.clone(),
                q.on,
                q.locked,
            )
            .when(live && !q.locked, |d| {
                let command = q.command.clone();
                d.on_click(cx.listener(move |this, _, _, cx| this.send(command.clone(), cx)))
            });
        let quiet = row(0)
            .child(ui.words(
                &format!("{key}-quiet"),
                q.title.clone(),
                q.detail.clone(),
                Tone::Muted,
            ))
            .child(quiet_switch);

        div()
            .flex()
            .flex_col()
            .child(ui.label(
                eid(format!("{key}-actions-label")),
                tr!("Actions on this {kind}", kind),
            ))
            .child(actions)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .mt(px(8.))
                    .child(open_app)
                    .child(place)
                    .child(input),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .mt(px(6.))
                    .children(reasons),
            )
            .children(arguments)
            .children(chooser)
            .child(ui.label(eid(format!("{key}-quiet-label")), tr!("Notifications")))
            .child(quiet)
    }

    /// The open "Place an app's windows…" or "Switch a monitor's input…".
    #[allow(clippy::too_many_arguments)]
    fn action_chooser_card(
        &self,
        ui: &Ui,
        key: &str,
        c: &model::ContextCard,
        chooser: ActionChooser,
        s: &Snapshot,
        live: bool,
        cx: &Context<Self>,
    ) -> Div {
        let t = ui.t;
        let id = c.id.clone();
        let (title, rows, command): (&str, Vec<Div>, Option<Result<Command, &'static str>>) =
            match chooser {
                ActionChooser::Place {
                    program,
                    screen,
                    area,
                } => {
                    let mut programs: Vec<PathBuf> = c.programs.iter().map(PathBuf::from).collect();
                    if let Some(p) = program.as_ref().filter(|p| !programs.contains(p)) {
                        programs.push(p.clone());
                    }
                    let apps = ui
                        .segments(eid(format!("{key}-place-app")), tr!("App"))
                        .children(programs.into_iter().enumerate().map(|(i, p)| {
                            let label = p.file_name().map_or_else(
                                || p.display().to_string(),
                                |n| n.to_string_lossy().into_owned(),
                            );
                            let on = program.as_ref() == Some(&p);
                            ui.segment(eid(format!("{key}-place-app-{i}")), label, on)
                                .aria_description(SharedString::from(p.display().to_string()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let p = p.clone();
                                    this.edit_action_chooser(cx, |c| {
                                        if let ActionChooser::Place { program, .. } = c {
                                            *program = Some(p);
                                        }
                                    })
                                }))
                        }))
                        .child(
                            ui.segment(eid(format!("{key}-place-other")), tr!("Other app…"), false)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.choose_program(cx, |this, path, cx| {
                                        this.edit_action_chooser(cx, |c| {
                                            if let ActionChooser::Place { program, .. } = c {
                                                *program = Some(path);
                                            }
                                        })
                                    })
                                })),
                        );
                    let screens = ui
                        .segments(eid(format!("{key}-place-screen")), tr!("Monitor"))
                        .children(model::place_screens(s).into_iter().enumerate().map(
                            |(i, label)| {
                                let n = i + 1;
                                ui.segment(
                                    eid(format!("{key}-place-screen-{n}")),
                                    label,
                                    screen == n,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.edit_action_chooser(cx, |c| {
                                            if let ActionChooser::Place { screen, .. } = c {
                                                *screen = n;
                                            }
                                        })
                                    },
                                ))
                            },
                        ));
                    let areas = ui
                        .segments(eid(format!("{key}-place-area")), tr!("Where"))
                        .children(
                            [
                                (Area::Full, tr!("Whole screen")),
                                (Area::Left, tr!("Left half")),
                                (Area::Right, tr!("Right half")),
                            ]
                            .into_iter()
                            .map(|(a, label)| {
                                ui.segment(eid(format!("{key}-place-area-{a:?}")), label, area == a)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.edit_action_chooser(cx, |c| {
                                            if let ActionChooser::Place { area, .. } = c {
                                                *area = a;
                                            }
                                        })
                                    }))
                            }),
                        );
                    let command = program
                        .as_ref()
                        .map(|p| model::place_command(&id, p, screen, area));
                    let rows = vec![
                        ui.field(tr!("App"), apps),
                        ui.field(tr!("Monitor"), screens),
                        ui.field(tr!("Where"), areas),
                    ];
                    (tr!("Place an app's windows"), rows, command)
                }
                ActionChooser::Input { monitor, input } => {
                    let store = self.store.read(cx);
                    let finding = store.finding_monitors;
                    let note = model::monitors_note(s, finding, store.monitors_error.as_deref());
                    let find = ui
                        .button(
                            eid(format!("{key}-find")),
                            tr!("Find monitors"),
                            Kind::Normal,
                        )
                        .aria_description(tr!("Asks each monitor over DDC/CI; takes a few seconds"))
                        .when(finding || !live, |b| b.opacity(0.5))
                        .when(!finding && live, |b| {
                            b.on_click(
                                cx.listener(|this, _, _, cx| this.send(Command::FindMonitors, cx)),
                            )
                        });
                    let mut rows = vec![
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(12.))
                            .child(find)
                            .when_some(note, |d, note| {
                                d.child(ui.muted(eid(format!("{key}-monitors-note")), note))
                            }),
                    ];
                    let monitors = model::monitor_rows(s);
                    let chosen = monitors.iter().find(|m| monitor.as_ref() == Some(&m.key));
                    if !monitors.is_empty() {
                        let list = ui
                            .segments(eid(format!("{key}-input-monitor")), tr!("Monitor"))
                            .children(monitors.iter().enumerate().map(|(i, m)| {
                                let monitor_key = m.key.clone();
                                let on = chosen.is_some_and(|c| c.key == m.key);
                                ui.segment(
                                    eid(format!("{key}-input-monitor-{i}")),
                                    m.name.clone(),
                                    on,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        let k = monitor_key.clone();
                                        this.edit_action_chooser(cx, |c| {
                                            if let ActionChooser::Input { monitor, input } = c {
                                                *monitor = Some(k);
                                                *input = None;
                                            }
                                        })
                                    },
                                ))
                            }));
                        rows.push(ui.field(tr!("Monitor"), list));
                    }
                    if let Some(m) = chosen {
                        // What the monitor lists first, then the standard
                        // inputs it does not list; one choice across both.
                        let group = |what: &str, label: &str, list: &[(u16, String)]| {
                            ui.segments(eid(format!("{key}-input-{what}")), label.to_string())
                                // Wraps within the chooser instead of running past it.
                                .flex_shrink(1.)
                                .min_w(px(0.))
                                .children(list.iter().map(|(value, name)| {
                                    let value = *value;
                                    ui.segment(
                                        eid(format!("{key}-input-{what}-{value}")),
                                        name.clone(),
                                        input == Some(value),
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.edit_action_chooser(cx, |c| {
                                                if let ActionChooser::Input { input, .. } = c {
                                                    *input = Some(value);
                                                }
                                            })
                                        },
                                    ))
                                }))
                        };
                        let listed = match m.inputs.is_empty() {
                            true => ui
                                .muted(
                                    eid(format!("{key}-input-none")),
                                    tr!("This monitor lists no inputs."),
                                )
                                .into_any_element(),
                            false => group("value", tr!("Input"), &m.inputs).into_any_element(),
                        };
                        let other = group("other", tr!("Other inputs"), &m.other_inputs);
                        rows.push(ui.field(tr!("Input"), listed));
                        if !m.other_inputs.is_empty() {
                            rows.push(ui.field(tr!("Other inputs"), other));
                        }
                        rows.push(ui.field(
                            "",
                            ui.muted(eid(format!("{key}-input-now")), m.current.clone()),
                        ));
                    }
                    let command = chosen
                        .zip(input)
                        .map(|(m, value)| model::input_command(&id, &m.key, value));
                    (tr!("Switch a monitor's input"), rows, command)
                }
            };
        let ready = command.is_some() && live;
        let add = ui
            .button(eid(format!("{key}-chooser-add")), tr!("Add"), Kind::Primary)
            .when(!ready, |b| b.opacity(0.5))
            .when_some(command.filter(|_| live), |b, command| {
                b.on_click(cx.listener(move |this, _, _, cx| {
                    this.action_chooser = None;
                    this.send_or_refuse(command.clone(), cx);
                }))
            });
        let cancel = ui
            .button(
                eid(format!("{key}-chooser-cancel")),
                tr!("Cancel"),
                Kind::Normal,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.action_chooser = None;
                cx.notify();
            }));
        div()
            .mt(px(12.))
            .p(px(14.))
            .rounded(ui.radius())
            .border_1()
            .border_color(t.line)
            .bg(t.bg)
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(ui.heading(eid(format!("{key}-chooser-title")), title, 3))
            .children(rows)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(10.))
                    .child(add)
                    .child(cancel),
            )
    }
}

/// What each device did in the last operation, and what failed and why. The
/// failure stands above the devices that went well.
fn report_rows(ui: &Ui, mut rows: Vec<model::ReportRow>) -> Vec<Div> {
    rows.sort_by_key(|r| r.failures.is_empty());
    let rows = rows.into_iter().enumerate();
    rows.map(|(i, row)| {
        let (icon, end, tone) = match (row.warn, row.failures.is_empty()) {
            (true, _) => (Icon::Warning, tr!("Not applied"), Tone::Warn),
            (_, false) => (Icon::Warning, tr!("Partly applied"), Tone::Warn),
            _ => (Icon::Check, tr!("Applied"), Tone::Ok),
        };
        let summary = if row.warn { Tone::Warn } else { Tone::Muted };
        let failures = row.failures.iter().enumerate().map(|(k, failure)| {
            ui.notice(eid(format!("report-{i}-failed-{k}")), failure.clone())
                .mb(px(8.))
        });
        div()
            .when(i > 0, |d| d.border_t_1().border_color(ui.t.line))
            .child(
                ui.item(true)
                    .py(ui.pad(9.))
                    .child(ui.tile(icon, false))
                    .child(ui.words(&format!("report-{i}"), row.who, row.summary, summary))
                    .child(
                        ui.muted(eid(format!("report-{i}-end")), end)
                            .flex_none()
                            .text_color(ui.tone(tone)),
                    ),
            )
            .children(failures)
    })
    .collect()
}
