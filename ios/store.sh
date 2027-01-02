#!/bin/bash
# Keep the distribution archive separate from the downloadable unsigned IPA.
set -euo pipefail
cd "$(dirname "$0")/.."
mode=${1:-check}
[[ $mode == check || $mode == validate || $mode == upload ]]
if [[ $(xcrun --sdk iphoneos --show-sdk-version | cut -d. -f1) -lt 26 ]]; then
    for developer in /Applications/Xcode_26*.app/Contents/Developer; do
        if [[ -d $developer ]]; then export DEVELOPER_DIR="$developer"; break; fi
    done
fi
[[ $(xcrun --sdk iphoneos --show-sdk-version | cut -d. -f1) -ge 26 ]]
export IPHONEOS_DEPLOYMENT_TARGET=16.0
cargo build --release --locked --target aarch64-apple-ios -p yon-ios
work=$(mktemp -d "$PWD/target/store.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/Sources" "$work/Resources/Assets.xcassets/AppIcon.appiconset"
cp ios/*.swift "$work/Sources/"
cp ios/yon.h ios/Info.plist target/aarch64-apple-ios/release/libyon_ios.a "$work/"
cp ios/store.yml "$work/project.yml"
cp -R assets/fonts docs/privacy.md LICENSE assets/quick.json ios/PrivacyInfo.xcprivacy "$work/Resources/"
cp ios/icon/Contents.json assets/yon.png "$work/Resources/Assets.xcassets/AppIcon.appiconset/"
cd "$work"
xcodegen generate
args=(-project yon.xcodeproj -scheme yon -configuration Release -destination generic/platform=iOS -archivePath "$work/yon.xcarchive")
app=yon.xcarchive/Products/Applications/yon.app
if [[ $mode == check ]]; then
    xcodebuild "${args[@]}" CODE_SIGNING_ALLOWED=NO archive
else
    : "${APPLE_TEAM_ID:?}" "${ASC_KEY_ID:?}" "${ASC_ISSUER_ID:?}" "${ASC_KEY_BASE64:?}"
    [[ $APPLE_TEAM_ID =~ ^[A-Z0-9]{10}$ && $ASC_KEY_ID =~ ^[A-Z0-9]{10}$ ]]
    umask 077
    key="$work/AuthKey_$ASC_KEY_ID.p8"
    printf %s "$ASC_KEY_BASE64" | base64 -D > "$key"
    unset ASC_KEY_BASE64
    auth=(-allowProvisioningUpdates -authenticationKeyPath "$key" -authenticationKeyID "$ASC_KEY_ID" -authenticationKeyIssuerID "$ASC_ISSUER_ID")
    xcodebuild "${args[@]}" "${auth[@]}" DEVELOPMENT_TEAM="$APPLE_TEAM_ID" CODE_SIGN_STYLE=Automatic archive
fi
for file in Assets.car fonts/HackNerdFontMono-{Regular,Bold}.ttf PrivacyInfo.xcprivacy privacy.md quick.json; do
    test -s "$app/$file"
done
test "$(plutil -extract CFBundleIdentifier raw "$app/Info.plist")" = sh.yon.terminal
[[ $mode != check ]] || exit 0
codesign --verify --strict "$app"
cat > ExportOptions.plist <<PLIST
<plist version="1.0"><dict>
<key>method</key><string>app-store-connect</string>
<key>destination</key><string>export</string>
<key>teamID</key><string>$APPLE_TEAM_ID</string>
<key>signingStyle</key><string>automatic</string>
<key>manageAppVersionAndBuildNumber</key><false/>
</dict></plist>
PLIST
xcodebuild -exportArchive -archivePath yon.xcarchive -exportOptionsPlist ExportOptions.plist -exportPath export "${auth[@]}"
export API_PRIVATE_KEYS_DIR="$work"
validate=(-f export/yon.ipa -t ios --apiKey "$ASC_KEY_ID" --apiIssuer "$ASC_ISSUER_ID")
xcrun altool --validate-app "${validate[@]}"
if [[ $mode == upload ]]; then
    xcrun altool --upload-app "${validate[@]}"
fi
