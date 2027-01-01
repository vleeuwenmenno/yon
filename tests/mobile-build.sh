#!/bin/sh
# Build the shared libraries with QUIC enabled. This does not package an app.
set -eu
cd "$(dirname "$0")/.."
case "${1:-}" in
  android)
    target=aarch64-linux-android
    bin="${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME to the installed NDK}/toolchains/llvm/prebuilt/linux-x86_64/bin"
    export CC_aarch64_linux_android="$bin/aarch64-linux-android26-clang"
    export AR_aarch64_linux_android="$bin/llvm-ar"
    export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$CC_aarch64_linux_android"
    test -x "$CC_aarch64_linux_android" || { echo "Missing $CC_aarch64_linux_android" >&2; exit 1; }
    ;;
  ios)
    target=aarch64-apple-ios
    SDKROOT=$(xcrun --sdk iphoneos --show-sdk-path)
    export SDKROOT
    ;;
  *) echo "usage: $0 android|ios" >&2; exit 2 ;;
esac
cargo build --release --locked --target "$target" -p yon-screen -p yon-wire
