# Technical feasibility

Summary of the Phase 1 research, December 2026. Every claim here comes from
the detailed reports, which cite their sources and mark each claim as
verified, inferred or unverified. Nothing below was tested on hardware.

| Topic | Report |
|---|---|
| Virtual displays and DDC/CI | [research/virtual-displays.md](research/virtual-displays.md) |
| Input capture and injection | [research/input.md](research/input.md) |
| Capture, encoding, transport, rendering | [research/video.md](research/video.md) |
| Audio and microphone | [research/audio.md](research/audio.md) |
| Rust libraries, GUI, licenses, CI | [research/libraries-and-gui.md](research/libraries-and-gui.md) |

## Verdict

The product is feasible on all three platforms, with two hard
dependencies outside the project's control:

1. macOS virtual displays rely on a private API.
2. Windows drivers need Microsoft signing: the virtual display driver
   (IddCx, user mode) and the virtual microphone driver (kernel mode).
   Whether attestation signing is still accepted for retail distribution in
   2026 is unconfirmed.

Everything else (KVM, capture, hardware encode and decode, audio routing,
Linux virtual microphone) uses documented APIs, with per-platform permission
and compositor caveats.

## Highest-risk assumptions

| # | Assumption | Status | Consequence if wrong | Next step |
|---|---|---|---|---|
| 1 | `CGVirtualDisplay` stays usable on macOS | Private API. Apple confirmed in October 2026 that no public API or entitlement exists. WindowServer crashes reported on macOS 27 under repeated create and destroy | No virtual displays on Mac; HDMI or DisplayPort dummy plug becomes the path | Prototype early on the M5; isolate behind capability detection |
| 2 | Attestation-signed drivers load on retail Windows 11 | Microsoft docs call attestation "for testing purposes only" since April 2026; the 2026 driver policy names only WHCP | Windows virtual display and virtual mic need WHCP/HLK certification or a licensed signed driver | Test on an enforcement-mode machine; ask Microsoft through Partner Center |
| 3 | macOS users can grant input permissions | macOS 27.3 moves event posting under "System & App Protection Override": no prompt, five warnings, persistent menu bar indicator | KVM onboarding on Mac is heavy; limited grants may not allow consuming taps | Prototype on 27.3 release; test PPPC profiles |
| 4 | Wayland input works across compositors | GNOME and KDE: portals plus libei. Hyprland partial. Sway has no InputCapture or RemoteDesktop portal | Per-compositor code paths; uinput fallback needs admin opt-in | Start with GNOME and KDE; document others |
| 5 | Text stays sharp in the video stream | 4:4:4 encode: NVIDIA yes, AMD no, Apple only through undocumented profiles | Blurry colored text on some hosts | Evaluate the AVC444 two-stream technique; measure on real content |
| 6 | Latency targets are reachable | No solid published glass-to-glass data. Estimate for text-clear 1440p165: 120–180 Mbit/s HEVC | Targets may need lower refresh or more bandwidth | Build the measurement harness before tuning |
| 7 | QUIC datagrams carry real-time video | quinn datagrams pass through QUIC congestion control (RFC 9221) | Stock controllers back off too hard for video | Custom controller or a separate UDP media socket in Phase 3 |

## Virtual displays

| OS | Mechanism | Documented | Install burden | Fallback |
|---|---|---|---|---|
| Windows | Own Indirect Display Driver (IddCx 1.10, user mode) from Microsoft's MS-PL sample, controlled by IOCTL with a watchdog | Yes | Signed driver package, admin install | HDMI or DisplayPort dummy plug |
| macOS | `CGVirtualDisplay` in an isolated module with runtime detection; ScreenCaptureKit capture; Developer ID, notarized, not the App Store | No (private) | None beyond screen recording permission | EDID dummy plug |
| Linux GNOME, KDE | ScreenCast portal `VIRTUAL` source (KDE custom sizes need Plasma 6.8) | Yes | Consent dialog | EVDI (DKMS, Secure Boot key) |
| Linux Sway, Hyprland | `swaymsg create_output`, `hyprctl output create headless` | Compositor IPC | None | EVDI |
| Linux X11 | Disconnected connector or NVIDIA `ConnectedMonitor` and `CustomEDID` | Partly | Session restart | EVDI |

DDC/CI monitor switching uses the project's own packets and parsers in
`wsf-core` (`ddc`, D63) over each OS's channel: the Monitor Configuration
API on Windows, `/dev/i2c-N` on Linux and the private `IOAVService`
functions on Apple silicon, verifying each switch by reading VCP 0x60 back.
The MIT crates `ddc-winapi`, `ddc-macos` and `ddc-i2c` were not used: they
bring older bindings and nothing for identifying monitors. Docks and
DisplayLink often block DDC, and a DisplayPort monitor switched away can
vanish from the source computer. `ddcutil` is GPL-2.0 and cannot be linked.

## Input

