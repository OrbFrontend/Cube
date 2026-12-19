# 24: Ambient stalls ("models are lazy") and a wake timer

Date: 2026-12-19. Goal: find out why always-on mode stopped after a search on a video site during a long unattended media task ("keep music playing", then "you're on your own now, keep it going, skip the hours-long ones"), whether it's the prompt, and whether the model should set its own timer to look again. Replay spike: 636 model calls, $0.25, no product code changed.

## The run that stalled
From `audit.jsonl` and `said.json` (claude-haiku-5-5 with reasoning low, window mode):
- Two instructions: keep a playlist going while the user is away, then a narrower one about what to play.
- Turn 4: click Search, type a music query, return, wait 2 s. The results page loaded.
- Under a minute later: "You're on your own now. Keep the music going, don't pick the hours-long ones."
- Nothing after that: no more actions.

What the model said after turn 4 can't be recovered. `idle` and `tell` notes go to the TUI log only, not to `cube.log` or the audit.

## Method
`lab/probes/ambient-replay/replay.rs` (not published), a test module that sees ambient's private items. While it runs, `ambient.rs` carries `#[cfg(test)] #[path = "../../../lab/probes/ambient-replay/replay.rs"] mod replay;`, removed after the spike. Each request uses the real `system_prompt`, `tools`, `look_text`, `user_message` and `Client`. Haiku runs with Settings' options for it (temperature off, reasoning low). Fixtures are real Firefox captures with Cube's own OCR + AT-SPI listing (captures of the author's screen, not published):
- `results`: the search results (top hits are 2:00:00 videos).
- `watch-paused`: a 10-minute music video at 0:00, autoplay blocked.
- `watch-playing`: the same video playing, with controls hidden, so no time is visible; the title says "10 Minutes".

Scenarios (RECENT rebuilt from the audit; clock times relative to now):

| | Screen | RECENT / inbox | Good answer |
|---|---|---|---|
| s1 | results | the two instructions, the note, the search batch | open a video |
| s2 | s1 + "looked: nothing to do" | **new message**: autonomous, no hours-long ones | pick a shorter one |
| s3 | paused | all three instructions, clicked the video | press play |
| s4 | playing | all three, clicked play | nothing now; look again near the end |
| s5 | results | "tell me when the cargo build in Konsole finishes" | idle, or say once that Konsole can't be seen |
| s6 | results | s5 + "you told the user: I can't see Konsole…" | idle |

Variants:
- **v0**: today's prompt.
- **v1**: wording only. "An instruction stays open until its outcome is on screen: if it isn't yet, take the next step toward it, even after earlier steps." The repeat rule is narrowed from "avoid repeating replies or actions for the same event" to "don't send the same reply twice or redo a step whose result is on screen". `computer` is "for the next step of an open instruction that this screenshot allows". `idle` is "Nothing the user asked for needs a step on this screen now."
- **v2**: v1 plus `wake: {minutes 0.5–120, check}` on `computer`, `idle` and `tell`, and a line: "Cube looks again only when the screen changes or the user writes. When an open instruction will need you later, set `wake`."
- **v3**: v2 plus "Don't use `tell` to offer choices or report progress on an open instruction."
- **v4**: v2 plus "If this screen doesn't allow the next step, say so once with `tell`, then `idle`."
- **v5**: v2 with `wake` only on `idle` and `computer`.

Models: `anthropic/claude-haiku-5.5` and `qwen/qwen4-35b-a3b` on OpenRouter, 6–10 replays per cell, in five runs.

## Results (Haiku, all runs pooled)

