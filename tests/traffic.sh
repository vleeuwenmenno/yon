#!/bin/bash
# Counts every IP byte of a session, 266 ms from the server: typing, a progress bar, a full-screen
# animation. Needs `cargo build --release` and Python with pyte.   usage: traffic.sh [PYTHON]
set -eu
here=$(cd "$(dirname "$0")" && pwd)
if [ "${1:-}" != inside ]; then exec unshare -Urnpf --kill-child --mount-proc "$0" inside "${1:-python3}"; fi
ip link set lo up; tc qdisc add dev lo root netem ${LINK:-delay 133ms}
exec "$2" "$here/traffic.py"
