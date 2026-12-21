//! File transfer on the node (D65, D66): the sending queue, the stream of each
//! file and the receiving end with its checks. See PROTOCOL.md, "Files".
//!
//! Rules: every name and size from a peer is untrusted. The receiver writes
//! only into its receiving folder, under a leaf name it makes itself, never
//! over an existing file and never with execute bits, and never opens what it
//! received. A partial file never stays: a guard removes it whatever ends the
//! transfer. Replies carry no name, path or error text; those stay on the
//! receiver. Logs carry transfer numbers and byte counts, never content.

use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::io::ErrorKind;
use std::path::Path;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;

use super::*;
use crate::files::{
    Direction, FileSettings, KEEP_FREE, LIMITS_GB, MAX_FINISHED, MAX_INCOMING,
    MAX_INCOMING_PER_PEER, MAX_LEAF, MAX_NUMBER, MAX_WAITING, PART_SUFFIX, Problem, TransferInfo,
    TransferState, leaf_name, numbered,
};
use crate::protocol::{
    FileDone, FileFailure, FileOffer, FileRefusal, FileReply, MAX_FILE_NAME, file_code,
    files_supported,
};

/// Bytes read or written at a time.
const CHUNK: usize = 64 * 1024;
/// Progress events of all transfers together: at most four a second.
const PROGRESS: Duration = Duration::from_millis(250);

/// The transfers of this device, for a client to show.
#[derive(Debug, Clone)]
pub struct FilesStatus {
    /// Running, then waiting, then finished ones, newest first.
    pub transfers: Vec<TransferInfo>,
    /// Where received files go; `None`: no receiving folder.
    pub folder: Option<PathBuf>,
    pub limit_gb: u32,
}

/// Why a running transfer is asked to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stop {
    /// This device's user cancelled it.
    Cancelled,
    /// The `files` permission was withdrawn (incoming only).
    Denied,
    Unpaired,
    Shutdown,
    /// A new session with the peer replaced the one it ran on (incoming
    /// only): that connection is gone, even if this end has not noticed.
    Replaced,
}

impl Stop {
    fn problem(self) -> Problem {
        match self {
            Stop::Denied => Problem::NotAllowed,
            Stop::Unpaired => Problem::Unpaired,
            Stop::Shutdown => Problem::Shutdown,
            Stop::Replaced => Problem::Disconnected,
            Stop::Cancelled => Problem::Failed,
        }
    }

    /// The application code of a reset or stop for it.
    fn code(self) -> quinn::VarInt {
        match self {
            Stop::Cancelled => file_code::CANCELLED,
            _ => file_code::FAILED,
        }
    }

    /// The state a transfer ends in when this stops it here.
    fn state(self) -> TransferState {
        match self {
            Stop::Cancelled => TransferState::Cancelled { by_peer: false },
            other => TransferState::Failed(other.problem()),
        }
    }
}

/// The transfers of this device and the receiving folder's settings.
pub(super) struct Files {
    home: PathBuf,
    settings: FileSettings,
    default_folder: Option<PathBuf>,
    next_id: u32,
    list: Vec<Entry>,
}

struct Entry {
    info: TransferInfo,
    done: Arc<AtomicU64>,
    stop: watch::Sender<Option<Stop>>,
    /// Outgoing: the file to send.
    source: Option<PathBuf>,
    /// Incoming: the connection it arrives on (`stable_id`).
    conn: Option<usize>,
}

impl Files {
    pub(super) fn new(home: &Path, default_folder: Option<PathBuf>) -> Files {
        let settings = FileSettings::load(home).unwrap_or_else(|e| {
            warn!("using the default file settings: {e}");
            FileSettings::default()
        });
        Files {
            home: home.to_path_buf(),
            settings,
            default_folder,
            next_id: 0,
            list: Vec::new(),
        }
    }

    fn folder(&self) -> Option<PathBuf> {
        (self.settings.folder.clone()).or_else(|| self.default_folder.clone())
    }

    fn insert(
        &mut self,
        peer: DeviceId,
        direction: Direction,
        name: String,
        size: u64,
        state: TransferState,
        source: Option<PathBuf>,
    ) -> &mut Entry {
        self.next_id += 1;
        self.list.push(Entry {
            info: TransferInfo {
                id: self.next_id,
                peer,
                direction,
                name,
                size,
                done: 0,
                state,
                file: None,
                detail: None,
            },
            done: Arc::default(),
            stop: watch::channel(None).0,
            source,
            conn: None,
        });
        self.trim();
        self.list.last_mut().expect("just pushed")
    }

    fn get_mut(&mut self, id: u32) -> Option<&mut Entry> {
        self.list.iter_mut().find(|e| e.info.id == id)
    }

    fn running(&self, peer: DeviceId, direction: Direction) -> usize {
        let runs = |e: &&Entry| {
            e.info.peer == peer
                && e.info.direction == direction
                && e.info.state == TransferState::Running
        };
        self.list.iter().filter(runs).count()
    }

