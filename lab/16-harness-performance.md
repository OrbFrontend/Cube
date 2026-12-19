# 16 · Capture, observation and model request costs

2026-12-17 · Apple Silicon Mac, Rust 1.100.1 · baseline commit `09146b4`

## Local measurements

The benchmark uses synthetic 1440 × 900 RGBA frames. The two identical frames
live in separate buffers. The other inputs XOR the first 256 pixels or every
pixel with 179 per byte. Each full diff includes a local box at grid point
(100, 250). The threshold check stops as soon as more than 0.2% has changed.

| Operation | Baseline | After |
| --- | ---: | ---: |
| Full diff, unchanged | 1.94 ms | 0.21 ms |
| Full diff, 256 pixels touched | 1.95 ms | 0.12 ms |
| Full diff, all pixels touched | 1.94 ms | 0.90 ms |
| Threshold only, all pixels touched | 1.94 ms | 0.002 ms |
| Area resize to 720 × 450 | 1.67 ms | 0.47 ms |
| Area resize to 1043 × 652 | 2.50 ms | 1.86 ms |

I ran the original Linux screen functions and the shared functions side by
side with `rustc -C opt-level=2 -C debug-assertions=yes`, matching the dev
profile. Both resize outputs matched byte for byte. Each number is the median
of seven batches after five warmups, with 24 comparisons or eight resizes
per batch. The unchanged case varied from 0.11 to 0.21 ms across runs.
Run the current implementation with `cargo run -p cube-frame --example timings`.

These timings cover in-memory operations. They exclude window capture, OCR,
accessibility, network traffic and inference. macOS still scales through
ScreenCaptureKit and Core Graphics. The area resize results apply to the
Linux algorithm running on this Mac.

## Changes on the critical path

- Capture keeps shared RGBA pixels. JPEG encoding happens for OCR, model
  input and saved shots. Linux derives both resolutions from one capture.
  The macOS watcher requests the small frame directly, reusing it for a
  look when the window already fits.
- The watch loop tracks both motion and cumulative change. Identical frames
  skip the second comparison. A brief change, hold or resume resets the
  model baseline. The TUI polls for input every 120 ms and repaints on
  visible changes.
- OCR runs alongside the control walk. Toolbar classification caches shared
  ancestors for one observation. Text-only relocation skips the AX walk.
  Saved local eval frames 1–3 yielded the same 68 Vision marks, including
  coordinates and confidence, on the calling thread and on a worker.
- Keys, typing and menu commands get their first effect check after 180 ms,
  down from 350 ms. Pointer checks keep 350 ms and count the cursor ripple
  toward that wait. The slow-app retry still allows a total of 650 ms of
  settling time. The animation check still takes a separate sample.
- The model client reuses connections and serializes the request once for
  all transport attempts. Run the two-turn loopback test with
  `cargo test -p cube-llm -- --include-ignored`. It needs no API key.

## Validation scope

The macOS workspace tests, license check and Clippy passed. The Linux
workspace was cross-checked for x86_64 with Clippy and Cargo using Zig 0.14.1
for C dependencies. Live desktop actions, Linux compositor capture and
paid model turns were outside this benchmark. Test the shorter first sample
on applications with slow animations before drawing conclusions about
end-to-end task time.
