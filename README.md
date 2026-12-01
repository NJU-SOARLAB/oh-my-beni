<p align="center">
  <img src="docs/site/public/logo.png" width="116" alt="OhMyBeni Logo">
</p>

<h1 align="center">OhMyBeni</h1>
<h3 align="center">Open-Source Cross-Platform Rust Stack for the MONDO Beni Wheel-Legged Robot</h3>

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
  <a href="https://github.com/NJU-SOARLAB/claw-spine"><img src="https://img.shields.io/badge/ClawSpine-v0.2.0%20(DSH%200.2.2--rc.5)-6d28d9?style=flat-square" alt="ClawSpine v0.2.0"></a>
  <a href="https://github.com/NJU-SOARLAB/oh-my-beni/actions/workflows/ci.yml"><img src="https://github.com/NJU-SOARLAB/oh-my-beni/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
</p>

<p align="center">
  <b>English</b> &nbsp;·&nbsp;
  <a href="README.zh.md">简体中文</a> &nbsp;·&nbsp;
  <a href="https://www.soar-lab.org/oh-my-beni/">Project Website</a> &nbsp;·&nbsp;
  <a href="https://www.soar-lab.org/oh-my-beni/docs/en/">Documentation</a> &nbsp;·&nbsp;
  <a href="https://www.soar-lab.org/oh-my-beni/docs/en/guide/quickstart.html">Hardware Bring-Up</a> &nbsp;·&nbsp;
  <a href="https://www.soar-lab.org/oh-my-beni/docs/en/guide/ros2.html">ROS 2 Guide</a>
</p>

---

**OhMyBeni** (`oh-my-beni`) is an open-source macOS and Linux toolkit for the **MONDO Beni** wheel-legged robot, built by **SOARLAB at Nanjing University**.

Beni's stock firmware only allows one LAN SDK client at a time. OhMyBeni puts a single Rust background service (`beni-daemon`) in charge of the robot connection—handling TLS 1.3 PSK auth, Zenoh, WebRTC H.265 video, audio, odometry, and safety limits—so you can run a **3D web cockpit**, a **DeepSeek Harness / ClawSpine voice agent**, and **standard ROS 2 tools** side by side without fighting over the robot socket.

<p align="center">
  <img src="docs/site/public/architecture-en.png" width="940" alt="OhMyBeni System Architecture">
</p>

---

## What It Does

- **One robot connection, many tools at once**: `beni-daemon` owns Beni's sole LAN SDK slot (`TCP/UDP 1024`) and keeps safety/pause state in one place. Your browser cockpit, AI agent, and ROS 2 nodes all talk to the local daemon simultaneously.
- **Native Rust protocol, video, and 50 Hz control**: Works cleanly on macOS arm64 and Linux. Covers all **89 SDK topics** and 49 HMS fault codes from a single `spec/topics.yaml`, decodes the `960×720 @ 60 fps` H.265 main camera into a live MJPEG feed, and schedules 50 Hz driving, 14-LED animations, and audio without stalling the link.
- **Full-duplex voice with fast stop**: Includes 48 kHz Opus speaker playback, a pure-Rust acoustic echo canceller (`crates/beni-aec`) for barge-in, hands-free wake words, dual-brain voice integration (Qwen Omni / DeepSeek), and a `< 10 ms` local stop-word brake.
- **Wheel-legged odometry that resists slip**: `crates/beni-odom` fuses 100 Hz IMU data with 50 Hz joint encoders in a 15-state ESKF using `Open-Beni` geometry, rejects wheel slip with a chi-square gate, and lets you hot-swap in external VIO/SLAM at runtime.
- **ROS 2 without installing C++ ROS 2**: `crates/beni-ros2-bridge` speaks native RTPS/DDS in pure Rust across **36 standard topics** (17 publish, 19 subscribe), tested bidirectionally with ROS 2 Humble (`rmw_cyclonedds_cpp`, `rclpy`, `ros2cli`) and ready for RViz2 and Nav2.
- **Browser cockpit and protocol debugger**: `apps/dashboard` runs straight off `beni-daemon` (no DeepSeek Harness required) with a live camera + attitude HUD, a Three.js 3D digital twin, WASD/IJKL driving, 14-LED presets, handshake timing, a ROS 2 traffic monitor, and an 89-topic Protobuf inspector.
- **Practical safety guards**: Separates `debug`, `guardian`, `agent`, and `child-surface` roles with per-role tokens, enforces companion speed caps and a 200 ms deadman stop, and ensures anyone can trigger pause while **voice commands can never clear an active pause**.

