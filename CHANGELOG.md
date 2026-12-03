# Changelog

All notable releases of **OhMyBeni** are documented in this file.
OhMyBeni uses lightweight Semantic Versioning (`v<major>.<minor>.<patch>`): each release is tagged on `main` and published to [GitHub Releases](https://github.com/NJU-SOARLAB/oh-my-beni/releases) with a prebuilt self-contained macOS Apple Silicon `.dmg` and `.sha256` checksum.

## [v0.1.0] - 2026-12-03

Tagged at commit `7d9a963`.

### Release Artifacts
- **macOS (Apple Silicon, macOS 15.0+)**: `OhMyBeni-0.1.0-macOS-arm64.dmg` (ad-hoc signed, zero Homebrew/local dylib dependencies) + `OhMyBeni-0.1.0-macOS-arm64.dmg.sha256`.
  - SHA-256: `7532a1807de0ff9b0d95bf6b3cf229b351e9fea575fa8253c4afe3e188f6b2ca`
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
