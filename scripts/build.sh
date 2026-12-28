#!/bin/bash
# Builds pogue-manager in the image of docker/Dockerfile, linked against glibc 2.31, into dist/, with the licences.
# Usage: scripts/build.sh [x86_64] [aarch64]        x86_64 when none is named
#        JOBS=6 scripts/build.sh ...               at most so many compilers at once
set -euo pipefail
repo="$(cd "$(dirname "$0")/.." && pwd)"
image=pogue-manager-build
[ $# -gt 0 ] || set -- x86_64
for a in "$@"; do
    case "$a" in x86_64|aarch64) ;; *) echo "usage: $0 [x86_64] [aarch64]" >&2; exit 1 ;; esac
done
# (an image with another Rust is built again)
rust="$(sed -n 's/^ARG RUST_VERSION=//p' "$repo/docker/Dockerfile")"
[ "$(docker image inspect -f '{{index .Config.Labels "pogue.rust"}}' "$image" 2>/dev/null)" = "$rust" ] || docker build -t "$image" "$repo/docker"
cache="$repo/target/release-build"
mkdir -p "$cache" "$repo/dist"
run() {
    docker run --rm -u "$(id -u):$(id -g)" -v "$repo:/src" -w /src "${net[@]}" \
        -e CARGO_HOME=/src/target/release-build/cargo -e CARGO_TARGET_DIR=/src/target/release-build \
        -e HOME=/tmp -e ZIG_GLOBAL_CACHE_DIR=/src/target/release-build/zig-cache -e CARGO_TERM_COLOR=never "$image" "$@"
}
# only this step needs the network
net=(); run cargo fetch --locked
net=(--network none)
for a in "$@"; do
    run cargo zigbuild --offline --locked --release -p pogue-manager ${JOBS:+-j "$JOBS"} --target "$a-unknown-linux-gnu.2.31"
    cp "$cache/$a-unknown-linux-gnu/release/pogue-manager" "$repo/dist/pogue-manager-$a"
    # the app looks for it before it updates itself
    (cd "$repo/dist" && sha256sum "pogue-manager-$a" > "pogue-manager-$a.sha256")
done
cp "$repo/NOTICE" "$repo/dist/"
run python3 scripts/licences.py > "$repo/dist/LICENCES.txt"
ls -l "$repo/dist"
