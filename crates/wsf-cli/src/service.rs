//! The service: a running node, the state its clients share (pairing prompt,
//! event lines) and the [`Handler`] that serves them over the control channel.

use std::collections::VecDeque;
use std::env;
use std::future::Future;
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::sync::{broadcast, watch};
use wsf_core::control::{
    AudioInfo, AudioOutputInfo, ContextInfo, DeviceInfo, DisplayInfo, Event, EventLine, Handler,
    KeyMapInfo, LineKind, MAX_LINE_TEXT, MAX_LINES, OsPermission, OwnershipInfo, PairingInfo,
    PairingPrompt, PeerInfo, PeerScreens, Running, ServiceSettings, SessionView, Snapshot,
};
use wsf_core::keymap::key_name;
use wsf_core::kvm::Ownership;
use wsf_core::protocol::{ALPN_SESSION, APP_VERSION, PROTOCOL_MINOR, ScreenInfo};
use wsf_core::video::{DisplayMode, monitor_mode};
use wsf_core::{Node, NodeEvent, PendingPairing, Timeouts};

use crate::commands::{self, describe_audio_config, describe_config, describe_event, peer_os};

#[derive(Clone)]
pub struct Service(Arc<Inner>);

pub struct Inner {
    pub node: Arc<Node>,
    pub home: PathBuf,
    /// The settings in effect.
    pub settings: ServiceSettings,
    running: Running,
    permissions: Vec<OsPermission>,
    events: broadcast::Sender<Event>,
    state: Mutex<State>,
    stop: watch::Sender<bool>,
}

impl Deref for Service {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

#[derive(Default)]
struct State {
    /// At most one; a newer one replaces it, which rejects it.
    prompt: Option<(PairingPrompt, PendingPairing)>,
    last_prompt: u64,
    /// Length of the pairing window last asked for, and when the open one
    /// closes.
    window_secs: u64,
    window_until: Option<Instant>,
    lines: VecDeque<EventLine>,
    /// What the viewer said each local screen shows one to one, kept by the
    /// screen poll so that a snapshot neither waits for the viewer nor asks
    /// the OS.
    native_modes: Vec<(ScreenInfo, DisplayMode)>,
}

impl Service {
    /// Keeps the screens' native modes for snapshots.
    pub fn set_native_modes(&self, modes: Vec<(ScreenInfo, DisplayMode)>) {
        self.state().native_modes = modes;
    }

    /// What `screen` shows one to one, from the cache without asking the viewer.
    pub fn native_mode(&self, screen: &ScreenInfo) -> DisplayMode {
        native_mode(&self.state().native_modes, screen)
    }

