#!/usr/bin/env bash
# macOS 原生 .app + .dmg 打包脚本（脱离 Node.js 与 tauri-cli）
# 用法: ./build-dmg.sh <VERSION> <ARCH: arm64|x64> <BINARY_PATH> <OUT_DIR>
set -euo pipefail

VERSION="${1:?missing version}"
ARCH="${2:?missing arch (arm64|x64)}"
BINARY="${3:?missing airhand-gui binary path}"
OUT_DIR="${4:?missing output dir}"

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../../.." && pwd)"

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

APP="$STAGE/Airhand.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
install -m 0755 "$BINARY" "$APP/Contents/MacOS/airhand"

if [[ -f "$REPO_ROOT/client/src-tauri/icons/icon.icns" ]]; then
  install -m 0644 "$REPO_ROOT/client/src-tauri/icons/icon.icns" "$APP/Contents/Resources/icon.icns"
fi

cat > "$APP/Contents/Info.plist" << EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Airhand</string>
  <key>CFBundleDisplayName</key><string>Airhand</string>
  <key>CFBundleIdentifier</key><string>app.airhand.client</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleExecutable</key><string>airhand</string>
  <key>CFBundleIconFile</key><string>icon.icns</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSAppleEventsUsageDescription</key>
  <string>Airhand asks System Events to restart or shut down this Mac when requested by a paired controller.</string>
  <key>NSScreenCaptureUsageDescription</key>
  <string>Airhand shares this Mac's screen and system audio with the connected controller during remote control.</string>
  <key>NSAudioCaptureUsageDescription</key>
  <string>Airhand routes the controller's voice into Airhand Microphone when microphone forwarding is on.</string>
  <key>NSMicrophoneUsageDescription</key>
  <string>Airhand sends your voice to the remote computer when you turn on the microphone in a connection.</string>
  <key>NSCameraUsageDescription</key>
  <string>Airhand sends your camera to the remote computer only when you enable camera forwarding.</string>
</dict>
</plist>
EOF

mkdir -p "$OUT_DIR"
OUT_DMG="$OUT_DIR/Airhand_${VERSION}_macos-${ARCH}.dmg"
hdiutil create -volname "Airhand" -srcfolder "$APP" -ov -format UDZO "$OUT_DMG"
echo "Built: $OUT_DMG"
