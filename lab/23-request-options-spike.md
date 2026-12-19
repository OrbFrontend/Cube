# 23: Request options: hyperparameters per model, out of the way until wanted

Date: 2026-12-18. Goal: let you set the sampling and reasoning fields Cube sends (temperature, top_p, max tokens, reasoning effort, anything else) for each model, because providers accept different ones and you may want other values than Cube's. The Settings list should gain as little as possible and open the options only when you ask. This is a reading spike: Cube's request code, Orb's model configs (`../Orb/backend/api/schemas.py`, `inference/client.py`, `inference/anthropic.py`) and Anthropic's thinking docs. No live calls, because no keys are reachable from this shell ([lab 21](21-endpoints-spike.md)).

## What Cube sends today
Every value is fixed in `cube-llm/src/lib.rs`:

| Field | OpenAI-shaped route | Anthropic route | Shed when refused? |
|---|---|---|---|
| `temperature` | 0.2 | 0.2 | yes (`quirks::recover`) |
| `parallel_tool_calls` | false | as `disable_parallel_tool_use` | yes |
| `tool_choice` | `required` → `auto` → left out | `any` → `auto` | yes, stepped down |
| `max_tokens` | not sent | 4096 (`anthropic::MAX_TOKENS`) | no (the field is required) |
| reasoning | not sent | not sent | — |

What happens with providers that take only some of these:
- **Refusals are handled, but forgotten.** `quirks` sheds a refused field and retries. The learned `Facts` live in the `Client`, though, so after every restart, endpoint change or key change the first call is refused again. That is one wasted round trip per field. A real OpenAI reasoning-model refusal (`"Unsupported value: 'temperature' does not support 0.2 with this model. Only the default (1) value is supported."`, with `param: temperature`) is caught by `refused_field` through `param`.
- **Nothing can be added.** You can't turn on reasoning effort, cap output tokens, set top_p/top_k/min_p for a local model, or pass OpenRouter's `provider` routing.
- **Nothing can be changed or removed on purpose.** A model that works better at temperature 0 or 1 can't be given it. A value that is accepted but bad for that model can't be dropped.

## What Orb does
- Each `model_configs` row (endpoint + model) has `temperature`, `min_p`, `top_k`, `top_p`, `repetition_penalty`, `max_tokens`, three reasoning fields, `extra_headers` and `extra_body`.
- **`null` means "don't send it, let the provider use its default"**, which is different from any number. That three-way state (Orb's value / provider's default / your value) is what Cube needs too.
- `extra_body` is a JSON object merged over the body on OpenAI routes. On the Anthropic route only `cache_control`, `metadata` and `service_tier` get through, so an OpenAI-only field can't turn a good request into a 400.

## Reasoning differs by provider
Cube would show one "Reasoning" setting and write it in each dialect:

| Dialect | Sent as |
|---|---|
| OpenAI, Google compat, generic | `reasoning_effort: "low"` … |
| OpenRouter | `reasoning: {"effort": "low"}`; Off → `{"enabled": false}` |
| Anthropic Messages | `output_config: {"effort": "low"}`. Thinking itself is `thinking: {type: "adaptive"}`. 5.x models reject `"enabled"`, several reject `"disabled"`, and Sonnet 5.5 uses `"between_tools"` instead |

Two Anthropic facts affect Cube directly (from the thinking troubleshooting page):
- **A forced `tool_choice` (`any`) means no thinking block:** the answer starts with the tool call. Cube always forces a tool, so today Haiku 5.5's default thinking never runs inside Cube. "Reasoning: on" therefore has to send `tool_choice: auto` on that route. Cube's prose nudge already covers a model that then answers in text.
- **Thinking config and effort are part of the cached prefix.** Changing them mid-run costs one cache miss. That is fine for a setting you change rarely.

Effort alone (`output_config.effort`) still limits tokens when the tool is forced, so "Reasoning" and "Effort" could stay one setting with that meaning.

## Proposed TUI: one row, panel on demand
The Settings list gains **one indented row under Model**, the way API key sits under Endpoint. It is a child of the model, and its value says whether anything differs from Cube's defaults:

```
 ▸ Endpoint                              ‹ OpenRouter · https://openrouter.ai/api/v1 ›
     API key                             Saved · ••••fe17
   Model                                 anthropic/claude-haiku-5.5
     Request options                     Cube's defaults
   Capture scope                         Active window
```

Other values the row can show: `temperature 0.7 · reasoning low`, or `temperature 0.7 · +2 more`.

**Enter** on the row opens a panel in place of *About this setting* and *Setup*, the way the model picker does now. The Settings list stays visible above it:

