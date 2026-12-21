//! Loopback integration tests for audio streams: permissions, every way a
//! stream can end, mute, a stored listen, old peers and what a source refuses.
//! The synthetic host makes tones and counts what it plays; nothing opens an
//! audio device, and everything binds 127.0.0.1.

mod support;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use support::*;
use tokio::sync::broadcast;
use tokio::time::timeout;
use wsf_core::audio::{
    AudioConfig, AudioCounters, AudioHost, AudioSource, AudioStream, CaptureFn, Destination,
    FailedFn, OutputFn, SyntheticAudioHost,
};
use wsf_core::protocol::{
    AudioEnd, AudioReject, AudioReply, AudioRequest, StreamOpen, read_frame, write_frame,
};
use wsf_core::{
    AudioRole, AudioStats, Capability, DeviceId, DisplayState, Identity, Node, NodeEvent,
};

const SYSTEM: AudioSource = AudioSource::System;
const MICROPHONE: AudioSource = AudioSource::Microphone;
/// 100 ms at the synthetic output's 44.1 kHz.
const TENTH: u64 = 4410;

async fn start_node(
    home: PathBuf,
    name: &str,
    trusted: &[DeviceId],
    dial: &[SocketAddr],
) -> (Node, Arc<AudioCounters>) {
    let host = SyntheticAudioHost::default();
    let counters = host.counters.clone();
    let node = start_with(home, name, trusted, dial, Box::new(host)).await;
    (node, counters)
}

async fn start_with(
    home: PathBuf,
    name: &str,
    trusted: &[DeviceId],
    dial: &[SocketAddr],
    host: Box<dyn AudioHost>,
) -> Node {
    trusted.iter().for_each(|id| trust(&home, *id));
    let mut cfg = config(home, localhost(), name);
    cfg.manual_addrs = dial.to_vec();
    cfg.audio_host = Some(host);
    Node::start(cfg).await.unwrap()
}

/// The synthetic host, but its outputs can be unplugged: they go silent and
/// report a failure, as a headset that is pulled out. With `fail_at_open`
/// the next output does that before it is even returned.
#[derive(Clone, Default)]
struct Unpluggable {
    counters: Arc<AudioCounters>,
    outputs: Arc<Mutex<Vec<Output>>>,
    fail_at_open: Arc<AtomicBool>,
}

/// Whether an output is unplugged, and how it reports that.
type Output = (Arc<AtomicBool>, Option<FailedFn>);

impl Unpluggable {
    fn unplug(&self) {
        for (gone, failed) in self.outputs.lock().unwrap().iter_mut() {
            gone.store(true, Ordering::SeqCst);
            if let Some(failed) = failed.take() {
                failed(wsf_core::Error::Audio("unplugged".into()));
            }
        }
    }

    fn host(&self) -> SyntheticAudioHost {
        SyntheticAudioHost {
            counters: self.counters.clone(),
            ..SyntheticAudioHost::default()
        }
    }
}

impl AudioHost for Unpluggable {
    fn sources(&self) -> Vec<AudioSource> {
        self.host().sources()
    }

    fn capture(
        &self,
        source: AudioSource,
        chunk: CaptureFn,
        failed: FailedFn,
    ) -> wsf_core::Result<AudioStream> {
        self.host().capture(source, chunk, failed)
    }

    fn output(&self, mut fill: OutputFn, failed: FailedFn) -> wsf_core::Result<AudioStream> {
        let gone = Arc::new(AtomicBool::new(false));
        let mut failed = Some(failed);
        if self.fail_at_open.swap(false, Ordering::SeqCst) {
            gone.store(true, Ordering::SeqCst);
            if let Some(failed) = failed.take() {
                failed(wsf_core::Error::Audio("gone while it opened".into()));
            }
        }
        self.outputs.lock().unwrap().push((gone.clone(), failed));
        let fill: OutputFn = Box::new(move |format, out| match gone.load(Ordering::SeqCst) {
            true => out.fill(0.0),
            false => fill(format, out),
        });
        self.host().output(fill, Box::new(drop))
    }
}

/// The synthetic host, but its captures wait in `capture` until the gate
/// opens, and count how many wait. Their requests stay counted meanwhile.
#[derive(Clone, Default)]
struct Gated {
    counters: Arc<AudioCounters>,
    /// Open, and captures waiting.
    gate: Arc<(Mutex<(bool, usize)>, Condvar)>,
}

impl Gated {
    fn waiting(&self) -> usize {
        self.gate.0.lock().unwrap().1
    }

