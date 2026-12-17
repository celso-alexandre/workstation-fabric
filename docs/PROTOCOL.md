# Wire protocol

Protocol major version 1, minor version 0. This document describes what is
implemented; change it in the same commit as the code.

## Transport

- QUIC (RFC 9000) through `quinn`, over UDP. Default port 47800, configurable.
- One UDP socket per node serves both inbound and outbound connections, so a
  peer's source address is also its listening address.
- The socket binds `[::]` with `IPV6_V6ONLY` off (dual stack) and falls back
  to `0.0.0.0` when IPv6 is unavailable.
- TLS 1.3 with mutual authentication. Only the Ed25519 signature scheme is
  accepted. 0-RTT and session resumption are disabled, so every connection
  is a full handshake with certificates on both sides.
- Cryptography comes from the rustls `ring` provider. Key exchange is X25519,
  P-256 or P-384; there is no post-quantum key exchange (see
  [DECISIONS.md](DECISIONS.md) D12).
- QUIC keep-alive every 2 s, idle timeout 8 s. A silent peer is declared
  disconnected within 8 s.
- A peer may open at most 8 bidirectional streams and no unidirectional
  streams.
- The round-trip estimate before the first measurement is 100 ms (LAN),
  instead of QUIC's 333 ms default for unknown paths.

Later phases add more streams and QUIC datagrams to the same connection
(input on datagrams plus a reliable stream, video on datagrams, audio on
datagrams). Each gets its own stream or datagram tag so a slow video stream
never blocks input.

## Identity

- On first start a node generates an Ed25519 key pair and a self-signed X.509
  certificate (`rcgen`). Both are persisted and never regenerated.
- `DeviceId = SHA-256(certificate DER)`, 32 bytes.
- Text form: lowercase RFC 4648 base32 without padding, 52 characters.
  Commands accept any unique prefix of at least 6 characters.
- Certificate dates, subject and issuer are ignored. Identity is the pinned
  certificate hash, as in Syncthing.

## Application protocols (ALPN)

| ALPN | Purpose |
|---|---|
| `wsf/1` | Authenticated session between paired devices |
| `wsf-pair/1` | Pairing of two unpaired devices |

The major version lives in the ALPN string. A node that does not speak the
peer's major version fails the TLS handshake with `no_application_protocol`,
which the CLI reports as an incompatible version.

## Certificate verification and authorization

The rustls verifiers on both sides accept a single self-signed certificate
and verify the TLS 1.3 `CertificateVerify` signature, which proves possession
of the private key. They do not decide trust.

Authorization runs right after the handshake, before any application data is
read or written:

1. Compute the peer `DeviceId` from the certificate it presented.
2. Session ALPN: the `DeviceId` must be in the trust store. Otherwise close
   with `UNAUTHORIZED`.
3. Session ALPN, dialing side: the `DeviceId` must equal the device we meant
   to reach. Otherwise close with `WRONG_PEER`.
4. Pairing ALPN: accepted only while the local pairing window is open and no
   other pairing attempt holds it. Otherwise close with `PAIRING_CLOSED`.

Work before authentication is bounded: the QUIC handshake must finish within
5 s, the `Hello` exchange within another 5 s, and each pairing step that does
not wait for a user within 10 s. At most 32 incoming connections may be in
that state at once; further ones are refused.

## Framing

Every message on a stream is a 4-byte big-endian length followed by a
`postcard`-encoded payload. Frames larger than 64 KiB, truncated frames and
payloads that fail to decode close the connection with `PROTOCOL_ERROR`.

## Session (`wsf/1`)

The dialer opens the first bidirectional stream (the control stream) and
sends `Hello`. The listener applies the duplicate rule below and, if it keeps
the session, replies with its own `Hello`; otherwise it closes with
`DUPLICATE`. Names and platform strings in `Hello` are untrusted (see
"Untrusted strings").

```rust
struct Hello {
    protocol_minor: u16,
    app_version: String,
    device_name: String,
    platform: PlatformInfo,
}
struct PlatformInfo {
    os: String,              // std::env::consts::OS
    arch: String,            // std::env::consts::ARCH
    session: Option<String>, // Linux: XDG_SESSION_TYPE (wayland, x11)
    desktop: Option<String>, // Linux: XDG_CURRENT_DESKTOP
}
enum Control {
    Ping { nonce: u64 },
    Pong { nonce: u64 },
    Goodbye { reason: GoodbyeReason },
}
enum GoodbyeReason { Shutdown, Revoked }
```

### Minor versions

The effective minor version is `min(local, remote)`. A message variant added
in minor version N is sent only when the effective minor version is at least
N. Variants are only ever appended, never reordered or removed within a major
version. Receiving an unknown variant is a `PROTOCOL_ERROR`.

### Duplicate connections

Both paired peers dial each other while disconnected, so a race can leave two
sessions between the same pair. When a second session to a peer completes its
`Hello` exchange, both nodes keep the session dialed by the device with the
lower `DeviceId` (byte order). If the same device dialed both, the newer one
is kept: the older one is stale. Both sides apply the same rule, so they keep
the same session. If only one direction can connect (for example a firewall
blocks one side), that single session is kept.

The losing session is closed with `DUPLICATE` by the dialer of the winning
session, when that dialer receives the winner's `Hello`. The listener of the
winning session has already switched to it and only stops using the loser;
closing it there first could end a session the peer still uses before the
peer has seen the winner. A losing session that its listener rejects is
closed at once, since its dialer never used it. As a fallback, a node closes a
session it stopped using after the handshake timeout (5 s).

