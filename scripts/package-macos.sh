#!/usr/bin/env bash
set -euo pipefail

mkdir -p "$1"
work=$(realpath "$1")
prefix="$work/install"
log="$work/build.log"
exec > >(tee "$log") 2>&1

stage=""
finish() {
    local status=$?
    [[ -z $stage ]] || rm -rf -- "$stage"
    ((status == 0)) || echo "the build failed; send this file: $log"
    exit "$status"
}
trap finish EXIT

bash scripts/macos-check.sh
sw_vers
xcodebuild -version
rustc --version
cmake --version
git log -1 --format='commit %h' 2>/dev/null || true

if [[ ! -f $prefix/share/ffmpeg-licenses/ffmpeg.txt ]]; then
    just ffmpeg-macos "$work"
fi

just build-macos-release

stage=$(mktemp -d "$work/package.XXXXXXXX")
app="$stage/Video Editor.app"
contents="$app/Contents"
binary="$contents/MacOS/video-editor"
frameworks="$contents/Frameworks"
mkdir -p "$contents/MacOS" "$frameworks" "$contents/Resources"
cp "${CARGO_TARGET_DIR:-target}/release/video-editor" "$binary"
strip -S "$binary"

links() {
    otool -L "$1" | tail -n +2 | awk '{ print $1 }'
}

# Copies each library of ours that the file needs, and points the file at the copy.
relocate() {
    local file=$1 link name needed
    needed=$(links "$file")
    while read -r link; do
        [[ $link == "$prefix/"* ]] || continue
        name=${link##*/}
        if [[ ! -f $frameworks/$name ]]; then
            cp "$link" "$frameworks/$name"
            chmod u+w "$frameworks/$name"
            install_name_tool -id "@rpath/$name" "$frameworks/$name"
            relocate "$frameworks/$name"
        fi
        install_name_tool -change "$link" "@rpath/$name" "$file"
    done <<< "$needed"
}
relocate "$binary"

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)
cat > "$contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>video-editor</string>
    <key>CFBundleIdentifier</key><string>editor.app</string>
    <key>CFBundleName</key><string>Video Editor</string>
    <key>CFBundleIconFile</key><string>AppIcon</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSMinimumSystemVersion</key><string>$MACOSX_DEPLOYMENT_TARGET</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.video</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSMicrophoneUsageDescription</key><string>Video Editor records your voice-over and dictated messages.</string>
</dict>
</plist>
PLIST
plutil -lint "$contents/Info.plist"

iconset="$stage/AppIcon.iconset"
mkdir "$iconset"
for size in 16 32 128 256 512; do
    rsvg-convert -w "$size" -h "$size" assets/icon.svg -o "$iconset/icon_${size}x${size}.png"
    rsvg-convert -w $((size * 2)) -h $((size * 2)) assets/icon.svg -o "$iconset/icon_${size}x${size}@2x.png"
done
iconutil -c icns "$iconset" -o "$contents/Resources/AppIcon.icns"

sources=video-editor-macos-arm64-sources
mkdir "$stage/$sources"
cp "$work/sources/"{ffmpeg,openh264,svt,dav1d,vpx,opus}.tar "$stage/$sources/"
cp scripts/ffmpeg-macos.sh "$stage/$sources/build-ffmpeg.sh"
cp -R "$prefix/share/ffmpeg-licenses" "$contents/Resources/licenses"
printf 'Corresponding sources are in %s.tar.gz beside this app archive.\n' "$sources" \
    > "$contents/Resources/licenses/sources.txt"
for skill in crates/agent/skills/*; do cp "$skill/LICENSE" "$contents/Resources/licenses/skill-${skill##*/}.txt"; done

# install_name_tool breaks a signature, and Apple Silicon runs no unsigned code.
for library in "$frameworks/"*.dylib; do
    codesign --force --sign - "$library"
done
codesign --force --sign - "$app"
codesign --verify --deep --strict "$app"

for file in "$binary" "$frameworks/"*.dylib; do
    printf '== %s\n' "${file##*/}"
    links "$file"
    while read -r link; do
        case $link in
            /usr/lib/* | /System/Library/*) ;;
            @rpath/*) [[ -f $frameworks/${link#@rpath/} ]] || { echo "missing $link" >&2; exit 1; } ;;
            *) echo "outside the bundle: $link" >&2; exit 1 ;;
        esac
    done < <(links "$file")
    rpaths=$(otool -l "$file" | awk '/LC_RPATH/ { getline; getline; print $2 }')
    printf 'rpaths: %s\n' "${rpaths:-none}"
    if grep -v -e '^@' -e '^/usr/lib' -e '^$' <<< "$rpaths"; then
        echo "a search path outside the bundle in ${file##*/}" >&2
        exit 1
    fi
done

# ditto keeps the permissions and the signature; a plain upload would lose them.
mkdir "$stage/dmg"
ditto "$app" "$stage/dmg/Video Editor.app"
ln -s /Applications "$stage/dmg/Applications"
hdiutil create -volname "Video Editor" -srcfolder "$stage/dmg" -format UDZO -ov "$work/video-editor-macos-arm64.dmg"
tar -C "$stage" -czf "$work/$sources.tar.gz" "$sources"
rm -rf -- "$work/app"
mkdir "$work/app"
mv "$app" "$work/app/"
printf 'built: %s\n' "$work/app/Video Editor.app" "$work/video-editor-macos-arm64.dmg" "$work/$sources.tar.gz"
