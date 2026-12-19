#!/usr/bin/env python3
"""Tier-3 input on Wayland via xdg-desktop-portal RemoteDesktop (+ScreenCast for absolute coords).
Run 1 shows KDE's consent dialog; the restore token is saved and run 2 tests whether it starts silently.
Moves the pointer to the screen centre and back, then types nothing (keyboard is only probed for access).
Usage: portal_input.py [--forget]"""
import os, sys, time, json, random
from gi.repository import Gio, GLib

TOKEN = os.path.expanduser("~/.cache/cube-probe-rd-token")
if "--forget" in sys.argv and os.path.exists(TOKEN): os.remove(TOKEN)
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
sender = bus.get_unique_name()[1:].replace(".", "_")
loop = GLib.MainLoop()

def call(iface, method, params, sig):
    """Call a portal request method and block until its Response signal."""
    tok = "cube%d" % random.randint(0, 1 << 30)
    path = f"/org/freedesktop/portal/desktop/request/{sender}/{tok}"
    result = {}
    def on_resp(_c, _s, _p, _i, _sig, args):
        result["code"], result["res"] = args.unpack(); loop.quit()
    sid = bus.signal_subscribe("org.freedesktop.portal.Desktop", "org.freedesktop.portal.Request", "Response", path, None, 0, on_resp)
    opts = params[-1]; opts["handle_token"] = GLib.Variant("s", tok)
    bus.call_sync("org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop", "org.freedesktop.portal." + iface,
                  method, GLib.Variant(sig, params), None, 0, -1, None)
    t = time.time(); loop.run(); bus.signal_unsubscribe(sid)
    return result["code"], result["res"], time.time() - t

def notify(method, sig, *args):
    bus.call_sync("org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop", "org.freedesktop.portal.RemoteDesktop",
                  method, GLib.Variant(sig, (session, {}) + args), None, 0, -1, None)

code, res, _ = call("RemoteDesktop", "CreateSession", ({"session_handle_token": GLib.Variant("s", "cubesess")},), "(a{sv})")
session = res["session_handle"]; print("session", code)
opts = {"types": GLib.Variant("u", 3), "persist_mode": GLib.Variant("u", 2)}  # keyboard|pointer, persist until revoked
if os.path.exists(TOKEN): opts["restore_token"] = GLib.Variant("s", open(TOKEN).read().strip()); print("using restore token")
print("SelectDevices", call("RemoteDesktop", "SelectDevices", (session, opts), "(oa{sv})")[0])
print("ScreenCast.SelectSources", call("ScreenCast", "SelectSources", (session, {"types": GLib.Variant("u", 1), "cursor_mode": GLib.Variant("u", 2)}), "(oa{sv})")[0])
code, res, waited = call("RemoteDesktop", "Start", (session, "", {}), "(osa{sv})")
print(f"Start code={code} waited={waited:.1f}s devices={res.get('devices')} streams={res.get('streams')}")
if code != 0: sys.exit("not granted")
if "restore_token" in res: open(TOKEN, "w").write(res["restore_token"]); print("saved restore token")
node, props = res["streams"][0]; w, h = props.get("size", (1920, 1080))
for (x, y) in [(w / 2, h / 2), (w / 2 + 200, h / 2), (w / 2, h / 2)]:
    notify("NotifyPointerMotionAbsolute", "(oa{sv}udd)", node, float(x), float(y)); time.sleep(0.4)
print("moved pointer via portal; stream node", node, "size", (w, h))
bus.call_sync("org.freedesktop.portal.Desktop", session, "org.freedesktop.portal.Session", "Close", None, None, 0, -1, None)
