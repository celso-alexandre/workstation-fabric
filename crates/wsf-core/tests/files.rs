//! Loopback integration tests for file transfer: two nodes, or a node and a
//! raw peer that writes its own frames and lies about sizes and names. Files
//! go only to temporary receiving folders these tests create; the disk is a
//! stand-in that reports the free space a test sets. Everything binds
//! 127.0.0.1.

mod support;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use support::*;
use tokio::time::timeout;
use wsf_core::files::{
    Direction, KEEP_FREE, PART_SUFFIX, Problem, StandInDisk, TransferInfo, TransferState,
};
use wsf_core::kvm::{InjectEvent, Ownership};
use wsf_core::protocol::{
    FileDone, FileFailure, FileOffer, FileRefusal, FileReply, StreamOpen, file_code, read_frame,
    write_frame,
};
use wsf_core::{Capability, ControlRole, DeviceId, Error, Identity, Node, NodeConfig, NodeEvent};

/// A node whose received files go to `folder`, with a stand-in disk.
fn file_config(
    home: PathBuf,
    name: &str,
    folder: &Path,
    disk: &Arc<StandInDisk>,
    dial: &[SocketAddr],
) -> NodeConfig {
    let mut cfg = config(home, localhost(), name);
    cfg.default_folder = Some(folder.to_path_buf());
    cfg.disk = disk.clone();
    cfg.manual_addrs = dial.to_vec();
    cfg
}

/// Sender `a`, which dials, and receiver `b`, connected, `b` with an empty
/// receiving folder. With `sim` `a` reaches `b` through the impairment proxy.
struct Pair {
    a: Node,
    b: Node,
    folder: PathBuf,
    disk: Arc<StandInDisk>,
    sim: Option<NetSim>,
    /// Files to send live here.
    source: PathBuf,
    /// The receiver's node home.
    b_home: PathBuf,
}

impl Pair {
    async fn new(allow: bool) -> Pair {
        Pair::start(allow, false).await
    }

    async fn start(allow: bool, impaired: bool) -> Pair {
        let (a_home, a_id) = new_home("send");
        let (b_home, b_id) = new_home("recv");
        let folder = temp_home("folder");
        let source = temp_home("source");
        trust(&a_home, b_id);
        trust(&b_home, a_id);
        let disk = Arc::new(StandInDisk::default());
        let b_disk = disk.clone();
        let b = Node::start(file_config(b_home.clone(), "recv", &folder, &b_disk, &[]))
            .await
            .unwrap();
        let sim = match impaired {
            true => Some(NetSim::start(b.local_addr()).await),
            false => None,
        };
        let dial = sim.as_ref().map_or(b.local_addr(), |s| s.addr);
        let a_disk = Arc::new(StandInDisk::default());
        let a = Node::start(file_config(a_home, "send", &source, &a_disk, &[dial]))
            .await
            .unwrap();
        ready_session(&a, b_id).await;
        ready_session(&b, a_id).await;
        if allow {
            b.set_allow(a_id, Capability::Files, true).unwrap();
        }
        Pair {
            a,
            b,
            folder,
            disk,
            sim,
            source,
            b_home,
        }
    }

    /// A file of `size` bytes in the source folder, its bytes a pattern of
    /// `seed`.
    fn file(&self, name: &str, size: usize, seed: u8) -> (PathBuf, Vec<u8>) {
        let bytes = pattern(size, seed);
        let path = self.source.join(name);
        std::fs::write(&path, &bytes).unwrap();
        (path, bytes)
    }

    async fn stop(self) {
        self.a.shutdown().await;
        self.b.shutdown().await;
    }
}

async fn ready_session(node: &Node, peer: DeviceId) {
    let mut rx = node.subscribe();
    until(&mut rx, "session", || {
        node.peers()
            .iter()
            .any(|p| p.peer.id == peer && p.session.is_some())
    })
    .await;
}

fn transfer(node: &Node, id: u32) -> TransferInfo {
    let list = node.files().transfers;
    list.into_iter().find(|t| t.id == id).expect("transfer")
}

/// `size` bytes repeating a block of 256 made from `seed`, built with copies:
/// a byte at a time takes long in a debug build on a loaded machine, on the
/// thread both nodes run on.
fn pattern(size: usize, seed: u8) -> Vec<u8> {
    let block: Vec<u8> = (0..=255u8)
        .map(|i| i.wrapping_mul(31).wrapping_add(seed))
        .collect();
    let mut bytes = Vec::with_capacity(size);
    while bytes.len() < size {
        let take = (size - bytes.len()).min(block.len());
        bytes.extend_from_slice(&block[..take]);
    }
    bytes
}

/// The only transfer `node` knows from `peer` in `direction`, once it is in
/// a state `done` accepts.
async fn wait_transfer(
    node: &Node,
    direction: Direction,
    what: &str,
    done: impl Fn(&TransferInfo) -> bool,
) -> TransferInfo {
    let mut rx = node.subscribe();
    let find = || {
        let list = node.files().transfers;
        list.into_iter()
            .filter(|t| t.direction == direction)
            .find(|t| done(t))
    };
    until(&mut rx, what, || find().is_some()).await;
    find().unwrap()
}

fn finished(t: &TransferInfo) -> bool {
    t.state.is_finished()
}

