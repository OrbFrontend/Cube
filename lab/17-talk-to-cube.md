# 17: Talking to Cube in always-on mode

Date: 2026-12-18. Code: `crates/cube-cli/src/{ambient,tui,main}.rs`.

## Why
Always-on mode had a brief and a pause, but nothing in between: the user had no way to say "not that one", "skip the tutorial from now on" or "what are you waiting for?" short of rewriting the brief. Now they can message Cube at any time, paused or not.

## How it works
- **One inbox, any sender.** `Cmd::Say(text)` goes on the engine's command channel. The engine doesn't know who sent it: the TUI sends it today, and the headless stdin reader does too. Another input source only needs to send the same command.
- **Queued, never dropped.** While Cube is paused or holding, messages wait, and the Now panel says when Cube will read them. Pausing stays yours: a message doesn't resume Cube.
- **A message makes a look due.** It clears the "unchanged screen" baseline, and the look runs even while you're busy (`min_look_secs` still applies). Acting still waits for you to be still. Typing in the TUI puts Cube's own window in front, which holds Cube, so the look comes once you're back in your app.
- **What the model sees.** The look shows `FROM THE USER (new):` above `RECENT`, and the prompt says to handle it first: act if it applies to the screen, answer with `tell` if asked. Once the model replies, the messages move into RECENT as `the user said: …`. A message is consumed only when the model call succeeded.
- **Corrections stick.** RECENT still keeps 30 lines, but it drops Cube's own lines first, keeping up to 10 of the user's messages. A new brief clears RECENT, as before. Messages not yet read stay queued.
- **TUI.** `m` or Enter on the home screen opens a one-line message box. In the activity log your messages are tagged `you`, in green. The footer's `? how pausing works` became `? help` so the footer fits in 110 columns.
- **Headless.** `cube ambient` reads stdin: each line is a message, or the answer while an approval is open. Approvals print to stderr, and no answer in two minutes means no, as in the TUI. Before, approvals read `/dev/tty` directly.

## Tests
| Test | Result |
|---|---|
| Unit: RECENT eviction keeps the user's lines (cap 10); the look text puts the new messages before RECENT; the TUI renders the message box and the waiting row | ✅ 13/13 |
| Live model (`cargo test -p cube-cli model_answers -- --ignored`): blank 400×300 frame, "Is this window empty? Answer me." | `tell` "Yes, it looks empty…", 2 s ✅ |
| Live headless: `echo "what app is in front? answer with tell" \| cube ambient …` | screen locked: `hold` then `user …` logged and queued, no model call ✅. The look itself still needs an unlocked screen |

## Not tested yet (needs an unlocked screen)
- End to end in the TUI: send a message, switch back to the app, check the answer arrives as `tell` or an action.
- A correction that has to outlast many looks (the dialogue fixture with "pick the funniest reply instead").
