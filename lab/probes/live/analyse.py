"""Lab 55: score the "moving anyway" rule on capture.mjs runs.

usage: python3 -I analyse.py RUNS_DIR
A pixel changed when its RGB Manhattan distance is over 48 (cube-frame's
`changed`). Today's checks, ported:
  step-1 recheck (task mode): diff_near(S, P, a) > 2%, square of half-side long/12
  later-step guard (462c25b): changed_around(S, N, b, long/6).whole > 15%
Proposed: before refusing, leave out "live" blocks (16 px, grown by one block):
blocks that changed in two separate no-input intervals, so they move by
themselves. A one-off change (a dialog while the model thinks, a page that
starts loading after step 1) is in only one interval and still counts.
"""
import json, os, sys
from PIL import Image, ImageChops, ImageFilter, ImageMath

BLOCK = 16
_img = {}

def img(path):
    if path not in _img:
        _img[path] = Image.open(path).convert('RGB')
    return _img[path]

LIVE = int(os.environ.get('LIVE', '48'))  # per-pixel distance for the liveness samples

def changed(a, b, t=48):
    """L mask: 255 where the pixel's RGB distance is over t."""
    r, g, bl = ImageChops.difference(a, b).split()
    s = ImageMath.lambda_eval(lambda e: (e['r'] + e['g'] + e['b']) > e['t'], r=r, g=g, b=bl, t=t)
    return s.convert('L').point(lambda v: 255 if v else 0)

def blocks(mask):
    """Blocks with any change, grown by one block, back at full size."""
    w, h = mask.size
    small = mask.resize((-(-w // BLOCK), -(-h // BLOCK)), Image.BOX, reducing_gap=None).point(lambda v: 255 if v else 0)
    return small.filter(ImageFilter.MaxFilter(3)).resize((w, h), Image.NEAREST)

def both(a, b):
    return ImageChops.multiply(a, b)  # AND of 0/255 masks

def minus(a, live):
    return ImageChops.subtract(a, live)

def count(mask, box):
    return mask.crop(box).histogram()[255]

def around(mask, pt, r):
    """(share inside the frame, share of the whole square)."""
    w, h = mask.size
    cx, cy = int(pt[0]), int(pt[1])
    x0, x1, y0, y1 = max(cx - r, 0), min(cx + r, w), max(cy - r, 0), min(cy + r, h)
    if x1 <= x0 or y1 <= y0:
        return 0.0, 0.0
    n = count(mask, (x0, y0, x1, y1))
    return n / ((x1 - x0) * (y1 - y0)), n / (4 * r * r)

def share(mask):
    return mask.histogram()[255] / (mask.size[0] * mask.size[1])

def run(d):
    meta = json.load(open(os.path.join(d, 'meta.json')))
    f = {k: img(os.path.join(d, f'{k}.png')) for k in ('L0', 'S', 'P', 'P2', 'N', 'N2')}
    w, h = f['S'].size
    near_r, guard_r = max(max(w, h) // 12, 24), max(max(w, h) // 6, 64)
    sp, sn = changed(f['S'], f['P']), changed(f['S'], f['N'])
    look, think, pre, after = (changed(f[a], f[b], LIVE) for a, b in (('L0', 'S'), ('S', 'P'), ('P', 'P2'), ('N', 'N2')))
    B = {k: blocks(m) for k, m in (('look', look), ('think', think), ('pre', pre), ('after', after))}
    out = {'scene': meta['scene'], 'settles': share(look) <= 0.002, 'stale': share(sp) > 0.25}
    # Step 1 (task mode, coordinates): only when it is a pointer step.
    if meta['step'] == 'click':
        out['s1'] = around(sp, meta['a'], near_r)[0]
        out['s1_new'] = around(minus(sp, both(B['look'], B['pre'])), meta['a'], near_r)[0]
    # Step 2 guard.
    out['g'] = around(sn, meta['b'], guard_r)[1]
    variants = {
        'V1 think∩after': both(B['think'], B['after']),
        'V2 look∩after': both(B['look'], B['after']),
        'V3 after only': B['after'],
        'V4 pre∩after': both(B['pre'], B['after']),
    }
    out['v'] = {k: around(minus(sn, live), meta['b'], guard_r)[1] for k, live in variants.items()}
    return out

def main():
    root = sys.argv[1]
    rows = [run(os.path.join(root, d)) for d in sorted(os.listdir(root)) if os.path.isdir(os.path.join(root, d))]
    scenes = list(dict.fromkeys(r['scene'] for r in rows))
    vs = list(rows[0]['v'])
    pct = lambda xs: '–'.join(sorted({f'{x * 100:.0f}' for x in (min(xs), max(xs))}, key=float)) + '%'
    print('| scene | look settles | ambient stale | step 1 near: now → look∩pre left out | step 2 guard: now | ' + ' | '.join(vs) + ' |')
    print('|' + '---|' * (5 + len(vs)))
    for s in scenes:
        rs = [r for r in rows if r['scene'] == s]
        n = len(rs)
        s1 = f"{pct([r['s1'] for r in rs])} → {pct([r['s1_new'] for r in rs])} (skip {sum(r['s1'] > 0.02 for r in rs)}→{sum(r['s1_new'] > 0.02 for r in rs)}/{n})" if 's1' in rs[0] else '(key step)'
        g = f"{pct([r['g'] for r in rs])} (refuse {sum(r['g'] > 0.15 for r in rs)}/{n})"
        v = [f"{pct([r['v'][k] for r in rs])} ({sum(r['v'][k] > 0.15 for r in rs)}/{n})" for k in vs]
        print(f"| {s} | {sum(r['settles'] for r in rs)}/{n} | {sum(r['stale'] for r in rs)}/{n} | {s1} | {g} | " + ' | '.join(v) + ' |')

main()
