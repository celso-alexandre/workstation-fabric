#!/usr/bin/env bash
# Local validation. Run from the repository root before significant commits.
# Usage: scripts/check.sh [--with-ignored]
set -euo pipefail

with_ignored=false
for arg in "$@"; do
  case "$arg" in
    --with-ignored) with_ignored=true ;;
    *) echo "usage: scripts/check.sh [--with-ignored]" >&2; exit 2 ;;
  esac
done

cd "$(dirname "$0")/.."

run() {
  echo "==> $*"
  "$@"
}

run cargo fmt --all --check
run cargo clippy --workspace --all-targets --locked -- -D warnings
run cargo test --workspace --locked
if $with_ignored; then
  run cargo test --workspace --locked -- --ignored
fi
run cargo build --workspace --release --locked
run cargo deny check

echo "All checks passed."
