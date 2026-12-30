#!/usr/bin/env python3
"""Lab 93: when would a stall alarm have rung in the saved sessions?

Reads the times and kinds in history.jsonl, and looks for `sleep` in commands.
Prints counts only, never what a session says.

  python3 lab/probes/stall/replay.py [sessions folder]
"""
import glob, json, os, re, sys

ROOT = sys.argv[1] if len(sys.argv) > 1 else os.path.expanduser("~/.config/cube/sessions")
SLEEP = re.compile(r'(?:^|[;&|\n("]|\bdo\b|\bthen\b)\s*sleep\s+(\d+(?:\.\d+)?)([smh]?)\b')
LOOP = re.compile(r"\b(?:for|while|until)\b")


def asleep(cmd, took, how):
    """Seconds of a command that count as waiting."""
    if how == "any command of 10 s":
        return took if took >= 10 else 0
    if how == "sleep, loops whole" and LOOP.search(cmd) and re.search(r"\bsleep\b", cmd):
        return took
    return min(took, sum(float(n) * {"": 1, "s": 1, "m": 60, "h": 3600}[u] for n, u in SLEEP.findall(cmd)))


def entries(path, main):
    out = []
    for line in open(path, errors="replace"):
        try:
            e = json.loads(line)
        except ValueError:
            continue
        # The main log repeats what agents did.
        if not (main and e.get("agent")):
            out.append(e)
    return out


def rings(log, limit, how):
    """When it rings: `limit` s waited since the last change to a file, then at twice that, and so on."""
    out, waited, at, before = [], 0, limit, None
    for e in log:
        now = e["at"] / 1000
        if e["kind"] in ("edit", "user", "idle", "pause", "ask"):
            waited, at = 0, limit
        elif e["kind"] == "shell" and before is not None:
            # A short command is in `text`, a longer one whole in `more`.
            cmd = e["more"] if isinstance(e.get("more"), str) else e["text"]
            waits = asleep(cmd, now - before, how)
            while waited + waits >= at:
                out.append(before + at - waited)
                at *= 2
            waited += waits
        before = now
    return out


for name, pattern in (("agents", "*/agents/[0-9]*/history.jsonl"), ("main", "*/history.jsonl")):
    logs = [log for f in sorted(glob.glob(os.path.join(ROOT, pattern))) if (log := entries(f, name == "main"))]
    print(f"{name}: {len(logs)} runs, {sum(e['kind'] == 'shell' for log in logs for e in log)} shell entries")
    for how in ("sleep", "sleep, loops whole", "any command of 10 s"):
        for minutes in (2, 3, 4, 5, 10):
            rung = [r for log in logs if (r := rings(log, minutes * 60, how))]
            print(f"  {how:20} {minutes:2} min: {len(rung):2} runs, {sum(map(len, rung)):2} rings")
