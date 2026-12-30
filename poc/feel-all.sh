#!/usr/bin/env bash
# usage: feel-all.sh LABEL "NETEM" PROGRAM...   every tool, in parallel
P=$(cd "$(dirname "$0")" && pwd); cd "$P/out"; l=$1 q=$2; shift 2
for t in ssh ssh-warm mosh demo ${KOH:+koh}; do for p in "$@"; do
  (timeout 240 "$P/feel.sh" $t $p "$q" 2>&1 | grep -vE '^(Attempt|Accepted|$)' | tail -3 | sed "s/^/[$l] /") & done; done | sort -k3,3 -k2,2
wait
