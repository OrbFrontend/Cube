# 47: Where apps count their accessibility coordinates from

Date: 2026-12-20. Boxes: the KDE desktop (Ubuntu 26.04, Plasma on Wayland); the lab VMs from lab 27: Arch with Hyprland 0.57 (plus KWin 6.8 run nested and headless, with XWayland, and Xvfb + openbox), and Ubuntu 26.04 with GNOME 50. Code: `cube-linux` (`kwin.rs`, `x11.rs`, `desk.rs`, `ax.rs`). Probes: `lab/probes/csd-origin`.

## Why
An always-on run in Firefox said it would open a link in a list. It clicked the link's id, got "No visible change", had the retry blocked, and answered from the list instead. Asked why, it clicked the address bar's id and got "No visible change" again. Only Ctrl+L worked. The window was never moved. Lab 24 saw the same offset in Firefox (+34,+35) and left it for later.

## What the looks showed
Every accessibility point in that run sat about (+35, +35) screenshot px from the same thing in the screenshot: +45 px on the screen, since the 1833 px window is scaled to 1440. The link's id pointed at blank space below and to the right of the link. The address bar's id pointed at the page under it.

## Cause
AT-SPI WINDOW coordinates count from a box that differs by toolkit. Cube added them to the window's client corner. On KDE, KWin knows three boxes per window: client, frame (including KWin's title bar) and buffer (including a client-drawn shadow). Each toolkit's top-level accessible has the size of the box it counts from:

| Window | Top level (own coords) | Matches | Counts from |
|---|---|---|---|
| Qt (Kate, Konsole) | 0,0, client size | client | client |
| GTK 4, Wayland | 0,0, client size | client | client |
| GTK 3, Wayland | 0,0, buffer size | buffer | buffer |
| Chromium / VS Code, Wayland | 0,0, buffer size | buffer | buffer |
| Firefox, Wayland | 45,45 (26,23 in the VM), client size | client | buffer: the top level sits inside the shadow |
| GTK 3, XWayland, KWin's title bar | 0,0, frame size | frame | frame |
| GTK 3 / Chromium, XWayland, own frame | 0,0, X window size | buffer | buffer |
| Firefox, XWayland | 0,0, visible size | visible | visible |
| GTK 3, X11 + openbox, WM title bar | 0,0, WM frame size | `_NET_FRAME_EXTENTS` | WM frame |

So the rule is: take the first box the top level's size fits (visible, then frame, then buffer) and subtract the top level's own position. A box Cube has no knowledge of can't be chosen, and then the result is the old one.

A second bug was found on the way. For XWayland windows that draw their own frame, KWin's client box is the whole X window, shadow included (Firefox: 1332×952 around a visible 1280×900). ScreenShot2 captures only the visible part, and Cube stretched that to the client box. The screenshot was stretched by 4–13%, and clicks missed by up to the shadow width.

## Fix
- `Win` is the visible box: the overlap of KWin's client and frame (`kwin.rs` `vis`). That is what ScreenShot2 captures, and `activate` matches the same box.
- `Win.boxes`: the other boxes an app may count from: KWin's frame and buffer, or the window manager's frame from `_NET_FRAME_EXTENTS` on X11.
- `Win::origin(top)` applies the rule; `ax.rs` places nodes and hit tests from it, matching top levels to windows by key.

## Results
"Target" is a GTK button at a known spot (`gtkbtn.py`). Ground truth is each screenshot.

| Desktop | App | Before | After |
|---|---|---|---|
| KDE (real) | Firefox Back, centre | off +45,+45 | on ✅ |
| KDE (real) | VS Code Close, centre | off +16,+10 | on ✅ |
| KDE (real) | Kate, Konsole | on | on ✅ |
| KWin nested, Wayland | GTK 4 Target | on | on ✅ (the first fix, buffer only, broke it: −14,−12) |
| KWin nested, Wayland | GTK 3 Target / Firefox / Chromium Back | off by the shadow | on ✅ |
| KWin nested, XWayland | GTK 3 with KWin's title bar | off +36 (the title bar) | on ✅ |
| KWin nested, XWayland | GTK 3 own frame, Firefox, Chromium | screenshot stretched, points off up to 26 px | screenshot 1:1, points on ✅ |
| Hyprland | Firefox, Chromium (tiled and floating), GTK 3, GTK 4 floating | on | on ✅ |
| X11 + openbox | GTK 3 with the WM's title bar | off +1,+18 | on ✅ |
| X11 + openbox | GTK 3 own frame | on | on ✅ |
| GNOME | (screen mode: 0 of 107 nodes get a frame) | n/a | n/a |
| `clippy -D warnings`, `cargo test --workspace` (201) | | | ✅ |

On Hyprland no app reports a top level larger than its window, so there is no shadow to place. Positions there were already right.

VS Code's hit test finds no pressable control at its title-bar buttons, both before and after. That is Chromium's answer, and this doesn't change it.

## Open
- A live always-on run that clicks a link by id in Firefox on KDE.
- Sway, niri and other wlroots desktops take the generic route, like GNOME. Nodes get no screen frame there, so this doesn't apply.
- KWin is now installed in the Arch VM, for the nested session.
