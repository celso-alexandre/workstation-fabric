# Decisions

Short records of decisions that shape the code. Newest last. Each states the
decision, why, and what would change it.

## D1. Modular monolith in one Rust workspace (2026-12-16)

One process per computer, crates split only where a dependency boundary pays
for itself. Today: `wsf-core` (library) and `wsf-cli` (binary). A GUI crate
and a `wsf-platform` crate arrive with the phases that need them.

Revisit if a component needs a separate privilege level (drivers, elevated
helpers). Those become separate small executables, not services.

## D2. QUIC (quinn) as the single transport (2026-12-16)

QUIC gives one encrypted, authenticated connection per peer with independent
streams (no head-of-line blocking between control, input and video) and
unreliable datagrams for latency-sensitive media. Keep-alive and idle timeout
give connection monitoring for free. TLS 1.3 is built in.

Rejected: TCP plus TLS (head-of-line blocking, no datagrams), a custom Noise
over UDP protocol (more code to own, no stream multiplexing), iroh and libp2p
(more machinery than a LAN-only product needs).

## D3. Identity is a pinned self-signed certificate hash (2026-12-16)

`DeviceId = SHA-256(certificate DER)`, as in Syncthing. No certificate
authority, no PKI, no cloud. The verifiers check only the handshake
signature; trust is a lookup in the local trust store.

## D4. Pairing by commit-reveal numeric comparison (2026-12-16)

Both devices show a six-digit code derived from the TLS exporter, both
device IDs and two nonces exchanged with a commitment. Comparison works on
any device with a screen and needs no typing. A PAKE (SPAKE2, CPace) would
need a code typed into one device and another crypto dependency.

Revisit if a device without a display must be paired (then: PAKE with a code
shown on the other device).

## D5. `postcard` for message encoding (2026-12-16)

Compact, fast, serde-based, maintained, no allocation on the hot path. JSON
would be heavier for input events. `bincode` was rejected because its
development stopped in 2025.

## D6. JSON files instead of SQLite (2026-12-16)

Phase 1 stores one identity, a device name and a short peer list. Atomic
file replacement is enough. SQLite becomes justified when contexts,
automation rules or history need queries.

## D7. Interactive console instead of a daemon with IPC (2026-12-16)

`wsf run` owns the node and reads commands from standard input, so one
process writes the trust store and no local IPC needs securing yet. The GUI
phase introduces a background service with an authenticated local control
channel, and the CLI becomes one of its clients.

## D8. Platform adapter traits deferred to Phase 2 (2026-12-16)

Phase 1 exchanges `PlatformInfo` (OS, architecture, Linux session type and
desktop) but defines no adapter traits. Traits written before the first real
adapter (input capture and injection) would be guesses. They land with that
adapter in a `wsf-platform` crate.

## D9. Release-only CI (2026-12-16)

GitHub Actions runs only on pushes to `main`, which happen only for approved
releases. Platform-specific regressions are found at release time; local
validation on each machine covers the gap. See [RELEASING.md](RELEASING.md).

## D10. Identity key in a file, not the OS credential store (2026-12-16)

The private key is a 0600 file in the node home (user-profile ACL on
Windows). OS credential store integration is deferred until the background
service exists, because that is the process that will need the key. Tracked
as a gap in [SECURITY.md](SECURITY.md#key-storage).

## D11. GUI framework: GPUI on trial, egui as fallback (2026-12-16, open)

Not decided yet; the GUI is Phase 5. Research
([libraries-and-gui.md](research/libraries-and-gui.md)) found GPUI 0.3.0 on
crates.io (Apache-2.0) with Windows, macOS and Linux backends and screen
reader support, but pre-1.0, no tray API, and zero-copy video textures only
on macOS. egui/eframe (MIT or Apache-2.0) has zero-copy textures on every
platform and accessibility on by default. Slint's royalty-free license needs
attribution.

Before Phase 3 rendering work starts, run a one to two week GPUI spike:
decoded-frame display on Windows and Linux, tray integration, fullscreen on
a chosen monitor, idle CPU. Choose egui if the spike fails.

## D12. rustls with the `ring` provider (2026-12-16)

All TLS goes through rustls with the `ring` crypto provider, built explicitly
into every client and server config. `aws-lc-rs` is not in the dependency
tree: it needs a C toolchain and CMake on every build machine, and rustls
panics at runtime if both providers are compiled in without a process default.

Cost: `ring` has no post-quantum key exchange, so sessions use X25519, P-256
or P-384. rustls 0.23.48 marks `ring::default_provider()` deprecated for this
reason; the single call site allows the deprecation. Recorded LAN traffic
could be decrypted by a future quantum attacker.

Revisit before the first public release, or when `ring` gains ML-KEM: switch
to `aws-lc-rs` (X25519MLKEM768) or another provider with hybrid key exchange.
