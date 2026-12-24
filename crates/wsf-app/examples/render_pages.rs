//! Draws every page of the main window, light and dark, and the pairing
//! dialog offscreen into PNG files for review. Opens no window and reads no
//! screen. Linux only: it needs a headless wgpu device (Mesa's lavapipe
//! works without a GPU).
//!
//! Usage: cargo run -p wsf-app --features render --example render_pages -- <dir>
//!            [--size <width>x<height>] [--only <text>]
//!
//! `--size` is the window of every render that shows a page as it opens (1100x720
//! if not given), `--only` keeps the files whose name contains
//! one of the texts between commas.
//! `WSF_RENDER_FONT` names the interface font and `WSF_RENDER_FONT_DIR` a folder
//! with its files; without them it is DejaVu Sans. `WSF_RENDER_LANG` is the
//! language, such as `de`, or `marked`: translated texts longer and in brackets.

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("render_pages runs on Linux only");
    std::process::exit(2);
}

#[cfg(target_os = "linux")]
fn main() {
    linux::main();
}

#[cfg(target_os = "linux")]
mod linux {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use gpui::{AppContext, HeadlessAppContext, px, size};
    use wsf_app::appearance::{Corners, Density, Mode, Role, parse_hex};
    use wsf_app::bridge::{Bridge, FromService, ServiceState};
    use wsf_app::i18n;
    use wsf_app::model::{self, Now, Updates};
    use wsf_app::ui::{MainWindow, Page, Store};
    use wsf_core::audio::{AudioSource, Destination, VirtualMicrophone};
    use wsf_core::clip::{
        ClipInfo, ClipKind, ClipPeer, ClipProblem, ClipState, Pixels, encode_png,
    };
    use wsf_core::context::{
        Action, ContextAction, ContextItem, ContextReport, DeviceOutcome, DeviceReport, ItemKind,
        ItemReport,
    };
    use wsf_core::control::{
        AudioInfo, AudioOutputInfo, ContextInfo, DeviceInfo, DisplayInfo, EventLine, KeyMapInfo,
        LineKind, OwnershipInfo, PairingInfo, PairingPrompt, PeerInfo, PeerScreens, Picture,
        Running, ServiceSettings, SessionView, Snapshot,
    };
    use wsf_core::desktop::{Area, DesktopAbilities, Monitor};
    use wsf_core::files::{Direction, Problem, TransferInfo, TransferState, queued_line};
    use wsf_core::kvm::Side;
    use wsf_core::protocol::ScreenInfo;
    use wsf_core::video::{DisplayMode, DisplayTarget, VirtualCameraState};
    use wsf_core::{AudioRole, DeviceId, DiscoveredPeer, DisplayRole, PairedPeer};
    use wsf_update::{Asset, Feed, Kind, Latest, Report};

    fn screen(x: i32) -> ScreenInfo {
        ScreenInfo {
            x,
            y: 0,
            width: 2560,
            height: 1440,
            scale_milli: 1000,
            primary: x == 0,
        }
    }

