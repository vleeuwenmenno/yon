# Mobile clients

## CI downloads

Open a CI run in GitHub Actions and download the artifact from its summary. The two mobile builds stay there for 14 days. They are excluded from desktop releases.

- **android-arm64** contains the Android client. Each run signs with a fresh disposable key. The CI app installs alongside the local preview with separate data. To replace a previous CI build, uninstall that CI app first. This deletes its device key and requires authorizing a new one. Use the local build below to keep the same key across updates.
- **ios-diagnostic-unsigned** contains a diagnostic app for iPhone running iOS 16 or later. It checks cursor movement in the terminal model and creates the QUIC client configuration offline. It cannot connect to a server. A stock iPhone requires signing and provisioning before installation.

## Android preview

The [Android app](../android/) runs the actual Rust client inside a private pseudoterminal. The terminal view and emulator come from [Termux](https://github.com/termux/termux-app/tree/e61a5bec9cb0a4b69476c35d08381a3ab94c6c4d). The APK contains the client, the terminal and their licenses. No separate Termux installation or desktop relay is needed. This is a local preview for 0.5.0 servers.

1. Connect the phone to the server's VPN. Install the ARM64 APK on Android 8 or later.
2. Open yon and tap **Copy public key**. Later it is in the settings. Append that one line to the intended account's `~/.ssh/authorized_keys` on the server. Keep the existing lines.
3. Tap **New connection**. Enter the VPN address or DNS name, user and port (444 by default). Tap **Connect**. Compare the fingerprint with `ssh-keygen -lf /etc/yon/host_key.pub` on the Linux server before answering yes. A changed key stops login.
4. Tap the terminal to type. Pinch to resize text.

### Tabs and screens

The top bar holds the open sessions. A green dot marks a running session and the filled tab is the one in front. Swipe the tabs sideways when they do not fit. Up to eight can stay open while the app runs.

- The house minimizes the session and shows the profiles. The session keeps running. Tap its tab to resume.
- **×** closes a tab. It asks first when the session is still running, because that disconnects it. An ended session closes at once.
- **+** opens the form for a new connection.
- The gear opens the settings for appearance, keys, and importing and exporting profiles. Back returns to the session you came from.

### Profiles and keys

Tap a profile to connect. Each tap opens another session. Tap its pencil to edit. Hold a saved profile for **Edit**, **Duplicate**, **Archive** or **Delete**. Duplicates share the same key and get a new name. Expand **Archive** below the list and tap a profile to restore, duplicate or delete it. Deletion asks for confirmation. Deleting a profile leaves keys and open tabs alone. In **New connection**, the profile name is only needed to save. The last connection made from the form stays below the profiles until a profile covers it.

**Export** saves all profile names, hosts, usernames, ports, saved tunnels and archive status to a plain JSON file. Treat it as private. **Import** adds profiles after review, including duplicates. Check each destination. An imported profile asks for a key before its first connection. Save to remember that choice. Neither private keys nor trusted host fingerprints travel with profiles.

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

The app remembers saved profiles and the last connection details. Its Ed25519 private key is a file in app-private storage excluded from backup. It has no passphrase or hardware protection. Anyone with access to the unlocked app can use it. Remove the public key from the server to revoke new logins. Uninstalling or clearing app data loses the key and remembered host fingerprints. Android may kill background apps, which loses the in-memory session return key. Changing the system font or display size restarts the app screen and ends open sessions.

### Build on x86-64 Linux

Install the Rust toolchain, JDK 21, Android SDK platform 35, build tools 35.0.0, NDK r28c, Git, curl and zip. Set `ANDROID_HOME` to the SDK root and `ANDROID_NDK_HOME` to the NDK directory. The script downloads the pinned terminal sources and AndroidX annotations. It builds with the workspace lockfile and signs the APK locally.

```sh
rustup target add aarch64-linux-android
android/build.sh
adb install -r target/packages/yon-0.5.0-preview7-arm64-v8a.apk
```

Keep `~/.local/share/yon-android/preview.p12` private and backed up to sign compatible updates. This is a development key with a conventional public test password. Use a separate protected signing process before publishing.

For an x86-64 emulator add the `x86_64-linux-android` target and run `android/build.sh x86_64`. Test with a disposable user-mode server listening on loopback. Use `10.0.2.2` from the emulator. Verify first contact, rejection of a different host key, an unchanged shell PID across server restart, reconnection after an app update and cleanup on disconnect.

## Build the iPhone diagnostic on macOS

Select Xcode with the iPhone SDK installed. The build links the Rust libraries into a SwiftUI app and writes `target/packages/yon-diagnostic-unsigned.ipa`. It needs no Apple account.

```sh
rustup target add aarch64-apple-ios
ios/build.sh
```

## Planned iOS client

1. Extract the connection loop in [connect.rs](../crates/yon/src/connect.rs) from the CLI. Keep the desktop client using the same code. Expose host verification, login, input, resize, screen updates and disconnect to the app.
2. Use a separate device key protected by platform storage. Show its public key for enrollment. Require explicit first-contact confirmation and refuse changed host keys. Keep the session return key in memory.
3. Draw the cells from [yon-screen](../crates/screen/src/lib.rs) in a native terminal view. Provide Ctrl, Esc, Tab and arrow keys. Test paste, wide characters, scrollback and resizing with the keyboard open.
4. Switch from Wi-Fi to cellular during a command, background the app and reopen it. Verify the same shell PID and exactly-once input. If the OS killed the app, report that the return key was lost.

For personal testing, [Xcode Personal Team](https://developer.apple.com/help/account/basics/about-your-developer-account/) works with a free Apple Account. Provisioning expires after seven days. An unsigned IPA alone cannot be installed on a stock iPhone. Keep personal signing credentials off CI.
