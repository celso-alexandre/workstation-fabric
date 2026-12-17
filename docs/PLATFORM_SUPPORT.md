# Platform support

What works where, and how sure we are. Levels never claim more than was
observed:

| Level | Meaning |
|---|---|
| 1 | Not started |
| 2 | Researched |
| 3 | Implemented (code exists, not built for this platform) |
| 4 | Compiled for this platform |
| 5 | Tested in simulation (automated tests, loopback or single host) |
| 6 | Tested on real hardware (two physical machines on a real network) |
| 7 | Fully validated (level 6 across the supported OS versions, with measurements) |

Last updated 2026-12-17. Test hosts so far: Windows 11 Pro (x86_64) and
Ubuntu 26.04 under WSL2 on the same PC. No macOS machine and no second
physical computer have been used yet.

## Phase 1: network foundation

| Capability | Windows | macOS | Linux | Evidence and notes |
|---|---|---|---|---|
| Identity, device ID, key file | 5 | 3 | 5 | Unit tests. Key file mode 0600 verified by test on Linux only |
| Trust store | 5 | 3 | 5 | Unit tests |
| QUIC sessions, mutual TLS, authorization | 5 | 3 | 5 | Integration tests on 127.0.0.1, including copied-certificate and wrong-version refusal |
| Pairing (code comparison) | 5 | 3 | 5 | Integration tests; CLI demo test on Windows; two-process console demo on Linux |
| Reconnection, restart, crash restart | 5 | 3 | 5 | Integration tests, including a UDP proxy with 10 % loss and a blackout |
| Revocation | 5 | 3 | 5 | Integration tests and both console demos |
| mDNS discovery | 4 | 3 | 5 | Linux: ignored test run explicitly, plus discovery between two processes on one host. Windows: never run, because binding mDNS triggers a firewall prompt |
| Dual-stack `[::]` bind | 4 | 3 | 5 | Linux console demo listened on `[::]` and peers connected over IPv4. Windows tests bind 127.0.0.1 only |
| CLI console | 5 | 3 | 5 | Windows: CLI demo test drives two `wsf run` processes. Linux: scripted two-node console demo |

macOS is level 3 everywhere: the code has no macOS-specific paths, but it
has not been compiled for macOS (since Phase 2b the whole workspace is
type-checked for macOS, see below). The release workflow will build and test it
on `macos-latest` at the first release; compile and run it on the MacBook
before then.

Level 6 for every row needs two real machines on the same LAN. See
[PROGRESS.md](PROGRESS.md) for the manual test plan.

## Phase 2a, 2b and 2c: software KVM core, Windows, macOS and Linux adapters

| Capability | Windows | macOS | Linux | Evidence and notes |
|---|---|---|---|---|
| Key code tables (HID to scan code, kVK, evdev) | 5 | 3 | 5 | Pure data in `wsf-core`; unit tests (round trips, duplicates, spot checks against the Chromium source) |
| Ownership, permissions, release guarantees | 5 | 3 | 5 | Unit tests of the state machine; loopback integration tests with a recording injector, including network blackhole, session loss, unpair, deny, release, shutdown, hotkey |
| Edge crossing, entry mapping, mixed scales | 5 | 3 | 5 | `KvmController` unit tests (multi-monitor, mixed resolutions and scales, corners, held buttons, return crossing, parking); one loopback round trip |
| Input stream and pointer datagrams | 5 | 3 | 5 | Loopback integration tests, including stale and foreign datagrams and malformed streams |
| Capture filter (lease, held keys, hotkey) | 5 | 3 | 5 | Unit tests; integration tests run it through a fake hook |
| Screen enumeration | 4 | 3 | 4 | Windows: found the two monitors of one PC in the gated test of Phase 3c, at 100 % only. macOS: `CGGetActiveDisplayList` in points, type-checked only. Linux: X11 RandR 1.5 monitors (root window without them); on Wayland the regions of the RemoteDesktop session's EI absolute pointer device, in logical pixels. Compiled and region and primary-screen helpers unit-tested; never run on a desktop |
| Input capture (low-level hooks, event tap) | 4 | 3 | 2 | Windows: compiled, never run; helper functions unit-tested. macOS: active HID-level `CGEventTap`, type-checked only; its state logic (flags-changed decoding, scroll units) unit-tested on Windows. Linux: not started (researched; returns `Unsupported`), next after 2c |
| Input injection (`SendInput`, `CGEventPost`, EI, XTest) | 4 | 3 | 4 | Windows: compiled, never run; helper functions unit-tested. macOS: type-checked only; modifier flags, double-click counting and scroll accumulation unit-tested on Windows. Linux: GNOME 45+ and KDE Plasma 6.1+ on Wayland through the RemoteDesktop portal and EI (`ashpd`, `reis`), any X11 session through XTest (`x11rb`); compiled, keycode, button, wheel and restore-token helpers unit-tested, never run on a desktop. Hyprland, Sway and other wlroots compositors: unsupported (no RemoteDesktop portal) |
| Permission report (`wsf run`) | n/a | 3 | 4 | macOS: Accessibility, Input Monitoring, Post Event preflight and request calls, type-checked only. Linux: session type, the RemoteDesktop portal (version 2, keyboard and pointer) on Wayland, an X display with XTEST on X11; on Wayland also the ScreenCast portal, the PipeWire library and the VA-API encoder; compiled only |

