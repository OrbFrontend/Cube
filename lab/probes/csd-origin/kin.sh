#!/bin/bash
# kin.sh CMD…: run in kstart.sh's session.
export XDG_RUNTIME_DIR=/tmp/kwrt XDG_CURRENT_DESKTOP=KDE KDE_FULL_SESSION=true XDG_SESSION_TYPE=wayland WAYLAND_DISPLAY=wayland-k
export DBUS_SESSION_BUS_ADDRESS=$(cat /tmp/kwrt/bus)
[ -f /tmp/kwrt/display ] && export DISPLAY=$(cat /tmp/kwrt/display)
unset HYPRLAND_INSTANCE_SIGNATURE
exec "$@"
