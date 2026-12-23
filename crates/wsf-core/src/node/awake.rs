//! Staying awake together and waking a peer's display. See PROTOCOL.md,
//! "Awake", and DECISIONS.md D84.

use super::*;
use crate::protocol::awake_supported;

/// How long one `Awake` keeps its receiver awake.
const LEASE: Duration = Duration::from_secs(60);
/// A device whose last input is older is not in use.
const IDLE: Duration = Duration::from_secs(5 * 60);
/// How much older than the last input the app's own must be for that last
/// input to be a person's. Both times are read a few seconds apart.
const OWN_INPUT_SLACK: Duration = Duration::from_secs(10);

/// Whether a person uses this device: it is not locked, and either controls a
/// peer or had input in the last minutes that the app did not make itself.
/// `idle`: since the last input of any kind, `None` where the OS does not say.
/// `own_input`: since the app last made input. Being controlled is no use of
/// its own: two devices that allow each other must both go quiet once nobody
/// is there.
fn in_use(
    locked: bool,
    controlling: bool,
    idle: Option<Duration>,
    own_input: Option<Duration>,
) -> bool {
    let by_a_person =
        |idle: Duration| own_input.is_none_or(|own| own > idle.saturating_add(OWN_INPUT_SLACK));
    !locked && (controlling || idle.is_some_and(|idle| idle < IDLE && by_a_person(idle)))
}

impl Node {
    /// Whether a peer that is in use wants this device to stay awake now.
    pub fn kept_awake(&self) -> bool {
        let st = self.inner.lock();
        let now = Instant::now();
        (st.awake_until.iter())
            .any(|(id, until)| *until > now && st.trust.get(*id).is_some_and(|p| p.allow_awake))
    }

    /// Whether this device is in use, from what the OS says: is the screen
    /// locked, and how long ago was the last input (`None`: it cannot tell).
    pub fn in_use(&self, locked: bool, idle: Option<Duration>) -> bool {
        let controlling = matches!(self.ownership(), Ownership::Controlling { .. });
        let own_input = lock(&self.inner.own_input).map(|at| at.elapsed());
        in_use(locked, controlling, idle, own_input)
    }

    /// The display of this device is being turned on. In X11 sessions that
    /// resets the time since the last input, so [`in_use`](Node::in_use) must
    /// know, as it does of the input that peers inject.
    pub fn note_own_input(&self) {
        self.inner.note_own_input();
    }

    /// Tells every connected peer allowed `awake` that this device is in use.
    pub fn announce_use(&self) {
        let sessions: Vec<Session> = {
            let st = self.inner.lock();
            let allowed = |id| st.trust.get(id).is_some_and(|p| p.allow_awake);
            (st.sessions.iter())
                .filter(|(id, s)| allowed(**id) && awake_supported(s.hello.protocol_minor))
                .map(|(_, s)| s.clone())
                .collect()
        };
        for session in sessions {
            self.inner.rt.spawn(async move {
                let _ = send_control(&session, &Control::Awake { wake: false }).await;
            });
        }
    }

    /// Asks `id` to turn its display on, or starts its computer if it is not connected.
    /// Only ever because a user asked.
    pub async fn wake(&self, id: DeviceId) -> Result<()> {
        let session = self.inner.lock().sessions.get(&id).cloned();
        let Some(session) = session else {
            return self.inner.rouse(id);
        };
        if !awake_supported(session.hello.protocol_minor) {
            return Err(Error::Config(
                "its version of Workstation Fabric cannot be woken; update it first".into(),
            ));
        }
        let sent = send_control(&session, &Control::Awake { wake: true });
        timeout(self.inner.timeouts.handshake, sent).await?
    }
}

impl Inner {
    pub(super) fn note_own_input(&self) {
        *lock(&self.own_input) = Some(Instant::now());
    }

    pub(super) fn on_awake(&self, peer: DeviceId, wake: bool) {
        let may_wake = {
            let mut st = self.lock();
            let Some((awake, control)) =
                (st.trust.get(peer)).map(|p| (p.allow_awake, p.allow_control))
            else {
                return;
            };
            if awake {
                st.awake_until.insert(peer, Instant::now() + LEASE);
            }
            awake || control
        };
        match (wake, may_wake) {
            (true, true) => self.emit(NodeEvent::WakeRequested { id: peer }),
            (_, false) => debug!(peer = %peer.short(), wake, "ignoring Awake: not allowed"),
            (false, true) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_person_puts_a_device_in_use() {
        let secs = |s| Some(Duration::from_secs(s));
        // Locked, controlling, seconds since the last input and since the
        // app's own.
        for (locked, controlling, idle, own, used, why) in [
            (false, false, secs(3), None, true, "typing"),
            (false, false, secs(299), None, true, "a pause"),
            (
                false,
                false,
                secs(301),
                None,
                false,
                "gone for five minutes",
            ),
            (
                true,
                false,
                secs(3),
                None,
                false,
                "typing at the lock screen",
            ),
            (true, true, secs(3), None, false, "locked while controlling"),
            (false, true, secs(900), None, true, "input goes to a peer"),
            (
                false,
                true,
                None,
                None,
                true,
                "input goes to a peer, idle unknown",
            ),
            (false, false, None, None, false, "the OS cannot tell"),
            (false, false, secs(3), secs(3), false, "a peer types here"),
            (
                false,
                false,
                secs(120),
                secs(120),
                false,
                "a peer typed here",
            ),
            (
                false,
                false,
                secs(0),
                secs(6),
                false,
                "read some seconds apart",
            ),
            (
                false,
                false,
                secs(3),
                secs(60),
                true,
                "a person after a peer",
            ),
        ] {
            assert_eq!(in_use(locked, controlling, idle, own), used, "{why}");
        }
    }
}
