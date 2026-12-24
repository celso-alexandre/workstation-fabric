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

## D7. Interactive console instead of a daemon with IPC (2026-12-16, superseded by D37)

`wsf run` owns the node and reads commands from standard input, so one
process writes the trust store and no local IPC needs securing yet. The GUI
phase introduces a background service with an authenticated local control
channel, and the CLI becomes one of its clients. Superseded 2026-12-17 by D37:
`wsf run` stays, as the service plus a console.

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

## D10. Identity key in a file, not the OS credential store (2026-12-16, superseded by D64)

The private key is a 0600 file in the node home (user-profile ACL on
Windows). OS credential store integration is deferred until the background
service exists, because that is the process that will need the key. Tracked
as a gap in [SECURITY.md](SECURITY.md#key-storage).

## D11. GUI framework: GPUI on trial, egui as fallback (2026-12-16, decided 2026-12-17: GPUI)

Decided after the trial below: GPUI 0.3.0, pinned exactly with `gpui_platform`,
without `gpui-component`, chosen over egui with the costs listed under "Costs
accepted". The original record follows the trial.

### Trial (2026-12-17)

Two small apps with the same scope, one per toolkit: a tray icon with Open and
Quit, two windows of 520x360 placed on the second monitor without taking focus,
a heading, a button and a switch with accessible names. Built with Rust 1.100.1.
Run on the Windows 11 test PC (i7-12700K, RTX 3080, two 2560x1440 monitors at
100 %) for about two minutes each.

| Criterion | GPUI 0.3.0 | egui/eframe 0.38.1 |
|---|---|---|
| Windows build | Release build, 11.0 MB | Release build, 13.9 MB |
| Tray menu into the app (Windows) | `tray-icon` 0.28 on GPUI's message loop; a click on Open (a window opened) and Quit (the app quit) | Same, through `request_repaint` |
| Windows on a chosen monitor | `WindowOptions::display_id` from `cx.displays()`: both windows on monitor 2 | `ViewportBuilder::with_position` in desktop coordinates: both on monitor 2; no monitor list of its own |
| Focus | `focus: false` kept the user's window in front | Not determined: the launcher's console window took the foreground |
| Accessibility (UI Automation tree read with `UIAutomationClient`; no screen reader was run) | Both windows: Pane, Text, Button with Invoke, the switch as Button with Toggle | Main window: Text, Button with Invoke, CheckBox with Toggle; the second window exposed no elements |
| Idle CPU, two windows, not focused, one 60 s sample | 781 ms of CPU, 1.30 % of one core, 54 MB working set, 44 threads | 219 ms, 0.37 %, 217 MB, 30 threads |
| Idle CPU, tray only, one 60 s sample | 109 ms, 0.18 %, 38 MB | Not measured: eframe needs a window |
| Linux (WSL Ubuntu 26.04, X11 and Wayland features) | Release build; not run | Release build; not run |
| macOS, type-checked from Windows | Fails as is: `gpui_platform_apple`'s build script compiles Metal shaders with `xcrun metal` on a Mac host only. With an empty stand-in `shaders.metallib` the whole tree and the trial code type-check for both Apple targets | Type-checks for both targets |
| Licenses against `deny.toml`, six desktop targets | Four crates outside the list: `option-ext` (MPL-2.0, linked on Linux and macOS through `dirs` and `zed-font-kit`), `cbindgen` (MPL-2.0, macOS build script only), `dwrote` (MPL-2.0, listed by cargo-deny, built for no target), `ksni` (Unlicense) | `ksni` only, once the bundled fonts are off (`epaint_default_fonts` is OFL-1.1 and Ubuntu font license) |
| Advisories | None | Not run |
| Dependency tree (`cargo tree --target all`, lines) | 1648 | 1023 |

`gpui-component` 1.0.0 was left out: it adds `lsp-types`, `markdown`,
`notify`, a beta `ropey`, `rust-i18n`, `smol`, a community republish of GPUI's
macros and 0BSD crates (1905 lines). The app draws its few controls itself.

### Costs accepted

- With the app, `deny.toml` checks the six desktop targets only and gets
  per-crate exceptions. Approved for the two that ship: `option-ext`
  (MPL-2.0, linked on Linux and macOS) and `ksni` (Unlicense, the Linux tray).
  `cbindgen` (a macOS build script) and `dwrote` (built for no target the
  project ships) are not shipped; they have exceptions only because
  cargo-deny lists them. MPL-2.0 requires publishing changes to those crates'
  files, which the project does not make; it never covers the project's own
  code.
- macOS type-checks from Windows need the stand-in metallib, which
  `scripts/macos-typecheck/run.sh` writes once the app is in the workspace. A
  real Mac build needs Xcode's Metal toolchain, or
  `gpui_platform/runtime_shaders`, which compiles the shaders when the app
  starts instead.
- Pre-1.0: breaking changes between releases, and GPUI follows the newest
  stable Rust.
- Idle with a window open costs more than egui (1.30 % against 0.37 % of a
  core in one sample), so the main window is closed, not hidden, when the user
  closes it; the tray then idles at 0.18 %.

### Not established by the trial

Screen readers (Narrator, NVDA, VoiceOver, Orca), the menu bar on macOS, the
tray on Linux (StatusNotifierItem through `ksni`), Wayland and X11 at run time,
mixed DPI. These are in the manual tests of [PROGRESS.md](PROGRESS.md).

Fall back to egui if, on the Mac, the app cannot be built with or without
`runtime_shaders`, the menu bar does not work beside GPUI's `NSApplication`,
or VoiceOver cannot read the window; or if Orca cannot read it on Linux. To
keep that cheap, what the app shows is computed from the service's snapshot by
functions without GPUI types.

### Original record (2026-12-16)

Research
([libraries-and-gui.md](research/libraries-and-gui.md)) found GPUI 0.3.0 on
crates.io (Apache-2.0) with Windows, macOS and Linux backends and screen
reader support, but pre-1.0, no tray API, and zero-copy video textures only
on macOS. egui/eframe (MIT or Apache-2.0) has zero-copy textures on every
platform and accessibility on by default. Slint's royalty-free license needs
attribution.

Video no longer depends on this choice: since 2026-12-17 remote displays are
drawn by a native presenter per OS (D26), in their own fullscreen windows.
Before Phase 5 starts, run a one to two week GPUI spike on what is left: tray
integration, multi-window on a chosen monitor, idle CPU, screen readers.
Choose egui if the spike fails.

## D12. rustls with the `ring` provider (2026-12-16)

All TLS goes through rustls with the `ring` crypto provider, built explicitly
into every client and server config. `aws-lc-rs` is not in the dependency
tree: it needs a C toolchain and CMake on every build machine, and rustls
panics at runtime if both providers are compiled in without a process default.

Cost: `ring` has no post-quantum key exchange, so sessions use X25519, P-256
or P-384. rustls 0.23.48 marks `ring::default_provider()` deprecated for this
reason; its two call sites allow the deprecation: the peer connections
(`wsf-core`, `tls.rs`) and, since 2026-12-18, the updater's HTTPS client
(`wsf-update`, `http.rs`, D41). Recorded LAN traffic, and an update check
recorded on the way to GitHub, could be decrypted by a future quantum
attacker.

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

Amended 2026-12-20 (D56): `unsafe` is also allowed in `crates/wsf-microphone`,
the macOS virtual microphone's plug-in, which `coreaudiod` calls through C.
It has the same lint table as `wsf-platform`, and what needs no OS lives in
its `model` module, tested on every OS.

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

`objc2-app-kit` 0.3.2, same family and licence, came with the key map (D21),
with the `NSEvent` and `NSGraphicsContext` features only. The usual way to make
the system-defined events of the media, volume and brightness keys is an
`NSEvent`; its `CGEvent` is then posted like the others. It adds no other crate
to the tree.

The injector's event source uses the HID system state and posts at the HID
tap, so posted events enter where hardware events do. Every posted event
carries a fixed `kCGEventSourceUserData` tag and explicit modifier flags,
because posted events do not reliably inherit modifiers from earlier posted
ones. The capture tap sits at the HID level, head of the chain, as an active
(default) tap, so it can delete events before the cursor moves or keys are
routed.

## D21. A key map on the controlling device (2026-12-17)

Keys travel as physical HID usages and every receiver applies them as they
are: Windows Ctrl arrives as Control on a Mac, the Windows key as Command,
Alt as Option, and the reverse. Without a key map that stays so, and Mac users
controlling a Mac from a Windows keyboard copy with Windows+C
([research](research/input.md#62-recommendation-i)).

After the first hardware session the project needed a key map that each user
configures. Decided:

- The controlling device applies the map, one per controlled peer. So each
  direction has its own: the PC keeps the map for the keys it sends to the Mac,
  the Mac its own for the keys it sends to the PC. A remapper on the controlled
  Mac does nothing for the keys that `wsf` posts there.
- The map works on captured keys, after the capture filter. The emergency
  hotkey and the filter's held-key tracking stay on the physical keys. On a Mac
  these are the keys as a remapper such as Karabiner-Elements delivers them,
  because the event tap sees its output. A listen-only tap on the test Mac
  saw Karabiner-Elements' output (2026-12-17); `wsf`'s own tap has not run.
- One key to one key, modifiers included. No combinations, no disabling a key.
  Two keys may send the same key; it is released when both are up.
- An episode takes a snapshot of the map when it starts. An edit applies from
  the next episode, so a key always releases what it pressed.
- `fkeys` is `plain` (the default) or `mac`. With `mac` F1 to F12 send the
  Mac's top-row functions: brightness down and up, Mission Control, Spotlight,
  Dictation, Do Not Disturb, previous track, play or pause, next track, mute,
  volume down and up. An entry for an F key wins over `fkeys`.
- The functions travel in `InputFrame::Key` as `0xC000 |` their HID consumer
  page usage (option A). No new message, but both machines need a build that
  knows them: an older receiver ignores them as unknown usages. Only the macOS
  receiver performs them. Windows and Linux skip them. Do Not Disturb is the
  exception: the consumer page has none, so it travels as the generic desktop
  page usage 0x9B with the page in the high byte, `0x019B`. It collides with
  neither keyboard nor consumer usages.
- 2026-12-17: the macOS codes were corrected after the second hardware session
  and a probe of the MacBook's top row. Key events now carry Fn, F5 and F6 send
  Dictation and Do Not Disturb, and next and previous track are the NX keys
  fast and rewind. A second probe posted key events from its own script, not
  through `wsf`: Mission Control (0xA0 with Fn) opened; Spotlight (0x81 with
  Fn) brought up a window owned by Siri, not confirmed as Spotlight's search
  field.
- Four presets, none on by default: `swap-ctrl-command`, `ctrl-is-command`,
  `mac-positions` and `mac-functions`. `use` replaces the map with presets
  merged in order.
- The map is stored by key name in `layout.json`, readable and editable by
  hand. A name the program does not know is skipped with a warning when the file
  loads; it never stops the node.

The test Mac's own map is the preset `ctrl-is-command`. It is what
Karabiner-Elements does for the keyboards of the Mac, in every app, here with
the names of a PC keyboard:

| Pressed on the PC | Arrives on the Mac as |
|---|---|
| Left Ctrl | Left Command |
| Left Windows | Left Option |
| Left Alt | Left Control |
| Right-hand modifiers | unchanged |

So Ctrl+C copies, Ctrl+Tab switches apps, Alt+Tab switches tabs, and Alt+C stops
a program in a terminal.

The other direction is open. The Mac's event tap sees the keys after
Karabiner-Elements has changed them, so a Mac with that setup that
controls the PC could use `swap-ctrl-command`. A probe confirmed that the tap
sees the changed keys; the map on a Mac as the controller has not run.

## D22. Linux receiver first, through the portal and EI or XTest (2026-12-17, amended by D67)

Phase 2c makes a Linux machine controllable; controlling peers from Linux
(capture) comes after it, because the test setup's keyboard and mouse sit on the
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
  pointer and keyboard protocols are a later batch (built in Phase 7, D67).

New crates in the tree, all MIT or MIT OR Apache-2.0 and Linux-only:
`ashpd`, `zbus` and its helpers, `reis`, `enumflags2`, `x11rb`,
`x11rb-protocol`, `futures-util` (direct, already present) and `rustix`
(direct, already present, for `CLOCK_MONOTONIC` frame timestamps). `ashpd`'s
`remote_desktop` feature needs its `screencast` feature to compile; no
screencast call is made.

## D23. uinput deferred (2026-12-17, confirmed by D67)

uinput works under every compositor, at the login screen and on TTYs, but a
process with access to `/dev/uinput` can type into any session on the seat,
including lock screens and root terminals, with no consent dialog. It is the
weakest consent model of the options ([research](research/input.md#36-uinput)),
so it is left out until it can be an explicit, administrator-installed
opt-in, preferably a small separate helper holding the device.

## D24. One QUIC connection per display stream (2026-12-17)

Words used from here on: the *source* is the device whose display is
streamed, the *viewer* the device that shows it.

Each display stream gets its own QUIC connection (ALPN `wsf-media/1`) over
the node's existing UDP socket. The viewer asks for a display on the session
connection; the source accepts and dials the media connection to the
session's address. Video and feedback travel as datagrams on it. Its quinn
congestion controller is a constant window above `u32::MAX`, which also turns
quinn's pacer off; pacing and rate control are ours, one layer up, where they
can also drive the encoder. The sender stops when the viewer's feedback is
silent for 500 ms, so it never blasts into a dead or congested path.

Rejected:

- Datagrams on the session connection. quinn keeps one first-in first-out
  datagram queue per connection and drops the oldest when it is full, so
  pointer datagrams would wait behind video or be dropped with it, and both
  would share one congestion controller. A slow display must never slow
  input.
- A separate UDP media socket. It would need its own encryption, replay
  protection, rekeying, port and firewall rule. The extra QUIC connection
  reuses the pinned identities, TLS 1.3 and the same five-tuple, so a
  firewall that lets the session through lets the media through.
- quinn's stock controllers (Cubic, NewReno, experimental BBR): loss based or
  unfinished; they cut the window on random Wi-Fi loss.

The source dials because quinn picks the transport configuration of an
accepted connection before it knows the ALPN; the dialer chooses its own.

Socket buffers are raised to 4 MiB: Windows defaults to 64 KiB, less than one
keyframe.

Revisit if CPU per Gbit/s or Wi-Fi behavior on real hardware is
unacceptable.

## D25. Loss recovery: resend, then adaptive FEC, then a refresh (2026-12-17)

In order of cost:

1. The viewer names missing packets (NACK) and the source sends them again.
   On a wired LAN the round trip is far below one frame interval.
2. Reed-Solomon parity per frame (`reed-solomon-simd` 3.1, MIT AND
   BSD-3-Clause), from 0 % on a clean link to 30 %, following the observed
   loss, for links where a resend comes too late or losses are frequent.
3. When a frame cannot be recovered in time, the viewer asks for a refresh
   and names the newest frame it decoded. An encoder with long-term
   references or reference invalidation predicts from that frame; others send
   a keyframe.

No periodic keyframes or intra refresh: they cost bitrate spikes for a case
the steps above cover. Reed-Solomon instead of XOR parity because Wi-Fi loses
packets in bursts, which one parity packet cannot repair.

## D26. Remote displays are drawn by a native presenter per OS (2026-12-17)

Chosen over the two options first considered (a GPUI trial, or
wgpu with winit). On Windows it is a plain Win32 window with Direct3D 11 and a
flip-model DXGI swapchain, from the `windows` crate already in the tree:

- Windows' decoders hand out NV12 textures on the app's own D3D11 device, and
  D3D11 draws those directly. wgpu's DX12 backend would need a copy into a
  shared texture, a D3D12 open, fence synchronization and unsafe `hal` calls
  whose signatures changed in versions 30 and 31.
- A decoder on wgpu's own D3D12 device (D3D12 video) does not parse
  bitstreams; the project would fill the DXVA picture parameters itself or ship
  FFmpeg.
- No new crates, direct control of the swapchain (waitable object, tearing),
  and the WARP software device lets tests render on the CPU.

Cost: viewers on macOS and Linux each need their own small presenter later.
Independent of the Phase 5 GUI (D11).

## D27. Text clarity: negotiate chroma, refine still pictures (2026-12-17)

Every stream negotiates codec and chroma from what the source can encode and
the viewer can decode, both probed at run time. Order: HEVC 4:4:4, H.264
4:4:4, HEVC 4:2:0, H.264 4:2:0; 4:4:4 only when both ends do it in hardware.

The fallback at 4:2:0:

- one to one pixels: a virtual display is created at the size of the monitor
  that shows it, so nothing is scaled;
- BT.709, in full range from macOS and Linux and in limited range from
  Windows: not every encoder transform there writes full range into its stream
  when it is told so (NVIDIA's for HEVC does not), and a stream that names no
  range means limited. The viewer draws both;
- still refinement: after the last change the unchanged picture is encoded up
  to 10 more times, so a page at rest converges to high quality.

macOS draws text with grayscale antialiasing, so for the main setup (a Mac
shown on Windows) 4:2:0 mostly costs sharpness on colored text, not on black
or white text. That is reasoning, not a measurement.

Not built: packing 4:4:4 into two 4:2:0 pictures as Microsoft's AVC444 does.
Its patent position is unresolved and no measurement says it is needed. The
`Chroma` enum leaves room. None of the first adapters encodes or decodes
4:4:4: Apple's 4:4:4 profiles are undocumented and Windows' HEVC decoder is
4:2:0 only. NVENC and NVDEC directly are the way there for NVIDIA.

## D28. Display topology: projections drive input (2026-12-17)

The viewer keeps *projections*: a local monitor, the peer whose screen it
shows, and that screen's rectangle in the peer's pointer units. They exist
while the stream runs. The assignment behind them (which peer, what, on which
monitor) is stored in `layout.json` and reopened when the peer connects.

- When the pointer enters a monitor that shows a peer, control of that peer
  starts at the matching point of its screen.
- While it lasts, the pointer moves in local coordinates. Inside the picture
  it maps to the peer's screen. On an ordinary monitor control ends and the
  local cursor continues there. On a monitor showing another peer, control
  moves to that peer. Outside all monitors it stops at the edge.
- So the arrangement of the physical monitors decides where the pointer goes,
  not how the other OS arranged its virtual display.
- A peer placed beside this device (`left`, `right`, ...) is still reached over
  the edge; screens of it that are shown here are left out of that geometry.
- The local cursor is parked in the middle of the monitor showing the
  picture, where the window hides it.
- After the emergency hotkey or a refusal, input stays local until the
  pointer has been on an ordinary monitor, or the user clicks on the picture.
- Without the control permission the picture is view only.

The size and refresh rate of the remote display belong to the assignment; a
change restarts the stream.

## D29. Separate permissions to view and to extend (2026-12-17)

`view` lets a peer stream an existing screen of this device; `extend` lets it
create a virtual display here and stream that one. Both are off by default,
per peer, and independent of `control`: seeing what is already on a screen is
more sensitive than adding an empty one. The viewer always starts a stream;
no peer can push a picture. Both ends print a line when a stream starts and
ends.

## D30. Video traits: surfaces stay on the platform side (2026-12-17)

`Capture`, `Encoder`, `Decoder`, `Presenter` and `VirtualDisplayDriver` are the
adapter traits. Frames are GPU surfaces whose type only the adapter knows, so
the first four have an associated frame type, and `Pipeline` (capture plus
encoder) and `Player` (decoder plus presenter) join two of them without
copies. The node sees only the joined, object-safe halves (`VideoSource`,
`VideoSink`) and the factories that open them (`DisplayHost`,
`DisplayViewer`). The synthetic implementations used by tests and
`wsf run --test-display` go through the same `Pipeline` and `Player`.

## D31. Counters keep measured and estimated values apart (2026-12-17)

`Measured` holds only differences between readings of one clock on one
machine, plus counts. `Estimated` holds what needs an assumption: one-way
network time as half the round trip, and capture to presentation as the sum
of the measured stages plus that. Neither is glass to glass, which needs a
photodiode or a fast camera.

## D32. The remote cursor is part of the picture for now (2026-12-17)

The source captures its cursor into the frame. Drawing it on the viewer from
the local pointer position would remove one pipeline latency from pointer
feel, but needs the cursor shape from every capture API. Do it after the
first latency measurements.

## D33. Windows codecs through Media Foundation first (2026-12-17)

Decoding and, in the source slice, encoding go through Media Foundation
transforms. They parse and write the bitstreams, cover NVIDIA, AMD and Intel
with one code path, and include software H.264 in both directions, so tests
run the real code without a GPU. The research ranks Media Foundation last for
encoding because vendors' transforms may ignore latency settings; direct
NVENC, with 4:4:4 and reference invalidation, follows when measurements on
real hardware ask for it.

## D34. Linux source: system libraries opened at run time, shared memory first (2026-12-17)

- libpipewire-0.3, libva, libva-drm, and for NVENC libcuda and
  libnvidia-encode, are opened with `dlopen`. The functions
  and structs in use are declared by hand, and their sizes and offsets are
  pinned in tests against what a C compiler printed for the headers. The build
  needs no C library, header or libclang, as with `mfplat.dll` on Windows (D33),
  and a machine without the libraries gets a clear message. `libc`, already in
  the tree, is a direct dependency for `dlopen` only. Rejected: the `pipewire`
  and `libva` crates, which need headers and libclang on every build machine,
  and `pipewire-native` 0.2.0, whose documentation says that processing video is
  not implemented yet.
- Pictures come in shared memory, are converted to NV12 on the CPU and uploaded
  to the GPU. DMA-BUF avoids both copies, but needs the negotiation of
  modifiers and explicit sync, is the least reliable part on NVIDIA, and could
  not be tested here. It comes when a measurement on real hardware asks for it.
- H.264 only, without B frames, one reference frame, a keyframe for every
  refresh. `wsf` writes the parameter sets and slice headers for every driver
  that takes them, so that the color description and the decoder's buffer are
  the same everywhere. HEVC and a choice of references come later.
- NVIDIA's driver has no VA-API encoder, so NVIDIA GPUs encode through NVENC
  directly (added 2026-12-17). AMD and Intel GPUs keep VA-API. The host lists
  NVENC's codecs first and opens NVENC when it can encode the negotiated codec
  at that size, else VA-API.
  - NVENC runs on a CUDA context that is created and then popped, so that it is
    current on no thread and the encoder works from any. The declarations come
    from nv-codec-headers n12.0.16.1 (NVENC API 12.0, MIT): the driver must
    offer API 12.0 or later, which is checked first. Sizes and offsets are
    pinned as above.
  - The pictures take the same path as for VA-API: converted to NV12 on the
    CPU, then copied into an input buffer of NVENC in system memory, with the
    pitch the driver returns. CUDA or DMA-BUF input saves that copy but needs
    CUDA memory management or the DMA-BUF import that is still missing (see
    above). At 1920x1080 an encode, the copy included, took 3.4 to 3.7 ms
    (median) in WSL2 ([PERFORMANCE.md](PERFORMANCE.md)).
  - Preset P1 with the ultra low latency tuning, no keyframe unless asked for,
    no B frames, one reference, constant bitrate with a buffer of two frames as
    for VA-API, full range BT.709 in the VUI. Every refresh is answered with a
    forced IDR picture and its parameter sets. Whether a frame is a keyframe
    comes from the picture type that NVENC reports, not from the request. A new
    bitrate goes through `nvEncReconfigureEncoder` without a reset, by the
    same rule as on the other platforms.
  - Only H.264 is offered. HEVC encodes and Microsoft's decoder shows the right
    pictures, but NVENC's HEVC rate control runs out of bits before the bottom
    of a keyframe. The worst keyframe had 24 dB over the whole picture and
    19 dB in its bottom rows, against 40 dB for H.264 at the same bitrate, and
    took about 15 frames to recover. With a buffer of one frame the H.264
    keyframes were coarser too: 36 dB against 40.
  - Looked at again on 2026-12-17, with the same test pictures
    ([PERFORMANCE.md](PERFORMANCE.md)). The coarse keyframe is the refresh
    after the bitrate cut, the first one that does not fit the two-frame
    buffer. Presets P2 to P4, two-pass at full resolution, no two-pass, the
    keyframe scale (`lowDelayKeyFrameScale`, documented for a one-frame
    buffer only) and adaptive quantization left it at 23 to 25 dB, or broke
    the bitrate. A buffer of four frames gave 27 to 31 dB. A cap on the
    quantizer of intra frames fixes it: 37 dB with 36 as the cap, but the
    keyframe at 1080p and 12 Mbit/s then has 113 KB, against 32 KB for an
    H.264 keyframe at 40 dB. HEVC's P frames were within 0.3 dB of H.264's at
    the same bitrate, and worse after the refresh. Decided: keep
    H.264 as the only codec of NVENC on Linux. HEVC returns if real desktop
    content shows a gain; the cap is the setting to start from. Since D44 a
    refresh after a loss is no keyframe, in either codec.
- X11 sessions are `Unsupported`: there are no virtual displays to extend onto.
- The portal restores a permission with a single-use token. Every screen and
  every virtual display has its own. After a refused or unanswered dialog none
  appears for that display for 60 s, because the viewer keeps asking.
- Both `node.dont-reconnect` and `node.dont-fallback` are set on the stream. The
  rules of WirePlumber would otherwise connect it to another video source, such
  as a camera, when the screen is gone.

## D35. Shared clipboard: mutual opt-in, pushed on change, polled only while shared (2026-12-17, amended by D75 to D77)

- Plain text only for now. Images, rich text and files come later (D75).
- Each device has its own `clipboard` permission per peer, off by default.
  Text flows between two devices only while both allow each other. Each tells
  the other with `Control::Clipboard { share }`, sent only to a peer the user
  allowed at some point, so a peer on an older build keeps its session unless
  the user turns the feature on. Each still checks its own permission before
  it writes text from the other. Rejected: one permission on the receiving
  side, as for control. Copying is the sender's decision as much as pasting is
  the receiver's, and each side must be able to stop it alone.
- The sender pushes each copy on a new stream of the session: `StreamOpen::Clipboard`,
  then the text, then the end of the stream. No offer and fetch: the text is
  small, and one round trip less makes a paste right after a copy work.
- Watching is polling the change counter every 250 ms (`GetClipboardSequenceNumber`,
  `changeCount`), and only while the clipboard is shared with a connected
  peer. The content is read only after a change that held still for one tick.
  Windows has a notification (`AddClipboardFormatListener`); macOS has none,
  and one rule for both is simpler. The thread that polls takes the counter
  as the baseline before a newly shared peer is reported, so nothing copied
  before reaches it.
- A hash of the last text received or sent stops echoes and relays: text
  written from A is not sent back to A, nor on to C. No chains, as with
  control (D15).
- At most 1 MiB: room for long texts, and small enough to hold in memory and
  send in one go.
- Marks of private content (Windows clipboard formats, nspasteboard.org types)
  are decided in pure functions with tests per name, and an error while
  checking counts as private.
- Text from a peer is written as an ordinary copy, without such marks. On
  Windows it can reach clipboard history and, if enabled, the cloud clipboard.
  Chosen over keeping it out of either.
- Linux later (built otherwise in D81): Wayland needs the Clipboard interface of the RemoteDesktop
  portal inside a remote desktop session, or the data-control protocol of the
  compositor; X11 needs selection ownership with its own window.

## D36. Interface and release before the rest of Phase 3 (2026-12-17)

The interface (Phase 5) and a release that people can install moved ahead of
the rest of Phase 3. Testing through `wsf run` with a console fed by
hand proved slow and tiring in the second hardware session. An app makes every
later test "open it and try", and a release on `main` gives one build that
everyone tests.

- Order: interface, then build and release, then Phase 3 where it stopped,
  then Phases 4, 6 and 7 ([ROADMAP.md](ROADMAP.md), "Current priorities").
- Phase 3 stays open meanwhile: viewers on macOS and Linux, the PC and Linux as
  sources and the display driver are not dropped, only later.
- The installers come forward from Phase 7. Signing and notarization stay in
  Phase 7 unless an app cannot run without them.
- The first promotion of `development` to `main` still needs an explicit
  approval of that specific release ([RELEASING.md](RELEASING.md)).

## D37. One background service per computer, local control channel (2026-12-17)

`wsf service` runs the node without a console. The command line
(`wsf console`) and the app (Phase 5) are clients over a local control channel
that only the same OS user can open. `wsf run` stays: the same service in the
foreground plus today's console, which calls the dispatcher directly, so the
hardware-test workflow and the console demo tests keep working. Supersedes D7.

- One process owns the node, the trust store and the peer sessions. Closing
  the app or a console changes nothing about connections, control or streams.
- Transport in `wsf-platform::ipc` (the only crate with `unsafe`): a Unix
  socket in the home with mode 0600 and peer uid checks on both ends on macOS
  and Linux; on Windows a named pipe named after a hash of the home, with a
  DACL for the current user's SID only, `FILE_FLAG_FIRST_PIPE_INSTANCE`,
  remote clients rejected and token SID checks on both ends. Protocol, framing,
  the server loop and the client in `wsf-core::control`, generic over any
  async stream and tested over in-memory pipes.
- Newline-delimited JSON, not `postcard`: the channel is local and small, the
  messages are readable in a debugger or by hand, and serde is already there.
  Lines are capped at 1 MiB while reading.
- The console grammar is the action API: `Run {line}` carries one command
  line, the same parser for the CLI and the app. Only what the grammar cannot
  express has a request of its own (snapshot, pairing answers, events, raise,
  shutdown).
- The state goes out as a full snapshot on request, with a `Changed` event to
  fetch a new one, instead of deltas: a few kilobytes at human rates, and no
  client can miss an update.
- Settings the app needs to change before a start (`kvm`, `inject`,
  `discovery`) live in `service.json`. Capture is on unless turned off (D72; it
  was off until 2026-12-21). `wsf run` ignores the file so its behaviour does
  not change.
- Pairing prompts have ids. An answer names the prompt it answers, so a dialog
  left open on a stale prompt cannot accept a newer pairing.

Would change: a need for clients of other users or over the network (none is
planned), or a snapshot that grows past what a full refetch costs.

## D38. The app: a tray client of the service with a closable window (2026-12-17)

`wsf-app` is a client of `wsf service` (D37) that lives in the tray on Windows
and Linux and in the menu bar on macOS.

- It quits only from its menu (`QuitMode::Explicit`). The main window closes
  when the user closes it instead of hiding: an open GPUI window costs more
  while idle than the tray alone (D11). Quit stops the service too; closing
  the window, or the app ending any other way, leaves the service and every
  session, control and stream running.
- Every action is a console line (D37): each switch, button and menu item
  sends one `Run` line, with full device IDs so that a prefix can never pick
  another device. The app has no action API of its own; only pairing answers,
  `raise` and `shutdown` use their own requests.
- What it shows is computed from the snapshot by functions without GPUI types
  (`crates/wsf-app/src/model.rs`), which the unit tests cover. GPUI only draws,
  so the egui fallback of D11 stays cheap.
- One app per home: it takes `<home>/app.lock`. A second start finds the lock
  held, sends `raise` through the service, and exits; the first app opens or
  focuses its window.
- It starts the service: when nothing listens on the control channel and no
  node holds the home lock, it starts `wsf service` from its own directory,
  detached and without a console window, its stderr in `<home>/service.log`.
  Not before the app has registered with the OS (amended 2026-12-21): macOS
  takes the first process of a bundle that registers for the app it launched,
  and opening the app again then opened the service, which has no window and
  got a Dock icon.
- On macOS, opening a running app again starts no second process. The app
  opens its window when macOS tells it so. If only `wsf service` or `wsf run`
  of the bundle runs, macOS opens that instead; it gives up the Dock icon it
  got and starts `wsf-app`, which raises a running app or becomes it
  (amended 2026-12-21).
- The tray menu is native: `tray-icon` with `muda` menus on Windows and macOS,
  created on GPUI's main thread, and a StatusNotifierItem through `ksni` on
  Linux. It is rebuilt from the model when its entries change.
- A cost on Linux: GPUI's Linux backend, through its keyring crate `oo7`,
  enables `ashpd`'s `async-io` runtime, and `ashpd` refuses to build with
  both `async-io` and `tokio`. So `wsf-platform`'s portal code (input
  injection, screen capture) uses `ashpd` on `async-io` too, with zbus's own
  executor thread; the code is unchanged and still runs each portal session
  on a tokio runtime of its own. That code had not run on a desktop before
  the switch and has not since.

Would change: the GPUI fallback of D11, or a need for an app that works
without the service.

## D39. Open source under MIT OR Apache-2.0, public with the first release (2026-12-17)

The project is open source under MIT OR Apache-2.0 at the user's
option, the usual pair in the Rust ecosystem (`LICENSE-MIT`, `LICENSE-APACHE`,
`license` in `Cargo.toml`). Contributions are taken under the same terms unless
stated otherwise. The repository stays private until the first release reaches
`main`: GitHub shows `main` first, and until then it holds only the initial
commit, whose README still says proprietary and has no license file.

- Every dependency's license allows this, including the approved exceptions
  (`option-ext` under MPL-2.0, `ksni` under the Unlicense, D11). The policy in
  `deny.toml` stays: permissive licenses only, GPL, LGPL and AGPL only with a
  written approval recorded here, so the whole product stays usable under either
  license.
- The history was checked on 2026-12-17: 46 commits by one author, no key,
  certificate, token, node home, capture or log file ever committed, and none
  of the usual secret patterns in any diff. Check again before the switch. The
  author email of every commit becomes public with the repository.
- Public repositories on GitHub Free get free standard runners and rulesets
  (research, Part D), so after the switch the release workflow's macOS job
  costs nothing and `main` can be protected.
- Security problems are reported privately, never in a public issue
  ([SECURITY.md](SECURITY.md#reporting)).
- The research documents of 2026-12-16 assume a closed-source product. Their
  license findings still hold: what a closed-source product could not link, a
  product that stays MIT OR Apache-2.0 should not link either.

Made public on 2026-12-18, just before 0.1.0 reached `main`, after the history
was checked again: 58 commits by one author, none of the usual secret patterns
in any diff, no key, certificate, token or log file.

Would change: a dependency under a copyleft license that is wanted, or a
reason to relicense.

## D40. Release pipeline and updater modeled on steward (2026-12-18, Linux packages extended by D82)

Priority 2 of [ROADMAP.md](ROADMAP.md) follows the release pipeline and
updater of the steward project, which published its first releases with them
on 2026-12-18: a release tool without third-party dependencies
(`crates/xtask`), plan, build, sign, verify and release jobs, installers
checked by unpacking, pinned packaging tools, and an updater that installs
only files its release key signed. Steward's choices are taken as they are
unless this project differs; the milestones and the differences are in
[ROADMAP.md](ROADMAP.md), "Release pipeline and updater".

Decided on 2026-12-18:

- No Intel Mac build. It could not be run before a release: GitHub's Intel Mac
  runners bill extra, no Intel Mac is available for tests, and current macOS
  no longer runs on Intel Macs. Built today by cross-compiling, never run.
- Linux on ARM gets the command-line tool only, built and tested on GitHub's
  native ARM runner. No installers and no app there: the app has never been
  opened on ARM Linux.
- The first public release ships with the identity key still in a file
  ([SECURITY.md](SECURITY.md), "Key storage"); moving it into the OS
  credential stores stays in Phase 7.
- The first release ships R1 alone; the updater ships with the second. The
  signing key belongs in a GitHub environment that only `main` may use, and
  GitHub Free offers environments only to public repositories (D39).
- No MSI on Windows, only the NSIS setup. An MSI installs for all users as
  administrator into Program Files, and could not stop the service the user
  runs from it before replacing `wsf.exe`; the per-user setup can, through
  the service's own control channel (D37). steward ships both.
- "Start when I sign in" on the Settings page is off until the user turns it
  on: the app never adds itself to sign-in by itself, although the mockup
  shows the switch on. Its state is the per-user entry the OS keeps (the Run
  key on Windows, a LaunchAgent on macOS, an autostart desktop entry on
  Linux), not a setting of `service.json`, and it never needs administrator
  rights.
- The release workflow keeps a single trigger, a push to `main`, without
  steward's manual trigger; a failed run is retried with GitHub's re-run
  ([AGENTS.md](../AGENTS.md), "CI").

Would change: an Intel Mac or ARM Linux machine to test on, or a reason to
keep the repository private past the first release.

## D41. R2: the updater's decisions (2026-12-18)

The updater of milestone R2 ([ROADMAP.md](ROADMAP.md)) follows steward's
(D40). Decided on 2026-12-18, each from options with their costs:

1. **Its own updater**, with `minisign-verify` 0.3.2 (one crate, MIT, no
   dependencies, by minisign's author) for signatures. Rejected:
   cargo-packager-updater, which steward measured at 44 more crates with a
   second HTTP client that follows any redirect, reads proxy variables and caps
   no body, never checks the signed comment, builds shell command strings from
   paths and exits the process from inside the library; self_update and
   velopack, which bring a second client or a different installer format.
2. **Which copies update themselves:** the Windows setup (NSIS), the AppImage,
   the macOS app and the four archives. A Mac copy installed from the `.dmg` or
   the `.app.tar.gz` carries the same `app` marker and updates from the
   `.app.tar.gz`. The `.deb` gets a notice instead: apt and dpkg own
   `/usr/bin`, so the updater shows the download address and
   `sudo apt install ./<file>.deb`, after which the app is quit from its menu
   and opened again.
3. **Only when asked:** `wsf update` and the app's Check for updates button.
   Never at start and never in the background. Rejected: a check at start or
   every few hours, which adds network moments the product does not have.
4. **The signing key:** a minisign Ed25519 key with a password, made by hand in
   WSL with a password typed at minisign's prompt. Its secrets,
   `WSF_SIGNING_KEY` and `WSF_SIGNING_KEY_PASSWORD`, live in the GitHub
   environment `release`, which only `main` may deploy to. The `sign` job
   signs with Ubuntu's `minisign`. Both `sign` and the macOS signing job
   (decision 8) name that environment, and each step sees only the secrets of
   its own job. Rejected: signing inside each build job, where the key would
   sit beside every dependency's build scripts; a key without a password,
   which a leaked backup makes usable at once.
5. **The feed:** a `latest.json` asset on each release, read from
   `https://github.com/gabaeba/workstation-fabric/releases/latest/download/latest.json`,
   a link GitHub documents that never serves a draft or a pre-release. It
   carries no addresses: the updater builds every address itself. Rejected:
   GitHub's API (anonymous requests are rate-limited) and reading the version
   from the `releases/latest` web redirect (undocumented).
6. **A `verify` job** without secrets runs the updater's own code on every
   file before the release job may publish. Rejected: `minisign -V` in the
   sign job, which is not the code installed copies run.
7. **The service during an install:** it is stopped through the control
   channel before any file changes, and the install waits up to 10 s for the
   home lock; it is refused if the service does not stop. From the app, the
   new app starts the service again (the setup with `/R`). `wsf update`
   installs only while the app is closed (its `app.lock` free), leaves the
   service stopped and says how to start it.
8. **macOS:** release builds for the Mac are signed with the project's free
   self-signed certificate instead of ad hoc, so that macOS can keep Screen
   Recording, Accessibility and Input Monitoring grants across updates.
   Certificate: common name "Workstation Fabric", RSA 3072, valid until
   2046-12-13, SHA-1 fingerprint `772947B9FDB77C8E20A691A7D133128DC1052D44`
   (the constant `MAC_CERTIFICATE` in `crates/xtask`; empty, signing fails
   closed). Secrets `WSF_MAC_CERTIFICATE` (base64 of a PKCS#12 encrypted with
   PBE-SHA1-3DES and a SHA-1 MAC, the form macOS's `security import` reads)
   and `WSF_MAC_CERTIFICATE_PASSWORD` in `release`, used only by a macOS job of
   its own, `sign-macos`, with Apple's tools only. Each program keeps the
   designated requirement codesign derives from its identifier and the
   certificate, never the code's hash (`cdhash`), and the job checks that each
   requirement is exactly that. Changed on 2026-12-18: no separate probe on
   a Mac comes first; the first real update between two releases shows
   whether grants survive and what the first open of a downloaded copy
   shows. If grants do not survive, the fallback is allowing the app again
   after each update. A stolen certificate and password let a program that
   can already run on a Mac be signed under this project's identifiers and
   keep the grants given to Workstation Fabric. Replacing the certificate
   costs every Mac one new allow and needs the constant changed. Packages made
   locally with `xtask package` and `xtask installers` stay signed ad hoc.
9. **HTTPS:** ureq 3 (`rustls-no-provider`), rustls with `ring` (D12) and the
   OS's root certificates through rustls-native-certs, all in one crate,
   `wsf-update`, the only crate with an HTTP client. HTTPS only, no proxy, at
   most 3 redirects, only to github.com and release-assets.githubusercontent.com
   (the chain GitHub answered on 2026-12-18) or to a path on the same host.
   Caps: the feed 64 KiB and 30 s, a file 128 MiB and 10 minutes. ureq 3.6.0,
   rustls-native-certs 0.8.5 and minisign-verify 0.3.2 add 10 crates to the
   lock across the four targets (schannel on Windows, security-framework on
   macOS, openssl-probe on Linux). ureq turns on rustls's TLS 1.2 support for
   the whole workspace; peer connections still allow TLS 1.3 only, which their
   configurations set explicitly.
10. **Privacy:** the Privacy section of [SECURITY.md](SECURITY.md) says that
    nothing leaves the local network except an update check or download the
    user asks for, which goes to GitHub only and shows GitHub the internet
    address and the installed version.

`latest.json` is not signed. A changed feed can withhold updates or show other
notes; it cannot make the updater accept a file that is unsigned, older, or
meant for another format, version or platform, because the signed comment
names the exact file ([SECURITY.md](SECURITY.md), "Updates").

Would change: a release key that must be replaced (a release that trusts both
keys comes first), GitHub serving release files from another host, or the
first update on a Mac showing that grants do not survive (decision 8).

## D42. A new Windows decoder may give its first picture late (2026-12-20)

Decided without review on 2026-12-20.

Open problem 8 in [PROGRESS.md](PROGRESS.md): under CPU load, Microsoft's
H.264 decoder sometimes answered the first frame after it was created (and,
in one earlier failure, the first after a flush) with "needs more input" and
no picture. `MfDecoder` called that frame undecodable, flushed and waited for
another keyframe. A trace showed the picture was late, not lost: it came out
with the next frame's input. Once the decoder had given a picture, every
later frame gave its own at once, in every run that was traced.

Options tried, each under 24 to 40 busy loops on the test PC's 20 threads:

- Draining the decoder after a frame without a picture: the next predicted
  frame failed, because a drain also drops the decoder's references.
- One decoder thread (`CODECAPI_AVDecNumWorkerThreads`): 0 failures in 200
  runs of the test alone, but 2 in 26 runs of the video tests together.
- Telling the decoder that streaming starts (`MFT_MESSAGE_NOTIFY_START_OF_STREAM`):
  3 failures in 38 runs.
- Accepting late pictures for every frame, named by their sample time: after
  damaged input the decoder gave a picture the time of the damaged frame
  before it, so names cannot tell a late picture from a damaged one, and a
  predicted frame drawn from garbage would have been shown.
- Waiting or asking again: the project's rules forbid both.

Chosen: until a new or flushed decoder has given its first picture, it may
hold up to four frames from a keyframe on (`MAX_LATE`); the first picture
then comes with a later frame, and the newest one is shown. Frames other than
keyframes are refused before they reach a new or flushed decoder; they could
not be decoded anyway. After the first picture nothing changed: a frame
without its picture is damaged, the decoder is flushed and the viewer waits
for a keyframe. In a stream the cost is that the first picture can show one
frame later under load; before, the stream lost it and asked for a keyframe.

Would change: a late picture after the first one, or more than four frames
before it, in any run.

Amended on 2026-12-20: after the first picture, a picture whose sample time is
not the frame just given is damage as well. Under load, in 60 runs of the
Windows decoder tests, one damaged predicted frame per run brought back the
picture before it, which was shown as its own; no keyframe ever did
(PROGRESS.md, "Review of the decoding and display code").

## D43. The Linux viewer: NVDEC and a Wayland window drawn with wgpu (2026-12-20)

Decided without review on 2026-12-20.

1. **Decoding through NVDEC with NVIDIA's own parser.** `libnvcuvid.so.1` is
   opened at run time like the other system libraries of D34, with its
   functions and structs declared by hand from nv-codec-headers n12.0.16.1 and
   their sizes and offsets pinned against what gcc printed. NVIDIA's parser
   reads the bitstream, so `wsf` writes no slice parsing of its own. With no
   display delay and each frame as one packet marked as a whole picture, every
   frame gives its picture inside its own call: 30 of 30 frames in a probe in
   WSL2 on 2026-12-20, then every frame of the gated test. The picture is copied
   to host memory and uploaded to the window's GPU; sharing it between CUDA and
   Vulkan saves both copies and comes when a measurement asks for it. H.264 and
   HEVC, 8-bit 4:2:0. The keyframe rule of D42 applies: frames other than
   keyframes are refused until a keyframe gave a picture.
2. **AMD and Intel GPUs have no Linux viewer yet.** VA-API decodes but does not
   parse: `wsf` would read slice headers and keep reference lists itself, on
   input from peers, and nothing here can run VA-API (the test machine's user
   is not in the `render` group). Chosen over building it unrun. When it is
   built it is not offered until it has run on a GPU, as with NVENC's HEVC
   (D34). Rejected: FFmpeg or GStreamer (LGPL), a software decoder (ships a
   codec). Amended 2026-12-20: built in D47, offered only with
   `WSF_VAAPI_DECODE=1` until it has run on a GPU.
3. **Native Wayland, X11 later.** The window is an xdg-shell toplevel made
   fullscreen on the output that shows the monitor, through libwayland-client
   opened at run time (`wayland-client` with its system backend), sized in
   physical pixels with the fractional scale and viewporter protocols where
   the compositor offers both, else the output's integer scale. X11 sessions
   are refused with a message, as the Linux source refuses them. Drawing is
   wgpu (Vulkan) with the Windows shader written in WGSL.
   wayland-client and wgpu were in `Cargo.lock` already through the app; `wsf`
   still links only libc, libm and libgcc_s. Wayland lets no client refuse the
   focus, so the window probably takes it when it opens, unlike on Windows.
4. **Present modes that never wait for the compositor:** Mailbox, else
   Immediate. FIFO waits for a frame callback that a hidden window never gets,
   which would stop the playing thread until it shows again, so a driver that
   offers only FIFO cannot show displays (changed after the review of
   2026-12-20; wgpu's GL backend, which offers only FIFO on Wayland, is no
   longer used).
5. **One to one pixels by default (D27).** `view` without a size and the app
   asked for a virtual display of the monitor's size in pointer units, which
   on Wayland and macOS are logical, so a scaled monitor got a picture scaled
   up. `DisplayViewer::native_mode` now gives the size in pixels (the default
   keeps the size in pointer units, right on Windows); the service keeps it
   per screen from its screen poll and sends it in snapshots.
6. **Screens without the remote desktop session.** On Wayland `screens()`
   came only from the remote desktop session, which starts with input
   injection. Without it the outputs' logical rectangles are used, so a viewer
   with `--no-inject` can choose a monitor.
7. **Odd sizes are refused.** NV12 needs an even width and height here; a
   stream of an odd size fails with a message.

Would change: a Linux PC with an AMD or Intel GPU to test on (VA-API
decoding), a compositor that refuses the window or its size, or a measurement
that asks for the copies to go.

## D44. NVENC answers a refresh from a frame the viewer has (2026-12-20)

Decided without review on 2026-12-20.

Until now every refresh from NVENC on Linux was a keyframe, and HEVC's
keyframe after a bitrate cut came out coarse (D34). NVENC can take frames out
of use (`nvEncInvalidateRefFrames`). The encoder now keeps as many earlier
frames as level 5.1 allows at the stream's size (16 for H.264 at 1920x1080,
12 at 2560x1440, 5 at 3840x2160; 15, 11 and 5 for HEVC), and answers
`Refresh::From(n)` for a frame `n` it still keeps by dropping the frames after
`n` and predicting from `n`. Any other refresh is a keyframe, as before.

Measured on 2026-12-20 in WSL2 on the RTX 3080 with the generated pictures of
D34, frame 39 lost and a refresh from frame 38 at frame 40, after the bitrate
cut: H.264 at 1278x720 10481 bytes (the keyframe before: 14442 bytes,
39.9 dB), HEVC 11060 bytes (before: 28283 bytes, 24.7 dB), and from the
refresh on every picture at least 41.5 dB. NVDEC decoded these streams without
frame 39. Microsoft's decoders on the CPU and on the GPU decoded such streams, made with four kept frames, H.264 and
HEVC (59 pictures, no error, frame 40 at 41.5 and 41.8 dB). VideoToolbox was
not tried. Encode times stayed as before (median 1.8 ms at 720p, 3.0 ms at
1080p).

HEVC stays off: a refresh after a loss is now as good as with H.264, but a
keyframe, which a stream still needs after a decode error or when the frame
named is no longer kept, is still coarse after a bitrate cut, and HEVC's P
frames were no better than H.264's on these pictures. It returns if real
desktop content shows a gain.

Rejected for now: NVENC's long-term references, as VideoToolbox uses them
(D25): they reach back further but need more declarations and their own
bookkeeping; kept frames cover a refresh that comes within the frames above.

Would change: a refresh that names a frame older than those kept in real
streams, or a decoder that refuses a stream with a lost frame.

## D45. The macOS viewer: VideoToolbox and a panel per monitor (2026-12-20)

Decided without review on 2026-12-20.

1. **Decoding:** `VTDecompressionSession`, synchronous, from the stream's own
   parameter sets (split off in `bitstream`, with limits on their number and
   size and seeded damaged-input tests on every OS), into BGRA pixel buffers
   backed by IOSurfaces. VideoToolbox converts with the color description that
   Core Media reads from the stream. One picture per frame; anything else, an
   error status, a dropped frame or a picture of another size than the stream
   is damage, after which the session is dropped and a keyframe is needed
   (D42's rule). The coded and shown sizes are checked against 8192 pixels
   before a session is made.
2. **Showing:** a borderless, non-activating `NSPanel` per viewed monitor,
   above the menu bar and the Dock, on all spaces, ignoring the mouse, never
   key; the picture is the contents of a layer without animation, one to one
   with nearest filtering at the monitor's pixel size, else scaled on black.
3. **The main thread:** AppKit needs it, and `wsf` used it for tokio. On
   macOS only, `wsf run` and `wsf service` now run AppKit's loop on the main
   thread as an accessory app (no Dock icon, no menu bar) and the runtime on
   another thread; the exit codes and messages stay. Other commands, and a
   process without a login session (over SSH), keep the old path. This touches
   the only path proven on hardware (the Mac as a source) and has not run.
4. **App Nap:** the process holds an activity that keeps macOS from slowing
   it (user initiated, idle system sleep still allowed). Rejected: leaving it
   to App Nap, which slows the timers of apps that show nothing.
5. **Cursor:** the panel cannot hide the cursor. While the Mac controls a peer
   through the picture, the local arrow stays parked in the middle of that
   monitor (D28), on top of the peer's cursor in the picture (D32). Hiding it
   from a background app needs private API.
6. **Default size:** `native_mode` gives the monitor's size in pixels at
   100 % scale, as on Linux. Asking a peer for a HiDPI display instead (so
   that text keeps its size) is left open.
7. **Sizes:** `decoders()` reports 8192 for each codec that decodes in
   hardware; VideoToolbox gives no limits.

Would change: the Mac tests (PROGRESS.md) showing a picture upside down, a
fade, wrong colors, a stolen focus, or the Mac as a source behaving otherwise.

## D46. Linux keeps the display awake through the Inhibit portal (2026-12-20)

Decided without review on 2026-12-20.

While a display stream runs or a device is controlled, `wsf run` and
`wsf service` hold a request that keeps the screen saver, the display timeout
and suspend away, as on Windows and macOS. On Linux it is the `Inhibit` call of
the desktop portal (`org.freedesktop.portal.Inhibit`, flags idle and suspend)
through `ashpd`, already in the tree for the screen cast and remote desktop
portals; its `inhibit` feature adds no crate to `Cargo.lock`. The request is
closed when the stream and control end, and the portal also drops it when the
connection that made it closes. If it cannot be made, `wsf` asks again only
after the stream and control have ended once (changed after the second review
of 2026-12-20: it asked every second, each time with a thread, a runtime and a
D-Bus connection).

Rejected:

- `org.freedesktop.ScreenSaver.Inhibit` on the session bus: not every desktop
  offers it, and it does not cover suspend.
- The Wayland idle inhibit protocol: it holds only while a surface of the
  client is visible, so it covers a viewer's window but neither a source nor a
  controlled device.
- `systemd-inhibit` or logind's `Inhibit`: they keep the system from sleeping,
  not the screen from blanking.

Would change: a desktop without the portal's Inhibit interface (wlroots
compositors without a backend that implements it), where `wsf` prints that it
cannot keep the display awake, as before.

Amended by D84: on wlroots compositors an idle inhibitor is held instead, on a
surface that sway and Hyprland count as visible.

## D47. VA-API decoding for AMD and Intel viewers (2026-12-20, point 5 amended by D80)

Decided without review on 2026-12-20.

D43 left Linux viewers with AMD or Intel GPUs without a decoder: VA-API
decodes but does not parse, so the application reads the slice headers and
keeps the reference frames, on input from peers.

Options:

- `wsf` parses and keeps the references itself, as FFmpeg and GStreamer do
  for VA-API. Chosen. Nothing here can run VA-API (the test PC's WSL user is
  not in the `render` group), but the parsing can be checked without it:
  NVIDIA's parser reads the same streams and tells its decoder what it found.
- FFmpeg, GStreamer, a software decoder: rejected as in D43.
- Waiting for a PC with such a GPU: the parsing is most of the work and can
  be tested now.

Chosen:

1. **Where:** the parser, the decoding process and the buffers of VA-API in
   `wsf-platform/src/h264/` (`syntax`, `dpb`, `va`), compiled and tested on
   every OS; the calls to the driver in `linux/vaapi/decode.rs`, which reuses
   the encoder's library loading, display, render-node search and buffers.
   The structs are declared by hand and their sizes, offsets and bit fields
   pinned against what gcc printed for `va/va.h` of libva 2.23 (D34).
2. **What decodes:** H.264 frames, 8-bit 4:2:0, Constrained Baseline, Main
   and High, all decoded with `VAProfileH264High`; I and P slices, CAVLC and
   CABAC, several slices a frame, order counts of types 0, 1 and 2, the
   sliding window and memory management operations 1 to 6, long-term frames,
   list modifications, weighted prediction and scaling lists. Gaps in
   `frame_num` are filled with made-up frames whatever the sequence allows: a
   refresh from a kept frame (D44) leaves one. At most as many are made as
   the sequence keeps. Each frame gives its picture at once; without B slices
   decoding order is display order.
3. **Refused as damage:** B, SP and SI slices (no source here makes B slices,
   and nothing here could test list 1), interlaced coding, slice groups,
   4:2:2, 4:4:4 and monochrome, more than 8 bits, lossless coding, other
   profiles, MVC and SVC units, data partitioning, more than 256 slices a
   frame, parameter set ids out of range, coded sizes above what the driver
   reports and above 8192, values out of their range, anything that reads
   past a unit, list entries and markings that name no frame, more than 36
   memory management operations in a slice, order counts beyond 32 bits, a
   new sequence without an IDR picture, slices of two pictures or out of
   order, and a CABAC slice whose header does not end where its alignment
   bits say. Redundant slices are skipped. Added after the second review of
   2026-12-20: P slices in a sequence that keeps no frames, a P slice whose
   list 0 names a made-up frame on a surface nothing was decoded into (its
   memory was never written), and a picture the driver reports damaged
   (`vaSyncSurface` or `vaQuerySurfaceStatus` answer
   `VA_STATUS_ERROR_DECODING_ERROR`; the macroblocks that
   `vaQuerySurfaceError` names go into the message). Some drivers conceal
   errors and report nothing; their pictures are shown and predicted from.
   After a refusal everything is forgotten, and the viewer waits for a
   keyframe with its parameter sets (D42's rule), as NVDEC does.
4. **`slice_data_bit_offset`:** the slice data buffer is the escaped unit
   from its header byte; the offset counts the bits from that byte to
   `slice_data()` without emulation prevention bytes, and not the alignment
   bits of CABAC, as `va.h` says. The count is checked against the lengths
   the Linux source's own header writer gives, and in CABAC slices against
   their alignment bits. Scaling lists go to VA-API in raster order, as
   `va.h` says.
5. **Not offered until it has run on a GPU:** the viewer uses NVDEC wherever
   it decodes anything, and VA-API only with `WSF_VAAPI_DECODE=1`, as NVENC's
   HEVC waits (D34).

Checked on 2026-12-20: in WSL2 on the RTX 3080, NVENC's H.264 of generated
pictures at 1280x720 (order counts of type 2, 16 kept frames, CABAC) went to
NVIDIA's parser and to `wsf`'s, one stream with a keyframe at frame 30 and one
with the refresh of D44 (frame 39 never given, frame 40 predicted from 38).
For all 119 pictures both gave the same `frame_num`, order counts, reference
flag, number of slices, parameter set fields, scaling lists and kept frames,
with the frame made up for 39; list 0 of frame 40 starts with frame 38. On
Windows, three streams of Microsoft's encoder (30 frames of three slices, two
in CAVLC, one in CABAC) parse and plan, the CABAC headers ending at their
alignment bits.

Would change: a run on an AMD or Intel GPU, which offers it by default; a
driver that wants another bit offset or scaling list order; a source that
sends B slices.

## D48. Opus through `opus-pure` 0.2.6 (2026-12-20)

Decided without review on 2026-12-20.

Audio streams are Opus, encoded and decoded by `opus-pure` 0.2.6: pure Rust,
no build script, no dependencies, BSD-3-Clause (allowed by `deny.toml`),
encoder and decoder with SILK, CELT and hybrid. Its README documents
byte-exact agreement with libopus 1.6.1 for SILK and the integer API, 433 of
440 stream configurations above 100 dB SNR against libopus, a robustness sweep
and fuzz targets on the decoder. It uses `unsafe` only in SIMD kernels. Its
own 400 tests passed on the Windows PC on 2026-12-20. Its source uses no files,
network, processes or environment outside a test-only SIMD report. Like
libopus, its license points to the royalty-free patent licenses that
Xiph.Org, Microsoft and Broadcom declared for Opus at the IETF; they are in
`THIRD_PARTY_LICENSES.md`.

Settings: 48 kHz, 10 ms frames (480 samples), `Application::RestrictedLowDelay`
(CELT only, 2.5 ms look-ahead), constant bitrate. System audio in stereo at
128 kbit/s, the microphone in mono at 64 kbit/s. No DTX: the listener reads the
source's clock from a steady packet rate. A 1 kHz tone comes back at 43 dB SNR
at both rates (measured 2026-12-20).

Trust boundary: before a packet from a peer is decoded, its TOC byte must say
one CELT frame (code 0) of 10 ms at 48 kHz, configuration 18, 22, 26 or 30
(amended 2026-12-20 after a review: SILK and hybrid configurations of 10 ms
passed before, though no source sends them, and reached decoders nothing
else uses), and the packet must be 1 to 1276 bytes (the TOC and a frame of at
most 1275). Anything else counts as lost and is concealed, in one 10 ms step,
as a missing packet is. `opus-pure` fixed a panic when concealing frames
longer than 20 ms; frames stay at 10 ms. After decoding, non-finite samples
become 0 and the rest is clamped to ±2 before the mixer. A seeded test feeds
random bytes behind each of the four accepted configurations, flipped bits,
truncations and wrong TOCs through that path: no panic, and every sample
finite and bounded. It also showed that damaged packets can decode to
samples beyond ±2. Should the codec panic all the same, the output's thread
catches it: the frame is concealed as silence and the track gets a new
decoder, which costs one frame and the decoder's state, not the output.

Rejected:

- `opus` 0.4 and `opusic-sys`: libopus through cmake or a system library. The
  Linux gate cannot install either, and the macOS type-check's stand-in C
  compiler would hide whether it builds.
- `rusty-opus`: the crate `opus-pure` started from, without the fixes it lists.
- `mousiki`: documents known gaps.
- Raw PCM only: about 1.5 Mbit/s per stereo stream. It may come later as an
  option for wired links.

Would change: a defect in `opus-pure` that its maintainer does not fix, or a
measured CPU cost that matters next to libopus.

## D49. Audio streams (2026-12-20)

Decided without review on 2026-12-20. Words used: the *source* captures a
sound, the *listener* plays it.

1. **Pull, as D29.** The listener asks; the source dials the media connection;
   no peer can push sound. Two permissions per peer, both off by default and
   independent of the others: `audio` (the peer may hear this device's system
   audio) and `microphone` (the peer may hear its microphone). Withdrawing
   either ends its streams at once; unpairing ends all. Both ends print a line
   when a stream starts and ends. Virtual microphones (a received microphone
   as an input device for other apps) are not built: Windows needs a kernel
   driver, macOS an installed HAL plug-in; Linux could use a PipeWire source
   node later. A received microphone plays on the listener's output like any
   other sound for now.
2. **Wire: protocol minor version 1.** A 0.1.1 peer (minor 0) closes the whole
   session on an unknown `StreamOpen` variant, so a node sends
   `StreamOpen::Audio` only when `min(local, remote) >= 1`, from the peer's
   `Hello`, and otherwise reports that the peer's version cannot stream
   audio. Variants are only appended. The request names the stream and the
   source; the source answers `Accepted` with the codec, channels, bitrate and
   frame length, `Rejected` with a reason, or `Ended` as its last frame.
   Stream numbers are random and never one that a display or audio stream of
   that peer waits for, so the media connections of both kinds share one
   table.
3. **Transport.** The same media connection as a display stream (D24: its own
   QUIC connection, ALPN `wsf-media/1`, `MediaOpen`, constant congestion
   window), datagrams only. Each datagram from the source carries the Opus
   packet of frame `seq` and, when it exists and fits, that of `seq - 1`, so
   a single loss costs nothing. Every 100 ms the listener reports the newest
   frame, the frames it concealed and its buffer delay. The source stops
   sending while reports have been silent for 500 ms (2 s before the first)
   and resumes when they return. Frames count on while it does not send, so
   frame numbers stay on the source's clock.
4. **Jitter buffer** per stream on the listener: frames by number, late ones
   and duplicates dropped, at most 2 s held. A frame's lateness is its arrival
   minus its send time on the source's clock (frame number × 10 ms), minus
   the smallest such difference of the last 2 s. The target delay is the 95th
   percentile of the lateness of the last 2 s plus 10 ms, within 20 to 200 ms.
   The buffer delay is how long a frame of lateness 0 waits until the output
   needs it: the output's next buffer and the resampler's look-ahead count as
   needed, which a first version without them showed (frames turned late in
   bursts when the output's period and the frames lined up badly). A missing
   frame is concealed when it is due; more than 100 ms above the target drops
   whole frames back to it. Added after a review on 2026-12-20: 30 frames out
   of line one after the other (late, or more than 2 s ahead of the newest)
   mean that the source's frames no longer line up with what plays, as after
   a capture that paused 500 ms and numbers on where it stopped, or a jump of
   the numbering. The buffer then starts again from them: what it held and
   the timing of earlier arrivals are dropped, the run's arrivals set the new
   timing, and playing resumes once a frame waited for the target. The run's
   arrivals do not move the target while it lasts; a shorter run (a jitter
   spike) is counted afterwards. In the simulation the delay is within a frame
   of its target 320 to 330 ms after such a pause or jump, and within 3 ms
   after 3 s; before, the frames of a paused capture stayed late until the
   drift correction's 0.5 % closed the distance, minutes later, and a single
   frame far ahead dropped everything held. The target is computed at most
   every 100 ms, without allocating, and a listener lets through at most 200
   datagrams a second of a stream, 100 at once after a stall, before it takes
   the mixer's lock, so a peer that floods cannot hold the mixer for the
   others.
5. **Drift compensation:** a PI controller on the buffer delay minus its
   target, smoothed over 0.5 s, sets a correction of the playback rate within
   ±0.5 % (±5000 ppm). Gains 0.6 /s and 0.09 /s² give a critically damped loop
   that settles in about 5 s in the simulation. Gains, clamp and smoothing are
   named constants in `audio/drift.rs` for a hardware session to tune. In a
   simulated minute with the source's clock 200 ppm fast or slow, 0 to 20 ms
   of jitter and 2 % loss both ways, the delay stays within 1.6 ms of its
   target from 10 s on, the mean correction within 18 ppm of the drift, no
   frame is late, and only frames whose two datagrams were both lost are
   concealed, give or take one. Without the correction the delay drifts 11 ms
   in the same minute.
6. **Resampler:** an own windowed-sinc interpolator, no new crate: a table of
   256 phases of 64 taps (Kaiser window, β 9, cutoff 0.9 of the lower Nyquist
   frequency), linear interpolation between neighbouring phases, a variable
   ratio. `rubato` is not in `Cargo.lock` and had five major versions in 2026.
   Measured: 103 to 109 dB SNR for sines of 1 and 15 kHz, from 48 to 44.1 kHz
   and to 48 kHz × (1 + 200 ppm), gain within 0.01 dB; 91 dB of attenuation
   above 22 kHz when going to 44.1 kHz; no click when the ratio jumps. The
   same resampler, with a fixed ratio, brings a capture to 48 kHz. Its length
   is fixed, so above 48 kHz the transition band widens (noted in the code).
7. **Mixer:** one output for all streams, at the output's rate and channels.
   Each stream has its decoder, jitter buffer, resampler, volume (0 to 100,
   gain `(volume / 100)²`, default 100) and mute. The sum is clamped to ±1.
   Mono goes to every channel; stereo to mono is averaged. The output's
   callback pulls; the mixer sits behind one lock. The output opens with the
   first stream and closes with the last. Amended 2026-12-20 (D51, D52): one
   mixer per destination, the speakers or the virtual microphone, and a
   thread of `wsf` mixes into a ring that the output's callback only copies
   from; the callback no longer takes the mixer's lock.
8. **No loops:** received audio is only played, never sent on. System audio
   capture must leave out what `wsf` plays; an adapter that cannot does not
   offer system audio (Linux for now).
9. **Adapter traits** in `wsf-core::audio`, object safe: an `AudioHost` lists
   the sources it captures and opens a capture (chunks of interleaved f32 in
   the device's format, on the adapter's thread) and an output (a callback
   that fills interleaved f32, on the adapter's thread). Dropping a stream
   stops it; a stream reports a failure, such as a lost device, so the node
   ends the stream and its listener retries. A synthetic host (a tone per
   source, an output that only counts) serves the tests and
   `wsf run --test-audio`.
10. **Node:** listens are stored in `layout.json` with their volume and mute,
    and asked for whenever the peer is connected, with the display
    assignments' retries (1 s doubling to 15 s, quick again after 10 s of
    playing). One stream per peer and source each way; at most 16 listens and
    8 streams sent. The source checks the permission for each request and on
    every change. A `layout.json` edited by hand is bounded when it is read:
    the first listen of each peer and source, at most 16, volumes at most 100.
    Amended 2026-12-20 (D51, D53): a listen also stores its destination, and
    the echo guard can hold a listen back or refuse a request.
11. **Console and app:** `listen`, `unlisten`, `volume`, `mute`, `unmute` and
    `audio`; `allow` and `deny` take `audio` and `microphone`. The app shows
    two more permission rows and tray checks, and a "Play its sound here"
    switch per device. A mixer page is next. Amended 2026-12-20 (D51): the app
    has a Sound page, and `listen` takes a destination.

Would change: hardware tests that hear clicks, drift the corrections cannot
follow, or a delay that Wi-Fi needs above 200 ms.

## D50. Audio adapters per OS (2026-12-20)

Decided without review on 2026-12-20. Nothing here has played or recorded a
sound on Windows or macOS; the Linux streams ran against a private PipeWire
daemon in WSL2 with no devices. `wsf_platform::audio_host()` gives each OS's
adapter; `wsf run` and `wsf service` take it at start and print what it
cannot do, and no device opens until a stream needs it. `--test-audio` keeps
the synthetic host.

1. **A capture never pauses.** The source numbers frames by the samples it
   captured (D49), so a capture that pauses makes every later frame late at
   the listener, and only the drift correction's 0.5 % closes the distance,
   which takes minutes. WASAPI loopback gives no packets while nothing plays,
   so on Windows that is the normal case. When a device gives nothing for
   longer than 20 ms, or than two of its packets if they are longer, the
   adapter delivers silence for the time that passed on its own monotonic
   clock, at most 2 s at a time, and from then on at every check until the
   device delivers again; a packet marked silent is silence of its length,
   and frames the device reports as skipped are silence too. `audio::Gaps`
   in `wsf-core` does the arithmetic in whole nanoseconds and carries the
   remainder, so a minute of 20 ms steps gives exactly a minute of frames.
   The two packets matter: PipeWire's default quantum of 1024 frames comes
   every 21.3 ms, and a first version that waited a fixed 20 ms made up 3.8 s
   of silence a minute for such a device in a unit test. On Linux and macOS
   the device's callback only copies its samples into a lock-free ring of half
   a second, without allocating, and a thread of `wsf`
   (`wsf-platform/src/steady.rs`) hands them on, which encodes them, or fills
   the silence when 20 ms pass without any: their callbacks do not run at all
   while a device stalls. A device that
   later hands over what it held back adds that on top of the silence; the
   listener drops what lies more than 100 ms above its target (D49).
   Amended 2026-12-20 (D52): the thread no longer is woken by the callback;
   it looks every 5 ms. The Windows capture thread hands every chunk on the
   same way, through a passthrough that adds no silence of its own.
2. **Windows: WASAPI, shared mode, event driven.** System audio is process
   loopback (`ActivateAudioInterfaceAsync` on the process loopback device)
   of everything except the process tree of `wsf` itself, so what `wsf`
   plays is never sent back (D49, point 8). It exists from build 20348
   (Windows Server 2022, every Windows 11); before that `wsf` offers no
   system audio, because loopback of a whole device would capture what `wsf`
   plays. The microphone is the default capture endpoint, the output the
   default render endpoint, both of the console role, taken when the stream
   opens. Every client asks for 48 kHz float (stereo for system audio and
   output, mono for the microphone) and lets Windows convert from the
   device's own format (`AUTOCONVERTPCM` with `SRC_DEFAULT_QUALITY`). A
   20 ms buffer; one thread per stream in COM's multithreaded apartment and
   in the MMCSS task "Pro Audio". A device that disappears
   (`AUDCLNT_E_DEVICE_INVALIDATED`) ends the stream, and the listener's
   retry opens the new default. A stream does not follow a change of the
   default device while its own stays, on macOS neither; on Linux the
   session manager decides. A panic on the stream's thread is caught and
   ends the stream as a failure. Amended 2026-12-20 (D52): the capture's
   thread no longer encodes; it hands each chunk, its made-up silence
   included, to a thread of `wsf` through a ring, and the output's thread
   copies from the playback thread's ring. No virtual microphone: Windows
   needs a signed audio driver for one (D51).
3. **macOS: Core Audio.** System audio is a process tap (macOS 14.2): a
   private stereo tap of all processes except `wsf`'s own process object,
   unmuted (muted while it is read since D73), in a private aggregate device
   that holds only the tap, read with
   an IOProc. Before 14.2 `wsf` offers no system audio. ScreenCaptureKit's
   audio (macOS 13) was not used: it needs the Screen Recording permission
   and a display stream to carry the sound. The microphone and the output
   are the default input and output devices, each through an IOProc, in the
   device's own format; anything but 32-bit float linear PCM of 1 to 32
   channels is refused, and the core resamples (D49, point 6). Only the
   device's first stream is used; an output fills it and silences the others.
   A device that stops being alive, or whose nominal rate or stream format
   changes (a Bluetooth headset that switches profile, a rate set in Audio
   MIDI Setup), ends the stream, and the listener's retry opens it again as
   it is now. A capture's IOProc only copies the first stream's samples into
   a ring; a thread of `wsf` encodes them (point 1). An output's IOProc fills
   the HAL's buffer directly, under the mixer's lock (a known limit, see
   PROGRESS.md). A panic in an IOProc or a listener is caught and ends the
   stream as a failure. Amended 2026-12-20 (D52): an output's IOProc copies
   from the playback thread's ring and takes no lock that another thread
   holds. The device listeners are blocks on a serial dispatch queue of the
   stream (`block2` and `dispatch2` features of `objc2-core-audio`), each
   holding the stream's state; teardown sets a closing flag (no failure is
   reported after it), stops and destroys the IOProc, removes the listener
   blocks and runs an empty synchronous block on the queue, so a listener
   that had started has returned before the state goes. After a review on
   2026-12-20: an IOProc runs only the streams of its own scope
   (`kAudioDevicePropertyIOProcStreamUsage`), so playing into a device with
   an input, such as the virtual microphone or a headset, does not record
   (no prompt, no indicator; a device that refuses the property keeps its
   other streams, with a warning in the log); a restart of `coreaudiod`
   (`kAudioHardwarePropertyServiceRestarted`, which the plug-in's Install,
   Update and Remove cause) fails the stream, which then opens again; after
   the first failure an IOProc formats and locks nothing more, and an
   output's IOProc calls the fill without a lock. Type-checked only. A denied permission gives silence, not an error: macOS has no
   call that tells a process whether it may record system audio, and the
   microphone's status would need `objc2-av-foundation`, which is not in the
   tree. The bundle's `Info.plist` carries `NSAudioCaptureUsageDescription`
   and `NSMicrophoneUsageDescription`; the `.dmg` gets them through
   cargo-packager's `infoPlistPath`.
4. **Linux: PipeWire, opened at run time (D34).** The output is a stream of
   48 kHz stereo float with a latency of 480 frames and its callback on
   PipeWire's real-time thread; the microphone a stream of 48 kHz mono float
   from the default source. The session manager links both, and PipeWire
   converts. A chunk marked empty is silence of its length, and a chunk's
   offset counts modulo its buffer, as SPA says. A panic in a callback is
   caught (it would end the process at the C boundary) and ends the stream as
   a failure. System audio is not offered: a monitor of the output would also
   capture what `wsf` plays, and leaving it out would need `wsf`'s own sink
   and links of every other stream. The structs and the format's POD words
   are pinned against what gcc printed for PipeWire 1.6.2's headers.
   Amended 2026-12-20 (D54, D55): system audio is offered, as a capture that
   `wsf` links to each application's playback stream, leaving out its own
   and what they feed; the microphone ends when it records `wsf`'s own
   virtual microphone, which is a source node of the process.
   After a review on 2026-12-20: a stream reserves its samples for 8192
   frames (PipeWire's largest quantum) when it opens, and an output gives at
   most that many at once, so the real-time thread never allocates.

Checked: the pure parts (the build rule, the wave format, samples from
unaligned bytes, the version rule of macOS, the arithmetic of point 1, the
ring and its thread, a panic there and on the Windows stream's thread, the
audio format's POD words, which bytes of a PipeWire buffer are read and
when they are silence) by unit tests on Windows and in WSL2. The macOS code
is type-checked only.
In WSL2, a private PipeWire 1.6.2 daemon with only a dummy driver and a null
sink (`scripts/linux-pipewire-test.sh`): a 1 kHz tone through the output
came back from the sink's monitor with its amplitude, frequency and channel
order; a microphone stream with no source delivered silence at 48 kHz; 20
outputs opened and closed left no file or thread behind. A Windows test
that plays a quiet tone and records each source for a second is gated by
`WSF_LIVE_AUDIO_TESTS=1` and has not run.

Would change: a hardware session that hears clicks or gaps; a tap-only
aggregate device that never runs its IOProc (Apple's sample adds the output
device as the main subdevice); a device position under process loopback in
other units than frames, which would make the skipped frames of point 1
wrong; users with Windows 10 or macOS before 14.2 who need system audio; a
Linux design that keeps `wsf`'s own sound out of a monitor.

## D51. Sound in the app, destinations, the virtual microphone in the core (2026-12-20)

Decided without review on 2026-12-20.

1. **Destinations.** A listen plays on a destination: `speakers` (the
   default output, the default) or `virtual-mic`, an input device of this
   device that other apps can pick, such as a call app that should hear a
   peer's microphone. Any source may go to either. `layout.json` stores it
   with the listen (`"to"`, missing in older files, which load as
   speakers). `listen <id> [audio|microphone] [speakers|virtual-mic]`: the
   same listen with another destination ends its stream and starts it
   there, with its volume and mute; without a destination a stored listen
   keeps its own.
2. **One mixer, one playback thread and one device per destination.** The
   speakers open with their first stream and close with their last, as
   before. The virtual microphone opens with its first stream and closes
   only once no listen plays on it any more (unlisten, or a destination
   changed): an app that picked it keeps the device while the listen exists,
   also while the peer is away. A failure of either ends the streams on it,
   which retry as before.
3. **The virtual microphone's status is the host's.** `AudioHost` gains
   `virtual_microphone()` (`Ready`, `NotInstalled` for a plug-in the app
   could install, or `Unsupported` with the reason in plain words) and
   `open_virtual_microphone`, both with defaults that say unsupported.
   Windows says unsupported: it needs a signed audio driver. Linux and macOS
   said unsupported at first; since the same day Linux has a PipeWire source
   node (D55) and macOS a HAL plug-in (D56). The synthetic host has one that plays like its output but
   counts on its own counters, for tests and `--test-audio`. Asking for
   `virtual-mic` where it is not ready fails with the reason and stores
   nothing. The service's snapshot carries the status, read from the host
   each time, the destination of each listen and the gaps of each open
   destination.
4. **A Sound page in the app**, after Displays: for each paired device its
   sound and its microphone with a "Play here" switch, the state in plain
   words, volume as "−" and "+" in steps of 10, a mute switch, and "Play on:
   Speakers / Virtual microphone" where this device can have a virtual
   microphone (locked with the reason while it is not ready); who hears this
   device, with its two permissions and the streams it hears; and what this
   device can do with sound. Every action is one console line with full
   device IDs (D38). The tray gets "Play its microphone here" and, for each
   sound that plays, a submenu with "Muted" and volumes 25, 50, 75 and 100.
   The page asks for counters every second while a stream runs, as Displays
   does.

Rejected: a destination per source rather than per listen (a peer's
microphone to the virtual microphone and its sound to the speakers is the
case that matters); closing the virtual microphone with its last stream
(apps lose the device whenever the peer goes away); a virtual microphone
built from a loopback device that the user installs (another product's
driver, and its own loop risk).

Would change: a call app that needs the virtual microphone's format fixed
(rate or channels) rather than what the device gives; users who want more
than one virtual microphone.

## D52. Audio threads: a mixing thread and ring, hand-offs by polling (2026-12-20)

Decided without review on 2026-12-20. Words as in D49.

1. **Playback.** A thread of `wsf` per open destination renders: it
   decodes, resamples and mixes with the mixer into a ring of samples, one
   writer and one reader on atomics (`audio::Ring`, plain `std`, no
   `unsafe`). The device's callback only copies from the ring: no lock, no
   allocation, no wake, no call into the OS. On a shortfall it plays zeros
   for the rest and counts a gap; the console's `audio` and the Sound page
   show the gaps of each open destination. The callback publishes through
   atomics the format it was called with and the size of its last request.
   When the format changes, what the ring holds is dropped for as much
   silence in the new format, so the mixer goes on from where it had
   rendered to; dropping it alone made the mixer ask for frames it had
   already played, and conceal until the jitter buffer started again
   (300 ms of silence in a unit test).
2. **The thread polls.** It sleeps 5 ms (`POLL`) between refills;
   `std::thread::sleep` keeps that on Windows (high-resolution waitable
   timers since Rust 1.75), macOS and Linux. It keeps the ring at two of the
   device's requests plus two polls, at least 20 ms, and renders only what
   is missing. Between two refills a poll passes, and the calls of that time
   take a poll's samples plus one request; one request must be left for the
   call just before the next refill; the second poll covers a thread that
   wakes a poll late. For a device that asks 10 ms at once that is 30 ms,
   for PipeWire's 1024 frames 53 ms. The constants are named, to tune on
   hardware.
3. **The mixer's clock is when the samples play.** Replaced by D73 on
   2026-12-21: it left late frames no time at all. The thread renders for
   the time of the refill plus what the ring already holds, so the jitter
   buffer's delay and the drift loop measure what the listener hears. In a
   unit test in virtual time the tone starts after the jitter buffer's
   delay as late as when the callback mixed itself, within the 5 ms between
   a refill and the next call; rendering for the time of the refill plays it
   20 ms later. The refill is a function of the time and the mixer, which
   the tests drive without a thread. Volume and mute apply to what the
   thread renders next: up to a ring later (about 30 ms).
4. **Captures hand off by polling too.** The callbacks of Core Audio and
   PipeWire copy into a ring without waking anyone (`Thread::unpark` on
   Core Audio's real-time thread was unverified); the thread that encodes
   looks every 5 ms and keeps the 20 ms quiet rule of D50 point 1. On
   Windows the capture thread keeps its position-aware silence (quiet
   times, silent packets, skipped frames) and hands every chunk, silence
   included, to the same thread in a passthrough mode that makes up nothing
   more; the encoder no longer runs on the MMCSS thread. Its ring holds
   2.5 s, so the 2 s of silence made up at once after a stall fit; a full
   ring drops the chunk and logs at debug level how many samples it dropped.

Rejected: waking the thread from the callback (a futex or a semaphore post
on a real-time thread, which this design avoids altogether);
`park_timeout` (not precise on Windows); a lock-free queue crate (no new
dependency for 80 lines of atomics); a ring sized per format (the callback
cannot wait for a new one; a fixed 2.7 s of 48 kHz stereo holds every
target of the formats devices give).

Would change: use on real machines that hears gaps at 5 ms polls (shorter
polls, or a wake through the OS's own audio-thread facilities); a latency
budget that cannot spare the ring.

## D53. The echo guard (2026-12-20)

Decided without review on 2026-12-20.

A loop needs every hop to capture what that device plays. System capture
leaves out what `wsf` plays (process loopback on Windows, a process tap on
macOS, not offered on Linux yet), so a hop back through system audio only
happens through a leak elsewhere. A microphone can hear its speaker, or be
a loopback input. So the guard is about microphones: a device never both
plays a peer's microphone (on any destination) and sends its own
microphone to that same peer. Whichever came first wins.

- Listener side: before asking for a peer's microphone, a device that sends
  its microphone to that peer (a stream in any state) waits with "would
  make a loop: <peer> hears this device's microphone" and asks nothing. It
  asks again when that stream ends.
- Source side: a request for this device's microphone from a peer whose
  microphone this device listens to is refused with the new
  `AudioReject::Loop` (appended; protocol minor 1 has not been released and
  0.1.1 speaks minor 0, so no released peer parses audio replies) when that
  listen plays now, or asks right now and this device's ID sorts below the
  peer's: of two devices that ask at once, the lower ID's listen plays. A
  listen that waits (not connected, held back by the listener side, between
  retries) gives way, and its listener side then holds it back. A listen
  becomes "asking" under the same lock as its listener-side check, so a
  source never admits a request while its own listen slips out unseen.
  Changed on 2026-12-20 after a review: the first rule refused whenever a
  listen was stored, so once both devices stored one (B played A's
  microphone, A added a listen that waited, then the stream dropped for a
  restart or the network), each refused the other for good, against
  "whichever came first wins".
- A sound and a microphone in opposite directions, and two sounds, stay
  allowed: the main setup, a PC that plays a Mac's sound on a headset while
  the Mac hears the PC's microphone, keeps working.
- The rules are pure functions (`audio::loops`, and the source side's table
  in `node/audio.rs`), unit-tested; loopback tests with two nodes cover the
  waiting listen, the one that plays once the other side stops, two stored
  listens of which exactly one plays, one direction playing again after a
  reconnection, and a sound and a microphone in opposite directions.

Not detected: loops through three or more devices (A plays B's microphone,
B plays C's, C plays A's), and a loop through a system capture that leaks
what `wsf` plays, such as a default input that is a loopback device.

Rejected: echo cancellation (a DSP dependency and per-device tuning, and it
does not stop a loopback input); refusing any two streams in opposite
directions (breaks the main setup); a graph of all devices' streams
(needs a protocol to share it, for a case nobody has reported).

Would change: use on real machines that hears an echo through a path the
guard allows.

## D54. Linux system sound through links to each application's stream (2026-12-20)

Decided without review on 2026-12-20. Tested against a private PipeWire
1.6.2 daemon with WirePlumber 0.5 in WSL2, never on a desktop.

1. **A capture that `wsf` links itself.** The system sound is a capture
   stream of 48 kHz stereo float named `wsf-system`, connected without
   autoconnect, so the session manager links nothing to it. On the same
   connection `wsf` watches PipeWire's registry (globals and their removal)
   and links the output ports of each captured application stream to the
   capture's input ports through the link factory, with
   `object.linger = false`: the links go when `wsf` destroys their proxies,
   when a port goes, or with the connection. Applications keep playing where
   they did; the links only fan their sound out. After every change of the
   registry the wanted links are computed again: missing ones are made, the
   others destroyed. The capture never pauses: the hand-off thread fills
   silence while nothing plays (D50, point 1).
2. **Channels.** Front left to front left, front right to front right, mono
   and front center to both. Other channels (LFE, rear, side) are not linked,
   so a surround stream loses them. PipeWire mixes several links into one
   input port.
3. **Which streams.** A pure function over a snapshot of the graph
   (`linux/audio/graph.rs`, unit-tested): nodes of class
   `Stream/Output/Audio`, except
   - (a) nodes of clients whose `pipewire.sec.pid` is `wsf`'s process id.
     The server sets that property from the socket's credentials; a client
     cannot forge it. `application.process.id` and node names are the
     client's own words and decide nothing: another process's stream named
     `wsf-output` is captured;
   - (b) nodes with `node.link-group`: loopbacks, filter chains and echo
     cancellers, whose playback streams carry other streams, so capturing
     them would double those and could carry `wsf`'s own sound;
   - (c) nodes downstream of a node of this process: reachable from it
     through links and from a node to the others of its link group. A sink's
     monitor ports are ports of the sink, so whatever records a monitor of a
     sink that `wsf` plays into, or `wsf`'s virtual microphone (D55), is
     downstream too. Every node is visited once, so cycles end.
   A node is captured only once its own properties have arrived, since its
   global does not say whether it has a link group (point 4).
4. **What the registry carries.** Printed from the private daemon
   (`pw-cli ls`, which shows the registry's globals): nodes carry
   `object.serial`, `factory.id`, `client.id`, `node.name`,
   `node.description`, `media.class` and `priority.session` or
   `priority.driver` when set, but not `node.link-group` (`pw-dump`, which
   binds each object, shows it). So `wsf` binds every node
   (`pw_registry_bind`) and reads `node.link-group` from the node's info.
   Ports carry `node.id`, `port.direction` (`in`, `out`), `audio.channel`,
   `port.monitor = true` on monitor ports, `port.name`, `port.alias` and
   `port.group`. Links carry `link.output.node`, `link.output.port`,
   `link.input.node`, `link.input.port`, `client.id` and `factory.id`.
   Clients carry `pipewire.sec.pid`, `.uid`, `.gid`, `.label`, `.socket`,
   `application.name` and `pipewire.access`. `pw-loopback` put both nodes of
   a loopback in one client.
5. **Calls through the method tables.** `pw_core_get_registry`,
   `pw_core_create_object`, `pw_registry_add_listener`, `pw_registry_bind`
   and `pw_node_add_listener` are `static inline` in the headers of PipeWire
   1.0 and older (Ubuntu 24.04 ships 1.0), so no library exports them there;
   1.6.2 exports them, but `wsf` does not depend on that. They are called as
   the inline functions do: through `struct spa_interface` at the start of
   the proxy, its callbacks' method table and their data as the first
   argument. Checked against the headers of the 0.3.0 and 1.0.0 tags (in
   1.0.0 these calls are still inline functions or macros): the members and
   order of `pw_core_methods`, `pw_registry_methods`, `pw_registry_events`,
   `pw_node_methods`, `pw_node_events` and `pw_node_info` are those of
   1.6.2, and the tables' version fields are 0 in all three;
   `spa_interface`, `spa_callbacks` and `spa_hook` were compared for 0.3.0.
   Sizes and offsets are pinned against what gcc 15.2 printed for the 1.6.2
   headers.
   `pw_proxy_destroy` and `pw_stream_get_node_id` are exported in every
   version.

Checked: unit tests of the rule (a plain application with its channels,
mono and front center to both and LFE left out; `wsf`'s own streams, also of
a second connection; another process with `wsf`'s names; an application
into a filter; a chain downstream of `wsf` without link groups; an
application that records the virtual microphone and plays it on through its
link group; a cycle; a node before its properties arrive). In the private
daemon, another process played 440 Hz (0.3 left, −0.15 right) while this
process played 1 kHz at 0.25 into the null sink, which the sink's monitor
showed at 0.25: the system sound held 440 Hz at 0.3000 and 0.1500 with right
−0.5 times left, and 1 kHz below 0.00001. Then this process played its
1 kHz into a `pw-loopback` filter whose stream carried it into the sink: the
same.

Not covered: an application that records a monitor of `wsf`'s sound or its
virtual microphone and plays it back itself, without a link group (nothing
in the graph says that its playback carries what it recorded); a chain made
by hand with `pw-link` through a client without a link group; the moment
between a new link that puts a stream downstream of `wsf` and the removal of
its links (one turn of the loop); a link that the factory accepts and then
fails, which is not retried; sandboxed packages whose PipeWire permissions
hide other clients or forbid links (not tested).

Rejected: the monitor of the default sink (holds `wsf`'s own sound); a sink
of `wsf`'s own with every other stream moved there and looped back to the
speakers (reroutes the user's sound and fights the session manager); the
portal's per-application capture (not released); telling streams apart by
`application.process.id` or names (set by the client).

Would change: use on a desktop that shows streams missing or doubled, a
filter that carries `wsf`'s sound without a link group, or a sandboxed
package.

## D55. Linux virtual microphone: a PipeWire source node (2026-12-20)

Decided without review on 2026-12-20. Tested against the private daemon of
D54, never on a desktop.

1. **The node.** An output stream of 48 kHz mono float with
   `media.class = Audio/Source`, `node.name = wsf-virtual-microphone` and
   `node.description = "Workstation Fabric microphone"`, connected without
   autoconnect, its callback on PipeWire's real-time thread. Other
   applications pick it as a microphone; nothing is installed. It exists
   while the core holds it (D51, point 2) and goes with the process.
   `virtual_microphone()` reports `Ready` whenever libpipewire loads. This
   replaces "Linux says unsupported for now" of D51, point 3.
2. **`priority.session = -1`.** WirePlumber 0.5 makes the source with the
   highest `priority.session` the default (falling back to
   `priority.driver`, else 0), counts sinks (their monitors) as candidates,
   and keeps the earlier node on a tie. In the private daemon a source at −1
   lost to the null sink and to a source without a priority, beat one at −2
   that came later, and became the default when it was alone; a source at 1
   beat the null sink. So the virtual microphone becomes the default only
   when there is no other source or sink, and then the microphone check
   below applies. Rejected: no priority (ties with other virtual sources and
   sink monitors, decided by their order) and any positive value (beats sink
   monitors and virtual sources, and so becomes the default without a
   microphone).
3. **No `node.want-driver` or `node.always-process` set.** PipeWire's streams
   set `node.want-driver = true` themselves (seen in `pw-dump`). In the
   private daemon the node ran as soon as a recorder linked to it and not
   while nobody recorded (no frame filled in 1 s); the core's ring then
   stays full and nothing grows (D52). `node.always-process` would run the
   playback thread for nobody.
4. **The microphone loop.** A default source that is the virtual microphone
   would send a peer its own sound back. The microphone capture watches the
   registry on its connection, and when a link from a node of this process
   (by `pipewire.sec.pid`) reaches it, it ends with "the default microphone
   is this device's virtual microphone"; the listener's retries meet the
   same error until the default changes. Only a direct link counts: a
   filter between them (a virtual source fed by the virtual microphone) is
   not detected, and the few milliseconds before the link shows in the
   registry may be sent.

Visible to every application of the user, as any PipeWire source:
whatever plays on it reaches any application that records it (D51).

Checked in the private daemon: the node appears as `Audio/Source` with its
description, `priority.session` −1 and `node.want-driver` true; a separate
client that records `wsf-virtual-microphone` got its 1 kHz at 0.2000 (0.2
fed); 20 opened and closed left no file or thread behind; with the default
source set to it (`pw-metadata`), the microphone capture ended with the
error above.

Would change: an application that does not list it, or treats it badly
because of the negative priority; a session manager other than WirePlumber
that picks it as the default.

## D56. The macOS virtual microphone: a loopback AudioServerPlugIn in Rust (2026-12-20)

Decided without review on 2026-12-20, when nothing here had run on a Mac. On
2026-12-22 it worked on one: `coreaudiod` loaded the plug-in from a release,
signed with the project's certificate, and a Slack huddle listed the device and
heard a PC's microphone through it.

1. **A loopback device, so Core Audio is the channel between `wsf` and the
   plug-in.** The plug-in publishes one device, "Workstation Fabric
   Microphone", with one output stream and one input stream, one channel of
   32-bit float at 48 kHz only. `wsf` plays what goes to the virtual
   microphone into the device's output with an ordinary output IOProc (the
   output path of D50, opened on this device by its UID instead of on the
   default output). The plug-in copies the mix of its output into a ring by
   sample time, and every application that records the device reads it from
   the input stream. No shared memory, Mach service, XPC or helper:
   `coreaudiod`'s sandbox and its user (`_coreaudiod`) make those hard, and
   the HAL already moves samples between processes. Rejected: a POSIX
   shared-memory ring (readable or writable by other local users unless the
   permissions fit both users; the sandbox's rules are undocumented); a Mach
   service (a per-user agent is not visible from `coreaudiod`'s bootstrap
   namespace, a LaunchDaemon needs root); C++ on libASPL (MIT and
   production-ready, but nothing here can compile or check it, and it adds a
   second toolchain to the release job); BlackHole (GPL).
2. **A Rust `cdylib`**, the workspace crate `crates/wsf-microphone`, empty
   but for its tests on other OS. The driver interface
   (`AudioServerPlugInDriverInterface`), the IO cycle's info, the CFPlugIn
   factory and `QueryInterface` are declared by hand from the macOS 11.3
   SDK's `AudioServerPlugIn.h` and `CFPlugInCOM.h`; `objc2-core-audio` 0.3.2
   has the selectors but not these. The plug-in links CoreFoundation only
   (`objc2-core-foundation` for strings and UUIDs, `objc2-core-audio-types`
   for the format structs, both already in the tree); its four-character
   codes and hand-written structs are checked against `objc2-core-audio`
   (a macOS dev-dependency) when its tests compile. Every exported function
   and every entry of the interface catches panics and returns
   `kAudioHardwareUnspecifiedError` (or an empty answer) instead of unwinding
   into `coreaudiod`. The names the plug-in, `wsf`, the app and `xtask` share
   (bundle, identifier, device UID, factory) are in one file of the plug-in
   that the others include by path. D18 is amended: `unsafe` is allowed in
   this crate under the lint table of `wsf-platform`.
3. **The device.** Its input can be a default device (applications and
   System Settings may pick it as their input); its output can never be the
   default or the system output (`kAudioDevicePropertyDeviceCanBeDefaultDevice`
   false for output, `...CanBeDefaultSystemDevice` false). Transport type
   virtual. Its own clock from `mach_absolute_time` at 48 kHz, starting with
   the first client's IO, with a fixed `ZeroTimeStampPeriod` equal to the
   ring's length (16384 frames, 341 ms) and one seed per start. Amended
   2026-12-20 after a review: the seed was a constant; it now grows with
   each first client's StartIO, as each starts a new time line. No volume or
   mute controls: applications have their own input volume. Each frame of the
   ring keeps the sample time it was written for, so reading a part that
   `wsf` has not written since the ring last went round gives silence: a
   stopped `wsf` leaves silence, not a stale loop. The ring is atomics,
   without a lock or an allocation on the HAL's real-time thread. Nothing can
   be set. Writes from any client are accepted (Core Audio mixes them); a
   filter by client is a later choice. Known limit: any local application can
   write into the device and read from it, as with any virtual cable.
4. **`wsf`'s side.** `virtual_microphone()` is `Ready` while the HAL has a
   device with the plug-in's UID (`kAudioHardwarePropertyTranslateUIDToDevice`)
   and `NotInstalled` otherwise. The microphone capture refuses to record
   while the default input is that device ("the default input is Workstation
   Fabric's virtual microphone"), so a peer never gets its own voice back.
5. **Installed from the app**, never by `wsf` or the service. The Sound page's
   virtual microphone row offers Install, Update (the installed bundle's
   `CFBundleVersion` differs from the one the app carries) and Remove. Each
   runs one `osascript -e 'do shell script "..." with prompt "..." with
   administrator privileges'`, so macOS shows its own administrator prompt.
   The command copies the bundle from the app's `Contents/Resources` with
   `/usr/bin/ditto` to `/Library/Audio/Plug-Ins/HAL/` after removing the old
   one, then makes it `root:wheel` and writable by its owner only (`chown -R`,
   `chmod -R go-w`; added after a review: `ditto` as root keeps the source's
   owner, so the installed plug-in, which `coreaudiod` loads, could belong to
   the user), or removes it, and restarts `coreaudiod` (`/usr/bin/killall
   coreaudiod`; launchd starts it again). Every path is absolute and quoted
   for both AppleScript and the shell; the app's own path is the only
   variable part, and a path with a control character is refused. Nothing
   from the network or a peer reaches the command. A copy without the bundle
   (a development build) says so and can only remove one. A failed or
   cancelled prompt shows its message. For 10 s after a change the Sound page
   asks the service for its state every second, so the row follows
   `coreaudiod`'s restart. The script, its quoting, the versions and the
   offers are pure functions in `wsf_platform::mac_microphone`, tested on
   every OS; the call is macOS-only.
6. **Packaging and signing.** `xtask` builds `WorkstationFabricMicrophone.driver`:
   `Contents/Info.plist` (`CFBundleIdentifier` `workstation-fabric.microphone`,
   `CFBundleExecutable`, `CFBundleVersion` the workspace version,
   `CFBundlePackageType` `BNDL`, `CFPlugInFactories` mapping the fixed factory
   UUID 81DD8F12-E682-4E6E-8D3D-9E0AD3A82257 to the exported function
   `wsf_microphone_create`, `CFPlugInTypes` mapping the AudioServerPlugIn
   type 443ABAB8-E7B3-491A-B985-BEB9187030DB to that factory) and
   `Contents/MacOS/WorkstationFabricMicrophone`, the `cdylib`. It goes into
   the app bundle's `Contents/Resources` in the `.dmg`, the `.app.tar.gz` and
   the archive's bundle. Inside out: `package` and `installers` sign it ad hoc
   as a bundle before the app; `mac-sign` signs it first with the project's
   certificate under its own identifier, and `mac-check` checks its
   designated requirement like the others'. The release workflow needed no
   change: `cargo build --workspace` builds the `cdylib`.
7. **Unverified when it was decided** (the first three answered on one Mac on
   2026-12-22, see above): whether `coreaudiod` loads a
   plug-in signed with a certificate it does not trust (a report says that
   `amfid` rejects ad hoc signed HAL bundles on macOS 15, before any of its
   code runs); whether it loads a `cdylib` (a Mach-O dylib, where Xcode makes
   a bundle); whether a meeting app lists and records the device; whether the
   clock and the ring work; the administrator prompt, `with prompt` and the
   restart of `coreaudiod`; `kAudioHardwarePropertyTranslateUIDToDevice` on
   macOS 11. Apple's guidance puts code in a bundle outside `Contents/Resources`;
   whether the app's seal and Gatekeeper accept the plug-in there has not
   been seen.

Would change: `coreaudiod` refusing the plug-in under the project's
certificate (Developer ID signing and a notarized installer would then be
needed); a meeting app that refuses a mono or 48 kHz-only device; drift or
gaps between `wsf`'s output and the device's clock that the ring cannot
absorb.

## D57. The Windows display driver and a Windows virtual microphone are out of scope for now (2026-12-20)

Decided without review on 2026-12-20.

Both need a driver that Windows loads only with Microsoft's signature: the
virtual display driver (3g, IddCx) and a virtual microphone, for which
Windows has no user-mode API (an audio endpoint needs a kernel driver; see
[research/audio.md](research/audio.md), section 4.1). The routes are an EV
certificate with attestation signing through Partner Center, or test
signing with Secure Boot off, which is no route for users.

The app works without them. Windows shows the displays of peers and streams
its own screens; a Mac adds virtual displays itself (`CGVirtualDisplay`).
The virtual microphone sits on the device where a call runs, and the main
setup has the headset on the PC and the call on the Mac, whose plug-in
(D56) the app installs. Windows reports its virtual microphone as
unsupported, with the reason, in the Sound page and the console.

Kept: the driver's code and its README in `drivers/windows-display`, not
built by the release. Rejected for now: buying an EV certificate and
registering with Partner Center (cost, an organisation account, and a
signing process outside the release pipeline); bundling a third-party
virtual cable (another product's license and brand, and a render endpoint
that invites loops).

Would change: a signing route the project can use, or a setup that needs a
call on Windows with the microphone of another device.

## D58. Workstation contexts: each device keeps its own part (2026-12-21)

Decided without review on 2026-12-21. Research in
[research/contexts.md](research/contexts.md).

1. **A context is a named setup across devices, stored in parts.** Each
   device keeps only its own part in `contexts.json`, under a context ID that
   all devices of the context share: 16 random bytes, made by the device that
   saved it first. A part holds what `layout.json` holds (placements, displays
   shown on local monitors, key maps, sounds played with volume, mute and
   destination), the devices the context names, and this device's own
   policies (D60). Permissions are not part of a context.
2. **A peer never sends a part.** Saving, switching, renaming and deleting
   cross the network as an ID, a name and an operation; each device saves or
   applies only its own setup. So a device's setup is only ever written from
   its own state or its own user, and what `wsf` parses from a peer for this
   feature is an ID, a name, a list of device IDs and a report.
3. **A context is a whole setup, not a patch.** Switching makes the layout
   equal to the part: what the part lacks is removed. Unchanged items are left
   alone, so a stream that both setups keep does not restart. Each change goes
   through the same function as the console command for it, with its checks
   (a paired device, a ready virtual microphone, releasing a destination), and
   reports its own error.
4. **What switching reports.** For each item that changed: what was set, or
   why it failed. A display or a sound is a request that its source accepts or
   refuses afterwards with its own permissions, so the report says what was
   set ("shows", "plays on"), and the Contexts page shows each item of the
   active context next to the live state of its stream.
5. **The active context is stored**, so its policies hold after a restart.
   Changing the setup by hand keeps it active; the snapshot says whether the
   setup still matches the part.
6. **Limits.** 32 contexts per device, 16 devices per context, names of 1 to
   40 characters, unique on a device when saved or renamed there. Unpairing a
   device removes it from every context, as it is removed from `layout.json`.
   A file edited by hand is bounded when it loads: the devices and the
   clipboard pause without this device, without repeats and at most 16 each,
   and the setup at most 4 placements, 16 displays and 64 key maps
   (`layout.json` too). A name is unique only where it was given: a peer's
   save or rename may bring a name that a context here already has, which the
   app and an ID or ID prefix still tell apart (amended on 2026-12-21 after a
   review).

Prior art ([research/contexts.md](research/contexts.md)): PowerToys
Workspaces, autorandr, kanshi and DisplayFusion each keep the setup of one
machine; none coordinates several. PowerToys Workspaces reports each app and
undoes nothing; Home Assistant's scenes skip what does not exist and leave the
rest applied; kanshi applies a profile whole or forgets it. Contexts follow
the first two.

Rejected: one device storing every device's part and sending each its part on
a switch (a peer could then write any setup onto another device, and every
part would be parsed from the network); a part as a patch of the items it names
(switching would depend on what was set before); permissions in a context (a
switch would grant rights).

Would change: users who want to edit another device's part from one place;
a need to catch up a device that was offline during a switch.

## D59. Switching across devices: one stream per request, a new permission (2026-12-21)

Decided without review on 2026-12-21.

1. **`StreamOpen::Context`**, appended in protocol minor 2, which no release
   speaks (0.1.0 and 0.1.1 speak minor 0, as `main` does): a request (ID, name,
   operation) and one reply. Operations: save (with the devices of the
   context), switch, rename, delete. Sent only to a peer whose `Hello` says at
   least minor 2; an older peer is reported as such. Minor 2 rather than 1
   because development builds with audio but without contexts said 1 and
   would close the session on the request (amended on 2026-12-21 after a
   review).
2. **A new permission, `contexts`**, per peer and off by default, as every
   capability (SECURITY.md, "Rules for later phases"): the peer may save,
   switch, rename and delete this device's parts of contexts that name it, and,
   from Phase 6's actions on, a switch from it runs the actions this device
   saved in that context. A request for a context that does not name the
   requester is answered as if the context did not exist.
3. **What a peer may touch.** A peer's save replaces only the setup of this
   device's part and its name, never its devices, policies or actions; those
   are set only on the device itself. Only a new part takes the request's
   devices, the requester first, so a peer cannot add another peer that could
   then switch a part with actions (amended on 2026-12-21 after a review). A peer's delete removes a part that holds no policy or action
   of this device; one that holds some stays, without the requester in its
   devices, and the report says so.
4. **Order.** The device that saves or switches does its own part first under
   a lock, releases the lock, then asks the devices of the context in parallel,
   each within 20 s. A device applies only its own part and forwards nothing
   (no chains, D15). The receiver checks the permission again once it
   has its context lock, and refuses, applying nothing, a request that could
   no longer finish before its requester gives up: one that waited 20 s for
   the lock, or a switch that waited 10 s, since it may still wait 10 s for
   windows (amended on 2026-12-21 after two reviews). Because no lock is held
   while waiting, two devices that switch at once cannot wait on each other;
   their setups may end up crossed, a known limit.
5. **Partial failure.** Every item that can be applied is applied, nothing is
   rolled back, and the report lists per device (done, not allowed, unknown
   context, not connected, older version, timed out, failed) and per item what
   failed. A device that was not connected is not caught up later. Both ends
   print an event line: the device that switches, and each device switched by
   a peer. The report and every string in it are untrusted: sanitized and
   capped (64 items, 160 and 200 characters, 320 and 400 bytes, 8 KiB of
   text per device), by the receiver before it sends too; the console lists
   at most 5 failures per device and cuts an event line at 2 KiB (amended on
   2026-12-21 after a review).
6. **Who is asked.** A new context names every device connected when it is
   saved (at most 15, so 16 with the device that saves), also one that
   refused, so that an update after the permission is granted fills its part.
   Update, switch, rename and delete go to the devices the context names.

Rejected: messages on the control stream (a request needs a reply with a
timeout, which a stream of its own gives, as for display and audio requests);
the control permission as the gate (letting a peer drive the keyboard and
letting it rearrange this device's displays and sound are different trust);
undoing a switch when an item fails (a half-applied setup is easier to finish
by hand than a silent rollback, and the request asked for no rollback).

Would change: a third party that switches contexts (for example automation
from outside the devices), or reports that crossed switches happen in use.

## D60. Clipboard and notification policies per context (2026-12-21)

Decided without review on 2026-12-21.

1. **Clipboard: a pause, never a grant.** A context names peers the clipboard
   is not shared with while it is active. The pause sits on top of the
   `clipboard` permission (D35): this device announces that it does not share,
   stops sending and stops writing, and `peers.json` is unchanged. A context
   cannot turn sharing on for a peer that the permission does not allow.
2. **Notifications: quiet while another device controls this one.** A
   context may hold this device's notifications while it is active and a peer
   controls this device. Only the changes call the OS; a failure is logged and
   shown once as an event line, and is never fatal. Where each OS allows it
   ([research/contexts.md](research/contexts.md), section 3.3):
   - Linux, KDE Plasma: `Inhibit` on `org.freedesktop.Notifications`, held on
     `wsf`'s own session-bus connection and released with `UnInhibit`, or by
     Plasma when `wsf` leaves the bus.
   - Linux, GNOME: `show-banners` of `org.gnome.desktop.notifications` set to
     false through `gsettings`, and back to true when control ends. It is a
     stored setting: a file in the home (`notifications-off`) says that `wsf`
     turned it off, and the next start turns it back on, so a crash does not
     leave notifications off for good. A setting that was already off is left
     alone.
   - Windows: no public API (focus sessions are a Limited Access Feature that
     needs a token from Microsoft). Reported as unsupported.
   - macOS: no public API. A user's own Shortcut that sets a Focus can run as
     a launch action of the context (`/usr/bin/shortcuts run <name>`), but only
     when the context switches, not while control lasts. Reported as
     unsupported, with that hint.
   - Other Linux desktops: unsupported.
   Rejected: undocumented Windows interfaces (WNF) and private macOS ones for
   Focus (no public contract, and they change between releases).
   Would change: a public API on Windows or macOS.

## D61. Contexts in the app: a page, a typed name, a tray submenu (2026-12-21)

Decided without review on 2026-12-21.

1. **A Contexts page between Key maps and Diagnostics.** A context combines
   what the pages before it set (placements, key maps, displays, sounds), so
   it follows them in the rail. One card per context, the active one first.
   Every card shows the name, the devices and the buttons Switch, Update
   from current setup, Rename and Delete, and opens with a disclosure button,
   one card at a time, the active one open at first (amended in pass 3b: at
   first only the active card opened, so a context's switches and actions
   could be reached only by switching to it, which runs its actions). An open
   card adds its items with the live state of each display and sound
   ("Showing", "Playing", "Refused: not allowed", "Waiting: not connected",
   by the item's kind), a clipboard switch per paired device, the devices it
   names with "Remove from this context", its local actions (D62) with
   Remove and the ways to add one ("Open an app…" through the OS's file
   chooser, "Place an app's windows…", "Switch a monitor's input…" after
   "Find monitors"), each locked with the reason where this OS cannot, and
   "Quiet while another device controls this PC" (D60 point 2). Delete asks
   in place. Below the cards, the last operation's report, a row per device
   with what failed and, for a device that refused, how to allow it there.
2. **Every action is one console line with full IDs** (D37, D38): `context
   save|update|switch|rename|delete`, `context <id> clipboard <device>
   on|off`, `context <id> forget <device>`, `context <id>
   launch|place|input|quiet|remove …` with paths and monitor keys in double
   quotes (one holding a double quote is refused: the console has no
   escapes), `monitors` and `allow|deny <device>
   contexts`. The page's texts and lines come from pure functions in
   `model.rs`. The clipboard switch is locked, with "Not allowed on this PC",
   while the clipboard permission is off: a context only pauses.
3. **While an operation waits for devices** the operation buttons are off and
   the page names the operation the app or its tray sent ("Switching to
   Work…"), kept in the store with the report there was when it was sent,
   until the report changes; one started elsewhere reads "Waiting for
   devices…". The node announces that an operation waits (an event, so a
   new snapshot), so the page also sees operations started from the console.
4. **A typed name in a one-line field** of GPUI's own input handler, so
   typing, dead keys and input methods work: at most 40 characters, the caret
   at the end, no selection or mouse positioning, Backspace, Enter sends,
   Escape cancels, focused when it opens. Spaces collapse as the console
   splits words; a name with a double quote is refused, so that the console
   grammar can group quoted words later. The UTF-16 handling is adapted from
   GPUI's `examples/input.rs` (Apache-2.0, THIRD_PARTY_NOTICES.md).
   Amended: the same field, without the 40-character cap, takes the
   arguments of a program chosen with "Open an app…" (optional, Add or
   Cancel), split as the console splits words and checked as the core checks
   a launch (no control characters, at most 32 of at most 1024 characters,
   every double quote closed); on macOS its hint names a Shortcut run
   through `/usr/bin/shortcuts` (D60 point 2). A long line keeps its end in
   view.
5. **The tray** has a Contexts submenu: a check per context, the active one
   ticked, that switches to it (off while an operation waits), then "Save
   current setup…", which opens the window on the Contexts page with the name
   field open. Without contexts it reads "No contexts yet". The menu is
   rebuilt only when its entries change.
6. **Inputs a monitor does not list.** "Switch a monitor's input…" offers,
   after the inputs a monitor's capabilities list, the standard MCCS inputs
   it does not list under "Other inputs" (DisplayPort, HDMI, DVI and VGA 1
   and 2, and USB-C as 0x1b, marked not standard), so the app reaches what
   the console's raw values reach for monitors that list none or not all.

Rejected: a fixed list of names to choose from (a context is named by its
user; the input handler was a small part of the work); a full text editor
with selection and mouse positioning (a name is short); a separate entity
for the field (the window already owns the focus and the page's state); the
busy text from the event lines (they arrive only when an operation ends);
every card open at once (a long page once contexts hold actions).

Would change: names that need editing in the middle; a snapshot that says
which operation waits.

## D62. Local actions of a context: launch, place, switch a monitor's input (2026-12-21, point 4 on Linux amended by D68)

Decided without review on 2026-12-21. Research in
[research/contexts.md](research/contexts.md), section 3. The implementation
changed points 3 and 4 for macOS (the running check, the area of "the whole
screen") and added the full path and the activation of a maximized window on
Windows; the text below says what was built.

1. **Three typed actions, stored only on the device that runs them.** Launch a
   program (its full path and arguments), place a program's windows on a
   local screen (the whole screen, its left half or its right half), switch a
   monitor's input (D63). At most 16 per context. They are created only on
   this device, from its console or its app, and a peer's save never touches
   them (D59); a peer's delete keeps a part that holds some. No shell: the
   program and its arguments go to the OS as they are, and `.bat` and `.cmd`
   files, which Windows runs through `cmd.exe`, are refused. Their contents
   never cross the network: a peer that switches learns per action only its
   number, its kind and whether it failed; the device that ran them keeps the
   details in its event line (amended on 2026-12-21 after a review).
2. **When they run.** After the setup items of a switch, in order, each
   reported like an item. A switch from a peer runs them only if this device
   allows that peer `contexts` (D59), which says so.
3. **Launch.** Skipped when a process of that program already runs, by the
   path of running processes (on macOS, for an app, any executable inside its
   bundle). On macOS an app that does not run is opened with
   `/usr/bin/open -a`. A path whose processes run another image cannot be
   checked and is started each time, with a note that whether it ran could
   not be told: on Linux a link to a file of another name (snaps), on Windows
   a path that cannot be resolved (app execution aliases); on Linux also a
   script (`#!`), which runs as its interpreter (amended on 2026-12-21 after
   two reviews).
4. **Place.** After a launch of the same program in the same switch it waits
   for a window until 10 s after the first program the switch started
   (PowerToys Workspaces waits as long; one deadline for all, so a switch
   stays within the 20 s a peer's request waits), otherwise it tries once.
   - Windows: the visible top-level windows of processes whose image is the
     program, without tool windows and captionless popups (the filter of
     PowerToys Workspaces), restored if maximized or minimized, then moved with
     `SetWindowPos` on a per-monitor DPI aware thread, without activating them;
     "the whole screen" maximizes on that monitor, which activates the window
     (Windows has no maximize that does not). A window of an elevated process
     cannot be moved from a normal one (UIPI); the item says so.
   - macOS: the Accessibility API on the app's standard windows (position,
     then size), with the Accessibility permission `wsf` already asks for to
     inject input. "The whole screen" is the display's bounds: macOS keeps the
     window below the menu bar, and the Dock may cover a part of it.
   - Linux (superseded by D68 for sway, Hyprland and KDE Plasma 6): not built. Wayland lets no client place another's windows; sway,
     Hyprland and KWin have their own interfaces and GNOME none without an
     extension; X11 sessions are gone from GNOME 50, Ubuntu 26.04's session and
     Plasma 6.8. The item is refused with that reason and the app shows the
     action locked.
5. **Never at start, never in tests.** Nothing of this touches the OS until an
   action runs or the user asks for the list of monitors; the tests use a
   stand-in. The one exception is GNOME's restore file of D60 point 2.
   Every call to the adapter is bounded (15 s, 30 s for the monitors), and
   so are `gsettings` and the D-Bus calls inside it (5 s), so a system that
   does not answer cannot hold a switch. Until a call that timed out
   returns, every new call fails at once, and one that was already waiting
   gives up without calling the adapter, so nothing runs late; stopping
   `wsf` waits for it at most 15 s (amended on 2026-12-21 after two
   reviews).

Rejected: commands with a shell (arbitrary command lines); actions sent by a
peer (SECURITY.md: no arbitrary remote command execution); finding windows
by title (titles change with the document); Linux placement through each
compositor's interface (four code paths, none of them on a desktop that has
been tested).

Would change: users on sway, Hyprland or KWin; requests for exact rectangles
or several windows per program.

## D63. DDC/CI: own packets, the OS's channel, the monitor's own values (2026-12-21)

Decided without review on 2026-12-21. Research in
[research/contexts.md](research/contexts.md), section 4.

1. **Own code instead of the `ddc` crates** that
   [FEASIBILITY.md](FEASIBILITY.md) named. The packets are a few dozen lines,
   tested as pure functions in `wsf-core` (`ddc`) on every OS: requests,
   replies with their checksum (the specification's test vectors as ddcutil
   quotes them; the specification itself was not read), capability
   fragments and the capabilities string with the quirks real monitors show,
   input names, and the EDID. The crates would bring older bindings beside the
   ones in the tree (`ddc-winapi` 0.2.2 on `winapi` 0.3, `ddc-i2c` on
   `i2c-linux` from 2018, `ddc-macos` on `core-foundation`, `io-kit-sys` and
   `mach2`) and nothing for identifying monitors.
2. **The channel per OS.** Windows: the Monitor Configuration API in
   `dxva2`. Linux: `/dev/i2c-N` of the buses of connected monitors, found
   through sysfs: each connected DRM connector's `ddc` link and its own
   `i2c-N` folders, and the buses NVIDIA's driver names "NVIDIA i2c adapter"
   (it links none); no other bus of a graphics card is probed (amended on
   2026-12-21 after a review). macOS on Apple silicon: the private `IOAVService`
   functions, looked up at run time with `dlsym`, so a macOS without them only
   loses monitor switching; this is the same kind of risk as
   `CGVirtualDisplay`, accepted for the same reason (no public API exists).
   Intel Macs: not built.
3. **Which monitor.** Linux and macOS: from the EDID (manufacturer, product
   code and serial), read over the bus at address 0x50 (on Linux kept only if
   a connected DRM connector has the same EDID, where the driver lists them),
   so the key survives another port or a restart. Windows: the device path of
   the display target (`DisplayConfigGetDeviceInfo`), which stays the same per
   monitor and port. Two identical monitors without a serial share a key; the
   first found is used.
4. **Which values.** The inputs a monitor offers come from its capabilities
   string (VCP 0x60), named as MCCS names them (DisplayPort 1, HDMI 2, ...);
   USB-C has no standard value. A raw value from 1 to 255 can be given from
   the console. Read back, only the low byte counts (some monitors repeat it
   in the high byte).
5. **Switching and checking.** Set VCP 0x60, wait, read it back once; a reply
   that differs or none is reported as such, not as a failure: monitors answer
   with the old input until the new one has a picture.
6. **Access.** Linux needs read and write on `/dev/i2c-N` and the `i2c-dev`
   module; `wsf` installs no udev rule (that needs an administrator) and says
   what is missing. Nothing probes monitors at start or for the snapshot:
   only the user's "find monitors" (`monitors`) and an action that runs.
   `monitors` reads the EDID and sends Get VCP and capabilities requests to
   every monitor that answers on those buses (amended on 2026-12-21 after a
   review).
7. **Known limits.** A monitor switched away may leave this device
   (DisplayPort), so switching back is the other device's part of a context.
   Docks, DisplayLink and the built-in HDMI port of M1 Macs often carry no
   DDC/CI. Monitors that use vendor codes (LG's alternate inputs) are not
   handled.

Would change: monitors that need the vendor codes; Intel Macs; a public API
on macOS.

## D64. Identity keys in the OS credential stores (2026-12-21)

Decided without review on 2026-12-21. Research in
[research/production.md](research/production.md), section 2. Supersedes D10.

1. **One store per OS, a file where none is usable.** Windows: DPAPI
   (`CryptProtectData`, user scope, no UI, a fixed entropy), its blob in
   `identity.key.dpapi` in the node home. macOS: a generic password in the
   login keychain (service "Workstation Fabric", account the device ID).
   Linux: the Secret Service (the `default` collection, attributes naming
   the application and the device ID) through `oo7`, already in the tree
   through GPUI. Where no Secret Service provider runs or none has a default
   collection (headless Linux, a bare window manager), the key stays in
   `identity.key` with mode 0600, as before, and the app says so.
   `identity.crt` stays a file: it is public.
2. **A marker says where the key is.** `identity.key.where` names the store,
   so a key missing from a store is reported as lost instead of being
   replaced by a new identity. Nothing ever makes a new identity silently.
3. **Two-phase migration.** A start that finds `identity.key` and a usable
   store copies the key into the store and marks it pending, and keeps using
   the file. The next start, a new process, reads the key back from the
   store, compares it with the file, and only then marks it done and deletes
   the file. A provider that takes an item but does not keep it leaves the
   file in place. The device ID never changes, so pairings survive the update.
   Migration runs only in the node, which holds the home lock; `wsf id` reads
   the same way and never migrates.
4. **Locked, missing or reset.** A locked keychain or Secret Service
   collection is unlocked through the OS's own prompt, waited for at most
   60 s. A refusal, a timeout, a provider that is gone, DPAPI that cannot
   decrypt (the account's password reset by an administrator), or an item
   that is gone (a keychain reset) stops the start with exit code 3 and a
   line that names the store. The app then shows that line with Try again and
   "Make a new identity…", which runs `wsf identity reset --yes`: a new key,
   and every pairing forgotten, since peers know only the old identity.
5. **Inert by default.** `NodeConfig::new` keeps the file; only `wsf` wires
   the OS stores, so tests in temporary homes never touch a real store.

What this protects: a copy of the profile's files (a backup, another
operating system, a stolen disk) no longer holds a usable key on Windows and
macOS, and on Linux only where the keyring is encrypted. It does not protect
against programs of the same user, which can ask the same stores.

Rejected: Windows Credential Manager (one store per user, roaming by
persistence type, and tests would write the real store; DPAPI under it is the
same protection); the macOS data protection keychain (needs a team ID and
entitlements this project's self-signed certificate cannot give); the `keyring`
crate (new crates for one call per OS); deleting the file in the start that
copied it (a store that drops items would lose every pairing).

Amended on 2026-12-21 after a review: a read-back in the same running
keyring proves little, so a store may name an epoch (on Linux the boot ID)
and the pending marker records it; the move completes only in a later epoch,
after a restart of the computer. DPAPI and the keychain write through and
have none, so they complete at the next start. A Secret Service default
that is the in-memory `session` collection counts as unavailable. When the
marker says the move is done, a damaged leftover `identity.key` gives way to
the store's key. The app shows the key card also when a store waits on a
prompt, and waits up to 180 s while the service it started still runs.
A store that needs an epoch (the Secret Service) starts no move while it
cannot read one, and a move pending since an epoch stays pending while the
current one cannot be read; Quit and an update end that wait at once and
stop the service the app was starting.

Would change: a Developer ID (D70), which would allow the data protection
keychain; a need to move an identity between computers.

## D65. File transfer: one file per stream, the `files` permission (2026-12-21, amended by D76)

Decided without review on 2026-12-21. Research in
[research/production.md](research/production.md), section 1.

1. **On the session connection.** `StreamOpen::File` in protocol minor 3,
   one file per stream: the offer (name and size), a reply (accepted or a
   refusal reason), exactly the announced bytes, then a final reply (saved or
   a failure reason). The stream's priority is below the input stream's, and
   QUIC sends datagrams (the pointer) before stream data. Sent only to a peer
   whose `Hello` says minor 3 or later.
2. **A new permission, `files`,** per peer, off by default and never granted
   by pairing, on the receiving device. With it, files are saved in the
   receiving folder without a question, as clipboard text is written without
   one (D35). Rejected: asking for each file (the window is usually closed,
   and no other permission asks per use).
3. **The sender learns little.** Replies carry no saved name, path or error
   text, only fixed reasons (not allowed, too large, not enough space, busy,
   no receiving folder, cancelled, stalled, wrong size, could not be
   written), so a peer cannot probe which names the folder holds.
4. **Caps.** The largest file a device takes is a setting (1, 4, 16 or 64 GB,
   4 GB by default); a file that would leave less than 2 GB free, after
   the bytes the files still arriving will write, is refused; one incoming transfer per peer and four in all; 30 s without data
   fails. A sender sends one file at a time to each device and queues the
   rest (at most 32). A sender that sends more or less than it announced
   fails, and the partial file is deleted.
5. **Cancel on both ends.** The sender resets the stream, the receiver stops
   it; each end reports who cancelled. Turning the permission off, unpairing
   or a disconnect ends a running incoming transfer and deletes its part.
6. **Visible.** The app shows each transfer with its progress and Cancel on
   the device's page; the tray icon carries a dot while one runs, its tooltip
   names it, and its menu lists it. Event lines on both ends, never content.
7. **Not built:** folders, resuming, sending to several devices at once.

Rejected: a QUIC connection per transfer as for display streams (D24); kept
in reserve if a transfer is shown to delay input (PROGRESS.md records the
loopback test). Rejected: a hash of the content (QUIC already authenticates
every byte).

Amended on 2026-12-21 after a review: a peer without the permission leaves
no trace on the receiver (no entry, no event, a debug log line), so it
cannot fill the list; queued files wait while the peer is not connected and
go when its session comes back, and a new session ends the incoming
transfers that still ran on the old one; the receiver shows the name a file
gets (its leaf name), never a shortened form of the peer's. After a second
review: a file whose session lost to a simultaneous dial is sent again,
whole, on the session that won; a transfer counts as busy only on its own
connection, so a dead one never keeps a peer refused. Amended on 2026-12-22:
the receiver says so when it gives a file up for the other session (stream
code `REPLACED`), since the sender could not always tell that from a failure,
and it lets the first try release the name before the second takes it.

Would change: input delayed by transfers in use; requests for folders.

## D66. Received files: names, no overwriting, marks (2026-12-21)

Decided without review on 2026-12-21. Research in
[research/production.md](research/production.md), section 1.

1. **Only a leaf name the receiver makes.** From the peer's name: control,
   direction and other format characters dropped; `/ \ : * ? " < > |`
   replaced with `_`; leading dots and spaces and trailing dots and spaces
   removed; a name Windows reserves (CON, PRN, AUX, NUL, COM0 to COM9, LPT0
   to LPT9 and their superscript forms) prefixed with `_`; at most 200 bytes;
   `file` if nothing is left. The same rule on every OS, so a name is the
   same wherever it lands. Nothing else from the peer goes into a path.
2. **Never overwrite.** The final name is reserved by creating it, failing if
   it exists (" (1)" to " (999)" before the extension); the data goes to a
   `.wsf-part` file created the same way and replaces the empty reservation
   only when complete; a failure removes both. Creating a new file also
   refuses a link that sits under that name.
3. **Never executable, never opened.** Files are created with mode 0644 on
   macOS and Linux. On Windows the file gets the Mark of the Web
   (`Zone.Identifier`, zone 3) and on macOS the quarantine attribute, so
   opening it asks as for a download; a drive that cannot hold the mark still
   gets the file. Nothing opens a received file; the app offers "Show in
   folder".
4. **The receiving folder** is the OS's Downloads folder unless the user
   picks another, kept in `files.json` in the home.

Rejected: keeping the peer's name as it is where the receiving OS allows it
(a name would change between OSes, and each OS would need its own checks);
replacing an existing file of the same name (never wanted from a peer).

Amended on 2026-12-21 after a review:
- Names that Windows Explorer reads by itself when it shows a folder
  (`.url`, `.scf`, `.lnk`, `.library-ms`, `.searchConnector-ms`,
  `desktop.ini`, `autorun.inf`) get `.txt` added on every OS: an icon path
  in them pointing at a share of the peer would make Windows send the
  user's sign-in hash there.
- The part file is marked as downloaded when it is created, not at the end,
  so a crash never leaves unmarked bytes; the paths of running transfers are
  kept in `files-partial.json` in the home, and the next start removes what
  a crash left (the placeholder only while it is still empty). The record
  is written to a temporary file and renamed, without a sync, so the node
  never waits on the disk for it; a power loss may lose its last change.
  The rules on names apply again after the length cut.
- A complete file gets its name by a hard link that fails if the name is
  taken (then the next numbered name), never by a rename that replaces; on a
  volume without hard links (FAT, exFAT) a rename follows a check that the
  name is free, a known race on those volumes.

Would change: requests to keep names exactly.

## D67. Linux input on wlroots compositors; capture and uinput wait (2026-12-21, point 5 superseded by D80)

Decided without review on 2026-12-21. Research in
[research/production.md](research/production.md), section 3. Completes the
"later batch" of D22.

1. **A third way to inject on Wayland.** When no RemoteDesktop portal
   answers and the compositor offers both `zwlr_virtual_pointer_manager_v1`
   and `zwp_virtual_keyboard_manager_v1` (sway, Hyprland, labwc, niri,
   river, Wayfire), `wsf` injects through them. The portal comes first where
   it exists, since it asks the user; the wlroots protocols ask nobody: sway
   and Hyprland give them to every client that is not sandboxed, and only
   Hyprland's optional permission system can gate the keyboard (by device
   name). The `control` permission stays the gate on this device.
2. **Keymap.** The seat's own keymap, taken once from `wl_keyboard.keymap`,
   so keys produce what the user's layout produces; a seat without a
   keyboard gets a keymap of includes (evdev keycodes, the complete types
   and compat, `pc+us+inet(evdev)` symbols) that the compositor compiles.
3. **Modifiers sent by `wsf`.** wlroots and Hyprland never derive modifier
   state from a virtual keyboard's keys, so the injector tracks the keys it
   holds and sends `modifiers` after each modifier or lock key, in the real
   modifier masks (Shift, Lock, Control, Mod1 for Alt, Mod2 for Num Lock,
   Mod4 for Super, Mod5 for a right Alt that the keymap makes
   `ISO_Level3_Shift`). The layout group stays the keymap's first.
4. **Pointer.** Absolute motion over the bounding box of the outputs, in
   the same logical coordinates `wsf` reports as its screens; buttons as
   evdev codes; scroll as `axis` and `axis_discrete`, 15 units per notch, as
   wayvnc does; a `frame` after each event. Hyprland before 0.56 drops wheel
   events from virtual pointers (fixed there, not worked around here).
5. **Capture on Linux is not built in Phase 7.** Linux has no capture on any
   desktop yet (D22). The InputCapture portal (GNOME 45, KDE Plasma 6.1,
   Hyprland 0.56 with xdg-desktop-portal-hyprland 1.4) works the other way
   round from the hooks on Windows and macOS: the compositor holds barriers
   at the screen edges and then sends relative motion, so it needs a second
   capture model in the core. None of it can run here (Ubuntu 26.04 ships
   Hyprland 0.53.3), and sway has no InputCapture portal; the edge-window
   trick of lan-mouse asks for no consent, has no compositor escape and
   cannot stop shortcuts on labwc and river. It is the next Linux input item.
6. **uinput stays deferred (D23).** Its consent model has not changed (a
   process with `/dev/uinput` types into every session, including lock
   screens; CVE-2026-50292 made a writable `/dev/uinput` a root escalation
   until libinput 1.30.4 and 1.31.3), and with this decision it is needed
   only where neither the portal nor the wlroots protocols exist (Weston,
   COSMIC's pointer, login screens).

Amended on 2026-12-21 when built: `axis_discrete` is sent from version 1 of
the virtual pointer, which declares it there; a seat without a keyboard (the
headless sway of the tests) gets the fallback keymap, so the seat's own
keymap path has not run.

Would change: InputCapture in xdg-desktop-portal-wlr (its pull request
#359); a compositor that gates the wlroots protocols by consent; users on
desktops without either way.

## D68. Window placement on sway, Hyprland and KWin (2026-12-21)

Decided without review on 2026-12-21. Research in
[research/production.md](research/production.md), section 3. Amends D62
point 4 for Linux.

1. **sway:** its IPC socket (`$SWAYSOCK`): `GET_TREE` for the windows
   whose process image is the program (the same check as the launch
   action), then one `RUN_COMMAND` per window: `[con_id=N] floating enable,
   resize set W H, move absolute position X Y`, in sway's logical layout
   coordinates, which are the screens `wsf` reports. "The whole screen" is
   the output's rectangle, floating, not fullscreen; a placed window leaves
   the tiling.
2. **Hyprland:** its request socket (`.socket.sock`): `j/clients` for the
   windows by process ID, then the dispatchers by window address.
   Hyprland 0.57 accepts only Lua in `dispatch` (`hl.dsp.window.float`,
   `move`, `resize`), older versions only the classic `setfloating`,
   `movewindowpixel exact` and `resizewindowpixel exact`; 0.55 and 0.56
   take either, depending on the user's configuration. `wsf` asks
   `j/version`, sends the form that version takes, and on a refusal tries
   the other once.
3. **KWin:** a script loaded over D-Bus (`loadScript`, `run`,
   `unloadScript`), made by a pure function from numbers only (process IDs
   and a rectangle), so nothing from a window title or a peer reaches it.
   Built only if a headless KWin (`kwin_wayland --virtual`) runs here for a
   test; otherwise it stays unbuilt, as D62 left it ([PROGRESS.md](PROGRESS.md)
   says which).
4. **GNOME:** unchanged, no way without a Shell extension (`Eval` works only
   in unsafe mode).
5. The app unlocks "Place an app's windows…" on these desktops and keeps it
   locked, with the reason, elsewhere.

Rejected: fullscreen for "the whole screen" (it hides panels and differs
from the other OSes' maximized window); keeping only one Hyprland syntax
(the version in Ubuntu 26.04 and the current release take different ones).

Amended on 2026-12-21 when built: KWin is built, since `kwin_wayland
--virtual` 6.6.7 ran here from unpacked packages on a private session bus;
its script also carries `wsf`'s own unique bus name (checked as
`:digits.digits`) so that it can report how many windows it placed. The Lua
form of Hyprland's float uses the action `enable`; a version `wsf` cannot
read tries Lua, then the classic form. Hyprland never ran here (it needs a
DRM device), so its requests are tested only as text.

Amended on 2026-12-21 after a review: KWin placement is offered on KDE
Plasma 6 only (`KDE_SESSION_VERSION=6`); Plasma 5 never ran here and its
scripting interface differs. A script whose call times out is unloaded by a
second bounded call, its folder is private and randomly named under
`$XDG_RUNTIME_DIR`, and its answer counts only from KWin's own bus name.

Would change: Hyprland changing its IPC again; requests to keep tiled
windows tiled.

## D69. Extra peripherals: media keys; the rest out of scope (2026-12-21)

Decided without review on 2026-12-21. Research in
[research/production.md](research/production.md), section 4.

1. **Media keys go to the controlled device when the key map says so.** A
   new key map preset, "media-keys", per peer on the controlling device and
   off by default (D21): with it, Play/Pause, Next, Previous, Stop, Mute,
   Volume Up and Volume Down act on the device being controlled; without
   it they keep acting on the controlling device, as today, which is right
   when the sound plays there (the main setup's headset is on the PC). They
   travel as HID consumer usages, as the Mac functions already do.
2. **Capture:** Windows by the hook's virtual key code (`VK_MEDIA_*`,
   `VK_VOLUME_*`); macOS from the event tap's system-defined events
   (subtype 8, `NX_KEYTYPE_*`). Linux has no capture (D67).
3. **Injection on every OS:** Windows `SendInput` with the virtual key;
   macOS the system-defined events it already posts for the Mac functions;
   Linux the evdev codes (`KEY_PLAYPAUSE` and the others) through EI, XTest
   and the wlroots virtual keyboard.
4. **Already there:** back and forward buttons and horizontal scroll.
5. **Out of scope, with the reason:**
   - Virtual gamepads: Windows has no user-mode way (ViGEmBus is retired;
     the WinRT injector needs a packaged app's restricted capability and is
     not known to reach XInput); macOS needs a restricted entitlement that
     Apple grants on request; Linux needs uinput (D23, D67).
   - Pen and touch: only Windows can inject them without a driver, and no
     controller here captures them (a pen on the controlling PC arrives as
     a mouse); Linux pen input needs libei 1.7, unreleased.
   - Webcams: Windows needs a COM component registered machine-wide and
     loaded by the camera service, macOS a Camera Extension, which needs a
     Developer ID (D70); a Linux PipeWire camera node would need no driver,
     but a camera stream is a new pipeline end to end for one OS.
     (Superseded on 2026-12-22 by D87: cameras go through the virtual camera
     of OBS Studio.)
   - USB over IP: a kernel driver on every OS.

Amended on 2026-12-21 when built: Stop is also a named function that a key
map can send; the macOS receiver skips it, since macOS has no
system-defined event for it.

Would change: a user-mode virtual gamepad on Windows. (The other condition, a
request for a camera of another device in calls, came true: D87.)

## D70. Code signing: none planned, macOS stays self-signed (2026-12-21)

Changed the same day: no publisher signing is planned on Windows either, so
nobody applies to SignPath Foundation (point 1 below no longer holds). No
feature needs it. The updater trusts the project's own minisign key (D41),
not a publisher certificate, and the features that would need one are out of
scope for other reasons too (the Windows display driver and virtual
microphone, D57; the macOS data protection keychain and Camera Extensions).
Corrected on 2026-12-22: cameras are in scope since D87, which uses the Camera
Extension of OBS Studio, so that this project still needs none of its own and
no Developer ID.
The cost is the question Windows and macOS ask at the first start of a
browser download, and that a PC with Smart App Control turned on refuses
unsigned programs. Would change: people outside the project installing it in
numbers, or such a PC.

The record as first decided, without review on 2026-12-21: Research in
[research/production.md](research/production.md), section 5. Keeps D40's
rule that nothing in the release costs money.

1. **Windows: SignPath Foundation, applied for when the project has public
   traction.** It is free, signs with its own certificate (Windows shows
   "SignPath Foundation" as the publisher), needs builds on GitHub-hosted
   runners and one manual approval per release, which fits the release
   workflow. It also asks for verifiable public reputation and declined two
   small projects in 2026, so an application now would likely fail. Until
   then Windows programs stay unsigned. No certificate removes the first
   SmartScreen warning any more; signing adds a publisher name and lets
   reputation carry across versions.
2. **macOS: the self-signed certificate stays (D41, decision 8).** A
   Developer ID with notarization costs 99 USD a year (the fee waiver
   excludes individuals). It would replace Privacy & Security > Open Anyway
   with the normal first-open dialog and allow the data protection keychain
   (D64) and Camera Extensions (D69). Switching later costs every Mac one
   new grant of Screen Recording, Accessibility and Input Monitoring.
   Revisited after the first update between two releases shows whether
   grants survive.
3. **Nothing in the release workflow changes now.** SignPath's step needs
   an account, a project and a signing policy, and cannot be rehearsed here.
   [RELEASING.md](RELEASING.md) lists the steps in order, and the README
   section SignPath requires, which names the people in each role: it is
   added only when the application is made.

Rejected: Certum's open-source certificate (49 EUR a year, and its cloud
key asks for codes from a phone, which a release job cannot give); Azure
Artifact Signing (about 10 USD a month, individuals only in the USA and
Canada); the Microsoft Store (another package format and a store review).

Would change: SignPath accepting the project; the first update showing
that macOS drops grants of a self-signed app; a reason to pay for a
Developer ID.

## D71. The programs end themselves on Windows (2026-12-21)

`wsf` and `wsf-app` end with `TerminateProcess` on themselves
(`wsf_platform::leave`), after writing out stdout, instead of returning from
`main`.

- Both leave threads running at their end on purpose: an adapter stuck in the
  OS must not keep the process alive. Returning from `main` makes Windows kill
  those threads and then run the cleanup of every loaded library, which uses
  the heap. A `wsf console shutdown` spun there forever once
  ([PROGRESS.md](PROGRESS.md)), and the Windows setup needs that command to
  end before it can replace `wsf.exe`.
- Nothing is lost: the node, its files and its peers are shut down before
  this point, and the kernel closes handles, pipes, locks and hooks.
- Other systems keep the normal exit; they do not kill threads first.

Rejected: waiting for the threads (one may be stuck in the OS, the reason for
not waiting); fewer libraries at start (Direct3D is one of many).

Would change: a step at exit that needs a library's own cleanup.

## D72. The service captures the keyboard and mouse by default (2026-12-21, on Linux too since D80)

Without `service.json`, `wsf service` captures local input on Windows and
macOS. "Control other devices from this keyboard and mouse" in Settings turns
it off. Changes D37, which kept capture off unless asked for.

- With capture off, a device can be paired, placed and shown on a monitor
  while the pointer stays on this one, and nothing on the monitor says why.
  Version 0.2.0 was used that way.
- Capture alone sends nothing. Control still needs the peer's permission, and
  a placement, a picture on a monitor or the Control action to start it.
- A `service.json` that says `"kvm": false` keeps it off. The file holds all
  three settings, so a home where another one was changed before keeps
  capture off too: the two cases look the same.
- Linux stays off. It has no capture yet, and on would only show as a fault
  in Diagnostics.
- `wsf run` still captures only with `--kvm`.
- The cost on a Mac: its first start asks for Input Monitoring and
  Accessibility even if the Mac is only ever controlled.

Rejected: on by default only on Windows (the same dead end on a Mac that
controls); turning it on when a device is placed or shown (a hook that
appears as a side effect of another action).

Would change: capture on Linux, which would then be on too; the prompts
putting off people who only want their Mac controlled.

## D73. Late frames through the playback ring, and the Mac's own speakers (2026-12-21)

The first sound between two real machines (0.2.0, a MacBook on Wi-Fi heard on
the wired Windows PC) was choppy. The counters said why: in 18 s, 547 of 1829
frames (30 %) came too late and were concealed, at a buffer of 23.6 ms with a
target of 23.8 ms, no gap in the output and pings of 2 to 4 ms.

1. **The mixer renders for the time of the refill.** D52 rendered for when
   the samples play, 20 to 30 ms later, so the jitter buffer counted the time
   in the ring as its own delay. A frame has to be there when it is mixed:
   with a target of 24 ms about nothing was left for a late one. Now the
   delay is what a frame waits before it is mixed, and the ring comes on top.
   The sound plays 20 to 25 ms later than before; it had been early by what
   it dropped.
2. **The simulation plays through the ring.** `audio/sim.rs` called the mixer
   directly, so nothing covered jitter and the ring together. With the ring
   and D52's clock it lost 1456 and 1622 of 5000 frames, the same 30 %; now
   none. On the two machines, with only `wsf` on the PC replaced: 25,990
   frames of music and pauses, none late, no gap, at the same target of 23 to
   24 ms while music played.
3. **A Mac that is heard is silent itself.** The process tap is
   `MutedWhenTapped`: what it reads does not reach the Mac's speakers, and
   macOS plays it there again when the tap is no longer read, also after a
   crash. Before, the sound came out twice, the second time later. `wsf`'s own
   output is not in the tap and stays audible. This holds while the listener
   has it muted or at volume 0 too; stopping the listen gives the sound back.

Not done: the same on Windows and Linux. Process loopback has no such mode,
and muting the output device would also mute what `wsf` plays and stay muted
after a crash. No setting for it on the Mac: nobody asked to hear both.

Would change: real use that still counts late frames (then the target's 95th
percentile, or its 10 ms of margin); the delay being noticed (then a smaller
ring, with a playback thread of higher priority); a wish to hear both.

## D74. A Clipboard page, and messages that end with what they are about (2026-12-22)

After "Send a file…" the app showed the reply of the console line, "file 1:
queued for MacBook", until someone dismissed it. The file had long arrived.
Nothing tied the text to the transfer.

1. **The message is made from the transfer, not from the reply.** The reply
   gives the transfer's number (`files::queued_line` and `queued_id`, one test
   for both). The store follows the numbers of one choice of files; files
   chosen for the same device while it still sends join them. A result without
   a failure goes away after 8 s, and so does every other message that is not
   an error. A failure stays until it is dismissed. The times are kept in the
   store, so a window that is opened again does not bring an old one back.
2. **One page for what goes between devices**, second in the rail. It replaces
   the "Files with" card of each device: with one place, a long send can be
   found without knowing the device. "Send a file…" is at its top, where it
   stays in reach however long the list gets.
3. **The history survives a restart**: the last 100 finished transfers in
   `transfers.json`. Without it an update, which restarts the service, would
   empty the page. Numbers go on from the highest saved one, so a number a
   client still follows never names another file.
4. **Speed and time left are averages since the start**, from `done` and the
   time the transfer started. Shown after 2 s.

Rejected: a system notification for the result (each OS has its own permission
for them); a history per device.

Would change: averages that mislead on links whose speed changes a lot (then a
window of the last seconds).

## D75. Images, formatted text and files on the shared clipboard (2026-12-22)

D35 shared plain text only. Decided on 2026-12-22: copying an image, formatted
text or files on one device and pasting on the other works both ways.

1. **One clip per stream**, `StreamOpen::Clip`, minor version 4: an offer with
   the parts and their sizes, a reply, the bytes, and an answer that says
   whether it is on the clipboard. Text goes this way too, so the sender learns
   what became of it. Peers below minor version 4 keep getting plain text on the
   old stream.
2. **Sent at the copy, not at the paste**, files included. A paste then works at
   once, also after the first device went to sleep or offline, and an ordinary
   program can paste it. Fetching at the paste needs a virtual file source on
   Windows and a file promise on macOS, holds the pasting program until the
   network is done, and many programs take only real files.
3. **At most 200 MB of files together**, 100 files, no folders. That is what
   sending at the copy costs every time something is copied, wanted or not:
   by calculation 2 s on a wired gigabit network and half a minute at 50 Mbit/s. "Send a
   file…" has only the receiver's limit, and the history says so. HTML and RTF get 4 MiB
   each and are left out above that; a PNG gets 64 MiB and 64 megapixels.
4. **Images travel as PNG** and are decoded before they go on a clipboard: other
   programs decode them next, and a damaged one should stop here. The `png`
   crate does it in safe Rust; it was in the tree through GPUI. It also makes
   the thumbnail.
5. **The HTML of a copied image is left out**: it only links to the picture,
   which is why a reader takes files, then text, then an image. Of Windows'
   "HTML Format" only the copied fragment goes, not the page around it and not
   its address. Styles that a program keeps in the page's head are lost; its
   RTF goes along.
6. **The newest copy wins.** A new one stops what still travels. A clip that
   arrives after something newer was copied is kept in the history and does not
   replace it: a large file must not overwrite what was copied a minute later.
7. **The Windows adapter is tested in another window station**, whose clipboard
   is separate from the user's, so the test needs no gate. It replaces the live
   test of D35, which would have replaced the content of the user's clipboard
   and never ran.

Rejected: files of any size with a question before sending (a question for
every copy); compressing folders (names, links and sizes inside need their own
rules).

Would change: 200 MB being too little in practice, or too much on slow links.

## D76. Copied files need the `files` permission too (2026-12-22)

A clip with files needs `clipboard` both ways, as every clip, and `files` on the
device that receives it. Amends D35 and D65.

- `files` means "this device's disk takes a peer's files". A clip that did it
  under `clipboard` alone would widen a permission people gave for text.
- The sender's history says which switch is missing on which device. A refused
  peer leaves no trace on the receiver, as in D65.
- They do not go to the receiving folder: nobody asked to keep them. Each clip
  gets a folder in the node home, deleted when neither the history nor the
  clipboard needs it any more, and at the stop or next start of the node.
- Files from a peer are never sent on, not even when they are copied again: a
  path that comes back spelled differently must not start a loop.

## D77. The clipboard history is in memory only (2026-12-22)

The Clipboard page lists the last 50 copies and copies one again.

- In memory only, gone when the service stops. What is copied is often private
  without being marked so, and a file on disk would outlive it. The file
  history is kept (D74), since it holds names and results, not content.
- Contents up to 96 MiB and received files up to 1 GB, the oldest dropped first;
  the entry stays without "Copy". The newest is always kept.
- Only while the clipboard is shared with a device: nothing is read otherwise
  (D35). Marked content is never in it.
- A copy that could not go is listed with the reason, since nothing else tells
  why a paste on the other device gives something old.
- Copying a text or image again makes it a copy of this device, which is shared.

Rejected: a switch for it. "Clear" and turning off sharing cover it.

Would change: a wish to keep some copies (then chosen ones, by hand).

## D78. A design system for the window (2026-12-22)

Every page drew its own rows, cards and sizes from one set of colors. At the
smallest window the name of a device stood one letter per line, a permission
looked like a live session, and the text on the main button had a contrast of
3.2 to 1. The window was redrawn after an approved mock of all nine pages and
the pairing question. The mock was HTML and is not part of the app.

1. **Pages name roles, not values.** `ui/kit` has the colors by purpose, the text
   sizes, the spacing and the controls. That made the themes of D79 possible
   without touching a page.
2. **What runs and what is allowed are two lists.** "Live activity" comes from
   the running sessions of the snapshot, the switches from the saved
   permissions. A test pins that a permission alone never shows as activity.
3. **Nothing looks changed before the service changed it.** Access, control,
   pairing and playback wait for the snapshot after the reply. The volume slider
   is the exception: it follows the hand and falls back after a refusal.
4. **The ribbon of the app icon is the sign of control.** It crosses the picture
   of the two screens only while one device controls the other. The words beside
   it say the same, and the picture goes when the text needs the room.
5. **Details fold.** Stream and sound counters, events and what a context sets
   are one click away, under the thing they belong to.
6. **Errors stay above the page, other messages at the foot.** The page does not
   move for a message that goes away by itself.
7. **Pairing and permissions are dialogs.** The focus stays inside, Escape
   closes, and the focus returns to where it was. The pairing question closes
   only with an answer, or when the code expires.

Differences from the mock: the presets of a key map, the monitor buttons on
Arrangement and everything on Contexts keep what they could do before, so those
pages show more than the mock. The emergency release keys always show, not only
during control.

[mockups/interface.html](mockups/interface.html) shows the first design (D11)
and no longer the app.

## D79. Themes of seven colors, kept by the app (2026-12-22)

1. **A theme names seven colors** (accent, background, sidebar, text, connected,
   warning, error) and a contrast. The other thirteen are derived, so an
   imported theme cannot leave a gap.
2. **Text can always be read.** Each color used as text moves toward the text
   color until it reaches 4.5 to 1 on every surface it is drawn on; status marks
   and the focus ring need 3 to 1. A theme whose own text fails is refused, on
   import and while editing, and the last readable one stays.
3. **The two default themes use the exact colors of the approved mock.** They
   differ from the derived ones, most of all in the tinted surfaces. The
   difference fades out as a copy's colors move away from the default theme, so
   the first small change does not repaint the window.
4. **Built-in themes never change.** An edit goes to a copy. Dark and light keep
   a choice each.
5. **`appearance.json` belongs to the app**, not to the service: no console line,
   no restart, and it works while the service is stopped. It is read value by
   value; one bad value falls back alone. A file with a theme that cannot be read,
   that is damaged or comes from a later version is copied aside under a free
   name and reported before anything replaces it.
6. **Theme files are data.** At most 16 KB, a version, a name without control
   characters and seven `#rrggbb` colors. Nothing in them is a path, an address or
   code.
7. **Fonts are the installed ones.** The app ships none.

The colors of the themes made after other projects are listed with their
sources and differences in [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md).

High contrast raises the contrast of the picked theme. It does not take over the
colors of a Windows contrast theme.

Rejected: `gpui-component` for ready-made controls and themes (a second design
system beside this one, and its themes have no readability check); colors in the
console's settings (they are no business of the node).

Would change: a wish to share the look between computers (then a context could
carry it).

## D80. Control from Linux: four ways in, one shape for the core (2026-12-22)

Decided without review on 2026-12-22. Supersedes D67 point 5.

1. **The core keeps its model.** D67 expected a second capture model, since the
   InputCapture portal gives nothing until the pointer is pushed over an edge and
   then only relative motion. Instead `linux_edge` turns that into what a hook
   reports: a cursor at the edge, then positions around the point where the core
   parked it. The core gained one question, `Node::crossings`: the sides beyond
   which a peer can be controlled now.
2. **The ways**, by session: X11 through XInput 2 raw events, and grabs while
   the lease is active, on two connections, because the X server shows raw events
   to every client but the one that holds the grab. Wayland through the
   InputCapture portal where it answers; else through strips one pixel wide of
   the layer shell with a pointer lock (sway, niri, labwc, river, Wayfire).
   Hyprland gets the strips although it has the portal: whenever another keyboard
   is used, `wsf`'s virtual one included, it makes a new EI keyboard and does not
   start it before the next capture, so that every key is lost until then, the
   emergency hotkey too (`CEis::resetKeyboard`, seen on 0.57.2).
   D67 held back from the strips for want of consent and of an escape of the
   compositor's own. They are built because those desktops have nothing else and
   because control starts from this keyboard, by its own user. The hotkey and the
   lease carry the safety there ([SECURITY.md](SECURITY.md)).
3. **Pictures of a peer** on Wayland give their own input: their window has the
   pointer over it and, with the focus, the keyboard. No portal could, as it
   starts only at outer edges.
4. **The portal's question comes when a peer is placed**, not at the start, so
   the user sees what it is for. After a refusal it comes again only for another
   arrangement.
5. **`control` and the Control button cannot start anything on Wayland**, and say
   what to do instead.
6. **On by default**, as D72 has it for the other systems. A `service.json`
   written before keeps `kvm` off.
7. **VA-API decoding is offered without a switch** (D47 point 5). Nobody can try
   a release with a variable they do not know of, and without it such a computer
   shows no screens at all.

8. **A locked screen ends control** and keeps the edges closed, by what lockers
   and logind say on the buses: KDE Plasma does not take the input back by itself.
   GNOME ends its portal sessions with the lock, refuses new ones until the
   unlock and forgets the stored permission when it is asked meanwhile. So `wsf`
   asks a second after the unlock, and only for sessions that the lock ended.
9. **Held keys repeat here** (400 ms, then every 33 ms): neither Wayland nor X11's
   raw events tell of repeats, and Windows and macOS do not repeat what is
   injected. A Linux desktop repeats by itself, so the injector there drops them.
10. **Strips take the pointer only when it is pushed outwards**, not when they
   appear under one that rests at the edge.

GNOME does not suspend a session when its barriers are set, as the portal's
documentation says; it refuses the barriers. The session is disabled first.
sway locks the pointer only for a surface that has the keyboard already, so the
lock is asked for after that.

Rejected: libei and libportal (D22); the RemoteDesktop portal's own session for
capture (it has none); reading `/dev/input` (needs root or a group that reads
every key).

Would change: InputCapture in xdg-desktop-portal-wlr, which would then be used by
itself; a Hyprland that starts its new EI keyboards; compositors that ask for consent before a pointer lock.

## D81. The clipboard on Linux: data-control, else X11 (2026-12-22)

Decided without review on 2026-12-22.

- **data-control** (`ext-data-control-v1`, else the wlroots one) on KDE Plasma,
  sway, Hyprland, niri and others. No window, no focus, no portal.
- **X11's selection** in X11 sessions, and on GNOME through Xwayland. GNOME has
  no data-control and does not plan it. The portal's Clipboard interface, which
  D35 had in mind, lives only inside a RemoteDesktop session: sharing the
  clipboard would then need the permission to be controlled, and end with it.
  GNOME keeps X11's selection equal to its own in both directions, seen on
  GNOME 51 with a GTK 4 program on the other side.
- Files go as `text/uri-list` and `x-special/gnome-copied-files`, always as a
  copy. HTML gets its character set in front, as on macOS.
- A thread listens and counts changes; the core still polls the counter (D35).
- No new crate: features of `x11rb`, `wayland-protocols` and
  `wayland-protocols-wlr`, all in the tree.

Would change: GNOME without Xwayland, which would leave the portal.

## D82. Packages for Fedora, openSUSE and Arch (2026-12-22)

- An `.rpm` and a `.pkg.tar.zst` beside the `.deb` and the AppImage, made by the
  release tool from the files of the `.deb` ([RELEASING.md](RELEASING.md)). The
  release run makes them; publishing stays one push.
- **No AUR package and no package repository**: each needs an account, keys and
  work per release that somebody has to do. People update with the command the app
  shows, as with the `.deb`.
- **Unsigned**, as the `.deb`. `dnf install` and `pacman -U` take a local file
  without a signature, `zypper` with `--allow-unsigned-rpm`. `rpm -U` does not on
  Fedora 45, so the app names `dnf` or `zypper`.
- One `.rpm` for both families: it names what it needs by library.

Rejected: Flatpak and Snap (a sandbox without the layer shell, data-control,
`/dev/i2c` and other programs' windows); a second packaging tool (`rpmbuild` and
`tar` are enough).

Would change: a distribution that packages it itself; many users who ask for
updates through their package manager.

## D83. Screens in X11 sessions, extra outputs on sway and Hyprland (2026-12-22)

Decided without review on 2026-12-22. X11 was left out in D34 and D68. Cinnamon,
MATE, Xfce and older installs still use it, so it gets what it can have.

- **Shown** in a window without the window manager over exactly one monitor, as on
  Windows, drawn by the same wgpu renderer. Vulkan wants libxcb's connection, so
  `x11rb` opens libxcb at run time for this window alone.
- **Captured** with MIT-SHM when DAMAGE reports a change, at most at the stream's
  rate, with the pointer drawn in from XFixes. The pictures take the path of
  PipeWire's: NV12 on the CPU, then the encoder.
- **No extra monitors**: X11 has no way to add one without a driver or a
  configuration of its own.
- **Windows are placed** by `_NET_MOVERESIZE_WINDOW`, in the work area, as on
  Windows. The frame is measured again after the move, since a window that was
  maximized gets another one.
- **sway and Hyprland** make an output without a screen when asked over their
  sockets (`create_output`; `output create headless`). Their ScreenCast portals
  offer no virtual source. wlr-screencopy gives its pictures. Their names are kept
  in `<home>/extra-outputs`, since they outlive a `wsf` that crashed, and the next
  start removes them.
- **sway only from 1.12.** 1.11 (wlroots 0.19) crashes or hangs, and with it the
  session and every open program, after an output was removed 3 to 130 times: 3
  where its picture was being captured, 129 where it was only moved before. The
  stacks end in freed objects of the output. 1.12 stood 590 rounds of the same,
  Hyprland 0.57.2 about 340. The version is asked over the socket.
- No new crate: features of `x11rb` and `rustix`, and crates already in the tree.

Rejected: XComposite's overlay for the capture (the root window has the same
picture); xf86-video-dummy for extra monitors (a configuration file and a restart
of the X server); wlr-screencopy for the user's own screens (the portal asks, and
nothing should go around that).

Would change: a measurement on real hardware that shows the copy to be too slow
(then DMA-BUF through DRI3, or NVFBC).

## D84. Waking a display, and staying awake together (2026-12-22)

Decided on 2026-12-22. Two things people with two computers on one desk asked
similar tools for: turning the other's display on from here, and not having one
computer lock while its user works on the other.

- **One message**, `Control::Awake { wake }`, minor version 5. It holds for 60 s and
  is repeated every 20 s, so a device that disconnects, sleeps or crashes is
  forgotten without a word.
- **One permission**, `awake`, off by default and mutual like the clipboard: each
  device tells only peers it allows when it is in use, and obeys only those. With
  `control` alone a peer may wake the display, since its first keystroke would.
- **In use** is not locked, and controlling a peer or input in the last 5 minutes
  that the app did not make itself. Without that last part two devices would keep
  each other awake for ever: input a peer sends resets the OS's idle time like a
  person's. The same reason rules out what cannot tell idle time apart from a held
  inhibitor (ext-idle-notify version 1): then the device counts as not in use.
- **Being controlled wakes the display** by itself, so an older controller gains it
  too. Input alone does not do it on sway, Hyprland and an Xfce session on X11 (seen
  in virtual machines).
- **A locked screen is not held awake** by a peer in use. The display would only
  burn, and nobody works there.
- **Each OS's own way** to turn a display on: a declared user activity on macOS, a
  display request (`SetThreadExecutionState`) on Windows, which also closes a screen
  saver that asks for the password, since input of a peer does not reach it, and on
  Linux Mutter's `PowerSaveMode`, `kscreen-doctor --dpms on` for KDE Plasma,
  wlr-output-power-management for sway and Hyprland, and DPMS on X11.
- **macOS hears of the user** too while keys are injected, at most every 2 s: others
  found that its lock screen refuses a right password while no user is active. A
  repeated announcement says it as well, but not to a display that is dark: that
  would wake it without anybody having asked. Whether macOS counts either as input is
  not known, so the node takes both for its own.
- **An idle inhibitor on wlroots compositors**, on a `wl_surface` without a role,
  which sway and Hyprland count as visible. Their portals' `Inhibit`, used since D46,
  usually answers and does nothing.
- **No screens is not news.** macOS may list none while its displays sleep. The last
  known ones stay, so that the pointer can still cross and wake them.
- No new crate: features of `windows`, `objc2-core-graphics` and `x11rb`.

Rejected:

- Holding the display on while the receiver is locked, for the reason above.
- Waking by itself, for instance when a peer comes into use: a display that somebody
  turned off would come on again and again.
- A permission on one side only: either a peer would learn when this device is used
  without being allowed to, or it could keep this device unlocked unasked.
- Unlocking the other device by itself: that would take a stored password.

Would change: a desktop that locks in spite of the inhibitor.

## D85. A Windows service that types on the lock screen (2026-12-22)

Decided on 2026-12-22. Staying awake together (D84) keeps a PC from locking, but one
that is locked can be unlocked only at its own keyboard. macOS and most Linux desktops
let a peer type the password. Windows does so for the system alone.

- **A service, installed on purpose** from Settings or with `wsf lock-screen install`,
  never by the setup. The setup needs no administrator, and most people do not need
  this.
- **`wsf.exe` itself, copied to Program Files**, not a program of its own: one binary
  to build, ship and update. What matters is who can replace the file and what it is
  told, not what else is linked into it.
- **A version of its own** (`lock_screen::VERSION`) beside the copy, so that app
  updates do not ask for an administrator each time. It goes up when the copy has to
  be replaced.
- **Service and helper apart.** A service cannot type into a user's session. The
  helper runs there, on the desktop of the password page, with a token that has lost
  the system's privileges, in a job that ends with the service.
- **Only the password page.** Questions for an administrator stand on the same desktop.
  A probe without the check answered one with two keys. The helper asks
  Windows for every key: is the session locked, does that desktop have the input, does
  no `consent.exe` run.
- **`wsf` looks at which desktop has the input** and hands over only what its own would
  not get. The result of `SendInput` cannot tell: at the password page it reports
  success and does nothing.
- **What is still down is released on the user's desktop** once it has the input
  again: the release of the Enter that unlocks may come when the helper types no more.
  Only that, by asking Windows: releasing every key that was typed there would tell each
  program that listens the characters of the password.
- **The rule in [SECURITY.md](SECURITY.md)** said never to bypass login screens. It
  now says what that meant: never without the password.

Rejected:

- A UIAccess build: it needs a signature and does not reach that desktop.
- A credential provider that signs in for the user: it would have to keep the password.
- Running all of `wsf` as the system, as similar programs do: the network, the parsers
  and the files of peers would run with every right.
- Also answering questions for an administrator from a peer: any program of the user
  could then answer its own.

Would change: a Windows interface for input at the lock screen; a way of asking for an
administrator that does not run as `consent.exe`, which the helper would have to know.

## D86. The Visual C++ runtime inside the Windows programs (2026-12-22)

Decided on 2026-12-22. `wsf.exe` and `wsf-app.exe` needed `VCRUNTIME140.dll`. Windows
does not bring it; most PCs have it from some other program, and so has every machine
that builds a release. On a fresh Windows 11 neither program started.

It is now linked into both (`crt-static` in `.cargo/config.toml`), and the release tool
refuses a Windows program that names the library.

Rejected:

- The runtime's own setup inside ours: it asks for an administrator, which our setup
  does not need.
- The DLL beside the programs: one more file to ship, sign and update, and the copy in
  Program Files (D85) would need it too.

The cost: a fix of Microsoft's in the runtime reaches users with our next release
instead of Windows Update. The rest of the C library (`ucrtbase`) goes in with it.

## D87. Cameras through the virtual camera of OBS Studio (2026-12-22)

Decided on 2026-12-22. The webcam often hangs on another computer than the one the call
runs on. Call apps only list cameras of the system, so the picture has to come out of a
virtual camera. Making one of its own needs, on macOS, a Camera Extension with a paid
Developer ID (D70), and on Windows a COM component that an administrator installs for
the whole machine (D69).

- **The virtual camera of OBS Studio**, on both systems. It is free, signed by its
  makers, widely used, and takes pictures from any program. Users install it themselves,
  once; it does not have to run.
- **Interface facts only.** OBS Studio is under the GPL. None of its code is copied,
  linked or shipped, and nothing is downloaded. What is used are names and a memory
  layout, in `windows/virtual_camera.rs`, `macos/virtual_camera.rs` and `camera.rs`.
- **The interface belongs to OBS and may change.** Its files are the same in 32.0.1 and
  33.0.3. If it changes, cameras stop working or are reported as not installed; nothing
  else depends on it.
- **A camera is a display stream** with another target, not a stream kind of its own: the
  packets, the recovery, the rate control and the teardown are the same.
- **A permission of its own**, off for every peer, those paired before included.
- **Not stored**, neither in the layout nor in a context: a webcam must not come on by
  itself because a program was started. While it is on, it is asked for again after an
  interruption.
- **One at a time.** A device uses one camera, since there is one virtual camera to feed,
  and gives its own to one peer.
- **No choice of a camera yet:** the default one on macOS, the first one on Windows,
  never OBS's own.
- **Always 1920x1080.** Chromium reads the virtual camera on Windows as BT.709 at that
  size but as BT.601 at 1280x720 (measured: a red of 181 came back as 163), and a call app
  that has the camera open should not see its size change. Other sizes are scaled onto
  black. On macOS it is the only size the camera has.
- **The format of the webcam** is the largest of at least 24 pictures a second, then the
  one nearest 30: many webcams give 1080p uncompressed at only 5. At most 8 Mbit/s.
- **On macOS a process of its own looks first** (2026-12-23). A process keeps the cameras
  that Core Media I/O found at its first use, so a service that looked before the
  extension was allowed never saw it. The service asks `system_profiler`, at the start and
  when the system extensions change, and uses Core Media I/O once the camera is listed.
- **Three reasons of their own** in the protocol, no camera, busy and blocked, because the
  user looks at the other computer and cannot see what is wrong with the webcam there.

Rejected:

- A virtual camera of its own on Windows through `MFCreateVirtualCamera`: it needs
  Windows 11 and the administrator install, for one system.
- A paid Developer ID for a Camera Extension: nothing in the release costs money (D40).
- Turning the webcam on only while a call app reads the virtual camera: OBS's interface
  does not tell.

Linux is left out: OBS uses `v4l2loopback` there, a kernel module, and call apps read
PipeWire cameras unevenly. New crates, for macOS only: `objc2-av-foundation` (cameras) and
`objc2-core-media-io` (the sink of a camera extension), of the family already in use.

Would change: OBS closing or changing the interface; a Developer ID for another reason,
which would allow a camera with the project's name.

## D88. Several controllers at once, if the controlled device allows it (2026-12-23)

Decided on 2026-12-23. A second peer that wants control while another has it is told `Busy`.
With two people, or two desks, an idle pointer on one computer then locks out the other.

- **A setting of the controlled device**, off by default, on top of the `control` permission
  of each peer. Up to eight at once.
- **One pointer, one keyboard.** The last one to move decides where the pointer is, also during
  the drag of another, and a key that one holds counts for all. What two hold goes up when the
  last of them lets go. A pointer for each peer would need every OS to have several.
- **An episode for each peer.** The first is the owner as before; the next takes its place when
  it leaves. What a peer holds is released when its own episode ends.
- **A click or a scroll is injected in one step with its position.** In two steps the move of
  another peer came in between, and in a test up to one click in ten landed there.
- **Everyone is named** in the app, the tray and `peers`: the user of the device must see who
  controls it.
- **Nothing changes on the wire**, so controllers need no update.

Chains stay refused (D15).

## D89. One command on the command line waits for its end (2026-12-23)

Decided on 2026-12-23. Many commands are answered at once and end later: a peer refuses
control, a display opens, a file arrives. The app and the interactive console show that as it
happens. `wsf console <command>` printed the first answer and left, so `ping` printed nothing
and a refused `control` looked like a success, to people and to scripts.

- **The service says how it ended**, on a request of its own (`wait`), from the events of the
  node. The reply to `run` stays immediate, so the app and older clients see no change, and a
  file that takes long says at once that it is queued.
- **Only looking.** Nothing depends on the client: when it leaves, the command goes on.
- **A display, a sound or a camera that is not there yet is an error**, although it stays
  assigned and is tried again; the text says so and names the command that ends it.
- **`pair` and `accept` ask in the same terminal.** No answer is a no.

Rejected: reading the lines that the console prints for people, which a change of a text would
break; an option to wait, which nobody would find.

## D90. Pages use the width of the window (2026-12-22)

Decided on 2026-12-22, after use in a full screen window: the pages stopped at 960 px and
left more than half of a 2560 px window empty, and no window could be narrower than 900 px.

- **No widest page.** Parts of a page (a title and its rows) stand in one to four columns,
  as many as fit at 560 px each. A part goes where the page is shortest so far, so the
  columns end at about the same height. `Ui::flow` in `ui/kit.rs` does it for every page.
- **Rows fold.** What stands at the end of a row (a button, a state) goes under the words
  when they would have less than 160 px, and a button's label may take two lines. This also
  gives room to languages with longer words (D91).
- **A compact window**, under 760 px at the default text size: the sidebar shows icons with
  their names under the pointer, labels stand above their fields, and the smallest window is
  460x420 instead of 900x600.
- **The drawing of the monitors** grows with the page, from 240 to 440 px in height.

Rejected: a wider limit, which moves the problem to the next larger screen; centering the
pages, which leaves the space empty on both sides.

## D91. The app in nine languages (2026-12-22)

Decided on 2026-12-22: English, Portuguese (Brazil), Spanish (Latin America), German, French,
Russian, Simplified Chinese, Korean and Japanese, for the window, the tray, the messages, the
service's notifications, the questions macOS asks for the app and the Windows setup.

- **The English text is the key**, as in gettext: `tr!("Send file")` in the source, and
  `crates/wsf-text/texts/<tag>.json` with the other languages, built into the programs. The code
  stays readable and a missing text shows in English. `trn!` picks the form for a number;
  Russian has three. `wsf-text/src/lib.rs` has the rules for writing texts. The crate is its
  own because `wsf` writes the notifications about copied files.
- **The system's language by default**, the first of its list that the app has. Settings >
  Language picks another one for the app alone, at once, and keeps it in `appearance.json`.
  Readers of Traditional Chinese get the next language of their list, not Simplified.
- **The service keeps speaking English**, because its console does. The app translates what it
  shows of it: `wsf-text/src/service.rs` lists the service's texts with places for names. What is
  not listed stays English: errors of the system, of drivers and of codecs.
- **English on purpose:** the command line, logs, the events on the Diagnostics page and the
  copied report, so that a report can be searched and answered.
- **A test keeps the files complete:** every text of the source is in every language with the
  same places, no text is left over, and the texts of the service still exist in its source.
  Renders in the language `marked` put every translated text in brackets, which shows the
  forgotten ones.
- **Fonts for Chinese, Japanese and Korean** are asked for by name, those of the language first:
  the three write some characters differently.
- **One new direct dependency,** `sys-locale`: the system's list of languages. It was in the tree
  on Linux through GPUI and brings no crates of its own on any of the three systems.
- **The setup** shows the language of Windows. cargo-packager has no German and no Russian
  messages and mistakes in the Portuguese ones, so these three are in `crates/xtask/nsis`.

Rejected:

- Fluent or `rust-i18n`: IDs for every text, the English moved out of the code and the tests of
  the wording rewritten, and a new tree of crates, for plurals and word order that 200 lines do.
- Codes instead of texts in the control protocol: about 300 messages in 40 files, and the console
  would need the English anyway.

The translations were not read by native speakers.
