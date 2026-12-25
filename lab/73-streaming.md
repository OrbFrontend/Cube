# 73: Streaming replies

Date: 2026-12-25. Goal: `max_tokens` on Messages is now 128,000 ([lab 69](69-calls-cut-off.md)), but a request gets 180 s in all, so a longer reply times out and is sent again from the start. Can streaming tell a slow reply from a dead connection, so that length needs no limit? Probe: `probes/stream`. Three live calls to Claude Haiku 5.5 on Messages; the chat side is from the docs, and one OpenRouter model tried after building.

## How quiet a healthy stream gets

| Haiku 5.5, `shell` call | Headers | End | Tokens out | Longest time without a byte |
|---|---|---|---|---|
| Print the date | 0.7 s | 0.8 s | 46 | 0.1 s |
| 27,000 characters of command | 0.8 s | 54.5 s | 10,253 | **30.0 s** |
| The same, `eager_input_streaming` | 0.7 s | 82.5 s | 19,712 | **30.0 s** |

- **A long argument is as quiet as a dead connection, but for pings.** The API holds an argument back until it is complete: about 50 s with one ping in between. Eager streaming sends it as it is written, but thinking was quiet for 57 s all the same.
- A ping came after 30 s of quiet. Whether the API or the proxy in between sends it isn't known; Anthropic's docs give no interval.
- At this speed (190-240 tokens a second) 128,000 tokens take 9-11 minutes.
- Put together, the events gave the reply Cube reads today: signed thinking, then the call with its whole argument.

From the docs:

| | While it is quiet | Usage |
|---|---|---|
| llama.cpp | an SSE comment every 30 s, also while it reads the prompt | not stated for streams |
| OpenRouter | `: OPENROUTER PROCESSING`, interval not stated | always, in the last chunk, with the cost |
| OpenAI | not looked up | only with `stream_options: {"include_usage": true}` |
| Ollama, vLLM | not stated | Ollama takes `include_usage`; vLLM's pages don't say |

## What ureq does (`stream local`)

- `timeout_per_read` starts again at every read: 3 s of events pass a 500 ms limit, and quiet ends after 500 ms, before the headers or after them.
- Shutting the agent down ends a stream at once, so pausing and quitting work as now.
- A stream read to its end leaves the connection open for the next request.
- **A reply that was cut short can look complete**: without chunked encoding, a server that closes early gives a normal end. Only `message_stop`, or a `finish_reason` on chat, says the reply is whole.

## Built

In `cube-llm`, `stream.rs` and `lib.rs`:

1. **Always streamed, on both protocols**, and put together as the JSON Cube read before. `parse`, `cut_off` and what is replayed are as they were. A server that answers in plain JSON anyway is read as before.
2. **No limit on the whole reply.** The 180 s count from the last byte: six pings' worth, and no server gets less time than before.
3. **Patience covers only the wait for the reply to begin**: 4 times the slowest recent one, at least 20 s, or 180 s while the model's pace isn't known; twice that on the second try. It used to cover the whole call, so a long reply after quick ones was sent up to three times. Pings and comments aren't a beginning.
4. **A stream without its end is a dropped connection**: sent again, three tries in all. An error inside a stream goes the way of a 200 with an error object: its `code` if it has one, else 502.
5. Half a tool call's arguments are never run as a call without any: they are marked as cut off at a length limit, and otherwise count as a broken reply.
6. `stream_options` is sent on chat, except to OpenRouter and Z.ai, which send the token counts anyway. Google's docs show it in use. `{"stream_options": null}` under Extra fields removes it for a server that refuses it.

No new setting. Showing a reply as it is written isn't part of this.

## Live

- **A reply of 200 s** came through in one request, with Cube's real limits. The server was a local one that sent a ping every 30 s, then the call. Haiku 5.5, asked for 1,500 lines, stopped after 103 (31 s), so no model has written past 180 s yet.
- **Messages, two turns**: signed thinking, put together from its pieces, was accepted on the next request.
- **OpenRouter, two turns** (Muse Ember 1.1, $0.0005 in all; Haiku 5.5 and Gemini aren't offered in this region): `reasoning_details` come with an `index` per block, and pieces with the same type and index belong together. The encrypted block came whole and was accepted on the next request. Token counts and cost arrive. 777 tokens were written before anything but comments came.

## Open

- **On the last try, a provider that hangs behind OpenRouter's comments is waited for until you stop it.** Any limit there would also cut a model that reasons out of sight for long.
- A signature that comes apart from its text on OpenRouter (as Claude's may) is joined by the same rule, but was only tested with made-up pieces.
- Closing a stream stops the billing at some of OpenRouter's providers (Anthropic, OpenAI), not at others (Google, Bedrock).
- Live runs on llama.cpp, Ollama, vLLM, OpenAI, Google and Z.ai.
