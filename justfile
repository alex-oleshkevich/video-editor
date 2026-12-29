# Video editor task runner. Every workflow starts here: never call cargo or gradle directly,
# add or fix a recipe instead. A recipe body is one command; anything with a pipe, `&&`,
# a loop or a branch goes in scripts/<recipe>.sh, called with "$@".

set shell := ["bash", "-euo", "pipefail", "-c"]
set positional-arguments

[doc("List recipes")]
@default:
    just --list --unsorted

[group("setup")]
[doc("Install the agent skills in apm.yml and .apm/skills into .claude/skills and .agents/skills")]
install-skills *args:
    uvx --from apm-cli==0.40.2 apm install {{args}}

[group("setup")]
[doc("Build the Linux FFmpeg libraries and their dependencies")]
ffmpeg-linux directory:
    bash scripts/ffmpeg-linux.sh "$1"

[group("setup")]
[doc("Build the Linux desktop archive with its FFmpeg libraries")]
package-linux directory:
    bash scripts/package-linux-container.sh "$1"

package-linux-in-container directory:
    bash scripts/package-linux.sh "$1"

build-linux-release:
    cargo rustc --locked --release -p editor-desktop --bin video-editor -- -C 'link-arg=-Wl,--disable-new-dtags,-rpath,$ORIGIN/lib'

[group("setup")]
[doc("Build the macOS FFmpeg libraries and their dependencies")]
ffmpeg-macos directory:
    bash scripts/macos-env.sh "$1" bash scripts/ffmpeg-macos.sh "$1"

[group("setup")]
[doc("Build the macOS app bundle and its archive with the FFmpeg libraries")]
package-macos directory="target/macos":
    bash scripts/macos-env.sh "{{directory}}" bash scripts/package-macos.sh "{{directory}}"

build-macos-release:
    cargo rustc --locked --release -p editor-desktop --bin video-editor -- -C 'link-arg=-Wl,-rpath,@executable_path/../Frameworks'

[group("setup")]
[doc("Run a command against the macOS FFmpeg build: just with-ffmpeg-macos ffmpeg-dir just test")]
with-ffmpeg-macos directory *command:
    bash scripts/macos-env.sh "$@"

[group("setup")]
[doc("Run a command against the Linux FFmpeg build: just with-ffmpeg-linux ffmpeg-dir just test")]
with-ffmpeg-linux directory *command:
    bash scripts/linux-env.sh "$@"

[group("check")]
[doc("Run a command in the Linux container of CI: just ci-linux build-dir just test")]
ci-linux directory *command:
    bash scripts/ci-linux.sh "$@"

[group("check")]
[doc("Start a macOS app bundle and look for its window")]
smoke-macos app output:
    bash scripts/smoke-macos.sh "$1" "$2"

[group("dev")]
[doc("Run the desktop app: just run, or just run path/to/project")]
run *args:
    cargo run --profile live -p editor-desktop -- "$@"

[group("dev")]
[doc("Build the desktop app without starting it: just build, or just build dev")]
build profile="live":
    cargo build --profile "$1" -p editor-desktop

[group("check")]
[doc("Format the code")]
fmt:
    cargo fmt --all

[group("check")]
[doc("Type-check everything")]
check *args:
    cargo check --workspace --all-targets "$@"

[group("check")]
[doc("Lint everything; a warning is an error")]
lint *args:
    cargo clippy --workspace --all-targets "$@" -- -D warnings

[group("check")]
[doc("Run the tests")]
test *args:
    cargo test --workspace "$@"

[group("check")]
[doc("Check the formatting")]
fmt-check:
    cargo fmt --all --check

[group("check")]
[doc("What CI runs: formatting, lints and tests")]
verify: fmt-check lint test

[group("android")]
[doc("Install the NDK, CMake, the Rust targets and cargo-ndk")]
android-setup:
    bash scripts/android-setup.sh

[group("android")]
[doc("Build the native library for both Android targets")]
android-native *args:
    bash scripts/android-native.sh "$@"

[group("android")]
[doc("Build the debug APK; extra arguments go to Gradle")]
android-build *args:
    bash scripts/android-build.sh Debug "$@"

[group("android")]
[doc("Build the unsigned release APK; extra arguments go to Gradle")]
android-release *args:
    bash scripts/android-build.sh Release "$@"
