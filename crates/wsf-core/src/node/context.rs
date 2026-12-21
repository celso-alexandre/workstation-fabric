//! Workstation contexts on the node: applying this device's part, the
//! requests to the devices of a context and the handler of a peer's request.
//! See PROTOCOL.md, "Contexts".
//!
//! Rules: a peer never sends a part; this device saves and applies only its
//! own, through the same functions as the console commands. The context lock
//! is held while this device saves or applies its part, never while it waits
//! for a peer, so two devices that switch at the same moment cannot wait on
//! each other. Everything in a peer's request and reply is untrusted.

use std::collections::BTreeSet;

use super::*;
use crate::context::{
    Change, Context, ContextItem, DeviceOutcome, DeviceReport, ItemReport, MAX_CONTEXT_DEVICES,
    MAX_CONTEXTS, changes, counts, dedup, describe_setup, local_name, peer_name, sanitize_items,
    saved_item,
};
use crate::kvm::{AudioListen, Setup, ViewAssignment};
use crate::protocol::{ContextOp, ContextReject, ContextReply, ContextRequest, contexts_supported};
use crate::unix_now;

/// The contexts of this device, for a client to show.
#[derive(Debug, Clone)]
pub struct ContextsStatus {
    pub contexts: Vec<ContextStatus>,
    /// The last operation started here that ended.
    pub report: Option<ContextReport>,
    /// An operation started here waits for peers.
    pub busy: bool,
}

#[derive(Debug, Clone)]
pub struct ContextStatus {
    pub context: Context,
    pub active: bool,
    /// This device's setup is what switching to the context sets.
    pub matches: bool,
    /// What switching to it sets here. For the active context, displays and
    /// sounds carry the state of their stream now.
    pub items: Vec<ContextItem>,
}

/// Paired peers' names, to describe items.
fn names(st: &State) -> Vec<(DeviceId, String)> {
    st.trust
        .peers()
        .iter()
        .map(|p| (p.id, p.name.clone()))
        .collect()
}

/// A peer's name, or its short ID if it is not paired.
fn name_of(names: &[(DeviceId, String)], id: DeviceId) -> String {
    let found = names.iter().find(|(i, _)| *i == id);
    found.map_or_else(|| id.short(), |(_, name)| name.clone())
}

fn unknown(id: ContextId) -> Error {
    Error::Config(format!("no context {} here", id.short()))
}

/// Counts an operation that waits for peers while it lives.
struct Busy<'a>(&'a Inner);

impl<'a> Busy<'a> {
    fn new(inner: &'a Inner) -> Busy<'a> {
        inner.lock().context_busy += 1;
        Busy(inner)
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.lock().context_busy -= 1;
    }
}

impl Node {
    /// This device's contexts, the last report and whether an operation
    /// waits for peers.
    pub fn contexts(&self) -> ContextsStatus {
        let (list, active, current, names, screens, report, busy) = {
            let st = self.inner.lock();
            (
                st.contexts.list().to_vec(),
                st.contexts.active().map(|c| c.id),
                st.layout.setup().clone(),
                names(&st),
                st.local_screens.clone(),
                st.context_report.clone(),
                st.context_busy > 0,
            )
        };
        let (displays, sounds) = match active {
            Some(_) => (self.displays(), self.audio()),
            None => Default::default(),
        };
        let view_state = |v: &ViewAssignment| {
            let shows = |d: &&DisplayStatus| {
                d.role == DisplayRole::Viewer
                    && d.peer == v.peer
                    && d.target == v.target
                    && d.screen.is_some_and(|s| s.same_place(&v.monitor))
            };
            displays.iter().find(shows).map(|d| d.state.to_string())
        };
        let listen_state = |l: &AudioListen| {
            let plays = |a: &&AudioStatus| {
                a.role == AudioRole::Listener
                    && (a.peer, a.source, a.to) == (l.peer, l.source, l.to)
            };
            sounds.iter().find(plays).map(|a| a.state.to_string())
        };
        let (no_view, no_listen) = (|_: &ViewAssignment| None, |_: &AudioListen| None);
        let name = |id| name_of(&names, id);
        let contexts = list.into_iter().map(|context| {
            let is_active = Some(context.id) == active;
            let setup = &context.setup;
            let items = match is_active {
                true => describe_setup(setup, &name, &screens, &view_state, &listen_state),
                false => describe_setup(setup, &name, &screens, &no_view, &no_listen),
            };
            ContextStatus {
                active: is_active,
                matches: changes(&current, &context.setup).is_empty(),
                items,
                context,
            }
        });
        ContextsStatus {
            contexts: contexts.collect(),
            report,
            busy,
        }
    }

