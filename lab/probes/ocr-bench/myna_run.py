"""Lab 34 probe: Myna OCR's text core (line detector + refine + routed recognizer, Converter.ocr_segments) over image files,
words joined into phrases with Cube's own rule (cube-linux ocr.rs `phrases`). Same JSON lines as the Rust probe.
  python myna_run.py MODELS THREADS IMG...      (needs `pip install myna-ocr`)
Layout, tables, math and orientation are not run: Cube only needs words and boxes."""
import json, sys, time
import cv2, numpy as np

t0 = time.perf_counter()
from myna_ocr import Converter
models, threads, files = sys.argv[1], int(sys.argv[2]), sys.argv[3:]
conv = Converter(models, threads=threads)
print(json.dumps({"load_ms": 1000 * (time.perf_counter() - t0)}), file=sys.stderr, flush=True)


def phrases(words, pw, ph):
    """words: [(line, x0, y0, x1, y1, conf, text)] in reading order within each line; Cube's split at gaps > 1.2 line heights."""
    out, i = [], 0
    while i < len(words):
        j = i + 1
        while j < len(words) and words[j][0] == words[i][0]:
            p, q = words[j - 1], words[j]
            if q[1] - p[3] > max(p[4] - p[2], q[4] - q[2], 8.0) * 1.2:
                break
            j += 1
        ws = words[i:j]
        x0, y0 = min(w[1] for w in ws), min(w[2] for w in ws)
        x1, y1 = max(w[3] for w in ws), max(w[4] for w in ws)
        out.append({"text": " ".join(w[6] for w in ws), "x": x0 / pw * 1000, "y": y0 / ph * 1000,
                    "w": (x1 - x0) / pw * 1000, "h": (y1 - y0) / ph * 1000, "confidence": sum(w[5] for w in ws) / len(ws)})
        i = j
    out.sort(key=lambda a: (int(a["y"] / 12), int(a["x"])))
    return out


for k, f in enumerate([files[0]] + files):   # the first file twice: warm-up, not reported
    data = open(f, "rb").read()
    t = time.perf_counter()
    gray = cv2.imdecode(np.frombuffer(data, np.uint8), cv2.IMREAD_GRAYSCALE)
    segs = conv.ocr_segments(gray)
    words = []
    for n, sg in enumerate(segs):
        for box, text in sorted(sg.words, key=lambda w: w[0][0]):
            if text.strip():
                words.append((n, float(box[0]), float(box[1]), float(box[2]), float(box[3]), float(sg.conf), text.strip()))
    marks = phrases(words, gray.shape[1], gray.shape[0])
    ms = 1000 * (time.perf_counter() - t)
    if k:
        print(json.dumps({"file": f, "ms": ms, "marks": marks}), flush=True)
