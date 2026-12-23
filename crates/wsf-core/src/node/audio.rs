//! Audio streams: listens, the request stream, the media connection, the
//! mixers and their outputs, captures. See PROTOCOL.md, "Audio streams".
//!
//! Safety rules: whatever ends a stream, its capture ends with it, off the
//! async threads. Received audio is only played, never sent on. A peer is
//! sent `StreamOpen::Audio` only when its `Hello` says it understands it. The
//! echo guard (D53): this device never both plays a peer's microphone and
//! sends its own microphone to that peer; whichever came first wins.

use std::sync::OnceLock;

use tokio::select;
use tokio::sync::{mpsc, watch};

use super::display::{NO_REPLY, Replies, STEADY, dial_media, discard, last_reply, tell};
use super::input::send_frame;
use super::*;
use crate::audio::{
    ArrivalLimit, AudioConfig, AudioDatagram, AudioHost, AudioSender, AudioSource, AudioStream,
    Destination, FEEDBACK_INTERVAL, FailedFn, MAX_DATAGRAM, Mixer, Playback, SenderStats,
    TrackStats, VirtualMicrophone, loops,
};
use crate::kvm::{AudioListen, MAX_LISTENS};
use crate::protocol::{AudioEnd, AudioReject, AudioReply, AudioRequest, audio_supported};

/// Streams this device sends, in total. One per peer and source.
const MAX_OUTGOING: usize = 8;
/// Why a peer on 0.1.1 or older is not asked.
pub(super) const OLD_PEER: &str = "the peer's version cannot stream audio";
const NOT_CONNECTED: &str = "not connected";

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioRole {
    /// A peer hears this device.
    Source,
    /// This device plays a peer.
    Listener,
}

/// One audio stream, or a listen that waits for one.
#[derive(Debug, Clone)]
pub struct AudioStatus {
    pub peer: DeviceId,
    pub role: AudioRole,
    pub source: AudioSource,
    pub state: DisplayState,
    pub config: Option<AudioConfig>,
    /// Listener: 0 to 100.
    pub volume: u8,
    pub muted: bool,
    /// Listener: where it plays.
    pub to: Destination,
    pub stats: Option<AudioStats>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AudioStats {
    Listener(TrackStats),
    Source(SenderStats),
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

impl std::fmt::Display for AudioStats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AudioStats::Listener(s) => {
                let j = &s.jitter;
                write!(
                    f,
                    "received {}, concealed {}, late {}, dropped {}; ",
                    j.received, j.concealed, j.late, j.dropped
                )?;
                match s.delay {
                    Some(delay) => write!(f, "buffer {:.1} ms", ms(delay))?,
                    None => f.write_str("buffer filling")?,
                }
                write!(
                    f,
                    " (target {:.1} ms), correction {:+} ppm",
                    ms(s.target),
                    s.correction_ppm
                )
            }
            AudioStats::Source(s) => {
                write!(f, "sent {} of {} frames", s.sent, s.frames)?;
                if s.paused {
                    f.write_str(" (paused: no report)")?;
                }
                match s.feedback {
                    Some(r) => write!(
                        f,
                        "; the listener concealed {}, buffer {:.1} ms",
                        r.concealed,
                        f64::from(r.delay_us) / 1000.0
                    ),
                    None => f.write_str("; no report yet"),
                }
            }
        }
    }
}

/// A destination that is open now, and the callbacks of its device that
/// found less than they needed since it opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioOutput {
    pub to: Destination,
    pub gaps: u64,
}

/// A listen and what its supervisor makes of it.
pub(super) struct Incoming {
    listen: AudioListen,
    wake: Arc<Notify>,
    /// Ends it for good; taken once it was told to.
    cancel: Option<oneshot::Sender<&'static str>>,
    state: DisplayState,
    /// While a stream plays: its track in the mixer of a destination, new
    /// for every stream, and its config.
    playing: Option<(u64, Destination, AudioConfig)>,
}

/// A sound of this device that a peer hears or asked for.
pub(super) struct Outgoing {
    peer: DeviceId,
    source: AudioSource,
    cancel: Option<oneshot::Sender<AudioEnd>>,
    /// Set once the capture is open.
    speaking: Option<Arc<Speaking>>,
}

/// Where a listen of a peer's sound stands, for the source side of the echo
/// guard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Listening {
    /// Not connected, held back by the guard, or between retries.
    Waiting,
    /// Its request is on the way.
    Asking,
    Playing,
}

/// The source side of the echo guard (D53): whether this device (`me`)
/// refuses `peer` a sound that would close a loop with its own listen of
/// that peer, which is `listening` (the furthest along of them). A listen
/// that plays wins; of two that ask at once, the lower device ID's; a
/// listen that waits gives way, and its listener side holds it back.
fn refuses_loop(listening: Option<Listening>, me: DeviceId, peer: DeviceId) -> bool {
    match listening {
        Some(Listening::Playing) => true,
        Some(Listening::Asking) => me < peer,
        Some(Listening::Waiting) | None => false,
    }
}

/// What a peer needs to hear a source.
fn needed(source: AudioSource) -> Capability {
    match source {
        AudioSource::System => Capability::Audio,
        AudioSource::Microphone => Capability::Microphone,
    }
}

/// A destination: its mixer, and while it is open the device and the thread
/// that renders the mixer for it (D52).
struct Sink {
    to: Destination,
    mixer: Arc<Mutex<Mixer>>,
    open: Mutex<Option<Open>>,
    /// The reason of the device's latest failure, and how many there were.
    failed: watch::Sender<String>,
    failures: Arc<AtomicU64>,
}

/// An open destination. The device goes first, so no callback runs once the
/// thread goes.
struct Open {
    _device: AudioStream,
    playback: Playback,
    /// Failures of the destination before it opened.
    failures: u64,
}

