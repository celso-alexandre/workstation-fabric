//! The Displays page: what the monitors here show of other devices, which
//! screens of this one others see, and the dialog that shows a display.

use gpui::{AnyElement, Context, Div, Stateful, div, prelude::*};
use wsf_core::control::Snapshot;

use super::icons::Icon;
use super::kit::{COLUMN, Kind, Tone, Type, Ui, eid, px};
use super::{MainWindow, Page, on_run};
use crate::model::{self, DisplayRow, ShowWhat};
use crate::{i18n, tr};

impl MainWindow {
    pub(super) fn displays(&self, ui: &Ui, cx: &Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let Some(s) = store.snapshot.clone() else {
            return self.waiting(ui, Page::Displays, cx);
        };
        let os = std::env::consts::OS;
        let kind = model::device_kind(os);
        let show = ui.action(
            "show-display",
            Icon::Plus,
            tr!("Show display"),
            Kind::Primary,
        );
        let show = match store.live().is_some() {
            false => ui.off(show, tr!("The background service is not connected")),
            true => show
                .on_click(cx.listener(|this, _, window, cx| this.open_chooser(None, window, cx))),
        };
        let shown = model::shown_here(&s);
        let viewed = model::viewed_by_peers(&s, os);
        let none = |id: &'static str, text: String| div().py(ui.pad(14.)).child(ui.muted(id, text));
        let shown_none = shown.is_empty().then(|| {
            let text = tr!("No monitor of this {kind} shows a display.", kind);
            none("shown-none", text)
        });
        let viewed_none = viewed
            .is_empty()
            .then(|| none("viewed-none", model::viewed_by_peers_none(&s, os)));
        let detail = tr!(
            "What the monitors of this {kind} show of other devices, and who sees its screens.",
            kind
        );
        let shown = self.display_rows(ui, "shown", Icon::Display, shown, cx);
        let shown = ui.group().children(shown_none).children(shown);
        let viewed = self.display_rows(ui, "viewed", Icon::Eye, viewed, cx);
        let viewed = ui.group().children(viewed_none).children(viewed);
        let parts = vec![
            (
                1,
                ui.part("shown-label", tr!("On this {kind}", kind), shown),
            ),
            (
                1,
                ui.part("viewed-label", tr!("Visible to other devices"), viewed),
            ),
        ];
        div()
            .child(ui.header(tr!("Displays"), Some(detail), [show.into_any_element()]))
            .child(ui.flow(COLUMN, parts))
            .child(
                ui.alone(
                    ui.more("edit-arrangement", tr!("Edit arrangement"))
                        .mt(px(10.))
                        .ml(px(-8.))
                        .on_click(cx.listener(|this, _, _, cx| this.go(Page::Arrangement, cx))),
                ),
            )
            .into_any_element()
    }

