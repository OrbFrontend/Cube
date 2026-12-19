import json, sys, urllib.request
M = "muse-glimmer-1.5-30b-uncensored"
tool = {"type":"function","function":{"name":"computer","description":"act","parameters":{"type":"object","properties":{"note":{"type":"string"}}}}}
def call(i, r):
    return {"role":"assistant","content":"","reasoning_content":r,
            "tool_calls":[{"id":f"c{i}","type":"function","function":{"name":"computer","arguments":json.dumps({"note":f"N{i}"})}}]}
msgs = [{"role":"system","content":"SYS"},
        {"role":"user","content":"LOOK1"}, call(1,"THINK_A"), {"role":"tool","tool_call_id":"c1","content":"RESULT1"},
        {"role":"user","content":"LOOK2"}, call(2,"THINK_B"), {"role":"tool","tool_call_id":"c2","content":"RESULT2"},
        {"role":"user","content":"LOOK3"}]
for kw in ({}, {"preserve_thinking":True,"clear_thinking":False}):
    body = {"model":M,"messages":msgs,"tools":[tool],"chat_template_kwargs":kw}
    req = urllib.request.Request("http://localhost:5000/apply-template", json.dumps(body).encode(), {"Content-Type":"application/json"})
    p = json.load(urllib.request.urlopen(req, timeout=30))["prompt"]
    print(kw or "default", {k: k in p for k in ("THINK_A","THINK_B","N1","N2","RESULT1","RESULT2")}, len(p))
    if not kw: tail = p[p.find("LOOK1")-80:]; print(tail[:1400])