    /// Bytes the running incoming transfers still have to write.
    fn incoming_owed(&self) -> u64 {
        let runs = |e: &&Entry| {
            e.info.direction == Direction::Incoming && e.info.state == TransferState::Running
        };
        let owed = |e: &Entry| e.info.size.saturating_sub(e.done.load(Ordering::Relaxed));
        self.list
            .iter()
            .filter(runs)
            .map(owed)
            .fold(0, u64::saturating_add)
    }

    /// Incoming transfers running and not asked to stop, from `peer` or
    /// from all: one that is stopping no longer holds its place.
    fn incoming_running(&self, peer: Option<DeviceId>) -> usize {
        let runs = |e: &&Entry| {
            e.info.direction == Direction::Incoming
                && e.info.state == TransferState::Running
                && e.stop.borrow().is_none()
                && peer.is_none_or(|p| p == e.info.peer)
        };
        self.list.iter().filter(runs).count()
    }

    /// Keeps the last [`MAX_FINISHED`] finished transfers.
    fn trim(&mut self) {
        let finished = self.list.iter().filter(|e| e.info.state.is_finished());
        let mut extra = finished.count().saturating_sub(MAX_FINISHED);
        self.list.retain(|e| {
            let drop = extra > 0 && e.info.state.is_finished();
            extra -= usize::from(drop);
            !drop
        });
    }

    fn any_running(&self) -> bool {
        (self.list.iter()).any(|e| e.info.state == TransferState::Running)
    }
}

impl Node {
    /// The transfers, the receiving folder and the largest file accepted.
    pub fn files(&self) -> FilesStatus {
        let st = self.inner.lock();
        let info = |e: &Entry| TransferInfo {
            done: e.done.load(Ordering::Relaxed),
            ..e.info.clone()
        };
        let order = |e: &&Entry| match e.info.state {
            TransferState::Running => 0,
            TransferState::Waiting => 1,
            _ => 2,
        };
        let mut list: Vec<&Entry> = st.files.list.iter().collect();
        // Finished ones newest first; the others in the order they came.
        list.sort_by_key(|e| {
            let finished = order(e) == 2;
            (
                order(e),
                if finished {
                    u32::MAX - e.info.id
                } else {
                    e.info.id
                },
            )
        });
        FilesStatus {
            transfers: list.into_iter().map(info).collect(),
            folder: st.files.folder(),
            limit_gb: st.files.settings.limit_gb,
        }
    }

    /// Queues the file at `path` (absolute, a regular file this device can
    /// read) for `peer`. Files to one peer go one at a time; at most
    /// [`MAX_WAITING`] wait. Returns the transfer's number.
    pub fn send_file(&self, peer: DeviceId, path: &Path) -> Result<u32> {
        if !path.is_absolute() {
            return Err(Error::Config("give the file's full path".into()));
        }
        let meta = std::fs::metadata(path)?;
        if !meta.is_file() {
            return Err(Error::Config(format!(
                "{} is not a file; folders are not sent",
                path.display()
            )));
        }
        std::fs::File::open(path)?;
        let name = path.file_name().map(OsStr::to_string_lossy);
        // Long names stay whole: the app shortens them keeping the extension.
        let name = crate::protocol::clean(name.as_deref().unwrap_or_default(), MAX_LEAF);
        let inner = &self.inner;
        let mut st = inner.lock();
        if !st.trust.contains(peer) {
            return Err(Error::UnknownDevice(peer.to_string()));
        }
        let session = st.sessions.get(&peer).ok_or(Error::NotConnected(peer))?;
        if !files_supported(session.hello.protocol_minor) {
            return Err(Error::Config(Problem::OlderVersion.to_string()));
        }
        let waiting = (st.files.list.iter())
            .filter(|e| e.info.state == TransferState::Waiting)
            .count();
        if waiting >= MAX_WAITING {
            return Err(Error::Config(format!(
                "{MAX_WAITING} files wait to be sent already"
            )));
        }
        let entry = st.files.insert(
            peer,
            Direction::Outgoing,
            name,
            meta.len(),
            TransferState::Waiting,
            Some(path.to_path_buf()),
        );
        let id = entry.info.id;
        if st.files.running(peer, Direction::Outgoing) > 0 {
            let info = st.files.get_mut(id).map(|e| e.info.clone());
            inner.emit(NodeEvent::Transfer(info.expect("just added")));
        }
        inner.start_next(&mut st, peer);
        Ok(id)
    }

    /// Cancels transfer `id`: a waiting one at once, a running one on both
    /// ends.
    pub fn cancel_transfer(&self, id: u32) -> Result<()> {
        let inner = &self.inner;
        let mut st = inner.lock();
        let entry = st.files.get_mut(id);
        let entry = entry.ok_or_else(|| Error::Config(format!("no transfer {id}")))?;
        match entry.info.state {
            TransferState::Waiting => {
                entry.info.state = TransferState::Cancelled { by_peer: false };
                let info = entry.info.clone();
                st.files.trim();
                inner.emit(NodeEvent::Transfer(info));
            }
            TransferState::Running => {
                entry.stop.send_replace(Some(Stop::Cancelled));
            }
            _ => return Err(Error::Config(format!("transfer {id} has ended"))),
        }
        Ok(())
    }