    /// Two paired devices (one online, controlled and shown on monitor 2,
    /// one offline), one more on the network; with `prompt` a pairing. The
    /// Mac's sound plays here, its microphone waits on the echo guard because
    /// it hears this PC's microphone, and the virtual microphone is ready.
    fn fixture(prompt: bool) -> Snapshot {
        let this = DeviceId([1; 32]);
        let mac = DeviceId([0xaa; 32]);
        let linux = DeviceId([0xbb; 32]);
        let mac_addr = "192.168.18.111:47800".parse().unwrap();
        let mut macbook = PairedPeer::new(mac, "MacBook Pro", vec![mac_addr]);
        macbook.paired_at = 1_797_379_200;
        macbook.allow_control = true;
        macbook.allow_clipboard = true;
        macbook.allow_view = true;
        macbook.allow_microphone = true;
        macbook.allow_camera = true;
        macbook.allow_contexts = true;
        let mut workstation = PairedPeer::new(
            linux,
            "Linux workstation",
            vec!["192.168.18.20:47800".parse().unwrap()],
        );
        workstation.paired_at = 1_797_379_200;
        Snapshot {
            device: DeviceInfo {
                id: this,
                short: this.short(),
                name: "Desktop PC".into(),
                platform: "windows/x86_64".into(),
                listen: "0.0.0.0:47800".parse().unwrap(),
                app_version: "0.1.0".into(),
                protocol: "wsf/1 minor 0".into(),
            },
            settings: ServiceSettings::default(),
            saved: ServiceSettings {
                kvm: true,
                ..ServiceSettings::default()
            },
            running: Running {
                capture: false,
                inject: true,
                display_host: false,
                display_viewer: true,
                clipboard: true,
                discovery: true,
                audio: true,
                camera: true,
            },
            permissions: Vec::new(),
            peers: vec![
                PeerInfo {
                    peer: macbook,
                    clipboard_shared: true,
                    placement: Some(Side::Left),
                    session: Some(SessionView {
                        addr: mac_addr,
                        rtt_ms: 2.7,
                        since: 1_797_400_000,
                        dialed_by_self: false,
                        platform: "macos/aarch64".into(),
                        os: "macos".into(),
                        protocol_minor: 6,
                    }),
                },
                PeerInfo {
                    peer: workstation,
                    clipboard_shared: false,
                    placement: None,
                    session: None,
                },
            ],
            discovered: vec![DiscoveredPeer {
                id: DeviceId([0xcc; 32]),
                name: "Living-room PC".into(),
                addrs: vec!["192.168.18.30:47800".parse().unwrap()],
                pairing_open: false,
                paired: false,
            }],
            ownership: OwnershipInfo::Controlling { peer: mac },
            also_controlling: Vec::new(),
            displays: vec![
                DisplayInfo {
                    role: DisplayRole::Viewer,
                    peer: mac,
                    target: DisplayTarget::Virtual(DisplayMode {
                        width: 2560,
                        height: 1440,
                        refresh_mhz: 60_000,
                        scale_milli: 1000,
                    }),
                    screen: Some(screen(2560)),
                    state: "running".into(),
                    config: Some("2560x1440 at 60 Hz, Hevc Yuv420".into()),
                    stats: STATS.lines().map(String::from).collect(),
                },
                DisplayInfo {
                    role: DisplayRole::Source,
                    peer: mac,
                    target: DisplayTarget::Screen(screen(0)),
                    screen: Some(screen(0)),
                    state: "running".into(),
                    config: Some("2560x1440 at 60 Hz, H264 Yuv420".into()),
                    stats: Vec::new(),
                },
                camera(DisplayRole::Viewer, mac, "running"),
                camera(DisplayRole::Source, mac, "running"),
            ],
            local_screens: vec![screen(0), screen(2560)],
            native_modes: Vec::new(),
            peer_screens: vec![PeerScreens {
                peer: mac,
                screens: vec![ScreenInfo {
                    x: 0,
                    y: 0,
                    width: 1512,
                    height: 982,
                    scale_milli: 1000,
                    primary: true,
                }],
            }],
            keymaps: vec![KeyMapInfo {
                peer: mac,
                entries: [
                    ("Left Ctrl", "Left Command"),
                    ("Left Windows", "Left Option"),
                    ("Left Alt", "Left Control"),
                    ("CapsLock", "Escape"),
                ]
                .map(|(from, to)| (from.to_string(), to.to_string()))
                .to_vec(),
                fkeys: "mac".into(),
                presets: vec!["ctrl-is-command".into(), "mac-functions".into()],
            }],
            audio: vec![
                AudioInfo {
                    role: AudioRole::Listener,
                    peer: mac,
                    source: AudioSource::System,
                    state: "running".into(),
                    config: Some("Opus stereo 128 kbit/s".into()),
                    volume: 70,
                    muted: false,
                    to: Destination::Speakers,
                    stats: vec![AUDIO_STATS.into()],
                },
                AudioInfo {
                    role: AudioRole::Listener,
                    peer: mac,
                    source: AudioSource::Microphone,
                    state:
                        "waiting (would make a loop: MacBook Pro hears this device's microphone)"
                            .into(),
                    config: None,
                    volume: 100,
                    muted: false,
                    to: Destination::VirtualMicrophone,
                    stats: Vec::new(),
                },
                AudioInfo {
                    role: AudioRole::Source,
                    peer: mac,
                    source: AudioSource::Microphone,
                    state: "running".into(),
                    config: Some("Opus mono 64 kbit/s".into()),
                    volume: 100,
                    muted: false,
                    to: Destination::Speakers,
                    stats: vec![
                        "sent 41210 of 41210 frames; the listener concealed 3, buffer 31.2 ms"
                            .into(),
                    ],
                },
            ],
            audio_capture: vec![AudioSource::System, AudioSource::Microphone],
            virtual_microphone: VirtualMicrophone::Ready,
            virtual_camera: VirtualCameraState::Ready,
            audio_outputs: vec![AudioOutputInfo {
                to: Destination::Speakers,
                gaps: 2,
            }],
            pairing: PairingInfo {
                window_open: prompt,
                window_secs_left: if prompt { 102 } else { 0 },
                prompt: prompt.then(|| PairingPrompt {
                    id: 1,
                    code: "418 207".into(),
                    peer: DeviceId([0xcc; 32]),
                    name: "Living-room PC".into(),
                    platform: "windows/x86_64".into(),
                    initiated: false,
                }),
            },
            lines: lines(mac),
            contexts: contexts(mac, linux),
            context_report: Some(context_report(this, mac, linux)),
            context_busy: false,
            // As on GNOME: no window placement. Monitors found once.
            desktop: DesktopAbilities {
                launch: None,
                place: Some(
                    "this desktop gives no app a way to place another app's windows (wsf can \
                     on sway, Hyprland and KDE Plasma 6; GNOME has none)"
                        .into(),
                ),
                monitors: None,
                quiet: None,
            },
            monitors: vec![
                Monitor {
                    key: "DEL-a0b1-5CD2V83".into(),
                    name: "DELL U2723QE".into(),
                    inputs: vec![0x0F, 0x10, 0x11],
                    current: Some(0x0F),
                },
                Monitor {
                    key: "GSM-5b7f-0".into(),
                    name: "LG HDR 4K".into(),
                    inputs: vec![0x0F, 0x11, 0x12],
                    current: Some(0x11),
                },
                // Its capabilities list no inputs.
                Monitor {
                    key: "AOC-2402-0".into(),
                    name: "AOC 24G2".into(),
                    inputs: Vec::new(),
                    current: Some(0x0F),
                },
            ],
            monitors_at: Some(1_797_400_100),
            key_storage: "Windows data protection (DPAPI)".into(),
            transfers: transfers(mac),
            files_folder: Some("/home/user/Downloads".into()),
            files_limit_gb: 4,
            files: true,
            clips: clips(mac, linux),
        }
    }

