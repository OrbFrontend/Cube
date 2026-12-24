"""Fake input through KWin (org_kde_kwin_fake_input) in the private session: fi.py move X Y | click | type TEXT | key CODE | sleep S ..."""
import socket,os,struct,sys,time
s=socket.socket(socket.AF_UNIX); s.connect(os.environ['XDG_RUNTIME_DIR']+'/'+os.environ['WAYLAND_DISPLAY'])
def msg(o,op,b=b''): s.sendall(struct.pack('<II',o,((8+len(b))<<16)|op)+b)
def st(x): b=x.encode()+b'\0'; return struct.pack('<I',len(b))+b+b'\0'*(-len(b)%4)
fx=lambda v:struct.pack('<i',int(v*256))
def sync(n):
    msg(1,0,struct.pack('<I',n)); buf=b''; found={}
    while True:
        buf+=s.recv(65536)
        while len(buf)>=8:
            o,h=struct.unpack('<II',buf[:8]); L=h>>16
            if len(buf)<L: break
            b=buf[8:L]; buf=buf[L:]
            if o==2 and h&0xffff==0:
                nm,l=struct.unpack('<II',b[:8]); found[b[8:8+l-1].decode()]=(nm,struct.unpack('<I',b[-4:])[0])
            if o==1 and h&0xffff==0: raise SystemExit('wayland error '+repr(b))
            if o==n: return found
msg(1,1,struct.pack('<I',2)); g=sync(3); nm,v=g['org_kde_kwin_fake_input']
msg(2,0,struct.pack('<I',nm)+st('org_kde_kwin_fake_input')+struct.pack('<II',min(v,4),4)); msg(4,0,st('lab')+st('test'))
K={c:k for r,b in (('1234567890',2),('qwertyuiop',16),('asdfghjkl',30),('zxcvbnm',44)) for k,c in enumerate(r,b)}; K.update({' ':57,'\n':28,'.':52})
def key(k,d=0.02): msg(4,10,struct.pack('<II',k,1)); time.sleep(d); msg(4,10,struct.pack('<II',k,0)); time.sleep(0.005)
a=sys.argv[1:]; n=5
while a:
    c=a.pop(0)
    if c=='move': msg(4,9,fx(float(a.pop(0)))+fx(float(a.pop(0)))); time.sleep(0.03)
    elif c=='click': msg(4,2,struct.pack('<II',0x110,1)); time.sleep(0.04); msg(4,2,struct.pack('<II',0x110,0))
    elif c=='type': [key(K[ch]) for ch in a.pop(0)]
    elif c=='key': key(int(a.pop(0)))
    elif c=='enter':
        print('{"t": %r, "ev": "ENTER"}'%time.time(),file=open(os.environ['LAB']+'/enter.log','a')); key(28)
    elif c=='sleep': time.sleep(float(a.pop(0)))
    sync(n); n+=1
