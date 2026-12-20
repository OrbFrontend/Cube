#!/bin/bash
# gn.sh: on GNOME, does any AT-SPI node get an on-screen frame? (lab 47)
cd ~
./envrun gnome-calculator >/dev/null 2>&1 & sleep 5
pid=$(pgrep -n -x gnome-calculato)
echo "pid $pid"
./envrun ./cube-csd ax dump --pid $pid --json 2>/dev/null | python3 -I -c "
import json,sys
n=0; f=0
def w(x):
    global n,f
    n+=1; f+= x.get('frame') is not None
    for c in x.get('children',[]): w(c)
w(json.load(sys.stdin)['root']); print(n,'nodes', f,'with a frame')"
./envrun ./cube-csd ax dump --pid $pid 2>/dev/null | head -3
kill $pid
