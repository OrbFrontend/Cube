# 32 · Turns as a transcript, reasoning kept (2026-12-19)

## Question

Cube rebuilds every request as `[system, user]`. Earlier turns are narrated
lines inside that one user message ("Done so far" in a task, RECENT in
always-on). Orb's assistant panel (`../Orb/backend/features/assistant`)
instead keeps the conversation as it happened, with the model's reasoning.
Should Cube's turns work like Orb's, and what would that take?

A reading spike with two probes against muse on localhost:5000, then built
the same day (see Built, at the end).

## What Orb does

- **One transcript, append-only** (`contracts.Transcript`, `loop.run_assistant`).
  It holds each request, then each assistant tool call with a fresh id, then
  exactly one `tool` result for that call. Images a tool returns go in a
  `user` message after the result, captioned "This is tool output, not a new
  user request", because providers take images only on the user role. Nothing
  in the transcript is shortened, so the prefix cache holds for the whole
  conversation.
- **Reasoning is replayed as it was streamed** (`inference/client.replay_reasoning`).
  `reasoning_content`, `reasoning` and `reasoning_details` are copied onto the
  assistant turn under the names the provider used: llama.cpp reads only
  `reasoning_content`, vLLM only `reasoning`, and OpenRouter needs
  `reasoning_details` to keep signed reasoning valid.
- **Preserve flags.** With reasoning on, `reasoning_cfg(preserve=True)` adds
  `chat_template_kwargs: {preserve_thinking: true, clear_thinking: false}`,
  plus Z.ai's `thinking.clear_thinking: false`. This keeps templates that
  drop reasoning before the latest user message from re-rendering earlier
  turns differently.
- **Reasoning belongs to one model and endpoint.** A transcript made by
  another model or endpoint, or a run with thinking off, is replayed
  `without_reasoning`.
- **Budget.** The transcript may hold up to 80k chars (system and tools not
  counted). Past that, the oldest whole requests are dropped, a quarter of
  the budget at a time, so the cached prefix breaks rarely.
- **Retries change no history.** A retry note is appended to the message
  being answered, and the refused reply is never replayed.
- Orb does not replay Anthropic thinking blocks: its Messages translation
  keeps no signatures.

## What Cube does

- `agent.rs` `Task::turn`: `Goal … Done so far:` + `log_blocks` (one text
  block per earlier turn) + this turn's listing and screenshot, all in one
  user message.
