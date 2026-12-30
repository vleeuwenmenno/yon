"""Replay recordings; compare raw bytes, an ideal zlib stream (not `ssh -C`: OpenSSH 10.6+ disables LZ77) and verified screen diffs."""
import sys,json,re,base64,zlib,pyte
NAMES=['default','black','red','green','brown','blue','magenta','cyan','white']+['bright'+c for c in ('black','red','green','brown','yellow','blue','magenta','cyan','white')]
def col(c): return bytes([NAMES.index(c)]) if c in NAMES else b'\xff'+bytes.fromhex(c)
def vi(n):
    b=bytearray()
    while n>127: b.append(n&127|128); n>>=7
    b.append(n); return bytes(b)
class R:
    def __init__(s,b): s.b,s.i=b,0
    def v(s):
        n=k=0
        while True:
            c=s.b[s.i]; s.i+=1; n|=(c&127)<<k; k+=7
            if c<128: return n
    def c_(s):
        c=s.b[s.i]; s.i+=1
        if c!=255: return NAMES[c]
        h=s.b[s.i:s.i+3].hex(); s.i+=3; return h
    def s_(s):
        n=s.v(); d=s.b[s.i:s.i+n]; s.i+=n; return d.decode()
st=lambda s:(lambda b:vi(len(b))+b)(s.encode())
def snap(sc): return [[(lambda c:(c.data,(c.fg,c.bg,c.bold<<0|c.italics<<1|c.underscore<<2|c.strikethrough<<3|c.reverse<<4|c.blink<<5)))(sc.buffer[y][x]) for x in range(sc.columns)] for y in range(sc.lines)]
def enc(old,new,cur):
    o=bytearray(vi(cur[0])+vi(cur[1])); base=[r[:] for r in old]
    idx={}
    for i,r in enumerate(old): idx.setdefault(tuple(r),i)
    y=0; H=len(new)
    while y<H:                       # copy moved rows (scrolling)
        s=idx.get(tuple(new[y])) if new[y]!=old[y] else None
        if s is None: y+=1; continue
        n=1
        while y+n<H and s+n<H and new[y+n]==old[s+n]: n+=1
        o+=b'\1'+vi(y)+vi(s)+vi(n)
        for k in range(n): base[y+k]=old[s+k][:]
        y+=n
    last=None
    for y in range(H):
        x=0;W=len(new[y])
        while x<W:
            if new[y][x]==base[y][x]: x+=1; continue
            a=x; sty=new[y][x][1]
            while x<W and new[y][x]!=base[y][x] and new[y][x][1]==sty: x+=1
            t=[c[0] for c in new[y][a:x]]
            rle=len(set(t))==1 and len(t)>3
            o+=(b'\3' if rle else b'\2')+vi(y)+vi(a)
            if sty==last: o+=b'\0'
            else: o+=b'\1'+col(sty[0])+col(sty[1])+vi(sty[2]); last=sty
            o+=vi(len(t))+(st(t[0]) if rle else (b'\0'+st(''.join(t)) if all(len(c)==1 for c in t) else b'\1'+b''.join(map(st,t))))
    return bytes(o)
def dec(old,b):
    r=R(b);cur=(r.v(),r.v());new=[x[:] for x in old];sty=None
    while r.i<len(b):
        op=r.v()
        if op==1:
            y,s,n=r.v(),r.v(),r.v()
            for k in range(n): new[y+k]=old[s+k][:]
        else:
            y,x=r.v(),r.v()
            if r.v(): sty=(r.c_(),r.c_(),r.v())
            n=r.v(); t=[r.s_()]*n if op==3 else (list(r.s_()) if r.v()==0 else [r.s_() for _ in range(n)])
            for k,c in enumerate(t): new[y][x+k]=(c,sty)
    return new,cur
def deflate(e,d=None):
    c=zlib.compressobj(9,wbits=-15,**({'zdict':d} if d else {})); p=c.compress(e)+c.flush(); return min(len(p),len(e))+1
def run(f,win,warm=1.0):
    """Costs after `warm` seconds, so the first paint (reported separately) does not swamp steady state."""
    d=json.load(open(f)); sc=pyte.Screen(d['cols'],d['rows']); s=pyte.ByteStream(sc)
    z=zlib.compressobj(6); raw=rawz=diff=ind=dic=n=0; first=[0,0,0]
    blank=old=snap(sc);oc=(0,0);i=0;prev=b''
    ev=[(t,base64.b64decode(b)) for t,b in d['ev']]
    for t,b in ev:
        l=len(z.compress(b)+z.flush(zlib.Z_SYNC_FLUSH))
        if t<warm: first[0]+=len(b); first[1]+=l
        else: raw+=len(b); rawz+=l
    while i<len(ev):
        t0=ev[i][0]
        while i<len(ev) and ev[i][0]<=t0+win: s.feed(re.sub(rb'\x1b\[[>?][\d;]*m',b'',ev[i][1])); i+=1
        new=snap(sc);cur=(sc.cursor.y,sc.cursor.x)
        if new==old and cur==oc: continue
        e=enc(old,new,cur); assert dec(old,e)==(new,cur)
        # dictionary = previous update + full encoding of the old screen; both ends can derive it
        k=deflate(e,(prev+enc(blank,old,oc))[-32768:])
        if t0<warm: first[2]+=k
        else: n+=1; diff+=len(e); ind+=deflate(e); dic+=k
        old,oc,prev=new,cur,e
    T=d['secs']-warm; K=1024*T
    return [raw/K,rawz/K,diff/K,ind/K,dic/K,n/T]+[x/1024 for x in first]
print("Payload KB/s after the first second, no packet headers. first = KB in the first second (raw / zlib stream / diff+dict)")
print(f"{'workload':10}{'win ms':>7}{'raw':>8}{'zlib':>8}{'diff':>7}{'+defl':>7}{'+dict':>7}{'upd/s':>7} | first")
for f in sys.argv[1:]:
    for w in (.016,.05,.1):
        r=run(f,w); print(f"{f.split('/')[-1][:-5]:10}{w*1000:7.0f}{r[0]:8.2f}{r[1]:8.2f}{r[2]:7.2f}{r[3]:7.2f}{r[4]:7.2f}{r[5]:7.1f} | "+" / ".join(f"{x:.1f}" for x in r[6:]))