/// The names in `folder`, sorted.
fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn a_file_arrives_whole_under_its_name_and_never_replaces_one() {
    let pair = Pair::new(true).await;
    let (path, bytes) = pair.file("report.pdf", 300_000, 1);
    let mut lines = pair.b.subscribe();
    let id = pair.a.send_file(pair.b.id(), &path).unwrap();
    let got = wait_transfer(&pair.b, Direction::Incoming, "saved", finished).await;
    assert_eq!(got.state, TransferState::Saved);
    assert_eq!(got.name, "report.pdf");
    let saved = pair.folder.join("report.pdf");
    assert_eq!(got.file.as_deref(), Some(saved.as_path()));
    assert_eq!(std::fs::read(&saved).unwrap(), bytes);
    let sent = wait_transfer(&pair.a, Direction::Outgoing, "sent", finished).await;
    assert_eq!(
        (sent.id, sent.state, sent.done),
        (id, TransferState::Sent, 300_000)
    );
    // The mark went on the file before it got its name.
    let marked = pair.disk.marked.lock().unwrap().clone();
    let part = pair.folder.join(format!("report.pdf{PART_SUFFIX}"));
    assert_eq!(marked, [part]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&saved).unwrap().permissions().mode();
        assert_eq!(mode & 0o111, 0, "never executable: {mode:o}");
    }
    // The receiver reported the start with the reserved name and the end.
    let started = wait_for(
        &mut lines,
        "start",
        |e| matches!(e, NodeEvent::Transfer(t) if t.state == TransferState::Running),
    )
    .await;
    assert!(
        matches!(started, NodeEvent::Transfer(t) if t.file.as_deref() == Some(saved.as_path()))
    );

    // The same name again, twice: numbered, the first file untouched.
    let (_, second) = pair.file("report.pdf", 1000, 2);
    pair.b.clear_transfers();
    pair.a.send_file(pair.b.id(), &path).unwrap();
    wait_transfer(&pair.b, Direction::Incoming, "second", finished).await;
    pair.b.clear_transfers();
    pair.a.send_file(pair.b.id(), &path).unwrap();
    wait_transfer(&pair.b, Direction::Incoming, "third", finished).await;
    assert_eq!(
        names(&pair.folder),
        ["report (1).pdf", "report (2).pdf", "report.pdf"]
    );
    assert_eq!(std::fs::read(&saved).unwrap(), bytes);
    assert_eq!(
        std::fs::read(pair.folder.join("report (2).pdf")).unwrap(),
        second
    );
    pair.stop().await;
}

#[tokio::test]
async fn files_to_one_device_go_one_after_another() {
    let pair = Pair::new(true).await;
    let files: Vec<_> = (0..3)
        .map(|i| pair.file(&format!("part{i}.bin"), 200_000, i))
        .collect();
    let ids: Vec<u32> = (files.iter())
        .map(|(path, _)| pair.a.send_file(pair.b.id(), path).unwrap())
        .collect();
    let states: Vec<TransferState> = ids.iter().map(|id| transfer(&pair.a, *id).state).collect();
    assert_eq!(
        states[1..],
        [TransferState::Waiting, TransferState::Waiting],
        "{states:?}"
    );
    let mut rx = pair.a.subscribe();
    until(&mut rx, "all sent", || {
        ids.iter()
            .all(|id| transfer(&pair.a, *id).state == TransferState::Sent)
    })
    .await;
    for (i, (_, bytes)) in files.iter().enumerate() {
        let saved = std::fs::read(pair.folder.join(format!("part{i}.bin"))).unwrap();
        assert_eq!(&saved, bytes);
    }
    pair.stop().await;
}

#[tokio::test]
async fn without_the_permission_nothing_is_written() {
    let pair = Pair::new(false).await;
    let (path, _) = pair.file("secret.txt", 10, 1);
    pair.a.send_file(pair.b.id(), &path).unwrap();
    let sent = wait_transfer(&pair.a, Direction::Outgoing, "refused", finished).await;
    assert_eq!(sent.state, TransferState::Refused(Problem::NotAllowed));
    // The receiver keeps no trace of it: a peer cannot flood its list.
    assert!(pair.b.files().transfers.is_empty());
    assert!(names(&pair.folder).is_empty());
    pair.stop().await;
}

#[tokio::test]
async fn the_free_space_rule_refuses_before_any_byte() {
    let pair = Pair::new(true).await;
    pair.disk.free.store(KEEP_FREE + 500, Ordering::Relaxed);
    let (path, _) = pair.file("big.iso", 1000, 1);
    pair.a.send_file(pair.b.id(), &path).unwrap();
    let sent = wait_transfer(&pair.a, Direction::Outgoing, "refused", finished).await;
    assert_eq!(sent.state, TransferState::Refused(Problem::DiskFull));
    assert!(names(&pair.folder).is_empty());
    // Exactly enough is fine.
    pair.disk.free.store(KEEP_FREE + 1000, Ordering::Relaxed);
    pair.a.clear_transfers();
    pair.a.send_file(pair.b.id(), &path).unwrap();
    let sent = wait_transfer(&pair.a, Direction::Outgoing, "sent", finished).await;
    assert_eq!(sent.state, TransferState::Sent);
    pair.stop().await;
}

