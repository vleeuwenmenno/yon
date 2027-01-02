# Preparing yon for TestFlight

The public release and CI still produce an unsigned IPA for sideloading. The optional [TestFlight workflow](../.github/workflows/testflight.yml) builds an Xcode archive separately. Nothing is submitted on push, tag or ordinary CI. The archive test does not require developer credentials.

## Before the first submission

1. Enroll in the Apple Developer Program, reserve the explicit identifier `sh.yon.terminal` and create the iOS app record. Check availability before relying on that identifier. A change must be reflected in the Xcode spec, plist, build checks and update plan. A different signing team can prevent access to a sideloaded app's Keychain items. Export profiles and preserve keys separately before switching installs.
2. Publish the [privacy policy](privacy.md) at a stable, public HTTPS URL and enter it in App Store Connect. After merging, check that the [main branch copy](https://github.com/vleeuwenmenno/yon/blob/main/docs/privacy.md) is publicly readable. Supply a working support URL, review contact, screenshots, age rating and beta description. The in-app copy is under Settings → Help.
3. Complete the privacy, encryption and license checks below. Confirm an isolated reviewer environment, a verified fingerprint and a supported way to access it. Use [Apple’s review guidelines](https://developer.apple.com/app-store/review/guidelines/) sections 2.1, 2.2, 2.5.2 and 5.1.1. External beta access is subject to TestFlight review.
4. Test on a real device with the distribution signing identity. Try a clean start, profile restore, failed and successful key unlock, Face ID cancellation, biometric changes, network changes, tab switching and a loopback tunnel. Run eza with icons enabled and compare History with the live screen.

## Privacy and encryption

[PrivacyInfo.xcprivacy](../ios/PrivacyInfo.xcprivacy) declares UserDefaults CA92.1 for private preferences, FileTimestamp C617.1 and 3B52.1 for private files and picker selections, DiskSpace 85F4.1 for fastfetch and SystemBootTime 35F9.1 for elapsed app time and timers. There is no advertising or analytics SDK. Verify the final archive's Xcode privacy report, including native dependencies, against [Apple's approved reasons](https://developer.apple.com/documentation/bundleresources/describing-use-of-required-reason-api). Recheck [App Privacy answers](https://developer.apple.com/app-store/app-privacy-details/) for every release. Review network destinations, especially DNS, WHOIS and Cloudflare speed tests, third-party retention and any future developer-operated demo service. Do not equate an empty collection declaration with no network traffic.

The app implements encryption outside Apple's OS libraries. Quinn, rustls and AWS-LC provide QUIC/TLS with X25519MLKEM768. The app authenticates with Ed25519 and handles encrypted OpenSSH files, including bcrypt and AES-256-CTR. Keychain access is separate. The wire protocol is specific to yon. Provide these facts to the [export compliance questionnaire](https://developer.apple.com/help/app-store-connect/manage-app-information/overview-of-export-compliance/). Confirm classification, reporting and any necessary documentation for each territory, including France, before distribution. No exemption or approval code is assumed. The workflow leaves the declaration unset. Resolve Missing Compliance in App Store Connect before inviting testers.

## License review

The [locked iPhone dependency inventory](ios-dependencies.txt) lists package declarations for the normal dependency tree, including transitive dependencies and procedural macros. Refresh from the repository root with:

```fish
cargo tree --locked -p yon-ios --target aarch64-apple-ios -e normal -f '{p} {l}' --prefix none | sed -E 's/ \(\*\)$//; s@ \(/[^)]*\)@@g' | LC_ALL=C sort -u > docs/ios-dependencies.txt
```

- yon is GPL-3.0-only. Review [sections 6 and 10](../LICENSE) against the current Apple agreement and distribution restrictions, and confirm the rights of all contributors. Obtain any needed permissions before distributing. This workflow grants no new license.
- attohttpc is MPL-2.0. Preserve notices and provide access to corresponding covered source. Review AWS-LC's bundled licenses, webpki-roots (CDLA-Permissive-2.0), Unicode data and remaining permissive dependencies. Generate and verify complete notices for the actual linked versions before distribution. The inventory alone is insufficient.
- Both apps include the [Hack font licenses and provenance](../assets/fonts/SOURCE.txt). Check the upstream glyph audit for required attributions and branding restrictions. Android Termux code is absent from the iOS target.

## Signing and upload

On a Mac with Xcode 26 or newer, XcodeGen and Rust's aarch64-apple-ios target, run `ios/store.sh check`. A manual CI run also checks this path. It archives with code signing disabled, verifies bundled fonts, privacy files, artwork and application ID, and removes the temporary archive.

Protect the GitHub environment `testflight` with required reviewers and deployment limited to protected main. Configure environment variables `APPLE_TEAM_ID`, `ASC_KEY_ID`, `ASC_ISSUER_ID` and environment secret `ASC_KEY_BASE64` containing the base64-encoded App Store Connect team API private key. Use the minimum permissions that support automatic signing and upload. Never put the key in the repository or a build artifact.

After merging the workflow into main, select **TestFlight → Run workflow → main → validate**. This uses Xcode automatic provisioning, exports an App Store Connect IPA and sends it to Apple for validation. Resolve provisioning and validation failures before selecting **upload**. Check the build number is unused. Upload validates first and does not invite testers or publish an App Store release. See [upload builds](https://developer.apple.com/help/app-store-connect/manage-builds/upload-builds) and [beta compliance](https://developer.apple.com/help/app-store-connect/test-a-beta-version/provide-export-compliance-information-for-beta-builds).

## Reviewer rehearsal

On Linux with Docker, run `cargo build --release --locked` and `packaging/review/demo.sh`. This creates a disposable unprivileged user, ephemeral key and read-only container, then verifies a pinned loopback login. It uses no external network, port publishing or host mounts at runtime. Cleanup removes the temporary container, image and keys.

This rehearsal cannot be reached by Apple. For review, provision a dedicated disposable host outside personal and production networks. Restrict its egress and lifetime, exclude all real data and credentials and give reviewers a separate limited account. Deliver temporary access privately through review notes. Never ship a shared private key. Verify access from a clean phone before submitting. If remote access cannot be offered safely, discuss a self-contained demo mode with Apple first.

Suggested review notes once access is ready:

> yon is a terminal client. Local shell diagnostics are built in. Remote commands run on the chosen server. Use the supplied test account and verify the host fingerprint against the value in these notes. Open a second profile to test tabs. Tunnels forward selected TCP ports to loopback while the app is active. The app does not configure a device VPN. Biometric key unlock is optional and a passphrase works without it.