    /// A copy of every kind: files on their way, a text with formatting, an
    /// image that came from the Mac, files, a plain text that arrived too late,
    /// and files that could not go.
    fn clips(mac: DeviceId, linux: DeviceId) -> Vec<ClipInfo> {
        let base = |id, kind, from, states: &[(DeviceId, ClipState)]| ClipInfo {
            id,
            at_ms: Now::read().ms - 60_000 * u64::from(10 - id),
            from,
            kind,
            preview: String::new(),
            names: Vec::new(),
            count: 0,
            size: 1_240,
            width: 0,
            height: 0,
            peers: (states.iter())
                .map(|(peer, state)| ClipPeer {
                    peer: *peer,
                    state: *state,
                    done: 61_000_000,
                })
                .collect(),
            problem: None,
            can_copy: true,
            thumbnail: false,
        };
        let names = |names: &[&str]| names.iter().map(|n| n.to_string()).collect();
        let refused = ClipState::Failed(ClipProblem::FilesNotAllowed);
        vec![
            ClipInfo {
                at_ms: Now::read().ms - 4_000,
                names: names(&["Floor plan.pdf", "Kitchen.jpg", "Garden.jpg"]),
                count: 3,
                size: 148_000_000,
                ..base(9, ClipKind::Files, None, &[(mac, ClipState::Sending)])
            },
            ClipInfo {
                preview: "Dear all, the meeting moves to Thursday at ten. Please bring the \
                          numbers of the last quarter, and tell me by tomorrow if you cannot \
                          come so that we find another day. The room stays the same and"
                    .into(),
                ..base(
                    8,
                    ClipKind::FormattedText,
                    None,
                    &[(mac, ClipState::Pasted), (linux, ClipState::Pasted)],
                )
            },
            ClipInfo {
                width: 1920,
                height: 1080,
                size: 2_100_000,
                thumbnail: true,
                ..base(7, ClipKind::Image, Some(mac), &[(mac, ClipState::Pasted)])
            },
            ClipInfo {
                names: names(&["invoice.pdf", "a.txt", "b.txt", "c.txt", "d.txt"]),
                count: 12,
                size: 4_200_000,
                ..base(6, ClipKind::Files, None, &[(mac, refused)])
            },
            ClipInfo {
                preview: "https://example.com/a/rather/long/address".into(),
                ..base(5, ClipKind::Text, Some(mac), &[(mac, ClipState::Kept)])
            },
            ClipInfo {
                names: names(&["movie.mkv"]),
                count: 1,
                size: 2_000_000_000,
                problem: Some(ClipProblem::TooLarge),
                can_copy: false,
                ..base(4, ClipKind::Files, None, &[])
            },
        ]
    }

    /// A picture like a screenshot, small enough for a thumbnail.
    fn thumbnail() -> Picture {
        let mut rgba = Vec::new();
        for y in 0..135u32 {
            for x in 0..240u32 {
                let window = (20..150).contains(&x) && (20..100).contains(&y);
                rgba.extend(match window {
                    true if y < 30 => [91, 140, 255, 255],
                    true => [240, 240, 245, 255],
                    false => [30, (y + 60) as u8, (x / 2 + 80) as u8, 255],
                });
            }
        }
        let pixels = Pixels {
            width: 240,
            height: 135,
            rgba,
        };
        Picture(encode_png(&pixels).expect("a PNG"))
    }

    /// A 10 GB file on its way to the MacBook, one that waits, one that
    /// arrives, and a file for every way one can end.
    fn transfers(mac: DeviceId) -> Vec<TransferInfo> {
        let downloads = std::path::PathBuf::from("/home/user/Downloads");
        let one = |id, direction, name: &str, size, done, state| TransferInfo {
            id,
            peer: mac,
            direction,
            name: name.into(),
            size,
            done,
            state,
            at_ms: Now::read().ms - 26_000,
            file: None,
            detail: None,
        };
        use Direction::{Incoming, Outgoing};
        vec![
            one(
                9,
                Outgoing,
                "Footage of the whole trip.mov",
                10_000_000_000,
                1_200_000_000,
                TransferState::Running,
            ),
            TransferInfo {
                file: Some(downloads.join("holiday.mov")),
                ..one(
                    7,
                    Incoming,
                    "holiday.mov",
                    3_400_000_000,
                    1_200_000_000,
                    TransferState::Running,
                )
            },
            one(
                8,
                Outgoing,
                "slides.key",
                52_000_000,
                0,
                TransferState::Waiting,
            ),
            TransferInfo {
                file: Some(downloads.join("report (1).pdf")),
                ..one(
                    6,
                    Incoming,
                    "report.pdf",
                    812_000,
                    812_000,
                    TransferState::Saved,
                )
            },
            one(5, Outgoing, "notes.txt", 4_100, 4_100, TransferState::Sent),
            one(
                4,
                Outgoing,
                "budget.xlsx",
                92_000,
                0,
                TransferState::Refused(Problem::NotAllowed),
            ),
            one(
                3,
                Incoming,
                "backup.zip",
                6_200_000_000,
                0,
                TransferState::Refused(Problem::TooLarge),
            ),
            one(
                2,
                Incoming,
                "movie.mkv",
                2_000_000_000,
                700_000_000,
                TransferState::Cancelled { by_peer: true },
            ),
            TransferInfo {
                at_ms: 1_797_379_200_000,
                ..one(
                    1,
                    Outgoing,
                    "archive.tar",
                    2_000_000_000,
                    700_000_000,
                    TransferState::Failed(Problem::Disconnected),
                )
            },
        ]
    }

