#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
VERSION="${NODEJS_MOBILE_VERSION:-18.20.4}"
OUT_DIR="$ROOT/apps/ios/Frameworks"
OUT_XCFW="$OUT_DIR/NodeMobile.xcframework"
CACHE_ZIP="${NODEJS_MOBILE_ZIP:-$ROOT/target/ios-deps/src/nodejs-mobile-v${VERSION}-ios.zip}"
PREFETCH_ZIP="/tmp/nodejs-mobile-check/ios.zip"

mkdir -p "$OUT_DIR" "$(dirname "$CACHE_ZIP")"

if [ -d "$OUT_XCFW/ios-arm64/NodeMobile.framework" ] && [ -d "$OUT_XCFW/ios-arm64_x86_64-simulator/NodeMobile.framework" ]; then
  echo "[node-mobile] NodeMobile.xcframework already installed at $OUT_XCFW"
  exit 0
fi

if [ ! -f "$CACHE_ZIP" ]; then
  if [ -f "$PREFETCH_ZIP" ]; then
    echo "[node-mobile] Reusing downloaded archive $PREFETCH_ZIP"
    cp "$PREFETCH_ZIP" "$CACHE_ZIP"
  else
    echo "[node-mobile] Downloading nodejs-mobile v${VERSION} for iOS..."
    curl -fL --retry 3 -o "$CACHE_ZIP" \
      "https://github.com/nodejs-mobile/nodejs-mobile/releases/download/v${VERSION}/nodejs-mobile-v${VERSION}-ios.zip"
  fi
fi

TMP_UNPACK="$ROOT/target/ios-deps/node-mobile-unpack"
rm -rf "$TMP_UNPACK" "$OUT_XCFW"
mkdir -p "$TMP_UNPACK"
unzip -q "$CACHE_ZIP" -d "$TMP_UNPACK"

SRC_XCFW="$(find "$TMP_UNPACK" -maxdepth 3 -name 'NodeMobile.xcframework' -type d | head -n 1)"
if [ -z "$SRC_XCFW" ]; then
  echo "[node-mobile] ERROR: NodeMobile.xcframework not found in archive" >&2
  exit 1
fi

mv "$SRC_XCFW" "$OUT_XCFW"
rm -rf "$TMP_UNPACK"
echo "[node-mobile] Installed $OUT_XCFW"
ls -la "$OUT_XCFW"
