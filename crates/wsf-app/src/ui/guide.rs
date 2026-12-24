//! The Guide page: short answers to what people get stuck on. A topic is a few
//! steps, each with the computer it is for and a picture. The pictures are drawn
//! from the looks of the app's own controls, so they follow the theme and
//! change with them.

use gpui::{
    AnyElement, Context, Div, FontWeight, HighlightStyle, Role, SharedString, Stateful, StyledText,
    div, prelude::*, relative,
};

use wsf_core::kvm::Side;

use super::art::{self, Link};
use super::icons::Icon;
use super::kit::{COLUMN, Kind, MEDIUM, Tone, Type, Ui, eid, px};
use super::shell::{connected_word, picture};
use super::{MainWindow, Page, devices, dialogs};
use crate::model::{self, Status};
use crate::{i18n, msg, tr};

pub struct Topic {
    icon: Icon,
    title: &'static str,
    about: &'static str,
    steps: &'static [Step],
    /// What may still go wrong, and what to do then.
    stuck: &'static [(&'static str, &'static str)],
}

/// Names of controls stand in curly quotes: they are drawn bold, and a test
/// looks them up in the app.
struct Step {
    /// The computer it is done on.
    at: &'static str,
    text: &'static str,
    picture: fn(&Ui) -> Div,
    /// The page it is done on.
    page: Option<Page>,
}

/// The first topics are about setting something up, the rest about problems.
const PROBLEMS_FROM: usize = 8;

