"""Run inside a netns with sshd on :2222. Time to connect, and what happens to text typed while connecting."""
import os,pty,time,select,subprocess,sys
O=os.getcwd(); base=['ssh','-F','none','-p','2222','-i',f'{O}/k','-o','StrictHostKeyChecking=no','-o',f'UserKnownHostsFile={O}/kh','-o','LogLevel=ERROR','127.0.0.1']
subprocess.run(base+['true'])
ts=[]
for _ in range(5): t=time.monotonic(); subprocess.run(base+['true']); ts.append(time.monotonic()-t)
print('ssh host true, seconds:',' '.join(f'{x:.2f}' for x in ts))
t0=time.monotonic(); pid,fd=pty.fork()
if pid==0: os.execvp('ssh',base[:1]+['-tt']+base[1:]+["echo READY; exec bash --norc --noprofile"])
sent=False; buf=b''; ready=None; done=None
while time.monotonic()-t0<15 and done is None:
    if not sent and time.monotonic()-t0>.5: os.write(fd,b'echo typed-$((40+2))\r'); sent=True
    if select.select([fd],[],[],.02)[0]:
        try: buf+=os.read(fd,9999)
        except OSError: break
        if b'READY' in buf and ready is None: ready=time.monotonic()-t0
        if b'typed-42' in buf: done=time.monotonic()-t0
print(f'typed at 0.50 s; remote program started, seen at {ready:.2f} s; early command output at {done and round(done,2)} s'); print(buf)
