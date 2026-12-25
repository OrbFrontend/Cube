#!/usr/bin/env python3
"""proxy.py MODEL_URL LOG: stands between `cube ambient` and a model and logs the model's calls.
With PLAY=1 (Cube before Auto window, Hyprland only) it plays the new mode (lab 65): adds the open
windows to each look and a `window` action to `computer`, brings the chosen window forward itself, and
keeps both in the history the model sees."""
import json, os, re, subprocess, sys, time, urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

url, log = sys.argv[1:3]
RAISE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "auto-window")
OLD = "Stay in the front window. Never switch apps."
NEW = ("You see one window at a time: the one in front. Each look lists the other open windows. When a request "
       "needs one of them, the `window` action brings it to the front, and you see it in your next look.")
PLAY = os.environ.get("PLAY") == "1"
RULE = os.environ.get("RULE") == "1"  # once the user has moved to another window themselves, no switching
ids, lines, swapped = {}, {}, {}
placed = None  # the window the user started in, or the one brought forward last

def note(**e):
    with open(log, "a") as f:
        f.write(json.dumps({"t": round(time.time(), 2), **e}) + "\n")

def windows():
    out = json.loads(subprocess.check_output(["hyprctl", "clients", "-j"]))
    out = sorted((c for c in out if c["mapped"] and not c["hidden"] and c["class"] != "foot"), key=lambda c: c["focusHistoryID"])
    for c in sorted(out, key=lambda c: c["address"]):
        ids.setdefault(c["address"], f"w{len(ids) + 1}")
    return [(ids[c["address"]], c["class"], c["title"]) for c in out]

def with_list(text):
    """The look's "In front:" line, with the other windows under it; the same each time it is sent."""
    global placed
    m = re.search(r"^Now \d\d:\d\d:\d\d\..*In front: .*$", text, re.M)
    chat = re.search(r"^Now \d\d:\d\d:\d\d\. .*no screenshot, and nothing can be done on screen.*$", text, re.M)
    if chat:  # you wrote in Cube's own terminal: no picture, but a window can be chosen
        if chat[0] not in lines:
            lines[chat[0]] = (chat[0].split(": no screenshot")[0] + ": no screenshot. Of the desktop actions only `window` works now: "
                              "it brings a window to the front, and you see it in your next look.\nOpen windows: "
                              + ", ".join(f"{i} {a} · {t!r}" for i, a, t in windows()))
        return text.replace(chat[0], lines[chat[0]])
    if not m:
        return text
    if m[0] not in lines:
        rest = windows()[1:]
        placed = placed or windows()[0][0]
        lines[m[0]] = m[0] + ("\nOther open windows: " + ", ".join(f"{i} {a} · {t!r}" for i, a, t in rest) if rest else "")
    return text.replace(m[0], lines[m[0]])

def request(b):
    if not PLAY:
        return b
    for m in b["messages"]:
        c = m.get("content")
        if m["role"] == "system":
            texts = [m] if isinstance(c, str) else c
            for p in texts:
                k = "content" if p is m else "text"
                if OLD in p.get(k, ""):
                    p[k] = p[k].replace(OLD, NEW)
                    b["_edited"] = True
        elif m["role"] == "user":
            if isinstance(c, str):
                m["content"] = with_list(c)
            else:
                for p in c:
                    if p.get("type") == "text":
                        p["text"] = with_list(p["text"])
        elif m["role"] == "assistant":
            for t in m.get("tool_calls") or []:
                if t["id"] in swapped:
                    t["function"] = swapped[t["id"]][0]
        elif m["role"] == "tool" and m["tool_call_id"] in swapped:
            m["content"] = swapped[m["tool_call_id"]][1]
    for t in b.get("tools", []):
        if t["function"]["name"] == "computer":
            for s in t["function"]["parameters"]["properties"]["steps"]["items"]["anyOf"]:
                if "type_text" in s["properties"]["action"]["enum"]:
                    s["properties"]["action"]["enum"].append("window")
                    s["properties"]["text"]["description"] += "; window: id of an open window to bring to the front, like w2 (ends the batch)"
    assert b.pop("_edited", False), "the prompt changed"
    return b

def reply(r):
    global placed
    for t in r["choices"][0]["message"].get("tool_calls") or []:
        f = t["function"]
        args = json.loads(f["arguments"])
        note(call=f["name"], args=args, usage=r.get("usage"))
        if not PLAY:
            continue
        steps = args.get("steps") or []
        at = next((i for i, s in enumerate(steps) if s.get("action") == "window"), None)
        if f["name"] != "computer" or at is None:
            continue
        if at > 0:  # Cube runs the steps before it; the model asks again for the window
            f["arguments"] = json.dumps({**args, "steps": steps[:at]})
            note(late_window=True)
            continue
        want = steps[0]["text"].strip()
        open_now = windows()
        w = next((w for w in open_now if w[0] == want), None)
        said = "ERROR no such window"
        if w and RULE and placed and open_now[0][0] != placed:  # (Cube's terminal isn't in the list)
            said = "not done: the user has moved to another window themselves. Stay in it; switching works again once they write"
            note(refused=want)
        elif w:
            placed = want
            subprocess.run([RAISE, "raise", w[2]], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            said = f"now in {w[1]} · window {w[2]!r}"
            note(switched=want, said=said)
        if len(steps) > 1:
            said += f"\n   (remaining {len(steps) - 1} step(s) of this batch skipped)"
        swapped[t["id"]] = (dict(f), f"1. window {want} → {said}")
        t["function"] = {"name": "idle", "arguments": json.dumps({"note": "switching window"})}
    return r

class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def out(self, code, b):
        self.send_response(code); self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(b))); self.end_headers(); self.wfile.write(b)
    def do_GET(self):
        self.out(200, b'{"data":[{"id":"glimmer"}]}')
    def do_POST(self):
        b = request(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
        t = time.time()
        try:
            r = json.load(urllib.request.urlopen(urllib.request.Request(url + "/chat/completions", json.dumps(b).encode(), {"Content-Type": "application/json"}), timeout=90))
        except urllib.error.HTTPError as e:
            body = e.read(); note(error=e.code, body=body.decode()[:400])
            return self.out(e.code, body)
        note(model_secs=round(time.time() - t, 1))
        self.out(200, json.dumps(reply(r)).encode())

ThreadingHTTPServer(("127.0.0.1", 8790), H).serve_forever()
