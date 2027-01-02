#!/usr/bin/env bash
set -euo pipefail

. scripts/android-env.sh

export ANDROID_NDK_HOME="$ANDROID_HOME/ndk/$(version ndk)"
export CMAKE="$ANDROID_HOME/cmake/$(version cmake)/bin/cmake"
export LIBCLANG_PATH="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/lib"
# .cargo/config.toml turns on x86 extensions that Android devices do not guarantee.
export GGML_NATIVE=OFF GGML_AVX=OFF GGML_AVX2=OFF GGML_FMA=OFF GGML_F16C=OFF GGML_BMI2=OFF
# Without these instructions a phone needs several times longer to recognise speech.
export GGML_CPU_ARM_ARCH=armv8.2-a+dotprod+fp16

# For CMake, which cargo-ndk tells neither where the NDK is nor which API level to use.
export ANDROID_NDK_ROOT="$ANDROID_NDK_HOME"
CMAKE_SYSTEM_VERSION=$(version minSdk)
export CMAKE_SYSTEM_VERSION

# NDK headers refuse a target without an API level, and cargo-ndk gives bindgen none.
sysroot="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/sysroot"
bindgen_args=()
for target in aarch64-linux-android x86_64-linux-android; do
  args="--sysroot=$sysroot --target=$target$CMAKE_SYSTEM_VERSION"
  bindgen_args+=("BINDGEN_EXTRA_CLANG_ARGS_$target=$args")
done

# Only `cargo ndk` goes through the build queue of this computer, `cargo-ndk` does not.
env "${bindgen_args[@]}" \
  cargo ndk -t arm64-v8a -t x86_64 --platform "$CMAKE_SYSTEM_VERSION" \
  -o android/app/build/jniLibs --link-libcxx-shared \
  build --release -p editor-android "$@"
