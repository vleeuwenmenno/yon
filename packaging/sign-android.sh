#!/bin/bash
# Run in a directory containing the release candidate and unsigned APK from the same tag.
set -euo pipefail
version=${1:?Supply the release version without v}
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
tools=${ANDROID_HOME:?}/build-tools/35.0.0
keys=$HOME/.local/share/yon-android
input=yon-$version-arm64-v8a-unsigned.apk
apk=yon-$version-arm64-v8a.apk
repo=vleeuwenmenno/yon
timeout 60 "${GH_BIN:-gh}" attestation verify "$input" --bundle provenance.json --repo "$repo" --deny-self-hosted-runners \
    --cert-identity "https://github.com/$repo/.github/workflows/release.yml@refs/tags/v$version"
"$tools/aapt" dump badging "$input" > android-package.txt
grep -F "package: name='sh.yon.terminal.mobile'" android-package.txt | grep -F "versionName='$version'"
"$tools/apksigner" sign --ks "$keys/release.p12" --ks-pass "file:$keys/release.pass" --out "$apk" "$input"
"$tools/apksigner" verify --print-certs "$apk" | grep -Fx 'Signer #1 certificate SHA-256 digest: d992e2361dfaea2ea491bc2f145022dd43fe051050b5370dc875c8f944f6fdbe'
"$tools/zipalign" -P 16 -c 4 "$apk"
sha256sum "$apk" > "$apk.sha256"
