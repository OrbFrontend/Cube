#!/bin/bash
# xcmp.sh: per window in the nested KWin, KWin geometry, top level, AX points and a shot (lab 47).
cd ~
since=$(date '+%Y-%m-%d %H:%M:%S')
id=$(./kin.sh gdbus call --session -d org.kde.KWin -o /Scripting -m org.kde.kwin.Scripting.loadScript ~/geom.js csdprobe$$ | tr -dc 0-9)
./kin.sh gdbus call --session -d org.kde.KWin -o /Scripting/Script$id -m org.kde.kwin.Script.run >/dev/null; sleep 1
(grep CSDPROBE /tmp/kwin.log; journalctl --user --since "$since" -o cat | grep CSDPROBE) | sed 's/.*CSDPROBE //'
for p in $(./kin.sh ./cube-csd windows 2>/dev/null | awk '{print $3}'); do
  echo "--- pid $p $(ps -o args= -p $p | cut -c1-60)"
  ./kin.sh ./cube-csd windows 2>/dev/null | grep "pid *$p "
  ./kin.sh ./cube-csd ax dump --pid $p --json --depth 1 2>/dev/null | python3 -I -c "
import json,sys
for c in json.load(sys.stdin)['root']['children']: print('  top', c.get('frame'))"
  ./kin.sh ./cube-csd ax dump --pid $p 2>/dev/null | grep -E '"(Target|Back|Reload)"' | head -2
  ./kin.sh ./cube-csd shot --pid $p /tmp/$1-$p.png 2>&1 | grep -o "window 1.*@[0-9,]* [0-9x]*"
done
