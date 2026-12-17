# Changelog

All notable changes are listed here. Versions follow
[Semantic Versioning](https://semver.org). The release workflow refuses to
publish a version without a section in this file.

## [Unreleased]

### Added

- Rust workspace with `wsf-core` and the `wsf` command-line tool.
- Device identity: Ed25519 key and self-signed certificate, device ID from
  the certificate hash.
- Local-network discovery over mDNS / DNS-SD.
- Pairing by six-digit code comparison, bound to the encrypted session.
- Encrypted, mutually authenticated QUIC sessions between paired devices.
- Automatic reconnection with backoff, duplicate-session resolution and
  immediate revocation.
- Interactive console (`wsf run`) with pair, accept, peers, ping and unpair.
- Release workflow that runs only on promotion to `main`.
- Local validation script (`scripts/check.sh`) and dependency license and
  advisory policy (`deny.toml`).
- Architecture, protocol, security, platform support and feasibility
  documentation.
