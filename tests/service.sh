#!/bin/bash
# Installs the system service in a container that runs systemd, and logs in from this machine.
# usage: service.sh debian|ubuntu|arch|fedora
# Needs docker, a C compiler and PAM headers, `cargo build --release` for the client, and the packages of packaging/build.sh
set -u
cd "$(dirname "$0")/.." || exit
work=$(mktemp -d) || exit 1
distro=$1 failed=0 name=
image=yon-test-${work##*.}
image=${image,,}
cleanup() {
  if [ -n "$name" ]; then docker rm -f "$name" >/dev/null; fi
  if [ -f "$work/built" ]; then docker image rm "$image" >/dev/null 2>&1 || :; fi
  rm -rf "$work"
}
trap cleanup EXIT
case $distro in
  debian) from=debian:13 kind=deb ;;
  ubuntu) from=ubuntu:26.04 kind=deb ;;
  arch) from=archlinux:latest kind=pkg.tar.zst ;;
  fedora) from=fedora:latest kind=rpm ;;
esac
case $kind in
  deb) setup='apt-get -qq update && apt-get -qq install -y systemd dbus libpam-systemd sudo python3 procps /ctx/yon.deb' ;;
  rpm) setup='dnf -yq install systemd sudo python3 procps-ng util-linux /ctx/yon.rpm' ;;
  *) setup='pacman -Syu --noconfirm --needed sudo python procps-ng && pacman -U --noconfirm /ctx/yon.pkg.tar.zst' ;;
esac
cc -fPIC -shared tests/pam-credentials.c -o "$work/credentials.so" || exit 1
mkdir "$work/ctx"
cp target/packages/yon*."$kind" "$work/ctx/yon.$kind" || exit
docker build -q -t "$image" -f - "$work/ctx" >/dev/null <<END || exit
FROM $from
ENV DEBIAN_FRONTEND=noninteractive
RUN --mount=type=bind,target=/ctx $setup
RUN systemd-sysusers; systemctl mask systemd-udevd.service systemd-resolved.service systemd-networkd.service systemd-networkd-wait-online.service getty.target console-getty.service systemd-firstboot.service
# Credentials reach services through shared mounts, as on a real system.
CMD ["/bin/sh", "-c", "mount --make-rshared /; exec /sbin/init"]
END
touch "$work/built"
name=$(docker run -d --cgroupns=private --security-opt seccomp=unconfined --security-opt apparmor=unconfined \
  --security-opt writable-cgroups=true --cap-add SYS_ADMIN --cap-add AUDIT_CONTROL --cap-add AUDIT_WRITE --cap-add SYS_PTRACE \
  --tmpfs /run --tmpfs /tmp "$image") || exit
inside() { docker exec "$name" "$@"; }
for _ in $(seq 100); do inside systemctl is-active -q multi-user.target && break; sleep .2; done
ip=$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$name")

export HOME=$work XDG_CONFIG_HOME=$work/c XDG_STATE_HOME=$work/s XDG_RUNTIME_DIR=$work
unset SSH_AUTH_SOCK
for key in alice bob; do ssh-keygen -q -t ed25519 -N '' -C $key -f "$work/$key"; done
inside useradd -m -s /bin/bash -G users alice
inside useradd -m -s /bin/bash bob
for user in alice bob root; do
  home=$(inside sh -c "echo ~$user")
  inside install -d -m700 -o "$user" "$home/.ssh"
  docker exec -i "$name" sh -c "cat > $home/.ssh/authorized_keys; chown $user $home/.ssh/authorized_keys; chmod 600 $home/.ssh/authorized_keys" <"$work/$([ $user = root ] && echo alice || echo $user).pub"
