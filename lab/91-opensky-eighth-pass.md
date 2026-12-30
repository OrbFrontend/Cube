# 91: opensky, since lab 86

Date: 2026-12-30. Source: github.com/saadkamal/opensky at `ab4f793` (0.9.21, MIT), the 78 commits without merges since lab 86 (`84ee4f2`). All titles were read, and the diffs where Cube could have the same problem. Then a second look at the result, which changed rows 1 to 4 and 6.

Checked by unit tests on macOS and Linux (Debian in Docker), clippy for all three systems, and row 1 on pictures of lists. Not tried on a desktop, with a model, or on Windows. On Linux without a desktop `only_the_main_agent_gives_worktrees` fails, as it did before this.

## Built

| # | Area | Gap | Change |
|---|---|---|---|
| 1 | Clicks | In a list with the same button in every row, a new mail moves the next row's button under the point. Right around it nothing looks different, so Cube clicked: the wrong mail would be deleted (opensky 12c447d). Always-on didn't look around the point at all, only for 25% of the view | `row_moved`: the row changed, and it is further up or down now, or what is here was, with the same thing at the point. Then the step is skipped and the model looks again. An id whose name nothing else has is followed to its new place. What moves by itself doesn't count. Checked before every step, as an earlier one can move the list (deleting a row), and again if the pointer had to wait for you, up to 8 s, where nothing was checked before |
| 2 | Models | Some gateways put an error on the choice, not on the reply (opensky 0081803). Cube took that for an empty answer, and what the provider said was lost | `errors::in_reply` looks in both places, streamed or not. A limit or used up credits named in words (opensky b41cae3) are HTTP 429, not 502: a summary waits for them, where it was given up |
| 3 | Windows, Linux | A point in the last half of a pixel was clicked one pixel further (opensky 0d15b3c). On Windows the check of what is there cut the number off instead, so check and click could be a pixel apart; left of or above the main display it was off the other way | `pixel`: the pixel a point is in, for both. On wlroots too, which cut off already |
| 4 | Windows | Switching the input method off waits for the app. Another one could come to the front meanwhile and get the first 32 characters (opensky 9511dd6) | The app in front is checked again after it, and the error says that nothing was typed |
| 5 | Windows | The window with the icons that don't fit on the taskbar counted as an app, File Explorer (opensky eb57636) | It is part of the taskbar |
| 6 | Windows | "Input was blocked" didn't say what can block it (opensky 284346b) | It names security programs and apps that run as administrator |
| 7 | Core | Small models send `steps` as text (opensky 3a114a3, 20eb5dc). Cube said that the batch had no steps | It says that they came as text. They aren't run |

Row 1, measured on lists drawn by Chrome at 1440 × 900: mail (40 px rows), mail with dates that rows share, files (24 px), a shop (72 px) and three panes (64 px), light and dark. For each row, the picture before and after, with the point on its button (its text and its checkbox gave the same but for the times):

| Between the two | Another row is there: noticed | The same row: taken for another |
|---|---|---|
| One or three rows came in on top, or scrolled by four | 564 of 564 | |
| This row went, or one above | 276 of 276 | 0 of 80 |
| One came in below | 108 of 108 | 0 of 80 |
| Sorted the other way | 184 of 184 | 0 of 4 |
| Filtered | 68 of 80 | |
| Pointer over it, with and without icons for the date, selected, read, ticked, text gone, button renamed, counts beside it, a note, a dialog | | 0 of 1880 |
| Every "5 min" went up by one | | 6 of 188 (0 on the text) |

- The check there was before, 2% around the point, passes 718 of the 1,212 buttons with another row under them.
- The 12 missed show a row that wasn't in the picture before, in place of one that isn't any more. Nothing tells that from new text in the same row.
- Where the row changed it takes 0.5 ms (median), 8.5 ms (95%), 12 ms at most (release build, M-series Mac); else next to nothing.
- The first version looked a third of the picture up and down, compared a taller strip and took rows that only look alike for moved ones. On the first of these pictures it noticed 64 of 120 sorted rows, and took some selected rows and renamed buttons for moves.

It misses a move when the row under the mouse has a very different colour, and when what tells the rows apart is not in the middle of their height (about a line of text).

## Could be worth it

- **"Hey Opensky"** (4aff51e): starts without a hand. The microphone stays on, and a program on the computer reads the first 2 s of what is said.
- **Answers by voice** (7222023, 7ac5fbe): "Allow 47", with a new number for each question, so a video that says "Allow" can't answer.

## Not needed

- Keys sent to a window that came up in between on Linux (2c2f739, c25c56e): Cube checks the focus before each key, after lending one.
- An input method or the clipboard restored during the next request (dedc402, a7e0864): one batch at a time has the keyboard, and Cube types without the clipboard.
- A Windows button left down (a5c3c93): Cube sends each event on its own and tries a release again. A pointer that can't be read afterwards (0b87064) changes no result.
- Downloads (6ef76df, 7bb8079): Cube writes whole pieces, to a file it may cut.
- A deadline for the whole reply (1a2d859): Cube has none (lab 73).
- Close-ups that end a request (3a114a3, 789ed8b): the mistake goes to the model, and the task goes on.
- Long pages in Safari (5a6ce77): Cube compares the element that has the keyboard, and goes by the window for the display.
- The pointer after a question on Linux (22d2ba0): Cube asks nothing between the look and the click.
- Asking before "Accept" or "Agree" (0642a88): Cube has no list of such buttons, in any language, and asks before none.
- The answer kept after a scroll in doubt (4d8892c): what the model says is always shown.
- "Scroll down" with the mouse on the desktop (0c10daf): Cube's scrolls always have a point.
- Stop between the two clicks of a double click (abbbd4e): they are 60 ms apart.
- `AGENTS.md` (eabebd6): Cube follows the project's on purpose (lab 77).
- Keyboard focus back from the bar on Hyprland (c9359d3, 624c0e1), helper programs (6a9cdb3, 729b21e), speech programs and the order of what was said (0a8f584, 4c36ee0, 6fa2d9e, 41987d6), commands without a model (52160fd, b872970, eddfd8f), Gemini Live, setup (3647fca, 1b4219c), settings, translations, releases.

## Left for a machine

- **1**: a mail list and a file list that get a row while the model thinks, in a task and in always-on; how often it skips when nothing was wrong; the skip in a batch, which no test covers.
- **3**: small buttons at 125% and 150% on Windows, and on a display left of the main one.
- **4**: typing with the Japanese input method on while another app comes up.
- **5**: always-on with the hidden icons open, on Windows 10 and 11.
