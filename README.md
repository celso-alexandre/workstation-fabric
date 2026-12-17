# Workstation Fabric

Combines several computers into one workstation over the local network.

Active development happens on the `development` branch. `main` holds release versions only.

## Status

Phase 1 (network foundation): device identity, mDNS discovery, pairing by
six-digit code comparison, encrypted QUIC sessions with automatic
reconnection, and an interactive test console. See
[docs/ROADMAP.md](docs/ROADMAP.md).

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
`help` for all commands. `wsf --help` lists the other commands (`id`,
`discover`, `peers`, `unpair`).

## Documentation

[Roadmap](docs/ROADMAP.md), [progress](docs/PROGRESS.md),
[feasibility](docs/FEASIBILITY.md), [platform support](docs/PLATFORM_SUPPORT.md),
[performance](docs/PERFORMANCE.md), [architecture](docs/ARCHITECTURE.md), [protocol](docs/PROTOCOL.md),
[security](docs/SECURITY.md), [decisions](docs/DECISIONS.md),
[releasing](docs/RELEASING.md).

Proprietary. All rights reserved.
