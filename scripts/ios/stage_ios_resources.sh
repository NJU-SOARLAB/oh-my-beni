#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
STAGED="$ROOT/apps/ios/Resources/staged"

"$ROOT/scripts/fetch_sherpa_kws.sh"

echo "[ios-stage] Building @ohmybeni/protocol-ts, @ohmybeni/clawspine-beni, and apps/dashboard..."
npm --prefix "$ROOT/packages/protocol-ts" run build
npm --prefix "$ROOT/packages/clawspine-beni" run build
npm --prefix "$ROOT/apps/dashboard" run build

if [ ! -d "$ROOT/packages/dsh-mobile-runtime/node_modules/@deepseek-ai/cordis" ]; then
  echo "[ios-stage] Installing pure-JS mobile DSH dependencies..."
  (
    cd "$ROOT/packages/dsh-mobile-runtime"
    npm install --workspaces=false --omit=dev --omit=optional --ignore-scripts --no-audit --no-fund
  )
fi

rm -rf "$STAGED"
mkdir -p "$STAGED/dashboard-dist" "$STAGED/dsh-mobile-runtime"

echo "[ios-stage] Copying Dashboard dist..."
cp -R "$ROOT/apps/dashboard/dist/." "$STAGED/dashboard-dist/"

echo "[ios-stage] Copying slim real DSH runtime (dereferencing local package symlinks)..."
cp "$ROOT/packages/dsh-mobile-runtime/package.json" "$STAGED/dsh-mobile-runtime/"
cp -R "$ROOT/packages/dsh-mobile-runtime/src" "$STAGED/dsh-mobile-runtime/src"
cp -R "$ROOT/packages/dsh-mobile-runtime/shims" "$STAGED/dsh-mobile-runtime/shims"
# Use -RL to dereference npm `file:` symlinks (`@ohmybeni/clawspine-beni`, `@ohmybeni/protocol-ts`, shims)
# so the iOS app bundle is 100% self-contained with zero broken symlinks!
cp -RL "$ROOT/packages/dsh-mobile-runtime/node_modules" "$STAGED/dsh-mobile-runtime/node_modules"
cp "$ROOT/SOUL.md" "$STAGED/SOUL.md"

echo "[ios-stage] Copying Sherpa-ONNX offline KWS + Silero VAD models..."
mkdir -p "$STAGED/models/kws"
cp -R "$ROOT/target/sherpa-deps/models/kws/." "$STAGED/models/kws/"

echo "[ios-stage] Pruning unused native/desktop/dev artifacts from staged node_modules..."
NM="$STAGED/dsh-mobile-runtime/node_modules"
# Remove Windows-only koffi & unused TypeScript/type definitions/sourcemaps/docs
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

echo "[ios-stage] Patching staged dependencies for NodeMobile v18.20.4 (--with-intl=none)..."
python3 "$ROOT/scripts/ios/patch_node18_staged.py" "$NM"

# Verify zero native .node binaries remain!
NATIVE_COUNT="$(find "$STAGED" -name '*.node' | wc -l | tr -d ' ')"
if [ "$NATIVE_COUNT" != "0" ]; then
  echo "[ios-stage] ERROR: Found $NATIVE_COUNT native .node files in staged bundle!" >&2
  find "$STAGED" -name '*.node' >&2
  exit 1
fi

echo "[ios-stage] Staged iOS resources cleanly:"
du -sh "$STAGED/dashboard-dist" "$STAGED/dsh-mobile-runtime" "$STAGED"
