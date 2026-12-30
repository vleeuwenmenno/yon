"""Run inside a netns: replay a recording over real ssh / ssh -C / mosh and count IP bytes on lo, both directions, headers and ACKs included."""
import sys,os,subprocess,time,json
S=os.getcwd(); P=os.path.dirname(os.path.abspath(__file__)); mode,rec=sys.argv[1:3]; mark=f"{S}/mark-{os.getpid()}"; py=sys.executable
d=json.load(open(rec)); prog=[py,f"{P}/replay.py",os.path.abspath(rec),mark]
def cnt():
    for l in open('/proc/net/dev'):
        if 'lo:' in l: f=l.split(':')[1].split(); return int(f[8])-14*int(f[9]),int(f[9])
env=dict(os.environ,TERM='xterm-256color',LC_ALL='C.UTF-8')
if mode=='mosh':
    o=subprocess.run(['mosh-server','new','-i','127.0.0.1','-c','256','-l','LC_ALL=C.UTF-8','--',*prog],capture_output=True,text=True,env=env,stdin=subprocess.DEVNULL).stdout
    _,_,port,key=[l for l in o.splitlines() if 'MOSH CONNECT' in l][0].split(); env['MOSH_KEY']=key; cmd=['mosh-client','127.0.0.1',port]
else:
    cmd=['ssh','-F','none','-tt','-p','2222','-i',f'{S}/k','-o','StrictHostKeyChecking=no','-o',f'UserKnownHostsFile={S}/kh','-o','Compression='+('yes' if mode=='ssh-C' else 'no'),'127.0.0.1',' '.join(prog)]
p=subprocess.Popen([py,f'{P}/record.py',f'{mark}.out',str(d['secs']+4),str(d['cols']),str(d['rows']),'-',*cmd],env=env)
while not os.path.exists(mark) or not open(mark).read(): time.sleep(.01)
t0=float(open(mark).read()); time.sleep(max(0,t0+1-time.monotonic())); a=cnt()
time.sleep(max(0,t0+d['secs']-time.monotonic())); b=cnt(); T=d['secs']-1
print(f"{os.path.basename(rec)[:-5]:10}{mode:7}{(b[0]-a[0])/1024/T:8.2f} KB/s {(b[1]-a[1])/T:7.1f} pkt/s",flush=True)
p.terminate(); p.wait()