---

## Live Screenshots

<table>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/dashboard-video-hud.png" alt="Live Main Camera View with Attitude HUD and Mini 3D Twin">
      <br>
      <sub><b>Main Camera + Attitude HUD</b>: Artificial horizon, pitch/roll/yaw readout, obstacle clearance, keyboard overlay, driving deck, and mini 3D twin (scenic campus demo feed shown for privacy).</sub>
    </td>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/dashboard-cockpit-dark.png" alt="OhMyBeni 3D Digital Twin & Voice Cockpit">
      <br>
      <sub><b>3D Digital Twin &amp; Voice Cockpit</b>: Live Three.js Beni model driven by joint telemetry, 14-LED &amp; gesture triggers, and voice console (supports both dark and light themes).</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/telemetry-handshake-eskf.png" alt="Hardware G1-G5 Handshake, 15-State ESKF & HMS Monitor">
      <br>
      <sub><b>Handshake Diagnostics &amp; 15-State ESKF</b>: Real-robot 375 ms G1–G5 stage timing, runtime-swappable odometry backend, HMS fault monitor, and scheduler status.</sub>
    </td>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/ros2-dds-monitor.png" alt="Pure-Rust ROS 2 DDS Bridge Live Monitor">
      <br>
      <sub><b>ROS 2 DDS Live Monitor</b>: Real-time topic rates, TX/RX counters, compressed camera feed, and external ROS 2 peer discovery.</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/protocol-lab-89-topics.png" alt="89-Topic Protocol Lab & Sanitized Live Sniffer">
      <br>
      <sub><b>89-Topic Protocol Lab</b>: Filter SDK topics by T0–T3 risk level, inspect decoded Protobuf JSON payloads, and surface undocumented firmware keys.</sub>
    </td>
    <td width="50%" valign="top">
      <img src="docs/site/public/images/eskf-vs-baseline-mujoco.png" alt="15-State ESKF vs Kinematic Baseline in MuJoCo 4.0">
      <br>
      <sub><b>ESKF MuJoCo 4.0 Benchmark</b>: Cuts trajectory error (ATE) by 2–9× over kinematic dead-reckoning across noisy Open-Beni rollouts.</sub>
    </td>
  </tr>
</table>

---

## Repository Layout & Pinned Submodules

