# Roadmap

Each phase ships a vertical slice that can be demonstrated on real machines.
No operating system is deferred to a later phase: every phase lands on
Windows, macOS and Linux, or documents why a platform cannot do it.
Progress against these items lives in [PROGRESS.md](PROGRESS.md).

## Current priorities (2026-12-20)

The phases below keep their content, but the work goes in this order. Since
2026-12-20, testing on real machines means using installed releases; what has
never run on real hardware is listed in [PROGRESS.md](PROGRESS.md), and every
feature is reachable from the app.

1. **Interface (Phase 5):** the background service, the tray and menu bar, and
   the main window, first as in the [mockups](mockups/interface.html), redrawn since (D78). The toolkit
   trial of [DECISIONS.md](DECISIONS.md) D11 chose GPUI. Built on 2026-12-17
   (D37, D38); its manual tests on real machines are in [PROGRESS.md](PROGRESS.md).
2. **Build, release and update:** the release workflow on `main` produces an
   app that installs and runs on each OS, not only bare binaries, and then an
   app that updates itself with signed files. Milestones R1 and R2 under
   "Release pipeline and updater" below. The first promotion of `development`
   to `main` still needs an explicit approval of that release
   ([RELEASING.md](RELEASING.md)). This pulls the installers and secure
   updates forward from Phase 7; OS code signing and notarization stay there
   unless an app cannot run without them.
3. **Phase 3, where it stopped:** viewers on macOS and Linux, the PC and Linux
   as sources. Since 2026-12-20: viewers on Linux (NVIDIA, Wayland; D43) and
   macOS (D45) built and untested on hardware, NVENC's refresh from a kept
   frame (D44). VA-API decoding for AMD and Intel viewers on Linux is built
   and offered since 2026-12-22 (D47, D80), untested on a GPU. Control and the
   clipboard from Linux came the same day (D80, D81), and so did screens and
   window placement in X11 sessions and extra monitors on sway 1.12 and Hyprland
   (D83). Linux still lacks: extra monitors in X11 sessions, HEVC as a source,
   and the app on ARM.
   What is left needs real machines, through use of a release. The display
   driver is out of scope for now (below).
4. **Phase 4** (unified audio), built on 2026-12-20 as far as it goes without
   hardware (D48 to D56): the audio core, streams between nodes, adapters
   per OS, the Sound page, the audio threads, the echo guard, Linux system
   sound per application, and virtual microphones on Linux (a PipeWire
   source) and macOS (a plug-in the app installs). Between a real PC and Mac,
   the Mac's sound on the PC (2026-12-21) and the PC's microphone in a call on
   the Mac (2026-12-22) work.
