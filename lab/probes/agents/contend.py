"""Lab 79: two agents on one computer, sharing it batch by batch or in turns.

    python lab/probes/agents/contend.py CUBE_EXE [lines] [seconds per reply]

Two `cube agent` runs each write a few lines into a window of their own
(Notepad and WordPad here), one line per turn, against a scripted model on
this machine: it costs nothing and always answers after the same time. First
both at once (what the lock per batch gives), then one after the other (the
lock held for a whole run). A turn is wasted when its screenshot shows the
other agent's window, or its batch was refused or stopped.

Windows only. It takes the desktop for about a minute: hands off meanwhile.
Settings go in a temporary folder, and only apps started here are closed.
"""
import json, os, re, subprocess, sys, tempfile, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

cube = sys.argv[1]
LINES = int(sys.argv[2]) if len(sys.argv) > 2 else 3
THINK = float(sys.argv[3]) if len(sys.argv) > 3 else 2.0
APPS = {"alpha": "notepad", "beta": "wordpad"}
EXES = [r"C:\Windows\System32\notepad.exe", r"C:\Program Files\Windows NT\Accessories\wordpad.exe"]
runs = {}


def texts(messages):
    for m in messages:
        c = m.get("content")
        if isinstance(c, str):
            yield c
        for p in c if isinstance(c, list) else []:
            if p.get("type") == "text":
                yield p["text"]


def reply(body):
    said = list(texts(body["messages"]))
    who = next(w for w in APPS if any(f"agent-{w}" in t for t in said))
    r = runs[who]
    r["turns"] += 1
    r["sent"] += len(json.dumps(body))
    now = "\n".join(texts(body["messages"][-1:]))
    r["last"] = now
    r["results"] += [" ".join(str(m["content"]).split())[:300] for m in body["messages"] if m["role"] == "tool"][-1:]
    shown = re.search(r"In front: (.*)", now)
    mine = bool(shown) and APPS[who] in shown.group(1).lower()
    look = re.findall(r"[Ll]ook (\d+)", now)
    r["log"].append((round(time.time() - r["start"], 1), shown.group(1)[:16] if shown else None))
    if re.search(r"another Cube|changed since|not done|stopped", now, re.I) and r["turns"] > 1:
        r["refused"] += 1
    if not mine:
        r["foreign"] += r["turns"] > 1
        return "computer", {"note": "open my window", "steps": [{"action": "open_app", "text": APPS[who], "effect": "none"}]}
    if r["typed"] < LINES:
        r["typed"] += 1
        return "computer", {"note": "write a line", "steps": [{"action": "type_text", "text": f"{who} {r['typed']}\n", "effect": "none"}]}
    return "done", {"success": False, "summary": "wrote the lines", "evidence": [{"look": int(look[-1]) if look else 1, "shows": "the lines"}]}


class Model(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def send(self, v):
        b = json.dumps(v).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(b)))
        try:
            self.end_headers()
            self.wfile.write(b)
        except ConnectionError:
            pass  # the run was stopped

    def do_GET(self):
        self.send({"data": [{"id": "scripted"}]})

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        name, args = reply(body)
        time.sleep(THINK)
        self.send({"choices": [{"message": {"tool_calls": [{"id": "c", "type": "function", "function": {"name": name, "arguments": json.dumps(args)}}]}, "finish_reason": "tool_calls"}], "usage": {"prompt_tokens": 1, "completion_tokens": 1}})


def start(who, env):
    runs[who] = {"turns": 0, "typed": 0, "foreign": 0, "refused": 0, "sent": 0, "start": time.time(), "log": [], "last": "", "results": []}
    out = open(os.path.join(env["APPDATA"], f"{who}.txt"), "ab")
    return subprocess.Popen([cube, "agent", "--approve", "none", "--steps", "40", f"agent-{who}: write lines"], env=env, stdin=subprocess.DEVNULL, stdout=out, stderr=out)


def pids():
    out = subprocess.run(["tasklist", "/FO", "CSV", "/NH"], capture_output=True, text=True, errors="replace").stdout
    return {l.split('","')[1] for l in out.splitlines() if re.match(r'"(notepad|wordpad)\.exe"', l, re.I)}


def finish(started, within):
    until = time.time() + within
    for p in started:
        try:
            p.wait(max(0.1, until - time.time()))
        except subprocess.TimeoutExpired:
            p.kill()
            print("  stopped: not done in time")


def report(name, took):
    print(f"{name}: {took:.0f} s")
    for who, r in runs.items():
        if "-v" in sys.argv:
            print("   ", r["log"], *r["results"], sep="\n      ")
        landed = len(set(re.findall(rf"{who[2:]} ?(\d)", r["last"])))
        print(f"  {who}: {r['turns']} turns · {landed} of {r['typed']} lines arrived · {r['foreign']} looks at another window · {r['refused']} refused or stopped · {r['sent'] >> 10} KB sent")


server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
threading.Thread(target=server.serve_forever, daemon=True).start()
with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as home:
    os.makedirs(os.path.join(home, "Cube"))
    url = f"http://127.0.0.1:{server.server_port}/v1"
    with open(os.path.join(home, "Cube", "config.json"), "w") as f:
        json.dump({"endpoint": url, "added_endpoints": [url], "models": {url: "scripted"}, "notify": False}, f)
    env = {**os.environ, "APPDATA": home, "CUBE_DEBUG": "0"}
    for name, together in (("batch by batch, both at once", True), ("whole turns, one after the other", False)):
        before = pids()
        [subprocess.Popen([exe]) for exe in EXES]
        time.sleep(1.5)
        at = time.time()
        for group in [list(APPS)] if together else [[w] for w in APPS]:
            finish([start(w, env) for w in group], 30)
        report(name, time.time() - at)
        # Asked for an app that isn't open, Cube starts it: those too.
        for p in pids() - before:
            subprocess.run(["taskkill", "/F", "/PID", p], capture_output=True)
