//! Local control channel between the background service (`wsf service`, or
//! `wsf run`) and its clients (`wsf console`, the app): newline-delimited JSON
//! over a stream that only the same OS user can open. The transport is in
//! `wsf-platform::ipc`; this module holds the messages, the framing, the
//! per-connection server loop and the client. See `docs/PROTOCOL.md`, "Local
//! control protocol".

use std::collections::VecDeque;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, ReadHalf, WriteHalf,
};
use tokio::sync::{Semaphore, broadcast, mpsc};
use tracing::{debug, warn};

use crate::audio::{AudioSource, Destination, VirtualMicrophone};
use crate::clip::ClipInfo;
use crate::context::{Action, ContextItem, ContextReport};
use crate::desktop::{DesktopAbilities, Monitor};
use crate::files::TransferInfo;
use crate::kvm::Side;
use crate::protocol::ScreenInfo;
use crate::video::{DisplayMode, DisplayTarget, VirtualCameraState};
use crate::{AudioRole, DeviceId, DiscoveredPeer, DisplayRole, Error, PairedPeer, Result};

/// Version of this protocol, exchanged in `Hello`.
pub const VERSION: u32 = 1;
/// Longest line accepted, without its newline.
pub const MAX_LINE: usize = 1 << 20;
/// Clients connected at the same time; more are closed at once.
pub const MAX_CLIENTS: usize = 16;
/// Event lines the service keeps for snapshots.
pub const MAX_LINES: usize = 200;
/// Longest text of an event line, in bytes; longer ones are cut.
pub const MAX_LINE_TEXT: usize = 2048;
/// The service's settings file in the node home.
pub const SETTINGS_FILE: &str = "service.json";

/// Client to service: `{"id":N,"req":...}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClientMessage {
    pub id: u64,
    pub req: Request,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Request {
    /// Must come first.
    Hello {
        version: u32,
    },
    Snapshot,
    /// One console command line; the reply is the text the console prints.
    Run {
        line: String,
    },
    /// How the last `Run` of this connection ended, if that comes after its reply: waits for it.
    /// An empty text if there is nothing to wait for.
    Wait,
    /// Answers the pending pairing prompt with this id.
    PairAnswer {
        prompt: u64,
        accept: bool,
    },
    /// Events follow on this connection from now on.
    Subscribe,
    /// The thumbnail of an entry of [`Snapshot::clips`] that says it has one.
    ClipThumbnail {
        id: u32,
    },
    /// Relayed to every subscriber as [`Event::Raise`].
    Raise,
    Shutdown,
}

/// Service to client: `{"id":N,"ok":...}`, `{"id":N,"err":"text"}` or
/// `{"event":...}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ServerMessage {
    Ok { id: u64, ok: Reply },
    Err { id: u64, err: String },
    Event { event: Event },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    Done,
    Text(String),
    Snapshot(Box<Snapshot>),
    Image(Picture),
}

/// A PNG. Its `Debug` output says only how long it is.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Picture(pub Vec<u8>);

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture({} bytes)", self.0.len())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    /// Something changed: fetch a new snapshot.
    Changed,
    Line(EventLine),
    /// A pairing prompt appeared (`Some`) or is gone (`None`).
    Pairing {
        prompt: Option<PairingPrompt>,
    },
    Raise,
}

/// A line the console prints. Never carries a pairing code or clipboard text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventLine {
    /// Milliseconds since the Unix epoch.
    pub time_ms: u64,
    pub kind: LineKind,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineKind {
    Network,
    Pairing,
    Control,
    Displays,
    Clipboard,
    Other,
    Audio,
    Contexts,
    Files,
}

/// A pairing waiting for the user's answer. Each prompt gets a new id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingPrompt {
    pub id: u64,
    /// The code to compare, for example `042 917`.
    pub code: String,
    pub peer: DeviceId,
    pub name: String,
    pub platform: String,
    /// This device asked to pair (`pair`), rather than the peer (`accept`).
    pub initiated: bool,
}