| OS | Capture | Inject | Main limits |
|---|---|---|---|
| Windows | `WH_KEYBOARD_LL`, `WH_MOUSE_LL` | `SendInput` with scancodes | Elevated windows ignore injected input silently; secure desktop and login need a signed system service; hooks can be removed after timeouts |
| macOS | Active `CGEventTap` | `CGEventPost` | macOS 27.3 permission flow (above); Secure Event Input blocks keyboard capture in password fields |
| GNOME, KDE | InputCapture portal plus libei (`ashpd`, `reis`, MIT) | RemoteDesktop portal plus libei | Ubuntu 26.04 LTS (GNOME 50) asks again every session; persistence needs GNOME 51+ or Plasma 6.7+ |
| Hyprland | InputCapture (0.56+, portal 1.4.0+) | wlroots virtual pointer and keyboard | New, open bugs |
| Sway | Edge-window capture | wlroots virtual pointer and keyboard | No portal support |
| X11 | XInput2 raw events and grabs | XTest | None notable |
| Any Linux | uinput (admin opt-in) | uinput | Needs device permissions |

Keyboard strategy: forward physical key positions (scancodes or HID usage
codes) and let the receiving computer's layout produce characters. Dead
keys, AltGr and input methods then work as on a local keyboard. A character
mode can cover mismatched layouts later. Anti-cheat systems may ignore or
flag injected input; that is documented, never worked around.

## Video

| Host | Capture | Encode |
|---|---|---|
| Windows | Desktop Duplication (system service for UAC and lock screen); Windows.Graphics.Capture fallback | NVENC direct (HEVC low-latency CBR, then H.264), AMD AMF, Intel oneVPL or D3D12 encode |
| macOS | ScreenCaptureKit, IOSurface | VideoToolbox HEVC low-latency, LTR frames |
| Linux | ScreenCast portal and PipeWire with DMA-BUF; KMS grab or X11 fallback | VA-API (AMD, Intel), NVENC through CUDA (NVIDIA) |

Receivers decode with D3D12 video, VideoToolbox, or VA-API and NVDEC, and
import frames into wgpu without CPU copies. The wgpu import calls are new and
unsafe, changed signature in v30 and v31, and accept only single-plane
buffers on Linux. The RTX 3080 and Apple chips cannot encode AV1. FEC,
retransmission on wired links, reference-frame invalidation and intra
refresh handle loss.

Licensing: FFmpeg is usable only as an LGPL build linked dynamically, without
x264 or x265. Sunshine and Moonlight (GPL-3.0) and RustDesk (AGPL-3.0) are
study-only. HEVC and H.264 patent exposure when driving OS or GPU encoders,
and the AV1 Sisvel pool, need patent counsel before commercial release.

## Audio and microphone

| OS | System capture | Virtual microphone |
|---|---|---|
| Windows 11 | WASAPI per-process loopback, excluding its own process | Kernel driver required (SysVAD or ACX sample, MS-PL), signing risk above. Interim: VB-CABLE under written license terms |
| macOS | Core Audio process taps (14.2+); ScreenCaptureKit fallback | Input-only HAL plug-in built on libASPL (MIT), signed and notarized `.pkg`, admin install |
| Linux | PipeWire sink monitor; per-app by linking to app nodes | PipeWire `Audio/Source` node from its own process; no install |

For the primary use case (headset on Windows, meeting on macOS) only macOS
needs a virtual microphone, so no Windows driver is required. Audio design:
Opus at 48 kHz in 10 ms frames (or PCM on wired LAN), adaptive jitter
buffer, per-stream resampling for clock drift. Estimated one-way latency
35–60 ms on wired LAN, not measured.

Risks: IPC from the sandboxed `coreaudiod` plug-in to the app; process-tap
stalls reported on a macOS 26.5 beta; classic Bluetooth headsets drop to
low-quality mono when their microphone is active; a denied macOS
system-audio permission yields silence with no error. BlackHole is GPL-3.0
and cannot be bundled.

## GUI

GPUI 0.3.0 (Apache-2.0, crates.io since 2026-12-09) has Windows, macOS and
Linux backends and screen reader support, but is pre-1.0, has no tray API,
and imports GPU textures without copies only on macOS. egui/eframe is the
fallback. A trial is scheduled before Phase 3 rendering; see
[DECISIONS.md](DECISIONS.md) D11.

## License constraints

- Study only, never copy: Deskflow, Synergy, Input Leap, Barrier (GPL-2.0),
  lan-mouse (GPL-3.0), Sunshine, Moonlight, Apollo (GPL-3.0), RustDesk
  (AGPL-3.0), BlackHole (GPL-3.0), SonoBus and Snapcast (GPL).
- Do not link: `ddcutil` (GPL-2.0), libportal (LGPL-3.0, use `ashpd`),
  x264 and x265.
- Dynamic linking only, with approval: FFmpeg (LGPL build), libevdi
  (LGPL-2.1).
- Usable with notices: Microsoft driver samples (MS-PL), VirtualDrivers VDD
  (MIT), DeskPad (MIT), libASPL (MIT), libopus (BSD), PipeWire (MIT),
  `ashpd`, `reis`, cpal, rubato.
- `cargo deny` enforces the Rust dependency allow-list. It cannot see native
  libraries, so native dependencies need manual review.

## Real-hardware work required

None of the following can be validated on this Windows machine alone:

- macOS: `CGVirtualDisplay` on the M5, 27.3 input permission flow,
  ScreenCaptureKit and VideoToolbox latency, HAL plug-in IPC.
- Linux: InputCapture and RemoteDesktop portals on GNOME and KDE, virtual
  outputs per compositor, VA-API and NVENC capture paths, PipeWire virtual
  source.
- Windows: IddCx driver install with test signing on a spare machine (not
  the primary workstation), retail signing policy, NVENC latency on the
  RTX 3080.
- Cross-machine: glass-to-glass latency, bandwidth at each target mode,
  audio drift over hours.