#[tokio::test]
async fn the_sender_checks_its_file_and_the_peer() {
    let pair = Pair::new(true).await;
    let peer = pair.b.id();
    let relative = pair.a.send_file(peer, Path::new("notes.txt"));
    assert!(matches!(relative, Err(Error::Config(_))), "{relative:?}");
    let folder = pair.a.send_file(peer, &pair.source);
    assert!(matches!(folder, Err(Error::Config(m)) if m.contains("folders")));
    let missing = pair.a.send_file(peer, &pair.source.join("missing"));
    assert!(matches!(missing, Err(Error::Io(_))), "{missing:?}");
    let (path, _) = pair.file("x", 1, 1);
    let stranger = pair.a.send_file(DeviceId([9; 32]), &path);
    assert!(
        matches!(stranger, Err(Error::UnknownDevice(_))),
        "{stranger:?}"
    );
    pair.stop().await;
}

/// A transfer that runs slowly enough to be stopped midway: the proxy holds
/// `a`'s packets back.
async fn running(pair: &Pair, size: usize) -> (u32, Vec<u8>) {
    // The file's data waits in the proxy: the transfer is accepted and stays
    // running until the test lets it go, whatever the machine's speed.
    pair.sim.as_ref().unwrap().hold(true);
    let (path, bytes) = pair.file("movie.mkv", size, 3);
    let id = pair.a.send_file(pair.b.id(), &path).unwrap();
    let mut rx = pair.b.subscribe();
    until(&mut rx, "the file accepted", || {
        let list = pair.b.files().transfers;
        list.iter()
            .any(|t| t.state == TransferState::Running && t.file.is_some())
    })
    .await;
    (id, bytes)
}

/// Neither the file nor its part is left in the folder.
fn nothing_left(folder: &Path) {
    assert_eq!(names(folder), Vec::<String>::new());
}

#[tokio::test]
async fn the_sender_cancels_and_both_ends_say_who() {
    let pair = Pair::start(true, true).await;
    let (id, _) = running(&pair, 8 << 20).await;
    pair.a.cancel_transfer(id).unwrap();
    let sent = wait_transfer(&pair.a, Direction::Outgoing, "cancelled", finished).await;
    assert_eq!(sent.state, TransferState::Cancelled { by_peer: false });
    let got = wait_transfer(&pair.b, Direction::Incoming, "cancelled", finished).await;
    assert_eq!(got.state, TransferState::Cancelled { by_peer: true });
    nothing_left(&pair.folder);
    assert!(pair.a.cancel_transfer(id).is_err(), "it has ended");
    pair.stop().await;
}

#[tokio::test]
async fn the_receiver_cancels_and_both_ends_say_who() {
    let pair = Pair::start(true, true).await;
    running(&pair, 8 << 20).await;
    let got = pair.b.files().transfers[0].clone();
    pair.b.cancel_transfer(got.id).unwrap();
    let got = wait_transfer(&pair.b, Direction::Incoming, "cancelled", finished).await;
    assert_eq!(got.state, TransferState::Cancelled { by_peer: false });
    let sent = wait_transfer(&pair.a, Direction::Outgoing, "cancelled", finished).await;
    assert_eq!(sent.state, TransferState::Cancelled { by_peer: true });
    nothing_left(&pair.folder);
    pair.stop().await;
}

#[tokio::test]
async fn deny_during_a_transfer_aborts_it_and_deletes_the_part() {
    let pair = Pair::start(true, true).await;
    running(&pair, 8 << 20).await;
    pair.b
        .set_allow(pair.a.id(), Capability::Files, false)
        .unwrap();
    let got = wait_transfer(&pair.b, Direction::Incoming, "denied", finished).await;
    assert_eq!(got.state, TransferState::Failed(Problem::NotAllowed));
    let sent = wait_transfer(&pair.a, Direction::Outgoing, "failed", finished).await;
    assert_eq!(sent.state, TransferState::Failed(Problem::NotAllowed));
    nothing_left(&pair.folder);
    pair.stop().await;
}

#[tokio::test]
async fn a_lost_connection_leaves_nothing() {
    let pair = Pair::start(true, true).await;
    running(&pair, 8 << 20).await;
    pair.sim.as_ref().unwrap().set_blackhole(true);
    let got = wait_transfer(&pair.b, Direction::Incoming, "lost", finished).await;
    assert!(
        matches!(
            got.state,
            TransferState::Failed(Problem::Disconnected | Problem::Stalled)
        ),
        "{got:?}"
    );
    nothing_left(&pair.folder);
    let sent = wait_transfer(&pair.a, Direction::Outgoing, "lost", finished).await;
    assert!(matches!(sent.state, TransferState::Failed(_)), "{sent:?}");
    pair.stop().await;
}

#[tokio::test]
async fn unpairing_aborts_the_transfer() {
    let pair = Pair::start(true, true).await;
    running(&pair, 8 << 20).await;
    pair.b.unpair(pair.a.id()).await.unwrap();
    let got = wait_transfer(&pair.b, Direction::Incoming, "unpaired", finished).await;
    assert_eq!(got.state, TransferState::Failed(Problem::Unpaired));
    nothing_left(&pair.folder);
    pair.stop().await;
}

