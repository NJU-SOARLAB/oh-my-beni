<p align="center">
  <img src="docs/site/public/logo.png" width="116" alt="OhMyBeni Logo">
</p>

<h1 align="center">OhMyBeni</h1>
<h3 align="center">Giving DeepSeek a Wheel-Legged Body · Open-Source Robot Agent &amp; Cross-Platform Rust Stack for Mondo Beni</h3>

<p align="center">
  <a href="https://www.soar-lab.org/oh-my-beni/#demo">
    <img src="docs/site/public/cover-en.jpg" width="100%" alt="OhMyBeni: Giving DeepSeek a Wheel-Legged Body — SOARLAB, School of Intelligence Science and Technology, Nanjing University">
  </a>
</p>

<p align="center">
  <a href="https://www.soar-lab.org/">
    <img src="docs/site/public/institutions.png" width="440" alt="Nanjing University · SOARLAB@NJU">
  </a>
</p>

<p align="center">
  <a href="https://github.com/NJU-SOARLAB/oh-my-beni/releases/latest"><img src="https://img.shields.io/badge/Release-v0.1.1%20macOS-f05a32?style=flat-square" alt="Release v0.1.1 macOS"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-LGPL--3.0-147d70?style=flat-square" alt="License: LGPL-3.0"></a>
  <a href="https://www.soar-lab.org/oh-my-beni/"><img src="https://img.shields.io/badge/Website-OhMyBeni-0f172a?style=flat-square" alt="Project Website"></a>
  <a href="https://www.soar-lab.org/oh-my-beni/docs/en/"><img src="https://img.shields.io/badge/Docs-VitePress-2563eb?style=flat-square" alt="Documentation"></a>
  <img src="https://img.shields.io/badge/Platforms-macOS%20%7C%20iOS%20%7C%20iPadOS%20%7C%20Linux-ea580c?style=flat-square" alt="Platforms">
  <img src="https://img.shields.io/badge/ROS%202-Pure--Rust%20DDS-047857?style=flat-square" alt="Pure-Rust ROS 2 DDS">
  <a href="https://github.com/NJU-SOARLAB/ClawSpine"><img src="https://img.shields.io/badge/ClawSpine-v0.2.0%20(DSH%200.2.2--rc.5)-6d28d9?style=flat-square" alt="ClawSpine v0.2.0"></a>
  <a href="https://github.com/NJU-SOARLAB/oh-my-beni/actions/workflows/ci.yml"><img src="https://github.com/NJU-SOARLAB/oh-my-beni/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
</p>

<p align="center">
  <b>English</b> &nbsp;·&nbsp;
  <a href="README.zh.md">简体中文</a> &nbsp;·&nbsp;
  <a href="https://github.com/NJU-SOARLAB/oh-my-beni/releases/latest"><b>Download Release (macOS v0.1.1)</b></a> &nbsp;·&nbsp;
  <a href="#2-build-by-your-own-iphone--ipad--macos--android">Build by Your Own</a> &nbsp;·&nbsp;
  <a href="#voice-chat-in-english-and-chinese">English / Chinese voice</a> &nbsp;·&nbsp;
  <a href="https://www.soar-lab.org/oh-my-beni/">Project Website</a> &nbsp;·&nbsp;
  <a href="https://www.soar-lab.org/oh-my-beni/docs/en/">Docs</a>
</p>

---

**OhMyBeni** (`oh-my-beni`) is an open-source multi-platform control, voice-companion, and robotics engineering stack for the **Mondo Beni** wheel-legged robot, developed by **SOARLAB at Nanjing University**.

Beni's stock firmware permits only one LAN SDK session at a time. OhMyBeni puts a single Rust real-time engine (`beni-daemon` / `crates/beni-mobile-ffi`) in charge of TLS 1.3 PSK auth, Zenoh, WebRTC H.265 video, audio, odometry, and safety limits—embedded directly inside native **macOS** and **iPhone / iPad** apps (or run as a Linux/CLI daemon)—so your **3D & HUD cockpit**, **embedded DeepSeek Harness / ClawSpine voice agent**, and **standard ROS 2 tools** run concurrently without fighting over the robot connection.

---

## Download & Install (`v0.1.1`)

