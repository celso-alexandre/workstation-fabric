//! The node: one QUIC endpoint for both directions, accept loop, dial
//! supervisors, sessions, pairing window and events.
//!
//! After a crash (no `Goodbye`) the surviving side keeps a stale session
//! until the idle timeout; the restarted node may be refused as `DUPLICATE`
//! until then and connects on a later attempt.
//!
//! Control episodes (input stream, pointer datagrams) live in `input`,
//! display streams in `display`, audio streams in `audio`, the shared clipboard
//! in `clipboard` with its history in `history`, workstation contexts in `context`, file transfer in `files`,
//! staying awake together and waking a display in `awake`.

mod audio;
mod awake;
mod clipboard;
mod context;
mod desktop;
mod display;
mod files;
mod history;
mod input;
mod wol;

pub use wol::{WolStatus, format_mac, parse_mac};

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::future::Future;
use std::net::{Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, broadcast, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, timeout};
use tracing::{debug, info, warn};

use crate::audio::{AudioConfig, AudioHost, AudioSource};
use crate::clip::{ClipKind, ClipProblem};
use crate::context::{ContextAction, ContextId, ContextReport, ContextStore, ItemReport};
use crate::desktop::{Desktop, DesktopAbilities, Monitor};
use crate::discovery::{self, DiscoveredPeer, Discovery};
use crate::files::{Disk, StandInDisk, TransferInfo};
use crate::identity::KeyStore;
use crate::kvm::{InjectEvent, InputInjector, Layout, Lease, Ownership, Side};
use crate::lan::{LanSocket, allowed};
use crate::pairing::{self, Exchange, Local, PendingPairing, format_code};
use crate::protocol::{
    ALPN_MEDIA, ALPN_PAIR, ALPN_SESSION, APP_VERSION, AudioEnd, Control, DisplayEnd, GoodbyeReason,
    Hello, PROTOCOL_MINOR, RevokeReason, ScreenInfo, StreamOpen, close, encode_frame, read_frame,
    sanitize, valid_screens, write_frame,
};
use crate::tls::{self, SERVER_NAME, peer_info};
use crate::topology::KvmController;
use crate::trust::{Capability, canonical};
use crate::video::{
    CameraHost, DisplayHost, DisplayTarget, DisplayViewer, StreamConfig, VirtualCamera,
};
use crate::{
    DeviceId, Error, Identity, PairedPeer, PlatformInfo, Result, TrustStore, lock_home, read_json,
    write_json,
};
pub use audio::{AudioRole, AudioStats, AudioStatus};
pub use clipboard::Clipboard;
pub use context::{ContextStatus, ContextsStatus};
pub use display::{DisplayRole, DisplayState, DisplayStats, DisplayStatus};
pub use files::FilesStatus;

/// Default UDP port.
pub const DEFAULT_PORT: u16 = 47800;
/// Cap on connections that are still handshaking or have not finished their
/// `Hello` or pairing exchange. Extra incoming connections are refused.
const MAX_UNAUTHENTICATED: usize = 32;
/// How long closed connections may take to drain at shutdown. quinn keeps one
/// whose first packet already closed it, as when the peer cancels a dial, until
/// the idle timeout.
const DRAIN: Duration = Duration::from_secs(1);
/// Socket buffers. Windows defaults to 64 KiB, less than one keyframe.
const SOCKET_BUFFER: usize = 4 * 1024 * 1024;

/// Protocol timing. Production values are the defaults; tests shrink them.
#[derive(Debug, Clone)]
pub struct Timeouts {
    pub keep_alive: Duration,
    pub idle: Duration,
    pub backoff_min: Duration,
    pub backoff_max: Duration,
    /// Bounds a QUIC handshake and, separately, the `Hello` exchange.
    pub handshake: Duration,
    /// Bounds each pairing step that does not wait for a user.
    pub pairing_step: Duration,
    /// Bounds a whole pairing attempt, including the user decision.
    pub pairing: Duration,
    /// Each side of a control episode sends `Keepalive` when nothing else
    /// went out on the input stream for this long.
    pub input_keepalive: Duration,
    /// A control episode ends when nothing arrives on the input stream for
    /// this long.
    pub input_silence: Duration,
    /// Length of the local suppression lease, renewed every keepalive tick.
    pub suppress_lease: Duration,
    /// Bounds the answer to a display request: creating a virtual display or
    /// a permission dialog on the source takes time.
    pub display_open: Duration,
    /// A display stream ends when no media datagram arrives for this long.
    pub display_silence: Duration,
    /// First pause before an ended display stream is requested again. It
    /// doubles up to `backoff_max`.
    pub display_retry: Duration,
    /// How often the local clipboard's change counter is read while the
    /// clipboard is shared.
    pub clipboard_poll: Duration,
    /// Bounds a request to a peer about a workstation context, from opening
    /// the stream to its reply.
    pub context_reply: Duration,
    /// How long a placement after a launch in the same switch waits for a
    /// window of the program, trying every `window_retry`.
    pub window_wait: Duration,
    pub window_retry: Duration,
    /// Bounds a call to the desktop adapter; asking for the monitors gets
    /// twice as long.
    pub desktop_call: Duration,
    /// A file transfer fails when no byte moves for this long.
    pub file_stall: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Timeouts {
            keep_alive: Duration::from_secs(2),
            idle: Duration::from_secs(8),
            backoff_min: Duration::from_millis(500),
            backoff_max: Duration::from_secs(15),
            handshake: Duration::from_secs(5),
            pairing_step: Duration::from_secs(10),
            pairing: Duration::from_secs(120),
            input_keepalive: Duration::from_millis(100),
            input_silence: Duration::from_millis(500),
            suppress_lease: Duration::from_millis(750),
            display_open: Duration::from_secs(30),
            display_silence: Duration::from_secs(3),
            display_retry: Duration::from_secs(1),
            clipboard_poll: Duration::from_millis(250),
            context_reply: Duration::from_secs(20),
            window_wait: Duration::from_secs(10),
            window_retry: Duration::from_millis(250),
            desktop_call: Duration::from_secs(15),
            file_stall: Duration::from_secs(30),
        }
    }
}

pub struct NodeConfig {
    pub home: PathBuf,
    /// Default `[::]:47800`, dual stack, falling back to `0.0.0.0`.
    pub bind: SocketAddr,
    /// Sets and persists the device name. `None` keeps the stored name, or
    /// uses the host name on first start.
    pub device_name: Option<String>,
    /// mDNS advertisement and browsing.
    pub discovery: bool,
    /// Extra dial candidates tried for every paired peer.
    pub manual_addrs: Vec<SocketAddr>,
    pub timeouts: Timeouts,
    /// Injects input when a peer controls this device. Without one, control
    /// requests are answered `Unsupported`.
    pub injector: Option<Box<dyn InputInjector>>,
    /// Let several peers with permission control this device at the same time.
    pub shared_control: bool,
    /// Share the clipboard with a peer only while a picture runs between the
    /// two, in either direction.
    pub clipboard_viewing: bool,
    /// Streams this device's displays. Without one, display requests are
    /// answered `Unsupported`.
    pub display_host: Option<Box<dyn DisplayHost>>,
    /// Shows displays of peers.
    pub display_viewer: Option<Box<dyn DisplayViewer>>,
    /// Gives this device's camera to peers. Without one, requests for it are
    /// answered `Unsupported`.
    pub camera_host: Option<Box<dyn CameraHost>>,
    /// Takes the camera of a peer.
    pub virtual_camera: Option<Box<dyn VirtualCamera>>,
    /// Reads and writes the local clipboard. Without one, the clipboard
    /// permission is kept but nothing is shared.
    pub clipboard: Option<Box<dyn Clipboard>>,
    /// Captures sounds for peers and plays theirs. Without one, audio
    /// requests are answered `Unsupported` and nothing is played.
    pub audio_host: Option<Box<dyn AudioHost>>,
    /// Runs the local actions of contexts and holds notifications. Without
    /// one, every action fails with what this device cannot do.
    pub desktop: Option<Box<dyn Desktop>>,
    /// The OS credential store the identity key moves into. Without one it
    /// stays in `identity.key`.
    pub key_store: Option<Box<dyn KeyStore>>,
    /// Free space and the marks of received files. The default reports
    /// unlimited space and marks nothing.
    pub disk: Arc<dyn Disk>,
    /// Where received files go unless `files.json` names a folder. `None`
    /// (the default): no receiving folder, so every file is refused.
    pub default_folder: Option<PathBuf>,
}