    /// Forgets the finished transfers. Returns how many.
    pub fn clear_transfers(&self) -> usize {
        let mut st = self.inner.lock();
        let before = st.files.list.len();
        st.files.list.retain(|e| !e.info.state.is_finished());
        before - st.files.list.len()
    }

    /// Received files go to `folder` from now on: an existing directory,
    /// given as an absolute path. Saved in `files.json`.
    pub fn set_files_folder(&self, folder: &Path) -> Result<()> {
        if !folder.is_absolute() {
            return Err(Error::Config("give the folder's full path".into()));
        }
        if !std::fs::metadata(folder)?.is_dir() {
            return Err(Error::Config(format!(
                "{} is not a folder",
                folder.display()
            )));
        }
        let mut st = self.inner.lock();
        let mut settings = st.files.settings.clone();
        settings.folder = Some(folder.to_path_buf());
        settings.save(&st.files.home)?;
        st.files.settings = settings;
        Ok(())
    }

    /// The largest file a peer may send, in GB of 10^9 bytes: one of
    /// [`LIMITS_GB`]. Saved in `files.json`.
    pub fn set_files_limit(&self, gb: u32) -> Result<()> {
        if !LIMITS_GB.contains(&gb) {
            return Err(Error::Config(
                "the largest file is 1, 4, 16 or 64 GB".into(),
            ));
        }
        let mut st = self.inner.lock();
        let mut settings = st.files.settings.clone();
        settings.limit_gb = gb;
        settings.save(&st.files.home)?;
        st.files.settings = settings;
        Ok(())
    }
}

impl Inner {
    /// Asks the running transfers that `which` picks to stop, and ends the
    /// waiting ones it picks.
    pub(super) fn stop_transfers(
        &self,
        st: &mut State,
        which: impl Fn(&TransferInfo) -> bool,
        stop: Stop,
    ) {
        let mut ended = Vec::new();
        for entry in st.files.list.iter_mut().filter(|e| which(&e.info)) {
            match entry.info.state {
                TransferState::Running => {
                    entry.stop.send_replace(Some(stop));
                }
                TransferState::Waiting => {
                    entry.info.state = stop.state();
                    ended.push(entry.info.clone());
                }
                _ => {}
            }
        }
        st.files.trim();
        for info in ended {
            self.emit(NodeEvent::Transfer(info));
        }
    }

    /// A session with `peer` on connection `conn` became the active one:
    /// incoming transfers from it on another connection stop, so that the
    /// peer can send again at once.
    pub(super) fn session_replaced(&self, st: &mut State, peer: DeviceId, conn: usize) {
        let stale = |e: &&mut Entry| {
            e.info.peer == peer
                && e.info.direction == Direction::Incoming
                && e.info.state == TransferState::Running
                && e.conn.is_some_and(|c| c != conn)
        };
        for entry in st.files.list.iter_mut().filter(stale) {
            entry.stop.send_replace(Some(Stop::Replaced));
        }
    }

    /// Waits, bounded, until no transfer runs.
    pub(super) async fn transfers_ended(&self, wait: Duration) {
        let _ = timeout(wait, async {
            loop {
                let settled = self.files_settled.notified();
                tokio::pin!(settled);
                settled.as_mut().enable();
                if !self.lock().files.any_running() {
                    return;
                }
                settled.await;
            }
        })
        .await;
    }

    /// Starts the next waiting file to `peer` if none runs and a session is
    /// up; without one the files wait for it.
    pub(super) fn start_next(self: &Arc<Self>, st: &mut State, peer: DeviceId) {
        let busy = st.files.running(peer, Direction::Outgoing) > 0;
        // A session whose connection just closed is about to go.
        let up = (st.sessions.get(&peer)).is_some_and(|s| s.conn.close_reason().is_none());
        if st.closing || busy || !up {
            return;
        }
        let next = st.files.list.iter_mut().find(|e| {
            e.info.peer == peer
                && e.info.direction == Direction::Outgoing
                && e.info.state == TransferState::Waiting
        });
        let Some(entry) = next else { return };
        entry.info.state = TransferState::Running;
        let id = entry.info.id;
        let path = entry.source.clone().unwrap_or_default();
        let (stop, done) = (entry.stop.subscribe(), entry.done.clone());
        self.emit(NodeEvent::Transfer(entry.info.clone()));
        info!(peer = %peer.short(), transfer = id, "sending a file");
        let inner = self.clone();
        self.rt.spawn(async move {
            let (state, detail) = inner.send_stream(id, peer, &path, stop, &done).await;
            inner.finish(id, state, detail);
        });
    }

    /// Ends transfer `id` in `state`; `detail` is this device's own text.
    fn finish(self: &Arc<Self>, id: u32, state: TransferState, detail: Option<String>) {
        let mut st = self.lock();
        let Some(entry) = st.files.get_mut(id) else {
            return;
        };
        entry.info.state = state;
        entry.info.done = entry.done.load(Ordering::Relaxed);
        entry.info.detail = detail;
        let info = entry.info.clone();
        st.files.trim();
        info!(peer = %info.peer.short(), transfer = id, bytes = info.done, state = ?info.state, "file transfer ended");
        self.emit(NodeEvent::Transfer(info.clone()));
        if info.direction == Direction::Outgoing {
            self.start_next(&mut st, info.peer);
        }
        drop(st);
        self.files_settled.notify_waiters();
    }

