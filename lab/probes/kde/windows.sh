#!/usr/bin/env bash
# Load windows.js into KWin, run it, read its output back from the user journal, unload it.
set -euo pipefail
js="$(cd "$(dirname "$0")" && pwd)/windows.js"
name="cubeprobe-$$"
since="$(date '+%Y-%m-%d %H:%M:%S')"
id=$(gdbus call --session -d org.kde.KWin -o /Scripting -m org.kde.kwin.Scripting.loadScript "$js" "$name" | grep -oE '[0-9]+')
gdbus call --session -d org.kde.KWin -o /Scripting/Script$id -m org.kde.kwin.Script.run >/dev/null
sleep 0.3
gdbus call --session -d org.kde.KWin -o /Scripting -m org.kde.kwin.Scripting.unloadScript "$name" >/dev/null
journalctl --user --since "$since" -o cat 2>/dev/null | grep -o 'CUBEPROBE .*' | tail -1 | cut -d' ' -f2-
