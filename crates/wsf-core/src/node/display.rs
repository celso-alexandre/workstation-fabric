//! Display streams: assignments, the request stream, the media connection
//! and the threads of both ends. See PROTOCOL.md, "Display streams". A camera
//! is streamed the same way, into a virtual camera instead of a window.
//!
//! Safety rules: whatever ends a stream, its capture and its window end with
//! it, off the async threads. The viewer takes the projection away, which
//! gives local input back, before anything that may block.

use std::collections::BTreeSet;
use std::sync::Condvar;
use std::sync::mpsc::sync_channel;

use tokio::select;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use super::input::send_frame;
use super::*;
use crate::CameraProblem;
use crate::kvm::{CAMERA_SLOT, ViewAssignment};
use crate::protocol::{DisplayReject, DisplayReply, DisplayRequest, MediaOpen, camera_supported};
use crate::topology::{Action, Projection};
use crate::video::{
    CodecCaps, DisplayMode, EncodedFrame, Feedback, Next, PlayStats, Receiver, Sender, SourceStats,
    StreamStats, VideoSink, VideoSource, VirtualCameraState, default_bitrate_kbps, monitor_mode,
    negotiate, play,
};

/// Streams of this device's displays, per peer and in total.
const MAX_STREAMS_PER_PEER: usize = 4;
const MAX_STREAMS: usize = 8;
/// Decoders read from a request.
const MAX_DECODERS: usize = 32;
const STATS_INTERVAL: Duration = Duration::from_secs(1);
/// After a stream that ran this long the next retry is quick again.
pub(super) const STEADY: Duration = Duration::from_secs(10);
/// Frames waiting for the play thread.
const PLAY_QUEUE: usize = 32;
/// Shorter waits sleep: more precise than a condition variable on Windows.
const SHORT_WAIT: Duration = Duration::from_millis(2);
/// Plenty for one person in front of a camera at 1080p.
const MAX_CAMERA_KBPS: u32 = 8_000;
const OLD_CAMERA_PEER: &str = "the peer's version cannot share its camera";

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayRole {
    /// This device streams a display to the peer.
    Source,
    /// This device shows a display of the peer.
    Viewer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisplayState {
    /// Why there is no stream now. It is tried again by itself.
    Waiting(String),
    Opening,
    Running,
    /// The capture or the window is closing.
    Ending,
}

impl std::fmt::Display for DisplayState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DisplayState::Waiting(why) => write!(f, "waiting ({why})"),
            DisplayState::Opening => f.write_str("opening"),
            DisplayState::Running => f.write_str("running"),
            DisplayState::Ending => f.write_str("ending"),
        }
    }
}

/// One display stream, or an assignment that waits for one.
#[derive(Debug, Clone)]
pub struct DisplayStatus {
    pub peer: DeviceId,
    pub role: DisplayRole,
    pub target: DisplayTarget,
    /// Viewer: the local monitor that shows it. Source: the streamed screen,
    /// once it is open. A camera has none.
    pub screen: Option<ScreenInfo>,
    pub state: DisplayState,
    pub config: Option<StreamConfig>,
    pub stats: Option<DisplayStats>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisplayStats {
    Viewer(Box<StreamStats>),
    Source(SourceStats),
}

impl std::fmt::Display for DisplayStats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DisplayStats::Viewer(stats) => stats.fmt(f),
            DisplayStats::Source(stats) => stats.fmt(f),
        }
    }
}

/// What this device shows of a peer.
#[derive(Debug, Clone, Copy)]
pub(super) struct Showing {
    pub(super) peer: DeviceId,
    slot: u32,
    target: DisplayTarget,
    on: On,
}

/// Where it shows it.
#[derive(Debug, Clone, Copy)]
enum On {
    /// Applies while a local screen has this position and size.
    Monitor(ScreenInfo),
    VirtualCamera,
}

impl From<ViewAssignment> for Showing {
    fn from(view: ViewAssignment) -> Showing {
        Showing {
            peer: view.peer,
            slot: view.slot,
            target: view.target,
            on: On::Monitor(view.monitor),
        }
    }
}

impl On {
    fn monitor(&self) -> Option<&ScreenInfo> {
        match self {
            On::Monitor(monitor) => Some(monitor),
            On::VirtualCamera => None,
        }
    }

    fn same_place(&self, other: &On) -> bool {
        match (self, other) {
            (On::Monitor(a), On::Monitor(b)) => a.same_place(b),
            (On::VirtualCamera, On::VirtualCamera) => true,
            _ => false,
        }
    }
}

/// What this device shows and what its supervisor makes of it.
pub(super) struct View {
    showing: Showing,
    wake: Arc<Notify>,
    /// Ends it for good; taken once it was told to.
    cancel: Option<oneshot::Sender<&'static str>>,
    state: DisplayState,
    stream: Option<Arc<Viewing>>,
    projection: Option<Projection>,
}

/// A display of this device that a peer watches or asked for.
pub(super) struct Source {
    pub(super) peer: DeviceId,
    slot: u32,
    target: DisplayTarget,
    /// Ends the stream; taken once it was told to.
    cancel: Option<oneshot::Sender<DisplayEnd>>,
    /// Set once the display is open.
    stream: Option<Arc<Streaming>>,
    screen: Option<ScreenInfo>,
}

impl Source {
    pub(super) fn needs(&self) -> Capability {
        needed(&self.target)
    }
}

fn needed(target: &DisplayTarget) -> Capability {
    match target {
        DisplayTarget::Virtual(_) => Capability::Extend,
        DisplayTarget::Screen(_) => Capability::View,
        DisplayTarget::Camera => Capability::Camera,
    }
}

pub(super) fn tell<T>(cancel: &mut Option<oneshot::Sender<T>>, why: T) {
    if let Some(cancel) = cancel.take() {
        let _ = cancel.send(why);
    }
}

impl State {
    pub(super) fn end_sources(&mut self, reason: DisplayEnd, which: impl Fn(&Source) -> bool) {
        for source in self.sources.values_mut().filter(|s| which(s)) {
            tell(&mut source.cancel, reason);
        }
    }

    fn end_views(&mut self, why: &'static str, which: impl Fn(&Showing) -> bool) {
        for view in self.views.values_mut().filter(|v| which(&v.showing)) {
            tell(&mut view.cancel, why);
        }
    }

    /// Ends the streams with `peer`, or all, in both directions.
    pub(super) fn end_displays(
        &mut self,
        peer: Option<DeviceId>,
        why: &'static str,
        reason: DisplayEnd,
    ) {
        self.end_views(why, |v| peer.is_none_or(|p| p == v.peer));
        self.end_sources(reason, |s| peer.is_none_or(|p| p == s.peer));
    }

