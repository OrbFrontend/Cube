"""Lab 34 probe: generate UI-like HTML pages with seeded random text; each page writes its own word boxes into the DOM
(a <script type=application/json id=gt>) so `chrome --dump-dom` gives the ground truth for the screenshot."""
import json, random, sys, os

OUT = sys.argv[1]
os.makedirs(OUT, exist_ok=True)

UI = ("File Edit View Go Run Terminal Help Settings Preferences Save Cancel Apply OK Close Open New Delete Rename Copy Paste "
      "Undo Redo Search Find Replace Export Import Share Print Account Profile Logout Sign Notifications Privacy Security "
      "Display Sound Network Bluetooth Keyboard Mouse Power Battery Storage Updates Downloads Documents Pictures Music Videos "
      "Desktop Home Trash Recent Starred Inbox Sent Drafts Archive Spam Reply Forward Compose Attach Send Refresh Back Next "
      "Previous Finish Install Uninstall Enable Disable Advanced General Appearance Theme Language Region Format Window Tools "
      "Extensions Bookmarks History Library Project Branch Commit Push Pull Merge Debug Console Output Problems Explorer "
      "Outline Timeline Source Control Filter Sort Group Columns Rows Insert Table Chart Image Link Bold Italic Underline").split()
WORDS = ("the of and to in is that for it as was with be by on not he this are or his from at which but have an they you "
         "were her she there can all their has been if more when will would who so no about time people could some them "
         "other than then now only its over also new after use two how our work first well way even because any these give "
         "most model server local quantized context tokens benchmark release weights latency memory thread update").split()


def rword(r):
    k = r.random()
    if k < 0.08:
        return str(r.randint(1, 99999))
    if k < 0.11:
        return f"{r.randint(1,12)}:{r.randint(0,59):02d}"
    if k < 0.13:
        return r.choice(["v1.2.3", "config.toml", "main.rs", "README.md", "user@example.com", "~/Downloads", "#4512", "$19.99", "85%"])
    return r.choice(WORDS)


def sent(r, a, b):
    s = " ".join(rword(r) for _ in range(r.randint(a, b)))
    return s[0].upper() + s[1:]


def label(r, n=(1, 2)):
    return " ".join(r.sample(UI, r.randint(*n)))


THEMES = {
    "light": dict(bg="#ffffff", panel="#f3f3f3", fg="#1f1f1f", dim="#6b6b6b", acc="#0a64d8", btn="#e9e9e9", accfg="#ffffff", line="#d0d0d0"),
    "dark": dict(bg="#1e1e1e", panel="#252526", fg="#d4d4d4", dim="#8a8a8a", acc="#3794ff", btn="#3a3d41", accfg="#ffffff", line="#3c3c3c"),
    "breeze_dark": dict(bg="#232629", panel="#2a2e32", fg="#fcfcfc", dim="#a1a9b1", acc="#3daee9", btn="#31363b", accfg="#000000", line="#45494e"),
    "sepia": dict(bg="#f6f0e4", panel="#ebe2cf", fg="#3b2f22", dim="#7c6a55", acc="#9a4a1a", btn="#e1d5bb", accfg="#ffffff", line="#c9b99a"),
}
FONTS = ["DejaVu Sans", "Noto Sans", "Ubuntu", "Liberation Sans", "Cantarell", "Noto Serif", "DejaVu Sans Mono", "Inter"]


