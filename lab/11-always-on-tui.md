# 11: Always-on mode and the TUI

Date: 2026-12-17. `cube` with no arguments opens the TUI; `cube ambient [--paused] BRIEF` is the same engine without it.
Code: `crates/cube-cli/src/{ambient,tui,config}.rs`, `crates/cube-mac/src/session.rs`, the pause gesture in `watch.rs`.

## No task, one brief
There is no goal and no `done`. You write a standing **brief** ("in my game, when a dialogue choice appears, pick the kindest option"). Cube watches the window you're in and usually answers `idle`. It acts with `computer` only when the brief applies, and talks to you with `tell`. `open_app` is gone in this mode: Cube never switches apps under you.

When Cube looks: the window changed (>0.2% of pixels) **and** you've been still for `quiet_secs` (1.5 s), at most every `min_look_secs` (3 s). While you keep working it still looks every `busy_look_secs` (30 s; 0 turns this off). A static screen costs nothing. The hourly budget ($0.50) is a hard hold.

## What counts as a pause
Task mode treats any click or key press as "you took control". That can't carry over here, because you are always using the computer. Your input wins instead, at three levels:

| Level | Who starts and ends it | What it is | Captures or sends? |
|---|---|---|---|
| **Yield** | automatic, constant | Cube acts only after you've been still for `quiet_secs`. A click, key or Esc during a batch drops the rest. A plan is dropped if the window changed (>25%) or you switched apps before it ran. | keeps watching |
| **Hold** | automatic; ends by itself | screen locked or asleep · secure input on (a password field) · Cube's own terminal in front · an excluded app in front (1Password, Keychain Access…) · no window · hourly budget spent | nothing |
| **Pause** | only you, both ways | space in the TUI · **right ⌥ tapped twice** from any app · **Esc while Cube is acting** | nothing |

- Esc outside an action belongs to your app (games use it all the time). So it no longer cancels anything, except while a batch is running.
- The pause gesture uses only a modifier key: a listen-only tap sees it, and the app in front receives no keystroke. Two downs within 400 ms with no key or click between them.
- After you approve a risky step in the TUI, Cube waits up to 20 s for you to go back to the planned window and be still, then checks again that the plan isn't stale.

## TUI
- **Home**: state badge (PAUSED / HOLDING / WATCHING / YIELDING / LOOKING / ASKING YOU / ACTING) with a one-line explanation, the brief, the app in front, the last look and its note, counts and spend, and a colour-coded activity log.
- **b**: brief editor, with examples. On first run the TUI opens here.
- **s**: settings (model, borrow cursor, code tools, ask-before, quiet time, look intervals, budget, excluded apps, notifications), plus a permission check (Accessibility, Screen Recording, Input Monitoring, API key). Saved to `~/Library/Application Support/Cube/config.json`.
- **?**: "how pausing works" (the table above).
- Approvals open as a modal on any screen (y once / s session / n), with a macOS notification when you're in another app. No answer in 2 minutes means no.
- The TUI starts paused: nothing leaves the machine until you press space. stderr goes to `cube.log` while the TUI owns the terminal.

## Refactor
The batch executor moved out of `agent::run` into `agent::run_batch`, which both modes use. `OnInput::Ask` keeps task mode as it was. `OnInput::Abort` drops the rest of the batch on your input. `effects_of` (declared effects plus the risky-word backstop) is shared too. `Ctx.ambient` stops `retarget` from bringing an app forward.

## Tests
| Test | Result |
|---|---|
| Unit: ambient tools have no `open_app`/`done`; ambient prompt drops task lines; TUI screens render at 110×30; editor keys | ✅ 7/7. The tools test caught `open_app` still in the `text` field description, now removed |
| Live, headless, dialogue fixture in Chrome | The screen was **really locked** (you were away): every tick held with "the screen is locked", **no model calls, $0** |
| Live: `swift lab/probes/input-sim/useropt.swift` (right ⌥ twice from another process) | `paused (double tap of right ⌥)`, then `resumed` ✅ |
| Live TUI in a pty: type a brief, Enter, space, s, Esc, ?, space, q | HOLDING "screen is locked" → settings with permissions ✓✓✓ → help → PAUSED → clean exit (0); config saved; nothing written to the terminal from stderr |

## Not tested yet (needs an unlocked screen)
- Acting in always-on mode: the dialogue fixture end to end, yielding to a simulated click mid-batch (`userclick.swift`), Esc during a batch → pause, approve → go back → act.
- Task mode after the refactor (it builds and its unit tests pass; one run of `cube agent` on the dialogue fixture would confirm it).

## Open
- API key entry in the TUI (Keychain). Today it comes from `OPENROUTER_API_KEY`.
- A capture and diff every 0.7 s at 1440 px is wasteful: diff a downscaled frame.
- If you run other work in the same terminal app as Cube, every one of its windows counts as "Cube's window".
