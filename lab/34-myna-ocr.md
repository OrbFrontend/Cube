# 34 · Myna OCR replaces tesseract (2026-12-19)

Myna OCR 1.0.0 (github.com/BevinV/myna-ocr, weights at huggingface.co/greasebird/myna-ocr,
Apache-2.0, released 2026-12-18) is a CPU document parser made of 21 small ONNX nets. The question
was whether it is smaller and faster than tesseract, and whether Cube can use it on Linux.

## What the project claims

Neither the README, the model card nor the demo site compares Myna with tesseract. They compare
it with two other document parsers (Indra OCR, OCRia-nano) on document benchmarks
(OmniParseBench, olmOCR-Bench, OmniDocBench, ParseBench-2): PDFs and scans, not UI screenshots.
"Every model under 1M parameters, 11.0M in all" is about the whole parser: layout, tables, math
and 26 scripts. So everything below was measured here.

## Set-up

- **Cube's path:** `cube_linux::ocr::recognize`, as the agent calls it: gray, invert if dark,
  Otsu, ×2 below 1200 px, then `tesseract --psm 11 tsv` (5.5.0, `eng`, 2019 model), words
  joined into phrases. Probe: `probes/ocr-bench` (Rust).
- **Myna:** the OCR core only, `Converter.ocr_segments`: line detector, refine net, recognizer.
  No layout, tables, math or orientation. Raw gray in. Words are joined with Cube's own phrase
  rule. Native C helpers built. ONNX Runtime 1.32, CPU. `myna_run.py`, warm process.
- **Myna min:** a folder with only `det.onnx`, `refine.onnx`, `rec_topk.onnx` (as `rec.onnx`) and
  `meta.json`, 4.3 MB: the Latin reader with no script routing, lexicon, handwriting reader or
  CJK/world-script experts.
- **Ground truth:** 24 seeded UI-like pages (settings, mail, article, table, chat, dialog ×
  light, dark, Breeze dark, sepia; 8 fonts at 11–15 px), from headless Chrome, with every word's
  box read from the DOM. Each page is captured three ways as 1440-wide JPEG q80, like Cube's
  frames:
  - **native:** 1440×848 at 1×.
  - **hidpi:** 1280 CSS px at 2×, scaled down.
  - **small:** 2560 at 1×, scaled down, like a 1440p display at 100%: text 6–8 px tall.

  A word counts as read when a mark whose box (padded by half a line) holds the word's centre
  contains the exact word. `labels` covers the UI vocabulary only (button and menu words).
  Precision is the share of output tokens that match a word there.
- Ryzen 7 5800X3D, one image at a time, nothing else running.

## Accuracy and time (72 images)

| | recall | labels | prec | native | hidpi | small | ms p50 | p90 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| tesseract (Cube, default threads) | 57.8% | 61.2% | 83.7% | 83.6% | 85.6% | 4.1% | 277 | 389 |
| tesseract, OMP_THREAD_LIMIT=1 | same | | | | | | 318 | 459 |
| tesseract on a ×2 bicubic image | 71.5% | 70.2% | 86.8% | 87.6% | 89.5% | 37.6% | 471 | 672 |
| Myna full, 1 thread | 93.9% | 96.1% | 93.0% | 95.8% | 95.9% | 89.9% | 290 | 408 |
| Myna full, 4 threads | same | | | | | | 162 | 246 |
| **Myna min, 1 thread** | 93.2% | 95.4% | 92.4% | 95.6% | 95.5% | 88.5% | 206 | 297 |
| **Myna min, 4 threads** | same | | | | | | 116 | 174 |

The native, hidpi and small columns are recall. Light and dark pages score about the same for
both engines (Myna 93/94, tesseract 59/57).

- On ordinary text, tesseract's misses are misreads: `cancel`, `Tatency`, `config.tomt`,
  `§19.99`, `rot`, `mast`. Myna min reads the same pages almost whole: one wrong token
  (`-/Downloads`) on the four pages checked by hand.
