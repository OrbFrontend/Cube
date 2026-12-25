# 70: Writing while Cube works

Date: 2026-12-25. A review of `ambient.rs`, the audit log (880 approved plans) and the last 50 saved looks, for what goes wrong when the user and Cube work at the same time. Found by reading the code; no run was replayed. Code: `cube-core` (`ambient.rs`, `agent.rs`, `tools.rs`), `cube-llm`.

## What went wrong

- **A message didn't stop an older plan.** What you wrote while the model thought, or while an approval was open, was taken in just before the batch, which ran anyway. During a batch only input or a pause stopped it, so a spoken message didn't.
- **A shell command held everything back**, for up to 600 s: messages waited until it ended.
- **A dropped plan could leave Cube waiting for good.** "Timed out waiting for idle input" told the model to look again, but no look was due. Moving the mouse changes no pixels, so none came. The same when the approval setting changed.
- **A wake didn't come due in Cube's own window**, so a reminder set there waited until you left it.
- **An approval nobody answered was told as a decline**, with "Don't propose it again".
- **A command's result brought a screenshot of what you were busy with**, if you had moved to an app meanwhile.
- **Calls after the first in a reply were left out silently.** Requests ask for one call at a time, so this needs an endpoint that ignores that.

## What changed

- `Link::wrote` (something sent that the engine hasn't taken in) holds back a `computer`, `ask` or `shell` call, and stops a batch before its next step. The plan is dropped once more after waiting for a quiet moment. The next turn comes at once.
- Commands run on a thread (`tools::Job`). The engine still waits for one, until you write: then the model reads your message, told that the command goes on. Its result comes by itself in a later turn. One at a time: another `shell` call stops it, and so do pausing, quitting, clearing the conversation and turning the shell off. `end` is refused meanwhile.
- Both dropped plans above make a look due.
- A due wake starts a chat in Cube's own window.
- `Link::ask` returns None for no answer, and the model hears that.
- While you're busy, a command's result is read without a screenshot unless the view is as the model last saw it. The look comes once you pause.
- The model hears how many calls were left out.
- The audit log has why a plan was skipped or interrupted: 42 of the 880 plans ran no step, and nothing said why.

## Left as is

- A `wait` step (up to 5 s) ends before a message or your input is checked.
- One `shell` call per turn, and 12,000 bytes of output shown.

## Not tested

- A live run of any of this on a desktop.
