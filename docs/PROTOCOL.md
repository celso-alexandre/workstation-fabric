# Wire protocol

Protocol major version 1, minor version 0. This document describes what is
implemented; change it in the same commit as the code.

Until the first release (0.1.0) the protocol stays at 1.0 even when it
changes: there are no deployed peers to stay compatible with. Phase 2a added
`Control::Screens`, the input stream and pointer datagrams without bumping
the minor version. From the first release on, the minor version rules below
apply.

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

Input uses one extra bidirectional stream per control episode plus QUIC
datagrams on the same connection (see "Input" below). Each display stream
will get its own connection over the same socket, so that slow video never
blocks input (see "Display streams").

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
    Screens { screens: Vec<ScreenInfo> },   // see "Input"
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

## Input

Software KVM: one device's keyboard and mouse control another paired
device. Implemented in `wsf-core` (`node/input.rs`, `kvm`, `topology`,
`keymap`); OS adapters in `wsf-platform`.

### Screens

Each side sends `Control::Screens` on the control stream right after the
`Hello` exchange and again whenever its screens change.

```rust
struct ScreenInfo {
    x: i32, y: i32,          // top-left, in the sender's pointer units
    width: u32, height: u32,
    scale_milli: u32,        // pointer units per logical pixel x1000
    primary: bool,
}
```

Pointer units are what the sender's OS uses to position the pointer:
physical virtual-screen pixels on Windows (`scale_milli` is the DPI scale,
1500 = 150 %), X pixels on X11 (`scale_milli` = 1000; desktop scaling is
not read), logical pixels on Wayland (`scale_milli` = 1000: the regions of
the EI absolute pointer device, the units EI absolute motion takes), and
points on macOS (`scale_milli` = 1000: Quartz's global display space, origin
at the top-left of the main display, y down, so a Retina screen reports its
"looks like" size, not its pixels). A receiver keeps at most 16 screens and
drops invalid ones: zero width or height, coordinates or sizes beyond
±1 000 000, or a scale outside 100..=10 000.

### Ownership

Each node is exactly one of `Local`, `Controlling(peer)` or
`ControlledBy(peer)`. There are no chains: a node that is controlled cannot
start controlling, and a node that controls (including while its request is
pending) answers `Busy` to every request. This rules out routing loops.

A receiver accepts a request only if this device can inject input, the
requesting peer has the control permission (`allow_control`, see
[SECURITY.md](SECURITY.md)) and the receiver is `Local`. Otherwise it answers,
checked in this order, `Unsupported`, `NotAllowed` or `Busy`.

### Input stream

For each control episode the controller opens a new bidirectional stream on
the session connection. Frames use the session framing (4-byte length,
`postcard`, 64 KiB cap).

```rust
// Controller to receiver. The first frame is Open.
enum InputFrame {
    Open { episode: u32 },
    Key { usage: u16, down: bool },       // USB HID keyboard page (0x07) usage
    Button { button: Button, down: bool, x: i32, y: i32 },
    Scroll { dx: i32, dy: i32, x: i32, y: i32 },  // 1/120 notch, + = right/up
    Keepalive,
    Stop,
}
enum Button { Left, Right, Middle, Back, Forward }

// Receiver to controller.
enum InputReply {
    Accepted,
    Rejected { reason: RejectReason },
    Revoked { reason: RevokeReason },     // the receiver ended control
    Keepalive,
}
enum RejectReason { NotAllowed, Busy, Unsupported }
enum RevokeReason { Released, PermissionWithdrawn, Unpaired, Shutdown, Hotkey }
```

1. The controller sends `Open { episode }`; `episode` is a counter of the
   controller's episodes and tags this episode's pointer datagrams.
2. The receiver answers `Accepted`, or `Rejected` and finishes the stream.
   The controller must get the answer within the handshake timeout (5 s).
3. The controller sends input frames. `Button` and `Scroll` carry the
   absolute receiver position; the receiver moves the pointer there before it
   injects them, so a lost pointer datagram never misplaces a click.
4. Either side ends the episode. The controller sends `Stop` and finishes the
   stream; the receiver sends `Revoked { reason }` and finishes it.

Keys travel as USB HID usages: the physical key position. The receiver maps
them to its native codes and its own keyboard layout produces characters, so
dead keys, AltGr and input methods behave as they do locally. The receiver
ignores usages outside the key table (`keymap`): letters, digits,
punctuation, the ISO key, JIS keys, modifiers, navigation, keypad, F1 to F24,
Pause, PrintScreen and the lock keys. Media and consumer keys are not
forwarded. Scroll steps are capped at 100 notches per frame.

