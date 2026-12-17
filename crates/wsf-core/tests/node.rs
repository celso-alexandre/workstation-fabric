//! Loopback integration tests for pairing, sessions, reconnection and
//! revocation. Everything binds 127.0.0.1.

mod support;

use std::sync::Arc;
use std::time::Duration;

use support::*;
use tokio::time::timeout;
use wsf_core::protocol::{
    ALPN_PAIR, ALPN_SESSION, PairCommit, PairHello, PairNonce, PairReveal, close, read_frame,
    write_frame,
};
use wsf_core::{Error, Identity, Node, NodeEvent, PlatformInfo, TrustStore, tls};

#[tokio::test]
async fn pairing_success_connects_both_sides() {
    let (a_home, b_home) = (temp_home("alpha"), temp_home("beta"));
    let a = start_at(a_home.clone(), localhost(), "alpha").await;
    let b = start_at(b_home.clone(), localhost(), "beta").await;
    let (mut ea, mut eb) = (a.subscribe(), b.subscribe());

    let (code_a, code_b) = pair_via(&a, &b, b.local_addr()).await;
    assert_eq!(code_a, code_b);
    assert_eq!(code_a.len(), 7, "format `123 456`: {code_a}");

    // Both trust stores, on disk, contain the other side.
    for (home, other) in [(&a_home, &b), (&b_home, &a)] {
        let store = TrustStore::load(home).unwrap();
        let stored: Vec<_> = store.peers().iter().map(|p| p.id).collect();
        assert_eq!(stored, vec![other.id()]);
    }
    wait_for(
        &mut ea,
        "a paired",
        |e| matches!(e, NodeEvent::Paired { name, .. } if name == "beta"),
    )
    .await;
    wait_for(&mut ea, "a connected", is_connected(b.id())).await;
    wait_for(&mut eb, "b connected", is_connected(a.id())).await;

    let status = &a.peers()[0];
    assert_eq!(status.peer.name, "beta");
    let session = status.session.as_ref().expect("a has a session");
    assert_eq!(session.platform, PlatformInfo::detect());
    assert_eq!(session.addr, b.local_addr());
    assert_eq!(b.peers()[0].peer.name, "alpha");

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn pairing_rejected_by_either_side_stores_nothing() {
    for reject_on_initiator in [true, false] {
        let a = start("alpha").await;
        let b = start("beta").await;
        let (pa, pb) = tokio::join!(a.pair_with(b.local_addr()), b.accept_pairing(WAIT));
        let (pa, pb) = (pa.unwrap(), pb.unwrap());
        assert_eq!(pa.code(), pb.code());
        let (ra, rb) = tokio::join!(
            pa.decide(!reject_on_initiator),
            pb.decide(reject_on_initiator)
        );
        assert!(matches!(ra, Err(Error::PairingRejected)), "{ra:?}");
        assert!(matches!(rb, Err(Error::PairingRejected)), "{rb:?}");
        assert!(a.peers().is_empty());
        assert!(b.peers().is_empty());
        a.shutdown().await;
        b.shutdown().await;
    }
}

#[tokio::test]
async fn pairing_without_window_is_refused() {
    let a = start("alpha").await;
    let b = start("beta").await;
    let err = a.pair_with(b.local_addr()).await.unwrap_err();
    assert!(matches!(err, Error::PairingClosed), "{err:?}");
    assert!(b.peers().is_empty());
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn window_admits_one_concurrent_attempt() {
    let a = start("alpha").await;
    let b = start("beta").await;
    let c = start("gamma").await;
    let (pa, pb) = tokio::join!(a.pair_with(b.local_addr()), b.accept_pairing(WAIT));
    let (pa, pb) = (pa.unwrap(), pb.unwrap());
    // B's window is held by A's attempt.
    let err = c.pair_with(b.local_addr()).await.unwrap_err();
    assert!(matches!(err, Error::PairingClosed), "{err:?}");
    let (ra, rb) = tokio::join!(pa.decide(true), pb.decide(true));
    ra.unwrap();
    rb.unwrap();
    // The window closed with the attempt.
    let err = c.pair_with(b.local_addr()).await.unwrap_err();
    assert!(matches!(err, Error::PairingClosed), "{err:?}");
    for n in [a, b, c] {
        n.shutdown().await;
    }
}

#[tokio::test]
async fn aborted_attempt_closes_window() {
    let b = start("beta").await;
    let c = start("gamma").await;
    let mut eb = b.subscribe();
    let raw = raw_endpoint();
    let raw_id = Identity::generate().unwrap();

    let attacker = async {
        let conn = raw_connect(&raw, &raw_id, ALPN_PAIR, b.local_addr())
            .await
            .unwrap();
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        let hello = PairHello {
            protocol_minor: 0,
            device_name: "raw".into(),
            platform: PlatformInfo::detect(),
        };
        write_frame(&mut send, &hello).await.unwrap();
        let _: PairCommit = read_frame(&mut recv).await.unwrap();
        write_frame(&mut send, &PairNonce { ni: [1; 32] })
            .await
            .unwrap();
        let _: PairReveal = read_frame(&mut recv).await.unwrap();
        // Saw the reveal, now walks away.
        conn.close(close::DONE, b"");
    };
    let (pending, ()) = tokio::join!(b.accept_pairing(WAIT), attacker);
    let result = pending.unwrap().decide(true).await;
    assert!(result.is_err(), "{result:?}");
    wait_for(&mut eb, "window closed", |e| {
        *e == NodeEvent::PairingWindow { open: false }
    })
    .await;

    let err = c.pair_with(b.local_addr()).await.unwrap_err();
    assert!(matches!(err, Error::PairingClosed), "{err:?}");
    assert!(b.peers().is_empty());
    b.shutdown().await;
    c.shutdown().await;
}

#[tokio::test]
async fn unpaired_device_is_unauthorized() {
    let a = start("alpha").await;
    let mut ea = a.subscribe();
    let raw = raw_endpoint();
    let stranger = Identity::generate().unwrap();
    let err = raw_session(&raw, &stranger, a.local_addr())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Unauthorized), "{err:?}");
    assert!(a.peers().is_empty());
    assert!(ea.try_recv().is_err(), "no event for an unpaired device");
    a.shutdown().await;
}

