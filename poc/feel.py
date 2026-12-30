"""How does it feel? Real clients over a simulated link: time from key press to the letter on the local screen.
Run inside shaped.sh from poc/out after `run.sh wire` made the keys. usage: feel.py TOOL PROGRAM KOH_BINARY"""
import sys,os,pty,time,select,random,re,subprocess,tempfile,struct,fcntl,termios,shutil,signal
import pyte
tool,prog,koh=sys.argv[1:4]; ours=tool.startswith(('demo','fsrsh')); O=os.getcwd(); W,H=200,50; tmp=tempfile.mkdtemp(prefix='feel.',dir='/tmp')
env={k:v for k,v in os.environ.items() if not re.match('CLAUDE(CODE|_CODE_|_PID|_AGENT|_CONFIG)',k)}
env.update(TERM='xterm-256color',LC_ALL='C.UTF-8',KOH_CONFIG_DIR=tmp+'/koh',XDG_RUNTIME_DIR=tmp)
os.mkdir(tmp+'/d'); [open(f'{tmp}/d/q{i:02}marine','w') for i in range(15)]; open(tmp+'/text','w').write(''.join(f'{i} some text here\n' for i in range(12)))
open(tmp+'/rc','w').write("PS1='READY$ '\n")
cmd,marker={'shell':(f'exec bash --noprofile --rcfile {tmp}/rc -i','READY$'),'flood':(f'exec bash --noprofile --rcfile {tmp}/rc -i','READY$'),
 'outage':(f'echo READY$; exec cat > {tmp}/out','READY$'),
 'password':(f'exec bash --noprofile --rcfile {tmp}/rc -i','READY$'),
 'pause':(f'exec bash --noprofile --rcfile {tmp}/rc -i','READY$'),
 'cmds':(f'exec bash --noprofile --rcfile {tmp}/rc -i','READY$'),
 'tab':(f'exec bash --noprofile --rcfile {tmp}/rc -i','READY$'),
 'enter':(f'exec bash --noprofile --rcfile {tmp}/rc -i','READY$'),
 'fishtab':(f'export HOME={tmp} XDG_CONFIG_HOME={tmp} XDG_DATA_HOME={tmp}; exec fish -C "function fish_prompt; echo -n \'READY$ \'; end"','READY$'),
 'nano':('exec nano --ignorercfiles','GNU nano'),
 'nanomid':(f'exec nano --ignorercfiles {tmp}/text','GNU nano'),
 'vimlines':('exec vim -u NONE -N -n -c "set autoindent number"','~'),
 'vim':('exec vim -u NONE -N -n '+('' if ours else '-c "set t_RV= t_u7=" ')+('' if ours else '-c startinsert'),'~' if ours else '-- INSERT --'),
 'claude':(f'cd {os.path.dirname(os.path.dirname(O))}; exec claude --safe-mode --strict-mcp-config --tools ""','❯')}[prog.replace('fishenter','fishtab')]
open(tmp+'/p','w').write('#!/bin/bash\n'+cmd+'\n'); os.chmod(tmp+'/p',0o755); procs=[]
def bg(a,**k): p=subprocess.Popen(a,env={**env,**k},stdout=subprocess.DEVNULL,stderr=open(tmp+'/err','a'),start_new_session=True); procs.append(p); return p
sshopt=['-F','none','-p','2222','-i',f'{O}/k','-o','StrictHostKeyChecking=no','-o',f'UserKnownHostsFile={tmp}/kh','-o','LogLevel=ERROR']
if tool!='koh' and not tool.startswith('fsrsh'): bg([shutil.which('sshd'),'-D','-e','-f','sshd.conf'],LD_PRELOAD=O+'/shim.so'); time.sleep(1)
if tool in('ssh','ssh-tuned','ssh-warm'):
    if tool!='ssh': sshopt+=['-o','ObscureKeystrokeTiming=no','-o','Ciphers=aes128-gcm@openssh.com','-o','GSSAPIAuthentication=no']
    if tool=='ssh-warm': sshopt+=['-o',f'ControlPath={tmp}/m']; bg(['ssh',*sshopt,'-o','ControlMaster=yes','-N','127.0.0.1']); time.sleep(12)
    argv=['ssh',*sshopt,'-tt','127.0.0.1',tmp+'/p']
