# Progress

Current phase: 2 (software KVM). Phase 2a (core logic and Windows adapter)
is implemented; Phase 2b adds the macOS and Linux adapters. Criteria are from
[ROADMAP.md](ROADMAP.md); levels from [PLATFORM_SUPPORT.md](PLATFORM_SUPPORT.md).

## Phase 2a status (2026-12-16)

| Roadmap item | Status | Evidence |
|---|---|---|
| `wsf-platform` crate with capture and injection adapters | Windows compiled, never run; macOS and Linux return `Unsupported` | Adapter helper unit tests; live test ignored and gated by `WSF_LIVE_INPUT_TESTS=1` |
| Ownership state machine, loss of peer releases everything | Done in simulation | Unit tests; integration tests for Stop, silence (blackhole), session loss mid-drag, unpair, deny, release, shutdown, hotkey |
| Edge transitions across a basic topology, mixed resolutions and scales | Done in simulation | `KvmController` unit tests; loopback crossing round trip |
| Emergency local hotkey without the network | Done in simulation | Capture filter unit tests; integration tests on both roles. Windows hook path never run |
| Low-latency input channel (datagrams plus reliable stream), sub-second heartbeat | Done in simulation | 100 ms keepalives both ways, 500 ms silence timeout; datagram validation tests |
| Input latency measurement | Not started | Out of scope for 2a (only counts of dropped capture events are logged) |
| Clipboard sync | Not started | Out of scope for 2a |

Not in 2a by design: cross-machine drag, relative (raw) mouse mode for
games, taking control back by local activity on the receiver, a GUI, a
visible "being controlled" indicator beyond the console line.

## Manual hardware tests for Phase 2a (weekend batch)

Never run these on a machine someone is working on: they move the real
cursor and swallow local input. Use two Windows machines (A controls B) on
the same LAN, both paired. Keep a second way into each machine (Ctrl+Alt+Del
works even if everything else fails).

1. Adapter self-test on each machine: `WSF_LIVE_INPUT_TESTS=1 cargo test -p
   wsf-platform -- --ignored live_adapters`. Expect a pass, the cursor jumping
   to the primary screen centre and a Shift tap.
2. `wsf run` on B. Expect no "peers cannot control this device" line. In B's
   console: `allow <A>`. `screens` on A lists B's screens with the right sizes
   and scale (compare with Windows display settings, including a 150 % screen
   if available).
3. `wsf run --kvm` on A. Expect `input capture on`. In A's console:
   `place <B> right` (match the physical desk). `peers` shows `control
   allowed` on B's console line for A, `placed right` on A's.
4. Edge crossing: move A's cursor to the right edge of its rightmost screen.
   Expect `control started` on both, A's cursor parked at the centre of A's
   primary screen and invisible use of B's pointer entering at the
   proportional height on B's left edge.
5. Edge clamping and parking: on B, push the pointer into every edge and
   corner of B's screens; it stays inside. Fast flicks and slow moves both
   track; A's cursor does not drift (if it does, it jumps back to the
   centre). Pointer speed on B feels like B's own mouse settings were not
   applied twice.
