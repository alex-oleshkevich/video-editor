FROM video-editor-linux-build:bookworm

# The tests call ffmpeg and ffprobe, and draw on a software Vulkan device.
RUN apt-get update && apt-get install -y --no-install-recommends ffmpeg mesa-vulkan-drivers \
    && rm -rf /var/lib/apt/lists/* \
    && rustup component add clippy rustfmt