| Path | Language | What's Inside |
| --- | --- | --- |
| [`crates/beni-protocol`](crates/beni-protocol) | Rust | Single-source `spec/topics.yaml` (89 topics, 49 HMS codes), explicit-zero Protobuf, 64-bit joystick framing, binocular SEI parser, BodyProtocol 2.1 types |
| [`crates/beni-transport`](crates/beni-transport) | Rust | OpenSSL 3 TLS 1.3 external PSK, `zenoh 1.10` loopback pump, `str0m 0.26` WebRTC with `recvonly` SDP cleanup |
| [`crates/beni-aec`](crates/beni-aec) | Rust | Pure-Rust 16 kHz DSP acoustic echo cancellation and full-duplex barge-in detector |
| [`crates/beni-odom`](crates/beni-odom) | Rust | Pluggable wheel-legged odometry (`wheel_eskf` 15-state ESKF, `wheel_kinematic`, and `external` VIO passthrough) |
| [`crates/beni-daemon`](crates/beni-daemon) | Rust | Resident daemon, Day-1 hardware `probe`, wire-level `mock` robot, audio/video hubs, safety limits, managed ROS 2 bridge, UDS & Axum HTTP/WS API |
| [`crates/beni-ros2-bridge`](crates/beni-ros2-bridge) | Rust | Pure-Rust native ROS 2 DDS bridge (36 standard topics; runs embedded in `beni-daemon` or standalone) |
| [`packages/protocol-ts`](packages/protocol-ts) | TypeScript | Shared TypeScript protocol constants, risk tiers, and BodyProtocol 2.1 contracts |
| [`packages/clawspine-beni`](packages/clawspine-beni) | TypeScript | DeepSeek Harness / ClawSpine v2.1 embodied agent plugin (`insert`-only `cordis.patch.yml`, `UdsBodyClient`, `BeniEventBridge`, `BeniVoiceBridge`) |
| [`apps/dashboard`](apps/dashboard) | TypeScript / React | 3D cockpit, camera + attitude HUD, live ROS 2 monitor, and 89-topic Protocol Lab |
| [`web`](web) | HTML / CSS / JS | Dedicated bilingual project website ([soar-lab.org/oh-my-beni](https://www.soar-lab.org/oh-my-beni/)) |
| [`docs/site`](docs/site) | VitePress | Bilingual documentation site ([soar-lab.org/oh-my-beni/docs/en/](https://www.soar-lab.org/oh-my-beni/docs/en/)) |
| [`third_party/ClawSpine`](third_party/ClawSpine) | Git Submodule | Public [`NJU-SOARLAB/claw-spine`](https://github.com/NJU-SOARLAB/claw-spine) pinned to verified **`v0.2.0`** (`DSH 0.2.2-rc.5` ABI) |
| [`third_party/Beni-SDK`](third_party/Beni-SDK) | Git Submodule | Upstream [`Mondo-Robotics/Beni-SDK`](https://github.com/Mondo-Robotics/Beni-SDK) protocol docs used by `scripts/extract_topics.py` |

---

## Quickstart

### 1. Clone with Matched Submodules

```bash
git clone --recurse-submodules https://github.com/NJU-SOARLAB/oh-my-beni.git
cd oh-my-beni

# If you already cloned without --recurse-submodules:
make submodules
make check-submodules
```

### 2. Prerequisites (macOS arm64 / Linux)

- **Rust** `>= 1.85` (Edition 2024) and **Node.js** `>= 22`
- **System libraries**: OpenSSL 3, `libopus`, `pkg-config`, and `ffmpeg` (used for H.265 decoding; gracefully skipped if missing)
  - macOS: `brew install openssl@3 opus pkg-config ffmpeg` (`Makefile` exports `OPENSSL_DIR` and `PKG_CONFIG_PATH` automatically)
  - Ubuntu / Debian: `sudo apt install libssl-dev libopus-dev pkg-config ffmpeg`

### 3. Try Everything Without Hardware (Built-in Simulator)

Run the wire-level M2 mock robot to explore the 3D cockpit, voice console, ESKF odometry, ROS 2 bridge, and 89-topic inspector right on your laptop:

```bash
npm install
make all
make run-mock
# Open http://127.0.0.1:8765

# Or enable the built-in ROS 2 DDS bridge on an isolated domain:
./target/debug/beni-daemon daemon --mock --ros2 --ros2-domain-id 77 --host 127.0.0.1 --port 8765
```

### 4. Connect to a Real MONDO Beni

1. Turn on LAN SDK mode in the Mondo App, export the pairing JSON, and save it to the gitignored path `secrets/beni_pairing.json` (**private keys are shown once—never commit them**).
2. Run the non-motion hardware probe first to verify handshake, telemetry, and speaker TTS:

```bash
./target/debug/beni-daemon probe \
  --credentials secrets/beni_pairing.json \
  --sniff-secs 10 --test-voice
```

3. Start the daemon (add `--dsh` to launch managed DeepSeek Harness `0.2.2-rc.5` and `--ros2` for the native DDS bridge):

```bash
cargo build --release -p beni-daemon
./target/release/beni-daemon daemon \
  --credentials secrets/beni_pairing.json \
  --host 127.0.0.1 --port 8765 --ros2
```

Open `http://127.0.0.1:8765` (you can also paste credentials and LAN IP directly under **Settings → Robot Connection**).

### 5. Observe from ROS 2

```bash
export RMW_IMPLEMENTATION=rmw_cyclonedds_cpp
export ROS_DOMAIN_ID=0
# On macOS loopback, bind lo0 explicitly (use wlan0/eth0 across LAN)
export CYCLONEDDS_URI='<CycloneDDS><Domain><General><Interfaces><NetworkInterface name="lo0"/></Interfaces></General></Domain></CycloneDDS>'

ros2 node list --no-daemon
ros2 topic list -t --no-daemon
ros2 topic echo --once --no-daemon /beni/status
```

### 6. Run Tests

```bash
TMPDIR=/tmp make verify
```

---

## Hardware Verification Status

| Area | Automated / Sim | Real MONDO Beni Hardware |
| --- | --- | --- |
| G1–G6 LAN Handshake (TLS 1.3 PSK / Zenoh / WebRTC / Telemetry) | Passing | **Verified** (375–495 ms total, 8–11 ms RTT) |
| G8a Main Camera H.265 Decode & Live MJPEG | Passing | **Verified** (`960×720 @ 60 fps`) |
| G7 Speaker TTS, Dual-Brain Voice & Pure-Rust AEC | Passing | Voice loop live; cross-device AEC edge tuning ongoing |
| 15-State ESKF Odometry (`crates/beni-odom`) | Passing (10 MuJoCo 4.0 scenes) | Field encoder sign & tire radius calibration pending |
| Pure-Rust ROS 2 DDS Bridge (36 Topics) | Passing (ROS 2 Humble 14/14 bidirectional) | Real-robot read-only verified; live motion & RViz2 check pending |
| G8b Binocular Stereo (`version=2`) & SEI | Passing (offline RBSP tests) | Current beta firmware returns `ret_code=2` for `version=2` |

> **Safety reminder**: Before driving on real hardware, put Beni on an open floor and keep the **physical radio controller** in hand—it is the only true out-of-band E-stop. Never commit files under `secrets/`.

---

## Website & Documentation

Browse the **[OhMyBeni Project Website](https://www.soar-lab.org/oh-my-beni/)** for an overview, or go straight to the full documentation at **[https://www.soar-lab.org/oh-my-beni/docs/en/](https://www.soar-lab.org/oh-my-beni/docs/en/)**:

- [Day-1 Hardware Bring-Up Runbook (G0–G10)](https://www.soar-lab.org/oh-my-beni/docs/en/guide/quickstart.html)
- [ROS 2 Integration & Usage Guide](https://www.soar-lab.org/oh-my-beni/docs/en/guide/ros2.html)
- [System Architecture & Design](https://www.soar-lab.org/oh-my-beni/docs/en/reference/architecture.html)
- [Hardware Connection & Video Preview Pitfalls (G0–G8)](https://www.soar-lab.org/oh-my-beni/docs/en/reference/connection-pitfalls.html)
- [Wheel-Legged Odometry & 15-State ESKF](https://www.soar-lab.org/oh-my-beni/docs/en/reference/odometry.html)
- [ROS 2 DDS Bridge Architecture & Verification](https://www.soar-lab.org/oh-my-beni/docs/en/reference/ros2-bridge.html)
- [ClawSpine Universal Upgrade RFC](https://www.soar-lab.org/oh-my-beni/docs/en/spec/clawspine-upgrade-rfc.html)
- [ADR Register & Beni Protocol Audit](https://www.soar-lab.org/oh-my-beni/docs/en/spec/adr-and-protocol.html)

---

## Acknowledgments & License

- 3D Beni digital twin geometry and 14-LED diffuser shader are adapted from [`vinaybothra/beni-3d-web`](https://github.com/vinaybothra/beni-3d-web) (MIT).
- Link geometry constants follow [`Mondo-Robotics/Open-Beni`](https://github.com/Mondo-Robotics/Open-Beni) (MIT); wire definitions derive from [`Mondo-Robotics/Beni-SDK`](https://github.com/Mondo-Robotics/Beni-SDK).
- Embodied agent integration pairs with [`NJU-SOARLAB/claw-spine`](https://github.com/NJU-SOARLAB/claw-spine) (`v0.2.0`, LGPL-3.0) and DeepSeek Harness `0.2.2-rc.5`; docs workflow uses [`NJU-SOARLAB/soar-devflow`](https://github.com/NJU-SOARLAB/soar-devflow). See [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
- Licensed under **[GNU LGPL-3.0-or-later](LICENSE)** (with incorporated GPLv3 terms in [`COPYING`](COPYING)).
