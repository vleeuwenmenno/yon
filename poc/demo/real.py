"""Types into a real login shell over the demo or ssh and times the letters. usage: real.py HOST demo|demo-np|ssh|mosh
Only runs echo, ls, true and similar harmless commands."""
import sys,os,pty,time,select,random,re,struct,fcntl,termios,signal,pyte
host,tool=sys.argv[1:3]; D=os.path.dirname(os.path.abspath(__file__)); W,H=120,40
argv={'demo':[D+'/target/release/fsrsh-demo',host],'demo-np':[D+'/target/release/fsrsh-demo','--no-predict',host],'ssh':['ssh','-o','ControlPath=none',host],'mosh':['mosh',host]}[tool]
sc=pyte.Screen(W,H); st=pyte.ByteStream(sc); raw=[]
t0=time.monotonic(); pid,fd=pty.fork()
if pid==0: time.sleep(.05); os.environ['TERM']='xterm-256color'; os.execvp(argv[0],argv)
fcntl.ioctl(fd,termios.TIOCSWINSZ,struct.pack('HHHH',H,W,0,0)); alive=True
def pump(until,test=lambda:False):
    global alive
    while time.monotonic()<until and alive:
        if select.select([fd],[],[],.002)[0]:
            try: d=os.read(fd,65536)
            except OSError: alive=False; break
            raw.append(d)
            if b'\x1b[6n' in d: os.write(fd,b'\x1b[%d;%dR'%(sc.cursor.y+1,sc.cursor.x+1))
            if tool in('ssh','mosh') and b'\x1b[c' in d: os.write(fd,b'\x1b[?62;22c')
            st.feed(re.sub(rb'\x1b\[(?:[>?<=][\d;]*[mu]|[\d:;]*:[\d:;]*m)|\x1b\[>[\d;]*q|\x1bP.*?\x1b\\',b'',d))
        if test(): return time.monotonic()
def rows(): return [l for l in sc.display]
before='\n'.join(rows()); pump(t0+20,lambda: time.monotonic()-t0>1 and sum(bool(l.strip()) for l in rows())>0 and sc.cursor.x>1); ready=time.monotonic()-t0
pump(time.monotonic()+3); sent=[];seen=[];need=[]
def check():
    now=time.monotonic(); s='\n'.join(rows())
    while len(seen)<len(sent) and need[len(seen)] in s: seen.append(now)
    return False
def type_(prefix,word,gap=(.06,.2)):
    for ch in prefix: os.write(fd,ch.encode()); pump(time.monotonic()+random.uniform(*gap),check)
    for i,ch in enumerate(word): need.append(word[:i+1]); sent.append(time.monotonic()); os.write(fd,ch.encode()); pump(time.monotonic()+random.uniform(*gap),check)
word=lambda n: ''.join(random.choice('bcdfghjkmpqvwxz') for _ in range(n))
groups=[]
for name,cmds in (('commands in a row, no output',[(' true ',word(9)) for _ in range(8)]),('commands that print',[(' echo ',word(8)) for _ in range(5)]+[(' ls /usr #',word(8)) for _ in range(3)])):
    a=len(sent)
    for p,w in cmds: type_(p,w); os.write(fd,b'\r')
    pump(time.monotonic()+3,check); groups.append((name,a+9,len(sent)))
a=len(sent); type_(' true ',word(12)); os.write(fd,b'\x7f\x7f\x7f'); pump(time.monotonic()+1.2,check); fix=word(5); type_('',fix); pump(time.monotonic()+1.5,check); 
line=[l for l in rows() if fix in l]; groups.append(('backspace, then more',a,len(sent))); print('after backspace:',repr(line[-1].strip()[-30:]) if line else 'MISSING')
os.write(fd,b'\r'); pump(time.monotonic()+1)
print(f'{tool} to {host if 0 else "server"}: prompt after {ready:.2f} s')
for n,a,b in groups:
    l=sorted((y-x)*1000 for x,y in list(zip(sent,seen))[a:b]); k=len(l)
    if k: print(f'  {n:30} key to screen ms: p50 {l[k//2]:4.0f}  p95 {l[int(k*.95)]:4.0f}  under 50 ms {sum(x<50 for x in l)*100//(b-a)}%')
if '-v' in sys.argv: print('\n'.join(l.rstrip() for l in rows() if l.strip()))
os.write(fd,b' exit\r'); pump(time.monotonic()+3); 
if tool.startswith('demo'): print('\n'.join('  '+l.strip() for l in rows() if 'fsrsh demo' in l or 'letters:' in l))
if alive: os.kill(pid,signal.SIGKILL)
