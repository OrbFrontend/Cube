# 10: No target app; Cube works in the window in front

Date: 2026-12-17. Goal: simplicity and things that work. Picking a target app was more machinery than anyone needed, and it ruled out tasks across apps.

## What changed
- `cube agent GOAL` has no `--app`, `--pid`, `--window`, `--foreground` or `--web`. Each turn Cube works in the **front app's main window**. At start, that is the app you were in before the terminal (the app whose window is just below it).
- The model can switch apps itself: **`open_app "TextEdit"`** launches the app or switches to it, and the batch stops so the model looks at the new window first.
- Cube always works in the foreground (AppKit needs it, lab note 09). Focus goes back to the terminal at the end, also on errors.
- The Chromium/Electron accessibility wake-up happens automatically whenever Cube moves to a new app.
- Takeover: **any click or key press from you pauses** (Esc cancels). Moving the mouse alone doesn't.
- Kept: capturing one window (not the display), window-relative pixels and marks.
- Removed: `reveal` (`open_app` shows hidden apps), the `Foreground` guard, background-by-default.
- Code-only runs were `cube agent --code-only GOAL`; since removed: `--code` gives the same shell beside the screen tools.

## Fixes found by the new tests
| Symptom | Fix |
|---|---|
| A click into an empty text field said "NO visible change" (just a caret) and blocked that spot | If the text input under the click has keyboard focus afterwards, that is the effect |
| `type_text "PLUM-42"` said "NO visible change" though it typed | Typing and keys count a change above 0.03% of the window (a blinking caret is ~0.002%) |
| The model switched back to re-check what it had already seen | Prompt: what you noted stays true after switching apps |
| The model spent turns "verifying" a finished goal | Prompt: call `done` in the turn the screenshot shows it; nudge after one wait-only batch |
| A nameless field id (`a1`) couldn't be found again after the screen changed | Nameless controls are found again in the same spot |

## Results (Haiku 5.5, no flags except `--allow-cursor`)
| Test | Result |
|---|---|
| Across apps: hover the Chrome card for the code, open TextEdit, new document, type it | **5 turns, $0.0023**, text exact, focus back on iTerm (first try: 12 turns of re-checking) |
| TextEdit: select all, bold + underline (no `--foreground` needed now) | **3 turns, $0.0012**, all text bold |
| Dialogue goal in Chrome | `…>accepted` in 3 clicks, $0.0021 |

## Watch out
- "The app you were in before the terminal" is literally the window below it. In one run my test window was gone, and Cube started in **Microsoft Teams**. Its only step, a scroll, was refused because the point was covered, and nothing happened. Bring the app you mean to the front before starting.
