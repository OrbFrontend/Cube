# 31 · Scrolls without `dy` (2026-12-19)

## Question

In an always-on run on Chrome ("Scroll down and read the thread"), the first
scroll moved the page and every later one failed. Why?

## What happened (saved looks, 13:29)

- 13:29:21: muse-glimmer 1.5 30B (local) sent `scroll (720,400) dy=600`. Chrome scrolled.
- 13:29:30, 13:29:41, 13:29:54: `scroll (720,400)` with no `dy`, only
  `"y2": 400` (once `"y2": 0.0`). Since lab 29, Cube refuses a scroll without
  `dy` ("ERROR scroll needs dy …"). The model read that refusal in RECENT three
  times and sent the same step again each time.

Input worked. Before lab 29, each of these scrolls got a silent 300 px default.

In all 50 saved looks, muse adds `y2` to almost any step: 18 of 24 clicks
(`"x":1012,"y":375,"y2":375`), and some keys, waits and typing too. It sent 13
scrolls, and only 2 had `dy`. `y2` is the only step field with no description
of its own (`x2` says "drag: release point").

## Method

`lab/probes/scroll-dy/` (not published: it replays captures of the author's screen): `replay.rs` sent saved looks (the exact text and JPEG
sent) with ambient's real `system_prompt(false, false)` and `Client` (Settings'
options, `tool_choice: required`). Each look goes out under 4 versions of
the `computer` tool. While the spike runs, `ambient.rs` carries
`#[cfg(test)] #[path = "../../../lab/probes/scroll-dy/replay.rs"] mod scroll_dy;`.
muse at localhost:5000 (llama.cpp), 4 reps × 7 looks × 4 variants, 112 calls.
`summary.py` tallies.

- **as-sent**: the tools of the run.
- **y2-drag**: `y2` gets the description "drag: release point".
- **drag-to**: `x2`/`y2` replaced by one `to: {x, y}` ("drag: release point").
- **scroll-requires-dy**: step items as `anyOf` two branches: `action: scroll`
  with `required: [action, dy]`, and every other action as before.

## Results (scroll steps with a non-zero integer `dy`)

| Look | as-sent | y2-drag | drag-to | scroll-requires-dy |
|---|---|---|---|---|
| 13:29:13 (the run sent dy=600) | 2/2 | 4/4 | 4/4 | 3/3 |
| 13:29:24 (after the scroll) | 0/4 | 0/4 | 0/4 | **4/4** |
| 13:29:34 (one refusal) | 0/5 | 0/5 | 0/4 | **4/4** |
| 13:29:44 (two refusals) | 0/5 | 0/6 | 0/4 | **4/4** |
| 13:29:55 (three refusals) | 0/8 | 1/7 | 0/5 | **4/4** |

- **Missing `dy` is the problem; `y2` is noise.** With `drag-to` no step has
  `y2` (0 of 28 calls, the click looks included) and `dy` is still missing
  from every failing look. `x, y` alone is what it falls back on.
- **Describing `y2` changes nothing** (1 of 22).
- **A schema that requires `dy` for scroll: 16 of 16**, with distances
  like its own first scroll (600 ×15, 700 ×1, all positive). It still adds `y2`,
  which Cube ignores. llama.cpp builds its grammar from the schema under
  `tool_choice: required`, so here the requirement is enforced, not just read.
- On the two click looks every variant still answers with `computer` and
  no scroll (8 of 8 each).

## Built

`agent::split_steps` turns the `computer` tool's step items into
`anyOf` [scroll with `required: [action, dy]`, every other action], in task
mode (`agent::tools`) and always-on (`ambient::tools`). Edits like screen mode's
`display` and always-on's dropped `open_app` go to the one-schema form
(`agent::flat_tools`) first. Cube's own refusal of a scroll without `dy` stays
for servers that don't enforce the schema.

The shipped tools, replayed on the four failing looks
(3 reps): 12 of 12 scrolls carry `dy` (600 ×11, 700 ×1).

The probe hook is out of `ambient.rs`. `replay.rs` still builds its variants on
`tools(false)`, which is now the split form, so re-hooking it means
starting the variants from `flat_tools`.

## Open

- At the user's word, not checked on Anthropic, OpenAI or OpenRouter. If a
  provider refuses `anyOf` there, it will answer 400 and the error shows in Cube.
- The same split would let each action require its own fields (drag: an end;
  type_text: text), if the class shows up elsewhere.