5. **Then Phases 6 and 7** in order. Phase 6 was built on 2026-12-21 as far
   as it goes without hardware (D58 to D63): contexts saved and switched
   across devices, each device keeping and applying only its own part, behind
   a new `contexts` permission; the app's Contexts page and tray menu; local
   actions (open a program, place its windows on Windows and macOS, switch a
   monitor's input over DDC/CI) and a notification policy (Linux only); a
   fresh-context review and its fixes. Contexts ran between nodes on one PC;
   no action has run on a real machine ([PROGRESS.md](PROGRESS.md)). Phase 7
   started on 2026-12-21 (D64 to D70, table below).

This departs from the rule above that every phase lands on all three systems
before the next: Phase 3 stays open meanwhile. See D36.

### Out of scope for now (2026-12-20, D57)

- **The Windows display driver** (3g, IddCx): Windows loads it only with a
  signature from Microsoft (an EV certificate and attestation through
  Partner Center, or test signing with Secure Boot off).
- **A Windows virtual microphone:** Windows has no user-mode way to add an
  audio input; it needs a kernel driver with the same signing.

The app works without either: Windows shows the displays of peers and
streams its own screens, and the virtual microphone sits on the Mac or the
Linux device, where a call runs (the main setup: the headset on the PC, the
call on the Mac). The driver's code stays in `drivers/windows-display` and is
not built by the release. Would change: a signing route that the project
can use, or a setup that needs a call on Windows with the microphone of
another device.

## Release pipeline and updater (next, before Phase 3)

Decided on 2026-12-18 (D40): priority 2 follows the release pipeline and
updater of the steward project, which published its first releases with that
pipeline on 2026-12-18. Its principles carry over unchanged: one release path (a
fast-forward push of `development` to `main`), a published version is never
replaced, tests run inside each OS's build job, every package is unpacked and
checked before upload, the job that holds the write token runs only the
project's own code besides git and gh, every tool is pinned, nothing paid, and
a missing signing key fails closed.

| # | Milestone | Status |
|---|---|---|
| R1 | Release pipeline: a release tool without third-party dependencies (`crates/xtask`: version, notes, plan, package, installers, check-assets), each rule unit-tested and broken once on purpose; the workflow as plan, build and test per OS, release; installers per OS with an install-kind marker per format, each unpacked and checked on the runner; pinned packaging tools that refuse downloads; Linux built on `ubuntu-24.04` | pass A built on 2026-12-18 (the release tool, the workflow, the installers with markers, the service stop in the Windows setup, pinned tools), rehearsed on Windows and in WSL, never run on GitHub; pass B on 2026-12-18: Start when I sign in, an off-by-default Settings switch writing a per-user entry, tested on Windows and in WSL, type-checked for macOS, never clicked in the app. The license texts of the compiled crates are in every package since 2026-12-18. The flaky Windows video test was a Phase 3 decoder problem, fixed on 2026-12-20 (D42). 0.1.0 published on 2026-12-18 by the release workflow, all four build jobs passing on GitHub's runners ([PROGRESS.md](PROGRESS.md)); nothing has been installed from it on any OS yet |
| R2 | Updater: minisign signatures made by a `sign` job, `latest.json` on each release, a `verify` job that checks every file with the updater's own code, the install step of each kind, `wsf update` and an Updates card in the app | decisions recorded on 2026-12-18 (D41). Pass 1 built on 2026-12-18: the trust core in `crates/wsf-update` (feed, version decision, install kind, release file per kind and target, redirects limited to GitHub, caps, signature checks, a download that returns only checked bytes) and `wsf update [--check] [--json]`, which reported and installed nothing. Pass 2a built on 2026-12-18: `xtask sign` and `xtask feed`, `check-assets` requiring the 19 files (9 assets, a `.minisig` each, `latest.json`), the sign and verify jobs and the release job waiting for both, and the verify job's test with the updater's own code; rehearsed in WSL with a throwaway key, never run on GitHub. Pass 3 built on 2026-12-18: the install steps (`wsf_update::install`: the setup with `/P /NS` and `/R` from the app, the AppImage file, the app bundle swap, the archive swap with rollback), `wsf update [--check] [--yes] [--json]` installing after consent with the app closed and the service stopped, and the Updates card on the Settings page; unit-tested on Windows and in WSL, the card rendered offscreen, no install step run on a real install, the app never opened. The release key made on 2026-12-19 with a password chosen by hand (key id D422220B8C9CB51D) and built in. Pass 2b built on 2026-12-18: `xtask mac-sign` and `mac-check` and the `sign-macos` job, which signs the macOS files again with the project's self-signed certificate (D41, decision 8); unit-tested off a Mac and type-checked for macOS, first run on GitHub with the next release. Three reviews with fresh eyes on 2026-12-18, of everything that signs, downloads or replaces files: none found a way to install an unsigned, older or foreign file; their other findings are fixed. Published in 0.1.1 on 2026-12-20, every job passing on GitHub ([PROGRESS.md](PROGRESS.md)); the first update on a real machine needs 0.1.1 installed by hand and a later release |

What differs from steward and is part of this work:

- **The service.** On Windows a running `wsf.exe` blocks replacing the file,
  and the installers close only the app. Installing over a running copy, an
  uninstall and an update must stop `wsf service` first; the app starts it
  again (D38). Needed in R1, not only R2.
- **Start when I sign in.** The Settings switch of the mockups, a per-user
  autostart entry without administrator rights, ships with R1.
- **Package contents.** Every package carries `wsf-app` and `wsf` side by
  side, `LICENSE-MIT`, `LICENSE-APACHE` and `THIRD_PARTY_NOTICES.md`; both
  programs answer `--version`. The `.deb`'s dependencies are derived from the
  libraries the app opens at run time (D34), not only from what it links.
- **The display driver** stays out of the installers and the updater: it
  needs an administrator and a signature Windows accepts, and `wsf` never
  installs it ([SECURITY.md](SECURITY.md)).
- **R2 needs a public repository.** The signing key lives in a GitHub
  environment that only `main` may use, and GitHub Free offers environments
  only to public repositories. The repository goes public with the first
  release (D39), so the first release ships R1 alone and the second ships the
  updater.
- **macOS grants.** Ad-hoc signed builds lose their permission grants when
  rebuilt ([SECURITY.md](SECURITY.md)). Decided on 2026-12-18 (D41, decision
  8): release builds carry the project's self-signed certificate, and the
  first update between two releases shows whether Screen Recording,
  Accessibility and Input Monitoring survive.
- **Windows signing.** None planned (D70, 2026-12-21): no feature needs it.
- **R2's network rule.** The updater is the first connection outside the
  local network: the privacy line of [SECURITY.md](SECURITY.md) changes in
  the same commit, and its HTTPS client uses `ring` like the rest (D12).

Order of work, each step ending with `scripts/check.sh` green:

1. Release tool: version, notes, plan, package, check-assets; the workflow's
   inline checks move into it.
2. Installers per OS with markers, the check by unpacking, pinned tools, the
   service stop, Start when I sign in.
3. Rehearsal: the plan against the repository (reads only), packages on
   Windows and in WSL, the tag step in a throwaway clone, actionlint. R1 ends
   here, ready for a release on request.
4. The first release, on an explicit approval that names the version, with
   the repository made public just before it (D39).
5. R2's decisions, then R2 in three passes as steward built it: trust core
   and reporting; signing, `latest.json` and the verify job; install steps
   and the app. A review with fresh eyes of everything that signs, downloads
   or replaces files, before the release that ships it.

## Phase 1: repository and network foundation

Acceptance criteria:

1. Private GitHub repository with `main` (releases) and `development`
   (default), and a release workflow that runs only on pushes to `main`.
2. `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test`, a release
   build and `cargo deny check` pass locally.
3. `wsf run` on two machines discovers the other over mDNS within a few
   seconds on the same subnet.
4. `pair` plus `accept` shows the same six-digit code on both machines;
   accepting on both stores the pairing on both, rejecting on either stores
   nothing.
5. Paired nodes connect automatically, exchange names and platform
   information, and report round-trip time.
6. An unpaired device, a device presenting a copied certificate, and a
   device speaking another protocol major version are all refused.
7. Unplugging the network is detected within the idle timeout; reconnecting
   restores the session without user action; restarting a node restores it.
8. `unpair` disconnects immediately on both sides and blocks reconnection.
9. Automated tests cover items 4 to 8 on loopback, including packet loss and
   a network blackout through an impairment proxy.
10. Feasibility report for virtual displays, input, video and audio, and a
    platform capability matrix that separates researched, implemented and
    validated.

Items 3 and 7 need two real machines and are validated manually; see
[PLATFORM_SUPPORT.md](PLATFORM_SUPPORT.md).

## Phase 2: software KVM

- `wsf-platform` crate with input capture and injection adapters per OS.
- Input ownership state machine: one owner at a time, explicit handover,
  loss of peer releases all held keys and buttons.
- Edge transitions across a basic display topology, with different
  resolutions and scaling factors.
- Emergency local hotkey that works without the network.
- Low-latency input channel (QUIC datagrams plus a reliable stream for
  key state) with a sub-second heartbeat.
- Input latency measurement.
- Optional clipboard sync, with per-pair policy: plain text, and since
  2026-12-22 formatted text, images and files (D75).

## Phase 3: virtual displays and video

- Virtual display adapters per OS (see [FEASIBILITY.md](FEASIBILITY.md)).
- Capture, hardware encode, streaming, hardware decode, GPU rendering into
  a fullscreen window on a chosen monitor.
- Multiple simultaneous streams; topology drives input routing.
- End-to-end latency, bandwidth and frame pacing measurements.

Built in slices, each testable on its own. Main setup: the Windows PC shows
the MacBook's virtual displays and drives it through them. Decisions D24 to
D34 in [DECISIONS.md](DECISIONS.md).

| Slice | Contents |
|---|---|
| 3a | Media core without I/O: packets, FEC, resends, jitter handling, pacing, adaptive bitrate, codec negotiation, traits, counters |
| 3b | Display streams between nodes: request, media connection, permissions, assignments, input through a shown display, console, synthetic source |
| 3c | Windows viewer: Media Foundation decoding, Direct3D 11 fullscreen window on a chosen monitor |
| 3d | macOS source: ScreenCaptureKit, VideoToolbox, `CGVirtualDisplay` behind a runtime check |
| 3e | Windows source: Desktop Duplication, Media Foundation encoders (NVENC directly later) |
| 3f | Linux source: ScreenCast portal, PipeWire, VA-API |
| 3g | Windows virtual display driver (IddCx), built and packaged separately; out of scope for now (D57) |

Later in this phase: viewers on macOS and Linux, 4:4:4 through NVENC and
NVDEC, the cursor drawn by the viewer, measurements on real hardware.

## Phase 4: unified audio

- System audio capture, Opus streaming, jitter buffer and drift
  compensation, mixing with per-source volume and mute.
- Microphone forwarding and virtual microphone devices where feasible.

Started on 2026-12-20 (D48, D49): Opus through `opus-pure`, an adaptive jitter
buffer, drift compensation by resampling, a mixer with volume and mute per
sound, two permissions (`audio`, `microphone`), the console and the app's
switches. Adapters per OS the same day (D50): WASAPI on Windows, Core Audio
on macOS, PipeWire on Linux; none has run on a real machine. Then (D51 to
D53): a Sound page in the app, mixing on a thread of `wsf` with the devices
only copying, destinations (the speakers or a virtual microphone) in the
core, and an echo guard between two microphones. Then system sound on Linux
through links to each application's stream (D54), and virtual microphones:
a PipeWire source node on Linux (D55) and a loopback HAL plug-in on macOS
that the app installs (D56). Windows has no virtual microphone: out of
scope for now (D57). Built as far as it goes without hardware; what has
never run is listed in [PROGRESS.md](PROGRESS.md).

## Phase 5: native interface

- Background service with an authenticated local control channel; the CLI
  and GUI become clients.
- Device management, topology editor, display assignment, audio mixer,
  permissions, diagnostics, tray and menu bar.
- Mockups of the main screens, accepted on 2026-12-17:
  [mockups/interface.html](mockups/interface.html). Toolkit: GPUI, chosen after
  the trial of 2026-12-17 (D11).

## Phase 6: workstation contexts

- Saved configurations with display, input and audio routing, application
  launch, window placement, monitor switching over DDC/CI, notification and
  clipboard policies, partial-failure handling.
- Built on 2026-12-21 (D58 to D63): a context is saved and switched across
  devices, each keeping only its own part (placements, key maps, displays
  shown, sounds played) with a clipboard pause per context; a switch applies
  what it can and reports the rest; the app has a Contexts page and a tray
  menu (D61). Each device's part also holds local actions that only it runs:
  open a program, place its windows (Windows and macOS; Wayland allows no
  such thing), switch a monitor's input over DDC/CI (Windows, Linux, Apple
  silicon Macs), and holding notifications while another device controls it
  (GNOME and KDE Plasma; Windows and macOS have no public way). Nothing of the
  actions has run on a real machine; what has not is listed in
  [PROGRESS.md](PROGRESS.md).