    /// The context `text` names: its full ID, a unique prefix of at least
    /// four hex digits, or its name.
    pub fn resolve_context(&self, text: &str) -> Result<ContextId> {
        self.inner.lock().contexts.resolve(text)
    }

    /// Saves this device's setup as a new context named `name`, naming every
    /// peer connected now, and asks each to save its own.
    pub async fn save_context(&self, name: &str) -> Result<ContextReport> {
        let inner = &self.inner;
        let name = local_name(name)?;
        let (context, item) = {
            let _one = inner.context_lock.lock().await;
            let mut st = inner.lock();
            if st.contexts.name_taken(&name, None) {
                return Err(Error::Config(format!(
                    "a context named {name:?} exists here; use `context update` to save it again"
                )));
            }
            if st.contexts.list().len() >= MAX_CONTEXTS {
                return Err(Error::Config(format!(
                    "this device has {MAX_CONTEXTS} contexts already"
                )));
            }
            let mut devices: Vec<DeviceId> = st.sessions.keys().copied().collect();
            devices.sort();
            // With this device, at most the limit.
            devices.truncate(MAX_CONTEXT_DEVICES - 1);
            let context = Context {
                id: ContextId(random()),
                name,
                devices,
                setup: st.layout.setup().clone(),
                clipboard_off: Vec::new(),
                saved_at: unix_now(),
                actions: Vec::new(),
                quiet: false,
            };
            st.contexts.edit(|list, _| list.push(context.clone()))?;
            let item = saved_item(&context.setup);
            (context, item)
        };
        let save = inner.save_op(&context.devices);
        let report = inner.ask_devices(ContextAction::Save, &context, vec![item], save);
        Ok(report.await)
    }

    /// Saves this device's setup into the context again, and asks its devices
    /// to save theirs.
    pub async fn update_context(&self, id: ContextId) -> Result<ContextReport> {
        let inner = &self.inner;
        let (context, item) = {
            let _one = inner.context_lock.lock().await;
            let mut st = inner.lock();
            let setup = st.layout.setup().clone();
            let context = st.contexts.edit(|list, _| {
                let context = list.iter_mut().find(|c| c.id == id)?;
                (context.setup, context.saved_at) = (setup, unix_now());
                Some(context.clone())
            })?;
            let context = context.ok_or_else(|| unknown(id))?;
            let item = saved_item(&context.setup);
            (context, item)
        };
        let save = inner.save_op(&context.devices);
        let report = inner.ask_devices(ContextAction::Update, &context, vec![item], save);
        Ok(report.await)
    }

    /// Makes this device's setup the context's part here and makes it
    /// active, then asks its devices to do the same with theirs.
    pub async fn switch_context(&self, id: ContextId) -> Result<ContextReport> {
        let inner = &self.inner;
        let (context, items) = {
            let _one = inner.context_lock.lock().await;
            let context = inner.lock().contexts.get(id).cloned();
            let context = context.ok_or_else(|| unknown(id))?;
            let mut items = inner.apply_setup(&context.setup);
            items.extend(inner.run_actions(&context.actions).await);
            items.extend(inner.activate(id).err());
            (context, items)
        };
        let report = inner.ask_devices(ContextAction::Switch, &context, items, ContextOp::Switch);
        Ok(report.await)
    }

    /// Renames the context here and on its devices.
    pub async fn rename_context(&self, id: ContextId, name: &str) -> Result<ContextReport> {
        let inner = &self.inner;
        let name = local_name(name)?;
        let context = {
            let _one = inner.context_lock.lock().await;
            let mut st = inner.lock();
            if st.contexts.name_taken(&name, Some(id)) {
                return Err(Error::Config(format!(
                    "another context is named {name:?} here"
                )));
            }
            let context = st.contexts.edit(|list, _| {
                let context = list.iter_mut().find(|c| c.id == id)?;
                context.name = name;
                Some(context.clone())
            })?;
            context.ok_or_else(|| unknown(id))?
        };
        let item = ItemReport {
            item: "renamed".into(),
            error: None,
        };
        let report = inner.ask_devices(
            ContextAction::Rename,
            &context,
            vec![item],
            ContextOp::Rename,
        );
        Ok(report.await)
    }

