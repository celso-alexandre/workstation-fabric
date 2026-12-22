//! Loopback integration tests for workstation contexts: saving, switching,
//! renaming and deleting across two nodes, partial failures, requests from a
//! device the context does not name, the clipboard pause, unpairing, local
//! actions and the notification policy. Only placements, key maps, synthetic
//! displays, fake clipboards and a fake desktop that records its calls are
//! used; everything binds 127.0.0.1.

mod support;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use support::*;
use wsf_core::clip::Clip;
use wsf_core::context::{
    Action, Context, ContextAction, ContextId, ContextReport, ContextStore, DeviceOutcome,
    ItemKind, ItemReport,
};
use wsf_core::desktop::{Area, Desktop, DesktopAbilities, Launched, Monitor, Placed};
use wsf_core::keymap::KeyMap;
use wsf_core::kvm::{Placement, Setup, Side, ViewAssignment};
use wsf_core::protocol::{
    ContextOp, ContextReject, ContextReply, ContextRequest, ScreenInfo, StreamOpen, read_frame,
    write_frame,
};
use wsf_core::video::{DisplayTarget, SyntheticHost, SyntheticViewer};
use wsf_core::{Capability, Clipboard, DeviceId, Identity, Node, NodeConfig, NodeEvent};

/// A clipboard that holds nothing and counts how often it is read.
#[derive(Clone, Default)]
struct Quiet(Arc<AtomicUsize>);

impl Clipboard for Quiet {
    fn changes(&mut self) -> u64 {
        self.0.fetch_add(1, Ordering::SeqCst);
        0
    }

    fn read(&mut self) -> wsf_core::Result<Option<Clip>> {
        Ok(None)
    }

    fn write(&mut self, _: &Clip) -> wsf_core::Result<()> {
        Ok(())
    }
}

/// Two homes that trust each other.
fn homes(tag: &str) -> ((PathBuf, DeviceId), (PathBuf, DeviceId)) {
    let (a_home, a_id) = new_home(&format!("{tag}-a"));
    let (b_home, b_id) = new_home(&format!("{tag}-b"));
    trust(&a_home, b_id);
    trust(&b_home, a_id);
    ((a_home, a_id), (b_home, b_id))
}

/// Starts `b`, then `a` dialing it, each after `a_setup` and `b_setup`
/// changed its config, and waits until both have the session.
async fn connect(
    a_home: &Path,
    b_home: &Path,
    a_setup: impl FnOnce(&mut NodeConfig),
    b_setup: impl FnOnce(&mut NodeConfig),
) -> (Node, Node) {
    let mut b_cfg = config(b_home.to_path_buf(), localhost(), "ctx-b");
    b_setup(&mut b_cfg);
    let b = Node::start(b_cfg).await.unwrap();
    let a = start_dialing(a_home, &b, a_setup).await;
    ready(&b, a.id()).await;
    (a, b)
}

/// Starts the node `ctx-a` in `home`, dialing `b`, and waits for its session.
async fn start_dialing(home: &Path, b: &Node, setup: impl FnOnce(&mut NodeConfig)) -> Node {
    let mut cfg = config(home.to_path_buf(), localhost(), "ctx-a");
    cfg.manual_addrs = vec![b.local_addr()];
    setup(&mut cfg);
    let a = Node::start(cfg).await.unwrap();
    ready(&a, b.id()).await;
    a
}

async fn pair(tag: &str) -> (Node, Node) {
    let ((a_home, _), (b_home, _)) = homes(tag);
    connect(&a_home, &b_home, |_| {}, |_| {}).await
}

fn allow_contexts(node: &Node, peer: DeviceId) {
    node.set_allow(peer, Capability::Contexts, true).unwrap();
}

fn placement(node: &Node, peer: DeviceId) -> Option<Side> {
    let status = node.peers().into_iter().find(|p| p.peer.id == peer);
    status.and_then(|p| p.placement)
}

fn preset() -> KeyMap {
    KeyMap::presets(&["ctrl-is-command"]).unwrap()
}

/// This device's part of `id`, as the node holds it.
fn part(node: &Node, id: ContextId) -> Option<Context> {
    let status = node.contexts().contexts.into_iter();
    status.map(|c| c.context).find(|c| c.id == id)
}

/// The outcome of `device` in a report.
fn outcome(report: &ContextReport, device: DeviceId) -> &DeviceOutcome {
    let found = report.devices.iter().find(|d| d.device == device);
    &found.expect("the device is in the report").outcome
}

fn items(outcome: &DeviceOutcome) -> &[ItemReport] {
    match outcome {
        DeviceOutcome::Done { items } => items,
        other => panic!("not done: {other:?}"),
    }
}

fn texts(outcome: &DeviceOutcome) -> Vec<String> {
    items(outcome).iter().map(|i| i.item.clone()).collect()
}

fn no_errors(outcome: &DeviceOutcome) {
    let failed: Vec<_> = items(outcome)
        .iter()
        .filter(|i| i.error.is_some())
        .collect();
    assert!(failed.is_empty(), "{failed:?}");
}

fn peers_file(home: &Path) -> Vec<u8> {
    std::fs::read(home.join("peers.json")).unwrap()
}

/// Writes `contexts.json` in a home before its node starts.
fn write_contexts(home: &Path, contexts: &[Context], active: Option<ContextId>) {
    let file = serde_json::json!({ "contexts": contexts, "active": active });
    std::fs::write(home.join("contexts.json"), file.to_string()).unwrap();
}

fn context(id: ContextId, name: &str, devices: &[DeviceId], setup: Setup) -> Context {
    Context {
        id,
        name: name.into(),
        devices: devices.to_vec(),
        setup,
        clipboard_off: Vec::new(),
        saved_at: 1,
        actions: Vec::new(),
        quiet: false,
    }
}

fn placed(id: DeviceId, side: Side) -> Setup {
    Setup {
        peers: vec![Placement { id, side }],
        ..Setup::default()
    }
}

