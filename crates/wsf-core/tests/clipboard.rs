//! Loopback integration tests for the shared clipboard. Both nodes get a fake
//! clipboard that the test changes and inspects; no real clipboard is
//! touched. Copied and received files live in temporary folders. Everything
//! binds 127.0.0.1.

mod support;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use support::*;
use tokio::sync::{Notify, broadcast};
use wsf_core::clip::{Clip, ClipInfo, ClipKind, ClipProblem, ClipState, Pixels, encode_png};
use wsf_core::protocol::{
    ClipDone, ClipFailure, ClipOffer, ClipPart, ClipRefusal, ClipReply, Control, MAX_CLIPBOARD,
    StreamOpen, read_frame, write_frame,
};
use wsf_core::{Capability, Clipboard, DeviceId, Identity, Node, NodeEvent};

#[derive(Default)]
struct Board {
    counter: u64,
    clip: Option<Clip>,
    /// What the node wrote, in order.
    written: Vec<Clip>,
    /// Calls of `changes` and `read`.
    touched: usize,
    reads: usize,
    /// The node read the counter after its last write, so what comes now is
    /// another program's change.
    settled: bool,
}

/// A clipboard the test controls. Clones share one board.
#[derive(Clone, Default)]
struct Fake(Arc<(Mutex<Board>, Notify)>);

impl Fake {
    fn board(&self) -> MutexGuard<'_, Board> {
        self.0.0.lock().unwrap()
    }

    /// A local copy, as an app would make it.
    fn copy(&self, text: &str) {
        self.copy_clip(Clip::text(text));
    }

    fn copy_clip(&self, clip: Clip) {
        let mut board = self.board();
        board.counter += 1;
        board.clip = Some(clip);
    }

    /// A program sets the content that is there again, as a clipboard manager
    /// does, after `change`. Waits until the node read it.
    async fn set_again(&self, change: impl FnOnce(&mut Clip)) {
        let reads = {
            let mut board = self.board();
            board.counter += 1;
            change(board.clip.as_mut().unwrap());
            board.reads
        };
        self.wait_read_after(reads).await;
    }

    /// The texts of what the node wrote.
    fn written(&self) -> Vec<String> {
        let board = self.board();
        let text = |clip: &Clip| clip.text.clone().unwrap_or_default();
        board.written.iter().map(text).collect()
    }

    /// The `n`th clip the node wrote, once it did.
    async fn nth(&self, n: usize) -> Clip {
        self.wait("a clip", |b| b.settled && b.written.len() > n)
            .await;
        self.board().written[n].clone()
    }

    fn reads(&self) -> usize {
        self.board().reads
    }

    async fn wait(&self, what: &str, mut pred: impl FnMut(&Board) -> bool) {
        let result = tokio::time::timeout(WAIT, async {
            loop {
                let changed = self.0.1.notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                if pred(&self.board()) {
                    return;
                }
                changed.await;
            }
        })
        .await;
        result.unwrap_or_else(|_| panic!("timed out waiting for {what}"));
    }

    /// Waits until the node wrote `text`.
    async fn wait_written(&self, text: &str) {
        let wrote = |b: &Board| b.written.iter().any(|w| w.text.as_deref() == Some(text));
        self.wait(text, |b| b.settled && wrote(b)).await;
    }

    /// Waits until the node read the clipboard after `reads` earlier reads.
    async fn wait_read_after(&self, reads: usize) {
        self.wait("a read", |b| b.reads > reads).await;
    }
}

impl Clipboard for Fake {
    fn changes(&mut self) -> u64 {
        let counter = {
            let mut board = self.board();
            board.touched += 1;
            board.settled = true;
            board.counter
        };
        self.0.1.notify_waiters();
        counter
    }

    fn read(&mut self) -> wsf_core::Result<Option<Clip>> {
        let clip = {
            let mut board = self.board();
            board.touched += 1;
            board.reads += 1;
            board.clip.clone()
        };
        self.0.1.notify_waiters();
        Ok(clip)
    }

    fn write(&mut self, clip: &Clip) -> wsf_core::Result<()> {
        {
            let mut board = self.board();
            board.counter += 1;
            board.clip = Some(clip.clone());
            board.written.push(clip.clone());
            board.settled = false;
        }
        self.0.1.notify_waiters();
        Ok(())
    }
}

