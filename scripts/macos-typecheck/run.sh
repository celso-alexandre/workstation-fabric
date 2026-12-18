#!/usr/bin/env bash
# Type-checks the workspace for macOS targets from a Windows machine (Git
# Bash), so macOS-only code is at least checked before it reaches a Mac.
# ring's build script needs a C compiler for the target; the stand-in
# compilers here write empty objects. check and clippy never link, so all
# Rust code is fully type-checked, but nothing is built or run.
#
# The app's GPUI compiles its Metal shaders in a build script with
# `xcrun metal`, which only a Mac has; off a Mac the script writes nothing and
# `include_bytes!` of `shaders.metallib` fails. When that happens, an empty
# stand-in metallib goes into the build script's output directory and clippy
# runs once more. Like the stand-in compilers it only lets the Rust code be
# type-checked; a real build needs a Mac (or `gpui_platform/runtime_shaders`).
# Requires: rustup target add aarch64-apple-darwin x86_64-apple-darwin
# Usage: scripts/macos-typecheck/run.sh [target ...]
set -uo pipefail
here="$(cd "$(dirname "$0")" && pwd -W 2>/dev/null || pwd)"
cd "$(dirname "$0")/../.."
targets=("$@")
[ ${#targets[@]} -eq 0 ] && targets=(aarch64-apple-darwin x86_64-apple-darwin)
status=0
log="$(mktemp)"
trap 'rm -f "$log"' EXIT
for t in "${targets[@]}"; do
  v=${t//-/_}
  clippy() {
    env "CC_$v=$here/fake-cc.cmd" "AR_$v=$here/fake-ar.cmd" CARGO_TARGET_DIR=target/macos-check \
      cargo clippy --workspace --all-targets --locked --target "$t" -- -D warnings
  }
  echo "==> clippy $t"
  if clippy 2>&1 | tee "$log"; [ "${PIPESTATUS[0]}" -eq 0 ]; then
    continue
  fi
  if grep -q "shaders.metallib" "$log"; then
    for out in target/macos-check/"$t"/debug/build/gpui_platform_apple/*/out; do
      [ -d "$out" ] && : > "$out/shaders.metallib"
    done
    echo "==> clippy $t (with a stand-in shaders.metallib)"
    clippy || status=1
  else
    status=1
  fi
done
exit $status
