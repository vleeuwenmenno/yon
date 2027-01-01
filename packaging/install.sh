#!/bin/sh
# Puts what `cargo build --release` made in place. Packages use this.
# usage: install.sh arch|debian|fedora [DIRECTORY]
set -eu
here=$(cd "$(dirname "$0")" && pwd)
bin=${CARGO_TARGET_DIR:-$here/../target}/release
pam=$here/pam/$1
to=${2:-}
[ -f "$pam" ]
install -Dm755 -t "$to/usr/bin" "$bin/yon" "$bin/yond"
install -Dm755 -t "$to/usr/lib/yon" "$bin/yond-login" "$bin/yon-session"
install -Dm755 "$here/stop-sessions.sh" "$to/usr/lib/yon/stop-sessions"
install -Dm644 -t "$to/usr/lib/systemd/system" "$here"/systemd/*
install -Dm644 "$here/yon.sysusers" "$to/usr/lib/sysusers.d/yon.conf"
install -Dm644 -t "$to/etc/yon" "$here/yond.toml"
install -Dm644 "$pam" "$to/etc/pam.d/yon"
install -Dm644 -t "$to/usr/share/doc/yon" "$here/../README.md" "$here/../LICENSE"
