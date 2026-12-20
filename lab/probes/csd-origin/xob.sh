#!/bin/bash
# xob.sh: Xvfb + openbox on a private bus: GTK 3 with and without its own frame, on the X11 route (lab 47).
rm -rf /tmp/xort; mkdir -m700 /tmp/xort
env -u WAYLAND_DISPLAY -u HYPRLAND_INSTANCE_SIGNATURE -u DBUS_SESSION_BUS_ADDRESS XDG_RUNTIME_DIR=/tmp/xort DISPLAY=:9 XDG_SESSION_TYPE=x11 \
  dbus-run-session -- bash -c '
cd ~
Xvfb :9 -screen 0 1600x1000x24 >/dev/null 2>&1 & xv=$!; sleep 2
openbox >/dev/null 2>&1 & ob=$!; sleep 2
busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled b true
GDK_BACKEND=x11 python3 -I gtkbtn.py 3.0 plain >/dev/null 2>&1 & a=$!
GDK_BACKEND=x11 python3 -I gtkbtn.py 3.0 >/dev/null 2>&1 & b=$!
sleep 6
for p in $a $b; do
  echo "--- $p $(ps -o args= -p $p)"
  CUBE_DESK=x11 ./cube-csd windows 2>&1 | grep -E "route|pid *$p "
  CUBE_DESK=x11 ./cube-csd ax dump --pid $p --json --depth 1 2>/dev/null | python3 -I -c "
import json,sys
for c in json.load(sys.stdin)[\"root\"][\"children\"]: print(\"  top\", c.get(\"frame\"))"
  CUBE_DESK=x11 ./cube-csd ax dump --pid $p 2>/dev/null | grep Target
  CUBE_DESK=x11 ./cube-csd shot --pid $p /tmp/ob-$p.png 2>&1 | grep -o "window 1.*@[0-9,]* [0-9x]*"
  xprop -id $(xdotool search --pid $p 2>/dev/null | head -1) _NET_FRAME_EXTENTS _GTK_FRAME_EXTENTS 2>/dev/null
done
kill $a $b $ob $xv'
