# Wire protocol

Protocol major version 1, minor version 6. This document describes what is
implemented; change it in the same commit as the code.

Until the first release (0.1.0) the protocol stays at 1.0 even when it
changes: there are no deployed peers to stay compatible with. Phase 2a added
`Control::Screens`, the input stream and pointer datagrams, Phase 3b display
requests and media connections, without bumping the minor version. From the
first release on, the minor version rules below apply: minor version 1 added
audio streams, minor version 2 workstation contexts, minor version 3 file
transfer, minor version 4 formatted text, images and files on the clipboard,
minor version 5 staying awake together and waking a display, minor version 6
cameras.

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

- The socket asks for 4 MiB send and receive buffers; the OS may give less.
  Up to 4 MiB of received datagrams wait per connection.

Input uses one extra bidirectional stream per control episode plus QUIC
datagrams on the same connection (see "Input" below). Each display stream has
its own connection over the same socket, so that slow video never blocks
input (see "Display streams").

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
| `wsf-media/1` | Pictures of one display stream between paired devices |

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
2. Session and media ALPN: the `DeviceId` must be in the trust store.
   Otherwise close with `UNAUTHORIZED`.
3. Session and media ALPN, dialing side: the `DeviceId` must equal the device
   it meant to reach. Otherwise close with `WRONG_PEER`.
4. Pairing ALPN: accepted only while the local pairing window is open and no
   other pairing attempt holds it. Otherwise close with `PAIRING_CLOSED`.
5. Media ALPN: accepted only if this device waits for that stream from that
   peer (see "Media connection"). Otherwise close with `NO_SUCH_STREAM`.

