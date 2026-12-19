#!/usr/bin/env bash
# 脱离 Tauri Bundler 构建 Linux .deb 安装包（零 GTK / 零 WebKitGTK 依赖）
# 用法: ./build-deb.sh <VERSION> <ARCH: amd64|arm64> <BINARY_PATH> <OUT_DIR>
set -euo pipefail

VERSION="${1:?missing version}"
DEB_ARCH="${2:?missing deb arch (amd64|arm64)}"
BINARY="${3:?missing airhand-gui binary path}"
OUT_DIR="${4:?missing output dir}"

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../../.." && pwd)"

if [[ "$DEB_ARCH" == "amd64" ]]; then
  ASSET_ARCH="x64"
else
  ASSET_ARCH="$DEB_ARCH"
fi

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

mkdir -p \
  "$STAGE/DEBIAN" \
  "$STAGE/usr/bin" \
  "$STAGE/usr/share/applications" \
  "$STAGE/usr/share/icons/hicolor/128x128/apps"

install -m 0755 "$BINARY" "$STAGE/usr/bin/airhand"

if [[ -f "$REPO_ROOT/client/src-tauri/icons/128x128.png" ]]; then
  install -m 0644 "$REPO_ROOT/client/src-tauri/icons/128x128.png" \
    "$STAGE/usr/share/icons/hicolor/128x128/apps/airhand.png"
fi

if [[ -f "$REPO_ROOT/client/src-tauri/linux/prerm" ]]; then
  install -m 0755 "$REPO_ROOT/client/src-tauri/linux/prerm" "$STAGE/DEBIAN/prerm"
fi

cat > "$STAGE/usr/share/applications/airhand.desktop" << 'EOF'
[Desktop Entry]
Name=Airhand
Comment=Low-latency remote desktop client (controller and host)
Exec=/usr/bin/airhand
Icon=airhand
Terminal=false
Type=Application
Categories=Network;RemoteAccess;
EOF

INSTALLED_KB="$(du -sk "$STAGE/usr" | awk '{print $1}')"

cat > "$STAGE/DEBIAN/control" << EOF
Package: airhand
Version: ${VERSION}
Section: net
Priority: optional
Architecture: ${DEB_ARCH}
Installed-Size: ${INSTALLED_KB}
Maintainer: Airhand Maintainers
Depends: libc6, libpipewire-0.3-0t64 | libpipewire-0.3-0, libgstreamer1.0-0, gstreamer1.0-plugins-base, libasound2t64 | libasound2, libpulse0, libxkbcommon0, libwayland-client0, libdbus-1-3
Description: Airhand native Rust remote desktop client
 Pure Rust (Iced wgpu) cross-platform remote desktop controller and host
 without WebView/WebKitGTK dependencies.
EOF

mkdir -p "$OUT_DIR"
OUT_DEB="$OUT_DIR/Airhand_${VERSION}_linux-${ASSET_ARCH}.deb"
dpkg-deb --root-owner-group --build "$STAGE" "$OUT_DEB"
echo "Built: $OUT_DEB ($(du -h "$OUT_DEB" | awk '{print $1}'))"
