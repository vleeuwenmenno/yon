Windows now has a system service. Sessions survive server restarts, and administrators can [use a separate key for elevated logins](https://github.com/vleeuwenmenno/yon#install). Linux reserves capacity for reconnects and ends service sessions on package removal. Both clients limit queued input on slow links.

An early version, for trying out. **Nobody outside the project has reviewed its security yet**, so let the server listen only on a private network or VPN.

- **Server and client, Linux:** [verify the package before installation](https://github.com/vleeuwenmenno/yon#install). Choose the `.deb` (Debian, Ubuntu), `.rpm` (Fedora) or `.pkg.tar.zst` (Arch) for your processor. `amd64` and `x86_64` are PCs; `arm64` and `aarch64` are ARM.
- **Client, macOS:** `brew install vleeuwenmenno/tap/yon`
- **Client and server, Windows:** [verify and run the PowerShell installer](https://github.com/vleeuwenmenno/yon#install). GitHub attests to the origin of the files. Windows may still warn because the executables have no Windows signature.

[How to set it up](https://github.com/vleeuwenmenno/yon#install). Both ends need the same version for now. `SHA256SUMS` has the checksums.

Upgrade both ends to protect hidden input in raw terminal mode. Restart older clients for them to appear in `yon stat`. Its JSON now uses numbers for `kind` and `port` and omits hostnames and destinations.
