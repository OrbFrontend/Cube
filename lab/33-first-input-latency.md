# 33 · First input latency (2026-12-19)

## What the first step waited for

- Before the first model call, Cube fetched the model list for the context
  size. On OpenRouter that can be several MB. Only `trim` needs the budget.
- After every reply, Cube wrote the JPEG and JSON and pruned the looks
  directory before acting.
- The cache breakpoint came before the screenshot. The next request had
  to prefill that image again (about 1.5k tokens, lab 32).

## Built

In both modes the first lookup runs alongside the model call. Whichever
finishes last sets the pace. Each updates its own fields under the lock.
`fit` runs after `push`, just before `trim`. The saved conversation still
comes from before `push`. A detached thread writes and prunes the files.

A look ends with the screenshot, then its caption. The breakpoint goes on
the caption so it covers the image even where only text takes a marker.
Without a screenshot the one text part gets it.

`act after` runs from turn start (the capture check in always-on) to the
first step, including approvals and screen rechecks.

Offline tests cover the concurrent replies and the byte-for-byte prefix
apart from the marker. No live desktop timings or provider cache counts.

## Live check (2026-12-19)

The desktop run didn't happen: the screen was locked, and always-on held
("Screen locked") without a look. So `act after` is still unmeasured.

`later_turns_hit_the_prompt_cache` on Haiku 5.5 via OpenRouter, with its
frame enlarged to a blank 1440×777 for the run (not committed), against
HEAD and this change (cached / prompt tokens):

| | before | after |
|---|---|---|
| turn 2 | 2,162 / 5,474 | 3,622 / 5,472 |
| turn 3 | 4,001 / 7,354 | 5,458 / 7,346 |

The previous look's screenshot (~1.46k tokens) now comes from the cache:
the uncached part of each request drops from ~3.3k to ~1.85k tokens.
