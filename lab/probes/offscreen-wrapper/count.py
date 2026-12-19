import sys, gi
gi.require_version('Atspi','2.0')
from gi.repository import Atspi
pid=int(sys.argv[1]); LOOK=int(sys.argv[2]) if len(sys.argv)>2 else 2
desk=Atspi.get_desktop(0)
app=next(desk.get_child_at_index(i) for i in range(desk.get_child_count()) if desk.get_child_at_index(i) and desk.get_child_at_index(i).get_process_id()==pid)
c={'under showing parent':0,'gap1 parent':0,'gap2 parent':0}
def walk(e,d,gap):
    c[['under showing parent','gap1 parent','gap2 parent'][gap]]+=1
    s=e.get_state_set(); sh=s.contains(Atspi.StateType.SHOWING); vi=s.contains(Atspi.StateType.VISIBLE)
    if d>=1 and not sh:
        if not vi or gap>=LOOK: return
        gap+=1
    else: gap=0
    for i in range(e.get_child_count()):
        k=e.get_child_at_index(i)
        if k: walk(k,d+1,gap)
walk(app,0,0); print(c)
