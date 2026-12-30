"""Worst case from the thread: repaint every cell at 60 fps while only a spinner, counter and one text line change."""
import sys,time,shutil
c,r=shutil.get_terminal_size(); w=sys.stdout.write
body=[(f"\x1b[38;5;{(i*7)%200+20}m{i:3} │ \x1b[0m"+("def handler_%d(request, context): return process(request.body, retries=%d)  # note "%(i,i%5))*3) for i in range(r)]
w("\x1b[?1049h"); n=0; words="the quick brown fox jumps over the lazy dog and keeps going ".split()
while True:
    w("\x1b[H")
    for i in range(r-2):
        pre=body[i]; head,rest=pre.split("\x1b[0m",1); w(head+"\x1b[0m"+rest[:c-6]+"\r\n")
    w(("\x1b[33m"+"|/-\\"[n//6%4]+f"\x1b[0m working {n//60}s "+" ".join(words[:n//10%12])).ljust(c)+"\r\n"); sys.stdout.flush(); n+=1; time.sleep(1/60)
