<img src="assets/icon.svg" width="64" height="64" alt="">

# fsrsh

**Fast Secure Remote Shell**: a remote terminal for bad connections.

> **Status: being built.** Terminals work, for one account at a time and without root: see [Try it](#try-it). There are no packages, no system service and no single commands yet; [docs/plan.md](docs/plan.md) shows how far it is. Nobody outside the project has reviewed its security, so use it only on a private network or VPN.

SSH forwards every byte a program prints. A full-screen program that repaints 60 times a second costs about 700 KB/s over SSH, even when almost nothing on screen changes. When a packet is lost, everything behind it waits.

fsrsh keeps a copy of the screen on both ends and sends only the difference. If the link is slow, it skips straight to the newest screen instead of working through a backlog.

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

## Try it

Needs Rust on the machine where you build, and Linux on both sides.

```sh
cargo build --release      # makes target/release/fsrsh and target/release/fsrshd

# on the server, as yourself; ADDRESS is its VPN address
systemd-run --user --unit fsrshd ~/.local/bin/fsrshd --user --listen ADDRESS
journalctl --user -u fsrshd          # shows the fingerprint of its key

# on your machine
fsrsh -p 4440 myserver               # a name from ~/.ssh/config works
fsrsh stat                           # live bandwidth and latency of running sessions
```

It uses your existing SSH keys and agent, and the server's `~/.ssh/authorized_keys`. The first time, it asks:

```
myserver ([10.0.0.7]:4440) is not known yet. Its key is
  SHA256:…
Compare it with the key fsrshd shows on the server when it starts.
Is it the same, and do you want to go on? (yes/no)
```

Enter `~.` leaves at once and ends the session. Restarting `fsrshd` also ends its sessions; that changes with the system service. To keep it running after you log out, run `loginctl enable-linger`.

Settings are optional, in `~/.config/fsrsh/config.toml`:

```toml
port = 4440                 # for every server

[hosts.myserver]            # what differs from ~/.ssh/config
address = "10.0.0.7"
user = "me"
key = "~/.ssh/id_ed25519"
```

**Planned:** `sudo systemctl enable --now fsrshd` for all accounts on port 444, `fsrsh myserver uptime` for one command, and packages for Arch Linux first, then Debian and Fedora.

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
