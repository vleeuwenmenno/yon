#!/bin/bash
# Package the offline diagnostic without an Apple account or signing identity.
set -euo pipefail
cd "$(dirname "$0")/.."
minimum=$(plutil -extract MinimumOSVersion raw ios/Info.plist)
export IPHONEOS_DEPLOYMENT_TARGET="$minimum"
SDKROOT=$(xcrun --sdk iphoneos --show-sdk-path)
export SDKROOT
cargo build --release --locked --target aarch64-apple-ios -p yon-ios

out=$(mktemp -d "$PWD/target/ios.XXXXXXXX")
trap 'rm -rf "$out"' EXIT
app=$out/Payload/yon.app
mkdir -p "$app" target/packages
cp ios/Info.plist LICENSE "$app/"
libs=target/aarch64-apple-ios/release
xcrun --sdk iphoneos swiftc -parse-as-library -O -target "arm64-apple-ios$minimum" \
    -import-objc-header ios/checks.h ios/Diagnostic.swift "$libs/libyon_ios.a" \
    -framework Security -framework SystemConfiguration -lc++ -lz -o "$app/yon"
plutil -lint "$app/Info.plist"
xcrun lipo "$app/yon" -verify_arch arm64
(cd "$out" && zip -qr diagnostic.ipa Payload)
unzip -t "$out/diagnostic.ipa"
mv "$out/diagnostic.ipa" target/packages/yon-diagnostic-unsigned.ipa