def page(r, kind, t, font, size):
    c = THEMES[t]
    css = f"""
*{{box-sizing:border-box}} body{{margin:0;background:{c['bg']};color:{c['fg']};font-family:'{font}',sans-serif;font-size:{size}px;overflow:hidden}}
.bar{{display:flex;gap:{r.randint(6,16)}px;padding:4px 8px;background:{c['panel']};border-bottom:1px solid {c['line']}}}
.btn{{background:{c['btn']};border:1px solid {c['line']};border-radius:4px;padding:3px 9px}}
.pri{{background:{c['acc']};color:{c['accfg']};border-radius:4px;padding:3px 9px}}
.dim{{color:{c['dim']}}} .side{{width:{r.randint(180,260)}px;background:{c['panel']};padding:8px;border-right:1px solid {c['line']}}}
.row{{padding:{r.randint(2,6)}px 8px;border-bottom:1px solid {c['line']};display:flex;gap:14px}}
.main{{flex:1;padding:12px}} .wrap{{display:flex;height:100vh}} h1{{font-size:{int(size*1.6)}px;margin:4px 0}} h2{{font-size:{int(size*1.25)}px;margin:4px 0}}
table{{border-collapse:collapse}} td,th{{border:1px solid {c['line']};padding:2px 6px;text-align:left}} .tag{{font-size:{max(9,size-2)}px}}
input{{font:inherit;color:{c['fg']};background:{c['bg']};border:1px solid {c['line']};padding:2px 6px}}
"""
    menu = '<div class="bar">' + "".join(f"<span>{w}</span>" for w in r.sample(UI, r.randint(5, 9))) + "</div>"
    tools = '<div class="bar">' + "".join(f'<span class="btn">{label(r)}</span>' for _ in range(r.randint(4, 10))) + "</div>"
    side = '<div class="side">' + "".join(f'<div style="padding:3px 0">{label(r)}</div>' for _ in range(r.randint(10, 22))) + "</div>"
    if kind == "settings":
        rows = "".join(f'<div class="row"><span style="width:220px">{label(r)}</span><span class="dim">{sent(r,2,7)}</span>'
                       f'<input value="{rword(r)}"></div>' for _ in range(r.randint(10, 18)))
        body = f'{menu}<div class="wrap">{side}<div class="main"><h1>{label(r)}</h1>{rows}<p><span class="btn">Cancel</span> <span class="pri">{label(r,(1,1))}</span></p></div></div>'
    elif kind == "mail":
        rows = "".join(f'<div class="row"><b style="width:160px">{sent(r,1,2)}</b><span>{sent(r,3,8)}</span><span class="dim">{sent(r,3,9)}</span>'
                       f'<span class="dim tag" style="margin-left:auto">{rword(r)}</span></div>' for _ in range(r.randint(14, 26)))
        body = f'{menu}{tools}<div class="wrap">{side}<div class="main" style="padding:0">{rows}</div></div>'
    elif kind == "article":
        paras = "".join(f"<p>{sent(r,25,60)}.</p>" for _ in range(r.randint(3, 6)))
        body = f'{tools}<div class="main" style="max-width:{r.randint(700,1100)}px;margin:auto"><h1>{sent(r,3,7)}</h1><p class="dim">{sent(r,4,9)}</p>{paras}</div>'
    elif kind == "table":
        cols = r.randint(4, 8)
        head = "<tr>" + "".join(f"<th>{label(r,(1,1))}</th>" for _ in range(cols)) + "</tr>"
        rows = "".join("<tr>" + "".join(f"<td>{rword(r)}</td>" for _ in range(cols)) + "</tr>" for _ in range(r.randint(12, 24)))
        body = f'{menu}{tools}<div class="main"><h2>{sent(r,2,4)}</h2><table>{head}{rows}</table></div>'
    elif kind == "chat":
        msgs = "".join(f'<div style="margin:10px 0;{"text-align:right" if i%2 else ""}"><div class="dim tag">{sent(r,1,2)} · {rword(r)}</div>'
                       f'<div style="display:inline-block;max-width:60%;padding:6px 10px;border-radius:8px;background:{c["acc"] if i%2 else c["panel"]};'
                       f'color:{c["accfg"] if i%2 else c["fg"]}">{sent(r,4,30)}</div></div>' for i in range(r.randint(6, 12)))
        body = f'<div class="wrap">{side}<div class="main">{msgs}<div class="bar"><input style="flex:1" value="{sent(r,2,5)}"><span class="pri">Send</span></div></div></div>'
    else:  # dialog over a dim page
        body = (f'{menu}<div class="main dim">{"".join(f"<p>{sent(r,10,25)}</p>" for _ in range(4))}</div>'
                f'<div style="position:absolute;left:30%;top:22%;width:40%;background:{c["panel"]};border:1px solid {c["line"]};padding:16px;box-shadow:0 4px 30px #0008">'
                f'<h2>{sent(r,2,5)}?</h2><p>{sent(r,12,30)}.</p><label><input type="checkbox"> {sent(r,3,6)}</label>'
                f'<p style="text-align:right"><span class="btn">{label(r,(1,1))}</span> <span class="btn">Cancel</span> <span class="pri">{label(r,(1,1))}</span></p></div>')
    js = r"""
<script>
addEventListener('load', () => {
  const out = [];
  const tw = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  let n;
  while ((n = tw.nextNode())) {
    const re = /\S+/g; let m;
    while ((m = re.exec(n.data))) {
      const rg = document.createRange(); rg.setStart(n, m.index); rg.setEnd(n, m.index + m[0].length);
      const rs = rg.getClientRects(); if (!rs.length) continue;
      const b = rs[0]; if (b.width < 1 || b.bottom < 0 || b.top > innerHeight || b.right < 0 || b.left > innerWidth) continue;
      out.push({t: m[0], x: b.left, y: b.top, w: b.width, h: b.height});
    }
  }
  // input values are text too
  for (const i of document.querySelectorAll('input:not([type=checkbox])')) {
    const b = i.getBoundingClientRect(); if (b.top > innerHeight) continue;
    out.push({t: i.value, x: b.left, y: b.top, w: b.width, h: b.height, input: true});
  }
  const s = document.createElement('script'); s.type = 'application/json'; s.id = 'gt';
  s.textContent = JSON.stringify({w: innerWidth, h: innerHeight, words: out}); document.body.appendChild(s);
});
</script>"""
    return f"<!DOCTYPE html><html><head><meta charset=utf-8><style>{css}</style></head><body>{body}{js}</body></html>"


r = random.Random(7)
kinds = ["settings", "mail", "article", "table", "chat", "dialog"]
i = 0
for kind in kinds:
    for t in THEMES:
        font = r.choice(FONTS)
        size = r.choice([11, 12, 13, 13, 14, 15])
        open(f"{OUT}/p{i:02d}_{kind}_{t}.html", "w").write(page(r, kind, t, font, size))
        i += 1
print(i, "pages")
