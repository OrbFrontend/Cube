# Lab 26: print the text of the focused editable field of process PID (AT-SPI).
import sys, collections, gi
gi.require_version('Atspi', '2.0')
from gi.repository import Atspi
pid = int(sys.argv[1])
d = Atspi.get_desktop(0)
for i in range(d.get_child_count()):
    a = d.get_child_at_index(i)
    if not a or a.get_process_id() != pid:
        continue
    q = collections.deque([a]); n = 0
    while q and n < 30000:
        e = q.popleft(); n += 1
        try:
            ss = e.get_state_set()
            if ss.contains(Atspi.StateType.FOCUSED) and ss.contains(Atspi.StateType.EDITABLE):
                print(Atspi.Text.get_text(e, 0, Atspi.Text.get_character_count(e)))
                sys.exit(0)
            q.extend(c for c in (e.get_child_at_index(j) for j in range(min(e.get_child_count(), 300))) if c)
        except Exception:
            pass
print('<no focused field>')
