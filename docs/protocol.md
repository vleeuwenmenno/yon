# Protocol

Version 1. Built, except [commands](#commands) and the separate login process. Code: [crates/wire](../crates/wire). Reasons are in [design.md](design.md). Numbers are starting values, not measurements.

## Connection

QUIC v1 with TLS 1.3 and the protocol name `fsrsh/1`. Key exchange is X25519MLKEM768 only. Session tickets and early data are off.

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

A key proof is an OpenSSH `SSHSIG` signature with namespace `fsrsh-login-1` over:

- the challenge
- 32 bytes exported from the TLS connection, label `fsrsh login 1`
- the hash in the host key's fingerprint
- the user name

**Before login** a connection has one stream, which the server opens, and may send 16 KB. It gets 2 minutes, which leaves time to read a fingerprint. At most 64 connections wait at once, and 8 per address. When half are in use, the server makes new clients prove their address first, at the cost of a round trip.

## Returning to a session

The client picks a random 16-byte session number, and makes an Ed25519 key for this session only. It sends the public half when it starts the session. To return, it proves that key, with namespace `fsrsh-return-1`, instead of the user's own. Reconnecting then never needs a passphrase or a touch on a security key, and nothing secret is ever sent.

The number comes from the client because a connection can die just before the server's answer arrives. The client then starts the same session again and gets the one that already runs. With a number from the server, there would be two, and the keystrokes would run in both.

Both are kept only in the client's memory. A new connection replaces the old one.

## Channels

| Channel | Direction | Contents |
|---|---|---|
| Control stream | Both | Login, keystrokes, resize, title, bell, clipboard, exit status |
| Screen datagrams | To client | Update number, the update it builds on, last keystroke included, changed cells |
| Screen streams | To client | One update too large for a datagram, after an empty message |
| Scrollback stream | To client | Numbered lines, and a count of skipped ones |
| Confirmations, as datagrams | To server | Number of the newest screen the client has, sent for every update that arrives |

Keystrokes carry their position in everything ever typed in the session. The server skips what it already has. On a new connection the client starts again from the last keystroke that a screen included.

Messages are a 4-byte length and `postcard` data. The limit after decompression is 4 MB for screens and scrollback, and 1 MB for anything else. A longer message closes the connection. So does a control character in screen text, since it could carry a command for the user's terminal. Each screen update and each batch of lines is compressed on its own.

Titles and clipboard text come from programs on the server. The client strips control characters. Programs may set the clipboard, but never read it.

## Commands

Planned. `fsrsh HOST COMMAND` starts no terminal and sends no screens. Standard input, output and error each get a reliable stream of plain bytes, so binary data survives. The exit status follows once output is complete, or 255 if fsrsh itself failed, as in SSH.

Losing the connection does not stop the command. The client reconnects, and both sides continue from the last byte confirmed. Each side keeps at most 1 MB unconfirmed; beyond that, the program waits.

## Changing the protocol

Until the first release there is no compatibility. After it, an incompatible change gets a new protocol name, and a server supports the current and the previous one. Without a shared version, the client says which side is too old.
