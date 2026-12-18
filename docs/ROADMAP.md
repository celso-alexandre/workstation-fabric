# Roadmap

Each phase ships a vertical slice that can be demonstrated on real machines.
No operating system is deferred to a later phase: every phase lands on
Windows, macOS and Linux, or documents why a platform cannot do it.
Progress against these items lives in [PROGRESS.md](PROGRESS.md).

## Current priorities (owner, 2026-12-17)

The phases below keep their content, but the work goes in this order:

1. **Interface (Phase 5):** the background service, the tray and menu bar, and
   the main window, as in the [mockups](mockups/interface.html). The toolkit
   trial of [DECISIONS.md](DECISIONS.md) D11 chose GPUI. Built on 2026-12-17
   (D37, D38); its manual tests on real machines are in [PROGRESS.md](PROGRESS.md).
2. **Build and release:** the release workflow on `main` produces an app that
   installs and runs on each OS, not only bare binaries. Then `development` is
   promoted to `main` for the first time, with the owner's approval of that
   release ([RELEASING.md](RELEASING.md)). This pulls the installers forward
   from Phase 7; signing and notarization stay there unless an app cannot run
   without them.
3. **Phase 3, where it stopped:** the next hardware session in
   [PROGRESS.md](PROGRESS.md), viewers on macOS and Linux, the PC and Linux as
   sources, the display driver.
4. **Then Phases 4, 6 and 7** in order.

This departs from the rule above that every phase lands on all three systems
before the next: Phase 3 stays open meanwhile. See D36.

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
- Optional clipboard sync for plain text, with per-pair policy.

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
| 3g | Windows virtual display driver (IddCx), built and packaged separately |

Later in this phase: viewers on macOS and Linux, 4:4:4 through NVENC and
NVDEC, the cursor drawn by the viewer, measurements on real hardware.

## Phase 4: unified audio

- System audio capture, Opus streaming, jitter buffer and drift
  compensation, mixing with per-source volume and mute.
- Microphone forwarding and virtual microphone devices where feasible.

## Phase 5: native interface

- Background service with an authenticated local control channel; the CLI
  and GUI become clients.
- Device management, topology editor, display assignment, audio mixer,
  permissions, diagnostics, tray and menu bar.
- Mockups of the main screens, accepted by the owner on 2026-12-17:
  [mockups/interface.html](mockups/interface.html). Toolkit: GPUI, chosen after
  the trial of 2026-12-17 (D11).

## Phase 6: workstation contexts

- Saved configurations with display, input and audio routing, application
  launch, window placement, monitor switching over DDC/CI, notification and
  clipboard policies, partial-failure handling.

## Phase 7: production readiness

- File transfer, extra peripherals, installers, code signing and
  notarization, secure updates, OS credential storage for identity keys,
  broader Linux compositor coverage.
