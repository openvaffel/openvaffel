#!/bin/bash
# Wraps the release binary as the prebuilt Runner.app that install copies.
# bundle_mac.sh [runner binary] [folder to put Runner.app in]
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
target="${CARGO_TARGET_DIR:-$root/target}"
exe="${1:-$target/release/runner}"
out="${2:-$target}/Runner.app"
R="$out/Contents"
rm -rf "$out"; mkdir -p "$R/MacOS" "$R/Resources"
cp "$exe" "$R/MacOS/Runner"
cat > "$R/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>Runner</string>
<key>CFBundleIdentifier</key><string>com.openvaffel.runner</string>
<key>CFBundleName</key><string>Runner</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>0.1</string>
<key>CFBundleVersion</key><string>1</string>
<key>CFBundleIconFile</key><string>AppIcon</string>
<key>LSMinimumSystemVersion</key><string>11.0</string>
<key>NSHighResolutionCapable</key><true/>
<key>OAAppFolder</key><string></string>
<key>NSCameraUsageDescription</key><string>This app uses the camera only when you ask it to.</string>
<key>NSMicrophoneUsageDescription</key><string>This app uses the microphone only when you ask it to.</string>
</dict></plist>
P
codesign --force --sign - "$out"
echo "$out"