```
╭ Request options · anthropic/claude-haiku-5.5 on OpenRouter ───────────╮
│ ▸ Temperature          ‹ Cube's (0.2) ›                               │
│   Top P                  Provider's                                   │
│   Max output tokens      Provider's          (Anthropic route: 4096)  │
│   Reasoning              Provider's                                   │
│   Tool call            Forced                                       │
│   Extra fields           {"provider":{"order":["anthropic"]}}         │
╰───────────────────────────────────────────────────────────────────────╯
 ↑↓ choose   ←→ Enter change   Del reset   Esc back
```

- Each value has three states: **Cube's** (Cube's default, where it has one), **Provider's** (not sent), or **a value you set**.
  - ←→ steps through common values (temperature: Cube's, Provider's, 0, 0.2, 0.5, 0.7, 1). Enter types any value. Del goes back to Cube's.
  - Reasoning steps through Provider's, Off, Minimal, Low, Medium, High.
- **Extra fields** is a one-line JSON object, checked on Enter (it must be an object), for anything not listed: `top_k`, `min_p`, `provider`, `seed`, … It is merged last on OpenAI-shaped routes. As in Orb, only an allowlist goes through on the Anthropic route, so an OpenAI-only field doesn't break Claude.
  - The essential keys are never taken from here: `model`, `messages`, `tools`, `tool_choice`, `stream`.
