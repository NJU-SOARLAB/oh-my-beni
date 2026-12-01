<p align="center">
  <img src="docs/site/public/logo.png" width="116" alt="OhMyBeni Logo">
</p>

<h1 align="center">OhMyBeni</h1>
<h3 align="center">Cross-Platform Rust Real-Time Stack, Full-Duplex Voice Companion, 3D Digital Twin, Embodied Agent &amp; Native ROS 2 Bridge for MONDO Beni</h3>

<p align="center">
  <a href="https://www.soar-lab.org/">
    <img src="docs/site/public/institutions.png" width="440" alt="Nanjing University · SOARLAB@NJU">
  </a>
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-LGPL--3.0-147d70?style=flat-square" alt="License: LGPL-3.0"></a>
  <a href="https://www.soar-lab.org/oh-my-beni/"><img src="https://img.shields.io/badge/Website-OhMyBeni-0f172a?style=flat-square" alt="Project Website"></a>
  <a href="https://www.soar-lab.org/oh-my-beni/docs/en/"><img src="https://img.shields.io/badge/Docs-VitePress-2563eb?style=flat-square" alt="Documentation"></a>
  <img src="https://img.shields.io/badge/Stack-Rust%20%2B%20TypeScript-ea580c?style=flat-square" alt="Rust + TypeScript">
  <img src="https://img.shields.io/badge/ROS%202-Pure--Rust%20DDS-047857?style=flat-square" alt="Pure-Rust ROS 2 DDS">
  <a href="https://github.com/NJU-SOARLAB/oh-my-beni/actions/workflows/ci.yml"><img src="https://github.com/NJU-SOARLAB/oh-my-beni/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
</p>

<p align="center">
  <b>English</b> &nbsp;·&nbsp;
  <a href="README.zh.md">简体中文</a> &nbsp;·&nbsp;
  <a href="https://www.soar-lab.org/oh-my-beni/">Project Website</a> &nbsp;·&nbsp;
  <a href="https://www.soar-lab.org/oh-my-beni/docs/en/">Documentation</a> &nbsp;·&nbsp;
  <a href="https://www.soar-lab.org/oh-my-beni/docs/en/guide/quickstart.html">Day-1 Bring-Up</a> &nbsp;·&nbsp;
  <a href="https://www.soar-lab.org/oh-my-beni/docs/en/guide/ros2.html">ROS 2 Guide</a>
</p>

---

**OhMyBeni** (`oh-my-beni`) is an open-source, cross-platform engineering stack for the **MONDO Beni** wheel-legged companion robot, built by **SOARLAB at Nanjing University**. A single resident Rust daemon (**`beni-daemon`**) owns Beni's exclusive LAN SDK session—handling OpenSSL 3 TLS 1.3 external PSK, Zenoh 1.10, WebRTC H.265/DataChannel, pure-Rust dual-mode DSP acoustic echo cancellation (AEC), 15-state ESKF wheel-legged odometry, and an L1 child safety envelope—while concurrently serving a **3D Web Debug Cockpit**, **DeepSeek Harness / ClawSpine v2.1 embodied companion plugins**, and a **zero-C++-dependency native ROS 2 DDS bridge**.

<p align="center">
  <img src="docs/site/public/architecture-en.png" width="940" alt="OhMyBeni Full-Stack System Architecture">
</p>

---

## Key Capabilities

