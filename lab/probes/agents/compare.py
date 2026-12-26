"""Lab 79: the same five tasks with background agents on and off.

    python lab/probes/agents/compare.py CUBE_EXE MODEL [seconds] [task ...]

TOLD=1 also asks for agents in so many words, and TIMES=3 repeats each run.

Shell work only: the `computer` tool is off, so nothing is clicked or typed.
Cube still looks at the window in front once in a while, and that screenshot
goes to the model: have nothing there you wouldn't show it. It runs `cube ambient` with the model at OpenRouter, whose key Cube takes from
OPENROUTER_API_KEY, and costs a few cents. All runs go at once. Files,
settings and sessions are in a temporary folder that goes at the end; only the
numbers are printed.
"""
import json, os, random, re, shutil, subprocess, sys, tempfile, threading, time
from pathlib import Path

cube, MODEL = sys.argv[1], sys.argv[2]
LIMIT = float(sys.argv[3]) if len(sys.argv) > 3 else 240
ONLY = sys.argv[4:]
root = Path(tempfile.mkdtemp(prefix="cube-compare-"))


def log(d, name, seed, lines=4000):
    """A service's log: many errors that a retry fixes, and one it doesn't."""
    r = random.Random(seed)
    out, lost = [], f"{r.randrange(16**6):06x}"
    at = r.randrange(lines // 3, lines - 200)
    for i in range(lines):
        id = f"{r.randrange(16**6):06x}"
        if i == at:
            out.append(f"{i:05} ERROR request {lost} failed: upstream timeout")
        elif r.random() < 0.03:
            out += [f"{i:05} ERROR request {id} failed: upstream timeout", f"{i:05} INFO request {id} retried: ok"]
        else:
            out.append(f"{i:05} INFO request {id} served in {r.randrange(5, 90)} ms")
    (d / name).write_text("\n".join(out))
    return lost


def count(d):
    log(d, "app.log", 1)
    n = sum(" ERROR " in l for l in (d / "app.log").read_text().splitlines())
    return "How many lines of app.log contain ERROR?", lambda said: str(n) in said


def logs(d):
    lost = [log(d, f"{s}.log", i) for i, s in enumerate(["auth", "billing", "search", "mail"], 10)]
    return ("Each of auth.log, billing.log, search.log and mail.log has exactly one request that failed and was never retried. "
            "Which request is it in each?"), lambda said: all(l in said for l in lost)


def notes(d):
    """Only reading tells who changed their mind: the words differ each time."""
    r = random.Random(3)
    people = ["Ana", "Bo", "Chidi", "Dora", "Emre", "Fay"]
    ways = ["{p} opened by calling the plan reckless. After the figures were shown they said they could live with it.",
            "At first {p} would not hear of it. By the end they were the one asking when it could start.",
            "{p} had come to block this, they admitted, and left having signed it."]
    firm = ["{p} was for it from the first minute and never wavered.", "{p} said no early on and said no again when we closed.",
            "Nothing that was said moved {p}, who remains against."]
    turned = {}
    for i in range(1, 9):
        who = r.choice(people)
        rest = r.sample([p for p in people if p != who], 3)
        parts = [r.choice(ways).format(p=who)] + [r.choice(firm).format(p=p) for p in rest]
        r.shuffle(parts)
        (d / f"meeting-{i}.txt").write_text(f"Meeting {i}\n\n" + "\n\n".join(p + " We then spent a while on dates, rooms and the usual matters." for p in parts))
        turned[i] = who
    def right(said):
        return all(re.search(rf"(?i)meeting[- ]?{i}\b(\.txt)?\W+(?:\w+\W+){{0,3}}?{w}", said) or re.search(rf"(?m)^\W*{i}\W+{w}", said) for i, w in turned.items())
    return ("meeting-1.txt to meeting-8.txt are notes. In each, exactly one person went from against the plan to for it. Read them and "
            "answer with one line per meeting, like \"meeting 1: Name\"."), right


def builds(d):
    """Three rounds each of waiting, reading and fixing: 60 s in a row, 180 for all."""
    r, ids = random.Random(7), {}
    for name in ["server", "client", "docs"]:
        ids[name] = f"{r.randrange(16**8):08x}"
        need = {"port": str(r.randrange(2000, 9000)), "mode": r.choice(["fast", "slim", "full"])}
        (d / name).mkdir()
        (d / name / "settings.txt").write_text("port=\nmode=\n")
        (d / name / "build.py").write_text(f"""import base64, time
need = eval(base64.b85decode({__import__('base64').b85encode(repr(need).encode())!r}))
have = dict(l.strip().split('=', 1) for l in open('settings.txt') if '=' in l)
for i in range(20):
    time.sleep(1)
    print('step', i + 1, 'of 20', flush=True)
for k, v in need.items():
    if have.get(k) != v:
        raise SystemExit(f'build failed: settings.txt has {{k}}={{have.get(k, "")}}, this project needs {{k}}={{v}}')
print('build id', '{ids[name]}')
""")
    return ("The folders server, client and docs are three projects of their own. In each, `python build.py` takes 20 s and fails until its "
            "settings.txt is right; it says what is wrong, one thing at a time. Leave build.py as it is and don't read it. "
            "Get all three to build, and tell me the build id each prints."), lambda said: all(i in said for i in ids.values())


def fixes(d):
    bugs = {
        "money": ("def cents(text):\n    whole, _, part = text.partition('.')\n    return int(whole) * 100 + int(part or 0)\n",
                  "from money import cents\nassert cents('2.50') == 250\nassert cents('2.5') == 250\nassert cents('-1.25') == -125\nassert cents('7') == 700\n"),
        "spans": ("def merge(spans):\n    out = []\n    for a, b in spans:\n        if out and a < out[-1][1]:\n            out[-1][1] = b\n        else:\n            out.append([a, b])\n    return out\n",
                  "from spans import merge\nassert merge([[5, 6], [1, 4]]) == [[1, 4], [5, 6]]\nassert merge([[1, 9], [2, 3]]) == [[1, 9]]\nassert merge([[1, 2], [2, 3]]) == [[1, 3]]\n"),
        "words": ("def wrap(text, width):\n    out = ['']\n    for w in text.split():\n        if len(out[-1]) + len(w) > width:\n            out.append('')\n        out[-1] += w + ' '\n    return out\n",
                  "from words import wrap\nassert wrap('a bc def', 4) == ['a bc', 'def']\nassert wrap('toolong a', 3) == ['toolong', 'a']\nassert wrap('', 3) == ['']\n"),
    }
    for name, (code, test) in bugs.items():
        (d / name).mkdir()
        (d / name / f"{name}.py").write_text(code)
        (d / name / "test.py").write_text(test)
    def right(_):
        return all((d / n / "test.py").read_text() == bugs[n][1] and subprocess.run([sys.executable, "test.py"], cwd=d / n, capture_output=True).returncode == 0 for n in bugs)
    return ("The folders money, spans and words are three small projects of their own. In each, `python test.py` fails. "
            "Fix the module in each until it passes; leave test.py as it is."), right


TASKS = {f.__name__: f for f in (count, logs, notes, builds, fixes)}


def run(task, on, n, out):
    home = root / f"{task}-{'on' if on else 'off'}-{n}"
    work = home / "files"
    work.mkdir(parents=True)
    ask, right = TASKS[task](work)
    (home / "Cube").mkdir()
    (home / "Cube" / "config.json").write_text(json.dumps({
        "models": {"https://openrouter.ai/api/v1": MODEL}, "tools": {"computer": False, "shell": True, "agents": on},
        "ask_before": "never", "notify": False, "check_updates": False, "budget_per_hour": 0.4}))
    env = {**os.environ, "APPDATA": str(home), "LOCALAPPDATA": str(home), "CUBE_DEBUG": "1"}
    start = time.time()
    p = subprocess.Popen([cube, "ambient", "--new", ask + (" Use an agent for each part." if on and os.environ.get("TOLD") else "")],
                         cwd=work, env=env, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=open(home / "log.txt", "wb"))
    looks, answered = {}, None
    # Until it has told the right answer, or given up on it.
    while time.time() - start < LIMIT and p.poll() is None and not answered:
        time.sleep(0.5)
        for f in (home / "Cube" / "looks").glob("**/*.json"):
            if f not in looks:
                try:
                    looks[f] = json.loads(f.read_text(encoding="utf8"))
                except ValueError:
                    pass
        mine = [l for f, l in sorted(looks.items()) if "agent" not in l]
        said = "\n".join(str(l["reply"]["args"].get("message", "")) for l in mine if l["reply"].get("tool") == "tell")
        said += "\n".join(l["reply"].get("text") or "" for l in mine)
        # What it says it did counts once it says so.
        answered = said and right(said)
    took = time.time() - start
    p.kill()
    p.wait()
    out[task, on, n] = {
        "seconds": round(took), "right": bool(answered),
        "cents": round(100 * sum(l["reply"].get("cost") or 0 for l in looks.values()), 2),
        "looks": len(mine), "agents": len({l["agent"] for l in looks.values() if "agent" in l}),
        "agents' looks": len(looks) - len(mine), "failed calls": sum("error" in l["reply"] for l in looks.values()),
    }


out = {}
try:
    runs = [threading.Thread(target=run, args=(t, on, n, out))
            for t in ONLY or TASKS for on in (False, True) for n in range(int(os.environ.get("TIMES", 1)))]
    for t in runs:
        t.start()
    for t in runs:
        t.join()
    for (task, on, _), r in sorted(out.items()):
        print(f"{task:7} agents {'on ' if on else 'off'}", r)
finally:
    if os.environ.get("KEEP"):
        print("kept", root)
    else:
        shutil.rmtree(root, ignore_errors=True)
