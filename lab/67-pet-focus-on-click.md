# 67: Clicking the pet stopped Cube

Date: 2026-12-25. Box: Ubuntu 26.04, KDE Plasma 6.6, GTK 3.24.52. Private desktops: `lab/probes/pet-focus/desk.sh` (KWin Wayland, the pet through XWayland), `lab/probes/pet-kde/desk.sh` (`kwin_x11`). Code: `refuse_focus` in `examples/pet/src-tauri/src/window.rs`.

## The bug
On KWin Wayland, a click on the pet (its body, or a button of an approval) made it the active window, and it stayed that. Cube holds while a connected app has focus, so it stopped with "An app connected to Cube has focus" until you clicked another window. The typing box hid it: when it closes, focus goes back to the app. Found by `cube rehearse` in lab 66; older than that change.

## Why
The pet tells X11 that it accepts no focus (`WM_HINTS`, input False). GTK still lists `WM_TAKE_FOCUS` in `WM_PROTOCOLS`, which says "offer it to me, I decide". KWin on Wayland then makes the window active on a click. `kwin_x11` doesn't (lab 46).

## Fix
Before the window first shows, write GTK's list again without `WM_TAKE_FOCUS`. No new dependency.

## Tests
The same clicks on each pet, with KWin's focus events and Cube's states logged:

| Pet | Click on the body |
|---|---|
| Before | Pet active; Cube held for the 6 s until KCalc was clicked |
| Control: the list written again with `WM_TAKE_FOCUS` in it | The same as before |
| Fixed | KCalc keeps focus; Cube yields to the click, then watches again ✅ |

With the fixed pet:
- KWin Wayland: the menu opens, the typing box takes focus and gives it back, dragging works and moves no focus ✅
- `cube rehearse` on KWin Wayland: "Never takes focus, except to type" passes; it failed before ✅. "Lets clicks through" stays "can't tell" there.
- `kwin_x11`: a click leaves KCalc in front ✅
- `GDK_BACKEND=wayland`: starts, no errors ✅

`xprop` is no way to test this: taking the protocol off a window already shown stops the bug, but putting it back doesn't bring it back. Why wasn't looked into; the control build doesn't depend on it.

## Not tested
A hand on the real desktop. GNOME, Hyprland and other window managers with this change.