    pub fn new(
        node: Arc<Node>,
        home: PathBuf,
        settings: ServiceSettings,
        running: Running,
        permissions: Vec<OsPermission>,
    ) -> Service {
        Service(Arc::new(Inner {
            node,
            home,
            settings,
            running,
            permissions,
            events: broadcast::channel(256).0,
            state: Mutex::default(),
            stop: watch::channel(false).0,
        }))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    /// Publishes a line and keeps it for snapshots.
    pub fn line(&self, kind: LineKind, mut text: String) {
        if text.len() > MAX_LINE_TEXT {
            let mut end = MAX_LINE_TEXT;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
        }
        let line = EventLine {
            time_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            kind,
            text,
        };
        {
            let mut st = self.state();
            if st.lines.len() == MAX_LINES {
                st.lines.pop_front();
            }
            st.lines.push_back(line.clone());
        }
        let _ = self.events.send(Event::Line(line));
    }

    fn changed(&self) {
        let _ = self.events.send(Event::Changed);
    }

    /// Shows a pairing that reached the code comparison. An unanswered
    /// older one is rejected.
    pub fn prompt(&self, pending: PendingPairing, initiated: bool) {
        let prompt = {
            let mut st = self.state();
            st.last_prompt += 1;
            let prompt = PairingPrompt {
                id: st.last_prompt,
                code: pending.code().to_string(),
                peer: pending.peer_id(),
                name: pending.peer_name().to_string(),
                platform: pending.peer_platform().to_string(),
                initiated,
            };
            st.prompt = Some((prompt.clone(), pending));
            prompt
        };
        let svc = self.clone();
        let id = prompt.id;
        tokio::spawn(async move {
            tokio::time::sleep(Timeouts::default().pairing).await;
            svc.expire(id);
        });
        let _ = self.events.send(Event::Pairing {
            prompt: Some(prompt),
        });
        self.changed();
    }

    /// Rejects and removes the prompt `id` if it is still the pending one.
    fn expire(&self, id: u64) {
        let expired = {
            let mut st = self.state();
            match st.prompt.take() {
                Some((prompt, _pending)) if prompt.id == id => prompt,
                other => {
                    st.prompt = other;
                    return;
                }
            }
        };
        let _ = self.events.send(Event::Pairing { prompt: None });
        self.changed();
        self.line(
            LineKind::Pairing,
            format!(
                "pairing timed out with {} {}",
                expired.peer.short(),
                expired.name
            ),
        );
    }

    /// Answers the pending prompt `id`; any other id changes nothing.
    pub fn answer(&self, id: u64, accept: bool) -> Result<(), String> {
        let pending = {
            let mut st = self.state();
            match st.prompt.take() {
                Some((prompt, pending)) if prompt.id == id => pending,
                other => {
                    st.prompt = other;
                    return Err(format!("no pairing prompt {id} is waiting for an answer"));
                }
            }
        };
        let _ = self.events.send(Event::Pairing { prompt: None });
        self.changed();
        let svc = self.clone();
        tokio::spawn(async move {
            let text = match pending.decide(accept).await {
                Ok(peer) => format!("pairing succeeded with {} {}", peer.id.short(), peer.name),
                Err(e) => format!("pairing failed: {e}"),
            };
            svc.line(LineKind::Pairing, text);
            svc.changed();
        });
        Ok(())
    }

    /// Rejects the pending prompt, if any.
    pub fn drop_prompt(&self) {
        let prompt = self.state().prompt.take();
        drop(prompt);
    }

    /// `accept` asked for a window of `secs`.
    pub fn window_requested(&self, secs: u64) {
        self.state().window_secs = secs;
    }

    pub fn shutdown(&self) {
        self.stop.send_replace(true);
    }

    pub async fn stopped(&self) {
        let mut stop = self.stop.subscribe();
        let _ = stop.wait_for(|stop| *stop).await;
    }

    /// Runs a console command line; a success may have changed state.
    pub async fn run_line(&self, line: &str) -> anyhow::Result<String> {
        let text = commands::command(self, line).await?;
        self.changed();
        Ok(text)
    }

    /// Turns node events into lines until the node stops.
    pub async fn forward_node_events(self, mut events: broadcast::Receiver<NodeEvent>) {
        loop {
            let event = match events.recv().await {
                Ok(event) => event,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return,
            };
            if let NodeEvent::PairingWindow { open } = event {
                let mut st = self.state();
                st.window_until =
                    open.then(|| Instant::now() + Duration::from_secs(st.window_secs));
            }
            let (kind, text) = describe_event(&self.node, &event);
            for text in text.lines() {
                self.line(kind, text.to_string());
            }
            self.changed();
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let node = &self.node;
        let id = node.id();
        let peers = node.peers();
        let (local_screens, peer_screens) = node.screens();
        let keymaps = peers
            .iter()
            .filter_map(|p| {
                let map = node.keymap(p.peer.id)?;
                let os = peer_os(node, p.peer.id);
                Some(KeyMapInfo {
                    peer: p.peer.id,
                    entries: map
                        .entries()
                        .map(|(from, to)| {
                            (
                                key_name(from, Some(env::consts::OS)),
                                key_name(to, os.as_deref()),
                            )
                        })
                        .collect(),
                    fkeys: map.fkeys.to_string(),
                    presets: map
                        .contained_presets()
                        .into_iter()
                        .map(String::from)
                        .collect(),
                })
            })
            .collect();
        let contexts = node.contexts();
        let (monitors, monitors_at) = node.monitors();
        let files = node.files();
        let st = self.state();
        let native_modes = (local_screens.iter())
            .map(|screen| native_mode(&st.native_modes, screen))
            .collect();
        let secs_left = st
            .window_until
            .map(|until| until.saturating_duration_since(Instant::now()).as_secs());
        // In this order: one who takes the place of another in between is still named.
        let ownership = node.ownership();
        let mut also_controlling = node.controllers();
        also_controlling.retain(|id| Some(*id) != ownership.peer());
        Snapshot {
            device: DeviceInfo {
                id,
                short: id.short(),
                name: node.name().to_string(),
                platform: node.platform().to_string(),
                listen: node.local_addr(),
                app_version: APP_VERSION.to_string(),
                protocol: format!(
                    "{} minor {PROTOCOL_MINOR}",
                    String::from_utf8_lossy(ALPN_SESSION)
                ),
            },
            settings: self.settings,
            saved: ServiceSettings::load(&self.home).unwrap_or_default(),
            running: self.running,
            permissions: self.permissions.clone(),
            peers: peers
                .into_iter()
                .map(|p| PeerInfo {
                    session: p.session.map(|s| SessionView {
                        addr: s.addr,
                        rtt_ms: s.rtt.as_secs_f64() * 1000.0,
                        since: s
                            .since
                            .duration_since(UNIX_EPOCH)
                            .map_or(0, |d| d.as_secs()),
                        dialed_by_self: s.dialed_by_self,
                        platform: s.platform.to_string(),
                        os: s.platform.os,
                        protocol_minor: s.protocol_minor,
                    }),
                    peer: p.peer,
                    clipboard_shared: p.clipboard_shared,
                    placement: p.placement,
                })
                .collect(),
            discovered: node.discovered(),
            ownership: match ownership {
                Ownership::Local => OwnershipInfo::Local,
                Ownership::Controlling { peer, .. } => OwnershipInfo::Controlling { peer },
                Ownership::ControlledBy { peer, .. } => OwnershipInfo::ControlledBy { peer },
            },
            also_controlling,
            displays: node
                .displays()
                .into_iter()
                .map(|d| DisplayInfo {
                    role: d.role,
                    peer: d.peer,
                    target: d.target,
                    screen: d.screen,
                    state: d.state.to_string(),
                    config: d.config.map(|c| describe_config(&c)),
                    stats: d.stats.map_or_else(Vec::new, |s| {
                        s.to_string().lines().map(String::from).collect()
                    }),
                })
                .collect(),
            native_modes,
            local_screens,
            peer_screens: peer_screens
                .into_iter()
                .map(|(peer, screens)| PeerScreens { peer, screens })
                .collect(),
            keymaps,
            audio: node
                .audio()
                .into_iter()
                .map(|a| AudioInfo {
                    role: a.role,
                    peer: a.peer,
                    source: a.source,
                    state: a.state.to_string(),
                    config: a.config.map(|c| describe_audio_config(&c)),
                    volume: a.volume,
                    muted: a.muted,
                    to: a.to,
                    stats: a.stats.map(|s| vec![s.to_string()]).unwrap_or_default(),
                })
                .collect(),
            audio_capture: node.audio_sources().to_vec(),
            virtual_microphone: node.virtual_microphone(),
            virtual_camera: node.virtual_camera(),
            audio_outputs: node
                .audio_outputs()
                .into_iter()
                .map(|o| AudioOutputInfo {
                    to: o.to,
                    gaps: o.gaps,
                })
                .collect(),
            pairing: PairingInfo {
                window_open: secs_left.is_some(),
                window_secs_left: secs_left.unwrap_or(0),
                prompt: st.prompt.as_ref().map(|(prompt, _)| prompt.clone()),
            },
            lines: st.lines.iter().cloned().collect(),
            contexts: (contexts.contexts.into_iter())
                .map(|c| ContextInfo {
                    id: c.context.id.to_string(),
                    name: c.context.name,
                    devices: c.context.devices,
                    active: c.active,
                    matches: c.matches,
                    items: c.items,
                    clipboard_off: c.context.clipboard_off,
                    saved_at: c.context.saved_at,
                    actions: c.context.actions.clone(),
                    quiet: c.context.quiet,
                })
                .collect(),
            context_report: contexts.report,
            context_busy: contexts.busy,
            desktop: node.desktop(),
            monitors,
            monitors_at,
            key_storage: node.key_storage().to_string(),
            transfers: files.transfers,
            files_folder: files.folder,
            files_limit_gb: files.limit_gb,
            files: true,
            clips: node.clips(),
        }
    }
}

impl Handler for Service {
    fn snapshot(&self) -> Snapshot {
        Service::snapshot(self)
    }

    fn run(&self, line: String) -> impl Future<Output = Result<String, String>> + Send {
        let svc = self.clone();
        async move { svc.run_line(&line).await.map_err(|e| format!("{e:#}")) }
    }

    fn pair_answer(&self, prompt: u64, accept: bool) -> Result<(), String> {
        self.answer(prompt, accept)
    }

    fn clip_thumbnail(&self, id: u32) -> Option<Vec<u8>> {
        self.node.clip_thumbnail(id)
    }

    fn events(&self) -> &broadcast::Sender<Event> {
        &self.events
    }

    fn shutdown(&self) {
        Service::shutdown(self);
    }
}

/// The cached mode of `screen`, else its size in pointer units.
fn native_mode(cached: &[(ScreenInfo, DisplayMode)], screen: &ScreenInfo) -> DisplayMode {
    let found = cached.iter().find(|(s, _)| s == screen);
    found.map_or_else(|| monitor_mode(screen), |(_, mode)| *mode)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wsf_core::control::{Client, Request, Server};
    use wsf_core::{DeviceId, NodeConfig, PairedPeer, TrustStore};

    fn temp_home(tag: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("wsf-cli-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    async fn start(home: &std::path::Path) -> Service {
        let cfg = NodeConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            discovery: false,
            ..NodeConfig::new(home.to_path_buf())
        };
        let node = Arc::new(Node::start(cfg).await.unwrap());
        let svc = Service::new(
            node.clone(),
            home.to_path_buf(),
            ServiceSettings::default(),
            Running::default(),
            Vec::new(),
        );
        tokio::spawn(svc.clone().forward_node_events(node.subscribe()));
        svc
    }

    async fn within<T>(f: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(20), f)
            .await
            .expect("timed out")
    }

    #[tokio::test]
    async fn two_clients_see_one_state() {
        let home = temp_home("two-clients");
        let peer = DeviceId([7; 32]);
        let mut trust = TrustStore::load(&home).unwrap();
        trust
            .insert(PairedPeer::new(peer, "other", Vec::new()))
            .unwrap();
        let svc = start(&home).await;
        let server = Server::new(Arc::new(svc.clone()));
        let mut clients = Vec::new();
        for _ in 0..2 {
            let (client, service) = tokio::io::duplex(64 * 1024);
            server.accept(service);
            clients.push(Client::connect(client).await.unwrap());
        }
        let [mut a, mut b] = <[_; 2]>::try_from(clients).ok().unwrap();
        b.request(Request::Subscribe).await.unwrap();
        let before = b.snapshot().await.unwrap();
        assert!(!before.peers[0].peer.allow_clipboard);

        a.run(&format!("allow {peer} clipboard")).await.unwrap();
        while within(b.next_event()).await.unwrap() != Event::Changed {}
        let after = b.snapshot().await.unwrap();
        assert!(after.peers[0].peer.allow_clipboard);
        assert_eq!(after.peers, a.snapshot().await.unwrap().peers);

        svc.node.shutdown().await;
        let _ = std::fs::remove_dir_all(home);
    }

    #[tokio::test]
    async fn only_the_pending_prompt_can_be_answered() {
        let (home_a, home_b) = (temp_home("prompt-a"), temp_home("prompt-b"));
        let (a, b) = (start(&home_a).await, start(&home_b).await);
        let mut b_events = b.node.subscribe();
        let responder = b.node.clone();
        let accepted =
            tokio::spawn(async move { responder.accept_pairing(Duration::from_secs(30)).await });
        while within(b_events.recv()).await.unwrap() != (NodeEvent::PairingWindow { open: true }) {}
        let pending = within(a.node.pair_with(b.node.local_addr())).await.unwrap();
        a.prompt(pending, true);
        let id = a.snapshot().pairing.prompt.unwrap().id;

        assert!(a.answer(id + 1, true).is_err());
        assert!(a.answer(id - 1, true).is_err());
        assert_eq!(a.snapshot().pairing.prompt.map(|p| p.id), Some(id));

        a.answer(id, false).unwrap();
        assert!(a.snapshot().pairing.prompt.is_none());
        assert!(a.answer(id, true).is_err());

        drop(within(accepted).await);
        a.node.shutdown().await;
        b.node.shutdown().await;
        let _ = std::fs::remove_dir_all(home_a);
        let _ = std::fs::remove_dir_all(home_b);
    }
}
