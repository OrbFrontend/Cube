# 36: Full-screen games looked frozen on Windows

Date: 2026-12-19. Goal: find out why always-on "couldn't get a click" in Darkest Dungeon, and fix it. Same machine as labs 22 and 35 (Windows 10 19044, one 1920x1080 display at 100%, RTX 3090).

## What the log showed
Always-on with `meta/muse-ember-1.1`, the game in full screen (OpenGL, through SDL). Seven looks over 85 s, with two hovers, three clicks and the key `1` between them. Every step came back "No visible change".
- The seven saved screenshots are **the same file, byte for byte**, in a game whose torch and characters never stop moving.
- The clicks were on the skill icons the model meant. Whether the game got them, the log can't say: Cube judges a step by comparing screenshots.

## Which routes see a full-screen app
`lab/probes/win-fullscreen` fills the screen with a colour that is its frame number, so each copy says how old it is. Frames behind, at about 60 a second:

| Window | BitBlt | PrintWindow | Graphics.Capture, window or monitor | Desktop Duplication |
|---|---|---|---|---|
| OpenGL, ordinary window | 0–1 | 1 | 2 | 1 |
| **OpenGL, borderless over the monitor** | **stuck** | **stuck** | **stuck** | 0–2 |
| OpenGL after `CDS_FULLSCREEN` (SDL's full screen) | **stuck** | **stuck** | **stuck** | 0–2 |
| D3D11 flip model, borderless | 0–1 | 2 | 1 | 1–2 |
| D3D11 exclusive | 1 | not the app's picture | 1 | 1–2 |

- "Stuck" is one early frame for as long as the window runs. The driver puts the frames on the monitor without the desktop compositor, and the other routes copy the compositor's last picture.
- Windows.Graphics.Capture, the upgrade lab 20 had in mind, is stuck too.
- A small topmost window over the app doesn't unstick them. Cube's ghost was up during the clicks, and that didn't help either.
- Duplication leaves out windows excluded from capture, so the ghost stays out of the picture.

How a duplication behaves:
- Its first image is blank (present time 0). Wait for one with a present time: 10–28 ms.
- A new one on a full-screen OpenGL app that has stopped drawing gets nothing at all. One kept open reports every frame, so when it has none, its last one is still right.
- Kept open and unused, it cost the app nothing measurable: 4,500–5,400 frames/s uncapped, with and without.

## The fix
- `cube-windows/src/dup.rs`: one duplication, kept between grabs, closed after 60 s unused, begun again when Windows ends it (entering or leaving full screen, a mode change).
- `grab_screen` uses it when the area is a whole monitor and an app window fills that monitor. Everything else is copied as before. If duplication fails, a full-screen app is too, with one warning in the log.
- A full-screen app that has drawn nothing since Cube began to look gives the old copy, marked `Frame::maybe_old`. The model is told the screenshot may be out of date. A step with no visible effect reads "Can't tell whether it worked", and the spot isn't blocked for a retry.

## Checks
| Check | Result |
|---|---|
| Tests (3 new), clippy on the workspace | pass, clean |
| `screen::capture` on the probe: OpenGL, flip, exclusive, small | the current frame, give or take one; 31–41 ms, the first 64–175 ms |
| The same, after the app stops drawing | its last frame, 82–96 ms |
| Cube starting after it stopped | the old copy, marked; 313–417 ms |
| `cube click --global`, `cube key 1` on the full-screen probe | both arrive, the click at the exact pixel; the next `cube shot` shows what the click changed |

## Not verified
- Update, same evening: always-on ran in Darkest Dungeon, full screen. It saw every change, and the game took its right clicks and hovers ([lab 37](37-slow-hit-tests.md)). Keys weren't tried there.
- Games that read raw input: the probe reads window messages.
- More than one monitor, two graphics cards (laptops), HDR, AMD and Intel drivers, Windows 11.
- A turned monitor: duplication hands out its picture unturned, so Cube leaves it to the old route. A full-screen OpenGL app there still looks frozen, without the mark.
- Linux and macOS: the shared changes (`Frame::maybe_old`, the caption) weren't compiled there.