    /// Deletes the context here and asks its devices to delete their parts.
    pub async fn delete_context(&self, id: ContextId) -> Result<ContextReport> {
        let inner = &self.inner;
        let context = {
            let _one = inner.context_lock.lock().await;
            let mut st = inner.lock();
            let context = st.contexts.edit(|list, _| {
                let i = list.iter().position(|c| c.id == id)?;
                Some(list.remove(i))
            })?;
            let context = context.ok_or_else(|| unknown(id))?;
            inner.refresh_policies(&mut st);
            context
        };
        let item = ItemReport {
            item: "deleted".into(),
            error: None,
        };
        let report = inner.ask_devices(
            ContextAction::Delete,
            &context,
            vec![item],
            ContextOp::Delete,
        );
        Ok(report.await)
    }

    /// Pauses (`share: false`) or resumes sharing the clipboard with `peer`
    /// while the context is active; at once if it is. Only on this device;
    /// the clipboard permission does not change.
    pub fn set_context_clipboard(&self, id: ContextId, peer: DeviceId, share: bool) -> Result<()> {
        let mut st = self.inner.lock();
        if !st.trust.contains(peer) {
            return Err(Error::UnknownDevice(peer.to_string()));
        }
        let found = st.contexts.edit(|list, _| {
            let Some(context) = list.iter_mut().find(|c| c.id == id) else {
                return Err(unknown(id));
            };
            context.clipboard_off.retain(|d| *d != peer);
            if !share {
                if context.clipboard_off.len() >= MAX_CONTEXT_DEVICES {
                    return Err(Error::Config(format!(
                        "a context pauses the clipboard with at most {MAX_CONTEXT_DEVICES} devices"
                    )));
                }
                context.clipboard_off.push(peer);
            }
            Ok(())
        })?;
        found?;
        self.inner.refresh_policies(&mut st);
        Ok(())
    }

    /// Removes `peer` from the devices the context names here. Only on this
    /// device.
    pub fn forget_context_device(&self, id: ContextId, peer: DeviceId) -> Result<()> {
        let mut st = self.inner.lock();
        let found = st.contexts.edit(|list, _| {
            let context = list.iter_mut().find(|c| c.id == id)?;
            let named = context.names(peer);
            context.devices.retain(|d| *d != peer);
            Some(named)
        })?;
        match found {
            None => Err(unknown(id)),
            Some(false) => Err(Error::Config(format!(
                "the context does not name {}",
                peer.short()
            ))),
            Some(true) => Ok(()),
        }
    }
}

impl Inner {
    /// The policies of the active context, or none: its clipboard pause and
    /// whether notifications are held.
    pub(super) fn refresh_policies(self: &Arc<Self>, st: &mut State) {
        self.refresh_quiet(st);
        let paused: BTreeSet<DeviceId> = st
            .contexts
            .active()
            .map(|c| c.clipboard_off.iter().copied().collect())
            .unwrap_or_default();
        self.set_clipboard_pause(st, paused);
    }

    /// Stores `id` as the active context and applies its policies. When
    /// `contexts.json` cannot be saved the old context stays active, and the
    /// failed item says so.
    fn activate(self: &Arc<Self>, id: ContextId) -> Result<(), ItemReport> {
        let mut st = self.lock();
        let stored = st.contexts.edit(|_, active| *active = Some(id));
        self.refresh_policies(&mut st);
        stored.map_err(|e| {
            warn!("cannot save contexts.json: {e}");
            ItemReport {
                item: ACTIVATE.into(),
                error: Some(format!("cannot make it active: {e}")),
            }
        })
    }

    /// `Save` with every device of the context, this one included.
    fn save_op(&self, devices: &[DeviceId]) -> ContextOp {
        let mut all = vec![self.identity.id()];
        all.extend(devices);
        ContextOp::Save { devices: all }
    }

