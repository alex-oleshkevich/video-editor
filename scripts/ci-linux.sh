#!/usr/bin/env bash
set -euo pipefail

mkdir -p "$1"
work=$(realpath "$1")
shift

docker build -t video-editor-linux-build:bookworm -f scripts/package-linux.Dockerfile scripts
docker build -t video-editor-linux-ci -f scripts/ci-linux.Dockerfile scripts
docker run --rm --user "$(id -u):$(id -g)" \
    --mount "type=bind,source=$PWD,target=/project,readonly" \
    --mount "type=bind,source=$work,target=/out" \
    --workdir /project --env CARGO_HOME=/out/cargo --env CARGO_TARGET_DIR=/out/target \
    --env RUSTUP_HOME=/usr/local/rustup --env CARGO_INCREMENTAL=0 --env CARGO_PROFILE_DEV_DEBUG=0 \
    video-editor-linux-ci just with-ffmpeg-linux /out "$@"
