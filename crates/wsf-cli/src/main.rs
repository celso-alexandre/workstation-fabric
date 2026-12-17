//! `wsf`: command-line front end and interactive test console.

use std::env;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{ArgAction, Parser, Subcommand};
use tokio::sync::{broadcast, mpsc};
use wsf_core::keymap::{FKeys, KeyMap, PRESETS, key_name, parse_key};
use wsf_core::kvm::{Ownership, Side};
use wsf_core::protocol::ScreenInfo;
use wsf_core::video::{
    DisplayHost, DisplayMode, DisplayTarget, DisplayViewer, StreamConfig, SyntheticHost,
    SyntheticViewer,
};
use wsf_core::{
    Capability, DEFAULT_PORT, DeviceId, DiscoveredPeer, DisplayRole, DisplayState, Identity, Node,
    NodeConfig, NodeEvent, PairedPeer, PendingPairing, TrustStore, discovery, lock_home,
};

/// How often the screen layout is re-read.
const SCREEN_POLL: Duration = Duration::from_secs(2);

#[derive(Parser)]
#[command(name = "wsf", version, about = "Workstation Fabric node")]
struct Cli {
    /// Node home directory. Default: WSF_HOME, else the platform data directory.
    #[arg(long, global = true)]
    home: Option<PathBuf>,
    /// More log output on stderr (-v info, -vv debug, -vvv trace). RUST_LOG overrides.
    #[arg(short, long, action = ArgAction::Count, global = true)]
    verbose: u8,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print this device's ID, name and home. Creates the identity if missing.
    Id,
    /// Browse the local network for other nodes.
    Discover {
        #[arg(long, default_value_t = 3)]
        secs: u64,
    },
    /// List paired devices.
    Peers,
    /// Remove a paired device while no node is running.
    Unpair {
        /// Device ID or a unique prefix of at least 6 characters.
        id: String,
    },
    /// Start the node and an interactive console on standard input.
    Run {
        #[arg(long, default_value_t = DEFAULT_PORT)]
        port: u16,
        /// IP address, or IP address and port, to bind. Default: [::] (dual stack).
        #[arg(long)]
        bind: Option<String>,
        /// Set the device name.
        #[arg(long)]
        name: Option<String>,
        /// Do not advertise or browse over mDNS.
        #[arg(long)]
        no_discovery: bool,
        /// Extra address to try for paired devices (repeatable).
        #[arg(long = "peer-addr")]
        peer_addrs: Vec<SocketAddr>,
        /// Capture the local keyboard and mouse to control peers (Windows
        /// and macOS for now). Without it nothing hooks local input.
        #[arg(long)]
        kvm: bool,
        /// Never let peers control this device, even with permission.
        #[arg(long)]
        no_inject: bool,
        /// Stream generated pictures and only count those of peers, instead
        /// of real displays and windows. Tests the connection between two
        /// devices that both run with it.
        #[arg(long)]
        test_display: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let default_filter = match cli.verbose {
        0 => "warn",
        1 => "info",
        2 => "debug",
        _ => "trace",
    };
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| default_filter.into()),
        )
        .init();
    let result = tokio::runtime::Runtime::new()
        .context("cannot start the async runtime")
        .and_then(|rt| {
            let result = rt.block_on(run(cli));
            // An adapter stuck in the OS must not keep the process alive.
            rt.shutdown_background();
            result
        });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<()> {
    let home = home_dir(cli.home)?;
    match cli.command {
        Command::Id => {
            let identity = Identity::load_or_create(&home)?;
            let name = wsf_core::device_name(&home, None)?;
            println!("id    {}", identity.id());
            println!("short {}", identity.id().short());
            println!("name  {name}");
            println!("home  {}", home.display());
        }
        Command::Discover { secs } => {
            let own = std::fs::read(home.join("identity.crt"))
                .ok()
                .map(|cert| DeviceId::from_cert(&cert));
            let trust = TrustStore::load(&home)?;
            let found =
                tokio::task::spawn_blocking(move || discovery::browse(Duration::from_secs(secs)))
                    .await??;
            if found.is_empty() {
                println!("no devices found");
            }
            for mut peer in found {
                peer.paired = trust.contains(peer.id);
                let own = if Some(peer.id) == own {
                    " (this device)"
                } else {
                    ""
                };
                println!("{}{own}", describe_discovered(&peer));
            }
        }
        Command::Peers => {
            let trust = TrustStore::load(&home)?;
            if trust.peers().is_empty() {
                println!("no paired devices");
            }
            for p in trust.peers() {
                println!("{} {} last {}", p.id, p.name, list(&p.addrs));
            }
        }
        Command::Unpair { id } => {
            let _lock = lock_home(&home).map_err(|e| match e {
                wsf_core::Error::AlreadyRunning(_) => {
                    anyhow::anyhow!("{e}; use `unpair` in its console instead")
                }
                e => e.into(),
            })?;
            let mut trust = TrustStore::load(&home)?;
            let id = trust.resolve_prefix(&id)?;
            trust.remove(id)?;
            println!("unpaired {}", id.short());
        }
        Command::Run {
            port,
            bind,
            name,
            no_discovery,
            peer_addrs,
            kvm,
            no_inject,
            test_display,
        } => {
            // Fail before any permission dialog if a node already runs on
            // this home. Node::start takes the lock for real below.
            drop(lock_home(&home)?);
            report_permissions();
            let injector = if no_inject {
                None
            } else {
                wsf_platform::injector(&home)
                    .inspect_err(|e| println!("peers cannot control this device: {e}"))
                    .ok()
            };
            let (display_host, display_viewer) = display_adapters(&home, test_display);
            let clipboard = wsf_platform::clipboard()
                .inspect_err(|e| println!("the clipboard cannot be shared: {e}"))
                .ok();
            let displays = display_host.is_some() || display_viewer.is_some();
            let needs_screens = kvm || injector.is_some() || displays;
            let cfg = NodeConfig {
                bind: bind_addr(bind.as_deref(), port)?,
                device_name: name,
                discovery: !no_discovery,
                manual_addrs: peer_addrs,
                injector,
                display_host,
                display_viewer,
                clipboard,
                ..NodeConfig::new(home)
            };
            let node = Arc::new(Node::start(cfg).await?);
            let poll =
                needs_screens.then(|| tokio::spawn(poll_screens(node.clone(), test_display)));
            let capture = if kvm { start_capture(&node) } else { None };
            let awake = tokio::spawn(keep_awake(node.clone()));
            console(node).await;
            awake.abort();
            if let Some(poll) = poll {
                poll.abort();
            }
            if let Some(capture) = capture {
                let dropped = capture.stop();
                if dropped > 0 {
                    println!("input capture dropped {dropped} events (queue full)");
                }
            }
        }
    }
    Ok(())
}

