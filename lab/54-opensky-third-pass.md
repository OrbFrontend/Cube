# 54: opensky, third pass

Date: 2026-12-21. Source: github.com/saadkamal/opensky at `910c29d` (0.9.9, MIT). Every opensky commit predates `f460a24` (Cube's last port), so this pass looked for what lab 27 and `f460a24` left out, area by area: macOS, Windows, Linux and the task loop. Each finding was checked against Cube's code. Codex (gpt-6.3-astra) wrote the Windows and Linux changes and reviewed the rest twice.

Nothing here was run on a desktop. It is unit-tested and clippy-clean on all three OSes (`xcheck.sh`) only.

## Built

| # | Area | Gap | Change |
|---|---|---|---|
| 1 | core | The schema requires `effect` and allows 1–6 steps, but OpenAI-compatible routes don't enforce it. A step with no `effect` counted as `none` and skipped approval. An unknown key was refused only when its step came up, after the earlier steps had run (opensky 0dd125d) | `check_steps` in `Plan::new`: 1–6 steps, a known action offered in this mode (no `open_app` in always-on, `display` only on the whole screen), no unknown keys, `effect` in the enum, the keys of one shape with JSON types (a zoom: all four corners or none). A bad batch runs nothing and doesn't ask for approval. The model gets one `ERROR step N: …` line. Always-on asks again in a new look, up to 3 times in a row |
| 2 | core | Only step 1 was rechecked against the screen. `[click menu, click x,y]` clicked a guessed point on the new screen, and so did `[wait, click x,y]` with a dialog appearing (opensky `guard.js` pauses at any such click) | `Aim::guessed_redrawn`: for every step after the first, a click, hover or drag given by coordinates is skipped where the screen around the point differs from what the model saw by more than 15%. The square is a third of the frame's long side (at least 128 px). Off-frame parts count as unchanged. Ids are still relocated as before. Always-on compares with the frame the model saw, not with its own pre-action capture |
| 3 | mac | `AXUIElementSetMessagingTimeout` applies to one element ref. Only the app element had one, so every child, parent, hit and menu item waited the system's 6 s. A hung app stalled a 2500-node walk node by node (opensky fddc913 sets 40 ms on every element) | A `Limit` guard puts the timeout on the app and, through a thread-local, on every element read under it (`elements`, `parent`, `element_at`, menu bar, main window, `ChromeMap`). `snapshot` stops at 8× the per-call timeout (2 s for a look's walk; Firefox's takes ~470 ms, lab 38). `press_element` and `focus_element` wait 1.5 s. A menu press that times out counts as sent, and the look after it tells; it isn't retried. A menu item whose modifiers couldn't be read never matches a shortcut (0 would have made Cmd+Shift+S match Cmd+S) |
| 4 | mac | Calculator and other apps without a text view read only an event's first character, so `38*12-17` arrived as `3` (opensky 27ba3b3). Cube sent 12 UTF-16 units per event, split by code point | Text of up to 60 characters, or with no letters, goes one character per event (~16 ms each). Longer text is grouped as before. Groups are now cut at grapheme boundaries (`unicode-segmentation`), so accents, skin tones and joined emoji stay whole. A CRLF line no longer types its `\r` |
| 5 | Windows | Modifiers you hold combined with Cube's input: Ctrl+S became Ctrl+Shift+S, a click became a Ctrl-click. The idle wait checks mouse buttons only, and the hook ignores lone modifiers. X11 already waited (lab 27 #7) | `wait_modifiers_up` polls `GetAsyncKeyState` for left and right Shift, Ctrl, Alt and Win only (opensky: IME and media keys can read as down forever). It waits up to 1.5 s, then refuses with X11's wording. It runs before keys, typing, and real-input clicks, drags and scrolls. Posted mouse messages carry their own flags, so they skip it |
| 6 | Linux | X11 waited for modifiers before keys, but not before clicks, drags or scrolls (opensky `--clearmodifiers`) | The same wait runs before all of them, on X11 only. The portal has no `QueryKeymap` |
| 7 | Linux | The portal restore token was saved before the streams were checked. A grant Cube couldn't place (a KDE workspace stream matching no output, a 0×0 size) was restored silently on every run, and `cube setup` couldn't get out of it (opensky 41606a7) | The token is kept only with a placed monitor (and both devices, for input). Otherwise it is removed. A stream without a size is dropped. `ask_input_again` asks once more after such a failure |

## Left for a machine

Each of these needs a real desktop:

- **mac 3**: a hung app (SIGSTOP) during `cube ax` and a look.
- **mac 4**: Calculator, `cube type --pid <Calculator> "38*12-17"`.
- **Windows 5**: hold Ctrl during `cube type`.
- **Linux 7**: a share Cube can't place, on two-monitor KDE.

Item 2's threshold is unmeasured.

## Not done

- **Windows**:
  - Store (MSIX) apps can't be opened: `open_app` has no `shell:AppsFolder\<AUMID>` route (opensky a049faf).
  - Clicks round to the wrong pixel (x=1 on a 1920 px desktop lands on 0), and the move, press and release go in separate `SendInput` calls (opensky 9df9494).
  - The ghost's capture exclusion isn't read back: before Windows 10 2004 it would appear in screenshots (opensky 876d2df).
  - Notepad may repeat characters (opensky f222e50); measure first.
- **Task mode**: input during the model call is caught only after step 1. Ambient's pid and window check before step 1 could be ported.
- **Stop inside long loops**: X11 key-by-key typing, and the wheel loop on Linux (opensky ca41768, 8b67db9).
- **State checks**: toggles, tabs and radios should confirm their state flipped (opensky edc940f). This needs a `state_of` in `contract.rs`.
- **Ids after a wait**: an id step after a `wait` isn't relocated, because nothing "changed", even if a dialog covered it (found by Codex, older than this pass).
- **Repeats**: typing the same text again after it showed no effect (dead spots for `type_text`).
- **Model errors**: a choice-level error or `finish_reason: "error"` is answered with the "no tool call" nudge (opensky 0210af6).
- **mac speed**: walk `AXVisibleChildren`, and read `AXValue` and actions only where needed. Measure on a long Music or Finder list first.
- **Smaller ones**:
  - The X11 keymap is cached for the process's life.
  - The generic Linux route takes the first ACTIVE frame.
  - Unnamed traffic-light buttons are dropped from the controls.
  - A tab click waits 300 ms for the new document (opensky c7d2c0d).

Not worth porting:
- clipboard-paste safety (Cube types, it never pastes);
- opensky's PowerShell and Python helpers;
- Electron pixel and focus fixes;
- AppImage;
- CI fixtures;
- GNOME layout guessing (lab 27 chose c).