    /// Peers with a picture of a screen running, shown here or there. A camera is none.
    pub(super) fn viewed_peers(&self) -> BTreeSet<DeviceId> {
        let screen = |target: &DisplayTarget| *target != DisplayTarget::Camera;
        let views = self.views.values().filter(|v| v.stream.is_some());
        let views = views.map(|v| (v.showing.peer, &v.showing.target));
        let sources = self.sources.values().filter(|s| s.stream.is_some());
        let sources = sources.map(|s| (s.peer, &s.target));
        let all = views.chain(sources).filter(|(_, target)| screen(target));
        all.map(|(peer, _)| peer).collect()
    }

    pub(super) fn wake_views(&self, which: impl Fn(&Showing) -> bool) {
        for view in self.views.values().filter(|v| which(&v.showing)) {
            view.wake.notify_one();
        }
    }

    /// The local screen in the place of `monitor`.
    fn local_screen(&self, monitor: &ScreenInfo) -> Option<ScreenInfo> {
        let mut screens = self.local_screens.iter();
        screens.find(|s| s.same_place(monitor)).copied()
    }

    /// Tells the controller which local monitors show a peer now.
    fn update_projections(&mut self) -> Vec<Action> {
        let shown = self.views.values().filter_map(|v| v.projection);
        let shown = shown.filter(|p| self.local_screen(&p.monitor).is_some());
        let shown = shown.collect();
        self.kvm.set_projections(shown)
    }
}

impl Node {
    /// Sets the size in percent of the bar on pictures of `peer`, 0 for none, from the next
    /// one on.
    pub fn set_bar(&self, peer: DeviceId, percent: u16) -> Result<()> {
        self.inner.lock().trust.set_bar(peer, percent)
    }

    /// Shows `target` of `peer` on the local screen `monitor`, instead of what
    /// it shows now, whenever both are there. Stored in `layout.json`.
    pub fn view(&self, peer: DeviceId, monitor: ScreenInfo, target: DisplayTarget) -> Result<()> {
        self.inner.view(peer, monitor, target)?;
        self.inner.rouse_if_auto(peer);
        Ok(())
    }

    /// The virtual display that the local screen `monitor` shows one to one.
    /// May ask the window system, so call it from a blocking thread.
    pub fn native_mode(&self, monitor: &ScreenInfo) -> DisplayMode {
        let viewer = lock(&self.inner.display_viewer).clone();
        match viewer {
            Some(viewer) => viewer.native_mode(monitor),
            None => monitor_mode(monitor),
        }
    }

    /// Stops showing a peer on the local screen `monitor`.
    pub fn unview(&self, monitor: &ScreenInfo) -> Result<()> {
        self.inner.unview(monitor)
    }

    /// Feeds the camera of `peer` to the virtual camera of this device
    /// whenever the peer is there, instead of the one it gets now. Not stored:
    /// a restart does not turn a camera on.
    pub fn use_camera(&self, peer: DeviceId) -> Result<()> {
        if !self.inner.can_use_camera {
            return Err(Error::Unsupported("using cameras of peers".into()));
        }
        let mut st = self.inner.lock();
        if !st.trust.contains(peer) {
            return Err(Error::UnknownDevice(peer.to_string()));
        }
        let showing = Showing {
            peer,
            slot: CAMERA_SLOT,
            target: DisplayTarget::Camera,
            on: On::VirtualCamera,
        };
        st.end_views("replaced", |v| v.on.same_place(&showing.on));
        self.inner.start_view(&mut st, showing);
        Ok(())
    }

    /// Stops using the camera of a peer, which turns it off.
    pub fn stop_camera(&self) -> Result<()> {
        let mut st = self.inner.lock();
        let used = |v: &View| v.cancel.is_some() && v.showing.on.same_place(&On::VirtualCamera);
        if !st.views.values().any(used) {
            return Err(Error::Config("no camera of a peer is used here".into()));
        }
        st.end_views("stopped", |v| v.on.same_place(&On::VirtualCamera));
        Ok(())
    }

    /// Whether cameras of peers can feed a virtual camera here.
    pub fn virtual_camera(&self) -> VirtualCameraState {
        let camera = lock(&self.inner.virtual_camera).clone();
        camera.map(|c| c.state()).unwrap_or_default()
    }

    /// Whether peers may use this device's camera, if it has one.
    pub fn can_share_camera(&self) -> bool {
        self.inner.can_share_camera
    }

    /// Displays and the camera of peers shown here, then those of this device
    /// shown by peers.
    pub fn displays(&self) -> Vec<DisplayStatus> {
        let mut list = Vec::new();
        let mut viewing = Vec::new();
        let mut streaming = Vec::new();
        let st = self.inner.lock();
        for v in st.views.values() {
            list.push(DisplayStatus {
                peer: v.showing.peer,
                role: DisplayRole::Viewer,
                target: v.showing.target,
                screen: v.showing.on.monitor().copied(),
                state: match v.cancel {
                    Some(_) => v.state.clone(),
                    None => DisplayState::Ending,
                },
                config: v.stream.as_ref().map(|s| s.config),
                stats: None,
            });
            viewing.push(v.stream.clone());
        }
        for s in st.sources.values() {
            list.push(DisplayStatus {
                peer: s.peer,
                role: DisplayRole::Source,
                target: s.target,
                screen: s.screen,
                state: match (&s.cancel, &s.stream) {
                    (None, _) => DisplayState::Ending,
                    (_, None) => DisplayState::Opening,
                    (_, Some(_)) => DisplayState::Running,
                },
                config: s.stream.as_ref().map(|s| s.config),
                stats: None,
            });
            streaming.push(s.stream.clone());
        }
        drop(st);
        // A stream's own locks are held for longer, so not under the node's.
        let viewing = viewing
            .into_iter()
            .map(|s| s.map(|s| DisplayStats::Viewer(Box::new(s.stats()))));
        let streaming = streaming
            .into_iter()
            .map(|s| s.map(|s| DisplayStats::Source(s.lock().sender.stats())));
        for (status, stats) in list.iter_mut().zip(viewing.chain(streaming)) {
            status.stats = stats;
        }
        list
    }
}

impl Inner {
    /// See [`Node::view`].
    pub(super) fn view(
        self: &Arc<Self>,
        peer: DeviceId,
        monitor: ScreenInfo,
        target: DisplayTarget,
    ) -> Result<()> {
        if !self.can_view {
            return Err(Error::Unsupported("showing displays of peers".into()));
        }
        if matches!(target, DisplayTarget::Virtual(mode) if !mode.is_valid()) {
            return Err(Error::Config("display mode out of range".into()));
        }
        if target == DisplayTarget::Camera {
            return Err(Error::Config("a screen cannot show a camera".into()));
        }
        let mut st = self.lock();
        if !st.trust.contains(peer) {
            return Err(Error::UnknownDevice(peer.to_string()));
        }
        let view = st.layout.view(peer, monitor, target)?;
        let showing = Showing::from(view);
        st.end_views("replaced", |v| v.on.same_place(&showing.on));
        self.start_view(&mut st, showing);
        Ok(())
    }

