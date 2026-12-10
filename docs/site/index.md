---
layout: home

hero:
  name: OhMyBeni
  text: Mondo Beni 开源开发文档
  tagline: 下载开箱即用的 macOS 预编译 App（v0.1.1），或按平台自行编译 iPhone / iPad / macOS / Android 应用——一套跨平台 Rust 底座同时接通实景 HUD、3D 驾驶舱、全双工语音智能体与原生 ROS 2。
  image:
    src: /logo.png
    alt: OhMyBeni Logo
  actions:
    - theme: brand
      text: 下载 macOS App (v0.1.1)
      link: https://github.com/NJU-SOARLAB/oh-my-beni/releases/latest
    - theme: alt
      text: 自行编译（iPhone / iPad / macOS / Android）
      link: /guide/apps
    - theme: alt
      text: Day-1 真机上手
      link: /guide/quickstart
    - theme: alt
      text: GitHub 开源仓库
      link: https://github.com/NJU-SOARLAB/oh-my-beni

features:
  - title: 预编译 Mac App & 多端原生构建
    details: macOS Apple Silicon 提供开箱即用的 v0.1.1 预编译 DMG，内置 Rust 守护进程、ROS 2、DSH 0.2.2-rc.5 与首次启动引导；iPhone/iPad 与 macOS 均有现成编译脚本，Android 可直接把提示词发给 Coding Agent 编译。
  - title: 一个 Rust 后台，多端同时在线
    details: beni-daemon 独占机器人的局域网端口，统一管好 TLS 1.3 PSK、Zenoh、WebRTC H.265、50 Hz 摇杆和安全保护，App 驾驶舱、AI 智能体和 ROS 2 不再互抢连接。
  - title: 全双工语音、离线唤醒与快停打断
    details: 内置 48 kHz Opus 播报、纯 Rust 回声消除（crates/beni-aec）与 Sherpa-ONNX 离线关键词唤醒（crates/beni-kws），支持免提唤醒、实时插话，以及 10 ms 内触发的本地停止词快停。
  - title: 抗打滑 ESKF 里程计与纯 Rust ROS 2
    details: crates/beni-odom 融合 IMU 和 7 个关节编码器，支持热切外部 VIO；crates/beni-ros2-bridge 不用安装 C++ ROS 2 就能收发 36 路标准 DDS 话题。
---

<script setup>
import { withBase } from 'vitepress'
const siteRoot = withBase('/').replace(/docs\/$/, '')
const demoVideo = `${siteRoot}assets/oh-my-beni-demo-zh.mp4`
const demoPoster = `${siteRoot}assets/oh-my-beni-demo-zh-poster.jpg`
const demoVideoEn = `${siteRoot}assets/oh-my-beni-demo-en.mp4`
</script>

<div class="sd-home-section">

<div class="sd-institutions">
  <a href="https://www.soar-lab.org/" target="_blank" rel="noopener">
    <img src="/institutions.png" alt="Nanjing University · SOARLAB@NJU" />
  </a>
</div>

## 真实实验室双视角实测

<div class="sd-video-showcase">
  <div class="sd-video-frame">
    <video controls playsinline preload="metadata" :poster="demoPoster" aria-label="OhMyBeni：给大肥鱼一个轮足身体 — 真实实验室双视角实测视频（中文版）">
      <source :src="demoVideo" type="video/mp4" />
    </video>
  </div>
  <div class="sd-video-meta">
    <span>3:18 · OhMyBeni：给大肥鱼一个轮足身体（南京大学智科院 SOARLAB）· 基于 OhMyBeni v0.1.1、DeepSeek Harness 0.2.2-rc.5 × DeepSeek-V4.1-Flash-1017 与千问语音，含原生涌现 VLN 与 4 个真实 Failure Case。</span>
    <span class="sd-video-links">
      <a :href="demoVideoEn" target="_blank" rel="noopener">英文版 MP4 ↗</a>
      <a :href="demoVideo" target="_blank" rel="noopener">新标签页打开 ↗</a>
    </span>
  </div>
</div>

## 系统架构

<div class="sd-arch-showcase">
  <img src="/architecture-zh.png" alt="OhMyBeni 系统架构图" />
</div>

## 控制台与实测界面

