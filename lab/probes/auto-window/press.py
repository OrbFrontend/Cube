#!/usr/bin/env python3
"""press.py QMP_SOCKET SECS: on the host, tap Shift on the VM's own keyboard after SECS (lab 65)."""
import json, socket, sys, time

time.sleep(float(sys.argv[2]))
s = socket.socket(socket.AF_UNIX); s.settimeout(5); s.connect(sys.argv[1]); f = s.makefile("rw"); f.readline()
def cmd(n, **a):
    f.write(json.dumps({"execute": n, "arguments": a}) + "\n"); f.flush(); return f.readline()
cmd("qmp_capabilities")
for down in (True, False):
    cmd("input-send-event", events=[{"type": "key", "data": {"down": down, "key": {"type": "qcode", "data": "shift"}}}]); time.sleep(0.05)
print(f"pressed Shift at {time.time():.1f}")
