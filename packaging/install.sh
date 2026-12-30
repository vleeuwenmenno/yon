#!/bin/sh
# Puts what `cargo build --release` made in place. Packages use this.
# usage: install.sh arch|debian|fedora [DIRECTORY]
set -eu
here=$(cd "$(dirname "$0")" && pwd)
bin=${CARGO_TARGET_DIR:-$here/../target}/release
pam=$here/pam/$1
to=${2:-}
[ -f "$pam" ]
install -Dm755 -t "$to/usr/bin" "$bin/fsrsh" "$bin/fsrshd"
install -Dm755 -t "$to/usr/lib/fsrsh" "$bin/fsrshd-login" "$bin/fsrsh-session"
install -Dm644 -t "$to/usr/lib/systemd/system" "$here"/systemd/*
install -Dm644 "$here/fsrsh.sysusers" "$to/usr/lib/sysusers.d/fsrsh.conf"
install -Dm644 -t "$to/etc/fsrsh" "$here/fsrshd.toml"
install -Dm644 "$pam" "$to/etc/pam.d/fsrsh"
install -Dm644 -t "$to/usr/share/doc/fsrsh" "$here/../README.md" "$here/../LICENSE"
