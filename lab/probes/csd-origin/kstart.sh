#!/bin/bash
# kstart.sh: start a private headless KWin (with XWayland) that stays up; kin.sh runs commands in it (lab 47).
rm -rf /tmp/kwrt; mkdir -m700 /tmp/kwrt
env -u WAYLAND_DISPLAY -u DISPLAY -u HYPRLAND_INSTANCE_SIGNATURE -u DBUS_SESSION_BUS_ADDRESS \
  XDG_RUNTIME_DIR=/tmp/kwrt XDG_CURRENT_DESKTOP=KDE KDE_FULL_SESSION=true XDG_SESSION_TYPE=wayland \
  setsid dbus-run-session -- bash -c 'echo "$DBUS_SESSION_BUS_ADDRESS" > /tmp/kwrt/bus; KWIN_SCREENSHOT_NO_PERMISSION_CHECKS=1 exec kwin_wayland --virtual --width 1600 --height 1000 --socket wayland-k --xwayland' >/tmp/kwin.log 2>&1 < /dev/null &
sleep 5; cat /tmp/kwrt/bus
