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

# What the runtime links statically, for its licenses and for the sources the LGPL asks for.
RUN fetch() { curl --fail --location --retry 2 -o "$1" "$3" && printf '%s  %s\n' "$2" "$1" | sha256sum --check; } \
    && mkdir /opt/appimage-sources /opt/appimage-licenses /tmp/notices \
    && cd /opt/appimage-sources \
    && fetch type2-runtime-20251108.tar.gz 4c4f6df4647c9f01f871d7edd3716d8aeeffda9d22ffbebe3fccd95a6ab52c95 \
        https://github.com/AppImage/type2-runtime/archive/refs/tags/20251108.tar.gz \
    && fetch fuse-3.15.0.tar.xz 70589cfd5e1cff7ccd6ac91c86c01be340b227285c5e200baa284e401eea2ca0 \
        https://github.com/libfuse/libfuse/releases/download/fuse-3.15.0/fuse-3.15.0.tar.xz \
    && fetch squashfuse-0.5.2.tar.gz db0238c5981dabbd80ee09ae15387f390091668ca060a7bc38047912491443d3 \
        https://github.com/vasi/squashfuse/archive/0.5.2.tar.gz \
    && cd /tmp/notices \
    && fetch zstd-1.5.6.tar.gz 8c29e06cf42aacc1eafc4077ae2ec6c6fcb96a626157e0593d5e82a34fd403c1 \
        https://github.com/facebook/zstd/releases/download/v1.5.6/zstd-1.5.6.tar.gz \
    && fetch zlib-1.3.1.tar.gz 9a93b2b7dfdac77ceba5a558a580e74667dd6fede4585b91eefb60f03b72df23 \
        https://github.com/madler/zlib/releases/download/v1.3.1/zlib-1.3.1.tar.gz \
    && fetch musl-1.2.5.tar.gz a9a118bbe84d8764da0ea0d28b3ab3fae8477fc7e4085d90102b8596fc7c75e4 \
        https://musl.libc.org/releases/musl-1.2.5.tar.gz \
    && fetch mimalloc-2.1.7.tar.gz 0eed39319f139afde8515010ff59baf24de9e47ea316a315398e8027d198202d \
        https://github.com/microsoft/mimalloc/archive/refs/tags/v2.1.7.tar.gz \
    && tar -xOf /opt/appimage-sources/type2-runtime-20251108.tar.gz \
        type2-runtime-20251108/LICENSE > /opt/appimage-licenses/appimage-runtime.txt \
    && tar -xOf /opt/appimage-sources/fuse-3.15.0.tar.xz \
        fuse-3.15.0/LGPL2.txt > /opt/appimage-licenses/libfuse.txt \
    && tar -xOf /opt/appimage-sources/squashfuse-0.5.2.tar.gz \
        squashfuse-0.5.2/LICENSE > /opt/appimage-licenses/squashfuse.txt \
    && tar -xOf zstd-1.5.6.tar.gz \
        zstd-1.5.6/LICENSE > /opt/appimage-licenses/zstd.txt \
    && tar -xOf zlib-1.3.1.tar.gz \
        zlib-1.3.1/LICENSE > /opt/appimage-licenses/zlib.txt \
    && tar -xOf musl-1.2.5.tar.gz \
        musl-1.2.5/COPYRIGHT > /opt/appimage-licenses/musl.txt \
    && tar -xOf mimalloc-2.1.7.tar.gz \
        mimalloc-2.1.7/LICENSE > /opt/appimage-licenses/mimalloc.txt \
    && rm -r /tmp/notices
