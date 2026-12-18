# Changelog

All notable changes are listed here. Versions follow
[Semantic Versioning](https://semver.org). The release workflow refuses to
publish a version without a section in this file.

## [Unreleased]

### Added

- License: MIT OR Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`). The repository
  becomes public with the first release.
- Rust workspace with `wsf-core` and the `wsf` command-line tool.
- Device identity: Ed25519 key and self-signed certificate, device ID from
  the certificate hash.
- Local-network discovery over mDNS / DNS-SD.
- Pairing by six-digit code comparison, bound to the encrypted session.
- Encrypted, mutually authenticated QUIC sessions between paired devices.
- Automatic reconnection with backoff, duplicate-session resolution and
  immediate revocation.
- Interactive console (`wsf run`) with pair, accept, peers, ping and unpair.
- Background service (`wsf service`) and its client (`wsf console`, one
  command or an interactive console that answers pairing prompts), over a
  local control channel open only to the same OS user: a Unix socket with
  mode 0600 and peer uid checks on macOS and Linux, a named pipe with a
  current-user DACL and token SID checks on Windows. Newline-delimited JSON
  with snapshots of the whole state and pushed events. `wsf run` serves the
  same channel. New console commands `settings` (service.json: kvm, inject,
  discovery) and `shutdown`. A pairing prompt nobody answers expires after
  120 s.
- The app (`wsf-app`, GPUI): a tray icon on Windows and Linux, a menu bar item
  on macOS, with each paired device's daily actions (control, show on a
  monitor, share the clipboard, the four permissions; Control only while this
  device captures its input), release, the emergency hotkey, Open and Quit. A main window with the left rail, the Devices page
  (paired devices and their permissions, connection, ping and unpair; devices
  on the network with Pair; the pairing window with its countdown), the
  Settings page (the switches of `service.json`, with Restart the service when
  they differ from what runs) and the pairing dialog with the code in groups
  of three. The Arrangement page draws the local monitors to scale with each
  placed device beside its edge and the monitors that show a device, sets
  where each device sits (Left, Right, Above, Below, Nowhere) and which
  monitor shows it, and says in sentences how the pointer reaches it; no
  dragging yet. The Displays page shows a display through a chooser (device,
  monitor, a new virtual display with size, rate and sharp text, or one of the
  device's screens; sharp text keeps the apparent size and doubles the pixels
  in each direction, unlike the console's `x2`), lists what this device shows with its state,
  configuration and counters, and the displays peers view; while it shows a
  running display the app fetches a snapshot once a second. The Key maps page
  ticks the four presets, switches F1 to F12 between plain keys and the Mac's
  functions, and removes single keys. The Diagnostics page lists what this
  device can do and its OS permissions, the events with a filter, and Copy a
  report (never a pairing code or clipboard text). The app starts `wsf service` when none runs, allows one instance per home,
  follows the system's light or dark appearance and gives every control an
  accessible name and role. Snapshots carry `saved`, what `service.json`
  holds now.
- Release workflow that runs only on promotion to `main`. Each release carries
  a Windows setup, a `.deb` and an AppImage for Linux, a `.dmg` and an app
  archive for macOS on Apple silicon, and a plain archive per system, the
  command-line tool alone on Linux ARM64. Every package holds the app and
  `wsf` side by side with the licenses, and is unpacked and checked before it
  is published.
- The Windows setup stops a running `wsf service` before it replaces or
  removes files, and adds the install folder to the user's `PATH`.
- `wsf-app --version`.
- `THIRD_PARTY_LICENSES.md` in every package: the license texts of the Rust
  crates the programs are built from.
- "Start when I sign in" in the app's Settings starts the app at sign-in for
  the current user. It is off until turned on; the Windows uninstaller removes
  it.
- The app icon for the installers, drawn like the tray icon.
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
  and mouse hooks (used once to control a Mac) and `SendInput` injection
  (compiled, not yet run on real hardware).
- Key code tables for Windows, macOS and Linux generated from Chromium (see
  `THIRD_PARTY_NOTICES.md`).
- macOS adapter in `wsf-platform`: display enumeration in points, an active
  HID-level event tap for capture (emergency hotkey Control+Option+Shift+F12),
  `CGEventPost` injection with explicit modifier flags, double-click counts
  and line scrolling, and cursor warping. Injection was used once
  from a Windows PC, where F keys did nothing; capture has not run.
- `wsf run` prints the macOS permissions it lacks (Accessibility, Input
  Monitoring, Post Event) and where to grant them; injection and `--kvm`
  ask macOS for them.
- Linux receiver adapter in `wsf-platform`: a Linux machine can be
  controlled on GNOME 45+ and KDE Plasma 6.1+ under Wayland (RemoteDesktop
  portal and emulated input over EI, with a stored restore token in
  `portal-restore-token`) and in X11 sessions (XTest, RandR screens).
  Compiled and unit-tested on Linux; never run against a desktop. Linux
  capture is not implemented yet; Hyprland and Sway report the missing
  portal.
- `wsf run` on Linux reports a missing RemoteDesktop portal or X display,
  naming the session type, and on Wayland waits for the permission dialog
  at start.
- Display streams between paired devices: `view <id-prefix> on <n>` shows a new
  virtual display or an existing screen of a peer on a local screen, `unview`
  ends it, `displays` lists streams with their counters. Each stream has its own
  QUIC connection beside the session. What a screen shows is remembered and
  comes back after interruptions and restarts.
- Permissions to view screens and to extend this device with virtual displays,
  per peer, off by default, next to the one to control: `allow` and `deny` take
  `control`, `view` or `extend`. `peers` shows all three, `screens` numbers the
  screens.
- Control through the picture: the pointer on a monitor that shows a peer
  controls that peer, following the arrangement of the local monitors.
- `wsf run --test-display`: generated pictures instead of real displays, to test
  the connection between two devices.
- Display source for macOS: streams an existing display or a virtual one
  that it creates (`CGVirtualDisplay`, private API, checked at run time),
  captured with ScreenCaptureKit and encoded with VideoToolbox as HEVC or
  H.264. `wsf run` reports and asks for the screen recording permission.
  Used once with a Windows viewer, HEVC only. Needs macOS 12.3 or later. New dependencies, macOS only: `objc2`, `block2`, `dispatch2`,
  `objc2-foundation`, `objc2-screen-capture-kit`, `objc2-video-toolbox`,
  `objc2-core-media` and `objc2-core-video` (all usable under MIT).
- Display source for Windows: streams an existing monitor, captured with
  Desktop Duplication, or a virtual one from the project's driver if that is
  installed, encoded through Media Foundation as HEVC or H.264 on the GPU, else
  as H.264 on the CPU. The encoders and the whole stream were tested on one PC
  with generated pictures; capturing a screen and the virtual display never
  ran.
- Display source for Linux in Wayland sessions: streams an existing screen or a
  virtual display through the ScreenCast portal and PipeWire, encoded as H.264
  through NVENC on NVIDIA GPUs and through VA-API on AMD and Intel GPUs.
  libpipewire, libva, libcuda and libnvidia-encode are opened at run time.
  NVENC ran under WSL2 on one NVIDIA GPU with generated pictures, and
  Microsoft's decoder on Windows checked its output; VA-API has not run on a
  GPU. The desktop asks once per screen. `wsf run` reports a missing portal,
  library or encoder. The PipeWire part was tested with generated pictures; the
  rest is compiled, never run on a desktop. New direct dependency, Linux only:
  `libc` (MIT OR Apache-2.0), already in the tree.
- Display viewer for Windows: H.264 and HEVC decoding through Media Foundation,
  on the GPU where possible, shown in a fullscreen Direct3D 11 window that never
  takes the focus. Tested on the CPU and on one PC with an NVIDIA GPU, with
  generated video.
- Virtual display driver for Windows (`drivers/windows-display`), derived from
  Microsoft's IndirectDisplay sample (Microsoft Public License). Built and
  checked, not installed or loaded yet.
- Display streaming core in `wsf-core`: video datagrams with resends, adaptive
  Reed-Solomon parity and refresh requests, pacing and adaptive bitrate, jitter handling, codec and chroma
  negotiation, counters that keep measured and estimated values apart, the
  adapter traits with synthetic implementations, and a pool that keeps
  virtual displays across short interruptions. New dependency:
  `reed-solomon-simd` (MIT AND BSD-3-Clause).
- Keys posted on a controlled Mac carry the Fn and keypad flags of real ones,
  so F keys and shortcuts such as Ctrl+Up can match. Print Screen, Scroll Lock
  and Pause go out as F13, F14 and F15, as macOS does with a PC keyboard.
  Type-checked only.
- On a Windows PC that controls a peer, Ctrl+Alt+Del, the lock screen, a UAC
  prompt or switching users ends control and forgets the keys held before.
  In the second hardware session Ctrl+Alt+Del and Windows+L did; a UAC prompt
  and a user switch were not tried.
- On a Mac that controls a peer, locking the screen or switching users ends
  control the same way. While the Mac stays locked, its capture passes every
  event through and reports nothing, so the pointer cannot start control from
  the lock screen. Type-checked only. No new dependency: a new feature of
  `objc2-core-graphics` (`CGSession`).
- `wsf run` keeps the display on and the system awake while a display stream
  runs or a device is controlled: a power request on Windows, a power assertion
  on macOS. Not on Linux yet.
- The macOS encoder logs where the time of a picture goes (delivery, wait,
  encode call) every 10 s at info level and which rate control it opened.
  For a while `WSF_MACOS_ENCODER_SPEED=1` made it prefer speed over quality,
  for measuring. That switch is removed: in a live test on a MacBook, 60
  encode calls on an unchanged 1920x1080 picture were not shorter with speed
  over quality (HEVC 6.9 ms against 6.6 ms on average), so the encoder keeps
  quality over speed.
- Key map: the controlling device can send other keys to a peer than the ones
  pressed, one key to one key, stored by name in `layout.json`. Console command
  `keymap` with four presets (`swap-ctrl-command`, `ctrl-is-command`,
  `mac-positions`, `mac-functions`), none on by default. `fkeys mac` sends F1
  to F12 as the Mac's top-row functions, which travel as HID usages;
  only the macOS receiver performs them (type-checked, unverified). The
  emergency hotkey stays on the physical keys. New dependency, macOS only:
  `objc2-app-kit` (Zlib OR Apache-2.0 OR MIT), for the system-defined events
  of the media, volume and brightness keys.
- Shared clipboard for plain text between two paired devices, with its own
  permission per peer, off by default: `allow <id-prefix> clipboard` on both
  devices. A copy on one then lands on the other, up to 1 MiB. Content that an
  app marks as private (password managers, Windows clipboard history and cloud
  exclusion formats, nspasteboard.org types on macOS) is never sent. Text
  received from a peer is never sent on. The console prints when sharing starts
  and stops, and `peers` shows it. The clipboard is read only while it is
  shared. Windows adapter compiled and unit-tested, never run against a real
  clipboard; macOS adapter type-checked only; none on Linux yet. On macOS 15.4
  and later `wsf run` reports when "Paste from Other Apps" would ask. No new
  dependency: new features of `windows` (`Win32_System_DataExchange`,
  `Win32_System_Memory`) and `objc2-app-kit` (`NSPasteboard`).
- `fkeys mac` sends F5 as Dictation and F6 as Do Not Disturb, the functions
  `dictation` and `do-not-disturb` (or `dnd`). Do Not Disturb travels as the
  generic desktop usage 0x019B, the only function outside the consumer page.
  On a controlled Mac, functions posted as key events carry the Fn flag, and
  next and previous track go out as the NX keys fast and rewind, as the
  MacBook's own top row sends them. Type-checked only.
