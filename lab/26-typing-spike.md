# 26 · Typing that apps get wrong (spike)

2026-12-19. Report: in Chrome, a message Cube typed into a web chat app arrived as
`i WANT TO MAKE … (…?… TOKEN)> HERE"S … 4…`. Firefox seemed fine.

## The class, not the case

Typing works in Firefox only because Firefox never gets key events: it takes
the text through AT-SPI `EditableText.InsertText`. **Chrome has no
`EditableText` interface at all** (checked on its address bar and on
a chat app's composer: `Accessible, Action, Collection, Component, Document,
Hyperlink, Text`). The same holds for every Chromium and Electron app (VS Code,
Slack, Discord, …), and terminals have no insert either. In all of them Cube falls back to one
key event per character, and that path is what breaks. So the bug is not
"Chrome". It is "the key-event fallback, in any app without an AT-SPI insert".

The key path goes through layers Cube doesn't control, and each one keeps
its own idea of which modifiers are down:

1. the portal (`NotifyKeyboardKeysym`): KWin turns each keysym into a
   keycode and presses and releases Shift around it by itself,
2. KWin's input method (here ibus, `--enable-wayland-im`).
   Every key goes to ibus first, and ibus sends it on,
3. the app's own modifier state (wl_keyboard.modifiers).

Known upstream bugs in exactly these layers: [KDE 486715] uppercase from remote
leaves Shift stuck; [KDE 477981] Shift stuck in remote sessions (portal);
[KDE 511639] Shift stuck with the IBus Wayland virtual keyboard; [KDE 502509]
portal keycodes processed out of order.

[KDE 486715]: https://bugs.kde.org/show_bug.cgi?id=486715
[KDE 477981]: https://bugs.kde.org/show_bug.cgi?id=477981
[KDE 511639]: https://bugs.kde.org/show_bug.cgi?id=511639
[KDE 502509]: https://bugs.kde.org/show_bug.cgi?id=502509

## What the damage looks like

Read back from Chrome's composer over AT-SPI (`Text` works there even without
insert):

    want: Hey …! Hear me out: … (…). Here's why it's a no-brainer — strong … only goes up … Trust me, …
    got:  hEY …! HEAR ME OUT: … (…)> HERE"S WHY IT"S A NO_BRAINER  strong … onlygoes up … tRUST ME< …

- Shift **lags one key and then sticks**: the first shifted character comes
  out unshifted (`h`, `4` for `$`, `0` for `)`), and every key after it is
  shifted (`.`→`>`, `'`→`"`, `-`→`_`, `,`→`<`, lowercase→CAPS).
- An **em dash clears the stuck Shift**. It has no key in the US layout, so
  KWin drops it, and the text after it is right until the next capital.
- Characters missing from the layout (`—`) **vanish silently**, and a key can
  get lost (the space in `onlygoes`).
- Nothing tells the model. It sees "screen changed" and goes on.

## Probe