After a crash (no `Goodbye`, no close) the surviving node keeps the stale
session until the idle timeout. Until then the restarted node can be refused
as `DUPLICATE` and connects on a later attempt.

### Reconnection

While a paired peer is disconnected, the node dials it with exponential
backoff: 0.5 s doubling to a 15 s cap, with ±20 % jitter, reset after a
successful session. The first dial after a session ends also waits 0.5 s
(±20 %), so a peer that is shutting down or restarting is not redialed at
once. A node that is shutting down refuses new connections. A peer that closes with `UNAUTHORIZED` is retried at the
cap. Candidate addresses, in order: the most recent successful address,
addresses discovered over mDNS for that `DeviceId`, manual addresses.

### Revocation

`unpair` removes the peer from the trust store. If a session is open, the
node sends `Goodbye { reason: Revoked }`, waits (at most 5 s) for it to be
acknowledged, and closes with `REVOKED`, together with any duplicate
session to that peer that is still open. A node that receives an
authenticated `Goodbye { Revoked }`, or an authenticated close with code
`REVOKED`, removes the sender from its own trust store as well. A shutdown
sends `Goodbye { Shutdown }` the same way and closes with `SHUTDOWN`.
Revocation is immediate: an unpaired peer's next handshake fails
authorization.

## Pairing (`wsf-pair/1`)

Pairing is a numeric comparison with a commit-reveal step, bound to the TLS
session and to both certificates. `I` is the initiator, `R` the responder.

The responder must open a pairing window by explicit user action. A window
admits exactly one pairing connection and closes when that attempt ends for
any reason (success, rejection, error, disconnect) or after 120 s.

Messages on one bidirectional stream opened by `I`:

1. `I → R` `PairHello { protocol_minor, device_name, platform }`
2. `R → I` `PairCommit { device_name, platform, commitment }`, where
   `commitment = SHA-256("wsf pair commit v1" || nr)` and `nr` is 32 random
   bytes.
3. `I → R` `PairNonce { ni }`, 32 random bytes.
4. `R → I` `PairReveal { nr }`. `I` checks the commitment and aborts on
   mismatch.
5. Both compute:
   - `E = TLS exporter(label "EXPORTER-wsf-pair-v1", context empty, 32 bytes)`
   - `S = SHA-256("wsf pair sas v1" || E || id_I || id_R || ni || nr)`
   - code = first 4 bytes of `S` as big-endian `u32`, modulo 1 000 000,
     shown as two groups of three digits, for example `042 917`.
6. Each user compares the codes on both screens. Each side sends
   `PairDecision { accept }` and waits for the peer's decision. A side stores
   the peer only if both decisions are `accept`. A side that accepts finishes
   its stream and waits (at most 10 s) for its decision to be acknowledged
   before closing with `DONE`, because closing discards unsent data. A
   rejection closes with `PAIRING_REJECTED`; any other failure, including the
   peer disconnecting while the user decides, with `PAIRING_FAILED`.

The responder's window is consumed when the pairing connection is accepted,
before `PairCommit` is sent, and does not reopen when that attempt ends.

If a `PairDecision` is lost (for example one side crashes at that moment),
one side can store the pairing while the other does not. Unpair and pair
again to fix it.

The whole exchange times out after 120 s.

### Why this shape

- A man in the middle runs two TLS sessions with different exporters. To make
  the codes match it must predict the code before it is fixed.
- Without the commitment, a MITM acting as TLS server could grind its
  ephemeral key offline until the codes collide. The commitment forces the
  responder's nonce to be fixed before the initiator's nonce is known, and the
  initiator's nonce is sent before the responder's nonce is revealed.
- The TLS 1.3 exporter is derived before the client certificate is sent, so
  it does not cover the client certificate. Both `DeviceId`s are hashed into
  `S` explicitly so the confirmed code commits to the identities stored.
- Each attempt costs a user action on both sides (initiate, open a window),
  so an attacker gets one guess with probability 10^-6 per user action.

## Discovery

- mDNS / DNS-SD service type `_wsf._udp.local.`.
- Instance name: the first 16 characters of the `DeviceId` text form.
- TXT records: `id` (full `DeviceId`), `name` (device name), `v` (protocol
  major), `pair` (`1` while a pairing window is open, else `0`).
- Everything learned through discovery is untrusted. It provides display
  names and address hints only. The TLS identity check is authoritative.
- Instances whose name does not match their `id`, or with another `v`, are
  ignored. Link-local IPv6 addresses are ignored (no scope ID).

## Untrusted strings

Device names and platform strings received from the network (mDNS TXT,
`PairHello`, `PairCommit`, `Hello`) are sanitized where they enter the node:
control characters (which neutralizes ANSI escapes, `` and `
`) and bidi
controls (U+200E, U+200F, U+061C, U+202A to U+202E, U+2066 to U+2069) are
removed, the result is trimmed and capped at 64 characters, and an empty
result becomes `unnamed`.

## Close codes

| Code | Name | Meaning |
|---|---|---|
| 0x00 | `DONE` | Normal close |
| 0x01 | `PROTOCOL_ERROR` | Malformed, oversized or unexpected message |
| 0x10 | `UNAUTHORIZED` | Peer is not in the trust store |
| 0x11 | `WRONG_PEER` | Dialed one device, reached another |
| 0x12 | `DUPLICATE` | Superseded by another session to the same peer |
| 0x13 | `REVOKED` | Pairing revoked |
| 0x14 | `SHUTDOWN` | Node shutting down |
| 0x20 | `PAIRING_CLOSED` | No pairing window open |
| 0x21 | `PAIRING_REJECTED` | A user rejected the code |
| 0x22 | `PAIRING_FAILED` | Commitment mismatch or timeout |