impl NodeConfig {
    pub fn new(home: PathBuf) -> NodeConfig {
        NodeConfig {
            home,
            bind: SocketAddr::new(Ipv6Addr::UNSPECIFIED.into(), DEFAULT_PORT),
            device_name: None,
            discovery: true,
            manual_addrs: Vec::new(),
            timeouts: Timeouts::default(),
            injector: None,
            shared_control: false,
            clipboard_viewing: false,
            display_host: None,
            display_viewer: None,
            camera_host: None,
            virtual_camera: None,
            clipboard: None,
            audio_host: None,
            desktop: None,
            key_store: None,
            disk: Arc::new(StandInDisk::default()),
            default_folder: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeEvent {
    Discovered(DiscoveredPeer),
    DiscoveryLost {
        id: DeviceId,
    },
    Connected {
        id: DeviceId,
        name: String,
        addr: SocketAddr,
    },
    Disconnected {
        id: DeviceId,
        reason: String,
    },
    Paired {
        id: DeviceId,
        name: String,
    },
    Unpaired {
        id: DeviceId,
        by_peer: bool,
    },
    PairingWindow {
        open: bool,
    },
    /// A peer announced its screens.
    PeerScreens {
        id: DeviceId,
        screens: Vec<ScreenInfo>,
    },
    ControlStarted {
        id: DeviceId,
        role: ControlRole,
    },
    /// Also reported for a request that was rejected or failed.
    ControlEnded {
        id: DeviceId,
        role: ControlRole,
        reason: String,
    },
    /// `target` is a display of the source: of this device as the source, of
    /// the peer as the viewer.
    DisplayStarted {
        id: DeviceId,
        role: DisplayRole,
        stream: u32,
        config: StreamConfig,
        target: DisplayTarget,
    },
    /// Also reported by the viewer for a request that was rejected or failed,
    /// once while the reason stays the same.
    DisplayEnded {
        id: DeviceId,
        role: DisplayRole,
        stream: u32,
        target: DisplayTarget,
        reason: String,
    },
    /// The clipboard became shared with a peer (both allow each other, the
    /// session is up, this device has a clipboard adapter), or stopped being
    /// shared.
    Clipboard {
        id: DeviceId,
        shared: bool,
    },
    AudioStarted {
        id: DeviceId,
        role: AudioRole,
        source: AudioSource,
        stream: u32,
        config: AudioConfig,
    },
    /// Also reported by the listener for a request that was rejected or failed,
    /// once while the reason stays the same.
    AudioEnded {
        id: DeviceId,
        role: AudioRole,
        source: AudioSource,
        stream: u32,
        reason: String,
    },
    /// An operation on a context started on this device did its own part and
    /// now asks `devices` devices.
    ContextWaiting {
        name: String,
        op: ContextAction,
        devices: usize,
    },
    /// An operation on a context started on this device ended, with what
    /// each device did.
    ContextDone {
        report: ContextReport,
    },
    /// A peer saved, switched, renamed or deleted this device's part of a
    /// context. `changed` and `failed` count its items.
    ContextApplied {
        by: DeviceId,
        id: ContextId,
        name: String,
        op: ContextAction,
        changed: usize,
        failed: usize,
        /// The items that failed, with this device's own texts: they stay
        /// here, while the peer gets generic ones for the actions.
        failures: Vec<ItemReport>,
    },
    /// Holding this device's notifications (`on`) or letting them show again
    /// failed. Once per change.
    QuietFailed {
        on: bool,
        reason: String,
    },
    /// A file transfer was queued, started or ended.
    Transfer(TransferInfo),
    /// Bytes of running transfers or clips moved; at most four a second for
    /// all of them together.
    TransferProgress,
    /// A copy in the clipboard history was added, went on its way or ended
    /// there. Never carries content or a file name.
    Clip {
        kind: ClipKind,
        /// The other device, unless it goes to none.
        peer: Option<DeviceId>,
        /// It comes from `peer`.
        incoming: bool,
        /// Why it did not get to the other clipboard.
        problem: Option<ClipProblem>,
    },
    /// The user of a peer asks for this device's display to be turned on.
    WakeRequested {
        id: DeviceId,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlRole {
    /// This device sends its input to the peer.
    Controlling,
    /// The peer sends its input to this device.
    Controlled,
}

impl std::fmt::Display for ControlRole {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ControlRole::Controlling => "controlling",
            ControlRole::Controlled => "controlled",
        })
    }
}

#[derive(Debug, Clone)]
pub struct PeerStatus {
    pub peer: PairedPeer,
    pub session: Option<SessionInfo>,
    pub placement: Option<Side>,
    /// The clipboard is shared with this peer now.
    pub clipboard_shared: bool,
}

#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub addr: SocketAddr,
    pub rtt: Duration,
    pub since: SystemTime,
    pub dialed_by_self: bool,
    pub app_version: String,
    pub platform: PlatformInfo,
    /// The minor protocol version of its `Hello`.
    pub protocol_minor: u16,
}

#[derive(Serialize, Deserialize)]
struct NodeFile {
    device_name: String,
}

#[derive(Clone)]
struct Session {
    sid: u64,
    conn: quinn::Connection,
    send: Arc<tokio::sync::Mutex<quinn::SendStream>>,
    pings: Arc<Mutex<HashMap<u64, oneshot::Sender<()>>>>,
    hello: Hello,
    since: SystemTime,
    dialed_by_self: bool,
}

enum Window {
    Closed,
    Open {
        generation: u64,
        responder: oneshot::Sender<Result<PendingPairing>>,
    },
    /// The single attempt this window admitted is running.
    Busy,
}

struct State {
    trust: TrustStore,
    sessions: HashMap<DeviceId, Session>,
    /// Every served session connection by session ID, including duplicates
    /// that are no longer the active one but still open.
    live: HashMap<u64, (DeviceId, quinn::Connection)>,
    supervisors: HashMap<DeviceId, (Arc<Notify>, JoinHandle<()>)>,
    discovered: HashMap<DeviceId, DiscoveredPeer>,
    /// Peers whose computers are being started.
    rousing: HashSet<DeviceId>,
    window: Window,
    window_generation: u64,
    closing: bool,
    ownership: Ownership,
    /// The control episode in either direction (at most one exists).
    episode: Option<input::Episode>,
    /// Others that control this device at the same time as the one in `episode`.
    guests: BTreeMap<DeviceId, input::Episode>,
    next_episode: u32,
    kvm: KvmController,
    layout: Layout,
    local_screens: Vec<ScreenInfo>,
    peer_screens: HashMap<DeviceId, Vec<ScreenInfo>>,
    /// Displays and the camera of peers that this device shows or wants to
    /// show, oldest first, and those of this device that peers watch.
    views: BTreeMap<u64, display::View>,
    sources: BTreeMap<u64, display::Source>,
    /// Sounds of peers that this device plays or wants to play, and sounds of
    /// this device that peers hear.
    listens: BTreeMap<u64, audio::Incoming>,
    speaking: BTreeMap<u64, audio::Outgoing>,
    /// Display and audio streams waiting for their media connection, by peer
    /// and stream.
    pending_media: HashMap<(DeviceId, u32), oneshot::Sender<quinn::Connection>>,
    clipboard: clipboard::Sharing,
    /// This device's parts of workstation contexts.
    contexts: ContextStore,
    /// The report of the last operation started here that ended.
    context_report: Option<ContextReport>,
    /// Operations started here that wait for peers.
    context_busy: usize,
    /// Notifications should be held now: the active context is quiet and a
    /// peer controls this device.
    quiet_wanted: bool,
    /// The last list of monitors asked for, and when (seconds since the Unix
    /// epoch).
    monitors: Option<(Vec<Monitor>, u64)>,
    /// File transfers and the receiving folder.
    files: files::Files,
    /// Until when this device stays awake for each peer that said it is in
    /// use. Counts only while the peer is allowed.
    awake_until: HashMap<DeviceId, Instant>,
}

impl State {
    fn connections_to(&self, peer: DeviceId) -> Vec<quinn::Connection> {
        self.live
            .values()
            .filter(|(p, _)| *p == peer)
            .map(|(_, c)| c.clone())
            .collect()
    }
}

struct Inner {
    /// Runtime the node was started on; all node tasks run there.
    rt: tokio::runtime::Handle,
    identity: Identity,
    /// Where the identity key is, for people.
    key_storage: String,
    name: String,
    platform: PlatformInfo,
    timeouts: Timeouts,
    manual_addrs: Vec<SocketAddr>,
    local_addr: SocketAddr,
    /// Taken out on shutdown so the endpoint driver can exit.
    endpoint: Mutex<Option<quinn::Endpoint>>,
    quic: Arc<QuicRuntime>,
    session_client: quinn::ClientConfig,
    pair_client: quinn::ClientConfig,
    media_client: quinn::ClientConfig,
    events: broadcast::Sender<NodeEvent>,
    state: Mutex<State>,
    unauthenticated: Arc<Semaphore>,
    next_id: AtomicU64,
    discovery: Mutex<Option<Discovery>>,
    /// Local input suppression, read by the capture hooks.
    lease: Arc<Lease>,
    injector: Mutex<Option<Box<dyn InputInjector>>>,
    /// The press of every key and button that a peer holds here. Locked after `injector`.
    pressed: Mutex<Vec<(DeviceId, InjectEvent)>>,
    can_inject: bool,
    shared_control: bool,
    /// An injection failure was logged in this episode.
    inject_warned: AtomicBool,
    /// When the app last made input here itself. See [`Node::note_own_input`].
    own_input: Mutex<Option<Instant>>,
    /// Moves the local cursor; set by `attach_capture`.
    warp: Mutex<Option<input::Warp>>,
    /// See [`Node::set_starts_at_edges`].
    starts_at_edges: AtomicBool,
    /// Locked only on blocking threads: an adapter may wait for the user.
    display_host: Mutex<Option<Box<dyn DisplayHost>>>,
    /// Taken out of the lock before use: asking for modes must not wait for a
    /// window that opens, nor a window for a compositor that is slow to answer.
    display_viewer: Mutex<Option<Arc<dyn DisplayViewer>>>,
    /// Windows open one at a time.
    opening: Mutex<()>,
    /// Locked only on blocking threads: turning a camera on takes a while.
    camera_host: Mutex<Option<Box<dyn CameraHost>>>,
    virtual_camera: Mutex<Option<Arc<dyn VirtualCamera>>>,
    can_stream: bool,
    can_extend: bool,
    can_view: bool,
    can_share_camera: bool,
    can_use_camera: bool,
    /// Notified when an entry left `State::views` or `State::sources`.
    display_ended: Notify,
    /// Locked only on blocking threads: the adapter calls into the OS.
    clipboard: Mutex<Option<clipboard::Local>>,
    has_clipboard: bool,
    /// Where the files of received clips are, one folder for each clip.
    clip_folder: PathBuf,
    audio: audio::Audio,
    /// Taken while this device saves or applies its own part of a context;
    /// never while waiting for a peer.
    context_lock: tokio::sync::Mutex<()>,
    /// Locked only on blocking threads: the adapter calls into the OS.
    desktop: Mutex<desktop::Local>,
    desktop_abilities: DesktopAbilities,
    /// Calls to the desktop adapter that timed out and have not returned;
    /// while there are any, new calls fail at once.
    desktop_stuck: AtomicUsize,
    /// Notified when the last of them returns.
    desktop_settled: Notify,
    disk: Arc<dyn Disk>,
    /// When the last progress event of file transfers went out.
    progress_at: Mutex<Instant>,
    /// Notified when a file transfer ended.
    files_settled: Notify,
    /// The files of running incoming transfers, recorded for the next start.
    leftovers: Arc<files::Leftovers>,
    /// Where the finished transfers are saved, locked while they are written;
    /// `None` once the node stopped.
    history: Mutex<Option<PathBuf>>,
}

/// A running node. Call [`shutdown`](Node::shutdown) to stop it gracefully;
/// dropping it stops it abruptly.
pub struct Node {
    inner: Arc<Inner>,
    accept_task: JoinHandle<()>,
    lock: Mutex<Option<File>>,
}

impl Node {
    /// Takes the home lock, loads or creates the identity, binds the socket
    /// and starts the accept loop, dial supervisors and discovery.
    pub async fn start(cfg: NodeConfig) -> Result<Node> {
        let home_lock = lock_home(&cfg.home)?;
        let (identity, key_storage) = Identity::load(&cfg.home, cfg.key_store.as_deref(), true)?;
        let name = device_name(&cfg.home, cfg.device_name.as_deref())?;
        let trust = TrustStore::load(&cfg.home)?;
        let layout = Layout::load(&cfg.home)?;
        let contexts = ContextStore::load(&cfg.home, identity.id())?;
        // The active context's clipboard pause holds from the start.
        let mut clipboard = clipboard::Sharing::default();
        clipboard.only_viewing = cfg.clipboard_viewing;
        clipboard.paused = contexts.active().map_or_else(Default::default, |c| {
            c.clipboard_off.iter().copied().collect()
        });
        let mut kvm = KvmController::default();
        kvm.set_layout(layout.placements());
        let socket = bind_socket(cfg.bind)?;
        let t = cfg.timeouts.clone();
        let transport = tls::transport_config(t.keep_alive, t.idle);
        let quic = Arc::new(QuicRuntime {
            rt: tokio::runtime::Handle::current(),
            tasks: Mutex::new(Vec::new()),
        });
        let endpoint = quinn::Endpoint::new(
            quinn::EndpointConfig::default(),
            Some(tls::server_config(&identity, transport.clone())?),
            socket,
            quic.clone(),
        )?;
        let local_addr = endpoint.local_addr()?;
        let session_client = tls::client_config(&identity, ALPN_SESSION, transport.clone())?;
        let pair_client = tls::client_config(&identity, ALPN_PAIR, transport)?;
        let media = tls::media_transport_config(t.keep_alive, t.idle);
        let media_client = tls::client_config(&identity, ALPN_MEDIA, media)?;
        let peers: Vec<DeviceId> = trust.peers().iter().map(|p| p.id).collect();
        let views = layout.views().to_vec();
        let listens = layout.listens().to_vec();
        let inner = Arc::new(Inner {
            rt: tokio::runtime::Handle::current(),
            identity,
            key_storage,
            name,
            platform: PlatformInfo::detect(),
            timeouts: t,
            manual_addrs: cfg.manual_addrs,
            local_addr,
            endpoint: Mutex::new(Some(endpoint)),
            quic,
            session_client,
            pair_client,
            media_client,
            events: broadcast::channel(256).0,
            state: Mutex::new(State {
                trust,
                sessions: HashMap::new(),
                live: HashMap::new(),
                supervisors: HashMap::new(),
                discovered: HashMap::new(),
                rousing: HashSet::new(),
                window: Window::Closed,
                window_generation: 0,
                closing: false,
                ownership: Ownership::Local,
                episode: None,
                guests: BTreeMap::new(),
                next_episode: 0,
                kvm,
                layout,
                local_screens: Vec::new(),
                peer_screens: HashMap::new(),
                views: BTreeMap::new(),
                sources: BTreeMap::new(),
                listens: BTreeMap::new(),
                speaking: BTreeMap::new(),
                pending_media: HashMap::new(),
                clipboard,
                contexts,
                context_report: None,
                context_busy: 0,
                quiet_wanted: false,
                monitors: None,
                files: files::Files::new(&cfg.home, cfg.default_folder),
                awake_until: HashMap::new(),
            }),
            unauthenticated: Arc::new(Semaphore::new(MAX_UNAUTHENTICATED)),
            next_id: AtomicU64::new(1),
            discovery: Mutex::new(None),
            lease: Arc::default(),
            can_inject: cfg.injector.is_some(),
            shared_control: cfg.shared_control,
            injector: Mutex::new(cfg.injector),
            pressed: Mutex::default(),
            inject_warned: AtomicBool::new(false),
            own_input: Mutex::new(None),
            warp: Mutex::new(None),
            starts_at_edges: AtomicBool::new(false),
            can_stream: cfg.display_host.is_some(),
            can_extend: cfg.display_host.as_ref().is_some_and(|h| h.can_extend()),
            can_view: cfg.display_viewer.is_some(),
            display_host: Mutex::new(cfg.display_host),
            display_viewer: Mutex::new(cfg.display_viewer.map(Arc::from)),
            opening: Mutex::new(()),
            can_share_camera: cfg.camera_host.is_some(),
            can_use_camera: cfg.virtual_camera.is_some(),
            camera_host: Mutex::new(cfg.camera_host),
            virtual_camera: Mutex::new(cfg.virtual_camera.map(Arc::from)),
            display_ended: Notify::new(),
            has_clipboard: cfg.clipboard.is_some(),
            clipboard: Mutex::new(cfg.clipboard.map(clipboard::Local::new)),
            clip_folder: clipboard::clean_folder(&cfg.home),
            audio: audio::Audio::new(cfg.audio_host),
            context_lock: tokio::sync::Mutex::new(()),
            desktop_stuck: AtomicUsize::new(0),
            desktop_settled: Notify::new(),
            desktop_abilities: cfg
                .desktop
                .as_ref()
                .map_or_else(Default::default, |d| d.abilities()),
            desktop: Mutex::new(desktop::Local::new(cfg.desktop)),
            disk: cfg.disk,
            progress_at: Mutex::new(Instant::now()),
            files_settled: Notify::new(),
            leftovers: Arc::new(files::Leftovers::clean(&cfg.home)),
            history: Mutex::new(Some(cfg.home.join(crate::files::HISTORY_FILE))),
        });
        info!(id = %inner.identity.id(), name = %inner.name, %local_addr, "node started");
        {
            let mut st = inner.lock();
            for id in peers {
                inner.start_supervisor(&mut st, id);
            }
            for view in views {
                inner.start_view(&mut st, view.into());
            }
            for listen in listens {
                inner.start_listen(&mut st, listen);
            }
        }
        let accept_task = inner.rt.spawn(accept_loop(inner.clone()));
        if cfg.discovery {
            let weak = Arc::downgrade(&inner);
            let discovery = Discovery::start(
                inner.identity.id(),
                &inner.name,
                local_addr.port(),
                move |event| {
                    if let Some(inner) = weak.upgrade() {
                        inner.on_discovery(event);
                    }
                },
            )?;
            *lock(&inner.discovery) = Some(discovery);
        }
        Ok(Node {
            inner,
            accept_task,
            lock: Mutex::new(Some(home_lock)),
        })
    }

