#!/usr/bin/env bash
set -euo pipefail

. scripts/android-env.sh

# No stdin: a licence that is not yet accepted fails here instead of being accepted.
"$ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager" \
  "ndk;$(version ndk)" "cmake;$(version cmake)" </dev/null
rustup target add aarch64-linux-android x86_64-linux-android
cargo install cargo-ndk --version "$(version cargoNdk)" --locked
