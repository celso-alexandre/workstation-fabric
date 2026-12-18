//! What the app shows, computed from the service's [`Snapshot`]: the tray menu,
//! labels, the console line behind each action, list order and the settings
//! rows. No GPUI types here, so another toolkit could reuse it (D11).

use wsf_core::control::{
    EventLine, OwnershipInfo, PairingPrompt, PeerInfo, ServiceSettings, Snapshot,
};
use wsf_core::{Capability, DeviceId, DiscoveredPeer, DisplayRole};

/// The emergency hotkey as people press it on this OS (D16).
pub fn hotkey(os: &str) -> &'static str {
    if os == "macos" {
        "Control+Option+Shift+F12"
    } else {
        "Ctrl+Alt+Shift+F12"
    }
}

/// The tray's Control item while nothing captures local input.
pub const CONTROL_NEEDS_CAPTURE: &str = "Control (needs Settings: control other devices)";

/// The Settings switch that turns local capture on.
pub const CAPTURE_SETTING: &str = "Control other devices from this keyboard and mouse";

/// What this device is called in sentences: "this Mac", "this PC".
pub fn device_kind(os: &str) -> &'static str {
    if os == "macos" { "Mac" } else { "PC" }
}

/// `windows/x86_64 ...` as people name the OS.
pub fn platform_label(platform: &str) -> String {
    let os = platform.split(['/', ' ']).next().unwrap_or_default();
    match os {
        "windows" => "Windows".into(),
        "macos" => "macOS".into(),
        "linux" => "Linux".into(),
        "" => "Unknown system".into(),
        other => other.into(),
    }
}

/// The first characters of an ID, as the mockups show it.
pub fn short_id(id: &DeviceId) -> String {
    let mut short = id.short();
    short.truncate(6);
    short + "…"
}

/// An action of the app, as the console line the service runs. Device IDs
/// are always written in full, so a prefix can never pick the wrong device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Control(DeviceId),
    Stop,
    Release,
    /// Show the device on local monitor `monitor`, counted from 1.
    View {
        peer: DeviceId,
        monitor: usize,
    },
    Unview(usize),
    Allow {
        peer: DeviceId,
        what: Capability,
        on: bool,
    },
    Pair(DeviceId),
    /// Open the pairing window for this many seconds.
    Accept(u64),
    Unpair(DeviceId),
    Ping(DeviceId),
    Setting {
        what: Setting,
        on: bool,
    },
}

/// A switch of `service.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setting {
    Kvm,
    Inject,
    Discovery,
}

fn capability_word(what: Capability) -> &'static str {
    match what {
        Capability::Control => "control",
        Capability::View => "view",
        Capability::Extend => "extend",
        Capability::Clipboard => "clipboard",
    }
}

impl Command {
    pub fn line(&self) -> String {
        match self {
            Command::Control(id) => format!("control {id}"),
            Command::Stop => "stop".into(),
            Command::Release => "release".into(),
            Command::View { peer, monitor } => format!("view {peer} on {monitor}"),
            Command::Unview(monitor) => format!("unview {monitor}"),
            Command::Allow { peer, what, on } => {
                let verb = if *on { "allow" } else { "deny" };
                format!("{verb} {peer} {}", capability_word(*what))
            }
            Command::Pair(id) => format!("pair {id}"),
            Command::Accept(secs) => format!("accept {secs}"),
            Command::Unpair(id) => format!("unpair {id}"),
            Command::Ping(id) => format!("ping {id}"),
            Command::Setting { what, on } => {
                let what = match what {
                    Setting::Kvm => "kvm",
                    Setting::Inject => "inject",
                    Setting::Discovery => "discovery",
                };
                format!("settings {what} {}", if *on { "on" } else { "off" })
            }
        }
    }
}

/// What a tray menu item does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayAction {
    Run(Command),
    Open,
    Quit,
}

/// One entry of the tray or menu bar menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuEntry {
    /// `action: None` is a disabled line of text.
    Item {
        label: String,
        action: Option<TrayAction>,
    },
    Check {
        label: String,
        checked: bool,
        /// `None`: shown, but cannot be changed.
        action: Option<TrayAction>,
    },
    Submenu {
        label: String,
        entries: Vec<MenuEntry>,
    },
    Separator,
}