6. Return: move left past B's left edge. Expect `control ended <B>
   returned` and A's cursor at the matching height on A's right edge, not
   crossing again until it leaves the edge.
7. Typing on B: letters, digits, punctuation with A and B on the same
   layout (US), then a mismatch (for example A US, B German or ABNT2): the
   characters follow B's layout. AltGr combinations, dead keys (US
   International, ABNT2), Caps Lock, Num Lock, keypad, F1 to F12, Pause,
   PrintScreen, Insert, Delete, arrows, the Windows key and the Menu key.
8. Keys held across transitions: type `control <B>` in A's console and keep
   Enter held for a second: control starts, Enter does not repeat on B and
   nothing stays pressed when you let go. Hold Shift while crossing back: no
   stuck Shift on B.
9. Mouse on B: left, right, middle, back and forward buttons, double-click,
   wheel up and down, horizontal wheel (tilt or Shift+wheel), drag inside B.
   Crossing back is blocked while a button is held.
10. Emergency hotkey on A while controlling: Ctrl+Alt+Shift+F12 restores A's
    keyboard and mouse at once and they stay local (no re-suppression after
    100 ms); B shows `control ended`, no stuck modifiers. Hold AltGr while
    crossing to B and while crossing back: no stuck Ctrl on A.
    Repeat with B's network cable unplugged (A must still recover at once).
11. Network loss: while holding a key and a mouse button on B, unplug A's
    cable or turn Wi-Fi off. Within about half a second B releases them and
    A gets its keyboard back. Repeat on Wi-Fi to see whether the 500 ms
    silence timeout ends control spuriously (tune `Timeouts` if so).
12. `release` on B while controlled; `deny <A>` on B while controlled;
    `unpair` on either side while controlled; `quit` on each side while
    controlled. Each ends control on both, nothing stays pressed.
13. Kill A's process (Task Manager) while controlling: A's input returns
    (Windows drops the hooks), B releases within half a second.
14. UIPI and secure desktop: on B, focus an elevated window (for example an
    administrator terminal) and type: injection is blocked and A logs
    `input injection failed` once. Lock B (Win+L) and try to type: nothing
    reaches the lock screen. On A, focus an elevated window and cross: record
    whether capture still sees input (undocumented).
15. Load: an 8 kHz or 1 kHz gaming mouse at full speed on A while
    controlling: watch for `input capture dropped N events` at quit and for
    the hook being removed by Windows (input suddenly local again).

Record results in this file and the levels in
[PLATFORM_SUPPORT.md](PLATFORM_SUPPORT.md) (level 6 only for what was
observed).

## Phase 1 status (2026-12-16)

Phase 1 is complete in simulation; its hardware validation runs in the same
batch as Phase 2a (see "Remaining before Phase 1 counts as validated").

| # | Criterion | Status | Evidence |
|---|---|---|---|
| 1 | Private repo, `main` and `development`, release-only CI | Done, CI untested | Repo private, default branch `development`. The release workflow has never run: it triggers only on a push to `main` |
| 2 | Local gate passes | Done on Windows and Linux | `scripts/check.sh` on Windows 11; fmt, clippy, all tests including ignored, release build on Ubuntu 26.04 (WSL2) |
| 3 | mDNS discovery between machines | Partly | Linux: two processes on one host discover each other. Not yet run on Windows, macOS, or between two machines |
| 4 | Pairing code comparison | Done in simulation | Integration tests; console demos on Windows and Linux |
| 5 | Automatic connection, names, platform, RTT | Done in simulation | Integration tests; console demos |
| 6 | Unpaired, copied certificate, wrong version refused | Done in simulation | Integration tests |
| 7 | Network loss detected, reconnection, restart | Done in simulation | UDP impairment proxy (10 % loss, blackout), graceful and crash restart tests |
| 8 | Unpair is immediate on both sides | Done in simulation | Integration tests; console demos |
| 9 | Automated tests for 4 to 8 | Done | 22 unit, 18 integration, 1 mDNS test (ignored by default), 1 CLI demo |
| 10 | Feasibility report and capability matrix | Done | [FEASIBILITY.md](FEASIBILITY.md), [PLATFORM_SUPPORT.md](PLATFORM_SUPPORT.md) |

Deferred from the Phase 1 list, with reasons in [DECISIONS.md](DECISIONS.md):

- Platform adapter traits (D8): arrived in Phase 2a with the Windows
  adapter (`InputInjector`).
- OS credential storage for the identity key (D10).
- Post-quantum key exchange (D12).

## Remaining before Phase 1 counts as validated

Postponed by the owner on 2026-12-16: real-hardware validation will run
later as one batch together with Phase 2 work. Phase 2 development starts
now on top of the simulation-tested Phase 1.

Run on real hardware, on the same LAN:

1. Build on the MacBook: `scripts/check.sh` (first macOS compile).
2. On each pair of machines (Windows, macOS, Linux): `wsf run` on both and
   confirm `discovered` shows the other within a few seconds. Windows will
   show a firewall prompt the first time; allow private networks only.
3. `accept` on one, `pair <id-prefix>` on the other, compare codes, `y` on
   both.
4. `peers` and `ping <id-prefix> 20`: record the RTT in
   [PERFORMANCE.md](PERFORMANCE.md).
5. Unplug the network cable or turn Wi-Fi off for 15 s: expect
   `disconnected` within 8 s and `connected` again after reconnecting.
6. Sleep one machine, wake it: expect reconnection without input.
7. `unpair` on one side: both report it, and the session does not come back.

## Phase 2a log

- Added the `wsf-platform` crate (Windows screens, low-level hooks,
  `SendInput`; `Unsupported` elsewhere), the only crate with `unsafe`.
- Added screens, the input stream and pointer datagrams to the protocol,
  the control permission, the layout file and the console commands.
- Generated the key tables from Chromium's `dom_code_data.inc` (commit
  `863ae6f`).
- Added symmetric keepalives (receiver to controller) so a controller
  restores local input within the silence timeout on a dead network.
- Review fixes: the emergency hotkey latches the lease (a lost hotkey report
  can no longer let the next renewal re-arm suppression); AltGr's fake Ctrl
  release follows its press; an integration test covers control after the
  duplicate-session race of a real pairing; release packages ship
  `THIRD_PARTY_NOTICES.md`.

## Phase 1 log

- Created the private repository, branches, release workflow, workspace and
  documentation.
- Researched virtual displays, input, video, audio, Rust libraries, GUI
  frameworks, licenses and GitHub Actions costs.
- Implemented identity, trust store, QUIC transport, pairing, discovery,
  session lifecycle and the `wsf` console.
- Found and fixed during validation and review: `wsf run --port` was
  ignored without `--bind`; the release workflow would have overwritten
  README.md with cargo-deny's; discovery had no cap on devices or addresses;
  `pair <id-prefix>` did not check the device reached.
