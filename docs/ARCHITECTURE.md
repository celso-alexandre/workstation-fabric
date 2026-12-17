# Architecture

Workstation Fabric is a modular monolith: one Rust workspace, one process per
computer, platform code isolated behind small Rust interfaces. This document
describes what exists today and the boundaries later phases build on.

## Principles

- Every computer runs the same node. No device is permanently a server or a
  client. Capabilities (send input, receive input, expose displays, show
  displays, send audio, play audio) are modeled per device and per peer, not
  per role.
- All traffic is local. No cloud service, account or relay is required.
- Discovery never grants access. Trust comes only from explicit pairing.
- Failure is safe: losing a peer releases everything that peer was holding.
- Platform-specific code lives in the `wsf-platform` crate, introduced in
  Phase 2a with the first real adapter (Windows input capture and
  injection). Decision logic stays in `wsf-core`, where it is tested on every
  OS; adapters only translate between the OS and core types. The one
  adapter trait, `InputInjector`, is defined in `wsf-core` and has Windows
  and macOS (Phase 2b) implementations, a test recorder and (Phase 2c) a
  Linux one. State logic of an adapter that needs no OS call (macOS modifier
  flags, click counting, scroll accumulation) lives in a cfg-free module of
  `wsf-platform` (`macos_state`) so its tests run on every OS.

## Workspace

| Crate | Kind | Responsibility |
|---|---|---|
| `crates/wsf-core` | library | Identity, trust store, protocol, TLS, pairing, discovery, node and connection lifecycle, platform detection, KVM logic (no I/O) |
| `crates/wsf-platform` | library | OS adapters: screens, input capture, input injection. The only crate with `unsafe` and OS-specific dependencies (`windows`; `objc2-core-graphics`, `objc2-core-foundation`, `objc2-application-services` on macOS; `ashpd`, `reis`, `x11rb` on Linux) |
| `crates/wsf-cli` | binary `wsf` | Command-line front end and interactive console for testing |

`windows`, `objc2` and the Linux portal, EI and X11 crates never leak into
the network core. Platform detection (`PlatformInfo`, standard library only)
stays in `wsf-core`.

## Unsafe code

The workspace forbids `unsafe` (`unsafe_code = "forbid"`). `wsf-platform` is
the exception: it does not inherit the workspace lints (a crate cannot
relax an inherited `forbid`) and sets its own, `unsafe_op_in_unsafe_fn =
"deny"` and Clippy's `undocumented_unsafe_blocks = "deny"`. Every unsafe
block states why it is sound in a `// SAFETY:` comment. Unsafe code stays a
thin layer of OS calls; anything that can be decided without the OS lives in
`wsf-core`.

## `wsf-core` modules

| Module | Contents |
|---|---|
| `identity` | Ed25519 key and self-signed certificate, `DeviceId`, base32 text form, persistence |
| `trust` | Trust store of paired peers, atomic JSON persistence |
| `protocol` | Message types, length-prefixed `postcard` framing, close codes, ALPN constants |
| `tls` | rustls client and server configs, signature-only certificate verifiers |
| `pairing` | Commit-reveal numeric comparison (both roles), SAS derivation |
| `discovery` | mDNS / DNS-SD advertisement and browsing |
| `node` | `Node`: endpoint, accept loop, dialing, reconnection, sessions, events; `node/input.rs`: control episodes |
| `platform` | `PlatformInfo` detection |
| `keymap` | USB HID usage to Windows scan code, macOS `kVK` and Linux evdev tables, generated once from Chromium |
| `kvm` | Input types, the `InputInjector` trait, the suppression lease, the capture filter run inside hooks, held-input tracking, the ownership state machine, the persisted layout |
| `topology` | `KvmController`: edge crossing, entry mapping, pointer conversion between screens and scales |

## Node runtime

- Tokio multi-threaded runtime. One `quinn::Endpoint` per node, used for both
  directions. Node tasks run on the runtime that started the node.
- Shared state sits behind a `std::sync::Mutex` held only for short,
  non-`await` critical sections.
- Tasks:
  - accept loop: handshake, authorization, then a session or pairing task;
  - one session task per connection: control stream, `Hello`, ping and
    goodbye handling;
  - one dial supervisor per paired peer: dials while disconnected, with
    backoff, and sleeps on a notification while connected;
  - discovery task: advertises this node and records address hints for
    peers;
  - per session connection, an input stream acceptor and a datagram reader;
  - one task per control episode (controller or receiver side), with a
    reader task for its stream;
  - with local capture attached, one task feeding captured events to the
    `KvmController`.
