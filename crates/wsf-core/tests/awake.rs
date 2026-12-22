//! Loopback integration tests for staying awake together and waking a peer's
//! display: who is obeyed, who is told, and that an older peer is never sent a
//! message it does not know. Everything binds 127.0.0.1.

mod support;

use std::time::Duration;

use support::*;
use tokio::time::timeout;
use wsf_core::protocol::{Control, ScreenInfo, read_frame, write_frame};
use wsf_core::{Capability, Error, Identity, Node, NodeEvent};

/// A screen that no node had before, which is announced after everything else
/// that was sent so far.
fn mark(width: u32) -> Vec<ScreenInfo> {
    vec![ScreenInfo { width, ..screen() }]
}

/// `from` says that it is in use; returns once `to` handled whatever came of
/// that.
async fn announce(from: &Node, to: &Node, width: u32) {
    let mut events = to.subscribe();
    from.announce_use();
    from.set_local_screens(mark(width));
    let id = from.id();
    let screens = mark(width);
    wait_for(&mut events, "the screens", |e| {
        *e == NodeEvent::PeerScreens {
            id,
            screens: screens.clone(),
        }
    })
    .await;
}

#[tokio::test]
async fn devices_that_allow_each_other_keep_each_other_awake() {
    let (a_home, a_id) = new_home("a");
    let (b_home, b_id) = new_home("b");
    let (b, _) = start_kvm(b_home, "b", false, &[a_id], &[]).await;
    let (a, _) = start_kvm(a_home, "a", false, &[b_id], &[b.local_addr()]).await;
    ready(&a, b_id).await;
    let allow = |on: &Node, peer, allow| on.set_allow(peer, Capability::Awake, allow).unwrap();

    allow(&a, b_id, true);
    announce(&a, &b, 1000).await;
    assert!(!b.kept_awake(), "b does not allow a");
    allow(&a, b_id, false);
    allow(&b, a_id, true);
    announce(&a, &b, 1001).await;
    assert!(!b.kept_awake(), "a does not allow b, so it says nothing");
    allow(&a, b_id, true);
    announce(&a, &b, 1002).await;
    assert!(b.kept_awake());
    assert!(!a.kept_awake(), "b is not in use");

    allow(&b, a_id, false);
    assert!(!b.kept_awake(), "withdrawn");
    allow(&b, a_id, true);
    announce(&a, &b, 1003).await;
    assert!(b.kept_awake());
    b.unpair(a_id).await.unwrap();
    assert!(!b.kept_awake(), "unpaired");
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn a_display_is_woken_only_for_peers_allowed_awake_or_control() {
    let raw = Identity::generate().unwrap();
    let (home, _) = new_home("woken");
    let (b, _) = start_kvm(home, "woken", false, &[raw.id()], &[]).await;
    let endpoint = raw_endpoint();
    let session = raw_session_minor(&endpoint, &raw, b.local_addr(), 5).await;
    let (_conn, mut send, mut recv, _) = session.unwrap();
    for (what, wakes, stays_awake) in [
        (Capability::View, false, false),
        (Capability::Control, true, false),
        (Capability::Awake, true, true),
    ] {
        b.set_allow(raw.id(), what, true).unwrap();
        for wake in [false, true] {
            let mut events = b.subscribe();
            write_frame(&mut send, &Control::Awake { wake })
                .await
                .unwrap();
            write_frame(&mut send, &Control::Ping { nonce: 7 })
                .await
                .unwrap();
            // Answered after the message before it was handled.
            let answered = async {
                while read_frame::<Control, _>(&mut recv).await.unwrap()
                    != (Control::Pong { nonce: 7 })
                {}
            };
            timeout(WAIT, answered).await.unwrap();
            let mut woken = false;
            while let Ok(event) = events.try_recv() {
                woken |= event == NodeEvent::WakeRequested { id: raw.id() };
            }
            assert_eq!(woken, wake && wakes, "{what:?}, wake: {wake}");
            assert_eq!(b.kept_awake(), stays_awake, "{what:?}, wake: {wake}");
        }
        b.set_allow(raw.id(), what, false).unwrap();
    }
    b.shutdown().await;
}

/// A peer of minor 4 closes the session on a message it does not know.
#[tokio::test]
async fn only_a_peer_that_knows_the_message_gets_it() {
    for (minor, expected) in [(4, &[][..]), (5, &[false, true][..])] {
        let raw = Identity::generate().unwrap();
        let (home, _) = new_home("asks");
        let (b, _) = start_kvm(home, "asks", false, &[raw.id()], &[]).await;
        b.set_allow(raw.id(), Capability::Awake, true).unwrap();
        let endpoint = raw_endpoint();
        let session = raw_session_minor(&endpoint, &raw, b.local_addr(), minor).await;
        let (_conn, _send, mut recv, _) = session.unwrap();
        b.announce_use();
        let asked = b.wake(raw.id()).await;
        assert_eq!(asked.is_ok(), minor == 5, "{asked:?}");
        b.set_local_screens(mark(1000));
        let mut got = Vec::new();
        let read = async {
            loop {
                match read_frame::<Control, _>(&mut recv).await.unwrap() {
                    Control::Awake { wake } => got.push(wake),
                    Control::Screens { screens } if screens == mark(1000) => break,
                    _ => {}
                }
            }
        };
        timeout(WAIT, read).await.unwrap();
        got.sort_unstable();
        assert_eq!(got, expected, "minor {minor}");
        b.shutdown().await;
        let gone = b.wake(raw.id()).await;
        assert!(matches!(gone, Err(Error::NotConnected(_))), "{gone:?}");
    }
}

/// What a peer types here looks like local input to the OS.
#[tokio::test]
async fn input_from_a_peer_is_no_use_of_this_device() {
    let (a_home, a_id) = new_home("ctl");
    let (b_home, b_id) = new_home("rcv");
    let (b, recorder) = start_kvm(b_home, "rcv", true, &[a_id], &[]).await;
    let (a, _) = start_kvm(a_home, "ctl", false, &[b_id], &[b.local_addr()]).await;
    ready(&a, b_id).await;
    b.set_allow(a_id, Capability::Control, true).unwrap();
    let just_now = Some(Duration::ZERO);
    assert!(b.in_use(false, just_now));
    assert!(!a.in_use(false, None));
    a.control(b_id).unwrap();
    recorder
        .wait_for("the entry position", |e| !e.is_empty())
        .await;
    assert!(!b.in_use(false, just_now), "the peer's input");
    assert!(a.in_use(false, None), "it controls a peer");
    a.shutdown().await;
    b.shutdown().await;
}
