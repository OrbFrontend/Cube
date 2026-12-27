"""winshare.py TYPES [TOKENFILE] [KIND]: a portal session sharing TYPES (1 monitor, 2 window), driven by lines on stdin."""
import os, sys, threading, time
import gi
gi.require_version("Gst", "1.0")
from gi.repository import Gio, GLib, Gst
types, tokf, kind = int(sys.argv[1]), (sys.argv[2:] + ["tok"])[0], (sys.argv[3:] + ["RemoteDesktop"])[0]
bus = Gio.bus_get_sync(Gio.BusType.SESSION); V = GLib.Variant
P, D, I = "/org/freedesktop/portal/desktop", "org.freedesktop.portal.Desktop", "org.freedesktop.portal."
n = [0]
def p(*a): print(*a, flush=True)
def req(iface, method, sig, args, opts):
    n[0] += 1; tok = f"p{os.getpid()}_{n[0]}"; loop = GLib.MainLoop(); out = {}
    path = f"{P}/request/{bus.get_unique_name()[1:].replace('.', '_')}/{tok}"
    sid = bus.signal_subscribe(D, I + "Request", "Response", path, None, 0, lambda *a: (out.update(r=a[5].unpack()), loop.quit()))
    bus.call_sync(D, P, I + iface, method, V(f"({sig}a{{sv}})", (*args, dict(opts, handle_token=V("s", tok)))), None, 0, 30000, None)
    GLib.timeout_add_seconds(60, loop.quit); loop.run(); bus.signal_unsubscribe(sid); return out.get("r", (99, {}))
c, r = req(kind, "CreateSession", "", (), {"session_handle_token": V("s", f"s{os.getpid()}")}); s = r["session_handle"]
persist = {"persist_mode": V("u", 2)}
if os.path.exists(tokf): persist["restore_token"] = V("s", open(tokf).read().strip())
rd = kind == "RemoteDesktop"
if rd: p("devices", req(kind, "SelectDevices", "o", (s,), {"types": V("u", 3), **persist})[0])
p("sources", req("ScreenCast", "SelectSources", "o", (s,), {"types": V("u", types), "multiple": V("b", True), "cursor_mode": V("u", 4), **({} if rd else persist)})[0])
p("starting"); t0 = time.time(); c, r = req(kind, "Start", "os", (s, ""), {}); p("started", c, "after %.1fs" % (time.time() - t0), r)
if c: sys.exit()
if r.get("restore_token"): open(tokf, "w").write(r["restore_token"])
node = r["streams"][0][0]
bus.signal_subscribe(D, I + "Session", "Closed", s, None, 0, lambda *a: p("SESSION CLOSED", a[5]))
Gst.init(None); last = {}
fdl = bus.call_with_unix_fd_list_sync(D, P, I + "ScreenCast", "OpenPipeWireRemote", V("(oa{sv})", (s, {})), None, 0, 5000, None, None)
fd = fdl[1].get(fdl[0].unpack()[0])
pipe = Gst.parse_launch(f"pipewiresrc fd={fd} path={node} always-copy=true ! videoconvert ! video/x-raw,format=RGBA ! appsink name=a max-buffers=1 drop=true sync=false emit-signals=true")
def got(sink):
    b = sink.emit("pull-sample"); st = b.get_caps().get_structure(0); last.update(t=time.time(), w=st.get_value("width"), h=st.get_value("height"), n=last.get("n", 0) + 1, b=b)
    return Gst.FlowReturn.OK
pipe.get_by_name("a").connect("new-sample", got)
pb = pipe.get_bus(); pb.add_signal_watch(); pb.connect("message", lambda b, m: p("GST", m.type, m.parse_error()) if m.type == Gst.MessageType.ERROR else p("GST EOS") if m.type == Gst.MessageType.EOS else None)
pipe.set_state(Gst.State.PLAYING)
def call(m, sig, *a):
    try: bus.call_sync(D, P, I + "RemoteDesktop", m, V(f"(oa{{sv}}{sig})", (s, {}, *a)), None, 0, 5000, None)
    except Exception as e: p("ERR", m, e)
def do(l):
    a = l.split()
    if a[0] == "abs": call("NotifyPointerMotionAbsolute", "udd", node, float(a[1]), float(a[2]))
    elif a[0] == "click": call("NotifyPointerButton", "iu", 0x110, 1); time.sleep(.05); call("NotifyPointerButton", "iu", 0x110, 0)
    elif a[0] == "type":
        for ch in a[1]: call("NotifyKeyboardKeysym", "iu", ord(ch), 1); call("NotifyKeyboardKeysym", "iu", ord(ch), 0)
    elif a[0] == "shot":
        if "b" not in last: p("no frame")
        else:
            b = last["b"].get_buffer(); ok, mi = b.map(Gst.MapFlags.READ); open(a[1], "wb").write(bytes(mi.data)); b.unmap(mi); p("shot", a[1], last["w"], last["h"], "frames", last["n"], "age %.1f" % (time.time() - last["t"]))
    elif a[0] == "quit": os._exit(0)
    p("ok"); return False
threading.Thread(target=lambda: [GLib.idle_add(do, l) for l in sys.stdin if l.strip()], daemon=True).start()
GLib.MainLoop().run()
