#!/bin/bash
# Disposable, offline rehearsal. No host mounts, port publishing or production identities.
set -euo pipefail
cd "$(dirname "$0")/../.."
work=$(mktemp -d)
image="yon-review-${work##*.}"
image=${image,,}
container=
cleanup() {
    if [[ -n $container ]]; then docker rm -f "$container" >/dev/null || true; fi
    if [[ -f $work/built ]]; then docker image rm "$image" >/dev/null || true; fi
    rm -rf "$work"
}
trap cleanup EXIT
mkdir "$work/context"
cp target/release/{yon,yond,yond-login,yon-session} packaging/review/Dockerfile "$work/context/"
docker build --network none --build-arg "BASE=${BASE:-debian:trixie-slim}" -q -t "$image" "$work/context/"
touch "$work/built"
container=$(docker run --network none --read-only --cap-drop ALL --security-opt no-new-privileges \
    --pids-limit 64 --memory 256m --cpus 1 --tmpfs /home/review:rw,nosuid,nodev,noexec,size=16m,uid=19771,gid=19771,mode=700 \
    --tmpfs /tmp:rw,nosuid,nodev,noexec,size=8m --log-driver none -d "$image")
ssh-keygen -q -t ed25519 -N '' -f "$work/test"
docker exec -i "$container" sh -ec 'umask 077; cat >allowed.pub' < "$work/test.pub"
docker exec -i "$container" sh -ec 'umask 077; cat >test; mkdir -p .config/yon
printf "[127.0.0.1]:4444 " >.config/yon/known_hosts
cat yon/host_key.pub >>.config/yon/known_hosts' < "$work/test"
timeout 20 docker exec "$container" yon -p 4444 -i /home/review/test -n review@127.0.0.1 'id -un' | grep -x review
echo 'Disposable login passed.'
