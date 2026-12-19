# Lab 25: how far is the front Firefox page scrolled? Prints the top (screen y)
# of the tallest node that is taller than its document's viewport.
# Reads extents only; never GetActions (lab 16).
import gi, sys
gi.require_version('Atspi', '2.0')
from gi.repository import Atspi
SC = Atspi.CoordType.SCREEN
pid = int(sys.argv[1])
desk = Atspi.get_desktop(0)
app = [a for a in (desk.get_child_at_index(i) for i in range(desk.get_child_count())) if a and a.get_process_id() == pid][0]
best = None
def walk(n, doc_h, depth):
    global best
    try:
        role = n.get_role_name()
        e = n.get_extents(SC)
        showing = n.get_state_set().contains(Atspi.StateType.SHOWING)
    except Exception:
        return
    if role == 'document web':
        if not showing:
            return
        doc_h = e.height
    elif doc_h and e.height > doc_h + 50 and (best is None or e.height > best[1]):
        best = (e.y, e.height)
    if depth > 14:
        return
    for i in range(n.get_child_count()):
        c = n.get_child_at_index(i)
        if c:
            walk(c, doc_h, depth + 1)
walk(app.get_child_at_index(0), None, 0)
print(best[0] if best else 'none')
