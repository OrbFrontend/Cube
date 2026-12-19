#!/bin/bash
# Lab 26: run from Konsole. Opens a test field in the browser (chrome by
# default, or: run.sh firefox) and types into it with `cube type`, then reads
# back what the field got (AT-SPI). Don't touch the keyboard or mouse (~20 s).
# (The first round compared methods with a CUBE_TYPE switch, since removed:
# sym/slow/code/paste, results in lab 26.)
cd "$(dirname "$0")/../../.."
APP=${1:-chrome}
ASCII='I want $20 (twenty/USD). Here'"'"'s: 1) Strong, 2) Early-mover. 3) a_b "q" <x> ~`|\ {k}; ok? DONE.'
WIDE='Strong — fine'
case $APP in
  chrome) BIN=google-chrome; PID=$(pgrep -o -x chrome) ;;
  firefox) BIN=firefox; PID=$(pgrep -o -x firefox) ;;
esac
CUBE=target/debug/cube
FIELD="python3 -I lab/probes/type-cal/field.py $PID"
$BIN 'data:text/html,<title>type-cal</title><textarea autofocus style="width:90%;height:8em"></textarea>' >/dev/null 2>&1 &
echo "Waiting 6 s: click into the new tab's text box, then let go."
sleep 6
clear_field() { $CUBE front --pid $PID 2>/dev/null; sleep 0.5; $CUBE key --pid $PID ctrl+a 2>/dev/null; $CUBE key --pid $PID delete 2>/dev/null; sleep 0.3; }
{
for run in 1 2 3; do
  clear_field
  $CUBE type --pid $PID "$ASCII" 2>/dev/null; sleep 1
  got=$($FIELD)
  if [ "$got" = "$ASCII" ]; then echo "$APP keycodes #$run: exact"; else echo "$APP keycodes #$run: got  $got"; fi
done
clear_field
err=$($CUBE type --pid $PID "$WIDE" 2>&1 >/dev/null | tail -1); sleep 1
echo "$APP em dash: field '$($FIELD)', cube said: $err"
} | tee -a lab/probes/type-cal/result.txt
