#!/bin/sh
# Makes packages for Debian, Fedora and Arch, for this kind of processor, in target/packages.
# Needs only docker. Built on Debian 12, so they work on anything as new as that.
set -eu
cd "$(dirname "$0")/.."
case $(uname -m) in x86_64) arch=amd64 ;; aarch64) arch=arm64 ;; *) echo "not for $(uname -m)" >&2; exit 1 ;; esac
version=$(sed -n '/^\[workspace.package\]/,/^version/s/^version = "\(.*\)"/\1/p' Cargo.toml)
root=target/packages/root
rm -rf target/packages
mkdir -p "$root"
docker run --rm -v "$PWD:/src:ro" -v "$PWD/target/packages:/out" -v yon-build-cargo:/usr/local/cargo/registry -v "yon-build-$arch:/target" \
  -e CARGO_TARGET_DIR=/target -e OWNER="$(id -u):$(id -g)" -w /src rust:1-bookworm sh -euc '
    apt-get -qq update && apt-get -qq install -y libpam0g-dev >/dev/null
    cargo build --release --locked
    packaging/install.sh debian /out/root
    chown -R "$OWNER" /out/root'
for packager in deb rpm archlinux; do
  docker run --rm -u "$(id -u):$(id -g)" -v "$PWD:/src" -w /src -e ARCH=$arch -e VERSION="$version" \
    goreleaser/nfpm:v2.49.2 package -f packaging/nfpm.yaml -p $packager -t target/packages/
done
rm -rf "$root"
ls -l target/packages