impl Sink {
    fn new(to: Destination) -> Sink {
        Sink {
            to,
            mixer: Arc::default(),
            open: Mutex::new(None),
            failed: watch::channel(String::new()).0,
            failures: Arc::default(),
        }
    }

    /// What a failure of it says.
    fn what(&self) -> &'static str {
        match self.to {
            Destination::Speakers => "the audio output",
            Destination::VirtualMicrophone => "the virtual microphone",
        }
    }
}

/// The audio parts of the node.
pub(super) struct Audio {
    /// Dropped at shutdown, on a blocking thread.
    host: Mutex<Option<Arc<dyn AudioHost>>>,
    /// What the host captures.
    pub(super) sources: Vec<AudioSource>,
    pub(super) can_play: bool,
    /// By [`Destination`].
    sinks: [Sink; 2],
    /// Destinations open and close one at a time.
    opening: Mutex<()>,
    /// The clock of the mixers and of arrivals.
    clock: std::time::Instant,
}

impl Audio {
    pub(super) fn new(host: Option<Box<dyn AudioHost>>) -> Audio {
        let host: Option<Arc<dyn AudioHost>> = host.map(Arc::from);
        Audio {
            sources: host.as_ref().map(|h| h.sources()).unwrap_or_default(),
            can_play: host.is_some(),
            host: Mutex::new(host),
            sinks: Destination::ALL.map(Sink::new),
            opening: Mutex::new(()),
            clock: std::time::Instant::now(),
        }
    }

    fn host(&self) -> Result<Arc<dyn AudioHost>> {
        lock(&self.host)
            .clone()
            .ok_or_else(|| Error::Closed("node stopped".into()))
    }

    fn sink(&self, to: Destination) -> &Sink {
        &self.sinks[to as usize]
    }

    fn now(&self) -> Duration {
        self.clock.elapsed()
    }
}

impl State {
    pub(super) fn end_outgoing(&mut self, reason: AudioEnd, which: impl Fn(&Outgoing) -> bool) {
        for outgoing in self.speaking.values_mut().filter(|o| which(o)) {
            tell(&mut outgoing.cancel, reason);
        }
    }

    fn end_listens(&mut self, why: &'static str, which: impl Fn(&AudioListen) -> bool) {
        for incoming in self.listens.values_mut().filter(|l| which(&l.listen)) {
            tell(&mut incoming.cancel, why);
        }
    }

    /// Ends the audio streams with `peer`, or all, in both directions.
    pub(super) fn end_audio(
        &mut self,
        peer: Option<DeviceId>,
        why: &'static str,
        reason: AudioEnd,
    ) {
        self.end_listens(why, |l| peer.is_none_or(|p| p == l.peer));
        self.end_outgoing(reason, |o| peer.is_none_or(|p| p == o.peer));
    }

    /// A withdrawn permission ends the streams that needed it.
    pub(super) fn audio_withdrawn(&mut self, peer: DeviceId, what: Capability) {
        let reason = AudioEnd::PermissionWithdrawn;
        self.end_outgoing(reason, |o| o.peer == peer && needed(o.source) == what);
    }

    pub(super) fn wake_listens(&self, peer: DeviceId) {
        for incoming in self.listens.values().filter(|l| l.listen.peer == peer) {
            incoming.wake.notify_one();
        }
    }

    /// Listener side of the echo guard: why `listen` must not ask, if this
    /// device sends the peer a sound that would close a loop with it.
    fn would_loop(&self, listen: &AudioListen) -> Option<String> {
        let mut sent = self.speaking.values().filter(|o| o.peer == listen.peer);
        if !sent.any(|o| loops(listen.source, o.source)) {
            return None;
        }
        let name = self.trust.get(listen.peer).map(|p| p.name.clone());
        let name = name.unwrap_or_else(|| listen.peer.short());
        Some(format!(
            "would make a loop: {name} hears this device's microphone"
        ))
    }
}

impl Node {
    /// The sources this device can capture for peers.
    pub fn audio_sources(&self) -> &[AudioSource] {
        &self.inner.audio.sources
    }

    /// Whether this device can play audio of peers.
    pub fn can_play_audio(&self) -> bool {
        self.inner.audio.can_play
    }

    /// Whether sounds of peers can play on a virtual microphone here, asked
    /// of the audio host each time.
    pub fn virtual_microphone(&self) -> VirtualMicrophone {
        self.inner.virtual_microphone()
    }

    /// The destinations open now, with their gaps.
    pub fn audio_outputs(&self) -> Vec<AudioOutput> {
        let sinks = self.inner.audio.sinks.iter();
        let open = sinks.filter_map(|sink| {
            let gaps = lock(&sink.open).as_ref()?.playback.gaps();
            Some(AudioOutput { to: sink.to, gaps })
        });
        open.collect()
    }

    /// Plays `source` of `peer` here whenever the peer is connected, on the
    /// destination it had, or the speakers. Stored in `layout.json`.
    pub fn listen(&self, peer: DeviceId, source: AudioSource) -> Result<()> {
        self.inner.listen_where(peer, source, None)?;
        self.inner.rouse_if_auto(peer);
        Ok(())
    }

    /// As [`Node::listen`], on `to`. Another destination than before
    /// restarts the stream there, with its volume and mute.
    pub fn listen_on(&self, peer: DeviceId, source: AudioSource, to: Destination) -> Result<()> {
        self.inner.listen_where(peer, source, Some(to))?;
        self.inner.rouse_if_auto(peer);
        Ok(())
    }

    /// Stops playing `source` of `peer`.
    pub fn unlisten(&self, peer: DeviceId, source: AudioSource) -> Result<()> {
        self.inner.unlisten(peer, source)
    }

