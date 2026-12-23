//! Loopback integration tests for control episodes: permissions, ownership,
//! forwarding, pointer datagrams and the release guarantees. Receivers use a
//! recording injector and controllers a fake capture hook, so no real input
//! is touched. Everything binds 127.0.0.1.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use support::*;
use tokio::time::{Instant, timeout};
use wsf_core::kvm::{InjectEvent, Ownership, Side};
use wsf_core::protocol::{
    Button, Datagram, InputFrame, InputReply, RejectReason, close, read_frame, write_frame,
};
use wsf_core::{Capability, ControlRole, Error, Node, NodeEvent};

const A_KEY: u16 = 0x04;
const SHIFT: u16 = 0xe1;

fn key(usage: u16, down: bool) -> InjectEvent {
    InjectEvent::Key { usage, down }
}

fn button(button: Button, down: bool) -> InjectEvent {
    InjectEvent::Button { button, down }
}

/// Controller `a` (dials) and receiver `b` (records), connected, `b` knowing
/// nothing it must dial. `allow`: `b` lets `a` control it.
async fn pair(allow: bool) -> (Node, Node, std::sync::Arc<Recorder>) {
    let (a_home, a_id) = new_home("ctl");
    let (b_home, b_id) = new_home("rcv");
    let (b, recorder) = start_kvm(b_home, "rcv", true, &[a_id], &[]).await;
    let (a, _) = start_kvm(a_home, "ctl", false, &[b_id], &[b.local_addr()]).await;
    ready(&a, b_id).await;
    if allow {
        b.set_allow(a_id, Capability::Control, true).unwrap();
    }
    (a, b, recorder)
}

/// `a` takes control of `b` and both report it.
async fn take_control(a: &Node, b: &Node) {
    let (mut ea, mut eb) = (a.subscribe(), b.subscribe());
    a.control(b.id()).unwrap();
    wait_for(&mut ea, "a controlling", |e| {
        *e == NodeEvent::ControlStarted {
            id: b.id(),
            role: ControlRole::Controlling,
        }
    })
    .await;
    wait_for(&mut eb, "b controlled", |e| {
        *e == NodeEvent::ControlStarted {
            id: a.id(),
            role: ControlRole::Controlled,
        }
    })
    .await;
    assert!(
        a.suppression().active(),
        "controller suppresses local input"
    );
}

fn assert_local(node: &Node) {
    assert_eq!(node.ownership(), Ownership::Local);
    assert!(!node.suppression().active(), "local input restored");
}

