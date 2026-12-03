#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
APP_SRC="${1:-$ROOT/apps/macos/build/Release/OhMyBeni.app}"
APP_DST="${2:-/Applications/OhMyBeni.app}"
BUNDLE_ID="com.soarlab.ohmybeni.macos"

if [ ! -d "$APP_SRC" ]; then
  echo "[macos-dock] ERROR: Built app not found at $APP_SRC" >&2
  exit 1
fi

# 1. Gracefully quit any running native macOS OhMyBeni instance (never touches iOS Simulator)
if osascript -e "application id \"$BUNDLE_ID\" is running" 2>/dev/null | grep -qi true; then
  echo "[macos-dock] Gracefully quitting running OhMyBeni.app..."
  osascript -e "tell application id \"$BUNDLE_ID\" to quit" 2>/dev/null || true
  for _ in $(seq 1 25); do
    if ! pgrep -f "^${APP_DST}/Contents/MacOS/OhMyBeni$" >/dev/null 2>&1 \
       && ! pgrep -f "/OhMyBeni\.app/Contents/MacOS/OhMyBeni$" >/dev/null 2>&1; then
      break
    fi
    sleep 0.2
  done
fi

# 2. Install cleanly into /Applications via staging dir + ditto (preserves symlinks & signature)
DST_DIR="$(dirname "$APP_DST")"
STAGE_DST="$DST_DIR/.OhMyBeni.app.install.$$"
rm -rf "$STAGE_DST"
trap 'rm -rf "$STAGE_DST"' EXIT

echo "[macos-dock] Installing $APP_SRC -> $APP_DST..."
ditto "$APP_SRC" "$STAGE_DST"
chmod +x "$STAGE_DST/Contents/MacOS/OhMyBeni"
if [ -f "$STAGE_DST/Contents/Resources/staged/runtime/bin/node" ]; then
  chmod +x "$STAGE_DST/Contents/Resources/staged/runtime/bin/node"
fi
xattr -dr com.apple.quarantine "$STAGE_DST" 2>/dev/null || true

rm -rf "$APP_DST"
mv "$STAGE_DST" "$APP_DST"

codesign --verify --deep --strict "$APP_DST"

# Refresh LaunchServices metadata so Spotlight & Dock immediately see the updated bundle/icon
LSREGISTER="/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"
if [ -x "$LSREGISTER" ]; then
  "$LSREGISTER" -f "$APP_DST" >/dev/null 2>&1 || true
fi

# 3. Ensure /Applications/OhMyBeni.app is pinned in the macOS Dock (idempotent; preserves user's Dock order)
DOCK_ACTION="$(python3 - "$APP_DST" "$BUNDLE_ID" <<'PY'
import pathlib
import plistlib
import subprocess
import sys
import urllib.parse

app_dst = pathlib.Path(sys.argv[1]).resolve()
bundle_id = sys.argv[2]
target_url = "file://" + urllib.parse.quote(str(app_dst)) + "/"

raw = subprocess.check_output(["defaults", "export", "com.apple.dock", "-"])
dock = plistlib.loads(raw)
apps = dock.get("persistent-apps", [])

already_pinned = False
needs_rewrite = False
new_apps = []

for item in apps:
    td = item.get("tile-data", {}) if isinstance(item, dict) else {}
    bid = td.get("bundle-identifier")
    fd = td.get("file-data", {}) if isinstance(td, dict) else {}
    url = fd.get("_CFURLString", "")
    is_ohmybeni = (
        bid == bundle_id
        or url.rstrip("/").endswith("/OhMyBeni.app")
    )
    if is_ohmybeni:
        if not already_pinned:
            already_pinned = True
            if url != target_url:
                item = {
                    "tile-data": {
                        "file-data": {
                            "_CFURLString": target_url,
                            "_CFURLStringType": 15,
                        }
                    },
                    "tile-type": "file-tile",
                }
                needs_rewrite = True
            new_apps.append(item)
        else:
            # Deduplicate extra OhMyBeni tiles
            needs_rewrite = True
    else:
        new_apps.append(item)

if not already_pinned:
    print(f"ADD:{target_url}")
elif needs_rewrite:
    dock["persistent-apps"] = new_apps
    subprocess.run(
        ["defaults", "import", "com.apple.dock", "-"],
        input=plistlib.dumps(dock, fmt=plistlib.FMT_BINARY),
        check=True,
    )
    print("UPDATED")
else:
    print("EXISTS")
PY
)"

case "$DOCK_ACTION" in
  ADD:*)
    TARGET_URL="${DOCK_ACTION#ADD:}"
    echo "[macos-dock] Pinning $TARGET_URL to macOS Dock..."
    defaults write com.apple.dock persistent-apps -array-add \
      "<dict><key>tile-data</key><dict><key>file-data</key><dict><key>_CFURLString</key><string>${TARGET_URL}</string><key>_CFURLStringType</key><integer>15</integer></dict></dict><key>tile-type</key><string>file-tile</string></dict>"
    killall Dock
    ;;
  UPDATED)
    echo "[macos-dock] Updated existing OhMyBeni Dock tile -> $APP_DST and refreshing Dock..."
    killall Dock
    ;;
  EXISTS)
    echo "[macos-dock] OhMyBeni.app is already pinned in Dock; refreshing Dock..."
    killall Dock
    ;;
esac

echo "[macos-dock] Installed and pinned to Dock: $APP_DST"