#[tokio::test]
async fn ping_returns_rtts() {
    let a = start("alpha").await;
    let b = start("beta").await;
    pair_and_connect(&a, &b).await;
    let rtts = a.ping(b.id(), 5).await.unwrap();
    assert_eq!(rtts.len(), 5);
    assert!(rtts.iter().all(|d| *d < Duration::from_secs(1)), "{rtts:?}");
    assert_eq!(b.ping(a.id(), 1).await.unwrap().len(), 1);
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn unpair_disconnects_both_sides_and_blocks_reconnection() {
    let a_home = temp_home("alpha");
    let a = start_at(a_home.clone(), localhost(), "alpha").await;
    let b = start("beta").await;
    pair_and_connect(&a, &b).await;
    let (mut ea, mut eb) = (a.subscribe(), b.subscribe());

    a.unpair(b.id()).await.unwrap();
    wait_for(&mut ea, "a unpaired", |e| {
        matches!(e, NodeEvent::Unpaired { by_peer: false, .. })
    })
    .await;
    wait_for(&mut ea, "a disconnected", is_disconnected(b.id())).await;
    wait_for(&mut eb, "b unpaired by peer", |e| {
        matches!(e, NodeEvent::Unpaired { by_peer: true, .. })
    })
    .await;
    wait_for(&mut eb, "b disconnected", is_disconnected(a.id())).await;
    assert!(a.peers().is_empty());
    assert!(b.peers().is_empty());

    assert!(matches!(
        a.ping(b.id(), 1).await,
        Err(Error::NotConnected(_))
    ));

    // B removed A on the Goodbye: A's real identity passes the handshake
    // but fails authorization.
    a.shutdown().await;
    drop(a);
    let identity = Identity::load_or_create(&a_home).unwrap();
    let raw = raw_endpoint();
    let err = raw_session(&raw, &identity, b.local_addr())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Unauthorized), "{err:?}");
    b.shutdown().await;
}

#[tokio::test]
async fn revoking_side_refuses_peer() {
    let a_home = temp_home("alpha");
    let a = start_at(a_home.clone(), localhost(), "alpha").await;
    let b = start("beta").await;
    pair_and_connect(&a, &b).await;
    let mut eb = b.subscribe();
    b.unpair(a.id()).await.unwrap();
    wait_for(&mut eb, "b disconnected", is_disconnected(a.id())).await;
    // A presents its real identity: the handshake succeeds, authorization
    // does not.
    a.shutdown().await;
    drop(a);
    let identity = Identity::load_or_create(&a_home).unwrap();
    let raw = raw_endpoint();
    let err = raw_session(&raw, &identity, b.local_addr())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Unauthorized), "{err:?}");
    b.shutdown().await;
}