    /// See [`Node::unview`].
    pub(super) fn unview(&self, monitor: &ScreenInfo) -> Result<()> {
        let mut st = self.lock();
        if !st.layout.unview(monitor)? {
            return Err(Error::Config("no display is shown on that screen".into()));
        }
        st.end_views("stopped", |v| v.on.same_place(&On::Monitor(*monitor)));
        Ok(())
    }

    /// Starts the supervisor of an assignment. One for a device that is not
    /// paired any more stays unused.
    pub(super) fn start_view(self: &Arc<Self>, st: &mut State, showing: Showing) {
        let able = match showing.on {
            On::Monitor(_) => self.can_view,
            On::VirtualCamera => self.can_use_camera,
        };
        if st.closing || !able || !st.trust.contains(showing.peer) {
            return;
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let wake = Arc::new(Notify::new());
        let (cancel, cancelled) = oneshot::channel();
        let view = View {
            showing,
            wake: wake.clone(),
            cancel: Some(cancel),
            state: DisplayState::Opening,
            stream: None,
            projection: None,
        };
        st.views.insert(id, view);
        let supervisor = supervise_view(self.clone(), id, showing, wake, cancelled);
        self.rt.spawn(supervisor);
    }

    pub(super) fn local_screens_changed(self: &Arc<Self>, mut st: MutexGuard<'_, State>) {
        st.wake_views(|_| true);
        let actions = st.update_projections();
        self.apply(st, actions);
    }

    /// Changes the entry of a view and its projection. Control through a
    /// projection that goes away ends here.
    fn update_view(self: &Arc<Self>, id: u64, change: impl FnOnce(&mut View)) {
        let mut st = self.lock();
        if let Some(view) = st.views.get_mut(&id) {
            change(view);
        }
        self.refresh_viewed(&mut st);
        let actions = st.update_projections();
        self.apply(st, actions);
    }

    /// Waits until `done` holds, which is checked whenever a stream ended.
    pub(super) async fn once(&self, mut done: impl FnMut(&mut State) -> bool) {
        loop {
            let ended = self.display_ended.notified();
            tokio::pin!(ended);
            ended.as_mut().enable();
            if done(&mut self.lock()) {
                return;
            }
            ended.await;
        }
    }

    /// Waits for the display and audio streams, which were told to end, and
    /// drops the adapters with the virtual displays they keep.
    pub(super) async fn close_displays(self: &Arc<Self>) {
        self.once(|st| {
            let audio = st.listens.is_empty() && st.speaking.is_empty();
            audio && st.views.is_empty() && st.sources.is_empty()
        })
        .await;
        let inner = self.clone();
        let close = move || {
            let host = lock(&inner.display_host).take();
            let viewer = lock(&inner.display_viewer).take();
            drop((host, viewer));
            let camera = lock(&inner.camera_host).take();
            let virtual_camera = lock(&inner.virtual_camera).take();
            drop((camera, virtual_camera));
            inner.close_audio();
        };
        let _ = self.rt.spawn_blocking(close).await;
    }

    /// A media connection from a paired peer: hands it to the stream that it
    /// names.
    pub(super) async fn accept_media(&self, conn: quinn::Connection, peer: DeviceId) {
        let open = timeout(self.timeouts.handshake, async {
            let (_send, mut recv) = conn.accept_bi().await?;
            read_frame::<MediaOpen, _>(&mut recv).await
        });
        let stream = match open.await.map_err(Error::from).and_then(|r| r) {
            Ok(MediaOpen { stream }) => stream,
            Err(e) => {
                debug!(peer = %peer.short(), "no valid MediaOpen: {e}");
                close_for(&conn, &e);
                return;
            }
        };
        let waiting = self.lock().pending_media.remove(&(peer, stream));
        if waiting.is_none_or(|stream| stream.send(conn.clone()).is_err()) {
            debug!(peer = %peer.short(), stream, "refusing media connection: no such stream");
            conn.close(close::NO_SUCH_STREAM, b"");
        }
    }
}

/// Runs `work` on its own thread, where an adapter may block. The task ends
/// when `work` is over and everything it owned is dropped. A panic is an
/// error.
fn spawn_thread(
    threads: &mut JoinSet<Result<()>>,
    name: &'static str,
    work: impl FnOnce() -> Result<()> + Send + 'static,
) {
    let (tx, rx) = oneshot::channel();
    let thread = std::thread::Builder::new().name(name.into());
    let spawned = thread.spawn(move || {
        let _ = tx.send(work());
    });
    threads.spawn(async move {
        spawned?;
        rx.await
            .unwrap_or_else(|_| Err(Error::Video(format!("thread {name} panicked"))))
    });
}

/// Waits for the first thread to end. `None`: without an error.
async fn first_error(threads: &mut JoinSet<Result<()>>) -> Option<Error> {
    match threads.join_next().await? {
        Ok(result) => result.err(),
        Err(e) => Some(Error::Video(e.to_string())),
    }
}

/// Drops an adapter's object where it may block.
pub(super) async fn discard<T: Send + 'static>(object: T) {
    let _ = tokio::task::spawn_blocking(move || drop(object)).await;
}

// The viewer.

/// A running stream of a peer's display.
struct Viewing {
    config: StreamConfig,
    media: quinn::Connection,
    receiver: Mutex<Receiver>,
    source: Mutex<SourceStats>,
    play: Mutex<PlayStats>,
}

impl Viewing {
    fn stats(&self) -> StreamStats {
        let source = *lock(&self.source);
        let receive = lock(&self.receiver).stats();
        StreamStats::new(source, receive, &lock(&self.play), self.media.rtt())
    }
}

/// Removes the entry of a view when its supervisor ends.
struct ViewEntry {
    inner: Arc<Inner>,
    id: u64,
}

impl Drop for ViewEntry {
    fn drop(&mut self) {
        let mut st = self.inner.lock();
        st.views.remove(&self.id);
        self.inner.refresh_viewed(&mut st);
        drop(st);
        self.inner.display_ended.notify_waiters();
    }
}

/// Takes the projection of a stream away and forgets that it waits for a
/// media connection, also if the task is dropped.
struct ViewGuard {
    inner: Arc<Inner>,
    id: u64,
    key: (DeviceId, u32),
}

impl ViewGuard {
    fn release(&self) {
        self.inner.lock().pending_media.remove(&self.key);
        self.inner.update_view(self.id, |view| {
            view.state = DisplayState::Ending;
            view.projection = None;
            view.stream = None;
        });
    }
}

impl Drop for ViewGuard {
    fn drop(&mut self) {
        self.release();
    }
}

