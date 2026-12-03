#!/usr/bin/env bash
# Build and deploy Universal OhMyBeni.app directly from the CLI to all connected
# physical iPhones and iPads (wired or Wi-Fi) without opening Xcode.
#
# Usage:
#   bash scripts/ios/deploy_ios_devices.sh                  # Build + install + launch on all connected iPhones & iPads
#   bash scripts/ios/deploy_ios_devices.sh --no-launch      # Build + install only
#   bash scripts/ios/deploy_ios_devices.sh --device iPad    # Filter devices by UDID or name substring
#   bash scripts/ios/deploy_ios_devices.sh --config Release # Build Release configuration
#   bash scripts/ios/deploy_ios_devices.sh --no-build       # Install previously built .app only
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"

PROJECT="$ROOT/apps/ios/OhMyBeni.xcodeproj"
INFO_PLIST="$ROOT/apps/ios/Info.plist"
SCHEME="OhMyBeni"
BUNDLE_ID="com.soarlab.ohmybeni"
CONFIG="${IOS_BUILD_CONFIG:-Debug}"
DERIVED_DATA="${IOS_DERIVED_DATA:-/tmp/ohmybeni-ios-dd}"
DEVICE_FILTER=""
DO_BUILD=1
DO_LAUNCH=1
BUMP_VERSION=1

while [[ $# -gt 0 ]]; do
  case "$1" in
    --config)
      CONFIG="$2"
      shift 2
      ;;
    --device)
      DEVICE_FILTER="$2"
      shift 2
      ;;
    --no-build)
      DO_BUILD=0
      shift
      ;;
    --launch)
      DO_LAUNCH=1
      shift
      ;;
    --no-launch)
      DO_LAUNCH=0
      shift
      ;;
    --no-bump-version)
      BUMP_VERSION=0
      shift
      ;;
    --help|-h)
      sed -n '2,10p' "$0"
      exit 0
      ;;
    *)
      echo "[ios-deploy] Unknown argument: $1" >&2
      exit 1
      ;;
  esac
done

if [[ ! -d "$PROJECT" ]]; then
  echo "[ios-deploy] Generating Xcode project at $PROJECT..."
  python3 "$ROOT/scripts/ios/generate_xcodeproj.py"
fi

TMP_JSON="$(mktemp /tmp/ohmybeni-devicectl.XXXXXX.json)"
trap 'rm -f "$TMP_JSON"' EXIT

echo "[ios-deploy] Discovering paired physical iOS / iPadOS devices..."
xcrun devicectl list devices --json-output "$TMP_JSON" >/dev/null

DEVICES_TSV="$(python3 - "$TMP_JSON" "$DEVICE_FILTER" <<'PY'
import json
import sys

json_path, flt = sys.argv[1], sys.argv[2].strip().lower()
with open(json_path, "r", encoding="utf-8") as f:
    data = json.load(f)

rows = []
for d in data.get("result", {}).get("devices", []):
    hw = d.get("hardwareProperties", {})
    conn = d.get("connectionProperties", {})
    dp = d.get("deviceProperties", {})
    if hw.get("reality") != "physical" or hw.get("platform") != "iOS":
        continue
    if conn.get("pairingState") != "paired":
        continue
    udid = hw.get("udid") or ""
    name = dp.get("name") or udid
    dtype = hw.get("deviceType") or "iOS"
    osver = dp.get("osVersionNumber") or "?"
    transport = conn.get("transportType") or "unknown"
    tunnel = conn.get("tunnelState") or "unknown"
    if not udid or tunnel == "unavailable":
        continue
    if flt and flt not in name.lower() and flt not in udid.lower() and flt not in dtype.lower():
        continue
    priority = 0 if transport == "wired" else 1
    rows.append((priority, dtype, name, udid, osver, transport))

rows.sort(key=lambda r: (r[0], r[1], r[2]))
for _, dtype, name, udid, osver, transport in rows:
    print(f"{udid}\t{name}\t{dtype}\t{osver}\t{transport}")
PY
)"

if [[ -z "$DEVICES_TSV" ]]; then
  if [[ -n "$DEVICE_FILTER" ]]; then
    echo "[ios-deploy] ERROR: No paired physical iOS/iPadOS device matched filter '$DEVICE_FILTER'." >&2
    exit 1
  fi
  echo "[ios-deploy] No paired physical iOS/iPadOS devices found; skipping device install."
  exit 0
fi

