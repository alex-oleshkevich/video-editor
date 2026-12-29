FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979 AS ffmpeg

RUN apt-get update && apt-get install -y --no-install-recommends ffmpeg \
    && mkdir -p /ffmpeg/lib \
    && cp /usr/bin/ffmpeg /usr/bin/ffprobe /ffmpeg/ \
    && for library in $({ ldd /usr/bin/ffmpeg; ldd /usr/bin/ffprobe; } | grep -oE '/[^[:space:]]+'); do cp -L "$library" /ffmpeg/lib/ || exit; done

FROM video-editor-linux-build:bookworm

# The tests draw on a software Vulkan device.
RUN apt-get update && apt-get install -y --no-install-recommends mesa-vulkan-drivers \
    && rm -rf /var/lib/apt/lists/* \
    && rustup component add clippy rustfmt

# The tests make footage with FFmpeg options that bookworm's 5.1 does not have.
COPY --from=ffmpeg /ffmpeg /opt/ffmpeg
RUN for tool in ffmpeg ffprobe; do \
        printf '#!/bin/sh\nexec /opt/ffmpeg/lib/ld-linux-* --library-path /opt/ffmpeg/lib /opt/ffmpeg/%s "$@"\n' "$tool" > "/usr/local/bin/$tool" \
        && chmod +x "/usr/local/bin/$tool" && "$tool" -version || exit; \
    done