    /// Sets the volume (0 to 100) of `source` of `peer`, stored with the
    /// listen.
    pub fn set_volume(&self, peer: DeviceId, source: AudioSource, volume: u8) -> Result<()> {
        self.inner.set_volume(peer, source, volume)
    }

    /// Mutes or unmutes `source` of `peer`, stored with the listen.
    pub fn set_muted(&self, peer: DeviceId, source: AudioSource, muted: bool) -> Result<()> {
        self.inner.set_muted(peer, source, muted)
    }

    /// Sounds of peers played here, then sounds of this device heard by
    /// peers.
    pub fn audio(&self) -> Vec<AudioStatus> {
        let mut list = Vec::new();
        let mut tracks = Vec::new();
        let mut senders = Vec::new();
        let st = self.inner.lock();
        for l in st.listens.values() {
            list.push(AudioStatus {
                peer: l.listen.peer,
                role: AudioRole::Listener,
                source: l.listen.source,
                state: match l.cancel {
                    Some(_) => l.state.clone(),
                    None => DisplayState::Ending,
                },
                config: l.playing.map(|p| p.2),
                volume: l.listen.volume,
                muted: l.listen.muted,
                to: l.listen.to,
                stats: None,
            });
            tracks.push(l.playing.map(|p| (p.0, p.1)));
            senders.push(None);
        }
        for o in st.speaking.values() {
            list.push(AudioStatus {
                peer: o.peer,
                role: AudioRole::Source,
                source: o.source,
                state: match (&o.cancel, &o.speaking) {
                    (None, _) => DisplayState::Ending,
                    (_, None) => DisplayState::Opening,
                    (_, Some(_)) => DisplayState::Running,
                },
                config: o.speaking.as_ref().map(|s| s.config),
                volume: 100,
                muted: false,
                to: Destination::default(),
                stats: None,
            });
            tracks.push(None);
            senders.push(o.speaking.clone());
        }
        drop(st);
        // Audio threads take the mixers' and the senders' locks, so not under
        // the node's.
        for (status, track) in list.iter_mut().zip(&tracks) {
            if let Some((id, to)) = track {
                let stats = lock(&self.inner.audio.sink(*to).mixer).stats(*id);
                status.stats = stats.map(AudioStats::Listener);
            }
        }
        for (status, speaking) in list.iter_mut().zip(senders) {
            if let Some(s) = speaking {
                status.stats = Some(AudioStats::Source(lock(&s.sender).stats()));
            }
        }
        list
    }
}

impl Inner {
    /// See [`Node::virtual_microphone`].
    pub(super) fn virtual_microphone(&self) -> VirtualMicrophone {
        match self.audio.host() {
            Ok(host) => host.virtual_microphone(),
            Err(_) => VirtualMicrophone::Unsupported("no audio here".into()),
        }
    }

    /// See [`Node::listen`] and [`Node::listen_on`].
    pub(super) fn listen_where(
        self: &Arc<Self>,
        peer: DeviceId,
        source: AudioSource,
        to: Option<Destination>,
    ) -> Result<()> {
        if !self.audio.can_play {
            return Err(Error::Unsupported("playing audio of peers".into()));
        }
        if to == Some(Destination::VirtualMicrophone) {
            match self.virtual_microphone() {
                VirtualMicrophone::Ready => {}
                VirtualMicrophone::NotInstalled => {
                    return Err(Error::Config(
                        "the virtual microphone is not installed".into(),
                    ));
                }
                VirtualMicrophone::Unsupported(why) => {
                    return Err(Error::Unsupported(format!("the virtual microphone: {why}")));
                }
            }
        }
        let mut st = self.lock();
        if !st.trust.contains(peer) {
            return Err(Error::UnknownDevice(peer.to_string()));
        }
        let same = |l: &AudioListen| (l.peer, l.source) == (peer, source);
        let stored = st.layout.listens().iter().copied().find(|l| same(l));
        let live = st
            .listens
            .values()
            .any(|l| same(&l.listen) && l.cancel.is_some());
        let listen = match stored {
            Some(old) if to.is_some_and(|to| to != old.to) => {
                let listen = AudioListen {
                    to: to.unwrap_or(old.to),
                    ..old
                };
                st.layout.set_listen(listen)?;
                st.end_listens("moved to another destination", same);
                self.release(old.to);
                listen
            }
            Some(_) if live => return Ok(()),
            Some(old) => old,
            None if st.layout.listens().len() >= MAX_LISTENS => {
                return Err(Error::Config("too many sounds of peers".into()));
            }
            None => st.layout.listen(peer, source, to.unwrap_or_default())?,
        };
        self.start_listen(&mut st, listen);
        Ok(())
    }

    /// See [`Node::unlisten`].
    pub(super) fn unlisten(self: &Arc<Self>, peer: DeviceId, source: AudioSource) -> Result<()> {
        let mut st = self.lock();
        let same = |l: &AudioListen| (l.peer, l.source) == (peer, source);
        let to = st.layout.listens().iter().find(|l| same(l)).map(|l| l.to);
        if !st.layout.unlisten(peer, source)? {
            return Err(Error::Config(format!("not playing that {source}")));
        }
        st.end_listens("stopped", same);
        if let Some(to) = to {
            self.release(to);
        }
        Ok(())
    }

    /// See [`Node::set_volume`].
    pub(super) fn set_volume(&self, peer: DeviceId, source: AudioSource, volume: u8) -> Result<()> {
        if volume > 100 {
            return Err(Error::Config("the volume goes from 0 to 100".into()));
        }
        self.change_listen(peer, source, |l| l.volume = volume)
    }

    /// See [`Node::set_muted`].
    pub(super) fn set_muted(&self, peer: DeviceId, source: AudioSource, muted: bool) -> Result<()> {
        self.change_listen(peer, source, |l| l.muted = muted)
    }

