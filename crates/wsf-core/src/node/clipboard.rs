//! Shared clipboard: announcements, the streams of text and of clips, and the
//! thread that watches the local clipboard. See PROTOCOL.md, "Clipboard".
//!
//! Rules: the local clipboard is read only while a connected peer shares it
//! both ways, and written only with a clip from a peer this device allows and
//! the active workstation context does not pause, or one the user copies again
//! from the history. Content and the names of copied files never reach a log,
//! an error, an event or a `Debug` output; logs carry kinds and byte counts at
//! most. What was written here from a peer is never sent on, neither back nor
//! to another peer. Everything a peer sends is untrusted.
//!
//! Locks: the clipboard's before the state's, never the other way round.

use std::collections::{BTreeSet, HashSet};
use std::path::Path;
use std::sync::Weak;

use tokio::io::AsyncRead;

use super::files::{Copy, Stop, Take, check_room, create_new, wait_stop};
use super::history::{About, Content, Folder, History, Way};
use super::*;
use crate::clip::{
    Clip, ClipInfo, ClipState, MAX_CLIP_BYTES, MAX_CLIP_FILES, MAX_PNG, MAX_RICH, check_offer,
};
use crate::files::{MAX_NUMBER, leaf_name, numbered};
use crate::protocol::{
    ClipDone, ClipFailure, ClipOffer, ClipPart, ClipRefusal, ClipReply, FileRefusal, MAX_CLIPBOARD,
    clips_supported, file_code,
};

/// The local clipboard. The node calls it from one thread at a time, never
/// from the async runtime.
pub trait Clipboard: Send {
    /// A number that changes whenever the clipboard's content changes.
    /// Reading it does not read the content.
    fn changes(&mut self) -> u64;
    /// What is on the clipboard. `None` when it holds nothing that is shared,
    /// when an app marked the content as secret, or when that mark cannot be
    /// checked.
    fn read(&mut self) -> Result<Option<Clip>>;
    /// Replaces the clipboard's content. No error names any of it.
    fn write(&mut self, clip: &Clip) -> Result<()>;
}

/// The adapter and what this node knows of the clipboard's content.
pub(super) struct Local {
    adapter: Box<dyn Clipboard>,
    /// The hash of the last clip that crossed the network here in either
    /// direction: a local change to that content is not sent.
    last: Option<u64>,
    /// The change counter the watcher with this token took in last. A write of
    /// this node counts as taken in, so its own content is not read again.
    seen: Option<(Arc<()>, u64)>,
    /// What this node put on the clipboard last, if it has received files:
    /// they stay while they can be pasted.
    placed: Option<Arc<Content>>,
}

impl Local {
    pub(super) fn new(adapter: Box<dyn Clipboard>) -> Local {
        Local {
            adapter,
            last: None,
            seen: None,
            placed: None,
        }
    }

    /// Puts a clip on the clipboard. The counter right after that is this
    /// node's own change.
    fn write(&mut self, content: &Arc<Content>) -> Result<()> {
        self.adapter.write(&content.clip)?;
        self.last = Some(content.hash);
        self.placed = content.folder.is_some().then(|| content.clone());
        let now = self.adapter.changes();
        if let Some((_, seen)) = &mut self.seen {
            *seen = now;
        }
        Ok(())
    }
}

/// The folder of received clips' files in the node home.
const CLIP_FOLDER: &str = "clipboard";

