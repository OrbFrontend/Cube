#!/bin/bash
# Lab 27 (#6): type characters the layout lacks into a busy X11 reader.
# Private Xvfb :77, its own XDG_RUNTIME_DIR, no session bus (lab 15 finding 3).
#   lab/probes/x11/spare.sh [DELAYS...]     e.g. 0 5 20 50
cd "$(dirname "$0")" || exit 1
CUBE=$(realpath ../../../target/debug/cube)
RUN=$(mktemp -d); chmod 700 "$RUN"
Xvfb :77 -noreset -nolisten tcp -screen 0 1280x800x24 >/dev/null 2>&1 & XPID=$!
trap 'kill $XPID 2>/dev/null; rm -rf "$RUN"' EXIT
sleep 1
E="env -i HOME=$HOME PATH=/usr/bin:/bin DISPLAY=:77 XDG_RUNTIME_DIR=$RUN"
echo "free keycodes before: $($E xmodmap -pke | grep -cE '^keycode +[0-9]+ =\s*$')"
TEXT=${TEXT:-"héllo wörld çàü ñ € 中文 ok"}
for d in ${@:-0 5 20 50}; do
  for run in 1 2 3; do
    $E target/release/reader "$d" > "$RUN/out" & RP=$!
    sleep 0.5
    $E "$CUBE" type --pid $RP "$TEXT" 2>"$RUN/err" || cat "$RUN/err"
    wait $RP
    echo "delay ${d} ms, run $run: $(grep '^read' "$RUN/out") $(grep '^modifiers' "$RUN/out")"
  done
done
free() { $E xmodmap -pke | grep -cE '^keycode +[0-9]+ =\s*$'; }
echo "lent: $($E xprop -root _CUBE_LENT_KEYCODES | cut -d= -f2) · free keycodes: $(free)"
# The same text again in new processes lends the same keycodes again.
for run in 1 2; do
  $E target/release/reader 0 > "$RUN/out" & RP=$!; sleep 0.5
  $E "$CUBE" type --pid $RP "$TEXT" 2>/dev/null; wait $RP
done
echo "after 2 more runs · free keycodes: $(free)"
# #7: a modifier the person still holds when Cube types.
if [ -z "$SKIP_HELD" ]; then
  $E target/release/reader 0 > "$RUN/out" & RP=$!; sleep 0.5
  $E xdotool keydown ctrl; $E "$CUBE" type --pid $RP "abc" 2>&1 | grep -v route; $E xdotool keyup ctrl; wait $RP
  echo "Ctrl held throughout: $(grep '^read' "$RUN/out") $(grep '^modifiers' "$RUN/out")"
  $E target/release/reader 0 > "$RUN/out" & RP=$!; sleep 0.5
  $E xdotool keydown ctrl; (sleep 0.5; $E xdotool keyup ctrl) & $E "$CUBE" type --pid $RP "abc" 2>&1 | grep -v route; wait $RP
  echo "Ctrl released after 0.5 s: $(grep '^read' "$RUN/out") $(grep '^modifiers' "$RUN/out")"
fi