    /// Starts the supervisor of a listen. One for a device that is not paired
    /// any more stays unused.
    pub(super) fn start_listen(self: &Arc<Self>, st: &mut State, listen: AudioListen) {
        if st.closing || !self.audio.can_play || !st.trust.contains(listen.peer) {
            return;
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let wake = Arc::new(Notify::new());
        let (cancel, cancelled) = oneshot::channel();
        let incoming = Incoming {
            listen,
            wake: wake.clone(),
            cancel: Some(cancel),
            state: DisplayState::Opening,
            playing: None,
        };
        st.listens.insert(id, incoming);
        self.rt
            .spawn(supervise_listen(self.clone(), id, listen, wake, cancelled));
    }

    /// Changes the volume or mute of a listen: stored, and applied to a
    /// stream that plays.
    fn change_listen(
        &self,
        peer: DeviceId,
        source: AudioSource,
        change: impl FnOnce(&mut AudioListen),
    ) -> Result<()> {
        let mut st = self.lock();
        let same = |l: &&AudioListen| (l.peer, l.source) == (peer, source);
        let Some(mut listen) = st.layout.listens().iter().find(same).copied() else {
            return Err(Error::Config(format!("not playing that {source}")));
        };
        change(&mut listen);
        st.layout.set_listen(listen)?;
        let live = st.listens.iter_mut();
        let live = live.filter(|(_, l)| (l.listen.peer, l.listen.source) == (peer, source));
        for (_, incoming) in live {
            (incoming.listen.volume, incoming.listen.muted) = (listen.volume, listen.muted);
            if let Some((track, to, _)) = incoming.playing {
                let mixer = &self.audio.sink(to).mixer;
                lock(mixer).set_volume(track, listen.volume, listen.muted);
            }
        }
        Ok(())
    }

    fn update_listen(&self, id: u64, change: impl FnOnce(&mut Incoming)) {
        if let Some(incoming) = self.lock().listens.get_mut(&id) {
            change(incoming);
        }
    }

    /// Adds `track` of the listen `entry` to the mixer of its destination, at
    /// the volume and mute of the listen now, and opens the destination if it
    /// is closed. Returns the destination and how many of its failures there
    /// were when the device it plays on opened: one more means that device
    /// failed too, also before anyone listened for it. Blocks: call it from a
    /// blocking thread.
    fn play(&self, entry: u64, track: u64, config: &AudioConfig) -> Result<(Destination, u64)> {
        let _one = lock(&self.audio.opening);
        let to = {
            // Under the node's lock: a change of the volume either comes first
            // and is read here, or comes after and finds the track.
            let mut st = self.lock();
            let incoming = st.listens.get_mut(&entry);
            let incoming = incoming.ok_or_else(|| Error::Closed("stopped".into()))?;
            let listen = incoming.listen;
            let mixer = &self.audio.sink(listen.to).mixer;
            lock(mixer).add(track, config, listen.volume, listen.muted)?;
            incoming.playing = Some((track, listen.to, *config));
            listen.to
        };
        match self.open(self.audio.sink(to)) {
            Ok(failures) => Ok((to, failures)),
            Err(e) => {
                lock(&self.audio.sink(to).mixer).remove(track);
                self.update_listen(entry, |l| l.playing = None);
                Err(e)
            }
        }
    }

    /// Opens the device of `sink` and its playback thread, unless they are
    /// open and have not failed since. Returns the failures before the open
    /// device opened. Call it under `opening`.
    fn open(&self, sink: &Sink) -> Result<u64> {
        let failures = sink.failures.load(Ordering::SeqCst);
        let failed = lock(&sink.open).take_if(|open| open.failures != failures);
        drop(failed);
        if lock(&sink.open).is_some() {
            return Ok(failures);
        }
        let (what, failed, count) = (sink.what(), sink.failed.clone(), sink.failures.clone());
        let report = Arc::new(move |e: Error| {
            warn!("{what} failed: {e}");
            count.fetch_add(1, Ordering::SeqCst);
            failed.send_replace(e.to_string());
        });
        let failed = || -> FailedFn {
            let report = report.clone();
            Box::new(move |e| report(e))
        };
        let (playback, fill) = Playback::start(sink.mixer.clone(), self.audio.clock, failed())?;
        let host = self.audio.host()?;
        let device = match sink.to {
            Destination::Speakers => host.output(fill, failed())?,
            Destination::VirtualMicrophone => host.open_virtual_microphone(fill, failed())?,
        };
        *lock(&sink.open) = Some(Open {
            _device: device,
            playback,
            failures,
        });
        Ok(failures)
    }

    /// Removes `track` from the mixer of `to` and closes the destination if
    /// it is not needed any more: the speakers with their last track, the
    /// virtual microphone once no listen plays on it, so that apps that
    /// picked it keep it while the listen exists. Blocks: call it from a
    /// blocking thread.
    fn stop_playing(&self, to: Destination, track: Option<u64>) {
        let _one = lock(&self.audio.opening);
        let sink = self.audio.sink(to);
        let empty = {
            let mut mixer = lock(&sink.mixer);
            if let Some(track) = track {
                mixer.remove(track);
            }
            mixer.is_empty()
        };
        let kept = to == Destination::VirtualMicrophone
            && self.lock().layout.listens().iter().any(|l| l.to == to);
        if empty && !kept {
            // Not under the mixer's lock: the playback thread may wait for it.
            let open = lock(&sink.open).take();
            drop(open);
        }
    }

    /// Closes the virtual microphone, off the caller's thread, if a listen
    /// on it went and nothing plays on it any more.
    pub(super) fn release(self: &Arc<Self>, to: Destination) {
        if to == Destination::VirtualMicrophone {
            let inner = self.clone();
            self.rt.spawn_blocking(move || inner.stop_playing(to, None));
        }
    }

    /// Drops the destinations and the host at shutdown, once every stream is
    /// gone. Blocks.
    pub(super) fn close_audio(&self) {
        let open = self
            .audio
            .sinks
            .each_ref()
            .map(|sink| lock(&sink.open).take());
        let host = lock(&self.audio.host).take();
        drop((open, host));
    }
}

// The listener.

/// Removes the entry of a listen when its supervisor ends.
struct ListenEntry {
    inner: Arc<Inner>,
    id: u64,
}

impl Drop for ListenEntry {
    fn drop(&mut self) {
        self.inner.lock().listens.remove(&self.id);
        self.inner.display_ended.notify_waiters();
    }
}

/// Forgets that a stream waits for its media connection and takes its track
/// out of the mixer, also if the task is dropped.
struct ListenGuard {
    inner: Arc<Inner>,
    id: u64,
    key: (DeviceId, u32),
    track: u64,
    /// Set once the track is in the mixer of this destination.
    playing: Option<Destination>,
}

impl ListenGuard {
    fn release(&mut self) {
        self.inner.lock().pending_media.remove(&self.key);
        self.inner.update_listen(self.id, |l| {
            l.state = DisplayState::Ending;
            l.playing = None;
        });
        if let Some(to) = self.playing.take() {
            let (inner, track) = (self.inner.clone(), self.track);
            self.inner
                .rt
                .spawn_blocking(move || inner.stop_playing(to, Some(track)));
        }
    }
}

impl Drop for ListenGuard {
    fn drop(&mut self) {
        self.release();
    }
}

/// How one attempt to play a sound ended.
struct Attempt {
    stream: u32,
    /// How long it played; `None` if it never did.
    ran: Option<Duration>,
    reason: String,
    /// The listen itself is over.
    cancelled: bool,
}

/// Plays a listen while the peer is connected, and tries again after every
/// end.
async fn supervise_listen(
    inner: Arc<Inner>,
    id: u64,
    listen: AudioListen,
    wake: Arc<Notify>,
    mut cancelled: oneshot::Receiver<&'static str>,
) {
    let entry = ListenEntry {
        inner: inner.clone(),
        id,
    };
    let report = |stream: u32, reason: String| {
        info!(peer = %listen.peer.short(), stream, "audio ended (listener): {reason}");
        inner.emit(NodeEvent::AudioEnded {
            id: listen.peer,
            role: AudioRole::Listener,
            source: listen.source,
            stream,
            reason,
        });
    };
    // An older listen of the same sound ends first.
    let key = (listen.peer, listen.source);
    inner
        .once(|st| {
            let mut older = st.listens.range(..id);
            !older.any(|(_, l)| (l.listen.peer, l.listen.source) == key)
        })
        .await;
    let t = &inner.timeouts;
    let mut retry = t.display_retry;
    let mut reported = String::new();
    let last = loop {
        let ready = {
            let mut st = inner.lock();
            let ready = match st.sessions.get(&listen.peer) {
                None => Err(NOT_CONNECTED.to_string()),
                Some(s) if !audio_supported(s.hello.protocol_minor) => Err(OLD_PEER.into()),
                Some(s) => st.would_loop(&listen).map_or(Ok(s.conn.clone()), Err),
            };
            // Asking from here on, under the same lock as the check: the
            // source side of the echo guard reads this state.
            if let (Ok(_), Some(incoming)) = (&ready, st.listens.get_mut(&id)) {
                incoming.state = DisplayState::Opening;
            }
            ready
        };
        let session = match ready {
            Ok(session) => session,
            Err(why) => {
                // Said once: a peer too old to ask, or the echo guard.
                if why != NOT_CONNECTED && reported != why {
                    report(0, why.clone());
                    reported.clone_from(&why);
                }
                inner.update_listen(id, |l| l.state = DisplayState::Waiting(why));
                select! {
                    () = wake.notified() => continue,
                    _ = &mut cancelled => return,
                }
            }
        };
        let attempt = play_once(&inner, id, &listen, session, &mut cancelled).await;
        if attempt.cancelled {
            break attempt;
        }
        // A stream that played is reported each time, a failure to get one
        // only when it is not the same as before.
        if attempt.ran.is_some() {
            report(attempt.stream, attempt.reason.clone());
            reported.clear();
        } else if attempt.reason != reported {
            report(attempt.stream, attempt.reason.clone());
            reported.clone_from(&attempt.reason);
        }
        if attempt.ran >= Some(STEADY) {
            retry = t.display_retry;
        }
        inner.update_listen(id, |l| l.state = DisplayState::Waiting(attempt.reason));
        select! {
            () = sleep(retry) => {}
            () = wake.notified() => {}
            _ = &mut cancelled => return,
        }
        retry = (retry * 2).min(t.backoff_max);
    };
    drop(entry);
    if last.ran.is_some() {
        report(last.stream, last.reason);
    }
}

/// A stream number that no stream of this peer waits for, display or audio.
fn stream_number(st: &State, peer: DeviceId) -> u32 {
    loop {
        let stream = u32::from_ne_bytes(random());
        if !st.pending_media.contains_key(&(peer, stream)) {
            return stream;
        }
    }
}

/// Why a stream that played ended.
enum PlayEnd {
    Cancelled(&'static str),
    /// The source may say why on the request stream.
    MediaLost(Error),
    Other(String),
}

/// One attempt: asks for the sound and plays it until something ends it.
async fn play_once(
    inner: &Arc<Inner>,
    id: u64,
    listen: &AudioListen,
    session: quinn::Connection,
    cancelled: &mut oneshot::Receiver<&'static str>,
) -> Attempt {
    let t = &inner.timeouts;
    let peer = listen.peer;
    let (tx, media) = oneshot::channel();
    let stream = {
        let mut st = inner.lock();
        let stream = stream_number(&st, peer);
        st.pending_media.insert((peer, stream), tx);
        stream
    };
    let failed = |reason: String| Attempt {
        stream,
        ran: None,
        reason,
        cancelled: false,
    };
    let track = inner.next_id.fetch_add(1, Ordering::Relaxed);
    let mut guard = ListenGuard {
        inner: inner.clone(),
        id,
        key: (peer, stream),
        track,
        playing: None,
    };
    let request = request(inner, listen.source, stream, session, media);
    let granted = select! {
        granted = request => granted,
        _ = &mut *cancelled => {
            return Attempt {
                cancelled: true,
                ..failed(String::new())
            };
        }
    };
    let (mut request, mut replies, config, media) = match granted {
        Ok(granted) => granted,
        Err(reason) => return failed(reason),
    };

    // The output may take a moment to open.
    let adapter = inner.clone();
    let opened = inner
        .rt
        .spawn_blocking(move || adapter.play(id, track, &config));
    let (to, failures) = match opened.await {
        Ok(Ok(opened)) => opened,
        Ok(Err(e)) => return failed(format!("cannot play: {e}")),
        Err(e) => return failed(format!("cannot play: {e}")),
    };
    guard.playing = Some(to);
    let sink = inner.audio.sink(to);
    let mut output_failed = sink.failed.subscribe();
    // A failure before this subscription counts too.
    if sink.failures.load(Ordering::SeqCst) != failures {
        output_failed.mark_changed();
    }
    inner.update_listen(id, |l| l.state = DisplayState::Running);
    let start = std::time::Instant::now();
    info!(peer = %peer.short(), stream, ?config, "audio started (listener)");
    inner.emit(NodeEvent::AudioStarted {
        id: peer,
        role: AudioRole::Listener,
        source: listen.source,
        stream,
        config,
    });

    let mut feedback = tokio::time::interval(FEEDBACK_INTERVAL);
    feedback.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_heard = Instant::now();
    let mut limit = ArrivalLimit::default();
    let end = loop {
        select! {
            biased;
            why = &mut *cancelled => break PlayEnd::Cancelled(why.unwrap_or("stopped")),
            reply = replies.next() => match reply {
                Some(AudioReply::Ended { reason }) => {
                    break PlayEnd::Other(format!("ended by peer: {reason}"));
                }
                Some(reply) => break PlayEnd::Other(format!("unexpected reply {reply:?}")),
                None => break PlayEnd::Other(NO_REPLY.into()),
            },
            _ = output_failed.changed() => {
                let why = output_failed.borrow().clone();
                break PlayEnd::Other(format!("{} failed: {why}", sink.what()));
            }
            datagram = media.read_datagram() => match datagram {
                Ok(datagram) => {
                    last_heard = Instant::now();
                    match AudioDatagram::parse(&datagram) {
                        Ok(AudioDatagram::Frames { seq, current, previous }) => {
                            let now = inner.audio.now();
                            if limit.allow(now) {
                                let mut mixer = lock(&sink.mixer);
                                mixer.arrive(track, now, seq, current, previous);
                            }
                        }
                        Ok(other) => debug!(peer = %peer.short(), "dropping {other:?}"),
                        Err(e) => debug!(peer = %peer.short(), "dropping audio datagram: {e}"),
                    }
                }
                Err(e) => break PlayEnd::MediaLost(e.into()),
            },
            _ = feedback.tick() => {
                let report = lock(&sink.mixer).feedback(track);
                if let Some(report) = report {
                    let datagram = AudioDatagram::Feedback(report).encode();
                    let _ = media.send_datagram(datagram.into());
                }
            }
            () = tokio::time::sleep_until(last_heard + t.display_silence) => {
                break PlayEnd::Other("no more data from the peer".into());
            }
        }
    };
    let ran = start.elapsed();

    guard.release();
    let _ = request.finish();
    media.close(close::DONE, b"");
    let (reason, cancelled) = match end {
        PlayEnd::Cancelled(why) => (why.into(), true),
        PlayEnd::Other(reason) => (reason, false),
        PlayEnd::MediaLost(e) => {
            let last_word = timeout(t.display_silence, async {
                while let Some(reply) = replies.next().await {
                    if let AudioReply::Ended { reason } = reply {
                        return Some(reason);
                    }
                }
                None
            });
            match last_word.await.ok().flatten() {
                // `Stopped` answers the end of this side.
                None | Some(AudioEnd::Stopped) => (format!("media connection: {e}"), false),
                Some(reason) => (format!("ended by peer: {reason}"), false),
            }
        }
    };
    Attempt {
        stream,
        ran: Some(ran),
        reason,
        cancelled,
    }
}

type Granted = (
    quinn::SendStream,
    Replies<AudioReply>,
    AudioConfig,
    quinn::Connection,
);

/// Asks the source for a sound and waits for its media connection.
async fn request(
    inner: &Arc<Inner>,
    source: AudioSource,
    stream: u32,
    session: quinn::Connection,
    mut media: oneshot::Receiver<quinn::Connection>,
) -> Result<Granted, String> {
    let open = StreamOpen::Audio(AudioRequest { stream, source });
    let answer = timeout(inner.timeouts.display_open, async {
        let (mut send, recv) = session.open_bi().await?;
        write_frame(&mut send, &open).await?;
        let mut replies = Replies::new(recv);
        let reply = replies.next().await;
        Ok::<_, Error>((send, replies, reply))
    });
    let answer = answer.await.map_err(Error::from).and_then(|r| r);
    let (request, mut replies, reply) = answer.map_err(|e| e.to_string())?;
    let config = match reply {
        Some(AudioReply::Accepted { config }) if config.is_valid() => config,
        Some(AudioReply::Accepted { config }) => {
            return Err(format!("unusable reply: {config:?}"));
        }
        Some(AudioReply::Rejected { reason }) => return Err(format!("refused: {reason}")),
        Some(AudioReply::Ended { reason }) => return Err(format!("ended by peer: {reason}")),
        None => return Err(NO_REPLY.into()),
    };
    let late = sleep(inner.timeouts.handshake);
    tokio::pin!(late);
    let media = loop {
        select! {
            media = &mut media => break media.map_err(|_| "no media connection arrived")?,
            () = &mut late => return Err("no media connection arrived".into()),
            reply = replies.next() => match reply {
                Some(AudioReply::Ended { reason }) => {
                    return Err(format!("ended by peer: {reason}"));
                }
                Some(_) => {}
                None => return Err(NO_REPLY.into()),
            },
        }
    };
    Ok((request, replies, config, media))
}

// The source.

/// A running capture, shared by the capture thread and the node.
struct Speaking {
    config: AudioConfig,
    start: std::time::Instant,
    /// Set once dialed; until then frames are counted but not sent.
    media: OnceLock<quinn::Connection>,
    sender: Mutex<AudioSender>,
}

impl Speaking {
    /// The capture's callback, on the adapter's thread.
    fn capture(&self, format: crate::audio::AudioFormat, samples: &[f32]) {
        let now = self.start.elapsed();
        let media = self.media.get();
        let max = media.and_then(|m| m.max_datagram_size()).unwrap_or(0);
        let max = max.min(MAX_DATAGRAM);
        let datagrams = lock(&self.sender).push(now, format, samples, max);
        if let Some(media) = media {
            for datagram in datagrams {
                let _ = media.send_datagram(datagram.into());
            }
        }
    }
}

/// Removes the entry of an outgoing stream, also if the task is dropped.
struct OutgoingEntry {
    inner: Arc<Inner>,
    id: u64,
}

impl OutgoingEntry {
    fn update(&self, change: impl FnOnce(&mut Outgoing)) {
        if let Some(outgoing) = self.inner.lock().speaking.get_mut(&self.id) {
            change(outgoing);
        }
    }
}

impl Drop for OutgoingEntry {
    fn drop(&mut self) {
        let mut st = self.inner.lock();
        // A listen that the echo guard held back may ask now.
        if let Some(outgoing) = st.speaking.remove(&self.id) {
            st.wake_listens(outgoing.peer);
        }
        drop(st);
        self.inner.display_ended.notify_waiters();
    }
}

impl Inner {
    /// Checks a request and registers its stream, so that it counts and can
    /// be ended from here on.
    async fn admit_audio(
        &self,
        peer: DeviceId,
        source: AudioSource,
        cancel: oneshot::Sender<AudioEnd>,
    ) -> Result<u64, AudioReject> {
        // The listener asks again after an end that this side may not know of.
        let same = |o: &Outgoing| o.peer == peer && o.source == source;
        let deadline = Instant::now() + self.timeouts.display_open;
        let mut st = loop {
            let replaced = self.once(|st| {
                st.end_outgoing(AudioEnd::Stopped, same);
                !st.speaking.values().any(same)
            });
            let replaced = tokio::time::timeout_at(deadline, replaced).await;
            replaced.map_err(|_| AudioReject::Failed)?;
            // Another request of the same may have come in between.
            let st = self.lock();
            if !st.speaking.values().any(same) {
                break st;
            }
        };
        if !self.audio.sources.contains(&source) || st.closing {
            return Err(AudioReject::Unsupported);
        }
        if !st.trust.get(peer).is_some_and(|p| p.allows(needed(source))) {
            return Err(AudioReject::NotAllowed);
        }
        // Source side of the echo guard: this device plays, or asks for, a
        // sound of the peer that would close a loop with this one.
        let heard = st.listens.values().filter(|l| l.listen.peer == peer);
        let heard = heard.filter(|l| loops(l.listen.source, source));
        let heard = heard.map(|l| match (&l.cancel, &l.state) {
            (Some(_), DisplayState::Running) => Listening::Playing,
            (Some(_), DisplayState::Opening) => Listening::Asking,
            _ => Listening::Waiting,
        });
        if refuses_loop(heard.max(), self.identity.id(), peer) {
            return Err(AudioReject::Loop);
        }
        if st.speaking.len() >= MAX_OUTGOING {
            return Err(AudioReject::TooMany);
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let outgoing = Outgoing {
            peer,
            source,
            cancel: Some(cancel),
            speaking: None,
        };
        st.speaking.insert(id, outgoing);
        Ok(id)
    }

    /// Opens the capture, which may wait for the user.
    fn open_capture(
        self: &Arc<Self>,
        source: AudioSource,
        speaking: Arc<Speaking>,
        failed: mpsc::UnboundedSender<Error>,
    ) -> JoinHandle<Result<AudioStream>> {
        let inner = self.clone();
        self.rt.spawn_blocking(move || {
            let chunk = Box::new(move |format, samples: &[f32]| speaking.capture(format, samples));
            let failed: FailedFn = Box::new(move |e| {
                let _ = failed.send(e);
            });
            inner.audio.host()?.capture(source, chunk, failed)
        })
    }
}

/// Source side of one audio request.
pub(super) async fn serve(
    inner: Arc<Inner>,
    peer: DeviceId,
    request: AudioRequest,
    session: quinn::Connection,
    (mut send, mut recv): (quinn::SendStream, quinn::RecvStream),
) {
    let t = &inner.timeouts;
    let source = request.source;
    let (cancel, cancelled) = oneshot::channel();
    let entry = match inner.admit_audio(peer, source, cancel).await {
        Ok(id) => OutgoingEntry {
            inner: inner.clone(),
            id,
        },
        Err(reason) => {
            info!(peer = %peer.short(), "audio request rejected: {reason}");
            return last_reply(&mut send, AudioReply::Rejected { reason }, t.handshake).await;
        }
    };
    // Whatever ends the stream from outside: this node, the listener or the
    // loss of the session.
    let hang_up = async move {
        select! {
            reason = cancelled => Ok(reason.unwrap_or(AudioEnd::Shutdown)),
            read = recv.read_chunk(1, true) => match read {
                Ok(None) | Err(quinn::ReadError::Reset(_)) => Ok(AudioEnd::Stopped),
                Ok(Some(_)) => Err(Error::Protocol("data after the audio request".into())),
                Err(e) => Err(e.into()),
            },
        }
    };
    tokio::pin!(hang_up);

    let config = AudioConfig::for_source(source);
    let sender = match AudioSender::new(&config, Duration::ZERO) {
        Ok(sender) => sender,
        Err(e) => {
            warn!(peer = %peer.short(), "cannot encode audio: {e}");
            let reason = AudioReject::Failed;
            return last_reply(&mut send, AudioReply::Rejected { reason }, t.handshake).await;
        }
    };
    let speaking = Arc::new(Speaking {
        config,
        start: std::time::Instant::now(),
        media: OnceLock::new(),
        sender: Mutex::new(sender),
    });
    let (failed_tx, mut capture_failed) = mpsc::unbounded_channel();
    let mut opening = inner.open_capture(source, speaking.clone(), failed_tx);
    let opened = select! {
        opened = &mut opening => opened,
        end = &mut hang_up => {
            entry.update(|o| o.cancel = None);
            let reason = end.unwrap_or(AudioEnd::Failed);
            last_reply(&mut send, AudioReply::Ended { reason }, t.handshake).await;
            // Opening cannot be interrupted. What it opens goes right away.
            return discard(opening.await).await;
        }
    };
    let capture = match opened
        .map_err(|e| Error::Audio(e.to_string()))
        .and_then(|r| r)
    {
        Ok(capture) => capture,
        Err(e) => {
            warn!(peer = %peer.short(), "cannot capture the {source}: {e}");
            let reason = AudioReject::Failed;
            return last_reply(&mut send, AudioReply::Rejected { reason }, t.handshake).await;
        }
    };

    entry.update(|o| o.speaking = Some(speaking.clone()));
    info!(peer = %peer.short(), stream = request.stream, %source, "audio started (source)");
    inner.emit(NodeEvent::AudioStarted {
        id: peer,
        role: AudioRole::Source,
        source,
        stream: request.stream,
        config,
    });
    let mut media = None;
    let end: Result<AudioEnd> = async {
        send_frame(&mut send, &AudioReply::Accepted { config }, t.handshake).await?;
        let dialed = select! {
            dialed = dial_media(&inner, peer, session.remote_address(), request.stream) => dialed?,
            end = &mut hang_up => return end,
        };
        let media = media.insert(dialed);
        let mut reports = ArrivalLimit::feedback();
        let _ = speaking.media.set(media.clone());
        loop {
            select! {
                end = &mut hang_up => return end,
                Some(e) = capture_failed.recv() => return Err(e),
                datagram = media.read_datagram() => {
                    match AudioDatagram::parse(&datagram?) {
                        Ok(AudioDatagram::Feedback(report)) => {
                            // Before the encoder's lock: a peer that floods
                            // reports must not hold up the capture.
                            let now = speaking.start.elapsed();
                            if reports.allow(now) {
                                lock(&speaking.sender).feedback(now, report);
                            }
                        }
                        Ok(other) => debug!(peer = %peer.short(), "dropping {other:?}"),
                        Err(e) => debug!(peer = %peer.short(), "dropping audio feedback: {e}"),
                    }
                }
            }
        }
    }
    .await;
    // The listener ends a stream on both connections. The media connection
    // may be the first to say so.
    let end = match media
        .as_ref()
        .and_then(|m: &quinn::Connection| m.close_reason())
    {
        Some(quinn::ConnectionError::ApplicationClosed(c))
            if end.is_err() && c.error_code == close::DONE =>
        {
            Ok(AudioEnd::Stopped)
        }
        _ => end,
    };

    // First nothing more is captured, then the listener hears why.
    entry.update(|o| o.cancel = None);
    discard(capture).await;
    let reason = *end.as_ref().unwrap_or(&AudioEnd::Failed);
    last_reply(&mut send, AudioReply::Ended { reason }, t.handshake).await;
    if let Some(media) = media {
        media.close(close::DONE, b"");
    }
    drop(entry);
    let reason = match end {
        Ok(reason) => reason.to_string(),
        Err(e) => e.to_string(),
    };
    info!(peer = %peer.short(), stream = request.stream, "audio ended (source): {reason}");
    inner.emit(NodeEvent::AudioEnded {
        id: peer,
        role: AudioRole::Source,
        source,
        stream: request.stream,
        reason,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The source side of the echo guard (D53, as changed after the review):
    /// a listen that plays wins, of two that ask the lower ID's, and one that
    /// waits gives way.
    #[test]
    fn the_source_side_of_the_guard_follows_its_table() {
        use Listening::{Asking, Playing, Waiting};
        let (low, high) = (DeviceId([1; 32]), DeviceId([2; 32]));
        let table = [
            (None, low, high, false),
            (Some(Waiting), low, high, false),
            (Some(Waiting), high, low, false),
            (Some(Asking), low, high, true),
            (Some(Asking), high, low, false),
            (Some(Playing), low, high, true),
            (Some(Playing), high, low, true),
        ];
        for (listening, me, peer, refused) in table {
            let case = format!("{listening:?}, me lower {}", me < peer);
            assert_eq!(refuses_loop(listening, me, peer), refused, "{case}");
        }
        assert_eq!([Waiting, Playing, Asking].into_iter().max(), Some(Playing));
    }
}