/// What `service.json` holds: what `wsf service` starts with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServiceSettings {
    /// Capture local input to control peers. On by default where capture
    /// exists (D72).
    pub kvm: bool,
    /// Let peers with permission control this device.
    pub inject: bool,
    /// Advertise and browse over mDNS.
    pub discovery: bool,
    /// Tell the user how far images and files copied here are on their way.
    pub notices: bool,
    /// Let several peers with permission control this device at the same time.
    pub shared_control: bool,
    /// Share the clipboard with a peer only while one shows the other's screen.
    pub clipboard_viewing: bool,
}

impl Default for ServiceSettings {
    fn default() -> ServiceSettings {
        ServiceSettings {
            kvm: true,
            inject: true,
            discovery: true,
            notices: true,
            shared_control: false,
            clipboard_viewing: false,
        }
    }
}

impl ServiceSettings {
    /// The defaults if the file does not exist.
    pub fn load(home: &Path) -> Result<ServiceSettings> {
        Ok(crate::read_json(&home.join(SETTINGS_FILE))?.unwrap_or_default())
    }

    pub fn save(&self, home: &Path) -> Result<()> {
        crate::write_json(&home.join(SETTINGS_FILE), self)
    }
}

/// The state of the service for a client to show.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub device: DeviceInfo,
    /// The settings in effect (the file, then the command line).
    pub settings: ServiceSettings,
    /// What `service.json` holds now, which the next start uses. The
    /// defaults if the file is missing or unreadable.
    #[serde(default)]
    pub saved: ServiceSettings,
    pub running: Running,
    /// The OS permission report, read when the service started.
    pub permissions: Vec<OsPermission>,
    pub peers: Vec<PeerInfo>,
    pub discovered: Vec<DiscoveredPeer>,
    pub ownership: OwnershipInfo,
    /// Others that control this device at the same time as the one in `ownership`. Missing from
    /// a service that lets in only one.
    #[serde(default)]
    pub also_controlling: Vec<DeviceId>,
    pub displays: Vec<DisplayInfo>,
    pub local_screens: Vec<ScreenInfo>,
    /// For each local screen, in the same order, the virtual display that it
    /// shows one to one (`Node::native_mode`). Empty from a service that
    /// predates it.
    #[serde(default)]
    pub native_modes: Vec<DisplayMode>,
    pub peer_screens: Vec<PeerScreens>,
    pub keymaps: Vec<KeyMapInfo>,
    /// Sounds of peers played here, then sounds of this device heard by peers.
    #[serde(default)]
    pub audio: Vec<AudioInfo>,
    /// What this device can capture for peers.
    #[serde(default)]
    pub audio_capture: Vec<AudioSource>,
    /// Whether sounds of peers can play on a virtual microphone here.
    #[serde(default)]
    pub virtual_microphone: VirtualMicrophone,
    /// Whether cameras of peers can feed a virtual camera here.
    #[serde(default)]
    pub virtual_camera: VirtualCameraState,
    /// The destinations open now, with their gaps.
    #[serde(default)]
    pub audio_outputs: Vec<AudioOutputInfo>,
    pub pairing: PairingInfo,
    /// The last [`MAX_LINES`] event lines, oldest first.
    pub lines: Vec<EventLine>,
    /// This device's parts of workstation contexts.
    #[serde(default)]
    pub contexts: Vec<ContextInfo>,
    /// The last context operation started here that ended.
    #[serde(default)]
    pub context_report: Option<ContextReport>,
    /// A context operation started here waits for peers.
    #[serde(default)]
    pub context_busy: bool,
    /// What this device can do for the local actions and policies of
    /// contexts.
    #[serde(default)]
    pub desktop: DesktopAbilities,
    /// The monitors found by the last `monitors` command; empty until then.
    #[serde(default)]
    pub monitors: Vec<Monitor>,
    /// When that ran, in seconds since the Unix epoch.
    #[serde(default)]
    pub monitors_at: Option<u64>,
    /// Where the identity key is, for people ([`Node::key_storage`]). Empty
    /// from a service that predates it.
    ///
    /// [`Node::key_storage`]: crate::Node::key_storage
    #[serde(default)]
    pub key_storage: String,
    /// File transfers: running, waiting, then the last finished ones.
    #[serde(default)]
    pub transfers: Vec<TransferInfo>,
    /// Where received files go; `None`: no receiving folder.
    #[serde(default)]
    pub files_folder: Option<std::path::PathBuf>,
    /// The largest file a peer may send, in GB of 10^9 bytes.
    #[serde(default = "default_limit_gb")]
    pub files_limit_gb: u32,
    /// This service sends and receives files; false from one that
    /// predates them.
    #[serde(default)]
    pub files: bool,
    /// The clipboard history, newest first.
    #[serde(default)]
    pub clips: Vec<ClipInfo>,
}

