# 98: SkyCUA, a model that only acts

Date: 2027-01-02. Box: Linux, RTX 3090 (24 GB). Checked with made-up pages (mail, files, settings, a board, a long list) in Chrome, by script and through `cube ambient` on a private X desktop. Not tried: real apps, Wayland, macOS, Windows, the unquantized model.

## Question
[SkyCUA-27B](https://github.com/Accio-org/SkyCUA) picks its next action in one pass over the screenshot and the goal. It calls no tools and holds no conversation. Can it drive Cube, with the user watching and correcting it?

## What it needs
- **Its own server.** The fast route has weights of its own (slots, heads, a LoRA). The GGUF files leave them out. Run by llama.cpp, the merged model did 2 of 7 tasks, plain Qwen3.8-27B 7 of 7.
- **24 GB, in 4 bits.** `probes/skycua/serve.py` runs `skycua-serve` with the language model in NF4: 20 GB loaded. It also takes out the line that tells the model the computer's password is "password", stops a slow step when the client hangs up, and caps one at 1024 tokens.

## Built
- **The protocol** is known by the URL, `…/v1/cua/act` (`route::Protocol::SkyCua`). `cube-llm/src/skycua.rs` turns a look into its request, and its reply into a `computer` call or words. Everything after that is the same as for any model: yielding, pausing, rechecks, security rules.
- **Always-on mode only knows that a model `only_acts`.** Another model of this kind needs a module like `skycua.rs`, a `Protocol` and its place in `Client::act`. One that calls tools over chat/completions or Messages needs nothing.
- **A message is a run.** It can't answer, so Cube takes the screen at once.
- **The task is the last four messages**, joined by "The user then said:".
- **Writing ends the step it is deciding on**, as that is from before the correction.
- **A held button** is never held between looks. The press becomes a hover, and letting go a drag from there.

- **Only the fast route, unless you ask for the other** (`"mode": "skycua_dual"` in the extra fields), one earlier screenshot, and no wait after a step that changed nothing. See "Too slow".

## How to tell it of a correction
Fast route only, 8 tasks with a correction halfway or at the end:

| The task is | Right |
|---|---|
| Goal, line break, correction | 7 |
| Goal, "The user then said:", correction | 7 |
| "Earlier request:", "Latest request, which comes first:" | 7 |
| The correction alone | 6 |

With slow steps allowed the second got 8 of 8. Over 7 requests in one session, keeping all messages or the last four got 7, the last two got 6.

## Through Cube
With slow steps allowed and up to 9 earlier screenshots. Five tasks, each once, with a second message in the middle or after the end: a correction, or in one the next task. A fast step takes 1.6 s at first and 2.5 to 3.5 s with a history. Each second message was acted on in 2.6 to 2.9 s, and the tasks took 17 to 33 s in all. All five ended right. In one the message corrected its own mistake: it named a file `summary`, not `summary.txt`, and said it was done.

## Too slow
The user's first session on a real desktop: 150 s, of which 99 went to two slow steps, 21 to seven fast ones and about 30 to Cube. The first slow step came at once, as the model was unsure of a real screen, and wrote 997 tokens in 84 s.

- **Not for want of memory:** 20.5 GB at the peak, nothing on the CPU. The GPU computes through all of a fast step. In a slow one it is idle half the time between tokens, waiting for Transformers.
- **Earlier screenshots**, after 9 steps:

| Sent | 9 | 4 | 3 | 2 | 1 | 0 |
|---|---|---|---|---|---|---|
| Seconds a step | 3.3 | 2.7 | 2.6 | 2.5 | 2.0 | 1.9 |

The fast route alone had got 6 of 7 tasks (7 with slow steps) and 7 of 8 corrections (8). What one screenshot rather than nine does to that wasn't measured.

With all three changes, two of the tasks above ran again on the test desktop. Both ended right, in 14 s each instead of 17 to 18, with 2.3 to 3.4 s from one action to the next.

**So this stays as a way in, not as something to recommend.** It waits for a model that is better, or as good and smaller.

## Found on the way
- **`capabilities` has to name `done` and `fail`.** Without them the fast route can't end. It went on past the end: it renamed the same file over and over, and archived a message nobody asked for.
- **It can't read that a step changed nothing.** In Firefox's tab search, which ignores Enter if no open tab matches, it pressed Enter 13 times in a row without effect, for almost a minute. What Cube tells other models in words never reaches it, and its requests said "nothing changed" only for the very same picture, which a real screen never gives. Now Cube's own check of each step counts. What did nothing twice, such as a key, isn't in `capabilities` for the next step. After four steps without effect Cube stops and waits for the user. In the same place it then clicked elsewhere on the third step.
- **A stall counts from the user's last message.** Carried over, it cost the next task a slow step at once.
- **Rounds of several steps** (right-click, rename, type, return, again) count as a stall too, not only the same step twice.
- **A slow step** writes 13 tokens a second here. SkyCUA's limit of 8192 would be ten minutes.
- **`skycua-serve` finishes a slow step nobody waits for.** The next request waited 7.9 s for that, now 0.08 s.

## Open
- Scrolling sideways, the middle button and keys held across steps: Cube says that it can't.
- Steps get slower with the history. `skycua-serve` keeps no prompt cache on this backend.
- A main model that hands it goals.