pub static TOPICS: [Topic; 12] = [
    Topic {
        icon: Icon::Plus,
        title: msg!("Connect two computers"),
        about: msg!("Pair them once. They find each other from then on."),
        steps: &[
            Step {
                at: msg!("First computer"),
                text: msg!("Under Devices, click “Pair device”, then “Accept requests for 2 min”."),
                picture: |ui| {
                    let pair = button(ui, Kind::Normal, Some(Icon::Plus), tr!("Pair device"));
                    let accept = button(ui, Kind::Normal, None, dialogs::accept_label());
                    clicks(ui, [pair, accept])
                },
                page: Some(Page::Devices),
            },
            Step {
                at: msg!("Second computer"),
                text: msg!("Click “Pair device” too, then “Pair” beside the first computer."),
                picture: |ui| {
                    let pair = here(ui, button(ui, Kind::Primary, None, tr!("Pair")));
                    sheet(ui).child(row(
                        ui,
                        Icon::Tower,
                        false,
                        PC,
                        tr!("On this network"),
                        pair,
                    ))
                },
                page: Some(Page::Devices),
            },
            Step {
                at: msg!("Both computers"),
                text: msg!("Check that both show the same code, then confirm on both."),
                picture: |ui| {
                    let code = |icon, name: &'static str| {
                        sheet(ui)
                            .flex_1()
                            .py(ui.pad(12.))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(4.))
                            .child(ui.icon(icon, 20., ui.t.muted))
                            .child(small(ui, name))
                            .child(
                                div()
                                    .font_family(ui.mono.clone())
                                    .text_size(ui.size(Type::Dialog))
                                    .text_color(ui.t.link)
                                    .child("418 207"),
                            )
                    };
                    let codes = [code(Icon::Tower, PC), code(Icon::Laptop, MAC)];
                    div().flex().gap(px(12.)).children(codes)
                },
                page: None,
            },
        ],
        stuck: &[
            (
                msg!("The other computer is not listed"),
                msg!("See the topic “A computer is missing or offline”."),
            ),
            (
                msg!("Paired, but nothing else works"),
                msg!(
                    "Pairing alone allows nothing. Turn on what you need, as the other topics show."
                ),
            ),
        ],
    },
    Topic {
        icon: Icon::Pointer,
        title: msg!("Use one keyboard and mouse"),
        about: msg!("Push the pointer past the edge of the screen, and the keyboard follows."),
        steps: &[
            Step {
                at: msg!("Computer you want to control"),
                text: msg!("Under Devices, turn on “Keyboard & mouse”."),
                picture: |ui| access(ui, "macos", PC, Icon::Pointer, tr!("Keyboard & mouse")),
                page: Some(Page::Devices),
            },
            Step {
                at: msg!("Computer with the keyboard and mouse"),
                text: msg!("Under Arrangement, choose where the other computer sits."),
                picture: |ui| {
                    let screen = |name: SharedString, w: f32, other: bool| {
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(w))
                            .h(px(w * 0.6))
                            .rounded(ui.radius())
                            .border_2()
                            .border_color(if other { ui.t.link } else { ui.t.off })
                            .bg(ui.t.card)
                            .text_size(ui.size(Type::Caption))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name)
                    };
                    let sides = Side::ALL.map(|side| {
                        let on = side == Side::Right;
                        let option = ui.option(on).child(model::side_title(side));
                        if on { here(ui, option) } else { option }
                    });
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(14.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(screen(this("windows").into(), 116., false))
                                .child(ui.icon(Icon::Arrow, 20., ui.t.link))
                                .child(screen(MAC.into(), 84., true)),
                        )
                        .child(ui.well().items_center().children(sides))
                },
                page: Some(Page::Arrangement),
            },
            Step {
                at: msg!("Computer with the keyboard and mouse"),
                text: msg!("Push the pointer past that edge. Come back the same way."),
                picture: |_| {
                    div()
                        .flex()
                        .justify_center()
                        .child(picture(Link::There, 210.))
                },
                page: None,
            },
        ],
        stuck: &[
            (
                msg!("The pointer stops at the edge"),
                msg!(
                    "In Settings, turn on “Control other devices from this keyboard and mouse”. On a \
                 Mac, see also “A Mac does not react”."
                ),
            ),
            (
                msg!("Linux asks for permission"),
                msg!(
                    "Allow it. GNOME and KDE Plasma ask when you choose where the other computer sits."
                ),
            ),
            (
                msg!("Clicks do nothing in one Windows app"),
                msg!(
                    "That app runs as administrator, and Windows lets no other program control it."
                ),
            ),
        ],
    },
    Topic {
        icon: Icon::Clipboard,
        title: msg!("Copy, paste and send files"),
        about: msg!("Copy on one computer and paste on the other."),
        steps: &[
            Step {
                at: msg!("Both computers"),
                text: msg!(
                    "Under Devices, turn on “Share clipboard”. Text and images now paste on \
                       the other computer."
                ),
                picture: |ui| access(ui, "windows", MAC, Icon::Clipboard, tr!("Share clipboard")),
                page: Some(Page::Devices),
            },
            Step {
                at: msg!("Computer that receives files"),
                text: msg!("Under Devices, open all permissions and turn on “Send files here”."),
                picture: |ui| {
                    let saved = tr!("Saved in {folder}", folder = "Downloads");
                    let on = here(ui, switch(ui));
                    let title = tr!("Send files here");
                    let row = row(ui, Icon::Receive, false, title, saved, on);
                    all_permissions(ui, row)
                },
                page: Some(Page::Devices),
            },
            Step {
                at: msg!("Computer that sends files"),
                text: msg!(
                    "Copy and paste files up to 200 MB. For bigger ones, use “Send file” under \
                       Devices."
                ),
                picture: |ui| {
                    clicks(
                        ui,
                        [button(ui, Kind::Normal, Some(Icon::Send), tr!("Send file"))],
                    )
                },
                page: Some(Page::Devices),
            },
        ],
        stuck: &[
            (
                msg!("A folder does not paste"),
                msg!("Folders are not shared. Compress it into one file first."),
            ),
            (
                msg!("A password does not paste"),
                msg!("What a password manager marks as private never leaves the computer."),
            ),
            (
                msg!("A Mac asks at every copy"),
                msg!(
                    "In System Settings, Privacy & Security, Paste from Other Apps, set Workstation \
                 Fabric to Allow."
                ),
            ),
        ],
    },
    Topic {
        icon: Icon::Sound,
        title: msg!("Hear one computer on the other"),
        about: msg!("Play a Mac's sound on the speakers of a PC, or the other way round."),
        steps: &[
            Step {
                at: msg!("Computer that makes the sound"),
                text: msg!("Under Sound and camera, turn on “Allow this Mac's sound”."),
                picture: |ui| {
                    let on = here(ui, switch(ui));
                    let title = tr!(
                        "Allow this {kind}'s sound",
                        kind = model::device_kind("macos")
                    );
                    sound(
                        ui,
                        this("macos"),
                        PC,
                        row(ui, Icon::Sound, true, title, "", on),
                    )
                },
                page: Some(Page::Sound),
            },
            Step {
                at: msg!("Computer with the speakers"),
                text: msg!("Under Sound and camera, turn on “System sound”."),
                picture: |ui| {
                    let on = here(ui, switch(ui));
                    let playing = row(
                        ui,
                        Icon::Volume,
                        true,
                        tr!("System sound"),
                        tr!("Playing"),
                        on,
                    );
                    sound(ui, MAC, this("windows"), playing)
                },
                page: Some(Page::Sound),
            },
        ],
        stuck: &[
            (
                msg!("It says Refused: not allowed"),
                msg!("The switch of step 1 is off on the other computer."),
            ),
            (
                msg!("The Mac itself went silent"),
                msg!(
                    "Its sound plays on the other computer instead. Turn off “System sound” there to \
                 hear it on the Mac again."
                ),
            ),
            (
                msg!("The switch of step 1 cannot be changed"),
                msg!("Sending sound needs Windows 11, or macOS 14.2 or later."),
            ),
        ],
    },
    Topic {
        icon: Icon::Microphone,
        title: msg!("Use your microphone in a call on the other computer"),
        about: msg!("Talk into the PC's microphone while Slack or Zoom runs on the Mac."),
        steps: &[
            Step {
                at: msg!("Computer with the microphone"),
                text: msg!("Under Sound and camera, turn on “Allow this PC's microphone”."),
                picture: |ui| {
                    let on = here(ui, switch(ui));
                    let title = tr!(
                        "Allow this {kind}'s microphone",
                        kind = model::device_kind("windows")
                    );
                    let row = row(ui, Icon::Microphone, false, title, "", on);
                    sound(ui, this("windows"), MAC, row)
                },
                page: Some(Page::Sound),
            },
            Step {
                at: msg!("Computer with the call"),
                text: msg!(
                    "At the end of Sound and camera, click “Install” beside “Virtual microphone”. Only a \
                       Mac needs this, and only once."
                ),
                picture: |ui| {
                    let install = here(ui, button(ui, Kind::Primary, None, tr!("Install")));
                    let title = i18n::text(model::VIRTUAL_MICROPHONE);
                    let state = Status::Missing.word();
                    let icon = Icon::Microphone;
                    sheet(ui).child(row(ui, icon, false, title, state, install))
                },
                page: Some(Page::Sound),
            },
            Step {
                at: msg!("Computer with the call"),
                text: msg!(
                    "Under Sound and camera, turn on “Microphone”. Then change “Speakers” to “Virtual \
                       microphone”."
                ),
                picture: |ui| {
                    let on = here(ui, switch(ui));
                    let output = i18n::text(model::VIRTUAL_MICROPHONE);
                    let output = button(ui, Kind::Normal, None, output).child(ui.icon(
                        Icon::Down,
                        14.,
                        ui.t.muted,
                    ));
                    let title = tr!("Microphone");
                    let row = row(ui, Icon::Microphone, true, title, tr!("Playing"), on);
                    let output = div().flex().justify_end().child(here(ui, output));
                    sound(ui, PC, this("macos"), row).child(output.pb(px(14.)))
                },
                page: Some(Page::Sound),
            },
            Step {
                at: msg!("Computer with the call"),
                text: msg!(
                    "In the call app, pick “Workstation Fabric Microphone” as the microphone."
                ),
                picture: |ui| {
                    let entries = [
                        ("MacBook Pro Microphone", false),
                        ("Workstation Fabric Microphone", true),
                    ];
                    menu(ui, tr!("Microphone"), entries)
                },
                page: None,
            },
        ],
        stuck: &[
            (
                msg!("The call app does not list it"),
                msg!("Quit the call app completely and open it again."),
            ),
            (
                msg!("The app says Paused to prevent echo"),
                msg!(
                    "The other computer listens to this one's microphone. Turn that off there first."
                ),
            ),
            (
                msg!("The call runs on a Windows PC"),
                msg!("Windows offers no virtual microphone. Plug the microphone into that PC."),
            ),
        ],
    },
    Topic {
        icon: Icon::Camera,
        title: msg!("Use your webcam in a call on the other computer"),
        about: msg!("Be seen through the PC's webcam while Slack or Zoom runs on the Mac."),
        steps: &[
            Step {
                at: msg!("Computer with the webcam"),
                text: msg!("Under Sound and camera, turn on “Allow this PC's camera”."),
                picture: |ui| {
                    let on = here(ui, switch(ui));
                    let row = row(
                        ui,
                        Icon::Camera,
                        false,
                        tr!(
                            "Allow this {kind}'s camera",
                            kind = model::device_kind("windows")
                        ),
                        tr!("Allowed"),
                        on,
                    );
                    sound(ui, this("windows"), MAC, row)
                },
                page: Some(Page::Sound),
            },
            Step {
                at: msg!("Computer with the call"),
                text: msg!(
                    "Install OBS Studio, a free program. Open it once, click Start Virtual \
                       Camera and then Stop Virtual Camera, and close it. Only once."
                ),
                picture: |ui| {
                    let start = button(ui, Kind::Normal, None, tr!("Start Virtual Camera"));
                    let stop = button(ui, Kind::Normal, None, tr!("Stop Virtual Camera"));
                    clicks(ui, [start, stop])
                },
                page: None,
            },
            Step {
                at: msg!("Computer with the call"),
                text: msg!("Under Sound and camera, turn on “Camera”. The webcam goes on now."),
                picture: |ui| {
                    let on = here(ui, switch(ui));
                    let row = row(ui, Icon::Camera, true, tr!("Camera"), tr!("On"), on);
                    sound(ui, PC, this("macos"), row)
                },
                page: Some(Page::Sound),
            },
            Step {
                at: msg!("Computer with the call"),
                text: msg!("In the call app, pick “OBS Virtual Camera” as the camera."),
                picture: |ui| {
                    let entries = [("FaceTime HD Camera", false), ("OBS Virtual Camera", true)];
                    menu(ui, tr!("Camera"), entries)
                },
                page: None,
            },
        ],
        stuck: &[
            (
                msg!("The webcam stays on after the call"),
                msg!(
                    "It is on until you turn “Camera” off, whether a call uses it or not. The switch \
                 also goes back to off when the program restarts."
                ),
            ),
            (
                msg!("The call app shows an error"),
                msg!(
                    "Turn “Camera” on first, then pick the camera in the call app. If it is not in \
                 the list, quit the call app completely and open it again."
                ),
            ),
            (
                msg!("A Mac does not get the virtual camera"),
                msg!(
                    "macOS asks you to allow the camera extension of OBS Studio in System Settings. \
                 Click Start Virtual Camera again after that."
                ),
            ),
            (
                msg!("It says that another program there is using its camera"),
                msg!(
                    "Close that program on the computer with the webcam. It is tried again by itself."
                ),
            ),
        ],
    },
    Topic {
        icon: Icon::Display,
        title: msg!("Use a monitor for the other computer"),
        about: msg!("Show a screen of the other computer, or give it an extra monitor."),
        steps: &[
            Step {
                at: msg!("Computer you want to see"),
                text: msg!(
                    "Under Devices, turn on “View screens”. For an extra monitor, open all \
                       permissions and turn on “Add virtual displays”."
                ),
                picture: |ui| {
                    let on = |icon, title: &'static str| {
                        let on = here(ui, switch(ui));
                        row(ui, icon, false, title, "", on)
                    };
                    let extra = all_permissions(ui, on(Icon::Plus, tr!("Add virtual displays")));
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(14.))
                        .child(sheet(ui).child(on(Icon::Display, tr!("View screens"))))
                        .child(extra)
                },
                page: Some(Page::Devices),
            },
            Step {
                at: msg!("Computer with the monitor"),
                text: msg!(
                    "Under Displays, click “Show display”. Choose the monitor and what it \
                       shows, then click “Show”."
                ),
                picture: |ui| {
                    let show = button(ui, Kind::Primary, Some(Icon::Plus), tr!("Show display"));
                    let what = ui
                        .well()
                        .child(ui.option(true).child(tr!("A new virtual display")))
                        .child(ui.option(false).child(tr!("Its screen {n}", n = 1)));
                    clicks(ui, [show]).child(what)
                },
                page: Some(Page::Displays),
            },
        ],
        stuck: &[
            (
                msg!("“Add virtual displays” cannot be changed"),
                msg!("Windows cannot make extra displays. Show one of its screens instead."),
            ),
            (
                msg!("Nothing shows from a Mac"),
                msg!(
                    "It needs the Screen & System Audio Recording permission. See “A Mac does not \
                 react”."
                ),
            ),
        ],
    },
    Topic {
        icon: Icon::Layers,
        title: msg!("Switch between setups"),
        about: msg!("Save where everything is as a context, such as Work or Gaming."),
        steps: &[
            Step {
                at: msg!("Every computer"),
                text: msg!(
                    "Under Devices, open all permissions and turn on “May switch contexts \
                       here”."
                ),
                picture: |ui| {
                    let on = here(ui, switch(ui));
                    let title = tr!("May switch contexts here");
                    all_permissions(ui, row(ui, Icon::Layers, false, title, "", on))
                },
                page: Some(Page::Devices),
            },
            Step {
                at: msg!("Any computer"),
                text: msg!(
                    "Set up screens and sound as you like them. Under Contexts, click “Save \
                       current setup”."
                ),
                picture: |ui| {
                    let label = tr!("Save current setup");
                    clicks(ui, [button(ui, Kind::Normal, Some(Icon::Plus), label)])
                },
                page: Some(Page::Contexts),
            },
            Step {
                at: msg!("Any computer"),
                text: msg!("Click “Switch” to go back to that setup."),
                picture: |ui| {
                    let switch = here(ui, button(ui, Kind::Primary, None, tr!("Switch")));
                    let with = tr!("With {names}", names = MAC);
                    sheet(ui).child(row(ui, Icon::Layers, false, tr!("Work"), with, switch))
                },
                page: Some(Page::Contexts),
            },
        ],
        stuck: &[],
    },
    Topic {
        icon: Icon::Keyboard,
        title: msg!("The keyboard and mouse are stuck"),
        about: msg!("Take them back at any time, also when the network is down."),
        steps: &[Step {
            at: msg!("Keyboard in front of you"),
            text: msg!("Press these keys together."),
            picture: |ui| {
                let line = |name: &'static str, os| {
                    let keys = ui.keys(eid(format!("guide-keys-{os}")), model::hotkey(os));
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(5.))
                        .child(small(ui, name))
                        .child(keys)
                };
                sheet(ui)
                    .py(ui.pad(14.))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(line(tr!("Windows and Linux"), "windows"))
                    .child(line("Mac", "macos"))
            },
            page: None,
        }],
        stuck: &[(
            msg!("On a laptop, F12 does something else"),
            msg!("Hold the Fn key as well."),
        )],
    },
    Topic {
        icon: Icon::Warning,
        title: msg!("A computer is missing or offline"),
        about: msg!(
            "Both need the app open, the same network and a firewall that lets it through."
        ),
        steps: &[
            Step {
                at: msg!("Both computers"),
                text: msg!(
                    "Open Workstation Fabric on the same network. Guest Wi-Fi often keeps \
                       computers apart."
                ),
                picture: |ui| {
                    let line = |icon, name: &'static str, online: bool| {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(9.))
                            .py(ui.pad(9.))
                            .child(ui.icon(icon, 18., ui.t.muted))
                            .child(div().flex_1().font_weight(MEDIUM).child(name))
                            .child(ui.dot(online))
                            .child(small(ui, connected_word(online)))
                    };
                    sheet(ui).child(line(Icon::Tower, PC, true)).child(line(
                        Icon::Laptop,
                        MAC,
                        false,
                    ))
                },
                page: Some(Page::Devices),
            },
            Step {
                at: msg!("Both computers"),
                text: msg!("In Settings, turn on “Find devices on this network”."),
                picture: |ui| {
                    let on = here(ui, switch(ui));
                    let words = said(ui, tr!("Find devices on this network"), "");
                    sheet(ui).child(ui.item(true).child(words).child(on))
                },
                page: Some(Page::Settings),
            },
            Step {
                at: msg!("Both computers"),
                text: msg!("Allow Workstation Fabric in the firewall, on private networks."),
                picture: |ui| {
                    let allow = here(ui, button(ui, Kind::Normal, None, tr!("Allow")));
                    let (title, ports) = (tr!("Firewall"), tr!("UDP ports 47800 and 5353"));
                    sheet(ui).child(row(ui, Icon::Shield, false, title, ports, allow))
                },
                page: None,
            },
        ],
        stuck: &[(
            msg!("It is still missing"),
            msg!("Diagnostics lists what does not run and why."),
        )],
    },
    Topic {
        icon: Icon::Copy,
        title: msg!("Ctrl+C does nothing on a Mac"),
        about: msg!("A Mac copies with Command. Let Ctrl send it."),
        steps: &[Step {
            at: msg!("Computer with the keyboard"),
            text: msg!(
                "Under Key maps, turn on “Ctrl is Command”. It works from the next time you \
                   move over to the Mac."
            ),
            picture: |ui| {
                let on = here(ui, switch(ui));
                let (title, sends) = (tr!("Ctrl is Command"), tr!("Left Ctrl sends Command"));
                sheet(ui).child(row(ui, Icon::Keyboard, true, title, sends, on))
            },
            page: Some(Page::KeyMaps),
        }],
        stuck: &[(
            msg!("F1 to F12 do not change brightness or volume"),
            msg!("On the same page, choose “Mac functions”."),
        )],
    },
    Topic {
        icon: Icon::Shield,
        title: msg!("A Mac does not react"),
        about: msg!("macOS blocks the keyboard, the mouse and the screen until you allow them."),
        steps: &[
            Step {
                at: msg!("Mac"),
                text: msg!(
                    "Open System Settings, then Privacy & Security. Turn on Workstation Fabric \
                       in these lists."
                ),
                picture: |ui| {
                    let lists = [
                        (
                            tr!("Accessibility"),
                            tr!("To be controlled. Renamed in macOS 27, see below"),
                        ),
                        (tr!("Input Monitoring"), tr!("To control others")),
                        (
                            tr!("Screen & System Audio Recording"),
                            tr!("To show its screens"),
                        ),
                    ];
                    let rows = lists.into_iter().enumerate().map(|(i, (title, detail))| {
                        ui.item(i == 0)
                            .py(ui.pad(8.))
                            .child(said(ui, title, detail))
                            .child(switch(ui))
                    });
                    sheet(ui).children(rows)
                },
                page: None,
            },
            Step {
                at: msg!("Mac"),
                text: msg!(
                    "Quit Workstation Fabric from its icon in the menu bar, then open it again."
                ),
                picture: |ui| menu(ui, tr!("Menu bar"), [(tr!("Quit"), true)]),
                page: None,
            },
            Step {
                at: msg!("Mac"),
                text: msg!(
                    "Under Diagnostics, check that “Input Monitoring” and “Post Event” are ready."
                ),
                picture: |ui| {
                    let ready = |title: &'static str| {
                        let ready = div().text_color(ui.t.ok).child(Status::Ok.word());
                        row(ui, Icon::Check, true, title, tr!("Granted"), ready)
                    };
                    sheet(ui).child(ready(tr!("Input Monitoring"))).child(
                        ready(tr!("Post Event"))
                            .border_t_1()
                            .border_color(ui.t.line),
                    )
                },
                page: Some(Page::Diagnostics),
            },
        ],
        stuck: &[
            (
                msg!("macOS 27 has no Accessibility switch for it"),
                msg!(
                    "Up to 27.2, use the list Device Control and Data Access. From 27.3 on, use \
                 System & App Protection Override."
                ),
            ),
            (
                msg!("macOS 27 does not list it under Screen & System Audio Recording"),
                msg!("Look under Remote Desktop."),
            ),
        ],
    },
];

