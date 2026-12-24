"""Stub model on 127.0.0.1:8097: answers every look with `tell`, and logs whether it had a screenshot."""
import json,time,sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
class H(BaseHTTPRequestHandler):
    def log_message(self,*a): pass
    def out(self,o):
        b=json.dumps(o).encode(); self.send_response(200); self.send_header('Content-Type','application/json'); self.send_header('Content-Length',str(len(b))); self.end_headers(); self.wfile.write(b)
    def do_GET(self): self.out({'data':[{'id':'probe'}]})
    def do_POST(self):
        t=time.time(); b=json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        last=b['messages'][-1]; c=last['content']; parts=c if isinstance(c,list) else [{'type':'text','text':c}]
        img=any(p.get('type')=='image_url' for p in parts); txt=' '.join(p.get('text','') for p in parts)
        i=txt.find('Now '); print(json.dumps({'t':t,'ev':'model','img':img,'new':'FROM THE USER' in txt,'text':txt[i:i+90]}),flush=True)
        time.sleep(0.3)
        self.out({'choices':[{'finish_reason':'tool_calls','message':{'role':'assistant','content':None,'tool_calls':[{'id':f'c{time.time_ns()}','type':'function','function':{'name':'tell','arguments':json.dumps({'note':'','message':'ok'})}}]}}],'usage':{'prompt_tokens':10,'completion_tokens':5}})
ThreadingHTTPServer(('127.0.0.1',8097),H).serve_forever()
