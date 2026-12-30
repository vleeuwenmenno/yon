#!/usr/bin/env bash
# usage: feel.sh TOOL PROGRAM "NETEM"   (run from poc/out; KOH=path to koh to include it)
set -euo pipefail; P=$(cd "$(dirname "$0")" && pwd)
[ "$1" = ssh ] && T="net.ipv4.tcp_congestion_control=cubic" || T="net.ipv4.tcp_congestion_control=bbr net.ipv4.tcp_thin_linear_timeouts=1 net.ipv4.tcp_slow_start_after_idle=0"
CUTTER=; if [ "$2" = outage ]; then export CUT=$(mktemp -u); CUTTER="$P/cut.sh & "; fi
exec "$P/shaped.sh" "$3" "2222 60001 4500 47433" sh -c "sysctl -qw $T; $CUTTER exec unshare -U --map-user=$(id -u) --map-group=$(id -g) $P/out/venv/bin/python $P/feel.py $1 $2 ${KOH:-none}"
