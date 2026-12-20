#!/bin/sh
# A private KDE desktop for pet tests (lab 46): Xvfb :77 with kwin_x11 on its
# own session bus, and KCalc in front to hold focus. Nothing reaches the real
# desktop. Then, in each shell: `. ./desk.sh env`, and run `cube rehearse` and
# the pet there; drive them with xdotool and read the shape with shape.py.
dir=${PET_DESK:-${TMPDIR:-/tmp}/pet-desk}
export DISPLAY=:77 XDG_RUNTIME_DIR=$dir/run XDG_CONFIG_HOME=$dir/config XDG_DATA_HOME=$dir/data
export XDG_SESSION_TYPE=x11 XDG_CURRENT_DESKTOP=KDE
unset WAYLAND_DISPLAY
if [ "$1" = env ]; then
    export DBUS_SESSION_BUS_ADDRESS=$(cat "$dir/bus")
    return 0 2>/dev/null || exit 0
fi
mkdir -p "$dir/run" "$dir/config" "$dir/data" && chmod 700 "$dir/run"
Xvfb :77 -screen 0 1920x1080x24 >/dev/null 2>&1 &
sleep 1
dbus-run-session -- sh -c "echo \$DBUS_SESSION_BUS_ADDRESS > '$dir/bus'; kwin_x11" >"$dir/kwin.log" 2>&1 &
sleep 3
DBUS_SESSION_BUS_ADDRESS=$(cat "$dir/bus") kcalc >/dev/null 2>&1 &
sleep 2
echo "Desktop on :77, in front: $(xdotool getactivewindow getwindowname)"
