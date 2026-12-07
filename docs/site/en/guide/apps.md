---
translationKey: guide/apps
sourceRevision: 1
---

# Install & Build Apps (macOS, iOS, iPadOS & Android)

This guide is the recommended starting point for anyone using **Mondo Beni** with OhMyBeni. Starting with **`v0.1.1`**, we recommend running OhMyBeni as a **native app**—giving you the 3D and live-camera HUD cockpit, embedded DeepSeek Harness voice agent, offline wake-word engine, and the 7-page first-launch setup wizard out of the box. On Apple Silicon macOS you can download the prebuilt `v0.1.1` Release directly; for macOS, iPhone, and iPad we maintain proven one-command source builds; and for Android you can paste a ready-made prompt into your coding Agent so it compiles an APK directly on top of the shared Rust FFI and web cockpit.

## Platform Support & Getting Started {#platforms}

```mermaid
flowchart LR
  User["Choose your device"] --> MacRel["macOS Apple Silicon<br/>Download prebuilt v0.1.1 DMG"]
  User --> MacSrc["macOS Apple Silicon<br/>scripts/macos/build_macos_all.sh"]
  User --> IosSrc["iPhone / iPad<br/>scripts/ios/build_ios_all.sh"]
  User --> AndAgent["Android<br/>Paste prompt into your Coding Agent"]
  MacRel --> Onboard["First-launch 7-page wizard<br/>Pair Beni + Model API key + Wake word"]
  MacSrc --> Onboard
  IosSrc --> Onboard
  AndAgent --> Onboard
```

