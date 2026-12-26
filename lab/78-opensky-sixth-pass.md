# 78: opensky, sixth pass

Date: 2026-12-26. Source: github.com/saadkamal/opensky at `a1515a1` (19 commits after 0.9.17, MIT), the 88 commits after `e989d92`, where lab 74 stopped; 51 without the merges. Commit messages were all read; the diffs only where Cube could have the same problem.

Checked by unit tests on Windows and clippy for all three OSes. Not tried on a desktop, with Whisper's weights or against DeepSeek's API. The Mac's text splitting ran on Windows, in a small crate with the same code.

## Built

| # | Area | Gap | Change |
|---|---|---|---|
| 1 | Windows | With the mouse buttons swapped in Windows' settings, Windows swaps what a program sends too: Cube's click was a right click (opensky 0346302) | `press` reads `SM_SWAPBUTTON` each time and sends the other button. Posted clicks name the button that arrives, so they stay as they were |
| 2 | Windows | While an app with more rights is in front, Windows drops input for every window, but Cube only checked the one it aimed at (opensky c046877) | The app in front is checked too, before a real click and when Cube can't bring its app forward, and the model is told why. Compared by integrity level instead of "elevated or not", which also covers an app above an elevated Cube |
| 3 | macOS | Two quick spaces become a full stop, and a single one can count as the second; Cube sent spaces on their own (opensky e2b1596) | A space goes in the event of the text before it. One at the very start is still alone, as in opensky |
| 4 | macOS | The first click in a window in the background only brings it forward. Cube took that for the click's effect (opensky e3f2401) | New in the platform interface: `ax::takes_click`. Where it says no, a real click brings the window forward first and looks again; if the point then shows something else, nothing is clicked and the model is told. Palettes take the first click, so they are left alone. Windows and Linux always say yes |
| 5 | voice | Cube stopped listening after 30 s, Whisper's window, in the middle of a sentence. `cube hear FILE` read only the first 30 s (opensky a1e4043) | Up to 2 minutes, and files of any length. Cut in the quietest 0.2 s of the last 10 s before each limit. The first part's language counts for the rest. Finished parts aren't read again when you go on after a pause, and the recording is converted to 16 kHz only where it is new (2 minutes at once: 0.75 s) |
| 6 | DeepSeek | With tools, its API wants `reasoning_content` on every earlier reply, else HTTP 400 by its docs. A session begun with another model, or Keep reasoning off, has replies without (opensky c32dcb3) | `Dialect::DeepSeek` for `deepseek.com`: an empty one is added in the request; the saved session stays as it was. `chat_template_kwargs` no longer goes there |

## Left for a machine

- **Windows 1**: a click, a right click and a drag with the buttons swapped.
- **Windows 2**: a click and typing while an administrator's app is in front. Also a full-screen Remote Desktop: it takes every key, so Esc may not reach Cube (opensky 0d5a3d2).
- **macOS 3**: prose with spaces in TextEdit, with the full-stop shortcut on; Calculator.
- **macOS 4**: a click in a background window with Borrow cursor and a full display. Drags that start in one aren't covered.
- **Voice 5**: more than 30 s of real speech, and a pause after the first cut.
- **DeepSeek 6**: a session that goes there from another model.
- X11 with swapped buttons (`xmodmap`): not looked into.

## Not needed

- Late shortcuts (74aea24): Cube looks again at 650 ms.
- Live video refused on Windows (fb3a84d): Cube reads the screen with GDI and Desktop Duplication, and falls back to GDI.
- Busy Windows apps and window borders (d38d6f1): Cube's walk outlasts a control that vanishes, and it measures the visible frame.
- The wait before each picture (9d2e61a), the Mac's keyboard helper (f1ba7e2): Cube has neither.
- Impossible close-ups (7ff8922): the error already goes to the model.
- Which steps cost nothing (b801cfa, 2942122): "none" is already first in `effect`. The new wording would need replays.
- Reasoning between tasks (3faf676): Cube already sends it back to the model that wrote it.
- Typing over SSH (f59d28e), KDE on Wayland (2329ed0), numbers in lists (41e3417), a busy server or no credit (5207d05): Cube handles them.
- Long approvals (afca2b0) and their time limit (a5b6853): in Cube's terminal the choices stay in view under text that scrolls, and a request expires. Questions wait on purpose.
- The pause after 20 rounds (1f87257): always-on has no such limit, and `cube agent` has `--steps`.
- Built-in spoken commands and names of keys, a spoken Stop, Gemini Live, the bar, setup, translations, guides and releases.
