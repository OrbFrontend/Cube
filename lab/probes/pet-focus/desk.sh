#!/bin/bash
# desk.sh start CUBE PET | in CMD… | ask TEXT | trials N TAG | record | stop
# A private headless KWin (Wayland, XWayland on :$X) with its own bus, runtime
# folder, settings and PipeWire: nothing reaches your desktop. State in $LAB.
P=$(dirname "$(readlink -f "$0")"); export LAB=${LAB:-${TMPDIR:-/tmp}/pet-focus}; R=$LAB/rt
enter() {
    export XDG_RUNTIME_DIR=$R PIPEWIRE_RUNTIME_DIR=$R XDG_CONFIG_HOME=$LAB/config XDG_STATE_HOME=$LAB/state XDG_CACHE_HOME=$LAB/cache
    export XDG_CURRENT_DESKTOP=KDE KDE_FULL_SESSION=true XDG_SESSION_TYPE=wayland WAYLAND_DISPLAY=wayland-k QT_QPA_PLATFORM=wayland DISPLAY=:${X:-1}
    unset XAUTHORITY; DBUS_SESSION_BUS_ADDRESS=$(cat "$R/bus"); export DBUS_SESSION_BUS_ADDRESS
}
bg() { local log=$1; shift; setsid "$@" >"$LAB/$log.log" 2>"$LAB/$log.err" & echo $! >>"$R/pids"; }
case $1 in
start)
    rm -rf "$R"; mkdir -p "$LAB"/{config/cube,state,cache}; mkdir -m700 "$R"
    echo '{"endpoint":"http://127.0.0.1:8097/v1","models":{"http://127.0.0.1:8097/v1":"probe"},"allow_cursor":true,"tools":{"ask":false},"ask_before":"never","quiet_secs":2.5,"budget_per_hour":0,"notify":false,"check_updates":false}' >"$LAB/config/cube/config.json"
    setsid env -u DISPLAY -u WAYLAND_DISPLAY XDG_RUNTIME_DIR=$R dbus-daemon --session --print-address=3 --nofork 3>"$R/bus" >/dev/null 2>&1 & echo $! >>"$R/pids"
    sleep 0.5; enter
    bg pw pipewire; sleep 0.5; bg wp wireplumber -p video-only
    bg kwin env -u WAYLAND_DISPLAY -u DISPLAY -u QT_QPA_PLATFORM KWIN_SCREENSHOT_NO_PERMISSION_CHECKS=1 KWIN_WAYLAND_NO_PERMISSION_CHECKS=1 kwin_wayland --virtual --width 1920 --height 1080 --socket wayland-k --xwayland
    sleep 4; bg kcalc kcalc; bg stub python3 "$P/stub.py"; bg focus python3 "$P/focus.py"; sleep 2
    bg cube sh -c "sleep 100000 | exec '$2' ambient"; bg sock python3 "$P/sock.py"; sleep 2; bg pet "$3"; sleep 4 ;;
in) enter; shift; exec "$@" ;;
ask) enter; exec python3 "$P/fi.py" move 1855 1015 click sleep 0.3 move 1856 884 click sleep 0.6 type "$2" sleep 0.2 enter ;;
trials)
    : >"$LAB/enter.log"
    for i in $(seq "$2"); do "$0" ask "message $i"; sleep $((2 + RANDOM % 2)).$((RANDOM % 10)); done
    cat "$LAB"/{enter,focus,sock,stub}.log >"$LAB/all-$3.jsonl"; python3 "$P/report.py" "$LAB/all-$3.jsonl" -v ;;
record) enter; bg rec python3 "$P/rec.py" "$LAB/out.webm"; sleep 3; grep -h 'state' "$LAB/rec.err" ;;
stop) for p in $(cat "$R/pids"); do kill -- -"$p" 2>/dev/null; done ;;
esac