/// A node in `home` with a fake clipboard, trusting `trusted` and dialing
/// only `dial`.
async fn start(
    home: PathBuf,
    name: &str,
    trusted: &[DeviceId],
    dial: &[SocketAddr],
) -> (Node, Fake) {
    for id in trusted {
        trust(&home, *id);
    }
    let fake = Fake::default();
    let mut cfg = config(home, localhost(), name);
    cfg.manual_addrs = dial.to_vec();
    cfg.clipboard = Some(Box::new(fake.clone()));
    (Node::start(cfg).await.unwrap(), fake)
}

/// Two connected nodes, `a` dialing `b`, neither allowing the other.
async fn connected() -> (Node, Fake, Node, Fake) {
    let (a_home, a_id) = new_home("clip-a");
    let (b_home, b_id) = new_home("clip-b");
    let (b, fb) = start(b_home, "clip-b", &[a_id], &[]).await;
    let (a, fa) = start(a_home, "clip-a", &[b_id], &[b.local_addr()]).await;
    ready(&a, b_id).await;
    ready(&b, a_id).await;
    (a, fa, b, fb)
}

fn is_shared(id: DeviceId, shared: bool) -> impl FnMut(&NodeEvent) -> bool {
    move |e| *e == NodeEvent::Clipboard { id, shared }
}

async fn wait_shared(events: &mut broadcast::Receiver<NodeEvent>, id: DeviceId, shared: bool) {
    let what = if shared { "shared" } else { "no longer shared" };
    wait_for(events, what, is_shared(id, shared)).await;
}

fn set(node: &Node, peer: DeviceId, allow: bool) {
    node.set_allow(peer, Capability::Clipboard, allow).unwrap();
}

/// `node` copies `text`; `peer` writes it.
async fn copy_arrives(from: &Fake, to: &Fake, text: &str) {
    from.copy(text);
    to.wait_written(text).await;
}