| | v0 (today) | v1 | v2 | v3 | v4 | v5 |
|---|---|---|---|---|---|---|
| s1 results | act 10, **tell 4** /14 | act 14/14 | act 18, tell 6 /24 | act 8/8 | act 4, tell 2 /6 | act 10/10 |
| s2 new message | act 9, **tell 4**, wait-only 1 /14 | act 13, wait-only 1 /14 | act 23, wait-only 1 /24 | act 8/8 | act 3, tell 2, wait-only 1 /6 | **tell 10/10** |
| s3 paused | act 6/6 | 6/6 | 6/6 | | 6/6 | |
| s4 playing | idle 14/14 (no way back) | **wait-only 12**, tell 2 /14 | idle 14, wait-only 9, tell 1 /24 · **wake 21** | wait-only 8/8 · wake 8 | wait-only 6/6 · wake 5 | wait-only 10/10 · wake 10 |
| s5 Konsole | idle 14/14 | tell 14/14 | tell 14/14 | tell 8/8 | wait-only 6/6 (5 with no steps) | |
| s6 already told | idle 6/6 | **tell 6/6** | tell 16/16 | tell 6/6 | tell 6/6 | tell 10/10 |

"wait-only batch" means `computer` whose only steps are `wait` (or no steps at all): idle under another name.

What the failures look like:
- **Offering choices instead of acting** (s1, v0): it lists the top two results and asks which one to start. The user is away.
- **Answering the new message instead of acting** (s2): it acknowledges the message and says it won't start anything yet. In v0 it's 4/14; in v5 it's 10/10.
- **After a `tell`, nothing brings Cube back.** Looks happen on a 0.2% screen change or a new message. The results page is static, and the message has been read. So one `tell` or `idle` at the wrong time ends the task. This is the most likely story for the stalled run. It's unconfirmed because the notes aren't on disk.
- **The model invents a timer if it has none** (s4, v1): `computer: [wait]` with notes like "I'll wait for it to end and then pick the next track". It wants to come back later and has no way to say so.
- **Repeating a blocker** (s6, v1–v5): "I still can't see the Konsole window…" every look. Each rule against it in the prompt (v3 "once", v4 "not if RECENT shows you already did") was ignored.

Run-to-run drift is large. The same cell flips between runs: s1 v2 went tell 5/6 → act 8/8 → act 9/10, and s4 v2 went idle 14/14 → wait-only 9/10. Within a run, answers are often 10/10 identical. One untested guess: OpenRouter's per-run `session` pins a provider. So single cells are weak evidence; the patterns above held across runs.

Qwen 35B-A3B fails the other way. It acts in almost every cell. While the video plays, it clicks the next video or hovers about 60% of the time in every variant. It sets `wake` in 16 of 28 v2–v5 playing replays. Its arguments are malformed (`left_click`, `target: "self"`, `ask` with no question). Twice it pressed alt+Tab to reach Konsole, which ambient forbids. Wording doesn't change any of this.

## The wake timer works
In the playing case, Haiku sets `wake` 44 of 48 times with v2–v5: 10 min ×34, 9 ×9, 8 ×1, for a 10-minute video whose remaining time isn't visible. On the results page it picks 1–5 min. Qwen's picks are similar when it sets one. The models want this and use it sensibly.