#[tokio::test]
async fn restart_reconnects_automatically() {
    let a = start("alpha").await;
    let b_home = temp_home("beta");
    let b = start_at(b_home.clone(), localhost(), "beta").await;
    pair_and_connect(&a, &b).await;
    let (b_id, b_addr) = (b.id(), b.local_addr());
    let mut ea = a.subscribe();

    b.shutdown().await;
    drop(b);
    wait_for(&mut ea, "a disconnected", is_disconnected(b_id)).await;

    let b = start_at(b_home, b_addr, "beta").await;
    assert_eq!(b.id(), b_id, "identity survives restart");
    wait_for(&mut ea, "a reconnected", is_connected(b_id)).await;
    assert_eq!(a.ping(b_id, 1).await.unwrap().len(), 1);
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn crash_restart_reconnects() {
    let a = start("alpha").await;
    let b_home = temp_home("beta");
    // B runs on its own runtime so it can be killed without any goodbye or
    // close frame, like a crashed process.
    let cfg = config(b_home.clone(), localhost(), "beta");
    let (b, b_runtime) = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let node = rt.block_on(Node::start(cfg)).unwrap();
        (node, rt)
    })
    .join()
    .unwrap();
    pair_and_connect(&a, &b).await;
    let (b_id, b_addr) = (b.id(), b.local_addr());

    // Stop B's runtime without running any more of its tasks, then drop the
    // node: nothing is sent, the socket and home lock are released.
    tokio::task::spawn_blocking(move || {
        b_runtime.shutdown_timeout(Duration::from_secs(5));
        drop(b);
    })
    .await
    .unwrap();

    // A still holds the stale session to the dead B. Only a session that
    // started after the restart counts.
    let mut ea = a.subscribe();
    let restarted = std::time::SystemTime::now();
    let b = start_at(b_home, b_addr, "beta").await;
    let t = timeouts();
    let bound = t.idle + t.backoff_max + t.handshake * 2;
    let event = timeout(bound + Duration::from_secs(3), async {
        loop {
            let fresh = a.peers()[0]
                .session
                .as_ref()
                .is_some_and(|s| s.since >= restarted);
            if fresh {
                return;
            }
            let _ = ea.recv().await;
        }
    })
    .await;
    assert!(
        event.is_ok(),
        "A did not reconnect to the restarted B in time"
    );
    assert_eq!(a.ping(b_id, 1).await.unwrap().len(), 1);
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn simultaneous_dialing_converges_to_one_session() {
    for _ in 0..3 {
        let a = start("alpha").await;
        let b = start("beta").await;
        // After pairing both nodes dial each other at once.
        let (mut ea, mut eb) = (a.subscribe(), b.subscribe());
        pair_via(&a, &b, b.local_addr()).await;
        wait_for(&mut ea, "a connected", is_connected(b.id())).await;
        wait_for(&mut eb, "b connected", is_connected(a.id())).await;

        // Both sides must agree on which session they kept: exactly one, seen
        // as dialed by us on one side and by the peer on the other.
        let agreed = timeout(WAIT, async {
            loop {
                let sa = a.peers()[0].session.clone();
                let sb = b.peers()[0].session.clone();
                if let (Some(sa), Some(sb)) = (sa, sb)
                    && sa.dialed_by_self != sb.dialed_by_self
                    && a.ping(b.id(), 1).await.is_ok()
                {
                    return;
                }
                let _ = timeout(Duration::from_millis(500), ea.recv()).await;
            }
        })
        .await;
        assert!(agreed.is_ok(), "sessions did not converge");
        a.shutdown().await;
        b.shutdown().await;
    }
}

