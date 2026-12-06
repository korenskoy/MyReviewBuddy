#!/bin/zsh
# Builds ReviewBuddy.app into ./build. Usage: Scripts/bundle.sh [debug|release]
set -euo pipefail
cd "$(dirname "$0")/.."
CONFIG="${1:-release}"
IDENTITY="${REVIEW_BUDDY_SIGN_IDENTITY:--}"
NOTARY_PROFILE="${REVIEW_BUDDY_NOTARY_PROFILE:-}"
if [[ -n "$NOTARY_PROFILE" && "$IDENTITY" == - ]]; then
  print -u2 "Notarization requires REVIEW_BUDDY_SIGN_IDENTITY (Developer ID Application)."
  exit 1
fi
case "$CONFIG" in
  release) cargo build --locked --release -p review-buddy ;;
  debug) cargo build --locked -p review-buddy ;;
  *) print -u2 "Usage: Scripts/bundle.sh [debug|release]"; exit 1 ;;
esac
METADATA=$(cargo metadata --locked --no-deps --format-version 1)
VERSION=$(print -r -- "$METADATA" | python3 -c 'import json, sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "review-buddy"))')
TARGET=$(print -r -- "$METADATA" | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')
BIN="$TARGET/$CONFIG/review-buddy"
BUILD_VERSION="${VERSION%%-*}"
APP="build/ReviewBuddy.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/ReviewBuddy"
cp Resources/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"   # regenerate: swift Scripts/make-icon.swift
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>dev.reviewbuddy.app</string>
  <key>CFBundleName</key><string>Review Buddy</string>
  <key>CFBundleDisplayName</key><string>Review Buddy</string>
  <key>CFBundleExecutable</key><string>ReviewBuddy</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleIconFile</key><string>AppIcon.icns</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleVersion</key><string>${BUILD_VERSION}</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSPrincipalClass</key><string>NSApplication</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
</dict>
</plist>
PLIST
plutil -lint "$APP/Contents/Info.plist"
if [[ "$IDENTITY" == - ]]; then
  codesign --force --sign - "$APP"
else
  codesign --force --sign "$IDENTITY" --options runtime --timestamp "$APP"
  codesign --verify --strict --test-requirement='anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists' "$APP"
fi
codesign --verify --deep --strict --verbose=2 "$APP"
if [[ -n "$NOTARY_PROFILE" ]]; then
  NOTARY_DIR=$(mktemp -d)
  trap 'rm -rf "$NOTARY_DIR"' EXIT
  ditto -c -k --keepParent "$APP" "$NOTARY_DIR/ReviewBuddy.zip"
  xcrun notarytool submit "$NOTARY_DIR/ReviewBuddy.zip" --keychain-profile "$NOTARY_PROFILE" --wait --output-format json > "$NOTARY_DIR/result.json" || {
    result=$?
    cat "$NOTARY_DIR/result.json" >&2
    exit "$result"
  }
  if [[ $(plutil -extract status raw -o - "$NOTARY_DIR/result.json") != Accepted ]]; then
    cat "$NOTARY_DIR/result.json" >&2
    exit 1
  fi
  xcrun stapler staple "$APP"
  xcrun stapler validate "$APP"
  codesign --verify --deep --strict "$APP"
  spctl --assess --type execute --verbose=2 "$APP"
fi
echo "$APP"