    /// A progress event, unless one went out less than [`PROGRESS`] ago.
    fn file_progress(&self) {
        let mut last = lock(&self.progress_at);
        if last.elapsed() >= PROGRESS {
            *last = Instant::now();
            drop(last);
            self.emit(NodeEvent::TransferProgress);
        }
    }

    /// Sends the file of transfer `id` on a stream of its own. The state it
    /// ends in and this device's own text.
    async fn send_stream(
        &self,
        id: u32,
        peer: DeviceId,
        path: &Path,
        mut stop: watch::Receiver<Option<Stop>>,
        done: &AtomicU64,
    ) -> (TransferState, Option<String>) {
        use TransferState::{Cancelled, Failed, Refused};
        let lost = |e: Error| (Failed(Problem::Disconnected), Some(e.to_string()));
        let session = self.lock().sessions.get(&peer).cloned();
        let Some(session) = session else {
            return (Failed(Problem::NotConnected), None);
        };
        if !files_supported(session.hello.protocol_minor) {
            return (Failed(Problem::OlderVersion), None);
        }
        let read_failed = |e: std::io::Error| (Failed(Problem::ReadFailed), Some(e.to_string()));
        let mut file = match tokio::fs::File::open(path).await {
            Ok(file) => file,
            Err(e) => return read_failed(e),
        };
        let size = match file.metadata().await {
            Ok(meta) if meta.is_file() => meta.len(),
            Ok(_) => return (Failed(Problem::ReadFailed), Some("not a file".into())),
            Err(e) => return read_failed(e),
        };
        if let Some(entry) = self.lock().files.get_mut(id) {
            entry.info.size = size;
        }
        let name = path.file_name().map(OsStr::to_string_lossy);
        let offer = FileOffer {
            name: name.unwrap_or_default().into_owned(),
            size,
        };
        let stall = self.timeouts.file_stall;
        let opened = timeout(stall, async {
            let (mut send, recv) = session.conn.open_bi().await?;
            // Input and the other streams go first.
            let _ = send.set_priority(-1);
            write_frame(&mut send, &StreamOpen::File(offer)).await?;
            Ok::<_, Error>((send, recv))
        });
        let (mut send, mut recv) = match opened.await {
            Ok(Ok(streams)) => streams,
            Ok(Err(e)) => return lost(e),
            Err(_) => return (Failed(Problem::Stalled), None),
        };
        let reply = tokio::select! {
            reply = timeout(stall, read_frame::<FileReply, _>(&mut recv)) => reply,
            stopped = wait_stop(&mut stop, true) => {
                let _ = send.reset(stopped.code());
                return (stopped.state(), None);
            }
        };
        match reply {
            Ok(Ok(FileReply::Accepted)) => {}
            Ok(Ok(FileReply::Rejected(why))) => return (Refused(why.into()), None),
            Ok(Err(e)) => return lost(e),
            Err(_) => return (Failed(Problem::Stalled), None),
        }
        let mut buf = vec![0; CHUNK];
        let mut sent = 0u64;
        // Exactly `size` bytes, then a probe that must find the end.
        let copied = loop {
            let want = usize::try_from(size - sent)
                .unwrap_or(CHUNK)
                .clamp(1, CHUNK);
            let n = match file.read(&mut buf[..want]).await {
                Ok(0) if sent == size => break Ok(()),
                Ok(_) if sent == size => break Err(Copy::Changed("it grew")),
                Ok(0) => break Err(Copy::Changed("it shrank")),
                Ok(n) => n,
                Err(e) => break Err(Copy::Read(e)),
            };
            let write = tokio::select! {
                biased;
                stopped = wait_stop(&mut stop, true) => break Err(Copy::Stopped(stopped)),
                write = timeout(stall, send.write_all(&buf[..n])) => write,
            };
            match write {
                Ok(Ok(())) => {}
                Ok(Err(quinn::WriteError::Stopped(code))) => break Err(Copy::PeerStopped(code)),
                Ok(Err(e)) => break Err(Copy::Lost(e.to_string())),
                Err(_) => break Err(Copy::Stalled),
            }
            sent += n as u64;
            done.store(sent, Ordering::Relaxed);
            self.file_progress();
        };
        match copied {
            Ok(()) => {
                let _ = send.finish();
            }
            Err(Copy::Stopped(stopped)) => {
                let _ = send.reset(stopped.code());
                return (stopped.state(), None);
            }
            Err(Copy::PeerStopped(code)) => {
                // The receiver says why in its last frame.
                let why = timeout(self.timeouts.handshake, read_frame(&mut recv)).await;
                return match why {
                    Ok(Ok(done)) => sent_state(done),
                    _ if code == file_code::CANCELLED => (Cancelled { by_peer: true }, None),
                    _ => (Failed(Problem::Failed), None),
                };
            }
            Err(failed) => {
                let _ = send.reset(file_code::FAILED);
                return match failed {
                    Copy::Read(e) => read_failed(e),
                    Copy::Changed(how) => (
                        Failed(Problem::ReadFailed),
                        Some(format!("the file changed while it was sent: {how}")),
                    ),
                    Copy::Stalled => (Failed(Problem::Stalled), None),
                    Copy::Lost(e) => (Failed(Problem::Disconnected), Some(e)),
                    Copy::Stopped(_) | Copy::PeerStopped(_) => unreachable!("handled above"),
                };
            }
        }
        // All bytes are out; the receiver syncs the file before it answers,
        // which may take a while. Cancelling here would come too late.
        let answer = tokio::select! {
            answer = timeout(4 * stall, read_frame::<FileDone, _>(&mut recv)) => answer,
            stopped = wait_stop(&mut stop, false) => {
                let _ = send.reset(stopped.code());
                return (stopped.state(), None);
            }
        };
        match answer {
            Ok(Ok(done)) => sent_state(done),
            Ok(Err(e)) => lost(e),
            Err(_) => (Failed(Problem::Stalled), None),
        }
    }
}

