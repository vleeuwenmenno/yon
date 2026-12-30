"""Does the demo leave the same terminal behind as running the program directly? Compares screen and scrollback in tmux."""
import subprocess as sp,time,sys,os,tempfile
D=os.path.dirname(os.path.abspath(__file__)); exe=D+'/target/release/fsrsh-demo'; L='fsrshchk'
rc=tempfile.NamedTemporaryFile('w',suffix='rc',delete=False); rc.write("PS1='$ '\nunset HISTFILE\n"); rc.close()
W=tempfile.mkdtemp(); shell=f'exec bash --noprofile --rcfile {rc.name} -i'
for n,c in (('direct',shell),('demo',f"{exe} --addr 127.0.0.1 --ssh {D}/fakessh x -- '{shell}'")): open(f'{W}/{n}','w').write('#!/bin/bash\n'+c+'\n'); os.chmod(f'{W}/{n}',0o755)
def tm(*a): return sp.run(['tmux','-L',L,'-f','/dev/null',*a],capture_output=True,text=True).stdout
def play(cmd,steps,h=24,w=80):
    tm('new-session','-d','-x',str(w),'-y',str(h),'env PS1="local> " bash --noprofile --norc -i'); tm('set','-g','status','off'); tm('set','-g','history-limit','50000'); time.sleep(.5)
    tm('send-keys','for i in 1 2 3 4 5; do echo my own line $i; done','Enter'); time.sleep(.4)
    tm('send-keys','clear -x; echo START' if 0 else 'echo START','Enter'); time.sleep(.3)
    tm('send-keys',cmd,'Enter'); time.sleep(2.5)
    for s in steps:
        if isinstance(s,(int,float)): time.sleep(s)
        elif isinstance(s,tuple): tm(*s); time.sleep(.3)
        else: tm('send-keys','-l',s); tm('send-keys','Enter'); time.sleep(.7)
    time.sleep(.8); out=tm('capture-pane','-p','-e','-S','-'); plain=tm('capture-pane','-p','-S','-'); tm('kill-server'); time.sleep(.2); return plain,out
cases={
 'simple':['echo hello'],
 'long output':['seq 1 500',1,'echo done'],
 'colours and wide':["printf '\\e[31mred\\e[0m \\e[1;44mblue\\e[0m \\e[38;2;1;200;3mrgb\\e[0m 日本語 e\\u0301 ok\\n'",'ls --color=always /usr | head -5'],
 'full-screen program':['seq 1 30','vim -u NONE -N -n','ihello','\x1b:q!','echo after'],
 'clear':['seq 1 10','clear','echo cleared'],
 'fast flood':['seq 1 6000',2,'echo done'],
}
bad=0
os.environ['FSRSH_QUIET']='1'
for n,s in cases.items():
    a,ae=play(W+'/direct',s+['exit']); b,be=play(W+'/demo',s+['exit'])
    cut=lambda t:[l.rstrip() for l in t.rstrip().split('\n') if W not in l]
    x,y=cut(a),cut(b); X,Y=cut(ae),cut(be); ok=x==y; bad+=not ok
    print(f"{n:22}{'same text' if ok else 'DIFFERENT'}{', same colours' if X==Y else ', colour codes differ'}  ({len(x)} vs {len(y)} lines)")
    if ok and X!=Y: print('   ',next((repr(p[:90]),repr(q[:90])) for p,q in zip(X,Y) if p!=q))
    if not ok:
        import difflib; print('\n'.join(list(difflib.unified_diff(x,y,'direct','demo',lineterm='',n=1))[:24]))
os.unlink(rc.name); sys.exit(bad)