    const WORK: &str = "3f9a0c27d1e84b6a9c5d2e1f0a7b8c6d";
    const GAMING: &str = "a41c6e0b93f25d7880e1c4b2f6d93a05";

    /// "Work", active and changed since: a view the Mac refuses and the
    /// Mac's sound playing. "Gaming" names only the Mac.
    fn contexts(mac: DeviceId, linux: DeviceId) -> Vec<ContextInfo> {
        let item = |kind, text: &str, state: Option<&str>| ContextItem {
            text: text.into(),
            state: state.map(String::from),
            kind,
        };
        let editor = "/usr/share/code/code".to_string();
        vec![
            ContextInfo {
                id: WORK.into(),
                name: "Work".into(),
                devices: vec![mac, linux],
                active: true,
                matches: false,
                items: vec![
                    item(ItemKind::Placement, "MacBook Pro placed on the left", None),
                    item(ItemKind::KeyMap, "key map for MacBook Pro", None),
                    item(
                        ItemKind::Display,
                        "screen 2560x1440 at 2560,0 shows a new 2560x1440 display of MacBook Pro",
                        Some("waiting (refused: not allowed)"),
                    ),
                    item(
                        ItemKind::Sound,
                        "MacBook Pro's sound plays on the speakers, volume 70",
                        Some("running"),
                    ),
                ],
                clipboard_off: vec![linux],
                saved_at: 1_797_400_000,
                actions: vec![
                    Action::Launch {
                        program: editor.clone(),
                        args: Vec::new(),
                    },
                    Action::Place {
                        program: editor,
                        monitor: screen(2560),
                        area: Area::Left,
                    },
                    Action::MonitorInput {
                        monitor: "GSM-5b7f-0".into(),
                        name: "LG HDR 4K".into(),
                        input: 0x12,
                    },
                ],
                quiet: true,
            },
            ContextInfo {
                id: GAMING.into(),
                name: "Gaming".into(),
                devices: vec![mac],
                active: false,
                matches: false,
                items: vec![item(
                    ItemKind::Display,
                    "screen 2560x1440 at 0,0 shows screen 1512x982 at 0,0 of MacBook Pro",
                    None,
                )],
                clipboard_off: Vec::new(),
                saved_at: 1_797_300_000,
                actions: Vec::new(),
                quiet: false,
            },
        ]
    }

    /// The last switch to "Work": the Mac failed one item, the Linux
    /// workstation was offline.
    fn context_report(this: DeviceId, mac: DeviceId, linux: DeviceId) -> ContextReport {
        let done = |item: &str, error: Option<&str>| ItemReport {
            item: item.into(),
            error: error.map(String::from),
        };
        ContextReport {
            id: WORK.parse().expect("a context's ID"),
            name: "Work".into(),
            op: ContextAction::Switch,
            devices: vec![
                DeviceReport {
                    device: this,
                    name: "Desktop PC".into(),
                    outcome: DeviceOutcome::Done {
                        items: vec![done("a", None), done("b", None), done("c", None)],
                    },
                },
                DeviceReport {
                    device: mac,
                    name: "MacBook Pro".into(),
                    outcome: DeviceOutcome::Done {
                        items: vec![
                            done("a", None),
                            done("b", None),
                            done(
                                "Desktop PC's microphone plays on the virtual microphone",
                                Some("the virtual microphone is not installed"),
                            ),
                        ],
                    },
                },
                DeviceReport {
                    device: linux,
                    name: "Linux workstation".into(),
                    outcome: DeviceOutcome::NotConnected,
                },
            ],
        }
    }

