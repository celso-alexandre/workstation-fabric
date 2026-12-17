//! Loopback integration tests for the shared clipboard. Both nodes get a fake
//! clipboard that the test changes and inspects; no real clipboard is
//! touched. Everything binds 127.0.0.1.

mod support;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use support::*;
use tokio::sync::{Notify, broadcast};
use wsf_core::protocol::{MAX_CLIPBOARD, StreamOpen, write_frame};
use wsf_core::{Capability, Clipboard, DeviceId, Identity, Node, NodeEvent};

#[derive(Default)]
struct Board {
    counter: u64,
    text: Option<String>,
    /// Texts the node wrote, in order.
    written: Vec<String>,
    /// Calls of `changes` and `read`.
    touched: usize,
    reads: usize,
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
        let mut board = self.board();
        board.counter += 1;
        board.text = Some(text.to_string());
    }

    fn written(&self) -> Vec<String> {
        self.board().written.clone()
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
        self.wait(text, |b| b.written.iter().any(|w| w == text))
            .await;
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
            board.counter
        };
        self.0.1.notify_waiters();
        counter
    }

    fn read(&mut self) -> wsf_core::Result<Option<String>> {
        let text = {
            let mut board = self.board();
            board.touched += 1;
            board.reads += 1;
            board.text.clone()
        };
        self.0.1.notify_waiters();
        Ok(text)
    }

    fn write(&mut self, text: &str) -> wsf_core::Result<()> {
        {
            let mut board = self.board();
            board.counter += 1;
            board.text = Some(text.to_string());
            board.written.push(text.to_string());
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
    // b's watcher reads what it wrote and must not send it back.
    let reads = fb.reads();
    fb.wait_read_after(reads).await;
    copy_arrives(&fb, &fa, "from b").await;
    assert_eq!(fa.written(), ["from b"]);
    let reads = fa.reads();
    fa.wait_read_after(reads).await;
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
    assert_eq!(fb.board().touched, 0);
    set(&b, raw.id(), false);
    send_raw(&conn, b"withdrawn").await;
    assert_eq!(fb.written().len(), 2, "permission withdrawn");
    conn.close(0u32.into(), b"");
    b.shutdown().await;
}
