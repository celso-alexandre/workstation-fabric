#!/usr/bin/env bash
# Type-checks the workspace for macOS targets from a Windows machine (Git
# Bash), so macOS-only code is at least checked before it reaches a Mac.
# ring's build script needs a C compiler for the target; the stand-in
# compilers here write empty objects. check and clippy never link, so all
# Rust code is fully type-checked, but nothing is built or run.
# Requires: rustup target add aarch64-apple-darwin x86_64-apple-darwin
# Usage: scripts/macos-typecheck/run.sh [target ...]
set -uo pipefail
here="$(cd "$(dirname "$0")" && pwd -W 2>/dev/null || pwd)"
cd "$(dirname "$0")/../.."
targets=("$@")
[ ${#targets[@]} -eq 0 ] && targets=(aarch64-apple-darwin x86_64-apple-darwin)
status=0
for t in "${targets[@]}"; do
  v=${t//-/_}
  echo "==> clippy $t"
  env "CC_$v=$here/fake-cc.cmd" "AR_$v=$here/fake-ar.cmd" CARGO_TARGET_DIR=target/macos-check \
    cargo clippy --workspace --all-targets --locked --target "$t" -- -D warnings || status=1
done
exit $status
