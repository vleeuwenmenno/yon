#!/bin/bash
# Installs the system service in a container that runs systemd, and logs in from this machine.
# usage: service.sh debian|ubuntu|arch|fedora     needs docker, `cargo build --release`, and for
# all but arch the package that packaging/debian/build.sh leaves in target/packages
set -u
cd "$(dirname "$0")/.." || exit
distro=$1 name=fsrsh-test-$1 work=$(mktemp -d) failed=0
trap 'docker rm -f $name >/dev/null 2>&1; rm -rf "$work"' EXIT
deb=$(ls target/packages/fsrsh_*_amd64.deb 2>/dev/null | tail -1)
case $distro in
  debian) from=debian:13 setup='apt-get -qq update && apt-get -qq install -y systemd dbus libpam-systemd sudo procps /ctx/fsrsh.deb' ;;
  ubuntu) from=ubuntu:26.04 setup='apt-get -qq update && apt-get -qq install -y systemd dbus libpam-systemd sudo procps /ctx/fsrsh.deb' ;;
  arch) from=archlinux:latest setup='pacman -Syu --noconfirm --needed sudo procps-ng && cp -rT /ctx/root /' ;;
  fedora) from=fedora:latest setup='dnf -yq install systemd sudo procps-ng util-linux && cp -rT /ctx/root /' ;;
esac
mkdir "$work/ctx"
[ -n "$deb" ] && cp "$deb" "$work/ctx/fsrsh.deb"
[ "$distro" = arch ] && packaging/install.sh arch "$work/ctx/root"
[ "$distro" = fedora ] && (cd "$work" && ar x ctx/fsrsh.deb && mkdir ctx/root && tar -C ctx/root -xf data.tar.*) && cp packaging/pam/fedora "$work/ctx/root/etc/pam.d/fsrsh"
docker build -q -t "$name" -f - "$work/ctx" >/dev/null <<END || exit
FROM $from
ENV DEBIAN_FRONTEND=noninteractive
RUN --mount=type=bind,target=/ctx $setup
RUN systemd-sysusers; systemctl mask systemd-udevd.service systemd-resolved.service systemd-networkd.service systemd-networkd-wait-online.service getty.target console-getty.service systemd-firstboot.service
# Credentials reach services through shared mounts, as on a real system.
CMD ["/bin/sh", "-c", "mount --make-rshared /; exec /sbin/init"]
END
docker run -d --name "$name" --cgroupns=private --security-opt seccomp=unconfined --security-opt apparmor=unconfined \
  --security-opt writable-cgroups=true --cap-add SYS_ADMIN --cap-add AUDIT_CONTROL --cap-add AUDIT_WRITE --cap-add SYS_PTRACE \
  --tmpfs /run --tmpfs /tmp "$name" >/dev/null || exit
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
inside sh -c "echo 'listen = [\"$ip\", \"10.77.0.1:4440\"]' >> /etc/fsrsh/fsrshd.toml"   # the second address does not exist
inside systemctl enable --now fsrshd || { inside journalctl --no-pager -n 40; [ -n "${KEEP:-}" ] && trap - EXIT; exit 1; }
mkdir -p "$work/c/fsrsh"
echo "[$ip]:444 $(inside cat /etc/fsrsh/host_key.pub)" >"$work/c/fsrsh/known_hosts"

