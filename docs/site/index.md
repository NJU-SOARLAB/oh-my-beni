---
layout: home

hero:
  name: OhMyBeni
  text: MONDO Beni 跨平台 Rust 工程站
  tagline: 面向 MONDO Beni 轮足机器人的原生 Rust 实时底座、全双工 AEC 语音交互、3D 数字孪生驾驶台、DeepSeek Harness / ClawSpine 具身接入与纯 Rust ROS 2 桥接。
  image:
    src: /logo.png
    alt: OhMyBeni Logo
  actions:
    - theme: brand
      text: Day-1 真机 Bring-up
      link: /guide/quickstart
    - theme: alt
      text: 系统架构与设计
      link: /reference/architecture
    - theme: alt
      text: ROS 2 接入指南
      link: /guide/ros2
    - theme: alt
      text: GitHub 开源仓库
      link: https://github.com/NJU-SOARLAB/oh-my-beni

features:
  - title: 跨平台 Rust 协议与守护进程底座
    details: crates/beni-protocol、beni-transport 与 beni-daemon 以原生 Rust 承载 TLS 1.3 外部 PSK、Zenoh 1.10 回环泵、str0m WebRTC H.265/SEI、libopus 48 kHz 语音下行、50 Hz 摇杆混控、TxScheduler 与 L1 儿童安全包络。
  - title: 语音交互第一公民 & 纯 Rust DSP AEC
    details: 内置 crates/beni-aec 跨设备回声消除与全双工实时插话打断、免提唤醒与分层双脑语音，同时以 <10 ms 本地停止词快停守住安全红线。
  - title: 15 维 ESKF 轮足里程计与纯 Rust ROS 2
    details: crates/beni-odom 融合 IMU 与 7 关节编码器并支持热切换外部 VIO；crates/beni-ros2-bridge 零 C++ 依赖直连 36 路标准 ROS 2 DDS 话题。
  - title: 3D 数字孪生驾驶台与 ClawSpine v2.1
    details: apps/dashboard 零 DSH 依赖运行，涵盖 Three.js 3D 机身、姿态 HUD 与 89 主题协议实验室；packages/clawspine-beni 通过 BodyProtocol 2.1 UDS 无缝接入 DeepSeek Harness。
---

<div class="sd-home-section">

<div class="sd-institutions">
  <a href="https://www.soar-lab.org/" target="_blank" rel="noopener">
    <img src="/institutions.png" alt="Nanjing University · SOARLAB@NJU" />
  </a>
</div>

## 全栈系统架构

<div class="sd-arch-showcase">
  <img src="/architecture-zh.png" alt="OhMyBeni 全栈系统架构图" />
</div>

## 现场控制台与实测界面

<div class="sd-shot-grid">
  <div class="sd-shot-card">
    <img src="/shots/dashboard-cockpit-dark.png" alt="OhMyBeni 3D 数字孪生与交互驾驶舱" />
    <p><strong>3D 数字孪生与交互驾驶舱</strong>：实时 Three.js Beni 机身、姿态 HUD、WASD/IJKL 键帽驾驶、14-LED 预设与语音控制台。</p>
  </div>
  <div class="sd-shot-card">
    <img src="/shots/telemetry-handshake-eskf.png" alt="真机 G1-G5 握手管线与 15 维 ESKF 监控" />
    <p><strong>真机握手管线与 15 维 ESKF</strong>：完整呈现 375 ms 实测 G1–G5 建连耗时、运行期定位模块热切换、HMS 健康与 TxScheduler。</p>
  </div>
  <div class="sd-shot-card">
    <img src="/shots/ros2-dds-monitor.png" alt="纯 Rust ROS 2 DDS 桥接实时监控" />
    <p><strong>ROS 2 DDS 桥接实时监控</strong>：零 C++ 依赖桥接 36 路标准话题，实时监测各话题 Hz、主摄压缩图像流与对端节点发现。</p>
  </div>
  <div class="sd-shot-card">
    <img src="/shots/protocol-lab-89-topics.png" alt="89 主题协议实验室与脱敏抓包" />
    <p><strong>89 主题协议实验室</strong>：按 T0–T3 风险等级检索全量 SDK 主题、查看实时 Protobuf 解码载荷与脱敏抓包流。</p>
  </div>
</div>

## 文档导航

<div class="sd-grid">
  <a class="sd-card" href="./guide/quickstart.html">
    <strong>1. Day-1 真机 Bring-up（G0–G10）→</strong>
    <span>配对凭据隔离、TLS 1.3 PSK / Zenoh / WebRTC 建连、说人话硬目标与安全运动逐项验收。</span>
  </a>
  <a class="sd-card" href="./guide/ros2.html">
    <strong>2. ROS 2 接入与使用指南 →</strong>
    <span>3 种桥接启动模式、macOS Conda 与 Ubuntu 局域网互通、常用话题订阅与控制脚本。</span>
  </a>
  <a class="sd-card" href="./reference/architecture.html">
    <strong>3. 系统架构与设计 →</strong>
    <span>单客户端独占、TxScheduler 拥塞治理、儿童 L1 安全包络与两仓库解耦路线图。</span>
  </a>
  <a class="sd-card" href="./reference/connection-pitfalls.html">
    <strong>4. 真机建连与视频预览排坑 →</strong>
    <span>真机联调复现的 7 类核心故障、str0m SDP 清理与 FFmpeg 8.0 H.265 实时解码方案。</span>
  </a>
  <a class="sd-card" href="./reference/odometry.html">
    <strong>5. 轮足里程计（15 维 ESKF）→</strong>
    <span>Open-Beni URDF 运动学、15 维误差状态模型、χ² 打滑门控与 MuJoCo 4.0 真值对比。</span>
  </a>
  <a class="sd-card" href="./spec/adr-and-protocol.html">
    <strong>6. ADR 决策与协议核查 →</strong>
    <span>16 条架构决策记录、音频不对称性分析、85+ 主题线级坑点与 ClawSpine 升级 RFC。</span>
  </a>
</div>

</div>
