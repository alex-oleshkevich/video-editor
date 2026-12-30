#!/usr/bin/env bash
set -euo pipefail

mkdir -p "$1"
output=$(realpath "$1")
exec 9>"${XDG_RUNTIME_DIR:-/tmp}/video-editor-linux-package-$UID.lock"
flock 9

docker build -t video-editor-linux-build:bookworm -f scripts/package-linux.Dockerfile scripts
docker run --rm --cpus 4 --user "$(id -u):$(id -g)" \
    --mount "type=bind,source=$PWD,target=/project,readonly" \
    --mount "type=bind,source=$output,target=/out" \
    --workdir /project --env CARGO_HOME=/out/bookworm/cargo \
    --env RUSTUP_HOME=/usr/local/rustup --env CARGO_BUILD_JOBS=4 --env FFMPEG_JOBS=4 \
    video-editor-linux-build:bookworm just package-linux-in-container /out/bookworm

mv "$output/bookworm/"video-editor-linux-*.AppImage "$output/bookworm/"video-editor-linux-*-sources.tar.gz "$output/"
