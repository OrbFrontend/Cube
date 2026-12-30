# 93: agents that wait for nothing

Date: 2026-12-31. Probes: `lab/probes/stall/replay.py`, `lab/probes/stall/quiet.py`, on Linux.

## Why

Three agents did lab 92 in one folder. One had made its changes after 46 s and needed the file another was writing. It called `wait`, was refused (`wait` is for agents it started itself), and looked for the file with `sleep` seven times, 295 s in all. That ended because the other one finished. Had each waited for the other's file, nothing would have ended it before their turns ran out: 80 turns of up to 10 minutes, 13 hours.

What there was didn't see it:

- **A wait for an answer** ends after 10 minutes, and the model may wait again. A circle of such waits undoes itself, as each begins with a message, and any message ends the other's wait.
- **The same call again and again** (`Repeats`) only counts towards a stop when no time passes in between. With waiting in it, the model hears of it after 12 rounds. Here the commands differed.
- **The main agent** sees `running a command`, and only when it has a turn.

## When an alarm would have rung

Replayed over the saved sessions: 13 agents (446 shell entries) and, for more commands, the main agent in 98 sessions (1611). It rings when an agent has waited so long since it last changed a file, and again at twice that, and so on. Three ways to say what waiting is:

| Waiting is | Limit | Agents: runs, rings | Main: runs, rings |
|---|---|---|---|
| `sleep N` in the command | 2 min | 1, 2 | 0, 0 |
| | 3 min | 1, 1 | 0, 0 |
| | 5 min | 0, 0 | 0, 0 |
| the same, and all of a loop with a `sleep` in it | 2 min | 2, 4 | 7, 22 |
| | 3 min | 1, 1 | 2, 12 |
| | 5 min | 0, 0 | 1, 4 |
| any command of 10 s or more | 2 min | 5, 15 | 27, 95 |
| | 3 min | 4, 8 | 16, 41 |
| | 5 min | 2, 3 | 8, 16 |
| | 10 min | 0, 0 | 3, 4 |

- The one agent that rings at 3 minutes in the first two is the one of lab 92, 3 minutes after it began to wait. **At 5 minutes it is missed**, and the 10 minutes first proposed miss it in all three.
- How long commands take is no measure: most of those rings are builds and tests.
- One true case is all there is. It shows that 3 minutes finds this one and is quiet for the other 12, not how often it is right.

## Telling waiting from work

The text of a command is a poor sign: it doesn't show how long a loop ran, a wait for cargo's build lock, or a `sleep` in a script. CPU time does. Eight commands at once, 10 s each, in bwrap with Cube's flags:

| Command | CPU | Quiet looks (under 0.05 s of CPU in 1 s) |
|---|---|---|
| `sleep` | 0% | 9 of 9 |
| loop that looks for a file | 1% | 9 of 9 |
| cargo behind the build lock | 0% | 9 of 9 |
| slow download | 0% | 9 of 9 |
| one busy process | 91% | 0 of 9 |
| many short processes | 90% | 0 of 8 |
| rustc again and again | 123% | 0 of 8 |
| `sleep 5`, then busy for 5 | 43% | 4 of 9 |

- `wait4` gives the CPU time once a command has ended, but nothing for one that is killed, as at its timeout (0.00 s after 3 busy seconds). It needs bwrap's `--as-pid-1`, which Cube has: without it, it is always 0.
- Looking at the process tree once a second also works for those, tells the parts of a mixed command apart, and lets it ring in the middle of a command.
- A slow download counts as waiting. That is why it only tells someone, and stops nothing.

## Built

`crates/cube-core/src/stalls.rs`, `cube_linux::cpu`, and `Hub::stalled` in `subagent.rs`.

1. **Counted**: the seconds in which an agent's command used under 5% of one CPU, looked at once a second, and those it waits for an answer. An edit of a file or a message it reads starts the count again. Not counted: its wait for agents of its own, as those are watched themselves, for the computer, for your approval, a pause, the budget.
2. **At 3 minutes**, and again at twice the time each time, whoever it works for hears of it, which wakes the main agent and ends an agent's `wait`. A command counts while it runs: in the first live run, one agent's whole wait was a single long loop, and it went unnoticed. You see it in the activity log.
3. **Nothing is stopped.** Whoever hears of it writes to the agent, stops it or leaves it.
4. **`wait` refused** says that the agent can report with `done` what is left, and be sent on later.

What the model hears is kept small and true:

- The note is made up as it is read, not when the time is reached. One note has all agents that are stuck, as they are then, and those halfway there: two that wait for each other get there seconds apart, and were told of in two notes before. One that got on, ended or has just written itself isn't in it. So nothing goes stale in a conversation, and nothing has to be taken out of one again, as failed edits are.
- It says what Cube saw: how long, and the last three waits. It says that Cube doesn't know whether what they wait for will come.
- Shortening the results of repeated looks was measured and left out: of 1806 results over 200 characters, none was the same as one of the turn before, and the polls of lab 92 were 9% of that agent's results, about 1500 tokens.

## Live runs

With Glimmer on the local server, the main agent and its agents with the shell only, in empty folders. The limit was set to 15 or 20 s instead of 3 minutes.

- **Two agents told to wait for each other's file**, "idle until they report" (3 runs, 85 to 150 s). The main agent wrote in two of them that they wait for each other, and went on idling, as it was told to. The third is the one with the unnoticed loop.
- **The same with "I need both files"**, on the final code (3 runs). All three ended with both files, after 40 to 55 s: the main agent made one of the files itself, and the agents went on. One did so at the first note, two at the second, which with the real limit is 6 minutes.
- **Two agents on one feature**, each in its own worktree, both changing the same line (1 run, limit 3 minutes). Done in 21 s: the main agent merged both, resolved the conflict, checked the two options together, and removed the worktrees and branches. No alarm.

## Not known

- How it goes with other models, and at the real 3 minutes.
- How often it rings for nothing with CPU time as the measure: the sessions don't have it. In lab 92 the writing agent had one `cargo test` of 192 s, which may have been a download, and would then ring once.
- macOS and Windows: neither measure was tried there. Only waits for an answer count on them so far, so agents that poll with commands go unnoticed.
- An agent that only reads never starts its count again by a change. None of the saved ones waited, so the replay says nothing of it.
- Two agents on one feature in a larger project. A worktree has its own build folder, so no shared build lock, and nobody's half-written code. It starts from the last commit, without uncommitted changes.
