#!/bin/sh
# One XWayland run: env passed through; prints KWin's view of the active
# window before and during, the pet's X props, and the probe's own log.
here=$(cd "$(dirname "$0")" && pwd)
log=$(mktemp)
echo "-- before: $($here/kwin-dump.sh | grep -o '"caption":"[^"]*"')"
GDK_BACKEND=x11 timeout 6 "$here/target/debug/pet-tauri" >"$log" 2>&1 &
sleep 3
echo "-- during:"; "$here/kwin-dump.sh"
id=$(xdotool search --name '^pet probe$' 2>/dev/null | head -1)
[ -n "$id" ] && xprop -id "$id" _NET_WM_WINDOW_TYPE _NET_WM_STATE _NET_WM_USER_TIME | sed 's/^/   /'
wait
grep -E '^gtk:|^event: focused' "$log" | sed 's/^/   /'
rm -f "$log"