- **Single-Client Authority, Multi-Consumer Concurrency**: MONDO Beni firmware accepts only one LAN SDK client at a time. `beni-daemon` exclusively owns `TCP/UDP 1024` and acts as the single source of truth for pause/mode arbitration so the Web Dashboard, DeepSeek Harness agent, and ROS 2 nodes operate concurrently without slot contention.
- **Cross-Platform Pure-Rust Protocol & Transport (macOS arm64 & Linux)**: Driven by a single-source `spec/topics.yaml` covering all **89 topics**, 49 HMS fault codes, and explicit-zero Protobuf encoding; includes a 4-tier congestion-aware `TxScheduler`, 50 Hz single-writer `JoystickMixer`, and `VideoDecoderHub` (`960×720 @ 60 fps` H.265 → MJPEG live stream).
- **Voice-First Interaction & Pure-Rust Cross-Device AEC**: Ships a `libopus` 48 kHz 20 ms downlink audio engine, pure-Rust DSP echo cancellation & full-duplex barge-in (`crates/beni-aec`), hands-free wake + auto VAD, layered dual-brain realtime voice (Qwen Omni / DeepSeek), and `< 10 ms` local stop-word fast pause.
- **Pluggable 15-State ESKF Wheel-Legged Odometry (`crates/beni-odom`)**: Fuses 100 Hz body IMU and 50 Hz 7-joint encoders using official `Open-Beni` URDF geometry with 3-DOF $\chi^2$ slip gating, runtime hot-swapping/unloading, and external VIO/SLAM pose fusion.
- **Pure-Rust Native ROS 2 DDS Bridge (`crates/beni-ros2-bridge`)**: Built on `ros2-client` + `rustdds` with **36 standard topics (17 Pub / 19 Sub)** and zero C++ ROS 2 installation required on the host; verified bidirectionally against ROS 2 Humble (`rmw_cyclonedds_cpp` / `rclpy` / `ros2cli`).
- **Zero-DSH 3D Web Cockpit & 89-Topic Protocol Lab (`apps/dashboard`)**: Light/dark dual themes, Three.js real-time 3D Beni digital twin with attitude HUD, WASD/IJKL cockpit driving, 14-LED presets & companion gestures, handshake timeline diagnostics, live ROS 2 DDS monitor, and sanitized 89-topic protocol sniffer.
- **L1 Child Safety Envelope & 4-Principal Role Isolation**: Token-scoped `debug`, `guardian`, `agent`, and `child-surface` principals; any channel (including child stop words) can trigger immediate pause, while **voice can never unpause**—recovery requires an authenticated guardian UI channel.

---

## Live Dashboard Screenshots

<p align="center">
  <img src="docs/site/public/shots/dashboard-cockpit-dark.png" width="940" alt="OhMyBeni 3D Digital Twin & Voice Cockpit (Dark Theme)">
  <br>
  <sub><b>3D Digital Twin &amp; Interactive Cockpit</b>: Real-time Three.js Beni model, attitude HUD, tactile WASD/IJKL controls, 14-LED &amp; gesture triggers, and voice console (light &amp; dark themes).</sub>
</p>

<table>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/telemetry-handshake-eskf.png" alt="Live Hardware G1-G5 Handshake, 15-State ESKF & HMS Monitor">
      <br>
      <sub><b>Hardware Handshake Pipeline &amp; 15-State ESKF</b>: Live 375 ms G1–G5 stage timing, runtime-swappable odometry backend, 49-code HMS monitor, and TxScheduler metrics.</sub>
    </td>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/ros2-dds-monitor.png" alt="Pure-Rust ROS 2 DDS Bridge Live Monitor">
      <br>
      <sub><b>Live ROS 2 DDS Bridge Monitor</b>: Real-time topic rates, cumulative TX/RX counts, compressed main camera feed, and external ROS 2 peer discovery.</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/protocol-lab-89-topics.png" alt="89-Topic Protocol Lab & Sanitized Live Sniffer">
      <br>
      <sub><b>89-Topic Protocol Lab</b>: Search all SDK topics by T0–T3 risk tier, inspect live decoded Protobuf JSON payloads, and surface undocumented firmware keys automatically.</sub>
    </td>
    <td width="50%" valign="top">
      <img src="docs/site/public/images/eskf-vs-baseline-mujoco.png" alt="15-State ESKF vs Kinematic Baseline in MuJoCo 4.0">
      <br>
      <sub><b>15-State ESKF MuJoCo 4.0 Benchmark</b>: Reduces ATE by 2–9× over the kinematic baseline across noisy biased Open-Beni RL rollouts.</sub>
    </td>
  </tr>
</table>

---

## Workspace Layout

