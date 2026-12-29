#!/usr/bin/env bash
set -euo pipefail

here=$(dirname -- "$(realpath -- "$0")")
data=${XDG_DATA_HOME:-$HOME/.local/share}
# Not $data/video-editor: the program keeps its library and speech models there.
app="$data/video-editor-app"
icons="$data/icons/hicolor"

mkdir -p "$data/applications" "$icons/scalable/apps"
new=$(mktemp -d "$app.new.XXXXXXXX")
trap 'rm -rf -- "$new"' EXIT
cp -a "$here/." "$new/"

# The version before stays until the next update: a running copy starts its helpers from there.
rm -rf -- "$app.previous"
if [[ -e $app ]]; then
    mv -T -- "$app" "$app.previous"
fi
mv -T -- "$new" "$app"

cp -- "$here/video-editor.svg" "$icons/scalable/apps/"
# Quoting of the desktop entry specification: the string escapes are read first, then the quotes.
exec_path=$(printf '%s' "$app/video-editor" |
    sed -e 's/\\/\\\\\\\\/g' -e 's/["`$]/\\\\&/g' -e 's/%/%%/g')
{
    cat -- "$here/video-editor.desktop"
    printf 'Exec="%s"\n' "$exec_path"
} > "$data/applications/video-editor.desktop"
# A menu that caches icons compares this folder's time.
touch "$icons"

printf '%s\n' "Video Editor is installed: find it in the application menu." \
    "Видеоредактор установлен: он в меню приложений."
