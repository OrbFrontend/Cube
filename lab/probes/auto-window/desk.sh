#!/bin/bash
# desk.sh NAME: in a private headless session of compositor NAME, open two maximized windows of one
# process and one of another, ask for each in turn, and compare with the window that says it came
# forward (lab 65). Run it in a VM, with auto-window and windows.py beside it.
name=$1; here=$(cd "$(dirname "$0")" && pwd)
if [ -z "$AW_IN" ]; then
  rt=/tmp/aw-$name; rm -rf "$rt"; mkdir -m700 "$rt"
  # sway and labwc need a parent session with a keyboard, or no window is told it is active: AW_PARENT=/run/user/1000/wayland-1
  exec env -i HOME="$HOME" AW_PARENT="$AW_PARENT" PATH="$PATH" LANG=C.UTF-8 AW_IN=1 XDG_RUNTIME_DIR="$rt" LIBGL_ALWAYS_SOFTWARE=1 GSK_RENDERER=cairo \
    timeout -k 3 55 dbus-run-session -- bash "$here/desk.sh" "$name" 2>/dev/null
fi
log=$XDG_RUNTIME_DIR/active; : > "$log"
wl() { export XDG_SESSION_TYPE=wayland GDK_BACKEND=wayland XDG_CURRENT_DESKTOP=$1; }
x11() { export XDG_SESSION_TYPE=x11 GDK_BACKEND=x11 DISPLAY=$1; Xvfb "$1" -screen 0 1280x800x24 >/dev/null 2>&1 & sleep 1; }
nest() { export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman; [ -n "$AW_PARENT" ] && export WLR_BACKENDS=wayland WAYLAND_DISPLAY="$AW_PARENT"; }
case $name in
  kwin) wl KDE; kwin_wayland --virtual --width 1280 --height 800 --socket wayland-aw >"$XDG_RUNTIME_DIR/out" 2>&1 & ;;
  sway) wl sway; nest; echo 'workspace_layout tabbed' > "$XDG_RUNTIME_DIR/c"; sway -c "$XDG_RUNTIME_DIR/c" >"$XDG_RUNTIME_DIR/out" 2>&1 & ;;
  labwc) wl labwc; nest; labwc >"$XDG_RUNTIME_DIR/out" 2>&1 & ;;
  niri|cosmic-comp) wl "$name"; # both need a parent compositor: a headless Sway
    export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman; : > "$XDG_RUNTIME_DIR/c"; sway -c "$XDG_RUNTIME_DIR/c" >/dev/null 2>&1 & sleep 2
    parent=$(ls "$XDG_RUNTIME_DIR" | grep -m1 -E '^wayland-[0-9]+$'); env WAYLAND_DISPLAY="$parent" "$name" >"$XDG_RUNTIME_DIR/out" 2>&1 & ;;
  openbox) x11 :71; openbox >/dev/null 2>&1 & ;;
  xfwm4) x11 :72; xfwm4 >/dev/null 2>&1 & ;;
esac
for _ in $(seq 20); do sleep .3; d=$(ls -t "$XDG_RUNTIME_DIR" | grep -E '^wayland-[a-z0-9]+$' | grep -vx "${parent:-none}" | head -1); [ -n "$d$DISPLAY" ] && break; done
[ -n "$d" ] && export WAYLAND_DISPLAY=$d
[ -z "$d$DISPLAY" ] && { echo "== $name: didn't start"; tail -3 "$XDG_RUNTIME_DIR/out"; exit 1; }
sleep 1
python3 "$here/windows.py" "$log" "Doc A" "Doc B" 2>/dev/null & sleep 2.5
python3 "$here/windows.py" "$log" "Other" 2>/dev/null & sleep 2.5
out="== $name ($("$name" --version 2>/dev/null | head -1))"$'\n'"$(timeout 8 "$here/auto-window" list 2>&1 | tail -6)"$'\n'"$(timeout 5 "$here/auto-window" tops 2>&1 | tail -5)"
for how in raise top; do
  ok=0; n=0
  for want in "Doc A" "Doc B" "Doc A" "Other" "Doc B" "Other" "Doc A" "Doc B"; do
    said=$(timeout 6 "$here/auto-window" $how "$want" 2>/dev/null | tail -1); sleep .4
    got=$(tail -1 "$log" | cut -d' ' -f2-); n=$((n+1)); [ "$got" = "$want" ] && ok=$((ok+1))
    out+=$'\n'"$how $want → ${got:-nothing} [$said]"
    case $said in no*|Could*) break ;; esac
  done
  out+=$'\n'"$how: $ok/$n"
done
echo "$out"
kill $(jobs -p) 2>/dev/null