<div class="sd-shot-grid">
  <div class="sd-shot-card">
    <img src="/shots/onboarding-welcome.png" alt="OhMyBeni 首次启动 7 页新手引导与实时 3D Beni 动画" />
    <p><strong>首次启动 7 页配置向导</strong>：内置实时 3D Beni 动画，依次完成 Mondo SDK 配对、单密钥模型与语音预设（默认推荐百炼 Token Plan）及唤醒词录制。</p>
  </div>
  <div class="sd-shot-card">
    <img src="/shots/dsh-agent-cockpit.png" alt="DeepSeek Harness Agent 控制台与视觉工具调用" />
    <p><strong>macOS / 桌面端 Agent 控制台</strong>：内置 <code>beni_stand_sit</code>、<code>beni_look</code> 图像附件回传与多轮口语回复，与主摄 HUD、3D 孪生共享同一状态（仿真演示视图）。</p>
  </div>
  <div class="sd-shot-card">
    <img src="/shots/dsh-ipad-cockpit.png" alt="iPadOS 统一双摇杆与嵌入式 DSH 驾驶舱" />
    <p><strong>iPhone / iPad 通用原生驾驶舱</strong>：左上完整视野、右上 Agent 控制台、底部双摇杆与 3D 孪生一体化布局，内嵌 DSH 0.2.2-rc.5 与全屏 HUD 切换。</p>
  </div>
  <div class="sd-shot-card">
    <img src="/shots/dashboard-video-hud.png" alt="主摄实景画面叠加飞行姿态 HUD 与 3D 小窗" />
    <p><strong>主摄实景 + 飞行姿态 HUD</strong>：叠加人工地平线、姿态角、障碍距离、键帽驾驶与左下角 3D 小窗（为保护隐私，画面为校园实景演示流）。</p>
  </div>
  <div class="sd-shot-card">
    <img src="/shots/telemetry-handshake-eskf.png" alt="真机 G1-G5 握手管线与 15 维 ESKF 监控" />
    <p><strong>握手诊断与 15 维 ESKF</strong>：展示 375 ms 真机建连耗时、运行期热切换定位后端、HMS 健康字典与发送队列状态。</p>
  </div>
  <div class="sd-shot-card">
    <img src="/shots/ros2-dds-monitor.png" alt="纯 Rust ROS 2 DDS 桥接实时监控" />
    <p><strong>ROS 2 DDS 实时监控</strong>：零 C++ 依赖桥接 36 路标准话题，实时监测收发频率、压缩图像流与外部节点发现。</p>
  </div>
</div>

## 文档导航

<div class="sd-grid">
  <a class="sd-card" href="./guide/apps.html">
    <strong>1. 安装与多端构建指南（v0.1.1）→</strong>
    <span>下载开箱即用的 macOS Release，按现成路径自行编译 iPhone / iPad / macOS App，或复制提示词让 Coding Agent 编译 Android APK。</span>
  </a>
  <a class="sd-card" href="./guide/quickstart.html">
    <strong>2. Day-1 真机上手与新手引导 →</strong>
    <span>首次启动 7 页配置向导、导出并隔离配对凭据、跑通建连与扬声器播报，再按风险逐级验收视频与安全慢速驾驶。</span>
  </a>
  <a class="sd-card" href="./guide/ros2.html">
    <strong>3. ROS 2 接入与使用指南 →</strong>
    <span>3 种桥接启动模式、macOS Conda 与 Ubuntu 局域网互通、常用话题订阅与控制脚本。</span>
  </a>
  <a class="sd-card" href="./reference/architecture.html">
    <strong>4. 系统架构与设计 →</strong>
    <span>单连接权威、移动端 FFI 与拥塞调度、安全限速保护以及 OhMyBeni 与 ClawSpine 的职责分工。</span>
  </a>
  <a class="sd-card" href="./reference/connection-pitfalls.html">
    <strong>5. 真机建连与视频排坑 →</strong>
    <span>真机联调复现的 7 类核心故障、WebRTC SDP 清理与 H.265 实时解码。</span>
  </a>
  <a class="sd-card" href="./reference/odometry.html">
    <strong>6. 轮足里程计（15 维 ESKF）→</strong>
    <span>Open-Beni 运动学建模、15 维误差状态滤波、卡方打滑剔除与 MuJoCo 4.0 真值对比。</span>
  </a>
</div>

## 引用方式

如果在科研、演示或工程中使用了 OhMyBeni，请引用本开源仓库（GitHub 也支持通过 [`CITATION.cff`](https://github.com/NJU-SOARLAB/oh-my-beni/blob/main/CITATION.cff) 一键引用）：

```bibtex
@misc{xu2026ohmybeni,
  author       = {Xu, Hao},
  title        = {{OhMyBeni}: Open-Source Cross-Platform {Rust} Stack and Native Apps for Wheel-Legged Robots},
  year         = {2026},
  howpublished = {\url{https://github.com/NJU-SOARLAB/oh-my-beni}},
  note         = {Project homepage: \url{https://www.soar-lab.org/oh-my-beni/}}
}
```

<p class="sd-citation-note"><strong>纯文本：</strong>Hao Xu, "OhMyBeni: Open-Source Cross-Platform Rust Stack and Native Apps for Wheel-Legged Robots," GitHub repository, 2026. <a href="https://github.com/NJU-SOARLAB/oh-my-beni" target="_blank" rel="noopener">https://github.com/NJU-SOARLAB/oh-my-beni</a></p>

</div>