A stream whose first frame is not `Open`, a second `Open`, or a frame that
fails to decode closes the connection with `PROTOCOL_ERROR`.

### Pointer datagrams

Pointer motion travels in QUIC datagrams, not on the stream:

```rust
enum Datagram {
    Pointer { episode: u32, seq: u32, x: i32, y: i32 },
}
```

`postcard` encoded; the variant index is the 1-byte type tag. Positions are
absolute, in receiver pointer units, so the receiver's pointer acceleration
is never applied twice and a lost datagram is harmless: the next one
supersedes it. A receiver applies a datagram only if it is controlled by the
sending peer in that `episode` and `seq` is newer than the last applied one
(wrapping comparison: `(seq - last) as i32 > 0`). It clamps the position to
its screens. Datagrams that fail to decode are dropped.

### Timeouts

| Timer | Default | Meaning |
|---|---|---|
| Input keepalive | 100 ms | Each side sends `Keepalive` when nothing else went out on the input stream for this long |
| Input silence | 500 ms | Each side ends the episode when nothing arrived on the input stream for this long |
| Suppression lease | 750 ms | Local capture swallows input only until the lease expires; the controller renews it every keepalive tick. The emergency hotkey latches it off until the next episode; a refused renewal ends the episode |

All three are in `Timeouts`; Wi-Fi may need longer values. Pointer
datagrams do not count as activity. The receiver also sends keepalives
(`InputReply::Keepalive`), so a controller notices a dead network within the
silence timeout instead of the 8 s QUIC idle timeout.

### Ending control

A receiver ends control on `Stop`, input silence, loss of the stream or
session, unpair, withdrawn permission, shutdown, the local `release`
command and the local emergency hotkey (when it runs capture). It always
injects releases for every key and button it injected as down first, then
sends `Revoked` (for local reasons) and finishes the stream. The same
releases run if the episode task is dropped.

A controller ends control on its emergency hotkey, the cursor crossing back,
the `stop` command, rejection, `Revoked`, input silence, loss of the stream
or session, unpair and shutdown. It always turns local suppression off
first, then sends best effort releases for keys and buttons it forwarded as
down, then `Stop`.

### Edge crossing

Done on the controller (`topology::KvmController`):

- Each peer can be placed `left`, `right`, `above` or `below` this device
  (`layout.json`), at most one per side.
- Only the outer edges of the union of local screens count: a pointer on
  the right edge of the rightmost screen with a peer placed `right` starts a
  request. Crossing is blocked while any mouse button is held, so there is no
  cross-machine drag.
- Entry is proportional: the position along the bounding box of our screens
  on that axis maps to the same fraction along the peer's, onto its opposite
  outer edge.
- While controlling, the local cursor is parked at the centre of the
  primary local screen and the capture reports offsets from that point.
  Offsets convert through logical pixels, `delta_peer = delta_local /
  local_scale * peer_scale`, into a virtual cursor in the peer's pointer
  units, clamped to the peer's screens. An offset beyond a quarter of the
  primary screen means the cursor left the parking point: it is parked again
  and that sample dropped.
- Pushing past the peer's edge that faces us ends control and puts the local
  cursor at the proportional point on our edge. Crossing is disarmed after
  any end of control until the cursor leaves the edge.
- `control <peer>` starts at the centre of the peer's primary screen. Without
  a placement there is no return edge; use `stop` or the hotkey.

## Display streams

One device (the *source*) streams a display to another (the *viewer*).
Implemented in `wsf-core` (`video`) as state machines without I/O. No
connection carries these datagrams yet: the request for a stream, the media
connection (`wsf-media/1`, [DECISIONS.md](DECISIONS.md) D24) and the
permissions follow in Phase 3b.

Each stream has its own numbering and, on each side, its own clock that
starts at 0 with the stream. Times on the wire are microseconds on the
sender's clock; the two clocks are never compared directly.

### Media datagrams (source to viewer)

A `postcard` header, then the payload without a length:

```rust
enum MediaHeader {
    Video(VideoHeader),                 // followed by one shard
    Idle { seq: u32, sent_us: u32, frame: Option<u32> },
}
struct VideoHeader {
    seq: u32,               // every datagram of the stream, resends too; wraps
    sent_us: u32,           // send time; wraps
    frame: u32,             // consecutive from 0
    capture_us: u64,
    reference: Option<u32>, // the frame it predicts from; None: keyframe
    len: u32,               // bytes of the whole frame
    shard_len: u16,
    parity: u16,            // number of parity shards
    shard: u16,
}
```