/// How copying a file onto its stream ended early.
enum Copy {
    Stopped(Stop),
    /// The receiver stopped the stream, with this code.
    PeerStopped(quinn::VarInt),
    Read(std::io::Error),
    /// The file's size changed while it was sent.
    Changed(&'static str),
    Stalled,
    Lost(String),
}

/// The sender's state from the receiver's last frame.
fn sent_state(done: FileDone) -> (TransferState, Option<String>) {
    match done {
        FileDone::Saved => (TransferState::Sent, None),
        FileDone::Failed(FileFailure::Cancelled) => {
            (TransferState::Cancelled { by_peer: true }, None)
        }
        FileDone::Failed(why) => (TransferState::Failed(why.into()), None),
    }
}

/// The first stop asked for; with `cancellable` false a cancel is ignored.
/// Never returns once nobody can ask any more.
async fn wait_stop(stop: &mut watch::Receiver<Option<Stop>>, cancellable: bool) -> Stop {
    let wanted = |s: &Option<Stop>| s.is_some_and(|s| cancellable || s != Stop::Cancelled);
    let stopped = stop.wait_for(wanted).await.map(|s| s.expect("matched"));
    match stopped {
        Ok(stopped) => stopped,
        Err(_) => std::future::pending().await,
    }
}

/// The reserved final file and the part file of one incoming transfer.
/// Both are removed when it drops, unless `keep` was set once the file got
/// its name; the reserved one only while it is still empty, so a file someone
/// put in its place stays. Dropping it also removes the pair from the record
/// of leftovers.
struct Partial {
    reserved: PathBuf,
    part: PathBuf,
    folder: PathBuf,
    leaf: String,
    /// The number of the reserved name.
    number: u32,
    leftovers: Arc<Leftovers>,
    part_made: bool,
    keep: bool,
}

impl Drop for Partial {
    fn drop(&mut self) {
        if !self.keep {
            if self.part_made {
                let _ = std::fs::remove_file(&self.part);
            }
            remove_if_empty(&self.reserved);
        }
        self.leftovers.remove(&self.reserved);
    }
}

/// Removes `path` while it is an empty regular file (not a link): a
/// placeholder nobody wrote into.
fn remove_if_empty(path: &Path) {
    let empty = std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() == 0);
    if empty {
        let _ = std::fs::remove_file(path);
    }
}

/// The most leftover pairs read from the file at start.
const MAX_LEFTOVERS: usize = 64;
/// The record of running incoming transfers' files in the node home.
pub(super) const LEFTOVERS_FILE: &str = "files-partial.json";

/// A reserved file and its part file.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Leftover {
    reserved: PathBuf,
    part: PathBuf,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct LeftoverFile {
    partial: Vec<Leftover>,
}

/// The reserved and part files of the running incoming transfers, kept in
/// [`LEFTOVERS_FILE`] (written atomically) so that the next start removes
/// what a crash or a kill left behind.
pub(super) struct Leftovers {
    path: PathBuf,
    list: Mutex<Vec<Leftover>>,
}

impl Leftovers {
    /// Removes what the file lists from an earlier run, the part always, the
    /// reserved file only while it is an empty regular file, and starts an
    /// empty record. Only pairs whose part is the reserved file's name with
    /// [`PART_SUFFIX`] in the same folder count.
    pub(super) fn clean(home: &Path) -> Leftovers {
        let path = home.join(LEFTOVERS_FILE);
        let read: Option<LeftoverFile> = read_json(&path).unwrap_or_else(|e| {
            warn!("ignoring {LEFTOVERS_FILE}: {e}");
            None
        });
        for left in read.unwrap_or_default().partial.iter().take(MAX_LEFTOVERS) {
            let name = left.reserved.file_name().map(|n| {
                let mut part = n.to_os_string();
                part.push(PART_SUFFIX);
                part
            });
            let paired = left.part.parent() == left.reserved.parent()
                && name.as_deref() == left.part.file_name();
            if !paired {
                continue;
            }
            if std::fs::symlink_metadata(&left.part).is_ok_and(|m| !m.is_dir()) {
                let _ = std::fs::remove_file(&left.part);
            }
            remove_if_empty(&left.reserved);
            info!("removed the partial file of a transfer an earlier run left");
        }
        let leftovers = Leftovers {
            path,
            list: Mutex::default(),
        };
        leftovers.save(&[]);
        leftovers
    }

