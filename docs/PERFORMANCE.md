# Performance

Measurements, how they were taken, and the targets they guide. Measured
values and estimates are always labelled. Platform levels are in
[PLATFORM_SUPPORT.md](PLATFORM_SUPPORT.md).

## Phase 1 measurements

| Metric | Value | How | Kind |
|---|---|---|---|
| Control-stream round trip, same host | 0.08–0.22 ms (5 pings, avg 0.12 ms) | `ping` in the console, two `wsf run` processes on Ubuntu 26.04 under WSL2 | Measured, loopback only |
| QUIC RTT estimate, same host | 0.4–0.6 ms | `peers` in the console, from quinn's RTT estimator | Measured, loopback only |
| Integration suite | about 4 s parallel, about 23 s serial | `cargo test -p wsf-core` on Windows 11 | Measured |
| Disconnect detection | at most the idle timeout (8 s default) | QUIC keep-alive 2 s, idle 8 s; blackout test with shrunk timeouts | By configuration, tested |
| Reconnect after a blackout | backoff 0.5 s doubling to 15 s, ±20 % jitter | Blackout test with shrunk timeouts | By configuration, tested |
| `wsf` release binary | 5.5 MB (Linux x86_64) | `ls -la target/release/wsf` | Measured |

Two machines: see "First hardware session" below. Not measured yet: idle CPU and
memory of a running node.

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

## Display stream counters (Phase 3a)

`StreamStats` keeps two groups apart and its console text labels both
([DECISIONS.md](DECISIONS.md) D31). Durations are summaries (average, median,
99th percentile, maximum) of the last 256 frames.

Measured: differences between two readings of one clock on one machine, and
counts.

| Counter | From | To | Clock |
|---|---|---|---|
| `source.encode` | capture | encoded | source |
| `source.queue` | encoded | first packet sent | source |
| `receive.transfer` | first packet arrived | frame complete, recovery included | viewer |
| `decode` | frame complete | decoded, waiting for the decoder included | viewer |
| `present` | decoded | presented, waiting for the presentation time included | viewer |
| `interval` | frame presented | next frame presented | viewer |
| `rtt` | | round trip, from QUIC | either |

Also counted: frames sent, delivered, shown, skipped (decoded, but the next
one was already due) and dropped (given up or overtaken), frames recovered by
resend and by parity, packets sent again, sent and target bitrate, packet
loss before recovery, parity ratio. A frame counts as recovered by resend
when it completed after some of it was asked for; packets that were only late
count too.

Estimated, because they need an assumption:

- `network`: one way as half the round trip;
- `capture_to_present`: the averages of the five stages above plus `network`.
  It is not glass to glass: the capture API's own delay, the display's scan
  out and the panel are not in it. That needs a photodiode or a fast camera.

### Simulated link

Results of `video/sim.rs`: the real sender and receiver in virtual time, 60
frames per second, no codec, no socket. They show how the algorithms behave,
not how fast anything runs on a real network.

| Link | Result |
|---|---|
| Clean, 1 ms round trip | 600 of 600 frames, no recovery; capture to complete at most 13 ms for the first keyframe, under 8 ms for the rest |
| 2 % loss each way, 1 ms | Every frame in 1000 runs of 5 s; longest gap between frames 29 ms |
| 5 % loss each way, 30 ms | 99.9 % of frames on average over 1000 runs of 6.7 s, 97.5 % in the worst; longest gap 236 ms |
| 300 ms outage | A frame captured after the outage arrives 18 to 96 ms after its end |
| 200 to 20 Mbit/s | Target 14 to 20 Mbit/s from 3 s after the drop, standing queue at most 18 ms; one freeze of 477 ms at the drop; back to the 150 Mbit/s maximum within 10 s once the capacity returns |
| Dead link | Last video packet 0.5 s after the link died |

The limits in `video/rate.rs` are reasoned, not measured. They are to be
adjusted with the first measurements on real hardware.

## Windows viewer (Phase 3c)

Measured on one PC on 2026-12-17: GeForce RTX 3080 (driver 610.88), Core
i7-12700K, Windows 11 build 26300, otherwise idle. Generated 2560x1440 video
at 120 frames per second and 150 Mbit/s, encoded by the GPU's own encoder. A
quarter of every picture is new noise, so a frame has about 165 KiB. Three
runs of 120 frames on the GPU and 20 on the CPU, one frame at a time; the
values are the range over the runs. Test build (no optimization), which
matters little because the work happens in Windows and on the GPU.

