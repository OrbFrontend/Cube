# 69: Calls cut off at the output limit

Date: 2026-12-25. From the saved looks of one always-on run, mostly shell work in Cube's own window: 51 commands ran, 3 calls didn't. Code: `cube-llm` (`lib.rs`, `anthropic.rs`, `options.rs`), `cube-core` (`agent.rs`, `ambient.rs`).

## What went wrong

- Three `shell` calls came with no arguments, after 24-31 s of model time each (86 s in all). They were long scripts that passed `max_tokens`: Messages requires one, Cube's was 4096, and reasoning counts too.
- Messages then answers `stop_reason: max_tokens` with the call's input as `{}` (checked with one live call). Only summaries read the stop reason, so the model was told "`command` is missing" and wrote the same long call again.
- On OpenAI-style routes the same cut gave "bad tool arguments": a failed look in always-on, where the model never hears why.
- It isn't only `shell`: a cut `end` would have ended the conversation, a cut `tell` shown an empty message.

## What changed

- A reply that stopped at a length limit is marked (`ToolCall::cut_off`) and nothing of its call runs. The model hears that it was cut off and at how many tokens. After three in a row Cube holds (task mode gives up), and says which setting to raise.
- Cube's `max_tokens` on Messages is 8192. Not more: a request gets 180 s, and one that runs out is sent again from the start.
- Saved looks have `output_tokens` and `cut_off`.

## Left

- **Long replies after quick ones are sent twice** (lab 58): the first try is given up after 4 times the slowest recent call, at least 20 s, about 2,900 tokens at this run's speed. Not seen in this run. Streaming would tell a slow answer from none, and allow a higher limit.
- **Sandboxes don't nest on Ubuntu**: its AppArmor profile for bwrap refuses user namespaces to what bwrap starts. `bwrap` and `unshare -U` fail inside `shell`, and so do 13 of `cube-core`'s tests when Cube runs them; they pass in a terminal.
- **The time between looks also paces commands**: 38 of 47 commands were followed by about 3 s of waiting, 117 s of a 588 s stretch, though chats take no screenshot.
- A live run of a cut call in both modes.
