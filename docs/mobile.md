# Mobile client proposal

Start with one terminal connected directly to an existing yon server over the phone's VPN. The app should work without a desktop relay. No phone app ships with 0.5.0.

## First build

[Build the shared libraries](../tests/mobile-build.sh) with QUIC enabled before writing either UI. These commands produce Rust libraries only. An app still needs a client library, a native interface and a final link on each platform.

**Android on x86-64 Linux.** Install the Android SDK and NDK, set `ANDROID_NDK_HOME` to the NDK directory and run the following. The probe targets ARM64 and API 26.

```sh
rustup target add aarch64-linux-android
tests/mobile-build.sh android
```

**iPhone on macOS.** Select an Xcode installation with the iPhone SDK and run the following.

```sh
rustup target add aarch64-apple-ios
tests/mobile-build.sh ios
```

On Linux, `cargo check` passed for `yon-screen` and for `yon-wire` with its default features disabled on both targets. That covers screen state, messages and login proofs. QUIC still needs the native builds above. Keep the existing TLS and hybrid key exchange.

## First session

1. Extract the connection loop in [connect.rs](../crates/yon/src/connect.rs) from the CLI. Keep the desktop client using the same code. Expose host verification, login, input, resize, screen updates and disconnect to the app.
2. Use a separate device key protected by platform storage. Show its public key for enrollment. Require explicit first-contact confirmation and refuse changed host keys. Keep the session return key in memory.
3. Draw the cells from [yon-screen](../crates/screen/src/lib.rs) in a native terminal view. Provide Ctrl, Esc, Tab and arrow keys. Test paste, wide characters, scrollback and resizing with the keyboard open.
4. Switch from Wi-Fi to cellular during a command, background the app and reopen it. Verify the same shell PID and exactly-once input. If the OS killed the app, report that the return key was lost.

## Sideloading

- Android first. Package the Rust client as a shared library in a Kotlin app. Gradle's [assembleDebug](https://developer.android.com/build/building-cmdline) produces a signed test APK. Keep the signing identity stable for updates.
- iOS. Link the client as a static library in a Swift app. Use a macOS runner for unsigned builds. For personal testing, [Xcode Personal Team](https://developer.apple.com/help/account/basics/about-your-developer-account/) works with a free Apple Account. Provisioning expires after seven days. An unsigned IPA alone cannot be installed on a stock iPhone. Keep personal signing credentials off CI.