| Decoder | Median | 99th percentile | Maximum (first frame) |
|---|---|---|---|
| H.264, GPU: until the picture is finished | 3.8 ms | 4.9 to 5.0 ms | 20 ms |
| HEVC, GPU: until the picture is finished | 2.4 ms | 3.7 to 4.3 ms | 9 to 10 ms |
| H.264, GPU: until the decode call returns | 0.3 ms | 0.5 to 0.7 ms | 15 ms |
| HEVC, GPU: until the decode call returns | 0.4 ms | 1.0 to 1.7 ms | 5 to 6 ms |
| H.264, CPU, with the upload | 19 to 21 ms | 31 ms (maximum) | |
| HEVC, CPU, with the upload | 16 to 17 ms | 32 to 37 ms (maximum) | |

"Finished" was timed by reading two pixels back, which waits for the decoder.
The stream counters do not do that: their `decode` ends when the call
returns, so on a GPU it leaves out the 2 to 4 ms that the GPU still needs,
and `capture_to_present` is too low by as much.

| Window | Value | Kind |
|---|---|---|
| Probing the decoders, once | 0.12 s | Measured |
| Opening decoder and window | 26 to 29 ms | Measured |
| Between presents, 120 frames per second for 3 s | average 8.33 ms, 99th percentile 8.8 to 8.9 ms | Measured, but a screen saver covered the monitor: Windows took the pictures and displayed none |

Not measured yet: presenting to a visible monitor, other GPUs, other sizes.

```bash
WSF_LIVE_GPU_TESTS=1 cargo test -p wsf-platform -- --ignored --nocapture --test-threads 1 gpu_
```

## Windows source (Phase 3e)

Measured on the same PC on 2026-12-17, with generated desktop pictures: text-like
edges that scroll, colors, a moving box, and a quarter of new noise in every
picture, so that the encoder needs all of its bitrate. 300 pictures each, the
bitrate cut to a third after the first hundred, one keyframe asked for after the
second. The noise at the start and the low bitrate in the rest are hard on
purpose. Encode time is from the call to the finished frame in memory, one
picture at a time. Nothing was captured from a screen.

| Encoder | Size and rate | Encode time: average, 99th percentile | Requested, then real Mbit/s | After the cut: requested, then real | Keyframe at the start, after the cut |
|---|---|---|---|---|---|
| HEVC, NVIDIA | 2560x1440 at 60 Hz | 2.7 ms, 3.1 ms | 66.4, 64.3 | 22.1, 21.4 | 674 KiB, 267 KiB |
| HEVC, NVIDIA | 2560x1440 at 165 Hz | 2.7 ms, 3.3 ms | 182.5, 176.8 | 60.8, 58.8 | 674 KiB, 267 KiB |
| H.264, NVIDIA | 2560x1440 at 60 Hz | 3.0 ms, 3.5 ms | 66.4, 67.2 | 22.1, 22.7 | 314 KiB, 130 KiB |
| H.264, Microsoft, CPU | 1920x1080 at 60 Hz | 9.7 ms, 11.4 ms | 37.3, 36.6 | 12.4, 11.3 | 290 KiB, 197 KiB |
| H.264, Microsoft, CPU | 2560x1440 at 60 Hz | 10.9 ms, 13.0 ms | 66.4, 64.2 | 22.1, 21.1 | 511 KiB, 270 KiB |

Every picture came out of the same call that took it in. Every decoded picture
was at least 33 dB from the original, and below 10 dB from the one before it.

What the encoders say about color in the stream:

| Encoder | Told full range | Told limited range |
|---|---|---|
| H.264, NVIDIA | full, BT.709 | limited, BT.709 |
| HEVC, NVIDIA | **limited**, BT.709 | limited, BT.709 |
| H.264, Microsoft | full, no matrix | nothing (means limited) |

The source therefore always sends limited range. Black, white, gray and the
three primary colors come back within 3 of 255 through each of the three.

Two properties of Microsoft's encoder cost most of the tuning. With a keyframe
interval of "never" its rate control overflows and drops to the worst quality
for good, so it gets one keyframe every 30 s. And the size of the rate control
buffer is in bits for NVIDIA but in bytes in Microsoft's documentation.

| Other | Value | Kind |
|---|---|---|
| Probing the encoders, once | 0.26 s | Measured |

### The first real codec over a real stream

Two nodes in one process, over 127.0.0.1, with the same pictures: conversion,
encoder, stream, decoder and drawing into memory instead of a window. The
counters are those of `displays` after two thirds of 5 s. Average, and 99th
percentile in brackets, in ms.

