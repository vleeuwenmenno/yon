# Protocol

Version 3. Code: [crates/wire](../crates/wire). Reasons are in [design.md](design.md). Numbers are starting values, not measurements.

## Connection

QUIC v1 with TLS 1.3 and the protocol name `yon/3`. Key exchange is X25519MLKEM768 only. Session tickets and early data are off.

The server shows its bare Ed25519 host key ([RFC 7250](https://www.rfc-editor.org/rfc/rfc7250)), without a certificate: there is nothing else to check, and it saves bytes. The fingerprint is written as in SSH: `SHA256:` and the base64 hash of the public key in SSH format.

## Login

```
client                                          server
  ── hello ──────────────────────────────────────→
  ←──────────────── hello, host key, challenge ───
       (check host key, or ask about it)
  ── login, first keystrokes ────────────────────→
       (check key proof, account, start session)
  ←───────────────────── accepted, first screen ──
```

| Message | Contents |
|---|---|
| Challenge | 32 random bytes, used once. A second challenge means the login was refused; after three the server hangs up |
| Login | User name, session number, 1 to 3 key proofs, and how to start: a new session, or back to one |
| Accepted | Which proof was good |
| Gone / Failed | There is no such session / it cannot start, and why |

An unknown user, a wrong key and an account blocked by yon's settings look the same. On Linux, only after an authorized key is proved does the client get a reason for a refusal from PAM, such as account expiry.

A key proof is an OpenSSH `SSHSIG` signature with namespace `yon-login-1` over:

- the challenge
- 32 bytes exported from the TLS connection, label `yon login 1`
- the hash in the host key's fingerprint
- the user name, the session number, and for a new session its return key, its command, whether it has a terminal, whether the client asked before, whether it lends its SSH agent, and whether it wants only tunnels

The last line keeps a network process in the wrong hands from asking for something else than the user did. It could still lie about the client's address, which `from=` and the log depend on.

**Before login** a connection has one stream, which the server opens, and may send 128 KB for each attempt. It gets 2 minutes, which leaves time to read a fingerprint. At most 64 connections wait at once, and 8 per address, or per /64 network for IPv6. When half are in use, the server makes new clients prove their address first, at the cost of a round trip.

## Returning to a session

The client picks a random 16-byte session number, and makes an Ed25519 key for this session only. It sends the public half when it starts the session. To return, it proves that key, with namespace `yon-return-1`, instead of the user's own. Reconnecting then never needs a passphrase or a touch on a security key, and nothing secret is ever sent.

The number comes from the client because a connection can die just before the server's answer arrives. The client then starts the same session again and gets the one that already runs. With a number from the server, there would be two, and the keystrokes would run in both.

That session may have ended in the meantime, and starting it again would run the command twice. So the client says how long ago it first asked. The server remembers ended sessions for 10 minutes. If this one ended, or the machine started since, or it is too long ago to know, it starts nothing, and the client says that the command may or may not have run.

The server keeps up to 4,096 completion records. When they fill up or a write fails, it keeps the ended session's directory as proof instead. These directories count against that user's quota until the server can record their ends. Returning to a running session needs no new place.

The client keeps the session number and return key only in memory. A new connection replaces the old one.

**Input sent along with a login** is limited to 32 KB, because a refused login throws it away. The rest follows once the client is in.

## Fewer bytes

- **Pace.** A program that keeps drawing gets three updates at once, and then one per round trip, but at least 10 and at most 30 a second. Answers to typing do not wait.
- **Acknowledgements.** The client allows the server to wait 150 ms before it acknowledges, so that this can travel with something else.
- **Building on what was sent.** An update builds on the last confirmed screen, which is a round trip old. If building on the last one *sent* saves more than 100 bytes (48 after 24 consecutive in-order confirmations), it does that instead. After the first sign of a loss it stops for 10 seconds, and longer if it happens again. The update says which older screens the client must still keep.

## Channels

| Channel | Direction | Contents |
|---|---|---|
| Control stream | Both | Login, keystrokes, resize, title, bell, clipboard, input and output of commands, exit status |
| Screen datagrams | To client | Update number, the update it builds on, last keystroke included, changed cells |
| Screen streams | To client | One update too large for a datagram, after an empty message |
| Scrollback stream | To client | Numbered lines, and a count of skipped ones |
| Confirmations, as datagrams | To server | Number of the newest screen the client has, sent for every update that arrives |

Keystrokes carry their position in everything ever typed in the session. The server skips what it already has. On a new connection the client starts again from the last keystroke that a screen included.

Messages are a 4-byte length and `postcard` data. The limit after decompression is 4 MB for screens and scrollback, and 1 MB for anything else. A longer message closes the connection. So does a control character in screen text, since it could carry a command for the user's terminal. Each screen update and each batch of lines is compressed on its own.

Titles and clipboard text come from programs on the server. The client strips control characters from titles, and passes clipboard text on in encoded form. Programs may set the clipboard, but never read it.

## Commands

`yon HOST COMMAND` starts no terminal and sends no screens. Input and output travel on the control stream as plain bytes, each piece with its position, so binary data survives. The exit status, repeated on every new connection, follows once the command and everything it started have closed their output, as in SSH. It is 255 if yon itself failed.

Losing the connection does not stop the command. The client reconnects and says how much output it has; the server says how much input the command took. At most 4 MB of output, of each kind, and 1 MB of input wait to be confirmed. Beyond that, the command waits.

## Tunnels

For each connection to a port of `-L` the client opens a stream. The first message is a host and a port. The session connects to those, as the user, and answers with nothing or a reason. Then everything passes as it is, and each direction can end on its own. The client sends the program's first bytes along with the message, so the first answer takes one round trip.

If a tunnel breaks, the client resets the program's connection, so that half a file is not taken for a whole one. At most 64 tunnels are open at once; more wait. They have the lowest priority of all streams, but on a full link they still make the router's queue longer: [measured](research.md#tunnels).

With `-N` the session runs no program, and lasts until the client leaves.

## The SSH agent

With `-A`, the session makes a socket that only its user can reach, and sets `SSH_AUTH_SOCK`. For each program that connects, the server opens a stream to the client, at most 8 at once. On it are the messages of the [agent protocol](https://datatracker.ietf.org/doc/draft-ietf-sshm-ssh-agent/). The client passes on two: the wish for the list of keys, and for a signature. It refuses all others. Without `-A` the client allows no such streams.

On Linux, up to 8 new agent connections can wait up to 10 seconds for the same session to reconnect. Further requests during that wait are closed. No new request reaches the local agent while the client is offline.

## Inside the server

| Between | Messages |
|---|---|
| Network → login | The client's login, the value exported from TLS, both addresses |
| Login → network | Challenge, accepted, gone or failed. After "accepted", one byte that carries a socket to the session |
| Login → session | Once: shell, environment, and what to start |
| Network → session | A client is there, its messages, its confirmations, and which messages went out |
| Session → network | Messages, updates, scrollback |
| Network ↔ session | Sockets, passed through a second one: one end of each tunnel, and each program that wants the agent |

The network process does not know where tunnels lead. The login process tells the session what the key allows.

A session may be 8 messages and 4 batches of scrollback ahead of what went out. The network process limits queued messages and scrollback together to 16 MiB per connection. Exceeding either limit disconnects that session. Screen updates have a separate 8 MiB allowance so they can be dropped without blocking messages. These limits count encoded frames in the queues, excluding the frame being read, transport buffers and other process memory.

## Changing the protocol

Until version 1.0 there is no compatibility. After it, an incompatible change gets a new protocol name, and a server supports the current and the previous one. Without a shared version, the client says which side is too old.

## Revoking access

Removing a login key prevents new logins with that key. A running session has its own return key. Restarting the network service preserves that session, even after the login key is removed. The default three-day timeout applies only while a session is abandoned.

For immediate revocation, use a separate administrator connection or the local console. Ending a session interrupts its programs and may lose unsaved work.

1. Stop the network service to prevent new connections. Remove the key from every configured key file, including the shared Windows administrator file if applicable.
2. On Linux, use the process list to identify the affected account's `yon-session` processes. On Windows, use Task Manager's Details tab and check the user name and executable path. End those sessions and verify that they have exited. Check for detached programs separately.
3. Restart the service. Confirm the old client cannot reconnect. If the machine itself may have been compromised, keep it isolated for investigation.
