#!/usr/bin/env bash
# Runs the Secret Service test of wsf-platform against a private session bus
# and gnome-keyring, one step per state: no provider; a provider without a
# default keyring; its session collection made the default (refused: never
# saved); a keyring with an empty password that the provider starts
# on demand (bus activation), where an item is put; the same keyring after a
# restart of the daemon, where the item is read back and deleted; and a
# keyring locked with a password and no prompter, where reading must fail
# within the bound instead of waiting.
#
# Nothing of the real session is touched: the bus is a new one whose
# configuration lists only this script's service folder, and HOME and the
# XDG folders point into a temporary folder. Uses the installed
# gnome-keyring-daemon, or the one of packages unpacked with `dpkg -x` into
# the folder that WSF_KEYRING_PREFIX names.
set -euo pipefail
cd "$(dirname "$0")/.."

test=$(cargo test -p wsf-platform --lib --locked --no-run --message-format=json |
  grep -o '"executable":"[^"]*wsf_platform-[^"]*"' | cut -d'"' -f4)

daemon=gnome-keyring-daemon
if [ -n "${WSF_KEYRING_PREFIX:-}" ]; then
  daemon=$WSF_KEYRING_PREFIX/usr/bin/gnome-keyring-daemon
  export LD_LIBRARY_PATH=$WSF_KEYRING_PREFIX/usr/lib/$(uname -m)-linux-gnu
fi
daemon=$(command -v "$daemon")

tmp=$(mktemp -d)
bus_pid=
bus() {
  dbus-send --session --print-reply --dest=org.freedesktop.DBus /org/freedesktop/DBus \
    "org.freedesktop.DBus.$1" "${@:2}" 2>/dev/null
}
# Stops the daemon that owns org.freedesktop.secrets on the private bus,
# whether this script or the bus started it.
stop_keyring() {
  local pid
  pid=$(bus GetConnectionUnixProcessID string:org.freedesktop.secrets | awk '/uint32/ {print $2}' || true)
  [ -z "$pid" ] && return 0
  kill "$pid"
  for _ in $(seq 50); do
    bus NameHasOwner string:org.freedesktop.secrets | grep -q false && break
    sleep 0.1
  done
  wait 2>/dev/null || true
}
stop() {
  [ -n "$bus_pid" ] && { stop_keyring || true; kill "$bus_pid" 2>/dev/null || true; }
  rm -rf "$tmp"
}
trap stop EXIT

unset DBUS_SESSION_BUS_ADDRESS DBUS_SESSION_BUS_PID XDG_CONFIG_DIRS XDG_DATA_DIRS
export HOME=$tmp/home XDG_DATA_HOME=$tmp/data XDG_CONFIG_HOME=$tmp/config
export XDG_RUNTIME_DIR=$tmp/run XDG_CACHE_HOME=$tmp/cache XDG_STATE_HOME=$tmp/state
keyrings=$XDG_DATA_HOME/keyrings
mkdir -p "$HOME" "$keyrings" "$XDG_CONFIG_HOME" "$XDG_RUNTIME_DIR" "$XDG_CACHE_HOME" \
  "$XDG_STATE_HOME" "$tmp/services"
chmod 700 "$XDG_RUNTIME_DIR" "$keyrings"

cat >"$tmp/bus.conf" <<CONF
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path=$tmp/bus</listen>
  <servicedir>$tmp/services</servicedir>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
CONF
dbus-daemon --config-file="$tmp/bus.conf" --fork --print-pid=3 3>"$tmp/bus.pid"
bus_pid=$(cat "$tmp/bus.pid")
export DBUS_SESSION_BUS_ADDRESS=unix:path=$tmp/bus

# Starts the daemon with the keyrings in $keyrings; `unlock` gives it a
# password on standard input, which creates or unlocks the login keyring.
start_keyring() {
  if [ "${1:-}" = unlock ]; then
    printf '%s' "$2" | "$daemon" --foreground --unlock --components=secrets \
      >>"$tmp/keyring.log" 2>&1 &
  else
    "$daemon" --foreground --components=secrets >>"$tmp/keyring.log" 2>&1 &
  fi
  for _ in $(seq 50); do
    bus NameHasOwner string:org.freedesktop.secrets |
      grep -q true && return
    sleep 0.1
  done
  echo "gnome-keyring did not take org.freedesktop.secrets"
  cat "$tmp/keyring.log"
  exit 1
}

run() {
  echo "==> step $1"
  WSF_SECRET_SERVICE_TESTS=1 WSF_SECRET_SERVICE_STEP=$1 \
    timeout 60 "$test" --ignored --exact --nocapture linux::keys::tests::secret_service_step || {
    cat "$tmp/keyring.log" 2>/dev/null
    exit 1
  }
}

# No provider on the bus and none it can start.
run absent

# A provider without a default keyring: never created.
start_keyring
run no-default
# Its session collection, which is never saved, made the default.
dbus-send --session --print-reply --dest=org.freedesktop.secrets /org/freedesktop/secrets \
  org.freedesktop.Secret.Service.SetAlias string:default \
  objpath:/org/freedesktop/secrets/collection/session >/dev/null
run session-default
stop_keyring
rm -f "$keyrings"/*

# A login keyring with an empty password: gnome-keyring keeps it as plain
# text and unlocks it without a prompt. The bus starts the daemon on demand.
cat >"$keyrings/login.keyring" <<'KEYRING'
[keyring]
display-name=Login
ctime=0
mtime=0
lock-on-idle=false
lock-after=false
KEYRING
printf login >"$keyrings/default"
cat >"$tmp/keyring" <<SH
#!/bin/sh
export LD_LIBRARY_PATH=${LD_LIBRARY_PATH:-}
exec $daemon --foreground --components=secrets >>$tmp/keyring.log 2>&1
SH
chmod +x "$tmp/keyring"
cat >"$tmp/services/org.freedesktop.secrets.service" <<SERVICE
[D-BUS Service]
Name=org.freedesktop.secrets
Exec=$tmp/keyring
SERVICE
bus ReloadConfig >/dev/null
run put
grep -q 'Workstation Fabric device key' "$keyrings/login.keyring" ||
  { echo "the item is not in the keyring file"; exit 1; }
stop_keyring
rm "$tmp/services/org.freedesktop.secrets.service"
bus ReloadConfig >/dev/null

# The same keyring in a new daemon.
start_keyring
run get
stop_keyring

# A keyring with a password, locked, and no prompter on the bus.
rm -f "$keyrings"/*
start_keyring unlock wsf-test-password
stop_keyring
start_keyring
run locked
stop_keyring

echo "Secret Service steps passed."
