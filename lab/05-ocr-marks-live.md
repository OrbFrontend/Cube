# 05: OCR marks in the live loop

Date: 2026-12-17. `crates/cube-mac/src/ocr.rs` (Apple Vision through objc2-vision, no helper process), `cube ocr FILE`, `cube agent` now lists text marks each turn; steps can say `"target":"t8"` instead of x,y.

## Results (Chrome, canvas fixture, tier 3 delivery, DeepSeek v4.1 Flash)
| Test | Before (grid coords, note 04) | With OCR marks |
|---|---|---|
| 12-round pointing eval, seed 3 | 4/12 hits | **10/12 hits** (~$0.002, 24 s model time) |
| Dialogue: clicks landing on the intended option | 4 of 10 clicks did anything | **every click landed** (0 page misses in run 2) |
- OCR in the loop: 70–110 ms per turn. The first call after boot took 29 s while the Vision model loaded, which is a one-time cost per machine session (a later fresh process took 157 ms).
- Text ids are stale once the screen changes: later id-based steps in the same batch are skipped (guard in code).

## What still fails: decisions, not pointing
- Run 2 reached the goal (`…>job>accepted`) in 5 turns, then **didn't call done**. It reloaded the page (cmd+r) and replayed. The likely trigger: an old tab title from an earlier run (`Dialogue · node=room · path=…paid…`) in the tab strip, which it read as its own mistake.
- Run 3 attached to the old window rather than the new one: `front_window` takes the first on-screen window of the pid, and `open -na … --new-window` didn't put the new one first. It clicked into old tabs and once chose "Not tonight" at the job offer.
- Lessons:
  1. **Scope the observation**: crop or label browser chrome vs content, or at least tell the model which region is the app content. Stray text (tab titles, notifications) is in-band noise and also an injection surface.
  2. **Pick the target window explicitly** (by title or id), not "first on-screen window of the pid".
  3. **Carry the model's own short reasoning/plan between turns**: the stateless log of actions alone loses the "goal already met" judgment.
  4. Try a stronger model for decisions; Flash points fine *with* marks.
