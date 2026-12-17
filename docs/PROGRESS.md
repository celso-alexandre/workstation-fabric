# Progress

Current phase: 1 (repository and network foundation). Criteria are from
[ROADMAP.md](ROADMAP.md); levels from [PLATFORM_SUPPORT.md](PLATFORM_SUPPORT.md).

## Phase 1 status (2026-12-16)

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

- Platform adapter traits (D8): arrive in Phase 2 with the first real
  adapter.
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
