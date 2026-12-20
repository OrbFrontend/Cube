# 51: Where a mission's time goes

Date: 2026-12-21. Code: `cube-core` (`agent.rs`, `ambient.rs`), `cube-llm` (`lib.rs`, `anthropic.rs`), `cube-mac` and `cube-windows` (`overlay.rs`). A reading audit, with a second one from Codex (gpt-6.3-astra) done separately, then checked against the code. No live run: the display was asleep, so `cube displays` listed nothing.

## One turn, as the code spends it

A borrowed click on macOS, from the look to the next look:

| Part | Time | Source |
|---|---|---|
| Retarget, capture (if the view changed), JPEG | 5–150 ms | `Task::turn` |
| OCR alongside the AX walk | ~100–150 ms (Myna p50 100 ms, lab 34) | `collect_marks` |
| Model call | 2–5 s, usually most of the turn | `call_for_look` |
| Recheck before the first pointer step | 1 capture, ~130 ms (SCK, lab 07) | `Aim::moved` |
| Ghost glide and beat | **316 ms** (14 × 14 ms + 120 ms) | `Overlay::show` |
| Click events | 70 ms | `input::click` |
| First look at the effect | 350 ms after the click (180 for keys), then a capture | `observe_since` |
| No visible change | +300 ms and another capture | `observation_delays` |

Each SCK capture asks for `SCShareableContent` first, which lists every window on the system, and only then takes the shot (`capture_sck`). Lab 07 measured ~130 ms per window capture, against 50–80 ms for the legacy call.

## What the audit log says (counts only)

`audit.jsonl` on this Mac: 182 batches over 24 h.

- Steps per batch: 1 step in 69 batches, 2 in 42, 3 in 22, 4 in 25, 5–7 in 24.
- **`wait` is the most common step**: 168 of 455, ahead of `click` (152). 112 of them end a batch, 145 are `wait 1`. 29 batches are only waits.
- Batch to batch: p50 4 s, p90 17 s (whole seconds).

The trailing `wait 1` is a whole second added to each turn where it appears. Models add it because the screenshot after a step is taken 180–350 ms in, sometimes while a page is still loading.

## Built

- **`open_app` for the app already in front** waited the full 5 s for a switch that never came, then 0.5 s. It now skips the wait when the front app has that name (matched as `open_app` matches it).
- **Always-on mode, shell output got no look.** A command's result went into the transcript, but nothing made a look due: on a still screen, the model never read its own output until something else changed. A command that ran now makes a look due at the next check, with `min_look_secs` still holding, so commands can't chain unpaced.
- **Always-on mode, the look after a batch waited for the check set before the model call.** That check is `every.max(cost × 12)` away. With SCK's two grabs (~260 ms) that is ~3.1 s, so a fast model and short batch still waited. A batch that changed the screen now checks at once. This already worked for refused tool calls.
- **Ghost glide** 14 → 8 frames and 120 → 60 ms beat (macOS, Windows): ~170 ms before each borrowed action instead of ~316 ms. It still glides and still pauses before the real cursor moves.
- **Telemetry:** each call reports tokens written (reasoning included) and request bytes, including every retry. The turn line now reads `… model 3120 ms, 1830/4102 tokens cached, 96 out, 412 KB sent`. Model time has two parts this can tell apart: upload (up to 5 screenshots go up again on every request; cache reads save compute, not upload) and generation.

Codex reviewed the diff: it found an unpaced shell loop, a name mismatch between `pid_for_app` and `open_app` on Windows, and `post` retries not counted. All three are fixed above.

## Not built: ranked by likely gain

1. **Fewer turns per mission** (2–5 s each). Mostly a prompt and policy question, and it needs replays (labs 24, 49, 50 show how wording moves failures around):
   - **Settle before the look.** Before reusing the last step's frame, capture until two shots match (cap ~1 s), and tell the model so, then drop the trailing `wait`. That swaps a fixed 1 s, in 112 of 182 batches, for usually one extra capture. It also stops looks that catch a page half-loaded, which each cost another turn.
   - A finished mission always costs one more turn, because `done` must cite a look after the last action. That's on purpose; keep it.
2. **Model output.** Reasoning `low` on Haiku plus `note`. The new `out` count shows whether generation or upload dominates before deciding anything.
3. **Upload size.** 3–5 kept screenshots at JPEG 0.8 (100–250 KB each, lab 48) are re-sent on every request: ~0.4–1.3 s at 10 Mbit/s up. Options: quality 0.7 for the model image (same pixels, so same tokens), fewer kept screenshots (decision A of lab 32 was 3), or Anthropic's file references. Measure `KB sent` against model ms first.
4. **macOS capture.** Reuse the `SCShareableContent` window list across captures and fetch it again only on a miss (a new window id, a hidden id not in it). A capture happens 2–3 times per pointer step, so a ~50–80 ms saving each adds up to ~150–250 ms a step. Needs the live screen: check the time split and that new dialogs and Cube's own hidden windows are still handled.
5. **Adaptive observe.** Poll for the effect from ~100 ms instead of a fixed 350/180 ms, and return once it holds still. Worth it only once captures are cheap (point 4). Lab 38's caution about slow animations still applies.
6. **Streaming.** It would let the TUI show the note as it arrives, which feels faster. Acting before the whole call has arrived isn't safe: approval covers the whole batch.

Smaller: `wait` could end early once the screen changes and then holds still; drags capture twice; ambient recaptures before every batch (needed for the stale-plan check).
