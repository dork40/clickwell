#!/bin/sh
# Test the window on a private, invisible display with made-up mice.
#   tests/ui/run.sh [folder for the pictures]
#   tests/ui/run.sh wayland [folder]      only the parts done by hand, on a Wayland display
# Needs Xvfb or Xvnc, and xdotool for the pointer on that display; for wayland KWin and Python.
# The desktop you are using never sees it: own display, own D-Bus, own (temporary) home.
set -eu
cd "$(dirname "$0")/../.."
kind=x11
if [ "${1-}" = wayland ]; then
    kind=wayland
    shift
fi
out=${1:-target/ui}
mkdir -p "$out"
out=$(cd "$out" && pwd)
exe=$(cargo test -j3 -p clickwell-app --test window --no-run 2>&1 | sed -n 's/.*(\(target.*\))$/\1/p')
[ -n "$exe" ] || { echo "the test didn't compile"; exit 1; }
exe=$PWD/$exe

tmp=$(mktemp -d)
mkdir -m 700 "$tmp/run"
server=
# KWin's children (Xwayland, D-Bus) are in its process group
trap '[ -z "$server" ] || { kill -- $group$server 2>/dev/null; wait $server 2>/dev/null || true; }; rm -rf "$tmp"' EXIT INT TERM
group=
before=

clean() {
    $before timeout 300 env -i PATH=/usr/bin:/bin LANG=C.UTF-8 HOME="$tmp" XDG_CONFIG_HOME="$tmp/config" \
        XDG_CACHE_HOME="$tmp/cache" XDG_DATA_HOME="$tmp/data" XDG_RUNTIME_DIR="$tmp/run" \
        GTK_A11Y="${GTK_A11Y-test}" GSK_RENDERER="${GSK_RENDERER-cairo}" ADW_DISABLE_PORTAL=1 \
        GSETTINGS_BACKEND=memory CLICKWELL_NO_HARDWARE=1 CLICKWELL_UI_TEST="$out" RUST_BACKTRACE=1 "$@"
}

if [ $kind = wayland ]; then
    group=- before='exec setsid'
    clean QT_QPA_PLATFORM=offscreen KWIN_WAYLAND_NO_PERMISSION_CHECKS=1 \
        dbus-run-session -- kwin_wayland --virtual --width 1200 --height 900 --socket cw-0 --no-lockscreen \
        --no-global-shortcuts >"$tmp/kwin.log" 2>&1 &
    server=$!
    before=
    i=0
    while [ ! -e "$tmp/run/cw-0" ] && [ $i -lt 100 ]; do sleep 0.1; i=$((i + 1)); done
    [ -e "$tmp/run/cw-0" ] || { cat "$tmp/kwin.log"; exit 1; }
    [ -z "${CLICKWELL_UI_KWIN_LOG-}" ] || (sleep 8; cat "$tmp/kwin.log") &
    clean WAYLAND_DISPLAY=cw-0 GDK_BACKEND=wayland CLICKWELL_UI_HAND="$PWD/tests/ui/hand.py" \
        dbus-run-session -- "$exe"
    exit
fi

n=90
while [ -e "/tmp/.X11-unix/X$n" ]; do n=$((n + 1)); done
if command -v Xvfb >/dev/null; then
    Xvfb ":$n" -screen 0 1200x900x24 >/dev/null 2>&1 &
else
    Xvnc ":$n" -geometry 1200x900 -depth 24 -SecurityTypes None -localhost -rfbport $((5900 + n)) >/dev/null 2>&1 &
fi
server=$!
i=0
while [ ! -e "/tmp/.X11-unix/X$n" ] && [ $i -lt 50 ]; do sleep 0.1; i=$((i + 1)); done
clean DISPLAY=":$n" GDK_BACKEND=x11 ${CLICKWELL_UI_DRAWING+CLICKWELL_UI_DRAWING=1} dbus-run-session -- "$exe"
