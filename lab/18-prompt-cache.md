# 18: Prompt caching

Date: 2026-12-18. Code: `crates/cube-llm/src/lib.rs`, `crates/cube-cli/src/{agent,ambient}.rs`.

## Why
Every turn rebuilds `[system, user]` from scratch and sent no `cache_control`, so Anthropic cached nothing: each turn paid full price for the same ~1.7k tokens of tools and system, plus the whole history so far. OpenRouter's sticky routing keys on the first user message by default, and that message carries a new screenshot every turn, so turns could also land on different providers' caches.

## Layout
Anthropic caches prefixes, ending at `cache_control` breakpoints, in the order tools → system → messages. Haiku 5.5 needs at least 512 tokens, and a breakpoint looks back at most 20 blocks for an earlier write.

- **Breakpoint 1, end of system:** covers the tools too. These never change within a run.
- **Breakpoint 2, last stable block of the user turn:** the user turn starts with the goal (or BRIEF), then one text block for each earlier turn (`agent::log_blocks`). A block never changes once sent, so every request repeats the previous one byte for byte and only adds to the end. A turn adds one block, well within the 20-block lookback.
- **Uncached tail:** the window, the OCR/AX listing and the screenshot come last.
- **`X-Session-Id`:** one per run (process and start time), so OpenRouter keeps the run on one provider.

The model still sees the same text as before; it is only split into blocks.

## Always-on mode
- RECENT lines carry the clock time they happened (`[14:02:10]`), stamped once, rather than `12s ago`, which changed on every look. The look gives `Now HH:MM:SS`, and the system prompt says so.
- RECENT grows to 40 lines before it is trimmed back to 30, so a cached prefix survives about 10 lines rather than one.
- 1-hour TTL: looks can be minutes apart. Writes cost 2x rather than 1.25x, but each look writes only its new lines.
- `FROM THE USER (new)` stays above RECENT (note 17). A look that has it is sent with only the system breakpoint, so it doesn't write a cache entry that no later look would read.

## Result
`later_turns_hit_the_prompt_cache` (ignored; needs a key) sends three turns with the real system prompt and tools, and a 64×48 screenshot:

| Turn | Prompt tokens | From cache |
| --- | ---: | ---: |
| 1 | 2209 | 0 |
| 2 | 2438 | 2144 |
| 3 | 2673 | 2379 |

Cache reads cost 0.1x input. Real turns also have a full-size screenshot and listing, which can't be cached, so their share is lower. Each turn now logs `cached/prompt tokens`, and the run summary gives the share.
