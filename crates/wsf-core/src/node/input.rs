//! Control episodes: the input stream, pointer datagrams, the suppression
//! lease and local capture. See PROTOCOL.md, "Input".
//!
//! Safety rules: a receiver always releases every key and button it injected
//! before anything else when an episode ends, however it ends; a controller
//! always turns local suppression off before it sends `Stop`.

use std::sync::TryLockError;

use tokio::sync::mpsc;

use super::*;
use crate::keymap::{self, KeyMap, Mapping};
use crate::kvm::{Captured, Crossings, Held, StartError};
use crate::protocol::{Datagram, InputFrame, InputReply, RejectReason, StreamOpen, seq_newer};
use crate::topology::{Action, clamp_to_screens};

/// Moves the local cursor to absolute coordinates.
pub(super) type Warp = Box<dyn Fn(i32, i32) + Send + Sync>;

/// Why the `control` command does nothing on Wayland.
const EDGES_ONLY: &str = "push the pointer past the edge of the screen toward it instead, or onto its picture. This desktop lets no program take the keyboard and mouse from a button";

/// Largest scroll step injected per frame, in 1/120 notch units.
const MAX_SCROLL: i32 = 120 * 100;

/// How many peers may control this device at once, beside the first.
const MOST_GUESTS: usize = 7;

pub(super) struct Episode {
    id: u32,
    tx: EpisodeTx,
    /// Resolves (with an error) when the episode task has finished.
    pub(super) done: Option<oneshot::Receiver<()>>,
    /// Newest pointer datagram applied (receiver).
    last_seq: Option<u32>,
}

enum EpisodeTx {
    Controller(mpsc::UnboundedSender<CtlMsg>),
    Receiver(mpsc::UnboundedSender<RcvMsg>),
}

enum CtlMsg {
    Send(InputFrame),
    Pointer(i32, i32),
    Reply(InputReply),
    ReadFailed(String),
    Stop(&'static str),
}

enum RcvMsg {
    Frame(InputFrame),
    ReadFailed(Error),
    Revoke(RevokeReason),
}

impl Node {
    /// The suppression lease the capture hooks must consult.
    pub fn suppression(&self) -> Arc<Lease> {
        self.inner.lease.clone()
    }

    /// Feeds events from a local capture into edge detection and
    /// forwarding. `warp` moves the local cursor (parking, return crossing).
    pub fn attach_capture(
        &self,
        mut events: mpsc::Receiver<Captured>,
        warp: impl Fn(i32, i32) + Send + Sync + 'static,
    ) {
        *lock(&self.inner.warp) = Some(Box::new(warp));
        let weak = Arc::downgrade(&self.inner);
        self.inner.rt.spawn(async move {
            while let Some(event) = events.recv().await {
                let Some(inner) = weak.upgrade() else { break };
                inner.on_captured(event);
            }
        });
    }

