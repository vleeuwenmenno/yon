#!/usr/bin/env bash
# Transport experiment between this machine and a real one. usage: poc/remote.sh SSH_HOST [ADDRESS]
# Needs key-based SSH. ADDRESS defaults to the other side's NetBird (wt0) address. Uses UDP 47433 there.
# Changes nothing permanent: the test program is removed from the other side afterwards.
set -euo pipefail
h=$1; P=$(cd "$(dirname "$0")" && pwd); W=$(mktemp -d); SSH="ssh -o BatchMode=yes -o ConnectTimeout=20 -o ControlPath=none"
(cd "$P/transport" && cargo build --release -q); B=$P/transport/target/release/transport; cd "$W"
key=$("$B" key); D=$($SSH "$h" mktemp -d /tmp/fsrsh-poc.XXXXXX)
trap '$SSH "$h" "rm -r $D; pkill -f $D/transport" 2>/dev/null || true; rm -r "$W"' EXIT
gzip -c "$B" | $SSH "$h" "gzip -d > $D/transport; chmod +x $D/transport"
ip=${2:-$($SSH "$h" "ip -4 -o addr show wt0" | grep -oE 'inet [0-9.]+' | cut -d' ' -f2)}
$SSH "$h" "timeout 600 $D/transport serve $ip:47433 $key 250" > cert &
for _ in $(seq 30); do sleep 1; [ -s cert ] && break; done; cert=$(head -1 cert); [ -n "$cert" ] || { echo "server did not start"; exit 1; }
ping -c 50 -i .2 -q "$ip" | tail -2
timeout 200 "$B" remote "$ip:47433" "$cert" connect 20 | sed 's/, [0-9.]* KB each.*/)/' || echo "connect test failed: is UDP 47433 blocked?"
for k in stream datagram paced; do timeout 120 "$B" remote "$ip:47433" "$cert" $k 200 50 1200 || echo "$k: failed"; done
TIMEFORMAT='new ssh connection: %R s'; for _ in 1 2 3; do time $SSH "$h" true; done
