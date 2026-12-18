//! The console grammar: one command line in, the text it prints out. `wsf run`
//! calls it for standard input, the service for `Run` requests of its clients.

use std::env;
use std::fmt::Write;
use std::net::SocketAddr;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use wsf_core::control::{LineKind, PairingPrompt, ServiceSettings};
use wsf_core::keymap::{FKeys, KeyMap, PRESETS, key_name, parse_key};
use wsf_core::kvm::{Ownership, Side};
use wsf_core::protocol::ScreenInfo;
use wsf_core::video::{DisplayMode, DisplayTarget, StreamConfig};
use wsf_core::{Capability, DeviceId, DiscoveredPeer, DisplayRole, Node, NodeEvent, PairedPeer};

use crate::service::Service;

/// Appends a line; writing to a `String` cannot fail.
macro_rules! say {
    ($out:expr, $($arg:tt)*) => {{
        let _ = writeln!($out, $($arg)*);
    }};
}

pub fn list<T: ToString>(items: &[T]) -> String {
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

pub fn describe_config(config: &StreamConfig) -> String {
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

pub fn describe_discovered(d: &DiscoveredPeer) -> String {
    let mut line = format!("{} {} {}", d.id.short(), d.name, list(&d.addrs));
    if d.paired {
        line.push_str(" paired");
    }
    if d.pairing_open {
        line.push_str(" pairing-open");
    }
    line
}

fn describe_settings(s: &ServiceSettings) -> String {
    let word = |on| if on { "on" } else { "off" };
    format!(
        "kvm {}, inject {}, discovery {}",
        word(s.kvm),
        word(s.inject),
        word(s.discovery)
    )
}

/// The line that asks the user to compare the code.
pub fn prompt_line(p: &PairingPrompt) -> String {
    format!(
        "code {} for {} {} ({}): does it match the other device? [y/N]",
        p.code,
        p.peer.short(),
        p.name,
        p.platform
    )
}

/// The line printed for a node event, and its kind.
pub fn describe_event(node: &Node, event: &NodeEvent) -> (LineKind, String) {
    use LineKind::*;
    match event {
        NodeEvent::Discovered(d) => (Network, format!("discovered {}", describe_discovered(d))),
        NodeEvent::DiscoveryLost { id } => (Network, format!("lost {}", id.short())),
        NodeEvent::Connected { id, name, addr } => {
            (Network, format!("connected {} {name} {addr}", id.short()))
        }
        NodeEvent::Disconnected { id, reason } => {
            (Network, format!("disconnected {} {reason}", id.short()))
        }
        NodeEvent::Paired { id, name } => (Pairing, format!("paired {} {name}", id.short())),
        NodeEvent::Unpaired { id, by_peer } => {
            let by = if *by_peer { " by peer" } else { "" };
            (Pairing, format!("unpaired {}{by}", id.short()))
        }
        NodeEvent::PairingWindow { open } => {
            let open = if *open { "open" } else { "closed" };
            (Pairing, format!("pairing window {open}"))
        }
        NodeEvent::PeerScreens { id, screens } => (
            Displays,
            format!("screens {} {}", id.short(), describe_screens(screens)),
        ),
        NodeEvent::ControlStarted { id, role } => {
            (Control, format!("control started {} ({role})", id.short()))
        }
        NodeEvent::ControlEnded { id, reason, .. } => {
            (Control, format!("control ended {} {reason}", id.short()))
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
            let text = match role {
                DisplayRole::Source => {
                    format!("{peer} is viewing {target} of this device ({config})")
                }
                DisplayRole::Viewer => format!("showing {target} of {peer} ({config})"),
            };
            (Displays, text)
        }
        NodeEvent::DisplayEnded {
            id, role, reason, ..
        } => {
            let peer = describe_peer(node, *id);
            let text = match role {
                DisplayRole::Source => {
                    format!("{peer} stopped viewing a display of this device: {reason}")
                }
                DisplayRole::Viewer => format!("not showing a display of {peer}: {reason}"),
            };
            (Displays, text)
        }
        NodeEvent::Clipboard { id, shared } => {
            let peer = describe_peer(node, *id);
            let text = if *shared {
                format!("clipboard shared with {peer}")
            } else {
                format!("clipboard no longer shared with {peer}")
            };
            (Clipboard, text)
        }
    }
}

/// `WxH`, then optionally `@Hz`, then optionally `x2` for a HiDPI display.
pub fn parse_mode(text: &str) -> Result<DisplayMode> {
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

/// The peer's OS while it is connected, for key names.
pub fn peer_os(node: &Node, id: DeviceId) -> Option<String> {
    let status = node.peers().into_iter().find(|p| p.peer.id == id);
    status.and_then(|p| p.session).map(|s| s.platform.os)
}

/// The key map for keys sent to `id`: keys pressed in this device's names,
/// what goes out in the peer's (W3C names while it is offline).
fn print_keymap(out: &mut String, node: &Node, id: DeviceId) {
    let peer = describe_peer(node, id);
    let Some(map) = node.keymap(id) else {
        say!(out, "no key map for {peer}: all keys unchanged");
        return;
    };
    let os = peer_os(node, id);
    say!(out, "key map for {peer}:");
    for (from, to) in map.entries() {
        let from = key_name(from, Some(env::consts::OS));
        say!(out, "  {from} -> {}", key_name(to, os.as_deref()));
    }
    let fkeys = match map.fkeys {
        FKeys::Plain => "plain",
        FKeys::Mac => "mac (F1 to F12 send the Mac's top-row functions)",
    };
    say!(out, "  fkeys {fkeys}");
    say!(out, "  all other keys unchanged");
}

/// `keymap [presets | <id-prefix> [...]]`
fn keymap(out: &mut String, node: &Node, args: &[&str]) -> Result<()> {
    let (prefix, change) = match args {
        [] => {
            let peers = node.peers().into_iter();
            let maps: Vec<_> = peers
                .filter_map(|p| Some((node.keymap(p.peer.id)?, p.peer)))
                .collect();
            if maps.is_empty() {
                say!(out, "no key maps: keys go out unchanged");
            }
            for (map, peer) in maps {
                let count = map.entries().count();
                let (id, name, fkeys) = (peer.id.short(), peer.name, map.fkeys);
                say!(out, "{id} {name} {count} keys changed, fkeys {fkeys}");
            }
            return Ok(());
        }
        ["presets"] => {
            for (name, about) in PRESETS {
                say!(out, "{name:<18} {about}");
            }
            return Ok(());
        }
        [prefix, change @ ..] => (prefix, change),
    };
    let id = node.resolve(prefix)?;
    if change.is_empty() {
        print_keymap(out, node, id);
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
    print_keymap(out, node, id);
    Ok(())
}

fn print_displays(out: &mut String, node: &Node) {
    let displays = node.displays();
    if displays.is_empty() {
        say!(out, "no displays");
    }
    for d in displays {
        let peer = describe_peer(node, d.peer);
        let target = describe_target(&d.target);
        let place = d.screen.map_or("-".into(), |s| describe_screen(&s));
        let config = d.config.map(|c| format!(", {}", describe_config(&c)));
        let state = format!("{}{}", d.state, config.unwrap_or_default());
        match d.role {
            DisplayRole::Viewer => say!(out, "{target} of {peer} on screen {place}: {state}"),
            DisplayRole::Source => {
                say!(
                    out,
                    "{target} of this device ({place}) viewed by {peer}: {state}"
                );
            }
        }
        for line in d.stats.map(|s| s.to_string()).unwrap_or_default().lines() {
            say!(out, "  {line}");
        }
    }
}

fn print_peers(out: &mut String, node: &Node) {
    let peers = node.peers();
    if peers.is_empty() {
        say!(out, "no paired devices");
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
            Some(s) => say!(
                out,
                "{} {} connected {} rtt {:.1} ms {} dialed by {} {kvm}",
                p.peer.id.short(),
                p.peer.name,
                s.addr,
                s.rtt.as_secs_f64() * 1000.0,
                s.platform,
                if s.dialed_by_self { "us" } else { "peer" }
            ),
            None => say!(
                out,
                "{} {} offline last {} {kvm}",
                p.peer.id.short(),
                p.peer.name,
                list(&p.peer.addrs)
            ),
        }
    }
    say!(out, "input {}", describe_ownership(node));
}

/// `settings [kvm|inject|discovery on|off]`
fn settings(out: &mut String, svc: &Service, args: &[&str]) -> Result<()> {
    let mut file = ServiceSettings::load(&svc.home)?;
    match args {
        [] => {
            say!(out, "service.json: {}", describe_settings(&file));
            say!(out, "in effect now: {}", describe_settings(&svc.settings));
            say!(out, "`wsf service` reads service.json when it starts");
        }
        [what, value @ ("on" | "off")] => {
            let on = *value == "on";
            match *what {
                "kvm" => file.kvm = on,
                "inject" => file.inject = on,
                "discovery" => file.discovery = on,
                _ => bail!("usage: settings [kvm|inject|discovery on|off]"),
            }
            file.save(&svc.home)?;
            say!(
                out,
                "{what} {value} in service.json; applies at the next start of `wsf service`"
            );
        }
        _ => bail!("usage: settings [kvm|inject|discovery on|off]"),
    }
    Ok(())
}

pub const HELP: &str = "commands:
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
  settings                  what `wsf service` starts with (service.json) and
                            what is in effect now
  settings kvm|inject|discovery on|off  change service.json; applies at the
                            next start of `wsf service`
  shutdown                  stop the node and everything connected to it
  quit                      leave the console (in `wsf run`: shut down)
emergency release while controlling: Ctrl+Alt+Shift+F12";

/// Runs one console command line and returns what it prints. Results that
/// arrive later (pairing, unpairing, ping) become event lines.
pub async fn command(svc: &Service, line: &str) -> Result<String> {
    let mut out = String::new();
    let node = &svc.node;
    let mut words = line.split_whitespace();
    let Some(cmd) = words.next() else {
        return Ok(out);
    };
    let args: Vec<&str> = words.collect();
    match (cmd, args.as_slice()) {
        ("help", _) => {
            say!(out, "{HELP}");
        }
        ("quit" | "exit", _) => bail!("`{cmd}` leaves a console; `shutdown` stops the node"),
        ("shutdown", []) => {
            svc.shutdown();
            say!(out, "shutting down");
        }
        ("status", _) => {
            say!(out, "id {} {}", node.id(), node.name());
            say!(out, "listening {}", node.local_addr());
            say!(out, "platform {}", node.platform());
        }
        ("peers", _) => print_peers(&mut out, node),
        ("discovered", _) => {
            let found = node.discovered();
            if found.is_empty() {
                say!(out, "no devices discovered");
            }
            for d in found {
                say!(out, "{}", describe_discovered(&d));
            }
        }
        ("pair", [target]) => {
            let (addr, expected) = pair_addr(node, target).await?;
            say!(out, "pairing with {addr}");
            let svc = svc.clone();
            tokio::spawn(async move {
                match svc.node.pair_with(addr).await {
                    // Dropping the pending pairing rejects it.
                    Ok(p) if expected.is_some_and(|id| id != p.peer_id()) => svc.line(
                        LineKind::Pairing,
                        format!(
                            "pairing failed: {addr} is {}, not the requested device",
                            p.peer_id().short()
                        ),
                    ),
                    Ok(p) => svc.prompt(p, true),
                    Err(e) => svc.line(LineKind::Pairing, format!("pairing failed: {e}")),
                }
            });
        }
        ("accept", [] | [_]) => {
            let secs = args.first().map_or(Ok(120), |s| s.parse::<u64>());
            let secs = secs.map_err(|_| anyhow::anyhow!("usage: accept [secs]"))?;
            svc.window_requested(secs);
            let svc = svc.clone();
            tokio::spawn(async move {
                match svc.node.accept_pairing(Duration::from_secs(secs)).await {
                    Ok(p) => svc.prompt(p, false),
                    Err(e) => svc.line(LineKind::Pairing, format!("pairing failed: {e}")),
                }
            });
        }
        ("unpair", [prefix]) => {
            let id = node.resolve(prefix)?;
            let svc = svc.clone();
            tokio::spawn(async move {
                if let Err(e) = svc.node.unpair(id).await {
                    svc.line(LineKind::Pairing, format!("error: {e}"));
                }
            });
        }
        ("ping", [prefix] | [prefix, _]) => {
            let id = node.resolve(prefix)?;
            let count = args.get(1).map_or(Ok(4), |s| s.parse::<u32>());
            let count = count.map_err(|_| anyhow::anyhow!("usage: ping <id-prefix> [count]"))?;
            let svc = svc.clone();
            tokio::spawn(async move { ping(&svc, id, count).await });
        }
        ("allow" | "deny", [prefix] | [prefix, _]) => {
            let what = args
                .get(1)
                .map_or(Ok(Capability::Control), |what| what.parse())?;
            node.set_allow(node.resolve(prefix)?, what, cmd == "allow")?;
            if what == Capability::Clipboard && cmd == "allow" && !node.has_clipboard() {
                say!(
                    out,
                    "this device has no clipboard adapter: nothing is shared"
                );
            }
        }
        ("place", [prefix, side]) => {
            let side = side.parse::<Side>()?;
            node.place(node.resolve(prefix)?, Some(side))?;
        }
        ("keymap", args) => keymap(&mut out, node, args)?,
        ("unplace", [prefix]) => node.place(node.resolve(prefix)?, None)?,
        ("control", [prefix]) => node.control(node.resolve(prefix)?)?,
        ("stop", []) => node.stop_control()?,
        ("release", []) => node.release()?,
        ("view", [prefix, "on", number, what @ ..]) => view(node, prefix, number, what)?,
        ("unview", [number]) => node.unview(&screen_number(&node.screens().0, number)?)?,
        ("displays", []) => print_displays(&mut out, node),
        ("screens", []) => {
            let (local, peers) = node.screens();
            say!(out, "local {}", describe_screens(&local));
            for (id, screens) in peers {
                say!(out, "{} {}", id.short(), describe_screens(&screens));
            }
        }
        ("settings", args) => settings(&mut out, svc, args)?,
        _ => bail!("unknown command or arguments; type `help`"),
    }
    Ok(out)
}

async fn ping(svc: &Service, id: DeviceId, count: u32) {
    let line = |text: String| svc.line(LineKind::Network, text);
    match svc.node.ping(id, count).await {
        Ok(rtts) if !rtts.is_empty() => {
            let ms: Vec<f64> = rtts.iter().map(|d| d.as_secs_f64() * 1000.0).collect();
            for (i, v) in ms.iter().enumerate() {
                line(format!("pong {} seq {} {v:.2} ms", id.short(), i + 1));
            }
            let min = ms.iter().copied().fold(f64::INFINITY, f64::min);
            let max = ms.iter().copied().fold(0.0, f64::max);
            let avg = ms.iter().sum::<f64>() / ms.len() as f64;
            line(format!(
                "ping {} min/avg/max {min:.2}/{avg:.2}/{max:.2} ms",
                id.short()
            ));
        }
        Ok(_) => line(format!("ping {}: no replies requested", id.short())),
        Err(e) => line(format!("ping failed: {e}")),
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
}
