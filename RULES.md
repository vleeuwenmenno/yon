# Rules

A change that breaks a rule does not merge. To change a rule, edit this file in its own commit and say why.

## Security

1. No home-made cryptography. Use established protocols and maintained libraries.
2. Key exchange is always hybrid post-quantum. There is no classical fallback and no flag to allow one.
3. Before a client has proved its key, the server parses only the transport handshake and that proof. Nothing running as root reads the network; the root login process accepts only small, fixed-format messages from the network process.
4. Compression never shares state between sources: not between sessions, channels, or directions. OpenSSH had to disable LZ77 over this ([research](docs/research.md#compression-is-a-security-problem)).
5. Keystrokes are never sent as replayable early data (0-RTT).
6. Terminal contents and keystrokes never appear in logs, metrics, or crash reports.
7. The stats socket is readable only by its owner and exposes numbers, never content.
8. Every parser that reads network or program output is fuzzed.
9. A changed server key always stops the connection. No flag skips the check.
10. Login is by key only, never by password.
11. The SSH agent is lent only when the user asks, for listing keys and signing, and never longer than the connection.
12. An `authorized_keys` entry with a restriction yon does not enforce is refused, never treated as unrestricted.

## Bandwidth and latency

13. Every performance claim links to a reproducible benchmark.
14. Bandwidth means IP bytes in both directions, including headers and acknowledgements.
15. Compare against mosh as well as SSH. Beating SSH alone proves little.
16. A change that breaks a [budget](docs/design.md#budgets) needs the budget changed first.
17. Slow links drop old screens, never the newest one. No queue grows without a limit.

## Correctness

18. After the link settles, the client's screen equals the server's screen exactly.
19. Keystrokes arrive once and in order, including across a reconnect. If that becomes impossible, the user is told that input was not delivered.
20. Unsupported terminal features are listed in the docs, not silently mangled.

## Scope and writing

21. yon does interactive terminals, single commands, tunnels to ports the server can reach, and lending out the SSH agent. File copies, and ports opened on the server, stay with SSH.
22. Installing a package never opens a port. Starting the server is the administrator's choice.
23. Docs describe what exists. Anything planned is marked as planned.
24. Each fact lives in one file; other files link to it.
