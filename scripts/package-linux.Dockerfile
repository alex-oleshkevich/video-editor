FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979 AS shaderc

RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends glslc=2025.2-1 \
    && mkdir -p /shaderc/lib \
    && cp /usr/bin/glslc /shaderc/glslc \
    && for library in $(ldd /usr/bin/glslc | grep -oE '/[^[:space:]]+'); do cp -L "$library" /shaderc/lib/ || exit; done

FROM rust:1.100-bookworm@sha256:ee8a3230f0354f37138a93947f3e75893448215e160623e125340aa2da114b1d

RUN apt-get update && apt-get install -y --no-install-recommends \
    clang cmake desktop-file-utils meson nasm ninja-build pkg-config squashfs-tools \
    libasound2-dev libclang-dev libdrm-dev libfontconfig1-dev libudev-dev libva-dev \
    libvulkan-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev zlib1g-dev \
    && rm -rf /var/lib/apt/lists/*

# Bookworm's glslc cannot compile the integer dot-product shaders.
COPY --from=shaderc /shaderc /opt/shaderc
RUN printf '%s\n' '#!/bin/sh' 'exec /opt/shaderc/lib/ld-linux-* --library-path /opt/shaderc/lib /opt/shaderc/glslc "$@"' \
    > /usr/local/bin/glslc \
    && chmod +x /usr/local/bin/glslc \
    && glslc --version

RUN curl --fail --location --retry 2 -o /tmp/vulkan-headers.tar.gz \
    https://codeload.github.com/KhronosGroup/Vulkan-Headers/tar.gz/refs/tags/v1.4.350 \
    && printf '%s  /tmp/vulkan-headers.tar.gz\n' 6dd105e5cc7ddab6e7b611ae2c1872740d1727557cc8bf9daf13d6de1e4b3999 | sha256sum --check \
    && tar -xzf /tmp/vulkan-headers.tar.gz -C /usr/local/include --strip-components=2 Vulkan-Headers-1.4.350/include \
    && rm /tmp/vulkan-headers.tar.gz

RUN arch=$(uname -m); \
    case "$arch" in \
      x86_64) sha=409044617b6f06517c1035e55ca38c8c856ff8b650e41bc2aa1ef82d5903a23e ;; \
      aarch64) sha=23871b1702bfd550fb5f901778fd4290ecf2ee034a45a889fbe96d89b188086d ;; \
      *) exit 1 ;; \
    esac \
    && curl --fail --location --retry 2 -o /tmp/just.tar.gz \
    "https://github.com/casey/just/releases/download/1.59.0/just-1.59.0-$arch-unknown-linux-musl.tar.gz" \
    && printf '%s  /tmp/just.tar.gz\n' "$sha" | sha256sum --check \
    && tar -xzf /tmp/just.tar.gz -C /usr/local/bin just \
    && rm /tmp/just.tar.gz

RUN arch=$(uname -m); \
    case "$arch" in \
      x86_64) sha=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d ;; \
      aarch64) sha=00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444 ;; \
      *) exit 1 ;; \
    esac \
    && curl --fail --location --retry 2 -o /opt/appimage-runtime \
    "https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-$arch" \
    && printf '%s  /opt/appimage-runtime\n' "$sha" | sha256sum --check