    /// The displays of one direction: what goes where, its action, and the
    /// configuration and counters folded under it.
    fn display_rows(
        &self,
        ui: &Ui,
        what: &str,
        icon: Icon,
        rows: Vec<DisplayRow>,
        cx: &Context<Self>,
    ) -> Vec<Div> {
        let live = self.store.read(cx).live().is_some();
        let mut drawn = Vec::new();
        for (i, row) in rows.into_iter().enumerate() {
            // By what its button does: the rows move up when one goes.
            let does = row.stop.as_ref().or(row.revoke.as_ref());
            let does = does.map_or_else(|| i.to_string(), |c| c.line().replace(' ', "-"));
            let key = format!("{what}-{does}");
            let (detail, tone) = match row.running {
                true => (row.target.clone(), Tone::Muted),
                false => (format!("{} · {}", row.target, row.state), Tone::Warn),
            };
            let button = match (row.stop, row.revoke) {
                (Some(stop), _) => Some(("stop", tr!("Stop showing"), stop)),
                (None, Some(revoke)) => Some(("revoke", tr!("Revoke access"), revoke)),
                _ => None,
            };
            let button = button.map(|(id, label, command)| {
                let button = ui
                    .button(eid(format!("{key}-{id}")), label, Kind::Normal)
                    .aria_label(i18n::labeled(label, &row.title));
                match live && !self.store.read(cx).is_waiting(&command) {
                    true => button.on_click(on_run(&self.store, command)),
                    false => ui.off(button, i18n::text(super::devices::WAITING)),
                }
            });
            let more = row.config.is_some() || !row.stats.is_empty();
            let details = more.then(|| {
                let (head, open) =
                    self.fold(ui, format!("{key}-stream"), tr!("Stream details"), cx);
                let lines = row
                    .config
                    .iter()
                    .chain(&row.stats)
                    .enumerate()
                    .map(|(k, line)| {
                        ui.muted(eid(format!("{key}-stat-{k}")), line.trim().to_string())
                            .font_family(ui.mono.clone())
                            // Continuation lines stand under the text after "measured:".
                            .when(line.starts_with(' '), |d| d.pl(px(16.)))
                    });
                div()
                    .border_t_1()
                    .border_color(ui.t.line)
                    .child(head)
                    .when(open, |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(3.))
                                .pb(px(12.))
                                .children(lines),
                        )
                    })
            });
            drawn.push(
                div()
                    .when(i > 0, |d| d.border_t_1().border_color(ui.t.line))
                    .child(
                        ui.item(true)
                            .child(ui.tile(icon, row.running))
                            .child(ui.words(&key, row.title, detail, tone))
                            .children(button),
                    )
                    .children(details),
            );
        }
        drawn
    }

    /// "Show a display": from which device, on which monitor, and what.
    pub(super) fn show_dialog(
        &self,
        ui: &Ui,
        s: &Snapshot,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        let c = self.chooser?;
        let os = std::env::consts::OS;
        let kind = model::device_kind(os);
        let devices = model::chooser_devices(s);
        let device = if devices.is_empty() {
            ui.muted("chooser-no-device", tr!("No paired device is online."))
                .into_any_element()
        } else {
            ui.segments("chooser-device", tr!("Device"))
                .children(devices.iter().map(|p| {
                    let id = p.peer.id;
                    ui.segment(
                        eid(format!("chooser-device-{id}")),
                        p.peer.name.clone(),
                        c.peer == Some(id),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.edit_chooser(cx, |c| {
                            if c.peer != Some(id) {
                                c.peer = Some(id);
                                // Its screens are another device's.
                                if matches!(c.what, ShowWhat::Screen(_)) {
                                    c.what = ShowWhat::DEFAULT;
                                }
                            }
                        })
                    }))
                }))
                .into_any_element()
        };
        let monitor = ui
            .segments("chooser-monitor", tr!("Monitor here"))
            .children((1..=s.local_screens.len()).map(|n| {
                ui.segment(
                    eid(format!("chooser-monitor-{n}")),
                    tr!("Monitor {n}", n),
                    c.monitor == n,
                )
                .on_click(
                    cx.listener(move |this, _, _, cx| this.edit_chooser(cx, |c| c.monitor = n)),
                )
            }));
        let screens = c
            .peer
            .map(|id| model::peer_screen_labels(s, &id))
            .unwrap_or_default();
        let is_virtual = matches!(c.what, ShowWhat::Virtual { .. });
        let what = ui
            .segments("chooser-what", tr!("What"))
            .child(
                ui.segment(
                    "chooser-what-virtual",
                    tr!("A new virtual display"),
                    is_virtual,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.edit_chooser(cx, |c| {
                        if !matches!(c.what, ShowWhat::Virtual { .. }) {
                            c.what = ShowWhat::DEFAULT;
                        }
                    })
                })),
            )
            .children(screens.into_iter().enumerate().map(|(i, label)| {
                let k = i + 1;
                ui.segment(
                    eid(format!("chooser-what-screen-{k}")),
                    label,
                    c.what == ShowWhat::Screen(k),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.edit_chooser(cx, |c| c.what = ShowWhat::Screen(k))
                }))
            }));
        let mut rows = vec![
            ui.field(tr!("Device"), device),
            ui.field(tr!("Monitor here"), monitor),
            ui.field(tr!("What"), what),
        ];
        if let ShowWhat::Virtual { size, hz, hidpi } = c.what {
            let own = s
                .local_screens
                .get(c.monitor.wrapping_sub(1))
                .map(|m| (m.width, m.height));
            let sizes = ui.segments("chooser-size", tr!("Size")).children(
                model::size_choices(s, c.monitor).into_iter().map(|(w, h)| {
                    let is_own = own == Some((w, h));
                    let label = if is_own {
                        tr!("{size}, the monitor's", size = model::size_label(w, h))
                    } else {
                        model::size_label(w, h)
                    };
                    ui.segment(
                        eid(format!("chooser-size-{w}x{h}")),
                        label,
                        size.or(own) == Some((w, h)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.edit_chooser(cx, |c| {
                            if let ShowWhat::Virtual { size, .. } = &mut c.what {
                                *size = (!is_own).then_some((w, h));
                            }
                        })
                    }))
                }),
            );
            let rates =
                ui.segments("chooser-rate", tr!("Rate"))
                    .children(model::RATES.into_iter().map(|r| {
                        ui.segment(
                            eid(format!("chooser-rate-{r}")),
                            tr!("{n} Hz", n = r),
                            hz == r,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.edit_chooser(cx, |c| {
                                if let ShowWhat::Virtual { hz, .. } = &mut c.what {
                                    *hz = r;
                                }
                            })
                        }))
                    }));
            let sharp = ui
                .switch(
                    "chooser-hidpi",
                    tr!("Sharp text (HiDPI)"),
                    i18n::text(model::HIDPI_NOTE),
                    hidpi,
                    false,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.edit_chooser(cx, |c| {
                        if let ShowWhat::Virtual { hidpi, .. } = &mut c.what {
                            *hidpi = !*hidpi;
                        }
                    })
                }));
            rows.push(ui.field(tr!("Size"), sizes));
            rows.push(ui.field(tr!("Rate"), rates));
            rows.push(ui.field(tr!("Sharp text (HiDPI)"), sharp));
        }
        let command = c
            .peer
            .and_then(|id| model::show_command(s, id, c.monitor, c.what));
        let note = if !s.running.display_viewer {
            Some(tr!("This {kind} cannot show displays of peers.", kind))
        } else {
            c.peer
                .zip(command.as_ref())
                .map(|(id, command)| model::show_note(s, &id, command, os))
        };
        let command = command.filter(|_| s.running.display_viewer);
        let show = ui.button("chooser-show", tr!("Show"), Kind::Primary);
        let show = match command {
            None => ui.off(show, tr!("Choose a device that is online")),
            Some(command) => show.on_click(cx.listener(move |this, _, window, cx| {
                this.send(command.clone(), cx);
                this.close_dialog(window, cx);
                this.go(Page::Displays, cx);
            })),
        };
        let cancel = ui
            .button("chooser-cancel", tr!("Cancel"), Kind::Normal)
            .on_click(cx.listener(|this, _, window, cx| this.close_dialog(window, cx)));
        Some(
            self.frame(ui, tr!("Show a display"), 640., cx)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .mt(px(6.))
                        .text_size(ui.size(Type::Control))
                        .children(rows),
                )
                .children(note.map(|note| ui.muted("chooser-note", note).mt(px(12.))))
                .child(self.dialog_buttons().child(cancel).child(show)),
        )
    }
}
