//! Audio streams: listens, the request stream, the media connection, the
//! mixer and its output, captures. See PROTOCOL.md, "Audio streams".
//!
//! Safety rules: whatever ends a stream, its capture ends with it, off the
//! async threads. Received audio is only played, never sent on. A peer is
//! sent `StreamOpen::Audio` only when its `Hello` says it understands it.

use std::sync::OnceLock;

use tokio::select;
use tokio::sync::{mpsc, watch};

use super::display::{NO_REPLY, Replies, STEADY, dial_media, discard, last_reply, tell};
use super::input::send_frame;
use super::*;
use crate::audio::{
    ArrivalLimit, AudioConfig, AudioDatagram, AudioHost, AudioSender, AudioSource, AudioStream,
    FEEDBACK_INTERVAL, FailedFn, MAX_DATAGRAM, Mixer, OutputFn, SenderStats, TrackStats,
};
use crate::kvm::{AudioListen, MAX_LISTENS};
use crate::protocol::{AudioEnd, AudioReject, AudioReply, AudioRequest, audio_supported};

/// Streams this device sends, in total. One per peer and source.
const MAX_OUTGOING: usize = 8;
/// Why a peer on 0.1.1 or older is not asked.
pub(super) const OLD_PEER: &str = "the peer's version cannot stream audio";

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

/// A listen and what its supervisor makes of it.
pub(super) struct Incoming {
    listen: AudioListen,
    wake: Arc<Notify>,
    /// Ends it for good; taken once it was told to.
    cancel: Option<oneshot::Sender<&'static str>>,
    state: DisplayState,
    /// While a stream plays: its track in the mixer, new for every stream,
    /// and its config.
    playing: Option<(u64, AudioConfig)>,
}

/// A sound of this device that a peer hears or asked for.
pub(super) struct Outgoing {
    peer: DeviceId,
    source: AudioSource,
    cancel: Option<oneshot::Sender<AudioEnd>>,
    /// Set once the capture is open.
    speaking: Option<Arc<Speaking>>,
}

/// What a peer needs to hear a source.
fn needed(source: AudioSource) -> Capability {
    match source {
        AudioSource::System => Capability::Audio,
        AudioSource::Microphone => Capability::Microphone,
    }
}

/// The audio parts of the node.
pub(super) struct Audio {
    /// Dropped at shutdown, on a blocking thread.
    host: Mutex<Option<Arc<dyn AudioHost>>>,
    /// What the host captures.
    pub(super) sources: Vec<AudioSource>,
    pub(super) can_play: bool,
    mixer: Arc<Mutex<Mixer>>,
    /// Open while the mixer has a track, with the number of failures before
    /// it opened.
    output: Mutex<Option<(AudioStream, u64)>>,
    /// Outputs open and close one at a time.
    opening: Mutex<()>,
    /// The clock of the mixer and of arrivals.
    clock: std::time::Instant,
    /// The reason of the output's latest failure, and how many there were.
    failed: watch::Sender<String>,
    failures: Arc<AtomicU64>,
}

impl Audio {
    pub(super) fn new(host: Option<Box<dyn AudioHost>>) -> Audio {
        let host: Option<Arc<dyn AudioHost>> = host.map(Arc::from);
        Audio {
            sources: host.as_ref().map(|h| h.sources()).unwrap_or_default(),
            can_play: host.is_some(),
            host: Mutex::new(host),
            mixer: Arc::default(),
            output: Mutex::new(None),
            opening: Mutex::new(()),
            clock: std::time::Instant::now(),
            failed: watch::channel(String::new()).0,
            failures: Arc::default(),
        }
    }

