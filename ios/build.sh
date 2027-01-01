#!/bin/bash
# Package the iPhone client without an Apple account or signing identity.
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
icons="$out/Assets.xcassets/AppIcon.appiconset"
mkdir -p "$icons"
cp ios/icon/Contents.json "$icons/"
env -u IPHONEOS_DEPLOYMENT_TARGET SDKROOT="$(xcrun --sdk macosx --show-sdk-path)" \
    xcrun --sdk macosx swift ios/icon/render.swift "$icons/yon.png"
xcrun actool "$out/Assets.xcassets" --compile "$app" --app-icon AppIcon \
    --platform iphoneos --target-device iphone --minimum-deployment-target "$minimum" \
    --output-partial-info-plist "$out/icon.plist"
/usr/libexec/PlistBuddy -c "Merge '$out/icon.plist'" "$app/Info.plist"
plutil -extract CFBundleIcons.CFBundlePrimaryIcon.CFBundleIconName raw "$app/Info.plist" | grep -qx AppIcon
test -s "$app/Assets.car"
libs=target/aarch64-apple-ios/release
xcrun --sdk iphoneos swiftc -parse-as-library -O -target "arm64-apple-ios$minimum" \
    -import-objc-header ios/yon.h ios/*.swift "$libs/libyon_ios.a" \
    -framework Security -framework SystemConfiguration -lc++ -lz -o "$app/yon"
plutil -lint "$app/Info.plist"
xcrun lipo "$app/yon" -verify_arch arm64
(cd "$out" && zip -qr yon.ipa Payload)
unzip -t "$out/yon.ipa"
mv "$out/yon.ipa" target/packages/yon-ios-unsigned.ipa