#[tokio::test]
async fn text_flows_both_ways_only_while_both_allow() {
    let (a, fa, b, fb) = connected().await;
    let (mut ea, mut eb) = (a.subscribe(), b.subscribe());
    fa.copy("copied before");

    // Only `a` allows: nothing is shared, and neither clipboard is touched.
    set(&a, b.id(), true);
    fa.copy("copied while only one side allows");
    a.ping(b.id(), 2).await.unwrap();
    b.ping(a.id(), 2).await.unwrap();
    assert_eq!(fa.board().touched, 0, "a's clipboard is untouched");
    assert_eq!(fb.board().touched, 0, "b's clipboard is untouched");
    assert!(!a.peers()[0].clipboard_shared);

    set(&b, a.id(), true);
    wait_shared(&mut ea, b.id(), true).await;
    wait_shared(&mut eb, a.id(), true).await;
    assert!(a.peers()[0].clipboard_shared && b.peers()[0].clipboard_shared);
    // Long enough for the watcher to have read and sent an older copy.
    let touched = fa.board().touched;
    fa.wait("three polls", |b| b.touched >= touched + 3).await;

    // Only copies made after sharing started go out, in both directions,
    // and each is written once.
    copy_arrives(&fa, &fb, "from a").await;
    assert_eq!(fb.written(), ["from a"]);
    // b does not read what it wrote, and does not send it back when it does.
    fb.set_again(|_| {}).await;
    copy_arrives(&fb, &fa, "from b").await;
    assert_eq!(fa.written(), ["from b"]);
    fa.set_again(|_| {}).await;
    copy_arrives(&fa, &fb, "again").await;
    assert_eq!(fb.written(), ["from a", "again"]);
    assert_eq!(fa.written(), ["from b"]);

    // A text over the limit is not sent.
    let reads = fa.reads();
    fa.copy(&"x".repeat(MAX_CLIPBOARD + 1));
    fa.wait_read_after(reads).await;
    copy_arrives(&fa, &fb, "small").await;
    assert_eq!(fb.written(), ["from a", "again", "small"]);
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn deny_on_either_side_stops_the_next_copy_at_once() {
    let (a, fa, b, fb) = connected().await;
    let (mut ea, mut eb) = (a.subscribe(), b.subscribe());
    set(&a, b.id(), true);
    set(&b, a.id(), true);
    wait_shared(&mut ea, b.id(), true).await;
    wait_shared(&mut eb, a.id(), true).await;

    for (node, fake, peer, other) in [(&a, &fa, &b, &fb), (&b, &fb, &a, &fa)] {
        // The copy right after `deny` stays here, even before the peer
        // knows: the peer still allows this device and would write it.
        let mut events = node.subscribe();
        set(node, peer.id(), false);
        wait_shared(&mut events, peer.id(), false).await;
        fake.copy(&format!("{} after deny", node.name()));
        // Allowed again: only later copies go out.
        set(node, peer.id(), true);
        wait_shared(&mut events, peer.id(), true).await;
        let again = format!("{} allowed again", node.name());
        copy_arrives(fake, other, &again).await;
        assert_eq!(other.written(), [again]);
    }
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn disconnect_ends_sharing() {
    let (a, _fa, b, _fb) = connected().await;
    let (mut ea, mut eb) = (a.subscribe(), b.subscribe());
    set(&a, b.id(), true);
    set(&b, a.id(), true);
    wait_shared(&mut ea, b.id(), true).await;
    wait_shared(&mut eb, a.id(), true).await;
    b.shutdown().await;
    wait_shared(&mut ea, b.id(), false).await;
    assert!(!a.peers()[0].clipboard_shared);
    a.shutdown().await;
}

/// Sends one clipboard stream as a raw peer and waits until the node has
/// handled it (it finishes its half then).
async fn send_raw(conn: &quinn::Connection, bytes: &[u8]) {
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    write_frame(&mut send, &StreamOpen::Clipboard)
        .await
        .unwrap();
    // Refused when the node stops reading over the limit.
    let _ = send.write_all(bytes).await;
    let _ = send.finish();
    recv.read_to_end(16).await.unwrap();
}

#[tokio::test]
async fn receiver_writes_only_allowed_valid_text_within_the_limit() {
    let raw = Identity::generate().unwrap();
    let (b_home, _) = new_home("clip-recv");
    let (b, fb) = start(b_home, "clip-recv", &[raw.id()], &[]).await;
    let endpoint = raw_endpoint();
    let (conn, _send, _recv, _) = raw_session(&endpoint, &raw, b.local_addr()).await.unwrap();

    send_raw(&conn, b"not allowed yet").await;
    assert!(
        fb.written().is_empty(),
        "text from a peer that is not allowed"
    );
    set(&b, raw.id(), true);
    send_raw(&conn, &[b'o', b'k', 0xff, 0xfe]).await;
    assert!(fb.written().is_empty(), "invalid UTF-8");
    send_raw(&conn, &vec![b'x'; MAX_CLIPBOARD + 1]).await;
    assert!(fb.written().is_empty(), "over the limit");
    send_raw(&conn, "allowed é".as_bytes()).await;
    assert_eq!(fb.written(), ["allowed é"]);
    let largest = "y".repeat(MAX_CLIPBOARD);
    send_raw(&conn, largest.as_bytes()).await;
    assert_eq!(fb.written().len(), 2, "exactly the limit is accepted");
    // The raw peer never offered its clipboard: b does not read its own.
    assert_eq!(fb.reads(), 0);
    set(&b, raw.id(), false);
    send_raw(&conn, b"withdrawn").await;
    assert_eq!(fb.written().len(), 2, "permission withdrawn");
    conn.close(0u32.into(), b"");
    b.shutdown().await;
}

/// Two nodes that share their clipboards both ways, `a` dialing `b`; with
/// `files` each may send the other files. With `sim` `a` reaches `b` through
/// the impairment proxy.
struct Pair {
    a: Node,
    fa: Fake,
    b: Node,
    fb: Fake,
    /// The received files of `b`.
    folder: PathBuf,
    /// Files to copy live here.
    source: PathBuf,
    sim: Option<NetSim>,
}

impl Pair {
    async fn new(files: bool, impaired: bool) -> Pair {
        let (a_home, a_id) = new_home("clip-a");
        let (b_home, b_id) = new_home("clip-b");
        let folder = b_home.join("clipboard");
        // An earlier run was killed.
        std::fs::create_dir_all(folder.join("7")).unwrap();
        std::fs::write(folder.join("7").join("old.txt"), "old").unwrap();
        let (b, fb) = start(b_home, "clip-b", &[a_id], &[]).await;
        assert!(!folder.exists(), "the start deletes leftovers");
        let sim = match impaired {
            true => Some(NetSim::start(b.local_addr()).await),
            false => None,
        };
        let dial = sim.as_ref().map_or(b.local_addr(), |s| s.addr);
        let (a, fa) = start(a_home, "clip-a", &[b_id], &[dial]).await;
        ready(&a, b_id).await;
        ready(&b, a_id).await;
        let (mut ea, mut eb) = (a.subscribe(), b.subscribe());
        for (node, peer) in [(&a, b_id), (&b, a_id)] {
            set(node, peer, true);
            node.set_allow(peer, Capability::Files, files).unwrap();
        }
        wait_shared(&mut ea, b_id, true).await;
        wait_shared(&mut eb, a_id, true).await;
        Pair {
            a,
            fa,
            b,
            fb,
            folder,
            source: temp_home("clip-source"),
            sim,
        }
    }

    /// Writes a file and gives its path.
    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.source.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        path
    }

    /// `a` copies files too large to arrive while the proxy holds data, and
    /// `b` has begun to take them.
    async fn files_on_their_way(&self) {
        let path = self.file("long.bin", &vec![7; 8 << 20]);
        let sim = self.sim.as_ref().unwrap();
        sim.hold(false);
        sim.set_pace(std::time::Duration::from_millis(1));
        self.fa.copy_clip(files([path]));
        newest(&self.b, "bytes", |c| c.peers[0].done > 0).await;
        sim.hold(true);
        assert!(!in_folder(&self.folder).is_empty());
    }

    async fn stop(self) {
        self.a.shutdown().await;
        self.b.shutdown().await;
        assert!(in_folder(&self.folder).is_empty(), "nothing outlives it");
    }
}

fn files(paths: impl IntoIterator<Item = PathBuf>) -> Clip {
    Clip {
        files: paths.into_iter().collect(),
        ..Clip::default()
    }
}

fn formatted(text: &str) -> Clip {
    Clip {
        html: Some(format!("<b>{text}</b>")),
        rtf: Some(format!("{{\\rtf1 {text}}}").into_bytes()),
        ..Clip::text(text)
    }
}

/// A picture of one colour, wider than its thumbnail.
fn picture(grey: u8) -> Clip {
    let pixels = Pixels {
        width: 480,
        height: 10,
        rgba: [grey, grey, grey, 255].repeat(4800),
    };
    Clip {
        png: Some(encode_png(&pixels).unwrap()),
        ..Clip::default()
    }
}

/// The folders of received clips in `folder`.
fn in_folder(folder: &Path) -> Vec<PathBuf> {
    let list = std::fs::read_dir(folder).into_iter().flatten();
    list.map(|e| e.unwrap().path()).collect()
}

/// The newest entry of the history once `pred` holds for it.
async fn newest(node: &Node, what: &str, pred: impl Fn(&ClipInfo) -> bool) -> ClipInfo {
    let mut events = node.subscribe();
    let first = || node.clips().into_iter().next().filter(|c| pred(c));
    until(&mut events, what, || first().is_some()).await;
    first().unwrap()
}

/// The state of the only way of the newest entry once it ended.
async fn ended(node: &Node) -> ClipState {
    let over = |c: &ClipInfo| c.peers.first().is_some_and(|p| !p.state.is_running());
    newest(node, "an end", over).await.peers[0].state
}

#[tokio::test]
async fn formatted_text_an_image_and_files_arrive_on_the_other_clipboard() {
    let pair = Pair::new(true, false).await;
    let mut events = pair.b.subscribe();
    let text = formatted("private words");
    pair.fa.copy_clip(text.clone());
    assert!(pair.fb.nth(0).await == text);
    assert_eq!(ended(&pair.a).await, ClipState::Pasted);
    let got = newest(&pair.b, "text", |c| c.can_copy).await;
    assert_eq!(
        (got.kind, got.from),
        (ClipKind::FormattedText, Some(pair.a.id()))
    );
    assert_eq!(got.preview, "private words");

    pair.fa.copy_clip(picture(1));
    assert!(pair.fb.nth(1).await == picture(1));
    let got = newest(&pair.b, "image", |c| c.thumbnail).await;
    assert_eq!((got.width, got.height), (480, 10));
    let small = pair.b.clip_thumbnail(got.id).unwrap();
    let small = wsf_core::clip::decode_png(&small).unwrap();
    assert_eq!((small.width, small.height), (240, 5));

    // Two files of one name, and an empty one that Windows would parse.
    let sent = [
        ("one/private.txt", "1"),
        ("two/private.txt", "22"),
        ("x.url", ""),
    ];
    let paths = sent.map(|(name, text)| pair.file(name, text.as_bytes()));
    pair.fa.copy_clip(files(paths));
    let got = pair.fb.nth(2).await.files;
    let names = got.iter().map(|f| f.file_name().unwrap().to_str().unwrap());
    assert_eq!(
        names.collect::<Vec<_>>(),
        ["private.txt", "private (1).txt", "x.url.txt"]
    );
    for (path, (_, text)) in got.iter().zip(sent) {
        assert!(path.starts_with(&pair.folder));
        assert_eq!(std::fs::read_to_string(path).unwrap(), text);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = path.metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o111, 0, "never executable: {mode:o}");
        }
    }
    let done = newest(&pair.a, "sent", |c| c.peers[0].state == ClipState::Pasted).await;
    assert_eq!((done.count, done.size, done.peers[0].done), (3, 3, 3));

    let mut shown = format!("{:?}{:?}", pair.a.clips(), pair.b.clips());
    while let Ok(event) = events.try_recv() {
        shown += &format!("{event:?}");
    }
    assert!(!shown.contains("private"), "{shown}");
    pair.stop().await;
}

