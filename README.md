# Workstation Fabric

Combines several computers into one workstation over the local network.

Active development happens on the `development` branch. `main` holds release versions only.

## Status

Phase 1 (network foundation): device identity, mDNS discovery, pairing by
six-digit code comparison, encrypted QUIC sessions with automatic
reconnection, and an interactive test console.

Phase 2a (software KVM core): control a paired device's keyboard and mouse
with edge crossing, per-peer permission and release guarantees. The core is
tested in simulation; the Windows capture and injection adapter is compiled
but not yet run on real hardware. Phase 2b adds the macOS adapter, which so
far was only type-checked from Windows: never built into a binary, never
run. Phase 2c lets a Linux machine be controlled (GNOME and KDE on Wayland,
X11), compiled and unit-tested but not yet run on a desktop; Linux as the
controller comes later.

Phase 3a and 3b (display streaming): packets, loss recovery, adaptive bitrate
and codec negotiation; streams between paired devices with their own
permissions, automatic reconnection, and control of the other device through
its picture. Tested in simulation with generated pictures. Phase 3c adds the
Windows viewer: hardware decoding and a fullscreen window, tested on one PC with
generated video. Phase 3d adds the Mac as the source (virtual displays,
ScreenCaptureKit, VideoToolbox; macOS 12.3 or later), so far only type-checked
from Windows. Phase 3e adds a Windows PC as the source: the encoders are tested
on one PC with generated pictures, the capture has never run. Phase 3f adds
Linux as the source (GNOME and KDE on Wayland, AMD or Intel GPU), compiled and
tested in parts, not yet run on a desktop. See
[docs/ROADMAP.md](docs/ROADMAP.md) and
[docs/PROGRESS.md](docs/PROGRESS.md).

## Build and check

Requires the Rust toolchain pinned in `rust-toolchain.toml` and
[cargo-deny](https://github.com/EmbarkStudios/cargo-deny).

```bash
cargo build --release
scripts/check.sh            # fmt, clippy, tests, release build, cargo deny
```

## Try it

On two computers on the same network (or twice on one computer with
different `--home` directories and ports):

```bash
wsf run                     # starts the node and a console
```

In the console of one node type `accept`, in the other `pair <id-prefix>`
(from `discovered`) or `pair <host:port>`. Compare the codes and answer `y`
on both. Then `peers`, `ping <id-prefix>` and `unpair <id-prefix>`. Type
`help` for all commands.

Software KVM (Windows and macOS for now): on the device to be controlled,
`allow <id-prefix>` of the controlling device. On the controlling device run
`wsf run --kvm`, then `place <id-prefix> right` (or left, above, below) and
move the pointer across that screen edge, or type `control <id-prefix>`.
Ctrl+Alt+Shift+F12 (Control+Option+Shift+F12 on a Mac) always gives the
local keyboard and mouse back. On macOS, `wsf run` lists the permissions it
still needs (Input Monitoring, Post Event). The adapters have not been run
on real hardware yet: follow the manual steps in
[docs/PROGRESS.md](docs/PROGRESS.md) on spare machines. `wsf --help` lists the other commands (`id`,
`discover`, `peers`, `unpair`).

Displays: the connection can be tried with `wsf run --test-display` on both
devices. Without that option `wsf` streams real displays from Windows and macOS
and shows them on Windows, which nobody has tried yet. On the one whose display
is wanted `allow <id-prefix> extend` (a virtual display) or `view` (an existing
screen). On the other `view <id-prefix> on 1`, then `displays` for what arrives,
and `unview 1`. Virtual displays on Windows need the driver in
[drivers/windows-display](drivers/windows-display/README.md).

## Documentation

[Roadmap](docs/ROADMAP.md), [progress](docs/PROGRESS.md),
[feasibility](docs/FEASIBILITY.md), [platform support](docs/PLATFORM_SUPPORT.md),
[performance](docs/PERFORMANCE.md), [architecture](docs/ARCHITECTURE.md), [protocol](docs/PROTOCOL.md),
[security](docs/SECURITY.md), [decisions](docs/DECISIONS.md),
[releasing](docs/RELEASING.md), [third-party notices](THIRD_PARTY_NOTICES.md).

Proprietary. All rights reserved.