    pub fn id(&self) -> DeviceId {
        self.inner.identity.id()
    }

    /// Where the identity key is, for people: "macOS keychain", "a file in
    /// the home, moving to Secret Service".
    pub fn key_storage(&self) -> &str {
        &self.inner.key_storage
    }

    pub fn name(&self) -> &str {
        &self.inner.name
    }

    pub fn platform(&self) -> &PlatformInfo {
        &self.inner.platform
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.inner.local_addr
    }

    pub fn subscribe(&self) -> broadcast::Receiver<NodeEvent> {
        self.inner.events.subscribe()
    }

    /// Paired peers with their live session, if any.
    pub fn peers(&self) -> Vec<PeerStatus> {
        let st = self.inner.lock();
        st.trust
            .peers()
            .iter()
            .map(|peer| PeerStatus {
                peer: peer.clone(),
                session: st.sessions.get(&peer.id).map(|s| SessionInfo {
                    addr: canonical(s.conn.remote_address()),
                    rtt: s.conn.rtt(),
                    since: s.since,
                    dialed_by_self: s.dialed_by_self,
                    app_version: s.hello.app_version.clone(),
                    platform: s.hello.platform.clone(),
                    protocol_minor: s.hello.protocol_minor,
                }),
                placement: st.layout.side_of(peer.id),
                clipboard_shared: st.clipboard.is_shared(peer.id),
            })
            .collect()
    }