    /// Makes this device's setup equal to `target`, one change at a time
    /// through the function of each, and reports every change. Nothing is
    /// undone when a change fails.
    fn apply_setup(self: &Arc<Self>, target: &Setup) -> Vec<ItemReport> {
        let (current, names, screens) = {
            let st = self.lock();
            let current = st.layout.setup().clone();
            (current, names(&st), st.local_screens.clone())
        };
        let name = |id| name_of(&names, id);
        let apply = |change: Change| {
            let item = change.describe(&name, &screens);
            let error = self.apply_change(change).err();
            ItemReport { item, error }
        };
        changes(&current, target).into_iter().map(apply).collect()
    }

    fn apply_change(self: &Arc<Self>, change: Change) -> Result<(), String> {
        if let Some(peer) = change.paired_device()
            && !self.lock().trust.contains(peer)
        {
            return Err("not paired with this device".into());
        }
        let result = match change {
            Change::Unplace(id) => self.place(id, None),
            Change::Place(p) => self.place(p.id, Some(p.side)),
            Change::NoKeyMap(id) => self.set_keymap(id, None),
            Change::KeyMap(id, map) => self.set_keymap(id, Some(map)),
            Change::Unview(monitor) => self.unview(&monitor),
            Change::View(v) => self.view(v.peer, v.monitor, v.target),
            Change::Unlisten(peer, source) => self.unlisten(peer, source),
            Change::Listen(l) => self.listen_where(l.peer, l.source, Some(l.to)),
            Change::Volume(peer, source, volume) => self.set_volume(peer, source, volume),
            Change::Mute(peer, source, muted) => self.set_muted(peer, source, muted),
        };
        result.map_err(|e| e.to_string())
    }

    fn peer_name(&self, id: DeviceId) -> String {
        name_of(&names(&self.lock()), id)
    }

    /// Asks every device of `context` in parallel, each within
    /// `context_reply`, and reports them after this device's `items`. Holds
    /// no lock while it waits.
    async fn ask_devices(
        self: &Arc<Self>,
        op: ContextAction,
        context: &Context,
        items: Vec<ItemReport>,
        request: ContextOp,
    ) -> ContextReport {
        let busy = Busy::new(self);
        if !context.devices.is_empty() {
            // Clients learn from it that an operation waits.
            self.emit(NodeEvent::ContextWaiting {
                name: context.name.clone(),
                op,
                devices: context.devices.len(),
            });
        }
        let request = ContextRequest {
            id: context.id,
            name: context.name.clone(),
            op: request,
        };
        let asks: Vec<_> = (context.devices.iter())
            .map(|&peer| {
                let (inner, request) = (self.clone(), request.clone());
                self.rt.spawn(async move { inner.ask(peer, request).await })
            })
            .collect();
        let mut devices = vec![DeviceReport {
            device: self.identity.id(),
            name: self.name.clone(),
            outcome: DeviceOutcome::Done { items },
        }];
        for (peer, ask) in context.devices.iter().zip(asks) {
            let outcome = (ask.await).unwrap_or_else(|e| DeviceOutcome::Failed(e.to_string()));
            let name = self.peer_name(*peer);
            devices.push(DeviceReport {
                device: *peer,
                name,
                outcome,
            });
        }
        let report = ContextReport {
            id: context.id,
            name: context.name.clone(),
            op,
            devices,
        };
        self.lock().context_report = Some(report.clone());
        drop(busy);
        info!(context = %context.id.short(), %op, "context operation ended");
        self.emit(NodeEvent::ContextDone {
            report: report.clone(),
        });
        report
    }

    /// One request to one peer, on a stream of its own.
    async fn ask(&self, peer: DeviceId, request: ContextRequest) -> DeviceOutcome {
        let session = self.lock().sessions.get(&peer).cloned();
        let Some(session) = session else {
            return DeviceOutcome::NotConnected;
        };
        if !contexts_supported(session.hello.protocol_minor) {
            return DeviceOutcome::OlderVersion;
        }
        let exchange = async {
            let (mut send, mut recv) = session.conn.open_bi().await?;
            write_frame(&mut send, &StreamOpen::Context(request)).await?;
            let _ = send.finish();
            read_frame::<ContextReply, _>(&mut recv).await
        };
        match timeout(self.timeouts.context_reply, exchange).await {
            Err(_) => DeviceOutcome::TimedOut,
            Ok(Err(e)) => DeviceOutcome::Failed(e.to_string()),
            Ok(Ok(ContextReply::Done { items })) => DeviceOutcome::Done {
                items: sanitize_items(items),
            },
            Ok(Ok(ContextReply::Rejected { reason })) => match reason {
                ContextReject::NotAllowed => DeviceOutcome::NotAllowed,
                ContextReject::Unknown => DeviceOutcome::Unknown,
                ContextReject::TooMany => DeviceOutcome::TooMany,
                ContextReject::Failed => DeviceOutcome::Failed("failed".into()),
            },
        }
    }