- **Tool call** steps through Forced (Cube's: `required`, Anthropic `any`), Auto and Not sent. It replaces the wording-based `tool_choice` step-down (see below). Auto is safe because the prose nudge is structural: a reply without a tool call is asked once more. On Anthropic, Auto is also what lets Claude think.
- `parallel_tool_calls` stays Cube's unless set to Provider's: Cube needs exactly one call, and `one_tool_call` already takes the first.

Why not something else:
- *A row for each parameter in the main list:* four or more rows that most people never touch, each meaning something different on each model.
- *A hidden key (`o` on Model):* nothing on screen shows that it exists.
- *Only an extra-JSON field:* awkward to edit on one line, and no help with reasoning, whose shape differs by provider.

When a request fails because of a field you set, the log line ends with "Change it in Settings › Request options", in the same way `describe` points to Settings › Model today.

## Config shape
```json
"request_options": {
  "https://openrouter.ai/api/v1 anthropic/claude-haiku-5.5": {
    "temperature": 0.7, "top_p": null, "reasoning": "low",
    "extra": {"provider": {"order": ["anthropic"]}}
  }
}
```
- Keyed by endpoint + model, like Orb's model configs. Model ids differ between endpoints anyway (`anthropic/claude-haiku-5.5` against `claude-haiku-5-5`), and Cube already keys keys by endpoint.
- A missing field means Cube's default, `null` means Provider's, and a value means yours.
- A model with no entry gets Cube's defaults, which is exactly what is sent today. Older configs need no migration.
- Learned refusals: see decision 2.

## Changes this needs
1. **`cube-llm`:**
   - A `Options` struct (temperature, top_p, max_tokens, reasoning, extra) passed into `Client::new` or set like `model`.
   - `body()` applies it for each protocol, with the reasoning mapping above. Fields you set join `optional`, so a refusal still sheds them and logs which one.
   - Unit tests on the loopback server: each state of each field on both protocols, extra merge with the Anthropic allowlist, and each Tool call state on both protocols.
2. **`config.rs`:** `request_options`, `options_for(endpoint, model)`, and `client()` passes them. The engine already updates `client.model` on a model change (`ambient.rs:644`). Options would be updated in the same place, and changing them would not rebuild the client.
3. **`tui.rs`:**
   - `Field::Options` row with its summary.
   - An `Options` panel modelled on `Picker` (its own `sel`, an `Editor` for typed values, `Hit` rows for clicks), drawn where `draw_models` draws.
   - Key hints for the panel, and tests like the picker's.

About 400–500 lines with tests, with most of it in the TUI panel.

## How generic the learned mechanism is (follow-up, same day)
Asked: is `quirks` auxiliary, and does it rest on text parsing? It is auxiliary: it runs only after a provider rejects a call, and if it misses, the call fails with the provider's own sentence. But almost all of it is English substring matching:

| Mechanism | Reads | Generic? |
|---|---|---|
| Field shed (`refused_field`) | needs an English marker ("unsupported", "unknown", …) **before** it even looks at the structured `param`, so a non-English error with `param` is missed too | no |
| `tool_choice` → auto / omitted, Anthropic temperature | "tool_choice" + "only"/"auto"/"support"/"unsupported" | no |
| Images refused (`refuses_images`) | "image"/"vision" + refusal wording | no |
| Route probing (`classify` → UnknownRoute) | "cannot post /", "route not found", …; Anthropic's `not_found_error` type | no (mostly) |
| Unknown model / auth hints in `describe` | 404 + "model"; 401/403 | partly |
| Auth swap Bearer ↔ x-api-key | 401/403 status; "x-api-key" only on authoritative non-Anthropic routes | mostly |
| Cache markers off once | any 400/422, kept only if the unmarked retry succeeds | **yes** |
| 429/5xx and dropped-connection retries | status, transport error | **yes** |
| Prose nudge | reply has no tool call | **yes** |
| Remembered route | whichever candidate answered 2xx | **yes** |

**Decision: drop persisting refusals, and the panel's "refused" line.** A memory built on English wording would be wrong for non-English endpoints and silently empty for them. Request options make the wording-based recoveries unnecessary: a field a provider refuses is set to Provider's by you, once, and the failed call's log line points there.

Proposed with it (needs a go-ahead, it changes shipped behaviour from lab 21):
- Remove the wording-based recoveries: field shed, `tool_choice` step-down, Anthropic temperature, image refusal. The error then reads `Model provider returned HTTP 400 …: <provider's sentence>. Change it in Settings › Request options.`
- Keep the structural ones: cache-marker retry, transient retries, prose nudge, remembered route, auth swap on status.
- Route probing: move to the next candidate on 404/405 status instead of route-mismatch wording. An unknown model on an ambiguous base URL then costs up to six probes once before failing, and listing models (`GET …/models`) usually settles the route first anyway.

## Decided (2026-12-18)
- Remove the wording-based recoveries. You see what was refused and fix it yourself.
- Options are kept for each endpoint + model.
- The row is always shown under Model.
- Remembering refusals is dropped (see above). Reasoning on Anthropic is settled by the Tool choice field.
- Keep it simple: no learned state beyond the route and the cache markers.

## Built
- **`cube-llm`:**
  - **`options.rs` (new).** It holds the `Options` struct with these fields:
    - `temperature`, with three states: Cube's 0.2, `null` = not sent, or a value.
    - `top_p` and `max_tokens`: none means Cube's.
    - `reasoning`: the effort as typed.
    - `tool_choice`: `forced`, `auto` or `off`.
    - `extra`: merged last, where `null` removes a field. `model`, `messages`, `tools`, `system` and `stream` are never taken from it.
  - **`Options::fields(protocol, dialect, has_tools)`** is the single place a request's non-conversation fields come from. The client and the TUI preview both use it.
    - Reasoning is sent as `reasoning_effort`, OpenRouter's `reasoning.effort` or Messages' `output_config.effort`.
    - Messages gets `max_tokens` 4096 unless you set another value.
  - **`quirks.rs` is deleted.** Gone with it: field shedding, the `tool_choice` step-down, Anthropic temperature, and the image refusal.
    - From `errors.rs`: `classify`, `ErrorKind`, the wording lists and `error_params`. `sentence` and `redact` stay, since they only format the provider's words for you.
    - `auth_families` no longer reads "x-api-key" from the text.
  - **Routes:** probing moves to the next candidate on a 404/405 status.
    - If no route answers, the error is the configured URL's own answer, plus "(N other routes on this host answered 404 too.)".
    - What is learned: the route that answered and cache markers refused. Both come from status codes.
  - **Hints in errors**, chosen by status:
    - 401/403: the key.
    - 404/405: the URL and the model.
    - 400/422: "Check the model in Settings, or change what Cube sends in Settings › Request options."
- **`config.rs`:** `request_options` maps endpoint → model → `Options`, and stores only entries that differ from Cube's. Deleting an added endpoint removes its options. `client()` passes them, and the engine updates `client.options` on every settings change without rebuilding the client.
- **`tui.rs`:**
  - The "Request options" row sits under Model and shows `Cube’s defaults` or a summary such as `temperature not sent · top_p 0.9 · tool choice auto`.
  - Enter opens the panel in place of About and Setup. It has six rows: ←→ steps through common values, Enter types a value (Tool choice steps instead), Del goes back to Cube's, and clicks work.
  - Under the rows: the selected row's help, then `Sends (chat/completions): {…}`, the exact fields for the route the URL names.
  - A bad value (not a number, not a JSON object, a reserved key) is reported in the status row, and the edit stays open.

## Verified
- `cargo test -p cube-llm -- --include-ignored`: 21 pass.
  - The three option states on both protocols.
  - Reasoning for each dialect.
  - The extra merge, with `null` removing a field and reserved keys skipped.
  - The serde round trip.
  - A refused temperature is not dropped on its own: the provider's sentence and the Request options hint reach the error, and it is sent again until you change it.
  - Your options on the wire.
  - The configured route's error after five 404/405s.
- `cargo test -p cube-cli`: 43 pass.
  - The panel: steps, typed values, the bad-number and reserved-key messages, Tool choice, the extra JSON, the "Sends" preview, Del, and the row summary.
  - Another model has its own options.
  - Config: saved per endpoint and model, parsed back, and an empty map pruned.
- Clippy is clean for Linux and `aarch64-apple-darwin`.
- **Not verified live.** `cube-cli`'s two ignored tests call the real endpoint from `config.json`. They failed with OpenRouter's 400 "claude-haiku-5-5 is not a valid model ID": the saved config pairs OpenRouter with an Anthropic-style id. That is a config issue, not this change.
