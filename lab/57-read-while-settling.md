# 57: Read the look while the screen settles

Date: 2026-12-22. Goal: take what lab 51 left out of the harness's own share of a turn. A second audit from Codex (gpt-6.3-astra), done separately, then checked against the code. The Mac's display was asleep and locked, so nothing here ran against a live desktop.

## Where the time went

Numbers from this Mac's 36 saved looks (`timing` only; always-on, one model):

| Part | p50 | p90 |
|---|---|---|
| `prep_ms`: from the check to the request | 905 ms | 975 ms |
| `ocr_ms` | **394 ms** | 440 ms |
| `ax_ms`, alongside OCR | 273 ms | 311 ms |
| `model_ms` | 2,327 ms | 2,939 ms |

OCR was not the ~100 ms of lab 34. `cargo run` builds the dev profile, and when OCR moved into its own crate it fell out of the `opt-level = 2` list (labs 14, 16): 368 ms in a dev build, 147 ms in release, same marks.

## Built

- **`cube-ocr` and `cube-onnx` optimized in dev builds.**
- **OCR reads lines in parallel.** The reader got ~14 small batches one after the other, each spread over 4 threads. Now up to 4 sessions with one thread each take batches from one list.
- **Text and controls are read during the settle hold** (`ahead.rs`). After a change the screen must stay still for 300 ms (lab 52), and Cube did nothing meanwhile. `settle` now reports each capture that matches the one before, and that picture's JPEG, OCR and accessibility walk start at once, on their own threads.
  - Text is reused only for a pixel-identical picture: the security rules judge what was read, so it must be what goes out. The 0.2% that counts as still could hide a line of text.
  - Without security rules, controls are also kept when only something as thin as a caret differs. With rules, only for the identical picture: a new label OCR misses would otherwise go unchecked.
  - Up to two pictures' text is kept (a caret on and off). One read and one walk run at a time. A wrong guess can hold up the needed OCR by the rest of one read; a new hold usually outlasts it.
  - `timing.ahead` in saved looks says whether the text and the controls were ready.
- **A `wait` that ends its batch counts its own stillness.** It still takes its full time, but the settling pass starts 430 ms before the end, where it used to follow. The capture the look uses starts after the wait has ended. `wait` was the most common step, mostly a trailing `wait 1` (lab 51).
- **Always-on: the look after a batch starts from the batch's last capture.** It used to drop it, then take a thumbnail and a full capture before settling began (two SCK captures, ~260 ms). Only for the same app, window and display, not zoomed, within a second, with no input from you, hold or pause since. After a final wait, that wait's settling pass is the look's.
- **The second sample of a step with no visible effect comes at 650 ms, as meant.** Its delay was set before the first capture, so it came one capture late (~780 ms on macOS).
- **Connections are kept for 60 s** (ureq's default is 15): batch to batch is 17 s at p90, and always-on looks can be further apart.

## Checks

| Check | Before | After |
|---|---|---|
| OCR, 12 saved shots, dev build, p50 | 368 ms | 110 ms |
| OCR, the same, release | 147 ms | 108 ms |
| OCR, 22 shots, release: marks (text, boxes, confidence) | | identical |
| the same: CPU / peak memory of the process | 18.3 s / 321 MB | 18.1 s / 385 MB |
| From the last step's capture to a look ready to send, after a change (real shot and OCR; 130 ms captures and a 273 ms walk simulated) | 710–757 ms | 415–435 ms |

`cube-ocr`'s `timings` example gives the OCR numbers for any JPEGs, without printing their text.

Lab 52's probe again (headless Chrome, 25 runs, 130 ms captures), for a step followed by `wait 1`:

| Policy | Look at, p50 / p90 | Incomplete |
|---|---|---|
| no wait, hold 300 ms | 964 / 1781 ms | 1 / 25 |
| wait 1, then hold 300 ms (before) | 1993 / 2270 ms | 0 / 25 |
| **wait 1, its last part counted (now)** | **1696 / 1984 ms** | **0 / 25** |
| end the wait once still for 500 ms | 1183 / 1968 ms | 1 / 25 |
| end the wait once still for 700 ms | 1411 / 1968 ms | 1 / 25 |

Ending the wait early saves more but brings half-drawn looks back, so the wait keeps its full time.

Codex reviewed the diff. Fixed from it: reuse of the previous window's picture after a focus change, controls reused under rules, a wait answered by a capture begun before its end, a failed settling capture that hid the look still owed, and a final wait that went on reading after a pause. The focus-change guard has no test of its own.

## Left

- **Action results aren't scrubbed.** An accessibility press puts the control's label, read fresh, into the step's result, which reaches the model without `Guard::scrub`. Older than this lab.

- **A live run on each OS.** On macOS the walk now runs off the main thread, which nothing here has exercised against a real app. Read `timing.ahead` for how often the text was ready.
- **Reuse `SCShareableContent` across captures** (lab 51, point 4): 2–4 captures a turn, maybe 50–80 ms each. Still the largest item outside the model call, and it needs the live screen: the time split, new dialogs, and that Cube's own windows stay hidden.
- **The first reply waits for the endpoint's model list** if that is slower (`call_for_look`, once per run).
- **Fewer turns, fewer tokens, smaller uploads**: lab 51, points 1–3. The model call is still most of a turn.
