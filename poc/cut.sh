#!/usr/bin/env bash
# inside shaped.sh: once $CUT exists, wait 5 s and cut the link for 30 s
while [ ! -e "$CUT" ]; do sleep .1; done; rm -f "$CUT"; sleep 5
for c in 1 2; do tc qdisc change dev lo parent 1:$c handle ${c}0: netem loss 100%; done; sleep 30
for c in 1 2; do tc qdisc change dev lo parent 1:$c handle ${c}0: netem $NETEM; done
