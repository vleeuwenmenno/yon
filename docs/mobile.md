# Mobile clients

## Android preview

The [Android app](../android/) runs the actual Rust client inside a private pseudoterminal. The terminal view and emulator come from [Termux](https://github.com/termux/termux-app/tree/e61a5bec9cb0a4b69476c35d08381a3ab94c6c4d). The APK contains the client, the terminal and their licenses. No separate Termux installation or desktop relay is needed. This is a local preview for 0.5.0 servers.

1. Connect the phone to the server's VPN. Install the ARM64 APK on Android 8 or later.
2. Open yon and tap **Copy public key**. Append that one line to the intended account's `~/.ssh/authorized_keys` on the server. Keep the existing lines.
3. Enter the VPN address or DNS name, user and port (444 by default). Tap **Connect**. Compare the fingerprint with `ssh-keygen -lf /etc/yon/host_key.pub` on the Linux server before answering yes. A changed key stops login.
4. Tap the terminal to type. Pinch to resize text. Use **Disconnect** to end the shell.

Hold a blank spot in the terminal until the arrows appear at the top right. Drag from that spot to send arrow keys. Drag farther to repeat faster, return to the starting point to pause or lift to stop. Hold text to select it. Swipe without holding to scroll.

Tap the grid at the end of the shortcut strip to open the tools. Tap the keyboard icon to return to typing.

- **Keypad** has navigation, function keys and symbols. Customize changes the shortcut strip. Ctrl and Alt modify the next key. Password masks entry on the phone only. Check that the remote program expects hidden input before sending it.
- **Snippets** saves single lines locally in plain text. Tap to insert without pressing Enter. Hold to edit or delete. Keep secrets out of snippets.
- **History** searches the current screen and scrollback, including output. It shows up to 50 matching lines. Previous, Next and Ctrl R ask the remote shell for history. The app keeps no separate log of keystrokes.
- **Themes** changes the palette, text size and font weight.

The app remembers one address, username and port. Its Ed25519 private key is a file in app-private storage excluded from backup. It has no passphrase or hardware protection. Anyone with access to the unlocked app can use it. Remove the public key from the server to revoke new logins. Uninstalling or clearing app data loses the key and remembered host fingerprints. Android may kill background apps, which loses the in-memory session return key.

### Build on x86-64 Linux

Install the Rust toolchain, JDK 21, Android SDK platform 35, build tools 35.0.0, NDK r28c, Git, curl and zip. Set `ANDROID_HOME` to the SDK root and `ANDROID_NDK_HOME` to the NDK directory. The script downloads the pinned terminal sources and AndroidX annotations. It builds with the workspace lockfile and signs the APK locally.

```sh
rustup target add aarch64-linux-android
android/build.sh
adb install -r target/packages/yon-0.5.0-preview3-arm64-v8a.apk
```

Keep `~/.local/share/yon-android/preview.p12` private and backed up to sign compatible updates. This is a development key with a conventional public test password. Use a separate protected signing process before publishing.

For an x86-64 emulator add the `x86_64-linux-android` target and run `android/build.sh x86_64`. Test with a disposable user-mode server listening on loopback. Use `10.0.2.2` from the emulator. Verify first contact, rejection of a different host key, an unchanged shell PID across server restart, reconnection after an app update and cleanup on disconnect.

## iOS proposal

**iPhone on macOS.** Select an Xcode installation with the iPhone SDK and run the following.

```sh
rustup target add aarch64-apple-ios
tests/mobile-build.sh ios
```

On Linux, `cargo check` passed for `yon-screen` and for `yon-wire` with its default features disabled on the iOS target. That covers screen state, messages and login proofs. QUIC still needs a native iOS build. Keep the existing TLS and hybrid key exchange.

## First session

1. Extract the connection loop in [connect.rs](../crates/yon/src/connect.rs) from the CLI. Keep the desktop client using the same code. Expose host verification, login, input, resize, screen updates and disconnect to the app.
2. Use a separate device key protected by platform storage. Show its public key for enrollment. Require explicit first-contact confirmation and refuse changed host keys. Keep the session return key in memory.
3. Draw the cells from [yon-screen](../crates/screen/src/lib.rs) in a native terminal view. Provide Ctrl, Esc, Tab and arrow keys. Test paste, wide characters, scrollback and resizing with the keyboard open.
4. Switch from Wi-Fi to cellular during a command, background the app and reopen it. Verify the same shell PID and exactly-once input. If the OS killed the app, report that the return key was lost.

Link the client as a static library in a Swift app. Use a macOS runner for unsigned builds. For personal testing, [Xcode Personal Team](https://developer.apple.com/help/account/basics/about-your-developer-account/) works with a free Apple Account. Provisioning expires after seven days. An unsigned IPA alone cannot be installed on a stock iPhone. Keep personal signing credentials off CI.
