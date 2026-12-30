#!/usr/bin/env bash
set -euo pipefail

mkdir -p "$1"
work=$(realpath "$1")
prefix="$work/install"
mkdir -p "$prefix/lib" "$work/sources" "$work/build"
rm -f -- "$prefix/share/ffmpeg-licenses/ffmpeg.txt"
jobs=${FFMPEG_JOBS:-$(sysctl -n hw.ncpu)}

source_archive() {
    local name=$1 checksum=$2 url=$3
    local archive="$work/sources/$name.tar"

    if [[ ! -f $archive ]]; then
        curl --fail --location --retry 2 -o "$archive.part" "$url"
        mv "$archive.part" "$archive"
    fi
    shasum -a 256 --check <<< "$checksum  $archive"
    mkdir -p "$work/build/$name"
    tar -xf "$archive" --strip-components=1 -C "$work/build/$name"
}

# A library records the id of what it links to, so each id is set before FFmpeg links.
use_full_install_names() {
    local library id
    for library in "$prefix/lib/"*.dylib; do
        [[ -L $library ]] && continue
        id=$(otool -D "$library" | tail -n 1)
        install_name_tool -id "$prefix/lib/${id##*/}" "$library"
        codesign --force --sign - "$library"
    done
}

source_archive ffmpeg 1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433 https://ffmpeg.org/releases/ffmpeg-9.1.tar.xz
source_archive openh264 558544ad358283a7ab2930d69a9ceddf913f4a51ee9bf1bfb9e377322af81a69 https://codeload.github.com/cisco/openh264/tar.gz/refs/tags/v2.6.0
source_archive svt 95ce8fc2381ba707e65ac8b9b2e165915bfbe9cd4d2f7b0f58d64ce31bd98f6d https://gitlab.com/AOMediaCodec/SVT-AV1/-/archive/v4.3.0/SVT-AV1-v4.3.0.tar.gz
source_archive dav1d 401813f1f89fa8fd4295805aa5284d9aed9bc7fc1fdbe554af4292f64cbabe21 https://download.videolan.org/pub/videolan/dav1d/1.5.1/dav1d-1.5.1.tar.xz
source_archive vpx 26fcd3db88045dee380e581862a6ef106f49b74b6396ee95c2993a260b4636aa https://codeload.github.com/webmproject/libvpx/tar.gz/refs/tags/v1.15.2
source_archive opus 65c1d2f78b9f2fb20082c38cbe47c951ad5839345876e46941612ee87f9a7ce1 https://downloads.xiph.org/releases/opus/opus-1.5.2.tar.gz

cd "$work/build"
make -C openh264 -j "$jobs" PREFIX="$prefix" install-shared

for project in svt opus; do
    # Opus still declares a CMake older than CMake 4 accepts.
    cmake -S "$project" -B "$project/build" \
        -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$prefix" \
        -DCMAKE_INSTALL_LIBDIR=lib -DBUILD_SHARED_LIBS=ON \
        -DCMAKE_POLICY_VERSION_MINIMUM=3.5 \
        -DBUILD_TESTING=OFF -DBUILD_APPS=OFF -DBUILD_TOOLS=OFF
    cmake --build "$project/build" --parallel "$jobs"
    cmake --install "$project/build"
done

meson_options=""
[[ ! -f dav1d/build/meson-private/coredata.dat ]] || meson_options=--reconfigure
meson setup ${meson_options:+"$meson_options"} dav1d/build dav1d --prefix "$prefix" --libdir lib \
    --buildtype release -Denable_tools=false -Denable_tests=false
meson compile -C dav1d/build -j "$jobs"
meson install -C dav1d/build

(
    cd vpx
    # This release does not recognise macOS newer than 15, so the target is named.
    ./configure --target=arm64-darwin24-gcc --prefix="$prefix" --enable-shared --disable-static \
        --disable-examples --disable-tools --disable-unit-tests --disable-docs \
        || { tail -n 100 config.log; exit 1; }
    make -j "$jobs" install
)

use_full_install_names

cd ffmpeg
./configure --prefix="$prefix" --enable-shared --disable-static --disable-autodetect \
    --disable-doc --disable-ffplay --disable-gpl --disable-nonfree --enable-zlib \
    --enable-libopenh264 --enable-libsvtav1 --enable-libdav1d --enable-libvpx --enable-libopus \
    --enable-videotoolbox --extra-cflags="-I$prefix/include" --extra-ldflags="-L$prefix/lib" \
    || { tail -n 100 ffbuild/config.log; exit 1; }
make -j "$jobs"
make install

"$prefix/bin/ffmpeg" -L | grep -F 'Lesser General Public License'
encoders=$("$prefix/bin/ffmpeg" -hide_banner -encoders)
for encoder in libopenh264 libsvtav1 libvpx-vp9 libopus h264_videotoolbox hevc_videotoolbox png mjpeg; do
    grep -w "$encoder" <<< "$encoders"
done

licenses="$prefix/share/ffmpeg-licenses"
mkdir -p "$licenses"
cp ../openh264/LICENSE "$licenses/openh264.txt"
cp ../svt/LICENSE-BSD2.md ../svt/LICENSE.md "$licenses/"
cp ../dav1d/COPYING "$licenses/dav1d.txt"
cp ../vpx/LICENSE "$licenses/libvpx.txt"
cp ../vpx/PATENTS "$licenses/libvpx-patents.txt"
cp ../opus/COPYING "$licenses/opus.txt"
cp COPYING.LGPLv2.1 "$licenses/ffmpeg.txt"
