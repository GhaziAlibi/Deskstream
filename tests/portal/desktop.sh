#!/bin/bash
# Runs a command inside a throwaway Wayland desktop with a real xdg-desktop-portal and PipeWire.
# The screens are two fake 120 fps sources, and input calls are written to $PORTAL.
#   tests/portal/desktop.sh node tests/e2e.mjs
# Needs: sway or kwin_wayland, pipewire wireplumber xdg-desktop-portal wl-clipboard python3-dbus python3-gi gcc
set -u
here=$(cd "$(dirname "$0")" && pwd)
if [ -z "${INSIDE:-}" ]; then
    # All of it before the bus starts, as the bus hands its environment to the services it launches.
    # Otherwise those would open the permissions and shared documents of the real user.
    export INSIDE=$(mktemp -d)
    export XDG_RUNTIME_DIR=$INSIDE/run XDG_CONFIG_HOME=$INSIDE/config XDG_DATA_HOME=$INSIDE/data XDG_CACHE_HOME=$INSIDE/cache XDG_STATE_HOME=$INSIDE/state
    mkdir -m700 "$XDG_RUNTIME_DIR"; mkdir "$XDG_DATA_HOME"
    unset WAYLAND_DISPLAY DISPLAY DBUS_SESSION_BUS_ADDRESS
    dbus-run-session -- "$0" "$@"; code=$?
    # The document portal mounts a file system here, through which rm would reach real files.
    mountpoint -q "$XDG_RUNTIME_DIR/doc" && fusermount3 -u "$XDG_RUNTIME_DIR/doc"
    mountpoint -q "$XDG_RUNTIME_DIR/doc" || rm -rf --one-file-system "$INSIDE"
    exit $code
fi
dir=$INSIDE; trap 'kill $(jobs -p) 2>/dev/null' EXIT
export XDG_CURRENT_DESKTOP=sway PORTAL=$dir/calls STILL=$dir/still
mkdir -p "$XDG_CONFIG_HOME/xdg-desktop-portal" "$dir/share/xdg-desktop-portal/portals"
printf '[preferred]\ndefault=mock\n' > "$XDG_CONFIG_HOME/xdg-desktop-portal/portals.conf"
printf '[portal]\nDBusName=org.freedesktop.impl.portal.desktop.mock\nInterfaces=org.freedesktop.impl.portal.ScreenCast;org.freedesktop.impl.portal.RemoteDesktop;\nUseIn=sway\n' > "$dir/share/xdg-desktop-portal/portals/mock.portal"
export XDG_DESKTOP_PORTAL_DIR=$dir/share/xdg-desktop-portal/portals
# WirePlumber 0.4 gives up without logind, which containers lack.
cp -r /usr/share/wireplumber "$XDG_CONFIG_HOME/" && sed -i 's/\["with-logind"\] = true/["with-logind"] = false/' $(grep -rl with-logind "$XDG_CONFIG_HOME/wireplumber") /dev/null 2>/dev/null
grep -rl --include="*.lua" module-logind "$XDG_CONFIG_HOME/wireplumber" | xargs -r sed -i '/module-logind/s/^/#/'
run() { "$@" > "$dir/$(basename "$1").log" 2>&1 & }
run pipewire; sleep .5; run wireplumber; run pipewire-pulse
if command -v sway >/dev/null; then WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 run sway -c /dev/null
else run kwin_wayland --virtual --output-count 2 --width 1280 --height 720 --no-lockscreen --no-global-shortcuts; fi; sleep 2
export WAYLAND_DISPLAY=$(basename "$(ls "$XDG_RUNTIME_DIR"/wayland-? | head -1)")
gcc -O2 -w $(pkg-config --cflags libpipewire-0.3) "$here/source.c" -o "$dir/source" $(pkg-config --libs libpipewire-0.3) || exit 1
"$dir/source" "$STILL" > "$dir/node" & "$dir/source" "$STILL" 1024 768 > "$dir/node2" & sleep 1
/usr/bin/env ${PYTHON:-python3} "$here/backend.py" "$(head -1 "$dir/node"),$(head -1 "$dir/node2")" "$PORTAL" control > "$dir/backend.log" 2>&1 & sleep 1
for p in /usr/libexec /usr/lib; do if [ -x $p/xdg-desktop-portal ]; then run $p/xdg-desktop-portal; break; fi; done; sleep 1.5
"$@"
