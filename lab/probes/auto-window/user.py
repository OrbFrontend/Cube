#!/usr/bin/env python3
"""user.py QMP_SOCKET SSH…: on the host, wait for Cube's first window switch in that VM, then click the
chat with the VM's own mouse, as the user would (lab 65). SSH: the command that reaches the VM."""
import json, socket, subprocess, sys, time

sh = lambda c: subprocess.run([*sys.argv[2:], c], capture_output=True, text=True, stdin=subprocess.DEVNULL, timeout=10).stdout
found = lambda: set(sh("grep -ls switched /tmp/aw-takeover-*/log").split())
before = found()
for _ in range(60):
    if found() - before: break
    time.sleep(0.4)
time.sleep(1)
c = next(c for c in json.loads(sh("~/live/envrun hyprctl clients -j")) if c["title"] == "Team chat")
x, y = c["at"][0] + c["size"][0] / 2, c["at"][1] + c["size"][1] - 12
s = socket.socket(socket.AF_UNIX); s.settimeout(5); s.connect(sys.argv[1]); f = s.makefile("rw"); f.readline()
def cmd(n, **a):
    f.write(json.dumps({"execute": n, "arguments": a}) + "\n"); f.flush(); return f.readline()
cmd("qmp_capabilities")
cmd("input-send-event", events=[{"type": "abs", "data": {"axis": "x", "value": int(x * 32767 / 1279)}}, {"type": "abs", "data": {"axis": "y", "value": int(y * 32767 / 799)}}])
for down in (True, False):
    time.sleep(0.05); cmd("input-send-event", events=[{"type": "btn", "data": {"down": down, "button": "left"}}])
print(f"clicked the chat at {time.time():.1f}")