elif tool.startswith('mosh'): argv=['mosh',*({'mosh-always':['--predict=always'],'mosh-exp':['--predict=experimental']}.get(tool,[])),'--experimental-remote-ip=local','--ssh=ssh '+' '.join(sshopt),'-p','60001','127.0.0.1','--',tmp+'/p']
elif tool.startswith('demo'):
    argv=[os.path.dirname(O)+'/demo/target/release/fsrsh-demo',*(['--no-predict'] if tool=='demo-np' else []),'--addr','127.0.0.1','--ssh','ssh '+' '.join(sshopt),'127.0.0.1','--',tmp+'/p']
elif tool.startswith('fsrsh'):
    root=os.path.dirname(os.path.dirname(O)); env.pop('SSH_AUTH_SOCK',None); env.update(HOME=tmp,XDG_CONFIG_HOME=tmp+'/c',XDG_STATE_HOME=tmp+'/s'); shutil.copy(O+'/ak',tmp+'/ak'); os.chmod(tmp+'/ak',0o600)
    os.mkdir(tmp+'/bin'); open(tmp+'/bin/ssh','w').write('#!/bin/sh\necho hostname 127.0.0.1; echo user $USER\n'); os.chmod(tmp+'/bin/ssh',0o755); env['PATH']=tmp+'/bin:'+env['PATH']   # the sandbox cannot read the real settings
    bg([root+'/target/release/fsrshd','--user','--listen','127.0.0.1:47433','--authorized-keys',tmp+'/ak']); time.sleep(.5)
    argv=[root+'/target/release/fsrsh','--stats','-p','47433','-i',O+'/k',*(['--no-predict'] if tool=='fsrsh-np' else []),'127.0.0.1']
elif tool=='koh':
    ids=[subprocess.run([koh,'id',*x],env=env,capture_output=True,text=True).stdout.split()[-1] for x in ([],['server'])]
    open(tmp+'/koh/clients','w').write(f'me {ids[0]}\n'); open(tmp+'/koh/servers','w').write(f'box {ids[1]} direct=127.0.0.1:4500\n')
    bg([koh,'serve','--direct','127.0.0.1:4500','--no-relay']); time.sleep(3); argv=[koh,'connect','box','--session','t','--',tmp+'/p']
sc=pyte.Screen(W,H); st=pyte.ByteStream(sc)
def wire():
    f=[l for l in open('/proc/net/dev') if 'lo:' in l][0].split(':')[1].split(); return int(f[8])-14*int(f[9])
t0=time.monotonic(); pid,fd=pty.fork()
if pid==0: time.sleep(.05); os.execvpe(argv[0],argv,env)
fcntl.ioctl(fd,termios.TIOCSWINSZ,struct.pack('HHHH',H,W,0,0))
def pump(until,test):
    while time.monotonic()<until:
        if select.select([fd],[],[],.002)[0]:
            try: d=os.read(fd,65536)
            except OSError: return None
            if prog=='claude' and b'\x1b[c' in d: os.write(fd,b'\x1b[?62;22c')
            if ours and b'\x1b[6n' in d: os.write(fd,b'\x1b[%d;1R'%(sc.cursor.y+1))
            st.feed(re.sub(rb'\x1b\[(?:[>?<=][\d;]*[mu]|[\d:;]*:[\d:;]*m)|\x1b\[>[\d;]*q',b'',d))
            if test(): return time.monotonic()
    return None
