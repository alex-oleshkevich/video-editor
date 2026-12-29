#!/usr/bin/env bash
set -euo pipefail

app=$1
output=$(mkdir -p "$2" && realpath "$2")
start_seconds=20

# `open` starts the app as a double click does, with the Info.plist in force.
open -n --stdout "$output/stdout.log" --stderr "$output/stderr.log" "$app"
sleep "$start_seconds"
cat "$output/stdout.log" "$output/stderr.log" || true

if ! process=$(pgrep -n -x video-editor); then
    echo "the app is not running after $start_seconds s" >&2
    cp "$HOME/Library/Logs/DiagnosticReports/"video-editor* "$output/" 2>/dev/null || true
    exit 1
fi
trap 'kill "$process" 2>/dev/null || true' EXIT

screencapture -x "$output/screen.png" || echo "the screen cannot be captured"
swift - "$process" <<'SWIFT'
import CoreGraphics

let process = Int(CommandLine.arguments[1])!
let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
let windows = all.filter { $0[kCGWindowOwnerPID as String] as? Int == process }
for window in windows {
    print("window", window[kCGWindowBounds as String] ?? "without bounds")
}
if windows.isEmpty {
    print("the app runs but shows no window")
}
SWIFT