    /// Devices seen over mDNS (untrusted).
    pub fn discovered(&self) -> Vec<DiscoveredPeer> {
        let st = self.inner.lock();
        let mut list: Vec<_> = st
            .discovered
            .values()
            .map(|d| DiscoveredPeer {
                paired: st.trust.contains(d.id),
                ..d.clone()
            })
            .collect();
        list.sort_by_key(|d| d.id);
        list
    }

    /// Resolves a device ID prefix against paired and discovered devices.
    pub fn resolve(&self, prefix: &str) -> Result<DeviceId> {
        let st = self.inner.lock();
        let mut ids: Vec<DeviceId> = st.trust.peers().iter().map(|p| p.id).collect();
        ids.extend(st.discovered.keys());
        DeviceId::resolve_prefix(prefix, ids)
    }

    /// Initiates pairing with the device at `addr` (steps 1 to 5). The
    /// returned pairing shows the code; decide it to finish.
    pub async fn pair_with(&self, addr: SocketAddr) -> Result<PendingPairing> {
        let inner = &self.inner;
        let step = inner.timeouts.pairing_step;
        let deadline = Instant::now() + inner.timeouts.pairing;
        let connecting = inner.connect(inner.pair_client.clone(), addr)?;
        let conn = timeout(step, connecting).await??;
        let Some((peer, _)) = peer_info(&conn) else {
            conn.close(close::PROTOCOL_ERROR, b"");
            return Err(Error::Protocol("no peer certificate".into()));
        };
        if peer == inner.identity.id() {
            conn.close(close::PAIRING_FAILED, b"");
            return Err(Error::PairingFailed(
                "cannot pair with this device itself".into(),
            ));
        }
        let exchange = match pairing::initiate(&conn, inner.local(), peer, step).await {
            Ok(ex) => ex,
            Err(e) => {
                conn.close(close::PAIRING_FAILED, b"");
                return Err(e);
            }
        };
        Ok(inner.clone().pending(conn, exchange, peer, deadline, false))
    }

    /// Opens the pairing window for `window`. It admits exactly one pairing
    /// attempt; this resolves when that attempt reaches the code comparison.
    pub async fn accept_pairing(&self, window: Duration) -> Result<PendingPairing> {
        let (tx, rx) = oneshot::channel();
        let generation = {
            let mut st = self.inner.lock();
            if !matches!(st.window, Window::Closed) {
                return Err(Error::PairingBusy);
            }
            st.window_generation += 1;
            st.window = Window::Open {
                generation: st.window_generation,
                responder: tx,
            };
            st.window_generation
        };
        self.inner.window_changed(true);
        let weak = Arc::downgrade(&self.inner);
        self.inner.rt.spawn(async move {
            sleep(window).await;
            let Some(inner) = weak.upgrade() else { return };
            let expired = {
                let mut st = inner.lock();
                let expired =
                    matches!(st.window, Window::Open { generation: g, .. } if g == generation);
                if expired {
                    st.window = Window::Closed;
                }
                expired
            };
            if expired {
                inner.window_changed(false);
            }
        });
        rx.await.unwrap_or(Err(Error::Timeout))
    }

    /// Removes a peer from the trust store. An open session gets
    /// `Goodbye { Revoked }` and is closed with `REVOKED`.
    pub async fn unpair(&self, id: DeviceId) -> Result<()> {
        let (session, others) = {
            let mut st = self.inner.lock();
            if !st.trust.remove(id)? {
                return Err(Error::UnknownDevice(id.to_string()));
            }
            if let Some((_, task)) = st.supervisors.remove(&id) {
                task.abort();
            }
            self.inner.forget_peer(&mut st, id);
            (st.sessions.remove(&id), st.connections_to(id))
        };
        info!(peer = %id.short(), "unpaired");
        self.inner.emit(NodeEvent::Unpaired { id, by_peer: false });
        if let Some(session) = session {
            goodbye(
                &session,
                GoodbyeReason::Revoked,
                self.inner.timeouts.handshake,
            )
            .await;
            session.conn.close(close::REVOKED, b"");
            self.inner.emit(NodeEvent::Disconnected {
                id,
                reason: "unpaired".into(),
            });
        }
        // Duplicates that are still open end too.
        for conn in others {
            conn.close(close::REVOKED, b"");
        }
        Ok(())
    }

    /// Sends `count` application-level pings over the control stream and
    /// returns each round-trip time. A ping cut off because a duplicate
    /// session replaced the current one is repeated on the new session.
    pub async fn ping(&self, id: DeviceId, count: u32) -> Result<Vec<Duration>> {
        let current = || self.inner.lock().sessions.get(&id).cloned();
        let mut session = current().ok_or(Error::NotConnected(id))?;
        let mut rtts = Vec::new();
        while rtts.len() < count as usize {
            match self.ping_once(&session).await {
                Ok(rtt) => rtts.push(rtt),
                Err(e) => match current() {
                    Some(newer) if newer.sid != session.sid => session = newer,
                    Some(_) => return Err(e),
                    None => return Err(Error::NotConnected(id)),
                },
            }
        }
        Ok(rtts)
    }

    async fn ping_once(&self, session: &Session) -> Result<Duration> {
        let nonce = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        lock(&session.pings).insert(nonce, tx);
        let start = Instant::now();
        let result = match send_control(session, &Control::Ping { nonce }).await {
            Ok(()) => timeout(self.inner.timeouts.idle, rx)
                .await
                .map_err(Error::from)
                .and_then(|r| r.map_err(|_| Error::Closed("session ended".into()))),
            Err(e) => Err(e),
        };
        lock(&session.pings).remove(&nonce);
        result.map(|()| start.elapsed())
    }

