//! Shared helpers for the loopback integration tests.
#![allow(dead_code)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use tokio::net::UdpSocket;
use tokio::sync::broadcast;
use wsf_core::protocol::{ALPN_SESSION, Hello, read_frame, write_frame};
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
        .insert(PairedPeer {
            id: peer,
            name: "trusted".into(),
            paired_at: 0,
            addrs: vec![],
        })
        .unwrap();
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

/// Opens a session as `identity` and completes the Hello exchange.
pub async fn raw_session(
    endpoint: &quinn::Endpoint,
    identity: &Identity,
    addr: SocketAddr,
) -> wsf_core::Result<(
    quinn::Connection,
    quinn::SendStream,
    quinn::RecvStream,
    Hello,
)> {
    let conn = raw_connect(endpoint, identity, ALPN_SESSION, addr).await?;
    let (mut send, mut recv) = conn.open_bi().await?;
    let hello = Hello {
        protocol_minor: 0,
        app_version: "test".into(),
        device_name: "raw".into(),
        platform: PlatformInfo::detect(),
    };
    write_frame(&mut send, &hello).await?;
    let reply: Hello = read_frame(&mut recv).await?;
    Ok((conn, send, recv, reply))
}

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
        let (up, down, hole) = (loss_up.clone(), loss_down.clone(), blackhole.clone());
        let task = tokio::spawn(async move {
            let rng = AtomicU64::new(0x9e37_79b9_7f4a_7c15);
            let drop_packet = |percent: &AtomicU32| {
                // xorshift64
                let mut x = rng.load(Ordering::Relaxed);
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                rng.store(x, Ordering::Relaxed);
                hole.load(Ordering::Relaxed)
                    || (x % 100) < u64::from(percent.load(Ordering::Relaxed))
            };
            let mut client: Option<SocketAddr> = None;
            let (mut a, mut b) = (vec![0u8; 65536], vec![0u8; 65536]);
            loop {
                tokio::select! {
                    Ok((n, from)) = front.recv_from(&mut a) => {
                        client = Some(from);
                        if !drop_packet(&up) {
                            let _ = upstream.send_to(&a[..n], target).await;
                        }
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
            task,
        }
    }

    pub fn set_loss(&self, percent: u32) {
        self.loss_up.store(percent, Ordering::Relaxed);
        self.loss_down.store(percent, Ordering::Relaxed);
    }

    pub fn set_blackhole(&self, on: bool) {
        self.blackhole.store(on, Ordering::Relaxed);
    }
}

impl Drop for NetSim {
    fn drop(&mut self) {
        self.task.abort();
    }
}