done
inside sh -c "echo 'listen = [\"$ip\", \"10.77.0.1:4440\"]' >> /etc/yon/yond.toml"   # the second address does not exist
inside systemctl enable --now yond || { inside journalctl --no-pager -n 40; [ -n "${KEEP:-}" ] && trap - EXIT; exit 1; }
mkdir -p -m 700 "$work/c/yon"
echo "[$ip]:444 $(inside cat /etc/yon/host_key.pub)" >"$work/c/yon/known_hosts"
chmod 600 "$work/c/yon/known_hosts"

go() { local who=$1 key=$2; shift 2; timeout 40 target/release/yon -i "$work/$key" -l "$who" "$ip" "$@" 2>&1; }
check() { # name, expected pattern, text
  if grep -qE -- "$2" <<<"$3"; then echo "  ok    $1"; else echo "  WRONG $1: $3"; failed=1; fi
}
echo "$distro: $(inside sh -c '. /etc/os-release; echo $PRETTY_NAME'), $(inside systemctl --version | head -1)"
check 'network process has no rights' '^yon 0*400$' "$(inside sh -c 'p=$(pidof yond); echo $(ps -o user= -p $p) $(sed -n "s/^CapEff:\t//p" /proc/$p/status)')"
check 'host key is private' '^600 root$' "$(inside stat -c '%a %U' /etc/yon/host_key)"
check 'another user cannot ask for a login' '^denied$' "$(inside runuser -u bob -- python3 -c '
import errno, socket
with socket.socket(socket.AF_UNIX) as s:
    try:
        s.connect("/run/yon/login")
    except OSError as e:
        if e.errno == errno.EACCES:
            print("denied")
')"
check 'alice is alice' '^alice alice' "$(go alice alice -n 'id -un; id -Gn' | xargs)"
check 'session directory is private' '^denied$' "$(inside runuser -u bob -- python3 -c '
import os
try:
    os.listdir("/run/yon/sessions")
except PermissionError:
    print("denied")
