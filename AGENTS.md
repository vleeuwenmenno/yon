# Working on yon

Read RULES.md and HANDBOOK.md before changing behavior. For mobile work, also read docs/mobile.md and the mobile jobs in .github/workflows/ci.yml. Android and iPhone have different native interfaces over the same protocol. Review both whenever changing a shared interaction. Keep user instructions in docs/mobile.md and record new platform differences there.

## Mobile parity checklist

- Home shows the local console, saved profiles, an add button and settings. Tap a profile to connect. Hold for duplicate, archive, restore and delete. Keep edit and tunnel controls separate from the connect target. Check long hostnames, missing keys and empty lists.
- The house minimizes without disconnecting. Tabs show connection state. Confirm closing a live session. Settings should return to the same tab. On exit, dim the last screen, show the reason and offer Connect again, Back to profiles and Show terminal output. Show terminal output reveals the final screen without enabling input. A reconnect after a network interruption should preserve the shell. Connecting again after exit starts a new one.
- Show a native first-contact card with destination, fingerprint, verification instructions and explicit accept and refuse buttons. Only the authenticated local client control path may request trust. Never interpret terminal output as a request. Block ordinary input while deciding. Refusal, cancellation and errors must never save trust. A changed host key remains a hard failure.
- Double-tap opens quick actions. Defaults clockwise from the top are Secret, Paste, Ctrl-C and Esc. Keep hold-and-drag cursor movement distinct from double-tap. Check edges, text selection, rotation, large text, keyboard transitions, Back and dismissing without sending a key. Never remove a view during Android window-inset dispatch.
- Use the existing terminal actions for shortcuts. Secret is off by default. Require an authenticated live remote session, recent server response and explicit approval for each insertion. Without confirmed hidden input, require a separate Insert anyway confirmation warning of screen, history and log exposure. Invalidate stale prompts on disconnect or prompt change. Never log secrets, auto-submit, insert into local shells or infer legitimacy from prompt text. A remote program can imitate sudo even with echo disabled.

## Matching mobile controls

Use assets/yon.png for both launchers. Regenerate it with assets/render-icon.swift on macOS only when intentionally changing the artwork. Both apps draw assets/quick.json in the same 24-unit coordinate space. Keep the four quick positions, 106-unit radius, 44-unit dismiss button and compact layout together. On each phone hold blank space and check the upper-right 76-unit pad with 22 units of right margin and 14 above. The blue shaft fills as repeat delay decreases from 185 to 42 ms. Verify release, diagonal turns and reverse direction.

Settings order on both phones is Appearance, Device key, Imported keys, Double-tap quick circle, Secret, Profiles, Help. Check Welcome guide on fresh install, upgrade and replay. Verify add, change and removal of passphrases for both key types without changing fingerprints. Check biometric refusal, manual fallback and a network interruption during unlock. Never treat a reconnect as a rejected passphrase. Preserve the platform-specific transfer options. Check the welcome import, Settings and profile editor entry points. Review every destination and tunnel, default to Choose later, and verify cancel changes nothing. Both key pickers must warn about unencrypted copies. Check the three remote exit actions on both devices.

## Profiles, files and tunnels

Keep Android Profiles.java and iPhone profile decoding compatible. Round-trip a JSON export in both directions with Unicode names, spaces, nondefault ports, archived entries and tunnels. Review before adding. Never transfer trust or identity selections, start tunnels on import or silently substitute the device key. Test a missing key after restore.

Keep private key transfer separate. Android exports encrypted OpenSSH Ed25519 keys. Verify the public fingerprint after import and check wrong passphrases. Use disposable keys for tests. On iPhone try the copy picker with a local file, iCloud and an extensionless key. Test cancellation, oversized files and invalid content. Check the manual Files fallback in ios/Import.swift independently. Documents is user-visible. Keep app credentials and host trust in private storage.

Expand Tunnels on a profile with no rules and one with saved rules. Check save, edit, delete, start, port conflict, loopback HTTP preview and stop. Confirm the listener disappears after closing its owner. Phone loopback can be reached by other local apps. On iPhone use the in-app preview because suspension can interrupt forwarding.

## Platform differences

Android MainActivity.java and Screens.java manage multiple shells and independent tunnel tabs. TerminalDeck.java and RadialMenu.java own the keypad and four quick actions. Both phones use crates/console for the local shell. Keep commands, flags, output, completion and file restrictions shared. Android uses a PTY adapter and iPhone uses the JSON bridge. Test a long line across output chunks, cancelling a transfer, closing the tab and opening a saved profile by name. Verify that console file operations cannot reach app keys, profiles or trust files.

iPhone Yon.swift supports one remote session alongside LocalConsole.swift. A tunnel belongs to its remote shell. Quick.swift has four configurable positions. TerminalDeck.swift and Keys.swift mirror the Android shortcut strip and keypad. Run tests/mobile_keys.swift from the repository root as in CI. Run tests/mobile_scrollback.swift as in CI. On both phones check History searches earlier output, keyboard toggles preserve numbered lines and new sessions clear history. The local console keeps dedicated editing keys. The local console runs built-in commands only. Mouse reporting and composing keyboards still differ. Check the same profile aliases, history, editing, Ctrl-C and speedtest cancellation on both platforms. Use fast for short transfers (31 MB maximum) and speedtest --mb 5 for dashboard checks. Check countdown, live redraws, cancellation, final summary and the data cap. Default speedtest can transfer 500 MB plus overhead.

## Preview verification

1. Use the locked build, lint and test commands from CI. Build before running login tests. Run tests/mobile_profiles.swift as in CI and test the Rust bridge for trust, login, resize, forwarding, hidden input and restart.
2. Keep Android manifest, android/build.sh output name and ios/Info.plist build number aligned. Use android/build.sh with the existing local signing key for upgrades. CI APKs use a different app ID and disposable certificate. Use ios/build.sh on macOS with the iPhone SDK. Verify the icon catalog and arm64 executable in the unsigned IPA.
3. Test an upgrade with existing profiles and keys. Exercise both trust choices, session exit, a network change and switching apps. Check portrait and landscape with the keyboard open. Use isolated headless emulators. Report physical-device checks separately from compilation and bridge tests.
4. Deliver both packages from one commit. Verify Android signing and alignment, IPA integrity, bundle versions and the hash of each download. Keep builds, credentials and temporary download links out of git. Record remaining differences instead of claiming full parity.
