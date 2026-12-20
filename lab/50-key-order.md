# 50: Mangled keys and strokes that didn't count

Date: 2026-12-20. Box: Ubuntu 26.04, KDE Plasma (KWin) on Wayland, JS Paint in Firefox. Models: meta/muse-ember-1.1 on OpenRouter, muse-glimmer-1.5-30b-uncensored on a local llama.cpp router; always-on mode.

## Report
"Draw a house" in JS Paint failed for a whole session with Muse Ember. Every drag came back "ERROR drag needs … an end", and the canvas got one line.

## What the saved looks show
- From its first `computer` call, before any tool history existed, Ember wrote keys like `"x2 "`, `"y2 "`, `"x22"`, `"effect "`, later `"x2 ending"`. Cube found no `x2,y2` and refused the drags. The model kept guessing at "a stray space".
- Turn 14's drag came through clean, and the next screenshot shows the roof line. Cube still said "No visible change": the 3 px stroke was ~1.1% of the box around either end (the check wants 2%) and ~0.29% of the window (it wants 0.3%). The drag start became a dead spot, so the other roof line from the same apex was BLOCKED as a repeat.
- `effect` was mangled on every step too, and a missing `effect` counts as `none`. A step declared as `send` would have gone through without approval.

## Why
OpenRouter serves Ember from two providers. Meta's own refuses `tool_choice: "required"` (400), so requests fell back to Google Vertex. Vertex's constrained decoding lets a model write an object's known properties only in alphabetical order, whatever order the schema lists them in (`propertyOrdering` in the schema changed nothing). After `x, y` only `y2` is a known key that may follow, so a model that wants `x2` gets an "unknown" key that starts with `x2`. llama.cpp has the same kind of constraint in schema order (lab 49). That fix wrote schemas in natural order, which Vertex ignores.

Probe, 3 tries each, Ember on Vertex (house = drags, send = type and send):

| Step schema | Valid calls |
|---|---|
| written order (lab 49) | 1/6 (the one valid call was a `wait`) |
| sorted | 0/6 |
| sorted + "write keys in alphabetical order" (system prompt or `steps` description) | 6/6 each, `send` declared |
| Meta's endpoint, `tool_choice: auto`, written order | 4/4 |

The sorted schema plus that sentence also gave valid calls 2/2 each for DeepSeek, Claude Haiku 5.5 and GPT-5 mini, and 3/3 for Glimmer on llama.cpp: sorted schema and grammar agree, so drags keep `x2`.

## Built
- `agent::split_steps`: the `computer` steps are one `anyOf` branch per shape (`SHAPES`), and every key in a branch is required. Pointer by `target` or `x,y`; drag from each start to each end (four); scroll with `dy`; `text` actions; `wait`; zoom with or without a box. Each branch ends with `effect`. Callers still edit the flat schema (`flat_tools`) first. Constrained decoders lay out required keys themselves, in whatever order they use, so nothing is left for the model to get wrong. No key-order sentence and no sorting: an earlier version of this lab built both (see Replay), then the spike below replaced them.
- A step with a key the schema lacks is refused by name, and nothing runs: `ERROR unknown key "x2 ": nothing done. A step's keys are …`. A model that ignores the schema can't pass off a garbled `effect` as none.
- `cube_frame::diff_along`: change in a narrow band along the drag's path. It counts when neither end shows a change (`drag with borrowed cursor · screen changed along the drag (N% of a band around its path)`).
- Dead spots keep a drag's end: the same start with another end is a new drag.
- `replay_look` takes `CUBE_API_KEY` and `CUBE_TIMES`.

## Replay of the first version: sorted schema + "write keys in alphabetical order" (Ember through OpenRouter, `replay_look`)

| Look | Before | After |
|---|---|---|
| first drawing look | 0/1, then 0/4 by hand | 7/8 valid (system prompt alone: 3/5) |
| turn 3, garbled history, error rewritten to the new text | n/a | 6/6 valid |
| first drawing look, Glimmer on llama.cpp | n/a | 4/4 valid |

## Open
- Live run in Paint with Ember and Glimmer.
- A drag in an app that animates elsewhere could pass on the band check; the same holds for the box checks.

## Spike: detect the constraint, or make it not matter
Probe: three optional integer keys listed `mango, zebra, apple`, and the prompt asks for them as `zebra, apple, mango`. Each call takes 1–5 s and costs about $0.0001.

| Where the keys are | Ember on Vertex | Glimmer on llama.cpp | DeepSeek, Haiku, GPT-5 mini, Ember on Meta |
|---|---|---|---|
| top-level arguments, optional or required | asked order | asked order | asked order |
| nested (object or array items), optional | `zebra`, then `apple…` garbled (alphabetical) | `zebra, apple`, `mango` dropped (schema order) | asked order |
| nested, all required (also inside `anyOf`) | `apple, mango, zebra`, values right | `mango, zebra, apple`, values right | (not run) |

So a probe can tell an endpoint's order, but only with nested optional keys. Top-level keys are free everywhere (each parameter comes out of the model's own call format). With required keys the decoder picks every key itself and the model only fills in values, so nothing can be garbled, whatever the order.

That points to a fix that needs no probe and no sentence: one `anyOf` branch per step shape, every key in it required, listed in natural order (click by `target` or by `x,y`; drag with each pair of start and end; scroll; text; wait; zoom with or without a box; `effect` in each). Probe with no key-order sentence, 3 tries each:

| | house (drags) | send |
|---|---|---|
| Ember on Vertex | 3/3 | 3/3 |
| Glimmer on llama.cpp | 2/2 | 2/2 |
| DeepSeek | 2/3 (one drag without `y2`: no constraint, a model slip) | 3/3 |
| Haiku 5.5, GPT-5 mini | 3/3 each | 3/3 each |

Cost: the `computer` schema grows from ~1.3 KB to ~5.3 KB (about 1k tokens, cached with the system prompt). Missing `effect` can't happen either.

Built as above. Replays through Cube (`replay_look`), with no key-order sentence:

| Look | Valid |
|---|---|
| Ember, first drawing look | 6/6 (the sentence version got 7/8) |
| Ember, turn 3, history full of garbled keys and the old error | 6/6 |
| Glimmer on llama.cpp, first drawing look | 4/4 |
| Haiku 5.5, first drawing look | 2/2 |

Ember's drags came out with keys in Vertex's order (`x, x2, y, y2`) and the right values: vertical walls, a roof meeting at the apex. The schema Cube sends is 5.7 KB.