| Path | Language | Responsibility |
| --- | --- | --- |
| [`crates/beni-protocol`](crates/beni-protocol) | Rust | Pure protocol core: single-source `spec/topics.yaml` (89 topics, 49 HMS codes), explicit-zero Protobuf, headerless 64-bit joystick, binocular SEI RBSP, BodyProtocol 2.1 types & `LocalizationHost` |
| [`crates/beni-transport`](crates/beni-transport) | Rust | Transport stack: OpenSSL 3 native TLS 1.3 external PSK, `zenoh 1.10` loopback pump, `str0m 0.26` WebRTC with `recvonly` SDP sanitization and wire diagnostics |
| [`crates/beni-aec`](crates/beni-aec) | Rust | Pure-Rust 16 kHz real-time DSP acoustic echo cancellation (delay lock, MDF linear filter, residual suppression & full-duplex barge-in state machine) |
| [`crates/beni-odom`](crates/beni-odom) | Rust | Pluggable wheel-legged odometry crate: default 15-state ESKF (`wheel_eskf`), kinematic baseline (`wheel_kinematic`), and external VIO passthrough (`external`) |
| [`crates/beni-daemon`](crates/beni-daemon) | Rust | Resident daemon, Day-1 hardware `probe`, and M2 wire-level `mock` robot with audio engine, video hub, safety governor, managed ROS 2 bridge, UDS & Axum HTTP/WS |
| [`crates/beni-ros2-bridge`](crates/beni-ros2-bridge) | Rust | Pure-Rust native ROS 2 DDS bridge (36 standard topics; runs either embedded inside `beni-daemon` or standalone CLI) |
| [`packages/protocol-ts`](packages/protocol-ts) | TypeScript | Shared TypeScript protocol registry constants, risk tiers, and BodyProtocol 2.1 contracts |
| [`packages/clawspine-beni`](packages/clawspine-beni) | TypeScript | DeepSeek Harness / ClawSpine v2.1 universal embodied plugin (`insert`-only `cordis.patch.yml`, `UdsBodyClient`, session-scoped `BeniEventBridge`, `BeniVoiceBridge`) |
| [`apps/dashboard`](apps/dashboard) | TypeScript / React | Voice-first companion cockpit, Three.js 3D digital twin, live ROS 2 monitor, and 89-topic Protocol Lab |
| [`web`](web) | HTML / CSS / JS | Dedicated bilingual project showcase website ([soar-lab.org/oh-my-beni](https://www.soar-lab.org/oh-my-beni/)) linking into the documentation site |
| [`docs/site`](docs/site) | VitePress | Bilingual single-source engineering documentation site ([soar-lab.org/oh-my-beni/docs/en/](https://www.soar-lab.org/oh-my-beni/docs/en/)) |

---

## Quickstart

### 1. Prerequisites (macOS arm64 / Linux)

- **Rust** `>= 1.85` (Cargo workspace, Rust edition 2024)
- **Node.js** `>= 22` & `npm`
- **Native Libraries**: OpenSSL 3, `libopus`, `pkg-config`, and `ffmpeg` (for real-time H.265 decoding; gracefully degrades if absent)
  - macOS (Homebrew): `brew install openssl@3 opus pkg-config ffmpeg` (`Makefile` exports `OPENSSL_DIR` and `PKG_CONFIG_PATH` automatically)
  - Ubuntu / Debian: `sudo apt install libssl-dev libopus-dev pkg-config ffmpeg`

### 2. Zero-Hardware Mock Experience (M2 Wire-Level Simulator)

Explore the 3D digital twin, voice loop, 15-state ESKF odometry, ROS 2 DDS bridge, and 89-topic inspector without physical hardware:

```bash
# Install frontend dependencies and build the full stack (Rust + TypeScript + Dashboard)
npm install
make all

# Launch the built-in M2 mock robot + Dashboard (open http://127.0.0.1:8765)
make run-mock

# Optional: enable the embedded ROS 2 DDS bridge on an isolated domain
./target/debug/beni-daemon daemon --mock --ros2 --ros2-domain-id 77 --host 127.0.0.1 --port 8765
```

### 3. Connect to a Real MONDO Beni Robot

1. Enable LAN SDK mode in the Mondo App, copy the pairing JSON, and store it locally in the gitignored path `secrets/beni_pairing.json` (**private keys are shown once—never commit credentials**).
2. Run the non-motion Day-1 hardware probe to validate G1–G7 connectivity, telemetry sniffing, and TTS speaker playback:

```bash
./target/debug/beni-daemon probe \
  --credentials secrets/beni_pairing.json \
  --sniff-secs 10 --test-voice
```

3. Start the resident daemon (add `--dsh` for managed DeepSeek Harness integration and `--ros2` for the native DDS bridge):

```bash
cargo build --release -p beni-daemon
./target/release/beni-daemon daemon \
  --credentials secrets/beni_pairing.json \
  --host 127.0.0.1 --port 8765 --ros2
```

Open `http://127.0.0.1:8765` in your browser (credentials and LAN IP can also be configured directly under **Settings → Robot Connection**).

### 4. Connect from ROS 2 (macOS Conda / Linux Ubuntu)

```bash
# macOS (RoboStack conda activate ros2) or Linux (source /opt/ros/humble/setup.bash)
export RMW_IMPLEMENTATION=rmw_cyclonedds_cpp
export ROS_DOMAIN_ID=0
# On macOS local loopback, bind lo0 explicitly (use wlan0/eth0 across LAN)
export CYCLONEDDS_URI='<CycloneDDS><Domain><General><Interfaces><NetworkInterface name="lo0"/></Interfaces></General></Domain></CycloneDDS>'

ros2 node list --no-daemon
ros2 topic list -t --no-daemon
ros2 topic echo --once --no-daemon /beni/status
```

### 5. Run Full Automated Verification

```bash
TMPDIR=/tmp make verify
```

---

## Verification & Hardware Readiness Status

| Subsystem | Automated / Simulation Status | Physical Hardware Status |
| --- | --- | --- |
| G1–G6 LAN Handshake (TLS 1.3 PSK / Zenoh / WebRTC / 16 Telemetry Streams) | Passing (`beni-transport` + M2 E2E) | **Verified on real Beni** (375–495 ms total, 8–11 ms RTT) |
| G8a Main Camera H.265 Decoding & Live MJPEG Stream | Passing (FFmpeg `mpjpeg` hub) | **Verified on real Beni** (`960×720 @ 60 fps`) |
| G7 Downlink Voice, Layered Realtime Voice & Pure-Rust DSP AEC | Passing (`beni-aec` + `voice_ws_e2e`) | Playback & voice loop active; cross-device AEC edge tuning ongoing |
| 15-State ESKF Wheel-Legged Odometry (`crates/beni-odom`) | Passing (10 MuJoCo 4.0 ground-truth scenarios) | Real-robot encoder sign & tire radius calibration pending field check |
| Pure-Rust ROS 2 DDS Bridge (36 Topics) | Passing (ROS 2 Humble CycloneDDS 14/14 bidirectional) | Real-robot read-only verified; live motion commands & RViz2 image check pending |
| G8b Binocular Stereo Stream (`version=2`) & SEI | Passing (offline RBSP de-emulation tests) | Current beta firmware returns `ret_code=2` for `version=2` |

> **Safety Notice**: Always place Beni on an open floor with a guardian holding the **physical radio controller** (the only true out-of-band E-stop) before issuing motion commands. Keep `secrets/` out of version control.

---

## Project Website & Documentation

Visit the **[OhMyBeni Project Website](https://www.soar-lab.org/oh-my-beni/)** for an interactive overview, or jump straight into the bilingual engineering documentation at **[https://www.soar-lab.org/oh-my-beni/docs/en/](https://www.soar-lab.org/oh-my-beni/docs/en/)**:

- [Day-1 Hardware Bring-Up Runbook (G0–G10)](https://www.soar-lab.org/oh-my-beni/docs/en/guide/quickstart.html)
- [ROS 2 Integration & Usage Guide](https://www.soar-lab.org/oh-my-beni/docs/en/guide/ros2.html)
- [System Architecture & Design](https://www.soar-lab.org/oh-my-beni/docs/en/reference/architecture.html)
- [Hardware Connection & Video Preview Pitfalls (G0–G8)](https://www.soar-lab.org/oh-my-beni/docs/en/reference/connection-pitfalls.html)
- [Wheel-Legged Odometry & Pluggable Localization (15-State ESKF)](https://www.soar-lab.org/oh-my-beni/docs/en/reference/odometry.html)
- [ROS 2 DDS Bridge Architecture & Verification](https://www.soar-lab.org/oh-my-beni/docs/en/reference/ros2-bridge.html)
- [ClawSpine Universal Upgrade RFC](https://www.soar-lab.org/oh-my-beni/docs/en/spec/clawspine-upgrade-rfc.html)
- [ADR Register & Beni Protocol Audit](https://www.soar-lab.org/oh-my-beni/docs/en/spec/adr-and-protocol.html)

---

## Acknowledgments & Third-Party Notices

- The procedural Three.js 3D Beni digital twin rig and 14-LED eye diffuser shader are adapted from [`vinaybothra/beni-3d-web`](https://github.com/vinaybothra/beni-3d-web) (MIT License).
- Wheel-legged link geometry constants follow [`Mondo-Robotics/Open-Beni`](https://github.com/Mondo-Robotics/Open-Beni) (MIT License), and protocol definitions derive from [`Mondo-Robotics/Beni-SDK`](https://github.com/Mondo-Robotics/Beni-SDK).
- Embodied agent integration targets [`NJU-SOARLAB/ClawSpine`](https://github.com/NJU-SOARLAB/ClawSpine) and DeepSeek Harness; documentation tooling uses [`NJU-SOARLAB/soar-devflow`](https://github.com/NJU-SOARLAB/soar-devflow).
- Full notices are listed in [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).

## License

Licensed under the **[GNU Lesser General Public License v3.0 or later (LGPL-3.0-or-later)](LICENSE)** (with incorporated GPLv3 terms in [`COPYING`](COPYING)).
