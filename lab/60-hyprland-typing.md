# 60: Typing on Hyprland pressed media keys

Date: 2026-12-22. Goal: lab 59 refused typing into XWayland apps on Hyprland because opensky saw `wtype` garble it there. Does `vinput`? Box: the Arch VM from lab 27, Hyprland 0.57.2 with its default config.

## Found

XWayland wasn't the problem: typing was broken in every app. `vinput` gave each character a keycode of its own from 200 up. On a normal keyboard those are media and brightness keys, and Hyprland matches binds by keycode on the user's layout, not on the virtual keyboard's keymap.

- `Hello, World!` came out as `Hello, Worl`, the same in all five XWayland apps. The missing characters had pressed the user's binds: three short texts ran `playerctl play-pause` 4 times and changed the brightness 3 times.
- Chromium on Wayland lost most of the text. With every keycode typing a character, it took none above 66.
- Super+V sent by Cube didn't reach Hyprland's own bind, as `v` wasn't on the V key.

XTest on XWayland's display is no way around it: it loses Shift (`hello, world1`).

## Built

- `vinput`'s keymap is a US keyboard: ASCII on its usual keys, with Shift. Other characters go on AltGr and AltGr+Shift of the same 47 keys, 94 places. People type with these keys, so they aren't bound bare.
- A text with more than 94 other characters is typed in parts, each with its own keymap, 200 ms apart so an X11 app has read the last part.
- The refusal is gone.

| | Before | After |
|---|---|---|
| Three texts (ASCII, symbols, `café ß ệ € 你好`): xterm, Tk, GTK 3, Firefox, Chromium on XWayland | 0/20 | 15/15 |
| The same, Chromium on Wayland | 0/4 | 3/3 |
| The same, Firefox on Wayland | – | 3/3 |
| Binds run while typing | 7 in one run | 0 |
| Super+V runs Hyprland's bind | no | yes |
| Ctrl+A, X, V in Chromium on Wayland | V failed | ✅ |
| 250 different Chinese characters; a text that overflows the one before (xterm, GTK 3, Chromium on both) | – | exact |
| Sway 1.12, headless, foot | – | exact |

The prototype was also exact with the user's layout set to Russian and to French (xterm, Chromium on both).

## Left

- A real Shift tapped while Cube types can shift a character (2 of 312 with six key taps), in Wayland apps too: the compositor merges both keyboards. Characters used to need no Shift.
- Super+letter shortcuts use the US place of the letter, so on AZERTY some still miss Hyprland's binds.
- niri: same code, not run. `wtype` itself wasn't run, so opensky's garbling may have another cause.
