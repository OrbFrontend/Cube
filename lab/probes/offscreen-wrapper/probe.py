import sys, gi
gi.require_version('Atspi','2.0')
from gi.repository import Atspi
pid=int(sys.argv[1]); path=[int(x) for x in sys.argv[2].split('.')]; depth=int(sys.argv[3])
desk=Atspi.get_desktop(0)
app=next(desk.get_child_at_index(i) for i in range(desk.get_child_count()) if desk.get_child_at_index(i) and desk.get_child_at_index(i).get_process_id()==pid)
el=app
for i in path: el=el.get_child_at_index(i)
def st(e):
    s=e.get_state_set(); return ','.join(n for n in ('showing','visible','focused','defunct') if s.contains(getattr(Atspi.StateType,n.upper())))
def walk(e,d,ind):
    try: ext=e.get_extents(Atspi.CoordType.WINDOW); ex=f"{ext.x},{ext.y} {ext.width}x{ext.height}"
    except Exception as x: ex='?'
    print('  '*ind+f"{e.get_role_name()} {e.get_name()!r} [{st(e)}] @{ex} kids={e.get_child_count()}")
    if d>0:
        for i in range(min(e.get_child_count(),12)): walk(e.get_child_at_index(i),d-1,ind+1)
walk(el,depth,0)
