#!/bin/bash
# Moves a client between two simulated networks, 266 ms from the server, and restarts and crashes
# the server. Needs `cargo build --release` and Python with pyte.   usage: moving.sh [PYTHON [SCRIPT]]
set -eu
here=$(cd "$(dirname "$0")" && pwd)
if [ "${1:-}" != inside ]; then exec unshare -Urnpf --kill-child --mount-proc "$0" inside "${1:-python3}" "${2:-moving.py}"; fi
ip link set lo up; ip addr add 10.9.0.1/32 dev lo
unshare -n sleep 600 & client=$!; sleep .3
for n in 1 2; do
  ip link add s$n type veth peer name c$n netns $client
  ip addr add 10.$n.0.1/24 dev s$n; ip link set s$n up; tc qdisc add dev s$n root netem ${LINK:-delay 133ms}
  nsenter -t $client -n sh -c "ip addr add 10.$n.0.2/24 dev c$n; ip link set c$n up; tc qdisc add dev c$n root netem ${LINK:-delay 133ms}"
done
nsenter -t $client -n ip link set lo up
nsenter -t $client -n ip route add 10.9.0.1 via 10.1.0.1
CLIENT=$client exec "$2" "$here/$3"
