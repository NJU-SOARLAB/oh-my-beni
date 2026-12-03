#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"

MACOS_DIR="$ROOT/apps/macos"
BUILD_DIR="$MACOS_DIR/build"
DERIVED_DIR="$BUILD_DIR/DerivedData"
RELEASE_DIR="$BUILD_DIR/Release"
APP_OUT="$RELEASE_DIR/OhMyBeni.app"
DMG_OUT="$BUILD_DIR/OhMyBeni-macOS-arm64.dmg"

INSTALL_TO_DOCK="${INSTALL_TO_DOCK:-1}"
for arg in "$@"; do
  case "$arg" in
    --no-install) INSTALL_TO_DOCK=0 ;;
    --install-dock) INSTALL_TO_DOCK=1 ;;
  esac
done

if [ "${SKIP_RUST_BUILD:-0}" != "1" ]; then
  echo "[macos-build] Step 1/6: Building embedded Rust BeniMobile.framework (ROS 2 DDS + static OpenSSL 3)..."
  bash "$ROOT/scripts/macos/build_beni_macos_framework.sh"
fi

if [ "${SKIP_STAGE:-0}" != "1" ]; then
  echo "[macos-build] Step 2/6: Staging portable Node.js + Dashboard dist + DeepSeek Harness 0.2.2-rc.5..."
  bash "$ROOT/scripts/macos/stage_macos_resources.sh"
fi

echo "[macos-build] Step 3/6: Generating apps/macos/OhMyBeni.xcodeproj..."
python3 "$ROOT/scripts/macos/generate_macos_xcodeproj.py"

echo "[macos-build] Step 4/6: Building OhMyBeni.app (Release, macosx arm64)..."
xcodebuild \
  -project "$MACOS_DIR/OhMyBeni.xcodeproj" \
  -scheme OhMyBeni \
  -configuration Release \
  -sdk macosx \
  -destination 'platform=macOS,arch=arm64' \
  -derivedDataPath "$DERIVED_DIR" \
  build

BUILT_APP="$DERIVED_DIR/Build/Products/Release/OhMyBeni.app"
if [ ! -d "$BUILT_APP" ]; then
  echo "[macos-build] ERROR: Expected built app not found at $BUILT_APP" >&2
  exit 1
fi

rm -rf "$APP_OUT"
mkdir -p "$RELEASE_DIR"
ditto "$BUILT_APP" "$APP_OUT"
chmod +x "$APP_OUT/Contents/Resources/staged/runtime/bin/node"

BUILD_STAMP="${OHMYBENI_BUILD_NUMBER:-$(date +%Y%m%d.%H%M)}"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion ${BUILD_STAMP}" "$APP_OUT/Contents/Info.plist"
codesign --force --sign - "$APP_OUT"
codesign --verify --deep --strict "$APP_OUT"
echo "[macos-build] Stamped CFBundleVersion=${BUILD_STAMP} and re-signed $APP_OUT"

echo "[macos-build] Verifying self-contained Mach-O linkages (otool -L)..."
for BIN in \
  "$APP_OUT/Contents/MacOS/OhMyBeni" \
  "$APP_OUT/Contents/Frameworks/BeniMobile.framework/Versions/A/BeniMobile" \
  "$APP_OUT/Contents/Resources/staged/runtime/bin/node"; do
  echo "  -> $BIN"
  DEPS="$(otool -L "$BIN")"
  echo "$DEPS"
  if echo "$DEPS" | grep -E '/opt/homebrew|/usr/local' >/dev/null; then
    echo "[macos-build] ERROR: External non-system dylib detected in $BIN!" >&2
    exit 1
  fi
done

echo "[macos-build] Step 5/6: Packaging $DMG_OUT..."
DMG_STAGE="$(mktemp -d "${TMPDIR:-/tmp}/ohmybeni-dmg.XXXXXX")"
trap 'rm -rf "$DMG_STAGE"' EXIT

ditto "$APP_OUT" "$DMG_STAGE/OhMyBeni.app"
ln -s /Applications "$DMG_STAGE/Applications"

rm -f "$DMG_OUT"
hdiutil create \
  -volname "OhMyBeni" \
  -srcfolder "$DMG_STAGE" \
  -ov \
  -format UDZO \
  "$DMG_OUT"

if [ "$INSTALL_TO_DOCK" = "1" ]; then
  echo "[macos-build] Step 6/6: Installing OhMyBeni.app to /Applications and pinning to Dock..."
  bash "$ROOT/scripts/macos/install_macos_dock.sh" "$APP_OUT"
else
  echo "[macos-build] Step 6/6: Skipped /Applications & Dock install (INSTALL_TO_DOCK=0)."
fi

echo "[macos-build] Complete!"
du -sh "$APP_OUT"
ls -lh "$DMG_OUT"