- **Small text is where Cube is broken today.** At 1440 px the image isn't doubled, and binarized
  6–8 px glyphs fall apart (4%). Doubling first only reaches 38%, and costs 1.7× the time.
- **Glued words:** Myna joined two words with no space 6 times in 12,656 tokens, mostly adjacent
  buttons (`RegionSign`, `ForwardRun`). Tesseract did it 25 times in 8,623 tokens (`orto`,
  `thisbe`).
- **Boxes:** Myna's word boxes start a few pixels into the first letter, so a mark sits about
  half a letter right. That is harmless for centre clicks.

## Real captures (the 50 saved looks, Chrome on a forum thread, 1440×848/777; not published)

No ground truth here. tesseract gives 155 tokens a look and Myna 274. Read side by side, Myna's
text is right where tesseract's is not ("beter", "War tran has sale" for "Sir, that
train has sailed"). Myna also reads the URL bar, the reply links and the small grey post
numbers. Time p50/p90: tesseract 463/563 ms, Myna full 1 thread 534/675, **min 1 thread 332/416,
min 4 threads 172/221**.

Both engines join a post's header (name, date and time, post number, reply links)
into one mark, because the gaps are word-sized. That is Cube's phrase rule, not Myna.

## Size

| | weights | runtime |
|---|---|---|
| tesseract | `eng.traineddata` 4.1 MB | libtesseract 3.4 MB + leptonica 2.9 MB (apt) |
| Myna min | 4.3 MB (det 0.29, refine 0.25, rec 3.9) | ONNX Runtime ~20 MB (apt `libonnxruntime1.23` on Ubuntu 26.04) |
| Myna full | 69 MB download, of which ~30 MB is OCR (routers, 7 readers, lexicons) | same |

"Smaller" holds for the network: 4.3 MB against tesseract's 4.1 MB, both tiny. It doesn't hold
for the install, because ONNX Runtime is larger than libtesseract. "Faster": min is 1.3–1.5×
faster on one thread, and 2.4–2.7× with 4 threads (tesseract barely uses more than one). It
loads in 0.1 s.

## What using it would take

- **Runtime:** the readers use `com.microsoft.Attention`, 4 nodes per reader, fused after export
  by a tool that isn't in the repository. That is an ONNX Runtime contrib op, so a pure-Rust
  runtime (tract) can't load the files as shipped. The options:
  - (a) The `ort` crate with `load-dynamic`: dlopen `libonnxruntime.so` at run time, as Cube
    already does with libpipewire. The system's ONNX Runtime 1.23.2 is installed here; not tried
    from Rust.
  - (b) Rewrite the 4 Attention nodes into standard ops (MatMul, Softmax and a mask) and try
    tract. The readers also use NonZero, ScatterND and TopK, which tract may or may not handle.
- **Code to port:** ONNX Runtime is 81% of Myna min's time. The Python around it is the page
  input scaling, the detector decode with its extra passes (large type, light on dark), the
  refine crops, the line crop (`strip_ink`), greedy CTC with character positions, word boxes and
  the dual-polarity re-read. It's about 800 executed lines in `detect.py`, `crop.py`,
  `recognize.py`, `refine.py` and `pipeline.py`, measured with coverage on the min path. Golden
  outputs from the Python run would check a Rust port.
- **Weights:** 4.3 MB, Apache-2.0. All training data is permissive (DATA.md: ODC-By,
  CDLA-Permissive, CC BY/BY-SA, CC0, MIT, public domain). Either download on first use to
  `~/.local/share/cube`, or ship them.
- **Only `eng` today:** tesseract runs with `-l eng`. Myna min is the Latin reader. The routed set
  (C, H and 4 world-script readers, +27 MB) would add 25 more scripts.
- **Windows** (Windows.Media.Ocr, weak on small text in lab 22) and **macOS** (Vision) were not
  measured.