    fn save(&self, list: &[Leftover]) {
        let file = LeftoverFile {
            partial: list.to_vec(),
        };
        if let Err(e) = write_json(&self.path, &file) {
            warn!("cannot save {LEFTOVERS_FILE}: {e}");
        }
    }

    fn add(&self, reserved: &Path, part: &Path) {
        let mut list = lock(&self.list);
        list.push(Leftover {
            reserved: reserved.to_path_buf(),
            part: part.to_path_buf(),
        });
        self.save(&list);
    }

    fn remove(&self, reserved: &Path) {
        let mut list = lock(&self.list);
        let before = list.len();
        list.retain(|l| l.reserved != reserved);
        if list.len() != before {
            self.save(&list);
        }
    }
}

/// Creates a file that did not exist (and is not a link), never executable.
fn create_new(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o644);
    }
    options.open(path)
}

type Refusal = (FileRefusal, Option<String>);

/// An admitted incoming transfer: its number, its stop signal, its byte
/// counter, the folder it goes to and the bytes the other running incoming
/// transfers still have to write.
type Slot = (
    u32,
    watch::Receiver<Option<Stop>>,
    Arc<AtomicU64>,
    PathBuf,
    u64,
);

/// Checks the folder and the free space, which must cover `size` and the
/// `owed` bytes of the other running transfers, then reserves the first free
/// name of `leaf` in `folder` and creates its part file. Blocking.
fn prepare(
    disk: &dyn crate::files::Disk,
    leftovers: &Arc<Leftovers>,
    folder: &Path,
    leaf: &str,
    size: u64,
    owed: u64,
) -> Result<(Partial, std::fs::File), Refusal> {
    if !folder.is_dir() {
        let why = format!("{} is not a folder", folder.display());
        return Err((FileRefusal::NoFolder, Some(why)));
    }
    match disk.free_space(folder) {
        Ok(free) if free.saturating_sub(size.saturating_add(owed)) < KEEP_FREE => {
            return Err((FileRefusal::DiskFull, None));
        }
        Ok(_) => {}
        Err(e) => {
            let why = format!("cannot read the free space: {e}");
            return Err((FileRefusal::Failed, Some(why)));
        }
    }
    let failed = |e: std::io::Error| (FileRefusal::Failed, Some(e.to_string()));
    for number in 0..=MAX_NUMBER {
        let name = numbered(leaf, number);
        let reserved = folder.join(&name);
        // The name is one component inside the folder, whatever it holds.
        if reserved.parent() != Some(folder) || reserved.file_name() != Some(OsStr::new(&name)) {
            return Err((FileRefusal::Failed, Some("unsafe name".into())));
        }
        match create_new(&reserved) {
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(failed(e)),
        }
        // Recorded before the part exists, so a crash from here on leaves
        // nothing after the next start.
        let part = folder.join(format!("{name}{PART_SUFFIX}"));
        leftovers.add(&reserved, &part);
        let mut partial = Partial {
            part,
            reserved,
            folder: folder.to_path_buf(),
            leaf: leaf.to_string(),
            number,
            leftovers: leftovers.clone(),
            part_made: false,
            keep: false,
        };
        match create_new(&partial.part) {
            Ok(file) => {
                partial.part_made = true;
                // Marked before the first byte: the mark stays with the
                // data under every name it gets, and after a crash too.
                if let Err(e) = disk.mark(&partial.part) {
                    warn!("cannot mark a received file as downloaded: {e}");
                }
                return Ok((partial, file));
            }
            // Another transfer's part: try the next name.
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(failed(e)),
        }
    }
    Err((FileRefusal::NameTaken, None))
}

/// Gives the complete part a name without ever replacing a file. The
/// reserved placeholder goes first if it is still empty; then the part is
/// hard-linked to the first free name from the transfer's own number on (a
/// link fails when the name exists) and the part removed. On a volume
/// without hard links (FAT, exFAT) it is renamed, only after checking that
/// the name is free: another program could take the name between the check
/// and the rename. Blocking. Returns the file's path.
fn place(
    folder: &Path,
    leaf: &str,
    first: u32,
    reserved: &Path,
    part: &Path,
) -> std::io::Result<PathBuf> {
    remove_if_empty(reserved);
    for number in first..=MAX_NUMBER {
        let target = folder.join(numbered(leaf, number));
        match std::fs::hard_link(part, &target) {
            Ok(()) => {
                let _ = std::fs::remove_file(part);
                return Ok(target);
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(_) => match std::fs::symlink_metadata(&target) {
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    std::fs::rename(part, &target)?;
                    return Ok(target);
                }
                _ => continue,
            },
        }
    }
    Err(std::io::Error::new(
        ErrorKind::AlreadyExists,
        "every numbered form of the name is taken",
    ))
}

/// How taking the data of an incoming file ended early.
enum Take {
    Stopped(Stop),
    SenderCancelled,
    SenderFailed,
    WrongSize,
    Stalled,
    Write(std::io::Error),
    Lost(String),
}

