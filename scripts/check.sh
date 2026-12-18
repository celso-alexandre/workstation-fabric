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
# The license texts every package carries must match Cargo.lock.
run cargo fetch --locked
run cargo about generate --frozen about.hbs -o THIRD_PARTY_LICENSES.md
if ! git diff --quiet -- THIRD_PARTY_LICENSES.md; then
  echo "THIRD_PARTY_LICENSES.md was out of date and has been regenerated; commit it." >&2
  exit 1
fi

echo "All checks passed."
