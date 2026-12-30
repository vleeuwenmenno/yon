"""Record a program's PTY output with timestamps. usage: record.py out.json secs cols rows keys-file|- cmd...
With secs 0 it is interactive: uses your terminal and its size, and stops when the program ends."""
import sys,os,pty,time,select,json,base64,struct,fcntl,termios,signal,tty
out,secs,cols,rows,keys=sys.argv[1],float(sys.argv[2]),int(sys.argv[3]),int(sys.argv[4]),sys.argv[5]
live=secs==0
if live: secs=1e9; cols,rows=os.get_terminal_size()
sched=[] if keys=='-' else [(float(t),k.encode()) for t,k in json.load(open(keys))]
pid,fd=pty.fork()
if pid==0:
    time.sleep(.2); os.environ.update(TERM='xterm-256color',COLORTERM='truecolor'); os.execvp(sys.argv[6],sys.argv[6:])
fcntl.ioctl(fd,termios.TIOCSWINSZ,struct.pack('HHHH',rows,cols,0,0))
t0=time.monotonic(); ev=[]; saved=live and termios.tcgetattr(0)
if live: tty.setraw(0)
while (t:=time.monotonic()-t0)<secs:
    while sched and sched[0][0]<=t: os.write(fd,sched.pop(0)[1])
    ready=select.select([fd]+[0]*live,[],[],.004)[0]
    if 0 in ready: os.write(fd,os.read(0,4096))
    if fd in ready:
        try: d=os.read(fd,65536)
        except OSError: break
        if live: os.write(1,d)
        ev.append((time.monotonic()-t0,base64.b64encode(d).decode()))
if live: termios.tcsetattr(0,termios.TCSADRAIN,saved)
try: os.kill(pid,signal.SIGKILL)
except ProcessLookupError: pass
json.dump(dict(cols=cols,rows=rows,secs=time.monotonic()-t0,ev=ev),open(out,'w'))