| Platform | Recommended Path | Status | What You Get |
| --- | --- | --- | --- |
| **macOS (Apple Silicon, 15.0+)** | Download prebuilt **[`v0.1.1` Release DMG](https://github.com/NJU-SOARLAB/oh-my-beni/releases/latest)**, or build locally | Prebuilt release & proven build script | Self-contained Rust daemon, native ROS 2 DDS bridge, embedded DSH `0.2.2-rc.5`, Sherpa-ONNX offline KWS, VideoToolbox H.265, LAN cockpit sharing |
| **iPhone / iPad (iOS / iPadOS 18.0+)** | Build & install from Mac via `scripts/ios/build_ios_all.sh` | Proven build & CLI device deploy | Universal iPhone + iPad dual-stick cockpit, embedded Rust daemon, `NodeMobile` slim DSH, Sherpa-ONNX offline KWS, VideoToolbox H.265 |
| **Android (13+ / arm64-v8a)** | Clone the repo and send the prompt below to your Coding Agent | Agent-assisted build (reuses shared core) | Reuses `crates/beni-mobile-ffi`, touch-ready `apps/dashboard`, and `packages/dsh-mobile-runtime` |
| **Linux / CLI Workstation** | Build `beni-daemon` from source (see [Day-1 Hardware Bring-Up](./quickstart.md)) | Proven source build | Headless resident daemon, read-only `probe`, M2 simulator, pure-Rust ROS 2 DDS bridge, and browser cockpit |

## Option 1: Download Prebuilt macOS App (v0.1.1, Out of the Box) {#macos-release}

If you have an **Apple Silicon (M1/M2/M3/M4) Mac** running **macOS 15.0 or later**, you do not need Rust, Xcode, Node.js, or Homebrew—download the self-contained installer from GitHub Releases and launch it directly.

1. Open **[GitHub Releases (`v0.1.1`)](https://github.com/NJU-SOARLAB/oh-my-beni/releases/tag/v0.1.1)** (or **[Latest Release](https://github.com/NJU-SOARLAB/oh-my-beni/releases/latest)**) and download `OhMyBeni-0.1.1-macOS-arm64.dmg` (plus `OhMyBeni-0.1.1-macOS-arm64.dmg.sha256` if you want to verify integrity).
2. *(Optional)* Verify the SHA-256 checksum:
   ```bash
   shasum -a 256 -c OhMyBeni-0.1.1-macOS-arm64.dmg.sha256
   ```
3. Double-click the DMG and drag `OhMyBeni.app` into the `Applications` folder.
4. **Clear the quarantine attribute on first launch (important)**: The `v0.1.1` build is ad-hoc signed and not yet Apple-notarized. macOS Gatekeeper may report that the app is "damaged" or from an unidentified developer until you clear quarantine once in Terminal:
   ```bash
   xattr -dr com.apple.quarantine /Applications/OhMyBeni.app
   ```
   Alternatively, allow it under **System Settings → Privacy & Security → Open Anyway**.
5. Launch `OhMyBeni.app` and grant **Local Network** and **Microphone** permissions when prompted (Speech Recognition is optional). The 7-page onboarding wizard opens automatically to walk through Mondo App pairing, one-key model provider setup, and wake-word recording; see [First-Launch Setup in the App](./quickstart.md#app-onboarding).

![OhMyBeni first-launch onboarding wizard with live 3D Beni animation and feature overview](/shots/onboarding-welcome.png)

**Expected result**: `OhMyBeni.app` starts its embedded Rust `beni-daemon`, ROS 2 DDS bridge, and embedded DeepSeek Harness with zero external runtime dependencies. After completing the wizard, the live camera HUD, 3D digital twin, and voice console are ready to use.

## Option 2: Build the macOS App Yourself {#build-macos}

To customize `SOUL.md`, modify code, or package a fresh build from `main`, run the six-step automated script `scripts/macos/build_macos_all.sh`.

### Prerequisites

- Apple Silicon Mac (`arm64`, macOS 15.0+) with full **Xcode** installed (`xcode-select -p` pointing to `Xcode.app`)
- **Rust** `>= 1.85` (`aarch64-apple-darwin`), **Node.js** `>= 22`, **Python 3**
- Homebrew build libraries:
  ```bash
  brew install openssl@3 opus pkg-config cmake
  ```

### One-Command Build & Package

```bash
git clone --recurse-submodules https://github.com/NJU-SOARLAB/oh-my-beni.git
cd oh-my-beni
npm install

# Builds Rust BeniMobile.framework (with ROS 2 + static OpenSSL 3), stages portable Node.js & DSH,
# generates the Xcode project, compiles Release OhMyBeni.app + DMG, and installs to /Applications & Dock
bash scripts/macos/build_macos_all.sh

# Build artifacts only (skip /Applications & Dock install):
bash scripts/macos/build_macos_all.sh --no-install
```

The script automatically runs `otool -L` to confirm zero `/opt/homebrew` or `/usr/local` dylib linkages and validates `codesign --verify --deep --strict`. Outputs are written to:

- Standalone app bundle: `apps/macos/build/Release/OhMyBeni.app`
- Distributable disk image: `apps/macos/build/OhMyBeni-macOS-arm64.dmg`

![OhMyBeni desktop DeepSeek Harness Agent console and live HUD cockpit](/shots/dsh-agent-cockpit.png)

## Option 3: Build the iPhone / iPad App Yourself (Universal iOS / iPadOS) {#build-ios}

`apps/ios/` is a Universal native app targeting both **iPhone and iPad** (`TARGETED_DEVICE_FAMILY = "1,2"`, iOS / iPadOS 18.0+). It embeds the Rust `BeniMobile.xcframework`, `NodeMobile.xcframework` (running slim DeepSeek Harness `0.2.2-rc.5`), Sherpa-ONNX offline KWS models, and a touch-first dual-stick cockpit. The CLI pipeline compiles and deploys straight to connected devices without opening Xcode.

![OhMyBeni iPadOS landscape dual-stick cockpit with embedded DeepSeek Harness console](/shots/dsh-ipad-cockpit.png)

### Prerequisites

1. A Mac with **Xcode** signed into an Apple ID under **Xcode → Settings → Accounts** (a free personal Apple ID signs local builds for 7 days; a paid Apple Developer account signs for 1 year).
2. Rust iOS targets and `cmake`:
   ```bash
   rustup target add aarch64-apple-ios aarch64-apple-ios-sim
   brew install cmake
   ```
3. A physical **iPhone or iPad (iOS / iPadOS 18.0+)** with **Settings → Privacy & Security → Developer Mode** enabled and paired to your Mac over USB or Wi-Fi (confirm visibility with `xcrun devicectl list devices`).

### One-Command Build & Deploy to Connected Devices

```bash
git clone --recurse-submodules https://github.com/NJU-SOARLAB/oh-my-beni.git
cd oh-my-beni
npm install

# Cross-compiles static OpenSSL 3.5.0 & Rust BeniMobile.xcframework, fetches NodeMobile,
# stages dashboard + embedded DSH + KWS models, generates the Xcode project, and installs
# directly onto all paired physical iPhones and iPads
bash scripts/ios/build_ios_all.sh
```

Useful options and signing notes:

- **Build without installing**: Run `bash scripts/ios/build_ios_all.sh --no-install`, then deploy later with `bash scripts/ios/deploy_ios_devices.sh` (supports `--device iPad`, `--config Release`, `--no-launch`), or open `apps/ios/OhMyBeni.xcodeproj` in Xcode.
- **Signing Team ID & Bundle ID**: `scripts/ios/generate_xcodeproj.py` auto-detects your local Xcode `DEVELOPMENT_TEAM`. You can override it via `OHMYBENI_DEVELOPMENT_TEAM=<TEAM_ID>` or `python3 scripts/ios/generate_xcodeproj.py --team <TEAM_ID>`. If a personal Apple ID reports that `com.soarlab.ohmybeni` is already registered by another team, update `PRODUCT_BUNDLE_IDENTIFIER` in `scripts/ios/generate_xcodeproj.py` and `BUNDLE_ID` in `scripts/ios/deploy_ios_devices.sh` to your own reverse-domain identifier (for example `com.yourname.ohmybeni`).
- **Trusting a personal certificate on first launch**: On your iPhone or iPad, open **Settings → General → VPN & Device Management** and tap **Trust** for your developer profile before launching OhMyBeni.

## Option 4: Build an Android App with Your Coding Agent {#build-android}

`v0.1.1` does not ship a prebuilt Android APK yet, but all core layers are already decoupled and ready in this repository: the Rust mobile daemon C-FFI (`crates/beni-mobile-ffi/include/beni_mobile.h`), the touch-friendly cockpit (`apps/dashboard/`), the pure-JS embedded DSH runtime (`packages/dsh-mobile-runtime/`), and the Sherpa-ONNX offline KWS models (`scripts/fetch_sherpa_kws.sh`).

To run OhMyBeni on an Android phone or tablet, clone this repository and send the prompt below directly to your preferred Coding Agent (Claude Code, Codex, Antigravity, Cursor, etc.) so it scaffolds and builds an APK mirroring `apps/ios/`:

```text
Add a native Android app under `apps/android/` (Kotlin + Gradle, minSdk 33, `arm64-v8a`) in this OhMyBeni repository and compile an installable APK (if an Android device is connected via `adb`, also install it with `adb install -r`). Reuse the existing cross-platform core rather than rewriting protocol or UI code:

1. **Rust Core & JNI Bridge**: Reference `crates/beni-mobile-ffi/include/beni_mobile.h` and `apps/ios/Sources/BeniDaemonBridge.swift`. Cross-compile `crates/beni-mobile-ffi` for `aarch64-linux-android` (statically linked against Android arm64 OpenSSL 3) and expose JNI bindings (or a thin C JNI shim) covering `beni_mobile_start`, `beni_mobile_http_port`, `beni_mobile_dsh_env_json`, `beni_mobile_push_decoded_jpeg`, `beni_mobile_complete_tts`, `beni_mobile_complete_asr`, `beni_mobile_register_embedded_dsh`, `beni_mobile_on_lifecycle`, and `beni_mobile_stop`, packaging `libbeni_mobile_ffi.so` into `jniLibs/arm64-v8a/`.
2. **Staged Assets & WebView Cockpit**: Build `packages/protocol-ts`, `packages/clawspine-beni`, and `apps/dashboard`; bundle `apps/dashboard/dist`, `SOUL.md`, and the Sherpa-ONNX models fetched by `scripts/fetch_sherpa_kws.sh` (`models/kws`) into app-private storage and export `BENI_KWS_MODEL_DIR` before daemon boot. Mirror `apps/ios/Sources/CockpitWebView.swift` using a full-screen Android `WebView` pointing at `http://127.0.0.1:<port>/` and inject a compatible `window.__OHMYBENI_NATIVE__` bridge (`platform: "android"`, haptics, orientation lock, native mic toggle, API key/voice prefs, and persisting `ohmybeni.onboardingDone` in `SharedPreferences`).
3. **Hardware H.265 Video, Audio & Embedded DSH**:
   - Mirror `apps/ios/Sources/VideoToolboxDecoder.swift` using Android `MediaCodec` (`video/hevc`) to decode Annex-B units from `on_h265` and feed JPEGs back through `beni_mobile_push_decoded_jpeg`.
   - Declare `INTERNET`, `ACCESS_NETWORK_STATE`, `CHANGE_WIFI_MULTICAST_STATE`, `RECORD_AUDIO`, and foreground-service permissions, wiring mic capture plus optional Android `TextToSpeech` / `SpeechRecognizer` callbacks.
   - Mirror `apps/ios/Sources/EmbeddedDshRuntime.swift` and `scripts/ios/stage_ios_resources.sh` using `nodejs-mobile` for Android `arm64-v8a` to run `packages/dsh-mobile-runtime/src/mobile-dsh-boot.mjs` with `DSH_HOME`, `OHMYBENI_UDS_PATH`, `OHMYBENI_DAEMON_URL`, `OHMYBENI_CONSOLE_TOKEN`, `OHMYBENI_CONSOLE_PORT=0`, `OHMYBENI_OMNI_BRIDGE_TOKEN`, and `BENI_SOUL_PATH`.
4. **Verification**: Build the Debug/Release APK, verify the app launches cleanly with the embedded daemon and first-launch onboarding wizard, and report the APK path, verified checks, and any remaining limitations.
```

> **Tip**: Have the Android SDK/NDK, `cargo-ndk`, and `rustup target add aarch64-linux-android` installed locally—or ask your Agent to verify and install any missing toolchain pieces first.

## Lightweight Version Management {#versioning}

Starting at **`v0.1.0`**, OhMyBeni follows a simple Semantic Versioning workflow:

- **Version numbers**: Tagged as `v<major>.<minor>.<patch>` on `main` (currently `v0.1.1`, matching `Cargo.toml`, `package.json`, and the macOS/iOS `CFBundleShortVersionString`).
- **Release artifacts**: Each tagged release publishes a self-contained macOS Apple Silicon `.dmg` and `.sha256` checksum on [GitHub Releases](https://github.com/NJU-SOARLAB/oh-my-beni/releases), with release history tracked in `CHANGELOG.md` at the repository root.
- **Verification scope**: `v0.1.1` snapshots the current committed codebase as-is. See [First-Launch Setup status](./quickstart.md#app-onboarding) and [Verification & Known Limitations](../reference/architecture.md#verification) for exact hardware vs. simulation verification boundaries.

## Troubleshooting {#troubleshooting}

| Symptom | Likely Cause | Resolution |
| --- | --- | --- |
| macOS reports downloaded `OhMyBeni.app` is "damaged" or from an unidentified developer | `v0.1.1` is ad-hoc signed and marked with `com.apple.quarantine` by the browser | Run `xattr -dr com.apple.quarantine /Applications/OhMyBeni.app` in Terminal and reopen |
| macOS app cannot reach Beni on the LAN | Local Network permission denied, firewall blocking UDP 1024, or active VPN | Enable OhMyBeni under **System Settings → Privacy & Security → Local Network** and disable VPN |
| Local macOS build cannot find static OpenSSL 3 | Homebrew `openssl@3` missing or `OPENSSL_DIR` misconfigured | Run `brew install openssl@3 opus pkg-config cmake` and re-run `bash scripts/macos/build_macos_all.sh` |
| iOS build fails with missing signing certificate or unavailable Bundle ID | No Apple ID in Xcode Accounts, or personal Apple ID collides with `com.soarlab.ohmybeni` | Sign in under Xcode Settings → Accounts; pass `--team <TEAM_ID>` and customize the Bundle ID in `scripts/ios/generate_xcodeproj.py` and `deploy_ios_devices.sh` |
| iPhone / iPad shows "Untrusted Developer" on launch | Personal signing certificate requires one-time approval on device | Open **Settings → General → VPN & Device Management** on the device and trust your profile |

## Related Guides & Architecture

- First-launch 7-page onboarding wizard, Mondo App pairing JSON export, and G0–G10 hardware bring-up: [Day-1 Hardware Bring-Up Runbook](./quickstart.md#app-onboarding).
- Connecting macOS or Linux to external ROS 2 Humble / Jazzy, RViz2, and Nav2: [ROS 2 Integration & Usage Guide](./ros2.md#prerequisites).
- Cross-platform Rust core, mobile FFI, child safety envelope, and DeepSeek Harness / ClawSpine boundaries: [System Architecture & Design](../reference/architecture.md#overview).