fn default_limit_gb() -> u32 {
    crate::files::DEFAULT_LIMIT_GB
}

/// This device's part of a workstation context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextInfo {
    /// 32 hex digits.
    pub id: String,
    pub name: String,
    /// The other devices of the context.
    pub devices: Vec<DeviceId>,
    pub active: bool,
    /// This device's setup is what switching to it sets.
    pub matches: bool,
    /// What switching to it sets here; for the active context with the live
    /// state of its displays and sounds.
    pub items: Vec<ContextItem>,
    /// Peers the clipboard is not shared with while it is active.
    pub clipboard_off: Vec<DeviceId>,
    /// Seconds since the Unix epoch.
    pub saved_at: u64,
    /// What switching runs here after the setup, in order (`context show`
    /// numbers them from 1).
    #[serde(default)]
    pub actions: Vec<Action>,
    /// Notifications are held while it is active and a peer controls this
    /// device.
    #[serde(default)]
    pub quiet: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub id: DeviceId,
    pub short: String,
    pub name: String,
    pub platform: String,
    pub listen: SocketAddr,
    pub app_version: String,
    pub protocol: String,
}

/// What runs in the service.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Running {
    pub capture: bool,
    pub inject: bool,
    pub display_host: bool,
    pub display_viewer: bool,
    pub clipboard: bool,
    pub discovery: bool,
    /// An audio host: sounds of peers play here, and peers may hear the
    /// sources in [`Snapshot::audio_capture`].
    #[serde(default)]
    pub audio: bool,
    /// Peers may use this device's camera, if it has one.
    #[serde(default)]
    pub camera: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OsPermission {
    pub name: String,
    pub granted: bool,
    pub needed_for: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeerInfo {
    pub peer: PairedPeer,
    pub clipboard_shared: bool,
    pub placement: Option<Side>,
    pub session: Option<SessionView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionView {
    pub addr: SocketAddr,
    pub rtt_ms: f64,
    /// Seconds since the Unix epoch.
    pub since: u64,
    pub dialed_by_self: bool,
    pub platform: String,
    pub os: String,
    /// The minor protocol version of its `Hello`: 3 and later receive
    /// files, 4 and later more than text on the clipboard.
    #[serde(default)]
    pub protocol_minor: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnershipInfo {
    Local,
    Controlling { peer: DeviceId },
    ControlledBy { peer: DeviceId },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub role: DisplayRole,
    pub peer: DeviceId,
    pub target: DisplayTarget,
    /// Viewer: the local monitor that shows it. Source: the streamed screen.
    /// `None` for a camera.
    pub screen: Option<ScreenInfo>,
    pub state: String,
    pub config: Option<String>,
    /// The counters as the console prints them, one line each.
    pub stats: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioInfo {
    pub role: AudioRole,
    pub peer: DeviceId,
    pub source: AudioSource,
    pub state: String,
    pub config: Option<String>,
    /// Listener: 0 to 100.
    pub volume: u8,
    pub muted: bool,
    /// Listener: where it plays.
    #[serde(default)]
    pub to: Destination,
    /// The counters as the console prints them.
    pub stats: Vec<String>,
}

/// A destination that is open now (D52).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioOutputInfo {
    pub to: Destination,
    /// Callbacks of its device that found less than they needed.
    pub gaps: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerScreens {
    pub peer: DeviceId,
    pub screens: Vec<ScreenInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyMapInfo {
    pub peer: DeviceId,
    /// Key pressed and key sent, as names for people.
    pub entries: Vec<(String, String)>,
    pub fkeys: String,
    /// Presets the map fully contains.
    pub presets: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingInfo {
    pub window_open: bool,
    pub window_secs_left: u64,
    pub prompt: Option<PairingPrompt>,
}

impl LineKind {
    fn word(self) -> &'static str {
        match self {
            LineKind::Network => "network",
            LineKind::Pairing => "pairing",
            LineKind::Control => "control",
            LineKind::Displays => "displays",
            LineKind::Clipboard => "clipboard",
            LineKind::Other => "other",
            LineKind::Audio => "audio",
            LineKind::Contexts => "contexts",
            LineKind::Files => "files",
        }
    }
}

impl Snapshot {
    /// The text of "Copy report" and of `diagnostics`: versions, settings, what runs, permissions
    /// and the event lines, whose times `clock` writes. Never the pending pairing prompt and its
    /// code; event lines carry no codes and no clipboard text.
    pub fn report(&self, clock: impl Fn(u64) -> String) -> String {
        let on = |b: bool| if b { "on" } else { "off" };
        let settings = |x: ServiceSettings| {
            format!(
                "kvm {}, inject {}, discovery {}, notices {}, shared-control {}, clipboard-viewing {}",
                on(x.kvm),
                on(x.inject),
                on(x.discovery),
                on(x.notices),
                on(x.shared_control),
                on(x.clipboard_viewing)
            )
        };
        let r = self.running;
        let mut out = vec![
            "Workstation Fabric report".to_string(),
            format!("app version {}", self.device.app_version),
            format!("protocol {}", self.device.protocol),
            format!("platform {}", self.device.platform),
            format!("settings in effect: {}", settings(self.settings)),
            format!("settings saved: {}", settings(self.saved)),
            format!(
                "running: capture {}, inject {}, display host {}, display viewer {}, clipboard {}, audio {}, discovery {}",
                on(r.capture),
                on(r.inject),
                on(r.display_host),
                on(r.display_viewer),
                on(r.clipboard),
                on(r.audio),
                on(r.discovery)
            ),
            "permissions:".into(),
        ];
        if self.permissions.is_empty() {
            out.push("  none reported".into());
        }
        for p in &self.permissions {
            let granted = if p.granted { "granted" } else { "not granted" };
            out.push(format!(
                "  {}: {granted}, needed for {}",
                p.name, p.needed_for
            ));
        }
        out.push("events (local time):".into());
        for line in &self.lines {
            out.push(format!(
                "  {} {} {}",
                clock(line.time_ms),
                line.kind.word(),
                line.text
            ));
        }
        out.join("\n") + "\n"
    }
}

/// The name of the Windows named pipe for a node home:
/// `\\.\pipe\workstation-fabric-` and the first 16 hex digits of the SHA-256
/// of the absolute home path. On Windows the path is lowercased first, as
/// Windows paths are case-insensitive: `D:\X` and `d:\x` share one pipe.
pub fn pipe_name(home: &Path) -> io::Result<String> {
    let home = std::path::absolute(home)?;
    let text = if cfg!(windows) {
        home.to_string_lossy().to_lowercase()
    } else {
        home.to_string_lossy().into_owned()
    };
    let digest = ring::digest::digest(&ring::digest::SHA256, text.as_bytes());
    let hex: String = digest.as_ref()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(format!(r"\\.\pipe\workstation-fabric-{hex}"))
}

/// Reads lines of at most [`MAX_LINE`] bytes, enforced while reading.
/// Cancel safe: a partly read line stays here until the rest arrives.
pub struct LineReader<R> {
    inner: BufReader<R>,
    line: Vec<u8>,
}

impl<R: AsyncRead + Unpin> LineReader<R> {
    pub fn new(inner: R) -> LineReader<R> {
        LineReader {
            inner: BufReader::new(inner),
            line: Vec::new(),
        }
    }

    /// The next line without its newline; `None` at the end of the stream.
    pub async fn next(&mut self) -> io::Result<Option<Vec<u8>>> {
        loop {
            let buf = self.inner.fill_buf().await?;
            if buf.is_empty() {
                return Ok(None);
            }
            let newline = buf.iter().position(|b| *b == b'\n');
            let take = newline.map_or(buf.len(), |i| i + 1);
            if self.line.len() + take - usize::from(newline.is_some()) > MAX_LINE {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "control line longer than 1 MiB",
                ));
            }
            self.line.extend_from_slice(&buf[..take]);
            self.inner.consume(take);
            if newline.is_some() {
                self.line.pop();
                return Ok(Some(std::mem::take(&mut self.line)));
            }
        }
    }
}

async fn write_message<W, T>(w: &mut W, msg: &T) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let mut data = serde_json::to_vec(msg).map_err(io::Error::other)?;
    data.push(b'\n');
    w.write_all(&data).await?;
    w.flush().await
}

/// How a command ends that goes on after its reply: a text, or the error. It only looks: the
/// command goes on without it.
pub type Ending = Pin<Box<dyn Future<Output = Result<String, String>> + Send>>;

/// What a console command printed, and how it ends if that comes later.
pub struct Ran {
    pub text: String,
    pub ending: Option<Ending>,
}

/// What the service does for its clients. The server loop calls it.
pub trait Handler: Send + Sync + 'static {
    fn snapshot(&self) -> Snapshot;
    /// Runs one console command line: what it printed, or the error.
    fn run(&self, line: String) -> impl Future<Output = Result<Ran, String>> + Send;
    /// Fails, changing nothing, unless `prompt` is the pending prompt.
    fn pair_answer(&self, prompt: u64, accept: bool) -> Result<(), String>;
    /// The thumbnail of a clip as PNG, if it has one.
    fn clip_thumbnail(&self, id: u32) -> Option<Vec<u8>>;
    /// Where events are published. `Raise` requests are published here too.
    fn events(&self) -> &broadcast::Sender<Event>;
    fn shutdown(&self);
}

/// Serves accepted connections, at most [`MAX_CLIENTS`] at a time.
pub struct Server<H> {
    handler: Arc<H>,
    slots: Arc<Semaphore>,
}

impl<H: Handler> Server<H> {
    pub fn new(handler: Arc<H>) -> Server<H> {
        Server {
            handler,
            slots: Arc::new(Semaphore::new(MAX_CLIENTS)),
        }
    }

    /// Serves one connection on a task of its own, or closes it at once
    /// while [`MAX_CLIENTS`] are connected.
    pub fn accept<S>(&self, stream: S)
    where
        S: AsyncRead + AsyncWrite + Send + 'static,
    {
        let Ok(slot) = self.slots.clone().try_acquire_owned() else {
            warn!("refused a control client: {MAX_CLIENTS} are connected");
            return;
        };
        let handler = self.handler.clone();
        tokio::spawn(async move {
            serve(stream, handler).await;
            drop(slot);
        });
    }
}

/// One connection. A line over [`MAX_LINE`] or one that is not a request
/// closes it.
async fn serve<S, H>(stream: S, handler: Arc<H>)
where
    S: AsyncRead + AsyncWrite + Send + 'static,
    H: Handler,
{
    let (read, mut write) = tokio::io::split(stream);
    let (tx, mut rx) = mpsc::channel::<ServerMessage>(64);
    let writer = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if write_message(&mut write, &msg).await.is_err() {
                break;
            }
        }
        let _ = write.shutdown().await;
    });
    let mut lines = LineReader::new(read);
    let mut greeted = false;
    let mut forward = None;
    let mut ending: Option<Ending> = None;
    loop {
        let line = match lines.next().await {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(e) => {
                debug!("closing a control client: {e}");
                break;
            }
        };
        let msg: ClientMessage = match serde_json::from_slice(&line) {
            Ok(msg) => msg,
            Err(e) => {
                debug!("closing a control client: invalid request: {e}");
                break;
            }
        };
        let (mut close, mut stop) = (false, false);
        let result = match msg.req {
            Request::Hello { version } if version == VERSION => {
                greeted = true;
                Ok(Reply::Done)
            }
            Request::Hello { version } => {
                close = true;
                Err(format!(
                    "this service speaks control protocol version {VERSION}, the client {version}"
                ))
            }
            _ if !greeted => Err("send hello first".to_string()),
            Request::Snapshot => Ok(Reply::Snapshot(Box::new(handler.snapshot()))),
            Request::Run { line } => {
                let ran = handler.run(line).await;
                ran.map(|ran| {
                    ending = ran.ending;
                    Reply::Text(ran.text)
                })
            }
            Request::Wait => match ending.take() {
                None => Ok(Reply::Text(String::new())),
                Some(ending) => tokio::select! {
                    end = ending => end.map(Reply::Text),
                    // The client is gone, or talks although it waits.
                    _ = lines.next() => break,
                },
            },
            Request::PairAnswer { prompt, accept } => {
                handler.pair_answer(prompt, accept).map(|()| Reply::Done)
            }
            Request::ClipThumbnail { id } => (handler.clip_thumbnail(id))
                .map(|png| Reply::Image(Picture(png)))
                .ok_or_else(|| format!("clip {id} has no picture")),
            Request::Subscribe => {
                if forward.is_none() {
                    let events = handler.events().subscribe();
                    forward = Some(tokio::spawn(forward_events(events, tx.clone())));
                }
                Ok(Reply::Done)
            }
            Request::Raise => {
                let _ = handler.events().send(Event::Raise);
                Ok(Reply::Done)
            }
            Request::Shutdown => {
                stop = true;
                Ok(Reply::Done)
            }
        };
        let id = msg.id;
        let reply = match result {
            Ok(ok) => ServerMessage::Ok { id, ok },
            Err(err) => ServerMessage::Err { id, err },
        };
        if tx.send(reply).await.is_err() {
            break;
        }
        if stop {
            handler.shutdown();
        }
        if close {
            break;
        }
    }
    if let Some(forward) = forward {
        forward.abort();
    }
    drop(tx);
    let _ = writer.await;
}