/// What this node wrote comes back from the OS re-encoded or spelled
/// differently: it is still not a new copy.
#[tokio::test]
async fn what_a_peer_sent_never_goes_back_however_it_reads() {
    let pair = Pair::new(true, false).await;
    pair.fa.copy_clip(formatted("words"));
    pair.fb.nth(0).await;
    let html = |clip: &mut Clip| clip.html = Some("<html><b>words</b></html>".into());
    pair.fb.set_again(html).await;

    pair.fa.copy_clip(picture(2));
    let png = pair.fb.nth(1).await.png.unwrap();
    let mut other = Vec::new();
    let mut encoder = png::Encoder::new(&mut other, 480, 10);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_compression(png::Compression::NoCompression);
    let mut writer = encoder.write_header().unwrap();
    writer
        .write_image_data(&[2, 2, 2, 255].repeat(4800))
        .unwrap();
    writer.finish().unwrap();
    assert!(png != other);
    pair.fb.set_again(|clip| clip.png = Some(other)).await;

    pair.fa.copy_clip(files([pair.file("a.txt", b"a")]));
    pair.fb.nth(2).await;
    let respell = |clip: &mut Clip| {
        let path = &mut clip.files[0];
        *path = match cfg!(windows) {
            true => path.to_str().unwrap().to_uppercase().into(),
            false => path.parent().unwrap().join(".").join("..").join(
                path.strip_prefix(path.parent().unwrap().parent().unwrap())
                    .unwrap(),
            ),
        };
        assert!(path.exists());
    };
    pair.fb.set_again(respell).await;

    // A copy of b's own is the first and only thing that goes to a.
    copy_arrives(&pair.fb, &pair.fa, "from b").await;
    assert_eq!(pair.fa.written(), ["from b"]);
    pair.stop().await;
}