    /// Sends `Goodbye { Shutdown }` to every peer, closes the endpoint, waits
    /// briefly for the closes to go out and releases the home lock.
    pub async fn shutdown(&self) {
        // Refuse new connections from now on (stateless, nothing to drain).
        if let Ok(endpoint) = self.inner.endpoint() {
            endpoint.set_server_config(None);
        }
        // Control ends first: local input is restored, held keys released.
        let episodes_done = {
            let mut st = self.inner.lock();
            st.closing = true;
            st.clipboard.stop_watching();
            self.inner
                .end_episode(&mut st, None, "shutdown", RevokeReason::Shutdown);
            st.end_displays(None, "shutdown", DisplayEnd::Shutdown);
            st.end_audio(None, "shutdown", AudioEnd::Shutdown);
            self.inner
                .stop_transfers(&mut st, |_| true, files::Stop::Shutdown);
            st.clipboard
                .stop_clips(files::Stop::Shutdown, |_, _, _| true);
            self.inner.refresh_quiet(&mut st);
            let st = &mut *st;
            let episodes = st.episode.iter_mut().chain(st.guests.values_mut());
            episodes.filter_map(|e| e.done.take()).collect::<Vec<_>>()
        };
        for done in episodes_done {
            let _ = timeout(self.inner.timeouts.handshake, done).await;
        }
        // Notifications show again before the node is gone, unless an earlier
        // call to the system holds the adapter: stopping must not wait for it.
        let inner = self.inner.clone();
        let sync = self.inner.rt.spawn_blocking(move || inner.sync_quiet());
        if timeout(self.inner.timeouts.desktop_call, sync)
            .await
            .is_err()
        {
            warn!("stopping without letting notifications show again: the system did not answer");
        }
        let _ = timeout(self.inner.timeouts.handshake, self.inner.close_displays()).await;
        // Running transfers tell their peers and remove their partial files.
        self.inner
            .transfers_ended(self.inner.timeouts.handshake)
            .await;
        let inner = self.inner.clone();
        let saved = self
            .inner
            .rt
            .spawn_blocking(move || inner.write_history(true));
        let _ = saved.await;
        // The clipboard may wait for the user; the next start removes the
        // files too.
        let inner = self.inner.clone();
        let forgotten = self.inner.rt.spawn_blocking(move || inner.forget_clips());
        let _ = timeout(self.inner.timeouts.handshake, forgotten).await;
        let sessions: Vec<Session> = {
            let mut st = self.inner.lock();
            for (_, (_, task)) in st.supervisors.drain() {
                task.abort();
            }
            st.window = Window::Closed;
            st.sessions.drain().map(|(_, s)| s).collect()
        };
        let wait = self.inner.timeouts.handshake;
        let mut goodbyes = tokio::task::JoinSet::new();
        for s in sessions {
            goodbyes.spawn(async move {
                goodbye(&s, GoodbyeReason::Shutdown, wait).await;
                s.conn.close(close::SHUTDOWN, b"");
            });
        }
        goodbyes.join_all().await;
        if let Some(endpoint) = self.stop() {
            let _ = timeout(DRAIN, endpoint.wait_idle()).await;
        }
        // The endpoint driver owns the socket, so the port is free when this
        // returns. A connection that outlived the drain holds nothing that
        // matters: every peer was told, and has had time to hear it.
        let tasks = std::mem::take(&mut *lock(&self.inner.quic.tasks));
        for task in tasks {
            task.abort();
            let _ = task.await;
        }
        lock(&self.lock).take();
        info!("node stopped");
    }

