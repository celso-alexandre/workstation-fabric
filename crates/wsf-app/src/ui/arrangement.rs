//! The Arrangement page: a drawing of the monitors with the devices beside
//! them, and where each device sits.

use gpui::{
    AnyElement, Context, Div, FontWeight, Role, SharedString, Stateful, div, prelude::*, relative,
    svg,
};
use wsf_core::control::{PeerInfo, Snapshot};
use wsf_core::kvm::Side;

use super::icons::Icon;
use super::kit::{COLUMN, Kind, Tone, Type, Ui, eid, px};
use super::shell::device_icon;
use super::{MainWindow, Page, on_run};
use crate::model::{self, Command, Rect};

/// The least and the most height of the drawing, which grows with the page, and
/// what is left of it under a monitor for its stand.
const HEIGHT: (f32, f32) = (240., 440.);
const STAND: f32 = 18.;

/// The ribbon's wave at the foot of a monitor that shows another device.
const WAVE: &str = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 246 65' \
     preserveAspectRatio='none'><path d='M0 28Q60 0 120 32T246 26V65H0Z' fill='black'/></svg>";

impl MainWindow {
    pub(super) fn arrangement(&self, ui: &Ui, cx: &Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let Some(s) = store.snapshot.clone() else {
            return self.waiting(ui, Page::Arrangement, cx);
        };
        let os = std::env::consts::OS;
        let kind = model::device_kind(os);
        let paired = model::paired_in_order(&s);
        let drawing = match s.local_screens.is_empty() {
            true => ui
                .card()
                .id("no-canvas")
                .p(px(20.))
                .child(ui.muted("no-monitors", format!("This {kind} reported no monitors."))),
            false => self.drawing(ui, &s),
        };
        let devices: Vec<(usize, Div)> = paired
            .iter()
            .map(|peer| (1, self.placement(ui, &s, peer, cx)))
            .collect();
        let none = devices.is_empty().then(|| {
            div()
                .mt(px(22.))
                .child(ui.text(
                    "no-paired",
                    format!("Nothing is paired: the pointer stays on this {kind}."),
                ))
                .child(
                    ui.alone(
                        ui.more("go-devices", "Pair a device")
                            .ml(px(-8.))
                            .on_click(cx.listener(|this, _, _, cx| this.go(Page::Devices, cx))),
                    ),
                )
        });
        let detail = "Choose where the pointer crosses to another computer. Changes apply at once.";
        div()
            .child(ui.header("Arrangement", Some(detail.into()), None))
            .child(drawing)
            .child(ui.flow(COLUMN, devices).mt(px(22.)))
            .children(none)
            .into_any_element()
    }