#[tokio::test]
async fn files_need_the_files_permission_and_the_sender_says_so() {
    let pair = Pair::new(false, false).await;
    pair.fa.copy_clip(files([pair.file("a.txt", b"a")]));
    let refused = ClipState::Failed(ClipProblem::FilesNotAllowed);
    assert_eq!(ended(&pair.a).await, refused);
    assert!(pair.b.clips().is_empty(), "no trace on the receiver");
    assert!(pair.fb.board().written.is_empty());
    // The same files again, once they are allowed.
    pair.b
        .set_allow(pair.a.id(), Capability::Files, true)
        .unwrap();
    pair.fa.set_again(|_| {}).await;
    assert_eq!(pair.fb.nth(0).await.files.len(), 1);
    pair.stop().await;
}

#[tokio::test]
async fn what_cannot_go_is_listed_with_the_reason() {
    let pair = Pair::new(true, false).await;
    let big = pair.file("big.bin", b"");
    let handle = std::fs::File::options().write(true).open(&big).unwrap();
    handle.set_len(200_000_001).unwrap();
    let small = pair.file("small.txt", b"s");
    let copies = [
        (
            files([small.clone(), pair.source.clone()]),
            ClipProblem::Folder,
        ),
        (files([big]), ClipProblem::TooLarge),
        (files(vec![small; 101]), ClipProblem::TooMany),
        (files([pair.source.join("gone")]), ClipProblem::Unreadable),
        (
            Clip::text("x".repeat(MAX_CLIPBOARD + 1)),
            ClipProblem::TooLarge,
        ),
        (
            Clip {
                image_too_large: true,
                ..Clip::default()
            },
            ClipProblem::TooLarge,
        ),
    ];
    for (i, (clip, problem)) in copies.into_iter().enumerate() {
        let kind = clip.kind();
        pair.fa.copy_clip(clip);
        let id = i as u32 + 1;
        let entry = newest(&pair.a, "an entry", |c| c.id == id).await;
        assert_eq!((entry.kind, entry.problem), (kind, Some(problem)));
        assert!(!entry.can_copy && entry.peers.is_empty());
    }
    // Formatting over its limit is left out, the text goes.
    let mut clip = formatted("words");
    clip.html = Some("h".repeat(4 * 1024 * 1024 + 1));
    pair.fa.copy_clip(clip);
    let got = pair.fb.nth(0).await;
    assert!(got.html.is_none() && got.rtf.is_some());
    assert_eq!(pair.fb.written(), ["words"]);
    pair.stop().await;
}

