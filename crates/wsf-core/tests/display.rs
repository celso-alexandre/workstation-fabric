//! Loopback integration tests for display streams: permissions, every way a
//! stream can end, loss, reconnection, and control through a picture. Capture,
//! codec and window are synthetic; everything binds 127.0.0.1.

mod support;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use support::*;
use tokio::sync::{Notify, broadcast};
use tokio::time::timeout;
use wsf_core::clip::Clip;
use wsf_core::kvm::{Captured, InjectEvent, Ownership};
use wsf_core::protocol::{
    ALPN_MEDIA, DisplayEnd, DisplayReject, DisplayReply, DisplayRequest, MediaOpen, ScreenInfo,
    StreamOpen, close, read_frame, write_frame,
};
use wsf_core::video::{
    CameraHost, CodecCaps, CountingPresenter, DisplayHost, DisplayMode, DisplayTarget,
    DisplayViewer, EncodeRequest, EncodedFrame, Presented, SourceFrame, StreamConfig,
    SyntheticHost, SyntheticViewer, VideoSink, VideoSource, VirtualCamera, VirtualCameraState,
};
use wsf_core::{
    CameraProblem, Capability, Clipboard, DeviceId, DisplayRole, DisplayState, DisplayStats,
    DisplayStatus, Error, Identity, Node, NodeEvent, Result,
};

/// Small pictures: the bitrate stays at the minimum of 5 Mbit/s.
const MODE: DisplayMode = DisplayMode {
    width: 320,
    height: 200,
    refresh_mhz: 60_000,
    scale_milli: 1000,
};
const VIRTUAL: DisplayTarget = DisplayTarget::Virtual(MODE);
/// What the test camera gives.
const CAMERA_MODE: DisplayMode = DisplayMode {
    width: 1920,
    height: 1080,
    refresh_mhz: 30_000,
    scale_milli: 1000,
};