    fn open(&self) {
        self.gate.0.lock().unwrap().0 = true;
        self.gate.1.notify_all();
    }

    fn host(&self) -> SyntheticAudioHost {
        SyntheticAudioHost {
            counters: self.counters.clone(),
            ..SyntheticAudioHost::default()
        }
    }
}

/// Opens the gate when dropped, also when a check fails: the runtime waits
/// for the captures before a failed test ends.
struct OpenOnDrop(Gated);

impl Drop for OpenOnDrop {
    fn drop(&mut self) {
        self.0.open();
    }
}

impl AudioHost for Gated {
    fn sources(&self) -> Vec<AudioSource> {
        self.host().sources()
    }

    fn capture(
        &self,
        source: AudioSource,
        chunk: CaptureFn,
        failed: FailedFn,
    ) -> wsf_core::Result<AudioStream> {
        let (state, opened) = &*self.gate;
        let mut state = state.lock().unwrap();
        state.1 += 1;
        self.counters.changed.notify_waiters();
        while !state.0 {
            state = opened.wait(state).unwrap();
        }
        drop(state);
        self.host().capture(source, chunk, failed)
    }

    fn output(&self, fill: OutputFn, failed: FailedFn) -> wsf_core::Result<AudioStream> {
        self.host().output(fill, failed)
    }
}

/// Waits until `done` holds, which is checked whenever the host's counters
/// change, and regularly for the state of a node, which has no event.
async fn until(counters: &AudioCounters, what: &str, done: impl Fn() -> bool) {
    let waited = timeout(WAIT, async {
        while !done() {
            let pause = Duration::from_millis(20);
            let _ = timeout(pause, counters.changed.notified()).await;
        }
    });
    if waited.await.is_err() {
        panic!("timed out waiting for {what}: {counters:?}");
    }
}

/// Waits for `more` audible samples per channel.
async fn heard(counters: &AudioCounters, more: u64) {
    let goal = counters.audible() + more;
    until(counters, "audible samples", || counters.audible() >= goal).await;
}

/// Waits until `samples` more were played, then for as many again, and
/// returns how many of the second lot were audible.
async fn audible_after(counters: &AudioCounters, samples: u64) -> u64 {
    // Buffers rendered before are played after: the playback thread's ring
    // holds three (D52), and one may be counted after it was filled.
    let goal = counters.samples() + 4 * 441;
    until(counters, "played samples", || counters.samples() >= goal).await;
    let (before, goal) = (counters.audible(), counters.samples() + samples);
    until(counters, "played samples", || counters.samples() >= goal).await;
    counters.audible() - before
}

/// A listener that dials a source, connected.
struct Pair {
    listener: Node,
    listener_home: PathBuf,
    source: Node,
    /// What the listener played on its speakers and its virtual microphone,
    /// and what the source captured. The source plays on its `captured` too.
    played: Arc<AudioCounters>,
    virtual_mic: Arc<AudioCounters>,
    captured: Arc<AudioCounters>,
}

impl Pair {
    /// `allow`: what the source lets the listener hear.
    async fn new(allow: &[Capability]) -> Pair {
        let (listener_home, listener_id) = new_home("listener");
        let (source_home, source_id) = new_home("source");
        let (source, captured) = start_node(source_home, "source", &[listener_id], &[]).await;
        let dial = [source.local_addr()];
        let host = SyntheticAudioHost::default();
        let (played, virtual_mic) = (host.counters.clone(), host.virtual_microphone.clone());
        let home = listener_home.clone();
        let listener = start_with(home, "listener", &[source_id], &dial, Box::new(host)).await;
        ready(&listener, source_id).await;
        for what in allow {
            source.set_allow(listener_id, *what, true).unwrap();
        }
        Pair {
            listener,
            listener_home,
            source,
            played,
            virtual_mic,
            captured,
        }
    }

    fn listen(&self, source: AudioSource) {
        self.listener.listen(self.source.id(), source).unwrap();
    }

    async fn stop(self) {
        self.listener.shutdown().await;
        self.source.shutdown().await;
    }
}

/// Waits for the next audio stream of `node` to start and returns its role
/// and source.
async fn started(events: &mut broadcast::Receiver<NodeEvent>) -> (AudioRole, AudioSource) {
    let event = wait_for(events, "start of a sound", |e| {
        matches!(e, NodeEvent::AudioStarted { .. })
    });
    match event.await {
        NodeEvent::AudioStarted { role, source, .. } => (role, source),
        other => panic!("{other:?}"),
    }
}

