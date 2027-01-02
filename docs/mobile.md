# Mobile clients

## Release downloads

Get the [mobile previews for 0.6.0](https://github.com/vleeuwenmenno/yon/releases/tag/v0.6.0). Both are clients. Use a private network or VPN.

- Android 8 or later on ARM64. Install the signed APK. The release app (sh.yon.terminal.mobile) installs alongside local and CI previews. Export profiles from the old app and import them in the new one. Authorize the new device key or transfer the old key separately before removing the preview. Future release APKs use the same signing identity.
- iOS 16 or later. Sign the unsigned IPA with your own identity before sideloading. Keep your team and bundle identifier consistent for updates.

The release APK is signed locally after checking GitHub provenance for the unsigned input. Check the installed signer with `apksigner verify --print-certs FILE.apk`. Its certificate SHA-256 is `d992e2361dfaea2ea491bc2f145022dd43fe051050b5370dc875c8f944f6fdbe`. The signed APK has its own checksum. GitHub provenance covers the unsigned IPA and desktop files directly.

## Android app identities

Starting with Preview 17, launcher labels identify the build. **yon** is the public release (`sh.yon.terminal.mobile`), **yon Preview** is the local preview (`sh.yon.terminal`), and **yon CI** is a disposable test build (`sh.yon.terminal.ci`). Older versions all displayed “yon”. Each app has separate keys, profiles and trusted hosts. Before removing a copy, verify that the one you keep can connect to every machine. Profile exports alone do not preserve keys.

## CI downloads

Open a CI run in GitHub Actions and download the artifact from its summary. The two mobile builds stay there for 14 days.

- **android-arm64** contains the Android client. Each run signs with a fresh disposable key. The CI app installs alongside the local preview with separate data. To replace a previous CI build, uninstall that CI app first. This deletes its device key and requires authorizing a new one. Use the local build below to keep the same key across updates.
- **ios-unsigned** contains the [iPhone preview](#iphone-preview) for iOS 16 or later. Sign it before installation.

## First launch and key protection in Preview 17

On either phone, open **Settings → Help → Welcome guide** to replay setup. New installs show it automatically. Start fresh walks through installing the service on each machine and adding this phone’s public key. Restore lets you import a private key before reviewing profiles. Neither route erases existing data. The local shell works without a server.

Open **Settings → Device key** or **Imported keys** and choose **Key protection**. You can add, change or remove a passphrase without changing the public key on your servers. Enter the current passphrase for a protected key. New passphrases need at least 12 characters. Removing protection leaves the local copy readable to anyone with access to the unlocked app. Protection applies to new logins. It does not lock an open session.

Unlock in the app’s private key prompt. **Save with biometrics** is optional and off by default. Android requires Android 9 or later and a strong biometric. iPhone uses Face ID or Touch ID and needs Keychain access from the signing identity. Changing biometric enrollment can invalidate the saved copy. Keep the passphrase somewhere safe. After saving, the next login asks for biometrics automatically when the key prompt is visible. Cancel to enter the passphrase manually. You can always type it or forget the saved copy in Key protection. There is no passphrase reset for a locked key.

## Preview 18

Both apps bundle Hack Nerd Font Mono regular and bold for the terminal, including folder icons in eza. No server font installation is needed. The privacy policy is under **Settings → Help**. On iPhone, fastfetch shows time since app launch. Android reports device uptime. See the [TestFlight checklist](appstore.md) for the separate distribution build.

## Local shell on both phones

Open **Local shell**. Both apps use the same Rust command interpreter and the same editing keys. Type `help` for the list. Tab completes commands and saved profile names. Use Up and Down for the last 100 commands in this tab, Home and End to move, and Ctrl-C to stop. The house minimizes without cancelling. A stopped network operation may take time to finish its last system call.

- `yon --profiles` lists active profiles. `yon "My laptop"` opens a remote tab using its saved identity. Rename duplicate profiles first. `yon user@host` starts a new connection using the device key. Check new server fingerprints in the app. Use the profile controls for tunnels.
- `fastfetch` shows device information. Try `dig example.com MX`, `nslookup example.com`, `ip addr`, `whois example.com` and `nc -vz example.com 443`. DNS uses the system resolver unless you specify a server. Android before 10 has limited record support. The iPhone resolver may report missing names and missing records alike.
- `ping -c 3 example.com` uses ICMP where allowed and labels its TCP fallback. Use `ping -T 443 example.com` to request TCP. `traceroute example.com` requires ICMP and shows numeric addresses. VPNs and routers may hide hops.
- `curl -I https://example.com` prints headers. `wget -O page https://example.com` saves a new file. Type `curl --help` or `wget --help` for supported options. Downloads are limited to 100 MiB per file and text reads to 1 MiB. The built-in curl identifies itself as a curl client with the yon version. Use `-A` to change it.
- `fast` or `fast --json` measures five TCP connects to speed.cloudflare.com, then sizes three downloads and three uploads from two small probes. Budget up to 31 MB plus overhead. It reports medians and mean absolute change between successive connect times (jitter). Rates exclude TLS setup and include the upload acknowledgement. These short transfers include TCP slow start and can understate sustained speed on fast or distant links. Press Ctrl-C to stop.

### Sustained speed test

Run `speedtest` for a live Cloudflare test. Each direction targets 15 seconds or 250 MB, whichever comes first. The default can use **500 MB plus overhead**. Press Ctrl-C during the three-second countdown or while running. Try `speedtest --mb 10` on mobile data or `speedtest --seconds 30 --mb 1000` for a longer run. The latter can use 2 GB. Both limits apply per direction. Use `--seconds` from 3 to 60 and `--mb` from 1 to 2000.

Three workers share a byte budget and adapt request sizes. The graph samples the combined transfer rate about twice a second. Live upload readings can include buffered writes. Final Mbps adds the three stream rates. Each counts completed HTTPS payloads over its own active time, including connection setup and upload acknowledgements. This keeps a slow last request from adding idle time to the other streams. In-flight requests finish after the timer. A cap marker means the data budget ran out. On fast connections that can happen early.

TCP figures measure new connections to Cloudflare before and during transfers. The display shows median and 95th percentile of successful probes. Jitter is the average absolute change between consecutive idle probes. These measurements depend on the route and test server. Neither command uses FAST.com.

### Files and filters

Try `echo hello | tee greeting | grep hello`, then `cat greeting`. Use up to eight stages. The flat workspace persists between sessions. Only plain filenames are accepted. New files never replace existing ones. Filters implement common options only. For example, `less` prints to scrollback, `awk` supports printing a field, and `tar` creates and lists archives.

Preview 12 replaces Android’s system shell. Old files remain in the previous private work directory and are inaccessible from this console. Neither phone runs arbitrary programs, fish, scripts or package managers. The console workspace sits outside the key and profile directories.

## Android preview

The [Android app](../android/) runs the actual Rust client inside a private pseudoterminal. The terminal view and emulator come from [Termux](https://github.com/termux/termux-app/tree/e61a5bec9cb0a4b69476c35d08381a3ab94c6c4d). The APK contains the client, the terminal and their licenses. No separate Termux installation or desktop relay is needed. This is a local preview for 0.6.0 servers.

1. Connect the phone to the server's VPN. Install the ARM64 APK on Android 8 or later.
2. Open yon and tap **Copy public key**. Later it is in the settings. Append that one line to the intended account's `~/.ssh/authorized_keys` on the server. Keep the existing lines.
3. Tap **New connection**. Enter the VPN address or DNS name, user and port (444 by default). Tap **Connect**. On first contact yon shows **Check this server** in that tab. Compare the fingerprint with `ssh-keygen -lf /etc/yon/host_key.pub` on the Linux server before you tap **Trust and connect**. A tab in the background waits until you open it. A changed key stops login.
4. Tap the terminal to type. Pinch to resize text.

### Move a device key to iPhone

On Android choose **Settings → Device key → Export private key**. If the device key has a passphrase, enter it first. Enter a separate, unique export passphrase of at least 12 characters twice. Transfer the encrypted OpenSSH file privately and use **Settings → Import key** on iPhone. Choose the imported fingerprint when reviewing profiles or editing a profile. No server change is needed for accounts that already accept this key.

Both devices can now use the same identity. Removing the public key from a server revokes both copies. Prefer separate keys when independent revocation matters. Delete the transfer file after testing and keep the passphrase safe. Profile exports never contain keys.

### Tabs and screens

The top bar holds the open sessions. A green dot marks a running session and the filled tab is the one in front. Swipe the tabs sideways when they do not fit. Up to eight can stay open while the app runs.

- The house minimizes the session and shows the profiles. The session keeps running. Tap its tab to resume.
- **×** closes a tab. It asks first when the session is still running, because that disconnects it. An ended session closes at once.
- **+** opens the form for a new connection.
- The gear opens the settings for appearance, keys, and importing and exporting profiles. Back returns to the session you came from.

### Profiles and keys

Tap a profile to connect. Each tap opens another session. Tap its pencil to edit. Hold a saved profile for **Edit**, **Duplicate**, **Archive** or **Delete**. Duplicates share the same key and get a new name. Expand **Archive** below the list and tap a profile to restore, duplicate or delete it. Deletion asks for confirmation. Deleting a profile leaves keys and open tabs alone. In **New connection**, the profile name is only needed to save. The last connection made from the form stays below the profiles until a profile covers it.

**Export** saves all profile names, hosts, usernames, ports, saved tunnels and archive status to a plain JSON file. Treat it as private. **Import** adds profiles after review, including duplicates. Check each destination. Choose a key for the reviewed profiles or leave **Choose later** selected to pick a key individually before connecting. Neither private keys nor trusted host fingerprints travel with profiles.

**Import key** accepts OpenSSH Ed25519 private key files. Start it from the settings or from **Sign in with** in the form, where you also switch keys. Remove an imported copy in the settings. An encrypted file keeps its passphrase protection. The client asks for the passphrase when needed. The original file stays where you selected it. Importing makes a local copy independent of the password manager. The [1Password SSH agent](https://developer.1password.com/docs/ssh/agent/) lists desktop platforms only.

### Saved tunnels

Expand **Tunnels** on a profile and tap **Add tunnel**. Enter the server port and optionally a name, phone port and destination. Choose **Save** or **Save & start**. Tap a saved row to open its tunnel tab. The pencil edits the saved settings and the bin removes them. Changes apply to the next start. Close the tab to stop a running tunnel.

Each profile can store up to 16 tunnels. Duplicating a profile copies its tunnels. Imported tunnels stay closed until you choose a key and start one.

### Preview a development server on Android

1. Start the server in a yon shell. For example, run a web app on port 5173.
2. Open the grid, then **Keypad** and **Tunnel**. Without a shell, fill in the connection form and tap **Open tunnel**.
3. Enter 5173 as the server port. Leave the phone port blank to use the same number or choose a free port. The destination defaults to 127.0.0.1 on the server. You can also enter a hostname or IPv4 address the server can reach.
4. Tap **Start tunnel**. After login, tap **Open http://127.0.0.1:5173**. For HTTPS or a specific path, enter the corresponding URL in your browser.

Each tunnel uses a separate login and tab. Closing that tab stops forwarding and leaves the shell running. The listener binds to the phone's IPv4 loopback address. Other apps on the phone can reach it. Android may suspend or stop yon in the background.

### Terminal controls

Hold a blank spot in the terminal until the arrows appear at the top right. Drag from that spot to send arrow keys. Drag farther to repeat faster, return to the starting point to pause or lift to stop. Hold text to select it. Swipe without holding to scroll.

Tap the grid at the end of the shortcut strip to open the tools. Tap the keyboard icon to return to typing.

- **Keypad** has navigation, function keys and symbols. Customize changes the shortcut strip. Ctrl and Alt modify the next key. Password masks entry on the phone only. Check that the remote program expects hidden input before sending it.
- **Snippets** saves single lines locally in plain text. Tap to insert without pressing Enter. Hold to edit or delete. Keep secrets out of snippets.
- **History** searches the current screen and scrollback, including output. It shows up to 50 matching lines. Previous, Next and Ctrl R ask the remote shell for history. The app keeps no separate log of keystrokes.
- **Themes** changes the palette, text size and font weight for every tab. The settings have the same controls.

The app remembers saved profiles and the last connection details. Its Ed25519 private key is a file in app-private storage excluded from backup. It starts without a passphrase. Anyone with access to the unlocked app can use an unprotected key. Remove the public key from the server to revoke new logins. Uninstalling or clearing app data loses the key and remembered host fingerprints. Android may kill background apps, which loses the in-memory session return key. Changing the system font or display size restarts the app screen and ends open sessions.

### Quick actions on both phones

Double-tap the terminal to open **Secret**, **Paste**, **Ctrl-C** and **Esc**. Change shortcuts or disable the circle in Settings. Both phones have four positions. In Settings open **Double-tap quick circle → Customize shortcuts** to set Top, Right, Bottom and Left. Older Android layouts retain up to four supported actions. Hold blank space and drag for cursor movement. The upper-right arrow fills blue as the repeat speed increases. Secret is available only in remote shells.

On a new server, compare the fingerprint with the one from the server before tapping **Trust and connect**. Choose **Do not connect** if unsure. After a remote shell exits, **Connect again** starts a fresh session. **Back to profiles** returns home. **Show terminal output** reveals the final screen without sending input.

### Secret

This is off by default. Turn on **Fill from password manager** in the settings. The **Secret** button also offers to turn it on at first use. Tunnel tabs do not have it.

1. Open the remote program and check where it expects the secret.
2. Double-tap the terminal and choose **Secret**, or use the keypad. Android shows a connection check immediately. Wait for the password field and check the account and server. If the check fails, the dialog explains why.
3. Choose the entry when prompted, or tap **Use password manager**. Android's autofill service fills the field. You can also type in it.
4. Tap **Insert**. When hidden input is unconfirmed, review the warning and tap **Insert anyway** only if you accept that the secret can appear on screen, in history or in logs. Press Enter yourself.

The local client must report a login that the server accepted after the host key check. The app reads this from the client's private [statistics socket](design.md#measuring). It never looks for a prompt to start from, and every use needs these steps again. The request ends without sending anything when:

- the connection drops or reconnects, or the server has not answered for six seconds
- the cursor's line or the line above it changes
- you switch tabs or the session ends
- two minutes pass

**yon cannot verify the prompt.** The server reports terminal echo settings. These cannot guarantee secrecy. Updated Linux helpers recognize sudo-rs editing a hidden password line with echo off, newline echo and signals enabled while sudo owns the foreground group. Older servers may require the extra confirmation. A remote program can imitate sudo and turn echo off too. Use this only for a program you started and trust. The account shown is the one you logged in with. Inside su, ssh or a container sudo may ask for another. If the connection fails just after **Insert**, the client delivers the text when the same session returns.

yon does not save the password or log it, and asks Android not to offer saving it. Screenshots of the dialog are blocked. Java cannot guarantee that every copy in memory is erased. Your keyboard and autofill service see what they fill. A password starting with `~.` or `~~` is refused because the client reads those as its own [commands](../README.md). Type such a password in the terminal with one extra `~` in front.

### Build on x86-64 Linux

Install the Rust toolchain, JDK 21, Android SDK platform 35, build tools 35.0.0, NDK r28c, Git, curl and zip. Set `ANDROID_HOME` to the SDK root and `ANDROID_NDK_HOME` to the NDK directory. The script downloads the pinned terminal sources and AndroidX annotations. It builds with the workspace lockfile and signs the APK locally.

```sh
rustup target add aarch64-linux-android
android/build.sh
adb install -r target/packages/yon-0.6.0-preview18-arm64-v8a.apk
```

Keep `~/.local/share/yon-android/preview.p12` private and backed up to sign compatible updates. This is a development key with a conventional public test password. Use a separate protected signing process before publishing.

For an x86-64 emulator add the `x86_64-linux-android` target and run `android/build.sh x86_64`. Test with a disposable user-mode server listening on loopback. Use `10.0.2.2` from the emulator. Run `seq 1 200` with the keyboard open. Close and reopen it twice, scroll back and check for missing or repeated numbers. Repeat starting with the keyboard closed. Verify first contact, rejection of a different host key, an unchanged shell PID across server restart, reconnection after an app update and cleanup on disconnect.

## iPhone preview

Open **Settings** with the gear in Profiles. **Import profiles** accepts the same JSON that Android exports. Review destinations before adding them. Choose a key when reviewing the import or in each profile before connecting. **Export profiles** includes archived destinations and tunnel definitions, never private keys or host trust. Hold a profile to duplicate, archive, restore or delete it. Settings also has six terminal themes, text size, bold text, the public device key and OpenSSH Ed25519 key import. Encrypted files keep their passphrase.

If Files ignores taps, open **Settings → Picker stuck? Import from yon folder**. In Files, copy the JSON or encrypted OpenSSH key to **On My iPhone → yon**. Return to yon, tap **Refresh files**, then **Profiles** or **Private key** beside the file. Delete the transfer copy in Files after importing. Keep unencrypted keys out of this shared folder.

To insert a secret, double-tap the remote terminal and choose **Secret**. Enable fill if prompted. Check the destination, use the password field, tap **Insert** and press Return separately. When hidden input is unconfirmed, the same separate **Insert anyway** confirmation applies on both platforms.

Expand **Tunnels** on a saved profile to add or edit a rule directly. In the profile editor, save the profile to keep changes. Tap a rule to connect with that single tunnel bound to iPhone loopback. Open the page inside yon to keep forwarding active. Other apps can reach the port, but iOS can suspend yon in the background. If forwarding stops, reconnect from the profile. Closing the shell stops forwarding.

See [Local shell on both phones](#local-shell-on-both-phones) for commands and controls.

The [SwiftUI app](../ios/Yon.swift) uses the [Rust client](../ios/client.rs) directly. It supports saved profiles, quick connect and up to eight remote tabs. Return to Profiles to open another connection. Tap a tab to switch or use its × to close only that session. Hold and drag to move the cursor. The remote shortcut bar matches Android. On iOS 17 and later, hold an arrow, page key or Del to repeat. Tap the grid to open Keypad, Snippets, History or Themes. **Keypad → Customize** changes the nine shortcuts. The keyboard button returns to typing. Ctrl and Alt modify one key. Swipe down to read earlier output. Tap or type to return to the live screen. History searches the screen and scrollback and asks before inserting a line. Each remote session keeps up to 4,000 lines in memory, fewer for heavily styled output. Full-screen apps using the alternate screen hide scrollback until you leave them. Previous, Next and Ctrl-R use shell history. Snippets are stored in plain text on the phone. Keep passwords out of them. Use Secret only for a program you trust and the profile for tunnels. The local console keeps its line editing and recall buttons.

1. Copy the device public key to the server account’s `~/.ssh/authorized_keys`.
2. Connect with the host, user and port (444 by default). Compare the fingerprint with `ssh-keygen -lf /etc/yon/host_key.pub` on the server before accepting. A changed host key blocks login.
3. To test reconnects, run `tty`, change networks and check the same shell and terminal are still there. Also try locking and unlocking the phone during a command.

The generated Ed25519 key starts as an unencrypted OpenSSH file in the app’s private Application Support folder. The app requests complete file protection and excludes the folder from backup. Anyone using the unlocked app can log in with an unprotected key. Remove its public key from the server to revoke new logins. Deleting the app loses its key. If iOS ends the process, the session return key is lost.

iPhone has one local console alongside up to eight remote tabs. Each tunnel belongs to its remote tab. Android counts local shells and independent tunnel tabs toward its eight-tab limit. Mouse reporting and composing keyboards are unavailable on iPhone. The Linux bridge test covers encrypted login, forwarding, resize and reconnect. Verify new controls on a physical iPhone.

### Keeping the apps compatible

For mobile changes, check both clients and note platform differences here. The iPhone CI job runs [profile transfer tests](../tests/mobile_profiles.swift). Also try importing an Android export on iPhone and back again. Check names with spaces, archived profiles, nondefault ports and saved tunnels. Neither direction should carry identities or start a connection.

### Sideload from Linux

The CI download already contains the compiled app. Extract the artifact ZIP, keeping the IPA intact. Use [xtool](https://xtool.sh/documentation/xtool/installation-linux/) with usbmuxd and a paired iPhone. Unlock the phone, connect over USB and trust the computer. Sign in locally with your Apple Account.

```sh
xtool auth login --mode password
xtool install --usb yon-ios-unsigned.ipa
```

A free [Personal Team](https://developer.apple.com/help/account/basics/about-your-developer-account/) has short-lived provisioning. Keep signing credentials off CI.

### Build on macOS

Select Xcode with the iPhone SDK installed. The build writes `target/packages/yon-ios-unsigned.ipa`. It needs no Apple account.

```sh
rustup target add aarch64-apple-ios
ios/build.sh
```
