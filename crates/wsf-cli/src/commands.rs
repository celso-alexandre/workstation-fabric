//! The console grammar: one command line in, the text it prints out. `wsf run`
//! calls it for standard input, the service for `Run` requests of its clients.

use std::env;
use std::fmt::Write;
use std::future::Future;
use std::net::SocketAddr;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use wsf_core::audio::{AudioConfig, AudioSource, Destination};
use wsf_core::clip::{ClipInfo, ClipKind, ClipState};
use wsf_core::context::{
    Action, ContextAction, ContextId, ContextReport, DeviceOutcome, ItemReport, counts,
};
use wsf_core::control::{LineKind, PairingPrompt, ServiceSettings};
use wsf_core::ddc;
use wsf_core::desktop::Area;
use wsf_core::files::{Direction, TransferInfo, TransferState, queued_line};
use wsf_core::keymap::{FKeys, KeyMap, PRESETS, key_name, parse_key};
use wsf_core::kvm::{Ownership, Side};
use wsf_core::protocol::ScreenInfo;
use wsf_core::video::{DisplayMode, DisplayTarget, StreamConfig};
use wsf_core::{
    AudioRole, Capability, DeviceId, DiscoveredPeer, DisplayRole, Node, NodeEvent, PairedPeer,
    format_mac, parse_mac,
};

use wsf_core::trust::{BAR_SIZES, USUAL_BAR};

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
            let others = node.controllers().into_iter().filter(|id| *id != peer);
            let all = std::iter::once(peer).chain(others);
            let all: Vec<String> = all.map(|id| describe_peer(node, id)).collect();
            format!("controlled by {}", all.join(", "))
        }
    }
}

fn describe_permissions(peer: &PairedPeer) -> String {
    let word = |allowed| if allowed { "allowed" } else { "denied" };
    format!(
        "control {} view {} extend {} clipboard {} audio {} microphone {} contexts {} files {} awake {} camera {}",
        word(peer.allow_control),
        word(peer.allow_view),
        word(peer.allow_extend),
        word(peer.allow_clipboard),
        word(peer.allow_audio),
        word(peer.allow_microphone),
        word(peer.allow_contexts),
        word(peer.allow_files),
        word(peer.allow_awake),
        word(peer.allow_camera)
    )
}