/// A file transfer shares the session with input (D65): while one runs
/// under loss, a control episode keeps its keepalive and does not end.
#[tokio::test]
async fn control_holds_while_a_file_runs_under_loss() {
    let (a_home, a_id) = new_home("ctl");
    let (b_home, b_id) = new_home("rcv");
    let folder = temp_home("folder");
    let source = temp_home("source");
    let (b, recorder) = {
        trust(&b_home, a_id);
        let recorder = Arc::new(Recorder::default());
        let disk = Arc::new(StandInDisk::default());
        let mut cfg = file_config(b_home, "rcv", &folder, &disk, &[]);
        cfg.injector = Some(Box::new(RecordingInjector(recorder.clone())));
        let node = Node::start(cfg).await.unwrap();
        node.set_local_screens(vec![screen()]);
        (node, recorder)
    };
    let sim = NetSim::start(b.local_addr()).await;
    let (a, _) = start_kvm(a_home, "ctl", false, &[b_id], &[sim.addr]).await;
    ready(&a, b_id).await;
    b.set_allow(a_id, Capability::Control, true).unwrap();
    b.set_allow(a_id, Capability::Files, true).unwrap();
    let mut capture = FakeCapture::attach(&a);
    let (mut ea, mut eb) = (a.subscribe(), b.subscribe());
    a.control(b_id).unwrap();
    wait_for(&mut ea, "controlling", |e| {
        *e == NodeEvent::ControlStarted {
            id: b_id,
            role: ControlRole::Controlling,
        }
    })
    .await;
    sim.set_loss(2);
    // A paced link: about 1.2 MB/s for the file's packets, so 2 MB run for
    // a second or more however fast the machine is.
    sim.set_pace(Duration::from_millis(1));
    let bytes = pattern(2 << 20, 9);
    let path = source.join("dataset.bin");
    std::fs::write(&path, &bytes).unwrap();
    let id = a.send_file(b_id, &path).unwrap();
    let incoming_running = || {
        let list = b.files().transfers;
        list.iter()
            .any(|t| t.state == TransferState::Running && t.done > 0)
    };
    let moves_landed = || {
        let events = recorder.events();
        let moves = events
            .iter()
            .filter(|e| matches!(e, InjectEvent::MoveTo { .. }));
        moves.count()
    };
    // Motions while the file runs: one must land at the receiver while its
    // transfer is still running there, between two checks of its state.
    let mut landed_while_running = false;
    let mut moves = 0;
    while !transfer(&a, id).state.is_finished() {
        let step = if moves % 2 == 0 { 5 } else { -5 };
        let before = moves_landed();
        let running_before = incoming_running();
        // An offset from the parking point, back and forth: each motion moves
        // the peer's pointer, so each lands as a move there.
        capture.motion(960 + step, 540);
        moves += 1;
        tokio::time::sleep(Duration::from_millis(20)).await;
        if running_before && moves_landed() > before && incoming_running() {
            landed_while_running = true;
        }
        assert!(moves < 3000, "the transfer did not end");
    }
    assert_eq!(transfer(&a, id).state, TransferState::Sent);
    assert_eq!(std::fs::read(folder.join("dataset.bin")).unwrap(), bytes);
    assert!(
        landed_while_running,
        "no pointer move landed while the file ran ({moves} motions)"
    );
    assert!(matches!(a.ownership(), Ownership::Controlling { peer, .. } if peer == b_id));
    assert!(matches!(b.ownership(), Ownership::ControlledBy { peer, .. } if peer == a_id));
    for rx in [&mut ea, &mut eb] {
        loop {
            match rx.try_recv() {
                Ok(NodeEvent::ControlEnded { reason, .. }) => panic!("control ended: {reason}"),
                Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(_) => break,
            }
        }
    }
    sim.set_loss(0);
    a.shutdown().await;
    b.shutdown().await;
}

/// A raw peer's session with `b`.
type RawSession = (
    quinn::Connection,
    quinn::Endpoint,
    (quinn::SendStream, quinn::RecvStream),
);

/// Raw peers of `b`: their own sessions, trusted and allowed to send files.
/// `conn` is the first; `others` the rest.
struct Liar {
    b: Node,
    folder: PathBuf,
    disk: Arc<StandInDisk>,
    conn: quinn::Connection,
    _first: (quinn::Endpoint, (quinn::SendStream, quinn::RecvStream)),
    others: Vec<RawSession>,
}

impl Liar {
    async fn new() -> Liar {
        Liar::with_peers(1).await
    }

    async fn with_peers(count: usize) -> Liar {
        let raws: Vec<Identity> = (0..count).map(|_| Identity::generate().unwrap()).collect();
        let (b_home, _) = new_home("recv");
        // Two levels down, so that anything written above it shows.
        let folder = temp_home("liar").join("in").join("folder");
        std::fs::create_dir_all(&folder).unwrap();
        for raw in &raws {
            trust(&b_home, raw.id());
        }
        let disk = Arc::new(StandInDisk::default());
        let b = Node::start(file_config(b_home, "recv", &folder, &disk, &[]))
            .await
            .unwrap();
        let mut sessions = Vec::new();
        for raw in &raws {
            b.set_allow(raw.id(), Capability::Files, true).unwrap();
            let endpoint = raw_endpoint();
            let (conn, send, recv, _) = raw_session_minor(&endpoint, raw, b.local_addr(), 3)
                .await
                .unwrap();
            sessions.push((conn, endpoint, (send, recv)));
        }
        let (conn, endpoint, control) = sessions.remove(0);
        Liar {
            b,
            folder,
            disk,
            conn,
            _first: (endpoint, control),
            others: sessions,
        }
    }

