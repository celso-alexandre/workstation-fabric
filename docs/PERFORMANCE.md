# Performance

Measurements, how they were taken, and the targets they guide. Measured
values and estimates are always labelled. Platform levels are in
[PLATFORM_SUPPORT.md](PLATFORM_SUPPORT.md).

## Phase 1 measurements

| Metric | Value | How | Kind |
|---|---|---|---|
| Control-stream round trip, same host | 0.08–0.19 ms (5 pings, avg 0.11 ms) | `ping` in the console, two `wsf run` processes on Ubuntu 26.04 under WSL2 | Measured, loopback only |
| QUIC RTT estimate, same host | 0.4–0.6 ms | `peers` in the console, from quinn's RTT estimator | Measured, loopback only |
| Integration suite | about 4 s parallel, about 23 s serial | `cargo test -p wsf-core` on Windows 11 | Measured |
| Disconnect detection | at most the idle timeout (8 s default) | QUIC keep-alive 2 s, idle 8 s; blackout test with shrunk timeouts | By configuration, tested |
| Reconnect after a blackout | backoff 0.5 s doubling to 15 s, ±20 % jitter | Blackout test with shrunk timeouts | By configuration, tested |
| `wsf` release binary | 5.5 MB (Linux x86_64) | `ls -la target/release/wsf` | Measured |

Not measured yet: LAN round trip between two physical machines, idle CPU and
memory of a running node, behavior over Wi-Fi. These need the two-machine
test in [PROGRESS.md](PROGRESS.md).

## Reproduce

```bash
cargo build --release -p wsf-cli
```

Then start two nodes (two machines, or one machine with two homes and ports):

```bash
wsf --home /tmp/a run --port 47811 --name alpha
```

```bash
wsf --home /tmp/b run --port 47812 --name bravo
```

In bravo's console type `accept`, in alpha's `pair <bravo-id-prefix>`,
answer `y` on both, then `ping <bravo-id-prefix> 20` and `peers`.

## Later-phase targets

These are goals, not claims. A mode counts as supported only after it has
been measured end to end on real hardware.

| Area | Target | Measure |
|---|---|---|
| Input forwarding | Under 2 ms added on wired LAN | Timestamped events, capture to injection |
| Display streaming | 1080p60, 1440p60, 1440p100+ and 4K60 where achievable | Glass-to-glass latency, frame pacing, dropped frames, bandwidth, CPU and GPU |
| Video bandwidth | Estimate 120–180 Mbit/s for text-clear 1440p165 HEVC (derived, not measured) | Bitrate at quality thresholds on real desktop content |
| Audio | Estimate 35–60 ms one way on wired LAN (derived, not measured) | Loopback latency test, underrun counters, drift over hours |
| Idle | No measurable CPU when nothing streams | OS process counters over 10 minutes |

Each later phase adds its own benchmark tool and records the hardware,
OS versions, network and settings with every result.
