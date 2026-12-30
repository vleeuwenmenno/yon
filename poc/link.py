"""One-way time until the receiver knows state >= k, over TCP vs superseding UDP datagrams. Same clock (loopback + netem)."""
import socket,threading,time,struct,sys
N,I,SZ=int(sys.argv[1]),.05,200
def stats(l,name):
    l=sorted(x*1000 for x in l); q=lambda p:l[min(len(l)-1,int(p*len(l)))]
    print(f"  {name:5} p50 {q(.5):6.0f}  p95 {q(.95):6.0f}  p99 {q(.99):6.0f}  max {l[-1]:6.0f} ms")
def run(udp):
    sent={};seen={};hi=[-1]
    def got(k):
        t=time.monotonic()
        for j in range(hi[0]+1,k+1): seen[j]=t
        hi[0]=max(hi[0],k)
    if udp:
        r=socket.socket(socket.AF_INET,socket.SOCK_DGRAM); r.bind(('127.0.0.1',0)); r.settimeout(3); s=socket.socket(socket.AF_INET,socket.SOCK_DGRAM); s.connect(r.getsockname())
        def rx():
            try:
                while True: got(struct.unpack('I',r.recv(999)[:4])[0])
            except TimeoutError: pass
    else:
        l=socket.create_server(('127.0.0.1',0)); s=socket.create_connection(l.getsockname()); s.setsockopt(6,1,1); r,_=l.accept(); r.settimeout(12)
        def rx():
            b=b''
            try:
                while hi[0]<N-1:
                    b+=r.recv(65536)
                    while len(b)>=SZ: got(struct.unpack('I',b[:4])[0]); b=b[SZ:]
            except TimeoutError: pass
    th=threading.Thread(target=rx); th.start()
    for k in range(N): sent[k]=time.monotonic(); s.send(struct.pack('I',k)+b'x'*(SZ-4)); time.sleep(I)
    th.join(); stats([seen[k]-sent[k] for k in sent if k in seen],'UDP' if udp else 'TCP')
run(0);run(1)
