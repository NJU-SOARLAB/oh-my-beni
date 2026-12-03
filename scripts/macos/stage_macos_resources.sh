#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
NODE_VERSION="${NODE_VERSION:-v22.22.0}"
NODE_ARCH="${NODE_ARCH:-arm64}"
STAGED="$ROOT/apps/macos/Resources/staged"

"$ROOT/scripts/macos/fetch_macos_node.sh"
"$ROOT/scripts/fetch_sherpa_kws.sh"
PORTABLE_NODE="$ROOT/target/macos-deps/node-${NODE_VERSION}-darwin-${NODE_ARCH}/bin/node"

echo "[macos-stage] Building @ohmybeni/protocol-ts, @ohmybeni/clawspine-beni, and apps/dashboard..."
npm --prefix "$ROOT/packages/protocol-ts" run build
npm --prefix "$ROOT/packages/clawspine-beni" run build
npm --prefix "$ROOT/apps/dashboard" run build

if [ ! -d "$ROOT/packages/dsh-mobile-runtime/node_modules/@deepseek-ai/cordis" ]; then
  echo "[macos-stage] Installing pure-JS embedded DSH dependencies..."
  (
    cd "$ROOT/packages/dsh-mobile-runtime"
    npm install --workspaces=false --omit=dev --omit=optional --ignore-scripts --no-audit --no-fund
  )
fi

rm -rf "$STAGED"
mkdir -p "$STAGED/dashboard-dist" "$STAGED/dsh-mobile-runtime" "$STAGED/runtime/bin"

echo "[macos-stage] Copying portable Node.js ${NODE_VERSION} (${NODE_ARCH})..."
cp "$PORTABLE_NODE" "$STAGED/runtime/bin/node"
chmod +x "$STAGED/runtime/bin/node"

echo "[macos-stage] Copying Dashboard dist..."
cp -R "$ROOT/apps/dashboard/dist/." "$STAGED/dashboard-dist/"

echo "[macos-stage] Copying real DeepSeek Harness 0.2.2-rc.5 runtime (dereferencing local package symlinks)..."
cp "$ROOT/packages/dsh-mobile-runtime/package.json" "$STAGED/dsh-mobile-runtime/"
cp -R "$ROOT/packages/dsh-mobile-runtime/src" "$STAGED/dsh-mobile-runtime/src"
cp -R "$ROOT/packages/dsh-mobile-runtime/shims" "$STAGED/dsh-mobile-runtime/shims"
cp -RL "$ROOT/packages/dsh-mobile-runtime/node_modules" "$STAGED/dsh-mobile-runtime/node_modules"
cp "$ROOT/SOUL.md" "$STAGED/SOUL.md"

echo "[macos-stage] Copying Sherpa-ONNX offline KWS + Silero VAD models..."
mkdir -p "$STAGED/models/kws"
cp -R "$ROOT/target/sherpa-deps/models/kws/." "$STAGED/models/kws/"

echo "[macos-stage] Pruning unused dev/type/native artifacts from staged node_modules..."
NM="$STAGED/dsh-mobile-runtime/node_modules"
rm -rf \
  "$NM/koffi" \
  "$NM/@types" \
  "$NM/typescript" \
  "$NM/@ohmybeni/clawspine-beni/src" \
  "$NM/@ohmybeni/clawspine-beni/test" \
  "$NM/@ohmybeni/clawspine-beni/node_modules" \
  "$NM/@ohmybeni/protocol-ts/src" \
  "$NM/@ohmybeni/protocol-ts/test" \
  "$NM/@ohmybeni/protocol-ts/node_modules"

find "$NM" -type f \( \
  -name '*.d.ts' -o -name '*.d.mts' -o -name '*.d.cts' \
  -o -name '*.map' -o -name '*.tsbuildinfo' \
  -o -name '*.node' -o -name '*.md' -o -name '*.markdown' \
  -o -name 'LICENSE*' -o -name 'CHANGELOG*' \
\) -delete

NATIVE_COUNT="$(find "$STAGED/dsh-mobile-runtime" -name '*.node' | wc -l | tr -d ' ')"
if [ "$NATIVE_COUNT" != "0" ]; then
  echo "[macos-stage] ERROR: Found $NATIVE_COUNT native .node files in staged bundle!" >&2
  exit 1
fi

echo "[macos-stage] Staged macOS self-contained resources cleanly:"
du -sh "$STAGED/runtime" "$STAGED/dashboard-dist" "$STAGED/dsh-mobile-runtime" "$STAGED"