/// How one attempt to show a display ended.
struct Attempt {
    stream: u32,
    /// How long the display was shown; `None` if it never was.
    ran: Option<Duration>,
    reason: String,
    /// The assignment itself is over.
    cancelled: bool,
    /// The window was closed on purpose, and whether the display is forgotten with it.
    closed: Option<bool>,
}

/// Shows something of a peer while the peer and the monitor are there, and
/// tries again after every end.
async fn supervise_view(
    inner: Arc<Inner>,
    id: u64,
    view: Showing,
    wake: Arc<Notify>,
    mut cancelled: oneshot::Receiver<&'static str>,
) {
    let entry = ViewEntry {
        inner: inner.clone(),
        id,
    };
    let report = |attempt: &Attempt| {
        let (stream, reason) = (attempt.stream, attempt.reason.clone());
        info!(peer = %view.peer.short(), stream, "display ended (viewer): {reason}");
        inner.emit(NodeEvent::DisplayEnded {
            id: view.peer,
            role: DisplayRole::Viewer,
            stream,
            target: view.target,
            reason,
        });
    };
    // What this one replaces in its place ends first.
    inner
        .once(|st| {
            let mut older = st.views.range(..id);
            !older.any(|(_, v)| v.showing.on.same_place(&view.on))
        })
        .await;
    let t = &inner.timeouts;
    let mut retry = t.display_retry;
    let mut reported = String::new();
    let last = loop {
        let ready = {
            let st = inner.lock();
            let session = st.sessions.get(&view.peer);
            match (session, view.on) {
                (None, _) => Err("not connected"),
                (Some(s), On::VirtualCamera) if !camera_supported(s.hello.protocol_minor) => {
                    Err(OLD_CAMERA_PEER)
                }
                (Some(s), On::VirtualCamera) => Ok((s.conn.clone(), On::VirtualCamera)),
                (Some(s), On::Monitor(monitor)) => match st.local_screen(&monitor) {
                    Some(monitor) => Ok((s.conn.clone(), On::Monitor(monitor))),
                    None => Err("the local screen is gone"),
                },
            }
        };
        let (session, on) = match ready {
            Ok(ready) => ready,
            Err(why) => {
                if why == OLD_CAMERA_PEER && reported != why {
                    report(&Attempt {
                        stream: 0,
                        ran: None,
                        reason: why.into(),
                        cancelled: false,
                        closed: None,
                    });
                    reported = why.into();
                }
                inner.update_view(id, |v| v.state = DisplayState::Waiting(why.into()));
                select! {
                    () = wake.notified() => continue,
                    _ = &mut cancelled => return,
                }
            }
        };
        inner.update_view(id, |v| v.state = DisplayState::Opening);
        let attempt = show(&inner, id, &view, session, on, &wake, &mut cancelled).await;
        if attempt.cancelled {
            break attempt;
        }
        if let Some(forget) = attempt.closed {
            if forget
                && let On::Monitor(monitor) = view.on
                && let Err(e) = inner.unview(&monitor)
            {
                warn!("cannot forget a closed display: {e}");
            }
            break attempt;
        }
        // A stream that ran is reported each time, a failure to get one only
        // when it is not the same as before.
        if attempt.ran.is_some() {
            report(&attempt);
            reported.clear();
        } else if attempt.reason != reported {
            report(&attempt);
            reported.clone_from(&attempt.reason);
        }
        if attempt.ran >= Some(STEADY) {
            retry = t.display_retry;
        }
        inner.update_view(id, |v| v.state = DisplayState::Waiting(attempt.reason));
        select! {
            () = sleep(retry) => {}
            () = wake.notified() => {}
            _ = &mut cancelled => return,
        }
        retry = (retry * 2).min(t.backoff_max);
    };
    drop(entry);
    if last.ran.is_some() {
        report(&last);
    }
}

/// What a source granted.
struct Granted {
    /// Finishing it ends the stream.
    request: quinn::SendStream,
    replies: Replies<DisplayReply>,
    config: StreamConfig,
    screen: ScreenInfo,
    media: quinn::Connection,
}

/// Reads the source's replies in a task of its own, because reading a frame
/// cannot be interrupted. The task is aborted when this is dropped.
pub(super) struct Replies<T> {
    frames: mpsc::Receiver<T>,
    _task: JoinSet<()>,
}

impl<T: serde::de::DeserializeOwned + Send + 'static> Replies<T> {
    pub(super) fn new(mut recv: quinn::RecvStream) -> Replies<T> {
        let (tx, frames) = mpsc::channel(8);
        let mut task = JoinSet::new();
        task.spawn(async move {
            while let Ok(reply) = read_frame(&mut recv).await {
                if tx.send(reply).await.is_err() {
                    break;
                }
            }
        });
        Replies {
            frames,
            _task: task,
        }
    }

    /// `None` after the last one.
    pub(super) async fn next(&mut self) -> Option<T> {
        self.frames.recv().await
    }
}

/// The words for a refused request.
fn refused(target: &DisplayTarget, reason: DisplayReject) -> String {
    let why = match (target, reason) {
        (DisplayTarget::Camera, DisplayReject::TooMany) => "another device uses its camera",
        (_, DisplayReject::CameraBusy) => "another program there is using its camera",
        (_, DisplayReject::CameraBlocked) => {
            "its privacy settings block the camera, or its screen asks about it"
        }
        (DisplayTarget::Camera, DisplayReject::Failed) => "its camera cannot be opened",
        _ => return format!("refused: {reason}"),
    };
    format!("refused: {why}")
}

