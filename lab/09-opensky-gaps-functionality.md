# 09: opensky comparison, functional gaps closed

Date: 2026-12-17. The default model is now **Claude Haiku 5.5** (`anthropic/claude-haiku-5.5`); DeepSeek Flash was too inaccurate.
Fixtures: `lab/fixtures/pointer.html` (new: slider, drag-to-target, hover reveal; `?anim=1` adds a moving background), `dialogue.html`. Serve both with `python3 -m http.server 8765 --bind 127.0.0.1` in `lab/fixtures`.

Safety gaps from the comparison were left alone by request: keys and typing skip the risky-word check, the risky-word list is short, nothing is re-checked after approval, and there is no secure-field guard.

## Changes
| Area | Change |
|---|---|
| Coordinates | The model now uses **pixels of the screenshot it sees**; the 0–1000 grid stays internal. Haiku's notes showed it thinking in pixels, then sending those numbers as grid values |
| Marks | Accessibility controls OCR can't name (icon buttons, empty fields) are listed as `a1…` next to the OCR text `t1…`, from one walk of the target window (5–50 ms); controls whose text OCR already lists are dropped |
| Stale ids | After the screen changes mid-batch, an id is looked up again (same text or name, within ~4% of the window) instead of the step being skipped |
| New actions | `hover`, `drag` (tier 3), `menu` ("Edit > Select All"); keys home/end/pageup/pagedown/forwarddelete/f1–f12 |
| Cmd shortcuts | Routed through the app's menu when an item has that key equivalent (AppKit ignores pid-posted Cmd shortcuts in the background; plain keys work) |
| Text fields | Without the cursor, a click on a text input sets `AXFocused` (tier 1) |
| Hidden apps | A hidden app or minimized window is revealed (not activated) so it can be captured |
| `--foreground` | Keeps the target app active for the run, and focus goes back at the end, even on error |
| Effect check | "No change" only after a second sample; a change only far from the point counts as nothing when the scene animates by itself |
| AXPress | A timed-out press (CannotComplete) is never followed by a coordinate click |
| Robustness | An unusable model reply costs a turn, not the run (2 retries); after 2 wait-only batches the model is told to act or call `done` |
| Typing | 12 UTF-16 units per event (opensky's approach): 161 chars incl. emoji and CJK in 380 ms, exact |
| `frontmost_pid` | Falls back to NSWorkspace: the system-wide `AXFocusedApplication` failed with -25204 here, which also broke focus restore |
| Debug | `cube hover`, `cube type`, `cube key`, `cube menu [--focus] [--list]`, `cube shot --window` |
| Tests | 7 unit tests (combos, typing chunks, grid round-trip, diff, effect judging, mark lookup and relocation) |

## Results (Haiku 5.5)
| Test | Before | After |
|---|---|---|
| pointer.html: slider ≈70, crate into zone, hover reveals code | grid: 12 turns, hover never worked | **3 turns, all three, $0.0015** |
| pointer.html?anim=1, incl. a click on empty space | empty click counted as an effect | judged "animating elsewhere, probably did nothing"; goal met in 6 turns |
| 12-round pointing eval, seed 3 | 12/12 (grid) | **12/12** (pixels), $0.0070 |
| Dialogue goal | `…>accepted` in 3 clicks | same, $0.0020 |
| TextEdit: select all, bold + underline via toolbar | – | background: Select All works, **Bold silently doesn't**; `--foreground`: done in 3 turns, all text bold |

## Findings
1. **AppKit needs the app really active** for menu commands and nil-targeted actions such as Bold (sent to the first responder of the key window). In the background, AXPress on the Bold button reports success and toggles the button, but the text doesn't change. Underline happened to work.
2. **Activation lags.** After the frontmost switch, TextEdit needs **~0.75 s** before menu commands are routed. A press before that does nothing. The readiness signal: the item's `AXEnabled` turns true once AppKit re-validates the menus. Menu items of a background app report disabled, which is stale.
3. **Activating another app from a CLI**: on macOS 14+ (cooperative activation), `NSRunningApplication activate` from our process did not work. An Apple Event `activate` does, because the app activates itself. AXFrontmost leaves the app frontmost but not ready.
4. Hover works on background Chrome via a global mouse-moved event. The page saw `mousemove` while iTerm stayed frontmost.

## Still open
- The per-press focus borrow costs ~1.2 s per menu command. VS Code (Electron) wasn't re-run with Cmd shortcuts now routed through the menu (lab 07 verified the focus-borrow press there).
- Local VLM end to end; the pet app (M4); local commands and saved workflows (opensky's `workflows.js`).