Start with the **prebuilt macOS Release (`v0.1.1`)** out of the box, or **build by your own** for iPhone, iPad, macOS, Android, or Linux. Full step-by-step documentation lives in the **[Install & Build Apps Guide](https://www.soar-lab.org/oh-my-beni/docs/en/guide/apps.html)**.

### 1. Download Prebuilt Release (macOS Apple Silicon · Out of the Box)

- **GitHub Releases**: **[https://github.com/NJU-SOARLAB/oh-my-beni/releases/latest](https://github.com/NJU-SOARLAB/oh-my-beni/releases/latest)** (`v0.1.1`)
- **Direct DMG Download**: **[`OhMyBeni-0.1.1-macOS-arm64.dmg`](https://github.com/NJU-SOARLAB/oh-my-beni/releases/download/v0.1.1/OhMyBeni-0.1.1-macOS-arm64.dmg)** ([`.sha256`](https://github.com/NJU-SOARLAB/oh-my-beni/releases/download/v0.1.1/OhMyBeni-0.1.1-macOS-arm64.dmg.sha256)) — Apple Silicon (`arm64`), macOS 15.0+, self-contained (bundles Rust daemon, ROS 2 DDS, portable Node.js, DeepSeek Harness `0.2.2-rc.5`, offline KWS & 7-page onboarding wizard; zero Homebrew/toolchain install needed).

1. Open `OhMyBeni-0.1.1-macOS-arm64.dmg` and drag `OhMyBeni.app` to `Applications`.
2. Because `v0.1.1` is ad-hoc signed (not Apple-notarized yet), clear Gatekeeper quarantine once in Terminal before launching:
   ```bash
   xattr -dr com.apple.quarantine /Applications/OhMyBeni.app
   ```
3. Launch `OhMyBeni.app`, allow **Local Network** and **Microphone** permissions, and complete the automatic **7-page onboarding wizard** (Mondo App pairing JSON, one-key model provider—Alibaba Bailian Token Plan recommended—and optional wake-word recording).

### 2. Build by Your Own (iPhone / iPad / macOS / Android)

| Platform | How to Build | Notes |
| --- | --- | --- |
| **macOS (Apple Silicon, 15.0+)** | `bash scripts/macos/build_macos_all.sh` | Proven one-command script; outputs `.app` + `.dmg` and installs to `/Applications` & Dock |
| **iPhone / iPad (iOS / iPadOS 18.0+)** | `bash scripts/ios/build_ios_all.sh` | Proven one-command CLI build & direct install to connected iPhones/iPads without opening Xcode |
| **Android (13+ / arm64-v8a)** | **Send the prompt below to your Coding Agent** | Reuses `crates/beni-mobile-ffi`, `apps/dashboard`, and `packages/dsh-mobile-runtime` |
| **Linux / CLI Workstation** | `make all` & `beni-daemon` | Headless daemon, M2 simulator, Day-1 hardware `probe`, and ROS 2 DDS bridge |

#### macOS, iPhone & iPad (Proven Build Paths)

First clone with pinned submodules (`NJU-SOARLAB/ClawSpine@v0.2.0` and `Mondo-Robotics/Beni-SDK`):

```bash
git clone --recurse-submodules https://github.com/NJU-SOARLAB/oh-my-beni.git
cd oh-my-beni
npm install
```

- **macOS (Apple Silicon, macOS 15.0+, Xcode + Rust >= 1.85 + Node >= 22)**:
  ```bash
  brew install openssl@3 opus pkg-config cmake
  bash scripts/macos/build_macos_all.sh
  # Outputs apps/macos/build/Release/OhMyBeni.app & OhMyBeni-macOS-arm64.dmg (pass --no-install to skip /Applications & Dock)
  ```
- **iPhone & iPad (Universal iOS / iPadOS 18.0+, Xcode signed into an Apple ID + device with Developer Mode)**:
  ```bash
  rustup target add aarch64-apple-ios aarch64-apple-ios-sim
  brew install cmake
  bash scripts/ios/build_ios_all.sh
  # Compiles BeniMobile.xcframework, fetches NodeMobile, stages DSH/KWS, and installs onto paired iPhones/iPads via CLI
  ```
  See the [iOS/iPadOS signing & Bundle ID notes](https://www.soar-lab.org/oh-my-beni/docs/en/guide/apps.html#build-ios) if you use a personal Apple ID.

#### Android (Send This Prompt to Your Coding Agent)

We do not publish a prebuilt Android APK in `v0.1.1`, but the shared Rust FFI (`crates/beni-mobile-ffi`), responsive cockpit (`apps/dashboard`), and embedded DSH runtime (`packages/dsh-mobile-runtime`) are already ready. Clone the repo and paste this prompt into your Coding Agent (Claude Code, Codex, Antigravity, Cursor, etc.):

```text
Add a native Android app under `apps/android/` (Kotlin + Gradle, minSdk 33, `arm64-v8a`) in this OhMyBeni repository and compile an installable APK (if an Android device is connected via `adb`, also install it with `adb install -r`). Reuse the existing cross-platform core rather than rewriting protocol or UI code:

1. Rust Core & JNI Bridge: Reference `crates/beni-mobile-ffi/include/beni_mobile.h` and `apps/ios/Sources/BeniDaemonBridge.swift`. Cross-compile `crates/beni-mobile-ffi` for `aarch64-linux-android` (statically linked against Android arm64 OpenSSL 3) and expose JNI bindings covering `beni_mobile_start`, `beni_mobile_http_port`, `beni_mobile_dsh_env_json`, `beni_mobile_push_decoded_jpeg`, `beni_mobile_complete_tts`, `beni_mobile_complete_asr`, `beni_mobile_register_embedded_dsh`, `beni_mobile_on_lifecycle`, and `beni_mobile_stop`, packaging `libbeni_mobile_ffi.so` into `jniLibs/arm64-v8a/`.
2. Staged Assets & WebView Cockpit: Build `packages/protocol-ts`, `packages/clawspine-beni`, and `apps/dashboard`; bundle `apps/dashboard/dist`, `SOUL.md`, and `models/kws` (from `scripts/fetch_sherpa_kws.sh`) into app-private storage and export `BENI_KWS_MODEL_DIR` before boot. Mirror `apps/ios/Sources/CockpitWebView.swift` using a full-screen Android `WebView` pointing at `http://127.0.0.1:<port>/` with a compatible `window.__OHMYBENI_NATIVE__` bridge (`platform: "android"`, haptics, orientation lock, mic toggle, key/voice prefs, and `ohmybeni.onboardingDone` persisted in `SharedPreferences`).
3. Hardware Video, Audio & Embedded DSH: Mirror `apps/ios/Sources/VideoToolboxDecoder.swift` with Android `MediaCodec` (`video/hevc`) pushing JPEGs to `beni_mobile_push_decoded_jpeg`; wire `INTERNET`, `ACCESS_NETWORK_STATE`, `CHANGE_WIFI_MULTICAST_STATE`, `RECORD_AUDIO`, foreground-service permissions, mic capture, and optional Android `TextToSpeech` / `SpeechRecognizer`; mirror `apps/ios/Sources/EmbeddedDshRuntime.swift` using `nodejs-mobile` for Android `arm64-v8a` to run `packages/dsh-mobile-runtime/src/mobile-dsh-boot.mjs`.
4. Verification: Build the APK, verify the app starts cleanly with the embedded daemon and first-launch onboarding wizard, and report the APK path, verified checks, and any remaining limitations.
```

#### Linux / CLI Daemon, Simulator & ROS 2

To run headless on Linux or explore offline with the built-in wire-level M2 simulator (requires Rust `>= 1.85`, Node.js `>= 22`, OpenSSL 3, `libopus`, `pkg-config`, and optional `ffmpeg`):

```bash
# Built-in M2 mock robot + browser cockpit at http://127.0.0.1:8765
make all && make run-mock

# Connect to a real robot over LAN (export pairing JSON from Mondo App to gitignored secrets/beni_pairing.json)
./target/debug/beni-daemon probe --credentials secrets/beni_pairing.json --sniff-secs 10 --test-voice
cargo build --release -p beni-daemon
./target/release/beni-daemon daemon --credentials secrets/beni_pairing.json --host 127.0.0.1 --port 8765 --ros2

# Run full verification suite
TMPDIR=/tmp make verify
```

---

## Voice chat in English and Chinese

Use a build from this source tree for these features. The **v0.1.1** download predates them.

**Set the default language.** Next to the microphone in the top bar, select **EN** for English or **CN** for Chinese. The dashboard saves your choice and reloads. This sets the interface and typed chat language.

**Switch spoken languages.** With a recognizer that understands both languages, just ask the next question in English or Mandarin. Beni checks each transcript and replies in English for English requests, otherwise in Mandarin. You can keep the dashboard in either language.

| Say | Expected spoken reply |
| --- | --- |
| “Beni, what time is it?” | English |
| “班尼，现在几点了？” | Mandarin |

- **Wrong transcript?** Local recognition on Mac and iPhone follows **CN / EN**. Select the language you speak and install its speech resources. To alternate languages without changing the dashboard, select a bilingual recognizer under **Settings → Hands-free and wake words**.
- **Want to check the reply language?** Try “Beni, battery level?” followed by “班尼，还有多少电？” A number alone, such as “42”, defaults to Mandarin.

### Set up the microphone and speaker

1. In **Settings → Hands-free and wake words**, choose **Wake word (recommended) → Listen for one command**, set the pause to **2000 ms**, and select **Save hands-free settings**. Turn on hands-free listening. Say the wake word before each request. Two seconds of silence end the recording. Push-to-talk skips the wake word.
2. In **Settings → Speech synthesis and voices**, turn on **Play through Beni’s speaker**. To use DeepSeek for both languages, select **DeepSeek**, configure its API key, choose a voice and click **Preview**. The short acknowledgments use a local voice and may sound different.
3. Beni checks who you’re addressing and can say “I got it” or “收到” while waiting for the model. Ordinary speech during playback is ignored. Click **Interrupt** to stop a reply. Full-duplex listening can also recognize “Stop talking” or “别说了” when spoken stops are enabled. Without a local stop detector, Beni may send a clip to the selected recognizer to check for a stop while speaking or moving.

### Choose ChatGPT or DeepSeek

On the computer running the daemon and its managed DeepSeek Harness (DSH), open the local dashboard URL printed by the daemon and use the **Debug** role. Go to **Settings → Agent and models → ChatGPT account → Sign in with ChatGPT**. Complete sign-in in the browser, wait for **Signed in** on the dashboard, select an available model and click **Use GPT**.

**Use GPT** applies the model to text and voice and switches the voice filter to local rules. OpenAI receives conversation context and spoken command transcripts. To switch text and voice back to DeepSeek, choose a configured DeepSeek model in the Agent console’s model picker. Switching back to DeepSeek keeps the current filter. Selecting a ChatGPT model for text and voice in the picker also switches the filter to local rules.

Speech recognition and synthesis are separate from the chat model. You can use DeepSeek speech with ChatGPT. On supported Macs, **Use local speech** selects on-device recognition and synthesis.

See the [quickstart](docs/site/en/guide/quickstart.md) for sign-in troubleshooting, model availability and speech setup.

---

## Architecture & What It Does

<p align="center">
  <img src="docs/site/public/architecture-en.png" width="940" alt="OhMyBeni System Architecture">
</p>

- **Native macOS & Universal iPhone/iPad apps + 7-page onboarding**: First launch walks through Mondo SDK pairing, one-key model & voice setup (Alibaba Bailian Token Plan, Bailian, DeepSeek Official, or OpenRouter), and wake-word recording.
- **One robot connection, many tools at once**: `beni-daemon` owns Beni's sole LAN SDK slot (`TCP/UDP 1024`) and safety/pause authority so your cockpit, embedded AI agent, and ROS 2 nodes operate concurrently.
- **Native Rust protocol, H.265 video & 50 Hz control**: Covers all **89 SDK topics** and 49 HMS fault codes from `spec/topics.yaml`, decodes `960×720 @ 60 fps` H.265 (VideoToolbox on Apple platforms, FFmpeg on CLI), and schedules 50 Hz driving, 14-LED eye animations, and audio.
- **Full-duplex voice, offline wake words & fast stop**: Pairs 48 kHz Opus downlink, pure-Rust acoustic echo cancellation (`crates/beni-aec`), Sherpa-ONNX offline wake-word spotting + Silero VAD (`crates/beni-kws`), and a `< 10 ms` local stop-word brake.
- **Slip-resilient wheel-legged odometry**: `crates/beni-odom` fuses 100 Hz IMU with 50 Hz seven-joint encoders in a 15-state ESKF with chi-square slip gating and runtime hot-swap to external VIO/SLAM.
- **Pure-Rust ROS 2 DDS bridge**: `crates/beni-ros2-bridge` exposes **36 standard ROS 2 topics** (17 publish, 19 subscribe) without installing C++ ROS 2, verified bidirectionally with ROS 2 Humble (`rmw_cyclonedds_cpp`, `rclpy`, `ros2cli`).
- **Hardware-first safety guards**: Four-role token isolation (`debug`, `guardian`, `agent`, `child-surface`), companion speed clamps, 200 ms deadman stop, and strict rule that **voice can never clear an active pause**.

---

## Live Screenshots

<table>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/dashboard-video-hud.png" alt="Live Main Camera View with Attitude HUD and Mini 3D Twin">
      <br>
      <sub><b>Main Camera + Attitude HUD</b>: Artificial horizon, pitch/roll/yaw readout, obstacle clearance, driving deck, and mini 3D twin (scenic campus demo feed shown for privacy).</sub>
    </td>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/dsh-agent-cockpit.png" alt="macOS Desktop DeepSeek Harness Agent Console">
      <br>
      <sub><b>macOS Embedded Agent Cockpit</b>: Built-in DeepSeek Harness 0.2.2-rc.5 console with live <code>beni_look</code> vision tool calls and posture control.</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/dsh-ipad-cockpit.png" alt="Universal iPadOS Dual-Stick Cockpit with Embedded DSH">
      <br>
      <sub><b>Universal iPhone / iPad App</b>: Touch-first dual-stick cockpit, live camera view, 3D twin, and embedded DeepSeek Harness on iPadOS &amp; iOS.</sub>
    </td>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/onboarding-welcome.png" alt="First-Launch 7-Page Onboarding Wizard with 3D Beni">
      <br>
      <sub><b>7-Page First-Launch Wizard</b>: Live animated 3D Beni scenes guiding SDK pairing, one-key base model setup, and wake-word recording.</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/telemetry-handshake-eskf.png" alt="Hardware G1-G5 Handshake, 15-State ESKF & HMS Monitor">
      <br>
      <sub><b>Handshake Diagnostics &amp; 15-State ESKF</b>: Real-robot 375 ms G1–G5 stage timing, hot-swappable odometry backend, HMS fault monitor, and scheduler status.</sub>
    </td>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/ros2-dds-monitor.png" alt="Pure-Rust ROS 2 DDS Bridge Live Monitor">
      <br>
      <sub><b>ROS 2 DDS Live Monitor</b>: Real-time topic rates across 36 standard topics, compressed camera feed, and external ROS 2 peer discovery.</sub>
    </td>
  </tr>
</table>

---

## Repository Layout & Pinned Submodules

| Path | Language | What's Inside |
| --- | --- | --- |
| [`apps/macos`](apps/macos) | Swift / AppKit | Standalone Apple Silicon macOS App (`v0.1.1` prebuilt DMG) embedding Rust daemon, ROS 2 DDS, portable Node.js DSH, KWS & VideoToolbox |
| [`apps/ios`](apps/ios) | Swift / SwiftUI | Universal iPhone & iPad App (iOS / iPadOS 18.0+) embedding `BeniMobile.xcframework`, `NodeMobile.xcframework`, KWS & VideoToolbox |
| [`apps/dashboard`](apps/dashboard) | TypeScript / React | Responsive 3D & HUD cockpit, 7-page onboarding wizard, ROS 2 monitor, and 89-topic Protocol Lab |
| [`crates/beni-mobile-ffi`](crates/beni-mobile-ffi) | Rust / C-FFI | Shared embedded daemon C-FFI library (`include/beni_mobile.h`) powering macOS, iOS/iPadOS, and Android builds |
| [`crates/beni-daemon`](crates/beni-daemon) | Rust | Resident daemon, Day-1 hardware `probe`, wire-level `mock` robot, audio/video hubs, safety governor, ROS 2 manager, UDS & HTTP/WS API |
| [`crates/beni-protocol`](crates/beni-protocol) | Rust | Single-source `spec/topics.yaml` (89 topics, 49 HMS codes), explicit-zero Protobuf, 64-bit joystick framing, binocular SEI, BodyProtocol 2.1 |
| [`crates/beni-transport`](crates/beni-transport) | Rust | OpenSSL 3 TLS 1.3 external PSK, `zenoh 1.10` loopback pump, `str0m 0.26` WebRTC with `recvonly` SDP cleanup |
| [`crates/beni-aec`](crates/beni-aec) | Rust | Pure-Rust 16 kHz DSP acoustic echo cancellation and full-duplex barge-in detector |
| [`crates/beni-kws`](crates/beni-kws) | Rust | Sherpa-ONNX offline streaming keyword spotting + Silero VAD voice endpointing |
| [`crates/beni-odom`](crates/beni-odom) | Rust | Pluggable wheel-legged odometry (`wheel_eskf` 15-state ESKF, `wheel_kinematic`, `external` VIO passthrough) |
| [`crates/beni-ros2-bridge`](crates/beni-ros2-bridge) | Rust | Pure-Rust native ROS 2 DDS bridge (36 standard topics; embedded or standalone) |
| [`packages/dsh-mobile-runtime`](packages/dsh-mobile-runtime) | TypeScript / JS | Pure-JS embedded DeepSeek Harness `0.2.2-rc.5` runtime & loopback brain proxy for native apps |
| [`packages/clawspine-beni`](packages/clawspine-beni) | TypeScript | DeepSeek Harness / ClawSpine v2.1 embodied agent plugin (`UdsBodyClient`, `BeniEventBridge`, `BeniVoiceBridge`) |
| [`packages/protocol-ts`](packages/protocol-ts) | TypeScript | Shared TypeScript protocol constants, risk tiers, and BodyProtocol 2.1 contracts |
| [`web`](web) & [`docs/site`](docs/site) | HTML / VitePress | Bilingual project website ([soar-lab.org/oh-my-beni](https://www.soar-lab.org/oh-my-beni/)) and docs ([soar-lab.org/oh-my-beni/docs/en/](https://www.soar-lab.org/oh-my-beni/docs/en/)) |
| [`third_party/ClawSpine`](third_party/ClawSpine) & [`Beni-SDK`](third_party/Beni-SDK) | Git Submodules | Pinned [`NJU-SOARLAB/ClawSpine@v0.2.0`](https://github.com/NJU-SOARLAB/ClawSpine) (`DSH 0.2.2-rc.5`) and [`Mondo-Robotics/Beni-SDK`](https://github.com/Mondo-Robotics/Beni-SDK) |

---

## Hardware Verification Status (`v0.1.1`)

| Area | Automated / Sim | Real Mondo Beni Hardware |
| --- | --- | --- |
| G1–G6 LAN Handshake (TLS 1.3 PSK / Zenoh / WebRTC / Telemetry) | Passing | **Verified** (375–495 ms total, 8–11 ms RTT) |
| G8a Main Camera H.265 Decode & Live MJPEG | Passing | **Verified** (`960×720 @ 60 fps`) |
| Onboarding Wizard & One-Key Token Plan Brain/ASR/TTS | Passing | Onboarding accepted; full spoken robot conversation for non-DeepSeek presets & iPhone/iPad onboarding pending |
| G7 Speaker TTS, Dual-Brain Voice & Pure-Rust AEC | Passing | Voice loop live; cross-device AEC edge tuning ongoing |
| 15-State ESKF Odometry (`crates/beni-odom`) & 100 Hz IMU FFT | Passing (10 MuJoCo 4.0 scenes + FFT unit tests) | **Verified** on firmware `hex:1a0c0301` (50 Hz 7-joint encoders + 100 Hz IMU interleaved, default signs `cos=+0.993`); ground-truth calibration ongoing |
| Pure-Rust ROS 2 DDS Bridge (36 Topics) | Passing (ROS 2 Humble 14/14 bidirectional) | Real-robot read-only verified; live motion & RViz2 check pending |
| G8b Binocular Stereo (`version=2`) & SEI | Passing (offline RBSP tests) | **Verified** on firmware `hex:1a0c0301` (`640×960 @ 30 fps`, ~20 μs L/R SEI sync, shared `CLOCK_MONOTONIC`) |

> **Safety reminder**: Before driving on real hardware, put Beni on an open floor and keep the **physical radio controller** in hand—it is the only true out-of-band E-stop. Never commit files under `secrets/`.

---

## Releases, Website & Documentation

- **Latest Release**: **[OhMyBeni `v0.1.1` (macOS Apple Silicon DMG)](https://github.com/NJU-SOARLAB/oh-my-beni/releases/latest)** · Release notes & history in [`CHANGELOG.md`](CHANGELOG.md)
- **Project Website**: **[soar-lab.org/oh-my-beni](https://www.soar-lab.org/oh-my-beni/)**
- **Documentation (`docs/site`)**: **[soar-lab.org/oh-my-beni/docs/en/](https://www.soar-lab.org/oh-my-beni/docs/en/)**
  - [Install & Build Apps (macOS Release, iPhone/iPad, Android Agent Prompt)](https://www.soar-lab.org/oh-my-beni/docs/en/guide/apps.html)
  - [Day-1 Hardware Bring-Up & App Onboarding (G0–G10)](https://www.soar-lab.org/oh-my-beni/docs/en/guide/quickstart.html)
  - [ROS 2 Integration & Usage Guide](https://www.soar-lab.org/oh-my-beni/docs/en/guide/ros2.html)
  - [System Architecture & Design](https://www.soar-lab.org/oh-my-beni/docs/en/reference/architecture.html)
  - [Hardware Connection & Video Preview Pitfalls (G0–G8)](https://www.soar-lab.org/oh-my-beni/docs/en/reference/connection-pitfalls.html)
  - [Wheel-Legged Odometry & 15-State ESKF](https://www.soar-lab.org/oh-my-beni/docs/en/reference/odometry.html)
  - [ADR Register & Beni Protocol Audit](https://www.soar-lab.org/oh-my-beni/docs/en/spec/adr-and-protocol.html)

---

## Acknowledgments & License

- 3D Beni digital twin geometry and 14-LED diffuser shader are adapted from [`vinaybothra/beni-3d-web`](https://github.com/vinaybothra/beni-3d-web) (MIT).
- Link geometry constants follow [`Mondo-Robotics/Open-Beni`](https://github.com/Mondo-Robotics/Open-Beni) (MIT); wire definitions derive from [`Mondo-Robotics/Beni-SDK`](https://github.com/Mondo-Robotics/Beni-SDK).
- Embodied agent integration pairs with [`NJU-SOARLAB/ClawSpine`](https://github.com/NJU-SOARLAB/ClawSpine) (`v0.2.0`, LGPL-3.0) and DeepSeek Harness `0.2.2-rc.5`; docs workflow uses [`NJU-SOARLAB/soar-devflow`](https://github.com/NJU-SOARLAB/soar-devflow). See [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
- Licensed under **[GNU LGPL-3.0-or-later](LICENSE)** (with incorporated GPLv3 terms in [`COPYING`](COPYING)).

---

## Citation

If you use **OhMyBeni** in your research, demos, or engineering projects, please cite this open-source repository (you can also use GitHub's **Cite this repository** button powered by [`CITATION.cff`](CITATION.cff)):

```bibtex
@misc{xu2026ohmybeni,
  author       = {Xu, Hao},
  title        = {{OhMyBeni}: Open-Source Cross-Platform {Rust} Stack and Native Apps for Wheel-Legged Robots},
  year         = {2026},
  howpublished = {\url{https://github.com/NJU-SOARLAB/oh-my-beni}},
  note         = {Project homepage: \url{https://www.soar-lab.org/oh-my-beni/}}
}
```

**Plain text:**

> Hao Xu, "OhMyBeni: Open-Source Cross-Platform Rust Stack and Native Apps for Wheel-Legged Robots," GitHub repository, 2026. https://github.com/NJU-SOARLAB/oh-my-beni
