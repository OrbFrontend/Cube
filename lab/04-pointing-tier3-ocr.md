# 04: Tier 3 in the loop, pointing accuracy, OCR marks

Date: 2026-12-17. Chrome, canvas fixture (`lab/fixtures/dialogue.html`), `cube agent --allow-cursor`.
Probes: `lab/probes/ocr/ocr.swift` (Apple Vision OCR), `lab/probes/ocr/ab.py` (A/B on saved frames).

## Agent changes
- Tier 3 clicks first check that the target window is topmost at the point (`screen::topmost_at`), raise it with AXRaise if it's covered, and refuse if it's still covered. Focus is restored after every borrowed click.
- With `--allow-cursor`, coordinate clicks go tier 1 (AXPress hit test) → tier 3; tier 2 mouse is skipped (dead on macOS 27, note 03).
- No-repeat guard in code: a pointer action within 5 grid units of one that had no visible effect is refused until the screen changes. It fired in the dialogue run (`BLOCKED: same action at this spot…`).

## Live runs
| Run | Delivery | Outcome |
|---|---|---|
| Pointing eval, 12 rounds | 12/12 clicks delivered by tier 3, focus and cursor restored | **4/12 hits** |
| Dialogue goal ("learn about the caravan, accept the job, don't pay for a room") | 4 of 10 clicks changed the screen | **Failed**: ended at `start>room>paid>start>room` (it paid for a room) |
Both failures were pointing errors, not delivery: e.g. SILVER at grid (483, 843), and the model clicked (371, 844), with y right and x off by 112.

## A/B on the saved frames (same model, one call each)
| Method | Hits |
|---|---|
| Grid coordinates (0–1000) | **5/11** |
| Pick an OCR text id (Apple Vision, local) | **11/11** |
- OCR recall: the target word was found on 11 of 13 target frames; it missed two tiny (size 0.5) words, RAVEN and BRIDGE.
- OCR cost: ~0.2 s per frame including process start, local, free. It also reads the 7-px "SILVER".

## Conclusion
DeepSeek v4.1 Flash *reads* the screen well but *points* poorly on x. Generic fix: **OCR marks**. Each turn, run Vision OCR on the frame, give the model a numbered text list (`t12 "Have you heard any news?" at (184,783)`), and let it click by text id; fall back to grid coordinates for non-text targets. This is the same idea as opensky's tesseract pointing, but the model picks from the list rather than asking for a single match.

## Next
Port OCR into `cube-mac` (objc2-vision, no helper process), add `click_text` to the `computer` tool, and re-run both live tests.
