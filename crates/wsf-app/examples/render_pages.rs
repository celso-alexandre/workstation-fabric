//! Draws every page of the main window, light and dark, and the pairing
//! dialog offscreen into PNG files for review. Opens no window and reads no
//! screen. Linux only: it needs a headless wgpu device (Mesa's lavapipe
//! works without a GPU).
//!
//! Usage: cargo run -p wsf-app --features render --example render_pages -- <dir>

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
    use wsf_app::bridge::{Bridge, FromService, ServiceState};
    use wsf_app::ui::{MainWindow, Page, Store};
    use wsf_core::control::{
        DeviceInfo, DisplayInfo, EventLine, LineKind, OwnershipInfo, PairingInfo, PairingPrompt,
        PeerInfo, Running, ServiceSettings, SessionView, Snapshot,
    };
    use wsf_core::protocol::ScreenInfo;
    use wsf_core::video::{DisplayMode, DisplayTarget};
    use wsf_core::{DeviceId, DiscoveredPeer, DisplayRole, PairedPeer};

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
    /// one offline), one more on the network; with `prompt` a pairing.
    fn fixture(prompt: bool) -> Snapshot {
        let this = DeviceId([1; 32]);
        let mac = DeviceId([0xaa; 32]);
        let linux = DeviceId([0xbb; 32]);
        let mac_addr = "192.168.18.111:47800".parse().unwrap();
        let mut macbook = PairedPeer::new(mac, "MacBook Pro", vec![mac_addr]);
        macbook.paired_at = 1_797_379_200;
        macbook.allow_control = true;
        macbook.allow_clipboard = true;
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
            },
            permissions: Vec::new(),
            peers: vec![
                PeerInfo {
                    peer: macbook,
                    clipboard_shared: true,
                    placement: None,
                    session: Some(SessionView {
                        addr: mac_addr,
                        rtt_ms: 2.7,
                        since: 1_797_400_000,
                        dialed_by_self: false,
                        platform: "macos/aarch64".into(),
                        os: "macos".into(),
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
            displays: vec![DisplayInfo {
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
                stats: Vec::new(),
            }],
            local_screens: vec![screen(0), screen(2560)],
            peer_screens: Vec::new(),
            keymaps: Vec::new(),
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
            lines: vec![EventLine {
                time_ms: 0,
                kind: LineKind::Network,
                text: format!("ping {} min/avg/max 2.51/2.70/6.02 ms", mac.short()),
            }],
        }
    }

    fn render(
        cx: &mut HeadlessAppContext,
        snapshot: Snapshot,
        page: Page,
        dark: bool,
        path: &Path,
    ) {
        let store = cx.update(|cx| {
            cx.new(|_| {
                let mut store = Store::new(Bridge::detached(), None, false);
                store.apply(FromService::Snapshot(Box::new(snapshot)));
                store.apply(FromService::State(ServiceState::Connected));
                store
            })
        });
        let window = cx
            .open_window(size(px(1100.), px(720.)), |window, cx| {
                cx.new(|cx| {
                    let mut view = MainWindow::new(store, window, cx);
                    view.show(page, dark);
                    view
                })
            })
            .expect("open an offscreen window");
        cx.run_until_parked();
        let image = cx
            .capture_screenshot(window.into())
            .expect("render the window");
        image.save(path).expect("write the PNG");
        println!("{}", path.display());
    }

    pub fn main() {
        let Some(dir) = std::env::args_os().nth(1).map(PathBuf::from) else {
            eprintln!("usage: render_pages <dir>");
            std::process::exit(2);
        };
        std::fs::create_dir_all(&dir).expect("create the output directory");
        let text = Arc::new(gpui_renderer_wgpu::CosmicTextSystem::new("DejaVu Sans"));
        let mut cx = HeadlessAppContext::with_platform(
            text,
            Arc::new(()),
            gpui_platform::current_headless_renderer,
        );
        for dark in [false, true] {
            let theme = if dark { "dark" } else { "light" };
            for page in Page::ALL {
                let path = dir.join(format!("{}-{theme}.png", page.slug()));
                render(&mut cx, fixture(false), page, dark, &path);
            }
            let path = dir.join(format!("pairing-{theme}.png"));
            render(&mut cx, fixture(true), Page::Devices, dark, &path);
        }
    }
}
