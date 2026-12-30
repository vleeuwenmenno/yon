"""Compare final screens row by row with tmux's. usage: compare.py DIR NAME..."""
import sys
def rows(p,h): 
    r=[l.rstrip() for l in open(p,encoding='utf8').read().split('\n')]; return (r+['']*h)[:h]
d=sys.argv[1]
for n in sys.argv[2:]:
    h=int(open(f'{d}/{n}.size').read().split()[1]); t=rows(f'{d}/{n}.tmux',h); filled=sum(map(bool,t))
    for x in ('alacritty','ghostty'):
        r=rows(f'{d}/{n}.{x}',h); bad=[i for i in range(h) if r[i]!=t[i]]
        print(f'{n:13}{x:10} rows unlike tmux: {len(bad):2}/{h} (tmux shows {filled} filled)')
        for i in bad[:8]:
            if n=='features': print('     ',i,repr(r[i][-60:]),'tmux',repr(t[i][-60:]))
