#!/usr/bin/env bash
set -euo pipefail

if [[ $(uname -s)-$(uname -m) != Darwin-arm64 ]]; then
    echo "this builds only on a Mac with Apple Silicon, in a Terminal that does not use Rosetta" >&2
    exit 1
fi

missing=""
need() {
    missing="$missing"$'\n'"  - $1"
}

[[ $PWD != *" "* ]] || need "a repository path without spaces (FFmpeg cannot build in $PWD)"

# GPUI compiles its shaders with xcrun metal, which the Command Line Tools do not have.
if ! xcrun -sdk macosx metal --version >/dev/null 2>&1; then
    need "the Metal compiler: install Xcode from the App Store (the Command Line Tools are not enough) and open it once; for Xcode 26 or later also run: DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer xcodebuild -downloadComponent MetalToolchain"
fi

formulas=""
for tool in just:just cmake:cmake meson:meson ninja:ninja pkg-config:pkgconf rsvg-convert:librsvg; do
    command -v "${tool%:*}" >/dev/null || formulas="$formulas ${tool#*:}"
done
[[ -z $formulas ]] || need "Homebrew packages: brew install$formulas"

required=$(sed -n 's/^rust-version = "1\.\([0-9]*\)"$/\1/p' Cargo.toml)
found=$(rustc --version 2>/dev/null | sed -n 's/^rustc 1\.\([0-9]*\)\..*/\1/p' || true)
if [[ -z $found ]]; then
    need "Rust 1.$required or later: https://rustup.rs"
elif ((found < required)); then
    need "Rust 1.$required or later (this is 1.$found): rustup update stable"
fi

if [[ -n $missing ]]; then
    printf 'cannot build, install what is missing and run again:%s\n' "$missing" >&2
    exit 1
fi
