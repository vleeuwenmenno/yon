#!/usr/bin/env bash
# Throwaway experiments behind docs/research.md. Linux only; needs unprivileged user namespaces,
# iproute2, openssh, mosh, gcc, python3, btop, htop, vim.
#   poc/run.sh record    record the workloads (screens may show private data; output is git-ignored)
#   poc/run.sh wire      ssh / ssh -C / mosh bytes on the wire at 266 ms RTT
#   poc/run.sh diff      size of screen diffs for the same recordings
#   poc/run.sh link      TCP vs UDP state delivery under loss
#   poc/run.sh connect   ssh connection time, and text typed while connecting (run wire first)
#   poc/run.sh transport QUIC experiment: post-quantum only, connect, screens, idle, outage (needs cargo; ~6 min)
#   poc/run.sh terminals compare terminal libraries (needs cargo, zig 0.15.2 in PATH, tmux; run record first)
#   poc/run.sh feel      key press to letter on screen: ssh, tuned ssh, mosh, the demo, and koh if KOH=/path/to/koh (run wire first; ~8 min)
#   poc/feel.sh TOOL PROGRAM NETEM  one of those; also tab, fishtab, nano, nanomid, vimlines, enter, fishenter
#   poc/run.sh predict   prototype of replay prediction
#   poc/run.sh scrollback add late lines to a terminal's own scrollback (needs tmux)
#   poc/run.sh capture NAME CMD...   use any program yourself while its output is recorded
set -euo pipefail
P=$(cd "$(dirname "$0")" && pwd); O=$P/out; mkdir -p "$O/rec"; cd "$O"
[ -d venv ] || { python3 -m venv venv; venv/bin/pip -q install pyte; }
py=$O/venv/bin/python; rec() { "$py" "$P/record.py" "rec/$1.json" "$2" 200 50 "${@:3}"; }
case ${1:-} in
record)
  "$py" - <<'PY'
import json,argparse,shutil
shutil.copy(argparse.__file__,'sample.txt')
json.dump([[1+i*.25,'\x04' if i%2 else '\x06'] for i in range(36)],open('vim.keys','w'))
json.dump([[1+i*.15,c] for i,c in enumerate("echo hello world this is typing\rls -la /usr/bin | head -40\r")],open('sh.keys','w'))
json.dump(dict(cols=200,rows=50,secs=31,ev=[[.1,"aGVsbG8="]]),open('rec/idle.json','w'))
PY
  rec redraw60 10 - "$py" "$P/redraw.py" & rec btop 10 - btop & rec htop 10 - htop &
  rec vim 11 vim.keys vim -u NONE -c 'syntax on' -c 'set ft=python' sample.txt &
  rec typing 11 sh.keys bash --norc & wait ;;
