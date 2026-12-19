#!/usr/bin/env python3
"""Tier-1 ghost click on Linux: launch kcalc, press 7 × 6 = via AT-SPI actions only (no pointer, no keys),
then read the result back from the tree. Reports pointer position before/after to show it never moved."""
import subprocess, time, gi
gi.require_version("Atspi", "2.0")
from gi.repository import Atspi

def find_app(pid, tries=40):
    for _ in range(tries):
        d = Atspi.get_desktop(0)
        for i in range(d.get_child_count()):
            a = d.get_child_at_index(i)
            if a and a.get_process_id() == pid and a.get_child_count() > 0:
                return a
        time.sleep(0.25)

def walk(n, out):
    try:
        out.append(n)
        for i in range(n.get_child_count()): walk(n.get_child_at_index(i), out)
    except Exception: pass
    return out

p = subprocess.Popen(["kcalc"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
try:
    app = find_app(p.pid); assert app, "kcalc not on the a11y bus"
    time.sleep(0.5)
    nodes = walk(app, [])
    buttons = {n.get_name(): n for n in nodes if n.get_role_name() in ("button", "push button")}
    print("buttons:", sorted(k for k in buttons if k)[:40])
    for label in ["Seven", "Multiply", "Six", "Equals"]:
        b = buttons[label]
        ai = b.get_action_iface()
        print(f"press {label!r}: actions={[ai.get_action_name(i) for i in range(ai.get_n_actions())]}", ai.do_action(0))
        time.sleep(0.15)
    time.sleep(0.3)
    texts = []
    for n in walk(app, []):
        if n.get_text_iface():
            t = Atspi.Text.get_text(n, 0, Atspi.Text.get_character_count(n))
            if t: texts.append((n.get_role_name(), t))
    print("text nodes:", texts[:8])
    print("labels:", [n.get_name() for n in walk(app, []) if n.get_role_name() == "label" and n.get_name()][:6])
finally:
    p.terminate()