Work before authentication is bounded: the QUIC handshake must finish within
5 s, the `Hello` exchange or `MediaOpen` within another 5 s, and each pairing
step that does not wait for a user within 10 s. At most 32 incoming
connections may be in that state at once; further ones are refused.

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
    Clipboard { share: bool },              // see "Clipboard"
    Awake { wake: bool },                   // minor 5, see "Awake"
}
enum GoodbyeReason { Shutdown, Revoked }
```

### Further streams

Every bidirectional stream opened after the control stream starts with one
frame that says what it is for:

```rust
enum StreamOpen {
    Input { episode: u32 },        // the same bytes as InputFrame::Open
    Display(DisplayRequest),       // see "Display streams"
    Clipboard,                     // see "Clipboard"
    Audio(AudioRequest),           // minor 1, see "Audio streams"
    Context(ContextRequest),       // minor 2, see "Contexts"
    File(FileOffer),               // minor 3, see "Files"
    Clip(ClipOffer),               // minor 4, see "Clipboard"
}
```

Any other first frame closes the connection with `PROTOCOL_ERROR`. A stream
whose first frame does not arrive within 5 s is dropped.

### Minor versions

The effective minor version is `min(local, remote)`. A message variant added
in minor version N is sent only when the effective minor version is at least
N. Variants are only ever appended, never reordered or removed within a major
version. Receiving an unknown variant is a `PROTOCOL_ERROR`.

The minor version is 6. Minor version 1 added `StreamOpen::Audio`, minor
version 2 `StreamOpen::Context`, minor version 3 `StreamOpen::File` and minor
version 4 `StreamOpen::Clip`; a node
opens such a stream only on a session whose peer announced at least that minor
version in its `Hello`, and otherwise reports that the peer's version cannot
stream audio, does not know contexts, cannot receive files or shares only text.
Minor version 5 added `Control::Awake`, which goes only to such a session too.
Minor version 6 added `DisplayTarget::Camera`; a peer below it is not asked, and the
viewer says that the peer's version cannot share its camera.
A 0.1.1 build (minor 0) would close the whole session on either, and a
development build that had audio but not contexts (it said 1) on a context
request; contexts were moved to minor 2 for that reason (amended on
2026-12-21 after a review).

The variants added while the minor version was 0 were not gated: nothing was
released then. `Control::Clipboard` is the exception that matters between
builds in use: a build without it closes the session when it arrives. So a
node sends it only to a peer that its user allowed to share the clipboard (see
"Clipboard"). A peer on an older build keeps its session unless the user turns
the feature on for it.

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
// Controller to receiver. The first frame is Open (StreamOpen::Input).
enum InputFrame {
    Open { episode: u32 },
    Key { usage: u16, down: bool },       // HID keyboard page (0x07) usage, or a Mac function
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
Pause, PrintScreen and the lock keys. Scroll steps are capped at 100 notches
per frame.

`Key` may also carry one of twelve Mac functions. Eleven travel as `0xC000 |` a
HID consumer page (0x0C) usage. The consumer page has no Do Not Disturb, so it
travels as the generic desktop page (0x01) usage System Do Not Disturb (0x9B),
with the page in the high byte: `0x019B`. That value collides with neither the
keyboard page usages, which are all below 0x100, nor the consumer ones. Only a
controller's key map sends the functions (`fkeys mac`, or an entry), never a
captured key: media and consumer keys of the controlling keyboard are not
forwarded.

| Function | HID usage | `usage` |
|---|---|---|
| Brightness up | 0x6F | 0xC06F |
| Brightness down | 0x70 | 0xC070 |
| Next track (Scan Next Track) | 0xB5 | 0xC0B5 |
| Previous track (Scan Previous Track) | 0xB6 | 0xC0B6 |
| Play/pause | 0xCD | 0xC0CD |
| Mute | 0xE2 | 0xC0E2 |
| Volume up | 0xE9 | 0xC0E9 |
| Volume down | 0xEA | 0xC0EA |
| Spotlight (AC Search) | 0x221 | 0xC221 |
| Mission Control (AC Desktop Show All Windows) | 0x29F | 0xC29F |
| Dictation (Start or Stop Voice Dictation Session) | 0xD8 | 0xC0D8 |
| Do Not Disturb (generic desktop System Do Not Disturb) | 0x9B | 0x019B |

Receivers treat them like keys: a release applies only after a press, and all
are released when the episode ends. The macOS receiver performs Mission
Control, Spotlight, Dictation and Do Not Disturb as key events with the Fn
flag, as a MacBook's real F3, F5 and F6 send them; the real Spotlight key was
not seen. It performs the others as
system-defined events. Next and previous track go out as the NX keys fast and
rewind, like the real keys. Through `wsf`, only brightness was seen working on
a Mac. A probe that posted key events from its own script opened Mission
Control with 0xA0 and Fn; 0x81 with Fn brought up a window owned by Siri, not
confirmed as Spotlight. The rest is unconfirmed. Windows and Linux receivers
skip them. A
receiver built before the key map ignores them as unknown usages, so both
machines need a build that knows them.

The key map itself is local to the controller and changes nothing on the wire:
it maps captured keys to other usages before they are sent (see
[DECISIONS.md](DECISIONS.md) D21).

A second `Open` or a frame that fails to decode closes the connection with
`PROTOCOL_ERROR`.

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
- Entry is proportional: the position along the bounding box of the local
  screens on that axis maps to the same fraction along the peer's, onto its
  opposite outer edge.
- While controlling, the local cursor is parked at the centre of the
  primary local screen and the capture reports offsets from that point.
  Offsets convert through logical pixels, `delta_peer = delta_local /
  local_scale * peer_scale`, into a virtual cursor in the peer's pointer
  units, clamped to the peer's screens. An offset beyond a quarter of the
  primary screen means the cursor left the parking point: it is parked again
  and that sample dropped.
- Pushing past the peer's edge that faces this device ends control and puts
  the local cursor at the proportional point on the local edge. Crossing is
  disarmed after any end of control until the cursor leaves the edge.
- `control <peer>` starts at the centre of the peer's primary screen. Without
  a placement there is no return edge; use `stop` or the hotkey.

### Through a picture

While a local monitor shows a peer's display (see "Display streams"), the
pointer on that monitor controls the peer. Nothing changes on the wire: the
controller opens an episode and sends positions as above. On the controller
([DECISIONS.md](DECISIONS.md) D28):

- The position on the monitor maps in proportion to the peer's screen that it
  shows, the first pixel to the first and the last to the last. Entering needs
  no edge, but no button may be held.
- The virtual cursor moves in local coordinates, one local pixel per pixel of
  motion. The real cursor is parked in the middle of the monitor where control
  was entered.
- On an ordinary monitor control ends and the cursor continues there. On a
  monitor that shows another peer the next motion starts control of that one.
  Outside all monitors, and with a button held, the cursor stops at the border
  of the peer's pictures.
- After the hotkey, `stop`, a refusal or a lost episode, input stays local
  until the cursor has been at a place without a crossing or a mouse button
  was clicked on the picture.
- When the picture goes away control ends, with the cursor at its position on
  the monitor.
- The peer's screens shown here are left out of the edge geometry above.
- `control <peer>` starts in the middle of the first monitor that shows it.

## Display streams

One device (the *source*) streams a display to another (the *viewer*). Only
the viewer starts a stream. Implemented in `wsf-core` (`node/display.rs`; the
packets and their recovery in `video`).

### Display request

For each stream the viewer opens a bidirectional stream on the session
connection. Its first frame is `StreamOpen::Display`.

```rust
struct DisplayRequest {
    stream: u32,               // random, different for every request
    slot: u32,                 // the viewer's number for this assignment
    target: DisplayTarget,
    decoders: Vec<CodecCaps>,  // the source reads the first 32
}
enum DisplayTarget {
    Virtual(DisplayMode),      // a new virtual display
    Screen(ScreenInfo),        // one of the screens that the source announced
    Camera,                    // minor 6, see "Cameras"
}
struct DisplayMode { width: u32, height: u32, refresh_mhz: u32, scale_milli: u32 }
struct CodecCaps {
    codec: Codec, chroma: Chroma,
    max_width: u32, max_height: u32,
    hardware: bool,
}
enum Codec { H264, Hevc, Av1, Synthetic }
enum Chroma { Yuv420, Yuv444 }

