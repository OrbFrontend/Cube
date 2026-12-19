"""Lab 34 probe: render each page with headless Chrome into a 1440-wide JPEG (q80, like Cube's capture) plus gt JSON in that JPEG's pixels.
Three cases: native (1440x848 @1x), small (2560x1508 @1x scaled down: a 1x 1440p display), hidpi (1280x754 @2x scaled down)."""
import glob, json, os, re, shutil, subprocess, sys, html, tempfile
from PIL import Image

SRC, OUT = sys.argv[1], sys.argv[2]
os.makedirs(OUT, exist_ok=True)
CASES = {"native": (1440, 848, 1), "small": (2560, 1508, 1), "hidpi": (1280, 754, 2)}
MAC_CHROME = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
CHROME = [shutil.which("google-chrome") or MAC_CHROME, "--headless=new", "--disable-gpu", "--hide-scrollbars", "--no-first-run", "--no-default-browser-check",
          "--user-data-dir=" + tempfile.mkdtemp(prefix="ocr-bench-chrome-"), "--run-all-compositor-stages-before-draw",
          "--virtual-time-budget=2000"]

for f in sorted(glob.glob(f"{SRC}/*.html")):
    name = os.path.basename(f)[:-5]
    for case, (w, h, dpr) in CASES.items():
        args = CHROME + [f"--window-size={w},{h}", f"--force-device-scale-factor={dpr}"]
        png = f"{OUT}/{name}_{case}.png"
        subprocess.run(args + [f"--screenshot={png}", "file://" + os.path.abspath(f)], check=True, capture_output=True)
        dom = subprocess.run(args + ["--dump-dom", "file://" + os.path.abspath(f)], check=True, capture_output=True, text=True).stdout
        m = re.search(r'<script type="application/json" id="gt">(.*?)</script>', dom, re.S)
        gt = json.loads(html.unescape(m.group(1)))
        im = Image.open(png).convert("RGB")
        # CSS px -> device px -> 1440-wide capture
        s = dpr * 1440 / im.width
        assert abs(im.width - gt["w"] * dpr) < 2, (name, case, im.size, gt["w"])
        if im.width != 1440:
            im = im.resize((1440, round(im.height * 1440 / im.width)), Image.BILINEAR)
        im.save(f"{OUT}/{name}_{case}.jpg", quality=80)
        os.remove(png)
        words = [dict(wd, x=wd["x"] * s, y=wd["y"] * s, w=wd["w"] * s, h=wd["h"] * s) for wd in gt["words"]]
        json.dump({"w": im.width, "h": im.height, "words": words}, open(f"{OUT}/{name}_{case}.json", "w"))
    print(name, flush=True)
