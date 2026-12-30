# Build plan

Each step ends in something that runs and is tested. The demo stays in `poc/` as a reference; its code is rewritten, not imported.

## Code

| Crate | Contents | Runs as |
|---|---|---|
| `fsrsh-screen` | Terminal model, updates, scrollback, prediction. No network, no files | Anywhere |
| `fsrsh-wire` | Messages, login proofs, QUIC setup | Anywhere |
| `fsrsh-local` | Messages between the server's processes, its settings | The server |
| `fsrsh` | The client | You |
| `fsrshd` | Network process | Unprivileged |
| `fsrshd-login` | Checks logins, starts sessions. Small, with few dependencies | root |
| `fsrsh-session` | Owns one program and its screen | The user logging in |

`unsafe` code is forbidden except in one small module per program that needs it for terminals and processes.

## Steps

**1. Screen core.** Done, in [crates/screen](../crates/screen): 13 million fuzzing runs in an hour without a crash.
Done when: every recording replays to the same screen on both sides with random loss, and fuzzing for an hour finds no crash.

**2. A usable session, without root.** Done, in [fsrsh](../crates/fsrsh), [fsrshd](../crates/fsrshd), [wire](../crates/wire) and [session](../crates/session): [results](research.md#the-real-thing). Left: a phone hotspot.
`fsrshd --user` serves only the account that starts it. Includes the host key question, existing SSH keys and agent, `~/.ssh/config` names, reconnecting, scrollback and prediction.
Done when: it replaces the demo, the first screen from Japan arrives in 0.8 s, and no keystroke is lost or repeated on the satellite profile.

**3. The system service.** Done, in [login](../crates/login) and [packaging](../packaging): [results](research.md#the-system-service).
The three-process split, PAM, the systemd units and account rules.
Done when: several accounts can log in, restarting `fsrshd` leaves sessions running, and the tests under [Attacks](#attacks) pass.

**4. Single commands.** `fsrsh HOST COMMAND` is done: [results](research.md#single-commands). Keeping connections open is not.
Done when: from 266 ms away, `true` takes at most 0.7 s on a new connection and 0.35 s on an open one, and binary data passes both ways unchanged.

**5. Packages.** Arch and Debian packages build and work. Left: Fedora, manual pages, and tests of upgrading and removing.
Done when: each package installs, upgrades and is removed cleanly in a fresh virtual machine, with SELinux enforcing on Fedora.

**6. Other people.** Two AI models have [reviewed](research.md#reviews) the code; people have not.
External security review, and weeks of daily use on bad mobile links.

**After that:** output made compact for AI agents, and limits on what an agent may run.

## Attacks

Tests that must fail to get in, from step 3 on:

- a proof replayed on another connection, for another user, or on another server
- a challenge used twice or after it expired
- an SSH signature offered as an fsrsh proof, and the reverse
- `authorized_keys` that others can write to, or that links to another user's file
- a restricted key asking for more than its restriction allows
- locked, expired and not-allowed accounts, and root
- a network process that is fully controlled by the attacker, asking the login process for a session
- another local user reaching a session's socket
- thousands of connections that never log in, while a real user connects

## Still to find out

| Question | When |
|---|---|
| Moving between two networks works in simulation. Does it on a real phone? | First trip outside |
