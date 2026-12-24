# 64: Messages from the pet answered without a look

Date: 2026-12-25. Box: KDE Plasma 6.6 (KWin Wayland), Cube 1.0.5, Spectacle 6.6.6. Probes: `lab/probes/pet-focus`. Fixed the same day.

## Report
While Spectacle recorded the screen, Cube answered messages typed in the pet with "I can't see your screen".

## Cause: not the recorder
The saved looks say why: "An app connected to Cube has focus: no screenshot". Cube took the pet's typing box to be in front and answered with a chat.

The box closes as it sends, and KWin gives focus back 3 ms after Enter. Cube reads the message some 35 ms later, but `ax::frontmost_pid()` on Linux answered from `desk()`, a window list cached for 150 ms. While the box is open Cube checks every 300 ms, so the list is often from before the box closed.

In the reported runs 2 of 4 messages failed while recording and 2 of 5 with no recorder.

## Measured
A private headless KWin, the real pet, a stub model, input through KWin's fake-input protocol. The recorder is KDE's own library (KPipeWire, VP9, a full core), as Spectacle uses; Spectacle's own screen picker couldn't be scripted.

| Build | Recorder | Answered without a look |
|---|---|---|
| 1.0.5 | off | 8 of 16 |
| 1.0.5 | on | 4 of 19 |
| Trial patch | off | 0 of 15 |
| Trial patch | on | 0 of 12 |
| As built | off | 0 of 10 |
| As built | on | 0 of 12 |

Focus came back in 2–5 ms with or without the recorder. With xdotool the bug nearly hides (1 of 30): Cube doesn't see that input as the user's, checks less often, and rarely has a fresh cache.

## Fix
1. Linux `frontmost_pid()` reads the window list fresh (`desk::fresh`), not from the cache.
2. Before a chat because a connected app has focus, wait up to 300 ms for focus to leave it (`focus_comes_back`); if it does, look. This is in the core, so it covers every app and OS, also where focus takes longer to come back.

A message sent while the app keeps focus is answered up to 300 ms later. The TUI is unaffected.

## Other recorders
- The race doesn't depend on the recorder, so any recorder, or none, shows it.
- A recorder's own window is a separate matter: while it is in front (Spectacle before a recording and its viewer after), it is the front app, and Cube looks at it. Seen here with Spectacle.
- Not tested: OBS and others, macOS, Windows. Neither of those two caches the front app, but the pet sends without waiting for its box to close there too.