type DisplayAdapters = (Option<Box<dyn DisplayHost>>, Option<Box<dyn DisplayViewer>>);

/// The two ends of display streaming, or a line for each that is missing.
fn display_adapters(home: &std::path::Path, test: bool) -> DisplayAdapters {
    if test {
        println!("test displays: generated pictures, nothing of this screen is sent or shown");
        return (
            Some(Box::new(SyntheticHost::default())),
            Some(Box::new(SyntheticViewer::default())),
        );
    }
    let host = wsf_platform::display_host(home)
        .inspect_err(|e| println!("peers cannot view or extend this device: {e}"));
    let viewer = wsf_platform::display_viewer()
        .inspect_err(|e| println!("this device cannot show displays of peers: {e}"));
    (host.ok(), viewer.ok())
}

/// Announces this device's screens and re-reads them periodically. `test`: a
/// device without a screen gets a made-up one.
// ponytail: polling; a display-change notification if the delay matters.
async fn poll_screens(node: Arc<Node>, test: bool) {
    let mut tick = tokio::time::interval(SCREEN_POLL);
    loop {
        tick.tick().await;
        let problem = match wsf_platform::screens() {
            Ok(screens) if !screens.is_empty() || !test => {
                node.set_local_screens(screens);
                continue;
            }
            Ok(_) => "no screen".to_string(),
            Err(e) => e.to_string(),
        };
        println!("cannot read the screen layout: {problem}");
        if test {
            println!("using a made-up screen of 1920x1080");
            node.set_local_screens(vec![ScreenInfo {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
                scale_milli: 1000,
                primary: true,
            }]);
        }
        return;
    }
}

/// Keeps the screen saver and the display timeout away while a display stream
/// runs here, as viewer or source, or while a device is controlled.
// ponytail: polled once a second; node events if the delay matters.
async fn keep_awake(node: Arc<Node>) {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut held = None;
    let mut warned = false;
    loop {
        tick.tick().await;
        let streaming = node
            .displays()
            .iter()
            .any(|d| d.state == DisplayState::Running);
        let busy = streaming || node.ownership() != Ownership::Local;
        if !busy {
            held = None;
        } else if held.is_none() {
            match wsf_platform::keep_awake(KEEP_AWAKE_REASON) {
                Ok(guard) => held = Some(guard),
                Err(e) if !warned => {
                    println!("cannot keep the display awake: {e}");
                    warned = true;
                }
                Err(_) => {}
            }
        }
    }
}