// Source to viewer on the same stream.
enum DisplayReply {
    Accepted { config: StreamConfig, screen: ScreenInfo },
    Rejected { reason: DisplayReject },
    Screen(ScreenInfo),        // the streamed screen is elsewhere now
    Stats(SourceStats),        // once a second
    Ended { reason: DisplayEnd },
}
struct StreamConfig { codec: Codec, chroma: Chroma, mode: DisplayMode, max_bitrate_kbps: u32 }
enum DisplayReject {
    NotAllowed, Unsupported, NoSuchScreen, NoCommonCodec, TooMany, Failed,
    NoCamera, CameraBusy, CameraBlocked,  // minor 6, only for a camera
}
enum DisplayEnd { Stopped, PermissionWithdrawn, Unpaired, Shutdown, Failed }
struct SourceStats {
    encode: Summary,           // capture to encoded
    queue: Summary,            // encoded to its first packet sent
    frames: u32, resent: u32,
    sent_kbps: u32, target_kbps: u32,
    loss_permille: u16, parity_permille: u16,
}
struct Summary { avg: Duration, p50: Duration, p99: Duration, max: Duration }
struct Duration { secs: u64, nanos: u32 }
```

1. The source checks, in this order: it has a display adapter that can do this
   (`Unsupported`); the peer may view, for a screen, or extend, for a virtual
   display (`NotAllowed`, see [SECURITY.md](SECURITY.md)); at most 4 streams to
   this peer and 8 in total (`TooMany`); the mode is within 1 to 16384 pixels
   per side, 1 to 500 Hz and 100 to 400 % scale (`Unsupported`), or the screen
   is one of its own now: the one with that position and size, else the only one
   of that size, which was moved (`NoSuchScreen`); a codec in common
   (`NoCommonCodec`). Then it opens the display, which may take a while or a
   dialog (`Failed`). It chooses codec, chroma and bitrate
   ([DECISIONS.md](DECISIONS.md) D27).
2. It answers `Accepted`, with the streamed screen in its pointer units, and
   dials the media connection. The viewer checks the answer: a codec that it
   offered, a valid mode and a valid screen.
3. The viewer ends the stream by finishing or resetting its side of the
   request stream; it sends nothing else on it. The source ends it with
   `Ended` as its last frame, or with the session. Both close the media
   connection with `DONE`.

A request for a slot of which the source still has a stream replaces that
stream: the viewer may know of an end that has not reached the source.

The source names a virtual display to its OS by the first 8 bytes of
SHA-256(viewer's `DeviceId` || slot, big-endian), so the same slot gets the same
display again after an interruption.

### Cameras

A camera (minor version 6, D87) is a display stream with these differences:

- It needs the `camera` permission, and the source gives it to one stream at a time:
  a second request is refused `TooMany`, whoever sends it.
- `slot` is `u32::MAX`, which no display assignment has.
- The source finds out the size and rate without turning the camera on; without a
  camera it answers `NoCamera`. The camera goes on when the request passed every check,
  and `Accepted` follows its first picture. `CameraBusy`: another program uses it.
  `CameraBlocked`: the privacy settings of the OS block it, or its user is being asked.
- `max_bitrate_kbps` is at most 8000.
- The `screen` of `Accepted` has the size of the pictures at 0,0 and is ignored; the
  source sends no `Screen`. No pointer goes to a camera.
- The viewer offers decoders of at most 1920x1088, so an answer with a larger mode is
  unusable. It checks that its virtual camera can be opened before it asks.
- The viewer does not store that it uses a camera. While it does, it asks again as for
  a display.

### Media connection

The source dials the address that the session comes from, with ALPN
`wsf-media/1`, opens one bidirectional stream and sends one frame on it:

```rust
struct MediaOpen { stream: u32 }
```

The viewer, or the listener of an audio stream, takes the connection only if
it waits for that stream from that peer, and only once. Otherwise it closes with `NO_SUCH_STREAM`. Everything
after it is datagrams: pictures from the source, feedback from the viewer.

The source uses a congestion window above `u32::MAX` on it, which never limits
and turns quinn's pacing off ([DECISIONS.md](DECISIONS.md) D24); pacing and
rate control are described under "Sending". A datagram lost on this connection
never delays one on the session.

### Assignments and retries

What a monitor shows is stored by the viewer (`layout.json`) and requested
whenever the peer is connected and the monitor is there. After an end or a
refusal it asks again after 1 s, doubling to 15 s, and after 1 s again once a
stream ran for 10 s. A new session with the peer and a change of the local
screens make it ask at once.

### Display timeouts

| Timer | Default | Meaning |
|---|---|---|
| Display open | 30 s | The viewer waits this long for the answer to a request |
| Handshake | 5 s | The media connection must arrive this long after `Accepted` |
| Display silence | 3 s | The viewer ends the stream when no media datagram arrives for this long |

### Media datagrams (source to viewer)

Each stream has its own numbering and, on each side, its own clock that
starts at 0 with the stream. Times on the wire are microseconds on the
sender's clock; the two clocks are never compared directly.

A datagram is a `postcard` header, then the payload without a length:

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

## Clipboard

Text with its formatting, images and files go between two paired devices while
both allow each other the `clipboard` permission. There is no request: each side
pushes its own copies. Implemented in `wsf-core` (`clip.rs`,
`node/clipboard.rs`, `node/history.rs`). Decisions D35 and D75 to D77 in
[DECISIONS.md](DECISIONS.md).

### Announcement

`Control::Clipboard { share }` on the control stream says whether the sender
shares its clipboard with the receiver now. A node sends `share: true` when its
user allows the peer, and at the start of every later session while the
permission holds. It sends `share: false` when the user withdraws the
permission, and when the active workstation context pauses the clipboard with
the peer (`share` is the permission and not the pause, see "Contexts"). It never sends either to a peer whose permission its user never
granted, because a build without the variant closes the session (see "Minor
versions"). A node without a clipboard adapter sends nothing. After quick
changes the last message sent matches the permission at that moment.

The receiver keeps the peer's latest announcement for the session. It forgets
it when the session ends or another session to that peer takes over; the peer
announces again on the new one.

The clipboard is shared with a peer while five things hold: the session is up,
the local permission allows the peer, the active workstation context does not
pause it, the peer's latest announcement is `share: true`, and this device has
a clipboard adapter.

### Clip stream (minor version 4)

For each copy the sender opens a bidirectional stream on the session connection
at priority -1, below input, and writes `StreamOpen::Clip(ClipOffer)`:

```rust
struct ClipOffer { parts: Vec<ClipPart> }
enum ClipPart {
    Text { size: u64 },             // UTF-8, LF line ends
    Html { size: u64 },             // UTF-8: a fragment or a whole page
    Rtf { size: u64 },
    Png { size: u64 },
    File { name: String, size: u64 },
}
enum ClipReply { Accepted, Rejected(ClipRefusal) }
enum ClipRefusal { NotAllowed, FilesNotAllowed, TooLarge, DiskFull, Invalid, Failed }
enum ClipDone { Pasted, Kept, Failed(ClipFailure) }
enum ClipFailure { Cancelled, NotAllowed, Replaced, Stalled, WrongSize, Invalid,
                   WriteFailed, Failed }
