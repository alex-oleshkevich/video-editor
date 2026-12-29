#!/usr/bin/env bash
set -euo pipefail

unsigned=$1
signed=$2
: "${ANDROID_KEYSTORE_BASE64:?set the repository secret ANDROID_KEYSTORE_BASE64}"
: "${ANDROID_KEYSTORE_PASSWORD:?set the repository secret ANDROID_KEYSTORE_PASSWORD}"

. scripts/android-env.sh
apksigner="$ANDROID_HOME/build-tools/$(version buildTools)/apksigner"

keystore=$(mktemp "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/keystore.XXXXXX")
trap 'rm -f -- "$keystore"' EXIT
base64 --decode <<< "$ANDROID_KEYSTORE_BASE64" > "$keystore"

# A v4 signature is a second file beside the APK, and it would be published too.
"$apksigner" sign --ks "$keystore" --ks-pass env:ANDROID_KEYSTORE_PASSWORD \
    --v4-signing-enabled false --out "$signed" "$unsigned"
"$apksigner" verify --print-certs "$signed"
rm -- "$unsigned"
