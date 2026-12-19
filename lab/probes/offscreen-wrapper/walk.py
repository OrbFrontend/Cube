import sys, gi
gi.require_version('Atspi','2.0')
from gi.repository import Atspi
pid=int(sys.argv[1]); rule=sys.argv[2]
desk=Atspi.get_desktop(0)
app=next(desk.get_child_at_index(i) for i in range(desk.get_child_count()) if desk.get_child_at_index(i) and desk.get_child_at_index(i).get_process_id()==pid)
n=0; hits=[]
def walk(e,d):
    global n; n+=1
    s=e.get_state_set(); sh=s.contains(Atspi.StateType.SHOWING); vi=s.contains(Atspi.StateType.VISIBLE)
    r=e.get_role_name()
    if sh and r in ('entry','text','password text') or (sh and s.contains(Atspi.StateType.EDITABLE) and r!='document web'):
        hits.append((r,e.get_name()))
    if d>=1 and not sh and (rule=='old' or not vi): return
    for i in range(e.get_child_count()):
        c=e.get_child_at_index(i)
        if c: walk(c,d+1)
walk(app,0); print(rule, 'nodes',n,'editable showing:',hits[:6])