/// Removes the files of clips an earlier run received. The folder's path.
pub(super) fn clean_folder(home: &Path) -> PathBuf {
    let folder = home.join(CLIP_FOLDER);
    if let Err(e) = std::fs::remove_dir_all(&folder)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        warn!("cannot delete the files of an earlier run's clips: {e}");
    }
    folder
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
    /// Share only with peers in `viewed`. Like a pause, never a grant.
    pub(super) only_viewing: bool,
    /// Peers with a picture running in either direction, kept while
    /// `only_viewing`.
    viewed: BTreeSet<DeviceId>,
    history: History,
    /// Moves with every clip that a peer starts to send and with every new
    /// local copy the watcher sees: a clip that arrives under an older number
    /// is not the newest any more.
    generation: u64,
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

    pub(super) fn owed(&self) -> u64 {
        self.history.owed()
    }

    pub(super) fn any_on_its_way(&self) -> bool {
        self.history.any_running()
    }

    /// See [`History::stop`].
    pub(super) fn stop_clips(&self, stop: Stop, which: impl Fn(DeviceId, bool, ClipKind) -> bool) {
        self.history.stop(stop, which);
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
/// nothing here holds sharing back (see [`allowed`]).
fn eligible(inner: &Inner, st: &State, peer: DeviceId) -> bool {
    inner.has_clipboard
        && st.clipboard.offers.contains(&peer)
        && st.sessions.contains_key(&peer)
        && allowed(st, peer)
}

/// The permission allows `peer`, the active context does not pause it, and a
/// picture runs with it if the clipboard is shared only then.
fn allowed(st: &State, peer: DeviceId) -> bool {
    let sharing = &st.clipboard;
    st.trust.get(peer).is_some_and(|p| p.allow_clipboard)
        && !sharing.paused.contains(&peer)
        && (!sharing.only_viewing || sharing.viewed.contains(&peer))
}

impl Node {
    /// Whether this node has a clipboard adapter. Without one the clipboard
    /// permission is kept, but nothing is shared.
    pub fn has_clipboard(&self) -> bool {
        self.inner.has_clipboard
    }

    /// The clipboard history, newest first.
    pub fn clips(&self) -> Vec<ClipInfo> {
        self.inner.lock().clipboard.history.infos()
    }

    /// The thumbnail of clip `id` as PNG, if it has one.
    pub fn clip_thumbnail(&self, id: u32) -> Option<Vec<u8>> {
        self.inner.lock().clipboard.history.thumbnail(id)
    }

    /// Puts clip `id` of the history on the clipboard again. Like any copy made
    /// here it goes to the devices the clipboard is shared with, except files
    /// that came from one.
    pub async fn copy_clip(&self, id: u32) -> Result<()> {
        let inner = self.inner.clone();
        let copied = self.inner.rt.spawn_blocking(move || inner.copy_clip(id));
        (copied.await).map_err(|e| Error::Clipboard(e.to_string()))?
    }

    /// Cancels clip `id` on its way to or from every device.
    pub fn cancel_clip(&self, id: u32) -> Result<()> {
        match self.inner.lock().clipboard.history.cancel(id) {
            true => Ok(()),
            false => Err(Error::Config(format!("clip {id} is not on its way"))),
        }
    }

    /// Forgets the history, except what is on its way. What is on the clipboard
    /// can still be pasted. Returns how many entries.
    pub fn clear_clips(&self) -> usize {
        let (count, gone) = self.inner.lock().clipboard.history.clear();
        // Deletes received files, after the lock.
        drop(gone);
        count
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

    /// A picture started or ended. Where the clipboard is shared only during
    /// one, each allowed peer that this concerns is told.
    pub(super) fn refresh_viewed(self: &Arc<Self>, st: &mut State) {
        if !st.clipboard.only_viewing {
            return;
        }
        let now = st.viewed_peers();
        let old = std::mem::replace(&mut st.clipboard.viewed, now);
        let changed: Vec<DeviceId> = old
            .symmetric_difference(&st.clipboard.viewed)
            .copied()
            .collect();
        for peer in changed {
            let allow = st.trust.get(peer).is_some_and(|p| p.allow_clipboard);
            self.clipboard_allowed(st, peer, allow);
        }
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
        // What is on its way to or from a peer that is not allowed any more, or
        // is paused, stops with the permission.
        let stop = |peer, _, _| !allowed(st, peer);
        st.clipboard.stop_clips(Stop::Denied, stop);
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

    /// Compares the change counter with the one taken in last, and reads the
    /// clipboard once a new one held still for one tick. `pending` is the
    /// counter of the last tick if it was new. `false`: there is no adapter.
    fn tick(
        self: &Arc<Self>,
        token: &Arc<()>,
        joining: BTreeSet<DeviceId>,
        pending: &mut Option<u64>,
    ) -> bool {
        {
            let mut local = lock(&self.clipboard);
            let Some(local) = local.as_mut() else {
                return false;
            };
            let now = local.adapter.changes();
            let mine = local.seen.as_ref().filter(|(t, _)| Arc::ptr_eq(t, token));
            let seen = mine.map(|(_, seen)| *seen);
            if joining.is_empty() && seen.is_some() {
                if seen == Some(now) {
                    *pending = None;
                    return true;
                }
                if *pending != Some(now) {
                    *pending = Some(now);
                    return true;
                }
            } else {
                *pending = None;
                local.seen = Some((token.clone(), now));
            }
        }
        match pending.take() {
            None => self.joined(token, joining),
            Some(counter) => match self.read_copy(token, counter) {
                Err(moved) => *pending = Some(moved),
                Ok(Some(copy)) => self.share(copy),
                Ok(None) => {}
            },
        }
        true
    }

    /// Reads the clipboard after its counter changed to `counter`. `Err`
    /// with the new counter if it changed again during the read. `Ok(None)`
    /// when there is nothing to send.
    fn read_copy(&self, token: &Arc<()>, counter: u64) -> Result<Option<Copied>, u64> {
        let mut local = lock(&self.clipboard);
        let Some(local) = local.as_mut() else {
            return Ok(None);
        };
        let read = local.adapter.read();
        let after = local.adapter.changes();
        if after != counter {
            return Err(after);
        }
        local.seen = Some((token.clone(), counter));
        let clip = match read {
            Ok(clip) => clip.map(fitted),
            Err(e) => {
                debug!("cannot read the clipboard: {e}");
                None
            }
        };
        // Files a peer sent: put there by this node, or copied from there.
        if let Some(clip) = &clip
            && self.has_received_files(clip)
        {
            return Ok(None);
        }
        let read = clip.and_then(|clip| Some((About::of(&clip)?, clip)));
        if let Some(((_, hash), _)) = &read
            && local.last == Some(*hash)
            && !self.lock().clipboard.history.unfinished(*hash)
        {
            // Written here from a peer, or sent already.
            return Ok(None);
        }
        // A new local copy, also when it is private or not shared.
        self.lock().clipboard.generation += 1;
        local.placed = None;
        let Some(((about, hash), clip)) = read else {
            debug!("the clipboard holds nothing to share, or it is marked secret");
            return Ok(None);
        };
        local.last = Some(hash);
        Ok(Some(Copied { clip, about, hash }))
    }

    /// Whether one of a clip's files lies in the folder of received ones,
    /// however its path is spelled.
    fn has_received_files(&self, clip: &Clip) -> bool {
        if clip.files.is_empty() {
            return false;
        }
        let Ok(folder) = self.clip_folder.canonicalize() else {
            return false;
        };
        let inside = |file: &PathBuf| file.canonicalize().is_ok_and(|f| f.starts_with(&folder));
        clip.files.iter().any(inside)
    }

    /// Adds a local copy to the history and sends it to every peer the
    /// clipboard is shared with now. Blocking.
    fn share(self: &Arc<Self>, copy: Copied) {
        let Copied { clip, about, hash } = copy;
        let kind = about.kind;
        let problem = unshareable(&clip);
        let content = problem.is_none().then(|| {
            Arc::new(Content {
                clip,
                about: about.clone(),
                hash,
                folder: None,
            })
        });
        let mut st = self.lock();
        // The newest copy is the one that counts.
        st.clipboard
            .stop_clips(Stop::Replaced, |_, incoming, _| !incoming);
        st.clipboard
            .history
            .copied(about, hash, content.clone(), problem);
        let peers: Vec<(DeviceId, quinn::Connection, u16)> = {
            let session = |id: &DeviceId| {
                let session = st.sessions.get(id)?;
                Some((*id, session.conn.clone(), session.hello.protocol_minor))
            };
            st.clipboard.shared.iter().filter_map(session).collect()
        };
        for (peer, conn, minor) in peers {
            let Some(content) = content.clone() else {
                break;
            };
            debug!(peer = %peer.short(), ?kind, bytes = content.about.size, "sending a clip");
            let way = st.clipboard.history.send_to(peer);
            let inner = self.clone();
            self.rt.spawn(async move {
                let number = way.number;
                let state = inner.send_clip(&conn, minor, &content, way).await;
                drop(content);
                inner.clip_ended(number, state);
            });
        }
        let gone = st.clipboard.history.trim();
        drop(st);
        drop(gone);
        self.emit(NodeEvent::Clip {
            kind,
            peer: None,
            incoming: false,
            problem,
        });
    }

    /// [`Inner::place_clip`] on a blocking thread, and the end of its way.
    async fn finish_clip(
        self: &Arc<Self>,
        admitted: Admitted,
        clip: Clip,
        folder: Option<Folder>,
    ) -> ClipState {
        let (inner, number) = (self.clone(), admitted.way.number);
        let placed = self
            .rt
            .spawn_blocking(move || inner.place_clip(&admitted, clip, folder));
        let state = placed
            .await
            .unwrap_or(ClipState::Failed(ClipProblem::Failed));
        self.clip_ended(number, state);
        state
    }

    /// See [`Node::copy_clip`]. Blocking.
    fn copy_clip(self: &Arc<Self>, id: u32) -> Result<()> {
        let content = self.lock().clipboard.history.content(id);
        let gone = || Error::Config(format!("clip {id} is not kept any more"));
        let content = content.ok_or_else(gone)?;
        if let Some(problem) = unshareable(&content.clip) {
            return Err(Error::Config(problem.to_string()));
        }
        {
            let mut local = lock(&self.clipboard);
            let local = local.as_mut().ok_or_else(gone)?;
            local.write(&content)?;
            self.lock().clipboard.generation += 1;
        }
        if content.folder.is_some() {
            self.lock().clipboard.history.raise(id);
            return Ok(());
        }
        // Files may have changed since.
        let about = About::of(&content.clip).map_or(content.about.clone(), |(about, _)| about);
        self.share(Copied {
            clip: content.clip.clone(),
            about,
            hash: content.hash,
        });
        Ok(())
    }

    /// The node stops: the history goes, and with it every received file.
    /// Blocking.
    pub(super) fn forget_clips(&self) {
        if let Some(local) = lock(&self.clipboard).as_mut() {
            local.placed = None;
        }
        let gone = self.lock().clipboard.history.clear();
        drop(gone);
    }

    /// A clip came to the end of its way.
    fn clip_ended(&self, number: u64, state: ClipState) {
        let mut st = self.lock();
        let ended = st.clipboard.history.ended(number, state);
        let gone = st.clipboard.history.trim();
        drop(st);
        drop(gone);
        self.files_settled.notify_waiters();
        let Some((kind, peer, incoming)) = ended else {
            return;
        };
        debug!(peer = %peer.short(), incoming, ?kind, ?state, "a clip ended");
        let problem = match state {
            ClipState::Failed(problem) => Some(problem),
            _ => None,
        };
        self.emit(NodeEvent::Clip {
            kind,
            peer: Some(peer),
            incoming,
            problem,
        });
    }

    /// Sends a clip to a peer of minor version `minor`: on a stream of its own,
    /// or only its text to one that knows no clips.
    async fn send_clip(
        &self,
        conn: &quinn::Connection,
        minor: u16,
        content: &Content,
        way: Way,
    ) -> ClipState {
        use ClipState::Failed;
        let Way { mut stop, done, .. } = way;
        let clip = &content.clip;
        if !clips_supported(minor) {
            let Some(text) = &clip.text else {
                return Failed(ClipProblem::OlderVersion);
            };
            return match send_text(conn, text, self.timeouts.handshake).await {
                Ok(()) => ClipState::Sent,
                Err(_) => Failed(ClipProblem::Disconnected),
            };
        }
        let Ok(mut parts) = open_parts(clip).await else {
            return Failed(ClipProblem::Unreadable);
        };
        let offer = ClipOffer {
            parts: parts.iter().map(|(part, _)| part.clone()).collect(),
        };
        // Files may have grown since they were copied.
        match check_offer(&offer) {
            Ok(_) => {}
            Err(why) => return Failed(why.into()),
        }
        let stall = self.timeouts.file_stall;
        let opened = timeout(stall, async {
            let (mut send, recv) = conn.open_bi().await?;
            // Input and the other streams go first.
            let _ = send.set_priority(-1);
            write_frame(&mut send, &StreamOpen::Clip(offer)).await?;
            Ok::<_, Error>((send, recv))
        });
        let (mut send, mut recv) = match opened.await {
            Ok(Ok(streams)) => streams,
            Ok(Err(_)) => return Failed(ClipProblem::Disconnected),
            Err(_) => return Failed(ClipProblem::Stalled),
        };
        let reply = tokio::select! {
            reply = timeout(stall, read_frame::<ClipReply, _>(&mut recv)) => reply,
            stopped = wait_stop(&mut stop, true) => return stop_sending(&mut send, stopped),
        };
        match reply {
            Ok(Ok(ClipReply::Accepted)) => {}
            Ok(Ok(ClipReply::Rejected(why))) => return Failed(why.into()),
            Ok(Err(_)) => return Failed(ClipProblem::Disconnected),
            Err(_) => return Failed(ClipProblem::Stalled),
        }
        for (part, from) in &mut parts {
            let copied = self
                .copy_out(from, part.size(), &mut send, &mut stop, &done)
                .await;
            let failed = match copied {
                Ok(()) => continue,
                Err(Copy::Stopped(stopped)) => return stop_sending(&mut send, stopped),
                Err(Copy::PeerStopped(_)) => {
                    // The receiver says why in its last frame.
                    let why = timeout(self.timeouts.handshake, read_frame(&mut recv)).await;
                    return match why {
                        Ok(Ok(done)) => sent_state(done),
                        _ => Failed(ClipProblem::Failed),
                    };
                }
                Err(Copy::Read(_) | Copy::Changed(_)) => ClipProblem::Unreadable,
                Err(Copy::Stalled) => ClipProblem::Stalled,
                Err(Copy::Lost(_)) => ClipProblem::Disconnected,
            };
            let _ = send.reset(file_code::FAILED);
            return Failed(failed);
        }
        let _ = send.finish();
        // Too late to cancel: the receiver only has to put it in place.
        let answer = tokio::select! {
            answer = timeout(4 * stall, read_frame::<ClipDone, _>(&mut recv)) => answer,
            stopped = wait_stop(&mut stop, false) => return stop_sending(&mut send, stopped),
        };
        match answer {
            Ok(Ok(done)) => sent_state(done),
            Ok(Err(_)) => Failed(ClipProblem::Disconnected),
            Err(_) => Failed(ClipProblem::Stalled),
        }
    }

    /// The checks an offer passes under the state lock before anything of it
    /// is taken. One from a peer that may not send it leaves no trace but a
    /// debug log. An admitted one stops an older one from the same peer.
    fn admit_clip(&self, peer: DeviceId, about: About) -> Result<Admitted, ClipRefusal> {
        let mut st = self.lock();
        if !self.has_clipboard || !allowed(&st, peer) {
            debug!(peer = %peer.short(), "clip refused: not allowed or paused");
            return Err(ClipRefusal::NotAllowed);
        }
        let files = about.kind == ClipKind::Files;
        if files && !st.trust.get(peer).is_some_and(|p| p.allow_files) {
            debug!(peer = %peer.short(), "clip refused: no permission for files");
            return Err(ClipRefusal::FilesNotAllowed);
        }
        if st.closing {
            return Err(ClipRefusal::Failed);
        }
        st.clipboard
            .stop_clips(Stop::Replaced, |p, incoming, _| incoming && p == peer);
        let owed = (st.files.incoming_owed()).saturating_add(st.clipboard.owed());
        st.clipboard.generation += 1;
        let kind = about.kind;
        let (id, way) = st.clipboard.history.arriving(peer, about);
        self.emit(NodeEvent::Clip {
            kind,
            peer: Some(peer),
            incoming: true,
            problem: None,
        });
        Ok(Admitted {
            id,
            way,
            peer,
            generation: st.clipboard.generation,
            owed,
        })
    }

    /// Makes the folder for the files of an admitted clip. Blocking.
    fn make_folder(&self, id: u32, size: u64, owed: u64) -> Result<Folder, ClipRefusal> {
        let failed = |e: std::io::Error| {
            warn!("cannot make a folder for the files of a clip: {e}");
            ClipRefusal::Failed
        };
        private_folder(&self.clip_folder)
            .or_else(|e| match e.kind() {
                std::io::ErrorKind::AlreadyExists => Ok(()),
                _ => Err(e),
            })
            .map_err(failed)?;
        check_room(&*self.disk, &self.clip_folder, size, owed).map_err(|(why, _)| match why {
            FileRefusal::DiskFull => ClipRefusal::DiskFull,
            _ => ClipRefusal::Failed,
        })?;
        let folder = self.clip_folder.join(id.to_string());
        private_folder(&folder).map_err(failed)?;
        Ok(Folder(folder))
    }

    /// Takes the parts of an admitted clip, exactly as offered. The files go
    /// into `folder`; a failed one leaves nothing, because `folder` goes.
    async fn take_clip(
        &self,
        parts: &[ClipPart],
        folder: Option<&Folder>,
        recv: &mut quinn::RecvStream,
        way: &mut Way,
    ) -> Result<Clip, NotTaken> {
        let mut clip = Clip::default();
        for part in parts {
            if let (ClipPart::File { name, size }, Some(folder)) = (part, folder) {
                let (disk, at, leaf) = (self.disk.clone(), folder.0.clone(), leaf_name(name));
                let made = self.rt.spawn_blocking(move || new_file(&*disk, &at, &leaf));
                let made = made.await.map_err(std::io::Error::other);
                let (path, file) = made.flatten().map_err(Take::Write)?;
                let mut file = tokio::fs::File::from_std(file);
                self.take_bytes(*size, recv, &mut file, &mut way.stop, &way.done)
                    .await?;
                tokio::io::AsyncWriteExt::flush(&mut file)
                    .await
                    .map_err(Take::Write)?;
                clip.files.push(path);
                continue;
            }
            let mut bytes = Vec::new();
            self.take_bytes(part.size(), recv, &mut bytes, &mut way.stop, &way.done)
                .await?;
            let text = |bytes| String::from_utf8(bytes).map_err(|_| NotTaken::Invalid);
            match part {
                ClipPart::Text { .. } => clip.text = Some(text(bytes)?),
                ClipPart::Html { .. } => clip.html = Some(text(bytes)?),
                ClipPart::Rtf { .. } => clip.rtf = Some(bytes),
                ClipPart::Png { .. } => clip.png = Some(bytes),
                ClipPart::File { .. } => return Err(NotTaken::Invalid),
            }
        }
        self.take_end(recv, &mut way.stop).await?;
        Ok(clip)
    }

    /// Adds a clip that is here whole to the history, and puts it on the
    /// clipboard if this device still allows it and nothing newer came. Blocking.
    fn place_clip(&self, from: &Admitted, clip: Clip, folder: Option<Folder>) -> ClipState {
        // Nothing a peer calls an image is passed on without decoding it.
        let Some((about, hash)) = About::of(&clip) else {
            return ClipState::Failed(ClipProblem::Invalid);
        };
        let files = folder.is_some();
        let content = Arc::new(Content {
            clip,
            about,
            hash,
            folder,
        });
        let mut local = lock(&self.clipboard);
        let Some(local) = local.as_mut() else {
            return ClipState::Failed(ClipProblem::NotAllowed);
        };
        let now = local.adapter.changes();
        let newest = {
            let mut st = self.lock();
            if let Some(stop) = *from.way.stop.borrow() {
                return stopped_state(stop);
            }
            let may_files = || st.trust.get(from.peer).is_some_and(|p| p.allow_files);
            if !allowed(&st, from.peer) || (files && !may_files()) {
                return ClipState::Failed(ClipProblem::NotAllowed);
            }
            st.clipboard.history.arrived(from.way.number, &content);
            // A local copy the watcher has not come to yet.
            let unseen = local
                .seen
                .as_ref()
                .is_some_and(|(token, seen)| st.clipboard.is_current(token) && *seen != now);
            st.clipboard.generation == from.generation && !unseen
        };
        if !newest {
            return ClipState::Kept;
        }
        match local.write(&content) {
            Ok(()) => ClipState::Pasted,
            Err(e) => {
                debug!(peer = %from.peer.short(), "cannot write the clipboard: {e}");
                ClipState::Failed(ClipProblem::WriteFailed)
            }
        }
    }
}

/// A local copy on its way into the history.
struct Copied {
    clip: Clip,
    about: About,
    hash: u64,
}

/// A clip from a peer that may be taken.
struct Admitted {
    id: u32,
    way: Way,
    peer: DeviceId,
    generation: u64,
    /// Bytes other files that arrive still have to write.
    owed: u64,
}

/// Why the parts of a clip were not taken.
enum NotTaken {
    Stream(Take),
    /// Text that is not UTF-8.
    Invalid,
}

impl From<Take> for NotTaken {
    fn from(why: Take) -> NotTaken {
        NotTaken::Stream(why)
    }
}

/// The state here and the last frame to the sender.
fn not_taken(why: NotTaken) -> (ClipState, ClipFailure) {
    use ClipState::{Cancelled, Failed, Replaced};
    let why = match why {
        NotTaken::Stream(why) => why,
        NotTaken::Invalid => return (Failed(ClipProblem::Invalid), ClipFailure::Invalid),
    };
    match why {
        Take::Stopped(stop) => {
            let last = match stop {
                Stop::Cancelled => ClipFailure::Cancelled,
                Stop::Denied => ClipFailure::NotAllowed,
                Stop::Replaced => ClipFailure::Replaced,
                Stop::Unpaired | Stop::Shutdown => ClipFailure::Failed,
            };
            (stopped_state(stop), last)
        }
        Take::SenderCancelled => (Cancelled { by_peer: true }, ClipFailure::Cancelled),
        Take::SenderReplaced => (Replaced, ClipFailure::Replaced),
        Take::SenderFailed => (Failed(ClipProblem::Unreadable), ClipFailure::Failed),
        Take::WrongSize => (Failed(ClipProblem::WrongSize), ClipFailure::WrongSize),
        Take::Stalled => (Failed(ClipProblem::Stalled), ClipFailure::Stalled),
        Take::Write(e) => {
            warn!("cannot write a file of a clip: {e}");
            (Failed(ClipProblem::WriteFailed), ClipFailure::WriteFailed)
        }
        Take::Lost(_) => (Failed(ClipProblem::Disconnected), ClipFailure::Failed),
    }
}

/// The state of a clip that was stopped here.
fn stopped_state(stop: Stop) -> ClipState {
    match stop {
        Stop::Cancelled => ClipState::Cancelled { by_peer: false },
        Stop::Replaced => ClipState::Replaced,
        Stop::Denied | Stop::Unpaired => ClipState::Failed(ClipProblem::NotAllowed),
        Stop::Shutdown => ClipState::Failed(ClipProblem::Shutdown),
    }
}

fn stop_sending(send: &mut quinn::SendStream, stop: Stop) -> ClipState {
    let _ = send.reset(match stop {
        Stop::Cancelled => file_code::CANCELLED,
        Stop::Replaced => file_code::REPLACED,
        _ => file_code::FAILED,
    });
    stopped_state(stop)
}

/// The sender's state from the receiver's last frame.
fn sent_state(done: ClipDone) -> ClipState {
    match done {
        ClipDone::Pasted => ClipState::Pasted,
        ClipDone::Kept => ClipState::Kept,
        ClipDone::Failed(why) => why.into(),
    }
}

/// A clip without formatting that is too large to go.
fn fitted(mut clip: Clip) -> Clip {
    clip.html = clip.html.filter(|h| !h.is_empty() && h.len() <= MAX_RICH);
    clip.rtf = clip.rtf.filter(|r| !r.is_empty() && r.len() <= MAX_RICH);
    clip
}

/// Why a local copy goes to nobody. Opens its files, for which macOS may ask
/// the user. Blocking.
fn unshareable(clip: &Clip) -> Option<ClipProblem> {
    let text = clip.text.as_ref().map_or(0, String::len);
    let png = clip.png.as_ref().map_or(0, Vec::len);
    if text > MAX_CLIPBOARD || png > MAX_PNG || clip.image_too_large {
        return Some(ClipProblem::TooLarge);
    }
    if clip.files.len() > MAX_CLIP_FILES {
        return Some(ClipProblem::TooMany);
    }
    let mut total = 0u64;
    for path in &clip.files {
        match std::fs::metadata(path) {
            Ok(meta) if meta.is_dir() => return Some(ClipProblem::Folder),
            Ok(meta) if meta.is_file() => total = total.saturating_add(meta.len()),
            _ => return Some(ClipProblem::Unreadable),
        }
    }
    if total > MAX_CLIP_BYTES {
        return Some(ClipProblem::TooLarge);
    }
    let unreadable = |path: &PathBuf| std::fs::File::open(path).is_err();
    (clip.files.iter().any(unreadable)).then_some(ClipProblem::Unreadable)
}

type Part<'a> = (ClipPart, Box<dyn AsyncRead + Send + Unpin + 'a>);

/// The parts of a clip with their sizes now and where their bytes are.
async fn open_parts(clip: &Clip) -> std::io::Result<Vec<Part<'_>>> {
    let mut parts: Vec<Part<'_>> = Vec::new();
    for path in &clip.files {
        let file = tokio::fs::File::open(path).await?;
        let size = file.metadata().await?.len();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let name = leaf_name(&name);
        parts.push((ClipPart::File { name, size }, Box::new(file)));
    }
    let size = |bytes: &[u8]| bytes.len() as u64;
    let text = clip.text.as_deref().map(str::as_bytes);
    let html = clip.html.as_deref().map(str::as_bytes);
    let (rtf, png) = (clip.rtf.as_deref(), clip.png.as_deref());
    let memory = [
        text.map(|b| (ClipPart::Text { size: size(b) }, b)),
        html.map(|b| (ClipPart::Html { size: size(b) }, b)),
        rtf.map(|b| (ClipPart::Rtf { size: size(b) }, b)),
        png.map(|b| (ClipPart::Png { size: size(b) }, b)),
    ];
    for (part, bytes) in memory.into_iter().flatten() {
        parts.push((part, Box::new(bytes)));
    }
    Ok(parts)
}

/// Makes a folder only this user can enter.
fn private_folder(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(not(unix))]
    std::fs::create_dir(path)
}