    /// Offers `name` of `size` bytes. The reply and the streams.
    async fn offer(
        &self,
        name: &str,
        size: u64,
    ) -> (FileReply, quinn::SendStream, quinn::RecvStream) {
        Liar::offer_on(&self.conn, name, size).await
    }

    /// The same from the `n`th other raw peer.
    async fn offer_from(
        &self,
        n: usize,
        name: &str,
        size: u64,
    ) -> (FileReply, quinn::SendStream, quinn::RecvStream) {
        Liar::offer_on(&self.others[n].0, name, size).await
    }

    async fn offer_on(
        conn: &quinn::Connection,
        name: &str,
        size: u64,
    ) -> (FileReply, quinn::SendStream, quinn::RecvStream) {
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        let offer = FileOffer {
            name: name.to_string(),
            size,
        };
        write_frame(&mut send, &StreamOpen::File(offer))
            .await
            .unwrap();
        let reply = read_frame(&mut recv).await.unwrap();
        (reply, send, recv)
    }

    /// Offers `name` of `size` bytes and sends `bytes` (any number), then
    /// finishes. The receiver's last frame.
    async fn send(&self, name: &str, size: u64, bytes: &[u8]) -> FileDone {
        let (reply, mut send, mut recv) = self.offer(name, size).await;
        assert_eq!(reply, FileReply::Accepted, "{name:?}");
        let _ = send.write_all(bytes).await;
        let _ = send.finish();
        let done = read_frame(&mut recv).await.unwrap();
        self.settled().await;
        done
    }

    /// Waits until no transfer runs on the receiver.
    async fn settled(&self) {
        let mut rx = self.b.subscribe();
        until(&mut rx, "ended", || {
            let list = self.b.files().transfers;
            list.iter().all(|t| t.state.is_finished())
        })
        .await;
    }

    async fn ended(&self) -> TransferInfo {
        let list = self.b.files().transfers;
        let found = list.into_iter().find(|t| t.state.is_finished());
        found.expect("an ended transfer")
    }

    async fn stop(self) {
        self.conn.close(0u32.into(), b"");
        for (conn, ..) in &self.others {
            conn.close(0u32.into(), b"");
        }
        self.b.shutdown().await;
    }
}

#[tokio::test]
async fn names_from_a_peer_land_only_as_their_leaf() {
    let liar = Liar::new().await;
    for (name, leaf) in [
        ("../../x", "_.._x"),
        ("..\\..\\x", "_. (1)._x"),
        ("/etc/passwd", "_etc_passwd"),
        ("C:\\x", "C__x"),
        ("\\\\server\\share", "__server_share"),
        ("a:stream", "a_stream"),
        ("CON", "_CON"),
        ("con.txt", "_con.txt"),
        ("COM¹", "_COM¹"),
        (".bashrc", "bashrc"),
        (". .", "file"),
        ("...", "file (1)"),
        ("name. . ", "name"),
        ("report\u{202e}fdp.exe", "reportfdp.exe"),
        ("a\0b", "ab"),
        ("", "file (2)"),
        ("🦀.rs", "🦀.rs"),
    ] {
        let done = liar.send(name, 3, b"abc").await;
        assert_eq!(done, FileDone::Saved, "{name:?}");
        let path = liar.folder.join(leaf);
        assert_eq!(std::fs::read(&path).unwrap(), b"abc", "{name:?} -> {leaf}");
    }
    let long = "x".repeat(1000) + ".txt";
    assert_eq!(liar.send(&long, 1, b"y").await, FileDone::Saved);
    let mut kept = names(&liar.folder);
    kept.retain(|n| n.starts_with("xxx"));
    assert_eq!(kept, [format!("{}.txt", "x".repeat(196))]);
    // The receiver shows a name made to hide its extension whole, as saved.
    let padded = format!("{}.pdf.exe", "a".repeat(60));
    assert_eq!(liar.send(&padded, 1, b"z").await, FileDone::Saved);
    let shown = liar.b.files().transfers;
    assert!(shown.iter().any(|t| t.name == padded), "{shown:?}");
    let explorer = liar.send("desktop.ini", 3, b"[x]").await;
    assert_eq!(explorer, FileDone::Saved);
    assert!(liar.folder.join("desktop.ini.txt").exists());
    assert!(!liar.folder.join("desktop.ini").exists());
    // Nothing outside the folder.
    let inside = liar.folder.parent().unwrap();
    assert_eq!(names(inside), ["folder"]);
    assert_eq!(names(inside.parent().unwrap()), ["in"]);
    liar.stop().await;
}

#[tokio::test]
async fn a_sender_that_lies_about_the_size_leaves_nothing() {
    let liar = Liar::new().await;
    // More than it said.
    let done = liar.send("more.bin", 10, &[7; 20]).await;
    assert_eq!(done, FileDone::Failed(FileFailure::WrongSize));
    assert_eq!(
        liar.ended().await.state,
        TransferState::Failed(Problem::WrongSize)
    );
    nothing_left(&liar.folder);
    liar.b.clear_transfers();
    // Less than it said.
    let done = liar.send("less.bin", 100, &[7; 20]).await;
    assert_eq!(done, FileDone::Failed(FileFailure::WrongSize));
    nothing_left(&liar.folder);
    liar.b.clear_transfers();
    // Above the largest file: refused before anything is created.
    liar.b.set_files_limit(1).unwrap();
    let (reply, ..) = liar.offer("huge.iso", 1_000_000_001).await;
    assert_eq!(reply, FileReply::Rejected(FileRefusal::TooLarge));
    nothing_left(&liar.folder);
    assert_eq!(
        liar.ended().await.state,
        TransferState::Refused(Problem::TooLarge)
    );
    // A name over 1024 bytes.
    let (reply, ..) = liar.offer(&"n".repeat(1025), 1).await;
    assert_eq!(reply, FileReply::Rejected(FileRefusal::Invalid));
    nothing_left(&liar.folder);
    // An empty file is a file.
    assert_eq!(liar.send("empty", 0, &[]).await, FileDone::Saved);
    liar.stop().await;
}