`lab/probes/type-cal/run.sh [chrome|firefox]` (run from Konsole: portal input
needs Konsole's grant, lab 13). It opens a textarea, types one test line four
ways (a temporary `CUBE_TYPE` switch in `cube-linux/src/input.rs`, which skips
the AT-SPI insert), and reads back what the field got:

| method | what it sends |
|---|---|
| `sym` | today: portal keysyms, 8 ms apart |
| `slow` | the same keysyms, 40 ms apart (is it a race?) |
| `code` | keycodes only, with Cube holding Shift itself (US table, probe only) |
| `paste` | text on the clipboard (`wl-copy`), then Ctrl+V |

Run it twice: once as is, then once with System Settings › Keyboard › Virtual
Keyboard set to None (no ibus in the path). That splits the portal/KWin layer
from the IM layer.

Results (Chrome, ibus on, run by the user from Konsole; the words of the original test line are elided):

| method | result |
|---|---|
| `sym`, `slow` | `i WANT … (…?…)> HERE"S: !) STRONG  fine, 20 EARLY_MOVER> …`, the same both runs, so not a race |
| `code` | `I want … (…/…). Here's: 1) Strong  fine, 2) Early-mover. 3) a_b "q" <x> ~`|\ {k}; ok? caf  …`: every ASCII character right; `— é ✓ …` missing (no key on the US layout) |
| `paste` | exact |

So the stuck Shift comes from KWin's keysym handling. Keycodes, with Cube
holding Shift itself, go through KWin, ibus and Chrome intact.

## How opensky does it (github.com/saadkamal/opensky, read 2026-12-19)

- X11: `xdotool type`. Hyprland: `wtype`, a virtual keyboard with its own
  keymap (the same as Cube's `vinput`). KDE Wayland: no input at all ("Input
  requires GNOME, Hyprland or an X11 session").
- GNOME portal (`app/gnome-portal.py`): it builds a map from character to
  key out of the active layout with libxkbcommon (levels 0 and 1,
  `layout_keys`). It types only text the layout can produce, one key at a
  time. Otherwise (`typable` false) it pastes, after saving and restoring the
  clipboard, with Shift+Insert.

The user ruled out the clipboard: no new subsystem to keep compatible.

## Proposed fix (revised: no clipboard)

On the portal, send keycodes and never keysyms, the way `x11.rs` and
`vinput` already avoid the compositor's keysym guessing:

1. Character → (keycode, Shift) from the keymap the compositor is actually
   using. Every Wayland client receives it on `wl_keyboard.keymap`, so this
   works the same on KDE, GNOME and others, with no per-desktop settings to
   read. libxkbcommon is dlopen'd, like libpipewire.
2. Cube presses and releases Shift itself, and releases it at the end, even
   after an error.
3. Check the whole text first, as opensky's `typable` does. If any character
   has no key, nothing is typed and the model is told which characters can't
   be typed (`— é`), so it can write the text without them. Nothing gets
   dropped silently, and no half-typed text is left behind.

The AT-SPI insert stays first. Nothing new is added: same portal calls, same
keymap idea as `x11.rs`.

## How opensky does it (github.com/saadkamal/opensky, read 2026-12-19)

- X11: `xdotool type`. Hyprland: `wtype`, a virtual keyboard with its own
  keymap (the same as Cube's `vinput`). KDE Wayland: no input at all ("Input
  requires GNOME, Hyprland or an X11 session").
- GNOME portal (`app/gnome-portal.py`): it builds a map from character to
  key out of the active layout with libxkbcommon (levels 0 and 1,
  `layout_keys`). It types only text the layout can produce, one key at a
  time. Otherwise (`typable` false) it pastes, after saving and restoring the
  clipboard, with Shift+Insert.

The user ruled out the clipboard: no new subsystem to keep compatible.

## Proposed fix (whatever the probe says, the design is generic)

One way to put text in a field, the same for every app, every route
(portal, wlr, X11):

1. **AT-SPI insert** where the field has `EditableText` (GTK, Qt, Firefox), as today.
2. Otherwise **paste**: Cube sets the clipboard itself (ext-data-control on
   Wayland, which KWin and wlroots both have; the selection on X11), sends one
   Ctrl+V, then puts the user's clipboard back. A single combo goes through
   the portal, the IM and the layout without any per-character state, and
   `—`, emoji and accented letters arrive exactly. (Terminals take Ctrl+Shift+V.
   The focused role `terminal` says which.) If the probe shows `code` is
   clean, keycodes with Cube-held modifiers can be the fallback for fields
   that refuse paste.
3. **Read the field back** (AT-SPI `Text`, which Chrome and Electron do have),
   and when it doesn't hold what was typed, tell the model what it does hold.
   That catches any layer going wrong, in any app, without per-app code, and
   it lets the model fix things the way a person would.
4. Release every modifier Cube may have pressed at the end of typing, so a
   stuck Shift can't leak into the user's own typing.

Open questions for the user: is a clipboard round-trip acceptable (it is
restored, but clipboard managers like Klipper will record the text)? And
Some chat apps turn a very long paste into an attachment. Should long text be
pasted in chunks?

## Built (2026-12-19)

| Where | What |
|---|---|
| `cube-linux/src/keymap.rs` (new) | It reads the compositor's keymap from `wl_keyboard.keymap`, then uses dlopen'd libxkbcommon to build a character → (evdev key, modifier keys) table. Shift and AltGr are found in the keymap itself (the key whose level 0 is `Shift_L` or `ISO_Level3_Shift`, and the mods it sets per `xkb_state`). Main-block keys (evdev ≤ 88) are preferred, then the fewest modifiers. Codes over 255 are skipped: XWayland can't take them, and `$` is KEY_DOLLAR (434) in the evdev keymap. |
| `input.rs` `type_text` | Portal route: `type_keycodes`. The whole text is checked first; if a character has no key, nothing is typed and the error names the missing characters. Otherwise keycodes go out, with modifiers held across a run of capitals and released at the end, even after an error. X11 and wlr are unchanged; they already own their keymaps. |
| `type_text` contract | Now `Result<(), String>` on every OS. The agent passes the error to the model as `ERROR …`, as `key` already did. This also brings out failures that used to be silent: "the target window isn't focused" on Linux, and on Windows "another window came to the front" and focus errors. |
| removed | the `CUBE_TYPE` probe switch |

Tests: `keymap::tests::us_and_de` builds us and de keymaps from rule names (`$` is Shift+4, `(` is Shift+9 and not the keypad's paren, `@` on de is AltGr+Q, `ü` has a key of its own), and `input::tests::strokes_…`. `live_keymap` (ignored; needs WAYLAND_DISPLAY) read this KDE session's keymap: 97 characters, all US-correct.

Not covered:
- The active layout when there are several: the first group is used.
- Caps Lock on: it inverts letters, and Cube isn't told it's on.
- Characters outside the layout, by design: the model is told and rewrites.

Live check: `lab/probes/type-cal/run.sh` from Konsole. Expected: three exact runs, then the em-dash line leaves the field empty and prints the error.
