#!/usr/bin/env python3
"""windows.py LOG TITLE…: one process with a maximized GTK 4 window per title (lab 65).
Appends "<seconds> <title>" to LOG each time one of them becomes the active window."""
import sys, time
import gi
gi.require_version("Gtk", "4.0")
from gi.repository import GLib, Gtk

log, titles = sys.argv[1], sys.argv[2:]
Gtk.init()
GLib.set_prgname("auto-window-test")

def active(w, _):
    if w.is_active():
        with open(log, "a") as f:
            f.write(f"{time.time():.3f} {w.get_title()}\n")

for i, t in enumerate(titles):
    w = Gtk.Window(title=t)
    w.set_child(Gtk.Label(label=f"This is {t}"))
    w.connect("notify::is-active", active)
    w.maximize()
    GLib.timeout_add(700 * i, lambda w=w: w.present())
GLib.MainLoop().run()