capture) "$py" "$P/record.py" "rec/$2.json" 0 0 0 - "${@:3}"; echo "saved $O/rec/$2.json" ;;
diff) "$py" "$P/measure.py" $(ls rec/*.json | grep -v idle) ;;
wire)
  [ -f k ] || { ssh-keygen -qt ed25519 -N '' -f k; ssh-keygen -qt ed25519 -N '' -f hk; cp k.pub ak; chmod 600 ak; }
  printf 'Port 2222\nListenAddress 127.0.0.1\nHostKey %s/hk\nAuthorizedKeysFile %s/ak\nStrictModes no\nUsePAM no\nPidFile none\nCompression yes\n' "$O" "$O" > sshd.conf
  # sshd cannot chown a PTY to group tty inside a user namespace; stub it out for this sandbox only.
  echo 'int chown(const char*p,unsigned u,unsigned g){return 0;} int fchown(int f,unsigned u,unsigned g){return 0;}' > shim.c
  gcc -shared -fPIC -w -o shim.so shim.c
  cat > inner.sh <<E2
LD_PRELOAD=$O/shim.so $(command -v sshd) -D -e -f sshd.conf 2>sshd.log & sleep 1
$py $P/wire.py \$1 \$2; kill %1
E2
  for r in rec/*.json; do for m in ssh ssh-C mosh; do
    timeout 90 unshare -rn sh -c "ip link set lo mtu 1500 up; tc qdisc add dev lo root netem delay 133ms limit 100000; exec unshare -U --map-user=$(id -u) --map-group=$(id -g) bash inner.sh $m $r" &
  done; done; wait; rm -f mark-* ;;
connect)
  [ -f sshd.conf ] || { echo "run '$0 wire' first" >&2; exit 1; }
  unshare -rn sh -c "ip link set lo mtu 1500 up; tc qdisc add dev lo root netem delay 133ms limit 100000; exec unshare -U --map-user=$(id -u) --map-group=$(id -g) bash -c 'LD_PRELOAD=$O/shim.so $(command -v sshd) -D -e -f sshd.conf 2>sshd.log & sleep 1; $py $P/connect.py; kill %1'" ;;
transport)
  (cd "$P/transport" && cargo build --release -q); B=$P/transport/target/release/transport
  JP="delay 133ms limit 1000"; JL="delay 133ms loss 2% limit 1000"; SAT="delay 300ms loss 5% rate 64kbit limit 100"
  r() { local l=$1 q=$2; shift 2; "$P/shaped.sh" "$q" 4433 "$@" 2>&1 | grep -v START | sed "s/^/[$l] /"; }
  { r japan "$JP" "$B" classical & r japan "$JP" "$B" connect 40 & r "japan 2% loss" "$JL" "$B" connect 40 & r satellite "$SAT" "$B" connect 40 &
    for k in stream datagram paced; do r "japan 2% loss" "$JL" "$B" screen $k 200 50 1200 & r satellite "$SAT" "$B" screen $k 200 50 1200 &
      r "satellite overloaded" "$SAT" "$B" screen $k 1000 50 1200 & done
    r japan "$JP" "$B" idle 120 & r "satellite, 30 s outage" "$SAT" "$P/outage.sh" "$B" & wait; } | sort ;;
terminals)
  (cd "$P/terminals" && cargo build --release -q); mkdir -p raw; python3 "$P/terminals/prepare.py" rec raw; cd raw
  n=$(ls | grep -vE '\.(tmux|ghostty|alacritty|size)$'); "$P/terminals/target/release/terminals" $n; export LC_ALL=C.UTF-8
  for f in $n; do tmux -L fsrshpoc -f /dev/null new-session -d -x $(cut -d' ' -f1 $f.size) -y $(cut -d' ' -f2 $f.size) "stty raw -echo; tmux -L fsrshpoc set -g status off; sleep .3; cat $f; sleep 8"
    sleep 3; tmux -L fsrshpoc capture-pane -p > $f.tmux; tmux -L fsrshpoc kill-server; done
  python3 "$P/terminals/compare.py" . $n ;;
scrollback)
  export LC_ALL=C.UTF-8; tmux -L fsrshpoc -f /dev/null new-session -d -x 80 -y 24 "tmux -L fsrshpoc set -g status off; sleep .3; python3 $P/scrollback.py"
  sleep 2; tmux -L fsrshpoc capture-pane -p -S - | sed 's/ *$//' > sb; tmux -L fsrshpoc kill-server
  diff sb <(seq -f 'old %g' 0 136; seq -f 'live row %g' 0 23) && echo "scrollback and screen exactly right" ;;
feel)
  "$P/feel-all.sh" japan "delay 133ms limit 5000" shell cmds pause vim claude
  "$P/feel-all.sh" "japan 2% loss" "delay 133ms loss 2% limit 5000" shell cmds
  "$P/feel-all.sh" satellite "delay 300ms loss 5% rate 64kbit limit 100" shell cmds
  "$P/feel-all.sh" "1 Mbit" "delay 133ms rate 1mbit limit 200" flood ;;
predict) for s in shell vim cmds output password; do "$py" "$P/predict.py" 266 $s | tail -2; done ;;
link)
  for c in "delay 133ms" "delay 133ms loss 2%" "delay 133ms loss 10%" "delay 150ms 40ms loss gemodel 3% 30%"; do
    { x=$(unshare -rn sh -c "ip link set lo up; tc qdisc add dev lo root netem $c limit 10000; $py $P/link.py 1200"); printf '%s\n%s\n' "$c" "$x"; } &
  done; wait ;;
*) grep '^#' "$0" | tail -n +2; exit 1 ;;
esac
