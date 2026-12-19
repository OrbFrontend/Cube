"""Lab 34 probe: score OCR JSON lines (ocr-bench / myna_run.py output) against the rendered pages' word boxes.
  python score.py SETDIR RUN.jsonl...
A ground-truth word counts as read when a mark whose box (padded by half a line) holds the word's centre has that word
among its tokens (exact text after trimming edge punctuation; `ci`: ignoring case). Precision: read tokens / all tokens."""
import json, re, sys, os, statistics as st
sys.path.insert(0, os.path.dirname(__file__))
UI = set(open(os.path.join(os.path.dirname(__file__), "ui_words.txt")).read().split())


def norm(t, ci=False):
    t = re.sub(r"^[^\w#$~]+|[^\w%]+$", "", t)
    return t.lower() if ci else t


def score(gt, marks, ci):
    W, H = gt["w"], gt["h"]
    ms = []
    for m in marks:
        toks = [norm(t, ci) for t in m["text"].split()]
        toks = [t for t in toks if t]
        x, y, w, h = m["x"] * W / 1000, m["y"] * H / 1000, m["w"] * W / 1000, m["h"] * H / 1000
        ms.append([x, y, x + w, y + h, toks, [False] * len(toks)])
    hit = ui_hit = ui_n = n = 0
    for g in gt["words"]:
        if g.get("input"):
            continue
        t = norm(g["t"], ci)
        if not t:
            continue
        n += 1
        is_ui = g["t"] in UI
        ui_n += is_ui
        cx, cy, pad = g["x"] + g["w"] / 2, g["y"] + g["h"] / 2, g["h"] / 2
        for m in ms:
            if m[0] - pad <= cx <= m[2] + pad and m[1] - pad <= cy <= m[3] + pad:
                k = next((i for i, (tk, used) in enumerate(zip(m[4], m[5])) if tk == t and not used), None)
                if k is not None:
                    m[5][k] = True
                    hit += 1
                    ui_hit += is_ui
                    break
    toks = sum(len(m[4]) for m in ms)
    used = sum(sum(m[5]) for m in ms)
    return n, hit, ui_n, ui_hit, toks, used


def main():
    setdir, runs = sys.argv[1], sys.argv[2:]
    for run in runs:
        rows = [json.loads(l) for l in open(run) if l.startswith('{"file"')]
        by_case = {}
        for r in rows:
            base = os.path.basename(r["file"])[:-4]
            gt = json.load(open(os.path.join(setdir, base + ".json")))
            case = base.rsplit("_", 1)[1]
            theme = "dark" if "dark" in base else "light"
            for key in ("all", case, theme):
                a = by_case.setdefault(key, {"ms": [], "s": [0] * 6, "ci": [0] * 6})
                a["ms"].append(r["ms"])
                a["s"] = [p + q for p, q in zip(a["s"], score(gt, r["marks"], False))]
                a["ci"] = [p + q for p, q in zip(a["ci"], score(gt, r["marks"], True))]
        print(f"\n{os.path.basename(run)}")
        print(f"  {'subset':8} {'imgs':>4} {'recall':>7} {'ci':>6} {'labels':>7} {'prec':>6} {'ms p50':>7} {'mean':>6} {'p90':>6}")
        for key in ("all", "native", "hidpi", "small", "light", "dark"):
            if key not in by_case:
                continue
            a = by_case[key]
            n, hit, ui_n, ui_hit, toks, used = a["s"]
            ms = sorted(a["ms"])
            print(f"  {key:8} {len(ms):4} {hit/n:7.1%} {a['ci'][1]/n:6.1%} {ui_hit/max(ui_n,1):7.1%} {used/max(toks,1):6.1%} "
                  f"{st.median(ms):7.0f} {st.mean(ms):6.0f} {ms[int(len(ms)*0.9)]:6.0f}")


main()