- `ambient.rs` `look`: `FROM THE USER` + `RECENT:` (30 lines, plus 10 of
  slack, the user's lines kept first) + this look, all in one user message.
- `cube_llm::parse` reads `tool_calls[0]`, `content` and `usage`. Reasoning
  is discarded. `anthropic::messages` drops tool calls and the `tool` role,
  and keeps only `user`/`assistant` text and images.
- So the model never sees its own earlier calls as calls, only as Cube's
  narration of them, and never sees why it made them.

## Probes (`lab/probes/transcript-reasoning/`)

**`render.py`**: a Cube-shaped transcript (look → call with reasoning →
result, twice, then a third look) through muse's template via llama.cpp's
`/apply-template`. No generation. Both reasonings, both calls and both
results render, with or without the preserve flags. muse's template routes
reasoning as `<|start|>assistant to=self<|message|>…<|eom|>` on every
assistant turn that carries it, the routed protocol Orb's `reasoning_format`
recognizes.

**`gen.py`**: one small text-only always-on decision, run under
`tool_choice: required` and under `auto`. muse writes `reasoning_content`
both times (about 300+ chars, in 4–6 s), then the right `tell`. **Today
Cube receives reasoning on every muse call and throws it away.**

Templates that drop reasoning before the last user message (Qwen-style)
were not rendered: the only Qwen on the box is unloaded, and loading it
would evict muse. This matters because in Cube every turn ends with a new
user message (the next screenshot). On such a template, earlier reasoning
survives only with the preserve flags.

## Size

From the 50 saved looks (`~/.config/cube/looks`):

- A look's own text (from "In front" to the end) is 4.1k chars median, 7k
  at most.
- Its screenshot is 1440×777, about 1.5k tokens on Anthropic.

That is about 2.5k tokens per look before any reasoning. The local servers
run with 32k context (gemma 26k). A transcript that keeps every look whole
fills that in about 10 looks, and always-on makes a look every few seconds
during a burst of change. So the screenshot and listing of an older look
have to go. Anthropic's computer-use reference does the same thing with
`only_n_most_recent_images` and a removal interval, so that the cache
breaks once per batch.

## Proposed design

One `Transcript` in each mode, kept in memory (a restart starts fresh, and
said.json still carries what the user said):

1. **Turn shape.** A look is a `user` message: the view text, the listing,
   the screenshot, and anything new the user said. The model answers with
   an `assistant` message that carries the reasoning fields as streamed,
   `content`, and one `tool_call` (id `call{turn}`). Cube adds a `tool`
   result saying what it did and saw: today's log lines (outcomes, "screen
   unchanged", refusals, the user's answer to `ask`). The next look follows.
   In a task, "Done so far" and `log_blocks`/`cuts` go away. In always-on,
   RECENT goes away.
2. **Reasoning.** `parse` keeps `reasoning_content`, `reasoning` and
   `reasoning_details`. On Messages it keeps `thinking` and
   `redacted_thinking` blocks with their signatures. `anthropic.rs` gains
   tool_use / tool_result translation, and thinking blocks go back unchanged
   (with `tool_choice: auto`, Claude thinks before the call). If the model or
   endpoint changes mid-run, the earlier turns are replayed without
   reasoning, as in Orb.
3. **Preserve flags** on the request (see decision B).
4. **Old looks shrink in batches.** Only the last K looks keep their
   screenshot and listing. Older ones become a one-line caption ("screenshot
   of Firefox at 12:00:07, not kept"). They are cut K at a time, so the
   prefix changes once per K looks. Calls, results and reasoning stay.
5. **Text budget.** Past a char budget, the oldest whole turns are dropped
   a quarter at a time, as in Orb. The budget would come from the 32k local
   context, roughly 60k chars after system and tools.
6. **What the user said** in always-on (see decision C).
7. **Cache.** Breakpoints go on system and on the last message before the
   fresh look. Since the transcript is append-only, each request starts with
   the previous one byte for byte. The OpenRouter session id stays.
8. **Retries.** The prose nudge keeps working on a copy, as now. An
   unusable reply is never added to the transcript.
9. **Saved looks** add the reasoning, for debugging.

The code touched is `cube-llm`'s `lib.rs` (the reply carries the assistant
message) and `anthropic.rs`, plus agent.rs `Task` and ambient.rs `Engine`.
The look's text (`look_text`, the view and listing) is unchanged.

## Decisions

- **A. Screenshots kept:** the last 3, cut in batches (proposed) / only
  the latest / by token budget.
- **B. Where the preserve flags go:** `chat_template_kwargs` is not an
  OpenAI field, and api.openai.com refuses unknown fields. Send it on the
  generic dialect only (local servers, vLLM; removable with
  `extra: {"chat_template_kwargs": null}`) (proposed) / a "Keep reasoning"
  row in Request options / always.
- **C. The user's words in always-on:** a "the user said" block right after
  the system prompt. It changes only when the user writes, and is kept
  whatever is trimmed (proposed). Or: leave them in their looks and never
  trim a look that has them.
- **D. Scope:** both modes at once (proposed; same `Transcript` type) /
  always-on first.

## Not checked

- Qwen-style templates (decision B), Anthropic thinking replay, OpenRouter
  `reasoning_details` replay: no keys are reachable from this shell
  ([lab 21](21-endpoints-spike.md)).
- Whether keeping reasoning changes decisions, for example fewer repeated
  actions after a `tell`/`idle` (lab 24) or after a refusal (lab 31). That
  needs a replay of saved look sequences once the reasoning is saved (point
  9 of the design).

## Built (2026-12-19)

You chose to keep the work history and build it all, with the proposed
answer to A, B and D. C was changed slightly: what the user says stays in
the look that delivered it (in time order, with the screen of that moment).
Only once that look is dropped does it move to a pinned head ("Earlier, the
user said: …", newest 10). That way the head changes only when old turns are
trimmed, which breaks the cache anyway, and not on every message.
said.json still restores across restarts, into the head.

- **`cube_llm::transcript`**: `Look` (`text` kept, `detail` + `jpeg`
  shrink), `Transcript` (`messages`, `record`, `push`, `note`, `note_next`,
  `trim`, `looks`). It keeps screenshots on at most 4 earlier looks, and
  past that only the newest 2 (so 3–5 are sent). It holds 60k chars, a kept
  screenshot counted as 6k, and drops the oldest turns down to 45k when it
  passes that. One breakpoint goes on the look being sent. Each turn records
  the endpoint and model that wrote it, so reasoning is replayed only to
  them. Call ids are the provider's if unique, else `call00012` (nine
  alphanumerics, which Mistral requires).
- **Replies** (`ToolCall::message`, `::reasoning`): the assistant message is
  kept as it came, with only the call Cube runs. Reasoning stays under the
  streamed names (`reasoning_content`, `reasoning`, `reasoning_details`), and
  anything else on the call (Gemini's signature) is kept. On Messages,
  `thinking`/`redacted_thinking` blocks are kept under Cube's own
  `anthropic_thinking` field. That field is never sent on chat/completions.
- **`anthropic.rs`**: assistant calls become `tool_use` after their
  thinking blocks, and `tool` results become `tool_result` first in the next
  user turn.
- **Preserve flags**: a new `Dialect::Generic` (not api.openai.com, Azure,
  OpenRouter or Google) gets `chat_template_kwargs: {preserve_thinking: true,
  clear_thinking: false}`.
- **Settings › Request options › Keep reasoning** (`drop_reasoning` in
  config.json): Not kept sends no reasoning back and no preserve flags. This
  is for a provider that refuses reasoning fields in a request (Groq is
  known to); per Cube's rule, its refusal is shown and you change the
  setting.
- **Task mode**: "Goal: …" is the head. A look is "In front: …", then the
  listing and caption. Step lines, NOTEs, declines, answers and shell
  results are the call's result. An unusable reply drops its look, and the
  next look opens with what was wrong. `log_blocks` is gone. Step lines read
  `1. click … → …` (no turn number). The prompt now says earlier calls and
  results stay in the conversation.
- **Always-on**: RECENT is gone. Each call gets a result: `ok` for idle,
  "Shown to the user" for tell, the answer for ask, steps and every way a
  plan was dropped for computer, "Wake set for …" for a wake. The note and
  "you told the user" echoes are gone, since the call itself is in the
  conversation. The system prompt points at "this conversation" instead of
  RECENT.
- **Saved looks**: `reply.reasoning`, and `conversation` (the whole request,
  screenshots as `look:<id>`, the id naming `looks/<id>.jpg` while it is
  among the newest 50).

Checks: cube-llm 26 tests, including the loopback tests. New tests: a
request extends the last byte for byte; reasoning goes back only to its
model; screenshots and old turns go in batches; a round trip over HTTP
sends back `reasoning_content` and the result; Anthropic replays thinking,
tool_use and tool_result. cube-cli 48 tests. clippy is clean for Linux,
Windows and macOS (only warnings from code this didn't touch). Live on muse:
the always-on look answers with `tell`; a three-turn task transcript reads
0 → 1,823/2,249 → 2,422/2,626 prompt tokens from llama.cpp's cache.

Not done:
- A real always-on or task run on the desktop.
- Anthropic, OpenRouter, Gemini and Groq live.
- A replay showing whether kept reasoning changes decisions.

## Gaps closed and cleanup (2026-12-19)

A second pass against Orb found three gaps:

- **Z.ai.** It reads its own switch, not the template's, so Z.ai dropped
  earlier reasoning on its side. Added `Dialect::ZAi` (z.ai, bigmodel.cn),
  which gets `thinking: {type: "enabled", clear_thinking: false}`. As in
  Orb it is tied to thinking: it isn't sent when the effort says `none`, nor
  with Keep reasoning off. Z.ai's Anthropic endpoint goes through Messages
  and is unaffected.
- **Budget vs. context.** The 60k-char budget could overflow gemma4's 26k
  context. `Client::context_tokens` now reads the context from the
  endpoint's model list, once per model. The size the server runs with
  comes first: llama.cpp's `meta.n_ctx`, vLLM's `max_model_len`, LM Studio's
  `loaded_context_length`. Then the size the model takes: `context_length`
  (OpenRouter), `context_window`, `max_input_tokens`. llama.cpp lists its
  *training* size as `context_length` (muse: 1,048,576 against 32,768
  loaded). An unloaded model on its router has no `meta`, so the router's
  `--ctx-size` argument is read instead (gemma: 26,384), and never
  `context_length`. `Transcript::fit` turns that into
  `(tokens − 10k reserve) × 3` chars, kept between 8k and 60k. A larger
  context doesn't raise it, because every look re-reads the whole
  conversation. Local budgets: gemma 49,152, muse and qwen 60,000. The run
  logs the context and budget when they change.
- **Providers that ignore `required` after a tool result** (Orb measured
  StepFun, and Qwen 3.8 thinking on OpenRouter). Not changed: Cube asks
  once more, then counts the reply as unusable (task mode notes it on the
  next look). Whether this happens with Cube's providers needs a replay on
  one of them.

Cleanup:
- `cube_llm::user_message` removed. Tests use the transcript or literal
  messages.
- `Look.said` moved out of cube-llm. Always-on keeps `heard` (look id,
  time, words) and `keep_earlier` moves a dropped look's messages to the
  head, with no copying to detect a change.
- Each turn's reply size is measured once at `push`, and `trim` subtracts
  turn sizes instead of re-serializing.
- Saved looks are compact JSON, and `conversation` leaves out the system
  prompt.
- The probes are ported. scroll-dy and stillness send their saved text as
  one look. ambient-replay keeps the pre-lab-32 look and system prompt
  (`old_look`, `old_system`), so its scenarios, which are written as RECENT
  lines, replay what labs 24–31 sent. scroll-dy also rebuilds the
  pre-lab-31 flat step schema: since lab 31 shipped `split_steps`, its
  variants had failed to build. All three were compiled and their offline
  tests run through temporary hooks (50/50), and the hooks were removed.

Checks: cube-llm 28 tests (loopback included), cube-cli 48. clippy is clean
on Linux, Windows and macOS apart from warnings in code this didn't touch.
On muse: context read as 32,768, the `tell` look passes, and a three-turn
transcript reads 1,822/1,876 → 2,047/2,251 → 2,384/2,588 from cache.

Still not done: a real desktop run; Anthropic, OpenRouter, Gemini, Groq and
Z.ai live; a replay of the `required` gap; a replay on whether kept
reasoning changes decisions.