```

A clip is one of these, in this order of parts:

- a text of 1 byte to 1 MiB, then at most one HTML and at most one RTF of at
  most 4 MiB each;
- one PNG of at most 64 MiB, with at most 64 000 000 pixels;
- 1 to 100 files of at most 200 000 000 bytes together. A name is a leaf name
  of 1 to 200 bytes without `/` and `\`; the sender makes it with the rule for
  received files (`files::leaf_name`). So the largest offer is about 21 KB and
  fits a frame.

The receiver checks, in this order: its `clipboard` permission for the sender
and the pause of the active context (`NotAllowed`), the parts (`Invalid`,
`TooLarge`), for files its `files` permission for the sender
(`FilesNotAllowed`), and the free space (`DiskFull`, the rule of "Files"). It
answers with one `ClipReply` frame.

After `Accepted` the sender writes the bytes of all parts in their order,
exactly the announced sizes with nothing between them, and finishes its side.
The receiver answers with one `ClipDone` frame and finishes its side:

- `Pasted`: it is on the receiver's clipboard.
- `Kept`: it arrived, but the receiver had a newer copy, its own or one that
  began to arrive later. It is only in the receiver's history.
- `Failed`: `WrongSize` for more or fewer bytes, `Invalid` for text that is not
  UTF-8 or a PNG that does not decode.

One clip per sender is taken at a time: a newer one stops the older with
`Failed(Replaced)`. A sender with a newer copy resets the older stream with code
0x03 (`REPLACED`), a cancel resets or stops with 0x01 and any other reason with
0x02, as on a file stream. Either end gives up when no byte moves for 30 s. The
receiver checks its permissions and the pause once more right before it writes
to its clipboard.

To a peer below minor version 4 a node sends the text of a clip on the text
stream, and nothing if it has none. It takes the text stream from every peer.

### Text stream

The way of peers below minor version 4. For each copy the sender opens a bidirectional stream on the session
connection, writes `StreamOpen::Clipboard`, then the text as raw UTF-8 bytes,
and finishes its side. There is no length prefix: the text ends with the
stream. At most 1 MiB (`MAX_CLIPBOARD`, 1 048 576 bytes) is sent or accepted.

The receiver reads to the end within 5 s. It drops text over 1 MiB, text that
is not valid UTF-8, and text from a peer that it does not allow, or that the
active context pauses, at the moment of writing; none of these closes the connection. Then it writes the text to the
local clipboard. It finishes its own side of the stream once the text was
handled, written or dropped, and sends nothing on it. The sender does not wait
for that.

### When a node sends

- Only while the clipboard is shared with at least one peer. Only then does it
  read the change counter of the local clipboard, every 250 ms. It reads the
  content only after the counter changed and then stayed the same for one
  more tick. If the counter moved during the read, the result is dropped and
  read again later.
- Not what was copied before sharing with a peer started: the counter at that
  moment is the baseline.
- To every peer the clipboard is shared with at that moment.
- Not what an app marked as private, nothing over the limits above, no folders.
  HTML or RTF over its limit is left out and the rest goes.
- Not what it wrote itself: the counter right after its own write counts as
  read.
- Not what it last received from a peer or last sent. A node compares a hash: of
  the text with CRLF read as LF and whether it is formatted, of an image's
  pixels, or of the files' paths, sizes and times. A copy that did not reach a
  peer goes again when it is copied again.
- Never files that a peer sent, wherever they are copied from. So what came from
  A is not sent back to A, and not on to C.
- A new copy stops the clips of the older one that are still on their way.

Line ends go as the sender's adapter gives them. The Windows adapter sends LF
and writes CRLF.

## Awake

`Control::Awake { wake }` on the control stream, minor version 5, says that the
sender's user is at work: stay awake for the next 60 s. With `wake: true` it also
asks to turn the display on now. There is no answer. Implemented in
`node/awake.rs`; decision D84 in [DECISIONS.md](DECISIONS.md).

- **`wake: false`** needs the `awake` permission on both ends. A node sends it to
  every connected peer it allows, at once when it comes into use and then every
  20 s while it is. The receiver keeps a time per peer and forgets it when the
  permission or the pairing goes. From a peer it does not allow it does nothing.
- **`wake: true`** is sent only because a user asked for it, never by itself. The
  receiver obeys a peer it allows `awake` or `control`, and ignores others. From
  one it allows `awake` it counts as `wake: false` as well.
- A node never sends either to a peer below minor version 5.

A device is in use when it is not locked and either controls a peer or had input
in the last 5 minutes that did not come from the app. The input of a controlling
peer looks like local input to the OS, so the node notes when it last injected, and
the last input counts as a person's only if it is more than 10 s newer. Turning the
display on resets that time in X11 sessions, so it is noted the same way. Being
controlled is therefore no use: two devices that keep each other awake both go
quiet once nobody is there. Where the OS does not say when the last input was, the
device counts as not in use.

## Audio streams

One device (the *source*) sends one of its sounds to another (the
*listener*): its system audio, which leaves out what `wsf` plays, or its
microphone. Only the listener starts a stream. Added in minor version 1.
Implemented in `wsf-core` (`node/audio.rs`; frames, jitter buffer, drift
compensation, resampler and mixer in `audio`). Decisions D48 and D49 in
[DECISIONS.md](DECISIONS.md).

### Audio request

For each stream the listener opens a bidirectional stream on the session
connection, only to a peer whose `Hello` says minor version 1 or later (see
"Minor versions"). Its first frame is `StreamOpen::Audio`.

```rust
struct AudioRequest {
    stream: u32,            // random; no display or audio stream of this
                            // peer waits for that number
    source: AudioSource,
}
enum AudioSource { System, Microphone }