    /// The monitors to scale, the placed devices beside them with an arrow
    /// over the edge the pointer crosses, and the same in a sentence.
    fn drawing(&self, ui: &Ui, s: &Snapshot) -> Stateful<Div> {
        let t = ui.t;
        let os = std::env::consts::OS;
        let kind = model::device_kind(os);
        let caption = model::crossing_caption(s, os);
        // The model lays out without the zoom; `px` puts it back.
        let height = (ui.page_width() / 4.)
            .min(ui.window.height * 0.4)
            .clamp(HEIGHT.0, HEIGHT.1);
        let c = model::canvas(s, ui.page_width() - 2., height - STAND);
        let at = |r: Rect| {
            div()
                .absolute()
                .left(px(r.x))
                .top(px(r.y))
                .w(px(r.w))
                .h(px(r.h))
        };
        // The boxes are to scale, so the text in them follows their size.
        let words = |title: String, lines: Vec<String>, r: Rect| {
            let size = (r.w / 10.).clamp(7., 14.5);
            let fit = ((r.h / size / 1.35) as usize).saturating_sub(2);
            div()
                .relative()
                .w_full()
                .px(px(4.))
                .text_center()
                .line_height(relative(1.35))
                .text_size(px(size * 0.89))
                .child(
                    div()
                        .text_size(px(size))
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate()
                        .child(title),
                )
                .children(
                    lines
                        .into_iter()
                        .take(fit)
                        .map(|line| div().truncate().child(line)),
                )
        };
        let body = |r: Rect| {
            // A gap between monitors that touch.
            at(Rect {
                x: r.x + 3.,
                w: (r.w - 6.).max(1.),
                ..r
            })
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .rounded(ui.radius())
            .border_2()
        };
        let foot = |r: Rect, laptop: bool| {
            let y = r.bottom();
            let bar =
                |x: f32, y: f32, w: f32, h: f32| at(Rect { x, y, w, h }).rounded_full().bg(t.off);
            match laptop {
                true => vec![bar(r.x - 5., y + 2., r.w + 10., 5.)],
                false => {
                    let (middle, wide) = (r.x + r.w / 2., (r.w * 0.26).clamp(18., 70.));
                    vec![
                        bar(middle - 2., y, 4., 12.),
                        bar(middle - wide / 2., y + 11., wide, 4.),
                    ]
                }
            }
        };
        let mut drawn: Vec<AnyElement> = Vec::new();
        for m in &c.monitors {
            let shows = m.shows.is_some();
            let title = format!("Monitor {}", m.number);
            let who = match m.main {
                true => format!("This {kind} · main"),
                false => format!("This {kind}"),
            };
            let detail = m
                .shows
                .clone()
                .unwrap_or_else(|| format!("{who}, {}", m.size));
            let short = match &m.shown {
                Some(shown) => vec![shown.clone()],
                None => vec![who, m.size.clone()],
            };
            drawn.extend(
                foot(m.rect, false)
                    .into_iter()
                    .map(|f| f.into_any_element()),
            );
            drawn.push(
                body(m.rect)
                    .id(eid(format!("monitor-{}", m.number)))
                    .role(Role::Label)
                    .aria_label(SharedString::from(format!("{title}, {detail}")))
                    .map(|d| match shows {
                        true => d.bg(t.select).border_color(t.link).child(
                            svg()
                                .data(WAVE.as_bytes())
                                .absolute()
                                .left_0()
                                .bottom_0()
                                .w_full()
                                .h(relative(0.4))
                                .opacity(0.3)
                                .text_color(t.accent),
                        ),
                        false => d.bg(t.card).border_color(t.off),
                    })
                    .child(words(title, short, m.rect))
                    .into_any_element(),
            );
        }
        for p in &c.peers {
            let state = match p.online {
                true => format!("placed {}", p.side),
                false => "offline".to_string(),
            };
            let screen = p.screen.clone().unwrap_or_else(|| "screens unknown".into());
            let laptop = device_icon(&p.name) == Icon::Laptop;
            let short = if p.online {
                screen.clone()
            } else {
                "Offline".into()
            };
            drawn.extend(
                foot(p.rect, laptop)
                    .into_iter()
                    .map(|f| f.into_any_element()),
            );
            drawn.push(
                body(p.rect)
                    .id(eid(format!("canvas-peer-{}", p.id)))
                    .role(Role::Label)
                    .aria_label(SharedString::from(format!("{}, {screen}, {state}", p.name)))
                    .bg(t.card)
                    .border_color(if p.online { t.link } else { t.off })
                    .when(!p.online, |d| d.border_dashed().text_color(t.muted))
                    .child(words(p.name.clone(), vec![short], p.rect))
                    .into_any_element(),
            );
            if let Some(arrow) = arrow(ui, &c.monitors, p) {
                drawn.push(arrow);
            }
        }
        div()
            .id("canvas")
            .debug_selector(|| "canvas".into())
            .role(Role::Group)
            .aria_label(SharedString::from(format!(
                "Monitors of this {kind} and the devices beside them. {caption}"
            )))
            .relative()
            .overflow_hidden()
            .w_full()
            .rounded(ui.panel_radius())
            .border_1()
            .border_color(t.grid)
            .bg(t.accent_soft)
            .child(ui.dots(false))
            .child(div().relative().w_full().h(px(height)).children(drawn))
            .child(
                div()
                    .relative()
                    .flex()
                    .justify_center()
                    .px(px(16.))
                    .pb(px(14.))
                    .child(
                        ui.text("crossing", caption)
                            .min_w(px(0.))
                            .px(px(9.))
                            .rounded(ui.radius())
                            .bg(t.accent_soft)
                            .text_center()
                            .text_size(ui.size(Type::Control)),
                    ),
            )
    }

