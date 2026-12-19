# 06: Closing the gaps from note 05

Date: 2026-12-17. Chrome, canvas fixture, tier 3 delivery, OCR marks.

## Changes
- **Window targeting**: `--window ID|TITLE`; the default is now the app's AX main window, matched to a CG window by frame (`screen::pick_window`), not the first on-screen window.
- **Content vs app UI**: each OCR mark is hit-tested with AX (`ax::is_chrome_at`). Marks under AXToolbar, AXTabGroup, AXMenuBar or tab buttons are listed separately as `APP UI (tabs/toolbars, not your content)`. Without an AX tree (games), everything counts as content.
- **Notes**: `computer`/`done` take a one-sentence `note`, which is echoed into the next turn's history.
- **Transport retries**: up to 3 attempts on dropped connections or truncated bodies; API errors are not retried.
- `--model` flag; clippy clean.

## Results
| Run | Model | Outcome | Clicks | Model time | Cost |
|---|---|---|---|---|---|
| Dialogue, clean start | DeepSeek v4.1 Flash | ❌ looped through topics for 10 turns, never accepted | 10, all on target | 25 s | $0.0022 |
| Dialogue, clean start | **Claude Haiku 5.5** | ✅ `start>news>job>accepted`, then `done` with an accurate summary | 3, all on target | 8 s | $0.0017 |
| Pointing eval, seed 3 | **Claude Haiku 5.5** | ✅ **12/12** (Flash: 4/12 with grid coords, 10/12 with OCR) | 12 | 29 s | $0.0069 |
- Haiku hit the two tiny words OCR misses (RAVEN, BRIDGE) with grid coordinates, so its own pointing is good as well.
- Flash with notes still chose to "explore" and reload despite the prompt; earlier (run 4/5) it also lost context when a run was split. Notes fixed the context loss *within* a run.
- Starting from Chrome's "What's New" tab, Flash found and switched to the right tab by itself; the tab titles were correctly listed as APP UI.

## Takeaways
- Pointing is solved by OCR marks plus a fallback to coordinates; delivery is solved by tier 3 with the topmost check and focus/cursor restore.
- **Model choice matters more than prompt tweaks for decisions.** Haiku 5.5 costs about the same per token as Flash and did the job in a third of the turns. Default to it; keep Flash for cheap, well-specified steps.

## Still open
- Capture still uses the obsoleted `CGWindowListCreateImage`, so port to ScreenCaptureKit.
- Tier 3 has no visible signal yet (ghost overlay, "borrowing your mouse") and no user-takeover detection.
- Approval panel, audit log, and treating screen text as untrusted (the content/UI split is the start).
- Electron AX wake-up before/after (note 01) and the AX path's per-window snapshot (note 02).