// Source to listener on the same stream.
enum AudioReply {
    Accepted { config: AudioConfig },
    Rejected { reason: AudioReject },
    Ended { reason: AudioEnd },        // the last frame
}
struct AudioConfig { codec: AudioCodec, channels: u8, bitrate_kbps: u32, frame_ms: u8 }
enum AudioCodec { Opus }
enum AudioReject { NotAllowed, Unsupported, TooMany, Failed, Loop }
enum AudioEnd { Stopped, PermissionWithdrawn, Unpaired, Shutdown, Failed }
```

1. The source checks, in this order: it can capture that source
   (`Unsupported`); the peer has the `audio` permission for `System`, the
   `microphone` permission for `Microphone` (`NotAllowed`, see
   [SECURITY.md](SECURITY.md)); for `Microphone`, this device has no stored
   listen of the peer's microphone (`Loop`, the echo guard of D53: a device
   never both plays a peer's microphone and sends its own to that peer); at
   most 8 audio streams in total (`TooMany`). A listener does not ask for a
   peer's microphone while it sends its own microphone to that peer; it asks
   once that stream ends. `Loop` was appended before minor 1 was released.
   A request for a source of which this peer still has a stream replaces that
   stream: the listener may know of an end that has not reached the source.
   Then it opens the capture, which may take a while or a dialog (`Failed`).
2. It answers `Accepted`: Opus, 2 channels, 128 kbit/s, 10 ms for system
   audio; Opus, 1 channel, 64 kbit/s, 10 ms for the microphone. Then it dials
   the media connection, as for a display ("Media connection"). The listener
   takes only Opus, 1 or 2 channels, 6 to 510 kbit/s and 10 ms frames.
3. The listener ends the stream by finishing or resetting its side of the
   request stream; it sends nothing else on it. The source ends it with
   `Ended` as its last frame, or with the session. Both close the media
   connection with `DONE`.

What a listener plays is stored there (`layout.json`, with volume and mute)
and asked for whenever the peer is connected, with the retries of display
assignments ("Assignments and retries"). The timers of display streams apply
("Display timeouts"): the answer within 30 s, the media connection within 5 s
of `Accepted`, and the listener ends a stream when no datagram arrives for
3 s. A peer whose `Hello` says minor version 0 is not asked; the listener
reports once that the peer's version cannot stream audio and waits for another
session.

### Audio datagrams

Everything on the media connection after `MediaOpen` is a datagram, `postcard`
encoded, the variant index its 1-byte tag, at most 2568 bytes:

```rust
enum AudioDatagram {
    // Source to listener: the Opus packet of frame `seq` and, when it exists
    // and the datagram has room, the one of frame `seq - 1`.
    Frames { seq: u32, current: [u8], previous: Option<[u8]> },
    // Listener to source, every 100 ms.
    Feedback(AudioFeedback),
}
struct AudioFeedback {
    highest: Option<u32>,   // the newest frame received
    concealed: u32,         // frames concealed since the stream started
    delay_us: u32,          // the buffer delay, below
}
```

- Frame `seq` holds samples `seq × 480` to `seq × 480 + 479` at 48 kHz on the
  source's clock; the numbers start at 0 and wrap. They count on while the
  source does not send, so they follow the source's clock.
- A packet has 1 to 1276 bytes. Before it decodes one, the listener checks the
  TOC byte: one frame (code 0) of a 10 ms configuration (0, 4, 8, 12, 14, 18,
  22, 26 or 30). Any other packet counts as lost. Decoded samples are bounded
  to ±2, non-finite ones become 0.
- A datagram that does not decode, has bytes after the message, carries a
  packet of 0 or more than 1276 bytes, or comes the wrong way is dropped; it
  does not end the stream.
- The source sends only while reports arrive: it stops when none came for
  500 ms (2 s before the first) and starts again with the next one.

### Playing

- The listener holds at most 2 s of frames per stream; frames that are already
  played and copies it has are dropped.
- A frame's lateness is its arrival minus `seq × 10 ms`, minus the smallest
  such difference of the last 2 s. The target delay is the 95th percentile of
  the lateness of the last 2 s plus 10 ms, within 20 to 200 ms.
- The buffer delay is how long a frame of lateness 0 waits until the output
  needs it (its next buffer and the resampler's look-ahead included), which is
  when it is mixed: what waits mixed for the device comes on top (D73). Playing
  starts when the first frame held reaches the target. A missing frame is
  concealed when it is due; a frame that arrives later counts as late. Above
  the target by more than 100 ms, whole frames are dropped back to it.
- Each stream is resampled from 48 kHz to the output's rate, played 0.5 % at
  most faster or slower so that the delay stays at its target (D49), scaled by
  its volume and mute, and added to the output, which is clamped to ±1.

## Contexts

A workstation context is a named setup across devices. Each device keeps
only its own part in `contexts.json`, under a context ID that all devices of
the context share: 16 random bytes made by the device that saved it first. A
peer never sends a part: a request carries an ID, a name and an operation, and
the receiver saves, applies, renames or deletes its own part. Added in minor
version 2. Implemented in `wsf-core` (`context.rs`, `node/context.rs`).
Decisions D58 to D60 in [DECISIONS.md](DECISIONS.md).

### Context request

The requester opens a bidirectional stream on the session connection, only to
a peer whose `Hello` says minor version 2 or later (see "Minor versions"),
writes one frame and finishes its side. The receiver answers with one frame
and finishes its side.

```rust
struct ContextRequest {
    id: ContextId,          // 16 bytes, as 32 lowercase hex digits
    name: String,
    op: ContextOp,
}
enum ContextOp {
    Save { devices: Vec<DeviceId> },   // every device of the context,
                                       // the requester included
    Switch,
    Rename,
    Delete,
}

