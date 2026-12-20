# 52: Settle before the look

Date: 2026-12-21. A spike on lab 51's first "not built" item. Before each look, capture until the screen holds still (cap ~1.5 s). Tell the model so in one prompt line, so it drops the trailing `wait`. Make `wait` end early once the screen has changed and then held still. Nothing in the product crates changed.

Two questions:
- Does the settle check give looks that aren't half-drawn, and at what cost?
- Does the prompt line actually remove the trailing waits? The time saving depends on it.

## Audit log on this machine (counts only)

675 batches, 672 of them always-on. Models: muse-glimmer 342, qwen4 139, muse-ember 119, deepseek 39, Sonnet 29.

- **Trailing waits by model.** 208 batches end with `wait`, 67 of them wait-only. Of the 141 batches that act and then wait: muse-glimmer 104 of 342, **Sonnet 20 of 29**, qwen4 10 of 139, ember 6 of 119, deepseek 0 of 39. Lengths: 1 s 45, 2 s 30, 3 s 24, 1.5 s 14, longer 22.
- **The step before a trailing wait** is often one the observation already covers: a click (most), Enter, typing, a scroll, escape, home/end.
- **Wait-only turns**, by the model's note: **54 of 67 wait for a chat reply to stream**. 8 wait for a page or app to open, 5 for other things. Most ask for 4–5 s. A 1.5 s settle can't stand in for those.
- **A trailing wait after sending a chat message** (31 batches) asks for 3–5 s. The settle check doesn't cover that either.

## Probe 1: how long pages keep changing (`lab/probes/settle/capture.mjs`, `analyse.py`)

Headless Chrome with a throwaway profile, 1440×900, driven over CDP. Each run loads a start page, lets it sit still, then clicks a link or types and presses Enter. It takes screenshots back to back for 6 s (~51 ms apart). `analyse.py` uses cube-frame's rule for changed pixels (RGB distance > 48) and 0.2% for still. It replays look timings on each run's frames, thinned to 130 ms captures (macOS SCK, lab 07).

Each policy below is what the look shows. A look counts as **incomplete** if it differs from the frame 6 s in by more than 1%. Every incomplete look here differed by more than 5%.

- **today**: 350 ms after a click, 180 ms after a key. If nothing changed, again at 650 ms.
- **wait1**: today's frame, then `wait 1`.
- **settle2**: from today's frame, capture until two in a row match (cap 1.5 s).
- **hold300**: the same, but if the screen changed since the step it must hold still for 300 ms.

9 sites, 35 runs: Wikipedia link and search, GitHub tab and file, HN comments, rustdoc link, arXiv abstract, docs.rs search, crates.io search. Two more (a search engine and a news site) showed no change in 6 s and are left out.

| Policy (130 ms captures) | Look at, p50 / p90 | Incomplete |
|---|---|---|
| today | 509 / 653 ms | **11 / 35** |
| wait1 | 1660 / 1870 ms | 0 / 35 |
| settle2 | 694 / 919 ms | 3 / 35 |
| hold300 | 928 / 1145 ms | 2 / 35 |
| wait1, then settle2 | 1818 / 2002 ms | 0 / 35 |

- **Today's look shows the page half-drawn in 11 of 35 runs**, all of them more than 5% off. All 4 crates.io searches, all 4 Wikipedia searches, and 3 of 4 GitHub file views. A search is a key press, so Cube looks at 180 ms.
- **The last change came at 147–1198 ms. No run reached the 1.5 s cap.** On this connection, with no ads, nothing needed longer.
- **The misses that remain are pauses in the middle of a load.** The search flows pause for 130–630 ms between "results requested" and "results drawn" (wiki-search pauses: 632, 281, 385, 279 ms). Two matching captures read that pause as still. Holding for 300 ms catches two of the three.
- With ~51 ms captures, settle2 misses 6. Faster captures make the two-shot rule easier to fool, so the hold should be measured in time, not in shots.
- A stricter still threshold (0.03%) gave the same looks. It only flagged late animation in 4 runs.

Limits: headless Chrome, not a desktop browser through the compositor; one fast connection; no ads, video, cookie banners or desktop apps.

## Probe 2: does the prompt line drop the waits? (`lab/probes/settle/replay.rs`)

The probe replays saved always-on looks through ambient's real `system_prompt`, `tools` and `Client` (reasoning low). It runs as a test module of ambient.rs through a temporary `#[path]` hook, now removed. The model is muse-glimmer-1.5-30b at localhost:5000, with 3 reps per cell. Replies were identical across reps, so read each look as one sample.

Variants:
- **A**: as sent.
- **B**: adds the line "Each screenshot is taken once the screen has stopped changing (up to 1.5 s), so a batch doesn't need to end with wait." `seconds` reads "wait: 0.2–5. For things slower than the screenshot's own wait: downloads, long loads".
- **A- and B-**: the same, with trailing waits stripped from the model's earlier batches and their results. That is how the history would read once the habit is gone.

