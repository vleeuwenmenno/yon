"""Prototype of replay prediction. The server says which keystrokes each screen already contains; the client
replays the rest on top of every new screen, instead of tracking guesses like mosh does.
Real bash/vim on a real PTY, simulated delay, no loss. usage: predict.py RTT_MS SCENARIO"""
import sys,os,pty,time,select,random,re,struct,fcntl,termios,signal,collections,tempfile
import pyte
rtt,scn=float(sys.argv[1])/1000,sys.argv[2]; one=rtt/2; W,H=200,50; ECHO_WAIT=.03
rc=tempfile.NamedTemporaryFile('w'); rc.write("PS1='READY$ '\n"); rc.flush()
argv=['vim','-u','NONE','-N','-n','-c','set t_RV= t_u7=','-c','startinsert'] if scn=='vim' else ['bash','--noprofile','--rcfile',rc.name,'-i']
pid,fd=pty.fork()
if pid==0: time.sleep(.05); os.environ.update(TERM='xterm-256color'); os.execvp(argv[0],argv)
fcntl.ioctl(fd,termios.TIOCSWINSZ,struct.pack('HHHH',H,W,0,0))
sc=pyte.Screen(W,H); st=pyte.ByteStream(sc); up=collections.deque(); down=collections.deque()
written=[]; last=None; keys=[]; base=(0,[' '*W]*H,(0,0),True); line_start={}
def replay():
    ack,rows,(y,x),echo=base; g=[list(r) for r in rows]; pos={}
    if not echo: return g,pos                       # the server saw a password-style prompt: predict nothing
    prompt=start_prefix
    for i in range(ack,len(keys)):
        k=keys[i][1]
        if k=='\r':
            y+=1
            if y==H: g.pop(0); g.append([' ']*W); y=H-1; pos={a:(r-1,c) for a,(r,c) in pos.items()}
            g[y]=list(prompt.ljust(W)); x=len(prompt)
        else:
            g[y][x]=k; pos[i]=(y,x); x+=1
            if x==W: x=0; y=min(y+1,H-1)
    return g,pos
start_prefix=''; shown={}; first={}; bad=0; judged=set(); moved=set(); acked=0
def step(until):
    global last,base,bad,acked
    while True:
        now=time.monotonic()
        while up and up[0][0]<=now: _,b=up.popleft(); os.write(fd,b.encode()); written.append(now)
        got=False
        while select.select([fd],[],[],.001)[0]:
            try: st.feed(re.sub(rb'\x1b\[[>?<=][\d;]*[mu]',b'',os.read(fd,65536)))
            except OSError: return
            got=True
        # A key counts as contained in the screen once the program has answered it, or after a short wait.
        # Without this pairing the client would draw the same letter twice.
        if got: acked=len(written)
        acked=max(acked,sum(1 for t in written if t<=now-ECHO_WAIT)); ack=acked; l=termios.tcgetattr(fd)[3]
        echo=not(l&termios.ICANON and not l&termios.ECHO); fr=(ack,tuple(sc.display),(sc.cursor.y,sc.cursor.x),echo)
        if fr!=last: down.append((now+one,fr)); last=fr
        while down and down[0][0]<=now:
            base=down.popleft()[1]
            for i,(y,x) in list(shown.items()):         # judge each guess once its key is confirmed
                if i<base[0] and i not in judged: judged.add(i); bad+= keys[i][1]!='\r' and base[1][y][x]!=keys[i][1]
        g,pos=replay()
        for i,p in pos.items():
            if i in shown and shown[i]!=p: moved.add(i)
            shown[i]=p; first.setdefault(i,now)
        for i in range(base[0]): first.setdefault(i,now)
        if now>=until: return
def key(k): keys.append((time.monotonic(),k)); up.append((time.monotonic()+one,k))
step(time.monotonic()+2+rtt); random.seed(7); start_prefix='' if scn=='vim' else 'READY$ '
def word(n): return ''.join(random.choice('abcdefghijklmnoprstuvwxyz') for _ in range(n))
if scn in('shell','vim'): text=word(150)
elif scn=='cmds': text='\r'.join(': '+word(10) for _ in range(15))
elif scn=='output': text='\r'.join('echo '+word(8) for _ in range(12))   # each command prints a line we cannot foresee
elif scn=='password': text='read -s x\r'+'secret'
for ch in text:
    if scn=='password' and ch=='s' and keys and keys[-1][1]=='\r': step(time.monotonic()+rtt+.3)  # user waits for the prompt
    key(ch); step(time.monotonic()+random.uniform(.06,.2))
if scn=='password': g,p=replay(); print('password on screen:', 'secret' in '\n'.join(''.join(r) for r in g), '| guesses made for it:',sum(1 for i in shown if i>=10))
step(time.monotonic()+rtt+1)
ls=sorted((first[i]-t)*1000 for i,(t,k) in enumerate(keys) if k!='\r'); n=len(ls); q=lambda p:ls[min(n-1,int(p*n))]
print(f'replay    {scn:8} rtt {rtt*1000:.0f} | key to screen ms: p50 {q(.5):4.0f}  p95 {q(.95):4.0f}  max {ls[-1]:4.0f} | under 50 ms: {sum(x<50 for x in ls)*100//n:3}% | letters that jumped to another place: {len(moved)*100/n:.0f}%, wrong at confirmation: {bad*100/max(1,len(judged)):.0f}%')
os.kill(pid,signal.SIGKILL)
