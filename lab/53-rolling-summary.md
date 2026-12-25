# 53: Rolling summary

Date: 2026-12-21. Long runs used to lose their oldest turns to one mechanical line each, kept under a character budget. Orb's rolling compression (`../Orb/backend/features/summarization/rolling.py`, `pipeline/context.py` `_roll_history`) has the model write the recap itself, over the same cached prefix. Built here, with one divergence Orb doesn't have: screenshots.

## What Orb does

- Past a threshold (estimated text tokens, 4 chars each), whole exchanges are retired toward half of the space available, in a call on the Writer lane over the previous recap and only the exchanges being retired. The retained tail and the current request stay out of it.
- Usually the model writes only the next paragraph (60–400 words, following the tokens it replaces). Once the recap reaches a fifth of the space, it rewrites recap and new events together (up to 1500 words, a sixteenth of the space). A failed rewrite falls back to a paragraph on the same base.
- A recap that is empty, cut off at max tokens, or no shorter than what it replaces is refused.

## The divergence: images

Orb's history is text, so chars/4 is its whole estimate. Cube's conversation carries 3–5 screenshots, and how many tokens one costs depends on the model family, not on its bytes. A 1440×777 look:

| Family | Rule (as documented) | Tokens |
|---|---|---|
| Claude | w·h/750 after a 1568 px long edge, ~1600 at most | 1,492 |
| OpenAI (high detail) | within 2048², short side ≤ 768, 85 + 170 per 512 px tile | 1,105 |
| Gemini | 258 per 768 px tile (258 if ≤ 384 px) | 1,032 |
| Open models (Qwen-VL, most llama.cpp projectors) | one per 28×28 px | 1,456 |

The old budget counted every kept screenshot as 6,000 chars (~2,000 tokens at 3 chars a token) whatever the model.

So size is counted, not estimated, wherever it can be: every reply's `prompt_tokens` (Anthropic: input + cache read + cache write) measures the request it answered, system and tools included. Cube estimates only what changed since: the reply, the results, the next look, turns retired, screenshots dropped. Text is 3 bytes a token; a screenshot is its JPEG's pixel size under its family's rule (`Vision`, picked from the model name, then the endpoint). Each answered request replaces the estimate, so an error in the image rule lasts one look. Without counts from the provider, everything is estimated, with 3,000 tokens for system and tools.

## Built

- **`Transcript::compact`** (cube-llm), in place of `trim`: old screenshots go first (unchanged: past 4, keep 2). Then, if the next request (the count + changes + a look the size of the last) would pass the limit, the oldest turns are retired down to half of it, the newest always kept. The model writes the summary over `system, turns[..cut], ask`, which repeats the last request byte for byte up to the retired turns' last result. As in Orb: a paragraph, or a rewrite once the summary is a fifth of the limit; the same refusals; a failed rewrite falls back to a paragraph.
- **A failed summary** leaves one line per turn, the old behavior. **A stopped one** (quitting, paused, cancelled) retires nothing and is tried again next time. In always-on, with the hourly budget spent, no summary is asked for: the turns keep a line each. The summary keeps at most a quarter of the limit; past that its oldest entries go (the user's answers last, the newest entry never). "(N earlier turns not shown)" counts turns, not lines.
- **Limit**: the context, less 4,000 for the reply, at least 3,000 tokens. The context is Settings › Request options › Soft context limit for the model (`context` in its options; a whole number, at least 8,000), else Cube's 128,000 (32,000 until 2026-12-25); either way no more than the endpoint lists. The old budget was 60k chars + a 10k-token reserve, about the same request as the first default, 32k. A larger context keeps more turns word for word, at more cost and time per look.
- **`Client::prose`**: the same tools are sent (they are part of the cached prefix, and Messages refuses `tool_use` history without them) with `tool_choice: none` (`{"type":"none"}` on Messages; nothing where Request options turn tool choice off). Temperature follows `auto`, so Claude may think. An answer cut off at max tokens or with no text is an error.
- **When**: between turns. A task summarizes at the start of a turn, before the capture; always-on after a look and what it led to. Neither puts the call between a look and its action. Its cost counts toward the run's cost and always-on's hourly budget; the log says what was summarized, or why it couldn't be.
- Always-on still moves what the user said in a retired look to the head, verbatim.

## Not checked

- A live run past the limit, on any provider: the summary's quality, and how Anthropic's cache takes the change of `tool_choice` (it can drop the message cache; system and tools stay cached).
- Whether llama.cpp keeps the tools in the template under `tool_choice: none`. If not, the summary call re-reads its prefix once.
- The image rules for newer models (higher-resolution Claude, patch-based GPT minis, Gemini 3's media resolution). Only the next look and dropped screenshots use them.
