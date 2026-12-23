//! Shared helpers for the loopback integration tests.
#![allow(dead_code)]

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::net::UdpSocket;
use tokio::sync::{Notify, broadcast, mpsc};
use tokio::time::Instant;
use wsf_core::kvm::{CaptureFilter, Captured, InjectEvent, InputInjector, Lease, Verdict};
use wsf_core::protocol::{ALPN_SESSION, Button, Hello, ScreenInfo, read_frame, write_frame};
use wsf_core::{
    DeviceId, Identity, Node, NodeConfig, NodeEvent, PairedPeer, PlatformInfo, Timeouts,
    TrustStore, tls,
};

/// Generous upper bound for anything a test waits for.
pub const WAIT: Duration = Duration::from_secs(15);

pub fn timeouts() -> Timeouts {
    Timeouts {
        keep_alive: Duration::from_millis(250),
        idle: Duration::from_secs(2),
        backoff_min: Duration::from_millis(100),
        backoff_max: Duration::from_secs(1),
        handshake: Duration::from_secs(3),
        pairing_step: Duration::from_secs(3),
        pairing: Duration::from_secs(10),
        input_keepalive: Duration::from_millis(100),
        input_silence: Duration::from_millis(600),
        suppress_lease: Duration::from_secs(1),
        display_open: Duration::from_secs(5),
        display_silence: Duration::from_millis(1500),
        display_retry: Duration::from_millis(100),
        clipboard_poll: Duration::from_millis(10),
        context_reply: Duration::from_secs(5),
        window_wait: Duration::from_millis(600),
        window_retry: Duration::from_millis(20),
        desktop_call: Duration::from_secs(5),
        file_stall: Duration::from_secs(10),
    }
}

/// Fresh, empty node home under the system temp directory.
pub fn temp_home(tag: &str) -> PathBuf {
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "wsf-it-{tag}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub fn config(home: PathBuf, bind: SocketAddr, name: &str) -> NodeConfig {
    NodeConfig {
        bind,
        device_name: Some(name.to_string()),
        discovery: false,
        timeouts: timeouts(),
        ..NodeConfig::new(home)
    }
}

pub fn localhost() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

pub async fn start(name: &str) -> Node {
    start_at(temp_home(name), localhost(), name).await
}

pub async fn start_at(home: PathBuf, bind: SocketAddr, name: &str) -> Node {
    Node::start(config(home, bind, name)).await.unwrap()
}

