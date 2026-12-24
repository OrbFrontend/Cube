import sys,json
L=[json.loads(l) for l in open(sys.argv[1]) if l.strip()]; L.sort(key=lambda d:d['t'])
E=[d['t'] for d in L if d['ev']=='ENTER']; ok=chat=none=0; lat=[]; lk=[]; F=[]
for i,t in enumerate(E):
    end=E[i+1]-2 if i+1<len(E) else t+7
    w=[d for d in L if t<=d['t']<end]
    m=[d for d in w if d['ev']=='model' and d['new']]
    f=[d for d in w if d['ev']=='focus' and d['cap']!='Tell Cube']
    if f: lat.append((f[0]['t']-t)*1000)
    you=[d for d in w if d['ev']=='log' and d['kind']=='you']
    r='none' if not m else 'look' if m[0]['img'] else 'CHAT'
    later=[d['t']-t for d in w if d['ev']=='model' and d['img'] and not d['new']]
    if r=='look': ok+=1
    elif r=='CHAT': chat+=1
    else: none+=1
    if '-v' in sys.argv: print(i+1,r,'focus back %s ms to %s'%(round(lat[-1]) if f else None, f[0]['cap'] if f else None),'said +%d ms'%((you[0]['t']-t)*1000) if you else '','next look +%.1f s'%later[0] if later else '')
import statistics as st
print(f"{sys.argv[1]}: look {ok}, chat {chat}, nothing {none} of {len(E)}; focus back ms median {st.median(lat or [-1]):.0f} max {max(lat or [-1]):.0f}")
