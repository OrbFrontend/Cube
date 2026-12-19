# 21: Endpoints, discovery and providers: what Orb does, and what Cube should take

Date: 2026-12-18. Goal: Cube should work with any model endpoint you point it at, not just OpenRouter: find the right route from a URL, find the models, and get past the request fields each provider refuses. Reference: `../Orb/backend/inference/` (`endpoint_profiles.py`, `providers/`, `ledger.py`, `errors.py`, `client.py`, `anthropic.py`). This is a reading spike with no live calls: this shell has no API keys and no local model server on 11434, 1234, 8080 or 8000.

## Where Cube stands
- `cube-llm` is 264 lines. One `Client::from_env()` reads `CUBE_LLM_URL` (default `https://openrouter.ai/api/v1`), `OPENROUTER_API_KEY` (required) and `CUBE_MODEL`. `config.json` holds only `model`.
- Every request goes to `{base}/chat/completions` with Bearer auth plus OpenRouter's `X-Title` and `X-Session-Id`, regardless of host.
- The body is fixed: `tool_choice: "required"`, `parallel_tool_calls: false`, `temperature: 0.2`, the system prompt as a one-part list carrying `cache_control`, and the screenshot as an `image_url` data URL.
- **Bug: provider errors are retried and their text is lost.** ureq 3 defaults to `http_status_as_error(true)` (checked in `ureq-3.6.0/src/config.rs:1068`). A 400 therefore becomes `Model request failed: http status: 400`, falls into the transport-retry arm three times, and the provider's sentence never reaches the log. The comment "API errors are not [retried]" holds only for the HTTP 200 `{"error": …}` that OpenRouter sometimes sends.
- **Budget only works on OpenRouter.** `ambient.rs:931` does `call.cost.unwrap_or(0.0)`. `usage.cost` is OpenRouter's own field, so on any other endpoint `budget_per_hour` never trips and nothing says so.
- The TUI checks for `OPENROUTER_API_KEY` by name (`tui.rs:250`, `main.rs:365`).

## How Orb does it
Orb has three layers. Each is keyed by the **URL shape** the user configured, never by the model name.

1. **Routes (`endpoint_profiles.py`).** Each configured URL resolves to an `EndpointRoute { protocol: openai|anthropic, url, models_url, auth_family: bearer|anthropic, authoritative }`.
   - A URL ending in `/chat/completions` or `/messages`, or one carrying a provider's own OpenAI base (Google's `/v1beta/openai`), is *authoritative*: only that route is used.
   - Any other URL is ambiguous. Orb tries, in order: `{url}/chat/completions`, `{url}/messages`, `{root}/v1/chat/completions`, `{root}/v1/messages`, then each dialect's OpenAI base at the root.
   - Orb moves to the next candidate only when `errors.classify()` says `unknown_route`. That means a body containing "cannot post /", "route not found", "unknown endpoint", "unrecognized request url" or "unsupported endpoint", or Anthropic's `not_found_error` without the word "model". A 404 that names the model is `unknown_model`, so Orb does not keep probing.
   - On 401/403 Orb swaps auth once, Bearer ↔ `x-api-key` + `anthropic-version`. It does this only when the route is ambiguous or the error names `x-api-key`.
   - The route that succeeds is remembered for each (URL, model), and a successful model listing remembers it for the whole URL. Later calls skip probing.
