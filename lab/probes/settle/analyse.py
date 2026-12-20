"""Lab 52: replay look-timing policies on frame timelines from capture.mjs.

usage: python3 -I analyse.py RUNS_DIR
Change between two frames: share of pixels whose RGB Manhattan distance is
over 48 (cube-frame's rule). A look counts as incomplete when it differs from
the run's last frame (~6 s after the input) by more than 1%.
"""
import json, os, sys, statistics
from PIL import Image, ImageChops, ImageMath

CHANGED = float(os.environ.get("STILL", "0.002"))  # still/changed threshold (ambient: 0.002)
_cache = {}

def img(path):
    if path not in _cache:
        _cache[path] = Image.open(path).convert('RGB')
    return _cache[path]

def diff(a, b):
    d = ImageChops.difference(img(a), img(b))
    r, g, bl = d.split()
    m = ImageMath.lambda_eval(lambda e: e['convert'](((e['r'] + e['g'] + e['b']) > 48) * 255, 'L'), r=r, g=g, b=bl)
    w, h = m.size
    return m.histogram()[255] / (w * h)

def run(dirpath):
    ix = json.load(open(os.path.join(dirpath, 'index.json')))
    fr = [dict(f, path=os.path.join(dirpath, f['f'])) for f in ix['frames']]
    # Thin to a slower capture cadence (CADENCE ms, e.g. 130 for macOS SCK).
    gap = float(os.environ.get('CADENCE', '0'))
    if gap:
        kept = []
        for f in fr:
            if not kept or f['start'] >= kept[-1]['start'] + gap:
                kept.append(f)
        fr = kept
    before = os.path.join(dirpath, 'before.png')
    key = ix['kind'] == 'key'
    final = fr[-1]['path']
    # consecutive change
    for i, f in enumerate(fr):
        f['step'] = diff(fr[i - 1]['path'], f['path']) if i else diff(before, f['path'])
        f['inc'] = diff(f['path'], final)
        f['vs_before'] = diff(before, f['path'])

    def cap(t):
        for i, f in enumerate(fr):
            if f['start'] >= t:
                return i
        return len(fr) - 1

    # Today: observe at 350 (click) / 180 (key); no change -> again at 650.
    floor = 0.0003 if key else 0.003
    i0 = cap(180 if key else 350)
    if fr[i0]['vs_before'] <= floor:
        i0 = cap(650)
    looks = {'today': (i0, False)}
    looks['wait1'] = (cap(fr[i0]['end'] + 1000), False)

    def settle(i, hold):
        t_from = fr[i]['end']
        still_since = None
        for j in range(i + 1, len(fr)):
            if fr[j]['step'] <= CHANGED:
                if still_since is None:
                    still_since = fr[j - 1]['end']
                if fr[j]['end'] - still_since >= hold:
                    return j, False
            else:
                still_since = None
            if fr[j]['end'] - t_from >= 1500:
                return j, True
        return len(fr) - 1, True

    looks['settle2'] = settle(i0, 0)
    moved = fr[i0]['vs_before'] > CHANGED
    looks['hold300'] = settle(i0, 300 if moved else 0)
    # wait 1 under the proposal: waits, then the same settle check.
    j = cap(fr[i0]['end'] + 1000)
    looks['wait1+settle'] = settle(j, 0)

    # Last change over the threshold, and still stretches before it.
    last = max((f['end'] for f in fr if f['step'] > CHANGED), default=0)
    first = min((f['end'] for f in fr if f['step'] > CHANGED), default=None)
    late_anim = any(f['step'] > CHANGED for f in fr if f['start'] > 4000)
    pauses = []  # still stretches between the first and last change
    s = None
    for k, f in enumerate(fr):
        if k and f['step'] <= CHANGED and first is not None and f['end'] > first and f['end'] < last:
            s = s if s is not None else fr[k - 1]['end']
        else:
            if s is not None:
                pauses.append(fr[k - 1]['end'] - s)
            s = None
    out = {n: dict(t=fr[i]['end'], inc=fr[i]['inc'], capped=c) for n, (i, c) in looks.items()}
    return dict(run=os.path.basename(dirpath), kind=ix['kind'], last=last, first=first, late_anim=late_anim,
                pauses=pauses, unchanged650=fr[cap(650)]['vs_before'] <= floor and fr[-1]['vs_before'] > 0.01,
                cadence=statistics.median(f['end'] - f['start'] for f in fr), looks=out)

def main(root):
    rs = []
    noop = []
    for d in sorted(os.listdir(root)):
        p = os.path.join(root, d)
        if os.path.exists(os.path.join(p, 'index.json')):
            r = run(p)
            _cache.clear()
            # The input did nothing visible in 6 s: not a load to time.
            (noop if r['first'] is None else rs).append(r)
    json.dump(rs, open(os.path.join(root, 'analysis.json'), 'w'), indent=1)
    print(f"left out, no visible change in 6 s: {sorted(set(r['run'].rsplit('-', 1)[0] for r in noop))}")
    print(f"runs {len(rs)}; capture cadence median {statistics.median(r['cadence'] for r in rs):.0f} ms")
    print("\nper run: last change ms | pauses >=110ms before it | unchanged at 650 | late animation")
    for r in rs:
        print(f"  {r['run']:22} {r['last']:5.0f}  {[round(p) for p in r['pauses']]}  {'UNCHANGED650' if r['unchanged650'] else ''} {'ANIM' if r['late_anim'] else ''}")
    print("\npolicy        look ms p50/p90   incomplete(>1%)  (>5%)  capped")
    for n in ['today', 'wait1', 'settle2', 'hold300', 'wait1+settle']:
        ts = sorted(r['looks'][n]['t'] for r in rs)
        inc1 = sum(r['looks'][n]['inc'] > 0.01 for r in rs)
        inc5 = sum(r['looks'][n]['inc'] > 0.05 for r in rs)
        capped = sum(r['looks'][n]['capped'] for r in rs)
        print(f"  {n:12} {statistics.median(ts):6.0f} / {ts[int(len(ts)*0.9)]:5.0f}     {inc1:3}/{len(rs)}         {inc5:3}    {capped}")
    for n in ['today', 'settle2', 'hold300']:
        print(f"  incomplete under {n}: {[r['run'] for r in rs if r['looks'][n]['inc'] > 0.01]}")
    still = [r for r in rs if not r['late_anim']]
    print(f"\nwithout late animation ({len(still)} runs):")
    for n in ['today', 'wait1', 'settle2', 'hold300', 'wait1+settle']:
        ts = sorted(r['looks'][n]['t'] for r in still)
        print(f"  {n:12} p50 {statistics.median(ts):5.0f}  incomplete {sum(r['looks'][n]['inc'] > 0.01 for r in still)}/{len(still)}")

main(sys.argv[1])
