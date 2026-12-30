#!/usr/bin/env bash
set -euo pipefail

file=$(mktemp)
trap 'rm -f -- "$file"' EXIT
curl --fail --location --retry 2 -o "$file" \
    https://github.com/getsops/sops/releases/download/v3.13.3/sops-v3.13.3.linux.amd64
sha256sum --check <<< "e5bec3346a873ae91d871550f3e698c1aad962aff462a080e40f25fde17fef6b  $file"
mkdir -p "$1"
install -m 0755 "$file" "$1/sops"
