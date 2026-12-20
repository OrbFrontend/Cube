# 46: The pet stub on KDE

Date: 2026-12-20. Box: Ubuntu 26.04, KDE Plasma (KWin) on Wayland, one 1920×1080 display at scale 1. Code: `examples/pet`. Probes: `lab/probes/pet-kde`.

## Why
Lab 45's pet was built and checked on Windows; on Linux it was only linted, with lab 43's window recipe carried over and never run in this code. The pet from lab 43 (`pet/`, never committed) is retired: `examples/pet` is the one pet, so it has to hold on KDE too.

## How it was checked
- **A private KDE desktop** (`desk.sh`): Xvfb `:77` with `kwin_x11` on its own session bus, KCalc in front. The pet, `cube rehearse` and xdotool's clicks all run there; nothing reaches the real desktop. `shape.py` reads the window's X input shape, which is what decides where clicks land.
- **The real desktop**, without clicks: the pet alone, with no Cube behind it, and KWin's view of it from lab 43's `kwin-dump.sh`.

## Three bugs, all Linux, all fixed
| Bug | Cause | Fix |
|---|---|---|
| The pet opened at 1920,1080, off the screen | Before the first show, tao on Linux fills `outer_size` from the window's origin: 0×0 | Place it by `inner_size`, the same without decorations |
| The typing box was 300×200, not 300×46, and hid the question it answers | GTK gives a window that can't be resized a natural size of at least 200×200 (lab 43's "size floor") | `keep_size`: a window also requests its own size. Both windows, so a pet an agent makes smaller than 200 keeps its size too |
| A dragged pet came back in its old place after a kill or a logout | The window-state plugin saves on a clean exit only; a session's end is a signal, or XWayland going away | Save the position when a drag ends, on every OS |

## Results
| Test | Result |
|---|---|
| Private desktop, `cube rehearse`, approval clicked, question answered in the typing box | 5 pass, 1 can't tell (below) ✅ |
| Window | Dock, keep-above, skip taskbar and pager, `WM_HINTS input: False` ✅ |
| Input shape | Bubble and pet only; **empty while acting**; follows the menu and bubble ✅ |
| Focus | KCalc kept it through every state and drag; the typing box takes it and gives it back ✅ |
| Drag 800×500 px | Moved exactly; kept after a kill and a restart ✅ |
| Close from the menu, start again | Where it was left ✅ |
| Real KWin Wayland, pet alone | Bottom right above the panel (1620,716), layer 3, keep-above, skip taskbar, **not active**: Konsole kept focus ✅ |
| `clippy -D warnings`, `cargo test` (pet) | ✅ |

**Can't tell: "lets clicks through while acting".** Rehearse checks it with `app_at` at the points where the pointer met the pet. Every Linux route lists only normal windows and dialogs (`x11.rs`, `kwin.rs`), so Cube never sees the dock-type pet and the pointer is never "on it". That is consistent rather than a bug: while Cube acts the input shape is empty, and Cube's click reaches the app the window list names below. Listing docks wouldn't help: KWin's scripting doesn't expose input shapes, so the whole 300×320 window, mostly transparent, would count as the pet. The input shape above is the direct check.

## Unlike Windows
- **The pet is in Cube's screenshots.** `contentProtected` does nothing on Linux: X11 has no capture exclusion, and KWin's ScreenShot2 can't leave out one window. In screen mode the model sees the pet and its bubble. `README.md` says so now.

## Not tested yet
- By hand on the real desktop: the typing box taking focus after a real click there (an XWayland window activated from a click on another XWayland window that never takes focus, under KWin's focus-stealing prevention), dragging, the shape passing clicks to a Wayland app below.
- A run against a real `cube ambient` on this desktop.
- Fractional scaling (XWayland blurs at 125%/150% unless KWin's "apply scaling themselves" is on), several displays, GNOME, Hyprland, Sway.
