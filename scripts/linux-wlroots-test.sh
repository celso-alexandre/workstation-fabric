#!/usr/bin/env bash
# Runs the compositor tests of wsf-platform against private headless
# compositors: sway for the wlroots virtual pointer and keyboard, window
# placement, waking the display and keeping it awake and the clipboard, an X
# server without a screen (Xvfb) for the clipboard, the viewer's window, the
# capture of its screen, its screen saver and, with openbox,
# window placement, then, if WSF_KWIN_PREFIX is set, KWin for placement through its
# scripts and the clipboard. Each compositor gets a runtime folder of its own,
# the headless backend, no input devices and no Xwayland; WAYLAND_DISPLAY,
# DISPLAY and the other session variables are unset before it starts, so
# nothing reaches the desktop this runs on (WSLg included). The script
# stops if the socket it would use is outside its own folder.
# Uses the installed sway (and kwin_wayland), or those of packages unpacked
# with `dpkg -x` into the folders that WSF_SWAY_PREFIX, WSF_XVFB_PREFIX and
# WSF_KWIN_PREFIX name. KWin also needs dbus-run-session, for a private session bus.
set -euo pipefail
cd "$(dirname "$0")/.."

# Without the libraries below, which are not for cargo.
test=$(cargo test -p wsf-platform --locked --no-run --message-format=json |
  grep -o '"executable":"[^"]*wsf_platform-[^"]*"' | cut -d'"' -f4)

unset WAYLAND_DISPLAY WAYLAND_SOCKET DISPLAY SWAYSOCK I3SOCK HYPRLAND_INSTANCE_SIGNATURE
unset DBUS_SESSION_BUS_ADDRESS XDG_CURRENT_DESKTOP XDG_SESSION_DESKTOP KDE_SESSION_VERSION

home=
pid=
stop() {
  [ -n "$pid" ] && kill "$pid" 2>/dev/null && wait "$pid" 2>/dev/null || true
  pid=
  [ -n "$home" ] && rm -rf "$home"
  home=
}
trap stop EXIT

fresh() {
  home=$(mktemp -d)
  chmod 700 "$home"
  export XDG_RUNTIME_DIR=$home XDG_CONFIG_HOME=$home/config XDG_STATE_HOME=$home XDG_CACHE_HOME=$home
}