- Observers subscribe to a broadcast channel of `NodeEvent`s (discovered,
  connected, disconnected, unpaired). The CLI prints them; the GUI will
  render them. `Connected` fires whenever a session becomes the active one
  for a peer, including when it replaces a duplicate during a dialing race
  or a stale session after a crash, so it can repeat without a
  `Disconnected` in between. Consumers treat it as "connected now".
- Idle cost: no busy polling. Tasks wait on sockets, timers or notifications.

## Persistence

Each node has a home directory: `--home`, else `WSF_HOME`, else the platform
data directory (`%LOCALAPPDATA%\workstation-fabric`,
`~/Library/Application Support/workstation-fabric`,
`$XDG_DATA_HOME/workstation-fabric` or `~/.local/share/workstation-fabric`).

| File | Contents |
|---|---|
| `identity.key` | Ed25519 private key, PKCS#8 DER. Mode 0600 on Unix |
| `identity.crt` | Self-signed certificate, DER |
| `node.json` | Device name (`wsf run --name` changes it) |
| `peers.json` | Paired peers: id, name, paired time, last addresses, control permission |
| `layout.json` | Where peers sit relative to this device (left, right, above, below) |
| `wsf.lock` | Exclusive lock held by the running node (`std::fs::File::try_lock`) |
| `portal-restore-token` | Linux on Wayland only: the RemoteDesktop portal restore token, replaced after every session start. Mode 0600 |

Writes go to a temporary file in the same directory followed by a rename.
SQLite is not used: the data is a handful of small records. See
[DECISIONS.md](DECISIONS.md).

## CLI

`wsf run` starts a node in the foreground and reads console commands from
standard input. `--kvm` installs local input capture (Windows and macOS for
now); without it nothing hooks local input. Injection is on wherever an
injector exists; `--no-inject` turns it off. The screen layout is re-read
every 2 s and announced to peers when it changes. On Wayland the injector
starts the RemoteDesktop portal session before the node, waiting for the
permission dialog, because the screens come from that session. State
changes (pair, accept, unpair) happen inside that process, so a single
writer owns the trust store. `wsf unpair` also works
without a running node; it takes the same lock and refuses while a node runs.

## Software KVM (Phase 2a)

```text
 controller                                           receiver
 hooks (wsf-platform, hook thread)                    InputInjector
   CaptureFilter: lease, held keys, hotkey              ^
   | bounded queue (drops when full)                    | releases on every end
 KvmController (sans-IO) -> actions                   Held tracker
   | Forward / Pointer / StopControl                    ^
 episode task --- input stream (Open, Key, Button, Scroll, Keepalive, Stop)
              --- QUIC datagrams (Pointer, absolute)
              <-- input stream (Accepted, Rejected, Revoked, Keepalive)
```

- Hooks decide synchronously, on their own thread, whether to swallow an
  event. They swallow only while the suppression lease is active; the
  controller's episode task renews it every keepalive tick, so a hung runtime
  returns local input within the lease (750 ms).
- The emergency hotkey (Ctrl+Alt+Shift+F12) is recognised inside the hook
  from modifier state the hook tracks itself, and trips the lease there:
  cleared and latched, so renewals are refused until a new controller
  episode begins. The next refused renewal ends the episode, even if the
  hook's report to the core was dropped.
- On macOS the "hook" is an active event tap at the HID level on its own
  thread and `CFRunLoop`, feeding the same `CaptureFilter` and lease.
  Modifier keys arrive as flags-changed events; the adapter turns them into
  presses and releases before the filter sees them. Events the process
  posts itself carry a fixed `kCGEventSourceUserData` tag and pass the tap
  untouched.
- On Linux only the receiver side exists (Phase 2c). The injector picks a
  path by session type. On Wayland a dedicated thread with its own tokio
  runtime runs the RemoteDesktop portal session and the EI sender;
  `inject` hands events to it over a bounded channel and fails when the
  channel is full or the session ended. The thread publishes the EI
  absolute pointer regions, which `screens` returns. On X11 the injector
  writes XTest requests on its own pure-Rust X connection, synchronously.
  Pure helpers live in the cfg-free `linux_state` module.
- The ownership state machine, edge crossing, held-key tracking and the
  capture filter have no I/O and are unit-tested exhaustively; integration
  tests drive two or three nodes on loopback with a recording injector and a
  fake capture that runs the real filter.

## Planned layers

Later phases add, each behind its own module and permission:

- input capture on Linux (after Phase 2c), clipboard;
- display: virtual display adapters, capture, encode, decode, render;
- audio: capture, Opus streaming, mixing, virtual microphone;
- topology: physical and virtual displays and which machine each shows;
- contexts and automation: typed, inspectable actions with per-machine
  permissions.

See [ROADMAP.md](ROADMAP.md) and [FEASIBILITY.md](FEASIBILITY.md).
