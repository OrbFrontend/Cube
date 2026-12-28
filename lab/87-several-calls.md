# 87: Several tool calls in one reply

Date: 2026-12-28. Box: Linux, in a sandbox without user namespaces. No real provider was asked: all of it was tried on the tests' own servers.

## Problem
Cube ran the first call of a reply and told the model that the others didn't count. In coding work models often send several, and each one dropped cost another request.

## Rules
In `cube-core/src/calls.rs`, for always-on Cube, background agents and `cube agent`:

- Calls run in the order written, one after the other. The shell keeps its folder from one command to the next, so `cd x` and `make` belong together.
- **One that fails doesn't stop the rest** (an exit status other than 0, an edit that didn't fit, a call Cube can't run). The first version stopped there, as the calls were written without knowing of the failure: after a failed `cd build`, `rm -r *` runs in the wrong folder. But a `grep` without a match ended the reply too, and the user chose to go on. The prompt says to put what must stop at a failure in one command.
- **The rest don't run once you decline one**, or don't answer its approval.
- Calls Cube refuses count once for a reply towards giving up (`REFUSALS`, `FAILURES`): the model hears of them only after it.
- `computer` runs only if nothing ran before it, and nothing runs after it: it acts on the screenshot of the last look.
- `idle` and `done` count only on their own. Beside other calls they are passed over, and the others run. `tell` before other calls is a word on the way, after them it isn't shown: it would speak of results the model hasn't read.
- `ask` ends the reply, as its answer is to be read.
- Pausing (also if you resumed since), a new message, quitting or going to another session holds back the rest. For an agent, so does a message from another agent.
- In a reply cut off at the length limit the last call never runs, even if it reads as JSON. Those before it are whole, as another began after them.
- At most 16 calls of a reply count (`MOST_CALLS`). The loop check looks for circles as long.

Each call that doesn't run has the reason as its result.

## Not built
Calls side by side. Reads would gain by it, but whether a command only reads can't be told from its text. `view_image` alone is too quick to matter.

## Found on the way
- A call has to say that the next one may run (`went`), instead of saying that it may not: a forgotten case ends the reply, and never runs what you declined.
- Anthropic looks back 20 blocks from a breakpoint for a cached prefix. Ten calls and their results are 20 already. So after a reply of several calls the look it answered keeps its breakpoint, where the last request ended: three in all, of the four allowed. Requests after a single call are as before, byte for byte.
- Thinking between two calls of a reply has to go back in that place, with its signature. It is kept on the call it came before.
- Sessions are version 4: a turn can have more calls (`more`) and how many of them have begun (`begun`). Neither is written for a single call. Builds before this refuse to open a session a newer one has saved.
- Nothing is sent to ask for several calls, or to keep a model from it. `parallel_tool_calls` can be set in Request options.
