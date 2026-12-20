# csd-origin (lab 47)

Where each toolkit counts its AT-SPI window coordinates from, against KWin's, Hyprland's and X11's window boxes. Run in the lab VMs (`~/vms`), with the build copied as `~/cube-csd`.

- `gtkbtn.py [3.0|4.0] [plain]`: a GTK window with a "Target" button at (100,100) of its content; `plain` leaves the title bar to the window manager.
- `geom.sh` + `geom.js`: KWin's client, frame and buffer geometry per window (real KDE session).
- `kstart.sh` + `kin.sh`: a private headless KWin Wayland with XWayland, its own runtime dir and session bus; `kin.sh CMD` runs in it.
- `xcmp.sh TAG`: in that session, per window: KWin geometry, top-level accessible, AX points, screenshot.
- `cmp.sh TAG`, `one.sh PID TAG`: the same on Hyprland, for the browsers or one pid.
- `xob.sh`: Xvfb + openbox, GTK 3 with and without its own frame (X11 route).
- `gn.sh`: on GNOME, whether any node gets an on-screen frame.