    fn host(&self) -> Result<Arc<dyn AudioHost>> {
        lock(&self.host)
            .clone()
            .ok_or_else(|| Error::Closed("node stopped".into()))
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

    /// Plays `source` of `peer` here whenever the peer is connected. Stored
    /// in `layout.json`.
    pub fn listen(&self, peer: DeviceId, source: AudioSource) -> Result<()> {
        if !self.inner.audio.can_play {
            return Err(Error::Unsupported("playing audio of peers".into()));
        }
        let mut st = self.inner.lock();
        if !st.trust.contains(peer) {
            return Err(Error::UnknownDevice(peer.to_string()));
        }
        let same = |l: &AudioListen| (l.peer, l.source) == (peer, source);
        if st
            .listens
            .values()
            .any(|l| same(&l.listen) && l.cancel.is_some())
        {
            return Ok(());
        }
        if st.layout.listens().len() >= MAX_LISTENS {
            return Err(Error::Config("too many sounds of peers".into()));
        }
        let listen = st.layout.listen(peer, source)?;
        self.inner.start_listen(&mut st, listen);
        Ok(())
    }

    /// Stops playing `source` of `peer`.
    pub fn unlisten(&self, peer: DeviceId, source: AudioSource) -> Result<()> {
        let mut st = self.inner.lock();
        if !st.layout.unlisten(peer, source)? {
            return Err(Error::Config(format!("not playing that {source}")));
        }
        st.end_listens("stopped", |l| (l.peer, l.source) == (peer, source));
        Ok(())
    }

    /// Sets the volume (0 to 100) of `source` of `peer`, stored with the
    /// listen.
    pub fn set_volume(&self, peer: DeviceId, source: AudioSource, volume: u8) -> Result<()> {
        if volume > 100 {
            return Err(Error::Config("the volume goes from 0 to 100".into()));
        }
        self.inner
            .change_listen(peer, source, |l| l.volume = volume)
    }

    /// Mutes or unmutes `source` of `peer`, stored with the listen.
    pub fn set_muted(&self, peer: DeviceId, source: AudioSource, muted: bool) -> Result<()> {
        self.inner.change_listen(peer, source, |l| l.muted = muted)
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
                config: l.playing.map(|p| p.1),
                volume: l.listen.volume,
                muted: l.listen.muted,
                stats: None,
            });
            tracks.push(l.playing.map(|p| p.0));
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
                stats: None,
            });
            tracks.push(None);
            senders.push(o.speaking.clone());
        }
        drop(st);
        // Audio threads take the mixer's and the senders' locks, so not under
        // the node's.
        let mixer = lock(&self.inner.audio.mixer);
        for (status, track) in list.iter_mut().zip(&tracks) {
            let stats = track.and_then(|id| mixer.stats(id));
            status.stats = stats.map(AudioStats::Listener);
        }
        drop(mixer);
        for (status, speaking) in list.iter_mut().zip(senders) {
            if let Some(s) = speaking {
                status.stats = Some(AudioStats::Source(lock(&s.sender).stats()));
            }
        }
        list
    }
}

impl Inner {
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
            incoming.listen = listen;
            if let Some((track, _)) = incoming.playing {
                lock(&self.audio.mixer).set_volume(track, listen.volume, listen.muted);
            }
        }
        Ok(())
    }

    fn update_listen(&self, id: u64, change: impl FnOnce(&mut Incoming)) {
        if let Some(incoming) = self.lock().listens.get_mut(&id) {
            change(incoming);
        }
    }

    /// Adds `track` of the listen `entry` to the mixer, at the volume and mute
    /// of the listen now, and opens the output for the first track. Returns
    /// how many outputs had failed when the one it plays on opened: one more
    /// means that output failed too, also before anyone listened for it.
    /// Blocks: call it from a blocking thread.
    fn play(&self, entry: u64, track: u64, config: &AudioConfig) -> Result<u64> {
        let _one = lock(&self.audio.opening);
        {
            // Under the node's lock: a change of the volume either comes first
            // and is read here, or comes after and finds the track.
            let mut st = self.lock();
            let incoming = st.listens.get_mut(&entry);
            let incoming = incoming.ok_or_else(|| Error::Closed("stopped".into()))?;
            let listen = incoming.listen;
            lock(&self.audio.mixer).add(track, config, listen.volume, listen.muted)?;
            incoming.playing = Some((track, *config));
        }
        // An output that failed since it opened is replaced.
        let failures = self.audio.failures.load(Ordering::SeqCst);
        let current = lock(&self.audio.output).take_if(|(_, seen)| *seen != failures);
        drop(current);
        if lock(&self.audio.output).is_some() {
            return Ok(failures);
        }
        let mixer = self.audio.mixer.clone();
        let clock = self.audio.clock;
        let fill: OutputFn = Box::new(move |format, out| {
            Mixer::prepare(format);
            lock(&mixer).fill(clock.elapsed(), format, out);
        });
        let (failed, count) = (self.audio.failed.clone(), self.audio.failures.clone());
        let failed: FailedFn = Box::new(move |e| {
            warn!("the audio output failed: {e}");
            count.fetch_add(1, Ordering::SeqCst);
            failed.send_replace(e.to_string());
        });
        match self.audio.host().and_then(|host| host.output(fill, failed)) {
            Ok(output) => {
                *lock(&self.audio.output) = Some((output, failures));
                Ok(failures)
            }
            Err(e) => {
                lock(&self.audio.mixer).remove(track);
                self.update_listen(entry, |l| l.playing = None);
                Err(e)
            }
        }
    }

    /// Removes a track from the mixer and closes the output with the last
    /// one. Blocks: call it from a blocking thread.
    fn stop_playing(&self, track: u64) {
        let _one = lock(&self.audio.opening);
        let last = {
            let mut mixer = lock(&self.audio.mixer);
            mixer.remove(track);
            mixer.is_empty()
        };
        if last {
            // Not under the mixer's lock: the output's thread may wait for it.
            let output = lock(&self.audio.output).take();
            drop(output);
        }
    }

    /// Drops the output and the host at shutdown, once every stream is gone.
    /// Blocks.
    pub(super) fn close_audio(&self) {
        let output = lock(&self.audio.output).take();
        let host = lock(&self.audio.host).take();
        drop((output, host));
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
    playing: bool,
}