// The two computers in the pictures.
const PC: &str = "Desktop PC";
const MAC: &str = "MacBook";

/// The device a picture is on: "This PC", "This Mac".
fn this(os: &str) -> String {
    tr!("This {kind}", kind = model::device_kind(os))
}

/// The link to the page a step is done on.
fn open_page(page: Page) -> &'static str {
    match page {
        Page::Devices => tr!("Open Devices"),
        Page::Clipboard => tr!("Open Clipboard"),
        Page::Arrangement => tr!("Open Arrangement"),
        Page::Displays => tr!("Open Displays"),
        Page::Sound => tr!("Open Sound and camera"),
        Page::KeyMaps => tr!("Open Key maps"),
        Page::Contexts => tr!("Open Contexts"),
        Page::Guide => tr!("Open Guide"),
        Page::Diagnostics => tr!("Open Diagnostics"),
        Page::Settings => tr!("Open Settings"),
        Page::Appearance => tr!("Open Appearance"),
    }
}

impl MainWindow {
    pub(super) fn guide(&self, ui: &Ui, cx: &Context<Self>) -> AnyElement {
        if let Some(topic) = self.topic.and_then(|n| TOPICS.get(n)) {
            return self.guide_topic(ui, topic, cx);
        }
        let list = |from: usize, to: usize| {
            ui.group().children((from..to).map(|n| {
                let topic = &TOPICS[n];
                let about = (i18n::text(topic.about).to_string(), Tone::Muted);
                let key = format!("topic-{n}");
                self.lead(
                    ui,
                    key.clone(),
                    topic.icon,
                    i18n::text(topic.title).into(),
                    about,
                    n == from,
                )
                .debug_selector(move || key.clone())
                .on_click(cx.listener(move |this, _, _, cx| this.open_topic(n, cx)))
            }))
        };
        let problems = list(PROBLEMS_FROM, TOPICS.len());
        let parts = vec![
            (PROBLEMS_FROM, list(0, PROBLEMS_FROM)),
            (
                TOPICS.len() - PROBLEMS_FROM,
                ui.part("problems-label", tr!("Something does not work"), problems),
            ),
        ];
        let detail = tr!("Short steps with pictures. Pick what you want to do.");
        div()
            .child(ui.header(Page::Guide.title(), Some(detail.into()), None))
            .child(ui.flow(COLUMN, parts))
            .into_any_element()
    }