fn item(label: impl Into<String>, action: Option<TrayAction>) -> MenuEntry {
    MenuEntry::Item {
        label: label.into(),
        action,
    }
}

fn run(command: Command) -> Option<TrayAction> {
    Some(TrayAction::Run(command))
}

pub fn online_count(snapshot: &Snapshot) -> usize {
    snapshot
        .peers
        .iter()
        .filter(|p| p.session.is_some())
        .count()
}

fn count_label(n: usize) -> String {
    if n == 1 {
        "1 device online".into()
    } else {
        format!("{n} devices online")
    }
}

pub fn rtt_label(rtt_ms: f64) -> String {
    format!("{rtt_ms:.1} ms")
}

/// The status line of a paired device.
pub fn peer_status(peer: &PeerInfo) -> String {
    match (&peer.session, peer.peer.addrs.first()) {
        (Some(s), _) => format!("Connected · {}", rtt_label(s.rtt_ms)),
        (None, Some(addr)) => format!("Offline · last {addr}"),
        (None, None) => "Offline".into(),
    }
}

/// The name of a paired device, or its short ID if it is not paired.
pub fn peer_name(snapshot: &Snapshot, id: &DeviceId) -> String {
    let peer = snapshot.peers.iter().find(|p| p.peer.id == *id);
    peer.map_or_else(|| id.short(), |p| p.peer.name.clone())
}

/// The local monitors that show `id`, counted from 1 as `view` takes them.
pub fn monitors_showing(snapshot: &Snapshot, id: &DeviceId) -> Vec<usize> {
    let mut monitors: Vec<usize> = snapshot
        .displays
        .iter()
        .filter(|d| d.role == DisplayRole::Viewer && d.peer == *id)
        .filter_map(|d| {
            let screen = d.screen?;
            let index = snapshot.local_screens.iter().position(|s| *s == screen)?;
            Some(index + 1)
        })
        .collect();
    monitors.sort_unstable();
    monitors.dedup();
    monitors
}

/// The four permissions this device gives a peer, with their texts.
pub struct PermissionRow {
    pub what: Capability,
    pub title: String,
    pub detail: String,
    pub on: bool,
    /// Shown, but cannot be changed on this device.
    pub locked: bool,
}

impl PermissionRow {
    /// The line that flips it.
    pub fn toggle(&self, peer: DeviceId) -> Command {
        Command::Allow {
            peer,
            what: self.what,
            on: !self.on,
        }
    }
}

/// The permission switches of the Devices page, as in the mockup.
pub fn permission_rows(snapshot: &Snapshot, peer: &PeerInfo, os: &str) -> Vec<PermissionRow> {
    let kind = device_kind(os);
    let p = &peer.peer;
    let display_host = snapshot.running.display_host;
    vec![
        PermissionRow {
            what: Capability::Control,
            title: "Control this keyboard and mouse".into(),
            detail: format!("Its keys and pointer act here while it controls this {kind}"),
            on: p.allow_control,
            locked: false,
        },
        PermissionRow {
            what: Capability::View,
            title: format!("View this {kind}'s screens"),
            detail: format!("Show a monitor of this {kind} on one of its own"),
            on: p.allow_view,
            locked: false,
        },
        PermissionRow {
            what: Capability::Extend,
            title: "Add virtual displays".into(),
            detail: if display_host {
                format!("A new display of this {kind}, shown on one of its monitors")
            } else {
                "This device cannot create virtual displays".into()
            },
            on: p.allow_extend,
            locked: !display_host,
        },
        PermissionRow {
            what: Capability::Clipboard,
            title: "Share the clipboard".into(),
            detail: format!(
                "Plain text, only while {} allows it too. Copied passwords never leave.",
                p.name
            ),
            on: p.allow_clipboard,
            locked: false,
        },
    ]
}

/// What the tray knows about the service.
#[derive(Debug, Clone, Copy)]
pub enum ServiceView<'a> {
    Connected(&'a Snapshot),
    Connecting,
    Stopped,
    /// It speaks another control protocol version.
    OtherVersion,
}