// Receiver to requester, one frame.
enum ContextReply {
    Done { items: Vec<ItemReport> },
    Rejected { reason: ContextReject },
}
struct ItemReport { item: String, error: Option<String> }
enum ContextReject { NotAllowed, Unknown, TooMany, Failed }
```

The receiver:

1. Answers `NotAllowed` if the requester lacks the `contexts` permission
   (see [SECURITY.md](SECURITY.md)).
2. Takes its context lock: one request or local operation on its parts at a
   time. Once it has it, it checks the permission and the pairing again, and
   answers `NotAllowed` if either went while the request waited; it answers
   `Failed`, applying nothing, if the request could no longer finish before
   its requester gives up: its wait for the lock, plus for a switch the 10 s
   it may still wait for windows (`Timeouts::window_wait`), reaches 20 s
   (`Timeouts::context_reply`).
3. By operation:
   - `Switch`: if a context with that ID is here and names the requester, it
     makes this device's setup that part's setup (see "Switching"), runs the
     part's local actions, makes the context active and answers `Done` with
     one item per change and one per action. An action's item says only its
     number and kind (`action 2: open a program`), and when it failed the
     error `failed; the details are on this device`: the program, its
     arguments, the monitor and the error stay on the receiver. A context
     that cannot be stored as the active one adds the item `make it the
     active context` with that error too. Otherwise
     `Unknown`, also when the ID is here but does not name the requester.
   - `Save`: a context with that ID that does not name the requester:
     `NotAllowed`. One that does: its setup becomes this device's current
     setup and its name the request's; its devices stay as they are. None: a
     new one with this device's current setup and the request's devices
     without this device, the requester first, or `TooMany` when there are
     32. A save never creates, changes or removes this device's own settings
     (the clipboard pause, actions, quiet). `Done` with one item:
     what the part holds now.
   - `Rename`: if it is here and names the requester, the name changes and
     the answer is `Done` without items. Otherwise `Unknown`.
   - `Delete`: if it is here and names the requester, it is deleted; if it was
     active, no context is. A part that holds this device's own settings stays
     instead, without the requester among its devices, and the answer is
     `Done` with the item `kept on this device` and the error `it holds this
     device's own settings; delete it there`. Otherwise `Unknown`.
   - `Failed` when `contexts.json` cannot be saved.
4. Reports what it did as an event: the service prints, for example,
   `MacBook switched this device to context Work: 3 changes, 1 failed`.
   Refusals are logged.

Everything in a request and a reply is untrusted, on both ends. A name is
sanitized ("Untrusted strings"), capped at 40 characters and `Unnamed` when
empty. `devices` loses repeats, gets the requester first, and is capped at 16.
Of a reply at most 64 items are kept, each item capped at 160 characters and
320 bytes and each error at 200 characters and 400 bytes after sanitizing,
and at most 8 KiB of text in all; past that one last item says how many more
there were. The receiver applies the same caps to its reply before sending
it. The frame cap (64 KiB) bounds the rest.

### Switching

A part is a whole setup: switching makes this device's layout equal to it.
What the part lacks is removed, and what is the same stays untouched, so a
stream both keep does not restart. The changes go through the functions of
the console commands, with their checks, in this order: placements, key
maps, displays shown on local monitors, sounds played, then volumes and
mutes; within each kind removals come first. Displays compare by peer,
monitor position and size, and target, not by slot; sounds by peer and
source, and another destination moves a sound. A display on a monitor that is
not connected now is still set and waits for it. An item for a device that is
no longer paired fails with `not paired with this device`. Every change that
fails is reported with its error and nothing is undone. The context becomes
active also when items failed; changing the setup by hand later keeps it
active.

A display or a sound is a request that its source accepts or refuses later
with its own permissions, so its item says what was set ("shows", "plays on"),
not that it plays. The snapshot shows each display and sound of the active
context with the live state of its stream.

### Order and timeouts

The requester does its own part first under its context lock, releases the
lock, then asks every device of the context in parallel. Each exchange, from
opening the stream to reading the reply, is bounded by 20 s
(`Timeouts::context_reply`). A device that is not connected, whose minor
version is below 2, that does not answer in time, or whose stream or frame fails is
reported as such and is not caught up later. A receiver forwards nothing.

No lock is held while waiting for a peer, so two devices that switch at the
same moment never wait on each other. Their setups may end up crossed: each
device applies the request that reached it last. This is a known limit.

## Files

A paired device sends a file on a bidirectional stream of the session
connection, one file per stream; the receiver saves it only while the sender
has its `files` permission. Added in minor version 3. Implemented in
`wsf-core` (`files.rs`, `node/files.rs`); the free space and the "downloaded"
mark in `wsf-platform` (`files.rs`). Decisions D65 and D66 in
[DECISIONS.md](DECISIONS.md); the rules a receiver follows are in
[SECURITY.md](SECURITY.md), "File transfer".

### File stream

The sender opens the stream only to a peer whose `Hello` says minor version 3
or later (see "Minor versions"); to an older peer the transfer fails at once,
nothing is sent. It sets the stream's priority below the other streams' (-1;
input and the others keep 0), so input and display requests go first when
both have data. The congestion window is still shared: see "Limits" below.

```rust
// Sender to receiver, the first frame.
struct FileOffer { name: String, size: u64 }

// Receiver to sender, the first frame of its side.
enum FileReply { Accepted, Rejected(FileRefusal) }
enum FileRefusal { NotAllowed, TooLarge, DiskFull, Busy, NoFolder, NameTaken, Invalid, Failed }

// Receiver to sender, the last frame of its side; then it finishes.
enum FileDone { Saved, Failed(FileFailure) }
enum FileFailure { Cancelled, NotAllowed, Stalled, WrongSize, WriteFailed, Failed }
```

`name` is the sender's leaf name, `size` the file's size in bytes when it was
opened. After `Accepted` the sender writes exactly `size` bytes and finishes
its side. If its file turns out shorter or longer than it said, it resets the
stream (`FAILED`) instead.

