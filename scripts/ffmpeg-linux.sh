#!/usr/bin/env bash
set -euo pipefail

mkdir -p "$1"
work=$(realpath "$1")
prefix="$work/install"
mkdir -p "$prefix" "$work/sources" "$work/build"
rm -f -- "$prefix/share/ffmpeg-licenses/ffmpeg.txt"
jobs=${FFMPEG_JOBS:-4}
export PKG_CONFIG_PATH="$prefix/lib/pkgconfig"
export LD_LIBRARY_PATH="$prefix/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"

source_archive() {
    local name=$1 checksum=$2 url=$3
    local archive="$work/sources/$name.tar"

    if [[ ! -f $archive ]]; then
        curl --fail --location --retry 2 -o "$archive.part" "$url"
        mv "$archive.part" "$archive"
    fi
    sha256sum --check <<< "$checksum  $archive"
    mkdir -p "$work/build/$name"
    tar -xf "$archive" --strip-components=1 -C "$work/build/$name"
}

source_archive ffmpeg 1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433 https://ffmpeg.org/releases/ffmpeg-9.1.tar.xz
source_archive openh264 558544ad358283a7ab2930d69a9ceddf913f4a51ee9bf1bfb9e377322af81a69 https://codeload.github.com/cisco/openh264/tar.gz/refs/tags/v2.6.0
source_archive svt d0d73bfea42fdcc1222272bf2b0e2319e9df5574721298090c3d28315586ecb1 https://gitlab.com/AOMediaCodec/SVT-AV1/-/archive/v3.1.2/SVT-AV1-v3.1.2.tar.gz
source_archive dav1d 401813f1f89fa8fd4295805aa5284d9aed9bc7fc1fdbe554af4292f64cbabe21 https://download.videolan.org/pub/videolan/dav1d/1.5.1/dav1d-1.5.1.tar.xz
source_archive vpx 26fcd3db88045dee380e581862a6ef106f49b74b6396ee95c2993a260b4636aa https://codeload.github.com/webmproject/libvpx/tar.gz/refs/tags/v1.15.2
source_archive opus 65c1d2f78b9f2fb20082c38cbe47c951ad5839345876e46941612ee87f9a7ce1 https://downloads.xiph.org/releases/opus/opus-1.5.2.tar.gz
source_archive vpl 7c6bff1c1708d910032c2e6c44998ffff3f5fdbf06b00972bc48bf2dd9e5ac06 https://codeload.github.com/intel/libvpl/tar.gz/refs/tags/v2.14.0
source_archive nv 86d15d1a7c0ac73a0eafdfc57bebfeba7da8264595bf531cf4d8db1c22940116 https://codeload.github.com/FFmpeg/nv-codec-headers/tar.gz/refs/tags/n13.0.19.0
source_archive amf 8a70b6dc85261e6e6e57769bd81ac1e09c0a4c96bbd5e358ffbc2dee51e8e50a https://codeload.github.com/GPUOpen-LibrariesAndSDKs/AMF/tar.gz/refs/tags/v1.5.2

cd "$work/build"
make -C openh264 -j "$jobs" PREFIX="$prefix" install-shared
make -C nv PREFIX="$prefix" install
mkdir -p "$prefix/include/AMF"
cp -a amf/amf/public/include/. "$prefix/include/AMF/"

for project in svt opus vpl; do
    cmake -S "$project" -B "$project/build" \
        -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$prefix" \
        -DCMAKE_INSTALL_LIBDIR=lib -DBUILD_SHARED_LIBS=ON \
        -DBUILD_TESTING=OFF -DBUILD_APPS=OFF -DBUILD_TOOLS=OFF
    cmake --build "$project/build" --parallel "$jobs"
    cmake --install "$project/build"
done

meson_options=()
if [[ -f dav1d/build/meson-private/coredata.dat ]]; then
    meson_options+=(--reconfigure)
fi
meson setup "${meson_options[@]}" dav1d/build dav1d --prefix "$prefix" --libdir lib \
    --buildtype release -Denable_tools=false -Denable_tests=false
meson compile -C dav1d/build -j "$jobs"
meson install -C dav1d/build

(
    cd vpx
    ./configure --prefix="$prefix" --enable-shared --disable-static \
        --disable-examples --disable-tools --disable-unit-tests --disable-docs
    make -j "$jobs" install
)

cd ffmpeg
./configure --prefix="$prefix" --enable-shared --disable-static --disable-autodetect \
    --disable-doc --disable-ffplay --disable-gpl --disable-nonfree --enable-zlib \
    --enable-libopenh264 --enable-libsvtav1 --enable-libdav1d --enable-libvpx --enable-libopus \
    --enable-libdrm --enable-vaapi --enable-ffnvcodec --enable-nvenc --enable-nvdec \
    --enable-libvpl --enable-amf --extra-cflags="-I$prefix/include"
make -j "$jobs"
make install

"$prefix/bin/ffmpeg" -L | grep -F 'Lesser General Public License'
encoders=$("$prefix/bin/ffmpeg" -hide_banner -encoders)
for encoder in libopenh264 libsvtav1 libvpx-vp9 libopus h264_vaapi h264_nvenc h264_qsv h264_amf png mjpeg; do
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
cp ../vpl/LICENSE "$licenses/libvpl.txt"
cp ../nv/include/ffnvcodec/dynlink_loader.h "$licenses/nv-codec-headers.h"
cp ../amf/LICENSE.txt "$licenses/amf.txt"
cp COPYING.LGPLv2.1 "$licenses/ffmpeg.txt"
