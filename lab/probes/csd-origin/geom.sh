#!/bin/sh
# Run geom.js once in KWin and print its lines from the journal (lab 47).
here=$(cd "$(dirname "$0")" && pwd)
name=csdprobe$$
since=$(date '+%Y-%m-%d %H:%M:%S')
id=$(gdbus call --session -d org.kde.KWin -o /Scripting -m org.kde.kwin.Scripting.loadScript "$here/geom.js" "$name" | tr -dc 0-9)
gdbus call --session -d org.kde.KWin -o /Scripting/Script$id -m org.kde.kwin.Script.run >/dev/null
sleep 0.5
gdbus call --session -d org.kde.KWin -o /Scripting -m org.kde.kwin.Scripting.unloadScript "$name" >/dev/null
journalctl --user --since "$since" -o cat | grep CSDPROBE | sed 's/.*CSDPROBE //'