async fn forward_events(mut events: broadcast::Receiver<Event>, tx: mpsc::Sender<ServerMessage>) {
    loop {
        let event = match events.recv().await {
            Ok(event) => event,
            // Lines were lost; the snapshot has them.
            Err(broadcast::error::RecvError::Lagged(_)) => Event::Changed,
            Err(broadcast::error::RecvError::Closed) => return,
        };
        if tx.send(ServerMessage::Event { event }).await.is_err() {
            return;
        }
    }
}

/// A connection to the service. Events that arrive while waiting for a reply
/// are kept for [`next_event`](Client::next_event).
pub struct Client<S> {
    lines: LineReader<ReadHalf<S>>,
    write: WriteHalf<S>,
    next_id: u64,
    events: VecDeque<Event>,
}

impl<S: AsyncRead + AsyncWrite> Client<S> {
    /// Says hello. Fails if the service speaks another version.
    pub async fn connect(stream: S) -> Result<Client<S>> {
        let (read, write) = tokio::io::split(stream);
        let mut client = Client {
            lines: LineReader::new(read),
            write,
            next_id: 0,
            events: VecDeque::new(),
        };
        client.request(Request::Hello { version: VERSION }).await?;
        Ok(client)
    }

    /// Sends a request and waits for its reply. An `err` reply is
    /// [`Error::Service`]; a closed connection an `UnexpectedEof` I/O error.
    pub async fn request(&mut self, req: Request) -> Result<Reply> {
        self.next_id += 1;
        let id = self.next_id;
        write_message(&mut self.write, &ClientMessage { id, req }).await?;
        loop {
            match self.read().await? {
                ServerMessage::Ok { id: got, ok } if got == id => return Ok(ok),
                ServerMessage::Err { id: got, err } if got == id => {
                    return Err(Error::Service(err));
                }
                ServerMessage::Event { event } => self.events.push_back(event),
                // The reply to a request whose wait was cancelled.
                _ => {}
            }
        }
    }

