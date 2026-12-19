Lab 34: Myna OCR against Cube's tesseract path. Not product code.

    python3 gen_pages.py pages                      # 24 UI-like pages, seeded
    python3 render.py pages set                     # headless Chrome -> 72 JPEGs (q80, 1440 wide) + word boxes
    cargo build --release && target/release/ocr-bench set/*.jpg > tess.jsonl
    pip install myna-ocr huggingface_hub && hf download greasebird/myna-ocr --local-dir models/
    python3 myna_run.py models 1 set/*.jpg > myna.jsonl
    python3 score.py set tess.jsonl myna.jsonl

A minimal model folder (det.onnx, refine.onnx, meta.json and rec_topk.onnx saved as rec.onnx) runs
the unrouted Latin reader with no lexicon.
