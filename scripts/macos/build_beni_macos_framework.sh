#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
MIN_MACOS_VERSION="${MIN_MACOS_VERSION:-15.0}"
RUST_TARGET="${RUST_TARGET:-aarch64-apple-darwin}"

"$ROOT/scripts/fetch_sherpa_kws.sh"

OPENSSL_PREFIX="${OPENSSL_DIR:-/opt/homebrew/opt/openssl@3}"
if [ ! -f "$OPENSSL_PREFIX/lib/libssl.a" ] || [ ! -f "$OPENSSL_PREFIX/lib/libcrypto.a" ]; then
  echo "[beni-macos] ERROR: Static OpenSSL 3 archives not found under $OPENSSL_PREFIX/lib" >&2
  echo "[beni-macos] Install via 'brew install openssl@3' or set OPENSSL_DIR to a static OpenSSL 3 prefix." >&2
  exit 1
fi

SDK_PATH="$(xcrun --sdk macosx --show-sdk-path)"
OUT_FW="$ROOT/apps/macos/Frameworks/BeniMobile.framework"
HEADER_SRC="$ROOT/crates/beni-mobile-ffi/include/beni_mobile.h"
MAP_SRC="$ROOT/crates/beni-mobile-ffi/include/module.modulemap"
ENV_TARGET_KEY="${RUST_TARGET//-/_}"
CARGO_TARGET_KEY="$(echo "$ENV_TARGET_KEY" | tr '[:lower:]' '[:upper:]')"

echo "[beni-macos] Building beni-mobile-ffi (features=ros2) for ${RUST_TARGET} with static OpenSSL 3..."
echo "[beni-macos]   OPENSSL_DIR=${OPENSSL_PREFIX} (OPENSSL_STATIC=1)"
echo "[beni-macos]   SDKROOT=${SDK_PATH} (min macOS ${MIN_MACOS_VERSION})"

(
  # Keep host proc-macro compilation (e.g. pest_derive) isolated from target linker flags
  # and MACOSX_DEPLOYMENT_TARGET so Xcode 27.2 ld does not emit misaligned host proc-macro dylibs.
  unset MACOSX_DEPLOYMENT_TARGET
  export SDKROOT="$SDK_PATH"
  export OPENSSL_DIR="$OPENSSL_PREFIX"
  export OPENSSL_LIB_DIR="$OPENSSL_PREFIX/lib"
  export OPENSSL_INCLUDE_DIR="$OPENSSL_PREFIX/include"
  export OPENSSL_STATIC=1
  export "CFLAGS_${ENV_TARGET_KEY}=-mmacosx-version-min=${MIN_MACOS_VERSION} -isysroot ${SDK_PATH}"
  export "CXXFLAGS_${ENV_TARGET_KEY}=-mmacosx-version-min=${MIN_MACOS_VERSION} -isysroot ${SDK_PATH}"
  export "CARGO_TARGET_${CARGO_TARGET_KEY}_RUSTFLAGS=-C link-arg=-mmacosx-version-min=${MIN_MACOS_VERSION} -C link-arg=-Wl,-install_name,@rpath/BeniMobile.framework/Versions/A/BeniMobile"

  cargo build \
    --manifest-path "$ROOT/Cargo.toml" \
    -p beni-mobile-ffi \
    --features ros2 \
    --release \
    --target "$RUST_TARGET"
)

DYLIB="$ROOT/target/${RUST_TARGET}/release/libbeni_mobile_ffi.dylib"
if [ ! -f "$DYLIB" ]; then
  echo "[beni-macos] ERROR: expected dylib not found at $DYLIB" >&2
  exit 1
fi

# Package standard versioned macOS Framework bundle (Versions/A + symlinks)
rm -rf "$OUT_FW"
mkdir -p \
  "$OUT_FW/Versions/A/Headers" \
  "$OUT_FW/Versions/A/Modules" \
  "$OUT_FW/Versions/A/Resources"

cp "$DYLIB" "$OUT_FW/Versions/A/BeniMobile"
# Strip linker ad-hoc signature before 8-byte aligning LC_SYMTAB.stroff;
# bundle is ad-hoc signed once Info.plist and framework symlinks are in place.
codesign --remove-signature "$OUT_FW/Versions/A/BeniMobile" 2>/dev/null || true
python3 "$ROOT/scripts/ios/align_macho_stroff.py" "$OUT_FW/Versions/A/BeniMobile"
cp "$HEADER_SRC" "$OUT_FW/Versions/A/Headers/beni_mobile.h"
cp "$MAP_SRC" "$OUT_FW/Versions/A/Modules/module.modulemap"

cat > "$OUT_FW/Versions/A/Resources/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleExecutable</key>
  <string>BeniMobile</string>
  <key>CFBundleIdentifier</key>
  <string>com.soarlab.ohmybeni.BeniMobile</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>BeniMobile</string>
  <key>CFBundlePackageType</key>
  <string>FMWK</string>
  <key>CFBundleShortVersionString</key>
  <string>0.1.0</string>
  <key>CFBundleVersion</key>
  <string>1</string>
  <key>LSMinimumSystemVersion</key>
  <string>${MIN_MACOS_VERSION}</string>
</dict>
</plist>
EOF

(
  cd "$OUT_FW/Versions"
  ln -s A Current
)
(
  cd "$OUT_FW"
  ln -s Versions/Current/BeniMobile BeniMobile
  ln -s Versions/Current/Headers Headers
  ln -s Versions/Current/Modules Modules
  ln -s Versions/Current/Resources Resources
)

codesign --force --sign - "$OUT_FW"
codesign --verify --deep --strict "$OUT_FW"

echo "[beni-macos] Verifying zero external Homebrew/local dylib dependencies..."
DEPS="$(otool -L "$OUT_FW/Versions/A/BeniMobile")"
echo "$DEPS"
if echo "$DEPS" | grep -E '/opt/homebrew|/usr/local' >/dev/null; then
  echo "[beni-macos] ERROR: BeniMobile.framework links non-system dylibs!" >&2
  exit 1
fi

echo "[beni-macos] Packaged self-contained macOS BeniMobile.framework (with ROS 2 DDS):"
ls -lh "$OUT_FW/Versions/A/BeniMobile"