    /// Closes the endpoint and stops all tasks. Returns the endpoint so the
    /// caller may wait for it; dropping it lets the endpoint driver exit.
    fn stop(&self) -> Option<quinn::Endpoint> {
        let endpoint = lock(&self.inner.endpoint).take();
        if let Some(endpoint) = &endpoint {
            endpoint.close(close::SHUTDOWN, b"");
        }
        self.accept_task.abort();
        lock(&self.inner.history).take();
        let mut st = self.inner.lock();
        st.closing = true;
        st.clipboard.stop_watching();
        st.end_displays(None, "shutdown", DisplayEnd::Shutdown);
        st.end_audio(None, "shutdown", AudioEnd::Shutdown);
        self.inner
            .stop_transfers(&mut st, |_| true, files::Stop::Shutdown);
        st.clipboard
            .stop_clips(files::Stop::Shutdown, |_, _, _| true);
        for (_, (_, task)) in st.supervisors.drain() {
            task.abort();
        }
        drop(st);
        if let Some(d) = lock(&self.inner.discovery).take() {
            d.shutdown();
        }
        endpoint
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        self.stop();
    }
}

/// quinn runtime that spawns on the node's runtime and keeps the handles, so
/// shutdown can wait until the endpoint driver has released the socket.
#[derive(Debug)]
struct QuicRuntime {
    rt: tokio::runtime::Handle,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl quinn::Runtime for QuicRuntime {
    fn new_timer(&self, i: std::time::Instant) -> Pin<Box<dyn quinn::AsyncTimer>> {
        quinn::TokioRuntime.new_timer(i)
    }

    fn spawn(&self, future: Pin<Box<dyn Future<Output = ()> + Send>>) {
        let mut tasks = lock(&self.tasks);
        tasks.retain(|t| !t.is_finished());
        tasks.push(self.rt.spawn(future));
    }

    fn wrap_udp_socket(
        &self,
        socket: std::net::UdpSocket,
    ) -> std::io::Result<Arc<dyn quinn::AsyncUdpSocket>> {
        let socket = quinn::TokioRuntime.wrap_udp_socket(socket)?;
        Ok(Arc::new(LanSocket(socket)))
    }

    fn now(&self) -> std::time::Instant {
        quinn::TokioRuntime.now()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    fn endpoint(&self) -> Result<quinn::Endpoint> {
        lock(&self.endpoint)
            .clone()
            .ok_or_else(|| Error::Closed("node stopped".into()))
    }

    fn connect(&self, client: quinn::ClientConfig, addr: SocketAddr) -> Result<quinn::Connecting> {
        if !allowed(addr.ip()) {
            return Err(Error::NotLocal(addr));
        }
        Ok(self.endpoint()?.connect_with(client, addr, SERVER_NAME)?)
    }

    fn emit(&self, event: NodeEvent) {
        let _ = self.events.send(event);
    }

    fn local(&self) -> Local<'_> {
        Local {
            id: self.identity.id(),
            name: &self.name,
            platform: &self.platform,
        }
    }

    fn hello(&self) -> Hello {
        Hello {
            protocol_minor: PROTOCOL_MINOR,
            app_version: APP_VERSION.to_string(),
            device_name: self.name.clone(),
            platform: self.platform.clone(),
        }
    }

    fn window_changed(&self, open: bool) {
        if let Some(d) = lock(&self.discovery).as_ref()
            && let Err(e) = d.advertise(open)
        {
            warn!("mDNS update failed: {e}");
        }
        self.emit(NodeEvent::PairingWindow { open });
    }

    fn start_supervisor(self: &Arc<Self>, st: &mut State, id: DeviceId) {
        if st.closing || st.supervisors.contains_key(&id) {
            return;
        }
        let wake = Arc::new(Notify::new());
        let task = self.rt.spawn(supervise(self.clone(), id, wake.clone()));
        st.supervisors.insert(id, (wake, task));
    }

    fn wake(&self, st: &State, id: DeviceId) {
        if let Some((wake, _)) = st.supervisors.get(&id) {
            wake.notify_one();
        }
    }

    fn on_discovery(&self, event: discovery::Event) {
        let mut st = self.lock();
        match event {
            discovery::Event::Resolved(peer) => {
                if peer.id == self.identity.id() {
                    return;
                }
                if st.discovered.len() >= discovery::MAX_DISCOVERED
                    && !st.discovered.contains_key(&peer.id)
                    && !st.trust.contains(peer.id)
                {
                    debug!(peer = %peer.id.short(), "ignoring discovery: too many devices");
                    return;
                }
                let changed = st.discovered.get(&peer.id) != Some(&peer);
                let new_addrs = st.discovered.get(&peer.id).map(|d| &d.addrs) != Some(&peer.addrs);
                if new_addrs {
                    self.wake(&st, peer.id);
                }
                if changed {
                    st.discovered.insert(peer.id, peer.clone());
                    let paired = st.trust.contains(peer.id);
                    drop(st);
                    self.emit(NodeEvent::Discovered(DiscoveredPeer { paired, ..peer }));
                }
            }
            discovery::Event::Removed(short) => {
                let gone: Vec<DeviceId> = st
                    .discovered
                    .keys()
                    .filter(|id| id.short() == short)
                    .copied()
                    .collect();
                for id in &gone {
                    st.discovered.remove(id);
                }
                drop(st);
                for id in gone {
                    self.emit(NodeEvent::DiscoveryLost { id });
                }
            }
        }
    }

    /// Dial candidates: most recent successful addresses, mDNS addresses,
    /// manual addresses. Duplicates removed, order kept.
    fn candidates(&self, id: DeviceId) -> Vec<SocketAddr> {
        let st = self.lock();
        let mut list: Vec<SocketAddr> = Vec::new();
        let known = st
            .trust
            .get(id)
            .map(|p| p.addrs.as_slice())
            .unwrap_or_default();
        let found = st
            .discovered
            .get(&id)
            .map(|d| d.addrs.as_slice())
            .unwrap_or_default();
        for addr in known.iter().chain(found).chain(&self.manual_addrs) {
            let addr = canonical(*addr);
            if allowed(addr.ip()) && !list.contains(&addr) {
                list.push(addr);
            }
        }
        list
    }

    /// Registers a session whose `Hello` exchange completed, applying the
    /// duplicate rule. Returns the session to serve, or `None` if it was
    /// closed. A losing session that we dialed is returned unregistered: the
    /// peer may still use it until it sees the winner, so its control stream
    /// is served (pings, goodbyes) until it closes.
    fn register(
        self: &Arc<Self>,
        peer: DeviceId,
        conn: quinn::Connection,
        send: Arc<tokio::sync::Mutex<quinn::SendStream>>,
        hello: Hello,
        dialed_by_self: bool,
    ) -> Option<Session> {
        let session = Session {
            sid: self.next_id.fetch_add(1, Ordering::Relaxed),
            conn,
            send,
            pings: Arc::default(),
            hello,
            since: SystemTime::now(),
            dialed_by_self,
        };
        let addr = canonical(session.conn.remote_address());
        let mut st = self.lock();
        if st.closing {
            session.conn.close(close::SHUTDOWN, b"");
            return None;
        }
        if !st.trust.contains(peer) {
            session.conn.close(close::UNAUTHORIZED, b"");
            return None;
        }
        if let Some(old) = st.sessions.get(&peer) {
            // Keep the session dialed by the lower DeviceId. If the same
            // device dialed both, the old one is stale: keep the new one.
            let keep_new = old.dialed_by_self == dialed_by_self
                || dialed_by_self == (self.identity.id() < peer);
            //
            // The dialer of the winning session closes the loser when it
            // registers the winner. The listener registered the winner first
            // and only drops the loser: closing it there right away could end
            // a session the peer still uses before the peer sees the winner.
            // The exception is a losing new session on the listener side: its
            // dialer is still waiting for our Hello and never used it.
            let (loser, close_now) = if keep_new {
                (old.conn.clone(), dialed_by_self)
            } else {
                (session.conn.clone(), !dialed_by_self)
            };
            debug!(peer = %peer.short(), keep_new, "duplicate session");
            if close_now {
                loser.close(close::DUPLICATE, b"");
                if !keep_new {
                    return None;
                }
            } else {
                // Fallback in case the peer never registers the winner.
                let wait = self.timeouts.handshake;
                self.rt.spawn(async move {
                    tokio::select! {
                        () = sleep(wait) => loser.close(close::DUPLICATE, b""),
                        // Holding the connection would keep the socket open.
                        _ = loser.closed() => {}
                    }
                });
            }
            if !keep_new {
                st.live.insert(session.sid, (peer, session.conn.clone()));
                return Some(session);
            }
        }
        // `Connected` fires for every session that becomes the active one,
        // including one that replaces a duplicate or a stale session after a
        // crash, so it can repeat without a `Disconnected` in between.
        st.sessions.insert(peer, session.clone());
        st.live.insert(session.sid, (peer, session.conn.clone()));
        st.wake_views(|v| v.peer == peer);
        st.wake_listens(peer);
        // Files still arriving on an older connection of the peer are gone.
        self.session_replaced(&mut st, peer, session.conn.stable_id());
        // Files that waited for the peer go now.
        self.start_next(&mut st, peer);
        // A peer that still shares says so again on the new session.
        self.forget_clipboard_offer(&mut st, peer);
        if let Err(e) = st
            .trust
            .record_session(peer, addr, &session.hello.device_name)
        {
            warn!("cannot save peers.json: {e}");
        }
        drop(st);
        info!(peer = %peer.short(), name = %session.hello.device_name, %addr, "connected");
        self.emit(NodeEvent::Connected {
            id: peer,
            name: session.hello.device_name.clone(),
            addr,
        });
        Some(session)
    }

    /// The peer revoked our pairing (authenticated `Goodbye { Revoked }` or
    /// close code `REVOKED`): remove it here too.
    fn revoked_by_peer(self: &Arc<Self>, peer: DeviceId) {
        let removed = {
            let mut st = self.lock();
            if let Some((_, task)) = st.supervisors.remove(&peer) {
                task.abort();
            }
            for conn in st.connections_to(peer) {
                conn.close(close::DONE, b"");
            }
            self.forget_peer(&mut st, peer);
            st.trust.remove(peer).unwrap_or_else(|e| {
                warn!("cannot save peers.json: {e}");
                true
            })
        };
        if removed {
            info!(peer = %peer.short(), "unpaired by peer");
            self.emit(NodeEvent::Unpaired {
                id: peer,
                by_peer: true,
            });
        }
    }

    /// Wraps a pairing that reached step 5 and spawns the task that finishes
    /// step 6 once the user decides.
    fn pending(
        self: Arc<Self>,
        conn: quinn::Connection,
        mut ex: Exchange,
        peer: DeviceId,
        deadline: Instant,
        responder: bool,
    ) -> PendingPairing {
        let (decision_tx, decision_rx) = oneshot::channel();
        let (result_tx, result_rx) = oneshot::channel();
        let addr = canonical(conn.remote_address());
        let pending = PendingPairing {
            code: format_code(ex.code),
            peer_id: peer,
            peer_name: ex.peer_name.clone(),
            peer_platform: ex.peer_platform.clone(),
            addr,
            decision: decision_tx,
            result: result_rx,
        };
        let rt = self.rt.clone();
        rt.spawn(async move {
            let step = self.timeouts.pairing_step;
            let result = match pairing::exchange_decisions(
                &conn,
                &mut ex,
                decision_rx,
                deadline,
                step,
            )
            .await
            {
                Ok(()) => self.store_pairing(peer, &ex.peer_name, addr),
                Err(e) => Err(e),
            };
            if responder {
                self.close_window();
            }
            match &result {
                Ok(_) => info!(peer = %peer.short(), "paired"),
                Err(e) => info!(peer = %peer.short(), "pairing ended: {e}"),
            }
            let _ = result_tx.send(result);
        });
        pending
    }

    fn store_pairing(
        self: &Arc<Self>,
        id: DeviceId,
        name: &str,
        addr: SocketAddr,
    ) -> Result<PairedPeer> {
        let peer = PairedPeer::new(id, name, vec![addr]);
        {
            let mut st = self.lock();
            st.trust.insert(peer.clone())?;
            self.start_supervisor(&mut st, id);
        }
        self.emit(NodeEvent::Paired {
            id,
            name: name.to_string(),
        });
        Ok(peer)
    }

    fn close_window(&self) {
        let was_open = {
            let mut st = self.lock();
            !matches!(
                std::mem::replace(&mut st.window, Window::Closed),
                Window::Closed
            )
        };
        if was_open {
            self.window_changed(false);
        }
    }

    /// Responder side of an incoming pairing connection. The window is
    /// consumed before any pairing message is sent.
    async fn respond_pairing(self: Arc<Self>, conn: quinn::Connection, peer: DeviceId) {
        let (responder, abandoned) = {
            let mut st = self.lock();
            match std::mem::replace(&mut st.window, Window::Busy) {
                Window::Open { responder, .. } if !responder.is_closed() => {
                    (Some(responder), false)
                }
                Window::Busy => (None, false),
                old => {
                    st.window = Window::Closed;
                    (None, matches!(old, Window::Open { .. }))
                }
            }
        };
        if abandoned {
            self.window_changed(false);
        }
        let Some(responder) = responder else {
            debug!(peer = %peer.short(), "pairing refused: no window");
            conn.close(close::PAIRING_CLOSED, b"");
            return;
        };
        let deadline = Instant::now() + self.timeouts.pairing;
        let step = self.timeouts.pairing_step;
        match pairing::respond(&conn, self.local(), peer, step).await {
            Ok(ex) => {
                let pending = self.clone().pending(conn, ex, peer, deadline, true);
                // If nobody waits for it any more, dropping it rejects.
                let _ = responder.send(Ok(pending));
            }
            Err(e) => {
                conn.close(close::PAIRING_FAILED, b"");
                self.close_window();
                let _ = responder.send(Err(e));
            }
        }
    }
}

/// Reads the device name from `node.json` in `home`. `set` replaces and
/// persists it; on first use without `set` the host name is stored.
pub fn device_name(home: &std::path::Path, set: Option<&str>) -> Result<String> {
    let path = home.join("node.json");
    let stored: Option<NodeFile> = read_json(&path)?;
    let name = match (set, stored) {
        (Some(name), stored) => {
            let name = sanitize(name);
            if stored.is_none_or(|s| s.device_name != name) {
                write_json(
                    &path,
                    &NodeFile {
                        device_name: name.clone(),
                    },
                )?;
            }
            name
        }
        (None, Some(stored)) => sanitize(&stored.device_name),
        (None, None) => {
            let name = sanitize(&gethostname::gethostname().to_string_lossy());
            write_json(
                &path,
                &NodeFile {
                    device_name: name.clone(),
                },
            )?;
            name
        }
    };
    Ok(name)
}

/// Binds the node's single UDP socket. `[::]` is dual stack and falls back to
/// `0.0.0.0` when IPv6 is unavailable.
fn bind_socket(addr: SocketAddr) -> Result<std::net::UdpSocket> {
    let bind = |addr: SocketAddr| -> std::io::Result<std::net::UdpSocket> {
        let socket = Socket::new(Domain::for_address(addr), Type::DGRAM, Some(Protocol::UDP))?;
        if addr.is_ipv6() {
            socket.set_only_v6(false)?;
        }
        // Best effort: the OS may give less.
        let _ = socket.set_recv_buffer_size(SOCKET_BUFFER);
        let _ = socket.set_send_buffer_size(SOCKET_BUFFER);
        debug!(
            receive = ?socket.recv_buffer_size(),
            send = ?socket.send_buffer_size(),
            "socket buffers"
        );
        socket.bind(&addr.into())?;
        Ok(socket.into())
    };
    let in_use = |e: std::io::Error, addr| {
        if e.kind() == std::io::ErrorKind::AddrInUse {
            Error::AddrInUse(addr)
        } else {
            Error::Io(e)
        }
    };
    match bind(addr) {
        Ok(s) => Ok(s),
        Err(e)
            if e.kind() != std::io::ErrorKind::AddrInUse && addr.ip() == Ipv6Addr::UNSPECIFIED =>
        {
            let v4 = SocketAddr::new(std::net::Ipv4Addr::UNSPECIFIED.into(), addr.port());
            debug!("IPv6 unavailable ({e}), binding {v4}");
            bind(v4).map_err(|e| in_use(e, v4))
        }
        Err(e) => Err(in_use(e, addr)),
    }
}

async fn send_control(session: &Session, msg: &Control) -> Result<()> {
    let frame = encode_frame(msg)?;
    session.send.lock().await.write_all(&frame).await?;
    Ok(())
}

/// Sends a `Goodbye` and waits (bounded) until the peer acknowledged it,
/// because closing the connection discards unsent data.
async fn goodbye(session: &Session, reason: GoodbyeReason, wait: Duration) {
    let _ = timeout(wait, async {
        let mut send = session.send.lock().await;
        if write_frame(&mut send, &Control::Goodbye { reason })
            .await
            .is_ok()
        {
            let _ = send.finish();
            let _ = send.stopped().await;
        }
    })
    .await;
}

async fn accept_loop(inner: Arc<Inner>) {
    let Ok(endpoint) = inner.endpoint() else {
        return;
    };
    while let Some(incoming) = endpoint.accept().await {
        let Ok(permit) = inner.unauthenticated.clone().try_acquire_owned() else {
            debug!(addr = %incoming.remote_address(), "refusing connection: too many unauthenticated");
            incoming.refuse();
            continue;
        };
        inner
            .rt
            .spawn(handle_incoming(inner.clone(), incoming, permit));
    }
}

async fn handle_incoming(
    inner: Arc<Inner>,
    incoming: quinn::Incoming,
    permit: OwnedSemaphorePermit,
) {
    let addr = incoming.remote_address();
    let conn = match incoming.accept() {
        Ok(connecting) => match timeout(inner.timeouts.handshake, connecting).await {
            Ok(Ok(conn)) => conn,
            Ok(Err(e)) => return debug!(%addr, "handshake failed: {e}"),
            Err(_) => return debug!(%addr, "handshake timed out"),
        },
        Err(e) => return debug!(%addr, "cannot accept: {e}"),
    };
    let Some((peer, alpn)) = peer_info(&conn) else {
        conn.close(close::PROTOCOL_ERROR, b"");
        return;
    };
    if alpn == ALPN_PAIR {
        inner.respond_pairing(conn, peer).await;
        drop(permit);
        return;
    }
    if !inner.lock().trust.contains(peer) {
        debug!(%addr, peer = %peer.short(), "refusing unpaired device");
        conn.close(close::UNAUTHORIZED, b"");
        return;
    }
    if alpn == ALPN_MEDIA {
        inner.accept_media(conn, peer).await;
        drop(permit);
        return;
    }
    let hello = timeout(inner.timeouts.handshake, async {
        let (send, mut recv) = conn.accept_bi().await?;
        let hello: Hello = read_frame(&mut recv).await?;
        Ok::<_, Error>((send, recv, hello.sanitized()))
    })
    .await
    .map_err(Error::from)
    .and_then(|r| r);
    drop(permit);
    let (send, recv, hello) = match hello {
        Ok(h) => h,
        Err(e) => {
            debug!(peer = %peer.short(), "no valid Hello: {e}");
            close_for(&conn, &e);
            return;
        }
    };
    // Register before replying, so the dialer only gets a Hello for a session
    // we keep. Holding the send lock keeps pings out until the reply is sent.
    let send = Arc::new(tokio::sync::Mutex::new(send));
    let mut reply = send.clone().lock_owned().await;
    let Some(session) = inner.register(peer, conn, send, hello, false) else {
        return;
    };
    if let Err(e) = write_frame(&mut reply, &inner.hello()).await {
        debug!(peer = %peer.short(), "cannot reply Hello: {e}");
    }
    drop(reply);
    run_session(inner, peer, session, recv).await;
}

/// Dials `peer` at `addr` and completes the `Hello` exchange.
async fn dial(
    inner: &Arc<Inner>,
    peer: DeviceId,
    addr: SocketAddr,
) -> Result<(Session, quinn::RecvStream)> {
    let connecting = inner.connect(inner.session_client.clone(), addr)?;
    let conn = timeout(inner.timeouts.handshake, connecting).await??;
    expect_peer(&conn, peer)?;
    let result = timeout(inner.timeouts.handshake, async {
        let (mut send, mut recv) = conn.open_bi().await?;
        write_frame(&mut send, &inner.hello()).await?;
        let hello: Hello = read_frame(&mut recv).await?;
        Ok::<_, Error>((send, recv, hello.sanitized()))
    })
    .await
    .map_err(Error::from)
    .and_then(|r| r);
    match result {
        Ok((send, recv, hello)) => inner
            .register(
                peer,
                conn,
                Arc::new(tokio::sync::Mutex::new(send)),
                hello,
                true,
            )
            .map(|s| (s, recv))
            .ok_or(Error::Duplicate),
        Err(e) => {
            close_for(&conn, &e);
            Err(e)
        }
    }
}

/// Closes a dialed connection that reached another device than `peer`.
fn expect_peer(conn: &quinn::Connection, peer: DeviceId) -> Result<()> {
    let found = peer_info(conn).map(|(id, _)| id);
    if found == Some(peer) {
        return Ok(());
    }
    conn.close(close::WRONG_PEER, b"");
    Err(match found {
        Some(found) => Error::WrongPeer {
            expected: peer,
            found,
        },
        None => Error::Protocol("no peer certificate".into()),
    })
}

fn close_for(conn: &quinn::Connection, e: &Error) {
    let code = match e {
        Error::Protocol(_) => close::PROTOCOL_ERROR,
        _ => close::DONE,
    };
    conn.close(code, b"");
}

/// Keeps one paired peer connected: dials while disconnected with
/// exponential backoff and jitter, sleeps on `wake` while connected.
async fn supervise(inner: Arc<Inner>, peer: DeviceId, wake: Arc<Notify>) {
    let t = inner.timeouts.clone();
    let mut backoff = t.backoff_min;
    loop {
        let notified = wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if inner.lock().sessions.contains_key(&peer) {
            notified.await;
            if !inner.lock().sessions.contains_key(&peer) {
                // The session just ended. Do not redial a peer that is
                // shutting down or restarting right away.
                sleep(jitter(t.backoff_min)).await;
            }
            continue;
        }
        let mut unauthorized = false;
        for addr in inner.candidates(peer) {
            if inner.lock().sessions.contains_key(&peer) {
                break;
            }
            match dial(&inner, peer, addr).await {
                Ok((session, recv)) => {
                    backoff = t.backoff_min;
                    inner
                        .rt
                        .spawn(run_session(inner.clone(), peer, session, recv));
                    break;
                }
                Err(Error::Unauthorized) => {
                    debug!(peer = %peer.short(), %addr, "dial refused: not paired on the other side");
                    unauthorized = true;
                }
                Err(e) => debug!(peer = %peer.short(), %addr, "dial failed: {e}"),
            }
        }
        if inner.lock().sessions.contains_key(&peer) {
            continue;
        }
        let delay = jitter(if unauthorized { t.backoff_max } else { backoff });
        backoff = (backoff * 2).min(t.backoff_max);
        tokio::select! {
            () = sleep(delay) => {}
            () = notified => {}
        }
    }
}

fn random<const N: usize>() -> [u8; N] {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0; N];
    let _ = SystemRandom::new().fill(&mut bytes);
    bytes
}

/// ±20 % jitter.
fn jitter(d: Duration) -> Duration {
    let [byte] = random();
    d.mul_f64(0.8 + 0.4 * f64::from(byte) / 255.0)
}

/// Accepts the streams a peer opens on a session connection. The first frame
/// says what each is for.
async fn serve_streams(inner: Arc<Inner>, peer: DeviceId, conn: quinn::Connection) {
    while let Ok((send, mut recv)) = conn.accept_bi().await {
        let (inner, conn) = (inner.clone(), conn.clone());
        inner.rt.clone().spawn(async move {
            let wait = inner.timeouts.handshake;
            match timeout(wait, read_frame(&mut recv)).await {
                Ok(Ok(StreamOpen::Input { episode })) => {
                    input::serve_input(inner, peer, episode, conn, (send, recv)).await;
                }
                Ok(Ok(StreamOpen::Display(request))) => {
                    display::serve(inner, peer, request, conn, (send, recv)).await;
                }
                Ok(Ok(StreamOpen::Clipboard)) => {
                    clipboard::receive(inner, peer, send, recv).await;
                }
                Ok(Ok(StreamOpen::Audio(request))) => {
                    audio::serve(inner, peer, request, conn, (send, recv)).await;
                }
                Ok(Ok(StreamOpen::Context(request))) => {
                    context::serve(inner, peer, request, send).await;
                }
                Ok(Ok(StreamOpen::File(offer))) => {
                    files::receive(inner, peer, conn, offer, send, recv).await;
                }
                Ok(Ok(StreamOpen::Clip(offer))) => {
                    clipboard::receive_clip(inner, peer, offer, send, recv).await;
                }
                Ok(Err(Error::Protocol(e))) => {
                    warn!(peer = %peer.short(), "invalid first frame of a stream: {e}");
                    conn.close(close::PROTOCOL_ERROR, b"");
                }
                _ => {}
            }
        });
    }
}

/// Reads the control stream until the session ends, then reports it.
async fn run_session(
    inner: Arc<Inner>,
    peer: DeviceId,
    session: Session,
    mut recv: quinn::RecvStream,
) {
    // Further streams and pointer datagrams on this connection; both end with it.
    inner
        .rt
        .spawn(serve_streams(inner.clone(), peer, session.conn.clone()));
    inner.rt.spawn(input::serve_datagrams(
        inner.clone(),
        peer,
        session.conn.clone(),
    ));
    let screens = inner.lock().local_screens.clone();
    if let Err(e) = send_control(&session, &Control::Screens { screens }).await {
        debug!(peer = %peer.short(), "cannot send screens: {e}");
    }
    // Only to a peer the user allowed: an older build closes the session on it.
    if inner.has_clipboard
        && inner
            .lock()
            .trust
            .get(peer)
            .is_some_and(|p| p.allow_clipboard)
    {
        clipboard::announce(&inner, &session, peer).await;
    }
    let reason = loop {
        match read_frame::<Control, _>(&mut recv).await {
            Ok(Control::Ping { nonce }) => {
                if let Err(e) = send_control(&session, &Control::Pong { nonce }).await {
                    break e.to_string();
                }
            }
            Ok(Control::Pong { nonce }) => {
                if let Some(tx) = lock(&session.pings).remove(&nonce) {
                    let _ = tx.send(());
                }
            }
            Ok(Control::Goodbye {
                reason: GoodbyeReason::Revoked,
            }) => {
                inner.revoked_by_peer(peer);
                session.conn.close(close::DONE, b"");
                break "unpaired by peer".to_string();
            }
            Ok(Control::Screens { screens }) => inner.peer_screens(peer, valid_screens(screens)),
            Ok(Control::Clipboard { share }) => inner.clipboard_offer(peer, share),
            Ok(Control::Awake { wake }) => inner.on_awake(peer, wake),
            Ok(Control::Goodbye {
                reason: GoodbyeReason::Shutdown,
            }) => {
                session.conn.close(close::DONE, b"");
                break "peer shut down".to_string();
            }
            Err(Error::Protocol(m)) => {
                warn!(peer = %peer.short(), "protocol error: {m}");
                session.conn.close(close::PROTOCOL_ERROR, b"");
                break format!("protocol error: {m}");
            }
            Err(e) => {
                if let Some(quinn::ConnectionError::ApplicationClosed(c)) =
                    session.conn.close_reason()
                    && c.error_code == close::REVOKED
                {
                    inner.revoked_by_peer(peer);
                    break "unpaired by peer".to_string();
                }
                break e.to_string();
            }
        }
    };
    // Fail pending pings now instead of at their timeout.
    lock(&session.pings).clear();
    let active = {
        let mut st = inner.lock();
        st.live.remove(&session.sid);
        let active = st.sessions.get(&peer).is_some_and(|s| s.sid == session.sid);
        if active {
            st.sessions.remove(&peer);
            st.peer_screens.remove(&peer);
            st.kvm.set_peer_screens(peer, Vec::new());
            inner.forget_clipboard_offer(&mut st, peer);
            inner.wake(&st, peer);
        }
        active
    };
    if active {
        info!(peer = %peer.short(), "disconnected: {reason}");
        inner.emit(NodeEvent::Disconnected { id: peer, reason });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(tag: &str) -> NodeConfig {
        NodeConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            discovery: false,
            ..NodeConfig::new(crate::temp_dir(tag))
        }
    }

    fn trust(node: &Node, id: DeviceId) {
        node.inner
            .lock()
            .trust
            .insert(PairedPeer::new(id, "peer", vec![]))
            .unwrap();
    }

    /// Dialing an address that expects device X but reaches device Y closes
    /// with `WRONG_PEER` and registers nothing.
    #[tokio::test]
    async fn dialing_the_wrong_device_is_refused() {
        let a = Node::start(config("wrong-a")).await.unwrap();
        let y = Node::start(config("wrong-y")).await.unwrap();
        let x = Identity::generate().unwrap().id();
        trust(&a, x);
        let err = dial(&a.inner, x, y.local_addr()).await.err().unwrap();
        assert!(
            matches!(err, Error::WrongPeer { expected, found } if expected == x && found == y.id()),
            "{err:?}"
        );
        assert!(a.peers()[0].session.is_none());
        // Nor do the pictures of a display go to another device.
        let media = display::dial_media(&a.inner, x, y.local_addr(), 1).await;
        assert!(matches!(media, Err(Error::WrongPeer { .. })), "{media:?}");
        a.shutdown().await;
        y.shutdown().await;
    }

    /// Losses must not limit a media connection: the stream's own sender does
    /// that (D24).
    #[tokio::test]
    async fn media_connections_have_no_congestion_window() {
        let a = Node::start(config("media-a")).await.unwrap();
        let b = Node::start(config("media-b")).await.unwrap();
        trust(&b, a.id());
        let media = display::dial_media(&a.inner, b.id(), b.local_addr(), 1);
        let media = media.await.unwrap();
        assert!(media.stats().path.cwnd > u64::from(u32::MAX));
        a.shutdown().await;
        b.shutdown().await;
    }

    /// An unpaired dialer gets `UNAUTHORIZED` from the listener.
    #[tokio::test]
    async fn listener_refuses_unpaired_dialer() {
        let a = Node::start(config("unauth-a")).await.unwrap();
        let b = Node::start(config("unauth-b")).await.unwrap();
        let mut events = b.subscribe();
        trust(&a, b.id());
        let err = dial(&a.inner, b.id(), b.local_addr()).await.err().unwrap();
        assert!(matches!(err, Error::Unauthorized), "{err:?}");
        assert!(events.try_recv().is_err(), "B emits no event");
        a.shutdown().await;
        b.shutdown().await;
    }
}