/// Asks the source for a display and waits for its media connection.
async fn request(
    inner: &Arc<Inner>,
    view: &Showing,
    stream: u32,
    session: quinn::Connection,
) -> Result<Granted, String> {
    let (tx, mut media) = oneshot::channel();
    let key = (view.peer, stream);
    inner.lock().pending_media.insert(key, tx);
    let adapter = inner.clone();
    let on = view.on;
    let probe = move || match on {
        On::Monitor(_) => {
            let viewer = lock(&adapter.display_viewer).clone();
            Ok(viewer.map(|v| v.decoders()).unwrap_or_default())
        }
        On::VirtualCamera => match lock(&adapter.virtual_camera).clone() {
            Some(camera) => camera.check().map(|()| camera.decoders()),
            None => Ok(Vec::new()),
        },
    };
    let decoders = inner.rt.spawn_blocking(probe).await;
    let decoders: Result<Vec<CodecCaps>> = decoders.map_err(|e| e.to_string())?;
    let decoders = decoders.map_err(|e| e.to_string())?;
    let open = StreamOpen::Display(DisplayRequest {
        stream,
        slot: view.slot,
        target: view.target,
        decoders: decoders.clone(),
    });
    let answer = timeout(inner.timeouts.display_open, async {
        let (mut send, recv) = session.open_bi().await?;
        write_frame(&mut send, &open).await?;
        let mut replies = Replies::new(recv);
        let reply = replies.next().await;
        Ok::<_, Error>((send, replies, reply))
    });
    let answer = answer.await.map_err(Error::from).and_then(|r| r);
    let (request, mut replies, reply) = answer.map_err(|e| e.to_string())?;
    let (config, mut screen) = match reply {
        Some(DisplayReply::Accepted { config, screen }) => (config, screen),
        Some(DisplayReply::Rejected { reason }) => return Err(refused(&view.target, reason)),
        Some(DisplayReply::Ended { reason }) => return Err(format!("ended by peer: {reason}")),
        Some(reply) => return Err(format!("unexpected reply {reply:?}")),
        None => return Err(NO_REPLY.into()),
    };
    let mode = config.mode;
    let able = decoders.iter().any(|d| {
        (d.codec, d.chroma) == (config.codec, config.chroma)
            && mode.width <= d.max_width
            && mode.height <= d.max_height
    });
    if !able || !mode.is_valid() || !screen.is_valid() {
        return Err(format!("unusable reply: {config:?}, {screen:?}"));
    }
    let late = sleep(inner.timeouts.handshake);
    tokio::pin!(late);
    let media = loop {
        select! {
            media = &mut media => break media.map_err(|_| "no media connection arrived")?,
            () = &mut late => return Err("no media connection arrived".into()),
            reply = replies.next() => match reply {
                Some(DisplayReply::Ended { reason }) => {
                    return Err(format!("ended by peer: {reason}"));
                }
                Some(DisplayReply::Screen(moved)) if moved.is_valid() => screen = moved,
                Some(_) => {}
                None => return Err(NO_REPLY.into()),
            },
        }
    };
    Ok(Granted {
        request,
        replies,
        config,
        screen,
        media,
    })
}

pub(super) const NO_REPLY: &str = "the request stream was closed";

