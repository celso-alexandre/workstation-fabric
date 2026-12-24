//! The Key maps page: what this keyboard sends to the chosen device.

use gpui::{AnyElement, Context, FontWeight, Role, SharedString, div, prelude::*};

use super::icons::Icon;
use super::kit::{COLUMN, Kind, Tone, Type, Ui, eid, px};
use super::{MainWindow, Page, on_run};
use crate::model::{self, Command};
use crate::{i18n, tr};

impl MainWindow {
    pub(super) fn keymaps(&mut self, ui: &Ui, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let Some(s) = store.snapshot.clone() else {
            return self.waiting(ui, Page::KeyMaps, cx);
        };
        let live = store.live().is_some();
        let kind = model::device_kind(std::env::consts::OS);
        let Some(id) = self.select_valid(&s) else {
            return div()
                .child(ui.header(tr!("Key maps"), None, None))
                .child(ui.text("no-paired", tr!("Nothing is paired.")))
                .child(
                    ui.alone(
                        ui.more("go-devices", tr!("Pair a device"))
                            .ml(px(-8.))
                            .on_click(cx.listener(|this, _, _, cx| this.go(Page::Devices, cx))),
                    ),
                )
                .into_any_element();
        };
        let name = model::peer_name(&s, &id);
        let run = |command: Command| on_run(&self.store, command);

        let presets = model::preset_rows(&s, id)
            .into_iter()
            .enumerate()
            .map(|(i, row)| {
                let switch = ui
                    .switch(
                        eid(format!("preset-{i}")),
                        i18n::labeled(row.title, &name),
                        row.detail,
                        row.on,
                        !live,
                    )
                    .when(live, |d| d.on_click(run(row.toggle)));
                ui.item(i == 0)
                    .child(ui.tile(Icon::Keyboard, row.on))
                    .child(ui.words(&format!("preset-{i}"), row.title, row.detail, Tone::Muted))
                    .child(switch)
            });

        let mac = model::fkeys_mac(&s, &id);
        let fkeys = |mac: bool| Command::KeymapFkeys { peer: id, mac };
        let choice = ui
            .segments("fkeys", tr!("F1 to F12"))
            .child(
                ui.segment("fkeys-plain", tr!("Plain F keys"), !mac)
                    .when(live && mac, |d| d.on_click(run(fkeys(false)))),
            )
            .child(
                ui.segment("fkeys-mac", tr!("Mac functions"), mac)
                    .when(live && !mac, |d| d.on_click(run(fkeys(true)))),
            );
        let legend = model::mac_fkey_legend();
        let cells = legend.iter().enumerate().map(|(i, function)| {
            div()
                .id(eid(format!("fkey-{i}")))
                .role(Role::Label)
                .aria_label(SharedString::from(i18n::labeled(
                    &format!("F{}", i + 1),
                    function,
                )))
                .flex()
                .flex_col()
                .items_center()
                .text_center()
                .min_w(px(0.))
                .p(px(6.))
                .rounded(ui.radius())
                .bg(ui.t.side)
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("F{}", i + 1)),
                )
                .child(
                    div()
                        .text_size(ui.size(Type::Caption))
                        .text_color(ui.t.muted)
                        .child(*function),
                )
        });
        let columns = match (ui.compact(), ui.wide()) {
            (true, _) => 3,
            (_, true) => 6,
            _ => 4,
        };
        let functions = ui
            .group()
            .child(ui.setting(
                true,
                tr!("F1 to F12"),
                tr!(
                    "Mac functions sends brightness, media and volume keys. A single key below \
                     wins over it."
                ),
                choice,
            ))
            .when(mac, |d| {
                d.child(
                    div()
                        .grid()
                        .grid_cols(columns)
                        .gap(px(6.))
                        .pb(ui.pad(14.))
                        .children(cells),
                )
            });

        let rows = model::key_rows(&s, id);
        let none = rows.is_empty();
        let keys = ui
            .group()
            .children(rows.into_iter().enumerate().map(|(i, row)| {
                let remove = ui
                    .button(eid(format!("key-remove-{i}")), tr!("Remove"), Kind::Normal)
                    .aria_label(tr!("Remove {key}", key = row.from))
                    .when(live, |b| b.on_click(run(row.remove)));
                ui.item(i == 0)
                    .py(ui.pad(7.))
                    .child(
                        ui.text(
                            eid(format!("key-{i}")),
                            tr!("{key} sends {other}", key = row.from, other = row.to),
                        )
                        .flex()
                        .flex_1()
                        .min_w(px(0.)),
                    )
                    .child(remove)
            }))
            .when(none, |d| {
                d.child(
                    ui.muted("no-keys", tr!("No single keys changed."))
                        .py(ui.pad(12.)),
                )
            });

        let presets = div().child(ui.group().children(presets)).child(
            ui.muted(
                "presets-note",
                tr!(
                    "Turning a preset on or off builds the map again from the presets that are \
                     on, and replaces single keys changed one by one."
                ),
            )
            .mt(px(10.)),
        );
        let keys = div().child(keys).child(
            ui.muted(
                "keys-add",
                tr!(
                    "To change a single key, use the console on this {kind}: {command}",
                    kind,
                    command = format!("wsf console keymap {} set <key> <key>", id.short())
                ),
            )
            .mt(px(8.)),
        );
        let parts = vec![
            (4, ui.part("presets-label", tr!("Presets"), presets)),
            (2, ui.part("fkeys-label", tr!("Function keys"), functions)),
            (4, ui.part("keys-label", tr!("Single keys"), keys)),
        ];

        let detail = tr!(
            "Choose how this keyboard works on {name}. Changes apply the next time control starts.",
            name
        );
        div()
            .child(ui.header(tr!("Key maps"), Some(detail), None))
            .when(s.peers.len() > 1, |d| {
                d.child(self.device_tabs(ui, &s, id, cx))
            })
            .child(ui.flow(COLUMN, parts))
            .into_any_element()
    }
}
