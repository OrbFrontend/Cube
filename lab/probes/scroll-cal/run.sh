#!/bin/bash
# Lab 25: run from Konsole ("six" is whatever `cube scroll` does now;
# one/discrete were the temporary CUBE_SCROLL variants, since removed) with a long page in Firefox in front, scrolled
# somewhere in the middle. For each method sends +100, then -100, and prints
# where the page is 0.3 s, 1.5 s and 4 s later (positive moved = scrolled down).
cd "$(dirname "$0")/../../.."
PID=$(pgrep -o firefox)
OFF="python3 -I lab/probes/scroll-cal/offset.py $PID"
for method in ${@:-six}; do
  for dy in ${DYS:-50 -50 100 -100 200 -200 400 -400 800 -800}; do
    a=$($OFF)
    if [ $method = six ]; then target/debug/cube scroll --pid $PID 500 500 $dy 2>/dev/null
    else CUBE_SCROLL=$method target/debug/cube scroll --pid $PID 500 500 $dy 2>/dev/null; fi
    sleep 0.3; b=$($OFF); sleep 1.2; c=$($OFF); sleep 2.5; d=$($OFF)
    echo "$method dy=$dy: top $a; moved $((a - b)) at 0.3s, $((a - c)) at 1.5s, $((a - d)) at 4s"
  done
done | tee -a lab/probes/scroll-cal/result.txt
