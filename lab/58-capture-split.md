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

## One capture when a look is certain

Always-on took a small capture and then a full one even when the look was certain (you wrote, a wake came due, Cube acted). Now it takes the full one and scales it down for the baseline. Checks that may find nothing stay small, and so does a zoom, whose watch needs the whole view.

That baseline is scaled by Cube, and the next check's small capture by macOS. `probes/sck-split`'s `watch-scale`, 8 rounds on 5 windows with nothing changing, medians (up to 0.2% counts as still):

| Window | Small against small | Small against full, scaled down | Small + full | Full only |
|---|---|---|---|---|
| 1004×701 | 0.000% | **1.723%** | 176.6 ms | 94.1 ms |
| 1872×994 | 0.000% | **6.244%** | 165.8 ms | 91.2 ms |
| 1433×805 | 0.000% | **8.962%** | 179.8 ms | 93.7 ms |
| 1793×962 | 0.000% | **3.045%** | 170.9 ms | 91.9 ms |
| 1217×805 | 0.000% | **5.265%** | 170.2 ms | 92.1 ms |

- One capture saves 75–86 ms.
- **A still window reads as changed when the two scalings meet**, on all five. The look after a batch has set such a baseline since lab 52, so on macOS the next check could bring a second look, and a model call, with nothing new to see. How often it did isn't known.
- Now a change found against a scaled baseline is confirmed on the full capture, scaled the same way, before it counts. If nothing changed, the small capture becomes the baseline and later checks are as cheap as before.

## Left

- Read `timing.miss` after a longer run.
- A live run of the single capture, counting looks that follow a batch's own look with nothing changed: there should be fewer.