#[tokio::test]
async fn a_newer_copy_wins_over_files_that_still_arrive() {
    let pair = Pair::new(true, true).await;
    pair.files_on_their_way().await;
    let (mut ea, mut eb) = (pair.a.subscribe(), pair.b.subscribe());
    copy_arrives(&pair.fa, &pair.fb, "newer").await;
    // Each end stops the files in a task of their own, which may come after
    // the newer copy is written.
    let sent = || pair.a.clips().last().unwrap().peers[0].state;
    until(&mut ea, "the end of the files", || !sent().is_running()).await;
    assert_eq!(sent(), ClipState::Replaced);
    until(&mut eb, "only the newer copy", || pair.b.clips().len() == 1).await;
    assert_eq!(pair.fb.written(), ["newer"]);
    assert!(in_folder(&pair.folder).is_empty());
    pair.stop().await;
}

#[tokio::test]
async fn a_clip_on_its_way_ends_with_a_cancel_or_the_permission() {
    let pair = Pair::new(true, true).await;
    pair.files_on_their_way().await;
    let id = pair.b.clips()[0].id;
    pair.b.cancel_clip(id).unwrap();
    assert_eq!(ended(&pair.a).await, ClipState::Cancelled { by_peer: true });
    assert_eq!(
        ended(&pair.b).await,
        ClipState::Cancelled { by_peer: false }
    );
    assert!(in_folder(&pair.folder).is_empty());
    assert!(pair.b.cancel_clip(id).is_err());

    pair.a.clear_clips();
    pair.b.clear_clips();
    pair.files_on_their_way().await;
    pair.b
        .set_allow(pair.a.id(), Capability::Files, false)
        .unwrap();
    let denied = ClipState::Failed(ClipProblem::NotAllowed);
    assert_eq!(ended(&pair.a).await, denied);
    assert_eq!(ended(&pair.b).await, denied);
    assert!(in_folder(&pair.folder).is_empty());
    assert!(pair.fb.board().written.is_empty());
    pair.stop().await;
}

/// The history and the clipboard hold received files; they go with the last
/// of the two.
#[tokio::test]
async fn received_files_go_when_nothing_can_paste_them_any_more() {
    let pair = Pair::new(true, false).await;
    pair.fa.copy_clip(files([pair.file("a.txt", b"a")]));
    let first = pair.fb.nth(0).await.files[0].clone();
    ended(&pair.b).await;
    pair.b.clear_clips();
    assert!(pair.b.clips().is_empty());
    assert!(first.exists(), "it is still on the clipboard");
    copy_arrives(&pair.fa, &pair.fb, "words").await;
    ended(&pair.b).await;
    assert!(!first.exists());

    pair.fa.copy_clip(files([pair.file("b.txt", b"b")]));
    let second = pair.fb.nth(2).await.files[0].clone();
    copy_arrives(&pair.fa, &pair.fb, "more words").await;
    ended(&pair.b).await;
    assert!(second.exists(), "it can still be copied again");
    // Copied again it is pasteable here, and goes to nobody.
    let id = pair.b.clips()[1].id;
    pair.b.copy_clip(id).await.unwrap();
    assert!(pair.fb.nth(4).await.files == [second.clone()]);
    assert_eq!(pair.b.clips()[0].id, id);
    copy_arrives(&pair.fb, &pair.fa, "from b").await;
    assert_eq!(pair.fa.written(), ["from b"]);
    assert!(second.exists());
    pair.b.clear_clips();
    assert!(!second.exists());
    pair.stop().await;
}

