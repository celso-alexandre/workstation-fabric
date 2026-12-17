# Changelog

All notable changes are listed here. Versions follow
[Semantic Versioning](https://semver.org). The release workflow refuses to
publish a version without a section in this file.

## [Unreleased]

### Added

- Rust workspace with `wsf-core` and the `wsf` command-line tool.
- Device identity: Ed25519 key and self-signed certificate, device ID from
  the certificate hash.
- Local-network discovery over mDNS / DNS-SD.
- Pairing by six-digit code comparison, bound to the encrypted session.
- Encrypted, mutually authenticated QUIC sessions between paired devices.
- Automatic reconnection with backoff, duplicate-session resolution and
  immediate revocation.
- Interactive console (`wsf run`) with pair, accept, peers, ping and unpair.
- Release workflow that runs only on promotion to `main`.
- Local validation script (`scripts/check.sh`) and dependency license and
  advisory policy (`deny.toml`).
- Architecture, protocol, security, platform support and feasibility
  documentation.
- Software KVM core: control a paired device's keyboard and mouse, with a
  per-peer control permission (`allow`, `deny`), side-by-side placement
  (`place`, `unplace`), edge crossing across mixed resolutions and scales,
  `control`, `stop` and `release` commands, and `wsf run --kvm` and
  `--no-inject`.
- Input over a per-episode QUIC stream (keys as USB HID usages, buttons,
  scroll) plus pointer datagrams with absolute positions; screens exchanged
  after `Hello`.
- Release guarantees: held keys and buttons are released on every end of
  control, including network loss (500 ms keepalive silence), and local
  input suppression is a lease that lapses on its own.
- Emergency hotkey Ctrl+Alt+Shift+F12, detected inside the capture hook.
- `wsf-platform` crate with Windows screen enumeration, low-level keyboard
  and mouse hooks and `SendInput` injection (compiled, not yet run on real
  hardware). Linux reports the adapters as unsupported for now.
- Key code tables for Windows, macOS and Linux generated from Chromium (see
  `THIRD_PARTY_NOTICES.md`).
- macOS adapter in `wsf-platform`: display enumeration in points, an active
  HID-level event tap for capture (emergency hotkey Control+Option+Shift+F12),
  `CGEventPost` injection with explicit modifier flags, double-click counts
  and line scrolling, and cursor warping. Type-checked from Windows only;
  never built into a binary or run.
- `wsf run` prints the macOS permissions it lacks (Accessibility, Input
  Monitoring, Post Event) and where to grant them; injection and `--kvm`
  ask macOS for them.
