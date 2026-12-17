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
- Platform-specific code will live behind Rust traits in a `wsf-platform`
  crate, introduced in Phase 2 together with the first real adapter (input
  capture and injection). Traits are written against a working adapter, not
  ahead of one. Phase 1 ships only platform detection (`PlatformInfo`).

## Workspace

| Crate | Kind | Responsibility |
|---|---|---|
| `crates/wsf-core` | library | Identity, trust store, protocol, TLS, pairing, discovery, node and connection lifecycle, platform detection |
| `crates/wsf-cli` | binary `wsf` | Command-line front end and interactive console for testing |

Platform detection is a module of `wsf-core` today. It moves to a
`wsf-platform` crate when Phase 2 adds the first OS-specific dependency
(input capture and injection), so `windows`, `objc2` and Linux portal crates
never leak into the network core.

## `wsf-core` modules

| Module | Contents |
|---|---|
| `identity` | Ed25519 key and self-signed certificate, `DeviceId`, base32 text form, persistence |
| `trust` | Trust store of paired peers, atomic JSON persistence |
| `protocol` | Message types, length-prefixed `postcard` framing, close codes, ALPN constants |
| `tls` | rustls client and server configs, signature-only certificate verifiers |
| `pairing` | Commit-reveal numeric comparison (both roles), SAS derivation |
| `discovery` | mDNS / DNS-SD advertisement and browsing |
| `node` | `Node`: endpoint, accept loop, dialing, reconnection, sessions, events |
| `platform` | `PlatformInfo` detection |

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
    peers.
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
| `peers.json` | Paired peers: id, name, paired time, last addresses |
| `wsf.lock` | Exclusive lock held by the running node (`std::fs::File::try_lock`) |

Writes go to a temporary file in the same directory followed by a rename.
SQLite is not used: the data is a handful of small records. See
[DECISIONS.md](DECISIONS.md).

## CLI

`wsf run` starts a node in the foreground and reads console commands from
standard input. State changes (pair, accept, unpair) happen inside that
process, so a single writer owns the trust store. `wsf unpair` also works
without a running node; it takes the same lock and refuses while a node runs.

## Planned layers

Later phases add, each behind its own module and permission:

- input: capture, ownership state machine, forwarding, injection;
- display: virtual display adapters, capture, encode, decode, render;
- audio: capture, Opus streaming, mixing, virtual microphone;
- topology: physical and virtual displays and which machine each shows;
- contexts and automation: typed, inspectable actions with per-machine
  permissions.

See [ROADMAP.md](ROADMAP.md) and [FEASIBILITY.md](FEASIBILITY.md).
