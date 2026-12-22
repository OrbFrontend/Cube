# 59: opensky, fourth pass

Date: 2026-12-22. Source: github.com/saadkamal/opensky at `8576f42` (PR #613), the six commits after `910c29d`, where lab 54 stopped. Each was read against Cube's code.

Nothing here was run on a desktop: unit tests, and clippy on all three OSes (`xcheck.sh`), only.

## Built

| # | Area | Gap | Change |
|---|---|---|---|
| 1 | Windows | `click` and `drag` moved the pointer, waited 30–40 ms, then pressed wherever it was. A nudge of the mouse in between took the click elsewhere (opensky 8be06d3) | `Pin` confines the pointer to its pixel (`ClipCursor`) and checks it before every press. A miss is an error that says how many clicks were sent. The confinement before is put back, unless the click made the app set its own (games) |
| 2 | Windows | Lab 54's rounding: with `65535 / (size - 1)`, some pixels land one to the left or above. By calculation 7 of 1920, 28 of 3840 and 39 of 4480 | `absolute` rounds up over 65,536 steps, as Windows rounds down. The test covers every pixel of nine sizes |
| 3 | Linux | The same gap before a press | `press_at` reads the pointer first on X11 and Hyprland, and refuses when it is more than 2 px off. KDE, GNOME and the other Wayland desktops are left alone: their position comes late or not at all |
| 4 | Hyprland | `wtype` can type other characters into XWayland windows (opensky ff43159). `vinput` types the same way: a virtual keyboard with its own keymap | `type_text` refuses there, after trying accessibility, and tells the model why |
| 5 | voice | Loudness was plain RMS, so a 1 ms key tap (0.205 over a 20 ms frame) beat the threshold (0.01). Five taps counted as having spoken, and taps after you spoke kept the recording open (opensky 34baef5) | Each sample counts for at most 4× the threshold, in detection only: the tap gives 0.0089. Opensky caps only the start of speech; Cube caps the pause after it too |

## Left for a machine

- **Hyprland 4**: does `vinput` really garble text in an XWayland app? If it doesn't, drop the refusal. If it does, try typing through XTest (`x11.rs`) on XWayland's display. Shortcuts with a character (Ctrl+C) use the same keymap and aren't refused: test those too. Sway and niri aren't covered (no XWayland flag is read there).
- **Windows 1**: click while moving the mouse; a game that confines the pointer on click.
- **Voice 5**: real key taps last longer than 1 ms. Record some, and quiet speech.

## Not needed

- Capping failed PowerShell helper starts: Cube has no such helper for its controls.
- Waiting for a fresh video frame after a scroll: Cube waits for a still screen before each look (lab 52).
- Focus before each character on Hyprland: `Focus::press` does it.
- Points off the desktop, input Windows accepts only partly: already errors.
- Stop during model waits: Esc cancels the request.
- Slow speech previews: Cube has none.
- Electron's early X11 launch and screen ids, setup screens, Mac packaging.