    /// What a capture needs that sees nothing before the pointer is pushed over
    /// an edge. `None`: the node is busy. It never waits: the caller is the one
    /// who gives the input back when the node hangs.
    pub fn crossings(&self) -> Option<Crossings> {
        let st = match self.inner.state.try_lock() {
            Ok(st) => st,
            Err(TryLockError::Poisoned(st)) => st.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        Some(Crossings {
            // Nobody crosses while a peer has the pointer.
            sides: match st.ownership {
                Ownership::ControlledBy { .. } => Vec::new(),
                _ => st.kvm.sides(),
            },
            away: st.kvm.is_away(),
        })
    }

    /// Whether control starts only at an edge or a picture, because the
    /// desktop gives the keyboard and mouse away nowhere else.
    /// [`control`](Node::control) then says so.
    pub fn set_starts_at_edges(&self, only: bool) {
        self.inner.starts_at_edges.store(only, Ordering::Relaxed);
    }

    /// Sets this device's screens (invalid ones are dropped) and announces
    /// them to every connected peer if they changed.
    pub fn set_local_screens(&self, screens: Vec<ScreenInfo>) {
        let screens = valid_screens(screens);
        let sessions: Vec<Session> = {
            let mut st = self.inner.lock();
            if st.local_screens == screens {
                return;
            }
            st.local_screens = screens.clone();
            st.kvm.set_local_screens(screens.clone());
            let sessions = st.sessions.values().cloned().collect();
            self.inner.local_screens_changed(st);
            sessions
        };
        for session in sessions {
            let msg = Control::Screens {
                screens: screens.clone(),
            };
            self.inner.rt.spawn(async move {
                let _ = send_control(&session, &msg).await;
            });
        }
    }

    /// Local screens and the screens of connected peers.
    pub fn screens(&self) -> (Vec<ScreenInfo>, Vec<(DeviceId, Vec<ScreenInfo>)>) {
        let st = self.inner.lock();
        let mut peers: Vec<_> = st
            .peer_screens
            .iter()
            .map(|(id, s)| (*id, s.clone()))
            .collect();
        peers.sort_by_key(|(id, _)| *id);
        (st.local_screens.clone(), peers)
    }

    pub fn ownership(&self) -> Ownership {
        self.inner.lock().ownership
    }

    /// Every peer that controls this device now, the one of [`ownership`](Node::ownership)
    /// first.
    pub fn controllers(&self) -> Vec<DeviceId> {
        let st = self.inner.lock();
        match st.ownership {
            Ownership::ControlledBy { peer, .. } => {
                let others = st.guests.keys().copied();
                std::iter::once(peer).chain(others).collect()
            }
            _ => Vec::new(),
        }
    }

    /// Whether this node can be controlled (has an injector).
    pub fn can_inject(&self) -> bool {
        self.inner.can_inject
    }

    /// Grants or withdraws a permission of `id`. What it was used for ends at
    /// once, also if the change cannot be saved.
    pub fn set_allow(&self, id: DeviceId, what: Capability, allow: bool) -> Result<()> {
        let mut st = self.inner.lock();
        let shared_before = st.trust.get(id).is_some_and(|p| p.allow_clipboard);
        let known = st.trust.set_allow(id, what, allow);
        if what == Capability::Clipboard {
            self.inner
                .clipboard_allowed(&mut st, id, shared_before != allow);
        }
        if !allow {
            st.end_sources(DisplayEnd::PermissionWithdrawn, |s| {
                s.peer == id && s.needs() == what
            });
            st.audio_withdrawn(id, what);
            if what == Capability::Files {
                let incoming = |t: &crate::files::TransferInfo| {
                    t.peer == id && t.direction == crate::files::Direction::Incoming
                };
                self.inner
                    .stop_transfers(&mut st, incoming, super::files::Stop::Denied);
                st.clipboard
                    .stop_clips(super::files::Stop::Denied, |peer, incoming, kind| {
                        peer == id && incoming && kind == crate::clip::ClipKind::Files
                    });
            }
            let controlled = matches!(st.ownership, Ownership::ControlledBy { peer, .. } if peer == id)
                || st.guests.contains_key(&id);
            if what == Capability::Control && controlled {
                self.inner.end_episode(
                    &mut st,
                    Some(id),
                    "permission withdrawn",
                    RevokeReason::PermissionWithdrawn,
                );
            }
        }
        if !known? {
            return Err(Error::UnknownDevice(id.to_string()));
        }
        Ok(())
    }

    /// Places a paired peer next to this device, or removes it with `None`.
    pub fn place(&self, id: DeviceId, side: Option<Side>) -> Result<()> {
        self.inner.place(id, side)
    }

    /// The key map for keys this device sends to `id`, if it has one.
    pub fn keymap(&self, id: DeviceId) -> Option<KeyMap> {
        self.inner.lock().layout.keymap(id).cloned()
    }

    /// Sets the key map for keys sent to the paired peer `id`, or removes it
    /// with `None` or a map that changes nothing. Applies from the next
    /// control episode.
    pub fn set_keymap(&self, id: DeviceId, map: Option<KeyMap>) -> Result<()> {
        self.inner.set_keymap(id, map)
    }

    /// Starts controlling `id` at the centre of its primary screen.
    pub fn control(&self, id: DeviceId) -> Result<()> {
        let mut st = self.inner.lock();
        if st.ownership != Ownership::Local {
            let e = match st.ownership {
                Ownership::ControlledBy { .. } => kvm_error(StartError::BeingControlled),
                _ => kvm_error(StartError::AlreadyControlling),
            };
            return Err(e);
        }
        if !st.sessions.contains_key(&id) {
            return Err(Error::NotConnected(id));
        }
        if self.inner.starts_at_edges.load(Ordering::Relaxed) {
            return Err(Error::Control(EDGES_ONLY.into()));
        }
        let at = st
            .kvm
            .start_manual(id)
            .map_err(|e| Error::Control(e.into()))?;
        self.inner.begin_control(&mut st, id, at)
    }

    /// Stops controlling a peer.
    pub fn stop_control(&self) -> Result<()> {
        let mut st = self.inner.lock();
        if !matches!(st.ownership, Ownership::Controlling { .. }) {
            return Err(Error::Control("not controlling a peer".into()));
        }
        self.inner
            .end_episode(&mut st, None, "stopped", RevokeReason::Released);
        Ok(())
    }

    /// Ends a peer's control of this device.
    pub fn release(&self) -> Result<()> {
        let mut st = self.inner.lock();
        if !matches!(st.ownership, Ownership::ControlledBy { .. }) {
            return Err(Error::Control("not being controlled".into()));
        }
        self.inner
            .end_episode(&mut st, None, "released", RevokeReason::Released);
        Ok(())
    }
}

fn kvm_error(e: StartError) -> Error {
    Error::Control(e.to_string())
}

impl Inner {
    /// See [`Node::place`].
    pub(super) fn place(&self, id: DeviceId, side: Option<Side>) -> Result<()> {
        let mut st = self.lock();
        if side.is_some() && !st.trust.contains(id) {
            return Err(Error::UnknownDevice(id.to_string()));
        }
        st.layout.place(id, side)?;
        let placements = st.layout.placements().to_vec();
        st.kvm.set_layout(&placements);
        Ok(())
    }

