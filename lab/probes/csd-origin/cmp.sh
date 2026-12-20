#!/bin/bash
# cmp.sh TAG: per browser, the window and AX points of Back/Reload/address bar, plus a shot (lab 47).
cd ~; tag=$1
for name in firefox chromium; do
  pid=$(pgrep -o -x $name || pgrep -o -f "/usr/lib/chromium/chromium")
  ./envrun hyprctl dispatch "hl.dsp.focus({ window = \"class:$name\" })" >/dev/null; sleep 1
  echo "== $name $pid"
  ./envrun ./cube-csd windows 2>/dev/null | grep "pid *$pid "
  ./envrun ./cube-csd ax dump --pid $pid 2>/dev/null | grep -E '"(Back|Reload)"|address|Address' | head -4
  ./envrun ./cube-csd shot --pid $pid /tmp/$tag-$name.png 2>&1 | grep window
done
