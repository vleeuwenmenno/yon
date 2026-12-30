<img src="assets/icon.svg" width="64" height="64" alt="">

# fsrsh

**Fast Secure Remote Shell**: a remote terminal for bad connections.

> **Status: being built.** There is nothing to install yet; [docs/plan.md](docs/plan.md) shows how far it is. To get an idea, there is a [demo](poc/demo/README.md) you can try over your existing SSH login.

SSH forwards every byte a program prints. A full-screen program that repaints 60 times a second costs about 700 KB/s over SSH, even when almost nothing on screen changes. When a packet is lost, everything behind it waits.

fsrsh will keep a copy of the screen on both ends and send only the difference. If the link is slow, it skips straight to the newest screen instead of working through a backlog.

## Goals

- Usable on one bar of mobile signal, and on links as slow and distant as an old satellite connection.
- Typing appears at once, however slow the link. Every keystroke arrives, in order, even if the connection drops in between.
- Runs full-screen programs such as Claude Code, vim and btop correctly.
- Continues in your own terminal screen, as SSH does, instead of taking it over.
- Scrollback in your terminal's own history: the mouse wheel and search work as usual.
- Close to silent when nothing on screen changes.
- Connects in two round trips instead of SSH's twelve or more, also for single commands.
- Survives network changes, sleep and lost signal.
- Post-quantum key exchange, with no option to turn it off.
- Familiar trust: public and private keys, and a fingerprint question the first time you meet a server.
- Installs from a package and runs as a systemd service.
- Shows what it costs: live bandwidth and latency for every session.

## Not goals

- Replacing SSH for file copies or port forwarding. Keep using SSH for those.
- Replacing tmux. No panes, no windows.
- Beating the speed of light. fsrsh can hide round-trip time by predicting keystrokes; it cannot reduce it.

## Planned use

```sh
# on the server, after installing the package
sudo systemctl enable --now fsrshd

# on your machine
fsrsh myserver          # connect with your existing SSH key
fsrsh myserver uptime   # run one command
fsrsh stat              # live bandwidth and latency of running sessions
```

The first connection to a server asks before trusting it:

```
The server 'myserver' is not known.
Its ED25519 key fingerprint is SHA256:…
Continue connecting (yes/no)?
```

Packages are planned for Arch Linux first, then Debian and Fedora.

## Documents

| File | Contents |
|---|---|
| [docs/design.md](docs/design.md) | How it will work, and what is still undecided |
| [docs/protocol.md](docs/protocol.md) | Messages, login and limits |
| [docs/plan.md](docs/plan.md) | What gets built, in which order, and when a step is done |
| [docs/research.md](docs/research.md) | Measurements, existing tools, sources |
| [RULES.md](RULES.md) | What must always hold |
| [HANDBOOK.md](HANDBOOK.md) | How we work, test and decide |

## Licence

[GPL-3.0-only](LICENSE).