go() { local who=$1 key=$2; shift 2; timeout 40 target/release/fsrsh -i "$work/$key" -l "$who" "$ip" "$@" 2>&1; }
check() { # name, expected pattern, text
  if grep -qE -- "$2" <<<"$3"; then echo "  ok    $1"; else echo "  WRONG $1: $3"; failed=1; fi
}
echo "$distro: $(inside sh -c '. /etc/os-release; echo $PRETTY_NAME'), $(inside systemctl --version | head -1)"
check 'network process has no rights' '^fsrsh 0*400$' "$(inside sh -c 'p=$(pidof fsrshd); echo $(ps -o user= -p $p) $(sed -n "s/^CapEff:\t//p" /proc/$p/status)')"
check 'host key is private' '^600 root$' "$(inside stat -c '%a %U' /etc/fsrsh/host_key)"
check 'another user cannot ask for a login' 'denied' "$(inside su bob -c 'echo > /run/fsrsh/login; ls /run/fsrsh/sessions' 2>&1)"
check 'alice is alice' '^alice alice' "$(go alice alice -n 'id -un; id -Gn' | xargs)"
check 'with all her groups' 'users' "$(go alice alice -n id -Gn)"
check 'bob too' '^bob$' "$(go bob bob -n id -un)"
check 'in a systemd session' 'session-[^/]*\.scope' "$(go alice alice -n cat /proc/self/cgroup)"
check 'known to logind' 'yes' "$(go alice alice -n 'loginctl show-session $XDG_SESSION_ID -p Remote --value')"
check 'with a runtime directory' '^/run/user/[0-9]+$' "$(go alice alice -n 'ls -d $XDG_RUNTIME_DIR')"
check 'may gain rights later, as sudo needs' '0$' "$(go alice alice -n 'grep NoNewPrivs /proc/self/status')"
check 'but has none now' '^CapEff:.0+$' "$(go alice alice -n 'grep CapEff /proc/self/status')"
check 'the login shell reads its files' '^on$' "$(echo 'shopt -q login_shell && echo on' | go alice alice)"
check 'a terminal of her own' '^/dev/pts/[0-9]+ alice 6[0-9]0' "$(script -qec "target/release/fsrsh -t -i $work/alice -l alice $ip 'echo \$(tty) \$(stat -c \"%U %a\" \$(tty)) \$TERM'" /dev/null </dev/null | grep -ao '/dev/pts.*')"
check 'wrong key' 'none of your keys' "$(go alice bob -n id)"
check 'no such account' 'none of your keys' "$(go nobody2 alice -n id)"
check 'root' 'none of your keys' "$(go root alice -n id)"
inside sh -c 'mv ~alice/.ssh/authorized_keys ~alice/.ssh/mine; ln -s ~bob/.ssh/authorized_keys ~alice/.ssh/authorized_keys'
check "a link to another user's keys" 'none of your keys' "$(go alice bob -n id)"
inside sh -c 'mv ~alice/.ssh/mine ~alice/.ssh/authorized_keys'
inside usermod -e 1 bob; check 'expired account' 'expired' "$(go bob bob -n id)"; inside usermod -e '' bob
inside sh -c 'echo closed today > /run/nologin'; check 'nologin' 'closed today' "$(go bob bob -n id)"; inside rm /run/nologin
inside usermod -s /usr/sbin/nologin bob; check 'account without a shell' 'not available|cannot start' "$(go bob bob -n id)"; inside usermod -s /bin/bash bob
inside sed -i '$a allow_users = ["alice"]' /etc/fsrsh/fsrshd.toml
check 'account that the settings leave out' 'none of your keys' "$(go bob bob -n id)"
check 'and one they let in' '^alice$' "$(go alice alice -n id -un)"

go alice alice 'for i in $(seq 50); do echo $i; sleep .1; done; cat' <<<"input" >"$work/out" & job=$!
sleep 1.5; inside systemctl restart fsrshd; sleep 1; inside systemctl kill -s KILL fsrshd; wait $job
check 'a command survives a restart and a crash' '^same$' "$( (seq 50; echo input) | cmp - "$work/out" && echo same)"
sleep 1
check 'nothing is left behind' '^0 0$' "$(echo "$(inside sh -c 'ls -d /run/fsrsh/sessions/*/ 2>/dev/null | wc -l') $(inside pgrep -c 'fsrshd-login|fsrsh-session')")"
inside sed -i '$a sessions_per_user = 2' /etc/fsrsh/fsrshd.toml
for _ in 1 2 3 4 5 6; do go alice alice -n 'sleep 7' >/dev/null & done; sleep 1.5
check 'six at the same moment get two places' '^2$' "$(inside sh -c 'ls -d /run/fsrsh/sessions/*/ | wc -l')"
check 'one user cannot take all places' 'already has 2 sessions' "$(go alice alice -n id)"
inside loginctl terminate-user alice; wait
check 'an ended systemd session cleans up' '^0$' "$(sleep 1; inside sh -c 'ls -d /run/fsrsh/sessions/*/ 2>/dev/null | wc -l')"
inside sh -c 'mv ~alice/.ssh/authorized_keys ~alice/.ssh/mine; mkfifo ~alice/.ssh/authorized_keys; chown alice ~alice/.ssh/authorized_keys'
check 'a pipe instead of keys does not hang' 'none of your keys' "$(go alice alice -n id)"
inside sed -i '$a alow_users = []' /etc/fsrsh/fsrshd.toml
check 'a typo in the settings lets nobody in' 'ended the login' "$(go alice alice -n id)"
[ $failed = 0 ] || inside journalctl --no-pager -n 60 -o cat
exit $failed
