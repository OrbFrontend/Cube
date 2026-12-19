#!/usr/bin/env python3
"""Generic Wayland capture: ScreenCast portal stream (inside a RemoteDesktop session, so the
existing restore token can make it silent) consumed with GStreamer pipewiresrc.
Measures time to first frame, grab latency, and CPU of us/compositor/pipewire/portal while
the stream runs (a) continuously and (b) paused between grabs.
Usage: screencast.py [--plain]   (--plain: ScreenCast-only session, like wlroots/Hyprland would need)"""
import os, sys, time, random
import gi
gi.require_version("Gst", "1.0")
from gi.repository import Gio, GLib, Gst

Gst.init(None)
TOKEN = os.path.expanduser("~/.cache/cube-probe-rd-token")
SC_TOKEN = os.path.expanduser("~/.cache/cube-probe-sc-token")
plain = "--plain" in sys.argv
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
sender = bus.get_unique_name()[1:].replace(".", "_")
loop = GLib.MainLoop()
D, P = "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop"

def call(iface, method, params, sig):
    tok = "cube%d" % random.randint(0, 1 << 30)
    path = f"{P}/request/{sender}/{tok}"
    result = {}
    def on_resp(_c, _s, _p, _i, _sig, args):
        result["code"], result["res"] = args.unpack(); loop.quit()
    sid = bus.signal_subscribe(D, "org.freedesktop.portal.Request", "Response", path, None, 0, on_resp)
    params[-1]["handle_token"] = GLib.Variant("s", tok)
    bus.call_sync(D, P, "org.freedesktop.portal." + iface, method, GLib.Variant(sig, params), None, 0, -1, None)
    t = time.time(); loop.run(); bus.signal_unsubscribe(sid)
    return result["code"], result["res"], time.time() - t

def cpu(pid):
    try:
        f = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()
        return (int(f[11]) + int(f[12])) / os.sysconf("SC_CLK_TCK")
    except Exception:
        return 0.0

def pids(name):
    out = []
    for p in os.listdir("/proc"):
        if p.isdigit():
            try:
                if open(f"/proc/{p}/comm").read().strip() == name: out.append(int(p))
            except Exception: pass
    return out

WATCH = {"us": [os.getpid()], "kwin": pids("kwin_wayland"), "pipewire": pids("pipewire"),
         "portal": pids("xdg-desktop-portal") + pids("xdg-desktop-portal-kde")}
def snap(): return {k: sum(cpu(p) for p in v) for k, v in WATCH.items()}
def delta(a, b, secs): return " ".join(f"{k}={(b[k]-a[k])/secs*100:.1f}%" for k in a)

t0 = time.time()
iface = "ScreenCast" if plain else "RemoteDesktop"
code, res, _ = call(iface, "CreateSession", ({"session_handle_token": GLib.Variant("s", "cubesc")},), "(a{sv})")
session = res["session_handle"]
tokfile = SC_TOKEN if plain else TOKEN
src = {"types": GLib.Variant("u", 1), "cursor_mode": GLib.Variant("u", 4)}  # monitor, cursor as metadata
if not plain:
    opts = {"types": GLib.Variant("u", 3), "persist_mode": GLib.Variant("u", 2)}
    if os.path.exists(tokfile): opts["restore_token"] = GLib.Variant("s", open(tokfile).read().strip())
    print("SelectDevices", call("RemoteDesktop", "SelectDevices", (session, opts), "(oa{sv})")[0])
else:
    src["persist_mode"] = GLib.Variant("u", 2)
    if os.path.exists(tokfile): src["restore_token"] = GLib.Variant("s", open(tokfile).read().strip())
print("SelectSources", call("ScreenCast", "SelectSources", (session, src), "(oa{sv})")[0])
code, res, waited = call(iface, "Start", (session, "", {}), "(osa{sv})")
print(f"Start code={code} waited={waited:.1f}s streams={res.get('streams')}")
if code != 0: sys.exit("not granted")
if "restore_token" in res: open(tokfile, "w").write(res["restore_token"])
node, props = res["streams"][0]
ret, fds = bus.call_with_unix_fd_list_sync(D, P, "org.freedesktop.portal.ScreenCast", "OpenPipeWireRemote",
                                            GLib.Variant("(oa{sv})", (session, {})), None, 0, -1, None, None)
fd = fds.get(ret.unpack()[0])
print(f"portal ready in {time.time()-t0:.2f}s, node {node} size {props.get('size')} fd {fd}")


def pipeline(fd, rate):
    p = Gst.parse_launch(f"pipewiresrc fd={fd} path={node} always-copy=true ! video/x-raw,max-framerate={rate} ! appsink name=sink max-buffers=1 drop=true sync=false")
    return p, p.get_by_name("sink")

def fresh_fd():
    ret, fds = bus.call_with_unix_fd_list_sync(D, P, "org.freedesktop.portal.ScreenCast", "OpenPipeWireRemote",
                                                GLib.Variant("(oa{sv})", (session, {})), None, 0, -1, None, None)
    return fds.get(ret.unpack()[0])

secs = 15
a = snap(); time.sleep(secs); b = snap()
print(f"baseline (session open, no stream) {secs}s: CPU {delta(a, b, secs)}")
for rate in ["1/1", "5/1", "30/1"]:
    pipe, sink = pipeline(fresh_fd(), rate); pipe.set_state(Gst.State.PLAYING)
    s0 = sink.emit("try-pull-sample", 5 * Gst.SECOND)
    st = s0.get_caps().get_structure(0).to_string() if s0 else None
    a = snap(); n = 0; end = time.time() + secs
    while time.time() < end:
        if sink.emit("try-pull-sample", int(0.2 * Gst.SECOND)): n += 1
    b = snap()
    print(f"continuous max {rate}, full-size frames: {n} in {secs}s; CPU {delta(a, b, secs)}  caps {st[:120] if st else None}")
    pipe.set_state(Gst.State.NULL)
# New stream per grab, every 0.7 s
a = snap(); lat = []; end = time.time() + secs
while time.time() < end:
    t = time.time(); pipe, sink = pipeline(fresh_fd(), "5/1"); pipe.set_state(Gst.State.PLAYING)
    s = sink.emit("try-pull-sample", 2 * Gst.SECOND); lat.append(int((time.time() - t) * 1000) if s else -1)
    pipe.set_state(Gst.State.NULL); time.sleep(0.7)
b = snap()
print(f"new stream per grab {secs}s: {len(lat)} grabs, latency ms {sorted(lat)}; CPU {delta(a, b, secs)}")
bus.call_sync(D, session, "org.freedesktop.portal.Session", "Close", None, None, 0, -1, None)
