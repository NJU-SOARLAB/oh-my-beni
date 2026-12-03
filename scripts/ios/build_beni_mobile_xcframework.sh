#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
MIN_IOS_VERSION="${MIN_IOS_VERSION:-18.0}"

"$ROOT/scripts/ios/build_ios_deps.sh"
"$ROOT/scripts/fetch_sherpa_kws.sh"

DEPS_DIR="$ROOT/target/ios-deps"
STAGE_DIR="$ROOT/target/ios-xcframework-stage"
OUT_XCFW="$ROOT/apps/ios/Frameworks/BeniMobile.xcframework"
HEADER_SRC="$ROOT/crates/beni-mobile-ffi/include/beni_mobile.h"
MAP_SRC="$ROOT/crates/beni-mobile-ffi/include/module.modulemap"

rm -rf "$STAGE_DIR"
mkdir -p "$STAGE_DIR" "$ROOT/apps/ios/Frameworks"

build_rust_slice() {
  local rust_target="$1"
  local sdk="$2"
  local dep_slice="$3"
  local c_target_triple="$4"
  local stage_name="$5"

  local sdk_path
  sdk_path="$(xcrun --sdk "$sdk" --show-sdk-path)"
  local cc_path
  cc_path="$(xcrun --sdk "$sdk" --find clang)"
  local ar_path
  ar_path="$(xcrun --sdk "$sdk" --find ar)"
  local openssl_dir="$DEPS_DIR/openssl-${dep_slice}"

  echo "[beni-mobile] Building beni-mobile-ffi for ${rust_target} (SDK: ${sdk})..."

  local env_target_key="${rust_target//-/_}"
  local cargo_target_key
  cargo_target_key="$(echo "$env_target_key" | tr '[:lower:]' '[:upper:]')"
  local cmake_toolchain="$STAGE_DIR/toolchain-${stage_name}.cmake"
  cat > "$cmake_toolchain" <<EOF
set(CMAKE_SYSTEM_NAME iOS)
set(CMAKE_OSX_SYSROOT "${sdk_path}")
set(CMAKE_OSX_ARCHITECTURES "arm64")
set(CMAKE_C_COMPILER "${cc_path}")
set(CMAKE_C_FLAGS_INIT "-target ${c_target_triple} -isysroot ${sdk_path}")
set(CMAKE_TRY_COMPILE_TARGET_TYPE STATIC_LIBRARY)
EOF

  (
    export SDKROOT="$sdk_path"
    export IPHONEOS_DEPLOYMENT_TARGET="$MIN_IOS_VERSION"
    export OPENSSL_DIR="$openssl_dir"
    export OPENSSL_STATIC=1
    export CMAKE_TOOLCHAIN_FILE="$cmake_toolchain"
    export CMAKE_OSX_SYSROOT="$sdk_path"
    export CMAKE_OSX_ARCHITECTURES="arm64"
    export "CC_${env_target_key}=${cc_path}"
    export "AR_${env_target_key}=${ar_path}"
    export "CFLAGS_${env_target_key}=-target ${c_target_triple} -isysroot ${sdk_path}"
    export "CARGO_TARGET_${cargo_target_key}_LINKER=${cc_path}"
    export RUSTFLAGS="-C link-arg=-target -C link-arg=${c_target_triple} -C link-arg=-isysroot -C link-arg=${sdk_path} -C link-arg=-Wl,-install_name,@rpath/BeniMobile.framework/BeniMobile"

    cargo build \
      --manifest-path "$ROOT/Cargo.toml" \
      -p beni-mobile-ffi \
      --release \
      --target "$rust_target"
  )

  local dylib="$ROOT/target/${rust_target}/release/libbeni_mobile_ffi.dylib"
  if [ ! -f "$dylib" ]; then
    echo "[beni-mobile] ERROR: expected dylib not found at $dylib" >&2
    exit 1
  fi

  local fw_dir="$STAGE_DIR/${stage_name}/BeniMobile.framework"
  mkdir -p "$fw_dir/Headers" "$fw_dir/Modules"
  cp "$dylib" "$fw_dir/BeniMobile"
  codesign --remove-signature "$fw_dir/BeniMobile" 2>/dev/null || true
  python3 "$ROOT/scripts/ios/align_macho_stroff.py" "$fw_dir/BeniMobile"
  cp "$HEADER_SRC" "$fw_dir/Headers/beni_mobile.h"
  cp "$MAP_SRC" "$fw_dir/Modules/module.modulemap"

  cat > "$fw_dir/Info.plist" <<EOF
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
  <key>MinimumOSVersion</key>
  <string>${MIN_IOS_VERSION}</string>
</dict>
</plist>
EOF

  echo "[beni-mobile] Packaged framework slice: $fw_dir"
  lipo -info "$fw_dir/BeniMobile"
  otool -L "$fw_dir/BeniMobile" | head -n 12
}

build_rust_slice \
  "aarch64-apple-ios" \
  "iphoneos" \
  "iphoneos-arm64" \
  "arm64-apple-ios${MIN_IOS_VERSION}" \
  "iphoneos"

build_rust_slice \
  "aarch64-apple-ios-sim" \
  "iphonesimulator" \
  "iphonesimulator-arm64" \
  "arm64-apple-ios${MIN_IOS_VERSION}-simulator" \
  "iphonesimulator"

rm -rf "$OUT_XCFW"
xcodebuild -create-xcframework \
  -framework "$STAGE_DIR/iphoneos/BeniMobile.framework" \
  -framework "$STAGE_DIR/iphonesimulator/BeniMobile.framework" \
  -output "$OUT_XCFW"

echo "[beni-mobile] Created XCFramework at $OUT_XCFW"
ls -la "$OUT_XCFW"