')"
check 'with all her groups' 'users' "$(go alice alice -n id -Gn)"
check 'bob too' '^bob$' "$(go bob bob -n id -un)"
check 'in a systemd session' 'session-[^/]*\.scope' "$(go alice alice -n cat /proc/self/cgroup)"
check 'known to logind' 'yes' "$(go alice alice -n 'loginctl show-session $XDG_SESSION_ID -p Remote --value')"
check 'with a runtime directory' '^/run/user/[0-9]+$' "$(go alice alice -n 'ls -d $XDG_RUNTIME_DIR')"
inside sh -c 'echo "alice ALL=(root) NOPASSWD: /usr/lib/yon/stop-sessions --check" >/etc/sudoers.d/yon-test && chmod 440 /etc/sudoers.d/yon-test' || exit 1
check 'refuses removal from a yon login' 'Remove yon from another login' "$(go alice alice -n 'sudo -n /usr/lib/yon/stop-sessions --check')"
inside rm /etc/sudoers.d/yon-test || exit 1
check 'may gain rights later, as sudo needs' '0$' "$(go alice alice -n 'grep NoNewPrivs /proc/self/status')"
check 'but has none now' '^CapEff:.0+$' "$(go alice alice -n 'grep CapEff /proc/self/status')"
check 'the login shell reads its files' '^on$' "$(echo 'shopt -q login_shell && echo on' | go alice alice)"
check 'a terminal of her own' '^/dev/pts/[0-9]+ alice 6[0-9]0' "$(script -qec "target/release/yon -t -i $work/alice -l alice $ip 'echo \$(tty) \$(stat -c \"%U %a\" \$(tty)) \$TERM'" /dev/null </dev/null | grep -ao '/dev/pts.*')"
check 'a language that is not here does no harm' 'UTF-8$' "$(LC_ALL= LC_CTYPE=UTF-8 LANG=xx_XX.UTF-8 go alice alice -n locale charmap 2>/dev/null)"
docker exec -d "$name" systemd-socket-activate -l 127.0.0.1:8000 --inetd -a echo through the tunnel
target/release/yon -i "$work/alice" -l alice -N -L 18444:localhost:8000 "$ip" 2>/dev/null & job=$!; sleep 1.5
check 'a tunnel' '^through the tunnel$' "$(timeout 5 bash -c 'cat </dev/tcp/127.0.0.1/18444')"
check 'made by her, not by root or yon' '^alice$' "$(inside ps -o user= -C yon-session | sort -u)"
kill -INT $job; wait $job
eval "$(ssh-agent -a "$work/agent")" >/dev/null; ssh-add -q "$work/alice"
check 'her SSH agent, for her alone' '^700 alice$' "$(go alice alice -A -n 'test -S $SSH_AUTH_SOCK && stat -c "%a %U" $(dirname $SSH_AUTH_SOCK)')"
ssh-agent -k >/dev/null; unset SSH_AUTH_SOCK
check 'wrong key' 'none of your keys' "$(go alice bob -n id)"
check 'no such account' 'none of your keys' "$(go nobody2 alice -n id)"
check 'root' 'none of your keys' "$(go root alice -n id)"
inside sh -c 'mv ~alice/.ssh/authorized_keys ~alice/.ssh/mine; ln -s ~bob/.ssh/authorized_keys ~alice/.ssh/authorized_keys'
check "a link to another user's keys" 'none of your keys' "$(go alice bob -n id)"
inside sh -c 'mv ~alice/.ssh/mine ~alice/.ssh/authorized_keys'
docker exec -i "$name" sh -c 'cat >/usr/lib/yon/test-credentials.so' <"$work/credentials.so" || exit 1
inside cp /etc/pam.d/yon /run/pam-original || exit 1
inside sh -c 'printf "%s\n" "auth required /usr/lib/yon/test-credentials.so" "account required pam_permit.so" "session required pam_deny.so" >/etc/pam.d/yon' || exit 1
go bob bob -n id >/dev/null && exit 1
inside cp /run/pam-original /etc/pam.d/yon || exit 1
check 'PAM rolls back credentials after a denied session' '^establish delete$' "$(inside cat /run/yon-credentials | xargs)"
inside usermod -e 1 bob; check 'expired account' 'expired' "$(go bob bob -n id)"; inside usermod -e '' bob
inside sh -c 'echo closed today > /run/nologin'; check 'nologin' 'closed today' "$(go bob bob -n id)"; inside rm /run/nologin
inside usermod -s /usr/sbin/nologin bob; check 'account without a shell' 'not available|cannot start' "$(go bob bob -n id)"; inside usermod -s /bin/bash bob
inside sed -i '$a allow_users = ["alice"]' /etc/yon/yond.toml
check 'account that the settings leave out' 'none of your keys' "$(go bob bob -n id)"
check 'and one they let in' '^alice$' "$(go alice alice -n id -un)"