impl ListenGuard {
    fn release(&mut self) {
        self.inner.lock().pending_media.remove(&self.key);
        self.inner.update_listen(self.id, |l| {
            l.state = DisplayState::Ending;
            l.playing = None;
        });
        if std::mem::take(&mut self.playing) {
            let (inner, track) = (self.inner.clone(), self.track);
            self.inner
                .rt
                .spawn_blocking(move || inner.stop_playing(track));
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
            let st = inner.lock();
            match st.sessions.get(&listen.peer) {
                None => Err("not connected"),
                Some(s) if !audio_supported(s.hello.protocol_minor) => Err(OLD_PEER),
                Some(s) => Ok(s.conn.clone()),
            }
        };
        let session = match ready {
            Ok(session) => session,
            Err(why) => {
                if why == OLD_PEER && reported != why {
                    report(0, why.into());
                    reported = why.into();
                }
                inner.update_listen(id, |l| l.state = DisplayState::Waiting(why.into()));
                select! {
                    () = wake.notified() => continue,
                    _ = &mut cancelled => return,
                }
            }
        };
        inner.update_listen(id, |l| l.state = DisplayState::Opening);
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
        playing: false,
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
    let failures = match opened.await {
        Ok(Ok(failures)) => failures,
        Ok(Err(e)) => return failed(format!("cannot play: {e}")),
        Err(e) => return failed(format!("cannot play: {e}")),
    };
    guard.playing = true;
    let mut output_failed = inner.audio.failed.subscribe();
    // A failure before this subscription counts too.
    if inner.audio.failures.load(Ordering::SeqCst) != failures {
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
                break PlayEnd::Other(format!("the audio output failed: {why}"));
            }
            datagram = media.read_datagram() => match datagram {
                Ok(datagram) => {
                    last_heard = Instant::now();
                    match AudioDatagram::parse(&datagram) {
                        Ok(AudioDatagram::Frames { seq, current, previous }) => {
                            let now = inner.audio.now();
                            if limit.allow(now) {
                                let mut mixer = lock(&inner.audio.mixer);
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
                let report = lock(&inner.audio.mixer).feedback(track);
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
        self.inner.lock().speaking.remove(&self.id);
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
        let _ = speaking.media.set(media.clone());
        loop {
            select! {
                end = &mut hang_up => return end,
                Some(e) = capture_failed.recv() => return Err(e),
                datagram = media.read_datagram() => {
                    match AudioDatagram::parse(&datagram?) {
                        Ok(AudioDatagram::Feedback(report)) => {
                            let now = speaking.start.elapsed();
                            lock(&speaking.sender).feedback(now, report);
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