    /// Opens a topic at its top. It stays open while one follows it on the
    /// other pages; the sidebar's entry leads back to all of them.
    pub fn open_topic(&mut self, topic: usize, cx: &mut Context<Self>) {
        self.go(Page::Guide, cx);
        self.topic = Some(topic);
    }

    fn guide_topic(&self, ui: &Ui, topic: &Topic, cx: &Context<Self>) -> AnyElement {
        let back = ui
            .action("guide-back", Icon::Back, tr!("All topics"), Kind::Quiet)
            .debug_selector(|| "guide-back".into())
            .ml(px(-8.))
            .on_click(cx.listener(|this, _, _, cx| this.go(Page::Guide, cx)));
        // In a wide window two or more steps stand side by side, each over its picture.
        let columns = ui.columns(COLUMN).min(topic.steps.len());
        let beside = columns == 1 && ui.text_room() >= 600.;
        let steps = topic.steps.iter().enumerate().map(|(i, step)| {
            let number = div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(28.))
                .rounded_full()
                .bg(ui.t.accent)
                .text_color(ui.t.accent_fg)
                .font_weight(FontWeight::SEMIBOLD)
                .child((i + 1).to_string());
            let open = step.page.map(|page| {
                ui.alone(
                    ui.more(eid(format!("step-{i}-open")), open_page(page))
                        .debug_selector(move || format!("step-{i}-open"))
                        .ml(px(-8.))
                        .mt(px(4.))
                        .on_click(cx.listener(move |this, _, _, cx| this.go(page, cx))),
                )
            });
            let words = div()
                .flex()
                .flex_1()
                .min_w(px(0.))
                .gap(px(14.))
                .child(number)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(
                            ui.text(eid(format!("step-{i}-at")), i18n::text(step.at))
                                .text_size(ui.size(Type::Small))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ui.t.link),
                        )
                        .child(
                            labels_bold(eid(format!("step-{i}-text")), i18n::text(step.text))
                                .mt(px(2.)),
                        )
                        .children(open),
                );
            let picture = framed(ui, i, (step.picture)(ui));
            div()
                .flex()
                .gap(px(if beside { 28. } else { 14. }))
                .py(ui.pad(20.))
                .when(i >= columns, |d| d.border_t_1().border_color(ui.t.line))
                .map(|d| match beside {
                    true => d
                        .items_start()
                        .child(words)
                        .child(div().flex_none().w(relative(0.5)).child(picture)),
                    false => d.flex_col().child(words).child(picture),
                })
        });
        let stuck = topic.stuck.iter().enumerate().map(|(i, (problem, fix))| {
            ui.item(i == 0).child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        ui.text(eid(format!("stuck-{i}")), i18n::text(problem))
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(
                        labels_bold(eid(format!("stuck-{i}-fix")), i18n::text(fix))
                            .mt(px(1.))
                            .text_color(ui.t.muted),
                    ),
            )
        });
        div()
            .child(ui.alone(back).mb(px(6.)))
            .child(ui.header(
                i18n::text(topic.title),
                Some(i18n::text(topic.about).into()),
                None,
            ))
            .child(
                div()
                    .grid()
                    .grid_cols(columns as u16)
                    .gap_x(px(28.))
                    .children(steps),
            )
            .when(!topic.stuck.is_empty(), |d| {
                d.child(ui.section("stuck-label", tr!("If it does not work")))
                    .child(ui.group().children(stuck))
            })
            .into_any_element()
    }
}