/// The tray or menu bar menu.
pub fn tray_menu(service: ServiceView<'_>, os: &str) -> Vec<MenuEntry> {
    let mut entries = Vec::new();
    let s = match service {
        ServiceView::Connected(s) => s,
        other => {
            let state = match other {
                ServiceView::Connecting => "connecting…",
                ServiceView::OtherVersion => "service is another version",
                _ => "service stopped",
            };
            entries.push(item(format!("Workstation Fabric · {state}"), None));
            entries.push(MenuEntry::Separator);
            entries.push(item(format!("Take input back: {}", hotkey(os)), None));
            entries.push(item("Open Workstation Fabric", Some(TrayAction::Open)));
            entries.push(item("Quit", Some(TrayAction::Quit)));
            return entries;
        }
    };
    let header = format!("Workstation Fabric · {}", count_label(online_count(s)));
    entries.push(item(header, None));
    let peers = paired_in_order(s);
    if !peers.is_empty() {
        entries.push(MenuEntry::Separator);
    }
    for peer in peers {
        entries.push(device_submenu(s, peer, os));
    }
    entries.push(MenuEntry::Separator);
    if let OwnershipInfo::ControlledBy { peer } = s.ownership {
        let name = peer_name(s, &peer);
        entries.push(item(
            format!("Release control by {name}"),
            run(Command::Release),
        ));
    }
    entries.push(item(format!("Take input back: {}", hotkey(os)), None));
    entries.push(MenuEntry::Separator);
    entries.push(item("Open Workstation Fabric", Some(TrayAction::Open)));
    entries.push(item("Quit", Some(TrayAction::Quit)));
    entries
}

fn device_submenu(s: &Snapshot, peer: &PeerInfo, os: &str) -> MenuEntry {
    let p = &peer.peer;
    let id = p.id;
    let online = peer.session.is_some();
    let label = match &peer.session {
        Some(session) => format!("{} · {}", p.name, rtt_label(session.rtt_ms)),
        None => format!("{} · offline", p.name),
    };
    let mut entries = Vec::new();
    if s.ownership == (OwnershipInfo::Controlling { peer: id }) {
        entries.push(item("Stop controlling", run(Command::Stop)));
    } else if !s.running.capture {
        // Without local capture a control episode would start but carry no input.
        entries.push(item(CONTROL_NEEDS_CAPTURE, None));
    } else {
        entries.push(item(
            "Control",
            online.then_some(Command::Control(id)).and_then(run),
        ));
    }
    let showing = monitors_showing(s, &id);
    if s.running.display_viewer && online {
        for monitor in 1..=s.local_screens.len() {
            if !showing.contains(&monitor) {
                entries.push(item(
                    format!("Show on monitor {monitor}"),
                    run(Command::View { peer: id, monitor }),
                ));
            }
        }
    }
    for monitor in showing {
        entries.push(item(
            format!("Stop showing on monitor {monitor}"),
            run(Command::Unview(monitor)),
        ));
    }
    let check = |label: String, what: Capability, on: bool, locked: bool| MenuEntry::Check {
        label,
        checked: on,
        action: (!locked).then_some(TrayAction::Run(Command::Allow {
            peer: id,
            what,
            on: !on,
        })),
    };
    entries.push(check(
        "Share the clipboard".into(),
        Capability::Clipboard,
        p.allow_clipboard,
        false,
    ));
    entries.push(MenuEntry::Separator);
    let kind = device_kind(os);
    entries.push(check(
        format!("May control this {kind}"),
        Capability::Control,
        p.allow_control,
        false,
    ));
    entries.push(check(
        "May view its screens".into(),
        Capability::View,
        p.allow_view,
        false,
    ));
    entries.push(check(
        "May add virtual displays".into(),
        Capability::Extend,
        p.allow_extend,
        !s.running.display_host,
    ));
    MenuEntry::Submenu { label, entries }
}

/// Paired devices as listed: online first, then by name.
pub fn paired_in_order(snapshot: &Snapshot) -> Vec<&PeerInfo> {
    let mut peers: Vec<&PeerInfo> = snapshot.peers.iter().collect();
    peers.sort_by_key(|p| {
        (
            p.session.is_none(),
            p.peer.name.to_lowercase(),
            p.peer.id.to_string(),
        )
    });
    peers
}