Level 4 for the Windows adapter is deliberate: its live test is ignored and
also needs `WSF_LIVE_INPUT_TESTS=1`, because it moves the real cursor. It
runs only during the manual hardware batch in [PROGRESS.md](PROGRESS.md).
The Linux column is from `cargo test` under WSL2 (Ubuntu 26.04). WSL2 has no
GNOME or KDE portal and nothing may inject input on that PC, so the Linux
adapter was compiled, linted and its pure helpers unit-tested, but never
run; its live test (`live_injector`) is ignored and gated like the others.

The macOS adapter is level 3: type-checked, never built into a binary,
never run. `cargo check` and `cargo clippy -D warnings` (all targets,
including tests) pass for `aarch64-apple-darwin` and `x86_64-apple-darwin`
on the Windows host. That proves the code matches the binding crates' types;
it does not prove it links, and no code generation or Apple SDK was
involved. `ring`'s build script needs a C compiler for the target, which
Windows lacks, so the check ran with a stand-in compiler that writes empty
objects (outside the repository; `check` never links). The first real
macOS build is step 1 of the manual batch in [PROGRESS.md](PROGRESS.md).

## Phase 3: display streaming

| Capability | Windows | macOS | Linux | Evidence and notes |
|---|---|---|---|---|
| Media core (packets, recovery, rate control, timing, traits, counters) | 5 | 3 | 5 | Phase 3a. Unit tests and a simulated link in virtual time, run on Windows and Linux (WSL2) |
| Streams between nodes (requests, permissions, media connection, retries, teardown) | 5 | 3 | 5 | Phase 3b. Loopback integration tests with synthetic capture, codec and window, including 2 % loss, an outage, failing and panicking adapters; a console test with two `wsf run --test-display` processes. Run on Windows and Linux (WSL2), never between two machines |
| Control through a picture | 5 | 3 | 5 | Phase 3b. `KvmController` unit tests; loopback integration tests with a fake capture hook and two peers on two monitors. No real mouse used |
| Decoding (H.264, HEVC, 4:2:0) | 5 | 2 | 2 | Phase 3c, Media Foundation. H.264 on the CPU in every test run: each frame gives its picture at once, odd sizes, size changes, damaged and reordered frames. H.264 and HEVC on a GPU (GeForce RTX 3080, driver 610.88) and on the CPU in a gated test: 2560x1440, 120 frames from NVIDIA's encoder. No other GPU vendor tried, no stream from another machine or a Mac |
| Drawing decoded pictures | 5 | 2 | 2 | Phase 3c, Direct3D 11. Colors, pixel exactness, scaling and black bars checked on Microsoft's software rasterizer; on a GPU only drawn, never looked at or read back |
| Capturing a display | 4 | 3 | 4 | Windows: Phase 3e, Desktop Duplication. Compiled, never run; the pointer shapes and the limit on the rate are unit-tested. macOS: Phase 3d, ScreenCaptureKit. Type-checked only; no Mac has run it. Linux: Phase 3f, ScreenCast portal and PipeWire. The PipeWire client ran (level 5) under WSL2 against private copies of PipeWire 1.6.2 and WirePlumber 0.5.13 with generated pictures: right pixels, damaged buffers skipped, a lost source and a killed daemon reported, 50 starts and stops without a leak. The portal part is level 4. No desktop was captured |
| Encoding (H.264, HEVC, 4:2:0) | 5 | 3 | 4 | Windows: Phase 3e, Media Foundation. Conversion from the desktop's format and H.264 on the CPU in every test run, through the decoder and the drawing code, and once over a stream between two nodes on loopback. H.264 and HEVC on a GPU (GeForce RTX 3080, driver 610.88) in gated tests at 2560x1440, also between two nodes at 60 and 165 Hz. Generated pictures only; no other GPU vendor tried. macOS: Phase 3d, VideoToolbox. Type-checked only. The conversion to Annex B, the choice of references and the bitrate rule are unit-tested on Windows; the simulated link runs an encoder that picks its references the same way. Linux: Phase 3f, VA-API, H.264 only. Compiled, no GPU driver has run it; struct layouts and bit fields are compared with the C headers. Its parameter sets and slice headers are tested on Windows: Microsoft's decoder gives every picture at once, with the right size, range and bytes. The conversion to NV12 is unit-tested |
| Virtual displays | 4 | 3 | 4 | Windows: Phase 3e, client of the driver below. Compiled, never run; its requests are tested against the driver's header. macOS: Phase 3d, `CGVirtualDisplay` (private API). Type-checked only, which cannot check private selectors; they are checked at run time. The pool and the removal after a minute are unit-tested on Windows with a fake display. Linux: Phase 3f, `VIRTUAL` sources of the ScreenCast portal on GNOME and KDE. Compiled only. KDE before Plasma 6.8 makes them 1920x1080 only, and a request for another size fails. Hyprland's portal lists the type but makes no monitor |
| Fullscreen viewer window | 4 | 1 | 1 | Phase 3c. A gated test opened it on the second monitor of one PC, fed it 3 s of video and closed it. A screen saver covered both monitors, so Windows reported every picture as hidden: whether it looks right, keeps the focus and hides the cursor is open |
| Virtual display driver | 4 | n/a | n/a | Phase 3g, `drivers/windows-display` (IddCx 1.4, UMDF 2.25). Built with Microsoft's driver kit; the INF passes InfVerif and the catalog tool accepts the package; the monitor description is tested as an ordinary program. Never installed or loaded |