    /// See [`Node::set_keymap`].
    pub(super) fn set_keymap(&self, id: DeviceId, map: Option<KeyMap>) -> Result<()> {
        let mut st = self.lock();
        if !st.trust.contains(id) {
            return Err(Error::UnknownDevice(id.to_string()));
        }
        st.layout.set_keymap(id, map)
    }

    /// Asks the current episode (with `peer`, or any) to end. A controller
    /// also restores local input right here.
    pub(super) fn end_episode(
        &self,
        st: &mut State,
        peer: Option<DeviceId>,
        reason: &'static str,
        revoke: RevokeReason,
    ) {
        for (_, guest) in st
            .guests
            .iter()
            .filter(|(id, _)| peer.is_none_or(|p| p == **id))
        {
            if let EpisodeTx::Receiver(tx) = &guest.tx {
                let _ = tx.send(RcvMsg::Revoke(revoke));
            }
        }
        if peer.is_some() && st.ownership.peer() != peer {
            return;
        }
        match st.episode.as_ref().map(|e| &e.tx) {
            Some(EpisodeTx::Controller(tx)) => {
                self.lease.clear();
                st.kvm.ended();
                let _ = tx.send(CtlMsg::Stop(reason));
            }
            Some(EpisodeTx::Receiver(tx)) => {
                let _ = tx.send(RcvMsg::Revoke(revoke));
            }
            None => {}
        }
    }

    /// A peer was unpaired: end its episode, display and audio streams and
    /// file transfers, drop its placement, assignments, listens and screens,
    /// and its entries and items in every context.
    pub(super) fn forget_peer(self: &Arc<Self>, st: &mut State, peer: DeviceId) {
        self.end_episode(st, Some(peer), "unpaired", RevokeReason::Unpaired);
        st.end_displays(Some(peer), "unpaired", DisplayEnd::Unpaired);
        st.end_audio(Some(peer), "unpaired", AudioEnd::Unpaired);
        self.stop_transfers(st, |t| t.peer == peer, super::files::Stop::Unpaired);
        st.clipboard
            .stop_clips(super::files::Stop::Unpaired, |p, _, _| p == peer);
        self.forget_clipboard_offer(st, peer);
        let destinations: Vec<_> = (st.layout.listens().iter())
            .filter(|l| l.peer == peer)
            .map(|l| l.to)
            .collect();
        if let Err(e) = st.layout.forget(peer) {
            warn!("cannot save layout.json: {e}");
        }
        if let Err(e) = st.contexts.forget(peer) {
            warn!("cannot save contexts.json: {e}");
        }
        st.clipboard.forget_pause(peer);
        // A virtual microphone kept for its listens closes once none is left.
        for to in destinations {
            self.release(to);
        }
        let placements = st.layout.placements().to_vec();
        st.kvm.set_layout(&placements);
        st.peer_screens.remove(&peer);
        st.kvm.set_peer_screens(peer, Vec::new());
    }