/// Devices on the network that are neither paired nor this device, by name.
pub fn unpaired_discovered(snapshot: &Snapshot) -> Vec<&DiscoveredPeer> {
    let mut found: Vec<&DiscoveredPeer> = snapshot
        .discovered
        .iter()
        .filter(|d| !d.paired && d.id != snapshot.device.id)
        .filter(|d| !snapshot.peers.iter().any(|p| p.peer.id == d.id))
        .collect();
    found.sort_by_key(|d| (d.name.to_lowercase(), d.id.to_string()));
    found
}

/// The status line of a discovered device.
pub fn discovered_status(d: &DiscoveredPeer) -> String {
    match d.addrs.first() {
        Some(addr) => format!("Not paired · {addr}"),
        None => "Not paired".into(),
    }
}

/// The digits of a pairing code in groups of three, to read aloud.
pub fn code_groups(code: &str) -> Vec<Vec<char>> {
    let digits: Vec<char> = code.chars().filter(char::is_ascii_digit).collect();
    digits.chunks(3).map(<[char]>::to_vec).collect()
}

/// `m:ss`.
pub fn countdown(secs: u64) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// The last `ping` result line for a device, if any.
pub fn last_ping<'a>(lines: &'a [EventLine], id: &DeviceId) -> Option<&'a str> {
    let prefix = format!("ping {}", id.short());
    lines
        .iter()
        .rev()
        .map(|l| l.text.as_str())
        .find(|t| t.starts_with(&prefix))
}

/// A `ping <id> min/avg/max a/b/c ms` line for people; any other line as is.
pub fn ping_summary(line: &str) -> String {
    let parsed = line
        .split_once(" min/avg/max ")
        .and_then(|(_, rest)| rest.strip_suffix(" ms"))
        .map(|values| values.split('/').collect::<Vec<_>>());
    match parsed.as_deref() {
        Some([min, avg, max]) => {
            format!("Last ping: {min} / {avg} / {max} ms (min / avg / max)")
        }
        _ => line.to_string(),
    }
}

/// A date for people from seconds since the Unix epoch, in UTC: `16 Dec 2026`.
pub fn date_label(unix_secs: u64) -> String {
    // Days to a civil date: Howard Hinnant's algorithm.
    let days = (unix_secs / 86_400) as i64 + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    format!("{day} {} {year}", MONTHS[(month - 1) as usize])
}

/// The texts of the pairing dialog for a prompt.
pub struct PairingTexts {
    pub title: String,
    pub body: String,
    pub note: String,
    pub accept: &'static str,
    pub reject: &'static str,
}

pub fn pairing_texts(prompt: &PairingPrompt) -> PairingTexts {
    let name = &prompt.name;
    if prompt.initiated {
        PairingTexts {
            title: format!("Pair with {name}?"),
            body: format!("Check that {name} shows the same code."),
            note: format!(
                "After pairing, {name} may do nothing here until you allow it under Devices."
            ),
            accept: "Codes match, pair",
            reject: "Cancel",
        }
    } else {
        PairingTexts {
            title: format!("{name} wants to pair"),
            body: format!("Pair only if {name} shows the same code."),
            note:
                "Pairing stores the other device's key on both machines. Unpair removes it on both."
                    .into(),
            accept: "Pair",
            reject: "Don't pair",
        }
    }
}

/// A switch of the Settings page that `service.json` keeps.
pub struct SettingRow {
    pub what: Setting,
    pub title: String,
    pub detail: String,
    /// What the switch shows: the saved value (inverted where the title is).
    pub on: bool,
    /// Saved and running differ: the change applies after a restart.
    pub restart: bool,
}

impl SettingRow {
    /// The line that flips the switch.
    pub fn toggle(&self) -> Command {
        let on = !self.on;
        Command::Setting {
            what: self.what,
            // "Never let peers control" is `inject off`.
            on: if self.what == Setting::Inject {
                !on
            } else {
                on
            },
        }
    }
}

