#!/usr/bin/env bash
# Runs the PipeWire test of wsf-platform against a private daemon with
# generated pictures. The daemon of the user, if there is one, is not touched,
# and no screen is captured.
# Uses the installed PipeWire and WirePlumber, or those of packages unpacked
# with `dpkg-deb -x` into the folder that WSF_PIPEWIRE_PREFIX names.
set -euo pipefail
cd "$(dirname "$0")/.."

# Without the libraries below, which are not for cargo.
test=$(cargo test -p wsf-platform --locked --no-run --message-format=json |
  grep -o '"executable":"[^"]*wsf_platform-[^"]*"' | cut -d'"' -f4)

if [ -n "${WSF_PIPEWIRE_PREFIX:-}" ]; then
  usr=$WSF_PIPEWIRE_PREFIX/usr
  lib=$usr/lib/$(uname -m)-linux-gnu
  export PATH=$usr/bin:$PATH LD_LIBRARY_PATH=$lib
  export PIPEWIRE_MODULE_DIR=$lib/pipewire-0.3 SPA_PLUGIN_DIR=$lib/spa-0.2
  export PIPEWIRE_CONFIG_DIR=$usr/share/pipewire
  export WIREPLUMBER_MODULE_DIR=$lib/wireplumber-0.5
  export WIREPLUMBER_CONFIG_DIR=$usr/share/wireplumber WIREPLUMBER_DATA_DIR=$usr/share/wireplumber
fi

home=$(mktemp -d)
export XDG_RUNTIME_DIR=$home XDG_CONFIG_HOME=$home XDG_STATE_HOME=$home XDG_DATA_HOME=$home
export DBUS_SESSION_BUS_ADDRESS=unix:path=$home/none
unset PIPEWIRE_REMOTE PIPEWIRE_RUNTIME_DIR
jobs=()
cleanup() {
  kill "${jobs[@]}" 2>/dev/null || true
  wait 2>/dev/null || true
  rm -rf "$home"
}
trap cleanup EXIT

pipewire >"$home/pipewire.log" 2>&1 &
jobs+=($!)
for _ in $(seq 100); do [ -S "$home/pipewire-0" ] && break; sleep 0.1; done
# Only the rules for links, no devices.
wireplumber --profile policy >"$home/wireplumber.log" 2>&1 &
jobs+=($!)

WSF_PIPEWIRE_TESTS=1 WSF_PIPEWIRE_PID=${jobs[0]} \
  timeout 120 "$test" --ignored --exact --nocapture \
  linux::pipewire::tests::pictures_from_a_private_daemon || {
  cat "$home"/*.log
  exit 1
}
