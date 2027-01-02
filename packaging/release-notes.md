yon now runs on Android and iPhone. The mobile previews include saved profiles, tunnels, a local shell with network diagnostics, and touch controls. Double-tap for quick actions or hold blank space and drag to move the cursor. Secret insertion requires confirmation. A remote program can imitate a password prompt.

- **Android preview** — Install the signed ARM64 APK. It installs alongside earlier test builds. Transfer your profiles and keys before removing them.
- **iPhone preview** — Sign the unsigned IPA before sideloading. One remote session at a time.
- [Mobile setup and signing details](https://github.com/vleeuwenmenno/yon/blob/v0.6.0/docs/mobile.md). The signed APK has a separate checksum. GitHub attests the unsigned Android input, IPA and desktop files.

An early version, for trying out. **Nobody outside the project has reviewed its security yet**, so let the server listen only on a private network or VPN.

- **Server and client, Linux:** [verify the package before installation](https://github.com/vleeuwenmenno/yon#install). Choose the `.deb` (Debian, Ubuntu), `.rpm` (Fedora) or `.pkg.tar.zst` (Arch) for your processor. `amd64` and `x86_64` are PCs; `arm64` and `aarch64` are ARM.
- **Client, macOS:** `brew install vleeuwenmenno/tap/yon`
- **Client and server, Windows:** [verify and run the PowerShell installer](https://github.com/vleeuwenmenno/yon#install). GitHub attests to the origin of the files. Windows may still warn because the executables have no Windows signature.

[How to set it up](https://github.com/vleeuwenmenno/yon#install). Both ends need the same version for now. `SHA256SUMS` covers the desktop files and IPA.
