#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"

INSTALL_TO_DEVICES="${INSTALL_TO_DEVICES:-1}"
DEPLOY_ARGS=()

for arg in "$@"; do
  case "$arg" in
    --no-install)
      INSTALL_TO_DEVICES=0
      ;;
    *)
      DEPLOY_ARGS+=("$arg")
      ;;
  esac
done

"$ROOT/scripts/ios/build_beni_mobile_xcframework.sh"
"$ROOT/scripts/ios/fetch_node_mobile.sh"
"$ROOT/scripts/ios/stage_ios_resources.sh"
python3 "$ROOT/scripts/ios/generate_xcodeproj.py"

if [[ "$INSTALL_TO_DEVICES" != "0" ]]; then
  echo "[ios-all] Deploying Universal OhMyBeni.app to all connected iPhones & iPads..."
  "$ROOT/scripts/ios/deploy_ios_devices.sh" ${DEPLOY_ARGS[@]+"${DEPLOY_ARGS[@]}"}
else
  echo "[ios-all] Ready (--no-install set; skipped physical device install)."
fi
