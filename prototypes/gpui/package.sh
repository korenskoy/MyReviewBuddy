#!/bin/sh
set -eu

cd "$(dirname "$0")"
out="${1:-$PWD/artifacts}"
mkdir -p "$out"
out="$(cd "$out" && pwd)"
app="$out/Review Buddy Files Changed.app"
exe="$app/Contents/MacOS/review-buddy-gpui"
mkdir -p "$(dirname "$exe")"
cp "${CARGO_TARGET_DIR:-target}/release/review-buddy-gpui" "$exe"
cp Info.plist "$app/Contents/Info.plist"
codesign --force --sign - "$app"
codesign --verify --strict "$app"
ditto -c -k --keepParent "$app" "$out/Review-Buddy-Files-Changed-arm64.zip"
