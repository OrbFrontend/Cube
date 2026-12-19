# 38: What a look and a click still ask the app

Date: 2026-12-19. Goal: after labs 36–37, find what else in the look–act cycle costs time on every system, check each idea, and build only what holds up. Checked live on the KDE box (Plasma 6, Wayland): Firefox and Konsole. Windows and macOS were compile-checked only.

## Two things asked twice
1. **Telling toolbars from content.** Each look walks the app's accessibility tree, and that walk already marks toolbars, tab strips and menu bars (`Control::chrome`). Then `ChromeMap` asks the app again, once per OCR text: a hit test and a climb, with a 500 ms cap.
2. **A click asked two questions with two hit tests.** First "is there a control to press here?", then "is there a text field here?". That took the same hit test and climb twice. In lab 37's game, each hit test took 200 ms.

## The fixes
- **The walk says where the toolbars are.** `Snapshot::for_look` returns the controls and `Controls::chrome`, the frames of every node in a toolbar, tab strip or menu bar subtree. The subtree's own frame counts, so a child reaching past its parent, or a toolbar without a frame, is still covered. Text outside all of them is content, without asking. Text inside one is asked as before, so the answers stay the app's own. A walk that failed or was cut short gives `None`, and then every text is asked as before. `ChromeMap` is made only when some text needs it.
- **One climb for a click.** `cube_frame::ax::climb` looks for both answers on one pass up from the hit element: the first pressable control and the first text field, each kept only if enabled. It stops where the two single questions stopped (the window, a web area). `pressable_at` and `text_input_at` now call it with one question. `pointer_to` asks once (`ax::click_targets`). With a borrowed cursor it asks again only if the first hit test found nothing of the app's (another window covered the point, and borrowing raises the app's window).
- **Times in the saved looks.** `looks/<id>.json` now has `timing`: `prep_ms` (from the capture, or in always-on the check that found the change, to the request), `ocr_ms`, `ax_ms` (the walk, plus telling toolbars from content) and `model_ms`. This is in both modes, so the next slow run can be broken down from the looks alone.

## Checks
| Check | Result |
|---|---|
| `probes/chrome-rects` on Firefox, 2,074 points 30 px apart | the same answers; 1,429 ms asking each point, 56 ms asking the 180 points in toolbars |
| The same on Konsole, 1,175 points | the same answers; 290 ms against 10 ms |
| `collect_marks` on real shots (temporary test, removed): Firefox 103 texts, Konsole 36 | the same toolbar/content split; asking every text cost 93 ms and 10 ms, now only 7 and 3 are asked |
| One climb against the two questions (`chrome-rects PID 40 click`): Firefox 1,196 points (141 pressable, 33 fields), Konsole 684 | the same answers; 6.5 s against 12.5 s and 4.4 s against 8.8 s in all, so about 5 ms saved per click here and one whole hit test (~200 ms) in an app like lab 37's game |
| Tests (3 new), clippy on Linux, and on Windows and macOS through `xcheck` | pass; no new warnings (two old `too_many_arguments` in cube-linux). macOS checked with cube-ocr's SHA-256 stubbed in the copy, since its C crypto can't be built here |

`tui::tests::help_scrolls` fails on Linux before and after this change.

## Checked and left alone
- **Stop the step's wait when the screen settles**, instead of waiting a fixed 350 ms after a click and 180 ms after keys. It would save up to ~200 ms a step on fast apps. But it changes which picture the model judges by, it captures more often (slow on GDI), and lab 16 asked for trials with slow animations first. That needs live runs.
- **Dropping the second `app_at` in screen mode** (`pointer`, then `prepare_borrow`). The second runs after waiting up to 8 s for you to stop, so it rechecks a target that may have changed. Kept.
- **Windows: Desktop Duplication for every capture, not only full-screen apps.** Lab 22 measured 220–300 ms for `cube shot --display` through GDI, and lab 36 measured 31–41 ms through duplication. Always-on spaces its checks by capture cost (12×), so on Windows it checks about every 3 s instead of 0.7 s. But that GDI number includes writing the file. Duplication also keeps one monitor at a time, which would thrash with more than one display. It needs a measurement on the Windows machine first.
- **OCR from the raw pixels instead of the JPEG.** This changes the platform contract and the recall Windows OCR gets (lab 22 tuned its 3× read on the JPEG). It needs the OCR bench.

## Seen on the way
On Firefox the walk itself takes about 470 ms of the look, more than OCR (406 ms), which runs alongside it. That is now the longest part of building a look there. Not looked into.