    /// Whether `peer` is paired and allowed `contexts` now.
    fn allows_contexts(&self, peer: DeviceId) -> bool {
        let st = self.lock();
        st.trust.get(peer).is_some_and(|p| p.allow_contexts)
    }

    /// A peer's request: what this device did with its own part. The
    /// permission is checked again once the context lock is taken, as it may
    /// have been withdrawn while the request waited; a request that could no
    /// longer finish before its requester stops waiting (for a switch, its
    /// wait plus `window_wait`) is refused, applying nothing.
    async fn answer(self: &Arc<Self>, peer: DeviceId, request: ContextRequest) -> ContextReply {
        let refused = |reason| {
            info!(peer = %peer.short(), ?reason, "context request refused");
            ContextReply::Rejected { reason }
        };
        if !self.allows_contexts(peer) {
            return refused(ContextReject::NotAllowed);
        }
        let (id, name) = (request.id, peer_name(&request.name));
        let asked = Instant::now();
        let one = self.context_lock.lock().await;
        if !self.allows_contexts(peer) {
            return refused(ContextReject::NotAllowed);
        }
        // A switch may still wait `window_wait` for windows: it must be able
        // to finish before its requester gives up.
        let t = &self.timeouts;
        let left = match request.op {
            ContextOp::Switch => t.window_wait,
            _ => Duration::ZERO,
        };
        if asked.elapsed() + left >= t.context_reply {
            return refused(ContextReject::Failed);
        }
        let done = match request.op {
            ContextOp::Switch => self.switched_by(peer, id).await,
            ContextOp::Save { devices } => self.saved_by(peer, id, name, devices),
            ContextOp::Rename => self.renamed_by(peer, id, name),
            ContextOp::Delete => self.deleted_by(peer, id),
        };
        drop(one);
        match done {
            Ok((op, name, items, reply)) => {
                let (changed, failed) = counts(&items);
                info!(peer = %peer.short(), context = %id.short(), %op, changed, failed, "context changed by a peer");
                let failures = items.into_iter().filter(|i| i.error.is_some()).collect();
                self.emit(NodeEvent::ContextApplied {
                    by: peer,
                    id,
                    name,
                    op,
                    changed,
                    failed,
                    failures,
                });
                ContextReply::Done {
                    items: sanitize_items(reply),
                }
            }
            Err(reason) => refused(reason),
        }
    }

    /// This device's part of a context that names `peer`.
    fn part_for(&self, peer: DeviceId, id: ContextId) -> Result<Context, ContextReject> {
        let st = self.lock();
        let context = st.contexts.get(id).filter(|c| c.names(peer));
        context.cloned().ok_or(ContextReject::Unknown)
    }

    /// Applies this device's part and runs its actions: allowed by `contexts`.
    /// The peer learns what kind each action is and whether it failed, never
    /// its program, arguments, monitor or error (D62); those stay here.
    async fn switched_by(self: &Arc<Self>, peer: DeviceId, id: ContextId) -> Applied {
        let context = self.part_for(peer, id)?;
        let setup = self.apply_setup(&context.setup);
        let actions = self.run_actions(&context.actions).await;
        let activated = self.activate(id).err();
        let details = || Some("failed; the details are on this device".to_string());
        let generic =
            (context.actions.iter().zip(&actions).enumerate()).map(|(i, (a, done))| ItemReport {
                item: format!("action {}: {}", i + 1, a.generic()),
                error: done.error.as_ref().and_then(|_| details()),
            });
        let not_active = activated.iter().map(|_| ItemReport {
            item: ACTIVATE.into(),
            error: details(),
        });
        let reply = setup.iter().cloned().chain(generic).chain(not_active);
        let reply = reply.collect();
        let local = setup.into_iter().chain(actions).chain(activated).collect();
        Ok((ContextAction::Switch, context.name, local, reply))
    }

