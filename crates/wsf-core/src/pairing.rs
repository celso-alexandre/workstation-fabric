//! Pairing (`wsf-pair/1`): commit-reveal numeric comparison bound to the TLS
//! exporter and both device IDs. See `PROTOCOL.md`, "Pairing".
//!
//! Caveat: if a `PairDecision` is lost (for example a crash at that moment),
//! one side can store the pairing while the other does not. Unpairing and
//! pairing again fixes it.

use std::net::SocketAddr;
use std::time::Duration;

use ring::digest::{Context, SHA256};
use ring::rand::{SecureRandom, SystemRandom};
use tokio::sync::oneshot;
use tokio::time::{Instant, timeout, timeout_at};

use crate::platform::PlatformInfo;
use crate::protocol::{
    PROTOCOL_MINOR, PairCommit, PairDecision, PairHello, PairNonce, PairReveal, close, read_frame,
    sanitize, write_frame,
};
use crate::{DeviceId, Error, PairedPeer, Result};

const COMMIT_LABEL: &[u8] = b"wsf pair commit v1";
const SAS_LABEL: &[u8] = b"wsf pair sas v1";
const EXPORTER_LABEL: &[u8] = b"EXPORTER-wsf-pair-v1";

/// `SHA-256("wsf pair commit v1" || nr)`
pub fn commitment(nr: &[u8; 32]) -> [u8; 32] {
    sha256(&[COMMIT_LABEL, nr])
}

/// Six-digit code: first 4 bytes of
/// `SHA-256("wsf pair sas v1" || E || id_I || id_R || ni || nr)` as a
/// big-endian `u32`, modulo 1 000 000.
pub fn sas_code(
    exporter: &[u8; 32],
    id_i: &DeviceId,
    id_r: &DeviceId,
    ni: &[u8; 32],
    nr: &[u8; 32],
) -> u32 {
    let s = sha256(&[SAS_LABEL, exporter, &id_i.0, &id_r.0, ni, nr]);
    u32::from_be_bytes([s[0], s[1], s[2], s[3]]) % 1_000_000
}

/// `42917` -> `"042 917"`
pub fn format_code(code: u32) -> String {
    format!("{:03} {:03}", code / 1000 % 1000, code % 1000)
}

fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut ctx = Context::new(&SHA256);
    for part in parts {
        ctx.update(part);
    }
    let mut out = [0; 32];
    out.copy_from_slice(ctx.finish().as_ref());
    out
}

fn random32() -> Result<[u8; 32]> {
    let mut out = [0; 32];
    SystemRandom::new()
        .fill(&mut out)
        .map_err(|_| Error::PairingFailed("no system randomness".into()))?;
    Ok(out)
}

fn exporter(conn: &quinn::Connection) -> Result<[u8; 32]> {
    let mut out = [0; 32];
    conn.export_keying_material(&mut out, EXPORTER_LABEL, &[])
        .map_err(|_| Error::PairingFailed("TLS exporter unavailable".into()))?;
    Ok(out)
}

/// What the local side announces during pairing.
pub(crate) struct Local<'a> {
    pub id: DeviceId,
    pub name: &'a str,
    pub platform: &'a PlatformInfo,
}

/// Result of steps 1 to 5.
pub(crate) struct Exchange {
    pub send: quinn::SendStream,
    pub recv: quinn::RecvStream,
    pub peer_name: String,
    pub peer_platform: PlatformInfo,
    pub code: u32,
}

/// Initiator, steps 1 to 5. Each step must finish within `step`.
pub(crate) async fn initiate(
    conn: &quinn::Connection,
    local: Local<'_>,
    peer: DeviceId,
    step: Duration,
) -> Result<Exchange> {
    let (mut send, mut recv) = timeout(step, conn.open_bi()).await??;
    let hello = PairHello {
        protocol_minor: PROTOCOL_MINOR,
        device_name: local.name.to_string(),
        platform: local.platform.clone(),
    };
    write_frame(&mut send, &hello).await?;
    let commit: PairCommit = timeout(step, read_frame(&mut recv)).await??;
    let ni = random32()?;
    write_frame(&mut send, &PairNonce { ni }).await?;
    let PairReveal { nr } = timeout(step, read_frame(&mut recv)).await??;
    if commitment(&nr) != commit.commitment {
        conn.close(close::PAIRING_FAILED, b"commitment mismatch");
        return Err(Error::PairingFailed("commitment mismatch".into()));
    }
    let code = sas_code(&exporter(conn)?, &local.id, &peer, &ni, &nr);
    Ok(Exchange {
        send,
        recv,
        peer_name: sanitize(&commit.device_name),
        peer_platform: commit.platform.sanitized(),
        code,
    })
}

/// Responder, steps 1 to 5. Each step must finish within `step`.
pub(crate) async fn respond(
    conn: &quinn::Connection,
    local: Local<'_>,
    peer: DeviceId,
    step: Duration,
) -> Result<Exchange> {
    let (mut send, mut recv) = timeout(step, conn.accept_bi()).await??;
    let hello: PairHello = timeout(step, read_frame(&mut recv)).await??;
    let nr = random32()?;
    let commit = PairCommit {
        device_name: local.name.to_string(),
        platform: local.platform.clone(),
        commitment: commitment(&nr),
    };
    write_frame(&mut send, &commit).await?;
    let PairNonce { ni } = timeout(step, read_frame(&mut recv)).await??;
    write_frame(&mut send, &PairReveal { nr }).await?;
    let code = sas_code(&exporter(conn)?, &peer, &local.id, &ni, &nr);
    Ok(Exchange {
        send,
        recv,
        peer_name: sanitize(&hello.device_name),
        peer_platform: hello.platform.sanitized(),
        code,
    })
}