    pub(super) fn peer_screens(&self, peer: DeviceId, screens: Vec<ScreenInfo>) {
        {
            let mut st = self.lock();
            st.peer_screens.insert(peer, screens.clone());
            st.kvm.set_peer_screens(peer, screens.clone());
        }
        debug!(peer = %peer.short(), count = screens.len(), "peer screens");
        self.emit(NodeEvent::PeerScreens { id: peer, screens });
    }

    fn on_captured(self: &Arc<Self>, event: Captured) {
        let mut st = self.lock();
        if event == Captured::Hotkey {
            info!("emergency hotkey");
            if matches!(st.ownership, Ownership::ControlledBy { .. }) {
                self.end_episode(&mut st, None, "", RevokeReason::Hotkey);
            }
        }
        if event == Captured::Interrupted {
            // Ends controlling a peer, in the controller below. Being
            // controlled ends only with the hotkey.
            info!("local input was taken back or moved to a secure screen");
        }
        let actions = st.kvm.on_captured(event);
        self.apply(st, actions);
    }

    /// Carries out controller actions. Suppression changes happen while the
    /// state lock is still held, so they cannot race an episode ending.
    pub(super) fn apply(self: &Arc<Self>, mut st: MutexGuard<'_, State>, actions: Vec<Action>) {
        // A cursor that goes elsewhere does so while input is still swallowed.
        // Otherwise a motion in between would start from the parking point,
        // which may be on a monitor that takes control.
        let moves = |a: &Action| {
            matches!(
                a,
                Action::StopControl {
                    warp_local_to: Some(_),
                    ..
                }
            )
        };
        let moves = actions.iter().any(moves);
        for action in &actions {
            match action {
                // Refused while the hotkey latch is set; the next keepalive
                // tick then ends the episode (`renew_lease`).
                Action::SetSuppress(true) => {
                    self.lease.renew(self.timeouts.suppress_lease);
                }
                Action::SetSuppress(false) if !moves => self.lease.clear(),
                _ => {}
            }
        }
        let tx = match st.episode.as_ref().map(|e| &e.tx) {
            Some(EpisodeTx::Controller(tx)) => Some(tx.clone()),
            _ => None,
        };
        let mut rest = Vec::new();
        for action in actions {
            match action {
                Action::StartControl { peer, at } => {
                    if let Err(e) = self.begin_control(&mut st, peer, at) {
                        debug!(peer = %peer.short(), "cannot start control: {e}");
                    }
                }
                Action::SetSuppress(_) => {}
                other => rest.push(other),
            }
        }
        // The cursor warp calls into the OS: not under the state lock.
        drop(st);
        let send = |msg| {
            if let Some(tx) = &tx {
                let _ = tx.send(msg);
            }
        };
        for action in rest {
            match action {
                Action::StartControl { .. } | Action::SetSuppress(_) => {}
                Action::Warp { x, y } => self.warp(x, y),
                Action::Pointer { x, y } => send(CtlMsg::Pointer(x, y)),
                Action::Forward(frame) => send(CtlMsg::Send(frame)),
                Action::StopControl {
                    warp_local_to,
                    reason,
                } => {
                    if let Some((x, y)) = warp_local_to {
                        self.warp(x, y);
                        self.lease.clear();
                    }
                    send(CtlMsg::Stop(reason));
                }
            }
        }
    }

    fn warp(&self, x: i32, y: i32) {
        if let Some(warp) = lock(&self.warp).as_ref() {
            warp(x, y);
        }
    }

    /// Starts a controller episode towards `peer`, entering at `at`.
    fn begin_control(
        self: &Arc<Self>,
        st: &mut State,
        peer: DeviceId,
        at: (i32, i32),
    ) -> Result<()> {
        let Some(conn) = st.sessions.get(&peer).map(|s| s.conn.clone()) else {
            st.kvm.ended();
            return Err(Error::NotConnected(peer));
        };
        st.next_episode = st.next_episode.wrapping_add(1);
        let episode = st.next_episode;
        if let Err(e) = st.ownership.start_controlling(peer, episode) {
            match e {
                StartError::AlreadyControlling => st.kvm.postponed(),
                StartError::BeingControlled => st.kvm.ended(),
            }
            return Err(kvm_error(e));
        }
        // A new episode is a new decision: a past emergency hotkey no longer
        // holds suppression off.
        self.lease.unlatch();
        let (tx, rx) = mpsc::unbounded_channel();
        let (done_tx, done_rx) = oneshot::channel();
        st.episode = Some(Episode {
            id: episode,
            tx: EpisodeTx::Controller(tx.clone()),
            done: Some(done_rx),
            last_seq: None,
        });
        info!(peer = %peer.short(), episode, ?at, "requesting control");
        let map = st.layout.keymap(peer).cloned().unwrap_or_default();
        // The capture hook decides on media keys, so it learns before the
        // lease turns on whether this peer gets them.
        self.lease.set_forward_media(map.media);
        let keys = Mapping::new(map);
        self.rt.spawn(run_controller(
            self.clone(),
            peer,
            episode,
            conn,
            keys,
            (tx, rx),
            done_tx,
        ));
        Ok(())
    }