#[tokio::test]
async fn control_needs_permission_and_an_injector() {
    let (a, b, recorder) = pair(false).await;
    let mut ea = a.subscribe();
    a.control(b.id()).unwrap();
    let ended = wait_for(&mut ea, "rejection", is_control_ended(b.id())).await;
    assert_eq!(ended_reason(&ended), "rejected: not allowed");
    assert_local(&a);
    assert_local(&b);
    assert!(recorder.events().is_empty());
    a.shutdown().await;
    b.shutdown().await;

    // Allowed, but the receiver cannot inject.
    let (a_home, a_id) = new_home("ctl");
    let (b_home, b_id) = new_home("rcv");
    let (b, _) = start_kvm(b_home, "rcv", false, &[a_id], &[]).await;
    let (a, _) = start_kvm(a_home, "ctl", false, &[b_id], &[b.local_addr()]).await;
    ready(&a, b_id).await;
    b.set_allow(a_id, Capability::Control, true).unwrap();
    assert!(!b.can_inject());
    let mut ea = a.subscribe();
    a.control(b_id).unwrap();
    let ended = wait_for(&mut ea, "rejection", is_control_ended(b_id)).await;
    assert_eq!(ended_reason(&ended), "rejected: unsupported");
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn input_arrives_in_order_and_pointer_moves() {
    let (a, b, recorder) = pair(true).await;
    let mut capture = FakeCapture::attach(&a);
    take_control(&a, &b).await;
    // Entry at the centre of b's screen; a parks its cursor at its centre.
    recorder
        .wait_for("entry position", |e| {
            e.contains(&InjectEvent::MoveTo { x: 960, y: 540 })
        })
        .await;
    assert_eq!(capture.warps.lock().unwrap().as_slice(), &[(960, 540)]);

    assert!(capture.key(A_KEY, true), "swallowed locally");
    capture.key(A_KEY, false);
    capture.button(Button::Left, true);
    capture.button(Button::Left, false);
    capture.scroll(0, -120);
    capture.button(Button::Back, true);
    capture.button(Button::Back, false);
    let expected = vec![
        key(A_KEY, true),
        key(A_KEY, false),
        button(Button::Left, true),
        button(Button::Left, false),
        InjectEvent::Scroll { dx: 0, dy: -120 },
        button(Button::Back, true),
        button(Button::Back, false),
    ];
    recorder
        .wait_for("keys, buttons, scroll", |_| recorder.actions() == expected)
        .await;

    // Motion is the offset from the parking point, sent as datagrams.
    capture.motion(970, 545);
    recorder
        .wait_for("pointer moved", |e| {
            e.last() == Some(&InjectEvent::MoveTo { x: 970, y: 545 })
        })
        .await;
    capture.motion(950, 540);
    recorder
        .wait_for("pointer moved back", |e| {
            e.last() == Some(&InjectEvent::MoveTo { x: 960, y: 545 })
        })
        .await;
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn second_controller_gets_busy_and_chains_are_blocked() {
    let (a_home, a_id) = new_home("ctl");
    let (b_home, b_id) = new_home("rcv");
    let (c_home, c_id) = new_home("third");
    let (b, _) = start_kvm(b_home, "rcv", true, &[a_id, c_id], &[]).await;
    let (a, _) = start_kvm(a_home, "ctl", true, &[b_id, c_id], &[b.local_addr()]).await;
    let addrs = [b.local_addr(), a.local_addr()];
    let (c, _) = start_kvm(c_home, "third", true, &[a_id, b_id], &addrs).await;
    ready(&a, b_id).await;
    ready(&c, b_id).await;
    ready(&c, a_id).await;
    ready(&b, c_id).await;
    b.set_allow(a_id, Capability::Control, true).unwrap();
    b.set_allow(c_id, Capability::Control, true).unwrap();
    a.set_allow(c_id, Capability::Control, true).unwrap();
    take_control(&a, &b).await;

    // A second controller of b gets Busy.
    let mut ec = c.subscribe();
    c.control(b_id).unwrap();
    let ended = wait_for(&mut ec, "c rejected by b", is_control_ended(b_id)).await;
    assert_eq!(ended_reason(&ended), "rejected: busy");
    // a, which controls b, rejects controllers with Busy.
    c.control(a_id).unwrap();
    let ended = wait_for(&mut ec, "c rejected by a", is_control_ended(a_id)).await;
    assert_eq!(ended_reason(&ended), "rejected: busy");
    // b, which is controlled, cannot start controlling.
    let err = b.control(c_id).unwrap_err();
    assert!(matches!(err, Error::Control(_)), "{err:?}");
    // a cannot control a second peer at once.
    assert!(matches!(a.control(c_id), Err(Error::Control(_))));
    assert_eq!(
        b.ownership(),
        Ownership::ControlledBy {
            peer: a_id,
            episode: 1
        }
    );
    for n in [a, b, c] {
        n.shutdown().await;
    }
}

/// A device that shares control, what is injected there, and `N` peers that control it.
async fn shared<const N: usize>() -> (Node, Arc<Recorder>, [(Node, FakeCapture); N]) {
    let homes: [_; N] = std::array::from_fn(|i| new_home(&format!("peer {i}")));
    let (b_home, b_id) = new_home("rcv");
    let (b, recorder) = start_shared(b_home, "rcv", &homes.each_ref().map(|h| h.1)).await;
    let mut peers = Vec::new();
    for (home, id) in homes {
        let (peer, _) = start_kvm(home, "peer", true, &[b_id], &[b.local_addr()]).await;
        ready(&peer, b_id).await;
        ready(&b, id).await;
        b.set_allow(id, Capability::Control, true).unwrap();
        let capture = FakeCapture::attach(&peer);
        take_control(&peer, &b).await;
        peers.push((peer, capture));
    }
    (b, recorder, peers.try_into().ok().unwrap())
}

#[tokio::test]
async fn two_peers_control_a_device_at_once_if_it_shares_control() {
    let (b, recorder, [(a, mut one), (c, mut two)]) = shared().await;
    let (a_id, c_id) = (a.id(), c.id());
    assert_eq!(b.controllers(), [a_id, c_id]);

    one.key(SHIFT, true);
    recorder
        .wait_for("the first types", |_| {
            recorder.actions() == [key(SHIFT, true)]
        })
        .await;
    two.button(Button::Left, true);
    let both = [key(SHIFT, true), button(Button::Left, true)];
    recorder
        .wait_for("the second clicks", |_| recorder.actions() == both)
        .await;

    // The first goes: what it held is released, and the second goes on.
    let mut eb = b.subscribe();
    a.stop_control().unwrap();
    wait_for(&mut eb, "a ended", is_control_ended(a_id)).await;
    assert_eq!(recorder.actions()[2..], [key(SHIFT, false)]);
    assert_eq!(b.ownership().peer(), Some(c_id));
    assert_eq!(b.controllers(), [c_id]);
    two.button(Button::Left, false);
    recorder
        .wait_for("the second goes on", |_| {
            recorder.actions()[3..] == [button(Button::Left, false)]
        })
        .await;

    // Without the permission it ends for one that joined, too.
    take_control(&a, &b).await;
    b.set_allow(a_id, Capability::Control, false).unwrap();
    wait_for(&mut eb, "a is refused", is_control_ended(a_id)).await;
    assert_eq!(b.ownership().peer(), Some(c_id));
    b.release().unwrap();
    wait_for(&mut eb, "c released", is_control_ended(c_id)).await;
    assert_eq!(b.ownership(), Ownership::Local);
    for n in [a, b, c] {
        n.shutdown().await;
    }
}

/// What two peers hold down stays down until both let go, also when one of them is gone.
#[tokio::test]
async fn a_peer_does_not_release_what_another_holds() {
    let (b, recorder, [(a, mut one), (c, mut two)]) = shared().await;
    let left = |down| button(Button::Left, down);
    let now = async |what, events: &[InjectEvent]| {
        recorder
            .wait_for(what, |_| recorder.actions() == events)
            .await;
    };
    two.button(Button::Left, true);
    now("a drag", &[left(true)]).await;
    one.button(Button::Left, true);
    now("a click of the other", &[left(true), left(true)]).await;
    // The click ends, the drag does not. The key says when that arrived.
    one.button(Button::Left, false);
    one.key(SHIFT, true);
    let mut done = vec![left(true), left(true), key(SHIFT, true)];
    now("the key", &done).await;

    one.button(Button::Left, true);
    done.push(left(true));
    now("another click", &done).await;
    let mut eb = b.subscribe();
    a.shutdown().await;
    wait_for(&mut eb, "the other is gone", is_control_ended(a.id())).await;
    done.push(key(SHIFT, false));
    assert_eq!(recorder.actions(), done);

    two.button(Button::Left, false);
    done.push(left(false));
    now("the drop", &done).await;
    c.shutdown().await;
    b.shutdown().await;
}

/// Others move the pointer all the time, and still a click goes where its own peer points.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_click_lands_where_its_peer_points() {
    let (b, recorder, [(clicker, mut clicks), movers @ ..]) = shared::<4>().await;

    let stop = Arc::new(AtomicBool::new(false));
    let movers: Vec<_> = (movers.into_iter())
        .map(|(peer, mut capture)| {
            let stop = stop.clone();
            let turn = move || {
                // Offsets from the parking point: down once, then right and left.
                capture.motion(960, 600);
                while !stop.load(Ordering::Relaxed) {
                    for x in [970, 950] {
                        capture.motion(x, 540);
                        std::thread::sleep(Duration::from_micros(300));
                    }
                }
                peer
            };
            std::thread::spawn(turn)
        })
        .collect();
    for down in [true, false].repeat(200) {
        clicks.button(Button::Left, down);
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    recorder
        .wait_for("every click", |_| recorder.actions().len() == 400)
        .await;
    stop.store(true, Ordering::Relaxed);

    let here = InjectEvent::MoveTo { x: 960, y: 540 };
    let events = recorder.events();
    let clicks = events.windows(2);
    let clicks = clicks.filter(|e| matches!(e[1], InjectEvent::Button { .. }));
    let astray = clicks.filter(|e| e[0] != here).count();
    assert_eq!(astray, 0, "of 400 presses and releases");
    for mover in movers {
        mover.join().unwrap().shutdown().await;
    }
    clicker.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn stop_releases_held_input_on_both_sides() {
    let (a, b, recorder) = pair(true).await;
    let mut capture = FakeCapture::attach(&a);
    take_control(&a, &b).await;
    capture.key(SHIFT, true);
    capture.button(Button::Left, true);
    recorder
        .wait_for("held", |_| {
            recorder.actions() == [key(SHIFT, true), button(Button::Left, true)]
        })
        .await;
    let (mut ea, mut eb) = (a.subscribe(), b.subscribe());
    a.stop_control().unwrap();
    assert!(!a.suppression().active(), "suppression ends at once");
    let ended = wait_for(&mut eb, "b ended", is_control_ended(a.id())).await;
    assert_eq!(ended_reason(&ended), "stopped by peer");
    wait_for(&mut ea, "a ended", is_control_ended(b.id())).await;
    assert_eq!(
        recorder.actions()[2..],
        [key(SHIFT, false), button(Button::Left, false)]
    );
    assert_local(&a);
    assert_local(&b);
    // Keys released after control ended stay local.
    assert!(!capture.key(SHIFT, false));
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn the_key_map_of_the_controller_applies_per_episode() {
    use wsf_core::keymap::{self, KeyMap};
    let (a, b, recorder) = pair(true).await;
    let mut capture = FakeCapture::attach(&a);
    let ctrl_is_command = KeyMap::presets(&["ctrl-is-command"]).unwrap();
    a.set_keymap(b.id(), Some(ctrl_is_command.clone())).unwrap();
    assert_eq!(a.keymap(b.id()), Some(ctrl_is_command));
    assert!(b.keymap(a.id()).is_none(), "each direction has its own");
    take_control(&a, &b).await;
    capture.key(keymap::LEFT_CTRL, true);
    capture.key(keymap::LEFT_ALT, true);
    recorder
        .wait_for("mapped presses", |_| {
            recorder.actions() == [key(keymap::LEFT_META, true), key(keymap::LEFT_CTRL, true)]
        })
        .await;
    // An edit applies from the next episode: Left Ctrl still releases what
    // it pressed.
    a.set_keymap(b.id(), None).unwrap();
    capture.key(keymap::LEFT_CTRL, false);
    recorder
        .wait_for("mapped release", |_| recorder.actions().len() == 3)
        .await;
    assert_eq!(recorder.actions()[2], key(keymap::LEFT_META, false));
    // Left Alt is still down when the episode ends: its target is released.
    let (mut ea, mut eb) = (a.subscribe(), b.subscribe());
    a.stop_control().unwrap();
    wait_for(&mut eb, "b ended", is_control_ended(a.id())).await;
    wait_for(&mut ea, "a ended", is_control_ended(b.id())).await;
    assert_eq!(recorder.actions()[3..], [key(keymap::LEFT_CTRL, false)]);
    capture.key(keymap::LEFT_ALT, false);

    // F3 goes out as Mission Control with fkeys mac.
    let mut functions = KeyMap::default();
    functions.fkeys = keymap::FKeys::Mac;
    a.set_keymap(b.id(), Some(functions)).unwrap();
    take_control(&a, &b).await;
    const F3: u16 = 0x3c;
    capture.key(F3, true);
    capture.key(F3, false);
    recorder
        .wait_for("Mission Control", |_| {
            recorder.actions()[4..]
                == [
                    key(keymap::MISSION_CONTROL, true),
                    key(keymap::MISSION_CONTROL, false),
                ]
        })
        .await;
    // Media keys stay on the controller unless the map sends them.
    assert!(!capture.key(keymap::PLAY_PAUSE, true), "not swallowed");
    assert!(!capture.key(keymap::PLAY_PAUSE, false));
    let (mut ea, mut eb) = (a.subscribe(), b.subscribe());
    a.stop_control().unwrap();
    wait_for(&mut eb, "b ended", is_control_ended(a.id())).await;
    wait_for(&mut ea, "a ended", is_control_ended(b.id())).await;
    let media = KeyMap::presets(&["media-keys"]).unwrap();
    a.set_keymap(b.id(), Some(media)).unwrap();
    take_control(&a, &b).await;
    assert!(capture.key(keymap::PLAY_PAUSE, true), "swallowed");
    assert!(capture.key(keymap::PLAY_PAUSE, false));
    recorder
        .wait_for("Play/Pause", |_| {
            recorder.actions()[6..]
                == [
                    key(keymap::PLAY_PAUSE, true),
                    key(keymap::PLAY_PAUSE, false),
                ]
        })
        .await;
    assert!(a.set_keymap(a.id(), None).is_err(), "only paired peers");
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn keepalive_silence_releases_and_restores_local() {
    let (a_home, a_id) = new_home("ctl");
    let (b_home, b_id) = new_home("rcv");
    let (b, recorder) = start_kvm(b_home, "rcv", true, &[a_id], &[]).await;
    let sim = NetSim::start(b.local_addr()).await;
    let (a, _) = start_kvm(a_home, "ctl", false, &[b_id], &[sim.addr]).await;
    ready(&a, b_id).await;
    b.set_allow(a_id, Capability::Control, true).unwrap();
    let mut capture = FakeCapture::attach(&a);
    take_control(&a, &b).await;
    capture.key(SHIFT, true);
    capture.button(Button::Right, true);
    recorder
        .wait_for("held", |_| recorder.actions().len() == 2)
        .await;

    let (mut ea, mut eb) = (a.subscribe(), b.subscribe());
    sim.set_blackhole(true);
    let started = Instant::now();
    let t = timeouts();
    let ended = wait_for(&mut eb, "b timed out", is_control_ended(a_id)).await;
    assert_eq!(ended_reason(&ended), "input timeout");
    assert!(
        started.elapsed() < t.input_silence + Duration::from_millis(900),
        "released after {:?}",
        started.elapsed()
    );
    assert_eq!(
        recorder.actions()[2..],
        [key(SHIFT, false), button(Button::Right, false)]
    );
    let ended = wait_for(&mut ea, "a timed out", is_control_ended(b_id)).await;
    assert_eq!(ended_reason(&ended), "input timeout");
    assert!(started.elapsed() < t.idle, "before the session is lost");
    assert_local(&a);
    assert_local(&b);
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn session_loss_mid_drag_releases_the_button() {
    let (a, b, recorder) = pair(true).await;
    let mut capture = FakeCapture::attach(&a);
    take_control(&a, &b).await;
    capture.button(Button::Left, true);
    capture.motion(1000, 600);
    recorder
        .wait_for("dragging", |_| {
            recorder.actions() == [button(Button::Left, true)]
        })
        .await;
    let mut eb = b.subscribe();
    let a_id = a.id();
    // Dropping the node closes its endpoint without Stop or Goodbye.
    drop(capture);
    drop(a);
    wait_for(&mut eb, "b ended", is_control_ended(a_id)).await;
    assert_eq!(
        recorder.actions(),
        [button(Button::Left, true), button(Button::Left, false)]
    );
    assert_local(&b);
    b.shutdown().await;
}

#[tokio::test]
async fn unpair_during_control_releases() {
    let (a, b, recorder) = pair(true).await;
    let mut capture = FakeCapture::attach(&a);
    take_control(&a, &b).await;
    capture.key(A_KEY, true);
    recorder
        .wait_for("held", |_| recorder.actions().len() == 1)
        .await;
    let (mut ea, mut eb) = (a.subscribe(), b.subscribe());
    b.unpair(a.id()).await.unwrap();
    wait_for(&mut eb, "b ended", is_control_ended(a.id())).await;
    assert_eq!(recorder.actions(), [key(A_KEY, true), key(A_KEY, false)]);
    wait_for(&mut ea, "a ended", is_control_ended(b.id())).await;
    assert_local(&a);
    assert_local(&b);
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn deny_during_control_releases() {
    let (a, b, recorder) = pair(true).await;
    let mut capture = FakeCapture::attach(&a);
    take_control(&a, &b).await;
    capture.key(A_KEY, true);
    recorder
        .wait_for("held", |_| recorder.actions().len() == 1)
        .await;
    let (mut ea, mut eb) = (a.subscribe(), b.subscribe());
    b.set_allow(a.id(), Capability::Control, false).unwrap();
    let ended = wait_for(&mut eb, "b ended", is_control_ended(a.id())).await;
    assert_eq!(ended_reason(&ended), "permission withdrawn");
    assert_eq!(recorder.actions(), [key(A_KEY, true), key(A_KEY, false)]);
    let ended = wait_for(&mut ea, "a ended", is_control_ended(b.id())).await;
    assert_eq!(
        ended_reason(&ended),
        "revoked by peer: permission withdrawn"
    );
    assert_local(&a);
    // The permission is gone: the next request is refused.
    a.control(b.id()).unwrap();
    let ended = wait_for(&mut ea, "rejected", is_control_ended(b.id())).await;
    assert_eq!(ended_reason(&ended), "rejected: not allowed");
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn receiver_release_ends_control_on_both_sides() {
    let (a, b, recorder) = pair(true).await;
    let mut capture = FakeCapture::attach(&a);
    take_control(&a, &b).await;
    capture.key(SHIFT, true);
    recorder
        .wait_for("held", |_| recorder.actions().len() == 1)
        .await;
    let (mut ea, mut eb) = (a.subscribe(), b.subscribe());
    b.release().unwrap();
    let ended = wait_for(&mut eb, "b ended", is_control_ended(a.id())).await;
    assert_eq!(ended_reason(&ended), "released");
    let ended = wait_for(&mut ea, "a ended", is_control_ended(b.id())).await;
    assert_eq!(ended_reason(&ended), "revoked by peer: released");
    assert_eq!(recorder.actions(), [key(SHIFT, true), key(SHIFT, false)]);
    assert_local(&a);
    assert_local(&b);
    assert!(matches!(b.release(), Err(Error::Control(_))));
    assert!(matches!(a.stop_control(), Err(Error::Control(_))));
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn shutdown_during_control_releases() {
    // Controller shuts down: the receiver gets Stop.
    let (a, b, recorder) = pair(true).await;
    let mut capture = FakeCapture::attach(&a);
    take_control(&a, &b).await;
    capture.key(SHIFT, true);
    recorder
        .wait_for("held", |_| recorder.actions().len() == 1)
        .await;
    let mut eb = b.subscribe();
    a.shutdown().await;
    assert!(!a.suppression().active());
    // Stop or the session close, whichever b reads first, ends it.
    wait_for(&mut eb, "b ended", is_control_ended(a.id())).await;
    assert_eq!(recorder.actions(), [key(SHIFT, true), key(SHIFT, false)]);
    b.shutdown().await;

    // Receiver shuts down: it releases before it goes.
    let (a, b, recorder) = pair(true).await;
    let mut capture = FakeCapture::attach(&a);
    take_control(&a, &b).await;
    capture.button(Button::Middle, true);
    recorder
        .wait_for("held", |_| recorder.actions().len() == 1)
        .await;
    let mut ea = a.subscribe();
    b.shutdown().await;
    assert_eq!(
        recorder.actions(),
        [button(Button::Middle, true), button(Button::Middle, false)]
    );
    wait_for(&mut ea, "a ended", is_control_ended(b.id())).await;
    assert_local(&a);
    a.shutdown().await;
}

#[tokio::test]
async fn hotkey_ends_control_on_either_side() {
    // On the controller: suppression is off before the core even hears.
    let (a, b, recorder) = pair(true).await;
    let mut capture = FakeCapture::attach(&a);
    take_control(&a, &b).await;
    let (mut ea, mut eb) = (a.subscribe(), b.subscribe());
    capture.hotkey();
    assert!(!a.suppression().active());
    let ended = wait_for(&mut ea, "a ended", is_control_ended(b.id())).await;
    assert_eq!(ended_reason(&ended), "emergency hotkey");
    wait_for(&mut eb, "b ended", is_control_ended(a.id())).await;
    // Whatever modifiers were forwarded before the episode ended (the
    // latched lease can end it before the core forwards them) were released
    // on b, which releases before it reports the end.
    let actions = recorder.actions();
    for usage in [0xe0, 0xe1, 0xe2] {
        let count = |down| actions.iter().filter(|e| **e == key(usage, down)).count();
        assert_eq!(count(true), count(false), "{usage:#x} stuck: {actions:?}");
    }
    assert_local(&a);

    // On a controlled node running capture: it ends being controlled.
    let mut b_capture = FakeCapture::attach(&b);
    take_control(&a, &b).await;
    let (mut ea, mut eb) = (a.subscribe(), b.subscribe());
    b_capture.hotkey();
    let ended = wait_for(&mut eb, "b ended", is_control_ended(a.id())).await;
    assert_eq!(ended_reason(&ended), "emergency hotkey");
    let ended = wait_for(&mut ea, "a ended", is_control_ended(b.id())).await;
    assert_eq!(ended_reason(&ended), "revoked by peer: emergency hotkey");
    assert_local(&a);
    assert_local(&b);
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn edge_crossing_round_trip() {
    let (a, b, recorder) = pair(true).await;
    a.place(b.id(), Some(Side::Right)).unwrap();
    assert_eq!(a.peers()[0].placement, Some(Side::Right));
    let mut capture = FakeCapture::attach(&a);
    let (mut ea, mut eb) = (a.subscribe(), b.subscribe());
    assert!(!capture.motion(1000, 300), "inside: nothing");
    capture.motion(1919, 300);
    wait_for(&mut ea, "a controlling", is_control_started(b.id())).await;
    wait_for(&mut eb, "b controlled", is_control_started(a.id())).await;
    // Proportional entry on b's left edge.
    recorder
        .wait_for("entry", |e| {
            e.contains(&InjectEvent::MoveTo { x: 0, y: 300 })
        })
        .await;
    // Moving left past b's left edge returns to a's right edge.
    capture.motion(950, 540);
    let ended = wait_for(&mut ea, "a returned", is_control_ended(b.id())).await;
    assert_eq!(ended_reason(&ended), "returned");
    assert_eq!(
        capture.warps.lock().unwrap().as_slice(),
        &[(960, 540), (1919, 300)],
        "parked, then warped back to the crossing point"
    );
    wait_for(&mut eb, "b ended", is_control_ended(a.id())).await;
    assert_local(&a);
    assert_eq!(a.peers()[0].placement, Some(Side::Right));
    a.place(b.id(), None).unwrap();
    assert_eq!(a.peers()[0].placement, None);
    a.shutdown().await;
    b.shutdown().await;
}

/// A raw client that `b` lets control it: datagrams from another episode
/// and stale sequence numbers are dropped; a stream not starting with Open
/// closes the connection.
#[tokio::test]
async fn pointer_datagrams_are_validated() {
    let raw_id = wsf_core::Identity::generate().unwrap();
    let (b_home, _) = new_home("rcv");
    let (b, recorder) = start_kvm(b_home, "rcv", true, &[raw_id.id()], &[]).await;
    b.set_allow(raw_id.id(), Capability::Control, true).unwrap();
    let raw = raw_endpoint();
    let (conn, _control_send, _control_recv, _) =
        raw_session(&raw, &raw_id, b.local_addr()).await.unwrap();
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    write_frame(&mut send, &InputFrame::Open { episode: 7 })
        .await
        .unwrap();
    let reply: InputReply = read_frame(&mut recv).await.unwrap();
    assert_eq!(reply, InputReply::Accepted);
    let send = input_writer(send);
    let datagram = |episode, seq, x| {
        let d = Datagram::Pointer {
            episode,
            seq,
            x,
            y: 10,
        };
        conn.send_datagram(postcard::to_stdvec(&d).unwrap().into())
            .unwrap();
    };
    datagram(7, 5, 100);
    recorder
        .wait_for("first move", |e| {
            e == [InjectEvent::MoveTo { x: 100, y: 10 }]
        })
        .await;
    datagram(6, 9, 200); // other episode
    datagram(7, 4, 300); // stale
    datagram(7, 5, 400); // duplicate
    conn.send_datagram(vec![9, 9, 9].into()).unwrap(); // garbage
    datagram(7, 6, 5000); // newer, clamped to the screen
    recorder
        .wait_for("clamped move", |e| {
            e.last() == Some(&InjectEvent::MoveTo { x: 1919, y: 10 })
        })
        .await;
    assert_eq!(recorder.events().len(), 2, "{:?}", recorder.events());
    // Keys outside the table are ignored; stray releases are dropped.
    for (usage, down) in [(0x7f, true), (A_KEY, false), (SHIFT, true)] {
        send.send(InputFrame::Key { usage, down }).unwrap();
    }
    recorder
        .wait_for("shift", |e| e.last() == Some(&key(SHIFT, true)))
        .await;
    assert_eq!(recorder.events().len(), 3);

    // A second input stream that does not start with Open is a protocol
    // error; b releases Shift as the connection goes.
    let (mut bad, _bad_recv) = conn.open_bi().await.unwrap();
    write_frame(&mut bad, &InputFrame::Keepalive).await.unwrap();
    match timeout(WAIT, conn.closed()).await.unwrap() {
        quinn::ConnectionError::ApplicationClosed(c) => {
            assert_eq!(c.error_code, close::PROTOCOL_ERROR)
        }
        other => panic!("unexpected close: {other:?}"),
    }
    recorder
        .wait_for("released", |e| e.last() == Some(&key(SHIFT, false)))
        .await;
    b.shutdown().await;
}

/// Writes frames to an input stream and sends keepalives like a controller.
fn input_writer(mut send: quinn::SendStream) -> tokio::sync::mpsc::UnboundedSender<InputFrame> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        loop {
            let frame = tokio::select! {
                frame = rx.recv() => match frame {
                    Some(frame) => frame,
                    None => break,
                },
                _ = tick.tick() => InputFrame::Keepalive,
            };
            if write_frame(&mut send, &frame).await.is_err() {
                break;
            }
        }
    });
    tx
}

/// A rejection carries its reason on the wire and changes nothing.
#[tokio::test]
async fn rejection_reason_reaches_a_raw_client() {
    let raw_id = wsf_core::Identity::generate().unwrap();
    let (b_home, _) = new_home("rcv");
    let (b, _) = start_kvm(b_home, "rcv", true, &[raw_id.id()], &[]).await;
    let raw = raw_endpoint();
    let (conn, _s, _r, _) = raw_session(&raw, &raw_id, b.local_addr()).await.unwrap();
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    write_frame(&mut send, &InputFrame::Open { episode: 1 })
        .await
        .unwrap();
    let reply: InputReply = read_frame(&mut recv).await.unwrap();
    assert_eq!(
        reply,
        InputReply::Rejected {
            reason: RejectReason::NotAllowed
        }
    );
    assert_eq!(b.ownership(), Ownership::Local);
    b.shutdown().await;
}

/// The emergency hotkey holds even when its report never reaches the core
/// (queue full): the hook trips the lease, the next keepalive tick cannot
/// renew it and ends the episode. A new episode unlatches it.
#[tokio::test]
async fn tripped_lease_ends_control_without_the_hotkey_report() {
    let (a, b, recorder) = pair(true).await;
    let mut capture = FakeCapture::attach(&a);
    take_control(&a, &b).await;
    capture.key(SHIFT, true);
    recorder
        .wait_for("held", |_| recorder.actions().len() == 1)
        .await;
    let (mut ea, mut eb) = (a.subscribe(), b.subscribe());
    // What the hook does on Ctrl+Alt+Shift+F12, without the report.
    a.suppression().trip();
    let started = Instant::now();
    let ended = wait_for(&mut ea, "a ended", is_control_ended(b.id())).await;
    assert_eq!(ended_reason(&ended), "emergency hotkey");
    let t = timeouts();
    assert!(
        started.elapsed() < t.input_keepalive * 3,
        "ended after {:?}",
        started.elapsed()
    );
    assert_local(&a);
    wait_for(&mut eb, "b ended", is_control_ended(a.id())).await;
    assert_eq!(recorder.actions(), [key(SHIFT, true), key(SHIFT, false)]);
    // Starting a new episode is a new decision: suppression works again.
    take_control(&a, &b).await;
    a.shutdown().await;
    b.shutdown().await;
}

/// Production pairing: both nodes dial each other afterwards, so duplicate
/// sessions race and one is closed. Screens must reach the surviving
/// session, survive the loser ending, and control must run on the survivor.
#[tokio::test]
async fn control_works_after_the_duplicate_session_race() {
    // A short handshake timeout bounds the fallback close of a loser.
    let t = wsf_core::Timeouts {
        handshake: Duration::from_millis(800),
        ..timeouts()
    };
    let (a_home, _) = new_home("ctl");
    let (b_home, _) = new_home("rcv");
    let (a, _) = start_kvm_with(a_home, "ctl", false, &[], &[], t.clone()).await;
    let (b, recorder) = start_kvm_with(b_home, "rcv", true, &[], &[], t.clone()).await;
    let (mut ea, mut eb) = (a.subscribe(), b.subscribe());
    pair_via(&a, &b, b.local_addr()).await;
    ready(&a, b.id()).await;
    ready(&b, a.id()).await;
    let agree = || {
        let (sa, sb) = (a.peers()[0].session.clone(), b.peers()[0].session.clone());
        matches!((sa, sb), (Some(sa), Some(sb)) if sa.dialed_by_self != sb.dialed_by_self)
    };
    let agreed = timeout(WAIT, async {
        while !agree() {
            tokio::select! {
                _ = ea.recv() => {}
                _ = eb.recv() => {}
            }
        }
    })
    .await;
    assert!(agreed.is_ok(), "sessions did not converge");
    // Not a retry or a flakiness fix: the losing connection is closed by a
    // timer (at most one handshake timeout after the winner registered), and
    // this waits for that timer to have fired.
    tokio::time::sleep(t.handshake * 2).await;
    let events: Vec<NodeEvent> = std::iter::from_fn(|| ea.try_recv().ok())
        .chain(std::iter::from_fn(|| eb.try_recv().ok()))
        .collect();
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, NodeEvent::Disconnected { .. })),
        "the surviving session must not drop: {events:?}"
    );
    assert!(agree(), "the surviving session changed");
    assert_eq!(a.screens().1, vec![(b.id(), vec![screen()])]);
    assert_eq!(b.screens().1, vec![(a.id(), vec![screen()])]);

    b.set_allow(a.id(), Capability::Control, true).unwrap();
    let mut capture = FakeCapture::attach(&a);
    take_control(&a, &b).await;
    capture.key(A_KEY, true);
    capture.key(A_KEY, false);
    capture.motion(980, 540);
    recorder
        .wait_for("input", |e| {
            recorder.actions() == [key(A_KEY, true), key(A_KEY, false)]
                && e.contains(&InjectEvent::MoveTo { x: 980, y: 540 })
        })
        .await;
    let (mut ea, mut eb) = (a.subscribe(), b.subscribe());
    a.stop_control().unwrap();
    let ended = wait_for(&mut eb, "b ended", is_control_ended(a.id())).await;
    assert_eq!(ended_reason(&ended), "stopped by peer");
    let ended = wait_for(&mut ea, "a ended", is_control_ended(b.id())).await;
    assert_eq!(ended_reason(&ended), "stopped");
    assert_local(&a);
    assert_local(&b);
    a.shutdown().await;
    b.shutdown().await;
}
