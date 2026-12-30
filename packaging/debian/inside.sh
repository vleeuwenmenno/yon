#!/bin/sh
# Runs in the container that build.sh starts.
set -eu
apt-get -qq update && apt-get -qq install -y libpam0g-dev >/dev/null
cd /src
cargo build --release --locked
version=$(sed -n '/^\[workspace.package\]/,/^version/s/^version = "\(.*\)"/\1/p' Cargo.toml)
arch=$(dpkg --print-architecture)
root=$(mktemp -d)
chmod 755 "$root"
packaging/install.sh debian "$root"
mkdir "$root/DEBIAN"
cat >"$root/DEBIAN/control" <<END
Package: fsrsh
Version: $version
Architecture: $arch
Maintainer: fsrsh <fsrsh@localhost>
Depends: libc6 (>= 2.41), libgcc-s1, libpam0g, libpam-runtime, libpam-systemd, systemd
Suggests: openssh-client
Section: net
Priority: optional
Description: Remote terminal for slow and unreliable links
 Typing shows at once, sessions survive lost connections and changes of
 network, and output appears in the terminal's own history.
END
printf '/etc/fsrsh/fsrshd.toml\n/etc/pam.d/fsrsh\n' >"$root/DEBIAN/conffiles"
install -m755 packaging/debian/postinst packaging/debian/prerm "$root/DEBIAN"
dpkg-deb --root-owner-group -b "$root" "/out/fsrsh_${version}_$arch.deb"
chown "$OWNER" "/out/fsrsh_${version}_$arch.deb"
