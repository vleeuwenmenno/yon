#!/usr/bin/env bash
# inside shaped.sh: cut the link from 15 s to 45 s while keys are typed. usage: outage.sh BINARY
set -e
"$1" outage & p=$!; sleep 15
for c in 1 2; do tc qdisc change dev lo parent 1:$c handle ${c}0: netem loss 100%; done; sleep 30
for c in 1 2; do tc qdisc change dev lo parent 1:$c handle ${c}0: netem $NETEM; done; wait $p
