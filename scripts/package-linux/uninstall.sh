#!/usr/bin/env bash
set -euo pipefail

data=${XDG_DATA_HOME:-$HOME/.local/share}
# Only what install.sh made. $data/video-editor, the settings and the projects stay.
rm -rf -- "$data/video-editor-app" "$data/video-editor-app.previous" "$data/video-editor-app.new."*
rm -f -- "$data/applications/video-editor.desktop" \
    "$data/icons/hicolor/scalable/apps/video-editor.svg"

printf '%s\n' "Video Editor is removed. Your projects and settings stay." \
    "Видеоредактор удалён. Проекты и настройки остались."