#[tokio::test]
async fn one_file_at_a_time_from_each_device() {
    let liar = Liar::new().await;
    let (first, _send, _recv) = liar.offer("one.bin", 100).await;
    assert_eq!(first, FileReply::Accepted);
    let (second, ..) = liar.offer("two.bin", 100).await;
    assert_eq!(second, FileReply::Rejected(FileRefusal::Busy));
    liar.stop().await;
}

/// Two peers whose files each fit, but not together: the second is refused
/// for the bytes the first still has to write.
#[tokio::test]
async fn running_transfers_count_against_the_free_space() {
    let liar = Liar::with_peers(2).await;
    liar.disk.free.store(KEEP_FREE + 1500, Ordering::Relaxed);
    let (first, _send, _recv) = liar.offer("one.bin", 1000).await;
    assert_eq!(first, FileReply::Accepted);
    let (second, ..) = liar.offer_from(0, "two.bin", 1000).await;
    assert_eq!(second, FileReply::Rejected(FileRefusal::DiskFull));
    let (third, ..) = liar.offer_from(0, "three.bin", 500).await;
    assert_eq!(third, FileReply::Accepted);
    liar.stop().await;
}

#[tokio::test]
async fn a_sender_reset_or_stall_removes_the_part() {
    let liar = Liar::new().await;
    let (reply, mut send, _recv) = liar.offer("cut.bin", 100).await;
    assert_eq!(reply, FileReply::Accepted);
    send.write_all(&[1; 50]).await.unwrap();
    send.reset(file_code::CANCELLED).unwrap();
    let mut rx = liar.b.subscribe();
    until(&mut rx, "cancelled", || {
        liar.b
            .files()
            .transfers
            .iter()
            .any(|t| t.state.is_finished())
    })
    .await;
    assert_eq!(
        liar.ended().await.state,
        TransferState::Cancelled { by_peer: true }
    );
    nothing_left(&liar.folder);
    liar.stop().await;
}

#[tokio::test]
async fn an_older_peer_is_never_offered_a_file() {
    let raw = Identity::generate().unwrap();
    let (a_home, _) = new_home("send");
    trust(&a_home, raw.id());
    let a = start_at(a_home, localhost(), "send").await;
    let endpoint = raw_endpoint();
    let (conn, _send, _recv, _) = raw_session_minor(&endpoint, &raw, a.local_addr(), 2)
        .await
        .unwrap();
    ready_session(&a, raw.id()).await;
    let source = temp_home("source");
    let path = source.join("notes.txt");
    std::fs::write(&path, b"hi").unwrap();
    let refused = a.send_file(raw.id(), &path);
    assert!(
        matches!(&refused, Err(Error::Config(m)) if m.contains("cannot receive files")),
        "{refused:?}"
    );
    assert!(a.files().transfers.is_empty());
    conn.close(0u32.into(), b"");
    a.shutdown().await;
}

/// A crash or a kill leaves the reserved file and the part; the record in
/// the home lists them while the transfer runs, and the next start removes
/// them, except a reserved file someone wrote into.
#[tokio::test]
async fn the_next_start_removes_what_a_crash_left() {
    let pair = Pair::start(true, true).await;
    running(&pair, 8 << 20).await;
    let record = std::fs::read_to_string(pair.b_home.join("files-partial.json")).unwrap();
    assert!(record.contains("movie.mkv.wsf-part"), "{record}");
    // The part was marked when it was created, before any byte.
    let part = pair.folder.join(format!("movie.mkv{PART_SUFFIX}"));
    assert_eq!(*pair.disk.marked.lock().unwrap(), [part]);
    pair.stop().await;

    // What a killed node leaves: two listed pairs, one placeholder written
    // into since, one pair that is not a pair, and a file of the user's.
    let home = temp_home("crashed");
    let folder = temp_home("folder");
    let write = |name: &str, bytes: &[u8]| std::fs::write(folder.join(name), bytes).unwrap();
    write("a.bin", b"");
    write("a.bin.wsf-part", b"half");
    write("b.bin", b"the user's own");
    write("b.bin.wsf-part", b"half");
    write("c.txt", b"");
    write("other.wsf-part", b"not ours");
    let pair_of = |reserved: &str, part: &str| serde_json::json!({"reserved": folder.join(reserved), "part": folder.join(part)});
    let listed = serde_json::json!({"partial": [
        pair_of("a.bin", "a.bin.wsf-part"),
        pair_of("b.bin", "b.bin.wsf-part"),
        pair_of("c.txt", "other.wsf-part"),
    ]});
    std::fs::write(home.join("files-partial.json"), listed.to_string()).unwrap();
    let disk = Arc::new(StandInDisk::default());
    let node = Node::start(file_config(home.clone(), "restarted", &folder, &disk, &[]))
        .await
        .unwrap();
    assert_eq!(names(&folder), ["b.bin", "c.txt", "other.wsf-part"]);
    assert_eq!(
        std::fs::read(folder.join("b.bin")).unwrap(),
        b"the user's own"
    );
    let record = std::fs::read_to_string(home.join("files-partial.json")).unwrap();
    assert!(!record.contains("bin"), "{record}");
    node.shutdown().await;
}