UDIDS=()
NAMES=()
TYPES=()
OSVERS=()
TRANSPORTS=()
while IFS=$'\t' read -r udid name dtype osver transport; do
  [[ -z "$udid" ]] && continue
  UDIDS+=("$udid")
  NAMES+=("$name")
  TYPES+=("$dtype")
  OSVERS+=("$osver")
  TRANSPORTS+=("$transport")
  echo "[ios-deploy]   Found: ${name} (${dtype}, iOS ${osver}, ${transport}, ${udid})"
done <<< "$DEVICES_TSV"

if [[ ${#UDIDS[@]} -eq 0 ]]; then
  echo "[ios-deploy] No paired physical iOS/iPadOS devices found; skipping device install."
  exit 0
fi

APP_PATH="$DERIVED_DATA/Build/Products/${CONFIG}-iphoneos/OhMyBeni.app"

if [[ "$DO_BUILD" == "1" ]]; then
  if [[ "$BUMP_VERSION" == "1" && -f "$INFO_PLIST" ]]; then
    BUILD_VER="$(date +%Y%m%d.%H%M)"
    /usr/libexec/PlistBuddy -c "Set :CFBundleVersion $BUILD_VER" "$INFO_PLIST" 2>/dev/null \
      || /usr/libexec/PlistBuddy -c "Add :CFBundleVersion string $BUILD_VER" "$INFO_PLIST"
    echo "[ios-deploy] Set CFBundleVersion=$BUILD_VER in apps/ios/Info.plist"
  fi

  echo "[ios-deploy] Building Universal OhMyBeni.app (${CONFIG}-iphoneos) with automatic provisioning..."
  xcodebuild \
    -project "$PROJECT" \
    -scheme "$SCHEME" \
    -configuration "$CONFIG" \
    -destination 'generic/platform=iOS' \
    -allowProvisioningUpdates \
    -derivedDataPath "$DERIVED_DATA" \
    build | tail -n 20

  # Verify every target device UDID is included in embedded.mobileprovision; if a newly
  # connected device isn't registered yet, run a targeted xcodebuild once so Apple registers it.
  PROV_FILE="$APP_PATH/embedded.mobileprovision"
  if [[ -f "$PROV_FILE" ]]; then
    for i in "${!UDIDS[@]}"; do
      udid="${UDIDS[$i]}"
      name="${NAMES[$i]}"
      if ! strings "$PROV_FILE" | grep -q "$udid"; then
        echo "[ios-deploy] Provisioning profile missing ${name} (${udid}); refreshing profile via xcodebuild..."
        xcodebuild \
          -project "$PROJECT" \
          -scheme "$SCHEME" \
          -configuration "$CONFIG" \
          -destination "id=${udid}" \
          -allowProvisioningUpdates \
          -derivedDataPath "$DERIVED_DATA" \
          build | tail -n 15 || true
      fi
    done
  fi
fi

if [[ ! -d "$APP_PATH" ]]; then
  echo "[ios-deploy] ERROR: Built app not found at $APP_PATH" >&2
  exit 1
fi

INSTALLED_COUNT=0
FAILED_DEVICES=()

for i in "${!UDIDS[@]}"; do
  udid="${UDIDS[$i]}"
  name="${NAMES[$i]}"
  dtype="${TYPES[$i]}"
  transport="${TRANSPORTS[$i]}"
  echo "[ios-deploy] Installing OhMyBeni.app -> ${name} (${dtype}, ${transport})..."
  if xcrun devicectl device install app --device "$udid" "$APP_PATH"; then
    INSTALLED_COUNT=$((INSTALLED_COUNT + 1))
    if [[ "$DO_LAUNCH" == "1" ]]; then
      echo "[ios-deploy] Launching ${BUNDLE_ID} on ${name}..."
      if ! xcrun devicectl device process launch --device "$udid" "$BUNDLE_ID" 2>/dev/null; then
        echo "[ios-deploy]   (Installed cleanly; auto-launch skipped because ${name} may be locked)"
      fi
    fi
  else
    echo "[ios-deploy] WARNING: Failed to install onto ${name} (${udid}) — device may be offline or locked." >&2
    FAILED_DEVICES+=("${name} (${dtype})")
  fi
done

echo "[ios-deploy] Summary: installed=${INSTALLED_COUNT}/${#UDIDS[@]}"
if [[ ${#FAILED_DEVICES[@]} -gt 0 ]]; then
  echo "[ios-deploy] Skipped/failed: ${FAILED_DEVICES[*]}"
fi

if [[ "$INSTALLED_COUNT" -eq 0 ]]; then
  echo "[ios-deploy] ERROR: Failed to install onto any connected iOS/iPadOS device." >&2
  exit 1
fi