#[tokio::test]
async fn malformed_frame_closes_with_protocol_error() {
    let a_home = temp_home("alpha");
    let raw_id = Identity::generate().unwrap();
    trust(&a_home, raw_id.id());
    let a = start_at(a_home, localhost(), "alpha").await;
    let b = start("beta").await;
    pair_and_connect(&a, &b).await;

    let raw = raw_endpoint();
    let (conn, mut send, _recv, reply) = raw_session(&raw, &raw_id, a.local_addr()).await.unwrap();
    assert_eq!(reply.device_name, "alpha");
    // Valid length, undecodable payload.
    send.write_all(&[0, 0, 0, 2, 0xff, 0xff]).await.unwrap();
    let reason = timeout(WAIT, conn.closed()).await.unwrap();
    match reason {
        quinn::ConnectionError::ApplicationClosed(c) => {
            assert_eq!(c.error_code, close::PROTOCOL_ERROR)
        }
        other => panic!("unexpected close: {other:?}"),
    }
    // A keeps serving its real peer.
    assert_eq!(a.ping(b.id(), 1).await.unwrap().len(), 1);
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn oversized_frame_closes_with_protocol_error() {
    let a_home = temp_home("alpha");
    let raw_id = Identity::generate().unwrap();
    trust(&a_home, raw_id.id());
    let a = start_at(a_home, localhost(), "alpha").await;
    let raw = raw_endpoint();
    let (conn, mut send, _recv, _) = raw_session(&raw, &raw_id, a.local_addr()).await.unwrap();
    send.write_all(&u32::MAX.to_be_bytes()).await.unwrap();
    match timeout(WAIT, conn.closed()).await.unwrap() {
        quinn::ConnectionError::ApplicationClosed(c) => {
            assert_eq!(c.error_code, close::PROTOCOL_ERROR)
        }
        other => panic!("unexpected close: {other:?}"),
    }
    a.shutdown().await;
}

#[tokio::test]
async fn incompatible_major_fails_handshake() {
    let a = start("alpha").await;
    let b = start("beta").await;
    pair_and_connect(&a, &b).await;
    let raw = raw_endpoint();
    let id = Identity::generate().unwrap();
    let err = raw_connect(&raw, &id, b"wsf/2", a.local_addr())
        .await
        .unwrap_err();
    assert!(matches!(Error::from(err), Error::IncompatibleVersion));
    assert_eq!(a.ping(b.id(), 1).await.unwrap().len(), 1);
    a.shutdown().await;
    b.shutdown().await;
}

/// A client that presents a paired device's certificate but signs with
/// another key must fail the TLS handshake, on both ALPNs.
#[tokio::test]
async fn stolen_certificate_fails_handshake() {
    let a_home = temp_home("alpha");
    let victim = Identity::generate().unwrap();
    trust(&a_home, victim.id());
    let a = start_at(a_home, localhost(), "alpha").await;
    let mut ea = a.subscribe();
    let thief_key = Identity::generate().unwrap().key_der();
    let provider = tls::provider();
    let signing_key = provider.key_provider.load_private_key(thief_key).unwrap();
    let certified = rustls::sign::CertifiedKey::new(vec![victim.cert().clone()], signing_key);
    assert!(
        certified.keys_match().is_err(),
        "certificate and key must not match"
    );
    let raw = raw_endpoint();

    // Pairing window open: the failed handshake must not consume it.
    let window = a.accept_pairing(WAIT);
    tokio::pin!(window);
    for alpn in [ALPN_SESSION, ALPN_PAIR] {
        let tls_config = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(tls::SignatureVerifier::default()))
            .with_client_cert_resolver(Arc::new(rustls::sign::SingleCertAndKey::from(
                certified.clone(),
            )));
        let config = tls::client_config_from(tls_config, alpn, transport()).unwrap();
        let attempt = async {
            match raw
                .connect_with(config, a.local_addr(), tls::SERVER_NAME)
                .unwrap()
                .await
            {
                Err(e) => e,
                Ok(conn) => conn.closed().await,
            }
        };
        let err = tokio::select! {
            e = attempt => e,
            r = &mut window => panic!("pairing window resolved: {r:?}"),
        };
        assert!(
            matches!(err, quinn::ConnectionError::ConnectionClosed(_)),
            "expected a TLS failure, got {err:?}"
        );
    }
    assert!(a.peers()[0].session.is_none());
    assert!(
        !std::iter::from_fn(|| ea.try_recv().ok())
            .any(|e| matches!(e, NodeEvent::Connected { .. })),
        "no session may be established"
    );
    // The window is still open for a legitimate device.
    let c = start("gamma").await;
    let (pc, pa) = tokio::join!(c.pair_with(a.local_addr()), &mut window);
    let (pc, pa) = (pc.unwrap(), pa.unwrap());
    let (rc, ra) = tokio::join!(pc.decide(true), pa.decide(true));
    rc.unwrap();
    ra.unwrap();
    a.shutdown().await;
    c.shutdown().await;
}

