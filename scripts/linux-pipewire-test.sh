#!/usr/bin/env bash
# Runs the PipeWire tests of wsf-platform against private daemons: pictures
# from a generated source, then sound played into a null sink and read back
# from its monitor. The daemon of the user, if there is one, is not touched,
# no screen is captured, and the daemon of the sound test reaches no device:
# its configuration (below) loads neither ALSA, Bluetooth, PulseAudio nor
# JACK, WirePlumber runs without its device monitors, PULSE_SERVER is unset,
# and the script stops if the daemon lists a device.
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
unset PIPEWIRE_REMOTE PIPEWIRE_RUNTIME_DIR PULSE_SERVER PULSE_RUNTIME_PATH JACK_DEFAULT_SERVER

home=
jobs=()
stop() {
  kill "${jobs[@]}" 2>/dev/null || true
  wait 2>/dev/null || true
  jobs=()
  [ -n "$home" ] && rm -rf "$home"
  home=
}
trap stop EXIT

# Starts a daemon (with the configuration file $1, or the default) and
# WirePlumber with only the rules for links, in a fresh runtime folder.
start() {
  home=$(mktemp -d)
  export XDG_RUNTIME_DIR=$home XDG_CONFIG_HOME=$home XDG_STATE_HOME=$home XDG_DATA_HOME=$home
  export DBUS_SESSION_BUS_ADDRESS=unix:path=$home/none
  if [ -n "${1:-}" ]; then
    cp "$1" "$home/daemon.conf"
    pipewire -c "$home/daemon.conf" >"$home/pipewire.log" 2>&1 &
  else
    pipewire >"$home/pipewire.log" 2>&1 &
  fi
  jobs+=($!)
  for _ in $(seq 100); do [ -S "$home/pipewire-0" ] && break; sleep 0.1; done
  wireplumber --profile policy >"$home/wireplumber.log" 2>&1 &
  jobs+=($!)
}

run() {
  WSF_PIPEWIRE_TESTS=1 WSF_PIPEWIRE_PID=${jobs[0]} \
    timeout 120 "$test" --ignored --exact --nocapture "$1" || {
    cat "$home"/*.log
    exit 1
  }
}

start
run linux::pipewire::tests::pictures_from_a_private_daemon
stop

# The sound test's daemon: the protocol, permissions for its clients, client
# nodes, adapters and links, a driver, and a null sink at 48 kHz. No SPA
# library for devices is named.
audio=$(mktemp)
trap 'stop; rm -f "$audio"' EXIT
cat >"$audio" <<'CONF'
context.properties = {
    core.daemon = true
    core.name = pipewire-0
    support.dbus = false
    default.clock.rate = 48000
    default.clock.allowed-rates = [ 48000 ]
}
context.spa-libs = {
    audio.convert.* = audioconvert/libspa-audioconvert
    support.*       = support/libspa-support
}
context.modules = [
    { name = libpipewire-module-protocol-native }
    { name = libpipewire-module-access }
    { name = libpipewire-module-metadata }
    { name = libpipewire-module-spa-node-factory }
    { name = libpipewire-module-client-node }
    { name = libpipewire-module-adapter }
    { name = libpipewire-module-link-factory }
]
context.objects = [
    { factory = spa-node-factory
        args = {
            factory.name    = support.node.driver
            node.name       = Dummy-Driver
            node.group      = pipewire.dummy
            priority.driver = 200000
        }
    }
    { factory = adapter
        args = {
            factory.name   = support.null-audio-sink
            node.name      = wsf-test-sink
            media.class    = Audio/Sink
            audio.position = [ FL FR ]
            audio.rate     = 48000
            object.linger  = true
        }
    }
]
CONF
start "$audio"
sleep 1
pw-dump >"$home/objects.json"
if grep -q '"PipeWire:Interface:Device"' "$home/objects.json"; then
  echo "the private daemon lists a device; not running the sound test"
  grep -o '"node.name": "[^"]*"\|"device.name": "[^"]*"' "$home/objects.json"
  exit 1
fi
# A device is not the only route out: a tunnel, a network sink or a node of
# WirePlumber's would be one too. So the test runs only with exactly the
# config's two nodes and no module that reaches beyond the daemon. What makes
# no object in the daemon stays unseen; the variables unset above keep WSLg's
# PulseAudio out.
nodes=$(grep -o '"node.name": "[^"]*"' "$home/objects.json" | sort -u)
echo "nodes of the private daemon:"
echo "$nodes"
expected='"node.name": "Dummy-Driver"
"node.name": "wsf-test-sink"'
if [ "$nodes" != "$expected" ]; then
  echo "the private daemon has other nodes than the test's; not running the sound test"
  exit 1
fi
if grep -Eq 'libpipewire-module-[a-z-]*(tunnel|pulse|zeroconf|raop|roc|rtp|avb|jack|snapcast|netjack)' \
  "$home/objects.json"; then
  echo "the private daemon loaded a module that reaches beyond it; not running the sound test"
  exit 1
fi
run linux::audio::tests::sound_through_the_null_sink_of_a_private_daemon
if pw-dump | grep -q '"PipeWire:Interface:Device"'; then
  echo "a device appeared in the private daemon"
  exit 1
fi
echo "no device in the private daemon after the test either"
