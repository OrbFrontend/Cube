#!/usr/bin/env python3
"""Generic front window: the AT-SPI frame/window/dialog whose state set has ACTIVE.
Prints app, pid, the frame's extents (window-relative on Wayland), and the cost of the scan."""
import time, gi
gi.require_version("Atspi", "2.0")
from gi.repository import Atspi
desk = Atspi.get_desktop(0)
t = time.time(); found = []
for i in range(desk.get_child_count()):
    app = desk.get_child_at_index(i)
    if app is None: continue
    try: n = app.get_child_count()
    except Exception: continue
    for j in range(min(n, 50)):
        w = app.get_child_at_index(j)
        if w is None: continue
        try:
            if w.get_state_set().contains(Atspi.StateType.ACTIVE):
                e = w.get_extents(Atspi.CoordType.SCREEN); ew = w.get_extents(Atspi.CoordType.WINDOW)
                found.append((app.get_name(), app.get_process_id(), w.get_role_name(), w.get_name(), (e.x, e.y, e.width, e.height), (ew.x, ew.y)))
        except Exception as ex:
            pass
print(f"scan {desk.get_child_count()} apps in {(time.time()-t)*1000:.0f} ms")
for f in found: print("ACTIVE", f)
