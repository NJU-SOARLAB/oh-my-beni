---
layout: home

hero:
  name: OhMyBeni
  text: Open-Source Docs for Mondo Beni
  tagline: Download the ready-to-run macOS App (v0.1.1) or build natively for iPhone, iPad, macOS, and Android—one cross-platform Rust core unifying live camera HUD, 3D cockpit, full-duplex voice agents, and native ROS 2.
  image:
    src: /logo.png
    alt: OhMyBeni Logo
  actions:
    - theme: brand
      text: Download macOS App (v0.1.1)
      link: https://github.com/NJU-SOARLAB/oh-my-beni/releases/latest
    - theme: alt
      text: Build Yourself (iOS / iPadOS / macOS / Android)
      link: /en/guide/apps
    - theme: alt
      text: Day-1 Hardware Bring-Up
      link: /en/guide/quickstart
    - theme: alt
      text: GitHub Repository
      link: https://github.com/NJU-SOARLAB/oh-my-beni

features:
  - title: Prebuilt Mac App & Multi-Platform Builds
    details: Apple Silicon macOS ships as a self-contained v0.1.1 DMG bundling Rust daemon, ROS 2, DSH 0.2.2-rc.5, and onboarding; iPhone/iPad and macOS have one-command scripts, and Android builds via a ready-to-copy Agent prompt.
  - title: One Rust Daemon, Many Clients
    details: beni-daemon owns Beni's sole LAN SDK slot and handles TLS 1.3 PSK, Zenoh, WebRTC H.265, 50 Hz driving, and safety guards so your apps, agent, and ROS 2 nodes work together.
  - title: Full-Duplex Voice, Offline KWS & Fast Stop
    details: Combines 48 kHz Opus playback, pure-Rust echo cancellation (crates/beni-aec), and Sherpa-ONNX offline wake words (crates/beni-kws) with barge-in and a sub-10 ms local stop-word brake.
  - title: Slip-Resilient ESKF & Native ROS 2
    details: crates/beni-odom fuses 100 Hz IMU and 7 joint encoders with hot-swappable VIO; crates/beni-ros2-bridge exposes 36 standard ROS 2 DDS topics without installing C++ ROS 2.
---

<script setup>
import { withBase } from 'vitepress'
const siteRoot = withBase('/').replace(/docs\/$/, '')
const demoVideo = `${siteRoot}assets/oh-my-beni-demo-en.mp4`
const demoPoster = `${siteRoot}assets/oh-my-beni-demo-en-poster.jpg`
const demoVideoZh = `${siteRoot}assets/oh-my-beni-demo-zh.mp4`
</script>

<div class="sd-home-section">

<div class="sd-institutions">
  <a href="https://www.soar-lab.org/" target="_blank" rel="noopener">
    <img src="/institutions.png" alt="Nanjing University · SOARLAB@NJU" />
  </a>
</div>

## Real-Lab Dual-View Demo

<div class="sd-video-showcase">
  <div class="sd-video-frame">
    <video controls playsinline preload="metadata" :poster="demoPoster" aria-label="OhMyBeni: Giving DeepSeek a Wheel-Legged Body — Real-Lab Dual-View Demo (English Edition)">
      <source :src="demoVideo" type="video/mp4" />
    </video>
  </div>
  <div class="sd-video-meta">
    <span>3:18 · OhMyBeni: Giving DeepSeek a Wheel-Legged Body (SOARLAB, SIST, NJU) · Running OhMyBeni v0.1.1, DeepSeek Harness 0.2.2-rc.5 × DeepSeek-V4.1-Flash-1017, and Qwen Audio, with emergent VLN &amp; 4 real failure cases.</span>
    <span class="sd-video-links">
      <a :href="demoVideoZh" target="_blank" rel="noopener">Chinese MP4 ↗</a>
      <a :href="demoVideo" target="_blank" rel="noopener">Open MP4 ↗</a>
    </span>
  </div>
</div>

## System Architecture

<div class="sd-arch-showcase">
  <img src="/architecture-en.png" alt="OhMyBeni System Architecture" />
</div>

## Live Cockpit & Telemetry Screenshots

