# 37: 12 seconds a look on a game's text

Date: 2026-12-19. Goal: always-on worked in Darkest Dungeon after lab 36, but took 18 s per hero to read a roster. Find where the time goes.

## Where it went
Look to look on three hero sheets, 57–59 OCR items each (`meta/muse-ember-1.1`, times from the audit log and the saved looks):

| Part | Time |
|---|---|
| **Telling toolbars from content: one hit test per OCR item** | **~12 s** |
| Model | 2.1–3.4 s |
| Shortest time between looks, and the rest | ~2 s |
| Right click and its check | ~1 s |
| OCR | 0.4 s, for 12 items or 58 |

- `ChromeMap::at` asks UI Automation what lies under each text. In the Claude window that takes 2 ms; in the game, **200 ms**. The game reads its messages once a frame (an empty message takes 16.6 ms), and a hit test needs about a dozen answers.
- Every answer was "don't know". The game's accessibility tree is one bare window, and the climb ends at the desktop.
- The roster screen, with 12 items, was slow too (5–6 s); it just looked like thinking time.

## The fix
- **Windows**: `ChromeMap::new` reads each window's direct children once. A point that none of them covers is the window itself, so it's content, and the app isn't asked. This covers a game in a window too, where only the title bar is listed.
- **All systems**: `agent::in_chrome` stops asking after 500 ms and counts the rest as content. Marks come top to bottom, so toolbars are asked about first.

## After the fix: the pause between looks
The same evening, seven looks on the roster with the new build: **6.8 s per hero**, down from 18. Model 2.8 s, the step 1.0 s, capture to prompt 1.0 s, and 2 s of waiting: `min_look_secs` (3 s) runs from the model's reply, and the step is done after one.

Now a look follows at once when Cube's own batch changed the view (`ambient::may_look`). Task mode always did this. The pause stays:
- for changes Cube didn't make, such as a game or video that never stops moving;
- when a step showed nothing, so a slow app gets time to react;
- after a failed model call.

Measured on the game after that: **4.5–4.7 s per hero** over 18 steps, scrolling included.

You still have to be still for `quiet_secs`, and the hourly budget still holds Cube. While it works through something, calls come faster. A page that loads slowly after a visible click may cost one look too early.

## Checks
| Check | Result |
|---|---|
| The game, 960 points | 144 ms in all, before ~200 ms each |
| Old and new answers over 960 points in WordPad and Notepad | the same (39 and 80 toolbar points) |
| The same in the Claude window | 2 points differ; its tab strip is live, and the old code differs from itself between runs |
| Cost on ordinary apps | 12–18 ms once per look |
| Tests (1 new), clippy on the workspace | pass, clean |

## Not verified
- A child element reaching outside its parent's rectangle: text on that part now counts as content. The title bar's icon was one, and is handled.
- The 500 ms limit on Linux and macOS: not compiled there.
- A click still does up to two hit tests of its own (~0.4 s in this game). Left as is.
- The model opened one hero per turn, as it must to read each sheet.