/// Waits for the next audio stream of `node` to end and returns the reason.
async fn ended(events: &mut broadcast::Receiver<NodeEvent>) -> String {
    let event = wait_for(events, "end of a sound", |e| {
        matches!(e, NodeEvent::AudioEnded { .. })
    });
    match event.await {
        NodeEvent::AudioEnded { reason, .. } => reason,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_sound_plays_until_it_is_stopped() {
    let pair = Pair::new(&[Capability::Audio]).await;
    let (mut el, mut es) = (pair.listener.subscribe(), pair.source.subscribe());
    pair.listen(SYSTEM);
    assert_eq!(started(&mut el).await, (AudioRole::Listener, SYSTEM));
    assert_eq!(started(&mut es).await, (AudioRole::Source, SYSTEM));
    // The source's tone comes out of the listener's output.
    heard(&pair.played, TENTH).await;
    let statuses = || (pair.listener.audio(), pair.source.audio());
    until(&pair.played, "counters on both sides", || {
        let (listener, source) = statuses();
        let received = matches!(listener.as_slice(), [s] if matches!(&s.stats,
            Some(AudioStats::Listener(t)) if t.jitter.received > 0 && t.delay.is_some()));
        let sent = matches!(source.as_slice(), [s] if matches!(&s.stats,
            Some(AudioStats::Source(t)) if t.sent > 0 && t.feedback.is_some()));
        received && sent
    })
    .await;
    let (listener, source) = statuses();
    assert_eq!(listener[0].state, DisplayState::Running);
    assert_eq!(listener[0].config, Some(AudioConfig::for_source(SYSTEM)));
    assert_eq!(
        (source[0].peer, source[0].role),
        (pair.listener.id(), AudioRole::Source)
    );
    assert_eq!((pair.played.outputs(), pair.captured.captures()), (1, 1));
    // Asking again changes nothing.
    pair.listen(SYSTEM);
    assert_eq!(pair.listener.audio().len(), 1);

    pair.listener.unlisten(pair.source.id(), SYSTEM).unwrap();
    assert_eq!(ended(&mut el).await, "stopped");
    assert_eq!(ended(&mut es).await, "stopped by the listener");
    // The output closes with its last stream, the capture with its stream.
    until(&pair.played, "everything closed", || {
        let (listener, source) = statuses();
        let closed = pair.played.outputs() == 0 && pair.captured.captures() == 0;
        closed && listener.is_empty() && source.is_empty()
    })
    .await;
    let source_id = pair.source.id();
    assert!(pair.listener.unlisten(source_id, SYSTEM).is_err());
    pair.stop().await;
}

#[tokio::test]
async fn each_sound_needs_its_own_permission() {
    let pair = Pair::new(&[]).await;
    let (listener, source) = (pair.listener.id(), pair.source.id());
    let mut el = pair.listener.subscribe();
    for (what, sound) in [
        (Capability::Audio, SYSTEM),
        (Capability::Microphone, MICROPHONE),
    ] {
        pair.listen(sound);
        assert_eq!(ended(&mut el).await, "refused: not allowed");
        // Granted while the request keeps being repeated: it starts by itself.
        pair.source.set_allow(listener, what, true).unwrap();
        assert_eq!(started(&mut el).await, (AudioRole::Listener, sound));
        heard(&pair.played, TENTH).await;
        pair.listener.unlisten(source, sound).unwrap();
        assert_eq!(ended(&mut el).await, "stopped");
        pair.source.set_allow(listener, what, false).unwrap();
    }
    pair.stop().await;
}

#[tokio::test]
async fn withdrawing_a_permission_ends_only_its_stream() {
    let pair = Pair::new(&[Capability::Audio, Capability::Microphone]).await;
    pair.listen(SYSTEM);
    pair.listen(MICROPHONE);
    let running = |node: &Node| {
        let statuses = node.audio();
        let running = statuses.iter().filter(|s| s.state == DisplayState::Running);
        running.count()
    };
    until(&pair.captured, "both streams", || {
        running(&pair.listener) == 2 && running(&pair.source) == 2
    })
    .await;
    assert_eq!(pair.captured.captures(), 2);
    assert_eq!(pair.played.outputs(), 1, "one output for both");
    let (mut el, mut es) = (pair.listener.subscribe(), pair.source.subscribe());
    let listener = pair.listener.id();
    pair.source
        .set_allow(listener, Capability::Microphone, false)
        .unwrap();
    assert_eq!(ended(&mut es).await, "permission withdrawn");
    assert_eq!(ended(&mut el).await, "ended by peer: permission withdrawn");
    until(&pair.captured, "one capture", || {
        pair.captured.captures() == 1
    })
    .await;
    let source = pair.source.audio();
    assert_eq!((source.len(), source[0].source), (1, SYSTEM));
    // The other one plays on.
    heard(&pair.played, TENTH).await;
    pair.stop().await;
}

#[tokio::test]
async fn unpairing_on_either_side_ends_the_stream_and_the_listen() {
    for by_source in [true, false] {
        let pair = Pair::new(&[Capability::Audio]).await;
        pair.listen(SYSTEM);
        heard(&pair.played, TENTH).await;
        let (mut el, mut es) = (pair.listener.subscribe(), pair.source.subscribe());
        if by_source {
            pair.source.unpair(pair.listener.id()).await.unwrap();
            assert_eq!(ended(&mut es).await, "unpaired");
            // The reason or the end of the session, whichever arrives first.
            ended(&mut el).await;
        } else {
            pair.listener.unpair(pair.source.id()).await.unwrap();
            assert_eq!(ended(&mut el).await, "unpaired");
            ended(&mut es).await;
        }
        until(&pair.played, "everything closed and forgotten", || {
            let closed = pair.played.outputs() == 0 && pair.captured.captures() == 0;
            let gone = pair.listener.audio().is_empty() && pair.listener.peers().is_empty();
            closed && gone && pair.source.audio().is_empty()
        })
        .await;
        pair.stop().await;
    }
}

#[tokio::test]
async fn mute_is_silence_and_volume_is_kept() {
    let pair = Pair::new(&[Capability::Audio]).await;
    let source = pair.source.id();
    pair.listen(SYSTEM);
    heard(&pair.played, TENTH).await;
    pair.listener.set_muted(source, SYSTEM, true).unwrap();
    assert_eq!(audible_after(&pair.played, 2 * TENTH).await, 0);
    let status = &pair.listener.audio()[0];
    assert!(status.muted && status.state == DisplayState::Running);
    pair.listener.set_muted(source, SYSTEM, false).unwrap();
    heard(&pair.played, TENTH).await;
    // Volume 0 is silent as well; out of range is refused.
    pair.listener.set_volume(source, SYSTEM, 0).unwrap();
    assert_eq!(audible_after(&pair.played, 2 * TENTH).await, 0);
    assert!(pair.listener.set_volume(source, SYSTEM, 101).is_err());
    assert!(pair.listener.set_muted(source, MICROPHONE, true).is_err());
    pair.stop().await;
}

/// The listen is stored: a restarted listener plays the same sound, at the
/// same volume and muted as it was, without being asked again.
#[tokio::test]
async fn a_stored_listen_plays_again_after_a_restart() {
    let pair = Pair::new(&[Capability::Audio]).await;
    let source_id = pair.source.id();
    pair.listen(SYSTEM);
    heard(&pair.played, TENTH).await;
    pair.listener.set_volume(source_id, SYSTEM, 40).unwrap();
    pair.listener.set_muted(source_id, SYSTEM, true).unwrap();
    let mut es = pair.source.subscribe();
    pair.listener.shutdown().await;
    until(&pair.played, "output closed", || pair.played.outputs() == 0).await;
    ended(&mut es).await;
    until(&pair.captured, "capture closed", || {
        pair.captured.captures() == 0
    })
    .await;

    let Pair {
        listener_home,
        source,
        ..
    } = pair;
    let dial = [source.local_addr()];
    let (listener, played) = start_node(listener_home, "listener", &[source_id], &dial).await;
    until(&played, "the stored listen plays", || {
        let statuses = listener.audio();
        statuses
            .first()
            .is_some_and(|s| s.state == DisplayState::Running)
    })
    .await;
    let status = &listener.audio()[0];
    assert_eq!(
        (status.peer, status.source, status.volume, status.muted),
        (source_id, SYSTEM, 40, true)
    );
    assert_eq!(audible_after(&played, 2 * TENTH).await, 0);
    listener.set_muted(source_id, SYSTEM, false).unwrap();
    heard(&played, TENTH).await;
    listener.shutdown().await;
    source.shutdown().await;
}

/// A peer on 0.1.1 closes its session on a stream it does not know, so it is
/// never asked for audio. The same device on a newer version is.
#[tokio::test]
async fn a_peer_of_minor_version_0_is_never_asked() {
    let raw_id = Identity::generate().unwrap();
    let (home, _) = new_home("listener");
    let (listener, _) = start_node(home, "listener", &[raw_id.id()], &[]).await;
    let raw = raw_endpoint();
    let addr = listener.local_addr();
    let (old, _send, _recv, _) = raw_session(&raw, &raw_id, addr).await.unwrap();
    let mut events = listener.subscribe();
    listener.listen(raw_id.id(), SYSTEM).unwrap();
    assert_eq!(
        ended(&mut events).await,
        "the peer's version cannot stream audio"
    );
    let waiting = DisplayState::Waiting("the peer's version cannot stream audio".into());
    assert_eq!(listener.audio()[0].state, waiting);

    let (new, _send, _recv, _) = raw_session_minor(&raw, &raw_id, addr, 1).await.unwrap();
    let (_send, mut recv) = timeout(WAIT, new.accept_bi()).await.unwrap().unwrap();
    match read_frame(&mut recv).await.unwrap() {
        StreamOpen::Audio(AudioRequest { source, .. }) => assert_eq!(source, SYSTEM),
        other => panic!("{other:?}"),
    }
    // The old session ends without having seen a stream.
    let old_streams = timeout(WAIT, old.accept_bi()).await.unwrap();
    assert!(old_streams.is_err(), "a stream on the old session");
    listener.shutdown().await;
}

/// A raw listener: what the source refuses, and that a new request for the
/// same sound replaces the old stream instead of adding one.
#[tokio::test]
async fn the_source_checks_and_bounds_requests() {
    let raw_id = Identity::generate().unwrap();
    let (home, _) = new_home("source");
    let (source, captured) = start_node(home, "source", &[raw_id.id()], &[]).await;
    let raw = raw_endpoint();
    let addr = source.local_addr();
    let (session, _send, _recv, _) = raw_session_minor(&raw, &raw_id, addr, 1).await.unwrap();
    let ask = async |stream, source| {
        let (mut send, mut recv) = session.open_bi().await.unwrap();
        let open = StreamOpen::Audio(AudioRequest { stream, source });
        write_frame(&mut send, &open).await.unwrap();
        let reply: AudioReply = read_frame(&mut recv).await.unwrap();
        (send, recv, reply)
    };
    let refused = |reason| AudioReply::Rejected { reason };
    assert_eq!(ask(1, SYSTEM).await.2, refused(AudioReject::NotAllowed));
    source
        .set_allow(raw_id.id(), Capability::Audio, true)
        .unwrap();
    let (_first_send, mut first, reply) = ask(2, SYSTEM).await;
    let config = AudioConfig::for_source(SYSTEM);
    assert_eq!(reply, AudioReply::Accepted { config });
    // Not the microphone with the permission for system audio.
    assert_eq!(ask(3, MICROPHONE).await.2, refused(AudioReject::NotAllowed));
    let (_second_send, _second, reply) = ask(4, SYSTEM).await;
    assert_eq!(reply, AudioReply::Accepted { config });
    let reason = AudioEnd::Stopped;
    let ended: AudioReply = read_frame(&mut first).await.unwrap();
    assert_eq!(ended, AudioReply::Ended { reason });
    until(&captured, "one capture", || {
        captured.captures() == 1 && source.audio().len() == 1
    })
    .await;
    source.shutdown().await;

    // A device without an audio host says so first.
    let (home, _) = new_home("source");
    let (plain, _) = start_kvm(home, "source", false, &[raw_id.id()], &[]).await;
    plain
        .set_allow(raw_id.id(), Capability::Audio, true)
        .unwrap();
    let addr = plain.local_addr();
    let (session, _send, _recv, _) = raw_session_minor(&raw, &raw_id, addr, 1).await.unwrap();
    let (mut send, mut recv) = session.open_bi().await.unwrap();
    let open = StreamOpen::Audio(AudioRequest {
        stream: 1,
        source: SYSTEM,
    });
    write_frame(&mut send, &open).await.unwrap();
    let reply: AudioReply = read_frame(&mut recv).await.unwrap();
    assert_eq!(reply, refused(AudioReject::Unsupported));
    plain.shutdown().await;

    // At most 8 streams in all, one per peer and source: four peers ask for
    // both sources, whose captures wait, and a fifth peer is refused.
    let peers: Vec<Identity> = (0..5).map(|_| Identity::generate().unwrap()).collect();
    let trusted: Vec<DeviceId> = peers.iter().map(Identity::id).collect();
    let gated = Gated::default();
    let _open = OpenOnDrop(gated.clone());
    let (home, _) = new_home("source");
    let busy = start_with(home, "source", &trusted, &[], Box::new(gated.clone())).await;
    for id in &trusted {
        busy.set_allow(*id, Capability::Audio, true).unwrap();
        busy.set_allow(*id, Capability::Microphone, true).unwrap();
    }
    let addr = busy.local_addr();
    let (mut sessions, mut requests) = (Vec::new(), Vec::new());
    for peer in &peers {
        sessions.push(raw_session_minor(&raw, peer, addr, 1).await.unwrap());
    }
    for (n, session) in sessions[..4].iter().enumerate() {
        for (stream, source) in [(2 * n, SYSTEM), (2 * n + 1, MICROPHONE)] {
            let (mut send, recv) = session.0.open_bi().await.unwrap();
            let open = StreamOpen::Audio(AudioRequest {
                stream: stream as u32,
                source,
            });
            write_frame(&mut send, &open).await.unwrap();
            requests.push((send, recv));
        }
    }
    until(&gated.counters, "eight captures waiting", || {
        gated.waiting() == 8
    })
    .await;
    let (mut send, mut recv) = sessions[4].0.open_bi().await.unwrap();
    let open = StreamOpen::Audio(AudioRequest {
        stream: 9,
        source: SYSTEM,
    });
    write_frame(&mut send, &open).await.unwrap();
    let reply = timeout(WAIT, read_frame::<AudioReply, _>(&mut recv)).await;
    assert_eq!(
        reply.expect("a reply").unwrap(),
        refused(AudioReject::TooMany)
    );
    drop(_open);
    busy.shutdown().await;
}

/// A lost output device ends the streams it played; the next streams play on
/// a new output, not on the dead one. Also when the output fails while it
/// opens, before the stream that opened it listens for failures.
#[tokio::test]
async fn a_lost_output_is_replaced() {
    let (listener_home, listener_id) = new_home("listener");
    let (source_home, source_id) = new_home("source");
    let (source, _) = start_node(source_home, "source", &[listener_id], &[]).await;
    let host = Unpluggable::default();
    let dial = [source.local_addr()];
    let listener = start_with(
        listener_home,
        "listener",
        &[source_id],
        &dial,
        Box::new(host.clone()),
    )
    .await;
    ready(&listener, source_id).await;
    source
        .set_allow(listener_id, Capability::Audio, true)
        .unwrap();
    // Without a virtual microphone, asking for it says why and stores
    // nothing.
    let vm = listener.listen_on(source_id, SYSTEM, Destination::VirtualMicrophone);
    let why = vm.unwrap_err().to_string();
    assert!(
        why.ends_with("the virtual microphone: not available on this device"),
        "{why}"
    );
    assert!(listener.audio().is_empty());
    let mut el = listener.subscribe();
    listener.listen(source_id, SYSTEM).unwrap();
    heard(&host.counters, TENTH).await;
    host.unplug();
    let reason = ended(&mut el).await;
    assert_eq!(reason, "the audio output failed: audio error: unplugged");
    assert_eq!(started(&mut el).await, (AudioRole::Listener, SYSTEM));
    heard(&host.counters, TENTH).await;
    until(&host.counters, "one output", || {
        host.counters.outputs() == 1
    })
    .await;
    host.fail_at_open.store(true, Ordering::SeqCst);
    host.unplug();
    assert_eq!(
        ended(&mut el).await,
        "the audio output failed: audio error: unplugged"
    );
    let reason = ended(&mut el).await;
    assert_eq!(
        reason,
        "the audio output failed: audio error: gone while it opened"
    );
    heard(&host.counters, TENTH).await;
    listener.shutdown().await;
    source.shutdown().await;
}

/// Waits until `node` has a listen of `source` of `peer` in `state`.
async fn listen_state(
    node: &Node,
    counters: &AudioCounters,
    (peer, source): (DeviceId, AudioSource),
    state: impl Fn(&DisplayState) -> bool,
) {
    until(counters, "the state of a listen", || {
        let statuses = node.audio();
        let mut listens = statuses.iter().filter(|s| s.role == AudioRole::Listener);
        listens.any(|s| (s.peer, s.source) == (peer, source) && state(&s.state))
    })
    .await;
}

/// The echo guard (D53). The listener (A) plays the source's (B's)
/// microphone; then B's listen of A's microphone waits with the loop rule and
/// asks nothing, while a sound in the other direction plays. Once A stops,
/// B's listen plays.
#[tokio::test]
async fn two_microphones_never_make_a_loop() {
    let pair = Pair::new(&[Capability::Microphone]).await;
    let (a, b) = (pair.listener.id(), pair.source.id());
    for what in [Capability::Microphone, Capability::Audio] {
        pair.listener.set_allow(b, what, true).unwrap();
    }
    pair.listen(MICROPHONE);
    heard(&pair.played, TENTH).await;

    pair.source.listen(a, MICROPHONE).unwrap();
    let held = |s: &DisplayState| {
        *s == DisplayState::Waiting(
            "would make a loop: listener hears this device's microphone".into(),
        )
    };
    listen_state(&pair.source, &pair.captured, (a, MICROPHONE), held).await;
    assert_eq!(pair.played.captures(), 0, "A captured for B");
    // A sound and a microphone in opposite directions both play.
    pair.source.listen(a, SYSTEM).unwrap();
    listen_state(&pair.source, &pair.captured, (a, SYSTEM), |s| {
        *s == DisplayState::Running
    })
    .await;
    heard(&pair.captured, TENTH).await;
    heard(&pair.played, TENTH).await;
    assert_eq!(pair.played.captures(), 1, "A's sound only");

    pair.listener.unlisten(b, MICROPHONE).unwrap();
    listen_state(&pair.source, &pair.captured, (a, MICROPHONE), |s| {
        *s == DisplayState::Running
    })
    .await;
    assert_eq!(pair.played.captures(), 2, "A's sound and microphone");
    pair.stop().await;
}

/// Whether `node` plays `source` of `peer` now.
fn plays(node: &Node, peer: DeviceId, source: AudioSource) -> bool {
    let statuses = node.audio();
    let mut playing = statuses.iter().filter(|s| s.role == AudioRole::Listener);
    playing.any(|s| (s.peer, s.source, &s.state) == (peer, source, &DisplayState::Running))
}

/// Waits until exactly one of `a` and `b` plays the other's microphone and
/// the other's listen is held back, and returns which one plays: the echo
/// guard lets one through (D53).
async fn one_microphone_plays(a: &Node, b: &Node, counters: &AudioCounters) -> DeviceId {
    let (a_id, b_id) = (a.id(), b.id());
    let held = |node: &Node, peer| {
        let statuses = node.audio();
        let mut listens = statuses.iter().filter(|s| s.role == AudioRole::Listener);
        listens.any(|s| {
            let loop_wait = matches!(&s.state, DisplayState::Waiting(why)
                if why.starts_with("would make a loop") || why.ends_with("it would make a loop"));
            (s.peer, s.source) == (peer, MICROPHONE) && loop_wait
        })
    };
    until(counters, "one microphone playing", || {
        let a_plays = plays(a, b_id, MICROPHONE);
        let b_plays = plays(b, a_id, MICROPHONE);
        (a_plays && held(b, a_id)) || (b_plays && held(a, b_id))
    })
    .await;
    assert!(!(plays(a, b_id, MICROPHONE) && plays(b, a_id, MICROPHONE)));
    if plays(a, b_id, MICROPHONE) {
        a_id
    } else {
        b_id
    }
}

/// Listens of each other's microphone stored on both devices before they
/// connect: exactly one direction plays and the other waits. Before the
/// review both sources refused each other for good.
#[tokio::test]
async fn stored_listens_of_each_others_microphone_play_one_way() {
    let (a_home, a_id) = new_home("a");
    let (b_home, b_id) = new_home("b");
    let (a, a_counters) = start_node(a_home, "a", &[b_id], &[]).await;
    a.listen(b_id, MICROPHONE).unwrap();
    a.set_allow(b_id, Capability::Microphone, true).unwrap();
    let (b, _) = start_node(b_home.clone(), "b", &[a_id], &[]).await;
    b.listen(a_id, MICROPHONE).unwrap();
    b.set_allow(a_id, Capability::Microphone, true).unwrap();
    b.shutdown().await;
    // Already trusted, with its permission: not trusted again.
    let (b, b_counters) = start_node(b_home, "b", &[], &[a.local_addr()]).await;
    let player = one_microphone_plays(&a, &b, &a_counters).await;
    // The one that plays captures nothing; the other sends its microphone.
    let (playing, sending) = match player == a_id {
        true => (&a_counters, &b_counters),
        false => (&b_counters, &a_counters),
    };
    heard(playing, TENTH).await;
    assert_eq!((playing.captures(), sending.captures()), (0, 1));
    a.shutdown().await;
    b.shutdown().await;
}

/// The reviewer's case: the listener (B) plays the source's (A's)
/// microphone, A adds a listen of B's microphone, which waits; then B
/// restarts. Both listens are stored, and after the reconnection one
/// direction plays again. Before the review each refused the other for good.
#[tokio::test]
async fn a_microphone_plays_again_after_a_reconnection() {
    let pair = Pair::new(&[Capability::Microphone]).await;
    let (b, a) = (pair.listener.id(), pair.source.id());
    pair.listener
        .set_allow(a, Capability::Microphone, true)
        .unwrap();
    pair.listen(MICROPHONE);
    heard(&pair.played, TENTH).await;
    pair.source.listen(b, MICROPHONE).unwrap();
    let held = |s: &DisplayState| matches!(s, DisplayState::Waiting(why) if why.starts_with("would make a loop"));
    listen_state(&pair.source, &pair.captured, (b, MICROPHONE), held).await;

    let Pair {
        listener,
        listener_home,
        source,
        captured,
        ..
    } = pair;
    listener.shutdown().await;
    let dial = [source.local_addr()];
    let (listener, _) = start_node(listener_home, "listener", &[], &dial).await;
    one_microphone_plays(&source, &listener, &captured).await;
    listener.shutdown().await;
    source.shutdown().await;
}

/// Unpairing a device whose sound waits for the virtual microphone closes
/// the virtual microphone; before, it stayed open until the node stopped.
#[tokio::test]
async fn unpairing_releases_the_virtual_microphone() {
    let pair = Pair::new(&[Capability::Audio]).await;
    let source = pair.source.id();
    let vm = Destination::VirtualMicrophone;
    pair.listener.listen_on(source, SYSTEM, vm).unwrap();
    heard(&pair.virtual_mic, TENTH).await;
    let Pair {
        listener,
        source: source_node,
        virtual_mic,
        ..
    } = pair;
    source_node.shutdown().await;
    let waiting = |s: &DisplayState| matches!(s, DisplayState::Waiting(_));
    listen_state(&listener, &virtual_mic, (source, SYSTEM), waiting).await;
    assert_eq!(virtual_mic.outputs(), 1, "kept while its listen waits");
    listener.unpair(source).await.unwrap();
    until(&virtual_mic, "the virtual microphone closed", || {
        virtual_mic.outputs() == 0
    })
    .await;
    listener.shutdown().await;
}

/// A sound plays where the listen says. Moving it keeps its volume and mute.
/// The virtual microphone stays open while a listen plays on it, also
/// without a stream, so apps that picked it keep it, and closes with the
/// listen.
#[tokio::test]
async fn sounds_play_on_their_destination() {
    let pair = Pair::new(&[Capability::Audio]).await;
    let (listener, source) = (pair.listener.id(), pair.source.id());
    let vm = Destination::VirtualMicrophone;
    pair.listener.listen_on(source, SYSTEM, vm).unwrap();
    heard(&pair.virtual_mic, TENTH).await;
    assert_eq!((pair.played.outputs(), pair.played.audible()), (0, 0));
    pair.listener.set_volume(source, SYSTEM, 40).unwrap();
    pair.listener.set_muted(source, SYSTEM, true).unwrap();

    pair.listener
        .listen_on(source, SYSTEM, Destination::Speakers)
        .unwrap();
    until(&pair.played, "the sound on the speakers", || {
        let status = pair.listener.audio();
        let moved = matches!(status.as_slice(), [s] if s.to == Destination::Speakers
            && s.state == DisplayState::Running && (s.volume, s.muted) == (40, true));
        moved && pair.virtual_mic.outputs() == 0 && pair.played.outputs() == 1
    })
    .await;
    assert_eq!(audible_after(&pair.played, 2 * TENTH).await, 0, "muted");
    pair.listener.set_muted(source, SYSTEM, false).unwrap();
    heard(&pair.played, TENTH).await;

    pair.listener.listen_on(source, SYSTEM, vm).unwrap();
    heard(&pair.virtual_mic, TENTH).await;
    pair.source
        .set_allow(listener, Capability::Audio, false)
        .unwrap();
    let refused = |s: &DisplayState| *s == DisplayState::Waiting("refused: not allowed".into());
    listen_state(&pair.listener, &pair.virtual_mic, (source, SYSTEM), refused).await;
    assert_eq!(pair.virtual_mic.outputs(), 1, "kept without a stream");
    pair.listener.unlisten(source, SYSTEM).unwrap();
    until(&pair.virtual_mic, "the virtual microphone closed", || {
        pair.virtual_mic.outputs() == 0
    })
    .await;
    pair.stop().await;
}
