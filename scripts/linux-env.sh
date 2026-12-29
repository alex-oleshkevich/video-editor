#!/usr/bin/env bash
set -euo pipefail

mkdir -p "$1"
work=$(realpath "$1")
prefix="$work/install"
shift
if [[ ! -f $prefix/share/ffmpeg-licenses/ffmpeg.txt ]]; then
    just ffmpeg-linux "$work"
fi

export PKG_CONFIG_PATH="$prefix/lib/pkgconfig"
export LD_LIBRARY_PATH="$prefix/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"

exec "$@"