- A frame is cut into `ceil(len / shard_len)` data shards. All have
  `shard_len` bytes except the last, which is sent unpadded. `shard_len` is
  even and as large as the path allows; a frame that fits one shard uses its
  own length, rounded up to even.
- `parity` Reed-Solomon shards of `shard_len` bytes follow (`shard` counts
  on). They are computed over the data shards with the last one padded with
  zeros. Any `data` of the `data + parity` shards restore the frame.
- `Idle` is sent while there is nothing else to send: 5 ms after the last
  packet, then after twice the time up to every 100 ms. `frame` is the newest
  frame sent completely, so the viewer notices a lost tail.

The viewer drops a datagram unless: 1 to 16 MiB `len`; `shard_len` even and
at least 2; at most as many parity as data shards and a count the code
supports; `shard` in range; the payload exactly as long as its shard; the
reference older than the frame; `capture_us` at most 2^60; and all packets of
a frame agreeing on everything but `seq`, `sent_us` and `shard`. It holds at
most 64 frames and 64 MiB that are not delivered yet and gives up on the
oldest beyond that. Memory is allocated for bytes received, not for claimed
lengths.

### Feedback (viewer to source)

```rust
struct Feedback {
    report: u32,              // counts the reports; wraps
    highest_seq: Option<u32>,
    received: u32,            // datagrams and
    bytes: u64,               // bytes since the stream started
    delay_us: u32,            // smallest queueing delay since the last report
    newest: Option<u32>,      // newest frame delivered to the decoder
    refresh: Option<u32>,     // newest frame given up
    nacks: Vec<Nack>,
}
struct Nack { frame: u32, shards: Vec<(u16, u16)> }  // (first, count); empty: all
```

Sent every 20 ms, and at once (at most every 1 ms) when something new is
missing. The NACK list is cut to fit one datagram. The source ignores a
report that is not newer than the last one (the comparison of pointer
datagrams), NACKs for frames it no longer has, and a `newest` it never sent.

`delay_us` is the arrival time minus `sent_us`, minus the smallest such
difference of the last 10 s. The smallest value per report is the queue that
stands on the path, not jitter.

### Loss recovery

- A data shard is missing when a packet of the same frame three or more later
  has arrived, when the frame is known to have been sent completely (a packet
  of a later frame, or `Idle`), or when the frame has been silent for 3 ms.
  It is asked for unless parity still to come can replace it, and again after
  1.25 round trips plus 1 ms, at most 20 ms. The source does not resend a
  shard twice within one round trip, so repeated requests cost nothing.
- Frames are delivered in order, once their reference was delivered. A frame
  that can be decoded overtakes older ones that cannot; those are dropped.
- The viewer gives up on a frame max(3 round trips + 5 ms, 2 frame
  intervals, 50 ms) after it was first known to be missing, and on every
  frame that depends on it. `refresh` names the newest of them until a later
  frame is delivered. The source answers with a frame that predicts from
  `newest` or from an older frame that the viewer has, or with a keyframe, and
  forgets the older ones. It answers again only when `refresh` reaches the
  frame of its answer, and then with a keyframe if the first answer was none.
- The viewer has every frame it reported as `newest` and, because it delivers
  a frame only after its reference, every frame that one was predicted from.
  Both sides remember the last 1024 frames; a reference older than that counts
  as missing. Encoders with long-term references (VideoToolbox) answer from the
  newest of those that the viewer has, which is usually older than `newest`.
- After a decoder error the viewer reports no `newest`, so only a keyframe
  helps.

### Sending

Packets leave at four times the target bitrate, at least 200 Mbit/s, with
resends first. The parity ratio is 0 below 0.2 % loss, else three times the
smoothed loss within 5 to 30 %, and 0 again after 5 s without loss; while a
round trip is below a quarter of the frame interval and loss below 2 %,
resends alone do. The target bitrate falls on a standing queue above 10 ms or
loss above 10 %. While it is used it grows by 8 % per second, and by 50 % per
second once 3 s have passed without a cut (`video/rate.rs`).

The source stops sending video when it has heard no feedback for 500 ms (2 s
before the first report). It then sends only `Idle` every 100 ms; the next
report restarts the video with a refresh.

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
control characters (which neutralizes ANSI escapes, `
` and `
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