# Fails unless $1 is a socket inside this run's own folder.
own_socket() {
  local socket
  socket=$(readlink -f "$1")
  case "$socket" in
  "$home"/*) [ -S "$socket" ] ;;
  *) echo "refusing to use $1: it is not in $home" >&2; return 1 ;;
  esac
}

run() {
  timeout 120 "$test" --ignored --exact --nocapture "$1" || {
    cat "$home"/*.log
    exit 1
  }
}

# sway, headless, software rendering, one 1280x720 output.
fresh
if [ -n "${WSF_SWAY_PREFIX:-}" ]; then
  export LD_LIBRARY_PATH=$WSF_SWAY_PREFIX/usr/lib/$(uname -m)-linux-gnu
  sway=$WSF_SWAY_PREFIX/usr/bin/sway
else
  sway=sway
fi
cat >"$home/sway.conf" <<'CONF'
xwayland disable
swaybg_command -
output HEADLESS-1 resolution 1280x720 position 0 0 scale 1
default_border none
default_floating_border none
focus_follows_mouse no
CONF
WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 WLR_HEADLESS_OUTPUTS=1 \
  "$sway" -c "$home/sway.conf" >"$home/sway.log" 2>&1 &
pid=$!
for _ in $(seq 100); do
  ls "$home"/sway-ipc.*.sock >/dev/null 2>&1 && ls "$home"/wayland-* >/dev/null 2>&1 && break
  sleep 0.1
done
display=$(cd "$home" && ls wayland-* | grep -v lock | head -1)
own_socket "$home/$display"
socket=$(ls "$home"/sway-ipc.*.sock | head -1)
own_socket "$socket"
WAYLAND_DISPLAY=$display SWAYSOCK=$socket XDG_SESSION_TYPE=wayland WSF_WLROOTS_TESTS=1 WSF_SWAY_PID=$pid \
  run linux::compositor_tests::wlroots_sway_injects_and_places
# The picture is drawn by Mesa's software Vulkan driver.
WAYLAND_DISPLAY=$display XDG_SESSION_TYPE=wayland WSF_WLROOTS_TESTS=1 VK_LOADER_DRIVERS_SELECT='*lvp*' \
  run linux::compositor_tests::wlroots_sway_gives_its_input_away
WAYLAND_DISPLAY=$display SWAYSOCK=$socket XDG_SESSION_TYPE=wayland WSF_WLROOTS_TESTS=1 \
  VK_LOADER_DRIVERS_SELECT='*lvp*' run linux::compositor_tests::wlroots_sway_makes_an_output
WAYLAND_DISPLAY=$display SWAYSOCK=$socket XDG_SESSION_TYPE=wayland WSF_WLROOTS_TESTS=1 \
  run linux::compositor_tests::wlroots_sway_wakes_and_stays_awake
WAYLAND_DISPLAY=$display XDG_SESSION_TYPE=wayland WSF_CLIPBOARD_TESTS=1 \
  run linux::clipboard::tests::two_programs_share_the_clipboard
stop
unset LD_LIBRARY_PATH

# An X server without a screen, for the clipboard in X11 sessions.
fresh
if [ -n "${WSF_XVFB_PREFIX:-}" ]; then
  export LD_LIBRARY_PATH=$WSF_XVFB_PREFIX/usr/lib/$(uname -m)-linux-gnu
  xvfb=$WSF_XVFB_PREFIX/usr/bin/Xvfb
else
  xvfb=$(command -v Xvfb || true)
fi
openbox=${WSF_XVFB_PREFIX:-}/usr/bin/openbox
[ -x "$openbox" ] || openbox=
if [ -n "$xvfb" ]; then
  # In a mount namespace whose folder of X sockets is its own, so it meets no
  # other X server. It picks a display number itself and writes it down.
  cat >"$home/x11.sh" <<'INNER'
set -euo pipefail
mkdir -p /tmp/.X11-unix
mount -t tmpfs tmpfs /tmp/.X11-unix
# The X server starts /usr/bin/xkbcomp, wherever it was unpacked itself.
[ -z "${WSF_XVFB_PREFIX:-}" ] ||
  mount -t overlay overlay -o "lowerdir=$WSF_XVFB_PREFIX/usr/bin:/usr/bin" /usr/bin
"$XVFB" -displayfd 3 -nolisten tcp -screen 0 1280x720x24 3>"$XDG_RUNTIME_DIR/display" \
  >"$XDG_RUNTIME_DIR/xvfb.log" 2>&1 &
xvfb=$!
for _ in $(seq 100); do [ -s "$XDG_RUNTIME_DIR/display" ] && break; sleep 0.1; done
status=0
DISPLAY=:$(cat "$XDG_RUNTIME_DIR/display") XDG_SESSION_TYPE=x11 WSF_CLIPBOARD_TESTS=1 LD_LIBRARY_PATH= \
  timeout 120 "$TEST" --ignored --exact --nocapture \
  linux::clipboard::tests::two_programs_share_the_clipboard || status=$?
for name in x11_shows_a_picture x11_captures_the_screen x11_wakes; do
  XDG_SESSION_TYPE=x11 WSF_X11_TESTS=1 LD_LIBRARY_PATH= DISPLAY=:$(cat "$XDG_RUNTIME_DIR/display") \
    timeout 60 "$TEST" --ignored --exact --nocapture "linux::compositor_tests::$name" || status=$?
done
if [ -n "$OPENBOX" ]; then
  export DISPLAY=:$(cat "$XDG_RUNTIME_DIR/display")
  XDG_DATA_DIRS=${OPENBOX%/bin/openbox}/share XDG_CONFIG_DIRS=${OPENBOX%/usr/bin/openbox}/etc/xdg \
    "$OPENBOX" --sm-disable >"$XDG_RUNTIME_DIR/openbox.log" 2>&1 &
  XDG_SESSION_TYPE=x11 WSF_X11_TESTS=1 LD_LIBRARY_PATH= timeout 60 "$TEST" --ignored --exact --nocapture \
    linux::compositor_tests::x11_places_windows || { status=$?; cat "$XDG_RUNTIME_DIR/openbox.log"; }
else
  echo "placement on X11 skipped (install openbox or put it into WSF_XVFB_PREFIX)"
fi
kill "$xvfb" 2>/dev/null || true
wait "$xvfb" || true
[ "$status" -eq 0 ] || tail -20 "$XDG_RUNTIME_DIR/xvfb.log"
exit "$status"
INNER
  XVFB=$xvfb OPENBOX=$openbox TEST=$test unshare --user --map-root-user --mount bash "$home/x11.sh"
else
  echo "X11 skipped (install xvfb or set WSF_XVFB_PREFIX)"
fi
stop
unset LD_LIBRARY_PATH

[ -n "${WSF_KWIN_PREFIX:-}" ] || {
  echo "KWin skipped (set WSF_KWIN_PREFIX)"
  exit 0
}

# KWin, headless (virtual backend, QPainter), on a private session bus.
fresh
lib=$WSF_KWIN_PREFIX/usr/lib/$(uname -m)-linux-gnu
export LD_LIBRARY_PATH=$lib:$lib/libproxy QT_PLUGIN_PATH=$lib/qt6/plugins
export QML2_IMPORT_PATH=$lib/qt6/qml XDG_DATA_DIRS=$WSF_KWIN_PREFIX/usr/share:/usr/share
export KWIN_COMPOSE=Q
cat >"$home/kwin.sh" <<'INNER'
set -euo pipefail
"$KWIN" --virtual --no-lockscreen --no-global-shortcuts --socket wsf-kwin \
  --width 1280 --height 720 >"$XDG_RUNTIME_DIR/kwin.log" 2>&1 &
kwin=$!
for _ in $(seq 100); do [ -S "$XDG_RUNTIME_DIR/wsf-kwin" ] && break; sleep 0.1; done
# Its D-Bus interface comes up after the socket.
for _ in $(seq 100); do
  dbus-send --session --print-reply --dest=org.kde.KWin /Scripting \
    org.freedesktop.DBus.Introspectable.Introspect >/dev/null 2>&1 && break
  sleep 0.1
done
status=0
WAYLAND_DISPLAY=wsf-kwin XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=KDE KDE_SESSION_VERSION=6 WSF_KWIN_TESTS=1 \
  LD_LIBRARY_PATH= timeout 120 "$TEST" --ignored --exact --nocapture \
  linux::compositor_tests::kwin_places_windows || status=$?
WAYLAND_DISPLAY=wsf-kwin XDG_SESSION_TYPE=wayland WSF_KWIN_TESTS=1 VK_LOADER_DRIVERS_SELECT='*lvp*' \
  LD_LIBRARY_PATH= timeout 120 "$TEST" --ignored --exact --nocapture \
  linux::compositor_tests::kwin_closes_a_picture_at_the_end_of_the_session || status=$?
WAYLAND_DISPLAY=wsf-kwin XDG_SESSION_TYPE=wayland WSF_CLIPBOARD_TESTS=1 LD_LIBRARY_PATH= \
  timeout 120 "$TEST" --ignored --exact --nocapture \
  linux::clipboard::tests::two_programs_share_the_clipboard || status=$?
kill "$kwin"
wait "$kwin" || true
[ "$status" -eq 0 ] || cat "$XDG_RUNTIME_DIR/kwin.log"
exit "$status"
INNER
KWIN=$WSF_KWIN_PREFIX/usr/bin/kwin_wayland TEST=$test dbus-run-session -- bash "$home/kwin.sh"
echo "compositor tests passed"