/// The names in curly quotes and where they stand in the text, quotes left out.
fn labels(text: &str) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
    text.match_indices('“').filter_map(|(at, open)| {
        let from = at + open.len();
        Some(from..from + text[from..].find('”')?)
    })
}

/// A text with the names of controls in bold.
fn labels_bold(id: gpui::ElementId, text: &'static str) -> Stateful<Div> {
    let bold = HighlightStyle {
        font_weight: Some(FontWeight::SEMIBOLD),
        ..HighlightStyle::default()
    };
    let bold = labels(text).map(|range| (range, bold)).collect::<Vec<_>>();
    div()
        .id(id)
        .role(Role::Label)
        .aria_label(text)
        .child(StyledText::new(text).with_highlights(bold))
}

// The pictures. Nothing in them has a role: the text beside them says the same.

/// The ground of a picture. The controls on it take no pointer.
fn framed(ui: &Ui, i: usize, content: Div) -> Stateful<Div> {
    div()
        .id(eid(format!("step-{i}-picture")))
        .relative()
        .overflow_hidden()
        .p(px(18.))
        .rounded(ui.panel_radius())
        .border_1()
        .border_color(ui.t.grid)
        .bg(ui.t.accent_soft)
        .child(ui.dots(false))
        .child(content.relative())
        .child(div().absolute().inset_0().block_mouse_except_scroll())
}

