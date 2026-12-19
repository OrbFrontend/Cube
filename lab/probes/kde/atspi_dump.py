#!/usr/bin/env python3
"""Dump the AT-SPI tree of each running app: node count, interactive count, sample of actionable nodes.
Usage: atspi_dump.py [app-name-substring]   (needs org.a11y.Status IsEnabled=true)"""
import sys, time, gi
gi.require_version("Atspi", "2.0")
from gi.repository import Atspi

INTERACTIVE = {"button", "push button", "toggle button", "check box", "radio button", "menu item", "link", "entry",
               "text", "combo box", "page tab", "list item", "slider", "spin button", "password text", "check menu item"}

def walk(node, depth, out, budget):
    if node is None or len(out) >= budget or depth > 60:
        return
    try:
        role = node.get_role_name(); name = node.get_name() or ""
        st = node.get_state_set()
        vis = st.contains(Atspi.StateType.SHOWING) and st.contains(Atspi.StateType.VISIBLE)
        acts = []
        ai = node.get_action_iface()
        if ai:
            acts = [ai.get_action_name(i) for i in range(ai.get_n_actions())]
        ext = None
        if node.get_component_iface():
            e = node.get_extents(Atspi.CoordType.SCREEN); ext = (e.x, e.y, e.width, e.height)
        out.append((depth, role, name[:50], vis, acts, ext, bool(node.get_editable_text_iface())))
        for i in range(node.get_child_count()):
            walk(node.get_child_at_index(i), depth + 1, out, budget)
    except Exception as ex:
        out.append((depth, "ERR", str(ex)[:60], False, [], None, False))

want = (sys.argv[1] if len(sys.argv) > 1 else "").lower()
desk = Atspi.get_desktop(0)
for i in range(desk.get_child_count()):
    app = desk.get_child_at_index(i)
    if app is None: continue
    name = app.get_name() or "?"
    if want and want not in name.lower(): continue
    t = time.time(); nodes = []; walk(app, 0, nodes, 5000); dt = time.time() - t
    inter = [n for n in nodes if n[3] and (n[1] in INTERACTIVE or n[4])]
    print(f"== {name} pid={app.get_process_id()} nodes={len(nodes)} visible-interactive={len(inter)} walk={dt*1000:.0f}ms")
    for d, role, nm, vis, acts, ext, ed in inter[:12]:
        print(f"   {role:14} {nm!r:40} acts={acts} ext={ext}{' editable' if ed else ''}")
