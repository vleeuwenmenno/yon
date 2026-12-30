#!/usr/bin/env bash
# Run a command in a private network namespace whose loopback behaves like a real link.
# usage: shaped.sh "NETEM ARGS PER DIRECTION" "SERVER PORTS" COMMAND...
# Traffic to PORT and all other traffic get separate queues, so each direction has its own bandwidth.
set -euo pipefail
export NETEM=$1 PORT=$2; shift 2
exec unshare -rn bash -c '
ip link set lo mtu 1500 up
tc qdisc add dev lo root handle 1: prio bands 3 priomap 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0
tc qdisc add dev lo parent 1:1 handle 10: netem $NETEM
tc qdisc add dev lo parent 1:2 handle 20: netem $NETEM
for p in $PORT; do tc filter add dev lo parent 1: protocol ip u32 match ip dport $p 0xffff flowid 1:2; done
"$@"' _ "$@"