/// The placeholder of a running transfer replaced by the user's own file:
/// the received file never replaces it and takes the next name.
#[tokio::test]
async fn a_file_put_in_the_reserved_place_is_never_replaced() {
    let pair = Pair::start(true, true).await;
    let (_, bytes) = running(&pair, 1 << 20).await;
    let reserved = pair.folder.join("movie.mkv");
    std::fs::remove_file(&reserved).unwrap();
    std::fs::write(&reserved, b"the user's own").unwrap();
    pair.sim.as_ref().unwrap().hold(false);
    let got = wait_transfer(&pair.b, Direction::Incoming, "saved", finished).await;
    assert_eq!(got.state, TransferState::Saved);
    let saved = pair.folder.join("movie (1).mkv");
    assert_eq!(got.file.as_deref(), Some(saved.as_path()));
    assert_eq!(std::fs::read(&reserved).unwrap(), b"the user's own");
    assert_eq!(std::fs::read(&saved).unwrap(), bytes);
    assert_eq!(names(&pair.folder), ["movie (1).mkv", "movie.mkv"]);
    pair.stop().await;
}

/// Files queued for a device wait while its connection is down and go when
/// it is back, instead of failing one by one.
#[tokio::test]
async fn queued_files_wait_for_the_connection() {
    let pair = Pair::start(true, true).await;
    let sim = pair.sim.as_ref().unwrap();
    let (first, _) = running(&pair, 8 << 20).await;
    let queued: Vec<(u32, Vec<u8>)> = (0..3)
        .map(|i| {
            let (path, bytes) = pair.file(&format!("q{i}.bin"), 50_000, i);
            (pair.a.send_file(pair.b.id(), &path).unwrap(), bytes)
        })
        .collect();
    sim.set_blackhole(true);
    let mut rx = pair.a.subscribe();
    let b_id = pair.b.id();
    until(&mut rx, "connection lost", || {
        let gone = pair
            .a
            .peers()
            .iter()
            .all(|p| p.peer.id != b_id || p.session.is_none());
        gone && transfer(&pair.a, first).state.is_finished()
    })
    .await;
    for (id, _) in &queued {
        assert_eq!(
            transfer(&pair.a, *id).state,
            TransferState::Waiting,
            "{:?}",
            pair.a.files().transfers
        );
    }
    sim.hold(false);
    sim.set_blackhole(false);
    until(&mut rx, "queued files sent", || {
        queued
            .iter()
            .all(|(id, _)| transfer(&pair.a, *id).state == TransferState::Sent)
    })
    .await;
    for (i, (_, bytes)) in queued.iter().enumerate() {
        let saved = std::fs::read(pair.folder.join(format!("q{i}.bin"))).unwrap();
        assert_eq!(&saved, bytes);
    }
    assert!(matches!(
        transfer(&pair.a, first).state,
        TransferState::Failed(_)
    ));
    pair.stop().await;
}

/// A node in `home` that a raw peer offers a file larger than it takes: the
/// refused transfer it lists for that, with its whole list, once it stopped.
async fn refuse_one(home: &Path, folder: &Path) -> (TransferInfo, Vec<TransferInfo>) {
    let raw = Identity::generate().unwrap();
    trust(home, raw.id());
    let disk = Arc::new(StandInDisk::default());
    let node = Node::start(file_config(home.to_path_buf(), "again", folder, &disk, &[]))
        .await
        .unwrap();
    node.set_allow(raw.id(), Capability::Files, true).unwrap();
    let endpoint = raw_endpoint();
    let (conn, _send, _recv, _) = raw_session_minor(&endpoint, &raw, node.local_addr(), 3)
        .await
        .unwrap();
    let (reply, ..) = Liar::offer_on(&conn, "huge.bin", u64::MAX).await;
    assert_eq!(reply, FileReply::Rejected(FileRefusal::TooLarge));
    conn.close(0u32.into(), b"");
    node.shutdown().await;
    let list = node.files().transfers;
    let new = list.iter().find(|t| t.peer == raw.id()).unwrap().clone();
    (new, list)
}

/// A client may still follow a number from before the restart: it must never
/// name another file.
#[tokio::test]
async fn finished_transfers_survive_a_restart_and_the_numbers_go_on() {
    let pair = Pair::new(true).await;
    let (path, _) = pair.file("report.pdf", 1000, 1);
    pair.a.send_file(pair.b.id(), &path).unwrap();
    wait_transfer(&pair.a, Direction::Outgoing, "sent", finished).await;
    let saved = wait_transfer(&pair.b, Direction::Incoming, "saved", finished).await;
    assert!(saved.at_ms > 0);
    let (home, folder) = (pair.b_home.clone(), pair.folder.clone());
    pair.stop().await;

    let (refused, list) = refuse_one(&home, &folder).await;
    assert!(refused.id > saved.id, "{} after {}", refused.id, saved.id);
    assert_eq!(list, [refused.clone(), saved.clone()]);

    // Cleared ones do not come back.
    let disk = Arc::new(StandInDisk::default());
    let node = Node::start(file_config(home.clone(), "again", &folder, &disk, &[]))
        .await
        .unwrap();
    assert_eq!(node.files().transfers, [refused, saved]);
    assert_eq!(node.clear_transfers(), 2);
    node.shutdown().await;
    let (_, list) = refuse_one(&home, &folder).await;
    assert_eq!(list.len(), 1);
}

