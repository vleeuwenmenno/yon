#!/bin/sh
# Builds the client for both kinds of Mac, on Linux, in target/packages. Needs Rust with both
# targets (aarch64- and x86_64-apple-darwin) and Python.
set -eu
cd "$(dirname "$0")/.."
version=$(sed -n '/^\[workspace.package\]/,/^version/s/^version = "\(.*\)"/\1/p' Cargo.toml)
tools=target/mac-tools
[ -x $tools/bin/cargo-zigbuild ] || { python3 -m venv --clear $tools && $tools/bin/pip -q install ziglang==0.17.1 cargo-zigbuild==0.25.1; }
PATH="$PWD/$tools/bin:$PATH" MACOSX_DEPLOYMENT_TARGET=11.0 cargo zigbuild --release --locked -p yon --target universal2-apple-darwin
mkdir -p target/packages
tar -C target/universal2-apple-darwin/release -czf "target/packages/yon-$version-macos-universal.tar.gz" yon -C "$PWD" LICENSE README.md
ls -l target/packages
