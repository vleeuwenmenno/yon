"""Write a recording to stdout with its original timing."""
import sys,json,base64,time,os,tty
d=json.load(open(sys.argv[1])); tty.setraw(1); t0=time.monotonic(); open(sys.argv[2],'w').write(str(t0))
for t,b in d['ev']:
    time.sleep(max(0,t0+t-time.monotonic())); b=base64.b64decode(b)
    while b: b=b[os.write(1,b):]
time.sleep(max(0,t0+d['secs']-time.monotonic())+3)
