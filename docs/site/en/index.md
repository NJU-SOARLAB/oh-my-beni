---
layout: home

hero:
  name: OhMyBeni
  text: Cross-Platform Rust Robotics Stack for MONDO Beni
  tagline: Native Rust real-time daemon, pure-Rust full-duplex DSP AEC voice interaction, 3D digital twin cockpit, DeepSeek Harness / ClawSpine v2.1 embodied agent plugin, and zero-C++ native ROS 2 DDS bridge.
  image:
    src: /logo.png
    alt: OhMyBeni Logo
  actions:
    - theme: brand
      text: Day-1 Hardware Bring-Up
      link: /en/guide/quickstart
    - theme: alt
      text: System Architecture
      link: /en/reference/architecture
    - theme: alt
      text: ROS 2 Integration
      link: /en/guide/ros2
    - theme: alt
      text: GitHub Repository
      link: https://github.com/NJU-SOARLAB/oh-my-beni

features:
  - title: Cross-Platform Rust Protocol & Daemon Core
    details: crates/beni-protocol, beni-transport, and beni-daemon deliver native Rust TLS 1.3 external PSK, Zenoh 1.10 loopback pumping, str0m WebRTC H.265/SEI, 48 kHz libopus audio, 50 Hz joystick mixing, TxScheduler, and an L1 safety envelope.
  - title: Voice-First & Pure-Rust DSP AEC
    details: crates/beni-aec provides cross-device acoustic echo cancellation and full-duplex barge-in alongside hands-free wake, layered realtime voice, and <10 ms local stop-word fast pause.
  - title: 15-State ESKF Odometry & Pure-Rust ROS 2
    details: crates/beni-odom fuses 100 Hz IMU and 7-joint encoders with hot-swappable external VIO; crates/beni-ros2-bridge exposes 36 standard ROS 2 DDS topics with zero C++ ROS 2 host dependencies.
  - title: 3D Digital Twin Cockpit & ClawSpine v2.1
    details: apps/dashboard runs with zero DSH dependencies, pairing a Three.js 3D Beni twin and attitude HUD with an 89-topic Protocol Lab; packages/clawspine-beni bridges DeepSeek Harness over UDS BodyProtocol 2.1.
---

<div class="sd-home-section">

<div class="sd-institutions">
  <a href="https://www.soar-lab.org/" target="_blank" rel="noopener">
    <img src="/institutions.png" alt="Nanjing University · SOARLAB@NJU" />
  </a>
</div>

## Full-Stack System Architecture

<div class="sd-arch-showcase">
  <img src="/architecture-en.png" alt="OhMyBeni Full-Stack System Architecture" />
</div>

## Live Cockpit & Telemetry Screenshots

<div class="sd-shot-grid">
  <div class="sd-shot-card">
    <img src="/shots/dashboard-cockpit-dark.png" alt="OhMyBeni 3D Digital Twin & Interactive Cockpit" />
    <p><strong>3D Digital Twin &amp; Interactive Cockpit</strong>: Live Three.js Beni model, attitude HUD, tactile WASD/IJKL driving, 14-LED presets, and voice console.</p>
  </div>
  <div class="sd-shot-card">
    <img src="/shots/telemetry-handshake-eskf.png" alt="Hardware G1-G5 Handshake Pipeline & 15-State ESKF" />
    <p><strong>Hardware Handshake Pipeline &amp; 15-State ESKF</strong>: Live 375 ms G1–G5 stage breakdown, hot-swappable localization backends, HMS health, and TxScheduler metrics.</p>
  </div>
  <div class="sd-shot-card">
    <img src="/shots/ros2-dds-monitor.png" alt="Pure-Rust ROS 2 DDS Bridge Live Monitor" />
    <p><strong>Live ROS 2 DDS Bridge Monitor</strong>: Zero-C++ bridge across 36 standard topics with live Hz rates, compressed camera feed, and peer node discovery.</p>
  </div>
  <div class="sd-shot-card">
    <img src="/shots/protocol-lab-89-topics.png" alt="89-Topic Protocol Lab & Sanitized Live Sniffer" />
    <p><strong>89-Topic Protocol Lab</strong>: Filter all SDK topics by T0–T3 danger tier, inspect decoded Protobuf JSON payloads, and detect undocumented firmware topics.</p>
  </div>
</div>

## Where to Read Next

<div class="sd-grid">
  <a class="sd-card" href="./guide/quickstart.html">
    <strong>1. Day-1 Hardware Bring-Up (G0–G10) →</strong>
    <span>Safe credential isolation, TLS 1.3 PSK / Zenoh / WebRTC handshake, speaker TTS milestone, and gated motion bring-up.</span>
  </a>
  <a class="sd-card" href="./guide/ros2.html">
    <strong>2. ROS 2 Integration &amp; Usage Guide →</strong>
    <span>Three bridge launch modes, macOS Conda and Ubuntu LAN discovery, and ready-to-run rclpy/CLI examples.</span>
  </a>
  <a class="sd-card" href="./reference/architecture.html">
    <strong>3. System Architecture &amp; Design →</strong>
    <span>Single-client authority, TxScheduler congestion shedding, L1 child safety envelope, and two-repo roadmap.</span>
  </a>
  <a class="sd-card" href="./reference/connection-pitfalls.html">
    <strong>4. Hardware Connection &amp; Video Pitfalls →</strong>
    <span>Seven field-reproduced G0–G8 pitfalls, str0m SDP Offer sanitization, and FFmpeg 8.0 H.265 decoding.</span>
  </a>
  <a class="sd-card" href="./reference/odometry.html">
    <strong>5. Wheel-Legged Odometry (15-State ESKF) →</strong>
    <span>Open-Beni URDF kinematics, 15-state error model, χ² slip gating, and MuJoCo 4.0 ground-truth benchmarks.</span>
  </a>
  <a class="sd-card" href="./spec/adr-and-protocol.html">
    <strong>6. ADR Register &amp; Protocol Audit →</strong>
    <span>Sixteen architectural decisions, audio asymmetry analysis, wire-level pitfalls, and the ClawSpine Upgrade RFC.</span>
  </a>
</div>

</div>