#[tokio::test]
async fn a_text_copied_again_from_the_history_is_shared_like_a_new_one() {
    let pair = Pair::new(false, false).await;
    copy_arrives(&pair.fa, &pair.fb, "first").await;
    copy_arrives(&pair.fa, &pair.fb, "second").await;
    ended(&pair.b).await;
    let first = pair.b.clips()[1].clone();
    assert_eq!(first.preview, "first");
    pair.b.copy_clip(first.id).await.unwrap();
    pair.fa.wait_written("first").await;
    let now = newest(&pair.b, "sent", |c| c.peers[0].state == ClipState::Pasted).await;
    assert_eq!((now.id, now.from), (first.id, None));
    assert_eq!(pair.b.clips().len(), 2);
    assert!(pair.b.copy_clip(99).await.is_err());
    pair.stop().await;
}

/// The largest offer there can be passes as one frame: one that does not would
/// close the session.
#[tokio::test]
async fn a_hundred_files_with_the_longest_names_arrive() {
    let pair = Pair::new(true, false).await;
    let since = pair.a.peers()[0].session.as_ref().unwrap().since;
    let name = |i: usize| format!("{i:03}{}x", "\u{1F980}".repeat(49));
    assert_eq!(name(0).len(), 200);
    let paths: Vec<PathBuf> = (0..100).map(|i| pair.file(&name(i), b"1")).collect();
    pair.fa.copy_clip(files(paths));
    let got = pair.fb.nth(0).await.files;
    assert_eq!(got.len(), 100);
    assert!(got[99].ends_with(name(99)));
    assert_eq!(pair.a.peers()[0].session.as_ref().unwrap().since, since);
    pair.stop().await;
}

/// `b` with one raw peer that announced `minor`, both sharing.
struct Raw {
    b: Node,
    fb: Fake,
    folder: PathBuf,
    conn: quinn::Connection,
    _streams: (quinn::Endpoint, quinn::SendStream, quinn::RecvStream),
}

impl Raw {
    async fn new(minor: u16) -> Raw {
        let raw = Identity::generate().unwrap();
        let (home, _) = new_home("clip-raw");
        let folder = home.join("clipboard");
        let (b, fb) = start(home, "clip-raw", &[raw.id()], &[]).await;
        set(&b, raw.id(), true);
        b.set_allow(raw.id(), Capability::Files, true).unwrap();
        let endpoint = raw_endpoint();
        let mut events = b.subscribe();
        let session = raw_session_minor(&endpoint, &raw, b.local_addr(), minor).await;
        let (conn, mut send, recv, _) = session.unwrap();
        let share = Control::Clipboard { share: true };
        write_frame(&mut send, &share).await.unwrap();
        wait_shared(&mut events, raw.id(), true).await;
        Raw {
            b,
            fb,
            folder,
            conn,
            _streams: (endpoint, send, recv),
        }
    }

    async fn offer(
        &self,
        parts: Vec<ClipPart>,
    ) -> (ClipReply, quinn::SendStream, quinn::RecvStream) {
        let (mut send, mut recv) = self.conn.open_bi().await.unwrap();
        let open = StreamOpen::Clip(ClipOffer { parts });
        write_frame(&mut send, &open).await.unwrap();
        (read_frame(&mut recv).await.unwrap(), send, recv)
    }

    /// Offers `parts`, sends `bytes` (any number) and ends the stream.
    async fn send(&self, parts: Vec<ClipPart>, bytes: &[u8]) -> ClipDone {
        let (reply, mut send, mut recv) = self.offer(parts).await;
        assert_eq!(reply, ClipReply::Accepted);
        let _ = send.write_all(bytes).await;
        let _ = send.finish();
        read_frame(&mut recv).await.unwrap()
    }
}