pub fn settings_rows(snapshot: &Snapshot, os: &str) -> Vec<SettingRow> {
    let kind = device_kind(os);
    let (saved, running): (ServiceSettings, ServiceSettings) = (snapshot.saved, snapshot.settings);
    vec![
        SettingRow {
            what: Setting::Kvm,
            title: CAPTURE_SETTING.into(),
            detail: format!("Hooks this {kind}'s input while the service runs"),
            on: saved.kvm,
            restart: saved.kvm != running.kvm,
        },
        SettingRow {
            what: Setting::Inject,
            title: format!("Never let peers control this {kind}"),
            detail: "Overrides every Control permission".into(),
            on: !saved.inject,
            restart: saved.inject != running.inject,
        },
        SettingRow {
            what: Setting::Discovery,
            title: "Find devices on this network".into(),
            detail: "mDNS on the local network".into(),
            on: saved.discovery,
            restart: saved.discovery != running.discovery,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;
    use wsf_core::PairedPeer;
    use wsf_core::control::{DeviceInfo, DisplayInfo, PairingInfo, Running, SessionView};
    use wsf_core::protocol::ScreenInfo;
    use wsf_core::video::{DisplayMode, DisplayTarget};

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

    fn peer(byte: u8, name: &str, online: bool) -> PeerInfo {
        let addr: SocketAddr = "192.168.1.5:47800".parse().unwrap();
        PeerInfo {
            peer: PairedPeer {
                addrs: vec![addr],
                ..PairedPeer::new(DeviceId([byte; 32]), name, Vec::new())
            },
            clipboard_shared: false,
            placement: None,
            session: online.then(|| SessionView {
                addr,
                rtt_ms: 2.73,
                since: 0,
                dialed_by_self: true,
                platform: "macos/aarch64".into(),
                os: "macos".into(),
            }),
        }
    }

    fn snapshot(peers: Vec<PeerInfo>) -> Snapshot {
        Snapshot {
            device: DeviceInfo {
                id: DeviceId([1; 32]),
                short: DeviceId([1; 32]).short(),
                name: "Desktop PC".into(),
                platform: "windows/x86_64".into(),
                listen: "0.0.0.0:47800".parse().unwrap(),
                app_version: "0.1.0".into(),
                protocol: "wsf/1 minor 0".into(),
            },
            settings: ServiceSettings::default(),
            saved: ServiceSettings::default(),
            running: Running {
                display_viewer: true,
                capture: true,
                display_host: true,
                ..Running::default()
            },
            permissions: Vec::new(),
            peers,
            discovered: Vec::new(),
            ownership: OwnershipInfo::Local,
            displays: Vec::new(),
            local_screens: vec![screen(0), screen(2560)],
            peer_screens: Vec::new(),
            keymaps: Vec::new(),
            pairing: PairingInfo {
                window_open: false,
                window_secs_left: 0,
                prompt: None,
            },
            lines: Vec::new(),
        }
    }

    fn submenu<'a>(menu: &'a [MenuEntry], prefix: &str) -> &'a [MenuEntry] {
        menu.iter()
            .find_map(|e| match e {
                MenuEntry::Submenu { label, entries } if label.starts_with(prefix) => {
                    Some(entries.as_slice())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("no submenu {prefix} in {menu:?}"))
    }

    fn find<'a>(entries: &'a [MenuEntry], wanted: &str) -> Option<&'a MenuEntry> {
        entries.iter().find(|e| match e {
            MenuEntry::Item { label, .. } | MenuEntry::Check { label, .. } => label == wanted,
            _ => false,
        })
    }

    fn line_of(entry: Option<&MenuEntry>) -> Option<String> {
        match entry? {
            MenuEntry::Item { action, .. } | MenuEntry::Check { action, .. } => match action {
                Some(TrayAction::Run(c)) => Some(c.line()),
                _ => None,
            },
            _ => None,
        }
    }

    const MAC: u8 = 0xaa;

    #[test]
    fn console_lines_carry_full_ids_and_the_right_verb() {
        let id = DeviceId([MAC; 32]);
        let full = id.to_string();
        assert!(full.len() > id.short().len());
        let cases = [
            (Command::Control(id), format!("control {full}")),
            (
                Command::View {
                    peer: id,
                    monitor: 2,
                },
                format!("view {full} on 2"),
            ),
            (Command::Unview(2), "unview 2".into()),
            (
                Command::Allow {
                    peer: id,
                    what: Capability::Clipboard,
                    on: true,
                },
                format!("allow {full} clipboard"),
            ),
            (
                Command::Allow {
                    peer: id,
                    what: Capability::Extend,
                    on: false,
                },
                format!("deny {full} extend"),
            ),
            (Command::Pair(id), format!("pair {full}")),
            (Command::Unpair(id), format!("unpair {full}")),
            (Command::Ping(id), format!("ping {full}")),
            (Command::Accept(120), "accept 120".into()),
            (
                Command::Setting {
                    what: Setting::Kvm,
                    on: true,
                },
                "settings kvm on".into(),
            ),
        ];
        for (command, line) in cases {
            assert_eq!(command.line(), line);
        }
    }

    #[test]
    fn tray_checks_show_and_flip_each_permission() {
        let mut mac = peer(MAC, "MacBook Pro", true);
        mac.peer.allow_control = true;
        mac.peer.allow_clipboard = true;
        let s = snapshot(vec![mac]);
        let menu = tray_menu(ServiceView::Connected(&s), "windows");
        let entries = submenu(&menu, "MacBook Pro · 2.7 ms");
        let full = DeviceId([MAC; 32]).to_string();
        let checked = |label| match find(entries, label) {
            Some(MenuEntry::Check { checked, .. }) => *checked,
            other => panic!("{label}: {other:?}"),
        };
        assert!(checked("May control this PC"));
        assert!(!checked("May view its screens"));
        assert!(!checked("May add virtual displays"));
        assert!(checked("Share the clipboard"));
        assert_eq!(
            line_of(find(entries, "May control this PC")),
            Some(format!("deny {full} control"))
        );
        assert_eq!(
            line_of(find(entries, "May view its screens")),
            Some(format!("allow {full} view"))
        );
        assert_eq!(
            line_of(find(entries, "Share the clipboard")),
            Some(format!("deny {full} clipboard"))
        );
        // The clipboard permission appears once, in the main group.
        assert!(find(entries, "May share the clipboard").is_none());
        let mac_menu = tray_menu(ServiceView::Connected(&s), "macos");
        assert!(find(submenu(&mac_menu, "MacBook"), "May control this Mac").is_some());

        // Control needs local capture; Stop does not.
        assert_eq!(
            line_of(find(entries, "Control")),
            Some(format!("control {full}"))
        );
        let mut s = s.clone();
        s.running.capture = false;
        let menu = tray_menu(ServiceView::Connected(&s), "windows");
        let entries = submenu(&menu, "MacBook Pro");
        assert!(find(entries, "Control").is_none());
        assert_eq!(
            find(entries, CONTROL_NEEDS_CAPTURE),
            Some(&MenuEntry::Item {
                label: CONTROL_NEEDS_CAPTURE.into(),
                action: None
            })
        );
        s.ownership = OwnershipInfo::Controlling {
            peer: DeviceId([MAC; 32]),
        };
        let menu = tray_menu(ServiceView::Connected(&s), "windows");
        assert_eq!(
            line_of(find(submenu(&menu, "MacBook Pro"), "Stop controlling")),
            Some("stop".into())
        );
    }

    #[test]
    fn show_on_monitor_needs_a_viewer_and_an_online_device() {
        let id = DeviceId([MAC; 32]);
        let mut s = snapshot(vec![peer(MAC, "Mac", true), peer(0xbb, "Linux box", false)]);
        let menu = tray_menu(ServiceView::Connected(&s), "windows");
        let mac = submenu(&menu, "Mac ·");
        assert_eq!(
            line_of(find(mac, "Show on monitor 2")),
            Some(format!("view {id} on 2"))
        );
        assert!(find(mac, "Show on monitor 1").is_some());
        let linux = submenu(&menu, "Linux box · offline");
        assert!(find(linux, "Show on monitor 1").is_none());
        // Offline: Control is shown but does nothing.
        assert_eq!(
            find(linux, "Control"),
            Some(&MenuEntry::Item {
                label: "Control".into(),
                action: None
            })
        );

        s.running.display_viewer = false;
        let menu = tray_menu(ServiceView::Connected(&s), "windows");
        assert!(find(submenu(&menu, "Mac ·"), "Show on monitor 1").is_none());
    }

    #[test]
    fn a_monitor_showing_the_device_offers_stop_instead() {
        let id = DeviceId([MAC; 32]);
        let mut s = snapshot(vec![peer(MAC, "Mac", true)]);
        s.displays.push(DisplayInfo {
            role: DisplayRole::Viewer,
            peer: id,
            target: DisplayTarget::Virtual(DisplayMode {
                width: 2560,
                height: 1440,
                refresh_mhz: 60_000,
                scale_milli: 1000,
            }),
            screen: Some(screen(2560)),
            state: "running".into(),
            config: None,
            stats: Vec::new(),
        });
        s.ownership = OwnershipInfo::Controlling { peer: id };
        let menu = tray_menu(ServiceView::Connected(&s), "windows");
        let mac = submenu(&menu, "Mac ·");
        assert_eq!(
            line_of(find(mac, "Stop showing on monitor 2")),
            Some("unview 2".into())
        );
        assert!(find(mac, "Show on monitor 2").is_none());
        assert!(find(mac, "Show on monitor 1").is_some());
        assert_eq!(line_of(find(mac, "Stop controlling")), Some("stop".into()));
        assert!(find(mac, "Control").is_none());
    }

    #[test]
    fn header_counts_online_devices_and_release_names_the_controller() {
        let mut s = snapshot(vec![
            peer(MAC, "Mac", true),
            peer(0xbb, "Linux box", false),
            peer(0xcc, "Laptop", true),
        ]);
        assert_eq!(online_count(&s), 2);
        s.ownership = OwnershipInfo::ControlledBy {
            peer: DeviceId([0xcc; 32]),
        };
        let menu = tray_menu(ServiceView::Connected(&s), "windows");
        assert_eq!(
            menu[0],
            MenuEntry::Item {
                label: "Workstation Fabric · 2 devices online".into(),
                action: None
            }
        );
        assert_eq!(
            line_of(find(&menu, "Release control by Laptop")),
            Some("release".into())
        );
        s.peers.truncate(1);
        let menu = tray_menu(ServiceView::Connected(&s), "windows");
        assert_eq!(
            menu[0],
            MenuEntry::Item {
                label: "Workstation Fabric · 1 device online".into(),
                action: None
            }
        );
        let stopped = tray_menu(ServiceView::Stopped, "macos");
        assert_eq!(
            stopped[0],
            MenuEntry::Item {
                label: "Workstation Fabric · service stopped".into(),
                action: None
            }
        );
        assert!(find(&stopped, "Take input back: Control+Option+Shift+F12").is_some());
        let connecting = tray_menu(ServiceView::Connecting, "windows");
        assert_eq!(
            connecting[0],
            MenuEntry::Item {
                label: "Workstation Fabric · connecting…".into(),
                action: None
            }
        );
        assert_eq!(
            find(&stopped, "Quit"),
            Some(&MenuEntry::Item {
                label: "Quit".into(),
                action: Some(TrayAction::Quit)
            })
        );
    }

    #[test]
    fn labels_order_and_codes() {
        let online = peer(MAC, "MacBook Pro", true);
        let mut offline = peer(0xbb, "Linux box", false);
        assert_eq!(peer_status(&online), "Connected · 2.7 ms");
        assert_eq!(peer_status(&offline), "Offline · last 192.168.1.5:47800");
        offline.peer.addrs.clear();
        assert_eq!(peer_status(&offline), "Offline");

        let s = snapshot(vec![
            peer(0xbb, "zeta", false),
            peer(0xcc, "Alpha", false),
            peer(0xdd, "omega", true),
        ]);
        let names: Vec<&str> = paired_in_order(&s)
            .iter()
            .map(|p| p.peer.name.as_str())
            .collect();
        assert_eq!(names, ["omega", "Alpha", "zeta"]);

        assert_eq!(
            code_groups("042 917"),
            [vec!['0', '4', '2'], vec!['9', '1', '7']]
        );
        assert_eq!(
            code_groups("418207"),
            [vec!['4', '1', '8'], vec!['2', '0', '7']]
        );
        assert_eq!(countdown(102), "1:42");
        assert_eq!(countdown(9), "0:09");
        assert_eq!(date_label(1_797_379_200), "16 Dec 2026");
        assert_eq!(date_label(0), "1 Jan 1970");
        assert_eq!(platform_label("macos/aarch64 wayland"), "macOS");
    }

    #[test]
    fn discovered_list_leaves_out_paired_devices_and_this_one() {
        let mut s = snapshot(vec![peer(MAC, "Mac", true)]);
        let found = |id: u8, name: &str, paired: bool| DiscoveredPeer {
            id: DeviceId([id; 32]),
            name: name.into(),
            addrs: Vec::new(),
            pairing_open: false,
            paired,
        };
        s.discovered = vec![
            found(MAC, "Mac", false),
            found(1, "Desktop PC", false),
            found(0xee, "Living-room PC", false),
            found(0xef, "Old laptop", true),
        ];
        let names: Vec<&str> = unpaired_discovered(&s)
            .iter()
            .map(|d| d.name.as_str())
            .collect();
        assert_eq!(names, ["Living-room PC"]);
    }

    #[test]
    fn settings_show_the_saved_value_and_flag_a_pending_restart() {
        let mut s = snapshot(Vec::new());
        s.saved = ServiceSettings {
            kvm: true,
            inject: false,
            discovery: true,
        };
        s.settings = ServiceSettings {
            kvm: false,
            inject: false,
            discovery: true,
        };
        let rows = settings_rows(&s, "windows");
        let (kvm, inject, discovery) = (&rows[0], &rows[1], &rows[2]);
        assert!(kvm.on && kvm.restart);
        assert_eq!(kvm.toggle().line(), "settings kvm off");
        // "Never let peers control" is on when injection is off.
        assert!(inject.on && !inject.restart);
        assert_eq!(inject.toggle().line(), "settings inject on");
        assert!(discovery.on && !discovery.restart);
        assert_eq!(discovery.toggle().line(), "settings discovery off");
    }

    #[test]
    fn virtual_displays_are_locked_without_a_display_host() {
        let mut s = snapshot(vec![peer(MAC, "Mac", true)]);
        s.running.display_host = false;
        let rows = permission_rows(&s, &s.peers[0], "windows");
        let extend = rows.iter().find(|r| r.what == Capability::Extend).unwrap();
        assert!(extend.locked);
        assert_eq!(extend.detail, "This device cannot create virtual displays");
        let menu = tray_menu(ServiceView::Connected(&s), "windows");
        let entry = find(submenu(&menu, "Mac ·"), "May add virtual displays");
        assert!(matches!(entry, Some(MenuEntry::Check { action: None, .. })));
    }

    #[test]
    fn last_ping_is_the_newest_line_for_that_device() {
        let id = DeviceId([MAC; 32]);
        let other = DeviceId([0xbb; 32]);
        let line = |text: String| EventLine {
            time_ms: 0,
            kind: wsf_core::control::LineKind::Network,
            text,
        };
        let lines = vec![
            line(format!("ping {} min/avg/max 1.00/2.00/3.00 ms", id.short())),
            line(format!("pong {} seq 1 2.10 ms", id.short())),
            line(format!("ping {} min/avg/max 2.00/2.50/3.00 ms", id.short())),
            line(format!(
                "ping {} min/avg/max 9.00/9.00/9.00 ms",
                other.short()
            )),
        ];
        assert_eq!(
            last_ping(&lines, &id),
            Some(format!("ping {} min/avg/max 2.00/2.50/3.00 ms", id.short()).as_str())
        );
        assert_eq!(last_ping(&lines[..2], &other), None);
        assert_eq!(
            ping_summary(&lines[2].text),
            "Last ping: 2.00 / 2.50 / 3.00 ms (min / avg / max)"
        );
        assert_eq!(
            ping_summary("ping failed: timed out"),
            "ping failed: timed out"
        );
    }
}