/// Waits for the first event matching `pred`.
pub async fn wait_for(
    rx: &mut broadcast::Receiver<NodeEvent>,
    what: &str,
    mut pred: impl FnMut(&NodeEvent) -> bool,
) -> NodeEvent {
    let result = tokio::time::timeout(WAIT, async {
        loop {
            match rx.recv().await {
                Ok(event) if pred(&event) => return event,
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => panic!("event channel closed"),
            }
        }
    })
    .await;
    result.unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

pub fn is_connected(id: DeviceId) -> impl FnMut(&NodeEvent) -> bool {
    move |e| matches!(e, NodeEvent::Connected { id: i, .. } if *i == id)
}

pub fn is_disconnected(id: DeviceId) -> impl FnMut(&NodeEvent) -> bool {
    move |e| matches!(e, NodeEvent::Disconnected { id: i, .. } if *i == id)
}

/// Pairs `a` (initiator, dialing `addr`) with `b` (responder), both
/// accepting. Returns the codes both sides showed.
pub async fn pair_via(a: &Node, b: &Node, addr: SocketAddr) -> (String, String) {
    let (pa, pb) = tokio::join!(a.pair_with(addr), b.accept_pairing(WAIT));
    let (pa, pb) = (pa.unwrap(), pb.unwrap());
    let codes = (pa.code().to_string(), pb.code().to_string());
    let (ra, rb) = tokio::join!(pa.decide(true), pb.decide(true));
    ra.unwrap();
    rb.unwrap();
    codes
}

/// Pairs and waits until both sides report the session.
pub async fn pair_and_connect(a: &Node, b: &Node) {
    let (mut ea, mut eb) = (a.subscribe(), b.subscribe());
    pair_via(a, b, b.local_addr()).await;
    wait_for(&mut ea, "a connected", is_connected(b.id())).await;
    wait_for(&mut eb, "b connected", is_connected(a.id())).await;
}

/// Adds `peer` to the trust store in `home` before a node starts there.
pub fn trust(home: &std::path::Path, peer: DeviceId) {
    let mut store = TrustStore::load(home).unwrap();
    store
        .insert(PairedPeer::new(peer, "trusted", vec![]))
        .unwrap();
}

/// Waits until `cond` holds, re-checking after every event.
pub async fn until(
    rx: &mut broadcast::Receiver<NodeEvent>,
    what: &str,
    mut cond: impl FnMut() -> bool,
) {
    let result = tokio::time::timeout(WAIT, async {
        while !cond() {
            if let Err(broadcast::error::RecvError::Closed) = rx.recv().await {
                panic!("event channel closed");
            }
        }
    })
    .await;
    result.unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

/// A fresh home with its identity already created.
pub fn new_home(tag: &str) -> (PathBuf, DeviceId) {
    let home = temp_home(tag);
    let id = Identity::load_or_create(&home).unwrap().id();
    (home, id)
}

/// One 1920x1080 screen at 100 %.
pub fn screen() -> ScreenInfo {
    ScreenInfo {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
        scale_milli: 1000,
        primary: true,
    }
}

/// Starts a node in `home` that trusts `trusted` and dials only `dial`
/// (so exactly one session forms per pair), with one screen. With `inject`
/// it records injected input instead of touching the OS.
pub async fn start_kvm(
    home: PathBuf,
    name: &str,
    inject: bool,
    trusted: &[DeviceId],
    dial: &[SocketAddr],
) -> (Node, Arc<Recorder>) {
    start_kvm_with(home, name, inject, trusted, dial, timeouts()).await
}

/// [`start_kvm`] with other timeouts.
pub async fn start_kvm_with(
    home: PathBuf,
    name: &str,
    inject: bool,
    trusted: &[DeviceId],
    dial: &[SocketAddr],
    timeouts: Timeouts,
) -> (Node, Arc<Recorder>) {
    for id in trusted {
        trust(&home, *id);
    }
    let recorder = Arc::new(Recorder::default());
    let mut cfg = config(home, localhost(), name);
    cfg.manual_addrs = dial.to_vec();
    cfg.timeouts = timeouts;
    if inject {
        cfg.injector = Some(Box::new(RecordingInjector(recorder.clone())));
    }
    let node = Node::start(cfg).await.unwrap();
    node.set_local_screens(vec![screen()]);
    (node, recorder)
}

/// [`start_kvm`] of a node that several peers may control at once.
pub async fn start_shared(
    home: PathBuf,
    name: &str,
    trusted: &[DeviceId],
) -> (Node, Arc<Recorder>) {
    for id in trusted {
        trust(&home, *id);
    }
    let recorder = Arc::new(Recorder::default());
    let mut cfg = config(home, localhost(), name);
    cfg.timeouts = timeouts();
    cfg.shared_control = true;
    cfg.injector = Some(Box::new(RecordingInjector(recorder.clone())));
    let node = Node::start(cfg).await.unwrap();
    node.set_local_screens(vec![screen()]);
    (node, recorder)
}

/// Waits until `node` has a session to `peer` and knows its screens.
pub async fn ready(node: &Node, peer: DeviceId) {
    let mut rx = node.subscribe();
    until(&mut rx, "session with screens", || {
        let connected = node
            .peers()
            .iter()
            .any(|p| p.peer.id == peer && p.session.is_some());
        connected && node.screens().1.iter().any(|(id, _)| *id == peer)
    })
    .await;
}

pub fn is_control_started(id: DeviceId) -> impl FnMut(&NodeEvent) -> bool {
    move |e| matches!(e, NodeEvent::ControlStarted { id: i, .. } if *i == id)
}

pub fn is_control_ended(id: DeviceId) -> impl FnMut(&NodeEvent) -> bool {
    move |e| matches!(e, NodeEvent::ControlEnded { id: i, .. } if *i == id)
}

/// The reason of a `ControlEnded` event.
pub fn ended_reason(event: &NodeEvent) -> &str {
    match event {
        NodeEvent::ControlEnded { reason, .. } => reason,
        other => panic!("not ControlEnded: {other:?}"),
    }
}

/// Injected input, recorded instead of reaching the OS.
#[derive(Debug, Default)]
pub struct Recorder {
    events: Mutex<Vec<InjectEvent>>,
    changed: Notify,
}

impl Recorder {
    pub fn events(&self) -> Vec<InjectEvent> {
        self.events.lock().unwrap().clone()
    }

    /// Recorded events other than pointer moves.
    pub fn actions(&self) -> Vec<InjectEvent> {
        self.events()
            .into_iter()
            .filter(|e| !matches!(e, InjectEvent::MoveTo { .. }))
            .collect()
    }

    pub async fn wait_for(&self, what: &str, mut pred: impl FnMut(&[InjectEvent]) -> bool) {
        let result = tokio::time::timeout(WAIT, async {
            loop {
                let changed = self.changed.notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                if pred(&self.events()) {
                    return;
                }
                changed.await;
            }
        })
        .await;
        result.unwrap_or_else(|_| panic!("timed out waiting for {what}: {:?}", self.events()));
    }
}

#[derive(Debug)]
pub struct RecordingInjector(pub Arc<Recorder>);

impl InputInjector for RecordingInjector {
    fn inject(&mut self, event: &InjectEvent) -> wsf_core::Result<()> {
        self.0.events.lock().unwrap().push(*event);
        self.0.changed.notify_waiters();
        Ok(())
    }
}

/// Plays the part of a platform capture hook: runs the real capture filter
/// against the node's lease and queues the reports for the node.
pub struct FakeCapture {
    filter: CaptureFilter,
    lease: Arc<Lease>,
    tx: mpsc::Sender<Captured>,
    pub warps: Arc<Mutex<Vec<(i32, i32)>>>,
}

impl FakeCapture {
    pub fn attach(node: &Node) -> FakeCapture {
        let (tx, rx) = mpsc::channel(1024);
        let warps = Arc::new(Mutex::new(Vec::new()));
        let recorded = warps.clone();
        node.attach_capture(rx, move |x, y| recorded.lock().unwrap().push((x, y)));
        FakeCapture {
            filter: CaptureFilter::default(),
            lease: node.suppression(),
            tx,
            warps,
        }
    }

    /// Returns whether the hook would have swallowed the event.
    fn report(&self, verdict: Verdict) -> bool {
        if let Some(event) = verdict.report {
            self.tx.try_send(event).unwrap();
        }
        verdict.suppress
    }

    pub fn key(&mut self, usage: u16, down: bool) -> bool {
        let v = self.filter.key(usage, down, &self.lease);
        self.report(v)
    }

    pub fn button(&mut self, button: Button, down: bool) -> bool {
        let v = self.filter.button(button, down, &self.lease);
        self.report(v)
    }

    pub fn scroll(&mut self, dx: i32, dy: i32) -> bool {
        let v = self.filter.scroll(dx, dy, &self.lease);
        self.report(v)
    }

    pub fn motion(&mut self, x: i32, y: i32) -> bool {
        let v = self.filter.motion(x, y, &self.lease);
        self.report(v)
    }

    /// Presses and releases Ctrl+Alt+Shift+F12.
    pub fn hotkey(&mut self) {
        use wsf_core::keymap::{F12, LEFT_ALT, LEFT_CTRL, LEFT_SHIFT};
        for k in [LEFT_CTRL, LEFT_ALT, LEFT_SHIFT, F12] {
            self.key(k, true);
        }
        for k in [F12, LEFT_SHIFT, LEFT_ALT, LEFT_CTRL] {
            self.key(k, false);
        }
    }
}

/// A bare quinn client endpoint on loopback.
pub fn raw_endpoint() -> quinn::Endpoint {
    quinn::Endpoint::client(localhost()).unwrap()
}

pub fn transport() -> Arc<quinn::TransportConfig> {
    let t = timeouts();
    tls::transport_config(t.keep_alive, t.idle)
}

/// Connects with `identity` offering `alpn`.
pub async fn raw_connect(
    endpoint: &quinn::Endpoint,
    identity: &Identity,
    alpn: &[u8],
    addr: SocketAddr,
) -> Result<quinn::Connection, quinn::ConnectionError> {
    let config = tls::client_config(identity, alpn, transport()).unwrap();
    endpoint
        .connect_with(config, addr, tls::SERVER_NAME)
        .unwrap()
        .await
}

/// Opens a session as `identity` and completes the Hello exchange, as a
/// peer of protocol minor version 0 (0.1.1).
pub async fn raw_session(
    endpoint: &quinn::Endpoint,
    identity: &Identity,
    addr: SocketAddr,
) -> wsf_core::Result<RawSession> {
    raw_session_minor(endpoint, identity, addr, 0).await
}

pub type RawSession = (
    quinn::Connection,
    quinn::SendStream,
    quinn::RecvStream,
    Hello,
);

/// [`raw_session`] announcing protocol minor version `minor`.
pub async fn raw_session_minor(
    endpoint: &quinn::Endpoint,
    identity: &Identity,
    addr: SocketAddr,
    minor: u16,
) -> wsf_core::Result<RawSession> {
    let conn = raw_connect(endpoint, identity, ALPN_SESSION, addr).await?;
    let (mut send, mut recv) = conn.open_bi().await?;
    let hello = Hello {
        protocol_minor: minor,
        app_version: "test".into(),
        device_name: "raw".into(),
        platform: PlatformInfo::detect(),
    };
    write_frame(&mut send, &hello).await?;
    let reply: Hello = read_frame(&mut recv).await?;
    Ok((conn, send, recv, reply))
}

/// Packets up to this size pass a paced proxy at once.
pub const SMALL_PACKET: usize = 300;
/// Large packets a paced proxy holds; more are dropped.
pub const PACE_QUEUE: usize = 128;
/// How far a paced proxy makes up for a late timer.
const CATCH_UP: Duration = Duration::from_millis(20);

/// UDP impairment proxy for one client. The client sends to
/// [`addr`](NetSim::addr); the proxy forwards from its own upstream socket to
/// the target and relays replies back. Drops packets with a per-direction
/// probability (deterministic generator) or everything while blackholed.
pub struct NetSim {
    pub addr: SocketAddr,
    /// Percent of packets dropped client -> target.
    pub loss_up: Arc<AtomicU32>,
    /// Percent of packets dropped target -> client.
    pub loss_down: Arc<AtomicU32>,
    pub blackhole: Arc<AtomicBool>,
    /// Packets dropped so far, both directions.
    pub dropped: Arc<AtomicU32>,
    /// Microseconds between two large packets client -> target (see
    /// [`NetSim::set_pace`]); 0: no pacing.
    pub pace_us: Arc<AtomicU64>,
    /// While set, large packets client -> target wait and none leaves.
    pub held: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}

impl NetSim {
    pub async fn start(target: SocketAddr) -> NetSim {
        let front = UdpSocket::bind(localhost()).await.unwrap();
        let upstream = UdpSocket::bind(localhost()).await.unwrap();
        let addr = front.local_addr().unwrap();
        let loss_up = Arc::new(AtomicU32::new(0));
        let loss_down = Arc::new(AtomicU32::new(0));
        let blackhole = Arc::new(AtomicBool::new(false));
        let dropped = Arc::new(AtomicU32::new(0));
        let pace_us = Arc::new(AtomicU64::new(0));
        let pace = pace_us.clone();
        let held = Arc::new(AtomicBool::new(false));
        let hold = held.clone();
        let (up, down, hole) = (loss_up.clone(), loss_down.clone(), blackhole.clone());
        let count = dropped.clone();
        let task = tokio::spawn(async move {
            let rng = AtomicU64::new(0x9e37_79b9_7f4a_7c15);
            let drop_packet = |percent: &AtomicU32| {
                // xorshift64
                let mut x = rng.load(Ordering::Relaxed);
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                rng.store(x, Ordering::Relaxed);
                let drop = hole.load(Ordering::Relaxed)
                    || (x % 100) < u64::from(percent.load(Ordering::Relaxed));
                if drop {
                    count.fetch_add(1, Ordering::Relaxed);
                }
                drop
            };
            let mut client: Option<SocketAddr> = None;
            let (mut a, mut b) = (vec![0u8; 65536], vec![0u8; 65536]);
            // Large packets waiting while paced, and when the next may go.
            let mut queue: VecDeque<Vec<u8>> = VecDeque::new();
            let mut next = Instant::now();
            loop {
                let paced = Duration::from_micros(pace.load(Ordering::Relaxed));
                let waiting = !queue.is_empty() && !hold.load(Ordering::Relaxed);
                tokio::select! {
                    Ok((n, from)) = front.recv_from(&mut a) => {
                        client = Some(from);
                        if drop_packet(&up) {
                            continue;
                        }
                        let holding = hold.load(Ordering::Relaxed);
                        if n <= SMALL_PACKET || (paced.is_zero() && !holding && queue.is_empty()) {
                            let _ = upstream.send_to(&a[..n], target).await;
                        } else if queue.len() < PACE_QUEUE {
                            queue.push_back(a[..n].to_vec());
                        } else {
                            count.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    () = tokio::time::sleep_until(next), if waiting => {
                        let now = Instant::now();
                        if let Some(packet) = queue.pop_front()
                            && !hole.load(Ordering::Relaxed)
                        {
                            let _ = upstream.send_to(&packet, target).await;
                        }
                        // One packet per `paced` on average: a late timer is
                        // made up, a pause is not.
                        next = (next + paced).max(now.checked_sub(CATCH_UP).unwrap_or(now));
                    }
                    Ok((n, _)) = upstream.recv_from(&mut b) => {
                        if let Some(client) = client && !drop_packet(&down) {
                            let _ = front.send_to(&b[..n], client).await;
                        }
                    }
                }
            }
        });
        NetSim {
            addr,
            loss_up,
            loss_down,
            blackhole,
            dropped,
            pace_us,
            held,
            task,
        }
    }

    pub fn set_loss(&self, percent: u32) {
        self.loss_up.store(percent, Ordering::Relaxed);
        self.loss_down.store(percent, Ordering::Relaxed);
    }

    pub fn dropped(&self) -> u32 {
        self.dropped.load(Ordering::Relaxed)
    }

    pub fn set_blackhole(&self, on: bool) {
        self.blackhole.store(on, Ordering::Relaxed);
    }

    /// Holds large packets client -> target (`true`): they wait in the queue
    /// and none leaves, so a file stops moving at once and stays running,
    /// however fast the machine is; small ones still pass, so the session
    /// lives. `false` lets them go at the pace set.
    pub fn hold(&self, on: bool) {
        self.held.store(on, Ordering::Relaxed);
        // The proxy's loop sees the change at its next packet; keepalives
        // come every quarter of a second.
    }

    /// Slows client -> target down: packets over [`SMALL_PACKET`] bytes (a
    /// file's data) leave one per `pace` on average, through a queue of
    /// [`PACE_QUEUE`] (more are dropped, as a router would); smaller ones
    /// (acknowledgements, keepalives, input alone) pass at once. The proxy
    /// never sleeps, so the other direction and the timing do not depend on
    /// the timer's resolution or the machine's load.
    pub fn set_pace(&self, pace: Duration) {
        let micros = u64::try_from(pace.as_micros()).unwrap_or(u64::MAX);
        self.pace_us.store(micros, Ordering::Relaxed);
    }
}

impl Drop for NetSim {
    fn drop(&mut self) {
        self.task.abort();
    }
}