go alice alice 'for i in $(seq 50); do echo $i; sleep .1; done; cat' <<<"input" >"$work/out" & job=$!
sleep 1.5; inside systemctl restart yond; sleep 1; inside systemctl kill -s KILL yond; wait $job
check 'a command survives a restart and a crash' '^same$' "$( (seq 50; echo input) | cmp - "$work/out" && echo same)"
sleep 1
check 'nothing is left behind' '^0 0$' "$(echo "$(inside sh -c 'ls -d /run/yon/sessions/*/ 2>/dev/null | wc -l') $(inside pgrep -c 'yond-login|yon-session')")"
# Make the helper unavailable during a reconnect, as when its socket is full.
go alice alice -n 'echo ready; sleep 6; echo resumed' >"$work/reconnect" & job=$!
for _ in $(seq 50); do grep -q '^ready$' "$work/reconnect" && break; sleep .1; done
grep -q '^ready$' "$work/reconnect" || exit 1
inside mv /usr/lib/yon/yond-login /usr/lib/yon/away || exit 1
inside systemctl restart yond || exit 1
sleep 3
inside mv /usr/lib/yon/away /usr/lib/yon/yond-login || exit 1
wait "$job"
check 'a temporarily unavailable login helper preserves the return key' '^resumed$' "$(cat "$work/reconnect")"
inside sed -i '$a sessions_per_user = 2' /etc/yon/yond.toml
for _ in 1 2 3 4 5 6; do go alice alice -n 'sleep 60' >/dev/null & done; sleep 1.5
check 'six at the same moment get two places' '^2$' "$(inside sh -c 'ls -d /run/yon/sessions/*/ | wc -l')"
check 'one user cannot take all places' 'already has 2 sessions' "$(go alice alice -n id)"
sessions_gone() {
  for _ in $(seq 50); do
    if inside sh -c 'test -z "$(ls -d /run/yon/sessions/*/ 2>/dev/null)" && ! pgrep -x "yond-login|yon-session" >/dev/null'; then
      echo gone
      return
    fi
    sleep .1
  done
}
inside loginctl terminate-user alice || exit 1
check 'termination ends active sessions before their commands finish' '^gone$' "$(sessions_gone)"
wait
silent=0
for try in $(seq "${STOPS:-3}"); do # a race between what gets killed first
  go alice alice -n 'sleep 60' >"$work/stop" & job=$!; sleep 1.5; inside systemctl poweroff 2>/dev/null; wait $job
  grep -q 'shutting down' "$work/stop" || { silent=$((silent + 1)); echo "try $try: $(cat "$work/stop")"; }
  docker wait "$name" >/dev/null; docker start "$name" >/dev/null
  for _ in $(seq 100); do inside systemctl is-active -q yond && break; sleep .2; done
done
check 'a machine that stops says so' '^0$' "$silent"
check 'and it is there again after the start' '^alice$' "$(go alice alice -n id -un)"
inside sh -c 'mv ~alice/.ssh/authorized_keys ~alice/.ssh/mine; mkfifo ~alice/.ssh/authorized_keys; chown alice ~alice/.ssh/authorized_keys'
check 'a pipe instead of keys does not hang' 'none of your keys' "$(go alice alice -n id)"
inside sed -i '$a alow_users = []' /etc/yon/yond.toml
check 'a typo in the settings lets nobody in' 'ended the login' "$(go alice alice -n id)"
inside sed -i '$d' /etc/yon/yond.toml
inside sh -c 'mv -f ~alice/.ssh/mine ~alice/.ssh/authorized_keys'
inside chmod 0644 /etc/yon/host_key || exit 1
if inside systemctl restart yond; then
  echo '  WRONG server accepted exposed host key'
  failed=1
else
  echo '  ok    server rejected exposed host key'
fi
inside chmod 0600 /etc/yon/host_key || exit 1
inside systemctl restart yond || exit 1
timeout 20 target/release/yon -i "$work/alice" -l alice "$ip" -n 'echo $$ > /tmp/yon-job; echo running; exec sleep 120' >"$work/removal" & job=$!
for _ in $(seq 50); do grep -q '^running$' "$work/removal" && break; sleep .1; done
check 'active command before removal' '^running$' "$(cat "$work/removal")"
case $kind in
  deb) inside apt-get -qq remove -y yon || exit 1 ;;
  rpm) inside dnf -yq remove yon || exit 1 ;;
  *) inside pacman -R --noconfirm yon || exit 1 ;;
esac
check 'removal ends active sessions' '^gone$' "$(sessions_gone)"
check 'removal ends the running command' '^ended$' "$(inside sh -c 'pid=$(cat /tmp/yon-job) && test ! -d "/proc/$pid" && echo ended')"
check 'removal stops the server and socket' '^stopped$' "$(inside sh -c 'test ! -e /usr/bin/yond && ! systemctl is-active --quiet yond.service yond-login.socket && echo stopped')"
kill -INT "$job" 2>/dev/null || :
wait "$job" || :
[ $failed = 0 ] || inside journalctl --no-pager -n 60 -o cat
exit $failed