    /// The Updates card after a check: a newer release this copy can install, the `.deb`'s
    /// notice, and a release without update information.
    fn update_states() -> [(&'static str, Updates); 3] {
        let newer = Latest::Newer(Feed {
            version: "0.2.0".into(),
            day: Some("2027-01-15".into()),
            notes: "Added\n- Updates from the app and with `wsf update`.\nFixed\n- A stream's first frame is no longer lost.".into(),
            signatures: Default::default(),
        });
        let report = |kind, latest, asset| Report {
            installed: wsf_update::INSTALLED,
            kind: Some(kind),
            latest,
            asset,
            unavailable: None,
        };
        let checked = |kind, report| Updates {
            kind: Some(Ok(kind)),
            report: Some(report),
            ..Updates::default()
        };
        let setup = Asset::Download {
            name: "workstation-fabric_0.2.0_x64-setup.exe".into(),
        };
        let deb = Asset::Notice {
            manager: "apt",
            name: "workstation-fabric_0.2.0_amd64.deb".into(),
            url: "https://github.com/gabaeba/workstation-fabric/releases/download/v0.2.0/workstation-fabric_0.2.0_amd64.deb".into(),
            command: "sudo apt install ./workstation-fabric_0.2.0_amd64.deb".into(),
        };
        [
            (
                "installable",
                checked(Kind::Nsis, report(Kind::Nsis, newer.clone(), Some(setup))),
            ),
            (
                "deb",
                checked(Kind::Deb, report(Kind::Deb, newer, Some(deb))),
            ),
            (
                "no-information",
                checked(
                    Kind::AppImage,
                    report(Kind::AppImage, Latest::NoInformation, None),
                ),
            ),
        ]
    }
    /// The counters as the console prints them for a viewer.
    const STATS: &str = "\
measured:  0.4 of 66.4 Mbit/s, loss 0.0 %, parity 5.0 %, round trip 2.7 ms
           capture to encoded 8.4 ms (p99 11.2), to first packet 0.3 ms (p99 0.6), first packet to complete 0.4 ms (p99 0.9)
           to decoded 0.4 ms (p99 0.7), to presented 2.3 ms (p99 4.1), between frames 16.7 ms (p99 17.1)
           frames: 11387 sent, 11387 received, 11380 shown, 7 skipped, 0 dropped, 9 recovered by resend, 0 by parity
estimated: network one way 1.4 ms (half the round trip), capture to presented 12.4 ms (measured stages plus network, not glass to glass)";

    /// The counters of a sound that plays, as the console prints them.
    const AUDIO_STATS: &str = "received 41207, concealed 3, late 0, dropped 0; buffer 29.8 ms (target 29.0 ms), correction +18 ppm";

    /// Event lines of every kind, a few seconds apart.
    fn lines(mac: DeviceId) -> Vec<EventLine> {
        let short = mac.short();
        [
            (LineKind::Network, format!("connected {short} MacBook Pro 192.168.18.111:47800")),
            (LineKind::Pairing, "pairing window closed".to_string()),
            (LineKind::Displays, format!("screens {short} 1: 1512x982+0+0@100%*")),
            (
                LineKind::Displays,
                format!("showing a virtual display of {short} MacBook Pro (2560x1440 at 60 Hz, Hevc Yuv420)"),
            ),
            (LineKind::Control, format!("control started {short} (controller)")),
            (LineKind::Clipboard, format!("clipboard shared with {short} MacBook Pro")),
            (LineKind::Control, format!("control ended {short} emergency hotkey")),
            (LineKind::Other, "settings kvm on in service.json".to_string()),
            (LineKind::Network, format!("ping {short} min/avg/max 2.51/2.70/6.02 ms")),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (kind, text))| EventLine {
            time_ms: 1_797_438_355_000 + i as u64 * 7_000,
            kind,
            text,
        })
        .collect()
    }

    /// Sends one choice of files whose transfers are `ids` of the fixture.
    fn follow(store: &mut Store, ids: &[u32]) {
        let mac = DeviceId([0xaa; 32]);
        let paths: Vec<PathBuf> = ids.iter().map(|id| format!("/tmp/{id}").into()).collect();
        store.send_files(mac, &paths);
        for (id, path) in ids.iter().zip(&paths) {
            let command = model::send_file_command(mac, path).expect("a plain path");
            store.apply(FromService::Reply {
                line: command.line(),
                result: Ok(queued_line(*id, "MacBook Pro")),
            });
        }
        let snapshot = store.snapshot.clone().expect("a snapshot");
        store.apply(FromService::Snapshot(Box::new(snapshot)));
    }

    /// What a render needs beside the page: the window's size and which files
    /// to write.
    struct Options {
        width: f32,
        height: f32,
        only: String,
    }

    static OPTIONS: std::sync::OnceLock<Options> = std::sync::OnceLock::new();

    fn options() -> Option<(PathBuf, Options)> {
        let mut args = std::env::args().skip(1);
        let dir = PathBuf::from(args.next()?);
        let mut options = Options {
            width: 1100.,
            height: 720.,
            only: String::new(),
        };
        while let Some(arg) = args.next() {
            let value = args.next()?;
            match arg.as_str() {
                "--size" => {
                    let (width, height) = value.split_once('x')?;
                    options.width = width.parse().ok()?;
                    options.height = height.parse().ok()?;
                }
                "--only" => options.only = value,
                _ => return None,
            }
        }
        Some((dir, options))
    }

    const LONG_NAME: &str =
        "Studio\u{2013}B \u{2022} MacBook Pro de edição e pós-produção (andar superior).local";

    fn camera(role: DisplayRole, peer: DeviceId, state: &str) -> DisplayInfo {
        DisplayInfo {
            role,
            peer,
            target: DisplayTarget::Camera,
            screen: None,
            state: state.into(),
            config: Some("1920x1080 at 30 Hz, H264 Yuv420".into()),
            stats: Vec::new(),
        }
    }

