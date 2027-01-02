# Research

## yon compared with SSH, mosh and koh

On a long link, yon opened a shell faster than a fresh SSH connection. Once connected, both yon and mosh could show predicted letters immediately. Completing a filename or getting command output still took about one round trip.

### Real connections and traffic

| Desktop workload | yon | SSH | SSH with compression |
|---|---:|---:|---:|
| [First shell screen](#the-real-thing) | 0.68–0.70 s | 3.4 s | — |
| [Run true on a new connection](#single-commands) | 0.71 s | 3.1 s | — |
| [Package update and install](#fewer-bytes) | 60 KB | 253 KB | 262 KB |

The two timing tests used a Europe–Japan VPN link with a 266 ms round trip and a hardware security key. Reusing an SSH connection avoids much of the startup cost. The traffic row comes from one separate session. SSH sends extra packets to hide typing rhythm. Yon does not. A dash means no comparable measurement.

### Interactive use on a simulated 266 ms link

| Time to see a change | yon | SSH | Tuned SSH | mosh | koh |
|---|---:|---:|---:|---:|---:|
| Shell letters, p95 | 0 ms | 286 ms | 266 ms | 0 ms | 267 ms |
| Letters in back-to-back commands, p95 | 0 ms | 284 ms | 266 ms | 433 ms | 267 ms |
| Letters in vim, p95 | 0 ms | 285 ms | 267 ms | 0 ms | 267 ms |
| Tab to completed filename | 275 ms | — | — | 280 ms | — |
| Enter to command output | 278 ms | — | — | 278 ms | — |
| Ctrl-C during continuous output at 1 Mbit/s | 0.41 s | 8.6 s | 9.2 s | 0.4 s | 1.9 s |

These are separate runs of the same simulated link profile. The yon column uses the [real client](#the-real-thing) and the [system service](#the-system-service) for Ctrl-C. The other columns come from [typing tests](#how-typing-feels) and [completion tests](#after-the-first-real-use). Warm SSH took 272 ms for Tab and 271 ms for output. Tuned SSH also disables typing decoys and changes transport settings.

A displayed 0 ms means local prediction at the timer’s resolution. The server still has to confirm each key and predictions can be wrong. The older tables below distinguish the prototype from yon. We have no matched yon run for every recorded bandwidth workload.

## Original baseline

Measured on 2026-12-29 with `poc/run.sh`. OpenSSH 10.6p2, mosh 1.4.0, quinn 0.11.12, rustls 0.23.49, Linux 7.3.6.

## What we learned

1. The complaint is right about full repaints. At 60 fps they cost about 11.6 KB per frame over SSH.
2. It is not right about everything. For light output, SSH is as cheap as mosh, or cheaper.
3. Mosh already removes most of the waste. It is the bar to beat.
4. UDP helps only when packets are lost. Then it helps a lot.
5. `ssh -C` is weak by design since OpenSSH 10.6, and is due to be removed.
6. QUIC meets our needs: post-quantum only, two round trips to connect, and no lost keystrokes across an outage.
7. For typing in one go, mosh already feels instant. For commands typed straight after each other, it is slower than SSH. [Replaying unconfirmed keys](#how-typing-feels) fixes that in a prototype.
8. QUIC datagrams alone are not enough. On an overloaded link they fell further behind than a stream, until we limited how many screens were on their way.

## Bandwidth

Recorded programs replayed through real `ssh`, `ssh -C` and `mosh` in a network namespace with 133 ms delay each way and no loss. IP bytes in both directions, after the first second, 200×50 terminal.

| Workload | ssh | ssh -C | mosh |
|---|---|---|---|
| Full repaint at 60 fps, few real changes | 697.01 KB/s | 425.10 KB/s | 1.51 KB/s |
| btop | 16.44 | 9.13 | 1.16 |
| Paging through source in vim | 7.85 | 5.07 | 3.11 |
| htop | 2.05 | 1.43 | 1.63 |
| Shell output while typing | 0.94 | 0.89 | 1.08 |
| Idle | 0.00 | 0.00 | 0.05 |

Limits: one run each. Only output was replayed, so upstream keystrokes are not counted. btop and htop vary with system activity: an earlier htop recording cost 5.54, 3.65 and 2.03 KB/s. `sshd` ran with a stubbed `chown`, which does not affect its traffic.

### Claude Code

A real 37-second session in full-screen mode, 135×71, short prompt and answer, replayed the same way:

| | ssh | ssh -C | mosh |
|---|---|---|---|
| KB/s | 0.70 | 0.59 | 0.47 |

The program itself wrote 0.41 KB/s; screen differences, compressed separately, came to 0.14 KB/s before packet headers. Claude Code already sends only what changes, so **bandwidth is not the reason to use yon with it**. Loss, latency and lost connections are. Packet headers are most of the cost: 5 packets a second over SSH.

One short session. Long answers and Claude Code's non-full-screen mode may behave differently.

## Screen differences

A simple encoder run over the same recordings, combining changes within 50 ms. Each update was decoded and checked against the original screen. KB/s of payload only, without packet headers, so not directly comparable with the table above.

| Workload | Program output | Difference | Compressed separately | Compressed with shared history |
|---|---|---|---|---|
| Full repaint | 622.35 | 0.25 | 0.25 | 0.16 |
| btop | 15.73 | 2.01 | 0.89 | 0.66 |
| vim | 7.35 | 6.88 | 3.28 | 2.83 |
| htop | 1.82 | 1.52 | 0.75 | 0.58 |
| Typing | 0.26 | 0.51 | 0.24 | 0.22 |

- Compressing each update separately costs little extra compared with sharing history, and is safer.
- For typing, packet headers outweigh the content. Fewer packets matter more than a better encoder.
- When the whole screen really changes, as in vim paging, differences alone save almost nothing.

## Packet loss

A 200-byte update every 50 ms, 1200 updates. Time until the receiver has that update or a newer one, in ms.

| Link (one way) | TCP p50 / p95 / p99 | UDP p50 / p95 / p99 |
|---|---|---|
| 133 ms, no loss | 133 / 133 / 149 | 133 / 133 / 133 |
| 133 ms, 2% loss | 133 / 369 / 469 | 133 / 133 / 184 |
| 133 ms, 10% loss | 168 / 551 / 753 | 133 / 183 / 184 |
| 150 ms ± 40, bursts of loss | 404 / 7123 / 9536 | 153 / 223 / 379 |

Limits: this compares bare TCP and UDP sockets, not SSH and QUIC. The burst case varies widely: an earlier run gave TCP a p99 of 1222 ms. It is a simulated link, not a mobile network.

Real round trips from a desktop in Europe: Germany 14 ms, Japan 266 ms, no loss in 10 pings each.

## Connecting

`ssh host true` with a key took 3.29 s at a simulated 266 ms round trip, in all five runs: about 12 round trips. A real server 14 ms away took 0.38 s. Name lookup and shell startup files add to this. Rerun with `poc/run.sh connect`.

A command typed 0.5 s after starting `ssh` ran in the remote shell once connected. When the connection failed instead, the local shell ran it.

## How typing feels

Real clients on simulated links. Time from pressing a key to the letter on the local screen, in ms: median / p95. 150 random letters at 60 to 200 ms apart, one run per case. Rerun with `poc/run.sh feel`.

"Tuned SSH" uses an already open connection (`ControlMaster`), `ObscureKeystrokeTiming no`, AES-GCM, BBR and faster retransmission for thin streams.

| | SSH | Tuned SSH | koh | mosh |
|---|---|---|---|---|
| Typing in a shell, 266 ms | 277 / 286 | 266 / 266 | 267 / 267 | **0 / 0** |
| Typing in vim | 276 / 285 | 266 / 267 | 267 / 267 | **0 / 0** |
| Typing in Claude Code | 277 / 287 | 268 / 269 | 269 / 270 | **0 / 0** |
| Commands typed in a row, no pause after Enter | 276 / 284 | **266 / 266** | 266 / 267 | 369 / 433 |
| Commands, waiting for each prompt | not measured | 266 / 266 | not measured | **0 / 182** |
| Shell, 2% loss | 307 / 611 | 266 / 697 | 267 / 533 | **0 / 0** |
| Shell, satellite | 1430 / 2475 | 679 / 1441 | 2398 / 6696 | **0 / 95** |
| Commands in a row, satellite | 1257 / 2085 | **679** / 1418 | 2356 / 8946 | 769 / **977** |
| Ready to use, 266 ms | 3.4 s | 0.6 s | 0.65 s | 3.9 s |
| Ctrl-C during endless output, 1 Mbit/s | 8.6 s | 9.2 s | 1.9 s | **0.4 s** |
| Bytes per key, both ways | 1062 | **180** | 728 | 188 |

- SSH hides typing rhythm with decoy packets. That costs about 900 bytes per key; turning it off saves them and gives up that protection.
- Mosh stops trusting its guesses at every Enter. When typing continues, it does not recover in time. `--predict=always` changed nothing (366 / 431), and `--predict=experimental` was worse (510 / 1162).

**Replay prediction.** The server marks each screen with the last keystroke it contains, and the client replays the rest on top of it. Prototype with real bash and vim, simulated 266 ms, no loss (`poc/run.sh predict`):

| Scenario | Key to screen | Letters that later jumped | Wrong once confirmed |
|---|---|---|---|
| Shell, vim, commands in a row | 0 ms | 0% | 0% |
| Commands that print a line each | 0 ms | 12% (27% at 600 ms) | 0% |
| Password prompt, typed after it appears | nothing shown | – | – |

Letters jump when a command's output pushes the prompt to another line. The password case works because the server can see that the program turned echo off.

Limits: a plain, constant prompt; no loss; no backspace, arrow keys, completion or paste. The [demo](#demo) covers most of this.

## Demo

[poc/demo](../poc/demo/README.md) is a working client and server with replay prediction, native scrollback and automatic reconnection. It starts through SSH and then uses post-quantum QUIC.

**On a real server** in Japan (266 ms), in the user's own fish shell with a two-line prompt, suggestions and abbreviations. Key to screen in ms, median / p95 (`poc/demo/real.py`):

| | SSH | mosh | Demo |
|---|---|---|---|
| Commands in a row | 275 / 286 | 355 / 426 | **0 / 0** |
| Commands that print output | 273 / 286 | 378 / 460 | **0 / 0** |
| Backspace, then more | 281 / 414 | 0 / 0 | **0 / 0** |
| Prompt after | 5.4 s | 4.3 s | 3.8 s |

**On simulated links**, same method as [above](#how-typing-feels):

| | SSH | mosh | Demo |
|---|---|---|---|
| Commands in a row, 266 ms | 276 / 284 | 369 / 433 | **0 / 0** |
| Commands in a row, 2% loss | 318 / 630 | 371 / 434 | **0 / 0** |
| Commands in a row, satellite | 1257 / 2085 | 769 / 977 | **0 / 0** |
| Claude Code | 277 / 287 | 0 / 0 | 0 / 0 |
| Claude Code, satellite | 1333 / 3472 | 0 / 112 | 0 / 0 |
| Ctrl-C during endless output, 1 Mbit/s | 8.6 s | 0.4 s | 0.4 s |
| 400 keys typed through a 30 s outage | all, in order | all, in order | all, in order |
| Bytes per key | 1062 to 1229 | 188 to 279 | 244 to 311 |

- **Letters jump.** In a burst of commands that print output, 19 of 55 letters appeared in one place and then moved. None of the tables shows this; only using it will tell whether it is annoying.
- **Same terminal afterwards.** Screen, scrollback and colours matched running the same commands directly in six cases, among them 6000 fast lines and opening vim (`poc/demo/check.py`, tmux only).
- **Passwords.** Never shown when typed at the prompt, nor when typed ahead after `sudo`. The second relies on recognising commands by name, so an unknown program that asks for a password can still reveal text typed ahead.

Lessons for the design: the server must send a key's confirmation together with the screen that shows it, and after Enter wait a few milliseconds for the prompt. Knowing whether a shell is in the foreground is what makes guessing past Enter safe.

### After the first real use

One user, laptop in Japan to a server in Germany, about 260 ms: "much snappier than SSH", but Tab, new lines in nano and Enter felt slow. The simulated 266 ms link showed the same, and most of it was avoidable:

| | SSH, warm | mosh | Demo before | Demo now |
|---|---|---|---|---|
| Tab until the name is completed | 272 ms | 280 ms | 275 ms | 275 ms |
| Letters typed after a Tab, median | 266 ms | 0 ms | 133 ms | 0 ms |
| First letters of a new line in nano, slowest | 270 ms | 420 ms | 120 ms | 0 ms |
| Enter until the cursor moves | 266 ms | 276 ms | a round trip | 0 ms |
| Enter until the output appears | 271 ms | 278 ms | not measured | 272 ms |

- **After a key we cannot foresee**, such as Tab or an arrow, the demo now reads the line off the next confirmed screen. Before, it guessed only one letter ahead until the next Enter.
- **Editors:** it learns what Enter does from the first one, so that first new line is still slow. So are the first letters after opening a program.
- **Limits:** completions and output come from the server and cannot arrive in under one round trip.

### One command

`yon-demo time HOST`, running `true`, median of 10 (SSH: 5). Real links.

| | Desktop to Japan, 266 ms | Laptop in Japan to Germany, 266 ms |
|---|---|---|
| SSH, new connection | 3.14 s | 4.15 s |
| Demo today, starting through SSH | 3.15 s | 4.16 s |
| Direct, new connection | 0.54 s | 0.54 s |
| Direct, connection already open | 0.27 s | 0.27 s |

"Direct" connects to a waiting session with a one-time key, as a service would allow. A real service adds the `authorized_keys` check, account rules and starting a shell. A new direct connection costs about 7.5 KB.

## The real thing

The first real version, `yond --user` and `yon`, on 30 December 2026.

**Real link,** Europe to Japan, 266 ms, over a VPN, with a key on a security key: first screen after 0.68–0.70 s in three tries, against 3.4 s for SSH and a budget of 0.8 s. A whole session of login banner, one command and exit took about 11 KB.

**Simulated links,** the demo's tests (`poc/feel.sh`). 266 ms unless noted:

| | yon | demo |
|---|---|---|
| Letters in a shell, commands in a row, after Tab, in vim and nano, p95 | 0 ms | 0 ms |
| Tab to completed name | 275 ms | 275 ms |
| Enter to output | 278 ms | 271 ms |
| Ctrl-C during endless output, 1 Mbit/s | 0.28 s | 0.40 s |
| Passwords | never shown | never shown |

Satellite profile, with 600 ms, 5% loss, 64 kbit/s and a 30 s outage: 400 keys typed, all arrived once and in order. Letters appeared at once.

- **Another network.** The client moved from one link to another in the middle of a session. The first key after that took 0.80 s to come back, the next one the normal 0.27 s, all on the same connection. After both links had been down for 7 s, the session continued 1.7 s after one returned.
- **Same terminal afterwards** as running the same commands directly, in all six cases of `tests/same_terminal.py`.
- **A mistake worth remembering.** At first, endless output kept the server so busy that Ctrl-C never arrived. The session has to give way on purpose after every read.
- **Padding is cheap.** Rounding screen updates up to 32 bytes adds 6–22% to the updates and about 3% to all traffic while typing. To 64 bytes it is 26–35%, to 128 bytes 71–103%. The median update is 30 to 42 bytes.

These simulations used one server over one evening. In a later field test, a Linux laptop running yon over NetBird kept its Windows PowerShell session through a change from Wi-Fi to a 5G hotspot (about 10 s to reconnect) and back to Wi-Fi (within 2 s). These are two observations, not typical reconnect times.

## The system service

`tests/service.sh` installs the service in a container with systemd and logs in from outside. All 29 checks pass on Debian 13, Ubuntu 26.04, Arch Linux and Fedora, 30 December 2026.

- **PAM gives each login its own systemd session,** also when it comes from our service. The design depended on it.
- A command keeps running, and all its output arrives, while `yond` is first restarted and then killed.
- Refused as intended: a wrong key, an unknown account, root, an expired account, an account the settings leave out, a link to another user's keys, any login while the settings contain a typo, a 51st session (tested with a limit of 2), and a pipe in place of `authorized_keys`.
- The Fedora container has no SELinux, so that is untested.

**Moving** (`tests/moving.sh`, 266 ms). A program prints the time five times a second and nobody types:

| | Up to date again after |
|---|---|
| From one network to the other | 1.0 s |
| Both networks up | 0.5 s |
| Nothing for 3 s, then another network | 1.0 s |
| `yond` restarted | 2.3 s |
| `yond` crashed and started again | 0.5 s |

**Splitting the server costs little.** Letters still appear at once. Ctrl-C during endless output takes 0.41 s instead of 0.28 s.

## Fewer bytes

`tests/traffic.sh` on 30 December 2026: a 140×45 terminal at 266 ms, all IP bytes in both directions.

| | Before | After |
|---|---|---|
| 40 letters typed | 9.4 KB | 7.3 KB |
| A progress bar, 25 changes a second for 10 s | 36 KB | 14 KB |
| A full-screen animation, the same | 494 KB | 103 KB |
| The animation with 2% loss | not measured | 199 KB |

A real session with `apt update` and an install, before these changes: 60 KB, against 253 KB for SSH and 262 KB for `ssh -C`. SSH sends decoy packets to hide the rhythm of typing; yon does not.

## Tunnels

[tests/tunnels.py](../tests/tunnels.py), simulated, 266 ms round trip, 31 December 2026:

| | |
|---|---|
| First answer through a new tunnel | 0.27 s: one round trip |
| Download | 3.5 MB/s through one tunnel |
| Download during a change of network | Continues, and arrives whole |
| Download when `yond` restarts | Breaks; the next one works after 2.7 s |

**A download does slow down the terminal if it fills the link.** Age of the screen, for a program that prints 5 times a second:

| Link | Quiet | With a download |
|---|---|---|
| No limit | 0.24 s | 0.24 s |
| 10 Mbit/s, short queue in the router | 0.24 s | 0.72 s, at worst 1.8 s |
| 10 Mbit/s, long queue | 0.24 s | 1.2 s, at worst 2 s |

The tunnel has the lowest priority, but that does not help with packets that already wait in the router.

## SFTP over yon

OpenSSH `sftp -D` can run a local wrapper that calls `yon HOST /usr/lib/ssh/sftp-server`. The server path varies by distribution. This uses the binary command channel and requires permission to run that command. No SSH daemon or second encrypted tunnel is involved.

[Run the test](../tests/sftp.py) with `tests/moving.sh python3 sftp.py` after a release build. With 133 ms each way and no added loss, uploading 16 MiB took **9.04 s** (1.77 MiB/s) and downloading took **8.99 s** (1.78 MiB/s). On loopback, a separate check gave 140.6 MiB/s up and 140.7 MiB/s down. Each figure is the median of three fresh connections including startup. Each transfer matched the original random bytes.

These are desktop measurements. We have no SSH baseline for this workload yet.

## Reviews

Two AI models reviewed the code on 30 December 2026. That is no replacement for the external review.

- **GPT-6.3 Astra** covered correctness only, and declined to look for security holes. It found five errors, all fixed: among them a command that could run twice, and a client that waited for ever for an exit status.
- **Gemini 4 Neon** covered both. It found no way in without a valid key, and 21 problems. Four were serious: the touch of a security key could be skipped, a compromised network process could swap the command a user signed for, and one user could block or crash the service for all. All are fixed except one that was wrong: OpenSSH reads `no-pty,pty` as we do (tested). It then checked the fixes and found seven more points, two of them new mistakes in the fixes: two logins at the same moment could share a session, and the memory limit did not hold for large screens. Those are fixed too.

## Single commands

`yon HOST true`, a new connection each time:

| Link | yon | SSH |
|---|---|---|
| Real, Europe to Japan over a VPN, key on a security key | 0.71 s | 3.1 s |
| Simulated, 266 ms | 0.59 s | – |
| Simulated satellite, five tries | 2.2–7.0 s | – |

Random bytes came back unchanged: 5 MB to Japan and back in 3.6 s, and 50 MB on one machine in 0.2 s. Each command costs about 7 KB, most of it the post-quantum handshake.

## Transport experiment

A small client and server using `quinn`, with a pinned server key and an Ed25519 login. "Screens" are random bytes, not a real terminal. Rerun the simulated part with `poc/run.sh transport`.

**Post-quantum only works.** With X25519MLKEM768 as the only allowed key exchange, a client offering plain X25519 is refused during the handshake.

**Connecting**, including login, sending a typed command and receiving a 3 KB first screen:

| Link | Median | p95 | New SSH connection |
|---|---|---|---|
| Real, Japan server (266 ms) | 0.53 s | 0.55 s | 3.14 s |
| Real, laptop in Japan (246 ms) | 0.50 s | 0.51 s | 2.94 s |
| Real, Germany (14 ms) | 0.03 s | 0.05 s | 0.38 s |
| Real, second European server (15 ms) | 0.03 s | 0.05 s | 0.42 s |
| Simulated satellite | 2.7 s | 6.3 s | not measured |

The comparison favours our experiment: it starts no real shell. The slowest of 40 satellite connections took 17.7 s, so lost handshake packets need attention. Real links ran over NetBird, a WireGuard VPN.

**Screen freshness.** How old the newest screen is when it arrives, in ms. A new screen every 50 ms.

| Link | Stream p50 / p99 | Datagrams p50 / p99 | Datagrams with a limit p50 / p99 |
|---|---|---|---|
| Japan, 2% loss, 200 B screens | 133 / 451 | 133 / 183 | 133 / 184 |
| Satellite, 200 B | 868 / 3189 | 336 / 669 | 350 / 1077 |
| Satellite, 1000 B, more than it can carry | 1941 / 4239 | 3504 / 7022 | 637 / 1229 |

Without a limit, screens pile up in the network's own buffers, where we cannot replace them. The limit allows more unconfirmed screens while delay stays low, and halves them when it rises. `quinn`'s BBR congestion control did not solve this: 13 s behind in one run.

The overloaded case varies: a second run gave plain datagrams a median of 7768 ms, and the limited ones 684 ms.

On the real links almost nothing was lost during the test, and all three did equally well. We have not yet tested on a bad real link.

**Outage.** 600 keystrokes typed over 60 s on the satellite link, with no link at all from 15 s to 45 s. In all five runs, each keystroke was applied once and in order. No duplicate ever arrived, because the client first asks what the server already has, so the skipping of duplicates is still untested. Catching up took 6.6 to 12 s after the link returned.

**Idle.** 8.4 B/s with a 25 s keep-alive.

**A trap in `quinn`.** Post-quantum keys split the client's first message over two packets. If the server opens a stream after seeing only the first, it can wait forever. We saw this on simulated and real links. Waiting for `handshake_data()` first gave 1200 of 1200 good connections at 5% loss; without it, 7 connections hung and 4 of 12 runs did not finish.

## Terminal libraries

Recordings replayed through both libraries at 200×50, with final screens compared to tmux 3.8. Rerun with `poc/run.sh terminals`.

| | `alacritty_terminal` 0.26 | `libghostty-vt` 0.2.2 |
|---|---|---|
| Text matches tmux: btop, htop, vim, shell, full repaint, Claude Code (4 moments) | All rows | All rows |
| Same text, colours and styles as each other at up to 200 completed frames per recording | Yes | Yes |
| Wide characters, joined emoji, combining marks, scroll regions | Match | Match |
| Flag emoji such as 🇯🇵 | 2 columns | 4 columns |
| Scrollback kept | Yes | Yes |
| Speed on the full-repaint recording | 338 MB/s | 914 MB/s |
| Unfinished frames (synchronized output) | Held back by the library | Applied at once; we must check for them |
| Written in | Rust | Zig, with a Rust wrapper |
| To build | `cargo` | Also Zig 0.15.2, and Ghostty's source, downloaded during the build unless supplied |

Colours and styles were compared between the two libraries, not with tmux.

## Scrollback

A client can add lines to the terminal's own history after it has already shown newer screens: draw the lines over the screen, scroll them off the top, and redraw the screen, all as one synchronized update. In tmux, 137 late lines in two batches ended up in the right order with the screen intact (`poc/run.sh scrollback`). Other terminals are untested, including whether it moves the view of someone who has scrolled up.

## Compression is a security problem

OpenSSH 10.6 disabled LZ77, the part of zlib that finds repeated text. An attacker who can place text in one channel could recover secrets from another by watching packet sizes, because both shared one compression history. What remains reached a ratio of 0.61 on our repaint recording, against 0.02 for full zlib. OpenSSH 10.7 announces that compression will be removed, and advises applications to compress their own data. [Release notes](https://www.openssh.com/releasenotes.html), [paper](https://arxiv.org/abs/2609.07709) (known to us only through the release notes).

## Post-quantum support

- OpenSSH uses hybrid ML-KEM key exchange by default [since 10.0](https://www.openssh.com/pq.html).
- OpenSSH added ML-DSA + Ed25519 signatures as an opt-in in 10.4, enabled them in 10.6, and prefers hybrid signatures in 10.7. [Release notes](https://www.openssh.com/releasenotes.html).
- `rustls` offers X25519MLKEM768 with its aws-lc-rs provider. [Defaults](https://docs.rs/rustls/latest/rustls/manual/_05_defaults/index.html). To confirm by experiment: that `quinn` negotiates it, and that we can require it.

## QUIC

- Datagrams are not resent when lost, but do obey congestion control. [RFC 9221](https://www.rfc-editor.org/rfc/rfc9221).
- `quinn` supports datagrams, client address changes, keep-alives and custom congestion control. When its send buffer is full it can discard the oldest datagrams, which suits screen updates. [Docs](https://docs.rs/quinn/latest/quinn/).
- A packet every 30 seconds keeps most routers from forgetting a UDP connection. [RFC 9000 §10.1.2](https://www.rfc-editor.org/rfc/rfc9000#section-10.1.2).
- Early data can be replayed by an attacker. [RFC 8446 §8](https://www.rfc-editor.org/rfc/rfc8446#section-8).

## Existing tools

From their own documentation; only mosh was tested.

| Tool | Approach | Gap for us |
|---|---|---|
| [mosh](https://mosh.org/) | Screen sync over UDP, login through SSH, prediction | Visible screen only, no scrollback |
| [tsshd](https://github.com/trzsz/tsshd) | SSH-compatible sessions over QUIC or KCP, roaming, forwarding | Rules out local prediction; its docs do not mention screen sync |
| [koh](https://github.com/gold-silver-copper/koh) | Screen sync over a reliable QUIC stream, in Rust | See [below](#koh) |
| [moshpit](https://docs.rs/crate/libmoshpit/latest) | Rust rebuild of mosh | Classical key exchange by default in the version we found |
| [unmoor](https://alternativeto.net/software/unmoor/about/) | Post-quantum UDP sessions, multipath | Calls itself experimental and unaudited |
| [SSH3](https://datatracker.ietf.org/doc/draft-michel-remote-terminal-http3) | Remote terminal over HTTP/3 | Draft expired |

### koh

The closest project to yon. We read the source of 0.21.1 (MIT, December 2026) and measured [how it feels](#how-typing-feels). It has one maintainer, started in June 2026, and has had no external audit. It was rewritten from about 22,000 lines to about 3,150.

| Topic | koh 0.21.1 | yon plan |
|---|---|---|
| Screen model on the server | Yes, for named sessions only | Always |
| Screen updates | One reliable QUIC stream: skips stale screens, but a lost packet still stalls it | Datagrams, so a lost update is replaced |
| Size of a change | Whole rows, as terminal escape codes, uncompressed | Changed cells, compressed per update |
| Keystroke prediction | No | Yes |
| Scrollback | No | Yes |
| Bandwidth stats | No | Yes |
| Post-quantum key exchange | No: its lock file has rustls with `ring`, which lacks ML-KEM | Required |
| Login | Its own keys and allow list; the user writes their own systemd unit for `koh serve` | SSH keys and `authorized_keys`, with a packaged systemd service |
| Reaching the server | Direct, or through relays and discovery run by others | Direct |
| Keep-alive | Every 2 s for terminals | About every 25 s |
| Reattach | Yes, from any allowed client | Same client; others undecided |

Worth borrowing: one process per session, so sessions survive a server restart; a per-client record of the last screen sent; restoring the user's terminal carefully on exit; and its written threat model.

## Streaming terminal UI on a long link (2027-01-01)

Run `env SEEDS=40 cargo test --release --locked --test bad_link streaming_tui -- --nocapture`. Each tuple gives encoded screen bytes, milliseconds from the last animation interval until the final confirmation, and updates sent. This simulation measures the screen codec and its acknowledgements. It omits network headers, transport traffic and session pacing. Use `tests/traffic.sh poc/out/venv/bin/python` for two-way IP totals.

The test draws 120 frames with a spinner, coloured output, wide and combining characters, a fixed prompt and a resize. Round-trip time is 600 ms. The loss setting also introduces reordering. On the clean link, the same 119 updates took 16,529 bytes with the original sender at `839e5a0` and 14,362 with the new one. Both reached final confirmation in 510 ms after the last interval. To reproduce the baseline, run the same test with the old sender and call `encode()` on its returned update in the test harness.

At 5% and 20% loss the median encoded sizes stayed at 18,618.5 and 12,656.5 bytes respectively across 40 seeds. At 20% loss more frames were skipped. Reducing the threshold for all connections made some lossy runs slower, so the smaller threshold takes effect only after 24 consecutive in-order confirmations. An answer to typing can use one extra slot on links over 200 ms and does not rely on an unconfirmed screen.

Offline startup recordings of Pi, Claude Code and Codex passed the replay checks at 0%, 10% and 50% loss. They cover local rendering, including setup and connection errors. They do not measure a live model response. Recordings stay out of git. The synthetic workload and the synchronized redraw and paste tests run without them.
