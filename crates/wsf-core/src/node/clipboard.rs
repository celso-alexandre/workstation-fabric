//! Shared clipboard: announcements, the text stream and the thread that
//! watches the local clipboard. See PROTOCOL.md, "Clipboard".
//!
//! Rules: the local clipboard is touched only while a connected peer shares
//! it both ways, or to write text from a peer this device allows and the
//! active workstation context does not pause. Clipboard
//! text never reaches a log, an error or a `Debug` output; logs carry byte
//! counts at most. Text written here from a peer is never sent on, neither
//! back nor to another peer.

use std::collections::{BTreeSet, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Weak;

use super::*;
use crate::protocol::MAX_CLIPBOARD;

/// The local clipboard, as plain text. The node calls it from one thread at
/// a time, never from the async runtime.
pub trait Clipboard: Send {
    /// A number that changes whenever the clipboard's content changes.
    /// Reading it does not read the content.
    fn changes(&mut self) -> u64;
    /// The text on the clipboard. `None` when it holds no text, when an app
    /// marked the content as secret, or when that mark cannot be checked.
    fn read(&mut self) -> Result<Option<String>>;
    /// Replaces the clipboard's content with `text`.
    fn write(&mut self, text: &str) -> Result<()>;
}

/// The adapter, and the hash of the last text that crossed the network here
/// in either direction: a local change to that text is not sent.
pub(super) struct Local {
    adapter: Box<dyn Clipboard>,
    last: Option<u64>,
}

impl Local {
    pub(super) fn new(adapter: Box<dyn Clipboard>) -> Local {
        Local {
            adapter,
            last: None,
        }
    }
}

/// Who the clipboard is shared with.
#[derive(Default)]
pub(super) struct Sharing {
    /// Peers that announced `share: true` in their current session.
    offers: HashSet<DeviceId>,
    /// Peers it is shared with now, as reported in events. Copies go to
    /// these.
    shared: BTreeSet<DeviceId>,
    /// Shared from now on, but not reported yet: the watcher reports them
    /// once it has read the change counter, so nothing copied before the
    /// event goes to them.
    joining: BTreeSet<DeviceId>,
    watching: Option<Watching>,
    /// Peers the active workstation context pauses sharing with. A pause on
    /// top of the permission, never a grant.
    pub(super) paused: BTreeSet<DeviceId>,
}

/// The thread that watches the local clipboard. It runs while its token is
/// the one here.
struct Watching {
    token: Arc<()>,
    thread: std::thread::Thread,
}

impl Sharing {
    pub(super) fn is_shared(&self, peer: DeviceId) -> bool {
        self.shared.contains(&peer)
    }

    /// An unpaired peer leaves the pause with its permission.
    pub(super) fn forget_pause(&mut self, peer: DeviceId) {
        self.paused.remove(&peer);
    }

    pub(super) fn stop_watching(&mut self) {
        if let Some(watching) = self.watching.take() {
            watching.thread.unpark();
        }
    }

    fn is_current(&self, token: &Arc<()>) -> bool {
        self.watching
            .as_ref()
            .is_some_and(|w| Arc::ptr_eq(&w.token, token))
    }
}

/// Both allow each other, the session is up, this device has an adapter and
/// the active context does not pause it.
fn eligible(inner: &Inner, st: &State, peer: DeviceId) -> bool {
    inner.has_clipboard
        && st.clipboard.offers.contains(&peer)
        && st.sessions.contains_key(&peer)
        && allowed(st, peer)
}

/// The permission allows `peer` and the active context does not pause it.
fn allowed(st: &State, peer: DeviceId) -> bool {
    st.trust.get(peer).is_some_and(|p| p.allow_clipboard) && !st.clipboard.paused.contains(&peer)
}

impl Node {
    /// Whether this node has a clipboard adapter. Without one the clipboard
    /// permission is kept, but nothing is shared.
    pub fn has_clipboard(&self) -> bool {
        self.inner.has_clipboard
    }
}

impl Inner {
    /// The clipboard permission of `peer` was set. `changed`: it differs from
    /// before, so a connected peer is told.
    pub(super) fn clipboard_allowed(
        self: &Arc<Self>,
        st: &mut State,
        peer: DeviceId,
        changed: bool,
    ) {
        if changed
            && self.has_clipboard
            && let Some(session) = st.sessions.get(&peer).cloned()
        {
            let inner = self.clone();
            self.rt
                .spawn(async move { announce(&inner, &session, peer).await });
        }
        self.update_clipboard(st);
    }

    /// Replaces the peers the active context pauses sharing with. Each
    /// allowed peer whose pause changed is told whether this device shares
    /// now. The permissions do not change.
    pub(super) fn set_clipboard_pause(
        self: &Arc<Self>,
        st: &mut State,
        paused: BTreeSet<DeviceId>,
    ) {
        let old = std::mem::replace(&mut st.clipboard.paused, paused);
        let changed: Vec<DeviceId> = old
            .symmetric_difference(&st.clipboard.paused)
            .copied()
            .collect();
        for peer in changed {
            if st.trust.get(peer).is_some_and(|p| p.allow_clipboard) {
                self.clipboard_allowed(st, peer, true);
            }
        }
        self.update_clipboard(st);
    }

    /// The peer announced whether it shares its clipboard.
    pub(super) fn clipboard_offer(self: &Arc<Self>, peer: DeviceId, share: bool) {
        let mut st = self.lock();
        if share {
            st.clipboard.offers.insert(peer);
        } else {
            st.clipboard.offers.remove(&peer);
        }
        self.update_clipboard(&mut st);
    }

    /// The peer's session ended or was replaced, or the peer was unpaired.
    pub(super) fn forget_clipboard_offer(self: &Arc<Self>, st: &mut State, peer: DeviceId) {
        if st.clipboard.offers.remove(&peer) {
            self.update_clipboard(st);
        }
    }

    /// Stops sharing with peers that no longer qualify at once, hands new
    /// ones to the watcher, and watches the local clipboard exactly while
    /// there is a peer to share it with.
    fn update_clipboard(self: &Arc<Self>, st: &mut State) {
        let now: BTreeSet<DeviceId> = st
            .clipboard
            .offers
            .iter()
            .copied()
            .filter(|id| eligible(self, st, *id))
            .collect();
        let gone: Vec<DeviceId> = st.clipboard.shared.difference(&now).copied().collect();
        for id in gone {
            st.clipboard.shared.remove(&id);
            info!(peer = %id.short(), "clipboard no longer shared");
            self.emit(NodeEvent::Clipboard { id, shared: false });
        }
        st.clipboard.joining = now.difference(&st.clipboard.shared).copied().collect();
        if now.is_empty() {
            st.clipboard.stop_watching();
        } else if !st.clipboard.joining.is_empty() && !st.closing {
            if let Some(watching) = &st.clipboard.watching {
                watching.thread.unpark();
            } else {
                st.clipboard.watching = self.watch();
            }
        }
    }

    /// Starts the thread that watches the local clipboard.
    fn watch(self: &Arc<Self>) -> Option<Watching> {
        let token = Arc::new(());
        let (inner, mine) = (Arc::downgrade(self), token.clone());
        let poll = self.timeouts.clipboard_poll;
        let spawned = std::thread::Builder::new()
            .name("wsf-clipboard".into())
            .spawn(move || watch(&inner, &mine, poll));
        match spawned {
            Ok(handle) => Some(Watching {
                token,
                thread: handle.thread().clone(),
            }),
            Err(e) => {
                warn!("cannot watch the clipboard: {e}");
                None
            }
        }
    }

    /// The peers the watcher with `token` must report, or `None` if it is
    /// no longer the current watcher.
    fn take_joining(&self, token: &Arc<()>) -> Option<BTreeSet<DeviceId>> {
        let mut st = self.lock();
        let current = st.clipboard.is_current(token);
        current.then(|| std::mem::take(&mut st.clipboard.joining))
    }

    /// Reports the joining peers that still qualify as shared. Called by the
    /// watcher with `token` right after it read the change counter.
    fn joined(&self, token: &Arc<()>, joining: BTreeSet<DeviceId>) {
        let mut st = self.lock();
        if !st.clipboard.is_current(token) {
            return;
        }
        for id in joining {
            if eligible(self, &st, id) && st.clipboard.shared.insert(id) {
                info!(peer = %id.short(), "clipboard shared");
                self.emit(NodeEvent::Clipboard { id, shared: true });
            }
        }
    }

    /// Reads the clipboard after its counter changed to `counter`. `Err`
    /// with the new counter if it changed again during the read. `Ok(None)`
    /// when there is nothing to send.
    fn read_copy(&self, counter: u64) -> Result<Option<String>, u64> {
        let mut local = lock(&self.clipboard);
        let Some(local) = local.as_mut() else {
            return Ok(None);
        };
        let read = local.adapter.read();
        let after = local.adapter.changes();
        if after != counter {
            return Err(after);
        }
        let text = match read {
            Ok(Some(text)) if !text.is_empty() => text,
            Ok(_) => {
                debug!("clipboard holds no text to share, or it is marked secret");
                return Ok(None);
            }
            Err(e) => {
                debug!("cannot read the clipboard: {e}");
                return Ok(None);
            }
        };
        if text.len() > MAX_CLIPBOARD {
            debug!(bytes = text.len(), "clipboard text too large to share");
            return Ok(None);
        }
        let hash = text_hash(&text);
        if local.last == Some(hash) {
            // Written here from a peer, or sent already.
            return Ok(None);
        }
        local.last = Some(hash);
        Ok(Some(text))
    }

    /// Sends a local copy to every peer the clipboard is shared with now.
    fn send_copy(self: &Arc<Self>, text: String) {
        let conns: Vec<(DeviceId, quinn::Connection)> = {
            let st = self.lock();
            let conn = |id: &DeviceId| Some((*id, st.sessions.get(id)?.conn.clone()));
            st.clipboard.shared.iter().filter_map(conn).collect()
        };
        let text: Arc<str> = text.into();
        for (peer, conn) in conns {
            debug!(peer = %peer.short(), bytes = text.len(), "sending clipboard text");
            let (text, limit) = (text.clone(), self.timeouts.handshake);
            self.rt.spawn(async move {
                if let Err(e) = send_text(&conn, &text, limit).await {
                    debug!(peer = %peer.short(), "cannot send clipboard text: {e}");
                }
            });
        }
    }

    /// Writes text from `peer` to the local clipboard if this device allows
    /// `peer` at this moment. Runs on a blocking thread.
    fn write_copy(&self, peer: DeviceId, text: &str) {
        if !allowed(&self.lock(), peer) {
            debug!(peer = %peer.short(), "dropping clipboard text: not allowed or paused");
            return;
        }
        let mut local = lock(&self.clipboard);
        let Some(local) = local.as_mut() else {
            debug!(peer = %peer.short(), "dropping clipboard text: no clipboard adapter");
            return;
        };
        local.last = Some(text_hash(text));
        match local.adapter.write(text) {
            Ok(()) => debug!(peer = %peer.short(), bytes = text.len(), "clipboard text received"),
            Err(e) => debug!(peer = %peer.short(), "cannot write the clipboard: {e}"),
        }
    }
}

/// Tells the peer whether this device shares its clipboard, as the
/// permission and the pause stand when the message goes out. So after quick
/// changes the last message sent is the current state.
pub(super) async fn announce(inner: &Inner, session: &Session, peer: DeviceId) {
    let mut send = session.send.lock().await;
    let share = inner.has_clipboard && allowed(&inner.lock(), peer);
    if let Err(e) = write_frame(&mut send, &Control::Clipboard { share }).await {
        debug!(peer = %peer.short(), "cannot announce the clipboard: {e}");
    }
}

/// Polls the change counter on its own thread until stopped. When peers
/// join, the counter at that moment becomes the baseline before they are
/// reported, so content copied before is never sent to them. A change is
/// read once the counter held still for one tick, and dropped if it moved
/// during the read: a Mac app may set the text and the mark that conceals it
/// in two calls.
fn watch(inner: &Weak<Inner>, token: &Arc<()>, poll: Duration) {
    let changes = |inner: &Inner| lock(&inner.clipboard).as_mut().map(|c| c.adapter.changes());
    let (mut seen, mut pending) = (None, None);
    loop {
        let Some(inner) = inner.upgrade() else { return };
        let Some(joining) = inner.take_joining(token) else {
            return;
        };
        let Some(now) = changes(&inner) else { return };
        if !joining.is_empty() || seen.is_none() {
            (seen, pending) = (Some(now), None);
            inner.joined(token, joining);
        } else if seen == Some(now) {
            pending = None;
        } else if pending != Some(now) {
            pending = Some(now);
        } else {
            match inner.read_copy(now) {
                Err(moved) => pending = Some(moved),
                Ok(text) => {
                    (seen, pending) = (Some(now), None);
                    if let Some(text) = text {
                        inner.send_copy(text);
                    }
                }
            }
        }
        drop(inner);
        std::thread::park_timeout(poll);
    }
}

/// Opens a stream, writes the text and finishes it, within `limit`.
async fn send_text(conn: &quinn::Connection, text: &str, limit: Duration) -> Result<()> {
    timeout(limit, async {
        let (mut send, _recv) = conn.open_bi().await?;
        write_frame(&mut send, &StreamOpen::Clipboard).await?;
        send.write_all(text.as_bytes()).await?;
        let _ = send.finish();
        Ok(())
    })
    .await?
}

/// Receives one clipboard text from `peer`. Drops text over
/// [`MAX_CLIPBOARD`], text that is not UTF-8 and text from a peer this
/// device does not allow. `send` is finished only after the text was
/// handled, so a sender may wait for that (tests do).
pub(super) async fn receive(
    inner: Arc<Inner>,
    peer: DeviceId,
    send: quinn::SendStream,
    mut recv: quinn::RecvStream,
) {
    let read = timeout(inner.timeouts.handshake, recv.read_to_end(MAX_CLIPBOARD)).await;
    let bytes = match read {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(quinn::ReadToEndError::TooLong)) => {
            debug!(peer = %peer.short(), "dropping clipboard text over {MAX_CLIPBOARD} bytes");
            return;
        }
        Ok(Err(e)) => {
            debug!(peer = %peer.short(), "clipboard stream failed: {e}");
            return;
        }
        Err(_) => {
            debug!(peer = %peer.short(), "clipboard stream timed out");
            return;
        }
    };
    let Ok(text) = String::from_utf8(bytes) else {
        debug!(peer = %peer.short(), "dropping clipboard text that is not UTF-8");
        return;
    };
    let worker = inner.clone();
    let _ = inner
        .rt
        .spawn_blocking(move || worker.write_copy(peer, &text))
        .await;
    drop(send);
}

/// Hash of a text with Windows line ends folded, so that text written here
/// still matches when the adapter reads it back with other line ends.
fn text_hash(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.replace("\r\n", "\n").hash(&mut hasher);
    hasher.finish()
}
