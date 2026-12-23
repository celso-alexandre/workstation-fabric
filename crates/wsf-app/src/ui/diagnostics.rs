//! The Diagnostics page: what this device can do, and the recent events.

use gpui::{AnyElement, ClipboardItem, Context, Div, Role, SharedString, div, prelude::*};
use jiff::tz::TimeZone;

use super::icons::Icon;
use super::kit::{COLUMN, Kind, Tone, Type, Ui, eid, px};
use super::{MainWindow, Notice, Page};
use crate::model::{self, LineFilter, Status};
use crate::{i18n, tr};

impl MainWindow {
    pub(super) fn diagnostics(&self, ui: &Ui, cx: &Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let Some(s) = store.snapshot.clone() else {
            return self.waiting(ui, Page::Diagnostics, cx);
        };
        let t = ui.t;
        let os = std::env::consts::OS;
        let copy = ui
            .action("copy-report", Icon::Copy, tr!("Copy report"), Kind::Normal)
            .on_click(cx.listener(|this, _, _, cx| this.copy_report(cx)));
        let abilities = model::ability_rows(&s, os);
        // In a wide window the list goes on beside itself.
        let share = abilities.len().div_ceil(ui.columns(COLUMN)).max(1);
        let abilities = abilities.into_iter().enumerate().map(|(i, row)| {
            let state = [row.status.word(), &row.reason].join(tr!("list|, "));
            let spoken = i18n::labeled(&row.title, &state);
            let (icon, tone, live) = match row.status {
                Status::Ok => (Icon::Check, Tone::Muted, true),
                Status::Missing => (Icon::Warning, Tone::Warn, false),
                Status::Off => (Icon::Close, Tone::Muted, false),
            };
            // The state beside it says it already.
            let detail = match row.repeats {
                true => String::new(),
                false => row.reason,
            };
            ui.item(i % share == 0)
                .py(ui.pad(9.))
                .child(ui.tile(icon, live))
                .child(ui.words(&format!("ability-{i}"), row.title, detail, tone))
                .child(
                    ui.status(eid(format!("ability-{i}")), row.status)
                        .aria_label(SharedString::from(spoken)),
                )
        });
        let abilities: Vec<Div> = abilities.collect();
        let mut abilities = abilities.into_iter().peekable();
        let mut groups = Vec::new();
        while abilities.peek().is_some() {
            let some = abilities.by_ref().take(share);
            groups.push((share, ui.group().children(some)));
        }

        let filter = self.events;
        let filters = ui.segments("event-filter", tr!("Show events")).children(
            LineFilter::ALL.into_iter().map(|f| {
                ui.segment(eid(format!("events-{f:?}")), f.title(), f == filter)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.events = f;
                        cx.notify();
                    }))
            }),
        );
        let tz = TimeZone::system();
        let lines = model::filtered_lines(&s.lines, filter);
        let none = lines.is_empty();
        let log = div()
            .id("events")
            .role(Role::List)
            .aria_label(tr!("Events"))
            .flex()
            .flex_col()
            .gap(px(4.))
            .mt(px(12.))
            .font_family(ui.mono.clone())
            .text_size(ui.size(Type::Small))
            // The newest first: that is what one looks for.
            .children(lines.into_iter().rev().enumerate().map(|(i, line)| {
                let time = model::clock(line.time_ms, &tz);
                div()
                    .id(eid(format!("event-{i}")))
                    .role(Role::ListItem)
                    .aria_label(SharedString::from(format!("{time} {}", line.text)))
                    .flex()
                    .gap(px(12.))
                    .child(div().flex_none().w(px(66.)).text_color(t.muted).child(time))
                    .child(div().flex_1().min_w(px(0.)).child(line.text.clone()))
            }))
            .when(none, |d| {
                d.child(ui.muted("no-events", tr!("No events of this kind yet.")))
            });
        let (head, open) = self.fold(ui, "events", tr!("Recent events"), cx);
        let detail = model::diagnostics_header(&s, os);
        div()
            .child(ui.header(tr!("Diagnostics"), Some(detail), [copy.into_any_element()]))
            .child(ui.flow(COLUMN, groups))
            .child(
                div()
                    .mt(px(20.))
                    .border_b_1()
                    .border_color(t.line)
                    .child(head)
                    .when(open, |d| {
                        d.child(div().flex().child(filters)).child(log.pb(px(14.)))
                    }),
            )
            .into_any_element()
    }

    /// Writes the report to the clipboard; it holds no pairing code.
    fn copy_report(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let report = store
            .snapshot
            .as_ref()
            .map(|s| s.report(|ms| model::clock(ms, &TimeZone::system())));
        let Some(report) = report else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(report));
        self.store.update(cx, |s, cx| {
            s.notice = Some(Notice::new(false, tr!("Copied a report to the clipboard")));
            cx.notify();
        });
    }
}
