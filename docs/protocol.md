# Protocol

Version 2. Code: [crates/wire](../crates/wire). Reasons are in [design.md](design.md). Numbers are starting values, not measurements.

## Connection

QUIC v1 with TLS 1.3 and the protocol name `yon/2`. Key exchange is X25519MLKEM768 only. Session tickets and early data are off.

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

An unknown user, a wrong key and a blocked account look the same.

A key proof is an OpenSSH `SSHSIG` signature with namespace `yon-login-1` over:

- the challenge
- 32 bytes exported from the TLS connection, label `yon login 1`
- the hash in the host key's fingerprint
- the user name, the session number, and for a new session its return key, its command, whether it has a terminal, and whether the client asked before

The last line keeps a network process in the wrong hands from asking for something else than the user did. It could still lie about the client's address, which `from=` and the log depend on.

**Before login** a connection has one stream, which the server opens, and may send 128 KB for each attempt. It gets 2 minutes, which leaves time to read a fingerprint. At most 64 connections wait at once, and 8 per address, or per /64 network for IPv6. When half are in use, the server makes new clients prove their address first, at the cost of a round trip.

## Returning to a session

The client picks a random 16-byte session number, and makes an Ed25519 key for this session only. It sends the public half when it starts the session. To return, it proves that key, with namespace `yon-return-1`, instead of the user's own. Reconnecting then never needs a passphrase or a touch on a security key, and nothing secret is ever sent.

The number comes from the client because a connection can die just before the server's answer arrives. The client then starts the same session again and gets the one that already runs. With a number from the server, there would be two, and the keystrokes would run in both.

That session may have ended in the meantime, and starting it again would run the command twice. So the client says how long ago it first asked. The server remembers ended sessions for 10 minutes. If this one ended, or the machine started since, or it is too long ago to know, it starts nothing, and the client says that the command may or may not have run.

Both are kept only in the client's memory. A new connection replaces the old one.

**Input sent along with a login** is limited to 32 KB, because a refused login throws it away. The rest follows once the client is in.

## Fewer bytes

- **Pace.** A program that keeps drawing gets three updates at once, and then one per round trip, but at least 10 and at most 30 a second. Answers to typing do not wait.
- **Acknowledgements.** The client allows the server to wait 150 ms before it acknowledges, so that this can travel with something else.
- **Building on what was sent.** An update builds on the last confirmed screen, which is a round trip old. If building on the last one *sent* saves more than 100 bytes, it does that instead. After the first sign of a loss it stops for 10 seconds, and longer if it happens again. The update says which older screens the client must still keep.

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

## Inside the server

| Between | Messages |
|---|---|
| Network → login | The client's login, the value exported from TLS, both addresses |
| Login → network | Challenge, accepted, gone or failed. After "accepted", one byte that carries a socket to the session |
| Login → session | Once: shell, environment, and what to start |
| Network → session | A client is there, its messages, its confirmations, and which messages went out |
| Session → network | Messages, updates, scrollback |

A session may be 8 messages and 4 batches of scrollback ahead of what went out. The network process disconnects one that sends more, and keeps at most 16 MB for one, so no session can fill its memory.

## Changing the protocol

Until the first release there is no compatibility. After it, an incompatible change gets a new protocol name, and a server supports the current and the previous one. Without a shared version, the client says which side is too old.