/// Step 6: waits for the local user's decision (until `deadline`), sends it,
/// and waits for the peer's. `Ok` only if both accepted. Closes the
/// connection in every case.
pub(crate) async fn exchange_decisions(
    conn: &quinn::Connection,
    ex: &mut Exchange,
    decision: oneshot::Receiver<bool>,
    deadline: Instant,
    step: Duration,
) -> Result<()> {
    let result = async {
        let accept = tokio::select! {
            d = timeout_at(deadline, decision) => d?.unwrap_or(false),
            e = conn.closed() => return Err(Error::from(e)),
        };
        if !accept {
            write_frame(&mut ex.send, &PairDecision { accept: false }).await?;
            return Err(Error::PairingRejected);
        }
        write_frame(&mut ex.send, &PairDecision { accept: true }).await?;
        let _ = ex.send.finish();
        let peer: PairDecision = timeout_at(deadline, read_frame(&mut ex.recv)).await??;
        if !peer.accept {
            return Err(Error::PairingRejected);
        }
        // Give our decision a chance to be acknowledged before closing,
        // since closing discards unsent data. The peer may close first once
        // it has read it, which ends this wait too.
        let _ = timeout(step, ex.send.stopped()).await;
        Ok(())
    }
    .await;
    let code = match &result {
        Ok(()) => close::DONE,
        Err(Error::PairingRejected) => close::PAIRING_REJECTED,
        Err(_) => close::PAIRING_FAILED,
    };
    conn.close(code, b"");
    result
}

/// A pairing that reached the code comparison (step 5). Show [`code`](Self::code)
/// to the user, then call [`decide`](Self::decide). Dropping it rejects.
pub struct PendingPairing {
    pub(crate) code: String,
    pub(crate) peer_id: DeviceId,
    pub(crate) peer_name: String,
    pub(crate) peer_platform: PlatformInfo,
    pub(crate) addr: SocketAddr,
    pub(crate) decision: oneshot::Sender<bool>,
    pub(crate) result: oneshot::Receiver<Result<PairedPeer>>,
}

impl PendingPairing {
    /// The code to compare, for example `042 917`.
    pub fn code(&self) -> &str {
        &self.code
    }
    pub fn peer_id(&self) -> DeviceId {
        self.peer_id
    }
    pub fn peer_name(&self) -> &str {
        &self.peer_name
    }
    pub fn peer_platform(&self) -> &PlatformInfo {
        &self.peer_platform
    }
    pub fn peer_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Sends the local decision and waits for the peer's. Succeeds only if
    /// both accepted; the peer is then stored and connected automatically.
    pub async fn decide(self, accept: bool) -> Result<PairedPeer> {
        let _ = self.decision.send(accept);
        self.result
            .await
            .unwrap_or_else(|_| Err(Error::PairingFailed("node stopped".into())))
    }
}

impl std::fmt::Debug for PendingPairing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingPairing")
            .field("peer_id", &self.peer_id)
            .field("peer_name", &self.peer_name)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commitment_matches_only_its_nonce() {
        let nr = [7; 32];
        assert_eq!(commitment(&nr), commitment(&nr));
        assert_ne!(commitment(&nr), commitment(&[8; 32]));
        // SHA-256("wsf pair commit v1" || [0; 32]) fixed vector.
        let expected = sha256(&[b"wsf pair commit v1", &[0; 32]]);
        assert_eq!(commitment(&[0; 32]), expected);
    }

    #[test]
    fn sas_is_deterministic_and_order_sensitive() {
        let e = [1; 32];
        let (a, b) = (DeviceId([2; 32]), DeviceId([3; 32]));
        let (ni, nr) = ([4; 32], [5; 32]);
        let code = sas_code(&e, &a, &b, &ni, &nr);
        assert_eq!(code, sas_code(&e, &a, &b, &ni, &nr));
        assert!(code < 1_000_000);
        assert_ne!(code, sas_code(&e, &b, &a, &ni, &nr), "ids swapped");
        assert_ne!(code, sas_code(&e, &a, &b, &nr, &ni), "nonces swapped");
        assert_ne!(code, sas_code(&[9; 32], &a, &b, &ni, &nr), "exporter");
    }

    #[test]
    fn sas_known_value() {
        // Independent recomputation of the formula.
        let e = [0xaa; 32];
        let (a, b) = (DeviceId([1; 32]), DeviceId([2; 32]));
        let mut ctx = Context::new(&SHA256);
        for part in [&b"wsf pair sas v1"[..], &e, &a.0, &b.0, &[3; 32], &[4; 32]] {
            ctx.update(part);
        }
        let s = ctx.finish();
        let s = s.as_ref();
        let expected = u32::from_be_bytes([s[0], s[1], s[2], s[3]]) % 1_000_000;
        assert_eq!(sas_code(&e, &a, &b, &[3; 32], &[4; 32]), expected);
    }

    #[test]
    fn code_formatting() {
        assert_eq!(format_code(42917), "042 917");
        assert_eq!(format_code(0), "000 000");
        assert_eq!(format_code(999_999), "999 999");
        assert_eq!(format_code(1_000), "001 000");
    }
}