| Stage | HEVC, 60 Hz | HEVC, 165 Hz | H.264, 165 Hz |
|---|---|---|---|
| Capture to encoded | 3.1 (3.3) | 3.0 (3.3) | 3.1 (3.4) |
| To first packet | 0.1 (1.3) | 0.1 (1.4) | 0.1 (1.2) |
| First packet to complete | 2.4 (3.9) | 1.6 (2.6) | 1.5 (2.6) |
| To decoded (the call; the GPU needs 2 to 4 ms more) | 0.6 (14.9) | 0.3 (0.4) | 0.2 (0.4) |
| To presented | 0.7 (2.1) | 1.0 (1.9) | 1.0 (2.6) |
| Between frames | 16.7 (17.7) | 6.1 (7.0) | 6.1 (7.0) |
| Sent, Mbit/s | 58.5 | 160.8 | 162.2 |

No frame was lost. 6 of 659 pictures at 165 Hz were skipped because the next
one was already due. The largest stage after encoding is the pacing of the
packets, which spreads a frame on purpose. The capture's own delay is missing
from all of this, and so are a network and a visible monitor.

## Linux source (Phase 3f)

Converting one 2560x1440 picture from BGRx to NV12 on one thread, 100 times in a
row, release build, Core i7-12700K, 2026-12-17:

| System | Median | Slowest |
|---|---|---|
| Windows 11 | 2.9 ms | 3.3 ms |
| Ubuntu 26.04 under WSL2 | 3.1 ms | 6.0 ms |

It stays on one thread while that is below 4 ms. A slower processor needs more.
Not measured: capture, upload, VA-API encoding and CPU use on a desktop.

```bash
cargo test --release -p wsf-platform conversion_time -- --ignored --nocapture
```

Encoding with NVENC under WSL2 (Ubuntu 26.04), GeForce RTX 3080, driver 610.57 on
the Linux side, release build, 2026-12-17. 60 generated pictures per stream at
60 Hz, from `gpu_nvenc_encodes`. A time runs from handing over an NV12 picture to
having its frame: the copy into NVENC's input buffer, the encode and the copy of
the frame. The conversion from RGB to NV12 (above) is not in it. WSL2 reaches the
GPU through Windows' driver, so a Linux desktop may differ.

| Codec, size | Median | Slowest | Bytes per frame before and after the bitrate cut |
|---|---|---|---|
| H.264, 1278x720 | 2.1 ms | 4.6 ms | 30734 at 16 Mbit/s, 9705 at 6 |
| H.264, 1920x1080 | 3.4 ms | 6.4 ms | 55039 at 30 Mbit/s, 18923 at 12 |
| HEVC, 1278x720 | 1.9 ms | 3.0 ms | 28309 at 16 Mbit/s, 10025 at 6 |
| HEVC, 1920x1080 | 3.5 ms | 5.4 ms | 49201 at 30 Mbit/s, 20976 at 12 |

Two other runs gave 3.3 and 3.7 ms median for H.264 at 1920x1080, and up to
12.5 ms slowest.
HEVC is not offered for streams ([DECISIONS.md](DECISIONS.md) D34).

### NVENC's HEVC keyframes

The same test and GPU on 2026-12-17, with settings changed in a copy of the
encoder that is not in the repository, and the streams decoded on Windows with
Microsoft's CPU decoder (`nvenc_streams_decode`). The worst picture of the 60
is always the refresh keyframe at picture 40, which comes after the bitrate cut
to 6 Mbit/s (720p) and 12 Mbit/s (1080p), or the frame after it.

| Setting | 720p: refresh keyframe, worst luma | 1080p: refresh keyframe, worst luma |
|---|---|---|
| H.264 as shipped (reference) | 14442 bytes, 39.9 dB | 31584 bytes, 40.1 dB |
| HEVC as tested before (P1, ultra low latency, two-pass at quarter resolution, buffer of two frames) | 28283 bytes, 24.7 dB | 59297 bytes, 23.8 dB |
| Presets P2, P3 or P4 | 24.5 to 25.3 dB | 23.9 to 24.2 dB |
| Two-pass at full resolution | 24.9 dB | 23.6 dB |
| Adaptive quantization | 23.6 dB | 23.0 dB |
| Keyframe scale 4 | No change | No change |
| No two-pass, or low latency tuning | The bitrate test fails: 7 KB per frame at 16 Mbit/s | |
| Buffer of four frames | 39483 bytes, 30.9 dB | 80441 bytes, 27.3 dB |
| Quantizer of intra frames at most 40 | 36332 bytes, 32.7 dB | 82845 bytes, 33.3 dB |
| At most 38 | 43052 bytes, 34.3 dB | 98198 bytes, 32.7 dB |
| At most 36 | 49342 bytes, 36.8 dB | 112859 bytes, 37.2 dB |
| At most 34 | 59173 bytes, 37.7 dB | 135172 bytes, 37.8 dB |
| At most 32 | 61724 bytes, 38.3 dB | 141812 bytes, 38.0 dB |