/// What the OS shows as the reason, for example in `powercfg /requests`.
const KEEP_AWAKE_REASON: &str =
    "Workstation Fabric is showing or streaming a display, or a device is controlled";

/// Prints OS permissions the adapters lack (macOS and Linux).
fn report_permissions() {
    let missing: Vec<_> = wsf_platform::permissions()
        .into_iter()
        .filter(|p| !p.granted)
        .collect();
    if missing.is_empty() {
        return;
    }
    for p in &missing {
        println!(
            "permission missing: {}, needed for {}",
            p.name, p.needed_for
        );
    }
    let help = if cfg!(target_os = "macos") {
        MACOS_PERMISSION_HELP
    } else {
        LINUX_PERMISSION_HELP
    };
    println!("{help}");
}

const MACOS_PERMISSION_HELP: &str = "\
grant them in System Settings > Privacy & Security, to the app macOS names
(the terminal app when wsf runs in a terminal), then restart wsf:
- Input Monitoring: its own list on every version.
- Post Event: under Accessibility on macOS 26 and earlier, Device Control and
  Data Access on 27.0 to 27.2, System & App Protection Override on 27.3 and
  later. On 27.3 there may be no prompt: add the app with +, accept each
  warning, and expect a menu bar indicator while wsf runs.
- Screen & System Audio Recording (Screen Recording before macOS 15): its own
  list. Since macOS 15 it must be confirmed again about once a month. macOS 27
  may list the app under Remote Desktop instead; wsf cannot check that, so
  ignore this line if peers see the display.
- Paste from Other Apps (macOS 15.4 and later): set the app to Allow, or a
  shared clipboard may ask at every copy. Only matters with
  `allow <peer> clipboard`.";

