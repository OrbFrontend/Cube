#!/bin/sh
# Hand test (lab 43): the pet sits bottom-right for 40 s as a dock window that
# never takes focus. Blue = clickable, red = click-through (flips every 4 s).
# Click the blue cube, the red cube, and the transparent corner around it,
# then read the log: "page click" lines, and whether focus moved.
here=$(cd "$(dirname "$0")" && pwd)
GDK_BACKEND=x11 PET_HINT=dock PET_NOMAP=1 PET_SHAPE=1 PET_CLICKTHROUGH=1 \
    timeout 40 "$here/target/debug/pet-tauri" | grep -vE '^t=|moved to'
