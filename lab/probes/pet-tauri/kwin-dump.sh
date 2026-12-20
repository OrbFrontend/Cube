#!/bin/sh
# Run kwin-dump.js once and print its lines from the journal.
here=$(cd "$(dirname "$0")" && pwd)
name=petprobe$$
since=$(date '+%Y-%m-%d %H:%M:%S')
id=$(gdbus call --session -d org.kde.KWin -o /Scripting -m org.kde.kwin.Scripting.loadScript "$here/kwin-dump.js" "$name" | tr -dc 0-9)
gdbus call --session -d org.kde.KWin -o /Scripting/Script$id -m org.kde.kwin.Script.run >/dev/null
sleep 0.5
gdbus call --session -d org.kde.KWin -o /Scripting -m org.kde.kwin.Scripting.unloadScript "$name" >/dev/null
journalctl --user --since "$since" -o cat | grep PETPROBE | sed 's/.*PETPROBE //'