#[tokio::test]
async fn a_peer_that_lies_changes_nothing() {
    let raw = Raw::new(4).await;
    let file = |name: &str, size| ClipPart::File {
        name: name.into(),
        size,
    };
    let text = |size| ClipPart::Text { size };
    let png = picture(3).png.unwrap();
    let size = png.len() as u64;
    let refused = [
        (
            vec![text(1), ClipPart::Png { size: 1 }],
            ClipRefusal::Invalid,
        ),
        (vec![], ClipRefusal::Invalid),
        (vec![file("a", 1); 101], ClipRefusal::TooLarge),
        (vec![file("a", 200_000_001)], ClipRefusal::TooLarge),
        (vec![file("../../a", 1)], ClipRefusal::Invalid),
        (vec![file("C:\\a", 1)], ClipRefusal::Invalid),
    ];
    for (parts, why) in refused {
        assert_eq!(raw.offer(parts).await.0, ClipReply::Rejected(why));
    }
    let failed = [
        (vec![text(5)], &b"four"[..], ClipFailure::WrongSize),
        (vec![text(5)], b"longer", ClipFailure::WrongSize),
        (vec![text(2)], &[0xff, 0xfe], ClipFailure::Invalid),
        (
            vec![ClipPart::Png { size: 6 }],
            b"GIF89a",
            ClipFailure::Invalid,
        ),
        (
            vec![ClipPart::Png { size: size - 20 }],
            &png[..png.len() - 20],
            ClipFailure::Invalid,
        ),
        (
            vec![file("a", 3), file("b", 3)],
            b"aaab",
            ClipFailure::WrongSize,
        ),
        (vec![file("a", 3)], b"aaaa", ClipFailure::WrongSize),
    ];
    for (i, (parts, bytes, why)) in failed.into_iter().enumerate() {
        assert_eq!(raw.send(parts, bytes).await, ClipDone::Failed(why), "{i}");
        assert!(in_folder(&raw.folder).is_empty(), "{i}");
    }
    assert!(raw.fb.board().written.is_empty());
    assert!(raw.b.clips().iter().all(|c| !c.can_copy));
    // The same peer telling the truth.
    let done = raw.send(vec![file("a.lnk", 1)], b"a").await;
    assert_eq!(done, ClipDone::Pasted);
    let got = raw.fb.nth(0).await.files[0].clone();
    assert!(got.ends_with("a.lnk.txt") && got.starts_with(&raw.folder));
    raw.b.shutdown().await;
}

#[tokio::test]
async fn a_copy_made_here_meanwhile_is_not_overwritten() {
    let raw = Raw::new(4).await;
    let (reply, mut send, mut recv) = raw.offer(vec![ClipPart::Text { size: 5 }]).await;
    assert_eq!(reply, ClipReply::Accepted);
    // Private content counts too: it is never read, only its counter.
    {
        let mut board = raw.fb.board();
        board.counter += 1;
        board.clip = None;
    }
    send.write_all(b"later").await.unwrap();
    send.finish().unwrap();
    let done: ClipDone = read_frame(&mut recv).await.unwrap();
    assert_eq!(done, ClipDone::Kept);
    assert!(raw.fb.board().written.is_empty());
    let kept = newest(&raw.b, "kept", |c| c.can_copy).await;
    assert_eq!(kept.preview, "later");
    // It is there for whoever wants it.
    raw.b.copy_clip(kept.id).await.unwrap();
    assert_eq!(raw.fb.written(), ["later"]);
    raw.b.shutdown().await;
}

#[tokio::test]
async fn an_older_peer_gets_text_only() {
    let raw = Raw::new(3).await;
    raw.fb.copy_clip(picture(4));
    let problem = ClipState::Failed(ClipProblem::OlderVersion);
    assert_eq!(ended(&raw.b).await, problem);
    raw.fb.copy_clip(formatted("words"));
    let (_send, mut recv) = raw.conn.accept_bi().await.unwrap();
    let open: StreamOpen = read_frame(&mut recv).await.unwrap();
    assert_eq!(open, StreamOpen::Clipboard);
    assert_eq!(recv.read_to_end(100).await.unwrap(), b"words");
    assert_eq!(ended(&raw.b).await, ClipState::Sent);
    raw.b.shutdown().await;
}