    /// States of the fixture that change what several pages show.
    fn scenarios() -> Vec<(&'static str, Snapshot)> {
        let mac = DeviceId([0xaa; 32]);
        let mut long = fixture(false);
        long.peers[0].peer.name = LONG_NAME.into();
        long.device.name = "Desktop PC of the grading suite, second floor".into();

        // Everything paired is away; nothing runs.
        let mut offline = fixture(false);
        for peer in &mut offline.peers {
            peer.session = None;
            peer.clipboard_shared = false;
        }
        offline.ownership = OwnershipInfo::Local;
        offline.displays.clear();
        offline.audio.clear();
        offline.transfers.retain(|t| t.state.is_finished());

        // Allowed to see, hear and share, but nothing runs: a permission must
        // not read as a live session.
        let mut idle = fixture(false);
        idle.ownership = OwnershipInfo::Local;
        idle.displays.clear();
        idle.audio.clear();
        idle.peers[0].clipboard_shared = false;
        idle.transfers.retain(|t| t.state.is_finished());

        // The Mac controls this PC.
        let mut controlled = fixture(false);
        controlled.ownership = OwnershipInfo::ControlledBy { peer: mac };

        // The Linux workstation does too.
        let mut shared = controlled.clone();
        shared.peers[1].session = shared.peers[0].session.clone();
        shared.peers[1].peer.allow_control = true;
        shared.also_controlling = vec![shared.peers[1].peer.id];

        // The Mac's camera is used by a program there; this PC's is allowed.
        let mut camera_waits = idle.clone();
        camera_waits.displays = vec![camera(
            DisplayRole::Viewer,
            mac,
            "waiting (refused: another program there is using its camera)",
        )];

        // Without OBS Studio.
        let mut no_obs = idle.clone();
        no_obs.virtual_camera = VirtualCameraState::NotInstalled;

        let mut many = fixture(false);
        for i in 0..10u8 {
            let mut peer = many.peers[1].clone();
            peer.peer.id = DeviceId([0x10 + i; 32]);
            peer.peer.name = format!("Render node {}", i + 1);
            many.peers.push(peer);
        }

        let mut first = fixture(false);
        first.peers.clear();
        first.displays.clear();
        first.audio.clear();
        first.contexts.clear();
        first.context_report = None;
        first.transfers.clear();
        first.keymaps.clear();
        first.peer_screens.clear();
        first.ownership = OwnershipInfo::Local;
        vec![
            ("long", long),
            ("offline", offline),
            ("idle", idle),
            ("controlled", controlled),
            ("controlled-by-two", shared),
            ("camera-waits", camera_waits),
            ("no-obs", no_obs),
            ("many", many),
            ("first", first),
        ]
    }

    fn render(
        cx: &mut HeadlessAppContext,
        snapshot: Snapshot,
        page: Page,
        dark: bool,
        edit: impl FnOnce(&mut Store),
        height: f32,
        path: &Path,
    ) {
        render_with(cx, snapshot, page, dark, edit, |_, _| {}, height, path);
    }

    /// `view_edit` changes the window after it opened.
    #[allow(clippy::too_many_arguments)]
    fn render_with(
        cx: &mut HeadlessAppContext,
        snapshot: Snapshot,
        page: Page,
        dark: bool,
        edit: impl FnOnce(&mut Store),
        view_edit: impl FnOnce(&mut MainWindow, &mut gpui::Context<MainWindow>),
        height: f32,
        path: &Path,
    ) {
        let options = OPTIONS.get().expect("set at start");
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        let wanted = |name: String| options.only.split(',').any(|part| name.contains(part));
        if !name.is_some_and(wanted) {
            return;
        }
        // 720 is a window as it opens; a taller one shows a whole page.
        let height = if height == 720. {
            options.height
        } else {
            height
        };
        let store = cx.update(|cx| {
            cx.new(|_| {
                let mut store = Store::new(Bridge::detached(), None, false);
                store.apply(FromService::Snapshot(Box::new(snapshot)));
                store.apply(FromService::State(ServiceState::Connected));
                store.apply(FromService::Thumbnail {
                    id: 7,
                    png: Some(thumbnail()),
                });
                edit(&mut store);
                store
            })
        });
        let window = cx
            .open_window(size(px(options.width), px(height)), |window, cx| {
                cx.new(|cx| {
                    let mut view = MainWindow::new(store, window, cx);
                    view.show(page, dark);
                    view_edit(&mut view, cx);
                    view
                })
            })
            .expect("open an offscreen window");
        cx.run_until_parked();
        // "focus" pictures: the keyboard moved to the first control of the page.
        if path.to_string_lossy().contains("-focus-") {
            for _ in 0..11 {
                let tab = gpui::Keystroke::parse("tab").expect("a key");
                let moved = cx.update_window(window.into(), |_, window, cx| {
                    window.dispatch_keystroke(tab, cx)
                });
                moved.expect("the window is open");
            }
        }
        // What fades in is there.
        cx.advance_clock(std::time::Duration::from_secs(1));
        let _ = cx.update_window(window.into(), |_, window, _| window.refresh());
        cx.run_until_parked();
        let image = cx
            .capture_screenshot(window.into())
            .expect("render the window");
        image.save(path).expect("write the PNG");
        println!("{}", path.display());
    }

