<img src="assets/icon.svg" width="64" height="64" alt="">

# yon

A fast, secure remote terminal for bad connections. *Yon* is an old word for "over there".

> **Status: being built.** Terminals, single commands and the system service work: see [Install](#install). [docs/plan.md](docs/plan.md) shows what is left. Nobody outside the project has reviewed its security, so let it listen only on a private network or VPN.

SSH forwards every byte a program prints. A full-screen program that repaints 60 times a second costs about 700 KB/s over SSH, even when almost nothing on screen changes. When a packet is lost, everything behind it waits.

yon keeps a copy of the screen on both ends and sends only the difference. If the link is slow, it skips straight to the newest screen instead of working through a backlog.

## How it compares with SSH

On a Europe–Japan VPN link with a 266 ms round trip and a hardware security key, yon showed the [first shell screen](docs/research.md#the-real-thing) in **0.68–0.70 s** across three tries. SSH took **3.4 s**. Running [`true` over a new connection](docs/research.md#single-commands) took **0.71 s** with yon and **3.1 s** with SSH.

On a simulated 266 ms link, predicted letters appeared locally in **0 ms at the 95th percentile** in our typing test. Results still have to travel back. Tab completion took 275 ms and Enter to output took 278 ms.

One [package update and install](docs/research.md#fewer-bytes) used **60 KB** with yon, **253 KB** with SSH and **262 KB** with `ssh -C`. Savings depend on the program. Light output already costs little over SSH, and SSH sends extra packets to obscure typing rhythm. Yon does not.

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

- Replacing SSH for file copies, or for opening ports on the server (`ssh -R`). Keep using SSH for those.
- Replacing tmux. No panes, no windows.
- Beating the speed of light. yon can hide round-trip time by predicting keystrokes; it cannot reduce it.

## Install

Run the server on Linux or Windows. Connect from Linux, macOS, Windows, Android or iPhone. You can [download a release](https://github.com/vleeuwenmenno/yon/releases) or build Linux packages with `packaging/build.sh`, which needs Docker and writes to `target/packages`.

**Android and iPhone previews** — Get the [signed ARM64 APK or unsigned IPA](https://github.com/vleeuwenmenno/yon/releases/tag/v0.6.0). See [mobile installation and upgrades](docs/mobile.md) before sideloading.

**Linux** — Download the package for your distribution and processor, plus `provenance.json` from the same release. From 0.5.0 onward, use the [GitHub CLI](https://cli.github.com) to check the package before installing. This example uses Debian or Ubuntu on amd64. Substitute the exact filename and release tag you chose.

```sh
gh attestation verify ./yon_0.6.0-1_amd64.deb --bundle provenance.json --repo vleeuwenmenno/yon --deny-self-hosted-runners --cert-identity "https://github.com/vleeuwenmenno/yon/.github/workflows/release.yml@refs/tags/v0.6.0"
```

Only after verification succeeds, install that same file. Choose one command and adjust the filename for your processor.

```sh
sudo apt install ./yon_0.6.0-1_amd64.deb         # Debian 12, Ubuntu 24.04 or later
sudo dnf install ./yon-0.6.0-1.x86_64.rpm        # Fedora, SELinux untested
sudo pacman -U ./yon-0.6.0-1-x86_64.pkg.tar.zst  # Arch
```

Upgrades preserve sessions. Removing the Linux package ends active system-service sessions. Save your work first and remove yon from another login or the local console.

On a Mac, which gets the client only:

```sh
brew install vleeuwenmenno/tap/yon
```

The following Windows instructions require the first signed release (0.5.0 or later). On Windows 10 or later, use PowerShell. The [GitHub CLI](https://cli.github.com) checks that the files come from this project; you need no GitHub account. If you do not have it, install it and then open a new window:

```powershell
winget install --id GitHub.cli --exact
```

Download the installer, check it, and run it only if it is ours:

```powershell
$version = '0.6.0'
$release = "https://github.com/vleeuwenmenno/yon/releases/download/v$version"
irm "$release/install.ps1" -OutFile install.ps1
irm "$release/provenance.json" -OutFile provenance.json
gh attestation verify install.ps1 --bundle provenance.json --repo vleeuwenmenno/yon --deny-self-hosted-runners --cert-identity "https://github.com/vleeuwenmenno/yon/.github/workflows/release.yml@refs/tags/v$version"; if ($?) { powershell -ExecutionPolicy Bypass -File install.ps1 }
```

It installs the newest version for you alone, after the same check on the programs. Keep `install.ps1`, and run that last command (`powershell …`) again to update. For a certain version, add `-Version 0.6.0`. Versions before 0.5.0 have no signed provenance, so it refuses them.

The check proves that our release workflow on GitHub made the files from that tag. It does not prove that the code is safe. The programs have no Windows signature, so Windows may still warn about them.

On a server, set `listen` in `/etc/yon/yond.toml` to its VPN address, then:

```sh
sudo systemctl enable --now yond                # all accounts, UDP port 444
ssh-keygen -lf /etc/yon/host_key.pub            # the fingerprint that clients will ask about
```

**A server on Windows** is newer and less tested than on Linux. After installing as above, open PowerShell **as administrator**, and give it the VPN address of that machine:

```powershell
yond --install --listen 10.0.0.7
```

This makes a service that starts with Windows, for all accounts that have signed in there before, and opens UDP port 444 for that address only. Keys go where Windows' own SSH server has them, `.ssh\authorized_keys` in the user's folder, one per line. Sessions get PowerShell.

**Administrator access on Windows.** Keys in your own file give ordinary rights even if you are an administrator. A remote shell cannot display a desktop UAC prompt. For an elevated session, use a separate key. On the Windows machine, open PowerShell as administrator and run `yond --allow-administrator "ssh-ed25519 AAAA…"` with that key's full public line.

This grants full access to **any local administrator account allowed by the server**. Keep the key out of your everyday SSH agent. If the client offers both keys together, the administrator key wins. Select exactly one key on the client for each login.

```sh
yon -i ~/.ssh/id_ed25519 user@host
yon -i ~/.ssh/yon_admin user@host
```

To stop new administrator logins with that key, remove its line from `C:\ProgramData\yon\administrators_authorized_keys` as administrator. Existing sessions keep their rights. Programs that need a desktop may still require a local login.

`yond --install` again updates it, and `yond --uninstall` removes it. Updates reject a different `--listen` address. To change it, edit the settings and run `yond --install` again. Settings are in `C:\ProgramData\yon\yond.toml`, and logs in `log` next to it.

**On Linux,** logins use the same keys as SSH, from `~/.ssh/authorized_keys`, and the system's own account rules (PAM). Root cannot log in unless the settings allow it. Restarting or upgrading `yond` does not end sessions; rebooting the machine does.

## Use

Use Ed25519 keys or an SSH agent. P-256 keys can sign only through an agent. Removing a key blocks new logins. See [revoking access](docs/protocol.md#revoking-access) to end existing sessions.

```sh
yon myserver                       # a terminal; names from ~/.ssh/config work
yon myserver uptime                # one command
tar c . | yon myserver 'tar x -C /srv'
yon -t myserver htop               # one command that needs a terminal
yon -L 8080:localhost:80 myserver  # port 8080 here leads to port 80 there; also with a command
yon -N -L 8080:db:5432 myserver    # only the tunnel, until Ctrl-C
yon -A myserver                    # programs there can sign with the SSH agent you have here
yon stat                           # live view of your sessions, commands and tunnels
yon --keys myserver                # which of your keys it will try, and in what order
```

The first time, it asks:

```
NEW SERVER myserver is not known yet ([10.0.0.7]:444)

  Its key is        SHA256:…
  Compare it with   ssh-keygen -lf /etc/yon/host_key.pub on the server

Is it the same, and do you want to go on? (yes/no)
```

Enter `~.` leaves at once and ends the session. If the connection is lost, or you move from Wi-Fi to mobile or to a cable, it continues by itself.

A tunnel survives a change of network. If yond itself restarts, what was going through it breaks, and new connections work again.

**`-A` has a risk, as with SSH:** while you are connected, root on that server can also ask your agent to sign. Use it only with servers you trust, and preferably with an agent that asks you each time.

Settings are optional, in `~/.config/yon/config.toml`, on Windows `%APPDATA%\yon\config.toml`:

```toml
port = 4440                 # for every server

[hosts.myserver]            # what differs from ~/.ssh/config
address = "10.0.0.7"
user = "me"
key = "~/.ssh/id_ed25519"
forward_agent = true        # always -A
```

**Without root,** `yond --user --listen ADDRESS` serves your own account on port 4440. To keep it running:

```sh
systemd-run --user --unit yond -p KillMode=process yond --user --listen ADDRESS
```

## Documents

| File | Contents |
|---|---|
| [docs/design.md](docs/design.md) | How it works, and what is still undecided |
| [docs/protocol.md](docs/protocol.md) | Messages, login and limits |
| [docs/plan.md](docs/plan.md) | What gets built, in which order, and when a step is done |
| [docs/research.md](docs/research.md) | Measurements, existing tools, sources |
| [RULES.md](RULES.md) | What must always hold |
| [HANDBOOK.md](HANDBOOK.md) | How we work, test and decide |

## Licence

[GPL-3.0-only](LICENSE).
