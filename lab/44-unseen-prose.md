# 44: Text the model wrote never reached the user

Date: 2026-12-20. Box: Ubuntu 26.04, KDE Plasma (KWin) on Wayland. Model: muse-glimmer-1.5-30b-uncensored on a local llama.cpp router (`http://localhost:5000/v1`), always-on mode.

## Report
In the TUI, the model's "replies" read like summaries of answers rather than answers: "Reported the most active /g/ catalog thread…", then, after the user asked how it chose, "Explained the selection metrics…". The user never saw the explanation itself.

## What the saved looks show
- The model never called `tell`. Each "reply" was the `reason` of an `end` call. `end` logged its reason as `Kind::Tell`, so the TUI tagged it `reply`.
- The real answer was in the assistant message's content. Twice the model answered in prose with no tool call. `one_tool_call` asked again ("Answer by calling exactly one of the tools."). The model had already answered, so it picked `end` and described what it had done. Its reasoning: "User said answer by calling exactly one tools. Probably end with reason summarizing?" `prepend_prose` kept the prose in the transcript, but Cube showed it nowhere.
- The same model also often writes text beside a call in the same message ("Catalog is loaded in bump order. The busiest threads look like…" beside a `computer` call). Of the 50 kept looks, every session with this model has such text. None of it was shown either.

The class: any text the model writes outside a tool is meant for the user, and Cube dropped it.

## Built
- `cube_llm::ToolCall::text`: the text beside the call, with the prose of a first, tool-less answer in front of it when the model was asked again. Saved looks record it as `reply.text`.
- Always-on mode shows that text as a `reply` before it handles the call. It isn't shown again when it only repeats a `tell` message. It brings a desktop notification unless the call acts (`computer`, `ask`, shell), so narration during actions doesn't pop up. The model hears "Your text was shown to the user." in the call's result.
- `end`'s reason is logged as the new kind `ended` (TUI tag `ended`, socket `kind: "ended"`), not `reply`, so a summary can't pass for an answer. Voice no longer speaks it. `PROTOCOL` is unchanged: a new log kind, with the `ended` state as before.

## Replay
`ambient::tests::replay_look` (ignored) sends a saved look's conversation, with its kept screenshots, to a live endpoint through `one_tool_call` and prints what Cube would show:

```
CUBE_LOOK=~/.config/cube/looks/<id>.json cargo test -p cube-core replay_look -- --ignored --nocapture
```

| Look | Runs | Model's path | Shown as reply |
|---|---|---|---|
| first answer (catalog) | 2 | prose → nudged → `end` | the prose (803 and 711 chars) |
| follow-up (metrics) | 2 | `tell` directly | the `tell` message; no duplicate |

Before the change, the first look showed only the `end` reason.

## Not checked
- A live desktop run with the TUI and the pet.
- Task mode (`cube agent`) still drops text beside a call. The task's result comes through `done`, so nothing the user asked for is lost there.
