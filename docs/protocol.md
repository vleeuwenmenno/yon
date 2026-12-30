# Protocol

Version 1, planned. Reasons are in [design.md](design.md). Numbers are starting values, not measurements.

## Connection

QUIC v1 with TLS 1.3 and the protocol name `fsrsh/1`. Key exchange is X25519MLKEM768 only. Session tickets and early data are off.

The server's certificate is self-signed with its Ed25519 host key. The client checks that key and nothing else in the certificate. The fingerprint is written as in SSH: `SHA256:` and the base64 hash of the public key in SSH format.

## Login

```
client                                          server
  ── hello ──────────────────────────────────────→
  ←────────────── hello, identity, challenge ─────
       (check host key, or ask about it)
  ── login, open, first keystrokes ──────────────→
       (check key proof, account, start session)
  ←───────────────────── accepted, first screen ──
```

| Message | Contents |
|---|---|
| Challenge | 32 random bytes, issued by the login process, used once, valid for 2 minutes |
| Login | User name, and 1 to 3 key proofs |
| Open | What to start: a terminal, a command, or a session to return to |
| Accepted / Refused | Session ID and secret, or a refusal. An unknown user, a wrong key and a blocked account look the same |

A key proof is an OpenSSH `SSHSIG` signature with namespace `fsrsh-login-1` over:

- the challenge
- 32 bytes exported from the TLS connection, label `fsrsh login 1`
- the host key's fingerprint
- the user name

**Before login** a connection may use one stream, 16 KB and 2 minutes, which leaves time to read a fingerprint. At most 64 connections wait at once, and 8 per address. When half are in use, the server makes new clients prove their address first, at the cost of a round trip.

## Channels

| Channel | Direction | Contents |
|---|---|---|
| Control stream | Both | Login, open, resize, title, bell, clipboard, exit status |
| Input stream | To server | Position and bytes. The first position is the last one the server confirmed |
| Screen datagrams | To client | Update number, the update it builds on, last keystroke included, changed cells |
| Screen stream | To client | One update too large for a datagram |
| Confirmations, as datagrams | To server | Number of the newest update the client kept, repeated for every update that arrives late |
| Scrollback stream | To client | Numbered lines, or a count of skipped ones |

Messages are a 4-byte length and `postcard` data. The limit after decompression is 4 MB for a screen update and 1 MB for anything else. A longer message closes the connection. So does a control character in screen text, since it could carry a command for the user's terminal. Each message is compressed on its own.

Titles and clipboard text come from programs on the server. The client strips control characters. Programs may set the clipboard, but never read it.

## Commands

`fsrsh HOST COMMAND` starts no terminal and sends no screens. Standard input, output and error each get a reliable stream of plain bytes, so binary data survives. The exit status follows once output is complete, or 255 if fsrsh itself failed, as in SSH.

Losing the connection does not stop the command. The client reconnects, and both sides continue from the last byte confirmed. Each side keeps at most 1 MB unconfirmed; beyond that, the program waits.

## Returning to a session

The client presents the session ID and its secret after a normal login as the same user. Both are kept only in the client's memory. A new connection replaces the old one.

## Changing the protocol

Until the first release there is no compatibility. After it, an incompatible change gets a new protocol name, and a server supports the current and the previous one. Without a shared version, the client says which side is too old.
