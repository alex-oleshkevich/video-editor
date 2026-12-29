#!/usr/bin/env bash
set -euo pipefail

tag=$1
files=$2

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)
if [[ $tag != "v$version" && $tag != "v$version-"* ]]; then
    echo "the tag $tag does not match the version $version in Cargo.toml" >&2
    exit 1
fi

kind=()
if [[ $tag == *-* ]]; then
    kind=(--prerelease)
fi

gh release create "$tag" "$files"/* --verify-tag --title "$tag" --notes-file scripts/release-notes.md "${kind[@]}"