The receiver checks the offer in this order and answers `Rejected` with the
first that fails, before it writes anything: the sender has the `files`
permission (`NotAllowed`), the name is at most 1024 bytes (`Invalid`), no
other file from this sender runs and fewer than 4 run in all (`Busy`), it has
a receiving folder that is a folder (`NoFolder`), `size` is at most the
largest file it takes (`TooLarge`), and the free space of the folder's volume
minus `size` and the bytes the other running incoming files still have to
write stays at 2 GB or more (`DiskFull`). Then it reserves a name
(`NameTaken` when the name and its numbered forms up to 999 are all taken,
`Failed` when the folder cannot be written) and answers `Accepted`.

It reads at most `size` bytes and one probe more. More data, a finish before
`size` bytes (`WrongSize`), a reset by the sender, 30 s without any byte
(`Stalled`, `Timeouts::file_stall`) or a write error (`WriteFailed`) fail the
transfer. After the last byte it flushes and syncs the file, checks the
permission and its own stop signal again (`NotAllowed` if the permission was
withdrawn meanwhile, `Cancelled` after a cancel there), gives the file its
name without replacing anything (the next numbered name if the reserved one
was taken meanwhile) and answers `Saved`. An offer from a peer without the
permission is answered `NotAllowed` and leaves nothing on the receiver; while
the receiver stops, offers are answered `Busy`. Every failure deletes the partial file first,
then the receiver answers `Failed` with the reason, finishes its side and
stops the sender's side (`stop_sending`). The sender, whose writes then fail,
reads that last frame for the reason; without one it reports a cancel when the
code is `CANCELLED`, else a failure. While waiting for the reply to the offer
or for the last frame, the sender gives up after 30 s (120 s for the last
frame, which follows the receiver's sync of the whole file).

Neither reply carries the saved name, a path or an error text: refusals and
failures are the enums above, so a peer cannot learn which names exist in the
folder or where it is. The receiver keeps its own texts.

### Cancel and end

| Code | Name | Used by |
|---|---|---|
| 0x01 | `CANCELLED` | The user at that end cancelled: the sender resets its side, the receiver stops the sender's side |
| 0x02 | `FAILED` | That end stopped for another reason: the sender's file changed or could not be read; the receiver failed, refused or lost the permission |
| 0x03 | `REPLACED` | The receiver has another session with the sender (both dialed at once): it resets and stops both sides without a last frame. The sender waits for the connection to close and sends the file again, whole, on the other session |

These are stream codes (`reset`, `stop_sending`), not connection close codes.
Each end reports who cancelled. On the receiver, `deny <peer> files`, unpairing
and the end of the session abort a running incoming transfer from that peer
and delete its partial file, and so does a new session with that peer for a
transfer still arriving on an older connection (which is gone even if this
end has not noticed yet), so the peer can send again at once, and so does an offer on the peer's
active session for transfers on its other connections (after two dials at
once the receiver may see the winner first). A transfer that is stopping, or
whose connection closed, no longer counts for its peer but still counts
toward the 4 in all until it ended. Unpairing and the end of the session
also end outgoing ones, and a stopping service ends all of them. A cancel on the sender
after its last byte went out comes too late and is ignored: the receiver's
answer decides.

### Sender queue

A node sends one file at a time to each peer. Further files wait in a queue,
at most 32 for all peers together; more are refused locally. A file in the
queue can be cancelled without anything reaching the peer. A file's size is
read again when its turn comes. While the peer has no session the files wait;
the next one starts when a session with that peer comes up; one whose session
went before its stream opened waits again. A file whose session lost to
another one goes again, whole, on the session that won. No resume and no
folders.

### Limits

The file shares the session's congestion window with input. The stream's lower
priority puts input first in each packet, and the receiver's flow control
window (1.25 MB per stream) bounds what a file has in flight. A test through
the impairment simulator (2 % loss) keeps a control episode running beside an
8 MB transfer (`tests/files.rs`); a slower or busier link was not measured.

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

## Local control protocol

Between the service on one computer (`wsf service` or `wsf run`) and its
clients (`wsf console`, the app). Not on the network: the transport is a Unix
socket or a named pipe that only the same OS user can open (see
[SECURITY.md](SECURITY.md#local-control-channel)). Types and code are in
`wsf_core::control`.

The Windows pipe is `\\.\pipe\workstation-fabric-` and the first 16 hex digits
of the SHA-256 of the absolute home path, lowercased (Windows paths are
case-insensitive); the Unix socket is `<home>/control.sock`.

Framing: one JSON object per line, ended by `\n`, UTF-8. A line is at most
1 MiB without its newline; the service stops reading a longer one and closes
that client, as it does for a line that is not a request. Clients apply the
same cap to what they read.

Client to service, `id` chosen by the client:

```json
{"id":1,"req":{"hello":{"version":1}}}
{"id":2,"req":"snapshot"}
{"id":3,"req":{"run":{"line":"allow ABCDEF clipboard"}}}
{"id":4,"req":{"pair_answer":{"prompt":7,"accept":true}}}
{"id":5,"req":"subscribe"}
{"id":6,"req":"raise"}
{"id":7,"req":"shutdown"}
{"id":8,"req":{"clip_thumbnail":{"id":12}}}
{"id":9,"req":"wait"}
```

Service to client:

```json
{"id":1,"ok":"done"}
{"id":2,"ok":{"snapshot":{...}}}
{"id":3,"ok":{"text":"..."}}
{"id":3,"err":"no known device matches \"ABCDEF\""}
{"id":8,"ok":{"image":[137,80,78,71,...]}}
{"event":"changed"}
{"event":{"line":{"time_ms":1797000000000,"kind":"network","text":"connected ..."}}}
{"event":{"pairing":{"prompt":{"id":7,"code":"042 917","peer":"...","name":"mac","platform":"macos/aarch64","initiated":true}}}}
{"event":{"pairing":{"prompt":null}}}
{"event":"raise"}
```

| Request | Reply |
|---|---|
| `hello {version}` | Must come first; anything before it gets an `err`. A different version gets an `err` naming both versions, and the service closes the connection. The version is 1 |
| `snapshot` | The whole state, below |
| `run {line}` | One console command line, the same grammar as the console (`help` lists it). `ok` carries the text the console prints, `err` the error. Results that come later (pairing, unpairing, ping, contexts) arrive as `line` events |
| `wait` | Replies when the last `run` of this connection has ended, if that comes after its reply: `ok` with a text, or `err`. At once with an empty text if there is nothing to wait for, as after `pair` and `accept`, which need an answer. Any other request during the wait closes the connection; the command goes on. A service that predates it closes the connection |
| `pair_answer {prompt, accept}` | Answers the pending pairing prompt with that id. Any other id gets an `err` and changes nothing |
| `clip_thumbnail {id}` | A PNG of at most 240 x 150 pixels, as an array of bytes: the largest fits a line. `err` if that clip has none or is gone. Asked only for an entry of `clips` that says it has one, so a service that predates it never gets it |
| `subscribe` | Events follow on this connection, possibly before the reply. A client that falls behind gets `changed` in place of what it missed |
| `raise` | Sent to every subscriber as the `raise` event, so a second app can bring up the window of the first |
| `shutdown` | The service stops after replying; the connection may close before the reply arrives |

Events: `changed` (state changed: fetch a snapshot), `line {time_ms, kind,
text}` with `kind` one of `network`, `pairing`, `control`, `displays`,
`clipboard`, `audio`, `contexts`, `files`, `other` (the lines the console prints), `pairing {prompt}` (a
prompt appeared, or `null`: it is gone) and `raise`. At most one prompt is
pending; a newer one rejects the older, and each gets a new id. A prompt
nobody answers within 120 s is rejected and removed (`pairing {prompt: null}`,
`changed` and the line `pairing timed out with <short id> <name>`). The pairing
code appears only in prompts.

A snapshot holds: `device` (id, short id, name, platform, listen address, app
version, protocol), `settings` in effect (`kvm`, `inject`, `discovery`),
`saved` (the same three as `service.json` holds now, which the next start
uses; the defaults if the file is missing or unreadable), `running` (capture,
inject, display host, display viewer, clipboard, discovery, audio, camera),
`permissions` (the OS report read when the service started),
`peers` (the paired peer as in `peers.json`, `clipboard_shared`,
`placement`, `session`: address, `rtt_ms`, `since`, `dialed_by_self`,
platform text, OS, `protocol_minor` of its `Hello`), `discovered`, `ownership` (`local`, `controlling` or
`controlled_by` a peer), `displays` (cameras too; role, peer, target, screen, state text,
configuration text, the counters as text lines), `local_screens`,
`peer_screens`, `keymaps` (per peer: entries as names, `fkeys`, the presets
the map fully contains), `audio` (role, peer, source, state text,
configuration text, volume, muted, the counters as text lines),
`audio_capture` (the sources this device captures for peers), `virtual_camera`
(`ready`, `not_installed` or `unsupported` with the reason), `pairing`
(window open, seconds left, the prompt),
`lines` (the last 200 event lines), `contexts` (this device's parts: ID, name,
the other devices, `active`, `matches` (the setup is what switching sets),
`items` (text, kind, and for the active context the live state of each
display and sound), `clipboard_off`, `saved_at`, `actions` (its local
actions in order, as `context show` numbers them, each with its `kind` and
fields as `contexts.json` stores them), `quiet`), `context_report` (the last
operation started here that ended: per device what it did), `context_busy`
(an operation started here waits for devices), `desktop` (for `launch`,
`place`, `monitors` and `quiet`: null where this device can, otherwise why
not), `monitors` (what the last `monitors` command found: key, name, the
input values offered, the current one), `monitors_at` (when it ran, null
before), `transfers` (running, waiting, then the last 100 finished file
transfers: number, peer, direction, display name, size, bytes done, state,
when it came into that state (`at_ms`, Unix milliseconds),
and for an incoming one its file in the receiving folder and this device's
own error text), `files_folder` (null: no receiving folder),
`files_limit_gb`, `files` (the service sends and receives files) and `clips`
(the clipboard history, newest first: number, `at_ms`, the peer it came from or
null, kind, the first 200 characters of a text on one line, up to 5 file names
and their count, size, width and height, each peer with its state and the bytes
done, why it went to nobody, `can_copy` and `thumbnail`). The reply of a `run` with `file send` is `file <n>: queued for <name>`, with
the transfer's number. While
transfers run, `changed` comes at most four times a second. Fields are only
added within a version.

## Untrusted strings

Device names and platform strings received from the network (mDNS TXT,
`PairHello`, `PairCommit`, `Hello`), context names and the items of a context
reply are sanitized where they enter the node:
control characters (which neutralizes ANSI escapes, `
` and `
`) and bidi
controls (U+200E, U+200F, U+061C, U+202A to U+202E, U+2066 to U+2069) and
characters that show as nothing or a blank (U+00AD, U+034F, U+115F, U+1160,
U+180E, U+2028, U+2029, U+3164, U+FFA0, U+FFF9 to U+FFFB, U+E0000 to
U+E007F) are removed, the result is trimmed and capped at 64 characters, and an empty
result becomes `unnamed`.
Context names are capped at 40 characters instead and become `Unnamed` when
empty; the items of a context reply at 160 characters and their errors at 200
(see "Contexts").
The name of a file offer is shown as the name the file gets, made by its own
rule (see "Files" and [SECURITY.md](SECURITY.md), "File transfer").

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
| 0x30 | `NO_SUCH_STREAM` | No display or audio stream waits for this media connection |
