"""Can a pet in Python or Node talk to a named pipe both ways at once?
The server greets, then stays quiet, as Cube does between status changes."""
import asyncio, ctypes, json, os, subprocess, sys, threading, time
from ctypes import wintypes

PATH = rf"\\.\pipe\cube-probe-{os.getpid()}"
k32 = ctypes.WinDLL("kernel32", use_last_error=True)
k32.GetNamedPipeClientProcessId.argtypes = [wintypes.HANDLE, ctypes.POINTER(wintypes.ULONG)]

SYNC = r'''
import sys, threading, time
f = open(sys.argv[1], "r+b", buffering=0)
threading.Thread(target=lambda: [None for _ in iter(lambda: f.read(4096), b"")], daemon=True).start()
time.sleep(0.5)
f.write(b'{"type":"hello","name":"py-sync"}\n')
time.sleep(0.5)
'''
ASYNC = r'''
import asyncio, sys
async def main():
    loop = asyncio.get_running_loop()
    r = asyncio.StreamReader()
    t, p = await loop.create_pipe_connection(lambda: asyncio.StreamReaderProtocol(r), sys.argv[1])
    w = asyncio.StreamWriter(t, p, r, loop)
    await r.readline()
    pending = asyncio.ensure_future(r.readline())
    await asyncio.sleep(0.5)
    w.write(b'{"type":"hello","name":"py-asyncio"}\n'); await w.drain()
    print((await asyncio.wait_for(pending, 5)).decode().strip())
asyncio.run(main())
'''
NODE = r'''
const s = require("net").connect(process.argv[1]); let n = 0;
s.on("data", d => { if (n++) { console.log(String(d).trim()); process.exit(0); } });
setTimeout(() => s.write('{"type":"hello","name":"node"}\n'), 500);
'''

class Server(asyncio.Protocol):
    got = []
    def connection_made(self, t):
        self.t = t
        pid = wintypes.ULONG()
        ok = k32.GetNamedPipeClientProcessId(t.get_extra_info("pipe").fileno(), ctypes.byref(pid))
        self.pid = pid.value if ok else None
        t.write(b'{"type":"status","state":"watching"}\n')
    def data_received(self, d):
        Server.got.append((time.monotonic(), self.pid, d.decode().strip()))
        self.t.write(b'{"type":"welcome","protocol":1}\n')

async def client(name, args):
    Server.got.clear(); start = time.monotonic()
    p = await asyncio.create_subprocess_exec(*args, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        out, err = await asyncio.wait_for(p.communicate(), 6)
        end = f"exit {p.returncode}"
    except asyncio.TimeoutError:
        p.kill(); out, err = await p.communicate(); end = "HUNG, killed after 6 s"
    got = [(f"{t-start:.1f}s", "pid matches" if pid == p.pid else f"pid {pid} vs {p.pid}", l) for t, pid, l in Server.got]
    print(f"{name}: {end}; server got {got}; client saw {out.decode().strip()!r} {err.decode()[-200:].strip()}")

async def main():
    await asyncio.get_running_loop().start_serving_pipe(Server, PATH)
    real = getattr(sys, "_base_executable", sys.executable)
    await client("python open() + reader thread", [real, "-c", SYNC, PATH])
    await client("python asyncio", [real, "-c", ASYNC, PATH])
    await client("node net.connect", ["node", "-e", NODE, PATH])

asyncio.run(main())