/// Rows on a card, as on the pages.
fn sheet(ui: &Ui) -> Div {
    ui.card().px(px(14.))
}

fn small(ui: &Ui, text: impl Into<SharedString>) -> Div {
    div()
        .text_size(ui.size(Type::Small))
        .text_color(ui.t.muted)
        .child(text.into())
}

fn said(ui: &Ui, title: impl Into<SharedString>, detail: impl Into<SharedString>) -> Div {
    let detail = detail.into();
    div()
        .flex_1()
        .min_w(px(0.))
        .child(div().font_weight(FontWeight::SEMIBOLD).child(title.into()))
        .when(!detail.is_empty(), |d| d.child(small(ui, detail)))
}

fn row(
    ui: &Ui,
    icon: Icon,
    live: bool,
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    end: Div,
) -> Div {
    ui.item(true)
        .child(ui.tile(icon, live))
        .child(said(ui, title, detail))
        .child(end)
}

/// A switch that is on.
fn switch(ui: &Ui) -> Div {
    ui.track(true, |knob| knob.left(px(19.)))
}

fn button(ui: &Ui, kind: Kind, icon: Option<Icon>, label: impl Into<SharedString>) -> Div {
    let ink = match kind {
        Kind::Primary => ui.t.accent_fg,
        _ => ui.t.fg,
    };
    ui.face(kind)
        .children(icon.map(|icon| ui.icon(icon, 17., ink)))
        .child(label.into())
}