const LINUX_PERMISSION_HELP: &str = "\
peers can control this device in a GNOME 45+ or KDE Plasma 6.1+ Wayland
session (xdg-desktop-portal with its GNOME or KDE backend; a dialog asks once
per login, or never again where the desktop keeps the grant) or in an X11
session (XTEST). Hyprland, Sway and other wlroots compositors lack the
RemoteDesktop portal and are not supported yet.
Peers can view its screens and extend its desktop in a Wayland session with the
ScreenCast portal and PipeWire (libpipewire-0.3). The desktop asks once per
screen or virtual display. An NVIDIA GPU encodes through NVENC
(libnvidia-encode and libcuda, part of NVIDIA's proprietary driver), an AMD or
Intel GPU through VA-API (libva, libva-drm and the Mesa or Intel driver). If
/dev/dri/renderD* cannot be opened for VA-API, add your user to the `render`
group and log in again.";

/// Starts local input capture, or explains why it is unavailable.
fn start_capture(node: &Node) -> Option<wsf_platform::Capture> {
    match wsf_platform::Capture::start(node.suppression()) {
        Ok((capture, events)) => {
            node.attach_capture(events, |x, y| {
                if let Err(e) = wsf_platform::warp_cursor(x, y) {
                    tracing::debug!("cannot move the cursor: {e}");
                }
            });
            let hotkey = if cfg!(target_os = "macos") {
                "Control+Option+Shift+F12 (with Fn on laptop keyboards)"
            } else {
                "Ctrl+Alt+Shift+F12"
            };
            println!("input capture on; emergency release: {hotkey}");
            Some(capture)
        }
        Err(e) => {
            println!("input capture unavailable, continuing without it: {e}");
            None
        }
    }
}

fn home_dir(arg: Option<PathBuf>) -> Result<PathBuf> {
    let non_empty = |key| {
        env::var_os(key)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if let Some(home) = arg.or_else(|| non_empty("WSF_HOME")) {
        return Ok(home);
    }
    let base = if cfg!(windows) {
        non_empty("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        non_empty("HOME").map(|h| h.join("Library/Application Support"))
    } else {
        non_empty("XDG_DATA_HOME").or_else(|| non_empty("HOME").map(|h| h.join(".local/share")))
    };
    base.map(|b| b.join("workstation-fabric"))
        .context("cannot find a data directory; pass --home or set WSF_HOME")
}

fn bind_addr(bind: Option<&str>, port: u16) -> Result<SocketAddr> {
    let Some(bind) = bind else {
        let mut addr = NodeConfig::new(PathBuf::new()).bind;
        addr.set_port(port);
        return Ok(addr);
    };
    if let Ok(addr) = bind.parse::<SocketAddr>() {
        return Ok(addr);
    }
    let ip: IpAddr = bind
        .parse()
        .with_context(|| format!("invalid --bind address {bind:?}"))?;
    Ok(SocketAddr::new(ip, port))
}

fn list<T: ToString>(items: &[T]) -> String {
    if items.is_empty() {
        return "-".into();
    }
    items
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

fn describe_screen(s: &ScreenInfo) -> String {
    let (w, h, percent) = (s.width, s.height, s.scale_milli / 10);
    let primary = if s.primary { "*" } else { "" };
    format!("{w}x{h}{:+}{:+}@{percent}%{primary}", s.x, s.y)
}

/// Numbered as `view` takes them.
fn describe_screens(screens: &[ScreenInfo]) -> String {
    if screens.is_empty() {
        return "none".into();
    }
    screens
        .iter()
        .enumerate()
        .map(|(i, s)| format!("{}: {}", i + 1, describe_screen(s)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Short ID and name of a device.
fn describe_peer(node: &Node, id: DeviceId) -> String {
    let peer = node.peers().into_iter().find(|p| p.peer.id == id);
    let name = peer.map(|p| p.peer.name).unwrap_or_default();
    format!("{} {name}", id.short())
}

fn describe_ownership(node: &Node) -> String {
    match node.ownership() {
        Ownership::Local => "local".into(),
        Ownership::Controlling { peer, .. } => {
            format!("controlling {}", describe_peer(node, peer))
        }
        Ownership::ControlledBy { peer, .. } => {
            format!("controlled by {}", describe_peer(node, peer))
        }
    }
}

fn describe_permissions(peer: &PairedPeer) -> String {
    let word = |allowed| if allowed { "allowed" } else { "denied" };
    format!(
        "control {} view {} extend {} clipboard {}",
        word(peer.allow_control),
        word(peer.allow_view),
        word(peer.allow_extend),
        word(peer.allow_clipboard)
    )
}

fn describe_target(target: &DisplayTarget) -> &'static str {
    match target {
        DisplayTarget::Virtual(_) => "a virtual display",
        DisplayTarget::Screen(_) => "a screen",
    }
}

fn describe_config(config: &StreamConfig) -> String {
    let m = &config.mode;
    format!(
        "{}x{} at {} Hz, {:?} {:?}",
        m.width,
        m.height,
        f64::from(m.refresh_mhz) / 1000.0,
        config.codec,
        config.chroma
    )
}

/// `WxH`, then optionally `@Hz`, then optionally `x2` for a HiDPI display.
fn parse_mode(text: &str) -> Result<DisplayMode> {
    let (rest, scale_milli) = match text.strip_suffix("x2") {
        Some(rest) if rest.contains('x') => (rest, 2000),
        _ => (text, 1000),
    };
    let (size, hz) = rest.split_once('@').unwrap_or((rest, "60"));
    let mode = size.split_once('x').and_then(|(width, height)| {
        Some(DisplayMode {
            width: width.parse().ok()?,
            height: height.parse().ok()?,
            refresh_mhz: (hz.parse::<f64>().ok()? * 1000.0).round() as u32,
            scale_milli,
        })
    });
    mode.filter(DisplayMode::is_valid).with_context(|| {
        format!("invalid display mode {text:?}; use WxH[@Hz][x2], for example 2560x1440@60")
    })
}

/// Screen `number` of a list, counted from 1 as `screens` prints it.
fn screen_number(screens: &[ScreenInfo], number: &str) -> Result<ScreenInfo> {
    let index = number.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
    let screen = index.and_then(|i| screens.get(i)).copied();
    screen.with_context(|| format!("no screen {number}; see `screens`"))
}

/// `view <id-prefix> on <n>`, followed by `what` to show there.
fn view(node: &Node, prefix: &str, number: &str, what: &[&str]) -> Result<()> {
    let peer = node.resolve(prefix)?;
    let (local, peers) = node.screens();
    let monitor = screen_number(&local, number)?;
    let target = match what {
        [] => DisplayTarget::Virtual(DisplayMode {
            width: monitor.width,
            height: monitor.height,
            refresh_mhz: 60_000,
            scale_milli: 1000,
        }),
        ["screen", number] => {
            let screens = peers.into_iter().find(|(id, _)| *id == peer);
            let screens = screens.map(|(_, screens)| screens).unwrap_or_default();
            DisplayTarget::Screen(screen_number(&screens, number)?)
        }
        [mode] => DisplayTarget::Virtual(parse_mode(mode)?),
        _ => bail!("usage: view <id-prefix> on <n> [WxH[@Hz][x2] | screen <k>]"),
    };
    Ok(node.view(peer, monitor, target)?)
}

/// The key map for keys sent to `id`: keys pressed in this device's names,
/// what goes out in the peer's (W3C names while it is offline).
fn print_keymap(node: &Node, id: DeviceId) {
    let peer = describe_peer(node, id);
    let Some(map) = node.keymap(id) else {
        println!("no key map for {peer}: all keys unchanged");
        return;
    };
    let status = node.peers().into_iter().find(|p| p.peer.id == id);
    let os = status.and_then(|p| p.session).map(|s| s.platform.os);
    println!("key map for {peer}:");
    for (from, to) in map.entries() {
        let from = key_name(from, Some(env::consts::OS));
        println!("  {from} -> {}", key_name(to, os.as_deref()));
    }
    let fkeys = match map.fkeys {
        FKeys::Plain => "plain",
        FKeys::Mac => "mac (F1 to F12 send the Mac's functions, F5 and F6 stay plain)",
    };
    println!("  fkeys {fkeys}");
    println!("  all other keys unchanged");
}

/// `keymap [presets | <id-prefix> [...]]`
fn keymap(node: &Node, args: &[&str]) -> Result<()> {
    let (prefix, change) = match args {
        [] => {
            let peers = node.peers().into_iter();
            let maps: Vec<_> = peers
                .filter_map(|p| Some((node.keymap(p.peer.id)?, p.peer)))
                .collect();
            if maps.is_empty() {
                println!("no key maps: keys go out unchanged");
            }
            for (map, peer) in maps {
                let count = map.entries().count();
                let (id, name, fkeys) = (peer.id.short(), peer.name, map.fkeys);
                println!("{id} {name} {count} keys changed, fkeys {fkeys}");
            }
            return Ok(());
        }
        ["presets"] => {
            for (name, about) in PRESETS {
                println!("{name:<18} {about}");
            }
            return Ok(());
        }
        [prefix, change @ ..] => (prefix, change),
    };
    let id = node.resolve(prefix)?;
    if change.is_empty() {
        print_keymap(node, id);
        return Ok(());
    }
    let mut map = node.keymap(id).unwrap_or_default();
    match change {
        ["use", presets @ ..] if !presets.is_empty() => map = KeyMap::presets(presets)?,
        ["set", from, to] => map.set(parse_key(from)?, parse_key(to)?)?,
        ["unset", key] => map.unset(parse_key(key)?),
        ["fkeys", fkeys] => map.fkeys = fkeys.parse()?,
        ["clear"] => map = KeyMap::default(),
        _ => bail!(
            "usage: keymap <id-prefix> [use <preset>... | set <key> <key> | unset <key> | fkeys plain|mac | clear]"
        ),
    }
    node.set_keymap(id, Some(map))?;
    print_keymap(node, id);
    Ok(())
}

fn print_displays(node: &Node) {
    let displays = node.displays();
    if displays.is_empty() {
        println!("no displays");
    }
    for d in displays {
        let peer = describe_peer(node, d.peer);
        let target = describe_target(&d.target);
        let place = d.screen.map_or("-".into(), |s| describe_screen(&s));
        let config = d.config.map(|c| format!(", {}", describe_config(&c)));
        let state = format!("{}{}", d.state, config.unwrap_or_default());
        match d.role {
            DisplayRole::Viewer => println!("{target} of {peer} on screen {place}: {state}"),
            DisplayRole::Source => {
                println!("{target} of this device ({place}) viewed by {peer}: {state}");
            }
        }
        for line in d.stats.map(|s| s.to_string()).unwrap_or_default().lines() {
            println!("  {line}");
        }
    }
}

fn describe_discovered(d: &DiscoveredPeer) -> String {
    let mut line = format!("{} {} {}", d.id.short(), d.name, list(&d.addrs));
    if d.paired {
        line.push_str(" paired");
    }
    if d.pairing_open {
        line.push_str(" pairing-open");
    }
    line
}

const HELP: &str = "commands:
  status                    this device
  peers                     paired devices and sessions
  discovered                devices seen on the network
  pair <id-prefix|host:port>  pair with a device that has its window open
  accept [secs]             open the pairing window (default 120 s)
  unpair <id-prefix>        remove a paired device
  ping <id-prefix> [count]  measure round-trip time
  allow <id-prefix> [control|view|extend|clipboard]  let the device control
                            this keyboard and mouse (default), view the
                            screens, add virtual displays and view those, or
                            share the clipboard (plain text, both ways, only
                            while the device allows this one too)
  deny <id-prefix> [control|view|extend|clipboard]  withdraw that (takes effect
                            at once)
  place <id-prefix> left|right|above|below  where the device sits
  unplace <id-prefix>       remove the placement
  keymap                    devices with a key map for the keys sent to them
  keymap presets            the ready-made maps
  keymap <id-prefix>        show the key map for keys sent to the device
  keymap <id-prefix> use <preset> [preset...]  replace it with presets, merged
                            in order
  keymap <id-prefix> set <key> <key>  send the second key for the first
                            (names such as KeyA, F4, left-ctrl, right-cmd,
                            mission-control)
  keymap <id-prefix> unset <key>  send that key unchanged again
  keymap <id-prefix> fkeys plain|mac  F1 to F12 as F keys or Mac functions
  keymap <id-prefix> clear  remove the key map
                            key map changes apply from the next control
  control <id-prefix>       control the device (needs its permission)
  stop                      stop controlling
  release                   end the control of this device by a peer
  view <id-prefix> on <n> [WxH[@Hz][x2]]  show a new virtual display of the
                            device on local screen n, by default of its size at
                            60 Hz; x2: HiDPI (needs its `extend` permission)
  view <id-prefix> on <n> screen <k>  show its screen k (needs `view`)
  unview <n>                show nothing on local screen n any more
  displays                  displays shown here and viewed by peers
  screens                   local and peers' screens
  quit                      shut down
emergency release while controlling: Ctrl+Alt+Shift+F12";

/// Messages from background tasks to the console loop.
enum Msg {
    Line(String),
    Prompt(PendingPairing),
}

async fn console(node: Arc<Node>) {
    println!("listening {}", node.local_addr());
    println!("id {} {}", node.id(), node.name());
    println!("type `help` for commands");
    let mut events = node.subscribe();
    let (tx, mut rx) = mpsc::channel::<Msg>(16);

    // A plain thread, so a blocked stdin read never delays shutdown.
    // End of input leaves the node running until Ctrl+C.
    let stdin_tx = tx.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let Ok(line) = line else { break };
            if stdin_tx.blocking_send(Msg::Line(line)).is_err() {
                break;
            }
        }
    });

    let mut pending: Option<PendingPairing> = None;
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            Some(msg) = rx.recv() => match msg {
                Msg::Line(line) => {
                    if let Some(p) = pending.take() {
                        let accept = matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes");
                        tokio::spawn(async move {
                            match p.decide(accept).await {
                                Ok(peer) => println!("pairing succeeded with {} {}", peer.id.short(), peer.name),
                                Err(e) => println!("pairing failed: {e}"),
                            }
                        });
                    } else if !command(&node, line.trim(), &tx).await {
                        break;
                    }
                }
                Msg::Prompt(p) => {
                    println!(
                        "code {} for {} {} ({}): does it match the other device? [y/N]",
                        p.code(),
                        p.peer_id().short(),
                        p.peer_name(),
                        p.peer_platform()
                    );
                    // A newer request replaces an unanswered one, which is rejected.
                    pending = Some(p);
                }
            },
            event = events.recv() => match event {
                Ok(event) => print_event(&node, &event),
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break,
            },
        }
    }
    println!("shutting down");
    drop(pending);
    node.shutdown().await;
    println!("stopped");
}

fn print_event(node: &Node, event: &NodeEvent) {
    match event {
        NodeEvent::Discovered(d) => println!("discovered {}", describe_discovered(d)),
        NodeEvent::DiscoveryLost { id } => println!("lost {}", id.short()),
        NodeEvent::Connected { id, name, addr } => {
            println!("connected {} {name} {addr}", id.short())
        }
        NodeEvent::Disconnected { id, reason } => println!("disconnected {} {reason}", id.short()),
        NodeEvent::Paired { id, name } => println!("paired {} {name}", id.short()),
        NodeEvent::Unpaired { id, by_peer } => {
            let by = if *by_peer { " by peer" } else { "" };
            println!("unpaired {}{by}", id.short());
        }
        NodeEvent::PairingWindow { open } => {
            println!("pairing window {}", if *open { "open" } else { "closed" });
        }
        NodeEvent::PeerScreens { id, screens } => {
            println!("screens {} {}", id.short(), describe_screens(screens));
        }
        NodeEvent::ControlStarted { id, role } => {
            println!("control started {} ({role})", id.short());
        }
        NodeEvent::ControlEnded { id, reason, .. } => {
            println!("control ended {} {reason}", id.short());
        }
        NodeEvent::DisplayStarted {
            id,
            role,
            config,
            target,
            ..
        } => {
            let peer = describe_peer(node, *id);
            let (target, config) = (describe_target(target), describe_config(config));
            match role {
                DisplayRole::Source => {
                    println!("{peer} is viewing {target} of this device ({config})");
                }
                DisplayRole::Viewer => println!("showing {target} of {peer} ({config})"),
            }
        }
        NodeEvent::DisplayEnded {
            id, role, reason, ..
        } => {
            let peer = describe_peer(node, *id);
            match role {
                DisplayRole::Source => {
                    println!("{peer} stopped viewing a display of this device: {reason}");
                }
                DisplayRole::Viewer => println!("not showing a display of {peer}: {reason}"),
            }
        }
        NodeEvent::Clipboard { id, shared } => {
            let peer = describe_peer(node, *id);
            if *shared {
                println!("clipboard shared with {peer}");
            } else {
                println!("clipboard no longer shared with {peer}");
            }
        }
    }
}

/// Runs one console command. Returns `false` to quit.
async fn command(node: &Arc<Node>, line: &str, tx: &mpsc::Sender<Msg>) -> bool {
    let mut words = line.split_whitespace();
    let Some(cmd) = words.next() else { return true };
    let args: Vec<&str> = words.collect();
    let result: Result<()> = match (cmd, args.as_slice()) {
        ("help", _) => {
            println!("{HELP}");
            Ok(())
        }
        ("quit" | "exit", _) => return false,
        ("status", _) => {
            println!("id {} {}", node.id(), node.name());
            println!("listening {}", node.local_addr());
            println!("platform {}", node.platform());
            Ok(())
        }
        ("peers", _) => {
            let peers = node.peers();
            if peers.is_empty() {
                println!("no paired devices");
            }
            for p in peers {
                let kvm = format!(
                    "{}{} placed {}",
                    describe_permissions(&p.peer),
                    if p.clipboard_shared {
                        " (shared now)"
                    } else {
                        ""
                    },
                    p.placement.map_or("-".into(), |s| s.to_string())
                );
                match p.session {
                    Some(s) => println!(
                        "{} {} connected {} rtt {:.1} ms {} dialed by {} {kvm}",
                        p.peer.id.short(),
                        p.peer.name,
                        s.addr,
                        s.rtt.as_secs_f64() * 1000.0,
                        s.platform,
                        if s.dialed_by_self { "us" } else { "peer" }
                    ),
                    None => println!(
                        "{} {} offline last {} {kvm}",
                        p.peer.id.short(),
                        p.peer.name,
                        list(&p.peer.addrs)
                    ),
                }
            }
            println!("input {}", describe_ownership(node));
            Ok(())
        }
        ("discovered", _) => {
            let found = node.discovered();
            if found.is_empty() {
                println!("no devices discovered");
            }
            for d in found {
                println!("{}", describe_discovered(&d));
            }
            Ok(())
        }
        ("pair", [target]) => match pair_addr(node, target).await {
            Ok((addr, expected)) => {
                println!("pairing with {addr}");
                let (node, tx) = (node.clone(), tx.clone());
                tokio::spawn(async move {
                    match node.pair_with(addr).await {
                        // Dropping the pending pairing rejects it.
                        Ok(p) if expected.is_some_and(|id| id != p.peer_id()) => println!(
                            "pairing failed: {addr} is {}, not the requested device",
                            p.peer_id().short()
                        ),
                        Ok(p) => {
                            let _ = tx.send(Msg::Prompt(p)).await;
                        }
                        Err(e) => println!("pairing failed: {e}"),
                    }
                });
                Ok(())
            }
            Err(e) => Err(e),
        },
        ("accept", [] | [_]) => match args.first().map_or(Ok(120), |s| s.parse::<u64>()) {
            Ok(secs) => {
                let (node, tx) = (node.clone(), tx.clone());
                tokio::spawn(async move {
                    match node.accept_pairing(Duration::from_secs(secs)).await {
                        Ok(p) => {
                            let _ = tx.send(Msg::Prompt(p)).await;
                        }
                        Err(e) => println!("pairing failed: {e}"),
                    }
                });
                Ok(())
            }
            Err(_) => Err(anyhow::anyhow!("usage: accept [secs]")),
        },
        ("unpair", [prefix]) => match node.resolve(prefix) {
            Ok(id) => {
                let node = node.clone();
                tokio::spawn(async move {
                    if let Err(e) = node.unpair(id).await {
                        println!("error: {e}");
                    }
                });
                Ok(())
            }
            Err(e) => Err(e.into()),
        },
        ("ping", [prefix] | [prefix, _]) => {
            let count = args.get(1).map_or(Ok(4), |s| s.parse::<u32>());
            match (node.resolve(prefix), count) {
                (Ok(id), Ok(count)) => {
                    let node = node.clone();
                    tokio::spawn(async move { ping(&node, id, count).await });
                    Ok(())
                }
                (Err(e), _) => Err(e.into()),
                (_, Err(_)) => Err(anyhow::anyhow!("usage: ping <id-prefix> [count]")),
            }
        }
        ("allow" | "deny", [prefix] | [prefix, _]) => args
            .get(1)
            .map_or(Ok(Capability::Control), |what| what.parse())
            .and_then(|what| {
                node.set_allow(node.resolve(prefix)?, what, cmd == "allow")?;
                if what == Capability::Clipboard && cmd == "allow" && !node.has_clipboard() {
                    println!("this device has no clipboard adapter: nothing is shared");
                }
                Ok(())
            })
            .map_err(Into::into),
        ("place", [prefix, side]) => side
            .parse::<Side>()
            .and_then(|side| node.place(node.resolve(prefix)?, Some(side)))
            .map_err(Into::into),
        ("keymap", args) => keymap(node, args),
        ("unplace", [prefix]) => node
            .resolve(prefix)
            .and_then(|id| node.place(id, None))
            .map_err(Into::into),
        ("control", [prefix]) => node
            .resolve(prefix)
            .and_then(|id| node.control(id))
            .map_err(Into::into),
        ("stop", []) => node.stop_control().map_err(Into::into),
        ("release", []) => node.release().map_err(Into::into),
        ("view", [prefix, "on", number, what @ ..]) => view(node, prefix, number, what),
        ("unview", [number]) => screen_number(&node.screens().0, number)
            .and_then(|monitor| node.unview(&monitor).map_err(Into::into)),
        ("displays", []) => {
            print_displays(node);
            Ok(())
        }
        ("screens", []) => {
            let (local, peers) = node.screens();
            println!("local {}", describe_screens(&local));
            for (id, screens) in peers {
                println!("{} {}", id.short(), describe_screens(&screens));
            }
            Ok(())
        }
        _ => Err(anyhow::anyhow!("unknown command or arguments; type `help`")),
    };
    if let Err(e) = result {
        println!("error: {e:#}");
    }
    true
}

async fn ping(node: &Node, id: DeviceId, count: u32) {
    match node.ping(id, count).await {
        Ok(rtts) if !rtts.is_empty() => {
            let ms: Vec<f64> = rtts.iter().map(|d| d.as_secs_f64() * 1000.0).collect();
            for (i, v) in ms.iter().enumerate() {
                println!("pong {} seq {} {v:.2} ms", id.short(), i + 1);
            }
            let min = ms.iter().copied().fold(f64::INFINITY, f64::min);
            let max = ms.iter().copied().fold(0.0, f64::max);
            let avg = ms.iter().sum::<f64>() / ms.len() as f64;
            println!(
                "ping {} min/avg/max {min:.2}/{avg:.2}/{max:.2} ms",
                id.short()
            );
        }
        Ok(_) => println!("ping {}: no replies requested", id.short()),
        Err(e) => println!("ping failed: {e}"),
    }
}

/// `host:port`, or the prefix of a discovered device's ID together with the
/// full ID the device reached must have.
async fn pair_addr(node: &Node, target: &str) -> Result<(SocketAddr, Option<DeviceId>)> {
    if let Ok(addr) = target.parse() {
        return Ok((addr, None));
    }
    if target.contains(':') {
        let addr = tokio::net::lookup_host(target)
            .await?
            .next()
            .with_context(|| format!("cannot resolve {target}"))?;
        return Ok((addr, None));
    }
    let id = node.resolve(target)?;
    let Some(addr) = node
        .discovered()
        .into_iter()
        .find(|d| d.id == id)
        .and_then(|d| d.addrs.first().copied())
    else {
        bail!("no address known for {}; use host:port", id.short());
    };
    Ok((addr, Some(id)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_modes() {
        let parse = |text| {
            let mode = parse_mode(text).ok()?;
            Some((mode.width, mode.height, mode.refresh_mhz, mode.scale_milli))
        };
        for (text, mode) in [
            ("2560x1440", (2560, 1440, 60_000, 1000)),
            ("2560x1440@165", (2560, 1440, 165_000, 1000)),
            ("1920x1080@59.94", (1920, 1080, 59_940, 1000)),
            ("5120x2880x2", (5120, 2880, 60_000, 2000)),
            ("5120x2880@120x2", (5120, 2880, 120_000, 2000)),
            ("640x2", (640, 2, 60_000, 1000)),
        ] {
            assert_eq!(parse(text), Some(mode), "{text}");
        }
        for text in [
            "",
            "2560",
            "0x100",
            "2560x1440@",
            "100x100@0",
            "1x1x3",
            "axb",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
    }

    #[test]
    fn bind_addr_honours_port_and_bind() {
        assert_eq!(bind_addr(None, 47811).unwrap().port(), 47811);
        assert_eq!(
            bind_addr(Some("127.0.0.1"), 5000).unwrap(),
            "127.0.0.1:5000".parse().unwrap()
        );
        assert_eq!(
            bind_addr(Some("127.0.0.1:6000"), 5000).unwrap(),
            "127.0.0.1:6000".parse().unwrap()
        );
        assert!(bind_addr(Some("nonsense"), 5000).is_err());
    }
}