## Not checked

- Whether the `ort` crate loads Ubuntu's ONNX Runtime, and on other distros.
- Memory use.
- Real KDE, GNOME or Hyprland captures beyond the saved Chrome looks.
- CJK or other scripts in UI.
- Time under load (OCR runs alongside the accessibility walk).

## Built (2026-12-19)

Tesseract is gone from the Linux crate. `cube_linux::ocr` runs Myna min, ported to Rust:

- `ocr/detect.rs`: detector input, decode (`detect.decode` + `native/detdec.c`), joins, the
  large-type and light-on-dark passes, gutter, aligned and channel cuts.
- `ocr/crop.rs`: OpenCV's fixed-point bilinear sampler and the ink map (`native/straighten.c`,
  OpenCV's saturated (0, 0) weight included), and cv2 area and linear resizing.
- `ocr/read.rs`: the refine net, batched reading, greedy CTC, the dual-polarity re-read, and
  word boxes.
- `ocr/model.rs`: ONNX Runtime through `ort` 2.0.0-rc.15 with `load-dynamic`, API 17 and up.
  It tries `ORT_DYLIB_PATH`, then `libonnxruntime.so(.1)`, then the newest
  `libonnxruntime.so.1.*` in the library folders (Ubuntu ships only versioned names). Ubuntu's
  1.23 prints about 630 "Schema error" lines while the first session loads, so stderr is sent to
  /dev/null for that call.
- **Weights:** fetched on first use from the pinned Hugging Face revision into
  `$XDG_DATA_HOME/cube/myna-1.0.0` (`CUBE_MYNA_MODELS` to override) and checked by SHA-256. A
  damaged file is fetched again. `cube setup` loads everything and reports "Text recognition ·
  Myna OCR 1.0.0 on <library>".

Two changes from the Python:

- **Word boxes follow the characters.** Python strips a line's text but not its positions, so
  such lines fall back to one box. Here the positions are stripped together with the text.
- **CTC lag.** The reader emits each character about 0.46 × the text height late, at every
  scale. That put word boxes 7.5 px right at 1440 px (Python too: centre +7.5 px; tesseract
  +0.1). Characters now move back 11 crop pixels. Box centres are +0.1 px at native, hidpi and
  small (702, 717 and 616 single-word marks).

Sessions run with 4 intra-op threads, no spinning and no memory arena. With the arena, peak RSS
over the 50 looks was 462 MB and stayed in Cube's process. Without it, 197 MB, at +17% time.

| through `cube_linux::ocr::recognize` | recall | labels | prec | small | set p50 / p90 | looks p50 / p90 |
|---|---:|---:|---:|---:|---:|---:|
| tesseract (before) | 57.8% | 61.2% | 83.7% | 4.1% | 277 / 389 | 463 / 563 |
| Python Myna min, 4 threads | 93.2% | 95.4% | 92.4% | 88.5% | 116 / 174 | 172 / 221 |
| **Rust port (shipped)** | 93.2% | 95.1% | 92.4% | 88.7% | 140 / 238 | 211 / 260 |

Port against Python on the looks: text similarity 0.984 on average. The lowest, 0.877, comes
from tab-bar icon noise. The first call on a machine without the weights takes 3.9 s (download
and load), and 1 s once they are on disk. Failures checked: no runtime (install hint), a fresh
folder, one damaged file, and a PNG ("not a JPEG").

Still open: a live run on KDE/GNOME/Hyprland captures, other distros' ONNX Runtime packages, and
`cube setup` run end to end (its OCR row calls `ocr::prepare`, the same load path).

## macOS, and tightening (2026-12-19)

The OCR module builds and runs unchanged on macOS (Apple M4, 4 P + 6 E cores), with ONNX Runtime
1.32.0's dylib from the PyPI wheel through `ORT_DYLIB_PATH`; Homebrew also has 1.32.0. Only the
library search in `model.rs` is Linux-only (`.so` names and folders). The same 72 pages, rendered
here by macOS Chrome (other fonts), through `cube_mac::ocr::recognize` (Vision, accurate, no
language correction) and the Myna port:

| | recall | labels | prec | native | hidpi | small | ms p50 | p90 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Vision | 70.6% | 68.1% | 88.6% | 89.0% | 95.1% | 27.7% | 59 | 75 |
| Myna port, 4 threads | 94.2% | 95.5% | 89.7% | 96.3% | 96.3% | 90.0% | 109 | 153 |

On a Retina capture (hidpi) the two are close and Vision is twice as fast. At 1× (an external
1440p monitor at 100%) Vision falls apart (on one settings page: 4 garbled marks for 73 read).

Runtime settings, measured here (median of 144 reads):

- **Threads:** 1: 201 ms, 2: 135, 3: 121, 4: 109, 6: 107, 8: 105 at +28% CPU. 4 stays.
- **Arena:** no faster on macOS (108 against 109 ms), unlike Linux's 17%. Reader batches of 4 to
  32 lines: within 6 ms of 8. Both stay.
- **Memory:** peak 440 MB. Freed large blocks stay in the process (macOS malloc's "Malloc Large
  (empty)", 183 MB of a 315 MB footprint after the run) until memory pressure.

Where a read's 110 ms went: nets 91 ms (reader 44, detector 41, refine 5), detector input 7.4,
JPEG 4.3, the page background histogram 2 × 2 ms (built by both cut passes), line decode 2.6, crops
2.2. Changed:

- JPEG decoded by zune-jpeg (RGB, then the same BT.601 gray): 1.1 ms. It differs from
  jpeg-decoder's pixels by at most one level. Decoding only the luma plane (cv2's grayscale path)
  takes 0.6 ms but differs by up to 11 levels at coloured edges.
- Detector input resized row by row from the page's bytes into the padded tensor: no whole-page
  float copies. The background histogram is built once, into four tables. Logits under −1 skip
  `exp` (sigmoid(−1) = 0.27 is below both thresholds). These three give identical marks on all 72
  pages.
- A failed load (no runtime, weights unreachable) is reported again for 5 minutes instead of
  retried on every look, where a hanging download could hold each look for 2 minutes.
  `ocr::prepare` (cube setup) always tries again.

Result: p50 109 → 100 ms, p90 154 → 144, CPU −3%. 11,756 of 12,485 words read against 11,761
before. A one-level change in the input moves a few words either way (luma decode: 11,750).

### Built for macOS

Myna replaces Vision on macOS too. The port moved from `cube-linux/src/ocr` to its own crate,
`crates/cube-ocr`, which both platforms re-export as `ocr`; `objc2-vision` is gone. Windows keeps
Windows.Media.Ocr.

- **Runtime:** on Apple Silicon, `ort`'s `download-binaries` links pyke's static ONNX Runtime 1.31
  (CoreML build) into `cube`: fetched once at build time, nothing installed on the Mac. The
  binary grows from 6.6 MB to 34 MB. Intel Macs have no static build and load
  `libonnxruntime.dylib` at run time (Homebrew), like Linux.
- **Same results:** marks identical to the 1.32 dylib on all 72 pages; p50/p90 100/142 ms.
- **Weights:** `~/Library/Application Support/Cube/myna-1.0.0`, beside Cube's settings. The first
  look on a new Mac downloads them: `cube ocr` took 3.7 s, then 175 ms with load.
- **Weights source:** Cube now fetches from its own copy, huggingface.co/chartreuse-verte/myna-ocr-min
  at `a617ff8`: the four files unmodified from greasebird/myna-ocr@cb972d4, with its LICENSE, NOTICE and
  DATA.md. Same SHA-256 pins.
- **Memory:** `malloc_zone_pressure_relief` after each read frees nothing (0 MB). What stays cached
  after a run varied from 38 to 243 MB between runs. Left alone.