## Phase 7: production readiness

- File transfer, extra peripherals, installers, code signing and
  notarization, secure updates, OS credential storage for identity keys,
  broader Linux compositor coverage.
- Started on 2026-12-21. Research in
  [research/production.md](research/production.md), decisions D64 to D70.
  Installers and signed updates were pulled forward and shipped as R1 and R2
  (above).
- Cameras, left out by D69, were added on 2026-12-22 (D87): the webcam of one device in
  a call on another, through the virtual camera of OBS Studio, on Windows and macOS.

| Item | Decision | Status |
|---|---|---|
| Identity keys in the OS credential stores | D64 | Built on 2026-12-21: DPAPI, the macOS keychain, the Secret Service, the file where none is usable; tested on Windows and against a private gnome-keyring in WSL, the keychain type-checked; two rounds of fresh-context reviews and fixes; never on a real install ([PROGRESS.md](PROGRESS.md)) |
| File transfer | D65, D66 | Built on 2026-12-21, from the app, the tray and the console; tested between nodes on loopback, a lying sender included; two rounds of fresh-context reviews and fixes; never between two machines |
| Linux: wlroots input and window placement on sway, Hyprland and KWin | D67, D68 | Built on 2026-12-21: tested against a headless sway and a headless KWin (Plasma 6) in WSL; Hyprland tested as text only; two rounds of fresh-context reviews and fixes. Linux input capture is not part of Phase 7 (D67) |
| Extra peripherals: media keys | D69 | Built on 2026-12-21: the `media-keys` preset; unit and loopback tests; never with real keys |
| Cameras | D87 | Built on 2026-12-22; ran on one Windows PC between two `wsf` programs, read by a browser; the macOS side is type-checked. Not built: Linux, a choice between cameras, a camera that is on only while a call uses it |
| Code signing and notarization | D70 | None planned, no feature needs it; macOS keeps the self-signed certificate ([RELEASING.md](RELEASING.md)) |
