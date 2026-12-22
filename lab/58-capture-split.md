# 58: What a macOS capture spends its time on

Date: 2026-12-22. Goal: labs 51 and 57 left one idea open, keeping `SCShareableContent` across captures, for a guessed 50–80 ms each. Measure it (`probes/sck-split`), and follow up on the first live run of lab 57.

## The live run

7 looks, 4 batches, always-on in window mode, no failed steps. Medians against the 34 looks before lab 57: prep 905 → 424 ms, OCR 394 → 81 ms, the walk 273 → 212 ms, model 2,329 → 2,476 ms. After a batch that ends in `wait`, settling is inside the wait now, so prep leaves it out.

- One of the 4 looks after a batch used what was read ahead, the controls too: the walk worked off the main thread there.
- The other 3 followed waits of 3–3.5 s, and the looks didn't say why they missed.
- The first look's OCR took 366 ms: 210–240 ms of it is loading.

## The split

146 windows listed, a 1872×994 window and a 1920×1080 display, 15 rounds 100 ms apart:

| | p50 | p90 |
|---|---|---|
| List the shareable content | 50.0 ms | 52.3 ms |
| Window: the picture, one filter kept | 59.1 ms | 61.6 ms |
| Window: the picture, a new filter from a kept list | 58.7 ms | 60.8 ms |
| **Window: list and picture (Cube today)** | **85.8 ms** | 90.1 ms |
| Display: the picture, one filter kept | 65.1 ms | 67.6 ms |
| **Display: list and picture (Cube today)** | **92.0 ms** | 98.5 ms |

- A capture is ~90 ms here, not the ~130 ms of lab 07.
- **Keeping the list saves ~27 ms a capture**, not its 50: the picture is quicker right after a listing (not looked into).
- During a settling pass it saves nothing: captures start at least 100 ms apart, and one already fits in that.

**Not built.** What's left is the captures outside a settling pass, 27 ms each in a turn of about 3 s. The price is a list that can be out of date, in the code that keeps Cube's own windows and excluded apps out of the picture.

## Built

- **OCR loads at the start** of a task or of always-on mode, on its own thread. Loading no longer hides stderr on Apple Silicon, where the linked runtime prints nothing: Cube's own first lines could have been lost.
- **`timing.miss` in saved looks**: why the text read ahead wasn't used (`212 px differ in 14x14 at 803,640`, `nothing held still`, `too old`). Numbers and fixed phrases only.

## Left

- Read `timing.miss` after a longer run.
- Always-on takes a thumbnail and then a full capture even when a look is certain (you wrote, a wake came due, Cube just acted in another view). Taking the full one and scaling it down would save one capture, ~90 ms, on macOS. Checks that may find nothing should stay small.
