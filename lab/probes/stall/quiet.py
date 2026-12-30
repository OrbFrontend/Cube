#!/usr/bin/env python3
"""Lab 93: does CPU time tell a command that waits from one that works? Linux, needs bwrap, cargo and flock.

All cases run at once, for about 10 s each, in a temporary folder.

  python3 lab/probes/stall/quiet.py
"""
import http.server, os, subprocess, tempfile, threading, time

HZ = os.sysconf("SC_CLK_TCK")
# As Cube starts them (cube-linux, sandbox.rs, TOGETHER).
BWRAP = ["bwrap", "--dev-bind", "/", "/", "--proc", "/proc", "--die-with-parent", "--new-session", "--unshare-pid", "--as-pid-1"]
QUIET = 0.05  # s of CPU in one second


def tree(root):
    """CPU s of a process, those under it, and those they have waited for."""
    seen, under = {}, {}
    for pid in filter(str.isdigit, os.listdir("/proc")):
        try:
            stat = open(f"/proc/{pid}/stat").read()
        except OSError:
            continue
        f = stat[stat.rindex(")") + 2:].split()
        seen[int(pid)] = sum(map(int, f[11:15])) / HZ
        under.setdefault(int(f[1]), []).append(int(pid))
    total, todo = 0, [root]
    while todo:
        pid = todo.pop()
        total += seen.get(pid, 0)
        todo += under.get(pid, [])
    return total


def case(name, cmd, folder, out):
    start = time.time()
    p = subprocess.Popen(BWRAP + ["bash", "-c", cmd], cwd=folder, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    had = quiet = looks = 0
    while True:
        time.sleep(1)
        now = tree(p.pid)
        # Not reaped before this look: its numbers are there until then.
        ended = os.waitid(os.P_PID, p.pid, os.WEXITED | os.WNOHANG | os.WNOWAIT)
        if ended:
            break
        looks += 1
        quiet += now - had < QUIET
        had = max(had, now)
    _, _, used = os.wait4(p.pid, 0)
    p.returncode = 0
    took = time.time() - start
    out[name] = f"{name:28} {100 * had / took:5.1f}% CPU, quiet in {quiet:2} of {looks:2} looks, wait4 says {used.ru_utime + used.ru_stime:.2f} s"


class Slow(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        for _ in range(20):
            self.wfile.write(b"x" * 200_000)
            time.sleep(0.5)

    def log_message(self, *_):
        pass


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Slow)
threading.Thread(target=server.serve_forever, daemon=True).start()
with tempfile.TemporaryDirectory() as tmp:
    crate, target = f"{tmp}/toy", f"{tmp}/target"
    env = dict(os.environ, CARGO_TARGET_DIR=target)
    subprocess.run(["cargo", "new", "-q", "--vcs", "none", crate], check=True)
    subprocess.run(["cargo", "build", "-q", "--offline"], cwd=crate, env=env, check=True)
    held = subprocess.Popen(["flock", f"{target}/debug/.cargo-lock", "sleep", "10"])
    time.sleep(0.3)
    busy = "while :; do :; done"
    cases = {
        "sleep": "sleep 10; ls",
        "loop that looks for a file": "for i in $(seq 20); do ls missing; sleep 0.5; done",
        "cargo behind the build lock": f"export CARGO_TARGET_DIR={target}; touch src/main.rs; cargo build --offline",
        "slow download": f"curl -s http://127.0.0.1:{server.server_port}/ -o /dev/null; :",
        "one busy process": f"timeout 10 sh -c '{busy}'; :",
        "many short processes": "e=$((SECONDS+10)); while [ $SECONDS -lt $e ]; do ls /usr/bin >/dev/null; done",
        "rustc again and again": f"e=$((SECONDS+10)); while [ $SECONDS -lt $e ]; do rustc -O --out-dir {tmp} src/main.rs; done",
        "sleep 5, then busy for 5": f"sleep 5; timeout 5 sh -c '{busy}'; :",
    }
    out = {}
    threads = [threading.Thread(target=case, args=(n, c, crate, out)) for n, c in cases.items()]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    held.wait()
print("\n".join(out[n] for n in cases))
