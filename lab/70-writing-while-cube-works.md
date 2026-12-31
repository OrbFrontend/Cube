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

## Since then: a message is queued

Date: 2026-12-31. Holding calls back lost work the model then had to ask for again, so a message no longer does that. All calls of the reply run, and a batch goes on to its last step. The next turn reads the message with the results. Only pausing, or your own click or key in the app, stops them.

- **While a batch waits for a quiet moment**, new settings still apply, and messages stay in the queue. Taken in there, a message gave the screen back and the batch was lost.
- **A message that is only "stop" pauses** (`Shared::at_work`), typed, spoken or from an app. Otherwise it would wait for just what it is to stop. It pauses if Cube, a command or an agent is at work. If not, it is a message like any other, so it still ends a watch. The model reads it once you resume. Only the English word counts, and only alone.
- **New settings count from the next call of the reply on**, not after its last. With another capture scope, steps on screen for the old view don't run.
- **The model hears when its last calls ended**, if you wrote before that. Otherwise "undo that" could mean something you hadn't seen yet.
- **After steps on screen it reads what each did, without a new screenshot**: a message still gives the screen back (lab 83), and the model takes it again with `computer`.
- **Still held back:** `ask`, as the message may be the answer, and a `computer` call from a chat, as it only takes the screen, which the message gives back.
- **A running command** still goes on in the background while the model reads you, but only if no call follows it in the reply (a question doesn't count): the next `shell` call would stop it. Otherwise the message waits for all of them.
- If you write from Cube's window while steps are planned for another app, Cube waits up to 10 s for you to go back there, and reads the message after that.
- **Going to another session** still drops the rest. If that session can't be opened, Cube stays and goes on in a turn of its own. Without that it would wait for good.
- Background agents still read a message before their next call.

Not tested on a desktop.