    /// The peer accepted episode `episode`. Returns whether it is still ours.
    fn control_accepted(self: &Arc<Self>, peer: DeviceId, episode: u32) -> bool {
        let mut st = self.lock();
        if st.ownership != (Ownership::Controlling { peer, episode }) {
            return false;
        }
        let actions = st.kvm.accepted(peer);
        if actions.is_empty() {
            return false;
        }
        self.apply(st, actions);
        true
    }

    /// Renews the suppression lease while episode `episode` is accepted and
    /// forwarding. Returns why the episode must end: no longer current, or
    /// the lease is latched off by the emergency hotkey (even if the hook's
    /// report never reached us).
    fn renew_lease(&self, peer: DeviceId, episode: u32) -> Option<&'static str> {
        let st = self.lock();
        if st.ownership != (Ownership::Controlling { peer, episode }) {
            return Some("stopped");
        }
        if st.kvm.controlling() == Some(peer) && !self.lease.renew(self.timeouts.suppress_lease) {
            return Some("emergency hotkey");
        }
        None
    }

    /// A controller episode ended: local input first.
    fn control_ended(&self, episode: u32) {
        let mut st = self.lock();
        self.lease.clear();
        if st.ownership.end_controlling(episode) {
            st.kvm.ended();
        }
        if st
            .episode
            .as_ref()
            .is_some_and(|e| e.id == episode && matches!(e.tx, EpisodeTx::Controller(_)))
        {
            st.episode = None;
        }
    }

    fn inject(&self, peer: DeviceId, event: InjectEvent) {
        self.inject_together(peer, &[event]);
    }

    /// Injects `events` of `peer` with nothing of another one in between, except the release of
    /// what another still holds.
    fn inject_together(&self, peer: DeviceId, events: &[InjectEvent]) {
        let mut injector = lock(&self.injector);
        let Some(injector) = injector.as_mut() else {
            return;
        };
        self.note_own_input();
        let mut pressed = lock(&self.pressed);
        for event in events {
            if another_holds(&mut pressed, peer, *event) {
                continue;
            }
            if let Err(e) = injector.inject(event) {
                if self.inject_warned.swap(true, Ordering::Relaxed) {
                    debug!("input injection failed: {e}");
                } else {
                    warn!("input injection failed: {e}");
                }
            }
        }
    }

