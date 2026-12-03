#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
OPENSSL_VERSION="${OPENSSL_VERSION:-3.5.0}"
MIN_IOS_VERSION="${MIN_IOS_VERSION:-18.0}"
JOBS="$(sysctl -n hw.ncpu 2>/dev/null || echo 8)"

DEPS_DIR="$ROOT/target/ios-deps"
SRC_DIR="$DEPS_DIR/src"
TARBALL="$SRC_DIR/openssl-${OPENSSL_VERSION}.tar.gz"

mkdir -p "$SRC_DIR"

if [ ! -f "$TARBALL" ]; then
  echo "[ios-deps] Downloading OpenSSL ${OPENSSL_VERSION}..."
  curl -fL --retry 3 -o "$TARBALL" \
    "https://github.com/openssl/openssl/releases/download/openssl-${OPENSSL_VERSION}/openssl-${OPENSSL_VERSION}.tar.gz"
fi

build_openssl_slice() {
  local slice="$1"
  local target="$2"
  local min_flag="$3"
  local prefix="$DEPS_DIR/openssl-${slice}"

  if [ -f "$prefix/lib/libssl.a" ] && [ -f "$prefix/lib/libcrypto.a" ]; then
    echo "[ios-deps] OpenSSL ${OPENSSL_VERSION} (${slice}) already built at $prefix"
    return 0
  fi

  echo "[ios-deps] Building OpenSSL ${OPENSSL_VERSION} for ${slice} (${target})..."
  local workdir="$DEPS_DIR/build-openssl-${slice}"
  rm -rf "$workdir" "$prefix"
  mkdir -p "$workdir" "$prefix"
  tar -xzf "$TARBALL" -C "$workdir" --strip-components=1

  pushd "$workdir" >/dev/null
  ./Configure "$target" \
    --prefix="$prefix" \
    --openssldir="$prefix/ssl" \
    no-shared \
    no-tests \
    no-apps \
    no-dso \
    no-ui-console \
    "$min_flag"
  make -j"$JOBS" build_libs
  make install_dev
  popd >/dev/null

  rm -rf "$workdir"
  echo "[ios-deps] Built OpenSSL (${slice}):"
  lipo -info "$prefix/lib/libssl.a" "$prefix/lib/libcrypto.a"
}

build_openssl_slice "iphoneos-arm64" "ios64-xcrun" "-miphoneos-version-min=${MIN_IOS_VERSION}"
build_openssl_slice "iphonesimulator-arm64" "iossimulator-arm64-xcrun" "-mios-simulator-version-min=${MIN_IOS_VERSION}"

echo "[ios-deps] All iOS OpenSSL slices ready."
