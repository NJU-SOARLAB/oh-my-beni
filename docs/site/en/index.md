---
layout: home

hero:
  name: OhMyBeni
  text: Open-Source Docs for Mondo Beni
  tagline: One cross-platform Rust daemon that lets you drive Mondo Beni with a live camera HUD, 3D digital twin, full-duplex voice agents, and native ROS 2 on macOS and Linux.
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
  - title: One Rust Daemon, Many Clients
    details: beni-daemon owns Beni's sole LAN SDK slot and handles TLS 1.3 PSK, Zenoh, WebRTC H.265, 50 Hz driving, and safety guards so your browser, agent, and ROS 2 nodes work together.
  - title: Full-Duplex Voice & Fast Stop
    details: Combines 48 kHz Opus playback with pure-Rust echo cancellation (crates/beni-aec), hands-free wake words, barge-in, and a sub-10 ms local stop-word brake.
  - title: Slip-Resilient ESKF & Native ROS 2
    details: crates/beni-odom fuses 100 Hz IMU and 7 joint encoders with hot-swappable VIO; crates/beni-ros2-bridge exposes 36 standard ROS 2 DDS topics without installing C++ ROS 2.
  - title: Camera HUD Cockpit & ClawSpine v0.2.0
    details: apps/dashboard runs without DSH and pairs a live camera HUD, 3D twin, and 89-topic inspector; ships pinned to NJU-SOARLAB/ClawSpine v0.2.0 (DSH 0.2.2-rc.5).
---

<div class="sd-home-section">

<div class="sd-institutions">
  <a href="https://www.soar-lab.org/" target="_blank" rel="noopener">
    <img src="/institutions.png" alt="Nanjing University · SOARLAB@NJU" />
  </a>
</div>

## System Architecture

<div class="sd-arch-showcase">
  <img src="/architecture-en.png" alt="OhMyBeni System Architecture" />
</div>

## Live Cockpit & Telemetry Screenshots

<div class="sd-shot-grid">
  <div class="sd-shot-card">
    <img src="/shots/dsh-agent-cockpit.png" alt="DeepSeek Harness Agent Console with Vision Tool Calls" />
    <p><strong>DeepSeek Harness Agent Console</strong>: Live <code>beni_stand_sit</code> &amp; <code>beni_look</code> image-attachment tool calls paired with the camera HUD and 3D twin (simulation preview shown for privacy).</p>
  </div>
  <div class="sd-shot-card">
    <img src="/shots/dsh-ipad-cockpit.png" alt="iPadOS Unified Dual-Stick Cockpit with Embedded DSH" />
    <p><strong>iPadOS Embedded DSH Cockpit</strong>: Unobstructed camera view, side Agent console, and full-width dual-stick deck with embedded DSH 0.2.2-rc.5 and one-tap fullscreen HUD.</p>
  </div>
  <div class="sd-shot-card">
    <img src="/shots/dashboard-video-hud.png" alt="Main Camera View with Attitude HUD and Mini 3D Twin" />
    <p><strong>Main Camera + Attitude HUD</strong>: Artificial horizon, pitch/roll/yaw, obstacle clearance, keyboard deck, and mini 3D twin (scenic campus demo feed shown for privacy).</p>
  </div>
  <div class="sd-shot-card">
    <img src="/shots/dashboard-cockpit-dark.png" alt="OhMyBeni 3D Digital Twin & Voice Cockpit" />
    <p><strong>3D Digital Twin &amp; Voice Cockpit</strong>: Live Three.js Beni model driven by joint telemetry, 14-LED presets, companion gestures, and voice console.</p>
  </div>
  <div class="sd-shot-card">
    <img src="/shots/telemetry-handshake-eskf.png" alt="Hardware G1-G5 Handshake Pipeline & 15-State ESKF" />
    <p><strong>Handshake Diagnostics &amp; 15-State ESKF</strong>: Live 375 ms G1–G5 stage breakdown, hot-swappable localization backends, HMS health, and TxScheduler metrics.</p>
  </div>
  <div class="sd-shot-card">
    <img src="/shots/ros2-dds-monitor.png" alt="Pure-Rust ROS 2 DDS Bridge Live Monitor" />
    <p><strong>Live ROS 2 DDS Bridge Monitor</strong>: Zero-C++ bridge across 36 standard topics with live Hz rates, compressed camera feed, and peer node discovery.</p>
  </div>
</div>

## Where to Read Next

<div class="sd-grid">
  <a class="sd-card" href="./guide/quickstart.html">
    <strong>1. Day-1 Hardware Bring-Up (G0–G10) →</strong>
    <span>Isolate pairing credentials, verify handshake and speaker TTS, then step up through video and safe slow-speed driving.</span>
  </a>
  <a class="sd-card" href="./guide/ros2.html">
    <strong>2. ROS 2 Integration &amp; Usage Guide →</strong>
    <span>Three bridge launch modes, macOS Conda and Ubuntu LAN discovery, and ready-to-run rclpy and CLI examples.</span>
  </a>
  <a class="sd-card" href="./reference/architecture.html">
    <strong>3. System Architecture &amp; Design →</strong>
    <span>Single-client authority, congestion shedding, safety guards, and how OhMyBeni pairs with ClawSpine.</span>
  </a>
  <a class="sd-card" href="./reference/connection-pitfalls.html">
    <strong>4. Hardware Connection &amp; Video Pitfalls →</strong>
    <span>Seven field-reproduced G0–G8 pitfalls, WebRTC SDP cleanup, and FFmpeg 8.0 H.265 decoding.</span>
  </a>
  <a class="sd-card" href="./reference/odometry.html">
    <strong>5. Wheel-Legged Odometry (15-State ESKF) →</strong>
    <span>Open-Beni kinematics, 15-state error model, chi-square slip gating, and MuJoCo 4.0 benchmarks.</span>
  </a>
  <a class="sd-card" href="./spec/adr-and-protocol.html">
    <strong>6. ADR Register &amp; Protocol Audit →</strong>
    <span>Sixteen engineering decisions, audio asymmetry, wire-level pitfalls, and the ClawSpine Upgrade RFC.</span>
  </a>
</div>

</div>