fn describe_target(target: &DisplayTarget) -> &'static str {
    match target {
        DisplayTarget::Virtual(_) => "a virtual display",
        DisplayTarget::Screen(_) => "a screen",
        DisplayTarget::Camera => "the camera",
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

/// `Opus stereo 128 kbit/s`.
pub fn describe_audio_config(config: &AudioConfig) -> String {
    let channels = match config.channels {
        1 => "mono",
        _ => "stereo",
    };
    format!(
        "{:?} {channels} {} kbit/s",
        config.codec, config.bitrate_kbps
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
        "kvm {}, inject {}, discovery {}, notices {}, shared-control {}",
        word(s.kvm),
        word(s.inject),
        word(s.discovery),
        word(s.notices),
        word(s.shared_control)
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
            let (what, config) = (describe_target(target), describe_config(config));
            let text = match (role, target) {
                (DisplayRole::Source, DisplayTarget::Camera) => {
                    format!("{peer} is using the camera of this device ({config})")
                }
                (DisplayRole::Viewer, DisplayTarget::Camera) => {
                    format!("using the camera of {peer} ({config})")
                }
                (DisplayRole::Source, _) => {
                    format!("{peer} is viewing {what} of this device ({config})")
                }
                (DisplayRole::Viewer, _) => format!("showing {what} of {peer} ({config})"),
            };
            (Displays, text)
        }
        NodeEvent::DisplayEnded {
            id,
            role,
            target,
            reason,
            ..
        } => {
            let peer = describe_peer(node, *id);
            let text = match (role, target) {
                (DisplayRole::Source, DisplayTarget::Camera) => {
                    format!("{peer} stopped using the camera of this device: {reason}")
                }
                (DisplayRole::Viewer, DisplayTarget::Camera) => {
                    format!("not using the camera of {peer}: {reason}")
                }
                (DisplayRole::Source, _) => {
                    format!("{peer} stopped viewing a display of this device: {reason}")
                }
                (DisplayRole::Viewer, _) => format!("not showing a display of {peer}: {reason}"),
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
        NodeEvent::AudioStarted {
            id,
            role,
            source,
            config,
            ..
        } => {
            let (peer, config) = (describe_peer(node, *id), describe_audio_config(config));
            let text = match role {
                AudioRole::Source => {
                    format!("{peer} is listening to the {source} of this device ({config})")
                }
                AudioRole::Listener => format!("playing the {source} of {peer} ({config})"),
            };
            (Audio, text)
        }
        NodeEvent::AudioEnded {
            id,
            role,
            source,
            reason,
            ..
        } => {
            let peer = describe_peer(node, *id);
            let text = match role {
                AudioRole::Source => {
                    format!("{peer} stopped listening to the {source} of this device: {reason}")
                }
                AudioRole::Listener => format!("not playing the {source} of {peer}: {reason}"),
            };
            (Audio, text)
        }
        NodeEvent::ContextWaiting { name, op, devices } => {
            let doing = match op {
                ContextAction::Save => "saving",
                ContextAction::Update => "saving again",
                ContextAction::Switch => "switching",
                ContextAction::Rename => "renaming",
                ContextAction::Delete => "deleting",
            };
            let devices = match devices {
                1 => "1 device".to_string(),
                n => format!("{n} devices"),
            };
            (
                Contexts,
                format!("context {name}: {doing}, asking {devices}"),
            )
        }
        // One line per device.
        NodeEvent::ContextDone { report } => (Contexts, describe_report(report).join("\n")),
        NodeEvent::QuietFailed { on: true, reason } => (
            Contexts,
            format!("cannot hold this device's notifications: {reason}"),
        ),
        NodeEvent::QuietFailed { on: false, reason } => (
            Contexts,
            format!("cannot let this device's notifications show again: {reason}"),
        ),
        NodeEvent::ContextApplied {
            by,
            name,
            op,
            changed,
            failed,
            failures,
            ..
        } => {
            let peer = peer_name(node, *by);
            let text = match op {
                ContextAction::Switch => format!(
                    "{peer} switched this device to context {name}: {}",
                    with_failures(describe_counts(*changed, *failed), failures)
                ),
                ContextAction::Save | ContextAction::Update => {
                    format!("{peer} saved this device's setup in context {name}")
                }
                ContextAction::Rename => format!("{peer} renamed a context to {name}"),
                ContextAction::Delete if *failed > 0 => format!(
                    "{peer} deleted context {name}; it stays on this device: it holds this device's own settings"
                ),
                ContextAction::Delete => format!("{peer} deleted context {name}"),
            };
            (Contexts, text)
        }
        NodeEvent::Transfer(t) => (Files, describe_transfer(node, t)),
        // Only a snapshot changes.
        NodeEvent::TransferProgress => (Files, String::new()),
        // A line only for what went wrong, and none of the content.
        NodeEvent::Clip {
            kind,
            peer,
            incoming,
            problem,
        } => {
            let text = problem.map(|why| match peer.map(|id| peer_name(node, id)) {
                None => format!("clipboard: {kind} not shared: {why}"),
                Some(peer) if *incoming => {
                    format!("clipboard: {kind} from {peer} not received: {why}")
                }
                Some(peer) => format!("clipboard: {kind} not sent to {peer}: {why}"),
            });
            (Clipboard, text.unwrap_or_default())
        }
        NodeEvent::WakeRequested { id } => {
            let peer = describe_peer(node, *id);
            (Displays, format!("{peer} woke the display of this device"))
        }
    }
}

/// `1.2 MB`, in units of 1000 as the app shows them.
pub fn describe_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1000.0;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    match value < 10.0 {
        true => format!("{value:.1} {}", UNITS[unit]),
        false => format!("{value:.0} {}", UNITS[unit]),
    }
}

/// The line of a transfer that was queued, started or ended. The receiver's
/// line names the saved file and its own error text; neither crossed the
/// network.
fn describe_transfer(node: &Node, t: &TransferInfo) -> String {
    let (n, name, peer) = (t.id, &t.name, peer_name(node, t.peer));
    let size = describe_size(t.size);
    let saved = (t.file.as_ref())
        .and_then(|f| f.file_name())
        .map_or_else(|| name.clone(), |f| f.to_string_lossy().into_owned());
    let detail = t
        .detail
        .as_ref()
        .map(|d| format!(" ({d})"))
        .unwrap_or_default();
    let outgoing = t.direction == Direction::Outgoing;
    let (verb, way) = match outgoing {
        true => ("sending", "to"),
        false => ("receiving", "from"),
    };
    let text = match t.state {
        TransferState::Waiting => format!("{name} ({size}) waits to go to {peer}"),
        TransferState::Running if outgoing => format!("sending {name} ({size}) to {peer}"),
        TransferState::Running => {
            format!("receiving {name} ({size}) from {peer} as {saved}")
        }
        TransferState::Saved => format!("received {name} from {peer}, saved as {saved}"),
        TransferState::Sent => format!("sent {name} to {peer}"),
        TransferState::Refused(why) if outgoing => format!("{peer} refused {name}: {why}"),
        TransferState::Refused(why) => format!("refused {name} from {peer}: {why}{detail}"),
        TransferState::Failed(why) => format!("{verb} {name} {way} {peer} failed: {why}{detail}"),
        TransferState::Cancelled { by_peer } => {
            let by = if by_peer {
                format!("on {peer}")
            } else {
                "here".into()
            };
            format!("{verb} {name} {way} {peer} was cancelled {by}")
        }
    };
    format!("file {n}: {text}")
}

/// A line of `clipboard`: what kind of copy it is and what became of it, without
/// its content or a file name.
fn describe_clip(node: &Node, clip: &ClipInfo) -> String {
    let what = match clip.kind {
        ClipKind::Files => format!("{} files", clip.count),
        ClipKind::Image => format!("image {}x{}", clip.width, clip.height),
        kind => kind.to_string(),
    };
    let mut line = format!("clip {}: {what}, {}", clip.id, describe_size(clip.size));
    if let Some(why) = clip.problem {
        line.push_str(&format!(", not shared: {why}"));
    }
    for way in &clip.peers {
        let peer = peer_name(node, way.peer);
        let (verb, to) = match clip.from.is_some() {
            true => ("received", "from"),
            false => ("sent", "to"),
        };
        let percent = way.done.saturating_mul(100) / clip.size.max(1);
        line.push_str(&match way.state {
            ClipState::Sending => format!(", sending to {peer} ({percent}%)"),
            ClipState::Receiving => format!(", receiving from {peer} ({percent}%)"),
            ClipState::Pasted => format!(", {verb} {to} {peer}"),
            ClipState::Kept => format!(", {verb} {to} {peer}, but a newer copy was there"),
            ClipState::Sent => format!(", sent to {peer} as plain text"),
            ClipState::Replaced => format!(", not {verb} {to} {peer}: a newer copy came"),
            ClipState::Cancelled { .. } => format!(", not {verb} {to} {peer}: cancelled"),
            ClipState::Failed(why) => format!(", not {verb} {to} {peer}: {why}"),
        });
    }
    line
}

const CLIPBOARD_USAGE: &str = "usage: clipboard | clipboard copy <n> | cancel <n> | clear";

/// `clipboard ...`
async fn clipboard(out: &mut String, node: &Node, args: &[&str]) -> Result<()> {
    match args {
        [] => {
            let clips = node.clips();
            if clips.is_empty() {
                say!(out, "nothing copied since the service started");
            }
            for clip in &clips {
                say!(out, "{}", describe_clip(node, clip));
            }
        }
        ["copy", n] => node.copy_clip(n.parse().context(CLIPBOARD_USAGE)?).await?,
        ["cancel", n] => node.cancel_clip(n.parse().context(CLIPBOARD_USAGE)?)?,
        ["clear"] => {
            let n = node.clear_clips();
            say!(out, "cleared {n} copies");
        }
        _ => bail!(CLIPBOARD_USAGE),
    }
    Ok(())
}

/// `files`: the transfers, then the receiving folder and the limit.
fn print_files(out: &mut String, node: &Node) {
    let status = node.files();
    if status.transfers.is_empty() {
        say!(out, "no file transfers");
    }
    for t in &status.transfers {
        let mut line = describe_transfer(node, t);
        if t.state == TransferState::Running && t.size > 0 {
            let percent = t.done.saturating_mul(100) / t.size;
            let (done, size) = (describe_size(t.done), describe_size(t.size));
            line.push_str(&format!(", {percent}% ({done} of {size})"));
        }
        say!(out, "{line}");
    }
    match &status.folder {
        Some(folder) => say!(out, "received files go to {}", folder.display()),
        None => say!(
            out,
            "no receiving folder: every file is refused; set one with `file folder`"
        ),
    }
    say!(
        out,
        "largest file a device may send: {} GB",
        status.limit_gb
    );
}

const FILE_USAGE: &str = "usage: file send <id-prefix> \"<path>\" | cancel <n> | folder \"<path>\" | limit 1|4|16|64 | clear";

/// `file ...`
fn file(out: &mut String, node: &Node, args: &[&str]) -> Result<()> {
    match args {
        ["send", prefix, path] => {
            let peer = node.resolve(prefix)?;
            let id = node.send_file(peer, std::path::Path::new(path))?;
            say!(out, "{}", queued_line(id, &peer_name(node, peer)));
        }
        ["cancel", n] => {
            let id = n.parse().context(FILE_USAGE)?;
            node.cancel_transfer(id)?;
        }
        ["folder", path] => {
            node.set_files_folder(std::path::Path::new(path))?;
            say!(out, "received files go to {path}");
        }
        ["limit", gb] => {
            node.set_files_limit(gb.parse().context(FILE_USAGE)?)?;
            say!(out, "largest file a device may send: {gb} GB");
        }
        ["clear"] => {
            let n = node.clear_transfers();
            say!(out, "cleared {n} finished transfers");
        }
        _ => bail!(FILE_USAGE),
    }
    Ok(())
}

/// Failures listed after an item count.
const MAX_FAILURES_SHOWN: usize = 5;

fn describe_item(i: &ItemReport) -> String {
    match &i.error {
        Some(e) => format!("{}: {e}", i.item),
        None => i.item.clone(),
    }
}

/// `counts`, then at most [`MAX_FAILURES_SHOWN`] failed items and how many
/// more failed.
fn with_failures(counts: String, items: &[ItemReport]) -> String {
    let failed: Vec<&ItemReport> = items.iter().filter(|i| i.error.is_some()).collect();
    if failed.is_empty() {
        return counts;
    }
    let mut shown: Vec<String> = (failed.iter().take(MAX_FAILURES_SHOWN))
        .map(|i| describe_item(i))
        .collect();
    if failed.len() > MAX_FAILURES_SHOWN {
        shown.push(format!("and {} more", failed.len() - MAX_FAILURES_SHOWN));
    }
    format!("{counts}: {}", shown.join("; "))
}

/// A paired device's name, else its short ID.
pub fn peer_name(node: &Node, id: DeviceId) -> String {
    let peer = node.peers().into_iter().find(|p| p.peer.id == id);
    peer.map_or_else(|| id.short(), |p| p.peer.name)
}

/// `3 changes` or `3 changes, 1 failed`.
fn describe_counts(changed: usize, failed: usize) -> String {
    let changes = match changed {
        1 => "1 change".to_string(),
        n => format!("{n} changes"),
    };
    match failed {
        0 => changes,
        n => format!("{changes}, {n} failed"),
    }
}

/// The lines of a report, one per device, this device first.
pub fn describe_report(report: &ContextReport) -> Vec<String> {
    let line = |(i, d): (usize, &wsf_core::context::DeviceReport)| {
        let who = if i == 0 { "this device" } else { &d.name };
        let what = describe_outcome(report.op, &d.outcome);
        format!("context {}: {who}: {what}", report.name)
    };
    report.devices.iter().enumerate().map(line).collect()
}

fn describe_outcome(op: ContextAction, outcome: &DeviceOutcome) -> String {
    match outcome {
        DeviceOutcome::Done { items } if op == ContextAction::Switch => {
            let (changed, failed) = counts(items);
            if changed + failed == 0 {
                return "nothing to change".into();
            }
            with_failures(describe_counts(changed, failed), items)
        }
        DeviceOutcome::Done { items } if items.is_empty() => "done".into(),
        DeviceOutcome::Done { items } => items
            .iter()
            .map(describe_item)
            .collect::<Vec<_>>()
            .join("; "),
        DeviceOutcome::NotAllowed => {
            "not allowed; allow this device to switch contexts there".into()
        }
        DeviceOutcome::Unknown => "does not have this context".into(),
        DeviceOutcome::TooMany => "has too many contexts".into(),
        DeviceOutcome::NotConnected => "not connected".into(),
        DeviceOutcome::OlderVersion => "its version does not know contexts".into(),
        DeviceOutcome::TimedOut => "no answer in time".into(),
        DeviceOutcome::Failed(e) => format!("failed: {e}"),
    }
}

fn print_contexts(out: &mut String, node: &Node) {
    let status = node.contexts();
    if status.contexts.is_empty() {
        say!(
            out,
            "no contexts; `context save <name>` saves this setup as one"
        );
    }
    for c in &status.contexts {
        let state = match (c.active, c.matches) {
            (true, true) => " active",
            (true, false) => " active, changed since",
            _ => "",
        };
        let devices: Vec<String> = (c.context.devices.iter())
            .map(|d| describe_peer(node, *d))
            .collect();
        let devices = match devices.is_empty() {
            true => "no other devices".to_string(),
            false => format!("with {}", devices.join(", ")),
        };
        let (id, name) = (c.context.id.short(), &c.context.name);
        say!(out, "{id} {name}{state} {devices}");
    }
    if status.busy {
        say!(out, "an operation waits for devices");
    }
}

fn print_context(out: &mut String, node: &Node, id: ContextId) {
    let status = node.contexts();
    let Some(c) = status.contexts.into_iter().find(|c| c.context.id == id) else {
        return;
    };
    say!(out, "context {}, ID {}", c.context.name, c.context.id);
    say!(
        out,
        "{}",
        match (c.active, c.matches) {
            (true, true) => "active, the setup is still the same",
            (true, false) => "active, the setup changed since",
            (false, true) => "not active, the setup is the same",
            (false, false) => "not active",
        }
    );
    let devices: Vec<String> = (c.context.devices.iter())
        .map(|d| describe_peer(node, *d))
        .collect();
    match devices.is_empty() {
        true => say!(out, "devices: none besides this one"),
        false => say!(out, "devices: {}", devices.join(", ")),
    }
    if c.items.is_empty() {
        say!(out, "switching to it removes everything set here");
    } else {
        say!(out, "switching to it sets here:");
    }
    for item in &c.items {
        match &item.state {
            Some(state) => say!(out, "  {} ({state})", item.text),
            None => say!(out, "  {}", item.text),
        }
    }
    if !c.context.actions.is_empty() {
        say!(out, "then it runs here:");
    }
    for (i, action) in c.context.actions.iter().enumerate() {
        say!(out, "  {}. {action}", i + 1);
    }
    let paused: Vec<String> = (c.context.clipboard_off.iter())
        .map(|d| describe_peer(node, *d))
        .collect();
    match paused.is_empty() {
        true => say!(out, "clipboard: as the permissions allow"),
        false => say!(
            out,
            "clipboard: not shared with {} while active",
            paused.join(", ")
        ),
    }
    match c.context.quiet {
        true => say!(
            out,
            "notifications: held while active and a peer controls this device"
        ),
        false => say!(out, "notifications: as usual"),
    }
}

/// Runs an operation on a context on a task of its own. Its report arrives
/// as event lines; an error that stops it before any device is asked, as one.
fn spawn_context<F, Fut>(svc: &Service, op: F)
where
    F: FnOnce(Service) -> Fut + Send + 'static,
    Fut: Future<Output = wsf_core::Result<ContextReport>> + Send,
{
    let svc = svc.clone();
    tokio::spawn(async move {
        if let Err(e) = op(svc.clone()).await {
            svc.line(LineKind::Contexts, format!("context: {e}"));
        }
    });
}

fn context_name(node: &Node, id: ContextId) -> String {
    let status = node.contexts();
    let found = status.contexts.into_iter().find(|c| c.context.id == id);
    found.map_or_else(|| id.short(), |c| c.context.name)
}

const CONTEXT_USAGE: &str = "usage: context save <name> | update <ctx> | switch <ctx> | rename <ctx> <name> | delete <ctx> | show <ctx> | <ctx> clipboard <id-prefix> on|off | <ctx> forget <id-prefix> | <ctx> launch <program> [args...] | <ctx> place <program> on <n> [full|left|right] | <ctx> input <monitor> <input> | <ctx> quiet on|off | <ctx> remove <n>";

/// `context ...`
fn context(out: &mut String, svc: &Service, args: &[&str]) -> Result<()> {
    let node = &svc.node;
    let resolve = |words: &[&str]| node.resolve_context(&words.join(" "));
    match args {
        ["save", name @ ..] if !name.is_empty() => {
            let name = name.join(" ");
            say!(out, "saving context {name}");
            spawn_context(
                svc,
                move |svc| async move { svc.node.save_context(&name).await },
            );
        }
        ["update", ctx @ ..] if !ctx.is_empty() => {
            let id = resolve(ctx)?;
            say!(out, "saving context {} again", context_name(node, id));
            spawn_context(
                svc,
                move |svc| async move { svc.node.update_context(id).await },
            );
        }
        ["switch", ctx @ ..] if !ctx.is_empty() => {
            let id = resolve(ctx)?;
            say!(out, "switching to context {}", context_name(node, id));
            spawn_context(
                svc,
                move |svc| async move { svc.node.switch_context(id).await },
            );
        }
        ["rename", ctx, name @ ..] if !name.is_empty() => {
            let id = resolve(&[ctx])?;
            let name = name.join(" ");
            say!(out, "renaming context {} to {name}", context_name(node, id));
            spawn_context(svc, move |svc| async move {
                svc.node.rename_context(id, &name).await
            });
        }
        ["delete", ctx @ ..] if !ctx.is_empty() => {
            let id = resolve(ctx)?;
            say!(out, "deleting context {}", context_name(node, id));
            spawn_context(
                svc,
                move |svc| async move { svc.node.delete_context(id).await },
            );
        }
        ["show", ctx @ ..] if !ctx.is_empty() => print_context(out, node, resolve(ctx)?),
        _ => {
            let Some((ctx, word, rest)) = split_context_words(args) else {
                bail!(CONTEXT_USAGE)
            };
            let id = resolve(ctx)?;
            match (word, rest) {
                ("clipboard", [prefix, on @ ("on" | "off")]) => {
                    let peer = node.resolve(prefix)?;
                    node.set_context_clipboard(id, peer, *on == "on")?;
                    let (name, peer) = (context_name(node, id), describe_peer(node, peer));
                    match *on {
                        "on" => say!(
                            out,
                            "context {name} shares the clipboard with {peer} as allowed"
                        ),
                        _ => say!(out, "context {name} pauses the clipboard with {peer}"),
                    }
                }
                ("forget", [prefix]) => {
                    node.forget_context_device(id, node.resolve(prefix)?)?;
                }
                (word, rest) if ACTION_WORDS.contains(&word) => {
                    context_action(out, svc, id, word, rest)?;
                }
                _ => bail!(CONTEXT_USAGE),
            }
        }
    }
    Ok(())
}

const ACTION_WORDS: [&str; 5] = ["launch", "place", "input", "quiet", "remove"];

/// `<ctx> <word> <rest...>`: the context is what comes before the first word
/// that names something to set in it, so that a program's arguments after
/// `launch` may hold any word, `clipboard` and `forget` included.
fn split_context_words<'a>(args: &'a [&'a str]) -> Option<(&'a [&'a str], &'a str, &'a [&'a str])> {
    let named = |w: &&str| ACTION_WORDS.contains(w) || matches!(*w, "clipboard" | "forget");
    let at = args.iter().position(named).filter(|at| *at > 0)?;
    Some((&args[..at], args[at], &args[at + 1..]))
}

/// `context <ctx> launch|place|input|quiet|remove ...`: this device's actions
/// and notification policy in the context.
fn context_action(
    out: &mut String,
    svc: &Service,
    id: ContextId,
    word: &str,
    rest: &[&str],
) -> Result<()> {
    let node = &svc.node;
    let can = node.desktop();
    let name = context_name(node, id);
    let action = match (word, rest) {
        ("launch", [program, args @ ..]) => {
            if let Some(reason) = can.launch {
                bail!(reason);
            }
            Action::Launch {
                program: program.to_string(),
                args: args.iter().map(ToString::to_string).collect(),
            }
        }
        ("place", [program, "on", number, area @ ..]) if area.len() <= 1 => {
            if let Some(reason) = can.place {
                bail!(reason);
            }
            Action::Place {
                program: program.to_string(),
                monitor: screen_number(&node.screens().0, number)?,
                area: area.first().map_or(Ok(Area::Full), |a| a.parse())?,
            }
        }
        ("input", [monitor, input]) => {
            if let Some(reason) = can.monitors {
                bail!(reason);
            }
            let (monitors, _) = node.monitors();
            let index = monitor.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
            let found = match index {
                Some(i) => monitors.get(i).cloned(),
                None => monitors.iter().find(|m| m.key == *monitor).cloned(),
            };
            let value = ddc::parse_input(input).filter(|v| (1..=0xFF).contains(v));
            let input = value.with_context(|| {
                format!("unknown input {input:?}; use a name such as hdmi1 or dp2, or a number from 1 to 255")
            })?;
            let (key, monitor_name) = match found {
                Some(m) => {
                    if !m.inputs.is_empty() && !m.inputs.iter().any(|v| ddc::same_input(*v, input))
                    {
                        say!(
                            out,
                            "{} does not list {}; added anyway",
                            m.name,
                            ddc::input_name(input)
                        );
                    }
                    (m.key, m.name)
                }
                None if index.is_some() => bail!("no monitor {monitor}; see `monitors`"),
                // A key typed by hand.
                None => (monitor.to_string(), monitor.to_string()),
            };
            Action::MonitorInput {
                monitor: key,
                name: monitor_name,
                input,
            }
        }
        ("quiet", [on @ ("on" | "off")]) => {
            node.set_context_quiet(id, *on == "on")?;
            match *on {
                "on" => {
                    say!(
                        out,
                        "context {name} holds this device's notifications while a peer controls it"
                    );
                    if let Some(reason) = can.quiet {
                        say!(out, "but {reason}");
                    }
                }
                _ => say!(
                    out,
                    "context {name} leaves this device's notifications alone"
                ),
            }
            return Ok(());
        }
        ("remove", [number]) => {
            let number = number.parse().context("usage: context <ctx> remove <n>")?;
            let removed = node.remove_context_action(id, number)?;
            say!(out, "context {name}: removed {removed}");
            return Ok(());
        }
        _ => bail!(CONTEXT_USAGE),
    };
    let text = action.to_string();
    node.add_context_action(id, action)?;
    say!(out, "context {name}: added {text}");
    Ok(())
}

/// What `monitors` found, numbered as `context <ctx> input` takes them.
fn print_monitors(out: &mut String, monitors: &[wsf_core::desktop::Monitor]) {
    if monitors.is_empty() {
        say!(out, "no monitor answered over DDC/CI");
    }
    for (i, m) in monitors.iter().enumerate() {
        let current = m.current.map_or_else(|| "unknown".into(), ddc::input_name);
        let offered: Vec<String> = m.inputs.iter().map(|v| ddc::input_name(*v)).collect();
        let offered = match offered.is_empty() {
            true => "not listed".to_string(),
            false => offered.join(", "),
        };
        say!(out, "{}: {}, key {}", i + 1, m.name, m.key);
        say!(out, "   input now: {current}; inputs: {offered}");
    }
}

/// The words of a command line. A part in double quotes is one word without
/// its quotes, for paths with spaces; there are no escapes, and an unclosed
/// quote runs to the end of the line.
pub fn words(line: &str) -> Vec<String> {
    let (mut words, mut word, mut quoted) = (Vec::new(), None::<String>, false);
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                word.get_or_insert_with(String::new);
            }
            c if c.is_whitespace() && !quoted => words.extend(word.take()),
            c => word.get_or_insert_with(String::new).push(c),
        }
    }
    words.extend(word);
    words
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
fn view(svc: &Service, prefix: &str, number: &str, what: &[&str]) -> Result<()> {
    let node = &svc.node;
    let peer = node.resolve(prefix)?;
    let (local, peers) = node.screens();
    let monitor = screen_number(&local, number)?;
    let target = match what {
        [] => DisplayTarget::Virtual(svc.native_mode(&monitor)),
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
    if map.media {
        say!(out, "  media keys act on {peer} (media-keys)");
    } else {
        say!(out, "  media keys act on this device");
    }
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
                let media = if map.media { ", media keys sent" } else { "" };
                say!(
                    out,
                    "{id} {name} {count} keys changed, fkeys {fkeys}{media}"
                );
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
        match (d.role, d.target) {
            (DisplayRole::Viewer, DisplayTarget::Camera) => {
                say!(out, "the camera of {peer}: {state}");
            }
            (DisplayRole::Source, DisplayTarget::Camera) => {
                say!(out, "{peer} uses the camera of this device: {state}");
            }
            (DisplayRole::Viewer, _) => {
                say!(out, "{target} of {peer} on screen {place}: {state}");
            }
            (DisplayRole::Source, _) => {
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

/// `<id-prefix> [audio|microphone]`, then the rest of the arguments.
fn sound<'a>(node: &Node, args: &'a [&'a str]) -> Result<(DeviceId, AudioSource, &'a [&'a str])> {
    let [prefix, rest @ ..] = args else {
        bail!("name a device");
    };
    let peer = node.resolve(prefix)?;
    Ok(match rest {
        [word, rest @ ..] if word.parse::<AudioSource>().is_ok() => (peer, word.parse()?, rest),
        rest => (peer, AudioSource::System, rest),
    })
}

fn print_audio(out: &mut String, node: &Node) {
    let sounds = node.audio();
    if sounds.is_empty() {
        say!(out, "no sounds");
    }
    for s in sounds {
        let peer = describe_peer(node, s.peer);
        let config = s.config.map(|c| format!(", {}", describe_audio_config(&c)));
        let state = format!("{}{}", s.state, config.unwrap_or_default());
        match s.role {
            AudioRole::Listener => {
                let muted = if s.muted { ", muted" } else { "" };
                let (volume, to) = (s.volume, s.to);
                say!(
                    out,
                    "{} of {peer} played on {to}: {state}, volume {volume}{muted}",
                    s.source
                );
            }
            AudioRole::Source => {
                say!(out, "{} of this device heard by {peer}: {state}", s.source);
            }
        }
        if let Some(stats) = s.stats {
            say!(out, "  {stats}");
        }
    }
    for output in node.audio_outputs() {
        let gaps = match output.gaps {
            1 => "1 gap".to_string(),
            n => format!("{n} gaps"),
        };
        say!(out, "{}: open, {gaps}", output.to.word());
    }
    say!(out, "virtual microphone: {}", node.virtual_microphone());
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

/// `settings [kvm|inject|discovery|notices|shared-control on|off]`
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
                "notices" => file.notices = on,
                "shared-control" => file.shared_control = on,
                _ => bail!("usage: settings [kvm|inject|discovery|notices|shared-control on|off]"),
            }
            file.save(&svc.home)?;
            say!(
                out,
                "{what} {value} in service.json; applies at the next start of `wsf service`"
            );
        }
        _ => bail!("usage: settings [kvm|inject|discovery|notices|shared-control on|off]"),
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
  allow <id-prefix> [control|view|extend|clipboard|audio|microphone|contexts|
                            files|awake|camera]
                            let the device control this keyboard and mouse
                            (default), view the screens, add virtual displays
                            and view those, share the clipboard (text with its
                            formatting, images, and files up to 200 MB for
                            which `files` is needed too; both ways, only while
                            the device allows this one too), hear this device's sound or its microphone,
                            or save, switch, rename and delete this device's
                            parts of contexts that name it (and run the
                            actions this device saved in them), or send files,
                            saved in the receiving folder without a question,
                            or stay awake together: this device does not lock
                            from inactivity while the other is in use, and tells
                            it when it is in use itself (both ways, only while
                            the device allows this one too), or turn this
                            device's camera on and see it
  deny <id-prefix> [control|view|extend|clipboard|audio|microphone|contexts|
                            files|awake|camera]
                            withdraw that (takes effect at once)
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
  wake <id-prefix>          turn the device's display on (needs its `control` or
                            `awake` permission; it says nothing back), or start
                            its computer over the network if it is not connected
  wol <id-prefix> [on|off]  whether `view` and `listen` start its computer by
                            themselves when it is not connected
  wol <id-prefix> <address>  its hardware address, 30:de:4b:00:00:01, if it was
                            not learned while it was connected
  bar <id-prefix> [off|on|<50-400>%]  the bar on a picture of the device that
                            covers a monitor, and its size, from the next one
                            on (Wayland)
  view <id-prefix> on <n> [WxH[@Hz][x2]]  show a new virtual display of the
                            device on local screen n, by default of its size at
                            60 Hz; x2: HiDPI (needs its `extend` permission)
  view <id-prefix> on <n> screen <k>  show its screen k (needs `view`)
  unview <n>                show nothing on local screen n any more
  camera <id-prefix>        turn the device's camera on and feed it to the OBS
                            Virtual Camera of this device, which call apps can
                            pick (needs its `camera` permission, and OBS Studio
                            installed here). One at a time; off after a restart
  camera off                stop using it, which turns it off
  displays                  displays and cameras used here and by peers
  listen <id-prefix> [audio|microphone] [speakers|virtual-mic]  play the
                            device's sound (default) or microphone here whenever
                            it is connected (needs its `audio` or `microphone`
                            permission there), on the speakers (default) or a
                            virtual microphone that other apps can pick; again
                            with another destination moves it there. Not a
                            peer's microphone while it hears this device's (a
                            loop)
  unlisten <id-prefix> [audio|microphone]  stop playing it
  volume <id-prefix> [audio|microphone] <0-100>  how loud it plays here
  mute <id-prefix> [audio|microphone]  silence it, keeping the volume
  unmute <id-prefix> [audio|microphone]  play it again
  audio                     sounds played here and heard by peers, open
                            destinations and the virtual microphone
  screens                   local and peers' screens
  contexts                  saved setups across devices: each device keeps its
                            own part. <ctx> below: an ID, an ID prefix (4
                            digits or more) or a name
  context save <name>       save this device's setup as a new context with
                            every connected device; each saves its own (needs
                            `contexts` there)
  context update <ctx>      save this device's setup into it again, and ask
                            its devices to save theirs
  context switch <ctx>      make this device's setup the context's, then ask
                            its devices to switch too
  context rename <ctx> <name>  rename it here and on its devices
  context delete <ctx>      delete it here and on its devices
  context show <ctx>        what switching to it sets here
  context <ctx> clipboard <id-prefix> on|off  off: do not share the clipboard
                            with the device while the context is active (the
                            permission stays)
  context <ctx> forget <id-prefix>  stop asking that device about the context
  context <ctx> launch <program> [args...]  when switching to it here, open the
                            program (its full path; \"quotes\" for spaces) with
                            these arguments, unless it runs already. No shell
  context <ctx> place <program> on <n> [full|left|right]  then move the
                            program's windows to local screen n: the whole
                            screen (default) or a half; after a launch of it
                            in the same switch it waits up to 10 s for a window
  monitors                  ask the monitors that answer DDC/CI now (takes a
                            few seconds): name, key, input now, inputs offered
  context <ctx> input <monitor> <input>  then switch a monitor (its number from
                            `monitors`, or its key) to an input: hdmi1, hdmi2,
                            dp1, dp2, ... or a number such as 27 or 0x1b
  context <ctx> quiet on|off  on: hold this device's notifications while the
                            context is active and a peer controls this device
  context <ctx> remove <n>  remove action n as `context show` numbers them
                            Actions run only here, after the setup, also on a
                            switch from a device allowed `contexts`; nothing
                            about them crosses the network
  files                     file transfers (the last 100 finished ones stay
                            over a restart), the receiving folder and the limit
  file send <id-prefix> \"<path>\"  send a file (its full path; \"quotes\" for
                            spaces). Files to one device go one at a time; the
                            device saves it only if it allows `files` here
  file cancel <n>           cancel transfer n, on both ends
  file folder \"<path>\"      save received files in this existing folder
  file limit 1|4|16|64      the largest file a device may send, in GB
  file clear                forget the finished transfers
  clipboard                 what was copied here and came from devices, without
                            the content; kept until the service stops
  clipboard copy <n>        put copy n on the clipboard again
  clipboard cancel <n>      cancel copy n on its way, on both ends
  clipboard clear           forget all of them
  settings                  what `wsf service` starts with (service.json) and
                            what is in effect now
  settings kvm|inject|discovery|notices|shared-control on|off
                            change service.json; applies at the next start of
                            `wsf service`
  shutdown                  stop the node and everything connected to it
  quit                      leave the console (in `wsf run`: shut down)
emergency release while controlling: Ctrl+Alt+Shift+F12";

/// Runs one console command line and returns what it prints. Results that
/// arrive later (pairing, unpairing, ping) become event lines.
pub async fn command(svc: &Service, line: &str) -> Result<String> {
    let mut out = String::new();
    let node = &svc.node;
    let words = words(line);
    let Some((cmd, args)) = words.split_first() else {
        return Ok(out);
    };
    let cmd = cmd.as_str();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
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
            let source = match what {
                Capability::Audio => Some(AudioSource::System),
                Capability::Microphone => Some(AudioSource::Microphone),
                _ => None,
            };
            if let Some(source) = source
                && cmd == "allow"
                && !node.audio_sources().contains(&source)
            {
                say!(
                    out,
                    "this device cannot capture its {source}: nothing is sent"
                );
            }
            if what == Capability::Camera && cmd == "allow" && !node.can_share_camera() {
                say!(out, "this device cannot share a camera: nothing is sent");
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
        ("wake", [prefix]) => node.wake(node.resolve(prefix)?).await?,
        ("bar", [prefix, rest @ ..]) => {
            let id = node.resolve(prefix)?;
            let usage = "usage: bar <id-prefix> [off|on|<50-400>%]";
            match rest {
                [] => {}
                ["off"] => node.set_bar(id, 0)?,
                ["on"] => node.set_bar(id, USUAL_BAR)?,
                [size] => {
                    let percent = size.trim_end_matches('%').parse().ok();
                    let percent = percent.filter(|p| BAR_SIZES.contains(p));
                    node.set_bar(id, percent.context(usage)?)?;
                }
                _ => bail!(usage),
            }
            let peers = node.peers();
            let peer = peers.iter().find(|p| p.peer.id == id);
            match peer.map_or(0, |p| p.peer.bar_percent) {
                0 => say!(out, "bar on pictures of {}: off", id.short()),
                size => say!(out, "bar on pictures of {}: {size}%", id.short()),
            }
        }
        ("wol", [prefix, rest @ ..]) => {
            let id = node.resolve(prefix)?;
            match rest {
                [] => {}
                ["on"] => node.set_wol_auto(id, true)?,
                ["off"] => node.set_wol_auto(id, false)?,
                [mac] => {
                    let mac =
                        parse_mac(mac).context("usage: wol <id-prefix> [on|off|<address>]")?;
                    node.set_wol_mac(id, mac)?;
                }
                _ => bail!("usage: wol <id-prefix> [on|off|<address>]"),
            }
            let status = node.wol(id)?;
            let mac = status.mac.map_or("address unknown".into(), format_mac);
            let auto = if status.auto { "on" } else { "off" };
            say!(
                out,
                "wake-on-LAN of {}: {mac}, automatic {auto}",
                id.short()
            );
        }
        ("view", [prefix, "on", number, what @ ..]) => view(svc, prefix, number, what)?,
        ("unview", [number]) => node.unview(&screen_number(&node.screens().0, number)?)?,
        ("camera", ["off"]) => node.stop_camera()?,
        ("camera", [prefix]) => node.use_camera(node.resolve(prefix)?)?,
        ("displays", []) => print_displays(&mut out, node),
        ("listen", [_, ..]) => {
            let (peer, source, rest) = sound(node, &args)?;
            match rest {
                [] => node.listen(peer, source)?,
                [to] => node.listen_on(peer, source, to.parse::<Destination>()?)?,
                _ => bail!("usage: listen <id-prefix> [audio|microphone] [speakers|virtual-mic]"),
            }
        }
        ("unlisten", [_, ..]) => {
            let (peer, source, rest) = sound(node, &args)?;
            if !rest.is_empty() {
                bail!("usage: unlisten <id-prefix> [audio|microphone]");
            }
            node.unlisten(peer, source)?;
        }
        ("volume", [_, ..]) => {
            let (peer, source, rest) = sound(node, &args)?;
            let volume = match rest {
                [volume] => volume.parse::<u8>().ok().filter(|v| *v <= 100),
                _ => None,
            };
            let volume = volume.context("usage: volume <id-prefix> [audio|microphone] <0-100>")?;
            node.set_volume(peer, source, volume)?;
        }
        ("mute" | "unmute", [_, ..]) => {
            let (peer, source, rest) = sound(node, &args)?;
            if !rest.is_empty() {
                bail!("usage: {cmd} <id-prefix> [audio|microphone]");
            }
            node.set_muted(peer, source, cmd == "mute")?;
        }
        ("audio", []) => print_audio(&mut out, node),
        ("screens", []) => {
            let (local, peers) = node.screens();
            say!(out, "local {}", describe_screens(&local));
            for (id, screens) in peers {
                say!(out, "{} {}", id.short(), describe_screens(&screens));
            }
        }
        ("settings", args) => settings(&mut out, svc, args)?,
        ("contexts", []) => print_contexts(&mut out, node),
        ("context", args) => context(&mut out, svc, args)?,
        ("monitors", []) => print_monitors(&mut out, &node.find_monitors().await?),
        ("files", []) => print_files(&mut out, node),
        ("file", args) => file(&mut out, node, args)?,
        ("clipboard", args) => clipboard(&mut out, node, args).await?,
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

    /// A program's arguments may end in words that also name a setting.
    #[test]
    fn the_first_setting_word_splits_a_context_line() {
        let launch = ["0123abcd", "launch", r"C:\x.exe", "clipboard", "ab", "on"];
        let (ctx, word, rest) = split_context_words(&launch).unwrap();
        assert_eq!((ctx, word), (&launch[..1], "launch"));
        assert_eq!(rest, &launch[2..]);
        let pause = ["My", "Work", "clipboard", "ab", "off"];
        assert_eq!(
            split_context_words(&pause),
            Some((&pause[..2], "clipboard", &pause[3..]))
        );
        assert_eq!(split_context_words(&["forget", "ab"]), None);
        assert_eq!(split_context_words(&["Work", "rename"]), None);
    }

    #[test]
    fn quoted_parts_are_one_word() {
        let split = |line| words(line);
        assert_eq!(split("  view ab12  on 2 "), ["view", "ab12", "on", "2"]);
        assert_eq!(split(""), Vec::<String>::new());
        assert_eq!(
            split(r#"context Work launch "C:\Program Files\App\app.exe" --new "a b""#),
            [
                "context",
                "Work",
                "launch",
                r"C:\Program Files\App\app.exe",
                "--new",
                "a b"
            ]
        );
        // Quotes inside a word join it; an empty pair is an empty word; an
        // unclosed quote runs to the end.
        assert_eq!(split(r#"a"b c"d "" e"#), ["ab cd", "", "e"]);
        assert_eq!(split(r#"save "My Work"#), ["save", "My Work"]);
    }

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