Average luma of the P frames, as shipped, H.264 against HEVC: pictures 1 to 19
(full bitrate) 44.5 and 44.2 dB at 720p, 43.4 and 43.2 at 1080p; pictures 21 to
39 (after the cut) 41.6 and 41.9, 41.5 and 41.8; pictures 41 to 59 (after the
refresh) 41.4 and 39.9, 41.3 and 39.4. With the cap at 36 HEVC's last group
rises to 41.0 and 40.9. Encode times stayed within 1.6 to 2.4 ms (720p) and
2.8 to 4.4 ms (1080p) median, the slower presets at the top of each range.
These pictures are generated (noise, a gradient, moving stripes), not a desktop.

### A refresh from a kept frame (D44, 2026-12-20)

The same test and GPU, with the encoder of D44: frame 39 lost, the refresh at
frame 40 names frame 38, and NVDEC decodes the stream without frame 39.

| Stream | Refresh before (keyframe) | Refresh now (predicted from 38) | Pictures 40 to 59 now, worst luma |
|---|---|---|---|
| H.264 1278x720 | 14442 bytes, 39.9 dB | 10481 bytes | 41.6 dB |
| H.264 1920x1080 | 31584 bytes, 40.1 dB | 19431 bytes | 41.5 dB |
| HEVC 1278x720 | 28283 bytes, 24.7 dB | 11060 bytes | 41.7 dB |
| HEVC 1920x1080 | 59297 bytes, 23.8 dB | 20753 bytes | 41.5 dB |

The "before" column is the measurement of 2026-12-17 above. Encode median 1.8 ms
at 720p and 3.0 ms at 1080p, as
before.

```bash
WSF_LIVE_GPU_TESTS=1 cargo test --release -p wsf-platform gpu_nvenc_encodes -- --ignored --nocapture
```

## First hardware session (2026-12-17)

The Mac was the source, the PC the viewer (Core i7-12700K, RTX 3080, Ethernet).
The Mac was on Wi-Fi: 802.11ax, 5 GHz, 80 MHz, 1200 Mbit/s link rate, -35 dBm,
so next to the access point. Release builds. The counters are those of
`displays`; averages, 99th percentile in brackets, of the last 256 frames.

| Round trip (`ping`, 20 each) | Average | Range |
|---|---|---|
| Idle | 2.8 ms | 2.5 to 6.0 ms |
| Beside a stream of 66 Mbit/s (10 pings) | 3.4 ms | 2.5 to 5.2 ms |
| Beside a stream of 190 Mbit/s | 4.0 ms | 2.5 to 5.7 ms |

| | Generated, 60 Hz | Generated, 165 Hz | Real desktop, 60 Hz |
|---|---|---|---|
| Size, codec | 2560x1440, synthetic | 2560x1440, synthetic | 2560x1440, HEVC |
| Length | 70 s | 50 s | 190 s |
| Sent | 66 Mbit/s | 190 Mbit/s | about 1.5 Mbit/s |
| Frames received, dropped | 3659, 0 | 7754, 0 | 8412, 0 |
| Frames completed by a resend | 26 | 45 | 11 |
| Capture to encoded | 0.3 (0.4) ms | 0.3 (0.4) ms | 9.3 (11.7) ms |
| First packet to complete | 4.9 (7.3) ms | 4.2 (6.8) ms | 0.4 (2.2) ms |
| To decoded (the call; the GPU needs 2 to 4 ms more) | 0.1 ms | 0.1 ms | 0.4 (3.5) ms |
| To presented | 2.9 (7.3) ms | 2.1 (4.1) ms | 2.0 (3.7) ms |
| Between frames | 16.7 (20.4) ms | 6.1 (7.7) ms | 17.4 (21.2) ms |
| Capture to presented, estimated | 9.8 ms | 8.6 ms | 13.9 ms |

The estimate leaves out the GPU's decoding, the capture's own delay and the
monitor. The largest stage of the real stream is VideoToolbox. `wsf` on the PC
used 6 % of one core and 86 MB while it showed the real desktop.

