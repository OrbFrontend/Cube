"""gtkbtn.py: a GTK window with one button at a known spot, for AT-SPI vs screenshot checks (lab 47)."""
import sys, gi
gi.require_version("Gtk", sys.argv[1] if len(sys.argv) > 1 else "4.0")
from gi.repository import Gtk
four = Gtk.get_major_version() == 4
win = Gtk.Window(title="csd probe")
win.set_default_size(400, 300)
hb = Gtk.HeaderBar()
plain = "plain" in sys.argv
if not plain:
    win.set_titlebar(hb)
box = Gtk.Fixed()
b = Gtk.Button(label="Target")
box.put(b, 100, 100)
if four:
    win.set_child(box); win.present()
    from gi.repository import GLib
    GLib.MainLoop().run()
else:
    hb.set_show_close_button(True)
    win.add(box); win.connect("destroy", Gtk.main_quit); win.show_all(); Gtk.main()