/// What to click: a ring around it and a pointer on it.
fn here(ui: &Ui, control: Div) -> Div {
    div()
        .relative()
        .flex_none()
        .p(px(4.))
        .rounded(ui.group_radius())
        .border_2()
        .border_color(ui.t.focus)
        .child(control)
        .child(
            art::pointer()
                .absolute()
                .right(px(-9.))
                .bottom(px(-13.))
                .w(px(18.))
                .h(px(22.)),
        )
}

/// Buttons to click one after the other.
fn clicks<const N: usize>(ui: &Ui, buttons: [Div; N]) -> Div {
    let buttons = buttons.into_iter().enumerate().map(|(i, button)| {
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .when(i > 0, |d| d.child(ui.icon(Icon::Right, 18., ui.t.link)))
            .child(here(ui, button))
    });
    div()
        .flex()
        .flex_wrap()
        .justify_center()
        .gap(px(14.))
        .children(buttons)
}

/// A switch under "Access to this PC".
fn access(ui: &Ui, os: &str, name: &str, icon: Icon, title: &'static str) -> Div {
    let kind = model::device_kind(os);
    sheet(ui)
        .pt(px(12.))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(tr!("Access to this {kind}", kind)),
        )
        .child(small(ui, tr!("What {name} can do here", name)))
        .child(row(ui, icon, false, title, "", here(ui, switch(ui))))
}