On the Mac, "capture to encoded" starts at the picture's presentation time. So
the 9.3 ms hold ScreenCaptureKit's delivery, the wait until the encoder takes
the picture and the encode call itself. The split was not measured in that
session. The encoder now logs the three parts on the Mac's clock every 10 s at
info level (`wsf run -v`). For a while, a measurement switch,
`WSF_MACOS_ENCODER_SPEED=1`, made VideoToolbox prefer speed over quality. It
was removed after the comparison in the next section. The gated test
`live_virtual_display` times the encode call per codec on a picture that does
not change.

These were short runs with a very strong signal and little movement. They say
nothing about another room, a busy network, a video in full screen or hours of
use.

## Second hardware session (2026-12-17)

The same machines and network, release builds of `092b1b9`. The Mac's virtual
display, 2560x1440 at 60 Hz, HEVC, was shown on the PC for 15 minutes while keys
were tried through it; mostly text editing and an idle desktop, no video.

The stream ended once, at the Mac's lock screen, and the viewer opened it again
1.1 s later. The counters of the second stream, about 7 minutes, read on the PC
at its end (average, 99th percentile in brackets):

| Counter | Value |
|---|---|
| Frames sent, received, shown | 11387, 11393, 11386 |
| Skipped, dropped | 7, 0 |
| Completed by a resend, by parity | 9, 0 |
| Round trip | 2.7 ms |
| Capture to encoded | 8.4 (11.0) ms |
| First packet to complete | 0.1 (1.1) ms |
| To decoded (the call; the GPU needs 2 to 4 ms more) | 0.3 (0.9) ms |
| To presented | 2.3 (4.1) ms |
| Between frames | 46.1 (236.7) ms: ScreenCaptureKit sends a picture only when something changed |
| Capture to presented, estimated | 12.4 ms |

On the Mac's clock, logged every 10 s at info level, the 20 readings from 16:32 to
16:36 with the default setting (quality over speed, low latency rate control):

| Part | Averages over 10 s | 99th percentiles |
|---|---|---|
| Presentation to arrival in `wsf` | 0.1 to 0.8 ms | 1.4 to 6.5 ms |
| Arrival to the encode call | 0.1 to 0.9 ms | 0.1 to 7.9 ms |
| The encode call, to the finished frame | 8.2 to 9.1 ms | 9.1 to 12.0 ms |

So VideoToolbox's own work is the 9 ms of the first session; ScreenCaptureKit's
delivery and the wait add less than a millisecond on average.

Speed over quality was never measured in a stream. The gated test
`live_virtual_display` compared both settings on the same Mac, 60 encode calls
each on an unchanged 1920x1080 picture (average, 99th percentile in brackets):

| Codec | Quality over speed (default) | Speed over quality |
|---|---|---|
| HEVC | 6.6 (24.0) ms | 6.9 (20.5) ms |
| H.264 | 6.3 (22.0) ms | 6.6 (20.3) ms |

Speed over quality did not make the call shorter. `wsf` keeps the default, and
the switch `WSF_MACOS_ENCODER_SPEED` was removed. A picture that does not
change is not a real stream, so these numbers do not replace the 8.2 to 9.1 ms
above.

## Glass to glass (not measured)

`capture_to_present` leaves out the capture's own delay, the GPU's decoding,
the scan-out and the panel. The real delay, from light on one screen to light
on the other, has not been measured. Software on either machine cannot measure
it, because the last steps happen in the monitor.

What it needs:

- A camera that films at 240 frames per second or more. A recent phone in
  slow-motion mode does: 4.2 ms per camera frame.
- Both screens in one shot: the source's own panel (the MacBook's) and the
  viewer's monitor, side by side, at the same distance, without glare.
- A clock that both show: a page or app that draws a millisecond counter in
  every frame, open twice on the source, one window on its own panel and one on
  the display that `wsf` streams. Both windows read the same clock on one
  machine, so no clock has to be synchronized.

How: stream the second window to the viewer, film both screens for 10 s, then
step through the video. In each camera frame where both counters can be read,
the delay is the counter on the source's panel minus the counter on the
viewer's monitor. Take at least 30 such frames, spread over the 10 s, and report
the median and the spread. One reading is off by up to one camera frame plus
one refresh of each screen. The median over many readings should be good to
about a millisecond: an estimate, not a measurement.

The result is relative to the source's own panel, which has a delay of its own
(a few milliseconds for a laptop panel). Without a stream, filming two windows
on that panel, or the panel against an external monitor of the same machine,
measures that offset. A photodiode on each screen with a microcontroller or
an oscilloscope does the same without a camera, to well under a millisecond.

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