/// Creates the file of a clip under the first free form of `leaf`, marked as
/// downloaded before the first byte. Blocking.
fn new_file(disk: &dyn Disk, folder: &Path, leaf: &str) -> std::io::Result<(PathBuf, File)> {
    for number in 0..=MAX_NUMBER {
        let path = folder.join(numbered(leaf, number));
        match create_new(&path) {
            Ok(file) => {
                if let Err(e) = disk.mark(&path) {
                    warn!("cannot mark a received file as downloaded: {e}");
                }
                return Ok((path, file));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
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
    let mut pending = None;
    loop {
        let Some(inner) = inner.upgrade() else { return };
        let Some(joining) = inner.take_joining(token) else {
            return;
        };
        if !inner.tick(token, joining, &mut pending) {
            return;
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
    let about = About::arriving(ClipKind::Text, text.len() as u64, []);
    if let Ok(admitted) = inner.admit_clip(peer, about) {
        inner.finish_clip(admitted, Clip::text(text), None).await;
    }
    drop(send);
}

/// One clip offered by `peer`: the checks, the reply, the parts and the last
/// frame.
pub(super) async fn receive_clip(
    inner: Arc<Inner>,
    peer: DeviceId,
    offer: ClipOffer,
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
) {
    let wait = inner.timeouts.handshake;
    let size = offer.parts.iter().map(ClipPart::size);
    let size = size.fold(0, u64::saturating_add);
    // The permission comes first, so a peer without it learns nothing else.
    let checked = match check_offer(&offer) {
        Err(why) if allowed(&inner.lock(), peer) => Err(why),
        Err(_) => Err(ClipRefusal::NotAllowed),
        Ok(kind) => {
            let names = offer.parts.iter().filter_map(|part| match part {
                ClipPart::File { name, .. } => Some(leaf_name(name)),
                _ => None,
            });
            let names: Vec<String> = names.collect();
            let about = About::arriving(kind, size, names.iter().map(String::as_str));
            inner
                .admit_clip(peer, about)
                .map(|admitted| (kind, admitted))
        }
    };
    let ready = match checked {
        Ok((ClipKind::Files, admitted)) => {
            let (id, owed, worker) = (admitted.id, admitted.owed, inner.clone());
            let number = admitted.way.number;
            let made = inner
                .rt
                .spawn_blocking(move || worker.make_folder(id, size, owed));
            match made.await.unwrap_or(Err(ClipRefusal::Failed)) {
                Ok(folder) => Ok((admitted, Some(folder))),
                Err(why) => {
                    inner.clip_ended(number, ClipState::Failed(why.into()));
                    Err(why)
                }
            }
        }
        Ok((_, admitted)) => Ok((admitted, None)),
        Err(why) => Err(why),
    };
    let (mut admitted, folder) = match ready {
        Ok(ready) => ready,
        Err(why) => {
            debug!(peer = %peer.short(), ?why, "clip refused");
            let _ = timeout(wait, write_frame(&mut send, &ClipReply::Rejected(why))).await;
            let _ = send.finish();
            let _ = recv.stop(file_code::FAILED);
            return;
        }
    };
    let accepted = timeout(wait, write_frame(&mut send, &ClipReply::Accepted)).await;
    if !matches!(accepted, Ok(Ok(()))) {
        let lost = ClipState::Failed(ClipProblem::Disconnected);
        return inner.clip_ended(admitted.way.number, lost);
    }
    let taken = inner
        .take_clip(&offer.parts, folder.as_ref(), &mut recv, &mut admitted.way)
        .await;
    let last = match taken {
        Ok(clip) => match inner.finish_clip(admitted, clip, folder).await {
            ClipState::Pasted => ClipDone::Pasted,
            ClipState::Kept => ClipDone::Kept,
            ClipState::Failed(ClipProblem::Invalid) => ClipDone::Failed(ClipFailure::Invalid),
            ClipState::Failed(ClipProblem::NotAllowed) => ClipDone::Failed(ClipFailure::NotAllowed),
            ClipState::Failed(ClipProblem::WriteFailed) => {
                ClipDone::Failed(ClipFailure::WriteFailed)
            }
            ClipState::Cancelled { .. } => ClipDone::Failed(ClipFailure::Cancelled),
            ClipState::Replaced => ClipDone::Failed(ClipFailure::Replaced),
            _ => ClipDone::Failed(ClipFailure::Failed),
        },
        Err(why) => {
            // The files go before anyone hears of the failure.
            drop(folder);
            let (state, failure) = not_taken(why);
            inner.clip_ended(admitted.way.number, state);
            ClipDone::Failed(failure)
        }
    };
    let _ = timeout(wait, write_frame(&mut send, &last)).await;
    let _ = send.finish();
    if matches!(last, ClipDone::Failed(_)) {
        let _ = recv.stop(file_code::FAILED);
    }
}
