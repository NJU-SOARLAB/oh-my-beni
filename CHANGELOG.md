# Changelog

All notable releases of **OhMyBeni** are documented in this file.
OhMyBeni uses lightweight Semantic Versioning (`v<major>.<minor>.<patch>`): each release is tagged on `main` and published to [GitHub Releases](https://github.com/NJU-SOARLAB/oh-my-beni/releases) with a prebuilt self-contained macOS Apple Silicon `.dmg` and `.sha256` checksum.

## [v0.1.1] - 2026-12-07

### Release Artifacts
- **macOS (Apple Silicon, macOS 15.0+)**: `OhMyBeni-0.1.1-macOS-arm64.dmg` (ad-hoc signed, zero Homebrew/local dylib dependencies) + `OhMyBeni-0.1.1-macOS-arm64.dmg.sha256`.
  - SHA-256: `9192b5c18e7dfbb8c9f9cea6fd9ccc977f96bfa443e56c5fd4a51622085b788c`
  - Download: [GitHub Release v0.1.1](https://github.com/NJU-SOARLAB/oh-my-beni/releases/tag/v0.1.1)

### What's New in v0.1.1
- **New Firmware 7-Joint Encoder & Dual-Track Stereo Integration** (`BENI-38`):
  - Verified live on firmware `hex:1a0c0301`: 100 Hz `body_imu`, 50 Hz `gimbal_imu`, 50 Hz 7-joint encoders (`online_mask=127`, default URDF signs matching `gyro_z` at `cos=+0.993`), and `640×960 @ 30 fps` binocular stereo H.265 with `MDSTEREOPAIRV1` SEI (~20 μs L/R sync, shared `CLOCK_MONOTONIC`).
  - Chronologically interleaved `body_imu` and `joints` by `sample_ts_ns` inside `sdk_sensor_batch` before ESKF updates, switched ROS 2 bridge and Dashboard telemetry to the newest `.last()` sample in each batch, and enabled `enable_stereo` by default with persistence in `secrets/control_config.json`.
- **3D Digital Twin Full Trajectory & Multi-Viewpoint Studio** (`BENI-38`):
  - Drove 3D legs (`L1/L2/R1/R2`), wheels (`-LW/-RW`), and relative head yaw (`GIMY`) directly from real joint encoders (fixing world-yaw double counting).
  - Removed the `±1.1 m` world clamp, expanded `beni-odom` trail buffer to `2000` points (~50 m), added a 3D gradient ground ribbon trail + origin/heading markers + adaptive 24 m grid, and added one-click **Follow / Overview / Top-Down Map** camera modes.
- **Real-Time 100 Hz / 50 Hz IMU FFT Vibration Diagnostics** (`BENI-38`):
  - Added lossless daemon-side Hann-windowed FFT engine (`crates/beni-daemon/src/imu_diag.rs`, `GET /api/imu/diagnostics`) with gravity DC removal, parabolic sub-bin peak interpolation + exact Hann scalloping compensation, crest factor shock detection, and 3-band energy breakdown, paired with a live high-DPI spectrum analyzer in the Telemetry tab.
- **Full-Stage Keyboard & Bluetooth/USB Gamepad Control** (`BENI-39`):
  - Auto-armed desktop keyboard driving (`WASD` / Arrow keys / `IJKL` / `Space` / `C` / `Shift`) across **Main**, **Stereo**, and **3D Twin** views (auto-muted in text inputs and modals).
  - Added dual-source gamepad support (`apps/dashboard/src/hooks/useGamepadDrive.ts`) combining standard Web Gamepad API with native Apple `GameController.framework` bridges in both macOS and iOS `WKWebView` shells (Xbox, PS5 DualSense, PS4 DualShock, Switch Pro, 8BitDo, MFi).
- **Fixes & Media**: Fixed BSD `mktemp` template in iOS deploy script (`c4c8b2d`) and embedded synchronized Demo 01 video on the bilingual project website (`d38d704`).

### Known Limitations
- macOS DMG is ad-hoc signed (requires running `xattr -dr com.apple.quarantine /Applications/OhMyBeni.app` once after browser download).
- Prebuilt macOS binary targets Apple Silicon (`arm64`) only; iPhone/iPad builds from CLI via `scripts/ios/build_ios_all.sh`.
- Wheel-legged ESKF odometry is now functional on real hardware (~4% vs firmware `session_odom_dis`); formal ground-truth calibration (MoCap / measured loop closure / stereo VIO fusion) is planned for subsequent releases.

## [v0.1.0] - 2026-12-03

Tagged at commit `0024933`.

### Release Artifacts
- **macOS (Apple Silicon, macOS 15.0+)**: `OhMyBeni-0.1.0-macOS-arm64.dmg` (ad-hoc signed, zero Homebrew/local dylib dependencies) + `OhMyBeni-0.1.0-macOS-arm64.dmg.sha256`.
  - SHA-256: `90b5edb65716f5193ee7fdca2e6a7a3e44e46b96bb8446442438280be3bdaca2`
  - Download: [GitHub Release v0.1.0](https://github.com/NJU-SOARLAB/oh-my-beni/releases/tag/v0.1.0)

### Included in v0.1.0
- **First-Launch 7-Page Onboarding Wizard** (`BENI-35`): Live animated 3D Beni feature tour, Mondo App LAN SDK pairing, one-key base model setup (Alibaba Bailian Token Plan recommended, standard Bailian, DeepSeek Official, OpenRouter) with loopback brain proxy, and wake-word / voice selection.
- **Standalone macOS App (`apps/macos`)** (`BENI-30`): Self-contained Apple Silicon app bundling `BeniMobile.framework` (`beni-daemon` + pure-Rust ROS 2 DDS + static OpenSSL 3), portable Node.js `v22.22.0`, embedded DeepSeek Harness `0.2.2-rc.5` (`ClawSpine v0.2.0`), Sherpa-ONNX offline KWS + Silero VAD, and VideoToolbox H.265 hardware decoding.
- **Universal iPhone & iPad Build Path (`apps/ios`)** (`BENI-22`, `BENI-23`): One-command CLI cross-compile and device deployment (`scripts/ios/build_ios_all.sh`) bundling `BeniMobile.xcframework`, `NodeMobile.xcframework`, touch dual-stick cockpit, and VideoToolbox H.265.
- **Android Agent-Assisted Build Path**: Shared Rust C-FFI (`crates/beni-mobile-ffi`), responsive web cockpit (`apps/dashboard`), and pure-JS embedded DSH runtime (`packages/dsh-mobile-runtime`) documented with a ready-to-copy Coding Agent prompt.
- **Offline Wake Word & Voice Stack** (`BENI-15`, `BENI-31`–`BENI-34`): Pure-Rust 16 kHz DSP AEC (`crates/beni-aec`), Sherpa-ONNX streaming KWS + Silero VAD (`crates/beni-kws`), 48 kHz Opus downlink, and sub-10 ms local stop-word brake.
- **Core Robotics Engine**: 89-topic protocol codec (`crates/beni-protocol`), TLS 1.3 PSK / Zenoh / WebRTC H.265 transport (`crates/beni-transport`), pluggable 15-state ESKF wheel-legged odometry (`crates/beni-odom`), pure-Rust 36-topic ROS 2 DDS bridge (`crates/beni-ros2-bridge`), and four-role L1 child safety governor.

### Known Limitations
- macOS DMG is ad-hoc signed (requires running `xattr -dr com.apple.quarantine /Applications/OhMyBeni.app` once after browser download).
- Prebuilt macOS binary targets Apple Silicon (`arm64`) only.
- Physical-robot full spoken conversation for the non-DeepSeek onboarding presets, physical iPhone/iPad onboarding walkthrough, real-robot ESKF encoder sign/radius calibration, and firmware-gated binocular `version=2` streaming remain under active field verification.