| Looks | A | B | A- | B- |
|---|---|---|---|---|
| 7 looks whose batch ended with `wait 1` (save dialog, tab switch, opening a form, a file picker…): batches ending in wait | 15 / 21 | **15 / 21** | 6 / 21 | **6 / 21** |
| 1 look with content still loading (wait-only in the run): waited | 2 / 4 | 4 / 4 | 3 / 4 | 4 / 4 |
| 6 looks whose batch had no wait: batches ending in wait | 2 / 12 | | | 0 / 12 |

- **The prompt line changed nothing.** A and B gave the same steps on all 7 looks, and so did A- and B-.
- **The history does it.** With trailing waits taken out of its earlier turns, the model ends 2 of the 7 looks with wait instead of 5. That's the same copy-your-own-history effect lab 30 found with muse's notes.
- The control holds: with B, the model still waits when the screenshot shows content loading (4/4).
- The large models weren't replayed. In the audit, Sonnet adds trailing waits most often (20 of 29 batches). Whether it follows the line is still open.

### DeepSeek v4.1 Flash 1214 (OpenRouter, 15 calls, one per cell)

| Looks | A | B |
|---|---|---|
| the same 7 looks: batches ending in wait | 5 / 7 | 4 / 7 |
| the look with content still loading | | acted (a drag), no wait |

- The line dropped the wait on 2 looks, and on one of them the plan changed (click, then zoom). On a third look it added one: the model cut a click–wait–click batch down to click–wait. That's a net 5 → 4 on one sample per cell, within noise.
- On the still-loading look, DeepSeek acted instead of waiting with the line in place. The A control did the same (a drag), so the line didn't cause it: DeepSeek acts on that look either way.

## Verdict, point by point

1. **The settle check is sound on its own,** whatever the prompt says. Half-drawn looks went from 11/35 to 3/35 (settle2) or 2/35 (hold300), for about +185 ms (+420 ms) at the median. The rule should hold for a time (~300 ms) whenever the screen changed since the step, and stop at the first match only when it didn't. It costs one extra capture on a still screen: ~130 ms on macOS, 35–63 ms with KWin (lab 14).
2. **The prompt line is unproven, and the time saving depends on it.** On muse-glimmer it moved 0 of 7 looks, and on DeepSeek Flash 5 → 4 of 7. Without it, trailing waits stay and each look gets the settle cost on top (wait1, then settle2: +160 ms). It needs a Sonnet/Haiku replay before it counts. The habit feeds on its own history, so once a model drops it, it may stay dropped.
3. **Making `wait` end early is risky for the most common wait.** 54 of 67 wait-only turns wait for a chat reply. After sending, the user's message appears (a change), then a small "thinking" indicator runs (well under 0.2% of the window, so it reads as still). The wait would end in under a second, and the model would spend a turn waiting again. Drop this point, or only end early where the "still" signal is reliable (a wait ≤ 1.5 s, or a threshold that counts a spinner as change).
4. **Lab 30's settle look stays.** It covers streams that keep changing for many seconds, and the 1.5 s cap gives up on those by design.

"Some of the wait-only turns" (3–5 s each) is a small win here. The wait-only turns that a 1.5 s settle would cover are the 8 load/open ones. The streaming ones are lab 30's case.

## Built

Point 1 only, at the user's go-ahead. There is no prompt line, and `wait` is unchanged.

- `agent::settle`: from the last frame, capture until the screen holds still. If the screen changed since the last action, or the view is new, it must stay still for 300 ms (`SETTLE_HOLD`); otherwise one matching capture is enough. Still means at most 0.2% of the view differs (`STILL`, the same as always-on's `CHANGED`). Captures start at least 100 ms apart. After 1.5 s (`SETTLE_CAP`) it takes the latest frame, and the caption adds "The screen was still changing after 1.5 s, so this may not show its final state." A frame marked `maybe_old` (a full-screen app with no new picture) ends it at once.
- **Task mode** (`Task::turn`): every look settles. The hold applies after a batch that changed the screen, an interrupted batch, or a fresh capture of a new view.
- **Always-on mode**: the look after a batch settles; others don't. That view's watch baseline becomes a thumbnail of the settled frame, so what changed while settling doesn't bring a second look.
- Tests: six `agent::tests` cases on a scripted clock (one capture on a still screen, the 300 ms hold, a pause mid-load, the cap, spacing of fast captures, `maybe_old`). Clippy and tests pass on Linux; Windows xcheck clippy is clean.

Expected cost: about one capture per look on a still screen; about +420 ms at the median after a batch that changed it (probe 1: 509 → 928 ms). No live desktop run yet.

## Open

- A Sonnet (and Haiku) replay of variant B on looks with trailing waits, and an A control on the still-loading look. That decides whether point 2 ships.
- A live desktop run: a real browser with ads and cookie banners, a slow connection, desktop apps and dialogs.
