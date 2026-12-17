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

Last updated 2026-12-16. Test hosts so far: Windows 11 Pro (x86_64) and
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
has not been compiled for macOS. The release workflow will build and test it
on `macos-latest` at the first release; compile and run it on the MacBook
before then.

Level 6 for every row needs two real machines on the same LAN. See
[PROGRESS.md](PROGRESS.md) for the manual test plan.

## Phase 2a: software KVM core and Windows adapter

| Capability | Windows | macOS | Linux | Evidence and notes |
|---|---|---|---|---|
| Key code tables (HID to scan code, kVK, evdev) | 5 | 3 | 5 | Pure data in `wsf-core`; unit tests (round trips, duplicates, spot checks against the Chromium source) |
| Ownership, permissions, release guarantees | 5 | 3 | 5 | Unit tests of the state machine; loopback integration tests with a recording injector, including network blackhole, session loss, unpair, deny, release, shutdown, hotkey |
| Edge crossing, entry mapping, mixed scales | 5 | 3 | 5 | `KvmController` unit tests (multi-monitor, mixed resolutions and scales, corners, held buttons, return crossing, parking); one loopback round trip |
| Input stream and pointer datagrams | 5 | 3 | 5 | Loopback integration tests, including stale and foreign datagrams and malformed streams |
| Capture filter (lease, held keys, hotkey) | 5 | 3 | 5 | Unit tests; integration tests run it through a fake hook |
| Screen enumeration | 4 | 2 | 2 | Windows: compiled, never run. macOS, Linux: returns `Unsupported` |
| Input capture (low-level hooks) | 4 | 2 | 2 | Windows: compiled, never run; helper functions unit-tested. macOS, Linux: Phase 2b |
| Input injection (`SendInput`) | 4 | 2 | 2 | Windows: compiled, never run; helper functions unit-tested. macOS, Linux: Phase 2b |

Level 4 for the Windows adapter is deliberate: its live test is ignored and
also needs `WSF_LIVE_INPUT_TESTS=1`, because it moves the real cursor. It
runs only during the manual hardware batch in [PROGRESS.md](PROGRESS.md).
The Linux column is from `cargo test` under WSL2 (Ubuntu 26.04), where the
adapters are the `Unsupported` stubs.

## Later phases

All at level 2 (researched). Details and sources in
[FEASIBILITY.md](FEASIBILITY.md).

| Capability | Windows | macOS | Linux |
|---|---|---|---|
| Input capture | Phase 2a above | Active `CGEventTap`; macOS 27.3 permission flow | InputCapture portal (GNOME, KDE, Hyprland), XInput2 on X11; Sway needs edge-window capture |
| Input injection | Phase 2a above; not into elevated windows without a service | `CGEventPost` | RemoteDesktop portal plus libei, wlroots virtual devices, XTest, uinput |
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
- Anti-cheat systems may ignore or flag injected input.
- Protected content (DRM video) is not captured.