/// Why a shown display ended.
enum ViewEnd {
    Cancelled(&'static str),
    /// The source may say why on the request stream.
    MediaLost(Error),
    Other(String),
    WindowClosed {
        forget: bool,
    },
}

/// One attempt: asks for the display and shows it until something ends it.
async fn show(
    inner: &Arc<Inner>,
    id: u64,
    view: &Showing,
    session: quinn::Connection,
    on: On,
    wake: &Notify,
    cancelled: &mut oneshot::Receiver<&'static str>,
) -> Attempt {
    let t = &inner.timeouts;
    let peer = view.peer;
    let stream = u32::from_ne_bytes(random());
    let failed = |reason: String| Attempt {
        stream,
        ran: None,
        reason,
        cancelled: false,
        closed: None,
    };
    let guard = ViewGuard {
        inner: inner.clone(),
        id,
        key: (peer, stream),
    };
    let granted = select! {
        granted = request(inner, view, stream, session) => granted,
        _ = &mut *cancelled => {
            return Attempt {
                cancelled: true,
                ..failed(String::new())
            };
        }
    };
    let Granted {
        mut request,
        mut replies,
        config,
        screen,
        media,
    } = match granted {
        Ok(granted) => granted,
        Err(reason) => return failed(reason),
    };

    let known = inner.lock().trust.get(peer).cloned();
    let (name, bar) = known.map_or((String::new(), 0), |p| (p.name, p.bar_percent));
    let adapter = inner.clone();
    let open = move || {
        let stopped = || Error::Closed("node stopped".into());
        let monitor = match on {
            On::Monitor(monitor) => monitor,
            On::VirtualCamera => {
                let camera = lock(&adapter.virtual_camera).clone();
                return camera.ok_or_else(stopped)?.open(&config);
            }
        };
        let _one = lock(&adapter.opening);
        let viewer = lock(&adapter.display_viewer).clone();
        let viewer = viewer.ok_or_else(stopped)?;
        viewer.open_with_bar(&config, &monitor, &name, bar)
    };
    // Not interrupted by an end, so that the window closes before the next
    // one opens.
    let mut sink: Box<dyn VideoSink> = match inner.rt.spawn_blocking(open).await {
        Ok(Ok(sink)) => sink,
        Ok(Err(e)) => return failed(e.to_string()),
        Err(e) => return failed(format!("cannot open a window: {e}")),
    };

    let start = std::time::Instant::now();
    let viewing = Arc::new(Viewing {
        config,
        media: media.clone(),
        receiver: Mutex::new(Receiver::new(&config.mode)),
        source: Mutex::default(),
        play: Mutex::default(),
    });
    let (frames, queue) = sync_channel(PLAY_QUEUE);
    let (undecodable_tx, mut undecodable) = mpsc::unbounded_channel();
    let mut threads = JoinSet::new();
    let playing = viewing.clone();
    spawn_thread(&mut threads, "wsf-play", move || {
        play(&mut *sink, &queue, start, &playing.play, |frame| {
            let _ = undecodable_tx.send(frame);
        })
    });
    inner.update_view(id, |v| {
        v.state = DisplayState::Running;
        v.stream = Some(viewing.clone());
    });
    info!(peer = %peer.short(), stream, ?config, "display started (viewer)");
    inner.emit(NodeEvent::DisplayStarted {
        id: peer,
        role: DisplayRole::Viewer,
        stream,
        config,
        target: view.target,
    });

    // A camera has none.
    let mut projection = on.monitor().map(|monitor| Projection {
        monitor: *monitor,
        peer,
        screen,
    });
    let mut projected = false;
    let mut last_heard = Duration::ZERO;
    let end = loop {
        let due = lock(&viewing.receiver).deadline(start.elapsed());
        let due = due.min(last_heard + t.display_silence);
        select! {
            // In this order, so that a datagram that waits counts before the
            // silence does.
            biased;
            why = &mut *cancelled => break ViewEnd::Cancelled(why.unwrap_or("stopped")),
            () = wake.notified() => {
                let gone = |monitor| inner.lock().local_screen(monitor).is_none();
                if on.monitor().is_some_and(gone) {
                    break ViewEnd::Other("the local screen is gone".into());
                }
            }
            reply = replies.next() => match reply {
                Some(DisplayReply::Stats(stats)) => *lock(&viewing.source) = stats,
                Some(DisplayReply::Screen(screen)) if screen.is_valid() => {
                    if let Some(projection) = &mut projection {
                        projection.screen = screen;
                    }
                    if projected {
                        inner.update_view(id, |v| v.projection = projection);
                    }
                }
                Some(DisplayReply::Ended { reason }) => {
                    break ViewEnd::Other(format!("ended by peer: {reason}"));
                }
                Some(reply) => break ViewEnd::Other(format!("unexpected reply {reply:?}")),
                None => break ViewEnd::Other(NO_REPLY.into()),
            },
            Some(frame) = undecodable.recv() => lock(&viewing.receiver).decode_failed(frame),
            error = first_error(&mut threads) => {
                break match error {
                    Some(Error::WindowClosed { forget }) => ViewEnd::WindowClosed { forget },
                    Some(e) => ViewEnd::Other(e.to_string()),
                    None => ViewEnd::Other("the window was closed".into()),
                };
            }
            datagram = media.read_datagram() => match datagram {
                Ok(datagram) => {
                    let now = start.elapsed();
                    last_heard = now;
                    if let Err(e) = lock(&viewing.receiver).datagram(now, &datagram) {
                        debug!(peer = %peer.short(), "dropping media datagram: {e}");
                    }
                }
                Err(e) => break ViewEnd::MediaLost(e.into()),
            },
            () = tokio::time::sleep_until((start + due).into()) => {}
        }
        let now = start.elapsed();
        if now >= last_heard + t.display_silence {
            break ViewEnd::Other("no more data from the peer".into());
        }
        let mut arrived = false;
        let feedback = {
            let mut receiver = lock(&viewing.receiver);
            while let Some(ready) = receiver.poll(now) {
                arrived = true;
                let frame = ready.frame.frame;
                // The player is far behind: it goes on from a keyframe.
                if frames.try_send(ready).is_err() {
                    receiver.decode_failed(frame);
                }
            }
            receiver.feedback(now, media.rtt())
        };
        if arrived && !projected {
            projected = true;
            inner.update_view(id, |v| v.projection = projection);
        }
        if let Some(feedback) = feedback
            && let Some(max) = media.max_datagram_size()
        {
            let _ = media.send_datagram(feedback.encode(max).into());
        }
    };
    let ran = start.elapsed();

    // The pointer first, then the source, then the window, which may block.
    guard.release();
    let _ = request.finish();
    media.close(close::DONE, b"");
    drop(frames);
    while threads.join_next().await.is_some() {}
    let closed = match end {
        ViewEnd::WindowClosed { forget } => Some(forget),
        _ => None,
    };
    let (reason, cancelled) = match end {
        ViewEnd::WindowClosed { .. } => ("the window was closed".into(), false),
        ViewEnd::Cancelled(why) => (why.into(), true),
        ViewEnd::Other(reason) => (reason, false),
        ViewEnd::MediaLost(e) => {
            let last_word = timeout(t.display_silence, async {
                while let Some(reply) = replies.next().await {
                    if let DisplayReply::Ended { reason } = reply {
                        return Some(reason);
                    }
                }
                None
            });
            match last_word.await.ok().flatten() {
                // `Stopped` answers the end of this side.
                None | Some(DisplayEnd::Stopped) => (format!("media connection: {e}"), false),
                Some(reason) => (format!("ended by peer: {reason}"), false),
            }
        }
    };
    Attempt {
        stream,
        ran: Some(ran),
        reason,
        cancelled,
        closed,
    }
}

// The source.

/// A running stream of a display of this device, shared by its threads.
struct Streaming {
    config: StreamConfig,
    /// Zero of the stream clock.
    start: std::time::Instant,
    state: Mutex<Sending>,
    /// Signals a frame, room for one, feedback and the end.
    changed: Condvar,
}

struct Sending {
    sender: Sender,
    stopped: bool,
}

impl Streaming {
    fn new(config: StreamConfig) -> Streaming {
        Streaming {
            config,
            start: std::time::Instant::now(),
            state: Mutex::new(Sending {
                sender: Sender::new(&config),
                stopped: false,
            }),
            changed: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Sending> {
        lock(&self.state)
    }

    /// Nothing is captured or sent after this, except what is under way.
    fn stop(&self) {
        self.lock().stopped = true;
        self.changed.notify_all();
    }

    /// The capture thread: encodes a frame whenever there is room for one.
    /// Reports when the streamed screen is elsewhere than at `screen`.
    fn capture(
        &self,
        source: &mut dyn VideoSource,
        media: &quinn::Connection,
        mut screen: ScreenInfo,
        moved: &mpsc::UnboundedSender<ScreenInfo>,
    ) -> Result<()> {
        let mut frame = 0;
        loop {
            let request = {
                let full = |s: &mut Sending| !s.stopped && !s.sender.ready_for_frame();
                let state = self.changed.wait_while(self.lock(), full);
                let state = state.unwrap_or_else(|e| e.into_inner());
                if state.stopped {
                    return Ok(());
                }
                state.sender.request(frame)
            };
            let next = source.next(&request)?;
            if let Some(now) = source.screen().filter(|now| *now != screen) {
                screen = now;
                let _ = moved.send(now);
            }
            let Some(next) = next else { continue };
            let encoded = EncodedFrame {
                frame,
                capture: next.captured.saturating_duration_since(self.start),
                reference: next.encoded.reference,
                data: next.encoded.data,
            };
            let max = media
                .max_datagram_size()
                .ok_or_else(|| Error::Video("the viewer takes no datagrams".into()))?;
            let now = self.start.elapsed();
            self.lock().sender.push(now, encoded, max)?;
            self.changed.notify_all();
            frame += 1;
        }
    }

    /// The sender thread: sends datagrams when they are due.
    fn send(&self, media: &quinn::Connection) -> Result<()> {
        let mut state = self.lock();
        while !state.stopped {
            let now = self.start.elapsed();
            let full = !state.sender.ready_for_frame();
            let next = state.sender.poll(now);
            if full && state.sender.ready_for_frame() {
                self.changed.notify_all();
            }
            state = match next {
                Next::Send(datagram) => {
                    drop(state);
                    let sent = media.send_datagram(datagram.into());
                    let mut state = self.lock();
                    match sent {
                        Ok(()) => {}
                        // The path MTU fell since the frame was cut.
                        Err(quinn::SendDatagramError::TooLarge) => state.sender.too_large(),
                        Err(quinn::SendDatagramError::ConnectionLost(e)) => return Err(e.into()),
                        Err(e) => return Err(Error::Video(e.to_string())),
                    }
                    state
                }
                Next::Wait(at) => {
                    let wait = at.saturating_sub(now);
                    if wait < SHORT_WAIT {
                        drop(state);
                        std::thread::sleep(wait);
                        self.lock()
                    } else {
                        let woken = self.changed.wait_timeout(state, wait);
                        woken.unwrap_or_else(|e| e.into_inner()).0
                    }
                }
                Next::Idle => {
                    let woken = self.changed.wait(state);
                    woken.unwrap_or_else(|e| e.into_inner())
                }
            };
        }
        Ok(())
    }
}

/// Stops the threads of a stream and removes its entry, also if the task is
/// dropped.
struct SourceEntry {
    inner: Arc<Inner>,
    id: u64,
    stream: Option<Arc<Streaming>>,
}

impl SourceEntry {
    fn update(&self, change: impl FnOnce(&mut Source)) {
        let mut st = self.inner.lock();
        if let Some(source) = st.sources.get_mut(&self.id) {
            change(source);
        }
        self.inner.refresh_viewed(&mut st);
    }
}

impl Drop for SourceEntry {
    fn drop(&mut self) {
        if let Some(stream) = &self.stream {
            stream.stop();
        }
        let mut st = self.inner.lock();
        st.sources.remove(&self.id);
        self.inner.refresh_viewed(&mut st);
        drop(st);
        self.inner.display_ended.notify_waiters();
    }
}

/// An open display with its screen, or the open camera.
type Opened = (StreamConfig, Option<ScreenInfo>, Box<dyn VideoSource>);

/// Names a virtual display to the OS: the same one for the same viewer and
/// slot.
fn display_key(viewer: DeviceId, slot: u32) -> u64 {
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    hash.update(&viewer.0);
    hash.update(&slot.to_be_bytes());
    let mut key = [0; 8];
    key.copy_from_slice(&hash.finish().as_ref()[..8]);
    u64::from_be_bytes(key)
}

/// The screen that a viewer means, who may have seen it before the screens were
/// arranged differently: the one at that place, else the only one of that size.
fn current_screen(screens: &[ScreenInfo], wanted: &ScreenInfo) -> Option<ScreenInfo> {
    let size = |s: &ScreenInfo| (s.width, s.height);
    let mut similar = screens.iter().filter(|s| size(s) == size(wanted));
    let there = screens.iter().find(|s| s.same_place(wanted));
    there
        .or_else(|| similar.next().filter(|_| similar.next().is_none()))
        .copied()
}

impl Inner {
    /// Checks a request and registers its stream, so that it counts and can
    /// be ended from here on. The request names the screen as it is now then.
    async fn admit(
        &self,
        peer: DeviceId,
        request: &mut DisplayRequest,
        cancel: oneshot::Sender<DisplayEnd>,
    ) -> Result<u64, DisplayReject> {
        // The viewer asks again after an end that this side may not know of.
        let replaced = self.once(|st| {
            let same = |s: &Source| s.peer == peer && s.slot == request.slot;
            st.end_sources(DisplayEnd::Stopped, same);
            !st.sources.values().any(same)
        });
        let replaced = timeout(self.timeouts.display_open, replaced).await;
        replaced.map_err(|_| DisplayReject::Failed)?;

        let mut st = self.lock();
        let able = match request.target {
            DisplayTarget::Virtual(_) => self.can_extend,
            DisplayTarget::Screen(_) => self.can_stream,
            DisplayTarget::Camera => self.can_share_camera,
        };
        if !able || st.closing {
            return Err(DisplayReject::Unsupported);
        }
        let needed = needed(&request.target);
        if !st.trust.get(peer).is_some_and(|p| p.allows(needed)) {
            return Err(DisplayReject::NotAllowed);
        }
        let of_peer = st.sources.values().filter(|s| s.peer == peer).count();
        if of_peer >= MAX_STREAMS_PER_PEER || st.sources.len() >= MAX_STREAMS {
            return Err(DisplayReject::TooMany);
        }
        let camera = |s: &Source| s.target == DisplayTarget::Camera;
        if request.target == DisplayTarget::Camera && st.sources.values().any(camera) {
            return Err(DisplayReject::TooMany);
        }
        match &mut request.target {
            DisplayTarget::Virtual(mode) if !mode.is_valid() => {
                return Err(DisplayReject::Unsupported);
            }
            DisplayTarget::Virtual(_) | DisplayTarget::Camera => {}
            DisplayTarget::Screen(screen) => {
                *screen =
                    current_screen(&st.local_screens, screen).ok_or(DisplayReject::NoSuchScreen)?;
            }
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let source = Source {
            peer,
            slot: request.slot,
            target: request.target,
            cancel: Some(cancel),
            stream: None,
            screen: None,
        };
        st.sources.insert(id, source);
        Ok(id)
    }

    /// Chooses the codec and opens the display, which may wait for the user.
    fn open_display(
        self: &Arc<Self>,
        peer: DeviceId,
        request: &DisplayRequest,
    ) -> JoinHandle<Result<Opened, DisplayReject>> {
        let inner = self.clone();
        let (target, key) = (request.target, display_key(peer, request.slot));
        let decoders = request.decoders.iter().take(MAX_DECODERS);
        let decoders: Vec<CodecCaps> = decoders.copied().collect();
        self.rt.spawn_blocking(move || {
            if target == DisplayTarget::Camera {
                return inner.open_camera(peer, &decoders);
            }
            let mut host = lock(&inner.display_host);
            let host = host.as_mut().ok_or(DisplayReject::Unsupported)?;
            let failed = |e: Error| {
                warn!(peer = %peer.short(), "cannot open a display: {e}");
                DisplayReject::Failed
            };
            let mode = match target {
                DisplayTarget::Virtual(mode) => mode,
                DisplayTarget::Screen(screen) => host.mode(&screen).map_err(failed)?,
                DisplayTarget::Camera => return Err(DisplayReject::Unsupported),
            };
            let config = stream_config(&host.encoders(), &decoders, mode)?;
            let (screen, source) = host.open(&target, &config, key).map_err(failed)?;
            Ok((config, Some(screen), source))
        })
    }

    /// Turns the camera on. Called on a blocking thread.
    fn open_camera(&self, peer: DeviceId, decoders: &[CodecCaps]) -> Result<Opened, DisplayReject> {
        let mut host = lock(&self.camera_host);
        let host = host.as_mut().ok_or(DisplayReject::Unsupported)?;
        let failed = |e: Error| {
            warn!(peer = %peer.short(), "cannot open the camera: {e}");
            match e {
                Error::Camera { problem, .. } => match problem {
                    CameraProblem::Busy => DisplayReject::CameraBusy,
                    CameraProblem::Blocked => DisplayReject::CameraBlocked,
                    CameraProblem::Other => DisplayReject::Failed,
                },
                _ => DisplayReject::Failed,
            }
        };
        let mode = host.mode().map_err(failed)?;
        let mode = mode.ok_or(DisplayReject::NoCamera)?;
        let mut config = stream_config(&host.encoders(), decoders, mode)?;
        config.max_bitrate_kbps = config.max_bitrate_kbps.min(MAX_CAMERA_KBPS);
        let source = host.open(&config).map_err(failed)?;
        Ok((config, None, source))
    }
}

fn stream_config(
    encoders: &[CodecCaps],
    decoders: &[CodecCaps],
    mode: DisplayMode,
) -> Result<StreamConfig, DisplayReject> {
    let common = negotiate(encoders, decoders, &mode);
    let (codec, chroma) = common.ok_or(DisplayReject::NoCommonCodec)?;
    Ok(StreamConfig {
        codec,
        chroma,
        mode,
        max_bitrate_kbps: default_bitrate_kbps(&mode, chroma),
    })
}

/// Dials the media connection of `stream` to where the session comes from.
pub(super) async fn dial_media(
    inner: &Inner,
    peer: DeviceId,
    addr: SocketAddr,
    stream: u32,
) -> Result<quinn::Connection> {
    let client = inner.media_client.clone();
    let connecting = inner.connect(client, addr)?;
    let dialed = timeout(inner.timeouts.handshake, async {
        let media = connecting.await?;
        expect_peer(&media, peer)?;
        let (mut send, _) = media.open_bi().await?;
        write_frame(&mut send, &MediaOpen { stream }).await?;
        Ok(media)
    });
    dialed.await?
}

/// Sends the last frame of a request stream.
pub(super) async fn last_reply<T: Serialize>(
    send: &mut quinn::SendStream,
    reply: T,
    limit: Duration,
) {
    let _ = send_frame(send, &reply, limit).await;
    let _ = send.finish();
}

/// Source side of one display request.
pub(super) async fn serve(
    inner: Arc<Inner>,
    peer: DeviceId,
    mut request: DisplayRequest,
    session: quinn::Connection,
    (mut send, mut recv): (quinn::SendStream, quinn::RecvStream),
) {
    let t = &inner.timeouts;
    let (cancel, cancelled) = oneshot::channel();
    let admitted = inner.admit(peer, &mut request, cancel).await;
    let mut entry = match admitted {
        Ok(id) => SourceEntry {
            inner: inner.clone(),
            id,
            stream: None,
        },
        Err(reason) => {
            info!(peer = %peer.short(), "display request rejected: {reason}");
            return last_reply(&mut send, DisplayReply::Rejected { reason }, t.handshake).await;
        }
    };
    // Whatever ends the stream from outside: this node, the viewer or the
    // loss of the session.
    let hang_up = async move {
        select! {
            reason = cancelled => Ok(reason.unwrap_or(DisplayEnd::Shutdown)),
            read = recv.read_chunk(1, true) => match read {
                Ok(None) | Err(quinn::ReadError::Reset(_)) => Ok(DisplayEnd::Stopped),
                Ok(Some(_)) => Err(Error::Protocol("data after the display request".into())),
                Err(e) => Err(e.into()),
            },
        }
    };
    tokio::pin!(hang_up);

    let mut opening = inner.open_display(peer, &request);
    let opened = select! {
        opened = &mut opening => opened,
        end = &mut hang_up => {
            entry.update(|s| s.cancel = None);
            let reason = end.unwrap_or(DisplayEnd::Failed);
            last_reply(&mut send, DisplayReply::Ended { reason }, t.handshake).await;
            // Opening cannot be interrupted. What it opens goes right away.
            return discard(opening.await).await;
        }
    };
    let opened = opened.unwrap_or_else(|e| {
        warn!(peer = %peer.short(), "cannot open a display: {e}");
        Err(DisplayReject::Failed)
    });
    let (config, screen, source) = match opened {
        Ok(opened) => opened,
        Err(reason) => {
            info!(peer = %peer.short(), "display request rejected: {reason}");
            return last_reply(&mut send, DisplayReply::Rejected { reason }, t.handshake).await;
        }
    };

    let stream = Arc::new(Streaming::new(config));
    entry.stream = Some(stream.clone());
    entry.update(|s| {
        s.stream = Some(stream.clone());
        s.screen = screen;
    });
    // On the wire a camera has a screen as well, of the size of its pictures.
    let screen = screen.unwrap_or(ScreenInfo {
        x: 0,
        y: 0,
        width: config.mode.width,
        height: config.mode.height,
        scale_milli: 1000,
        primary: false,
    });
    info!(peer = %peer.short(), stream = request.stream, ?config, "display started (source)");
    inner.emit(NodeEvent::DisplayStarted {
        id: peer,
        role: DisplayRole::Source,
        stream: request.stream,
        config,
        target: request.target,
    });
    let mut source = Some(source);
    let mut media = None;
    let mut threads = JoinSet::new();
    let end: Result<DisplayEnd> = async {
        let accepted = DisplayReply::Accepted { config, screen };
        send_frame(&mut send, &accepted, t.handshake).await?;
        let dialed = select! {
            dialed = dial_media(&inner, peer, session.remote_address(), request.stream) => dialed?,
            end = &mut hang_up => return end,
        };
        let media = media.insert(dialed);
        let (moved_tx, mut moved) = mpsc::unbounded_channel();
        if let Some(mut source) = source.take() {
            let (stream, media) = (stream.clone(), media.clone());
            spawn_thread(&mut threads, "wsf-capture", move || {
                stream.capture(&mut *source, &media, screen, &moved_tx)
            });
        }
        let (sending, out) = (stream.clone(), media.clone());
        spawn_thread(&mut threads, "wsf-send", move || sending.send(&out));
        let mut tick = tokio::time::interval(STATS_INTERVAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let reply = select! {
                end = &mut hang_up => return end,
                error = first_error(&mut threads) => {
                    return Err(error.unwrap_or_else(|| Error::Video("capture stopped".into())));
                }
                datagram = media.read_datagram() => {
                    match Feedback::decode(&datagram?) {
                        Ok(feedback) => {
                            let (now, rtt) = (stream.start.elapsed(), media.rtt());
                            stream.lock().sender.feedback(now, &feedback, rtt);
                            stream.changed.notify_all();
                        }
                        Err(e) => debug!(peer = %peer.short(), "dropping feedback: {e}"),
                    }
                    continue;
                }
                Some(screen) = moved.recv() => {
                    entry.update(|s| s.screen = Some(screen));
                    DisplayReply::Screen(screen)
                }
                _ = tick.tick() => DisplayReply::Stats(stream.lock().sender.stats()),
            };
            send_frame(&mut send, &reply, t.handshake).await?;
        }
    }
    .await;
    // The viewer ends a stream on both connections. The media connection may
    // be the first to say so.
    let end = match media
        .as_ref()
        .and_then(|m: &quinn::Connection| m.close_reason())
    {
        Some(quinn::ConnectionError::ApplicationClosed(c))
            if end.is_err() && c.error_code == close::DONE =>
        {
            Ok(DisplayEnd::Stopped)
        }
        _ => end,
    };

    // First nothing more is captured or sent, then the viewer hears why, then
    // this waits for the capture to be gone.
    stream.stop();
    entry.update(|s| s.cancel = None);
    let reason = *end.as_ref().unwrap_or(&DisplayEnd::Failed);
    last_reply(&mut send, DisplayReply::Ended { reason }, t.handshake).await;
    if let Some(media) = media {
        media.close(close::DONE, b"");
    }
    while threads.join_next().await.is_some() {}
    discard(source).await;
    drop(entry);
    let reason = match end {
        Ok(reason) => reason.to_string(),
        Err(e) => e.to_string(),
    };
    info!(peer = %peer.short(), stream = request.stream, "display ended (source): {reason}");
    inner.emit(NodeEvent::DisplayEnded {
        id: peer,
        role: DisplayRole::Source,
        stream: request.stream,
        target: request.target,
        reason,
    });
}