#[tokio::test]
async fn a_saved_context_switches_both_devices_back() {
    let (a, b) = pair("ctx-save").await;
    allow_contexts(&b, a.id());
    a.place(b.id(), Some(Side::Left)).unwrap();
    a.set_keymap(b.id(), Some(preset())).unwrap();
    b.place(a.id(), Some(Side::Right)).unwrap();

    let report = a.save_context("Work").await.unwrap();
    assert_eq!(report.op, ContextAction::Save);
    assert_eq!(report.devices[0].device, a.id(), "this device comes first");
    no_errors(outcome(&report, b.id()));
    let id = report.id;
    let (on_a, on_b) = (part(&a, id).unwrap(), part(&b, id).unwrap());
    assert_eq!((on_a.name.as_str(), on_b.name.as_str()), ("Work", "Work"));
    assert_eq!((on_a.devices, on_b.devices), (vec![b.id()], vec![a.id()]));
    // Each part is that device's own setup.
    assert_eq!(on_a.setup.peers, placed(b.id(), Side::Left).peers);
    assert_eq!(on_b.setup, placed(a.id(), Side::Right));

    // Changed by hand on both, then switched back from `a`.
    a.place(b.id(), Some(Side::Above)).unwrap();
    a.set_keymap(b.id(), None).unwrap();
    b.place(a.id(), None).unwrap();
    assert!(!a.contexts().contexts[0].matches);
    let (mut ea, mut eb) = (a.subscribe(), b.subscribe());
    let report = a.switch_context(id).await.unwrap();
    // Clients learn that the switch waits for `b`.
    wait_for(&mut ea, "a's waiting event", |e| {
        *e == NodeEvent::ContextWaiting {
            name: "Work".into(),
            op: ContextAction::Switch,
            devices: 1,
        }
    })
    .await;
    assert_eq!(placement(&a, b.id()), Some(Side::Left));
    assert_eq!(a.keymap(b.id()), Some(preset()));
    assert_eq!(placement(&b, a.id()), Some(Side::Right));
    let (on_a, on_b) = (outcome(&report, a.id()), outcome(&report, b.id()));
    no_errors(on_a);
    no_errors(on_b);
    let b_name = b.name();
    assert_eq!(
        texts(on_a),
        [
            format!("{b_name} placed on the left"),
            format!("key map for {b_name}")
        ]
    );
    assert_eq!(texts(on_b), [format!("{} placed on the right", a.name())]);
    let a_id = a.id();
    wait_for(&mut eb, "b's event", |e| {
        *e == NodeEvent::ContextApplied {
            by: a_id,
            id,
            name: "Work".into(),
            op: ContextAction::Switch,
            changed: 1,
            failed: 0,
            failures: vec![],
        }
    })
    .await;
    let status = a.contexts();
    assert!(status.contexts[0].active && status.contexts[0].matches);
    assert_eq!(status.report, Some(report));
    assert!(!status.busy);
    // A save under a name that exists is refused.
    assert!(a.save_context("work").await.is_err());
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn a_device_that_does_not_allow_contexts_is_left_alone() {
    let (a, b) = pair("ctx-denied").await;
    a.place(b.id(), Some(Side::Left)).unwrap();
    let report = a.save_context("Work").await.unwrap();
    assert_eq!(outcome(&report, b.id()), &DeviceOutcome::NotAllowed);
    assert!(b.contexts().contexts.is_empty());

    a.place(b.id(), None).unwrap();
    b.place(a.id(), Some(Side::Right)).unwrap();
    let report = a.switch_context(report.id).await.unwrap();
    assert_eq!(outcome(&report, b.id()), &DeviceOutcome::NotAllowed);
    assert_eq!(
        placement(&a, b.id()),
        Some(Side::Left),
        "a's own part applied"
    );
    assert_eq!(placement(&b, a.id()), Some(Side::Right), "b unchanged");
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn a_failing_item_is_reported_and_the_rest_stays_applied() {
    let ((a_home, a_id), (b_home, b_id)) = homes("ctx-partial");
    let id = ContextId([3; 16]);
    // `a` has no display viewer: its view fails at once.
    let view = ViewAssignment {
        slot: 0,
        peer: b_id,
        monitor: screen(),
        target: DisplayTarget::Screen(screen()),
    };
    let a_part = Setup {
        views: vec![view],
        keys: vec![wsf_core::kvm::PeerKeys {
            peer: b_id,
            map: preset(),
        }],
        ..placed(b_id, Side::Left)
    };
    write_contexts(&a_home, &[context(id, "Desk", &[b_id], a_part)], None);
    let b_part = placed(a_id, Side::Below);
    write_contexts(&b_home, &[context(id, "Desk", &[a_id], b_part)], None);
    let (a, b) = connect(&a_home, &b_home, |_| {}, |_| {}).await;
    allow_contexts(&b, a_id);
    let (a_peers, b_peers) = (peers_file(&a_home), peers_file(&b_home));

    let report = a.switch_context(id).await.unwrap();
    let on_a = items(outcome(&report, a_id));
    assert_eq!(on_a.len(), 3, "{on_a:?}");
    let failed: Vec<_> = on_a.iter().filter(|i| i.error.is_some()).collect();
    let [failed] = failed[..] else {
        panic!("{on_a:?}")
    };
    assert!(failed.item.contains("shows screen 1920x1080"), "{failed:?}");
    let error = failed.error.as_deref().unwrap();
    assert!(error.contains("showing displays of peers"), "{error}");
    // Nothing is rolled back.
    assert_eq!(placement(&a, b_id), Some(Side::Left));
    assert_eq!(a.keymap(b_id), Some(preset()));
    no_errors(outcome(&report, b_id));
    assert_eq!(placement(&b, a_id), Some(Side::Below));
    let status = a.contexts();
    assert!(status.contexts[0].active, "active also when an item failed");
    assert!(!status.contexts[0].matches);
    assert_eq!(peers_file(&a_home), a_peers, "no permission changed on a");
    assert_eq!(peers_file(&b_home), b_peers, "no permission changed on b");
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn a_view_the_source_refuses_shows_as_refused_in_the_context() {
    let ((a_home, a_id), (b_home, b_id)) = homes("ctx-refused");
    let id = ContextId([4; 16]);
    let view = ViewAssignment {
        slot: 0,
        peer: b_id,
        monitor: screen(),
        target: DisplayTarget::Screen(screen()),
    };
    let a_part = Setup {
        views: vec![view],
        ..placed(b_id, Side::Right)
    };
    write_contexts(&a_home, &[context(id, "Watch", &[], a_part)], None);
    let viewer =
        |cfg: &mut NodeConfig| cfg.display_viewer = Some(Box::new(SyntheticViewer::default()));
    let host = |cfg: &mut NodeConfig| cfg.display_host = Some(Box::new(SyntheticHost::default()));
    let (a, b) = connect(&a_home, &b_home, viewer, host).await;
    a.set_local_screens(vec![screen()]);
    b.set_local_screens(vec![screen()]);
    let (a_peers, b_peers) = (peers_file(&a_home), peers_file(&b_home));

    let mut ea = a.subscribe();
    let report = a.switch_context(id).await.unwrap();
    let on_a = outcome(&report, a_id);
    no_errors(on_a);
    assert_eq!(texts(on_a).len(), 2, "the view is set: it is a request");
    assert_eq!(placement(&a, b_id), Some(Side::Right));
    // The source refuses: the context's item shows it.
    let refused =
        |state: &Option<String>| state.as_deref().is_some_and(|s| s.contains("not allowed"));
    until(&mut ea, "the refusal in the context", || {
        let status = a.contexts();
        status.contexts[0].items.iter().any(|i| refused(&i.state))
    })
    .await;
    let display = a.displays().into_iter().find(|d| d.peer == b_id).unwrap();
    assert!(
        display.state.to_string().contains("not allowed"),
        "{}",
        display.state
    );
    let items = a.contexts().contexts.remove(0).items;
    assert_eq!(items[0].state, None, "a placement has no live state");
    let kinds: Vec<ItemKind> = items.iter().map(|i| i.kind).collect();
    assert_eq!(kinds, [ItemKind::Placement, ItemKind::Display]);
    assert_eq!(peers_file(&a_home), a_peers);
    assert_eq!(peers_file(&b_home), b_peers);
    a.shutdown().await;
    b.shutdown().await;
}

/// Sends one request as the raw peer and reads the reply.
async fn raw_request(conn: &quinn::Connection, request: ContextRequest) -> ContextReply {
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    write_frame(&mut send, &StreamOpen::Context(request))
        .await
        .unwrap();
    send.finish().unwrap();
    read_frame(&mut recv).await.unwrap()
}

#[tokio::test]
async fn a_device_the_context_does_not_name_cannot_touch_it() {
    let c = Identity::generate().unwrap();
    let (b_home, _) = new_home("ctx-foreign-b");
    let a_id = Identity::generate().unwrap().id();
    trust(&b_home, a_id);
    trust(&b_home, c.id());
    let id = ContextId([5; 16]);
    let work = context(id, "Work", &[a_id], placed(a_id, Side::Left));
    write_contexts(&b_home, std::slice::from_ref(&work), Some(id));
    let b = start_at(b_home.clone(), localhost(), "ctx-b").await;
    allow_contexts(&b, c.id());
    let endpoint = raw_endpoint();
    let (conn, _send, _recv, _) = raw_session_minor(&endpoint, &c, b.local_addr(), 2)
        .await
        .unwrap();
    let unknown = ContextReply::Rejected {
        reason: ContextReject::Unknown,
    };
    for op in [ContextOp::Switch, ContextOp::Rename, ContextOp::Delete] {
        let request = ContextRequest {
            id,
            name: "Taken".into(),
            op,
        };
        assert_eq!(raw_request(&conn, request).await, unknown);
    }
    // Nor may it save over it.
    let save = ContextRequest {
        id,
        name: "Taken".into(),
        op: ContextOp::Save {
            devices: vec![c.id(), b.id()],
        },
    };
    let not_allowed = ContextReply::Rejected {
        reason: ContextReject::NotAllowed,
    };
    assert_eq!(raw_request(&conn, save).await, not_allowed);
    assert_eq!(part(&b, id).unwrap(), work);
    let stored = ContextStore::load(&b_home, b.id()).unwrap();
    assert_eq!(stored.list(), [work]);
    conn.close(0u32.into(), b"");
    b.shutdown().await;
}

#[tokio::test]
async fn rename_and_delete_reach_the_other_device() {
    let (a, b) = pair("ctx-rename").await;
    allow_contexts(&b, a.id());
    let work = a.save_context("Work").await.unwrap().id;
    let report = a.rename_context(work, "Office").await.unwrap();
    assert_eq!(
        outcome(&report, b.id()),
        &DeviceOutcome::Done { items: vec![] }
    );
    assert_eq!(part(&b, work).unwrap().name, "Office");
    assert_eq!(a.resolve_context("office").unwrap(), work);

    // b keeps a part that holds its own clipboard pause.
    b.set_context_clipboard(work, a.id(), false).unwrap();
    let report = a.delete_context(work).await.unwrap();
    assert!(part(&a, work).is_none());
    let kept = items(outcome(&report, b.id()));
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].item, "kept on this device");
    assert!(
        kept[0]
            .error
            .as_deref()
            .unwrap()
            .contains("delete it there")
    );
    let on_b = part(&b, work).unwrap();
    assert!(on_b.devices.is_empty(), "without a in its devices");
    assert_eq!(on_b.clipboard_off, [a.id()]);

    // One without such settings goes.
    let home = a.save_context("Home").await.unwrap().id;
    assert!(part(&b, home).is_some());
    let report = a.delete_context(home).await.unwrap();
    no_errors(outcome(&report, b.id()));
    assert!(part(&b, home).is_none());
    a.shutdown().await;
    b.shutdown().await;
}

fn shared(node: &Node) -> bool {
    node.peers()[0].clipboard_shared
}

async fn wait_shared(node: &Node, peer: DeviceId, shared: bool) {
    let mut events = node.subscribe();
    let what = format!("clipboard shared {shared}");
    until(&mut events, &what, || {
        node.peers()
            .iter()
            .any(|p| p.peer.id == peer && p.clipboard_shared == shared)
    })
    .await;
}

#[tokio::test]
async fn a_context_pauses_the_clipboard_without_changing_the_permission() {
    let ((a_home, a_id), (b_home, b_id)) = homes("ctx-clip");
    let clipboard = |cfg: &mut NodeConfig| cfg.clipboard = Some(Box::new(Quiet::default()));
    let (a, b) = connect(&a_home, &b_home, clipboard, clipboard).await;
    a.set_allow(b_id, Capability::Clipboard, true).unwrap();
    b.set_allow(a_id, Capability::Clipboard, true).unwrap();
    wait_shared(&a, b_id, true).await;
    wait_shared(&b, a_id, true).await;
    let quiet = a.save_context("Quiet").await.unwrap().id;
    let open = a.save_context("Open").await.unwrap().id;
    a.set_context_clipboard(quiet, b_id, false).unwrap();
    assert!(shared(&a), "not active yet");
    let (a_peers, b_peers) = (peers_file(&a_home), peers_file(&b_home));

    a.switch_context(quiet).await.unwrap();
    wait_shared(&a, b_id, false).await;
    wait_shared(&b, a_id, false).await;
    a.switch_context(open).await.unwrap();
    wait_shared(&a, b_id, true).await;
    wait_shared(&b, a_id, true).await;
    a.switch_context(quiet).await.unwrap();
    wait_shared(&b, a_id, false).await;
    assert_eq!(peers_file(&a_home), a_peers, "a's permissions unchanged");
    assert_eq!(peers_file(&b_home), b_peers, "b's permissions unchanged");

    // After a restart the active context and its pause hold.
    a.shutdown().await;
    let reads = Quiet::default();
    let adapter = reads.clone();
    let a = start_dialing(&a_home, &b, |cfg| cfg.clipboard = Some(Box::new(adapter))).await;
    ready(&b, a_id).await;
    a.ping(b_id, 2).await.unwrap();
    b.ping(a_id, 2).await.unwrap();
    let status = a.contexts();
    let active: Vec<_> = status.contexts.iter().filter(|c| c.active).collect();
    assert_eq!(active[0].context.id, quiet);
    assert!(!shared(&a) && !shared(&b));
    assert_eq!(
        reads.0.load(Ordering::SeqCst),
        0,
        "a never watched its clipboard"
    );
    a.switch_context(open).await.unwrap();
    wait_shared(&a, b_id, true).await;
    wait_shared(&b, a_id, true).await;
    assert!(a.peers()[0].peer.allow_clipboard);
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn crossed_switches_do_not_wait_on_each_other() {
    let (a, b) = pair("ctx-crossed").await;
    allow_contexts(&a, b.id());
    allow_contexts(&b, a.id());
    a.place(b.id(), Some(Side::Left)).unwrap();
    let one = a.save_context("One").await.unwrap().id;
    let two = b.save_context("Two").await.unwrap().id;
    let started = Instant::now();
    let (on_a, on_b) = tokio::join!(a.switch_context(one), b.switch_context(two));
    let (on_a, on_b) = (on_a.unwrap(), on_b.unwrap());
    assert!(started.elapsed() < timeouts().context_reply);
    // Each was asked by the other and answered.
    no_errors(outcome(&on_a, b.id()));
    no_errors(outcome(&on_b, a.id()));
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn unpairing_removes_the_device_from_every_context() {
    let ((a_home, _), (b_home, _)) = homes("ctx-unpair");
    let (a, b) = connect(&a_home, &b_home, |_| {}, |_| {}).await;
    allow_contexts(&b, a.id());
    a.place(b.id(), Some(Side::Left)).unwrap();
    a.set_keymap(b.id(), Some(preset())).unwrap();
    let work = a.save_context("Work").await.unwrap().id;
    b.set_context_clipboard(work, a.id(), false).unwrap();
    assert_eq!(part(&a, work).unwrap().setup.keys.len(), 1);

    let mut eb = b.subscribe();
    a.unpair(b.id()).await.unwrap();
    let on_a = part(&a, work).unwrap();
    assert!(on_a.devices.is_empty());
    assert_eq!(on_a.setup, Setup::default(), "nothing about b is left");
    let stored = ContextStore::load(&a_home, a.id()).unwrap();
    assert_eq!(stored.list(), [on_a]);
    // b was unpaired by its peer: the same there.
    let a_id = a.id();
    wait_for(
        &mut eb,
        "unpaired on b",
        |e| matches!(e, NodeEvent::Unpaired { id, by_peer: true } if *id == a_id),
    )
    .await;
    let on_b = part(&b, work).unwrap();
    assert!(on_b.devices.is_empty() && on_b.clipboard_off.is_empty());
    a.shutdown().await;
    b.shutdown().await;
}

/// A desktop that records its calls instead of touching the OS. `place`
/// answers `NoWindow` as often as `no_window` says, then moves one window.
#[derive(Clone, Default)]
/// While `held`, `launch` waits after recording its call, so a switch holds
/// the context lock. A program named `broken` fails to start.
struct FakeDesktop(Arc<(Mutex<Fake>, tokio::sync::Notify, Condvar)>);

#[derive(Default)]
struct Fake {
    calls: Vec<String>,
    no_window: usize,
    held: bool,
    /// `set_quiet(false)` fails.
    fail_release: bool,
}

/// Releases a held fake when dropped, so a failing test does not leave a
/// blocking thread waiting for good (the runtime waits for it at the end).
struct ReleaseOnDrop(FakeDesktop);

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.release();
    }
}

impl FakeDesktop {
    fn hold(&self) {
        self.0.0.lock().unwrap().held = true;
    }

    fn release(&self) {
        self.0.0.lock().unwrap().held = false;
        self.0.2.notify_all();
    }

    fn no_window(&self, times: usize) {
        self.0.0.lock().unwrap().no_window = times;
    }

    fn calls(&self) -> Vec<String> {
        self.0.0.lock().unwrap().calls.clone()
    }

    fn call(&self, call: String) {
        self.0.0.lock().unwrap().calls.push(call);
        self.0.1.notify_waiters();
    }

    async fn wait_for(&self, calls: &[&str]) {
        let waited = tokio::time::timeout(WAIT, async {
            loop {
                let changed = self.0.1.notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                if self.calls() == calls {
                    return;
                }
                changed.await;
            }
        });
        let calls_now = self.calls();
        waited
            .await
            .unwrap_or_else(|_| panic!("waited for {calls:?}, got {calls_now:?}"));
    }
}

fn name_of(program: &std::path::Path) -> String {
    program.file_name().unwrap().to_string_lossy().into_owned()
}

impl Desktop for FakeDesktop {
    fn abilities(&self) -> DesktopAbilities {
        DesktopAbilities {
            launch: None,
            place: None,
            monitors: None,
            quiet: None,
        }
    }

    fn launch(&mut self, program: &std::path::Path, args: &[String]) -> wsf_core::Result<Launched> {
        self.call(format!("launch {} {}", name_of(program), args.join(" ")));
        let mut fake = self.0.0.lock().unwrap();
        while fake.held {
            fake = self.0.2.wait(fake).unwrap();
        }
        match name_of(program).as_str() {
            "broken" => Err(wsf_core::Error::Desktop(format!(
                "cannot start {}: secret",
                program.display()
            ))),
            _ => Ok(Launched::Started),
        }
    }

    fn place(
        &mut self,
        program: &std::path::Path,
        screen: &ScreenInfo,
        area: Area,
    ) -> wsf_core::Result<Placed> {
        let call = format!(
            "place {} {}x{} {area}",
            name_of(program),
            screen.width,
            screen.height
        );
        self.call(call);
        let mut fake = self.0.0.lock().unwrap();
        let left = fake.no_window;
        fake.no_window = left.saturating_sub(1);
        Ok(if left == 0 {
            Placed::Moved {
                windows: 1,
                not_sized: 0,
            }
        } else {
            Placed::NoWindow
        })
    }

    fn monitors(&mut self) -> wsf_core::Result<Vec<Monitor>> {
        self.call("monitors".into());
        Ok(Vec::new())
    }

    fn set_input(&mut self, key: &str, value: u16) -> wsf_core::Result<Option<u16>> {
        self.call(format!("input {key} {value}"));
        Ok(Some(value))
    }

    fn set_quiet(&mut self, on: bool) -> wsf_core::Result<()> {
        self.call(format!("quiet {on}"));
        match !on && self.0.0.lock().unwrap().fail_release {
            true => Err(wsf_core::Error::Desktop("the hold stays".into())),
            false => Ok(()),
        }
    }
}

/// A full path on every OS; nothing runs it.
fn program(name: &str) -> String {
    std::env::temp_dir()
        .join(name)
        .to_string_lossy()
        .into_owned()
}

fn launch(name: &str) -> Action {
    Action::Launch {
        program: program(name),
        args: vec!["--new".into()],
    }
}

fn place(name: &str, area: Area) -> Action {
    Action::Place {
        program: program(name),
        monitor: screen(),
        area,
    }
}

fn input(value: u16) -> Action {
    Action::MonitorInput {
        monitor: "DEL-a0b1-CN0ABC123".into(),
        name: "DELL U2720Q".into(),
        input: value,
    }
}

fn with_actions(context: Context, actions: Vec<Action>, quiet: bool) -> Context {
    Context {
        actions,
        quiet,
        ..context
    }
}

fn desktop(fake: &FakeDesktop) -> impl FnOnce(&mut NodeConfig) {
    let fake = fake.clone();
    move |cfg| cfg.desktop = Some(Box::new(fake))
}

#[tokio::test]
async fn a_switch_runs_the_actions_after_the_setup_in_order() {
    let ((a_home, a_id), (b_home, b_id)) = homes("ctx-actions");
    let id = ContextId([6; 16]);
    let actions = vec![launch("editor"), place("editor", Area::Left), input(0x11)];
    let desk = context(id, "Desk", &[], placed(b_id, Side::Left));
    write_contexts(&a_home, &[with_actions(desk, actions, false)], None);
    let fake = FakeDesktop::default();
    // The window appears on the fourth try.
    fake.no_window(3);
    let (a, b) = connect(&a_home, &b_home, desktop(&fake), |_| {}).await;
    assert!(fake.calls().is_empty(), "nothing at start");

    let report = a.switch_context(id).await.unwrap();
    let on_a = outcome(&report, a_id);
    no_errors(on_a);
    let editor = program("editor");
    assert_eq!(
        texts(on_a),
        [
            format!("{} placed on the left", b.name()),
            format!("open {editor} --new"),
            format!("place {editor} on screen 1920x1080 at 0,0, left half"),
            "switch DELL U2720Q to HDMI 1".to_string(),
        ]
    );
    let place = "place editor 1920x1080 left half";
    assert_eq!(
        fake.calls(),
        [
            "launch editor --new",
            place,
            place,
            place,
            place,
            "input DEL-a0b1-CN0ABC123 17"
        ]
    );
    assert_eq!(placement(&a, b_id), Some(Side::Left));
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn a_placement_without_a_window_is_reported() {
    let ((a_home, _), (b_home, _)) = homes("ctx-no-window");
    let id = ContextId([7; 16]);
    let actions = vec![
        // No launch of it before: one try.
        place("viewer", Area::Full),
        launch("editor"),
        launch("notes"),
        place("editor", Area::Right),
        // Started in the same switch, but the one deadline has passed: one
        // try, so the switch ends within a peer's reply time.
        place("notes", Area::Left),
    ];
    let desk = context(id, "Desk", &[], Setup::default());
    write_contexts(&a_home, &[with_actions(desk, actions, false)], None);
    let fake = FakeDesktop::default();
    fake.no_window(usize::MAX);
    let (a, b) = connect(&a_home, &b_home, desktop(&fake), |_| {}).await;

    let started = Instant::now();
    let report = a.switch_context(id).await.unwrap();
    let wait = timeouts().window_wait;
    assert!(started.elapsed() >= wait, "it waited for the window");
    let on_a = items(outcome(&report, a.id()));
    assert_eq!(on_a.len(), 5);
    assert_eq!(on_a[0].error.as_deref(), Some("it has no window to place"));
    assert_eq!(
        (on_a[1].error.as_ref(), on_a[2].error.as_ref()),
        (None, None)
    );
    for item in &on_a[3..] {
        let error = item.error.as_deref().unwrap();
        assert!(
            error.starts_with("no window of it appeared within"),
            "{error}"
        );
    }
    let calls = fake.calls();
    assert_eq!(calls[0], "place viewer 1920x1080 whole screen");
    assert_eq!(calls[1..3], ["launch editor --new", "launch notes --new"]);
    let (notes, editor) = (calls.last().unwrap(), &calls[3..calls.len() - 1]);
    assert_eq!(notes, "place notes 1920x1080 left half", "{calls:?}");
    assert!(editor.len() > 1, "it tried again: {calls:?}");
    assert!(
        editor
            .iter()
            .all(|c| c == "place editor 1920x1080 right half")
    );
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn a_peer_runs_only_this_devices_actions_and_cannot_change_them() {
    let ((a_home, a_id), (b_home, b_id)) = homes("ctx-peer-actions");
    let id = ContextId([8; 16]);
    let a_part = context(id, "Desk", &[b_id], Setup::default());
    write_contexts(
        &a_home,
        &[with_actions(a_part, vec![launch("on-a")], false)],
        None,
    );
    let b_part = context(id, "Desk", &[a_id], Setup::default());
    let b_actions = vec![launch("on-b"), input(0x0F), launch("broken")];
    let b_part = with_actions(b_part, b_actions, true);
    write_contexts(&b_home, std::slice::from_ref(&b_part), None);
    let (fa, fb) = (FakeDesktop::default(), FakeDesktop::default());
    let (a, b) = connect(&a_home, &b_home, desktop(&fa), desktop(&fb)).await;

    // Not allowed `contexts`: nothing runs on b.
    let report = a.switch_context(id).await.unwrap();
    assert_eq!(outcome(&report, b_id), &DeviceOutcome::NotAllowed);
    assert_eq!(fa.calls(), ["launch on-a --new"]);
    assert!(fb.calls().is_empty());

    allow_contexts(&b, a_id);
    let mut eb = b.subscribe();
    let report = a.switch_context(id).await.unwrap();
    // a learns what kind each action is and whether it failed, nothing more.
    let on_b = items(outcome(&report, b_id));
    let generic = |item: &str, error: Option<&str>| ItemReport {
        item: item.into(),
        error: error.map(String::from),
    };
    let details = Some("failed; the details are on this device");
    assert_eq!(
        on_b,
        [
            generic("action 1: open a program", None),
            generic("action 2: switch a monitor's input", None),
            generic("action 3: open a program", details),
        ]
    );
    // b keeps the details.
    let event = wait_for(&mut eb, "b's event", |e| {
        matches!(e, NodeEvent::ContextApplied { failed: 1, .. })
    })
    .await;
    let NodeEvent::ContextApplied { failures, .. } = event else {
        unreachable!()
    };
    assert_eq!(
        failures[0].item,
        format!("open {} --new", program("broken"))
    );
    assert!(failures[0].error.as_deref().unwrap().ends_with("secret"));
    // b ran its own actions, a its own again; neither ran the other's.
    assert_eq!(
        fb.calls(),
        [
            "launch on-b --new",
            "input DEL-a0b1-CN0ABC123 15",
            "launch broken --new"
        ]
    );
    assert_eq!(fa.calls(), ["launch on-a --new", "launch on-a --new"]);

    // A save from a keeps b's actions and quiet; a delete keeps b's part.
    no_errors(outcome(&a.update_context(id).await.unwrap(), b_id));
    let kept = part(&b, id).unwrap();
    assert_eq!((kept.actions, kept.quiet), (b_part.actions.clone(), true));
    let report = a.delete_context(id).await.unwrap();
    assert_eq!(items(outcome(&report, b_id))[0].item, "kept on this device");
    assert_eq!(part(&b, id).unwrap().actions, b_part.actions);
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn notifications_are_held_only_while_a_peer_controls_this_device() {
    let ((a_home, a_id), (b_home, b_id)) = homes("ctx-quiet");
    let id = ContextId([9; 16]);
    let focus = context(id, "Focus", &[a_id], Setup::default());
    write_contexts(&b_home, &[with_actions(focus, vec![], true)], Some(id));
    let fake = FakeDesktop::default();
    let recorder = Arc::new(Recorder::default());
    let b_setup = |cfg: &mut NodeConfig| {
        cfg.injector = Some(Box::new(RecordingInjector(recorder)));
        cfg.desktop = Some(Box::new(fake.clone()));
    };
    let (a, b) = connect(&a_home, &b_home, |_| {}, b_setup).await;
    b.set_allow(a_id, Capability::Control, true).unwrap();
    let mut ea = a.subscribe();
    b.set_local_screens(vec![screen()]);
    until(&mut ea, "b's screens on a", || {
        let peers = a.screens().1;
        peers.iter().any(|(p, s)| *p == b_id && !s.is_empty())
    })
    .await;
    assert!(fake.calls().is_empty(), "not controlled: no call");

    let mut eb = b.subscribe();
    a.control(b_id).unwrap();
    wait_for(&mut eb, "b controlled", is_control_started(a_id)).await;
    fake.wait_for(&["quiet true"]).await;
    a.stop_control().unwrap();
    fake.wait_for(&["quiet true", "quiet false"]).await;

    // Turning the policy off while controlled lets them show at once.
    a.control(b_id).unwrap();
    fake.wait_for(&["quiet true", "quiet false", "quiet true"])
        .await;
    b.set_context_quiet(id, false).unwrap();
    let all = ["quiet true", "quiet false", "quiet true", "quiet false"];
    fake.wait_for(&all).await;
    a.stop_control().unwrap();
    wait_for(&mut eb, "control ended", is_control_ended(a_id)).await;
    a.shutdown().await;
    b.shutdown().await;
    assert_eq!(fake.calls(), all, "only changes call the adapter");
}

/// `b` holds a context `Slow` whose launch waits (its own switch holds the
/// context lock) and `Desk`, which places `a` on the right; `a` holds `Desk`.
async fn slow_pair(
    tag: &str,
    a_setup: impl FnOnce(&mut NodeConfig),
    b_setup: impl FnOnce(&mut NodeConfig),
) -> (Node, Node, FakeDesktop, ContextId, ContextId) {
    let ((a_home, a_id), (b_home, b_id)) = homes(tag);
    let (slow, desk) = (ContextId([10; 16]), ContextId([11; 16]));
    write_contexts(
        &a_home,
        &[context(desk, "Desk", &[b_id], Setup::default())],
        None,
    );
    let slow_part = context(slow, "Slow", &[], Setup::default());
    let b_parts = [
        with_actions(slow_part, vec![launch("slow")], false),
        context(desk, "Desk", &[a_id], placed(a_id, Side::Right)),
    ];
    write_contexts(&b_home, &b_parts, None);
    let fake = FakeDesktop::default();
    let b_config = {
        let fake = fake.clone();
        move |cfg: &mut NodeConfig| {
            cfg.desktop = Some(Box::new(fake));
            b_setup(cfg);
        }
    };
    let (a, b) = connect(&a_home, &b_home, a_setup, b_config).await;
    allow_contexts(&b, a_id);
    (a, b, fake, slow, desk)
}

/// Starts `b`'s slow switch and returns once it holds the context lock.
async fn hold_lock(
    b: &Arc<Node>,
    fake: &FakeDesktop,
    slow: ContextId,
) -> tokio::task::JoinHandle<()> {
    fake.hold();
    let node = b.clone();
    let task = tokio::spawn(async move {
        node.switch_context(slow).await.unwrap();
    });
    fake.wait_for(&["launch slow --new"]).await;
    task
}

#[tokio::test]
async fn a_permission_withdrawn_while_a_request_waits_is_honoured() {
    let (a, b, fake, slow, desk) = slow_pair("ctx-recheck", |_| {}, |_| {}).await;
    let _release = ReleaseOnDrop(fake.clone());
    let (a, b) = (Arc::new(a), Arc::new(b));
    let (a_id, b_id) = (a.id(), b.id());
    let held = hold_lock(&b, &fake, slow).await;
    let mut ea = a.subscribe();
    let node = a.clone();
    let asked = tokio::spawn(async move { node.switch_context(desk).await.unwrap() });
    wait_for(&mut ea, "a asks b", |e| {
        matches!(e, NodeEvent::ContextWaiting { .. })
    })
    .await;
    // Round trips on the same connection: the request has reached b and
    // waits for its context lock.
    a.ping(b_id, 3).await.unwrap();
    b.set_allow(a_id, Capability::Contexts, false).unwrap();
    fake.release();
    held.await.unwrap();
    let report = asked.await.unwrap();
    assert_eq!(outcome(&report, b_id), &DeviceOutcome::NotAllowed);
    assert_eq!(placement(&b, a_id), None, "nothing applied");
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn a_request_its_requester_gave_up_on_is_not_applied() {
    // a gives up after 700 ms. b refuses a switch that waited so long that,
    // with its 500 ms for windows, it would end after its own 1 s: here
    // about 700 ms. The wait alone is below 1 s, so only the time the switch
    // may still take refuses it.
    let a_setup = |cfg: &mut NodeConfig| cfg.timeouts.context_reply = Duration::from_millis(700);
    let b_setup = |cfg: &mut NodeConfig| {
        cfg.timeouts.context_reply = Duration::from_secs(1);
        cfg.timeouts.window_wait = Duration::from_millis(500);
    };
    let (a, b, fake, slow, desk) = slow_pair("ctx-late", a_setup, b_setup).await;
    let _release = ReleaseOnDrop(fake.clone());
    let b = Arc::new(b);
    let (a_id, b_id) = (a.id(), b.id());
    let held = hold_lock(&b, &fake, slow).await;
    let report = a.switch_context(desk).await.unwrap();
    assert_eq!(outcome(&report, b_id), &DeviceOutcome::TimedOut);
    fake.release();
    held.await.unwrap();
    // Queued behind a's request on the context lock: once it is done, so is
    // the request.
    b.rename_context(slow, "Slower").await.unwrap();
    assert_eq!(placement(&b, a_id), None, "nothing applied");
    let active: Vec<_> = b
        .contexts()
        .contexts
        .into_iter()
        .filter(|c| c.active)
        .collect();
    assert_eq!(active[0].context.id, slow);
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn a_hung_adapter_call_is_given_up() {
    let ((a_home, _), (b_home, _)) = homes("ctx-hung");
    let id = ContextId([12; 16]);
    let part = context(id, "Hung", &[], Setup::default());
    write_contexts(
        &a_home,
        &[with_actions(part, vec![launch("slow")], false)],
        None,
    );
    let fake = FakeDesktop::default();
    let _release = ReleaseOnDrop(fake.clone());
    fake.hold();
    let limit = Duration::from_millis(500);
    let a_setup = {
        let fake = fake.clone();
        move |cfg: &mut NodeConfig| {
            cfg.desktop = Some(Box::new(fake));
            cfg.timeouts.desktop_call = limit;
        }
    };
    let (a, b) = connect(&a_home, &b_home, a_setup, |_| {}).await;
    let a = Arc::new(a);
    let node = a.clone();
    let switch = tokio::spawn(async move { node.switch_context(id).await.unwrap() });
    fake.wait_for(&["launch slow --new"]).await;
    // Made while the launch hangs, before it times out: it waits for the
    // adapter.
    let node = a.clone();
    let queued = tokio::spawn(async move { node.find_monitors().await });
    let report = tokio::time::timeout(WAIT, switch).await;
    let report = report.expect("the switch ended").unwrap();
    let on_a = items(outcome(&report, a.id()));
    assert_eq!(
        on_a[0].error.as_deref(),
        Some("the system did not answer in time")
    );
    // While it hangs, a new call fails at once instead of waiting.
    let started = Instant::now();
    let error = a.find_monitors().await.unwrap_err().to_string();
    assert_eq!(error, "an earlier call to the system has not returned yet");
    assert!(started.elapsed() < limit, "{:?}", started.elapsed());
    let error = queued.await.unwrap().unwrap_err().to_string();
    assert_eq!(error, "the system did not answer in time");

    // The hung call returns: the queued call, past its deadline, never
    // reaches the adapter, and calls work again.
    fake.release();
    tokio::time::timeout(WAIT, a.desktop_settled())
        .await
        .expect("settled");
    assert_eq!(fake.calls(), ["launch slow --new"]);
    a.find_monitors().await.unwrap();
    assert_eq!(fake.calls(), ["launch slow --new", "monitors"]);

    // A call that hangs does not keep the node from stopping.
    fake.hold();
    let report = a.switch_context(id).await.unwrap();
    assert!(items(outcome(&report, a.id()))[0].error.is_some());
    tokio::time::timeout(WAIT, a.shutdown())
        .await
        .expect("the node stopped");
    fake.release();
    b.shutdown().await;
}

/// A release that fails leaves notifications counted as shown: the next
/// episode holds them again.
#[tokio::test]
async fn a_failed_release_does_not_keep_the_next_episode_from_holding() {
    let ((a_home, a_id), (b_home, b_id)) = homes("ctx-quiet-fail");
    let id = ContextId([16; 16]);
    let focus = context(id, "Focus", &[a_id], Setup::default());
    write_contexts(&b_home, &[with_actions(focus, vec![], true)], Some(id));
    let fake = FakeDesktop::default();
    fake.0.0.lock().unwrap().fail_release = true;
    let recorder = Arc::new(Recorder::default());
    let b_setup = |cfg: &mut NodeConfig| {
        cfg.injector = Some(Box::new(RecordingInjector(recorder)));
        cfg.desktop = Some(Box::new(fake.clone()));
    };
    let (a, b) = connect(&a_home, &b_home, |_| {}, b_setup).await;
    b.set_allow(a_id, Capability::Control, true).unwrap();
    let mut ea = a.subscribe();
    b.set_local_screens(vec![screen()]);
    until(&mut ea, "b's screens on a", || {
        let peers = a.screens().1;
        peers.iter().any(|(p, s)| *p == b_id && !s.is_empty())
    })
    .await;
    let mut eb = b.subscribe();
    a.control(b_id).unwrap();
    fake.wait_for(&["quiet true"]).await;
    a.stop_control().unwrap();
    wait_for(&mut eb, "the failed release", |e| {
        matches!(e, NodeEvent::QuietFailed { on: false, .. })
    })
    .await;
    a.control(b_id).unwrap();
    fake.wait_for(&["quiet true", "quiet false", "quiet true"])
        .await;
    a.stop_control().unwrap();
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn the_clipboard_pause_keeps_its_bound_when_set() {
    let (home, _) = new_home("ctx-pause-bound");
    let peers: Vec<DeviceId> = (1..=17).map(|n| DeviceId([n; 32])).collect();
    for peer in &peers {
        trust(&home, *peer);
    }
    let id = ContextId([17; 16]);
    write_contexts(&home, &[context(id, "Quiet", &[], Setup::default())], None);
    let a = start_at(home, localhost(), "ctx-a").await;
    for peer in &peers[..16] {
        a.set_context_clipboard(id, *peer, false).unwrap();
    }
    let error = a.set_context_clipboard(id, peers[16], false).unwrap_err();
    assert!(error.to_string().contains("at most 16"), "{error}");
    // One already paused may be set again; after one resumes, there is room.
    a.set_context_clipboard(id, peers[0], false).unwrap();
    a.set_context_clipboard(id, peers[0], true).unwrap();
    a.set_context_clipboard(id, peers[16], false).unwrap();
    a.shutdown().await;
}

#[tokio::test]
async fn a_switch_that_cannot_store_the_active_context_says_so() {
    let (home, _) = new_home("ctx-unstored");
    let id = ContextId([13; 16]);
    write_contexts(&home, &[context(id, "Desk", &[], Setup::default())], None);
    let a = start_at(home.clone(), localhost(), "ctx-a").await;
    // contexts.json cannot be replaced while a folder has its name.
    std::fs::remove_file(home.join("contexts.json")).unwrap();
    std::fs::create_dir(home.join("contexts.json")).unwrap();
    let report = a.switch_context(id).await.unwrap();
    let on_a = items(outcome(&report, a.id()));
    let last = on_a.last().unwrap();
    assert_eq!(last.item, "make it the active context");
    let error = last.error.as_deref().unwrap();
    assert!(error.starts_with("cannot make it active: "), "{error}");
    assert!(!a.contexts().contexts[0].active);
    a.shutdown().await;
}

#[tokio::test]
async fn a_peers_save_never_changes_the_devices_of_a_part() {
    let c = Identity::generate().unwrap();
    let (b_home, _) = new_home("ctx-save-devices");
    let other = Identity::generate().unwrap().id();
    trust(&b_home, c.id());
    let id = ContextId([14; 16]);
    let work = context(id, "Work", &[c.id()], Setup::default());
    write_contexts(&b_home, std::slice::from_ref(&work), None);
    let b = start_at(b_home.clone(), localhost(), "ctx-b").await;
    allow_contexts(&b, c.id());
    let endpoint = raw_endpoint();
    let (conn, _send, _recv, _) = raw_session_minor(&endpoint, &c, b.local_addr(), 2)
        .await
        .unwrap();
    let save = |id, devices| ContextRequest {
        id,
        name: "Work".into(),
        op: ContextOp::Save { devices },
    };
    // An existing part: `other` is not added.
    let reply = raw_request(&conn, save(id, vec![c.id(), b.id(), other])).await;
    assert!(matches!(reply, ContextReply::Done { .. }), "{reply:?}");
    assert_eq!(part(&b, id).unwrap().devices, [c.id()]);
    // A new part takes the list, the requester first, even when the list
    // leaves it out and fills every place.
    let new = ContextId([15; 16]);
    let many: Vec<DeviceId> = (1..40).map(|n| DeviceId([n; 32])).collect();
    let reply = raw_request(&conn, save(new, many.clone())).await;
    assert!(matches!(reply, ContextReply::Done { .. }), "{reply:?}");
    let devices = part(&b, new).unwrap().devices;
    assert_eq!(devices[0], c.id());
    assert_eq!(devices.len(), 16);
    assert_eq!(devices[1..], many[..15]);
    conn.close(0u32.into(), b"");
    b.shutdown().await;
}