name=f'{tool:10}{prog:7}'
try:
    if tool.startswith('fsrsh'):   # it has no commands yet: accept the server's key, and start the program from the shell
        says=lambda *w: lambda: any(x in l for l in sc.display for x in w)
        if pump(t0+30,says('(yes/no)')): os.write(fd,b'yes\r'); t0=time.monotonic(); pump(t0+30,says('> ','$ ','# ')); pump(time.monotonic()+1,lambda:False); os.write(fd,f'exec {tmp}/p\r'.encode())
    r=pump(t0+60,lambda: any(marker in l for l in sc.display)); 
    if r is None: print(name,'never became ready:',' | '.join(l.strip()[:90] for l in sc.display if l.strip())[:300],open(tmp+'/err').read()[-300:]); sys.exit()
    pump(time.monotonic()+4,lambda:False)
    if prog=='vimlines' or prog=='vim' and ours: os.write(fd,b'i'); pump(time.monotonic()+3,lambda:False)
    if prog=='flood':
        os.write(fd,b'seq 1 1000000000\r'); pump(time.monotonic()+5,lambda:False); a=wire(); t=time.monotonic(); os.write(fd,b'\x03')
        def back(): 
            l=[x.strip() for x in sc.display if x.strip()]; return l and l[-1]=='READY$'
        r2=pump(t+60,back); print(f'{name} Ctrl-C to prompt: {r2-t:6.2f} s' if r2 else f'{name} Ctrl-C to prompt: > 60 s',flush=True)
    elif prog=='password':
        shown=[]
        def leak():
            if any(w in '\n'.join(sc.display) for w in ('hun','xyz')): shown.append(1)
            return False
        for cmd,wait,secret in (('read -s -p Password: x',1.5,'hunter2'),('sudo -k; read -s -p Password: x',0,'xyzzy12')):   # the second is typed ahead, without waiting
            for ch in cmd+'\r': os.write(fd,ch.encode()); pump(time.monotonic()+.05,leak)
            pump(time.monotonic()+wait,leak); n=len(shown)
            for ch in secret+'\r': os.write(fd,ch.encode()); pump(time.monotonic()+.1,leak)
            pump(time.monotonic()+1.5,leak); print(f"{name} password {'typed at the prompt' if wait else 'typed ahead after sudo'}: {'SHOWN' if len(shown)>n else 'never shown'}",flush=True)
    elif prog in('enter','fishenter'):   # Enter: when does anything react, and when is the output there?
        react=[];out=[]
        for i in range(12):
            for c in f'echo r{7000+i}': os.write(fd,c.encode()); pump(time.monotonic()+.06,lambda:False)
            pump(time.monotonic()+.8,lambda:False); y=sc.cursor.y; first=[]; t=time.monotonic(); os.write(fd,b'\r')
            def done():
                if not first and sc.cursor.y!=y: first.append(time.monotonic())
                return any(l.startswith(f'r{7000+i}') for l in sc.display)
            e=pump(t+5,done) or t+5; react.append(((first or [e])[0]-t)*1000); out.append((e-t)*1000); pump(time.monotonic()+.8,lambda:False)
        m=lambda l:sorted(l)[len(l)//2]; print(f'{name} Enter to cursor moves ms: {m(react):.0f}   to output: median {m(out):.0f} max {max(out):.0f}',flush=True)
    elif prog=='outage':   # feel.sh cuts the link from 5 s to 35 s after this mark
        open(os.environ['CUT'],'w').write('go'); random.seed(7); text=''
        while len(text)<400:
            w=''.join(random.choice('abcdefgh') for _ in range(9))+'\r'
            for ch in w: os.write(fd,ch.encode()); text+=ch; pump(time.monotonic()+.11,lambda:False)
        want=text.replace('\r','\n'); t=time.monotonic(); have=''
        while time.monotonic()<t+60 and have!=want: pump(time.monotonic()+.05,lambda:False); have=open(tmp+'/out').read()
        print(f'{name} typed {len(want)} keys through a 30 s outage: '+(f'all arrived once and in order, {time.monotonic()-t:.1f} s after the last key' if have==want else f'WRONG: {len(have)} arrived, same start {len(os.path.commonprefix([have,want]))}'),flush=True)
    else:
        random.seed(7); text=''.join(random.choice('abcdefghijklmnoprstuvwxyz') for _ in range(150)); sent=[];seen=[]
        # cmds: 15 short commands with Enter after each; Enter itself is not timed
        lines=prog in('cmds','pause','tab','fishtab','nano','nanomid','vimlines'); tabs=[]
        need=[text[:i+1] for i in range(150)] if not lines else [': '[:0]+text[i//10*10:i+1] for i in range(150)]
        def check():
            now=time.monotonic(); s='\n'.join(sc.display)
            while len(seen)<len(sent) and need[len(seen)] in s: seen.append(now)
            return False
        a=wire(); nxt=time.monotonic()
        for i,ch in enumerate(text):
            if prog in('nano','nanomid','vimlines') and i and i%10==0: os.write(fd,b'\r'); nxt+=.15; pump(nxt,check)
            if prog in('tab','fishtab') and i%10==0:   # complete a file name, wait until it is there, type on
                if i: os.write(fd,b'\r'); pump(time.monotonic()+1.5,check)
                for c in f': {tmp}/d/q{i//10:02}': os.write(fd,c.encode()); pump(time.monotonic()+.06,check)
                pump(time.monotonic()+.8,check); t=time.monotonic(); os.write(fd,b'\t')
                def whole(): check(); return f'q{i//10:02}marine ' in '\n'.join(sc.display) and sc.display[sc.cursor.y][:sc.cursor.x].endswith('marine ')
                r3=pump(t+5,whole); tabs.append(((r3 or t+5)-t)*1000); pump(time.monotonic()+.4,check); nxt=time.monotonic()
            if prog in('cmds','pause') and i%10==0:
                if i: os.write(fd,b'\r')
                if prog=='pause': pump(nxt+1.5,check)   # wait for the new prompt, as a careful typist would
                os.write(fd,b': '); pump(time.monotonic()+.1,check); nxt=time.monotonic()
            os.write(fd,ch.encode()); sent.append(time.monotonic()); nxt+=random.uniform(.06,.2); pump(nxt,check)
        end=time.monotonic()+20
        while len(seen)<150 and time.monotonic()<end: pump(time.monotonic()+.05,check)
        if not seen: print(name,'typed text never appeared:',' | '.join(x.strip()[:100] for x in sc.display if x.strip())[:500]); sys.exit()
        l=sorted((y-x)*1000 for x,y in zip(sent,seen)); n=len(l); q=lambda p:l[min(n-1,int(p*n))]
        pump(time.monotonic()+2,lambda:False)
        if tabs: print(f'{name} Tab to completed name ms: median {sorted(tabs)[len(tabs)//2]:.0f}  max {max(tabs):.0f}')
        if os.environ.get('SLOW'): print('slow letters:',[(i,round((b-a)*1000)) for i,(a,b) in enumerate(zip(sent,seen)) if b-a>.05])
        print(f'{name} ready {r-t0:5.2f} s | key to screen ms: p50 {q(.5):5.0f}  p95 {q(.95):5.0f}  max {l[-1]:5.0f} | under 50 ms: {sum(x<50 for x in l)*100//150:3}% | {(wire()-a)/150:4.0f} B/key'+(f'  MISSING {150-n}' if n<150 else ''),flush=True)
finally:
    try: os.kill(pid,signal.SIGKILL)
    except OSError: pass
    subprocess.run(['pkill','-9','-f',tmp]); [os.killpg(p.pid,9) for p in procs if p.poll() is None]; shutil.rmtree(tmp,ignore_errors=True)
