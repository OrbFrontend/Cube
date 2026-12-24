"""Logs what Cube sends to apps, with arrival times. It owns no window."""
import socket,json,time,os
while True:
    try:
        s=socket.socket(socket.AF_UNIX); s.connect(os.environ['XDG_RUNTIME_DIR']+'/cube/cube.sock'); break
    except OSError: time.sleep(.2)
last=None
for l in s.makefile():
    d=json.loads(l); t=time.time()
    if d['type']=='status':
        k=(d['state'],d['detail'],d['target'])
        if k!=last: print(json.dumps({'t':t,'ev':'state','state':d['state'],'detail':d['detail'],'target':d['target']}),flush=True); last=k
    elif d['type']=='log': print(json.dumps({'t':t,'ev':'log','kind':d['kind'],'text':d['text'][:120]}),flush=True)