#[tokio::test]
async fn netsim_packet_loss_keeps_session() {
    let a = start("alpha").await;
    let b = start("beta").await;
    let sim = NetSim::start(b.local_addr()).await;
    let (mut ea, mut eb) = (a.subscribe(), b.subscribe());
    pair_via(&a, &b, sim.addr).await;
    wait_for(&mut ea, "a connected", is_connected(b.id())).await;
    wait_for(&mut eb, "b connected", is_connected(a.id())).await;

    sim.set_loss(10);
    let rtts = a.ping(b.id(), 20).await.unwrap();
    assert_eq!(rtts.len(), 20);
    assert!(a.peers()[0].session.is_some());
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test]
async fn netsim_blackhole_disconnects_then_recovers() {
    let a = start("alpha").await;
    let b = start("beta").await;
    let sim = NetSim::start(b.local_addr()).await;
    let (mut ea, mut eb) = (a.subscribe(), b.subscribe());
    pair_via(&a, &b, sim.addr).await;
    wait_for(&mut ea, "a connected", is_connected(b.id())).await;
    wait_for(&mut eb, "b connected", is_connected(a.id())).await;
    let t = timeouts();

    sim.set_blackhole(true);
    let started = tokio::time::Instant::now();
    wait_for(&mut ea, "a disconnected", is_disconnected(b.id())).await;
    wait_for(&mut eb, "b disconnected", is_disconnected(a.id())).await;
    assert!(
        started.elapsed() < t.idle + Duration::from_secs(2),
        "loss detected after {:?}",
        started.elapsed()
    );

    sim.set_blackhole(false);
    let restored = tokio::time::Instant::now();
    wait_for(&mut ea, "a reconnected", is_connected(b.id())).await;
    wait_for(&mut eb, "b reconnected", is_connected(a.id())).await;
    assert!(
        restored.elapsed() < t.backoff_max + t.handshake + Duration::from_secs(2),
        "reconnected after {:?}",
        restored.elapsed()
    );
    a.shutdown().await;
    b.shutdown().await;
}

/// Needs multicast on a real interface and triggers firewall prompts on
/// Windows, so it only runs with `--ignored`.
#[tokio::test]
#[ignore = "needs multicast; run manually"]
async fn mdns_discovery_finds_peer() {
    let mut ca = config(temp_home("alpha"), "0.0.0.0:0".parse().unwrap(), "alpha");
    ca.discovery = true;
    let mut cb = config(temp_home("beta"), "0.0.0.0:0".parse().unwrap(), "beta");
    cb.discovery = true;
    let a = Node::start(ca).await.unwrap();
    let b = Node::start(cb).await.unwrap();
    let mut ea = a.subscribe();
    wait_for(
        &mut ea,
        "b discovered",
        |e| matches!(e, NodeEvent::Discovered(d) if d.id == b.id() && d.name == "beta"),
    )
    .await;
    let found = wsf_core::discovery::browse(Duration::from_secs(3)).unwrap();
    assert!(found.iter().any(|d| d.id == a.id()));
    a.shutdown().await;
    b.shutdown().await;
}

/// A dial that is cancelled at once closes its connection with the first
/// packet. quinn keeps such a connection until the idle timeout; shutting down
/// must not wait for that.
#[tokio::test]
async fn shutdown_does_not_wait_for_cancelled_dials() {
    let (home, _) = new_home("cancelled");
    let mut cfg = config(home, localhost(), "cancelled");
    cfg.timeouts.idle = Duration::from_secs(30);
    let node = Node::start(cfg).await.unwrap();
    let stranger = Identity::generate().unwrap();
    let raw = raw_endpoint();
    for _ in 0..20 {
        let client = tls::client_config(&stranger, ALPN_SESSION, transport()).unwrap();
        let dial = raw.connect_with(client, node.local_addr(), tls::SERVER_NAME);
        drop(dial.unwrap());
        // A full handshake behind it, so that the node has seen the first.
        let conn = raw_connect(&raw, &stranger, ALPN_SESSION, node.local_addr()).await;
        conn.unwrap().closed().await;
    }
    let stopped = tokio::time::timeout(Duration::from_secs(5), node.shutdown()).await;
    assert!(stopped.is_ok(), "still waiting for a connection");
}