Viewers on macOS and Linux have no code yet; see the table below for what is
planned. Streaming from a Mac needs macOS 12.3 or later. On Windows a screen
that is rotated in the display settings cannot be streamed, nor one screen to
two viewers at a time. Streaming from Linux needs a Wayland session with the
ScreenCast portal, libpipewire 0.3, libva 2 and a GPU driver with a VA-API
encoder for H.264 (AMD or Intel). Existing screens there can be chosen only
while the remote desktop session runs, because the list of screens comes from
it: not with `--no-inject`. Virtual displays work without it, as a picture
only.

## Later phases

All at level 2 (researched). Details and sources in
[FEASIBILITY.md](FEASIBILITY.md).

| Capability | Windows | macOS | Linux |
|---|---|---|---|
| Input capture | Phase 2a above | Phase 2b above | InputCapture portal (GNOME, KDE, Hyprland), XInput2 on X11; Sway needs edge-window capture |
| Input injection | Phase 2a above; not into elevated windows without a service | Phase 2b above | Phase 2c above (GNOME, KDE, X11); wlroots virtual pointer and keyboard (Hyprland, Sway) and an admin-installed uinput fallback later |
| Secure desktop, login screen | Signed system service needed | Login window unverified | Compositor-dependent |
| Virtual displays | Own IddCx driver (user mode), Microsoft signing required | `CGVirtualDisplay` (private API) | ScreenCast portal virtual source (GNOME, KDE), compositor IPC (Sway, Hyprland), EVDI fallback |
| Screen capture | Desktop Duplication, Windows.Graphics.Capture | ScreenCaptureKit | PipeWire through the portal |
| Hardware encode | NVENC, AMF, oneVPL, D3D12 | VideoToolbox | VA-API, NVENC |
| Hardware decode | D3D12 video, NVDEC | VideoToolbox | VA-API, NVDEC |
| 4:4:4 text-clear encode | NVIDIA only | Undocumented profiles | NVIDIA only |
| System audio capture | WASAPI per-process loopback | Core Audio process taps (14.2+) | PipeWire monitor |
| Virtual microphone | Kernel driver, signing risk | HAL plug-in (libASPL), admin install | PipeWire source node, no install |
| DDC/CI monitor switching | Monitor Configuration API | IOAVService (private) | i2c-dev |

## Known platform limits (by design, documented, not worked around)

- Injected input does not reach elevated Windows windows unless a signed
  service is installed, and never reaches the secure desktop from a normal
  process.
- macOS Secure Event Input (password fields) blocks keyboard capture on a
  source Mac.
- Wayland compositors decide what is possible; portals show consent dialogs,
  and Ubuntu 26.04 (GNOME 50) asks again each session.
- X11 has no isolation between clients: XTest injection needs no consent,
  and any other X client could do the same or read input. XTest through
  Xwayland on a Wayland desktop reaches only X clients and asks through the
  portal every session, so wsf uses the portal directly in Wayland sessions.
- Anti-cheat systems may ignore or flag injected input.
- Protected content (DRM video) is not captured.
