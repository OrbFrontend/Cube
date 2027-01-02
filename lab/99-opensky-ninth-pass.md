# 99: opensky, since lab 91

Date: 2027-01-02. Source: github.com/saadkamal/opensky at `c46fe7f` (0.9.24, MIT), the 44 commits without merges since lab 91 (`ab4f793`). All messages were read, and the diffs where Cube could have the same problem.

Checked by unit tests on macOS and clippy for all three systems, row 1 on pictures of a calculator, row 2 on mixed sound. Not tried: a real microphone, a desktop, a model, or Windows.

## Built

| # | Area | Gap | Change |
|---|---|---|---|
| 1 | Clicks | What is near a click was a twelfth of the picture, however much that is shrunk. On a 5120 px wide display it covered a whole calculator: a key that added a digit gave "No visible change", and the same key again was refused, so "55" never worked there (opensky 365cf6a) | `near_reach` shrinks with the picture. Nothing changes where it isn't shrunk |
| 2 | Voice | Music, a TV or people kept a recording open, up to 2 minutes: the detector only knew the quietest moments of a room (opensky 7cf6410) | `below_voice`: what stays below 0.3 of your voice, its loudest 0.4 s, is the room. Only if the recording starts with sounds, 0.3 s or more before you speak. In a quiet room it can be you, going on softly |
| 3 | Windows | Notepad on Windows 11 can let characters wait, above all when it has just started, and those that wait together all become the last one: "rrom bbbbbbb" (opensky 5eba320). Cube sends 32 at once | In its box (`RichEditD2DPT`) one at a time, each once the caret has moved. After 8 s without that, or 64K characters into a text, 15 ms apart. The older boxes took 2000 at once (lab 22) |
| 4 | Windows | Right after you clicked or typed, Windows keeps an app that Cube starts behind your window (opensky e1316d9) | An empty mouse event, then `AllowSetForegroundWindow`, before the start |
| 5 | Apps | The model heard only that another app is in front after 5 s, and could open a second one | It is told that the app may be starting or behind. On Windows and Linux, `open_app` also finds a running app by its program's name ("chrome"), not only by its full one |
| 6 | Stop | "Wait, stop!" and "Stop! Stop!" went to the model as messages (opensky 2a79965) | They pause like "stop" |

Row 1, a 320 × 500 calculator drawn by Chrome, before and after a key that lights up and adds a digit (keys 7, 5 and 2), at most 1440 px wide as the model gets it:

| Display | Digit seen, before | Now | Only the key lit up: taken for an effect elsewhere |
|---|---|---|---|
| 1440 × 900 | 3 of 3 | 3 of 3 | 0 of 3 |
| 2560 × 1440 | 3 of 3 | 3 of 3 | 0 of 3 |
| 3840 × 2160 | 1 of 3 | 3 of 3 | 0 of 3 |
| 5120 × 1440 | 0 of 3 | 3 of 3 | 0 of 3 |

Row 2: 12 requests by 9 macOS voices, mixed with 72 room sounds (60 recordings of ESC-50, 6 people who talk, 6 made-up tunes) 8, 14 and 20 dB below the voice, with 0.35 to 4 s of the room before the request. 10,368 mixes:

| The recording ended | Before | Now |
|---|---|---|
| Within 1.5 s of the last word | 3,340 | 5,796 |
| Within 6 s | 2,002 | 1,951 |
| Later or never | 4,218 | 1,764 |
| Before the last word | 808 | 857 |

- 2,951 got better and 49 worse. Those all had 4 s of the room first: something loud in it passes for the voice.
- Without the test for a quiet room it would do more, but it cuts people off: 6 of the 12 requests in a quiet room, where the second half was 12 dB softer. With it, 0 of 288 (0 to 18 dB softer, 0 to 0.9 s before).
- If you speak within 0.3 s nothing changes, as nobody knows the room yet.
- People nearly as loud as you (8 dB below) still keep it open: 265 of 288.

## Could be worth it

- **A closer look before the first click** (f6f0dce): a small model finds the right window, but often the button beside the one it wants. opensky asks it the same again with only the part around the click, in full size. It costs a call for the first click. Cube's models can zoom by themselves (lab 40). Needs a measurement with a model.

## Not needed

- "Never mind", and "Fill that in. Stop!" (2a79965): the model reads them, and neither is as urgent.
- A fan that pulses (91421a2): learns the sound's pattern in 100 lines. Row 2 covers part of it.
- Keys that stay down when a helper is stopped, and scrolls sent as one (18eccf5), Stop between two clicks (9ff6b8e): Cube sends its own events, and a scroll in clicks 16 ms apart.
- Rounded places of controls (4c77ae5): an id goes to the exact middle.
- The time to open a window counted for its controls (2efb10d): 2 s here, not 0.6.
- Text of images in the browser (7d0712a): Cube gets names from the accessibility tree.
- An error and a plan in one reply (d77d620): the error counts (lab 91). Empty replies (68bc897, 3f52f15): lab 86.
- A click that jumps back to where a drag began (e338986): Cube's clicks have a point.
- Approval again for a changed button (2bb2550): Cube asks before no click, and looks at the place again before each.
- A request cut off by a pause (9275b21, 49bb91b): the conversation stays, and says what wasn't done.
- Calculator brought forward (27eb0b9, ec420f4, e5abbeb, 8b64413): Cube's switch has its own way past Windows' lock (lab 79).
- Commands without a model (29a6f50, 08fa4a6), Gemini Live (d61fc0d, d613740), its speech server (673152a, 2dc5024, 6976b31), the bar, icon and setup (c2a3e65, cb8dbe3, 2616ca1, 77fc6c6, bb595cd, 72a5e26), packages, releases.

## Left for a machine

- **1**: 55 + 55 in Calculator on a wide or 4K display, in screen mode.
- **2**: a microphone beside a loudspeaker with music, and a TV.
- **3**: a paragraph typed into Notepad on Windows 11 that has just started, and how long 2000 characters take.
- **4**: `open_app` right after a click in another window.
