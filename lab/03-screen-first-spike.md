# 03: Screen-first spike (generic computer use)

Date: 2026-12-17. Code: `crates/cube-cli/src/agent.rs` (`cube agent`), `crates/cube-mac/src/{screen,input}.rs`, fixture `lab/fixtures/dialogue.html` (canvas only, no AX; serve with `python3 -m http.server 8765 --bind 127.0.0.1` in `lab/fixtures`).

## Built
- Capture of one window → JPEG (long side ≤1440) plus RGBA for diffing. 50–80 ms.
- `computer` tool: batches of 1–6 steps on a 0–1000 grid over the screenshot; `done`. Coordinate mapping uses the window bounds in global points, which also covers the second display.
- Change check after every step (near the point / elsewhere / none); a step with no effect stops the batch and is reported.
- Tiered click: tier 1 AXPress if a real control is under the point (hit test, only button-like roles); tier 2 pid-posted events; tier 3 global events with cursor restore (behind `--allow-cursor`).
- Debug commands: `cube shot`, `cube click X Y [--global|--borrow-focus|--no-window]`, `cube windows`.

## Results
1. **Pointing is good.** DeepSeek v4.1 Flash picked LANTERN at grid (415, 586); the true centre was (415, 586). Its first answer was right in every turn; delivery was the failure. (The eval only got through round 1, so there's no proper accuracy number yet.)
2. **Capture**: `CGWindowListCreateImage` still works on macOS 27.2 through dlsym (12–80 ms) but is obsoleted in the SDK. Port to ScreenCaptureKit before shipping.
3. **Safari (WebKit) ignores pid-posted mouse events. All variants failed:**
   | Variant | Result |
   |---|---|
   | pid events, Safari in background | ignored |
   | + window-number fields 91/92 stamped on the event | ignored |
   | + Safari made frontmost via AXFrontmost (verified), 60 ms or 400 ms settle | ignored |
   The one click that registered during the run was most likely the user's own accidental click on the page.
   VS Code (Electron) *did* accept pid-posted **keyboard** events in the background (lab note 02). Mouse vs keyboard and WebKit vs Chromium still need the matrix.
4. **Tier 3 hazard is real**: at the target point another app's window was on top of Safari, so a global click would have gone to the wrong app. Tier 3 must check that the target window is topmost at the point (CGWindowList order) or raise it first. It was **not** tested for that reason.
5. The model repeated a no-effect click with ±1 jitter despite the prompt. A code-level guard is needed (opensky's `repeats` check: same point within ~5 units → refuse).

## Tier 2 mouse matrix (pid-posted clicks, app in background, iTerm frontmost)
| App | Engine | Plain | + window-id stamp | + made frontmost |
|---|---|---|---|---|
| Safari | WebKit (canvas page) | ignored | ignored | ignored |
| Chrome | Chromium tab strip (native Views) | ignored | ignored | – |
| Calculator | AppKit/SwiftUI button "7" | ignored | ignored | – |
The coordinates were verified: an AX hit test at the click point returns `AXButton "7"`. **On macOS 27.2, CGEventPostToPid mouse events do nothing across engines**, while pid-posted *keyboard* events still work (VS Code, lab note 02).

## Tier 3 (borrowed cursor) on Calculator ✅
Checked first that Calculator's window was topmost at the point (`cube windows`, front-to-back order). A global click on "7" made the display read `7`, then `77` on a second run.
- The cursor is restored exactly (1696,1544 before and after) with `CGWarpMouseCursorPosition`.
- The click **activates the target app**, so tier 3 also has to restore focus: `ax::keep_focus` re-fronts the previous app with AXFrontmost. Verified: iTerm was frontmost before and after.
- The whole borrow (move, down/up, restore) takes ~150–200 ms.

## Implication
"Ghost" clicking without the cursor is app-dependent: AXPress works for native controls, and pid events work at least for keyboard input in Electron. For canvas and games the dependable path is **tier 3** (borrow the cursor, with the window on top). With tier 2 mouse dead on this OS, the tiers are effectively:
- **Tier 1 AXPress** via hit test: native and Electron controls, no cursor.
- **Keyboard via pid**: typing and shortcuts, no focus change.
- **Tier 3 borrowed cursor**: everything else (canvas, games, unlabeled UI).
So generic computer use needs tier 3 as a first-class, fast, visible path (the overlay pet says "borrowing your mouse"), not as a rare fallback.

## Next
- Tier 3 with a topmost check (raise via AXRaise if covered), then finish the 12-round pointing eval and the dialogue goal.
- A no-repeat guard in code.
- Click matrix: pid mouse events in Chrome, VS Code, Finder, Notes.
