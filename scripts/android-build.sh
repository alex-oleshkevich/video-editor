#!/usr/bin/env bash
set -euo pipefail

variant=$1
shift

bash scripts/android-native.sh
. scripts/android-env.sh
android/gradlew -p android ":app:assemble$variant" "$@"
