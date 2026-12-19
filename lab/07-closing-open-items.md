# 07: Closing the open items from note 06

Date: 2026-12-17.

## 1. ScreenCaptureKit ✅
`screen::capture` now uses `SCShareableContent` → `SCContentFilter(desktopIndependentWindow:)` → `SCScreenshotManager.captureImage`, falling back to `CGWindowListCreateImage` only if SCK fails (warned once). ~130 ms per 1301×859 window (legacy: 50–80 ms); colours correct (BGRA is handled by CGContextDrawImage). Completion handlers arrive on SCK queues; the main thread pumps its run loop while waiting, so a main-queue delivery can't deadlock.

## 2. Visible ghost + yielding to the user ✅
- `cube_mac::overlay::Overlay`: a borderless, click-through, screen-saver-level window (stock NSBox and NSTextField, no custom drawing). The process runs as an *accessory* app, so it gets no Dock icon and never takes focus. It glides to the target (ease-out, ~200 ms), then pulses on action. It is blue with "Cube · pressing" for tier 1 and **orange with "Cube · borrowing your mouse"** for tier 3. `cube ghost` demos it. The overlay is layer 1000, so `topmost_at` (layer-0 windows) and window capture ignore it.
- Takeover: `input::user_idle_secs()` uses `CGEventSourceSecondsSinceLastEventType(HIDSystemState)` and discounts Cube's own posted events (`mark_our_input`). Before any tier 3 borrow, the agent waits for ≥1 s of user idle (up to 8 s), else reports `DEFERRED` (not counted as a dead click).
- Not done: Esc-to-cancel hotkey and "you took control → pause" mid-batch (needs an event tap; Input Monitoring is granted).

## 3. Approval + audit ✅ (with a lesson)
- Each step declares `effect` (none/send/submit/pay/delete/install/settings). A non-none effect, or `--approve all`, prompts on `/dev/tty`; **no terminal means denied**.
- **The model's own effect labels can't be trusted.** Haiku 5.5 labelled "Sharing is fine. (Pay 3 silver)" as `none` and paid. Backstop in code: before a batch runs, the text each click will touch (OCR mark, else AX label under the point) is matched against risky words (pay, buy, checkout, send, submit, delete, install, confirm, sign in…). A hit forces approval as `inferred:<word>`. Re-run: the batch was refused, and Haiku stopped with `success=false` without retrying.
- Audit: JSON lines in `~/Library/Application Support/Cube/audit.jsonl`. Per batch: goal, model, window, note, steps, effects, approval_needed, approved. Per step: action and result. Plus `done`. No screenshots or OCR text are stored.

## 4. Chromium/Electron AX wake-up, settled ✅
Fresh Chrome launch on `lab/fixtures/buttons.html` (7 DOM controls): **0 visible to AX before**, **7 after** setting AXManualAccessibility/AXEnhancedUserInterface. The wake-up is required (Electron uses the same Chromium AX and `AXManualAccessibility`).

## 5. AX agent window scoping ✅ / quality ⚠️
- Snapshots keep only the main window and the menu bar. Menu commands borrow *focus* (AXFrontmost, then restore) so a background Electron app routes them to its window. Re-run on VS Code: **no stray window** (2 windows before and after).
- But the AX-only agent remained sloppy with Haiku: it set AXValue on the *tab* rather than the editor, chased shifting `e` ids, and reopened New Text File twice. That left one empty Untitled tab, which was closed afterwards. Focus also ended on VS Code: pressing a VS Code tab seems to activate the app, so `keep_focus` captured VS Code as "previous". The screen-first agent is the main path now; the AX agent stays as a fast path and reference.

## End-to-end (screen-first, all of the above on)
Dialogue goal, Claude Haiku 5.5, SCK capture, OCR marks, ghost, idle check, audit: `start>news>job>accepted` in 3 clicks, `done`, 8.8 s model time, $0.0018, 10 audit lines.

## Still open (deliberately)
- Esc / takeover-pause via an event tap; a real approval panel in the pet UI (M4); the `sandbox-exec` profile for shell tools; OCR text stays out of the audit log by design.
