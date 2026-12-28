#!/usr/bin/env bash
set -euo pipefail

mkdir -p "$1"
prefix="$(realpath "$1")/install"
shift

export MACOSX_DEPLOYMENT_TARGET=14.2
# LIBDIR, not PATH: a Homebrew copy of a library must never be found.
export PKG_CONFIG_LIBDIR="$prefix/lib/pkgconfig"
unset PKG_CONFIG_PATH

exec "$@"