#[tokio::test]
async fn a_damaged_history_is_ignored_and_then_replaced() {
    let (home, _) = new_home("damaged");
    let folder = temp_home("folder");
    let file = home.join("transfers.json");
    let one = |id: u32, state: &str| {
        serde_json::json!({"id": id, "peer": DeviceId([7; 32]), "direction": "incoming",
            "name": "x", "size": 1, "done": 1, "state": state})
    };
    // Cut off, not a list, one still running, and a number with none after it.
    let odd = serde_json::json!([one(1, "running"), one(u32::MAX, "saved")]).to_string();
    for text in ["[{\"id\":1,", "{}", odd.as_str()] {
        std::fs::write(&file, text).unwrap();
        let (refused, list) = refuse_one(&home, &folder).await;
        assert_eq!((refused.id, list.len()), (1, 1), "{text}");
    }
    let (second, list) = refuse_one(&home, &folder).await;
    assert_eq!((second.id, list.len()), (2, 2), "the file was replaced");
}

/// Both devices dial after an outage, so two sessions can meet while a waiting
/// file already runs on the one that loses. The receiver must say that it is
/// not a failure, and the file sent again must get its own name.
#[tokio::test]
async fn a_receiver_gives_a_file_up_for_a_newer_session_and_takes_it_there() {
    let raw = Identity::generate().unwrap();
    let (home, _) = new_home("recv");
    trust(&home, raw.id());
    let folder = temp_home("folder");
    let disk = Arc::new(StandInDisk::default());
    let node = Node::start(file_config(home, "recv", &folder, &disk, &[]))
        .await
        .unwrap();
    node.set_allow(raw.id(), Capability::Files, true).unwrap();
    let endpoint = raw_endpoint();
    let old = raw_session_minor(&endpoint, &raw, node.local_addr(), 4);
    let old = old.await.unwrap();
    let (reply, mut send, mut recv) = Liar::offer_on(&old.0, "notes.txt", 100).await;
    assert_eq!(reply, FileReply::Accepted);
    send.write_all(&[1; 50]).await.unwrap();

    let new = raw_session_minor(&endpoint, &raw, node.local_addr(), 4);
    let new = new.await.unwrap();
    let (reply, mut again, mut last) = Liar::offer_on(&new.0, "notes.txt", 3).await;
    assert_eq!(reply, FileReply::Accepted);
    again.write_all(b"all").await.unwrap();
    again.finish().unwrap();
    let done: FileDone = read_frame(&mut last).await.unwrap();
    assert_eq!(done, FileDone::Saved);
    assert_eq!(names(&folder), ["notes.txt"]);
    let code = timeout(WAIT, recv.received_reset()).await.unwrap();
    assert_eq!(code.unwrap(), Some(file_code::REPLACED));
    node.shutdown().await;
}

#[tokio::test]
async fn a_file_given_up_for_a_newer_session_is_sent_again_there() {
    let raw = Identity::generate().unwrap();
    let (home, _) = new_home("send");
    trust(&home, raw.id());
    let source = temp_home("source");
    let path = source.join("notes.txt");
    std::fs::write(&path, b"all of it").unwrap();
    let disk = Arc::new(StandInDisk::default());
    let node = Node::start(file_config(home, "send", &source, &disk, &[]))
        .await
        .unwrap();
    let endpoint = raw_endpoint();
    let old = raw_session_minor(&endpoint, &raw, node.local_addr(), 4);
    let old = old.await.unwrap();
    let mut events = node.subscribe();
    let id = node.send_file(raw.id(), &path).unwrap();
    let accept = async |conn: &quinn::Connection| {
        let (mut send, mut recv) = timeout(WAIT, conn.accept_bi()).await.unwrap().unwrap();
        let open: StreamOpen = read_frame(&mut recv).await.unwrap();
        assert!(matches!(open, StreamOpen::File(_)));
        write_frame(&mut send, &FileReply::Accepted).await.unwrap();
        (send, recv)
    };
    let (mut send, mut recv) = accept(&old.0).await;
    // Everything was sent before the receiver gives it up.
    assert_eq!(recv.read_to_end(100).await.unwrap(), b"all of it");
    send.reset(file_code::REPLACED).unwrap();
    let new = raw_session_minor(&endpoint, &raw, node.local_addr(), 4);
    let new = new.await.unwrap();
    old.0.close(0x12u32.into(), b"");

    let (mut send, mut recv) = accept(&new.0).await;
    assert_eq!(recv.read_to_end(100).await.unwrap(), b"all of it");
    write_frame(&mut send, &FileDone::Saved).await.unwrap();
    let state = || {
        let list = node.files().transfers;
        list.iter().find(|t| t.id == id).unwrap().state
    };
    until(&mut events, "sent", || state().is_finished()).await;
    assert_eq!(state(), TransferState::Sent);
    node.shutdown().await;
}
