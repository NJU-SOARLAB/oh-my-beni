#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
NODE_VERSION="${NODE_VERSION:-v22.22.0}"
NODE_ARCH="${NODE_ARCH:-arm64}"
TARBALL="node-${NODE_VERSION}-darwin-${NODE_ARCH}.tar.gz"
DOWNLOAD_URL="https://nodejs.org/dist/${NODE_VERSION}/${TARBALL}"

CACHE_DIR="$ROOT/target/macos-deps/src"
OUT_BIN="$ROOT/target/macos-deps/node-${NODE_VERSION}-darwin-${NODE_ARCH}/bin/node"

mkdir -p "$CACHE_DIR"

if [ ! -x "$OUT_BIN" ]; then
  if [ ! -f "$CACHE_DIR/$TARBALL" ]; then
    echo "[macos-node] Downloading official portable Node.js ${NODE_VERSION} (${NODE_ARCH})..."
    curl -fL --retry 3 --connect-timeout 20 -o "$CACHE_DIR/$TARBALL.part" "$DOWNLOAD_URL"
    mv "$CACHE_DIR/$TARBALL.part" "$CACHE_DIR/$TARBALL"
  fi

  echo "[macos-node] Extracting standalone bin/node from $TARBALL..."
  rm -rf "$ROOT/target/macos-deps/node-${NODE_VERSION}-darwin-${NODE_ARCH}"
  mkdir -p "$ROOT/target/macos-deps"
  tar -xzf "$CACHE_DIR/$TARBALL" -C "$ROOT/target/macos-deps" \
    "node-${NODE_VERSION}-darwin-${NODE_ARCH}/bin/node"
fi

chmod +x "$OUT_BIN"

echo "[macos-node] Verifying official node binary is 100% self-contained (zero Homebrew dylibs)..."
DEPS="$(otool -L "$OUT_BIN")"
echo "$DEPS"
if echo "$DEPS" | grep -E '/opt/homebrew|/usr/local' >/dev/null; then
  echo "[macos-node] ERROR: node binary links non-system dylibs!" >&2
  exit 1
fi

"$OUT_BIN" -v
echo "[macos-node] Ready: $OUT_BIN ($(du -sh "$OUT_BIN" | awk '{print $1}'))"