    /// Dialogs, unfolded parts, messages, and the Appearance page with other
    /// themes and sizes.
    fn more(cx: &mut HeadlessAppContext, dir: &Path, dark: bool) {
        let theme = if dark { "dark" } else { "light" };
        let mac = DeviceId([0xaa; 32]);
        for dialog in ["pair", "access", "connection", "unpair", "echo", "show"] {
            let path = dir.join(format!("dialog-{dialog}-{theme}.png"));
            let open = |view: &mut MainWindow, _: &mut gpui::Context<MainWindow>| {
                view.open_for_render(dialog, mac)
            };
            render_with(
                cx,
                fixture(false),
                Page::Devices,
                dark,
                |_| {},
                open,
                720.,
                &path,
            );
        }
        for (page, key) in [
            (Page::Displays, "shown-unview-2-stream"),
            (Page::Sound, "sound-diagnostics"),
            (Page::Diagnostics, "events"),
        ] {
            let path = dir.join(format!("{}-unfolded-{theme}.png", page.slug()));
            let open = |view: &mut MainWindow, _: &mut gpui::Context<MainWindow>| view.unfold(key);
            render_with(cx, fixture(false), page, dark, |_| {}, open, 1000., &path);
        }
        for (page, menu) in [
            (Page::Contexts, format!("context-{WORK}-more")),
            (Page::Sound, format!("sound-{mac}-audio-to")),
        ] {
            let path = dir.join(format!("{}-menu-{theme}.png", page.slug()));
            let open = |view: &mut MainWindow, _: &mut gpui::Context<MainWindow>| {
                view.open_menu(&menu);
            };
            render_with(cx, fixture(false), page, dark, |_| {}, open, 720., &path);
        }
        cx.update(wsf_app::ui::bind_keys);
        for page in [Page::Devices, Page::Sound, Page::Appearance] {
            let path = dir.join(format!("{}-focus-{theme}.png", page.slug()));
            render(cx, fixture(false), page, dark, |_| {}, 720., &path);
        }
        let path = dir.join(format!("appearance-full-{theme}.png"));
        render(
            cx,
            fixture(false),
            Page::Appearance,
            dark,
            |_| {},
            1360.,
            &path,
        );
        let path = dir.join(format!("appearance-color-{theme}.png"));
        let open = |view: &mut MainWindow, cx: &mut gpui::Context<MainWindow>| view.edit_accent(cx);
        render_with(
            cx,
            fixture(false),
            Page::Appearance,
            dark,
            |_| {},
            open,
            1360.,
            &path,
        );
        // A picked theme, a copy of the user's own, and large text; once is
        // enough, they set their own scheme.
        if !dark {
            return;
        }
        type Look = fn(&mut Store);
        let mocha: Look = |s| pick(s, "catppuccin-mocha");
        let custom: Look = |s| {
            let look = &mut s.appearance;
            let color = |code| parse_hex(code).expect("a color");
            look.edit(true, |t| {
                t.colors[Role::Accent as usize] = color("#ffe14d");
                t.colors[Role::Background as usize] = color("#000000");
                t.colors[Role::Sidebar as usize] = color("#000000");
                t.colors[Role::Text as usize] = color("#ffffff");
                t.contrast = 100;
            })
            .expect("a readable theme");
            look.rename(true, "High contrast").expect("a free name");
            s.system.high_contrast = true;
        };
        let large: Look = |s| {
            s.appearance.text.size = 19;
            s.appearance.layout.zoom = 125;
            s.appearance.layout.density = Density::Roomy;
            s.appearance.layout.corners = Corners::Round;
        };
        let compact: Look = |s| {
            s.appearance.text.size = 13;
            s.appearance.layout.density = Density::Compact;
            s.appearance.layout.corners = Corners::Square;
        };
        for (name, look) in [
            ("mocha", mocha),
            ("custom", custom),
            ("large", large),
            ("compact", compact),
        ] {
            for page in Page::ALL.into_iter().chain([Page::Appearance]) {
                let path = dir.join(format!("{}-{name}.png", page.slug()));
                render(cx, fixture(false), page, true, look, 720., &path);
            }
            let path = dir.join(format!("appearance-full-{name}.png"));
            render(
                cx,
                fixture(false),
                Page::Appearance,
                true,
                look,
                1360.,
                &path,
            );
        }
    }

    fn pick(store: &mut Store, id: &str) {
        store.appearance.mode = Mode::Dark;
        let themes = store.appearance.themes(true);
        let theme = themes
            .iter()
            .find(|t| t.id == id)
            .expect("a built-in theme");
        store.appearance.pick(theme);
    }