impl Take {
    /// The last frame to the sender, this device's state and its own text.
    fn outcome(self) -> (FileFailure, TransferState, Option<String>) {
        use TransferState::{Cancelled, Failed};
        match self {
            Take::Stopped(Stop::Cancelled) => {
                (FileFailure::Cancelled, Cancelled { by_peer: false }, None)
            }
            Take::Stopped(Stop::Denied) => (FileFailure::NotAllowed, Stop::Denied.state(), None),
            Take::Stopped(stop) => (FileFailure::Failed, stop.state(), None),
            Take::SenderCancelled => (FileFailure::Cancelled, Cancelled { by_peer: true }, None),
            Take::SenderFailed => (FileFailure::Failed, Failed(Problem::ReadFailed), None),
            Take::WrongSize => (FileFailure::WrongSize, Failed(Problem::WrongSize), None),
            Take::Stalled => (FileFailure::Stalled, Failed(Problem::Stalled), None),
            Take::Write(e) => (
                FileFailure::WriteFailed,
                Failed(Problem::WriteFailed),
                Some(e.to_string()),
            ),
            Take::Lost(e) => (FileFailure::Failed, Failed(Problem::Disconnected), Some(e)),
        }
    }
}

impl Inner {
    /// The checks a file offer passes under the state lock, in this order:
    /// the permission (so a peer without it learns nothing else), the name's
    /// length, the running transfers, the folder and the size. A refused
    /// offer is kept as a finished transfer, except one from a peer without
    /// the permission: that one leaves no trace but a debug log, so a peer
    /// cannot flood the list and the event lines. While the node stops,
    /// every offer is refused as busy.
    fn admit_file(
        &self,
        peer: DeviceId,
        conn: usize,
        offer: &FileOffer,
    ) -> Result<Slot, FileRefusal> {
        let mut st = self.lock();
        if !st.trust.get(peer).is_some_and(|p| p.allow_files) {
            debug!(peer = %peer.short(), "file refused: not allowed");
            return Err(FileRefusal::NotAllowed);
        }
        if st.closing {
            return Err(FileRefusal::Busy);
        }
        let files = &st.files;
        let folder = files.folder();
        let owed = files.incoming_owed();
        let refusal = if offer.name.len() > MAX_FILE_NAME {
            Some(FileRefusal::Invalid)
        } else if files.incoming_running(Some(peer)) >= MAX_INCOMING_PER_PEER
            || files.incoming_running(None) >= MAX_INCOMING
        {
            Some(FileRefusal::Busy)
        } else if folder.is_none() {
            Some(FileRefusal::NoFolder)
        } else if offer.size > files.settings.limit_bytes() {
            Some(FileRefusal::TooLarge)
        } else {
            None
        };
        let state = match refusal {
            Some(why) => TransferState::Refused(why.into()),
            None => TransferState::Running,
        };
        // The name the file gets, before numbering: never a shorter cut that
        // could hide its extension.
        let name = leaf_name(&offer.name);
        let entry = st
            .files
            .insert(peer, Direction::Incoming, name, offer.size, state, None);
        entry.conn = Some(conn);
        let slot = (entry.info.id, entry.stop.subscribe(), entry.done.clone());
        match (refusal, folder) {
            (None, Some(folder)) => Ok((slot.0, slot.1, slot.2, folder, owed)),
            (refusal, _) => {
                let info = entry.info.clone();
                info!(peer = %peer.short(), transfer = info.id, ?refusal, "file refused");
                self.emit(NodeEvent::Transfer(info));
                Err(refusal.unwrap_or(FileRefusal::NoFolder))
            }
        }
    }

    /// Takes exactly `size` bytes into `file`, and one probe that must find
    /// the stream's end.
    async fn take_data(
        &self,
        size: u64,
        recv: &mut quinn::RecvStream,
        file: &mut tokio::fs::File,
        stop: &mut watch::Receiver<Option<Stop>>,
        done: &AtomicU64,
    ) -> Result<(), Take> {
        let stall = self.timeouts.file_stall;
        let mut got = 0u64;
        loop {
            let left = size - got;
            let max = usize::try_from(left).unwrap_or(CHUNK).clamp(1, CHUNK);
            let read = tokio::select! {
                biased;
                stopped = wait_stop(stop, true) => return Err(Take::Stopped(stopped)),
                read = timeout(stall, recv.read_chunk(max, true)) => read,
            };
            let chunk = match read {
                Err(_) => return Err(Take::Stalled),
                Ok(Err(quinn::ReadError::Reset(code))) if code == file_code::CANCELLED => {
                    return Err(Take::SenderCancelled);
                }
                Ok(Err(quinn::ReadError::Reset(_))) => return Err(Take::SenderFailed),
                Ok(Err(e)) => return Err(Take::Lost(e.to_string())),
                Ok(Ok(None)) if left == 0 => return Ok(()),
                Ok(Ok(None)) => return Err(Take::WrongSize),
                Ok(Ok(Some(chunk))) => chunk.bytes,
            };
            if chunk.len() as u64 > left {
                return Err(Take::WrongSize);
            }
            file.write_all(&chunk).await.map_err(Take::Write)?;
            got += chunk.len() as u64;
            done.store(got, Ordering::Relaxed);
            self.file_progress();
        }
    }