    /// One device: where it sits, how the pointer reaches it, and what the
    /// monitors here show of it.
    fn placement(&self, ui: &Ui, s: &Snapshot, peer: &PeerInfo, cx: &Context<Self>) -> Div {
        let store = self.store.read(cx);
        let live = store.live().is_some();
        let os = std::env::consts::OS;
        let kind = model::device_kind(os);
        let id = peer.peer.id;
        let name = peer.peer.name.clone();
        let online = peer.session.is_some();
        let options = model::placement_options(peer);
        let back = options.iter().find(|o| o.on).map(|o| o.command.clone());
        let place = ui
            .segments(eid(format!("place-{id}")), format!("Where {name} sits"))
            .children(options.into_iter().enumerate().map(|(i, o)| {
                ui.segment(eid(format!("place-{id}-{i}")), o.label, o.on)
                    .debug_selector(|| format!("place-{i}-{name}"))
                    .when(live && !o.on, |d| {
                        let store = self.store.clone();
                        let back = back.clone();
                        let text = model::placed_text(&name, o.side);
                        d.on_click(move |_, _, cx| {
                            store.update(cx, |s, cx| {
                                let back = back.clone().unwrap_or(Command::Place {
                                    peer: id,
                                    side: None,
                                });
                                s.place(&o.command, back, text.clone());
                                cx.notify();
                            })
                        })
                    })
            }));
        let showing = model::monitors_showing(s, &id);
        let state = match (showing.is_empty(), s.running.display_viewer, online) {
            (false, ..) => {
                let numbers: Vec<String> = showing.iter().map(ToString::to_string).collect();
                format!("Shown on monitor {}", numbers.join(", "))
            }
            (true, false, _) => format!("This {kind} cannot show displays"),
            (true, true, false) => "The device is offline".into(),
            (true, true, true) => "No monitor here shows it".into(),
        };
        let actions = model::monitor_actions(s, peer);
        let actions = actions
            .into_iter()
            .enumerate()
            .map(|(i, (label, command))| {
                ui.button(eid(format!("monitor-action-{id}-{i}")), label, Kind::Normal)
                    .when(live, |b| b.on_click(on_run(&self.store, command)))
            });
        let manage = ui
            .more(eid(format!("manage-{id}")), "Manage displays")
            .on_click(cx.listener(|this, _, _, cx| this.go(Page::Displays, cx)));
        let ink = if online { ui.t.fg } else { ui.t.muted };
        div()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .mb(px(10.))
                    .child(ui.icon(device_icon(&name), 18., ink))
                    .child(ui.heading(eid(format!("arrange-{id}")), name.clone(), 2))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .child(ui.dot(online))
                            .child(ui.muted(
                                eid(format!("arrange-state-{id}")),
                                if online { "Connected" } else { "Offline" },
                            )),
                    ),
            )
            .child(
                ui.group()
                    .child(ui.setting(
                        true,
                        "Position",
                        model::pointer_sentence(s, peer, os),
                        place,
                    ))
                    .child(
                        ui.item(false)
                            .child(ui.tile(Icon::Display, !showing.is_empty()))
                            .child(ui.words(&format!("shown-{id}"), "Display", state, Tone::Muted))
                            .children(actions)
                            .child(manage),
                    ),
            )
    }
}

/// The arrow from the monitors to a device, in the gap between them.
fn arrow(ui: &Ui, monitors: &[model::CanvasMonitor], p: &model::CanvasPeer) -> Option<AnyElement> {
    let all = monitors.iter().map(|m| m.rect);
    let all = all.reduce(|a, b| Rect {
        x: a.x.min(b.x),
        y: a.y.min(b.y),
        w: a.right().max(b.right()) - a.x.min(b.x),
        h: a.bottom().max(b.bottom()) - a.y.min(b.y),
    })?;
    let r = p.rect;
    let (middle_x, middle_y) = (r.x + r.w / 2., r.y + r.h / 2.);
    let (x, y, turn) = match p.side {
        Side::Left => ((r.right() + all.x) / 2., middle_y, 180.),
        Side::Right => ((r.x + all.right()) / 2., middle_y, 0.),
        Side::Above => (middle_x, (r.bottom() + STAND + all.y) / 2., 270.),
        Side::Below => (middle_x, (r.y + all.bottom() + STAND) / 2., 90.),
    };
    let side = 26.;
    let turned = gpui::Transformation::rotate(gpui::radians(f32::to_radians(turn)));
    Some(
        Icon::Arrow
            .draw()
            .with_transformation(turned)
            .absolute()
            .left(px(x - side / 2.))
            .top(px(y - side / 2.))
            .size(px(side))
            .text_color(ui.t.link)
            .into_any_element(),
    )
}