    pub fn main() {
        let Some((dir, options)) = options() else {
            eprintln!("usage: render_pages <dir> [--size <width>x<height>] [--only <text>]");
            std::process::exit(2);
        };
        let _ = OPTIONS.set(options);
        // A language by its tag, or "marked": every translated text in brackets.
        match std::env::var("WSF_RENDER_LANG").as_deref() {
            Ok("marked") => i18n::show_marked(),
            Ok(tag) => i18n::set(Some(
                serde_json::from_value(tag.into()).expect("a language of the app"),
            )),
            Err(_) => {}
        }
        std::fs::create_dir_all(&dir).expect("create the output directory");
        let font = std::env::var("WSF_RENDER_FONT").unwrap_or("DejaVu Sans".into());
        let text = Arc::new(gpui_renderer_wgpu::CosmicTextSystem::new(&font));
        let mut cx = HeadlessAppContext::with_platform(
            text,
            Arc::new(()),
            gpui_platform::current_headless_renderer,
        );
        if let Some(dir) = std::env::var_os("WSF_RENDER_FONT_DIR") {
            let files = std::fs::read_dir(dir).expect("the font folder").flatten();
            let fonts = files.filter_map(|f| Some(std::fs::read(f.path()).ok()?.into()));
            cx.update(|cx| cx.text_system().add_fonts(fonts.collect()))
                .expect("load the fonts");
        }
        for dark in [false, true] {
            let theme = if dark { "dark" } else { "light" };
            for page in Page::ALL.into_iter().chain([Page::Appearance]) {
                let path = dir.join(format!("{}-{theme}.png", page.slug()));
                render(&mut cx, fixture(false), page, dark, |_| {}, 720., &path);
            }
            for (name, snapshot) in scenarios() {
                for page in Page::ALL {
                    let path = dir.join(format!("{}-{name}-{theme}.png", page.slug()));
                    render(&mut cx, snapshot.clone(), page, dark, |_| {}, 720., &path);
                }
            }
            for (name, state) in [
                ("connecting", ServiceState::Connecting),
                ("stopped", ServiceState::Stopped("exit code 1".into())),
            ] {
                let path = dir.join(format!("devices-{name}-{theme}.png"));
                let edit = |s: &mut Store| s.apply(FromService::State(state));
                render(
                    &mut cx,
                    fixture(false),
                    Page::Devices,
                    dark,
                    edit,
                    720.,
                    &path,
                );
            }
            // Every topic of the Guide page.
            for topic in 0..wsf_app::ui::TOPICS {
                let path = dir.join(format!("guide-topic-{topic}-{theme}.png"));
                render_with(
                    &mut cx,
                    fixture(false),
                    Page::Guide,
                    dark,
                    |_| {},
                    |view, cx| view.open_topic(topic, cx),
                    1000.,
                    &path,
                );
            }
            // The Clipboard page with nothing on it, its list of files, and on
            // another page the
            // messages of files on their way, sent and failed.
            let path = dir.join(format!("clipboard-empty-{theme}.png"));
            let mut empty = fixture(false);
            empty.transfers.clear();
            empty.clips.clear();
            render(&mut cx, empty, Page::Clipboard, dark, |_| {}, 720., &path);
            let path = dir.join(format!("clipboard-files-{theme}.png"));
            render_with(
                &mut cx,
                fixture(false),
                Page::Clipboard,
                dark,
                |_| {},
                |view, _| view.list_files(true),
                1100.,
                &path,
            );
            let path = dir.join(format!("notices-{theme}.png"));
            render(
                &mut cx,
                fixture(false),
                Page::Displays,
                dark,
                |s| {
                    follow(s, &[5]);
                    follow(s, &[5, 4, 1]);
                    follow(s, &[9]);
                },
                720.,
                &path,
            );
            // The whole "Sound and camera" page.
            let path = dir.join(format!("sound-full-{theme}.png"));
            render(
                &mut cx,
                fixture(false),
                Page::Sound,
                dark,
                |_| {},
                1300.,
                &path,
            );
            // The whole Contexts page with "Work" unfolded, and with the save
            // field open as the tray's "Save current setup…" opens it.
            let path = dir.join(format!("contexts-full-{theme}.png"));
            render_with(
                &mut cx,
                fixture(false),
                Page::Contexts,
                dark,
                |_| {},
                |view, _| view.open_card(WORK),
                2100.,
                &path,
            );
            more(&mut cx, &dir, dark);
            let path = dir.join(format!("contexts-save-{theme}.png"));
            render(
                &mut cx,
                fixture(false),
                Page::Contexts,
                dark,
                |s| s.save_context = true,
                720.,
                &path,
            );
            // "Switch a monitor's input…" with the monitors found.
            let path = dir.join(format!("contexts-input-{theme}.png"));
            render_with(
                &mut cx,
                fixture(false),
                Page::Contexts,
                dark,
                |_| {},
                |view, _| view.choose_input(WORK, "GSM-5b7f-0", 0x12),
                2100.,
                &path,
            );
            // A monitor that lists no inputs: the standard ones offered.
            let path = dir.join(format!("contexts-unlisted-{theme}.png"));
            render_with(
                &mut cx,
                fixture(false),
                Page::Contexts,
                dark,
                |_| {},
                |view, _| view.choose_input(WORK, "AOC-2402-0", 0x1B),
                2100.,
                &path,
            );
            // The Arguments field after "Open an app…", with a long line typed:
            // its end stays in view.
            let path = dir.join(format!("contexts-arguments-{theme}.png"));
            render_with(
                &mut cx,
                fixture(false),
                Page::Contexts,
                dark,
                |_| {},
                |view, _| {
                    view.type_arguments(
                        WORK,
                        "/usr/share/code/code",
                        "--new-window --profile Work \"/home/user/Projects/Quarterly report\" --goto notes.md:12",
                    )
                },
                2100.,
                &path,
            );
            // "Gaming" opened instead of the active "Work".
            let path = dir.join(format!("contexts-other-{theme}.png"));
            render_with(
                &mut cx,
                fixture(false),
                Page::Contexts,
                dark,
                |_| {},
                |view, _| view.open_card(GAMING),
                1100.,
                &path,
            );
            // The whole Clipboard page.
            let path = dir.join(format!("clipboard-full-{theme}.png"));
            render(
                &mut cx,
                fixture(false),
                Page::Clipboard,
                dark,
                |_| {},
                1100.,
                &path,
            );
            // The Devices page down to the contexts permission.
            let path = dir.join(format!("devices-full-{theme}.png"));
            render(
                &mut cx,
                fixture(false),
                Page::Devices,
                dark,
                |_| {},
                1500.,
                &path,
            );
            // The whole Settings page, its Files section included.
            let path = dir.join(format!("settings-full-{theme}.png"));
            render(
                &mut cx,
                fixture(false),
                Page::Settings,
                dark,
                |_| {},
                1800.,
                &path,
            );
            let path = dir.join(format!("pairing-{theme}.png"));
            render(
                &mut cx,
                fixture(true),
                Page::Devices,
                dark,
                |_| {},
                720.,
                &path,
            );
            for (name, updates) in update_states() {
                let path = dir.join(format!("settings-updates-{name}-{theme}.png"));
                render(
                    &mut cx,
                    fixture(false),
                    Page::Settings,
                    dark,
                    move |s| s.updates = updates,
                    // Tall enough to show the Updates card at the end of the page.
                    1800.,
                    &path,
                );
            }
        }
    }
}
