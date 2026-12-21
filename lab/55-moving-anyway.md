# Lab 55 · Leaving out content that moves by itself

2026-12-21. Spike, then built (see Built).

## Question

462c25b (lab 54 #2) refuses a later step's coordinates where the screen around them differs from the look by more than 15%. Animated content (a game, a video) differs there whether or not Cube did anything. Can Cube tell "moving by itself" apart from "redrawn by the batch", and is it worth doing?

## What already exists

- `judge` (lab 09) takes a no-input sample after a click, so an animating scene doesn't pass for an effect.
- The three checks below use no such sample. Each refuses on any change:

| Check | Where | Refuses when |
|---|---|---|
| Step-1 recheck | task mode, `run_batch` → `Aim::moved` | a coordinate step 1 has over 2% changed in the 240×240 px square (long side / 12 half-side) since the look |
| Later-step guard | both modes, `Aim::guessed_redrawn` (462c25b) | over 15% changed in the 480×480 px square since the look |
| Stale plan | always-on, `Engine::act` | over 25% of the whole view changed since the look |

## Method

`lab/probes/live`:

- `page.html` has 10 local scenes, 1440×900.
- `capture.mjs` drives them in headless Chrome over CDP, 3 reps each. Each rep takes the captures a two-step batch would have:
  - L0 and S: the look's last two settle captures, 100 ms apart.
  - P and P2: before step 1, after ~2 s of "thinking", 100 ms apart.
  - N and N2: 350 ms after step 1, then 120 ms later.
- `analyse.py` ports cube-frame's pixel rule (RGB Manhattan distance > 48) and the three checks. It then scores the proposed rule:
  - Split the frame into 16 px blocks. A block is **live** when it changed in two separate no-input samples; grow that set by one block.
  - Before a check refuses, take the live blocks out of the count.
  - A one-off change shows up in only one sample, so it still counts. Examples: a dialog that appears while the model thinks, or a page that starts loading after step 1.
  - For the liveness samples only, a pixel counts as changed at distance > 8 (`LIVE=8`). At 48, a slow video gradient barely registers in 100 ms.

The scenes, with what each check should do:

| Scene | Batch | Should |
|---|---|---|
| menu | click File, click inside the menu | refuse step 2 |
| dialog_think | a dialog appears while the model thinks; key, click under it | refuse step 2 |
| load | click a link, the next page fills in over 2 s; click in it | refuse step 2 |
| button_enable | type, click Send (it turns blue) | allow |
| game | full-window game (moving sprites, stars, HUD); click, click | allow both |
| game_sparse | still board, 5 pieces moving; click, click | allow both |
| game_menu | game moving; click ≡, click inside the still menu panel | refuse step 2 |
| video | 854×480 video stand-in; click Subscribe, click Like, both just below it | allow both |
| video_dialog | video playing; click Share, click inside the share dialog | refuse step 2 |
| paint_fill | bucket-fill the house wall, click inside it | refused today; not this fix's case |

## Results

`LIVE=8 python3 -I analyse.py RUNS`. Each cell gives the change share, then refusals out of 3.

| Scene | Look settles | Stale plan today (always-on) | Step-1 recheck today → live left out | Step-2 guard today | Guard with live left out (look∩after) |
|---|---|---|---|---|---|
| menu | 3/3 | 0/3 | 0% · 0 → 0 | 15% · **0/3** | 15% · 0/3 |
| dialog_think | 3/3 | 3/3 | key step | 49% · 3/3 | 49% · 3/3 |
| load | 3/3 | 0/3 | 0% · 0 → 0 | 18% · 3/3 | 18% · 3/3 |
| button_enable | 3/3 | 0/3 | key step | 1% · 0/3 | 1% · 0/3 |
| game | 0/3 | 0/3 | 13–14% · **3/3 → 0/3** | 28–29% · **3/3** | 0% · 0/3 |
| game_sparse | 0/3 | 0/3 | 0% · 0 → 0 | 5% · 0/3 | 5% · 0/3 |
| game_menu | 0/3 | 0/3 | 8% · **3/3 → 0/3** | 70% · 3/3 | 52% · 3/3 |
| video | 0/3 | **3/3** | 34% · **3/3 → 0/3** | 26% · **3/3** | 2% · 0/3 |
| video_dialog | 0/3 | **3/3** | 32% · **3/3 → 0/3** | 74% · 3/3 | 46% · 3/3 |
| paint_fill | 3/3 | 0/3 | 0% · 0 → 0 | 57% · 3/3 | 57% · 3/3 |

- The step-1 column leaves out look∩pre: both samples are short, so a dialog that appeared while the model thought still counts.
- Other pairings for the guard scored the same at `LIVE=8`: think∩after, after only, and pre∩after all came within 1 point.
  - At `LIVE=48`, video kept 7–13% (just under 15%), and step 1 on video stayed refused (12–13%).
- The stale-plan check, with look∩pre left out of the whole-view share:

| Scene | Share before → after leaving live out |
|---|---|
| video | 31% → 1% |
| video_dialog | 31% → 0% |
| game | 14% → 0% |
| game_menu | 14% → 0% |
| dialog_think | 90% → 90% |
| load | 0% → 0% |

## Findings

1. **Moving content blocks more than the new guard.**
   - **Task mode:** step 1's 2% recheck refused every coordinate click near motion: game 3/3, video 3/3. One 44 px sprite inside the 240 px square is ~2.6%, so clicking on or next to a moving piece is always skipped. A model that keeps aiming there never gets the click through.
   - **Always-on:** a video taking up over 25% of the view (31% here) makes every plan stale, so nothing runs while it plays.
2. **The rule separates the cases in this set.**
   - Every "allow" scene passes all three checks.
   - Every "refuse" scene still refuses: menu over a game 52%, dialog over a video 46%, dialog while thinking 49%, page load 18%.
   - It works because one-off changes show up in only one sample.
3. **Fills are not covered, by design.** The wall the batch painted is still and not live, so paint_fill stays refused (57%). That is the model's own drawing, not motion.
4. **Side finding: the guard misses its own menu case here.**
   - A white menu over the #f4f4f4 page changed 65% of the square's pixels.
   - Only 14.9% are over distance 48, because the panel's background (distance 33) doesn't count. So the guard let step 2 through 3/3.
   - Light-on-light (or dark-on-dark) menus sit right at the threshold. That's a separate question about the 15% / 48 numbers, not about motion.

## Cost

- One extra capture, ~120 ms after the frame being checked, taken only when a check is about to refuse. A still screen never pays it.
- The "before" sample is free:
  - task mode: the look's last settle pair (an animated look runs to the 1.5 s cap anyway);
  - always-on: the pre-act grab.
- Capture cost depends on the route: PipeWire grabs take 5–7 ms (lab 15), spectacle ~0.5 s (lab 14). Analysis is two block masks per check.

## Built

- **`cube-frame`:** `Moving::between(earlier, later)` gives the live blocks: 16 px, distance > 8, each sample's blocks grown by one, then the two samples intersected. It gives None when the four captures aren't of one view (size, bounds or zoom differ).
  - `changed_around` and the new `changed_share` and `diff_near_except` take `Option<&Moving>`, and count those blocks as unchanged.
  - The three platforms re-export them, and `contract.rs` lists them.
- **Samples:** `settle` also returns the capture before its last, so `Ctx::sample` keeps the look's no-input pair.
  - Task mode keeps that pair with the look.
  - Always-on uses the look and the capture taken just before acting.
  - `run_batch` gets both as `Seen`.
- **Checks:** each one still decides as before. Only when it is about to refuse does it wait `MOVING_GAP` (120 ms), capture once more, and decide again with the live blocks left out. That last capture becomes the current frame.

| Check | "Before" sample | "Now" sample |
|---|---|---|
| Step-1 recheck (task mode) | look's last two captures | pre-step capture → one 120 ms later |
| Later-step guard (both modes) | task: look's last two; always-on: look → pre-act capture | current frame → one 120 ms later |
| Stale plan (always-on) | look → pre-act capture (when zoomed, the watch's look thumb → this thumb too) | pre-act capture → one 120 ms later |

- **Tests:**
  - `cube-frame`: `moving_blocks_are_left_out_one_off_changes_are_not`
  - `agent`: `what_moves_by_itself_is_not_a_redraw`
  - `ambient`: `what_moves_by_itself_does_not_make_a_plan_stale`
  - `settle_script` checks the returned pair.
- **Replay:** `replay.rs` runs the built functions on this lab's frames, through a temporary hook in `agent.rs`. Every decision matches `analyse.py`, run by run:
  - game and video: allowed at step 1, step 2 and the stale check;
  - menu over a game, dialog over a video, dialog while thinking, page load and fill: still refused where they were.
- **Fills:** a paint fill is still refused (57%).
- **Light menus:** a white menu over a light page is still under 15%. That's not addressed here.

## Left for a machine

- Run a real game and a real video player on each OS. Real video has codec noise and scene cuts.
- Check that static pixels are bit-identical between captures on every route. Distance > 8 assumes they are; a scaling or dithering route would mark everything live.
- Cursor and caret: both are blocks of a few pixels, so they should not matter. Not measured.
