# 19: Screen mode; the whole display, one monitor at a time

Date: 2026-12-18. Goal: let Cube work on the whole screen, not only the window in front, on a machine with several displays (this box: Dell U2424H 1920×1080 main at 0,0; built-in 1512×982 below it at 868,1080).

## What changed
- `cube agent --screen GOAL`, and in the TUI **Settings › Look at: the whole screen** (`whole_screen` in config.json). Off by default; window mode is unchanged.
- Cube captures a **whole display** (ScreenCaptureKit display filter; CGWindowListCreateImage as fallback) and maps the 0–1000 grid over the display's bounds instead of the window's.
- **One display per turn.** Default: the display showing most of the front window (else the one with the pointer, else main). Each turn lists the other displays; the model can look at another with the `display` action (`text` = its number). The choice holds until the front app changes.
- Displays are numbered left to right, then top to bottom (`cube displays`). `cube shot --display N FILE.jpg` captures what screen mode would see.
- **Per-point app.** A click goes to the app actually under the point (system-wide AX hit test, then the window list), so tier 1 AXPress and focus work in any app's window. If a click reaches another app, that app comes to the front, so typing and keys follow it.
- **Hidden windows** (macOS): Cube's own windows (the ghost) and the terminal it runs in are left out of the capture, and in always-on mode so are the apps in *Never look at*. Pointer actions that land on them are refused. AX controls that other apps' windows cover are not listed.
- Linux: displays come from screen sharing / wlr-screencopy outputs, or the X11 root (one display). A monitor stream can't hide windows: Cube's terminal shows (clicks on it are refused), Cube holds while an excluded app or a consent/password prompt is on that display.
- **Always-on mode watches every display.** Each view (the window, or each display) keeps its own last check and last look. A check takes small captures of your display first, then the others left to right, and looks at full size at the first one that changed since its last look: still at most one model call per check. A display you're not on is looked at no more than every 20 s (`OTHER_DISPLAY_EVERY`), so a video or a scrolling log there costs little; a look Cube needs anyway (it acted there) doesn't wait. The prompt says when the display shown isn't the one with the window in front. Messages, resume and holds make a look at *your* display. There is no `display` action in always-on mode.
- Always-on, after a click into another app's window (on any display), focus goes back to the app you were in, unless you took over.
- A locked screen gives no display capture (it would be bare wallpaper; a single window still renders).

## Verified
- Unit tests: display ordering and choice (`cube-frame`), screen-mode prompt and tools, always-on prompt.
- `cube displays` on this box lists both displays with the right bounds. `cube shot --display 1|2` goes through ScreenCaptureKit (no fallback): 233 ms → 1440×810, 169 ms → 1440×935.
- With the screen unlocked: both displays capture with menu bar, dock and windows. With Firefox in front (taken as the terminal by `cube shot`), its window on display 2, partly covered, is gone: wallpaper shows where it stuck out.
- `cube at X Y` (new debug command): the accessibility hit test and the window list agree on app windows on both displays; on a menu bar only accessibility answers (the front app), on the Dock it answers Dock.
- `cube-linux` checks for `x86_64-unknown-linux-gnu`. `cube-cli` can't be cross-checked here: aws-lc-sys needs a Linux C compiler.

Always-on, live (Haiku 5.5, `cube ambient` with a throwaway HOME, ask before every action, nothing approved; told to only `tell` which display it sees and what's on it):
- Started from iTerm with iTerm in front: held ("you're in Cube's window"), as intended.
- With Firefox in front on the built-in display: "you're on the built-in display; watching your other display too", then a look at display 2 ("Firefox is the only app visible": the iTerm window running this session, on that display, was hidden) and 6 s later a first look at display 1 (Firefox's GitHub PR). Then no more looks in ~100 s: nothing changed once iTerm, which kept printing, was hidden. 2 model calls in total.
- The model also said "iTerm2 is partly visible" on display 1. The capture shows a Joplin window's edge there; iTerm is gone (window list at that point: iTerm 28362, Joplin 73).

## Not verified yet
- At first the session was **locked** (`CGSSessionScreenIsLocked = 1`): display captures (and Apple's `screencapture`) then show only the wallpaper, hence the guard.
- No model run yet in task mode: a task across two apps, `display 2`, a click into a background app's window on the other display.
- Nothing on Linux at runtime.

## Watch out
- A whole display changes more on its own (clocks, other apps), so always-on mode may look more often than in window mode; with N displays a check takes up to N small captures (pacing still keeps capture time to ~1/12).
- OCR is capped at 200 marks; a busy full screen can have more text than that.
