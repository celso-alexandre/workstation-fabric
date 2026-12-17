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

## D8. Platform adapter traits deferred to Phase 2 (2026-12-16, done)

Phase 1 exchanges `PlatformInfo` (OS, architecture, Linux session type and
desktop) but defines no adapter traits. Traits written before the first real
adapter (input capture and injection) would be guesses. They land with that
adapter in a `wsf-platform` crate.

Done in Phase 2a: the only trait is `InputInjector` (Windows, test
recorder, macOS since Phase 2b, Linux in Phase 2c). Capture and screens are plain
functions per OS; their decision logic lives in `wsf-core`.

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

## D13. Absolute pointer positions in datagrams (2026-12-16)

The controller keeps a virtual cursor in the receiver's pointer units and
sends absolute positions in unreliable QUIC datagrams with a sequence
number. Relative motion would pass through the receiver's pointer
acceleration a second time and drift after every lost packet; absolute
positions make loss harmless (the next datagram supersedes it). Clicks and
scrolls on the reliable stream carry the position too.

Revisit for games that read raw relative input: they need a relative mode
(out of scope for 2a).

## D14. USB HID usages on the wire (2026-12-16)

Keys travel as USB HID keyboard page usages (physical key positions). Each
receiver maps them to its native code and its own layout produces the
characters, so dead keys, AltGr and input methods work as they do locally.
Character forwarding breaks shortcuts and games; the Deskflow-style hybrid
is the source of most of its layout bugs ([research](research/input.md#6-layout-strategy)).

The tables (Windows scan codes, macOS `kVK`, Linux evdev) are generated once
from Chromium's `dom_code_data.inc` at a recorded commit and checked in, not
written from memory. Chromium's BSD-3-Clause notice is in
`THIRD_PARTY_NOTICES.md`.

## D15. No control chains (2026-12-16)

A controlled node cannot control another node, and a controlling node
rejects controllers with `Busy`. Chains (A controls B which controls C)
would need routing and invite loops; nothing in the product needs them.

## D16. Emergency hotkey Ctrl+Alt+Shift+F12, detected in the hook (2026-12-16)

The combination is unlikely in normal use, exists on every full keyboard
(Pause, which the input research suggested, is missing on many laptops) and
avoids Super+Shift+Escape, which GNOME and KWin use for their own capture
escape. That it collides with no application shortcut on the target systems
is an assumption to check during hardware testing. The hook
recognises it from modifier state it tracks itself and trips the
suppression lease immediately, without the async runtime or the network.
Tripping latches the lease off: renewals are refused until a new controller
episode begins, and the controller ends the episode at its next keepalive
tick when a renewal is refused. So the hotkey holds even if its report is
dropped from the full capture queue. Not yet configurable.

## D17. Suppression is a lease (2026-12-16)

Capture hooks swallow local input only until a deadline that the
controller renews every keepalive tick (100 ms, lease 750 ms). A hung
runtime, a panic in another task or a deadlock therefore returns local input
on its own, without relying on any code path running.

## D18. `unsafe` only in `wsf-platform` (2026-12-16)

The workspace forbids `unsafe`. `wsf-platform`, which calls the OS, opts out
of the workspace lints with its own table (`unsafe_op_in_unsafe_fn` and
Clippy's `undocumented_unsafe_blocks` denied), and every unsafe block has a
`// SAFETY:` comment. Logic that does not need the OS (key tables, capture
filter, ownership, edge crossing) stays in `wsf-core`, where it is tested on
every OS without unsafe code.

## D19. Keepalives in both directions on the input stream (2026-12-16)

The plan had only the controller send keepalives. The receiver sends them
too, so a controller detects a dead network within the 500 ms silence
timeout and restores local input, instead of keeping the keyboard
suppressed until QUIC's 8 s idle timeout. Cost: one 5-byte frame per 100 ms
per active episode.

## D20. macOS bindings from the `objc2` family (2026-12-17)

The macOS adapter uses `objc2-core-graphics`, `objc2-core-foundation` and
`objc2-application-services` 0.3.2 (Zlib OR Apache-2.0 OR MIT), with default
features off and only the framework headers it needs enabled. They are
generated from Apple's headers, so event taps, `CGEventPost`, display
enumeration, cursor warping, the event-access preflight and request
functions and `AXIsProcessTrusted` are all there with Apple's names and
types, and safe wrappers cover most calls. Servo's `core-graphics` 0.25 lacks the
preflight and request functions and `AXIsProcessTrusted`, which would have
meant hand-written FFI. The three crates add nothing else to the tree
(`bitflags` and `libc` were already in it). No Objective-C or Swift sources.

`objc2-carbon` is empty, so `IsSecureEventInputEnabled` is not available
through a maintained binding; Secure Event Input stays a documented
limitation instead of hand-written FFI (see [SECURITY.md](SECURITY.md)).

The injector's event source uses the HID system state and posts at the HID
tap, so posted events enter where hardware events do. Every posted event
carries a fixed `kCGEventSourceUserData` tag and explicit modifier flags,
because posted events do not reliably inherit modifiers from earlier posted
ones. The capture tap sits at the HID level, head of the chain, as an active
(default) tap, so it can delete events before the cursor moves or keys are
routed.

## D21. No Ctrl/Cmd remapping yet (2026-12-17)

Keys travel as physical HID usages and every receiver applies them as they
are: Windows Ctrl arrives as Control on a Mac, the Windows key as Command,
Alt as Option, and the reverse. Mac users controlling a Mac from a Windows
keyboard therefore copy with Windows+C. A per-peer modifier table
(Ctrl to Command and back, AltGr never remapped) is planned as an option
after real-hardware testing shows which mapping users want
([research](research/input.md#62-recommendation-i)).

## D22. Linux receiver first, through the portal and EI or XTest (2026-12-17)

Phase 2c makes a Linux machine controllable; controlling peers from Linux
(capture) comes after it, because the owner's keyboard and mouse sit on the
Windows PC. The adapter picks a path by session type at runtime
(`XDG_SESSION_TYPE`, else `WAYLAND_DISPLAY`, else `DISPLAY`):

- Wayland (GNOME 45+, KDE Plasma 6.1+): the xdg-desktop-portal
  RemoteDesktop portal version 2 through `ashpd` 0.14.3 (MIT), with
  `persist_mode` 2 and a stored single-use restore token, then
  `ConnectToEIS()` and emulated input over EI with `reis` 0.7.1 (MIT, pure
  Rust, pinned because its API may change). Keyboard as evdev codes,
  absolute pointer in the device's regions (which also give the screens),
  evdev buttons, discrete scroll in 1/120 notches. libportal (LGPL-3.0) and
  libei (a C library) are avoided. The session runs on its own thread and
  tokio runtime; `inject` only enqueues (bounded, fails when full or after
  the session ended), so the synchronous injector trait stays as it is.
- X11: XTest and RandR through `x11rb` 0.14.0 (MIT OR Apache-2.0) with its
  pure-Rust connection, so no libxcb or libX11.
- Hyprland, Sway and other wlroots compositors have no RemoteDesktop
  portal; they get an `Unsupported` message naming it. Their virtual
  pointer and keyboard protocols are a later batch.

New crates in the tree, all MIT or MIT OR Apache-2.0 and Linux-only:
`ashpd`, `zbus` and its helpers, `reis`, `enumflags2`, `x11rb`,
`x11rb-protocol`, `futures-util` (direct, already present) and `rustix`
(direct, already present, for `CLOCK_MONOTONIC` frame timestamps). `ashpd`'s
`remote_desktop` feature needs its `screencast` feature to compile; no
screencast call is made.

## D23. uinput deferred (2026-12-17)

uinput works under every compositor, at the login screen and on TTYs, but a
process with access to `/dev/uinput` can type into any session on the seat,
including lock screens and root terminals, with no consent dialog. It is the
weakest consent model of the options ([research](research/input.md#36-uinput)),
so it is left out until it can be an explicit, administrator-installed
opt-in, preferably a small separate helper holding the device.
