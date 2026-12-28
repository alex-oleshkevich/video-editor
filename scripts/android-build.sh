#!/usr/bin/env bash
set -euo pipefail

bash scripts/android-native.sh
. scripts/android-env.sh
android/gradlew -p android :app:assembleDebug "$@"