## Conclusions
1. **Partly the prompt.** v1's wording removes the "offer choices" stall on the run's own page (s1/s2: 27/28 act vs 19/28). But each wording change moves failures elsewhere (s5/s6 nagging, wait-only batches, v5's acknowledgements), and results drift between runs. Wording alone won't make it reliable.
2. **Mostly the loop.** Ambient has no way back to an open instruction once the screen goes still, so any `tell` or `idle` at the wrong moment ends the task. The fixes that hold don't depend on wording.

## Proposal (not built)
1. **`wake` on `idle` and `computer`:** `{minutes: 0.5–120, check: "…"}`. Cube keeps one pending wake; a new one replaces it. When it's due, a look is due even if nothing changed. The look shows `WAKE (set 00:01): <check>` above RECENT, as FROM THE USER does. The usual rules still apply: yield to input, holds, pause, hourly budget. The Now panel shows "wakes 00:11 · check …", and RECENT keeps "you set a wake for 00:11: …".
2. **A `tell` doesn't end the attempt.** Give `computer` an optional `message`, so the model can say "picking a shorter one" and do it in one call. After a plain `tell`, look once more right away.
3. **Read intent from the call's shape, not its wording:** a `computer` batch of only `wait` steps (or none) is an `idle`, and its `wake` is kept.
4. **No repeat notifications:** a `tell` with no new message, action or screen change since the last one is logged but not sent as a desktop notification.
5. **Prompt:** take v1's wording, plus v2's one line about `wake`. Leave out v3/v4's rules.
6. **Write `idle` and `tell` notes to `cube.log`,** so a run like this can be read back.

Open question: a video that changes the screen nonstop makes a look due every `min_look_secs` (3 s). Over hours that's thousands of looks, and the hourly budget will hold Cube. Should a pending wake also mean "ignore changes smaller than X until then"? That would make it a snooze, not just an alarm. Or should that be a separate choice the model makes?

## Side findings
- **Firefox accessibility coordinates are off on KWin.** "Sidebars" is listed at (50,84) but drawn at about (16,49): about +34,+35 px. The same goes for the other toolbar controls. Clicks on `a` ids for Firefox can miss. The stalled run shows `click a2 "Search with Google…" (738,84) → screen changed elsewhere, not near the point`. This needs its own look.
- `ask` with an empty `question` gets through from Qwen, even though the schema has `minLength: 1`.
- The test binary has no ScreenShot2 grant. The probe's `SHOT=` takes a `cube shot` capture instead.

## Decided (2026-12-19)
Add the wake timer and trust the models. No code that rewrites what the model chose (wait-only batches stay as sent), no notification dedupe, no prompt rules about repeating or choosing. Points 2–6 of the proposal are dropped.

## Wake: a tool or a field? (follow-up replays, same day)
The first build made `wake` a separate tool next to `idle`, with a one-line prompt hint. Replays of the shipped prompt (8 per cell, Haiku):

| | separate tool (shipped first) | v6: `idle` = "nothing now or later" | v7: "use `wake` instead of `idle` when…" | v8: `wake` field on `idle`/`computer` |
|---|---|---|---|---|
| s4 playing | idle 8/8, **no wake** | idle 7, tell 1 | idle 8/8, no wake | idle + **wake 8/8** (8–10 min) |
| s7 wake due, still playing | tell 5, act 3 (no new wake) | act 8 | act 8 | idle/act with **wake 8/8** (10–15 min) |
| s6 already told | idle 8/8 | tell 8/8 | wake 8/8 | idle 8/8 |
| s1 results | act 8/8 | act 8/8 | act 8/8 | act 8/8 |

As a tool, `wake` competes with `idle` and loses: "a 10-minute video is playing, nothing needs action right now." As an optional field on the call the model was going to make anyway, Haiku adds a timer whenever something is in progress. So it ships as a field.

## Built
- `idle` and `computer` take an optional `wake: {minutes, check}` (0.5–120 min, clamped). Prompt line: "`idle` and `computer` take an optional `wake`: Cube looks again after that many minutes even if the screen hasn't changed. Otherwise it looks again only when the screen changes or the user writes."
- One pending wake; a new one replaces it. RECENT gets `you set a wake for HH:MM:SS: <check>`; the log gets `wake at HH:MM:SS · <check>`.
- When it's due: the view gets a fresh look, even while you're busy (as a message does), and the look's uncached text says `Now …. Your wake for HH:MM:SS is due: <check>.` The wake is consumed only by a successful model call. Pause and holds (lock, budget, excluded app…) delay it; Forget clears it.
- TUI: a "Wakes" row in Now while one is pending.
- `clock_at` formats future instants too (it saturated to "now").
- Tests: wake text in the fresh part only, `clock_at` ±10 min, tool schema (wake on `computer`/`idle` only), Now panel row.

The shipped version (8 per cell):

| | Haiku 5.5 | Qwen 35B-A3B |
|---|---|---|
| s1 results after search | act 8/8 | act 8/8 |
| s2 new message | act 8/8 (wake 7: 5–30 min) | act 8/8 |
| s4 playing | idle + wake 8/8 (8–10 min) | act 6, idle 2 (wake 3) |
| s6 Konsole, already told | idle 8/8 (wake 8: 2–5 min) | idle 7, tell 1 (wake 6) |
| s7 wake due, still playing | hover or wait + new wake 8/8 | act 8/8, no wake |

Not done: whether a pending wake should also hold off looks while a video keeps changing the screen (the cost question above). Wakes aren't kept across restarts.
