# 79 · Subagents on one computer

2026-12-26, on Windows 10 (LTSC 2021, one 1920x1080 display). Questions before building background agents: does the platform layer work from a thread that isn't the main one, does one agent's input count as yours for another, and should agents share the computer batch by batch or in whole turns? macOS and Linux weren't run: see the end.

## Off the main thread (`lab/probes/agents`)

`cargo run --manifest-path lab/probes/agents/Cargo.toml -- PID --input` reads the controls of an app's window, captures it and recognizes its text, five times each, then types, presses keys, clicks and scrolls there. The app was a Notepad opened for it with 18 lines of text. Medians:

| | Controls | Capture | OCR |
|---|---|---|---|
| Main thread | 19.9 ms | 14.2 ms | 165.5 ms |
| A worker thread | 19.7 ms | 15.9 ms | 163.2 ms |
| Two workers at once | 26.6 and 19.9 ms | 14.5 and 19.1 ms | 164.7 and 172.1 ms |

- **All of it works on a worker**, with the same 4 controls and 180 lines found, and nothing failed. Two at once cost each other almost nothing.
- **Cube's own input never counted as yours**: typing, a shortcut, Esc, a click by message, a real click with the pointer borrowed and a scroll, in 3 of 3 runs. In a run before them, "click by app" was flagged as mouse movement: someone was moving the mouse. So an agent's Esc can't dismiss the main agent's question, and one agent's clicks don't stop another's batch.
- **Waiting**: `overlay::pump` waits on a worker on Windows (5 turns in 0.5 s) and on Linux, where it is a plain sleep. On macOS it runs the thread's run loop, which has nothing in it off the main thread and comes back at once, so every wait there would have been a busy loop. It now sleeps there. From reading Apple's documentation, not from a run.
- The borrowed pointer (`watch::set_borrowing`) is one flag for the process. That is fine while only one agent acts at a time, but an agent has to give the pointer back before it gives up the computer.

## Batch by batch or whole turns (`lab/probes/agents/contend.py`)

Two `cube agent` runs, one writing lines into Notepad and one into WordPad, one line per turn. The model is a script on this machine that answers after 2 s, so it costs nothing and never errs. It reopens its app when a look shows another. "Batch by batch" is both at once with the lock per batch Cube has today. "Whole turns" is one after the other, as if the lock were held for the whole run.

| | Time | Notepad's agent | WordPad's agent |
|---|---|---|---|
| Batch by batch, 3 runs | 14, 30 and 14 s | 3 of 3, unread, 3 of 3 lines arrived | **0 of 3, 0 of 4 and 0 of 3 lines arrived** |
| Whole turns, 3 runs | 26, 46 and 30 s | 3 of 3, 3 of 4, 3 of 3 | 3 of 3, 3 of 4, 3 of 3 |

- **Sharing by batch loses work without an error.** Cube reported "screen changed elsewhere" or "No visible change" to the agent whose lines went nowhere, and nothing said another agent was the cause. No batch was refused for a stale screenshot, and no look showed the other's window: a task looks only at its own. Where the lines went wasn't looked into.
- **Whole turns cost time**: about twice as long here, since only one agent thinks at a time. Agents that need no screen don't pay that, which is why the computer is the only thing they take turns on.
- Lines are counted by OCR in the agent's last look. In the middle pair of runs (4 lines) that count is a lower bound: the check then missed Notepad's lines read as "Ipha" (the "a" was lost: see "Live"), and WordPad's agent was stopped by the 30 s limit before a look at its last line. Another run in the first pair was stopped there too.

The limits in the plan (3 minutes while others wait, 60 s for an idle main agent, 30 s without your input before a window comes up over yours) weren't changed by this. A turn took about 3 s here with a 2 s model, and real calls take longer (lab 51), so 3 minutes is some 25 to 50 turns.

## Agents on and off, shell work only (`lab/probes/agents/compare.py`)

The same five tasks with `agents` on and off, before agents could use the computer. `cube ambient` with `meta/muse-ember-1.1` at OpenRouter, `computer` off, all runs at once. Time is until Cube had told the right answer. Every run got it right, and no call failed.

| Task | Off | On | Agents started |
|---|---|---|---|
| `count`: count lines in a log | 10 s, 0.04 ¢ | 9 s, 0.04 ¢ | 0 |
| `logs`: one lost request in each of 4 logs | 14 s, 0.10 ¢ | 16 s, 0.15 ¢ | 0 |
| `notes`: read 8 notes, who changed their mind | 10 s, 0.08 ¢ | 9 s, 0.06 ¢ | 0 |
| `fixes`: fix 3 small modules | 16 s, 0.11 ¢ | 15 s, 0.14 ¢ | 0 |
| `builds`: 3 projects, each 3 rounds of a 20 s build and a fix (2 runs) | 99 and 124 s, 0.15 ¢ | **86 and 90 s**, 0.46 and 0.49 ¢ | 3 each |

- **It leaves agents alone where they wouldn't help.** The short tasks took 2 to 6 calls, and the toggle changed neither time nor cost beyond the spread between runs. One run each, so small differences there mean nothing.
- **Where the work is waiting, it starts one per part by itself**, and was some 20 % faster at 3 times the cost: 23 more calls, each agent with a prompt of its own. Without agents it put the three builds in one command, which is most of what can be gained on time. What agents add besides is that Cube is free to answer meanwhile, which this doesn't measure.
- So the tool descriptions stayed as they were.
- An earlier `builds`, two plain 45 s builds and a question, took 59 s without agents and 97 s with the toggle on, no agent started: that run did the builds one after the other. One run each, by choice of the model.

## Live, with agents using the computer

`cube ambient` on the same machine with Capture scope on Auto window, against a scripted model, in Notepads opened for it. Then twice with `meta/muse-ember-1.1`: two agents each write five lines into a Notepad of their own, and Cube is asked for a third while they work.

- **Turns, takeover, coming back**: as designed. The main agent took over after the running batch, the interrupted agent was first to get the computer back, and it looked again before it went on. In the second run with the real model all three files were right after 69 s.
- **Your input**: a click elsewhere during a batch stopped it before it typed. The agent's window came back 30.1 s after the click, and nothing came to the front until then.
- **A second Cube** that waited 30 s heard "agent left of another Cube is using the mouse and keyboard (since …): copying the long list".
- **Killed** while one agent ran a command and another acted: no command was left, and the reopened session named both and continued them.
- **402 for 14 s**: 2 requests in all, one hold, and all went on within 2 s of a message once the server was well.

It also showed three faults, all fixed:

- **The first letter typed after a window came up was lost, 10 of 10 times** in Notepad, without agents too. To get past Windows' focus lock, Cube taps Alt, and Alt on its own opens the menu bar of the window that comes up. With an unassigned key (0xE8) inside the tap: 0 of 10.
- **Cube's own typing counted as yours** until you first touched the mouse or keyboard, since the system's last-input time was the only one known by then. Agents waited 30 s for nothing. The hooks' start time is a bound too, as on macOS.
- **An agent that typed a letter per batch was failed as stuck.** One small letter is about 0.01 % of a window, and a step counts from 0.03 %. An agent now also counts typing that shows as more than a caret. What a step tells the model is unchanged ("No visible change"), for the main agent as well, so the rest of such a batch is still skipped.

## Not run

macOS and Linux: everything here is from Windows. On macOS the wait off the main thread (above) needs a run before agents are relied on there.
