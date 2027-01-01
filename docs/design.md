# Design

Mostly built: [plan.md](plan.md) shows what exists and what comes next. Evidence is in [research.md](research.md), messages are in [protocol.md](protocol.md), and the order of work is in [plan.md](plan.md).

## The idea

```
 server                                                client
 program → PTY → screen model ── screen updates ──→ screen model → your terminal
                     ↑                                   │
                     └────────── keystrokes ─────────────┘
```

The server runs a terminal emulator with no display. Programs draw into it at any speed they like. The client reports the last screen it received, and the server sends the difference between that screen and the current one.

Three things follow:

- **Redrawing is free.** Repainting identical cells produces no difference, so nothing is sent.
- **Loss does not stall.** Each update builds on a screen the client confirmed. A lost update is replaced by a newer one, not resent.
- **Slow links skip.** The server sends as often as the link allows, always from the newest screen.

Mosh proved this design in 2012, and already meets most of the bandwidth goal. yon exists to add what mosh lacks: **typing that stays instant when commands follow each other**, **connecting in half a second instead of four**, **proper scrollback** and **live bandwidth stats**. It is not expected to use noticeably less bandwidth than mosh.

## Settled

- **Build our own** instead of extending mosh or koh. koh is closest, but differs in transport, login and encryption ([comparison](research.md#koh)).
- **Rust**, for memory safety in code that faces the network, and for its QUIC (`quinn`) and TLS (`rustls`) libraries.
- **A systemd service with its own login**, not a helper started through SSH. Reasons and price under [Security](#security).
- **QUIC**, through `quinn`. The [experiment](research.md#transport-experiment) met our needs for connecting, encryption, idle cost and outages.
- **`alacritty_terminal`** as the terminal emulator. It displayed a real Claude Code session correctly, agreed with `libghostty-vt` in [our test](research.md#terminal-libraries), is memory-safe Rust, and builds with `cargo` alone, which makes distribution packages much easier.
- **Scrollback in the terminal's own history**, not in a separate viewer. See [Scrollback](#scrollback).
- **Single commands are included**, because connecting is the largest gain we measured: 0.54 s against 4.15 s ([test](research.md#one-command)). See [Single commands](#single-commands).
- **UDP port 444** by default. On Linux an ordinary user cannot take over a port that low while the service is stopped. Networks that block it need another port, such as 443.
- **No TCP fallback.** If UDP is blocked, the client says so and suggests SSH.
- **Abandoned sessions** end after 3 days, which survives a weekend. Only the client that started a session returns to it; moving between machines is tmux's job.
- **Linux first**, on both sides.
- **GPL-3.0-only.** Anyone who distributes a changed version must share its source.

## Transport: QUIC over UDP

UDP itself is not faster: with no packet loss, TCP and UDP delivered updates equally fast in our test. UDP wins under loss, because newer data need not wait for older data.

Plain QUIC streams have TCP's problem within each stream, so the kind of data decides the channel:

| Data | Channel | Why |
|---|---|---|
| Screen updates | QUIC datagrams (unreliable) | The next update replaces a lost one |
| Keystrokes, resize | QUIC stream (reliable) | Must arrive once and in order |
| Scrollback, clipboard | Separate low-priority streams | Large, and must not delay the screen |

**Unconfirmed screens are limited.** The client confirms each screen, and the server keeps only a few on their way: more while delay stays low, fewer when it rises. Without this, an overloaded link fills with old screens that can no longer be replaced.

QUIC also provides encryption, congestion control and changing networks mid-session. The alternative is a small custom protocol like mosh's: fewer header bytes, but we would own the security-critical parts.

An update larger than one packet, such as the first paint, gets a stream of its own.

## The server

`yond` is a systemd service listening on one UDP port. It is split so that code facing the internet has no privileges:

| Process | Runs as | Job |
|---|---|---|
| Network | An unprivileged, sandboxed user | QUIC, and passing messages on |
| Login | root. One per connection, started by systemd | Checks the key proof, applies account rules (PAM), starts the session |
| Session | The user logging in | Owns the program, its screen and scrollback. One per session |

The login process does not take the network process's word for who is connecting. Otherwise, breaking into the network process would be enough to become any user. It also issues its own one-time challenge for the client to sign, so a hijacked network process cannot replay an old login. A hijacked network process could still interfere with sessions connected through it.

The host key is made and kept by root; systemd hands the network process a copy. The login process reads the public half itself. If the network process could tell it another host key, it could pass on a proof that a user made for another server.

Sessions live outside the service's control group, so restarting or upgrading `yond` does not kill them. Before it stops, it tells clients to come back. After a crash, the next server recognises their packets, because it derives the same secrets from the host key, and tells them that the connection is gone. Nothing survives a reboot of the machine.

**Starting a session.** The login process runs the PAM account and session rules under the service name `yon`. PAM's systemd module then gives the session its own scope, as it does for `sshd`. The login process stays until the session ends, to close it properly. The session process runs as the user from its first instruction. It listens on a socket under `/run/yon/sessions/`, which only root can enter; the login process passes a connected socket to the network process after a successful login.

Without root, `yond --user` starts the same login program itself, as the same user, and skips PAM.

**On Windows** there are the same three programs:

| Part | Runs as | How the others reach it |
|---|---|---|
| `yond`, a service | `NT SERVICE\yond`, an account without rights | UDP |
| `yond-login`, a service, with one process per connection | The system | A named pipe that only `yond` can open. Its name is one that Windows reserves for administrators, so nobody can pose as it |
| `yon-session` | The user | A port on the machine itself, and a secret that both ends prove to know |

The login process makes a session without a password, which Windows calls "service for user" and OpenSSH does too. Such a session cannot use the user's saved passwords, so network drives may ask for one. Accounts must be of the machine itself, not of a domain, and someone must have signed in to them before.

The program runs in a pseudoconsole (ConPTY). To know whether typed text is shown, the session looks at that console now and then. If it cannot, it assumes that it is not, because it could be a password. Windows has no hangup: when the user leaves, the console closes, and programs without one are ended.

**The environment** matches SSH: the user's login shell and home directory, `LANG` and `LC_*` from the client if the server has that language and otherwise its own, and `SSH_CONNECTION`, `SSH_CLIENT` and `SSH_TTY`, because prompts use them to show the host name. `TERM` is `xterm-256color` with `COLORTERM=truecolor`, whatever the local terminal is, because programs talk to the server's screen model.

**Settings** are in `/etc/yon/yond.toml`: address, port, allowed users and groups, root login, where `authorized_keys` files are, whether tunnels and the SSH agent may be used, and session lifetime. There is no default address until the security review. An address may appear later than the service starts, as with a VPN. An unknown setting stops the service from starting, so a typo cannot silently weaken it.

## Packages

One package holds the client, `yond` and its systemd unit. The service stays off until enabled, including on Debian, where packages normally start their services.

Order: Arch (`PKGBUILD`), Debian (`.deb`), Fedora (`.rpm`).

## Security

**Why not log in through SSH?** Mosh does, and it is safer: no new daemon, no new login code. We chose our own service because it works without SSH running, uses one fixed port, reconnects without a new login, and is managed like any other service. The price is that yon becomes a security-critical program exposed to the network. That is why the server is split up, and why an external review comes before we recommend it to others.

**Trusting the server.** Each server gets its own key at first start. The client shows the fingerprint of an unknown server and asks before continuing, then remembers it in `~/.config/yon/known_hosts`. If the key later changes, the connection stops. The key is separate from the SSH host key, so a flaw in yon does not expose the server's SSH identity.

On Unix, the client accepts a regular `known_hosts` file owned by the user or root. The same owners are allowed for its directory. Neither may be writable by group or others. Private key files must also deny group and others all access. Public keys can still select keys held by the agent.

On each Linux service start, the private host key must belong to root and allow no access to group or others. Restore a matching pair if the keys disagree or the private key is missing. A missing public key is rebuilt from the private key. Replace any private key that others could have copied.

**Trusting the user.** Existing SSH keys work, directly or through `ssh-agent`, and the server reads `~/.ssh/authorized_keys`. The client signs the login process's challenge together with a value unique to this connection, so a proof cannot be reused elsewhere. The signature uses OpenSSH's `SSHSIG` format with yon's own namespace, so it can never pass as an SSH login.

**A locked password does not block keys,** as with OpenSSH and PAM: many cloud images lock it on purpose. To block an account, let it expire (`usermod -e 1`). Existing sessions continue, as with SSH.

**Security keys must be touched** if they are of the `sk-ssh-ed25519` kind, as OpenSSH demands. The `sk-ecdsa` kind does not work yet, because of an error in the `ssh-key` library.

**One user cannot lock out the others.** By default each account can have 50 sessions. The Linux service allows 512 total, with extra login slots for reconnects. A login process gives the user's files 10 seconds. It counts as a waiting connection until it ends.

**Coming back needs no key.** For each session the client makes a key of its own, kept only in memory, and proves that one when it returns. Otherwise every lost connection would ask for a touch on a security key.

**Which key.** A server that rejects a key costs a round trip, so the client sends up to three proofs at once. It starts with the key that worked last time. A key that needs a touch or a passphrase is used only if it is the configured one or no other key works.

**Names from `~/.ssh/config` work.** The client asks `ssh -G HOST` for the address, user and key files. The SSH port is ignored. A host behind `ProxyJump` or `ProxyCommand` is refused with an explanation. Hosts can be overridden in `~/.config/yon/config.toml`.

Rules for sharing `authorized_keys`:

- Entries can carry limits such as `command="backup"` or `from="10.0.0.0/8"`. Ignoring one would turn a backup key into a full shell.
- `from`, `expiry-time`, `command`, `no-pty`, `pty` and `restrict` are enforced. Host names in `from` are not looked up, so they never match. So are `permitopen`, `no-port-forwarding`, `no-agent-forwarding` and their opposites. Options about what yon does not have, such as X11, are accepted. Any other refuses the key.
- Limits in `sshd_config`, such as `AllowUsers`, do not apply to yon. It needs its own settings. Root login is off by default.

**Post-quantum** (also called quantum-safe) covers two separate parts:

| Part | Threat | Plan |
|---|---|---|
| Key exchange | Traffic recorded today, decrypted later | Required from the first version: X25519 + ML-KEM-768 in the QUIC handshake |
| Identity keys | Forged identity, which needs a quantum computer during login | Ed25519 first. ML-DSA + Ed25519 next: OpenSSH has it, and so does the Rust `ssh-key` library, still in preview |

**Compression** is limited to a single update at a time. This gives up some savings, but avoids history shared across updates. One leak remains: attacker-controlled text and a secret can appear in the same update. See the open questions.

**Timing.** Packet timing can reveal typing rhythm. OpenSSH hides it with extra packets, which cost bandwidth. yon does not hide it. **Planned:** a setting that does.

**Tunnels** are made by the session, as the user, so the machine's rules for that user hold. A key that may only run one command can still make tunnels, as with SSH, unless it has `restrict` or `no-port-forwarding`.

**Lending the SSH agent** lets root on the server sign as the user for as long as the connection lasts. So it is off by default, yon does not take `ForwardAgent` from `~/.ssh/config`, and the client says when the agent is asked to sign.

**When the machine stops,** systemd tells `yond` before it stops it, and `yond` tells the clients. They end at once, because their sessions will not come back. When only `yond` stops, they wait for it.

## Typing on a slow link

Europe to Japan took 266 ms per round trip in our test. A geostationary satellite takes about 600 ms. No protocol changes that, so typing must not wait for it. Two mechanisms work together.

**Prediction makes it feel instant.** The server marks each screen with the last keystroke it contains. The client draws that screen, then replays every later keystroke on top. Each new screen starts from the truth again, so a wrong guess cannot linger, and typing stays instant across Enter, where mosh falls back to a full round trip ([prototype](research.md#how-typing-feels)). For a program reading a line at a time, the client stops predicting when the program turns echo off. After Enter, the client guesses the next prompt from earlier ones, but only when a shell is in the foreground, and never after commands such as `sudo` that may ask for a password. The [demo](research.md#demo) does all of this. Text typed ahead of the next prompt is faint until confirmed; other guesses look normal, because they were almost never wrong. This works for typing and editing a line. It cannot work for a command's output, or where the program does not echo, such as password prompts.

**A letter must be shown before the next one is guessed,** where the kernel cannot tell us. A program that reads key by key, such as a shell, an editor or `read -sn1`, turns the kernel's echo off and may or may not show what is typed. The server cannot see which, so it only reports that the program reads keys. The client then waits until a letter appears at the cursor. A space or an asterisk does not count, because it may stand for a hidden letter. After Enter, Tab, an arrow up or down, or when the cursor moves by itself, the next field may hide what the last one showed, so the client waits again. The client also predicts in two familiar places, a shell at a prompt like the one before, also after `cd`, and a new line in an editor that already made one the same way. If the server cannot look at the terminal at all, nothing is guessed.

The price is one round trip for the first letters in a new session, at a prompt that looks different from the last one, and in each new field of a full-screen program. We chose that over showing the start of a password. Prediction can still show text typed before a question appears, while a program switches echo off, or at a hidden question that resembles the shell prompt. Use `--no-predict` when entering sensitive text.

**An input log makes it safe.** The client numbers every keystroke and keeps it until the session process confirms it. After a lost connection it resends what is unconfirmed, and the session skips what it already has. QUIC alone is not enough: it guarantees delivery only while its connection lives.

So you can type a command, press Enter, type the next one, and lose signal in between. When the link returns, everything runs once, in order, and the screen jumps to the newest state.

Limits:

- If the server reboots, the session is gone. The client then says how many keystrokes were not delivered, but does not show them, since they may include a password.
- Keys typed ahead go to whatever program is running when they arrive, exactly as in SSH.
- Programs can be slow to read. Input waits in the session process, because the kernel's own terminal buffer is small and would drop the excess.
- The log has a size limit. When it is full, the client refuses more input visibly instead of dropping it.

## Typing before the connection is ready

With SSH you can type a command while it is still connecting, and it runs once the shell appears. That is a side effect: the local terminal holds the text until `ssh` starts reading it. yon makes it a feature.

- **Typing works from the first moment.** `yon` reads the keyboard as soon as it starts, and the text goes into the same input log as everything else.
- **Nothing is sent until the server has proved its key** and the login is under way.
- **If the connection fails, the text is dropped, and yon says so.** With SSH, it falls through to the local shell and runs on your own machine ([test](research.md#connecting)).
- **Early text never answers a question.** If yon has to ask about a fingerprint or a key passphrase, text typed before the question is kept for the shell, not used as the answer. With a command to run there may be no shell, so on Linux and macOS that text is dropped.
- **Early text is visible.** The client cannot know that a password prompt is coming. Do not type a `sudo` password ahead.

**Connecting should take about two round trips.** SSH took about twelve in our test. An [experiment](research.md#transport-experiment) to a real server in Japan took 0.53 s, against 3.14 s for SSH. In QUIC, the first round trip agrees on keys, proves the server's identity and delivers the login challenge. The client answers with its key proof and everything typed so far. The second round trip brings back the first screen. This needs no replayable early data.

Post-quantum keys add to that on very slow links: ML-KEM-768 alone is about 2.3 KB, which takes 0.3 seconds at 64 kbit/s and about 2 seconds at 9.6 kbit/s.

## Scrollback

Lines that scroll off the server's screen are numbered and sent in order on a low-priority stream, so they never delay the screen or typing. The client adds them to the local terminal's own history ([tested](research.md#scrollback)), where the mouse wheel, search and copying work as usual.

- **History can only grow at the end.** Terminals offer no way to insert older lines above existing ones, so lines are always sent in order, never "older ones later on request".
- **Huge output is cut.** If a command prints more than the link can carry, the server keeps the newest lines up to a limit, and history shows how many were skipped.
- **Reconnecting** continues from the last line the client confirmed.
- **Full-screen programs** such as vim, and Claude Code in full-screen mode, keep their own history, exactly as over SSH. Scrolling inside them still takes a round trip.

## Single commands

`yon HOST COMMAND` runs a command without a terminal, with separate output and error streams and the command's exit status, so it works in scripts and pipes. Unlike SSH, it survives a lost connection. If the user stops it with Ctrl-C, the command gets a hangup; SSH leaves it running. A command that is meant to go on needs `nohup`, as in a terminal.

A question, about a fingerprint or a passphrase, goes to the terminal even if input and output are pipes. Without a terminal, the command fails with an explanation.

Two round trips are the minimum for a new connection, because keystrokes and commands are never sent as replayable early data. **Planned:** to get to one, the client keeps a connection open in the background for 10 minutes after its last use. While it is open, any program running as you on your machine can use it without your key's passphrase, as with SSH's `ControlPersist`. It can be turned off.

## Character widths

The server's emulator and your terminal can disagree on how wide a character is, for example for flag emoji. The client therefore places text at explicit positions, so a disagreement cannot shift the rest of the line.

**Not passed on:** images, the extended "kitty" keyboard protocol, questions about the terminal's colours, and changes to its colour palette. Programs are told these are missing, or get no answer.

**Same screen, not a new one.** A session continues in the user's terminal below what is already there, as SSH does. It never switches to a separate full screen the way mosh and tmux do, unless the program inside asks for one.

## Changing networks

QUIC continues when the client's address changes, as soon as the server hears from the new one. The client therefore listens for news about addresses and routes from the kernel, and sends a packet at once. If nothing comes back within three round trips, it makes a new connection next to the old one. It does the same after sleep, and when typed keys get no answer for 4 seconds.

## Idle sessions

When nothing changes, only a keep-alive is sent. Its interval is set by routers, which forget quiet UDP connections: RFC 9000 suggests 30 seconds. We start at 25. That measured 8.4 B/s, or about 30 KB per hour.

SSH sends nothing at all when idle. It cannot notice a dead link either.

## Measuring

Each client opens a Unix socket in `$XDG_RUNTIME_DIR/yon/`. On Windows it is a local port, and a file that only the user can read holds a secret that must be shown first. `yon stat` connects to it and shows, live:

- bytes per second each way, now and over the last minute
- how much of that is screens, scrollback, typing and tunnels, and how much is packaging
- for each tunnel: connections, bytes so far and bytes per second
- how much the programs printed, compared with what yon sent. The client asks the server only while someone looks
- round-trip time, packet loss, reconnects
- how long keys take to appear, how many guesses were wrong, and how long the oldest key has been waiting

In a terminal this is a live view, made with [ratatui](https://ratatui.rs). In a file or pipe it is plain text, once. All of yon's own words use the 16 colours of the user's theme, and none in a file or if `NO_COLOR` is set.

Sessions are identified by the local client PID and tunnels by local port. Hostnames, addresses and tunnel destinations stay out of statistics. The JSON `kind` field is 0 for terminals, 1 for commands and 2 for tunnels only.

The same socket offers line-delimited JSON (`yon stat --json`), so benchmarks and people read the same numbers. Benchmarks also count bytes at the network interface, to check yon's own accounting.

## Budgets

Targets, not results. Measured at 266 ms round trip on a 200×50 terminal, after the first second.

| Workload | SSH today | mosh today | yon target |
|---|---|---|---|
| Full repaint at 60 fps | 697 KB/s | 1.51 KB/s | ≤ 1.5 KB/s |
| btop | 16.4 KB/s | 1.16 KB/s | ≤ 1.2 KB/s |
| Shell output while typing | 0.94 KB/s | 1.08 KB/s | ≤ 0.9 KB/s |
| Paging in vim | 7.85 KB/s | 3.11 KB/s | ≤ 3.1 KB/s |
| Idle | 0 | 0.05 KB/s | ≤ 0.01 KB/s |
| Update age, 2% loss, p99 | not measured | not measured | ≤ one-way delay + 100 ms |
| Connect to first screen, known server | 3.4 s | 3.9 s | ≤ 0.8 s |
| Single command, new connection | 3.1 s | – | ≤ 0.7 s |
| Single command, open connection | 0.27 s | – | ≤ 0.35 s |
| Keystroke shown, typing in one go | 277 ms | 0 ms | ≤ 20 ms |
| Keystroke shown, commands in a row | 276 ms | 369 ms | ≤ 20 ms |
| Ctrl-C during endless output, 1 Mbit/s | 8.6 s | 0.4 s | ≤ 0.6 s |
| Keystrokes lost or repeated, satellite profile with outage | – | not measured | 0 |

## Open questions

Nothing on this list blocks writing code.

1. **Secrets and compression.** Is padding updates enough? It is cheap: rounding up to 32 bytes adds about 3% to the traffic of typing ([test](research.md#the-real-thing)). But it only blurs the size. Decide with the reviewers.