<div class="sd-shot-grid">
  <div class="sd-shot-card">
    <img src="/shots/onboarding-welcome.png" alt="OhMyBeni 7-page first-launch onboarding wizard with live 3D Beni animation" />
    <p><strong>7-Page First-Launch Wizard</strong>: Live animated 3D Beni scenes guiding Mondo SDK pairing, one-key base model &amp; voice setup (Bailian Token Plan recommended), and wake-word recording.</p>
  </div>
  <div class="sd-shot-card">
    <img src="/shots/dsh-agent-cockpit.png" alt="DeepSeek Harness Agent Console with Vision Tool Calls" />
    <p><strong>macOS / Desktop Agent Console</strong>: Live <code>beni_stand_sit</code> &amp; <code>beni_look</code> image-attachment tool calls paired with the camera HUD and 3D twin (simulation preview shown for privacy).</p>
  </div>
  <div class="sd-shot-card">
    <img src="/shots/dsh-ipad-cockpit.png" alt="iPadOS Unified Dual-Stick Cockpit with Embedded DSH" />
    <p><strong>Universal iPhone / iPad Native Cockpit</strong>: Unobstructed camera view, side Agent console, and full-width dual-stick deck with embedded DSH 0.2.2-rc.5 and one-tap fullscreen HUD.</p>
  </div>
  <div class="sd-shot-card">
    <img src="/shots/dashboard-video-hud.png" alt="Main Camera View with Attitude HUD and Mini 3D Twin" />
    <p><strong>Main Camera + Attitude HUD</strong>: Artificial horizon, pitch/roll/yaw, obstacle clearance, keyboard deck, and mini 3D twin (scenic campus demo feed shown for privacy).</p>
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
  <a class="sd-card" href="./guide/apps.html">
    <strong>1. Install &amp; Build Apps (v0.1.1) →</strong>
    <span>Download the out-of-the-box macOS Release, build iPhone / iPad / macOS apps via proven scripts, or copy the prompt for your Coding Agent to build Android.</span>
  </a>
  <a class="sd-card" href="./guide/quickstart.html">
    <strong>2. Day-1 Bring-Up &amp; App Onboarding →</strong>
    <span>Walk through the 7-page wizard, isolate pairing credentials, verify handshake and speaker TTS, then step up through video and safe slow-speed driving.</span>
  </a>
  <a class="sd-card" href="./guide/ros2.html">
    <strong>3. ROS 2 Integration &amp; Usage Guide →</strong>
    <span>Three bridge launch modes, macOS Conda and Ubuntu LAN discovery, and ready-to-run rclpy and CLI examples.</span>
  </a>
  <a class="sd-card" href="./reference/architecture.html">
    <strong>4. System Architecture &amp; Design →</strong>
    <span>Single-client authority, mobile FFI, congestion shedding, safety guards, and how OhMyBeni pairs with ClawSpine.</span>
  </a>
  <a class="sd-card" href="./reference/connection-pitfalls.html">
    <strong>5. Hardware Connection &amp; Video Pitfalls →</strong>
    <span>Seven field-reproduced G0–G8 pitfalls, WebRTC SDP cleanup, and H.265 decoding.</span>
  </a>
  <a class="sd-card" href="./reference/odometry.html">
    <strong>6. Wheel-Legged Odometry (15-State ESKF) →</strong>
    <span>Open-Beni kinematics, 15-state error model, chi-square slip gating, and MuJoCo 4.0 benchmarks.</span>
  </a>
</div>

## Citation

If OhMyBeni helps your research, demos, or robotics projects, please cite the open-source repository (also available via GitHub's [`CITATION.cff`](https://github.com/NJU-SOARLAB/oh-my-beni/blob/main/CITATION.cff)):

```bibtex
@misc{xu2026ohmybeni,
  author       = {Xu, Hao},
  title        = {{OhMyBeni}: Open-Source Cross-Platform {Rust} Stack and Native Apps for Wheel-Legged Robots},
  year         = {2026},
  howpublished = {\url{https://github.com/NJU-SOARLAB/oh-my-beni}},
  note         = {Project homepage: \url{https://www.soar-lab.org/oh-my-beni/}}
}
```

<p class="sd-citation-note"><strong>Plain text:</strong> Hao Xu, "OhMyBeni: Open-Source Cross-Platform Rust Stack and Native Apps for Wheel-Legged Robots," GitHub repository, 2026. <a href="https://github.com/NJU-SOARLAB/oh-my-beni" target="_blank" rel="noopener">https://github.com/NJU-SOARLAB/oh-my-beni</a></p>

</div>
