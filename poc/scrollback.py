"""Can a client add lines to the terminal's own scrollback after newer screens were already shown?
Shows a screen, then delivers two late batches of history. Run inside a terminal; `run.sh scrollback` checks it in tmux."""
import sys,shutil
W,H=shutil.get_terminal_size(); w=sys.stdout.write
screen=[f'live row {i}' for i in range(H)]
def paint(): w('\x1b[H'+'\r\n'.join(r+'\x1b[K' for r in screen))
def history(lines):
    w('\x1b[?2026h')                                   # one atomic update: no flicker
    for i in range(0,len(lines),H):
        part=lines[i:i+H]
        w('\x1b[H'+'\r\n'.join(r+'\x1b[K' for r in part))   # overwrite the top rows with history
        w(f'\x1b[{H};1H'+'\n'*len(part))                    # scroll exactly those rows off the top
    paint(); w('\x1b[?2026l'); sys.stdout.flush()
paint(); history([f'old {i}' for i in range(130)]); history([f'old {i}' for i in range(130,137)]); w(f'\x1b[{H};20H'); sys.stdout.flush()
import time; time.sleep(4)