    /// Clamps a position from the controller to the local screens.
    fn clamp_local(&self, x: i32, y: i32) -> (i32, i32) {
        clamp_to_screens(&self.lock().local_screens, x, y)
    }
}

/// Notes a press or a release of `peer`. Returns whether it is the release of something that
/// another peer still holds down.
fn another_holds(
    pressed: &mut Vec<(DeviceId, InjectEvent)>,
    peer: DeviceId,
    event: InjectEvent,
) -> bool {
    let (press, down) = match event {
        InjectEvent::Key { usage, down } => (InjectEvent::Key { usage, down: true }, down),
        InjectEvent::Button { button, down } => (InjectEvent::Button { button, down: true }, down),
        InjectEvent::Scroll { .. } | InjectEvent::MoveTo { .. } => return false,
    };
    pressed.retain(|held| *held != (peer, press));
    if down {
        pressed.push((peer, press));
    }
    !down && pressed.iter().any(|(_, held)| *held == press)
}

/// Writes one frame, bounded so a stalled connection cannot stop the
/// episode's timers.
pub(super) async fn send_frame<T: Serialize>(
    send: &mut quinn::SendStream,
    msg: &T,
    limit: Duration,
) -> Result<()> {
    timeout(limit, write_frame(send, msg)).await?
}

/// Controller side of one episode.
async fn run_controller(
    inner: Arc<Inner>,
    peer: DeviceId,
    episode: u32,
    conn: quinn::Connection,
    mut keys: Mapping,
    (tx, mut rx): (
        mpsc::UnboundedSender<CtlMsg>,
        mpsc::UnboundedReceiver<CtlMsg>,
    ),
    _done: oneshot::Sender<()>,
) {
    let t = inner.timeouts.clone();
    let mut held = Held::default();
    let mut pos = (0, 0);
    let mut stream = None;
    let mut reader = None;
    let reason: String = async {
        let opened = timeout(t.handshake, async {
            let (mut send, mut recv) = conn.open_bi().await?;
            write_frame(&mut send, &StreamOpen::Input { episode }).await?;
            let reply: InputReply = read_frame(&mut recv).await?;
            Ok::<_, Error>((send, recv, reply))
        })
        .await
        .map_err(Error::from)
        .and_then(|r| r);
        let (send, mut recv) = match opened {
            Ok((send, recv, InputReply::Accepted)) => (send, recv),
            Ok((_, _, InputReply::Rejected { reason })) => return format!("rejected: {reason}"),
            Ok((_, _, reply)) => return format!("unexpected reply {reply:?}"),
            Err(e) => return e.to_string(),
        };
        let send = stream.insert(send);
        if !inner.control_accepted(peer, episode) {
            return "stopped".to_string();
        }
        reader = Some(inner.rt.spawn(async move {
            loop {
                match read_frame::<InputReply, _>(&mut recv).await {
                    Ok(reply) => {
                        if tx.send(CtlMsg::Reply(reply)).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(CtlMsg::ReadFailed(e.to_string()));
                        break;
                    }
                }
            }
        }));
        info!(peer = %peer.short(), episode, "control started (controlling)");
        inner.emit(NodeEvent::ControlStarted {
            id: peer,
            role: ControlRole::Controlling,
        });
        let mut seq = 0u32;
        let mut tick = tokio::time::interval(t.input_keepalive);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let (mut last_sent, mut last_heard) = (Instant::now(), Instant::now());
        loop {
            tokio::select! {
                msg = rx.recv() => match msg {
                    Some(CtlMsg::Send(mut frame)) => {
                        let apply = match frame {
                            // Mapped here, after the capture filter, so the
                            // hotkey stays on the physical keys.
                            InputFrame::Key { usage, down } => match keys.key(usage, down) {
                                Some(usage) => {
                                    frame = InputFrame::Key { usage, down };
                                    held.key(usage, down)
                                }
                                None => false,
                            },
                            InputFrame::Button { button, down, x, y } => {
                                pos = (x, y);
                                held.button(button, down)
                            }
                            _ => true,
                        };
                        if apply {
                            if let Err(e) = send_frame(send, &frame, t.input_silence).await {
                                return e.to_string();
                            }
                            last_sent = Instant::now();
                        }
                    }
                    Some(CtlMsg::Pointer(x, y)) => {
                        pos = (x, y);
                        seq = seq.wrapping_add(1);
                        let datagram = Datagram::Pointer { episode, seq, x, y };
                        if let Ok(bytes) = postcard::to_stdvec(&datagram)
                            && let Err(e) = conn.send_datagram(bytes.into())
                        {
                            debug!("cannot send pointer datagram: {e}");
                        }
                    }
                    Some(CtlMsg::Reply(InputReply::Keepalive)) => last_heard = Instant::now(),
                    Some(CtlMsg::Reply(InputReply::Revoked { reason })) => {
                        return format!("revoked by peer: {reason}");
                    }
                    Some(CtlMsg::Reply(reply)) => return format!("unexpected reply {reply:?}"),
                    Some(CtlMsg::ReadFailed(e)) => return format!("input stream closed: {e}"),
                    Some(CtlMsg::Stop(reason)) => return reason.to_string(),
                    None => return "stopped".to_string(),
                },
                _ = tick.tick() => {
                    if let Some(reason) = inner.renew_lease(peer, episode) {
                        return reason.to_string();
                    }
                    if last_heard.elapsed() >= t.input_silence {
                        return "input timeout".to_string();
                    }
                    if last_sent.elapsed() >= t.input_keepalive {
                        if let Err(e) = send_frame(send, &InputFrame::Keepalive, t.input_silence).await {
                            return e.to_string();
                        }
                        last_sent = Instant::now();
                    }
                }
            }
        }
    }
    .await;
    // Local input first, then releases and Stop, best effort.
    inner.control_ended(episode);
    if let Some(reader) = reader {
        reader.abort();
    }
    if let Some(mut send) = stream {
        let _ = timeout(t.handshake, async {
            for event in held.release() {
                let frame = match event {
                    InjectEvent::Key { usage, down } => InputFrame::Key { usage, down },
                    InjectEvent::Button { button, down } => InputFrame::Button {
                        button,
                        down,
                        x: pos.0,
                        y: pos.1,
                    },
                    _ => continue,
                };
                write_frame(&mut send, &frame).await?;
            }
            write_frame(&mut send, &InputFrame::Stop).await?;
            let _ = send.finish();
            Ok::<_, Error>(())
        })
        .await;
    }
    info!(peer = %peer.short(), episode, "control ended (controlling): {reason}");
    inner.emit(NodeEvent::ControlEnded {
        id: peer,
        role: ControlRole::Controlling,
        reason,
    });
}

/// Applies pointer datagrams from the peer that controls us.
pub(super) async fn serve_datagrams(inner: Arc<Inner>, peer: DeviceId, conn: quinn::Connection) {
    while let Ok(bytes) = conn.read_datagram().await {
        let Ok(Datagram::Pointer { episode, seq, x, y }) = postcard::from_bytes(&bytes) else {
            debug!(peer = %peer.short(), "dropping undecodable datagram");
            continue;
        };
        let target = {
            let mut st = inner.lock();
            let st = &mut *st;
            let first = st.ownership == (Ownership::ControlledBy { peer, episode });
            let current = match first {
                true => st.episode.as_mut(),
                false => st.guests.get_mut(&peer),
            };
            match current {
                Some(e) if e.id == episode && seq_newer(seq, e.last_seq) => {
                    e.last_seq = Some(seq);
                    Some(clamp_to_screens(&st.local_screens, x, y))
                }
                _ => None,
            }
        };
        if let Some((x, y)) = target {
            inner.inject(peer, InjectEvent::MoveTo { x, y });
        }
    }
}

/// Releases everything injected in an episode, also if the task is dropped.
struct ReleaseGuard {
    inner: Arc<Inner>,
    peer: DeviceId,
    held: Held,
}

impl ReleaseGuard {
    fn release(&mut self) {
        for event in self.held.release() {
            self.inner.inject(self.peer, event);
        }
    }
}

impl Drop for ReleaseGuard {
    fn drop(&mut self) {
        self.release();
    }
}

/// Receiver side of one input stream.
pub(super) async fn serve_input(
    inner: Arc<Inner>,
    peer: DeviceId,
    episode: u32,
    conn: quinn::Connection,
    (mut send, mut recv): (quinn::SendStream, quinn::RecvStream),
) {
    let t = inner.timeouts.clone();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (done_tx, done_rx) = oneshot::channel::<()>();
    let verdict = {
        let mut st = inner.lock();
        let allowed = st.trust.get(peer).is_some_and(|p| p.allow_control);
        let verdict = st
            .ownership
            .accept(peer, episode, allowed, inner.can_inject);
        let entry = Episode {
            id: episode,
            tx: EpisodeTx::Receiver(tx.clone()),
            done: Some(done_rx),
            last_seq: None,
        };
        let joins = inner.shared_control
            && !st.closing
            && matches!(st.ownership, Ownership::ControlledBy { peer: first, .. } if first != peer)
            && !st.guests.contains_key(&peer)
            && st.guests.len() < MOST_GUESTS;
        match verdict {
            Ok(()) => {
                st.episode = Some(entry);
                inner.refresh_quiet(&mut st);
                Ok(())
            }
            Err(RejectReason::Busy) if joins => {
                st.guests.insert(peer, entry);
                Ok(())
            }
            rejected => rejected,
        }
    };
    if let Err(reason) = verdict {
        info!(peer = %peer.short(), "control request rejected: {reason}");
        let _ = send_frame(&mut send, &InputReply::Rejected { reason }, t.handshake).await;
        let _ = send.finish();
        return;
    }
    inner.inject_warned.store(false, Ordering::Relaxed);
    let mut guard = ReleaseGuard {
        inner: inner.clone(),
        peer,
        held: Held::default(),
    };
    let mut reader = None;
    let (reason, revoke): (String, Option<RevokeReason>) = async {
        if let Err(e) = send_frame(&mut send, &InputReply::Accepted, t.handshake).await {
            return (e.to_string(), None);
        }
        reader = Some(inner.rt.spawn(async move {
            loop {
                match read_frame::<InputFrame, _>(&mut recv).await {
                    Ok(frame) => {
                        if tx.send(RcvMsg::Frame(frame)).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(RcvMsg::ReadFailed(e));
                        break;
                    }
                }
            }
        }));
        info!(peer = %peer.short(), episode, "control started (controlled)");
        inner.emit(NodeEvent::ControlStarted {
            id: peer,
            role: ControlRole::Controlled,
        });
        let mut tick = tokio::time::interval(t.input_keepalive);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let (mut last_sent, mut last_heard) = (Instant::now(), Instant::now());
        loop {
            tokio::select! {
                msg = rx.recv() => match msg {
                    Some(RcvMsg::Frame(frame)) => {
                        last_heard = Instant::now();
                        match frame {
                            InputFrame::Key { usage, down } => {
                                if keymap::is_known(usage) && guard.held.key(usage, down) {
                                    inner.inject(peer, InjectEvent::Key { usage, down });
                                }
                            }
                            InputFrame::Button { button, down, x, y } => {
                                let (x, y) = inner.clamp_local(x, y);
                                let at = InjectEvent::MoveTo { x, y };
                                if guard.held.button(button, down) {
                                    let press = InjectEvent::Button { button, down };
                                    inner.inject_together(peer, &[at, press]);
                                } else {
                                    inner.inject(peer, at);
                                }
                            }
                            InputFrame::Scroll { dx, dy, x, y } => {
                                let (x, y) = inner.clamp_local(x, y);
                                let at = InjectEvent::MoveTo { x, y };
                                let scroll = InjectEvent::Scroll {
                                    dx: dx.clamp(-MAX_SCROLL, MAX_SCROLL),
                                    dy: dy.clamp(-MAX_SCROLL, MAX_SCROLL),
                                };
                                inner.inject_together(peer, &[at, scroll]);
                            }
                            InputFrame::Keepalive => {}
                            InputFrame::Stop => return ("stopped by peer".to_string(), None),
                            InputFrame::Open { .. } => {
                                conn.close(close::PROTOCOL_ERROR, b"");
                                return ("protocol error: second Open".to_string(), None);
                            }
                        }
                    }
                    Some(RcvMsg::ReadFailed(e)) => {
                        if matches!(&e, Error::Protocol(m) if m != "truncated frame") {
                            conn.close(close::PROTOCOL_ERROR, b"");
                        }
                        return (format!("input stream closed: {e}"), None);
                    }
                    Some(RcvMsg::Revoke(reason)) => return (reason.to_string(), Some(reason)),
                    None => return ("stopped".to_string(), None),
                },
                _ = tick.tick() => {
                    if last_heard.elapsed() >= t.input_silence {
                        return ("input timeout".to_string(), None);
                    }
                    if last_sent.elapsed() >= t.input_keepalive {
                        if let Err(e) = send_frame(&mut send, &InputReply::Keepalive, t.input_silence).await {
                            return (e.to_string(), None);
                        }
                        last_sent = Instant::now();
                    }
                }
            }
        }
    }
    .await;
    // Release first, then tell the controller.
    guard.release();
    if let Some(reader) = reader {
        reader.abort();
    }
    if let Some(reason) = revoke {
        let _ = send_frame(&mut send, &InputReply::Revoked { reason }, t.handshake).await;
    }
    let _ = send.finish();
    {
        let mut st = inner.lock();
        if st.ownership.end_controlled(peer, episode) {
            st.episode = None;
            // Another that controls this device meanwhile is the first now.
            if let Some((next, guest)) = st.guests.pop_first() {
                let _ = st.ownership.accept(next, guest.id, true, true);
                st.episode = Some(guest);
            }
        } else if st.guests.get(&peer).is_some_and(|g| g.id == episode) {
            st.guests.remove(&peer);
        }
        inner.refresh_quiet(&mut st);
    }
    info!(peer = %peer.short(), episode, "control ended (controlled): {reason}");
    inner.emit(NodeEvent::ControlEnded {
        id: peer,
        role: ControlRole::Controlled,
        reason,
    });
    drop(done_tx);
}
