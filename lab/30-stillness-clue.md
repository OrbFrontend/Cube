# 30 · Waiting on a screen that already finished (2026-12-19)

## Question

In two always-on runs (send a message to a web chat app and read its reply), the model
kept waiting after the app had finished. Did Cube's capture logic cause it,
and would telling the model what changed (or that nothing changed) fix it?

## What happened (saved looks)

The app writes below the fold, so the visible text stops changing early. The
only visible sign of the end is the round button in the prompt box: bright
blue (stop) while writing, dim (send arrow) once done. Its colour measured at
(1000–1022, 730–750) in each saved JPEG: bright 105,154,226, dim 52,81,128.

- **Sonnet 5.5, `idle` + `wake`.** Looks every ~5.5 s from 12:18:44 while the
  page changed. The 12:19:18 look already has the dim button. Sonnet said
  "still loading" and set a 0.5 min wake. After that only 13 px changed (an
  extension badge), so Cube rightly didn't look until the wake at 12:19:48,
  where it scrolled and read the reply. **30 s lost.**
- **muse-glimmer 1.5 30B (local), `computer` with only wait steps.** Dim button
  from the 12:16:42 look on; it then asked for 5 s waits three more times, the
  last one twice ("Waiting for the response to finish streaming", copied
  word for word each turn). **~40 s lost.**

Cube's diff gate did what it should in both. Two side findings:

- The looks while the app was writing were triggered by the page scrollbar
  shrinking (x 1437–1440) and a 3 px strip along the bottom edge (y 774–777).
  The visible text was the same from about 12:18:50. Each was a full Sonnet call.
- Sonnet's wakes sit on the floor: of 16 wakes in the saved looks, 12 asked for 0.5
  min (the minimum in the schema), one for 0.3 (clamped to 0.5), two for 0.7, one for 1.

## Method

`lab/probes/stillness/` (not published: it replays captures of the author's screen): `prep.py` built cases from the saved looks (the
exact text and JPEG sent), with a clue edited into the text; `replay.rs`
sends them with ambient's real `system_prompt(false, false)`, `tools(false)`
and `Client` (Settings' options: reasoning low). While the spike runs,
`ambient.rs` carries `#[cfg(test)] #[path = "../../../lab/probes/stillness/replay.rs"] mod stillness;`.
Model: muse-glimmer-1.5-30b at localhost:5000 (the model of the second run),
8 reps per cell, 192 calls. Change is measured on the saved JPEGs with
cube-frame's rule (RGB distance > 48), so it approximates Cube's own frames.

Variants:
- **wait-observed**: each wait-only batch's `wait 5s → waited` reads like every
  other step's outcome, from `judge`: `→ screen changed elsewhere (0.4% of the capture)`,
  then `→ No visible change`.
- **where**: the Now line adds "Changed since your look at 12:19:12: (167,774)–(1440,777),
  (1437,65)–(1440,279), around (1010,740), around (493,740), around (1372,43)."
  (strip, scrollbar, button, caret, badge).
- **last-change**: the Now line adds "The screen last changed at 12:16:38."
  (what every look could say).
- **settled**: a look Cube could take once the window stops changing: the
  12:19:18 pixels again, RECENT with that look's note and wake, Now 12:19:21,
  with "The screen hasn't changed since 12:19:17." / "…last changed at…" / no clue.

## Results (muse, waited / read on, out of 8)

| Look | as sent | wait-observed | where | last-change | both | settled: no clue / "hasn't changed" / "last changed" |
|---|---|---|---|---|---|---|
| muse 12:16:29 (still writing) | 8/0 ✓ | 8/0 ✓ | | 8/0 ✓ | 8/0 ✓ | |
| muse 12:16:42 (done) | 8/0 | 8/0 | | | | |
| muse 12:16:54 (done) | 8/0 | 8/0 | | 8/0 | 8/0 | |
| muse 12:17:06 (done) | 8/0 | 8/0 | | 8/0 | 8/0 | |
| Sonnet 12:19:12 (still writing) | 7/1 | | 6/2 | 8/0 ✓ | | |
| Sonnet 12:19:18 (done) | 8/0 | | 8/0 | 8/0 | | |
| settled 12:19:21 (done) | | | | | | 0/8 ✓ · 3/5 · 2/6 |

- **No text clue moved muse.** 0 of 72 on finished looks. In its own run it
  copies its previous note verbatim whatever the clue says; on Sonnet's
  12:19:18 look it copies Sonnet's "still generating" note the same way.
- **The settled look reads on 8 of 8 with no clue at all.** The clue doesn't
  help there either (5–6 of 8). What works is one more look a few seconds
  after the window stops, with the last look's note and its wake check
  ("Scroll down, read the full reply…") now in RECENT.
- Controls hold: while the app was still writing, clues didn't make it read on
  (the 1–2 early reads on the Sonnet control are without/with "where", not
  "last-change").
- In muse's own run a settled look wouldn't have helped: it already looked
  every ~12 s and waited each time.

Sonnet wasn't replayed (the probe used only the local model). Whether Sonnet
reads a finished screen on a settled look is the open question for the first
candidate below.

## Candidates

1. **Settle look.** When a look was taken while the window was changing and
   the window then stays still for a few seconds, look once more even though
   it matches that look. In the Sonnet run that look would have come at
   ~12:19:21 instead of the wake at 12:19:48. Cost: one call per change burst
   that ended after a look, none while a video or a stream keeps changing.
2. **Wake below 30 s.** Sonnet asked for the floor or less 13 of 16 times. Letting `minutes` go to ~0.1 (or taking `seconds`) is a
   capability, not a rule; `min_look_secs` (3 s) still paces looks.
3. Not supported by this data: the wait outcome and "last changed" lines.
   Cheap and truthful, but they changed nothing for muse; worth one Sonnet
   replay before dropping them.
4. Open: change triggers from a scrollbar and a 3 px edge strip cost six
   Sonnet calls with nothing new to read.

## Built

Candidates 1 and 2, in `ambient.rs`; nothing else changed:

- **Settle look.** Each view remembers whether its last look came because it
  changed (it had a baseline) or was forced (after acting, a wake, a message,
  a new view). A change-look within 20 s (`BURST_GAP`) of an earlier
  change-look on that view arms one look `SETTLE` (3 s) after the reply; any
  other look first disarms it. When it comes due, the view is relooked as
  after a wake, with the same gates (`min_look_secs`, your idle, budget). The
  look text is unchanged: the replay did best without a clue. A forced look
  never arms one, so they don't chain; a single change (a page that loaded
  before the look) doesn't either. In the Sonnet run: 12:18:44 forced, 12:18:50
  first change-look, 12:18:56 on armed; 12:19:18 would have been followed by a
  look at ~12:19:21 instead of the wake at 12:19:48.
- **Wake floor 0.1 min** (`WAKE_MIN`; schema "0.1–120").
- The probe hook is out of `ambient.rs` again.

Tests: `settle_only_after_a_stretch_of_change`; cube-cli 49 passed; xcheck
clean for Windows and macOS. Live run pending (the shell here can't drive
the desktop session).