    /// Saves the complete part under its name (see [`place`]), if no stop came
    /// and the permission still holds once the data is on disk: a cancel or a
    /// deny during the flush and sync wins. Returns the file's path.
    async fn keep(
        &self,
        peer: DeviceId,
        partial: &mut Partial,
        mut file: tokio::fs::File,
        stop: &watch::Receiver<Option<Stop>>,
    ) -> Result<PathBuf, Take> {
        file.flush().await.map_err(Take::Write)?;
        file.sync_all().await.map_err(Take::Write)?;
        drop(file);
        // Under the state lock, where a deny or a cancel is decided.
        {
            let st = self.lock();
            if let Some(stopped) = *stop.borrow() {
                return Err(Take::Stopped(stopped));
            }
            if !st.trust.get(peer).is_some_and(|p| p.allow_files) {
                return Err(Take::Stopped(Stop::Denied));
            }
        }
        let (folder, leaf, number) = (partial.folder.clone(), partial.leaf.clone(), partial.number);
        let (reserved, part) = (partial.reserved.clone(), partial.part.clone());
        let placed = self
            .rt
            .spawn_blocking(move || place(&folder, &leaf, number, &reserved, &part))
            .await;
        match placed {
            Ok(Ok(path)) => {
                partial.keep = true;
                Ok(path)
            }
            Ok(Err(e)) => Err(Take::Write(e)),
            Err(e) => Err(Take::Write(std::io::Error::other(e))),
        }
    }

    /// The name a received file got, which may differ from the reserved one.
    fn saved_as(&self, id: u32, file: PathBuf) {
        if let Some(entry) = self.lock().files.get_mut(id) {
            entry.info.file = Some(file);
        }
    }

    /// Records the reserved name of a running incoming transfer and reports
    /// its start.
    fn receiving(&self, id: u32, file: PathBuf) {
        let mut st = self.lock();
        if let Some(entry) = st.files.get_mut(id) {
            entry.info.file = Some(file);
            let info = entry.info.clone();
            info!(peer = %info.peer.short(), transfer = id, bytes = info.size, "receiving a file");
            self.emit(NodeEvent::Transfer(info));
        }
    }
}

/// Answers a refused offer and ends the stream.
async fn reject(
    wait: Duration,
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
    why: FileRefusal,
) {
    let _ = timeout(wait, write_frame(&mut send, &FileReply::Rejected(why))).await;
    let _ = send.finish();
    let _ = recv.stop(file_code::FAILED);
}

/// One file offered by `peer`: the checks, the reply, the data and the last
/// frame.
pub(super) async fn receive(
    inner: Arc<Inner>,
    peer: DeviceId,
    conn: usize,
    offer: FileOffer,
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
) {
    let wait = inner.timeouts.handshake;
    let (id, mut stop, done, folder, owed) = match inner.admit_file(peer, conn, &offer) {
        Ok(slot) => slot,
        Err(why) => return reject(wait, send, recv, why).await,
    };
    let (disk, leaf, size) = (inner.disk.clone(), leaf_name(&offer.name), offer.size);
    let leftovers = inner.leftovers.clone();
    let prepared = inner
        .rt
        .spawn_blocking(move || prepare(&*disk, &leftovers, &folder, &leaf, size, owed))
        .await;
    let (mut partial, file) = match prepared {
        Ok(Ok(prepared)) => prepared,
        Ok(Err((why, detail))) => {
            inner.finish(id, TransferState::Refused(why.into()), detail);
            return reject(wait, send, recv, why).await;
        }
        Err(e) => {
            let why = FileRefusal::Failed;
            inner.finish(id, TransferState::Refused(why.into()), Some(e.to_string()));
            return reject(wait, send, recv, why).await;
        }
    };
    inner.receiving(id, partial.reserved.clone());
    let accepted = timeout(wait, write_frame(&mut send, &FileReply::Accepted)).await;
    if !matches!(accepted, Ok(Ok(()))) {
        let state = TransferState::Failed(Problem::Disconnected);
        return inner.finish(id, state, None);
    }
    let mut file = tokio::fs::File::from_std(file);
    let taken = inner
        .take_data(size, &mut recv, &mut file, &mut stop, &done)
        .await;
    let kept = match taken {
        Ok(()) => inner.keep(peer, &mut partial, file, &stop).await,
        Err(why) => {
            drop(file);
            Err(why)
        }
    };
    let (last, state, detail) = match kept {
        Ok(path) => {
            inner.saved_as(id, path);
            (FileDone::Saved, TransferState::Saved, None)
        }
        Err(why) => {
            // The partial file goes before anyone hears of the failure.
            let (failure, state, detail) = why.outcome();
            drop(partial);
            (FileDone::Failed(failure), state, detail)
        }
    };
    let _ = timeout(wait, write_frame(&mut send, &last)).await;
    let _ = send.finish();
    if last != FileDone::Saved {
        let code = match state {
            TransferState::Cancelled { by_peer: false } => file_code::CANCELLED,
            _ => file_code::FAILED,
        };
        let _ = recv.stop(code);
    }
    inner.finish(id, state, detail);
}
