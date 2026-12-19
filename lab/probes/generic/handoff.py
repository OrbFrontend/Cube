#!/usr/bin/env python3
"""Open the RemoteDesktop+ScreenCast portal session (silently, with the saved restore token;
cursor as metadata) and run a consumer with the PipeWire fd inherited: handoff.py <cmd> [args]
The consumer gets '<fd> <node>' prepended to its args."""
import os, sys, time, random, subprocess
from gi.repository import Gio, GLib
TOKEN = os.path.expanduser("~/.cache/cube-probe-rd-token")
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
sender = bus.get_unique_name()[1:].replace(".", "_")
loop = GLib.MainLoop()
D, P = "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop"
def call(iface, method, params, sig):
    tok = "cube%d" % random.randint(0, 1 << 30); path = f"{P}/request/{sender}/{tok}"; r = {}
    def on(_c, _s, _p, _i, _g, a): r["c"], r["r"] = a.unpack(); loop.quit()
    sid = bus.signal_subscribe(D, "org.freedesktop.portal.Request", "Response", path, None, 0, on)
    params[-1]["handle_token"] = GLib.Variant("s", tok)
    bus.call_sync(D, P, "org.freedesktop.portal." + iface, method, GLib.Variant(sig, params), None, 0, -1, None)
    loop.run(); bus.signal_unsubscribe(sid); return r["c"], r["r"]
_, res = call("RemoteDesktop", "CreateSession", ({"session_handle_token": GLib.Variant("s", "cubeho")},), "(a{sv})")
s = res["session_handle"]
o = {"types": GLib.Variant("u", 3), "persist_mode": GLib.Variant("u", 2)}
if os.path.exists(TOKEN): o["restore_token"] = GLib.Variant("s", open(TOKEN).read().strip())
call("RemoteDesktop", "SelectDevices", (s, o), "(oa{sv})")
call("ScreenCast", "SelectSources", (s, {"types": GLib.Variant("u", 1), "cursor_mode": GLib.Variant("u", 4)}), "(oa{sv})")
code, res = call("RemoteDesktop", "Start", (s, "", {}), "(osa{sv})")
if code: sys.exit(f"Start {code}")
if "restore_token" in res: open(TOKEN, "w").write(res["restore_token"])
node = res["streams"][0][0]
ret, fds = bus.call_with_unix_fd_list_sync(D, P, "org.freedesktop.portal.ScreenCast", "OpenPipeWireRemote",
                                            GLib.Variant("(oa{sv})", (s, {})), None, 0, -1, None, None)
fd = fds.get(ret.unpack()[0])
subprocess.run([sys.argv[1], str(fd), str(node)] + sys.argv[2:], pass_fds=[fd])
bus.call_sync(D, s, "org.freedesktop.portal.Session", "Close", None, None, 0, -1, None)