/// The link under those switches, and one of the switches it leads to.
fn all_permissions(ui: &Ui, row: Div) -> Div {
    let link = ui
        .face(Kind::Link)
        .child(devices::all_permissions(8))
        .child(ui.icon(Icon::Right, 15., ui.t.link));
    div()
        .flex()
        .flex_col()
        .gap(px(14.))
        .child(div().flex().child(here(ui, link)))
        .child(sheet(ui).child(row))
}

/// A row of the "Sound and camera" page under its direction.
fn sound(ui: &Ui, from: impl Into<SharedString>, to: impl Into<SharedString>, row: Div) -> Div {
    sheet(ui)
        .pt(px(12.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(9.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(from.into())
                .child(ui.icon(Icon::Arrow, 16., ui.t.link))
                .child(to.into()),
        )
        .child(row)
}

/// A menu of another program; the entry to pick is marked.
fn menu<const N: usize>(ui: &Ui, title: &str, entries: [(&'static str, bool); N]) -> Div {
    let entries = entries.into_iter().map(|(label, pick)| {
        let entry = div().px(px(8.)).py(px(4.)).child(label);
        div().flex().child(match pick {
            true => here(ui, entry),
            false => entry.ml(px(6.)),
        })
    });
    sheet(ui)
        .pt(px(12.))
        .pb(px(16.))
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(ui.cap(title).ml(px(14.)))
        .children(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Language, scan};
    use crate::model::tests::{online_mac, snapshot};
    use wsf_core::audio::Destination;

    /// The names of the app's controls: in English, and as the language that
    /// shows has them.
    fn controls() -> Vec<(String, String)> {
        let language = i18n::language();
        // What stands in the source as it is, but not in the guide's own pictures.
        let elsewhere = |at: &String| !at.starts_with("ui/guide.rs");
        let written = scan::texts().into_iter();
        let written = written.filter(|(_, found)| found.at.iter().any(elsewhere));
        let mut names: Vec<(String, String)> = written
            .map(|(key, _)| {
                let english = i18n::english(&key).to_string();
                let shown = i18n::shown(&key);
                (english.clone(), shown.unwrap_or(english))
            })
            .collect();
        // What the app puts together.
        let made = || {
            let s = snapshot(vec![online_mac()]);
            let heard = ["windows", "macos"].map(|os| model::heard_rows(&s, &s.peers[0], os));
            let mut made: Vec<String> = heard.into_iter().flatten().map(|r| r.title).collect();
            made.push(model::destination_title(Destination::Speakers).into());
            made.push(dialogs::accept_label());
            made.extend(TOPICS.iter().map(|t| i18n::text(t.title).to_string()));
            made
        };
        let shown = made();
        i18n::set(Some(Language::English));
        names.extend(made().into_iter().zip(shown));
        i18n::set(Some(language));
        // Names of other programs' things, the same in every language.
        for source in [
            include_str!("../../../wsf-microphone/src/names.rs"),
            include_str!("../../../wsf-platform/src/camera.rs"),
        ] {
            names.extend(source.split('"').map(|name| (name.into(), name.into())));
        }
        names
    }

    fn quoted(text: &str) -> Vec<&str> {
        labels(text).map(|range| &text[range]).collect()
    }

    /// A control that gets another name must not leave the guide pointing at
    /// the old one, in any language. What has no translation yet is left to the
    /// test that lists it.
    #[test]
    fn the_guide_names_controls_as_the_app_does() {
        let mut count = 0;
        for language in Language::ALL {
            i18n::set(Some(language));
            let controls = controls();
            for topic in &TOPICS {
                let steps = topic.steps.iter().map(|s| s.text);
                let stuck = topic.stuck.iter().flat_map(|(what, fix)| [*what, *fix]);
                for text in steps.chain(stuck) {
                    let shown = i18n::text(text);
                    let translated = language == Language::English || shown != text;
                    for label in quoted(text).into_iter().filter(|_| translated) {
                        let names = controls.iter().filter(|(english, _)| english == label);
                        let names: Vec<&str> = names.map(|(_, name)| name.as_str()).collect();
                        assert!(!names.is_empty(), "no control is called {label:?}");
                        let named = quoted(shown).iter().any(|name| names.contains(name));
                        let missing = names.iter().all(|name| *name == label);
                        assert!(named || missing, "{language:?}: {shown:?} for {names:?}");
                        count += 1;
                    }
                }
            }
        }
        i18n::set(None);
        assert!(count > TOPICS.len(), "{count} names found");
    }
}