/// The viewer's monitors: an ordinary one, and two small ones beside it that
/// show the peer's displays pixel for pixel.
fn monitor(n: usize) -> ScreenInfo {
    let small = ScreenInfo {
        x: 1920,
        width: 320,
        height: 200,
        primary: false,
        ..screen()
    };
    let monitors = [screen(), small, ScreenInfo { y: 200, ..small }];
    monitors[n]
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
enum Fault {
    #[default]
    None,
    Open,
    Next,
    Panic,
}

/// What the test adapters did, and what they shall do.
#[derive(Debug, Default)]
struct Log {
    opened: Mutex<Vec<(DisplayTarget, u64)>>,
    /// Captures and windows that exist now.
    captures: AtomicUsize,
    windows: AtomicUsize,
    shown: AtomicU32,
    undecodable: AtomicU32,
    fault: Mutex<Fault>,
    /// The window reports that it was closed.
    closed: Mutex<bool>,
    /// The window reports that it was closed on purpose, and whether for good.
    dismissed: Mutex<Option<bool>>,
    /// The source's `open` waits while this is true, like for a dialog.
    dialog: (Mutex<bool>, Condvar),
    /// Where the streamed screen moved.
    moved: Mutex<Option<ScreenInfo>>,
    /// How often a camera was turned on.
    cameras: AtomicUsize,
    /// The source has no camera.
    no_camera: Mutex<bool>,
    /// What is wrong with the source's camera.
    camera_problem: Mutex<Option<CameraProblem>>,
    /// Why the virtual camera cannot be opened.
    no_virtual_camera: Mutex<Option<&'static str>>,
    /// Notified after every change of the above and every captured frame.
    changed: Notify,
}

impl Log {
    fn shown(&self) -> u32 {
        self.shown.load(Ordering::SeqCst)
    }

    fn keys(&self) -> Vec<u64> {
        self.opened.lock().unwrap().iter().map(|o| o.1).collect()
    }

    /// Waits until `done` holds, which is checked after every change, and
    /// regularly for the state of a node, which has no event.
    async fn until(&self, what: &str, done: impl Fn() -> bool) {
        let waited = timeout(WAIT, async {
            while !done() {
                let pause = Duration::from_millis(20);
                let _ = timeout(pause, self.changed.notified()).await;
            }
        });
        if waited.await.is_err() {
            panic!("timed out waiting for {what}: {self:#?}");
        }
    }

    fn set_dialog(&self, open: bool) {
        *self.dialog.0.lock().unwrap() = open;
        self.dialog.1.notify_all();
    }

    fn count(&self, counter: &AtomicUsize, up: bool) {
        if up {
            counter.fetch_add(1, Ordering::SeqCst);
        } else {
            counter.fetch_sub(1, Ordering::SeqCst);
        }
        self.changed.notify_waiters();
    }
}

struct Host(Arc<Log>);

impl DisplayHost for Host {
    fn encoders(&self) -> Vec<CodecCaps> {
        SyntheticHost::default().encoders()
    }

    fn can_extend(&self) -> bool {
        true
    }

    fn mode(&self, _: &ScreenInfo) -> Result<DisplayMode> {
        Ok(MODE)
    }

    fn open(
        &mut self,
        target: &DisplayTarget,
        config: &StreamConfig,
        key: u64,
    ) -> Result<(ScreenInfo, Box<dyn VideoSource>)> {
        self.0.opened.lock().unwrap().push((*target, key));
        self.0.changed.notify_waiters();
        let (open, closed) = &self.0.dialog;
        drop(closed.wait_while(open.lock().unwrap(), |open| *open));
        if *self.0.fault.lock().unwrap() == Fault::Open {
            return Err(Error::Video("no display".into()));
        }
        let (screen, inner) = SyntheticHost::default().open(target, config, key)?;
        self.0.count(&self.0.captures, true);
        let log = self.0.clone();
        Ok((screen, Box::new(Capture { inner, log })))
    }
}

struct Camera(Arc<Log>);

impl CameraHost for Camera {
    fn encoders(&self) -> Vec<CodecCaps> {
        SyntheticHost::default().encoders()
    }

    fn mode(&self) -> Result<Option<DisplayMode>> {
        Ok((!*self.0.no_camera.lock().unwrap()).then_some(CAMERA_MODE))
    }

    fn open(&mut self, config: &StreamConfig) -> Result<Box<dyn VideoSource>> {
        if let Some(problem) = *self.0.camera_problem.lock().unwrap() {
            let why = "only for the log there".into();
            return Err(Error::Camera { problem, why });
        }
        let target = DisplayTarget::Virtual(config.mode);
        let (_, inner) = SyntheticHost::default().open(&target, config, 0)?;
        self.0.count(&self.0.cameras, true);
        self.0.count(&self.0.captures, true);
        let log = self.0.clone();
        Ok(Box::new(Capture { inner, log }))
    }
}

struct Capture {
    inner: Box<dyn VideoSource>,
    log: Arc<Log>,
}

impl VideoSource for Capture {
    fn next(&mut self, request: &EncodeRequest) -> Result<Option<SourceFrame>> {
        // Not in the `match`: it would hold the lock while the next picture is
        // waited for, and two captures share it.
        let fault = *self.log.fault.lock().unwrap();
        match fault {
            Fault::Next => return Err(Error::Video("capture lost".into())),
            Fault::Panic => {}
            Fault::None | Fault::Open => return self.inner.next(request),
        }
        panic!("a bug in an adapter (expected by this test)");
    }

    fn screen(&self) -> Option<ScreenInfo> {
        *self.log.moved.lock().unwrap()
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.log.count(&self.log.captures, false);
    }
}

struct Viewer(Arc<Log>);

impl DisplayViewer for Viewer {
    fn decoders(&self) -> Vec<CodecCaps> {
        SyntheticViewer::default().decoders()
    }

    fn open(
        &self,
        config: &StreamConfig,
        monitor: &ScreenInfo,
        title: &str,
    ) -> Result<Box<dyn VideoSink>> {
        let presenter = CountingPresenter::default();
        let inner = SyntheticViewer { presenter }.open(config, monitor, title)?;
        self.0.count(&self.0.windows, true);
        let log = self.0.clone();
        Ok(Box::new(Window { inner, log }))
    }
}

impl VirtualCamera for Viewer {
    fn state(&self) -> VirtualCameraState {
        VirtualCameraState::Ready
    }

    fn check(&self) -> Result<()> {
        let problem = *self.0.no_virtual_camera.lock().unwrap();
        problem.map_or(Ok(()), |why| Err(Error::camera(why)))
    }

    fn decoders(&self) -> Vec<CodecCaps> {
        SyntheticViewer::default().decoders()
    }

    fn open(&self, config: &StreamConfig) -> Result<Box<dyn VideoSink>> {
        DisplayViewer::open(self, config, &screen(), "")
    }
}

struct Window {
    inner: Box<dyn VideoSink>,
    log: Arc<Log>,
}

impl VideoSink for Window {
    fn decode(&mut self, frame: &EncodedFrame) -> Result<bool> {
        let decoded = self.inner.decode(frame);
        if decoded.is_err() {
            self.log.undecodable.fetch_add(1, Ordering::SeqCst);
        }
        decoded
    }

    fn present(&mut self) -> Result<Presented> {
        if *self.log.closed.lock().unwrap() {
            return Ok(Presented::Closed);
        }
        if let Some(forget) = *self.log.dismissed.lock().unwrap() {
            return Ok(Presented::Dismissed { forget });
        }
        self.log.shown.fetch_add(1, Ordering::SeqCst);
        self.log.changed.notify_waiters();
        self.inner.present()
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.log.count(&self.log.windows, false);
    }
}

/// A viewer that dials a source, connected.
struct Pair {
    viewer: Node,
    viewer_home: PathBuf,
    source: Node,
    log: Arc<Log>,
    recorder: Arc<Recorder>,
}

async fn start_viewer(
    home: PathBuf,
    trusted: &[DeviceId],
    dial: &[SocketAddr],
    log: &Arc<Log>,
) -> Node {
    trusted.iter().for_each(|id| trust(&home, *id));
    let mut cfg = config(home, localhost(), "viewer");
    cfg.manual_addrs = dial.to_vec();
    cfg.display_viewer = Some(Box::new(Viewer(log.clone())));
    cfg.virtual_camera = Some(Box::new(Viewer(log.clone())));
    let node = Node::start(cfg).await.unwrap();
    node.set_local_screens((0..3).map(monitor).collect());
    node
}

async fn start_source(home: PathBuf, trusted: DeviceId, log: &Arc<Log>) -> (Node, Arc<Recorder>) {
    trust(&home, trusted);
    let recorder = Arc::new(Recorder::default());
    let mut cfg = config(home, localhost(), "source");
    cfg.display_host = Some(Box::new(Host(log.clone())));
    cfg.camera_host = Some(Box::new(Camera(log.clone())));
    cfg.injector = Some(Box::new(RecordingInjector(recorder.clone())));
    let node = Node::start(cfg).await.unwrap();
    node.set_local_screens(vec![screen()]);
    (node, recorder)
}

impl Pair {
    /// `allow`: what the source lets the viewer do.
    async fn new(allow: &[Capability]) -> Pair {
        Pair::through(allow, None).await.0
    }

    /// With an impaired network between them.
    async fn impaired(allow: &[Capability]) -> (Pair, NetSim) {
        let (pair, sim) = Pair::through(allow, Some(())).await;
        (pair, sim.unwrap())
    }

    async fn through(allow: &[Capability], impaired: Option<()>) -> (Pair, Option<NetSim>) {
        let (viewer_home, viewer_id) = new_home("viewer");
        let (source_home, source_id) = new_home("source");
        let log = Arc::new(Log::default());
        let (source, recorder) = start_source(source_home, viewer_id, &log).await;
        let sim = match impaired {
            Some(()) => Some(NetSim::start(source.local_addr()).await),
            None => None,
        };
        let addr = sim.as_ref().map_or(source.local_addr(), |s| s.addr);
        let viewer = start_viewer(viewer_home.clone(), &[source_id], &[addr], &log).await;
        ready(&viewer, source_id).await;
        for what in allow {
            source.set_allow(viewer_id, *what, true).unwrap();
        }
        let pair = Pair {
            viewer,
            viewer_home,
            source,
            log,
            recorder,
        };
        (pair, sim)
    }

    async fn until(&self, what: &str, done: impl Fn() -> bool) {
        self.log.until(what, done).await;
    }

    /// Waits for `more` frames on the screen.
    async fn frames(&self, more: u32) {
        let goal = self.log.shown() + more;
        self.until("frames", || self.log.shown() >= goal).await;
    }

    fn view(&self, n: usize) {
        let source = self.source.id();
        self.viewer.view(source, monitor(n), VIRTUAL).unwrap();
    }

    /// Shows a virtual display of the source on monitor 1.
    async fn showing(&self) {
        self.view(1);
        self.frames(3).await;
    }

    async fn stop(self) {
        self.viewer.shutdown().await;
        self.source.shutdown().await;
    }
}

fn only(displays: Vec<DisplayStatus>) -> DisplayStatus {
    let [status] = displays.try_into().expect("one display");
    status
}

/// Waits for the next stream of `node` to end and returns the reason.
async fn ended(events: &mut broadcast::Receiver<NodeEvent>) -> String {
    let event = wait_for(events, "end of a display", |e| {
        matches!(e, NodeEvent::DisplayEnded { .. })
    });
    match event.await {
        NodeEvent::DisplayEnded { reason, .. } => reason,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_display_is_shown_until_it_is_taken_away() {
    let pair = Pair::new(&[Capability::Extend]).await;
    let (mut ev, mut es) = (pair.viewer.subscribe(), pair.source.subscribe());
    pair.view(1);
    for (events, peer, role) in [
        (&mut ev, pair.source.id(), DisplayRole::Viewer),
        (&mut es, pair.viewer.id(), DisplayRole::Source),
    ] {
        let started = wait_for(events, "start", |e| {
            matches!(e, NodeEvent::DisplayStarted { .. })
        });
        let NodeEvent::DisplayStarted {
            id,
            role: r,
            config,
            target,
            ..
        } = started.await
        else {
            unreachable!()
        };
        assert_eq!((id, r), (peer, role));
        assert_eq!((config.mode, target), (MODE, VIRTUAL));
    }
    // Until the source's first statistics with frames are here as well.
    pair.until("statistics on both sides", || {
        let viewer = pair.viewer.displays().pop().and_then(|d| d.stats);
        let source = pair.source.displays().pop().and_then(|d| d.stats);
        let (Some(DisplayStats::Viewer(viewer)), Some(DisplayStats::Source(source))) =
            (viewer, source)
        else {
            return false;
        };
        viewer.measured.shown > 0 && viewer.measured.source.frames > 0 && source.frames > 0
    })
    .await;
    let (viewer, source) = (only(pair.viewer.displays()), only(pair.source.displays()));
    assert_eq!(viewer.state, DisplayState::Running);
    assert_eq!(viewer.screen, Some(monitor(1)));
    assert_eq!(
        (source.peer, source.role),
        (pair.viewer.id(), DisplayRole::Source)
    );

    pair.viewer.unview(&monitor(1)).unwrap();
    assert_eq!(ended(&mut ev).await, "stopped");
    assert_eq!(pair.log.windows.load(Ordering::SeqCst), 0);
    assert!(pair.viewer.displays().is_empty());
    assert_eq!(ended(&mut es).await, "stopped by the viewer");
    assert_eq!(pair.log.captures.load(Ordering::SeqCst), 0);
    assert!(pair.source.displays().is_empty());
    assert!(pair.viewer.unview(&monitor(1)).is_err(), "nothing is there");
    pair.stop().await;
}

#[tokio::test]
async fn viewing_and_extending_are_granted_separately() {
    let pair = Pair::new(&[Capability::Control]).await;
    let existing = DisplayTarget::Screen(screen());
    for (granted, refused, target, other) in [
        (Capability::View, Capability::Extend, existing, VIRTUAL),
        (Capability::Extend, Capability::View, VIRTUAL, existing),
    ] {
        let (viewer, source) = (pair.viewer.id(), pair.source.id());
        pair.source.set_allow(viewer, granted, true).unwrap();
        pair.source.set_allow(viewer, refused, false).unwrap();
        let mut ev = pair.viewer.subscribe();
        pair.viewer.view(source, monitor(1), other).unwrap();
        assert_eq!(ended(&mut ev).await, "refused: not allowed");
        assert_eq!(pair.log.opened.lock().unwrap().len(), 0);
        pair.viewer.view(source, monitor(1), target).unwrap();
        pair.frames(3).await;
        // Granted while the request keeps being repeated: it starts by itself.
        pair.viewer.unview(&monitor(1)).unwrap();
        pair.viewer.view(source, monitor(2), other).unwrap();
        assert_eq!(ended(&mut ev).await, "stopped");
        assert_eq!(ended(&mut ev).await, "refused: not allowed");
        pair.source.set_allow(viewer, refused, true).unwrap();
        pair.frames(3).await;
        pair.viewer.unview(&monitor(2)).unwrap();
        assert_eq!(ended(&mut ev).await, "stopped");
        pair.log.opened.lock().unwrap().clear();
    }
    pair.stop().await;
}

#[tokio::test]
async fn withdrawing_a_permission_ends_only_its_streams() {
    let pair = Pair::new(&[Capability::View, Capability::Extend]).await;
    let (viewer, source) = (pair.viewer.id(), pair.source.id());
    let existing = DisplayTarget::Screen(screen());
    pair.view(1);
    pair.viewer.view(source, monitor(2), existing).unwrap();
    pair.until("both", || pair.log.windows.load(Ordering::SeqCst) == 2)
        .await;
    pair.frames(3).await;
    let (mut ev, mut es) = (pair.viewer.subscribe(), pair.source.subscribe());
    pair.source
        .set_allow(viewer, Capability::Extend, false)
        .unwrap();
    assert_eq!(ended(&mut es).await, "permission withdrawn");
    assert_eq!(pair.log.captures.load(Ordering::SeqCst), 1);
    assert_eq!(only(pair.source.displays()).target, existing);
    assert_eq!(ended(&mut ev).await, "ended by peer: permission withdrawn");
    assert_eq!(pair.log.windows.load(Ordering::SeqCst), 1);
    pair.frames(3).await;
    pair.source
        .set_allow(viewer, Capability::View, false)
        .unwrap();
    assert_eq!(ended(&mut es).await, "permission withdrawn");
    assert_eq!(pair.log.captures.load(Ordering::SeqCst), 0);
    pair.stop().await;
}

#[tokio::test]
async fn unpairing_on_either_side_ends_the_stream() {
    for by_source in [true, false] {
        let pair = Pair::new(&[Capability::Extend]).await;
        pair.showing().await;
        let (mut ev, mut es) = (pair.viewer.subscribe(), pair.source.subscribe());
        if by_source {
            pair.source.unpair(pair.viewer.id()).await.unwrap();
            assert_eq!(ended(&mut es).await, "unpaired");
            // The reason or the end of the session, whichever arrives first.
            ended(&mut ev).await;
        } else {
            pair.viewer.unpair(pair.source.id()).await.unwrap();
            assert_eq!(ended(&mut ev).await, "unpaired");
            ended(&mut es).await;
        }
        assert_eq!(pair.log.captures.load(Ordering::SeqCst), 0);
        assert_eq!(pair.log.windows.load(Ordering::SeqCst), 0);
        pair.until("the assignment is gone on both sides", || {
            pair.viewer.displays().is_empty() && pair.viewer.peers().is_empty()
        })
        .await;
        pair.stop().await;
    }
}

#[tokio::test]
async fn shutting_down_either_side_ends_the_stream() {
    let pair = Pair::new(&[Capability::Extend]).await;
    pair.showing().await;
    let mut ev = pair.viewer.subscribe();
    pair.source.shutdown().await;
    assert_eq!(pair.log.captures.load(Ordering::SeqCst), 0);
    ended(&mut ev).await;
    assert_eq!(pair.log.windows.load(Ordering::SeqCst), 0);
    pair.viewer.shutdown().await;

    let pair = Pair::new(&[Capability::Extend]).await;
    pair.showing().await;
    let mut es = pair.source.subscribe();
    pair.viewer.shutdown().await;
    assert_eq!(pair.log.windows.load(Ordering::SeqCst), 0);
    ended(&mut es).await;
    assert_eq!(pair.log.captures.load(Ordering::SeqCst), 0);
    // The assignment is stored: a restarted viewer shows the same display.
    let Pair {
        viewer_home,
        source,
        log,
        recorder,
        ..
    } = pair;
    let dial = [source.local_addr()];
    let viewer = start_viewer(viewer_home.clone(), &[source.id()], &dial, &log).await;
    source
        .set_allow(viewer.id(), Capability::Extend, true)
        .unwrap();
    let pair = Pair {
        viewer,
        viewer_home,
        source,
        log,
        recorder,
    };
    pair.frames(3).await;
    let keys = pair.log.keys();
    assert!(
        keys.len() >= 2 && keys.iter().all(|k| *k == keys[0]),
        "{keys:?}"
    );
    pair.stop().await;
}

/// Without a shutdown, as when the program fails elsewhere.
#[tokio::test]
async fn dropping_a_node_ends_its_streams() {
    let Pair {
        viewer,
        source,
        log,
        ..
    } = {
        let pair = Pair::new(&[Capability::Extend]).await;
        pair.showing().await;
        pair
    };
    drop(source);
    log.until("capture gone", || log.captures.load(Ordering::SeqCst) == 0)
        .await;
    drop(viewer);
    log.until("window gone", || log.windows.load(Ordering::SeqCst) == 0)
        .await;
}

/// The dialog or the creation of a display takes a while, and the request is
/// not wanted any more by then.
#[tokio::test]
async fn an_end_while_the_source_still_opens_the_display() {
    for by_source in [true, false] {
        let pair = Pair::new(&[Capability::Extend]).await;
        let (mut ev, mut es) = (pair.viewer.subscribe(), pair.source.subscribe());
        pair.log.set_dialog(true);
        pair.view(1);
        pair.until("request", || !pair.log.keys().is_empty()).await;
        if by_source {
            let (viewer, extend) = (pair.viewer.id(), Capability::Extend);
            pair.source.set_allow(viewer, extend, false).unwrap();
            // The viewer does not wait for the dialog.
            assert_eq!(ended(&mut ev).await, "ended by peer: permission withdrawn");
        } else {
            pair.viewer.unview(&monitor(1)).unwrap();
        }
        pair.until("the source noticed", || {
            let displays = pair.source.displays();
            displays.iter().any(|d| d.state == DisplayState::Ending)
        })
        .await;
        pair.log.set_dialog(false);
        pair.until("no display is left", || pair.source.displays().is_empty())
            .await;
        assert_eq!(pair.log.captures.load(Ordering::SeqCst), 0);
        while let Ok(event) = es.try_recv() {
            let started = matches!(event, NodeEvent::DisplayStarted { .. });
            assert!(!started, "never started: {event:?}");
        }
        pair.stop().await;
    }
}

#[tokio::test]
async fn packet_loss_does_not_reach_the_decoder() {
    let (pair, sim) = Pair::impaired(&[Capability::Extend]).await;
    sim.set_loss(2);
    pair.view(1);
    // A number of losses, not of frames: a slow machine shows fewer frames in
    // the same time, but each loss is what the test is about.
    pair.until("ten dropped packets", || sim.dropped() >= 10)
        .await;
    pair.frames(10).await;
    assert_eq!(pair.log.undecodable.load(Ordering::SeqCst), 0);
    sim.set_loss(0);
    pair.stop().await;
}

#[tokio::test]
async fn after_an_outage_the_same_display_comes_back() {
    let (pair, sim) = Pair::impaired(&[Capability::Extend]).await;
    pair.showing().await;
    let (mut ev, mut es) = (pair.viewer.subscribe(), pair.source.subscribe());
    sim.set_blackhole(true);
    ended(&mut ev).await;
    assert_eq!(pair.log.windows.load(Ordering::SeqCst), 0);
    // The source hears nothing, so its side ends with the session.
    ended(&mut es).await;
    assert_eq!(pair.log.captures.load(Ordering::SeqCst), 0);
    sim.set_blackhole(false);
    pair.frames(10).await;
    let keys = pair.log.keys();
    assert!(
        keys.len() >= 2 && keys.iter().all(|k| *k == keys[0]),
        "{keys:?}"
    );
    pair.stop().await;
}

#[tokio::test]
async fn two_displays_of_one_peer_on_two_monitors() {
    let pair = Pair::new(&[Capability::Extend]).await;
    pair.view(1);
    pair.view(2);
    let shown = |n: usize| {
        let displays = pair.viewer.displays();
        let found = displays.iter().find(|d| d.screen == Some(monitor(n)));
        match found.and_then(|d| d.stats.as_ref()) {
            Some(DisplayStats::Viewer(stats)) => stats.measured.shown,
            _ => 0,
        }
    };
    pair.until("frames on both", || shown(1) >= 10 && shown(2) >= 10)
        .await;
    let keys = pair.log.keys();
    assert_eq!(keys.len(), 2);
    assert_ne!(keys[0], keys[1], "two virtual displays");
    // One of them ends, the other goes on.
    let mut es = pair.source.subscribe();
    pair.viewer.unview(&monitor(1)).unwrap();
    ended(&mut es).await;
    let before = shown(2);
    pair.until("the other one goes on", || shown(2) >= before + 10)
        .await;
    pair.stop().await;
}

/// Control goes over the session, the pictures over their own connection
/// (D24): neither the video nor its losses may stop input.
#[tokio::test]
async fn control_works_beside_a_stream_under_loss() {
    let (pair, sim) = Pair::impaired(&[Capability::Extend, Capability::Control]).await;
    pair.showing().await;
    sim.set_loss(2);
    let mut capture = FakeCapture::attach(&pair.viewer);
    let mut ev = pair.viewer.subscribe();
    pair.viewer.control(pair.source.id()).unwrap();
    wait_for(&mut ev, "control", is_control_started(pair.source.id())).await;
    let moves = || {
        let events = pair.recorder.events();
        let moves = events
            .iter()
            .filter(|e| matches!(e, InjectEvent::MoveTo { .. }));
        moves.count()
    };
    // One motion per frame, back and forth around the centre, until many
    // arrived. Two percent are lost, and more where the machine is busy.
    let mut sent = 0;
    while moves() < 130 {
        assert!(sent < 300, "{} of {sent} motions arrived", moves());
        let step = if sent % 2 == 0 { 5 } else { -5 };
        capture.motion(1920 + 160 + step, 100);
        sent += 1;
        pair.frames(1).await;
    }
    let source = pair.source.id();
    assert!(
        matches!(pair.viewer.ownership(), Ownership::Controlling { peer, .. } if peer == source)
    );
    while let Ok(event) = ev.try_recv() {
        let lost = matches!(
            event,
            NodeEvent::ControlEnded { .. } | NodeEvent::DisplayEnded { .. }
        );
        assert!(!lost, "{event:?}");
    }
    sim.set_loss(0);
    pair.stop().await;
}

#[tokio::test]
async fn the_pointer_controls_the_peer_through_the_picture() {
    let pair = Pair::new(&[Capability::Extend, Capability::Control]).await;
    pair.showing().await;
    let mut capture = FakeCapture::attach(&pair.viewer);
    let mut ev = pair.viewer.subscribe();
    let source = pair.source.id();
    assert!(!capture.motion(1900, 50), "ordinary monitor");
    capture.motion(1950, 40);
    wait_for(&mut ev, "control", is_control_started(source)).await;
    let moved_to = |x, y| {
        pair.recorder.wait_for("pointer", move |e| {
            e.last() == Some(&InjectEvent::MoveTo { x, y })
        })
    };
    moved_to(30, 40).await;
    // Parked in the middle of the picture; from there one to one.
    assert_eq!(capture.warps.lock().unwrap()[..], [(2080, 100)]);
    assert!(capture.motion(2080 + 12, 100 - 5), "swallowed");
    moved_to(42, 35).await;
    // The remote screen moves in the peer's arrangement.
    let remote = ScreenInfo {
        x: 1000,
        y: 500,
        ..monitor(1)
    };
    *pair.log.moved.lock().unwrap() = Some(remote);
    moved_to(1042, 535).await;
    // Over the left border and 3 further.
    capture.motion(2080 - 45, 100);
    let end = wait_for(&mut ev, "return", is_control_ended(source)).await;
    assert_eq!(ended_reason(&end), "returned");
    assert_eq!(capture.warps.lock().unwrap()[1..], [(1917, 35)]);
    assert!(!pair.viewer.suppression().active());
    assert_eq!(pair.viewer.ownership(), Ownership::Local);
    // And in again.
    capture.motion(1920, 0);
    wait_for(&mut ev, "control", is_control_started(source)).await;
    moved_to(1000, 500).await;
    pair.stop().await;
}

/// Two peers on two monitors next to each other: the pointer moves from one to
/// the other, although the first episode is still ending when it gets there.
#[tokio::test]
async fn control_moves_on_to_the_peer_on_the_next_monitor() {
    let log = Arc::new(Log::default());
    let (viewer_home, viewer_id) = new_home("viewer");
    let (first, _) = start_source(new_home("first").0, viewer_id, &log).await;
    let (second, recorder) = start_source(new_home("second").0, viewer_id, &log).await;
    let (ids, addrs) = (
        [first.id(), second.id()],
        [first.local_addr(), second.local_addr()],
    );
    let viewer = start_viewer(viewer_home, &ids, &addrs, &log).await;
    for (node, n) in [(&first, 1), (&second, 2)] {
        ready(&viewer, node.id()).await;
        for what in [Capability::Extend, Capability::Control] {
            node.set_allow(viewer_id, what, true).unwrap();
        }
        viewer.view(node.id(), monitor(n), VIRTUAL).unwrap();
    }
    // A picture takes the pointer from its first frame on.
    log.until("both pictures", || {
        let displays = viewer.displays();
        displays.iter().all(|d| match &d.stats {
            Some(DisplayStats::Viewer(stats)) => stats.measured.shown > 0,
            _ => false,
        })
    })
    .await;

    let (hook, captured) = tokio::sync::mpsc::channel(1024);
    viewer.attach_capture(captured, |_, _| {});
    let motion = |x, y, suppressed| {
        let event = Captured::Motion { x, y, suppressed };
        hook.try_send(event).unwrap();
    };
    let mut events = viewer.subscribe();
    let mut mouse = tokio::time::interval(Duration::from_millis(5));
    let controlling = |id| viewer.ownership().peer() == Some(id);
    let moved = timeout(WAIT, async {
        motion(1950, 190, false);
        wait_for(&mut events, "first", is_control_started(first.id())).await;
        // 15 down from the parking point is 5 into the lower picture. The
        // next motion comes before anything else can run.
        motion(2080, 115, true);
        while !controlling(second.id()) {
            motion(1950, 205, false);
            mouse.tick().await;
        }
        wait_for(&mut events, "second", is_control_started(second.id())).await;
    });
    moved.await.expect("control did not move on");
    recorder
        .wait_for("entry on the second peer", |e| {
            e.contains(&InjectEvent::MoveTo { x: 30, y: 5 })
        })
        .await;
    for node in [viewer, first, second] {
        node.shutdown().await;
    }
}

/// The cursor leaves the picture while input is still swallowed: a motion in
/// between would start from the middle of the picture and take control again.
#[tokio::test]
async fn the_cursor_leaves_the_picture_before_input_is_local_again() {
    let pair = Pair::new(&[Capability::Extend, Capability::Control]).await;
    pair.showing().await;
    let (tx, rx) = tokio::sync::mpsc::channel(16);
    let lease = pair.viewer.suppression();
    let warps = Arc::new(Mutex::new(Vec::new()));
    let (seen, swallowed) = (warps.clone(), lease.clone());
    pair.viewer.attach_capture(rx, move |x, y| {
        seen.lock().unwrap().push((x, y, swallowed.active()));
    });
    let mut ev = pair.viewer.subscribe();
    let motion = |x, y, suppressed| Captured::Motion { x, y, suppressed };
    tx.send(motion(1921, 40, false)).await.unwrap();
    wait_for(&mut ev, "control", is_control_started(pair.source.id())).await;
    tx.send(motion(2080 - 11, 100, true)).await.unwrap();
    wait_for(&mut ev, "return", is_control_ended(pair.source.id())).await;
    assert_eq!(warps.lock().unwrap()[1..], [(1910, 40, true)]);
    assert!(!lease.active());
    pair.stop().await;
}

/// Whatever takes the picture away gives local input back, and the peer
/// releases what was held.
#[tokio::test]
async fn losing_the_picture_gives_local_input_back() {
    let ends: [fn(&Pair); 4] = [
        |p| p.viewer.unview(&monitor(1)).unwrap(),
        |p| p.viewer.set_local_screens(vec![monitor(0)]),
        |p| *p.log.fault.lock().unwrap() = Fault::Next,
        |p| {
            let (viewer, extend) = (p.viewer.id(), Capability::Extend);
            p.source.set_allow(viewer, extend, false).unwrap();
        },
    ];
    for end in ends {
        let pair = Pair::new(&[Capability::Extend, Capability::Control]).await;
        pair.showing().await;
        let mut capture = FakeCapture::attach(&pair.viewer);
        let mut ev = pair.viewer.subscribe();
        capture.motion(1950, 40);
        wait_for(&mut ev, "control", is_control_started(pair.source.id())).await;
        capture.key(0x04, true);
        let key = |down| InjectEvent::Key { usage: 0x04, down };
        pair.recorder
            .wait_for("key", |_| pair.recorder.actions() == [key(true)])
            .await;
        end(&pair);
        let event = wait_for(&mut ev, "end", is_control_ended(pair.source.id())).await;
        assert_eq!(ended_reason(&event), "display closed");
        assert!(!pair.viewer.suppression().active());
        assert_eq!(capture.warps.lock().unwrap()[1..], [(1950, 40)]);
        pair.recorder
            .wait_for("release", |_| {
                pair.recorder.actions() == [key(true), key(false)]
            })
            .await;
        ended(&mut ev).await;
        assert_eq!(pair.log.windows.load(Ordering::SeqCst), 0);
        pair.stop().await;
    }
}

#[tokio::test]
async fn a_display_whose_window_is_closed_on_purpose_stays_closed() {
    let pair = Pair::new(&[Capability::Extend]).await;
    // Closed by the desktop, which is also what the end of its session looks like: the
    // assignment is still there for the next start. Closed with the bar it is forgotten.
    for forget in [false, true] {
        pair.showing().await;
        let mut ev = pair.viewer.subscribe();
        *pair.log.dismissed.lock().unwrap() = Some(forget);
        assert_eq!(ended(&mut ev).await, "the window was closed");
        pair.until("the closed display is over", || {
            pair.viewer.displays().is_empty()
        })
        .await;
        *pair.log.dismissed.lock().unwrap() = None;
        assert_eq!(pair.viewer.unview(&monitor(1)).is_err(), forget);
    }
    pair.showing().await;
    pair.stop().await;
}

#[tokio::test]
async fn failing_adapters_end_the_stream_and_it_is_tried_again() {
    let pair = Pair::new(&[Capability::Extend]).await;
    pair.showing().await;
    let (mut ev, mut es) = (pair.viewer.subscribe(), pair.source.subscribe());
    for (fault, reason) in [
        (Fault::Next, "capture lost"),
        (Fault::Panic, "thread wsf-capture panicked"),
    ] {
        *pair.log.fault.lock().unwrap() = fault;
        let source = ended(&mut es).await;
        assert!(source.contains(reason), "{source}");
        assert_eq!(pair.log.captures.load(Ordering::SeqCst), 0);
        assert_eq!(ended(&mut ev).await, "ended by peer: failed");
        assert_eq!(pair.log.windows.load(Ordering::SeqCst), 0);
        *pair.log.fault.lock().unwrap() = Fault::None;
        pair.frames(3).await;
        (ev, es) = (pair.viewer.subscribe(), pair.source.subscribe());
    }
    // The user closes the window.
    *pair.log.closed.lock().unwrap() = true;
    assert_eq!(ended(&mut ev).await, "the window was closed");
    assert_eq!(ended(&mut es).await, "stopped by the viewer");
    assert_eq!(pair.log.captures.load(Ordering::SeqCst), 0);
    *pair.log.closed.lock().unwrap() = false;
    pair.frames(3).await;

    // A failure that repeats is reported once.
    ev = pair.viewer.subscribe();
    *pair.log.fault.lock().unwrap() = Fault::Open;
    let source = pair.source.id();
    pair.viewer.view(source, monitor(1), VIRTUAL).unwrap();
    assert_eq!(ended(&mut ev).await, "replaced");
    assert_eq!(ended(&mut ev).await, "refused: failed");
    let opened = || pair.log.keys().len();
    let tries = opened() + 3;
    pair.until("repeated requests", || opened() >= tries).await;
    while let Ok(event) = ev.try_recv() {
        let ended = matches!(event, NodeEvent::DisplayEnded { .. });
        assert!(!ended, "reported again: {event:?}");
    }
    pair.stop().await;
}

#[tokio::test]
async fn a_camera_is_used_until_it_is_stopped_and_never_starts_by_itself() {
    let pair = Pair::new(&[Capability::Camera]).await;
    let source = pair.source.id();
    let camera = DisplayTarget::Camera;
    assert!(pair.viewer.view(source, monitor(1), camera).is_err());
    let (mut ev, mut es) = (pair.viewer.subscribe(), pair.source.subscribe());
    pair.viewer.use_camera(source).unwrap();
    pair.frames(3).await;
    for node in [&pair.viewer, &pair.source] {
        let status = only(node.displays());
        assert_eq!((status.target, status.screen), (camera, None));
        assert_eq!(status.state, DisplayState::Running);
        let config = status.config.unwrap();
        assert_eq!((config.mode, config.max_bitrate_kbps), (CAMERA_MODE, 8_000));
    }
    pair.viewer.stop_camera().unwrap();
    assert_eq!(ended(&mut ev).await, "stopped");
    assert_eq!(pair.log.windows.load(Ordering::SeqCst), 0);
    assert_eq!(ended(&mut es).await, "stopped by the viewer");
    assert_eq!(pair.log.captures.load(Ordering::SeqCst), 0);
    assert!(pair.viewer.stop_camera().is_err(), "nothing is used");

    // On while the viewer stops, and off when it starts again.
    pair.viewer.use_camera(source).unwrap();
    pair.frames(3).await;
    pair.viewer.shutdown().await;
    ended(&mut es).await;
    assert_eq!(pair.log.captures.load(Ordering::SeqCst), 0);
    let turned_on = pair.log.cameras.load(Ordering::SeqCst);
    let stored = std::fs::read_to_string(pair.viewer_home.join("layout.json"));
    assert!(!stored.unwrap_or_default().contains("Camera"));
    let dial = [pair.source.local_addr()];
    let viewer = start_viewer(pair.viewer_home.clone(), &[source], &dial, &pair.log).await;
    pair.source
        .set_allow(viewer.id(), Capability::Camera, true)
        .unwrap();
    ready(&viewer, source).await;
    assert!(viewer.displays().is_empty());
    assert_eq!(pair.log.cameras.load(Ordering::SeqCst), turned_on);
    viewer.shutdown().await;
    pair.source.shutdown().await;
}

#[tokio::test]
async fn a_camera_needs_its_own_permission_and_goes_off_without_it() {
    let pair = Pair::new(&[Capability::Control, Capability::View, Capability::Extend]).await;
    let (viewer, source) = (pair.viewer.id(), pair.source.id());
    let (mut ev, mut es) = (pair.viewer.subscribe(), pair.source.subscribe());
    pair.viewer.use_camera(source).unwrap();
    assert_eq!(ended(&mut ev).await, "refused: not allowed");
    assert_eq!(pair.log.cameras.load(Ordering::SeqCst), 0);
    // Granted while the request keeps being repeated: it starts by itself.
    let allow = |allow| pair.source.set_allow(viewer, Capability::Camera, allow);
    allow(true).unwrap();
    pair.frames(3).await;
    allow(false).unwrap();
    assert_eq!(ended(&mut es).await, "permission withdrawn");
    assert_eq!(pair.log.captures.load(Ordering::SeqCst), 0);
    assert_eq!(ended(&mut ev).await, "ended by peer: permission withdrawn");
    assert_eq!(pair.log.windows.load(Ordering::SeqCst), 0);
    pair.stop().await;
}

#[tokio::test]
async fn a_camera_goes_to_one_peer_at_a_time() {
    let log = Arc::new(Log::default());
    let [(first_home, first), (second_home, second)] = ["first", "second"].map(new_home);
    let (source_home, source_id) = new_home("source");
    trust(&source_home, second);
    let (source, _) = start_source(source_home, first, &log).await;
    let dial = [source.local_addr()];
    let mut viewers = Vec::new();
    for (home, id) in [(first_home, first), (second_home, second)] {
        let viewer = start_viewer(home, &[source_id], &dial, &log).await;
        ready(&viewer, source_id).await;
        source.set_allow(id, Capability::Camera, true).unwrap();
        viewers.push(viewer);
    }
    let shown = || log.shown.load(Ordering::SeqCst);
    viewers[0].use_camera(source_id).unwrap();
    log.until("the first picture", || shown() > 0).await;
    let mut events = viewers[1].subscribe();
    viewers[1].use_camera(source_id).unwrap();
    assert_eq!(
        ended(&mut events).await,
        "refused: another device uses its camera"
    );
    assert_eq!(log.cameras.load(Ordering::SeqCst), 1);
    // It is free again, and the second one is still asking.
    viewers[0].stop_camera().unwrap();
    log.until("the camera of the second", || {
        only(viewers[1].displays()).state == DisplayState::Running
    })
    .await;
    assert_eq!(log.captures.load(Ordering::SeqCst), 1);
    for node in viewers.into_iter().chain([source]) {
        node.shutdown().await;
    }
}

#[tokio::test]
async fn another_camera_takes_the_place_of_the_first() {
    let log = Arc::new(Log::default());
    let (viewer_home, viewer_id) = new_home("viewer");
    let (first, _) = start_source(new_home("first").0, viewer_id, &log).await;
    let (second, _) = start_source(new_home("second").0, viewer_id, &log).await;
    let (ids, addrs) = (
        [first.id(), second.id()],
        [first.local_addr(), second.local_addr()],
    );
    let viewer = start_viewer(viewer_home, &ids, &addrs, &log).await;
    let mut ended_there = first.subscribe();
    for node in [&first, &second] {
        ready(&viewer, node.id()).await;
        node.set_allow(viewer_id, Capability::Camera, true).unwrap();
        viewer.use_camera(node.id()).unwrap();
        log.until("its camera", || {
            let running = |d: &DisplayStatus| d.state == DisplayState::Running;
            node.displays().iter().any(running)
        })
        .await;
    }
    ended(&mut ended_there).await;
    assert_eq!(log.captures.load(Ordering::SeqCst), 1);
    assert_eq!(only(viewer.displays()).peer, second.id());
    for node in [viewer, first, second] {
        node.shutdown().await;
    }
}

/// The camera of a peer must not turn on for a picture that nobody gets.
#[tokio::test]
async fn a_camera_that_cannot_be_used_says_why_and_stays_off() {
    let pair = Pair::new(&[Capability::Camera]).await;
    let mut ev = pair.viewer.subscribe();
    let busy = "the virtual camera is in use by another program";
    *pair.log.no_virtual_camera.lock().unwrap() = Some(busy);
    *pair.log.no_camera.lock().unwrap() = true;
    pair.viewer.use_camera(pair.source.id()).unwrap();
    assert_eq!(ended(&mut ev).await, busy);
    *pair.log.no_virtual_camera.lock().unwrap() = None;
    assert_eq!(ended(&mut ev).await, "refused: no camera");
    assert_eq!(pair.log.cameras.load(Ordering::SeqCst), 0);
    // Plugged in: it is still asked for.
    for (problem, words) in [
        (
            CameraProblem::Busy,
            "refused: another program there is using its camera",
        ),
        (
            CameraProblem::Blocked,
            "refused: its privacy settings block the camera, or its screen asks about it",
        ),
        (CameraProblem::Other, "refused: its camera cannot be opened"),
    ] {
        *pair.log.camera_problem.lock().unwrap() = Some(problem);
        *pair.log.no_camera.lock().unwrap() = false;
        assert_eq!(ended(&mut ev).await, words);
    }
    assert_eq!(pair.log.cameras.load(Ordering::SeqCst), 0);
    *pair.log.camera_problem.lock().unwrap() = None;
    pair.frames(3).await;
    pair.stop().await;
}

/// A peer of minor version 5 closes its session on a target it does not know.
#[tokio::test]
async fn a_peer_that_does_not_know_cameras_is_never_asked() {
    let raw_id = Identity::generate().unwrap();
    let log = Arc::new(Log::default());
    let (home, _) = new_home("viewer");
    let viewer = start_viewer(home, &[raw_id.id()], &[], &log).await;
    let raw = raw_endpoint();
    let addr = viewer.local_addr();
    let old = raw_session_minor(&raw, &raw_id, addr, 5).await;
    let (old, _send, _recv, _) = old.unwrap();
    let mut events = viewer.subscribe();
    viewer.use_camera(raw_id.id()).unwrap();
    let why = "the peer's version cannot share its camera";
    assert_eq!(ended(&mut events).await, why);
    let waiting = DisplayState::Waiting(why.into());
    assert_eq!(only(viewer.displays()).state, waiting);

    // The same device on a newer version is asked at once.
    let new = raw_session_minor(&raw, &raw_id, addr, 6).await;
    let (new, _send, _recv, _) = new.unwrap();
    let (_send, mut recv) = timeout(WAIT, new.accept_bi()).await.unwrap().unwrap();
    match read_frame(&mut recv).await.unwrap() {
        StreamOpen::Display(request) => assert_eq!(request.target, DisplayTarget::Camera),
        other => panic!("{other:?}"),
    }
    // The old session ends without having seen a stream.
    let old_streams = timeout(WAIT, old.accept_bi()).await.unwrap();
    assert!(old_streams.is_err(), "a stream on the old session");
    viewer.shutdown().await;
}

/// The close code of a connection that the peer closes.
async fn refusal(conn: &quinn::Connection) -> quinn::VarInt {
    match timeout(WAIT, conn.closed()).await.unwrap() {
        quinn::ConnectionError::ApplicationClosed(c) => c.error_code,
        other => panic!("unexpected close: {other:?}"),
    }
}

/// A raw source: the viewer takes only the media connection that it waits
/// for, from the device that it asked.
#[tokio::test]
async fn media_connections_are_matched_to_their_request() {
    let [source, other, stranger] = [(); 3].map(|()| Identity::generate().unwrap());
    let log = Arc::new(Log::default());
    let (home, _) = new_home("viewer");
    let viewer = start_viewer(home, &[source.id(), other.id()], &[], &log).await;
    let raw = raw_endpoint();
    let (session, _send, _recv, _) = raw_session(&raw, &source, viewer.local_addr())
        .await
        .unwrap();
    let mut events = viewer.subscribe();
    viewer.view(source.id(), monitor(1), VIRTUAL).unwrap();
    let request = async || {
        let (send, mut recv) = timeout(WAIT, session.accept_bi()).await.unwrap().unwrap();
        match read_frame(&mut recv).await.unwrap() {
            StreamOpen::Display(request) => (send, recv, request),
            other => panic!("{other:?}"),
        }
    };
    let accepted = |request: &DisplayRequest, screen| DisplayReply::Accepted {
        config: StreamConfig {
            codec: request.decoders[0].codec,
            chroma: request.decoders[0].chroma,
            mode: MODE,
            max_bitrate_kbps: 5_000,
        },
        screen,
    };
    // An answer with impossible values is not used. The viewer asks again.
    let (mut send, _recv, first) = request().await;
    let screen = ScreenInfo {
        width: 0,
        ..monitor(1)
    };
    write_frame(&mut send, &accepted(&first, screen))
        .await
        .unwrap();
    let reason = ended(&mut events).await;
    assert!(reason.starts_with("unusable reply"), "{reason}");
    let (mut send, _recv, request) = request().await;
    assert_eq!((request.target, request.slot), (VIRTUAL, first.slot));
    assert_ne!(request.stream, first.stream);

    let dial = async |identity: &Identity, stream| {
        let conn = raw_connect(&raw, identity, ALPN_MEDIA, viewer.local_addr());
        let conn = conn.await.unwrap();
        // An unpaired device is refused before anything is read.
        if let Ok((mut send, _)) = conn.open_bi().await {
            let _ = write_frame(&mut send, &MediaOpen { stream }).await;
        }
        conn
    };
    let wrong = request.stream.wrapping_add(1);
    for (identity, stream, code) in [
        (&stranger, request.stream, close::UNAUTHORIZED),
        (&other, request.stream, close::NO_SUCH_STREAM),
        (&source, wrong, close::NO_SUCH_STREAM),
        (&source, first.stream, close::NO_SUCH_STREAM),
    ] {
        assert_eq!(refusal(&dial(identity, stream).await).await, code);
    }

    write_frame(&mut send, &accepted(&request, monitor(1)))
        .await
        .unwrap();
    let media = dial(&source, request.stream).await;
    wait_for(&mut events, "start", |e| {
        matches!(e, NodeEvent::DisplayStarted { .. })
    })
    .await;
    // It is taken once.
    let again = dial(&source, request.stream).await;
    assert_eq!(refusal(&again).await, close::NO_SUCH_STREAM);
    // A source that sends no pictures is not waited for.
    assert_eq!(ended(&mut events).await, "no more data from the peer");
    assert_eq!(refusal(&media).await, close::DONE);
    assert_eq!(log.windows.load(Ordering::SeqCst), 0);
    viewer.shutdown().await;
}

/// A raw viewer: what the source refuses and how many streams it allows.
#[tokio::test]
async fn the_source_checks_and_bounds_requests() {
    let raw_id = Identity::generate().unwrap();
    let log = Arc::new(Log::default());
    let (home, _) = new_home("source");
    let (source, _) = start_source(home, raw_id.id(), &log).await;
    let raw = raw_endpoint();
    let (session, _send, _recv, _) = raw_session(&raw, &raw_id, source.local_addr())
        .await
        .unwrap();
    let decoders = SyntheticViewer::default().decoders();
    let ask = async |slot, target, decoders: Vec<CodecCaps>| {
        let (mut send, mut recv) = session.open_bi().await.unwrap();
        let request = StreamOpen::Display(DisplayRequest {
            stream: slot,
            slot,
            target,
            decoders,
        });
        write_frame(&mut send, &request).await.unwrap();
        let reply: DisplayReply = read_frame(&mut recv).await.unwrap();
        (send, recv, reply)
    };
    let unknown = DisplayTarget::Screen(monitor(1));
    let refused =
        async |target, decoders: &[CodecCaps]| match ask(9, target, decoders.to_vec()).await {
            (_, _, DisplayReply::Rejected { reason }) => reason,
            (_, _, reply) => panic!("{reply:?}"),
        };
    // Without permission nothing is told about the screens.
    assert_eq!(refused(unknown, &decoders).await, DisplayReject::NotAllowed);
    for what in [Capability::View, Capability::Extend] {
        source.set_allow(raw_id.id(), what, true).unwrap();
    }
    assert_eq!(
        refused(unknown, &decoders).await,
        DisplayReject::NoSuchScreen
    );
    // Arranged differently since the viewer saw it, and still the same screen.
    let moved = DisplayTarget::Screen(ScreenInfo {
        x: 500,
        primary: false,
        ..screen()
    });
    match ask(9, moved, decoders.clone()).await.2 {
        DisplayReply::Accepted { screen: now, .. } => assert_eq!(now, screen()),
        reply => panic!("{reply:?}"),
    }
    let huge = DisplayTarget::Virtual(DisplayMode {
        width: 100_000,
        ..MODE
    });
    assert_eq!(refused(huge, &decoders).await, DisplayReject::Unsupported);
    assert_eq!(refused(VIRTUAL, &[]).await, DisplayReject::NoCommonCodec);

    let mut streams = Vec::new();
    for slot in 0..4 {
        let stream = ask(slot, VIRTUAL, decoders.clone()).await;
        assert!(matches!(stream.2, DisplayReply::Accepted { .. }));
        streams.push(stream);
    }
    assert_eq!(refused(VIRTUAL, &decoders).await, DisplayReject::TooMany);
    // Asking again for a slot replaces its stream and does not count twice.
    let again = ask(0, VIRTUAL, decoders.clone()).await;
    assert!(matches!(again.2, DisplayReply::Accepted { .. }));
    let reply: DisplayReply = read_frame(&mut streams[0].1).await.unwrap();
    let reason = DisplayEnd::Stopped;
    assert_eq!(reply, DisplayReply::Ended { reason });
    let mut events = source.subscribe();
    drop((streams, again));
    until(&mut events, "all ended", || source.displays().is_empty()).await;
    assert_eq!(log.captures.load(Ordering::SeqCst), 0);
    source.shutdown().await;

    // A device that cannot stream says so first.
    let (home, _) = new_home("source");
    let (source, _) = start_kvm(home, "source", true, &[raw_id.id()], &[]).await;
    let (session, _send, _recv, _) = raw_session(&raw, &raw_id, source.local_addr())
        .await
        .unwrap();
    let (mut send, mut recv) = session.open_bi().await.unwrap();
    let request = StreamOpen::Display(DisplayRequest {
        stream: 1,
        slot: 0,
        target: VIRTUAL,
        decoders,
    });
    write_frame(&mut send, &request).await.unwrap();
    let reply: DisplayReply = read_frame(&mut recv).await.unwrap();
    let reason = DisplayReject::Unsupported;
    assert_eq!(reply, DisplayReply::Rejected { reason });
    source.shutdown().await;
}

/// A clipboard that holds what the test copies and what the node writes.
#[derive(Clone, Default)]
struct Board(Arc<Mutex<(u64, Option<Clip>)>>);

impl Board {
    fn copy(&self, text: &str) {
        let mut board = self.0.lock().unwrap();
        *board = (board.0 + 1, Some(Clip::text(text)));
    }

    fn has(&self, text: &str) -> bool {
        self.0.lock().unwrap().1 == Some(Clip::text(text))
    }
}

impl Clipboard for Board {
    fn changes(&mut self) -> u64 {
        self.0.lock().unwrap().0
    }

    fn read(&mut self) -> Result<Option<Clip>> {
        Ok(self.0.lock().unwrap().1.clone())
    }

    fn write(&mut self, clip: &Clip) -> Result<()> {
        let mut board = self.0.lock().unwrap();
        *board = (board.0 + 1, Some(clip.clone()));
        Ok(())
    }
}

/// The setting is on at one side only, the viewer's or the source's.
#[tokio::test]
async fn the_clipboard_is_shared_only_while_a_display_is_shown() {
    for viewer_has_it in [true, false] {
        let (viewer_home, viewer_id) = new_home("viewer");
        let (source_home, source_id) = new_home("source");
        trust(&viewer_home, source_id);
        trust(&source_home, viewer_id);
        let log = Arc::new(Log::default());
        let (here, there) = (Board::default(), Board::default());

        let mut cfg = config(source_home, localhost(), "source");
        cfg.display_host = Some(Box::new(Host(log.clone())));
        cfg.clipboard = Some(Box::new(there.clone()));
        cfg.clipboard_viewing = !viewer_has_it;
        let source = Node::start(cfg).await.unwrap();
        source.set_local_screens(vec![screen()]);

        let mut cfg = config(viewer_home, localhost(), "viewer");
        cfg.manual_addrs = vec![source.local_addr()];
        cfg.display_viewer = Some(Box::new(Viewer(log.clone())));
        cfg.clipboard = Some(Box::new(here.clone()));
        cfg.clipboard_viewing = viewer_has_it;
        let viewer = Node::start(cfg).await.unwrap();
        viewer.set_local_screens((0..3).map(monitor).collect());

        ready(&viewer, source_id).await;
        ready(&source, viewer_id).await;
        source
            .set_allow(viewer_id, Capability::Extend, true)
            .unwrap();
        for (node, peer) in [(&viewer, source_id), (&source, viewer_id)] {
            node.set_allow(peer, Capability::Clipboard, true).unwrap();
        }
        let shared = |on: bool| {
            let is = |n: &Node| n.peers()[0].clipboard_shared == on;
            is(&viewer) && is(&source)
        };
        viewer.ping(source_id, 2).await.unwrap();
        source.ping(viewer_id, 2).await.unwrap();
        assert!(shared(false), "connected, but nothing is shown");

        // Twice: it comes back with the next picture.
        for round in 0..2 {
            here.copy("copied before");
            viewer.view(source_id, monitor(1), VIRTUAL).unwrap();
            log.until("sharing", || shared(true)).await;
            assert!(!there.has("copied before"));
            let (out, back) = (format!("out {round}"), format!("back {round}"));
            here.copy(&out);
            log.until("a copy there", || there.has(&out)).await;
            there.copy(&back);
            log.until("a copy here", || here.has(&back)).await;

            viewer.unview(&monitor(1)).unwrap();
            log.until("no more sharing", || shared(false)).await;
        }
        viewer.shutdown().await;
        source.shutdown().await;
    }
}
