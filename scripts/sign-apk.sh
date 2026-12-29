#!/usr/bin/env bash
set -euo pipefail

unsigned=$1
signed=$2
: "${SOPS_AGE_KEY:?set the repository secret SOPS_AGE_KEY}"

secret() {
    sops --decrypt --extract "[\"$1\"]" .secrets/android.yaml
}

. scripts/android-env.sh
apksigner="$ANDROID_HOME/build-tools/$(version buildTools)/apksigner"

keystore=$(mktemp "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/keystore.XXXXXX")
trap 'rm -f -- "$keystore"' EXIT
secret keystore | base64 --decode > "$keystore"
store_password=$(secret store_password)
export store_password

# A v4 signature is a second file beside the APK, and it would be published too.
"$apksigner" sign --ks "$keystore" --ks-pass env:store_password \
    --v4-signing-enabled false --out "$signed" "$unsigned"
"$apksigner" verify --print-certs "$signed"
rm -- "$unsigned"
