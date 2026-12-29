#!/usr/bin/env bash
set -euo pipefail

mkdir -p "$1"
work=$(realpath "$1")
shift

export MACOSX_DEPLOYMENT_TARGET=14.2
# LIBDIR, not PATH: a Homebrew copy of a library must never be found.
export PKG_CONFIG_LIBDIR="$work/install/lib/pkgconfig"
# Nothing from the person's shell may move the build or add libraries to it.
unset PKG_CONFIG_PATH FFMPEG_DIR CARGO_TARGET_DIR CFLAGS CPPFLAGS CXXFLAGS LDFLAGS CPATH LIBRARY_PATH
# Downloaded crates stay inside the build folder, not in the home folder.
export CARGO_HOME="$work/cargo-home"
export CARGO_PROFILE_RELEASE_DEBUG=0

# Xcode may be installed while the Command Line Tools are still the selected tools.
xcode=/Applications/Xcode.app/Contents/Developer
if [[ -d $xcode && $(xcode-select -p 2>/dev/null) == /Library/Developer/CommandLineTools ]]; then
    export DEVELOPER_DIR=$xcode
fi

exec "$@"
