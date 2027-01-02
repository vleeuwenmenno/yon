#!/bin/bash
# Build the app from the locked workspace, Android SDK tools and pinned terminal sources.
set -euo pipefail
cd "$(dirname "$0")/.."
sdk=${ANDROID_HOME:?Set ANDROID_HOME}
tools=$sdk/build-tools/35.0.0
platform=$sdk/platforms/android-35/android.jar
bin=${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME}/toolchains/llvm/prebuilt/linux-x86_64/bin
cache=${XDG_CACHE_HOME:-$HOME/.cache}/yon-android
mkdir -p "$cache" target/packages
out=$(mktemp -d "$PWD/target/android.XXXXXXXX")
trap 'rm -rf "$out"' EXIT
termux=$cache/termux
revision=e61a5bec9cb0a4b69476c35d08381a3ab94c6c4d
if ! test -d "$termux/.git"; then git init -q "$termux"; fi
if ! git -C "$termux" cat-file -e "$revision"; then
    git -C "$termux" fetch -q --depth=1 https://github.com/termux/termux-app.git "$revision"
fi
git -C "$termux" archive "$revision" terminal-view/src/main terminal-emulator/src/main LICENSE.md | tar -xf - -C "$out"
annotation=$cache/annotation-1.3.0.jar
if ! test -f "$annotation"; then
    curl -fsSL https://dl.google.com/dl/android/maven2/androidx/annotation/annotation/1.3.0/annotation-1.3.0.jar -o "$annotation"
fi
echo "97dc45afefe3a1e421da42b8b6e9f90491477c45fc6178203e3a5e8a05ee8553  $annotation" | sha256sum -c -
abi=${1:-arm64-v8a}
case $abi in
    arm64-v8a) target=aarch64-linux-android ;;
    x86_64) target=x86_64-linux-android ;;
    *) exit 2 ;;
esac
cc=$bin/${target}26-clang
suffix=${target//-/_}
export "CC_$suffix=$cc" "AR_$suffix=$bin/llvm-ar" "CARGO_TARGET_${suffix^^}_LINKER=$cc"
cargo build --release --locked -p yon --target "$target"
lib=$out/lib/$abi
mkdir -p "$lib" "$out/assets" "$out/classes" "$out/gen"
cp "target/$target/release/yon" "$lib/libyon.so"
"$cc" -shared -fPIC -O2 -Wl,-z,max-page-size=16384 "$out/terminal-emulator/src/main/jni/termux.c" -o "$lib/libtermux.so"
cp LICENSE "$out/assets/LICENSE"
cp "$out/LICENSE.md" "$out/assets/TERMUX.md"
cp -R assets/fonts "$out/assets/"
cp docs/privacy.md "$out/assets/"
cp assets/quick.json "$out/assets/"
cp -R android/res "$out/res"
label="yon Preview"
if [[ ${YON_ANDROID_CI:-} == 1 ]]; then label="yon CI"
elif [[ ${YON_ANDROID_RELEASE:-} == 1 ]]; then label="yon"
fi
printf '<resources><string name="yon_app_name">%s</string></resources>\n' "$label" > "$out/res/values/launcher.xml"
mkdir -p "$out/res/drawable-nodpi"
cp assets/yon.png "$out/res/drawable-nodpi/icon.png"
"$tools/aapt2" compile --dir "$out/res" -o "$out/app.zip"
"$tools/aapt2" compile --dir "$out/terminal-view/src/main/res" -o "$out/term.zip"
package=()
if [[ ${YON_ANDROID_CI:-} == 1 ]]; then
    # Keep the disposable build and its device key separate from local installs.
    package=(--rename-manifest-package sh.yon.terminal.ci)
elif [[ ${YON_ANDROID_RELEASE:-} == 1 ]]; then
    package=(--rename-manifest-package sh.yon.terminal.mobile)
fi
"$tools/aapt2" link "${package[@]}" -I "$platform" --manifest android/AndroidManifest.xml --java "$out/gen" --extra-packages com.termux.view -A "$out/assets" -o "$out/app.apk" "$out/app.zip" "$out/term.zip"
javac -encoding UTF-8 --release 11 -Xlint:-classfile -cp "$platform:$annotation" -d "$out/classes" $(find android "$out/gen" "$out/terminal-view/src/main/java" "$out/terminal-emulator/src/main/java" -name '*.java')
jar cf "$out/classes.jar" -C "$out/classes" .
"$tools/d8" --min-api 26 --lib "$platform" --classpath "$annotation" --output "$out" "$out/classes.jar"
(cd "$out" && zip -q app.apk classes.dex lib/*/*.so)
"$tools/zipalign" -P 16 4 "$out/app.apk" "$out/aligned.apk"
if [[ ${YON_ANDROID_RELEASE:-} == 1 ]]; then
    test "${YON_ANDROID_CI:-}" != 1
    "$tools/zipalign" -P 16 -c 4 "$out/aligned.apk"
    cp "$out/aligned.apk" "target/packages/yon-0.6.0-$abi-unsigned.apk"
    exit 0
fi
key=${YON_ANDROID_KEYSTORE:-$HOME/.local/share/yon-android/preview.p12}
if ! test -f "$key"; then
    (umask 077; mkdir -p "$(dirname "$key")"; keytool -genkeypair -keystore "$key" -alias yon -keyalg RSA -keysize 3072 -validity 7300 -storepass android -dname "CN=yon local preview")
fi
apk="target/packages/yon-0.6.0-preview18-$abi.apk"
if [[ ${YON_ANDROID_CI:-} == 1 ]]; then apk="${apk%.apk}-ci.apk"; fi
"$tools/apksigner" sign --ks "$key" --ks-pass pass:android --out "$apk" "$out/aligned.apk"
"$tools/apksigner" verify --verbose "$apk"
"$tools/zipalign" -P 16 -c 4 "$apk"
sha256sum "$apk"
