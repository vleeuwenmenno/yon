# Demo

A try-out of how fsrsh should feel. Not the product: there is no daemon, no login of its own, and no review.

```sh
cd poc/demo && cargo build --release
target/release/fsrsh-demo HOST             # like: ssh HOST
target/release/fsrsh-demo --no-predict HOST # the same without instant typing, to compare
target/release/fsrsh-demo stat             # in another terminal: live bandwidth, delay, loss
target/release/fsrsh-demo time HOST        # how long one command takes, against SSH; add -- COMMAND
```

Works with any host where `ssh HOST` logs in with a key and without questions. **Enter ~ .** quits at once.

**How it logs in.** Through your normal `ssh`, so with your existing keys and `known_hosts`. SSH then hands over a one-time key and the server's certificate for the direct connection.

**What it does to the server.** It copies itself to `~/.cache/fsrsh-demo/`, runs as you, and listens on one UDP port from 47433 to 47533, on the NetBird address if there is one. A session whose client vanished ends after an hour. To remove everything: `pkill -f fsrsh-demo; rm -r ~/.cache/fsrsh-demo`.

**What to look for**

- Type commands quickly, straight through Enter. Text after Enter is faint until confirmed.
- Text typed ahead jumps when a command prints output. Is that acceptable?
- Your earlier terminal contents stay where they are. The mouse wheel shows the full history.
- Switch networks, or close the lid for a minute, and keep typing.

**Known gaps**

- Connecting takes as long as SSH, because it starts through SSH. Only the daemon can fix that.
- Resizing the window clears what was on screen from before the session. Scrollback stays.
- Long lines do not rejoin when the window gets wider, and copying them includes line breaks.
- Clickable links, images and coloured underlines are not passed on. The mouse works in programs that use it.
- Uses more data than mosh while typing: about 250 to 310 bytes per key against 190 to 280.

**Tests**

```sh
python3 check.py                                  # same screen and scrollback as running directly (needs tmux)
../out/venv/bin/python real.py HOST demo          # times letters on a real server; also ssh, mosh
../run.sh feel                                    # all tools on simulated links
```