    /// Saves this device's setup as its part. A context here that does not
    /// name `peer` is not its to change. Its policies stay as they are.
    fn saved_by(
        &self,
        peer: DeviceId,
        id: ContextId,
        name: String,
        mut devices: Vec<DeviceId>,
    ) -> Applied {
        // Only a new part takes the request's devices, the requester first.
        let me = self.identity.id();
        devices.retain(|d| *d != me && *d != peer);
        devices.insert(0, peer);
        dedup(&mut devices);
        devices.truncate(MAX_CONTEXT_DEVICES);
        let mut st = self.lock();
        let setup = st.layout.setup().clone();
        let item = saved_item(&setup);
        let now = unix_now();
        let saved = st.contexts.edit(|list, _| {
            let full = list.len() >= MAX_CONTEXTS;
            match list.iter_mut().find(|c| c.id == id) {
                Some(c) if !c.names(peer) => return Err(ContextReject::NotAllowed),
                // An existing part keeps its devices: a peer cannot add another
                // peer that could then switch it.
                Some(c) => (c.setup, c.name, c.saved_at) = (setup, name.clone(), now),
                None if full => return Err(ContextReject::TooMany),
                None => list.push(Context {
                    id,
                    name: name.clone(),
                    devices,
                    setup,
                    clipboard_off: Vec::new(),
                    saved_at: now,
                    actions: Vec::new(),
                    quiet: false,
                }),
            }
            Ok(())
        });
        match saved {
            Ok(result) => result.map(|()| same(ContextAction::Save, name, vec![item])),
            Err(e) => {
                warn!("cannot save contexts.json: {e}");
                Err(ContextReject::Failed)
            }
        }
    }

    fn renamed_by(&self, peer: DeviceId, id: ContextId, name: String) -> Applied {
        self.part_for(peer, id)?;
        let mut st = self.lock();
        let renamed = st.contexts.edit(|list, _| {
            list.iter_mut()
                .filter(|c| c.id == id)
                .for_each(|c| c.name = name.clone());
        });
        renamed.map_err(|e| {
            warn!("cannot save contexts.json: {e}");
            ContextReject::Failed
        })?;
        Ok(same(ContextAction::Rename, name, Vec::new()))
    }

    /// Deletes this device's part, unless it holds settings only this device
    /// sets: then it stays, without `peer`.
    fn deleted_by(self: &Arc<Self>, peer: DeviceId, id: ContextId) -> Applied {
        let context = self.part_for(peer, id)?;
        let keep = context.has_own_settings();
        let mut st = self.lock();
        let deleted = st.contexts.edit(|list, _| {
            if keep {
                let kept = list.iter_mut().filter(|c| c.id == id);
                kept.for_each(|c| c.devices.retain(|d| *d != peer));
            } else {
                list.retain(|c| c.id != id);
            }
        });
        deleted.map_err(|e| {
            warn!("cannot save contexts.json: {e}");
            ContextReject::Failed
        })?;
        self.refresh_policies(&mut st);
        let items = match keep {
            true => vec![ItemReport {
                item: "kept on this device".into(),
                error: Some("it holds this device's own settings; delete it there".into()),
            }],
            false => Vec::new(),
        };
        Ok(same(ContextAction::Delete, context.name, items))
    }
}

/// What a peer's request did here: the action, the context's name, the items
/// as this device reports them and the items the reply carries.
type Applied = Result<(ContextAction, String, Vec<ItemReport>, Vec<ItemReport>), ContextReject>;

/// An outcome whose items the peer may see as they are.
fn same(
    op: ContextAction,
    name: String,
    items: Vec<ItemReport>,
) -> (ContextAction, String, Vec<ItemReport>, Vec<ItemReport>) {
    (op, name, items.clone(), items)
}

/// The item of a switch whose context could not be stored as the active one.
const ACTIVATE: &str = "make it the active context";

/// Answers one request from `peer` with one reply frame.
pub(super) async fn serve(
    inner: Arc<Inner>,
    peer: DeviceId,
    request: ContextRequest,
    mut send: quinn::SendStream,
) {
    let reply = inner.answer(peer, request).await;
    if let Err(e) = write_frame(&mut send, &reply).await {
        debug!(peer = %peer.short(), "cannot answer a context request: {e}");
    }
    let _ = send.finish();
}
