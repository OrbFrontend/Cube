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
  - Update, same day: now 128,000, or the model's own maximum if the endpoint lists less. Messages refuses more than a model writes (Haiku 4.5 and Opus 4.5: 64,000), so a 400 there looks it up in the model list and sends again. The 180 s stay: a reply that takes longer is no longer cut and explained, it times out and is sent again, three tries in all.
- Saved looks have `output_tokens` and `cut_off`.
- **A command's result is read at once.** 38 of 47 commands were followed by about 3 s of waiting, 117 s of a 588 s stretch. That was the time between looks, given to results too so that commands couldn't chain unpaced (lab 51). But a result takes one model call, now or later, so waiting saves none, and actions that changed the view never waited. With an app in front it also waited until you were still, up to `busy_look_secs` (30 s). Both are gone; after a failed call the wait stays. What limits a long chain is the hourly budget (where the endpoint reports costs), and pausing.

## Left

- **Long replies after quick ones are sent twice** (lab 58): the first try is given up after 4 times the slowest recent call, at least 20 s, about 2,900 tokens at this run's speed. Not seen in this run. Streaming would tell a slow answer from none, and allow a higher limit.
- **Sandboxes don't nest on Ubuntu**: its AppArmor profile for bwrap refuses user namespaces to what bwrap starts. `bwrap` and `unshare -U` fail inside `shell`, and so do 13 of `cube-core`'s tests when Cube runs them; they pass in a terminal.
- A command that opens something slowly in an app is now read before it shows: the model hears the screen hasn't changed so far, and the change brings the next look. Watch for it running such a command twice.
- A live run of a cut call in both modes, and of results read at once, in a chat and with an app in front.
