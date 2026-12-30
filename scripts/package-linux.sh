#!/usr/bin/env bash
set -euo pipefail

mkdir -p "$1"
work=$(realpath "$1")
prefix="$work/install"
if [[ ! -f $prefix/share/ffmpeg-licenses/ffmpeg.txt ]]; then
    just ffmpeg-linux "$work"
fi

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$work/target}"
export PKG_CONFIG_PATH="$prefix/lib/pkgconfig"
export LD_LIBRARY_PATH="$prefix/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
just build-linux-release

stage=$(mktemp -d "$work/package.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
name="video-editor-linux-$(uname -m)"
sources="$name-sources"
mkdir -p "$stage/$name/lib" "$stage/$sources"
cp "$CARGO_TARGET_DIR/release/video-editor" "$stage/$name/"
strip --strip-debug "$stage/$name/video-editor"
cp -a "$prefix/lib/"*.so.* "$stage/$name/lib/"
cp -a "$prefix/share/ffmpeg-licenses" "$stage/$name/licenses"
cp "$work/sources/"{ffmpeg,openh264,svt,dav1d,vpx,opus,vpl,nv}.tar "$stage/$sources/"
cp -a "$prefix/include/AMF" "$stage/$sources/AMF"
cp scripts/ffmpeg-linux.sh "$stage/$sources/build-ffmpeg.sh"
cp /opt/appimage-licenses/* "$stage/$name/licenses/"
cp -R /opt/appimage-sources "$stage/$sources/appimage-runtime"
printf 'Corresponding sources are in %s.tar.gz beside this AppImage.\n' "$sources" \
    > "$stage/$name/licenses/sources.txt"
for skill in crates/agent/skills/*; do cp "$skill/LICENSE" "$stage/$name/licenses/skill-${skill##*/}.txt"; done

glibc_baseline=2.36
for binary in "$stage/$name/video-editor" "$stage/$name/lib/"*.so.*; do
    [[ -L $binary ]] && continue
    symbols=$(objdump -T "$binary")
    required=$({ grep -oE 'GLIBC_[0-9]+(\.[0-9]+)+' <<< "$symbols" || true; } | cut -d_ -f2 | sort -Vu | tail -n 1)
    if [[ $(printf '%s\n' "$required" "$glibc_baseline" | sort -V | tail -n 1) != "$glibc_baseline" ]]; then
        printf '%s needs glibc %s, above the %s limit\n' "${binary##*/}" "$required" "$glibc_baseline" >&2
        exit 1
    fi
done
libraries=$(env -u LD_LIBRARY_PATH ldd "$stage/$name/video-editor")
if grep -F 'not found' <<< "$libraries"; then
    exit 1
fi
for library in libavcodec libavformat libavutil libopenh264; do
    grep -F "=> $stage/$name/lib/$library.so." <<< "$libraries"
done
grep ' => ' <<< "$libraries" | grep -vF "=> $stage/$name/lib/" \
    | cut -d= -f1 | tr -d '[:blank:]' | sort -u > "$stage/$name/system-libraries.txt"
cp scripts/package-linux/video-editor.desktop "$stage/$name/"
cp assets/icon.svg "$stage/$name/video-editor.svg"
ln -s video-editor.svg "$stage/$name/.DirIcon"
ln -s video-editor "$stage/$name/AppRun"
desktop-file-validate "$stage/$name/video-editor.desktop"
mksquashfs "$stage/$name" "$stage/$name.squashfs" -comp zstd -root-owned -noappend -no-progress
cat /opt/appimage-runtime "$stage/$name.squashfs" > "$stage/$name.AppImage"
chmod +x "$stage/$name.AppImage"
tar -C "$stage" -czf "$stage/$sources.tar.gz" "$sources"
mv "$stage/$name.AppImage" "$stage/$sources.tar.gz" "$work/"
printf '%s\n' "$work/$name.AppImage" "$work/$sources.tar.gz"
