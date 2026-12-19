import json, os, sys, base64, re, urllib.request, concurrent.futures as cf
KEY = os.environ["OPENROUTER_API_KEY"]; MODEL = "deepseek/deepseek-v4.1-flash-1214"
def call(content, tool):
    body = {"model": MODEL, "temperature": 0.2, "tool_choice": "required", "tools": [tool],
            "messages": [{"role": "user", "content": content}]}
    req = urllib.request.Request("https://openrouter.ai/api/v1/chat/completions", json.dumps(body).encode(),
        {"Authorization": "Bearer " + KEY, "Content-Type": "application/json"})
    r = json.load(urllib.request.urlopen(req, timeout=90))
    return json.loads(r["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"])
def norm(t): return re.sub(r"[^A-Za-z ?']", "", t).strip().upper()
def case(d):
    img = "data:image/jpeg;base64," + base64.b64encode(open(d["file"], "rb").read()).decode()
    W, H = d["w"], d["h"]; items = d["items"]
    head = next((i for i in items if i["text"].startswith("Click:")), None)
    if head:
        target = norm(head["text"].split(":", 1)[1]); ask = f"Click the button labelled {target}."
        gt = [k for k, i in enumerate(items) if norm(i["text"]) == target and i is not head]
    else:
        target = "HAVE YOU HEARD ANY NEWS?"; ask = "Click the dialogue option 'Have you heard any news?'."
        gt = [k for k, i in enumerate(items) if "NEWS" in norm(i["text"])]
    if not gt: return (d["file"], target, "OCR-missed", None, None)
    g = items[gt[0]]; pad = g["h"] * 0.8
    # A: grid coordinates
    a = call([{"type": "text", "text": ask + " Coordinates are on a 1000x1000 grid over the screenshot, origin top-left. Point at the centre."},
              {"type": "image_url", "image_url": {"url": img}}],
             {"type": "function", "function": {"name": "click", "parameters": {"type": "object", "required": ["x", "y"],
              "properties": {"x": {"type": "number"}, "y": {"type": "number"}}}}})
    px, py = a["x"] / 1000 * W, a["y"] / 1000 * H
    hitA = g["x"] - pad <= px <= g["x"] + g["w"] + pad and g["y"] - pad <= py <= g["y"] + g["h"] + pad
    # B: pick an OCR text id
    listing = "\n".join(f"t{k+1} {i['text']!r} at ({i['x']/W*1000+i['w']/W*500:.0f},{i['y']/H*1000+i['h']/H*500:.0f})" for k, i in enumerate(items))
    b = call([{"type": "text", "text": ask + " Text found on screen by OCR (id, text, centre on a 1000x1000 grid):\n" + listing + "\nPick the id to click."},
              {"type": "image_url", "image_url": {"url": img}}],
             {"type": "function", "function": {"name": "click_text", "parameters": {"type": "object", "required": ["id"],
              "properties": {"id": {"type": "string"}}}}})
    hitB = b["id"].lstrip("t").isdigit() and int(b["id"].lstrip("t")) - 1 in gt
    return (d["file"].split("/")[-2] + "/" + d["file"].split("/")[-1], target, "ok", hitA, hitB)
data = [json.loads(l) for l in open(sys.argv[1])]
with cf.ThreadPoolExecutor(6) as ex:
    res = list(ex.map(case, data))
for r in res: print(*r)
ok = [r for r in res if r[2] == "ok"]
print(f"grid coords: {sum(r[3] for r in ok)}/{len(ok)}   OCR pick: {sum(r[4] for r in ok)}/{len(ok)}   OCR recall: {len(ok)}/{len(res)}")
