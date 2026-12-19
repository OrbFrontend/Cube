import json, sys, time, urllib.request
M = "muse-glimmer-1.5-30b-uncensored"
tools = [{"type":"function","function":{"name":"idle","description":"Nothing to do now.","parameters":{"type":"object","properties":{"note":{"type":"string"}},"required":["note"]}}},
         {"type":"function","function":{"name":"tell","description":"Tell the user something.","parameters":{"type":"object","properties":{"message":{"type":"string"}},"required":["message"]}}}]
msgs = [{"role":"system","content":"You watch the user's screen and help. Answer with one tool call."},
        {"role":"user","content":"The user said: tell me when the download finishes.\n\nIn front: Firefox, Downloads panel: 'report.pdf — 100%, done'."}]
for choice in ("required", "auto"):
    body = {"model":M,"messages":msgs,"tools":tools,"tool_choice":choice,"temperature":0.2,"parallel_tool_calls":False}
    t=time.time(); req = urllib.request.Request("http://localhost:5000/v1/chat/completions", json.dumps(body).encode(), {"Content-Type":"application/json"})
    m = json.load(urllib.request.urlopen(req, timeout=180))["choices"][0]["message"]
    print(choice, f"{time.time()-t:.1f}s", "keys:", sorted(m), "\n  reasoning:", repr((m.get("reasoning_content") or m.get("reasoning") or "")[:300]), "\n  call:", [c["function"] for c in m.get("tool_calls") or []])