    /// The next event; after [`Request::Subscribe`]. Cancel safe.
    pub async fn next_event(&mut self) -> Result<Event> {
        if let Some(event) = self.events.pop_front() {
            return Ok(event);
        }
        loop {
            if let ServerMessage::Event { event } = self.read().await? {
                return Ok(event);
            }
        }
    }

    pub async fn snapshot(&mut self) -> Result<Snapshot> {
        match self.request(Request::Snapshot).await? {
            Reply::Snapshot(snapshot) => Ok(*snapshot),
            other => Err(unexpected(&other)),
        }
    }

    /// Runs a console command line and returns what it printed.
    pub async fn run(&mut self, line: &str) -> Result<String> {
        let line = line.to_string();
        match self.request(Request::Run { line }).await? {
            Reply::Text(text) => Ok(text),
            other => Err(unexpected(&other)),
        }
    }

    /// Waits for how the last command ended; see [`Request::Wait`].
    pub async fn wait(&mut self) -> Result<String> {
        match self.request(Request::Wait).await? {
            Reply::Text(text) => Ok(text),
            other => Err(unexpected(&other)),
        }
    }

    /// Asks the service to stop. It may close the connection before its
    /// reply arrives, which counts as done.
    pub async fn shutdown(&mut self) -> Result<()> {
        match self.request(Request::Shutdown).await {
            Ok(_) => Ok(()),
            Err(Error::Io(e))
                if matches!(
                    e.kind(),
                    io::ErrorKind::UnexpectedEof
                        | io::ErrorKind::BrokenPipe
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::ConnectionAborted
                ) =>
            {
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    async fn read(&mut self) -> Result<ServerMessage> {
        let Some(line) = self.lines.next().await? else {
            return Err(Error::Io(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the service closed the connection",
            )));
        };
        serde_json::from_slice(&line)
            .map_err(|e| Error::Protocol(format!("invalid message from the service: {e}")))
    }
}

fn unexpected(reply: &Reply) -> Error {
    Error::Protocol(format!("unexpected reply from the service: {reply:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, DuplexStream, duplex};

    /// Answers `Run` with the line itself; nothing else is used.
    struct Echo {
        events: broadcast::Sender<Event>,
    }

    impl Handler for Echo {
        fn snapshot(&self) -> Snapshot {
            unreachable!("not used by these tests")
        }
        /// `later <text>` ends with that text, `never` does not end.
        async fn run(&self, line: String) -> Result<Ran, String> {
            let ending: Option<Ending> = match line.strip_prefix("later ") {
                Some(end) => {
                    let end = Ok(end.to_string());
                    Some(Box::pin(async move {
                        tokio::task::yield_now().await;
                        end
                    }))
                }
                None if line == "never" => Some(Box::pin(std::future::pending())),
                None => None,
            };
            Ok(Ran { text: line, ending })
        }
        fn pair_answer(&self, _: u64, _: bool) -> Result<(), String> {
            Err("no prompt".into())
        }
        fn clip_thumbnail(&self, _: u32) -> Option<Vec<u8>> {
            None
        }
        fn events(&self) -> &broadcast::Sender<Event> {
            &self.events
        }
        fn shutdown(&self) {}
    }

    #[test]
    fn a_service_without_a_settings_file_captures_input_where_it_can() {
        let settings = ServiceSettings::load(Path::new("no-such-home")).unwrap();
        assert!(settings.kvm);
        assert!(settings.inject && settings.discovery);
    }

    fn server() -> Server<Echo> {
        Server::new(Arc::new(Echo {
            events: broadcast::channel(16).0,
        }))
    }

    fn connection(server: &Server<Echo>) -> DuplexStream {
        let (client, service) = duplex(64 * 1024);
        server.accept(service);
        client
    }

    /// A hang is the failure these tests look for.
    async fn within<T>(f: impl Future<Output = T>) -> T {
        tokio::time::timeout(std::time::Duration::from_secs(10), f)
            .await
            .expect("timed out")
    }

    #[tokio::test]
    async fn hello_comes_first_and_must_match() {
        let server = server();
        let mut stream = connection(&server);
        for req in [
            r#"{"id":1,"req":"snapshot"}"#,
            r#"{"id":2,"req":{"hello":{"version":99}}}"#,
        ] {
            stream
                .write_all(format!("{req}\n").as_bytes())
                .await
                .unwrap();
        }
        // The second reply is the last: a mismatch closes the connection.
        let mut raw = String::new();
        within(stream.read_to_string(&mut raw)).await.unwrap();
        let replies: Vec<ServerMessage> = raw
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let [
            ServerMessage::Err { id: 1, err: first },
            ServerMessage::Err {
                id: 2,
                err: version,
            },
        ] = &replies[..]
        else {
            panic!("{replies:?}");
        };
        assert!(first.contains("hello"), "{first}");
        assert!(
            version.contains("version 1") && version.contains("99"),
            "{version}"
        );

        assert!(Client::connect(connection(&server)).await.is_ok());
    }

    #[tokio::test]
    async fn an_oversize_line_or_bad_json_closes_only_that_client() {
        let server = server();
        let mut other = Client::connect(connection(&server)).await.unwrap();

        // A line of exactly MAX_LINE bytes is read.
        let mut exact = connection(&server);
        let mut line = br#"{"id":1,"req":{"hello":{"version":1}}}"#.to_vec();
        line.resize(MAX_LINE, b' ');
        line.push(b'\n');
        exact.write_all(&line).await.unwrap();
        let mut replies = LineReader::new(&mut exact);
        let reply = within(replies.next()).await.unwrap().unwrap();
        assert_eq!(reply, br#"{"id":1,"ok":"done"}"#);

        // One byte more and no newline: the service stops reading before
        // the newline that never comes.
        let (mut read, mut write) = tokio::io::split(connection(&server));
        let sender = tokio::spawn(async move {
            let _ = write.write_all(&vec![b' '; MAX_LINE + 1]).await;
        });
        let mut rest = Vec::new();
        within(read.read_to_end(&mut rest)).await.unwrap();
        assert!(rest.is_empty());
        sender.await.unwrap();

        let mut bad = connection(&server);
        bad.write_all(b"{\"id\":1,\"req\":\"nonsense\"}\n")
            .await
            .unwrap();
        within(bad.read_to_end(&mut rest)).await.unwrap();
        assert!(rest.is_empty());

        assert_eq!(other.run("status").await.unwrap(), "status");
    }

    #[tokio::test]
    async fn a_client_can_wait_for_the_end_of_its_command() {
        let server = server();
        let mut client = Client::connect(connection(&server)).await.unwrap();
        let ran = client.run("later done").await.unwrap();
        assert_eq!(ran, "later done", "the reply does not wait");
        assert_eq!(client.wait().await.unwrap(), "done");
        assert_eq!(client.wait().await.unwrap(), "", "it ended once");
        client.run("status").await.unwrap();
        assert_eq!(client.wait().await.unwrap(), "");

        // Clients that leave while they wait give their places back.
        for _ in 0..=MAX_CLIENTS {
            let mut client = within(async {
                loop {
                    if let Ok(client) = Client::connect(connection(&server)).await {
                        break client;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await;
            client.run("never").await.unwrap();
            let wait = std::time::Duration::from_millis(5);
            let left = tokio::time::timeout(wait, client.wait()).await;
            assert!(left.is_err());
        }
    }

    #[tokio::test]
    async fn raise_reaches_subscribers() {
        let server = server();
        let mut watcher = Client::connect(connection(&server)).await.unwrap();
        let mut second = Client::connect(connection(&server)).await.unwrap();
        watcher.request(Request::Subscribe).await.unwrap();
        second.request(Request::Raise).await.unwrap();
        assert_eq!(within(watcher.next_event()).await.unwrap(), Event::Raise);
    }
}
