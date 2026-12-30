#!/bin/sh
# Builds a package for Debian 13, Ubuntu 25.04 and later, in a container. usage: build.sh [OUTPUT DIRECTORY]
set -eu
here=$(cd "$(dirname "$0")" && pwd)
out=$(realpath "${1:-.}")
docker run --rm -v "$here/../..:/src:ro" -v "$out:/out" -v fsrsh-debian-cargo:/usr/local/cargo/registry -v fsrsh-debian-target:/target \
  -e CARGO_TARGET_DIR=/target -e OWNER="$(id -u):$(id -g)" rust:1-trixie /src/packaging/debian/inside.sh