2. **Dialects (`providers/`).** Each provider is a small class with `matches(url)` plus hooks that default to plain OpenAI: `profile(model)`, `prepare(body)`, `recover(...)`, `auth_headers`, `normalize_model_id`, `delta_reader`. The first match wins, and an unknown host speaks plain OpenAI. There are four: OpenRouter (a marker only), Google (Bearer on the compatibility layer, `models/` prefix removed, `reasoning_effort` as the only reasoning control, thought text kept out of content), DeepSeek (no forced `tool_choice` while thinking) and NanoGPT (optimistic strict `response_format`). Whole protocols live outside the dialects: Anthropic Messages is a translation in `anthropic.py`.
3. **Ledger (`ledger.py`).** `PairFacts` holds what each (URL, model) pair was *seen* to refuse, in memory for the life of the process, and it is forgotten when the URL, key or proxy changes. Before each request, `prepare_request_body()` applies the dialect and then everything learned. On a ≥400 response, `recover_from_error()` matches a known refusal, records it, changes the body and retries. Recoveries that apply to every provider:
   - `tool_choice` refused for the forced value only (→ `auto`), refused outright (→ dropped), or refused while reasoning.
   - **Any top-level body key the error names** near refusal wording ("unknown field", "unsupported", "not allowed" …), taken from the error's `param` or found within 48 characters of the wording, and never an essential key (`model`, `messages`, `tools`, `tool_choice`, `max_tokens`). A strict server is walked one field per rejection to a body it accepts.
   - **Cache markers:** as a last resort on a 400/422, one retry without them. The refusal is recorded only if that retry succeeds, because strict schemas (DeepSeek's string-only system content) reject the one-part list without naming `cache_control`.
   - A ladder of `reasoning_effort` levels, a reasoning-off switch dropped when reasoning is mandatory, and replayed reasoning fields dropped.
4. **Discovery (`client.list_models`).** `GET models_url` on the same route and auth candidates, with a 20 s timeout. The response must satisfy `data[].id`. Ids pass through the dialect's normalizer and come back sorted. A successful listing also remembers the route. If discovery fails, the UI falls back to a free-text model field.
5. **Config.** The `endpoints` table holds `url`, `api_key`, `completion_mode`, `proxy` and `kind`. Models hang off an endpoint in `model_configs`. Orb offers no presets: you paste a URL, and routing and the ledger handle the rest.

## What carries over to Cube, and what doesn't
Cube is synchronous Rust, makes one non-streaming call per turn, and always sends a screenshot. Here is what that means for each part:

| Orb piece | For Cube | Why |
|---|---|---|
| Route resolution and candidates, `classify()` | **Take as is** | It is pure string logic, and it lets one URL field cover OpenRouter, OpenAI, Anthropic, Google, Ollama, LM Studio and llama.cpp |
| Auth family and the one-swap rule | **Take** | Needed for direct Anthropic keys and proxies |
| `list_models()` | **Take**, and feed the TUI model field | It is the discovery part |
| Dialects as classes | **Take as a Rust `enum` + `match`** | Cube needs fewer hooks: `matches`, `extra_headers` (OpenRouter's session and title move here, off other hosts), `auth_headers`, `normalize_model_id`. No `delta_reader`, because Cube doesn't stream |
| Ledger: tool_choice, body field, cache markers | **Take** | Cube's fixed body hits all three: `temperature: 0.2` (OpenAI reasoning models take only 1), `parallel_tool_calls` (some local servers), `"required"` (llama.cpp and Ollama vary), and the system prompt as a list |
| Reasoning-effort ladder, replay fields, reasoning-mandatory | **Skip for now** | Cube sends no reasoning controls and replays no assistant turns |
| Anthropic Messages translation | **Later, optional** | A non-streaming translation is small (system and blocks, `image` base64 source, `tool_choice: any`, native `cache_control`). It lets a raw Anthropic key work without OpenRouter |
| Structured `response_format` instead of tools, judge routes, text mode, Claude Code client | **Skip** | Specific to Orb |

What Cube needs that Orb doesn't have:
- **Images refused.** A non-vision model (DeepSeek's API, many local models) is useless to Cube. Its first image refusal should stop the run with "this model can't see screenshots", not three retries.
- **`tool_choice: auto` fallback.** Cube expects exactly one tool call. If a pair needs `auto` and the model answers with plain text, retry once with a nudge, and then fail clearly.
- **Cost when `usage.cost` is missing.** Either an optional per-model price in config (`$ per M input / cached / output`), or the budget turns off with a visible "spend unknown on this endpoint" in the TUI. Silently counting $0 is the one wrong answer.
- **Local discovery, an addition to Orb.** When the setup screen opens, try `GET /v1/models` on `localhost` ports 11434 (Ollama), 1234 (LM Studio) and 8080 (llama.cpp) with a 300 ms timeout, and offer whatever answers. Orb never does this. It costs three loopback connects.

## Proposed plan (not started)
0. **Fix error handling first.** Set `http_status_as_error(false)`. On ≥400, read the body, keep the provider's sentence, and retry only on transport errors, 429 and 5xx.
1. **Routes and errors in `cube-llm`:** add `endpoint.rs` (`Route`, `route_for`, `candidates`, `classify`) with unit tests ported from Orb's cases. Keep the loopback test server pattern already in `lib.rs`.
2. **Dialect `enum`:** OpenAi (default), OpenRouter, Google, Anthropic-native (once step 5 lands). OpenRouter headers are sent only to OpenRouter.
3. **Ledger:** a `Mutex<HashMap<(url, model), Facts>>` in the `Client` holding the route, tool_choice auto/refused, body fields refused, cache markers refused and images refused. Recovery runs inside `one_tool_call`, with at most 3 recoveries per call plus unlimited field sheds, as in Orb.
4. **Config and TUI:** add `endpoint` and an API key to `config.json`, with presets in the TUI (OpenRouter, Anthropic, OpenAI, Google AI Studio, local servers found by discovery, Custom URL). The model field picks from `list_models()` and falls back to free text. `CUBE_LLM_URL`, `CUBE_MODEL` and `OPENROUTER_API_KEY` still override, so nothing that works today breaks. Budget handling follows the decision below.
5. *(Optional)* Anthropic Messages transport, non-streaming.

Each step builds and is testable without the next. Live checks for 1–4 need a key, or a local server on the desktop session, not this SSH shell.

## Open decisions
- **API key storage:** plaintext in `config.json` (as Orb does, and simplest in the TUI), an env var name per endpoint (`api_key_env`, no secret on disk), or the OS keychain (Keychain, Secret Service, Credential Manager: three more integrations).
- **Budget off OpenRouter:** a per-model price in config, or turn the budget off with a warning.
- **Anthropic native transport:** now (step 5), or only once someone needs a raw Anthropic key.

## Decided (2026-12-18)
- The key is stored in `config.json`, and the file is now written with mode 0600.
- The spending limit is one budget across all endpoints. If an endpoint doesn't report cost, Cube says so.
- The Anthropic Messages transport is ported now. Model names come from the endpoint's own list instead of being typed.

## Built
- **`cube-llm`** (`route.rs`, `errors.rs`, `quirks.rs`, `anthropic.rs`, `lib.rs`):
  - `Client::new(endpoint, key, model)` replaces `from_env`.
  - ureq now has `http_status_as_error(false)`. A refusal comes back as `Model provider returned HTTP 400 for MODEL at URL: <provider's sentence>.`, plus a hint for auth, unknown-model and unknown-route errors. The key is redacted from the text.
  - Only dropped connections are retried (3 times), and 429/5xx twice with backoff.
  - **Routes:** as in Orb: candidate routes, auth swapped once, the answering route remembered for each model.
  - **Dialects:** OpenAI (the default), OpenRouter (`X-Title` and `X-Session-Id` now go only to OpenRouter), and Google (the `/v1beta/openai` base, with the `models/` prefix stripped).
  - **Learned for each model:** `tool_choice` needing `auto` or refused outright, `temperature` and `parallel_tool_calls` refused, and cache markers refused (learned only after an unmarked retry succeeds, which also sends the system prompt as a plain string).
  - **Cube-specific:**
    - A rejection saying the model can't take images stops at once with "pick a model with vision".
    - A prose answer gets one nudge: "Answer by calling exactly one of the tools."
  - **Anthropic:**
    - The system prompt keeps its breakpoint, and images go as base64 blocks.
    - `tool_choice` `{type: any, disable_parallel_tool_use: true}`, `max_tokens` 4096.
    - Usage counts cache reads and writes into prompt tokens. Cost is None.
    - Orb's strict tool schemas are **not** ported: they rewrite optional parameters as nullable-required, and Cube's argument reading hasn't been checked against that.
  - **`list_models()`:**
    - Uses the same routes as requests, with a 20 s timeout and `?limit=1000` on Anthropic. It needs `data[].id` and returns the ids sorted.
    - It drops models whose `architecture.input_modalities` lacks `image` (OpenRouter publishes this field).
- **Config:**
  - `endpoint` and `api_key` (both empty by default).
  - Lookup order: endpoint is settings → `CUBE_LLM_URL` → OpenRouter. Key is settings → the endpoint's own variable (`OPENROUTER_API_KEY`, `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `GEMINI_API_KEY`, matched by host) → `CUBE_API_KEY`. Model is settings → `CUBE_MODEL`.
  - **Change:** `OPENROUTER_API_KEY` is no longer sent to a custom `CUBE_LLM_URL`. Use `CUBE_API_KEY` or the settings field.
  - **Change:** `cube agent` now uses the model in settings unless `--model` is given (it used to read `CUBE_MODEL` before anything else).
  - `Config::save` does nothing in tests. Before this, the TUI click test overwrote the real `config.json`.
- **TUI settings:**
  - **Endpoint:** ←→ steps through the presets, and Enter takes any URL.
  - **API key:** masked while typing; shown as `Saved · ••••1234`, `From OPENROUTER_API_KEY`, or `None (endpoint on this machine)`.
  - **Model:** Enter opens a picker filled in the background. Type to filter (every word must match), use ↑↓ or a click, then Enter. With no list or no match, Enter uses the typed id.
  - Changing the endpoint says "choose a model it serves". The engine rebuilds its client, forgetting what it learned, when the endpoint or key changes.
  - The setup panel and `cube setup` report where the key comes from.
- **Cost:** a call without `usage.cost` logs one warning per endpoint: "… doesn't report what calls cost: spending isn't counted, and the hourly budget can't hold Cube". The header shows `spend unknown` and the session row says so. `cube agent` prints `cost unknown`.

## Verified
- `cargo test -p cube-llm -- --include-ignored`: 20 pass. Loopback servers check, in turn:
  - route probing, then the learned route;
  - a refused `temperature` shed for later calls too;
  - the Anthropic route's headers and body;
  - an unmarked retry, then the provider's sentence;
  - the prose nudge, with cost summed over both calls;
  - `list_models` with the vision filter, and the route it remembers.
- `cargo test -p cube-cli`: 35 pass, including endpoint presets, the masked key, picker filter/click/fallback and the cost display.
- Clippy is clean for the Linux and `aarch64-apple-darwin` targets (via `xcheck.sh`). The Windows target is not installed here.
- **Not verified live:** this shell has no keys and no local model server. Still to check: OpenRouter, Anthropic, OpenAI, AI Studio and Ollama or LM Studio from the desktop session, with a real list in the picker and one look per endpoint.

## Follow-up: Ctrl+C hung the terminal (2026-12-18)
- **What happened:** after Ctrl+C the TUI restored the screen, but the process kept running until a second Ctrl+C. Under gdb, the engine (main thread) was still starting up: `ambient::run` → `agent::home_pid` → `session::terminal_pid` → `screen::windows` → `generic::desk` → `cast::open` → `portal::request`. That is a ScreenCast request waiting up to 120 s, twice (SelectSources, then Start), for an answer to the share dialog. Nothing waiting there reads `Cmd::Quit`.
- **Why now:** this is older than the endpoints work. Before it, `Client::from_env()?` failed first when `OPENROUTER_API_KEY` was unset, so on a box without the key the engine never started. Ctrl+C in the middle of a model call (up to 180 s) had always hung the same way.
- **Fixes:**
  - **Quit interrupts waits.** The TUI calls `ambient::interrupt` as it sends `Cmd::Quit`. That sets the engine client's abort flag and calls the new platform contract function `session::cancel_waits()`.
    - Linux portal waits check the flag every 100 ms and close their request. A portal request made after quitting fails at once.
    - In `cube-llm`, each HTTP exchange runs on its own thread, and the caller stops waiting on abort. Retry sleeps end on abort too. The call answers `ABORTED`.
    - macOS and Windows have no long dialog waits, so their `cancel_waits` does nothing.
  - **Finding the terminal needs no capture.**
    - `terminal_pid` needs only which processes have windows. On the generic route those come from AT-SPI (`desk::window_pids`), so a paused start shows no share dialog.
    - The cross-platform fallback "app in front at start" now lives only in `cube-mac`'s `terminal_pid`. On Linux and Windows a guess (over SSH, say) would have marked an unrelated app as Cube's own terminal, one Cube never acts on.
  - **No key, no engine.** A cloud endpoint without a key shows UNAVAILABLE as before. Saving settings in the TUI starts the engine again, with no restart.
  - **Backstop:** if the engine still hasn't stopped 1.5 s after the quit key, the TUI thread exits the process and logs that it had to.
- **Verified in a pty, generic route, key set:**
  - Ctrl+C while idle exits in 0.03 s.
  - After a message, gdb shows the engine waiting in `portal::request` (the share dialog). Ctrl+C there exits in 0.10 s, and the backstop doesn't fire.
  - Before the fix: still running after 20 s. With only the backstop: 1.5 s.
  - `cube-llm`'s `abort_ends_a_call_the_provider_never_answers` test: a call to a server that never answers ends within 1 s of abort.
  - Clippy is clean for Linux and macOS. Windows is unchecked: its target isn't installed here, and its only change is the no-op `cancel_waits`.
