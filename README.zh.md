<p align="center">
  <img src="docs/site/public/logo.png" width="116" alt="OhMyBeni Logo">
</p>

<h1 align="center">OhMyBeni</h1>
<h3 align="center">面向 MONDO Beni 轮足机器人的开源跨平台 Rust 开发套件</h3>

<p align="center">
  <a href="https://www.soar-lab.org/">
    <img src="docs/site/public/institutions.png" width="440" alt="Nanjing University · SOARLAB@NJU">
  </a>
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-LGPL--3.0-147d70?style=flat-square" alt="License: LGPL-3.0"></a>
  <a href="https://www.soar-lab.org/oh-my-beni/zh/"><img src="https://img.shields.io/badge/Website-OhMyBeni-0f172a?style=flat-square" alt="项目主页"></a>
  <a href="https://www.soar-lab.org/oh-my-beni/docs/"><img src="https://img.shields.io/badge/Docs-VitePress-2563eb?style=flat-square" alt="工程文档站"></a>
  <img src="https://img.shields.io/badge/Stack-Rust%20%2B%20TypeScript-ea580c?style=flat-square" alt="Rust + TypeScript">
  <img src="https://img.shields.io/badge/ROS%202-Pure--Rust%20DDS-047857?style=flat-square" alt="Pure-Rust ROS 2 DDS">
  <a href="https://github.com/NJU-SOARLAB/claw-spine"><img src="https://img.shields.io/badge/ClawSpine-v0.2.0%20(DSH%200.2.2--rc.5)-6d28d9?style=flat-square" alt="ClawSpine v0.2.0"></a>
  <a href="https://github.com/NJU-SOARLAB/oh-my-beni/actions/workflows/ci.yml"><img src="https://github.com/NJU-SOARLAB/oh-my-beni/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
</p>

<p align="center">
  <a href="README.md">English</a> &nbsp;·&nbsp;
  <b>简体中文</b> &nbsp;·&nbsp;
  <a href="https://www.soar-lab.org/oh-my-beni/zh/">项目主页</a> &nbsp;·&nbsp;
  <a href="https://www.soar-lab.org/oh-my-beni/docs/">文档站</a> &nbsp;·&nbsp;
  <a href="https://www.soar-lab.org/oh-my-beni/docs/guide/quickstart.html">真机上手</a> &nbsp;·&nbsp;
  <a href="https://www.soar-lab.org/oh-my-beni/docs/guide/ros2.html">ROS 2 接入</a>
</p>

---

**OhMyBeni**（仓库名 `oh-my-beni`）是南京大学 **SOARLAB** 为 **MONDO Beni** 轮足机器人做的一套开源跨平台开发套件，原生支持 macOS 和 Linux。

Beni 官方固件同一时间只允许连一个局域网 SDK 客户端。我们把底层通信（TLS 1.3 PSK、Zenoh、WebRTC H.265）、音视频、里程计和安全保护统一收进了一个 Rust 后台服务 `beni-daemon` 里——只要把它跑起来，你就能同时在浏览器里看实景 HUD 和 3D 驾驶舱、接入 DeepSeek Harness / ClawSpine 做语音交互和具身智能体，还能直接用 ROS 2 收发话题，彼此不会互抢连接。

<p align="center">
  <img src="docs/site/public/architecture-zh.png" width="940" alt="OhMyBeni 系统架构图">
</p>

---

## 能用来做什么

- **解决单连接限制，多端同时在线**：由 `beni-daemon` 独占机器人的局域网端口（`TCP/UDP 1024`）并统一管理急停与工作模式，浏览器界面、AI 智能体和 ROS 2 节点都连本地服务，互不打架。
- **跨平台纯 Rust 协议与 50 Hz 实时控制**：在 macOS arm64 和 Linux 上直接编译运行。由同一份 `spec/topics.yaml` 驱动全部 **89 项 SDK 主题** 与 49 条故障码，内置 `960×720 @ 60 fps` 主摄 H.265 实时解码、14 颗眼灯动画以及抗拥塞发送调度，不卡摇杆、不卡语音。
- **全双工语音对话与快停打断**：内置 48 kHz Opus 扬声器播报和纯 Rust 回声消除（`crates/beni-aec`），支持免提唤醒、实时插话打断、Qwen Omni / DeepSeek 分层语音接入，以及 `< 10 ms` 本地停止词急停。
- **抗打滑轮足里程计**：`crates/beni-odom` 基于官方 `Open-Beni` 尺寸用 15 维 ESKF 融合 100 Hz IMU 与 50 Hz 七关节编码器，带卡方打滑剔除，也支持在运行时直接热切换外部 VIO / SLAM。
- **不装 C++ ROS 2 也能接 ROS 2 生态**：`crates/beni-ros2-bridge` 用纯 Rust 直接说 RTPS/DDS，开箱提供 **36 路标准话题**（17 发布 / 19 订阅），已在 ROS 2 Humble（CycloneDDS / `rclpy` / `ros2cli`）上双向测通，可直接连 RViz2 和 Nav2。
- **开箱即用的 Web 驾驶舱和协议调试台**：`apps/dashboard` 直接挂在 `beni-daemon` 上（无需安装 DeepSeek Harness），包含实景视频 + 飞行姿态 HUD、Three.js 3D 数字孪生、WASD/IJKL 键盘驾驶、握手耗时诊断、ROS 2 实时流量监控以及 89 主题 Protobuf 解码抓包。
- **面向家庭与陪伴场景的安全保护**：按令牌区分调试、监护人、智能体和儿童四种角色，后台常驻限速与 200 ms 断联软停；任何人（包括儿童喊“停下”）都能立刻触发暂停，但 **语音永远不能解除急停**，只能由监护人界面手动恢复。

---

## 实景界面与截图

<table>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/dashboard-video-hud.png" alt="主摄实景画面叠加飞行姿态 HUD 与 3D 小窗">
      <br>
      <sub><b>主摄实景 + 飞行姿态 HUD</b>：叠加人工地平线、横滚/俯仰/航向读数、障碍距离、键帽状态、驾驶面板与左下角 3D 数字孪生小窗（为保护隐私，画面替换为校园实景演示流）。</sub>
    </td>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/dashboard-cockpit-dark.png" alt="OhMyBeni 3D 数字孪生与语音驾驶舱">
      <br>
      <sub><b>3D 数字孪生与语音驾驶舱</b>：实时关节驱动的 Three.js Beni 模型、14-LED 眼灯与动作预设、语音控制台（支持深色 / 浅色双主题）。</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/telemetry-handshake-eskf.png" alt="真机 G1-G5 握手管线与 15 维 ESKF 监控">
      <br>
      <sub><b>握手诊断与 15 维 ESKF 定位</b>：展示 375 ms 真机 G1–G5 各阶段建连耗时、运行期可热切换的定位后端、HMS 故障码与发送队列状态。</sub>
    </td>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/ros2-dds-monitor.png" alt="纯 Rust ROS 2 DDS 桥接实时监控">
      <br>
      <sub><b>ROS 2 DDS 实时监控</b>：实时查看 36 路话题频率、收发计数、主摄压缩图像帧率与外部 ROS 2 节点发现。</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/protocol-lab-89-topics.png" alt="89 主题协议实验室与脱敏抓包">
      <br>
      <sub><b>89 主题协议实验室</b>：按 T0–T3 风险等级检索全部 SDK 主题、实时查看解码后的 Protobuf JSON，并自动标出文档未记录的固件字段。</sub>
    </td>
    <td width="50%" valign="top">
      <img src="docs/site/public/images/eskf-vs-baseline-mujoco.png" alt="15 维 ESKF 与运动学基线 MuJoCo 4.0 仿真对比">
      <br>
      <sub><b>15 维 ESKF MuJoCo 4.0 仿真对比</b>：在带传感器噪声和零偏的 Open-Beni 物理仿真中，轨迹误差较纯运动学推算降低 2–9 倍。</sub>
    </td>
  </tr>
</table>

---

## 目录结构与配套 Submodule

| 路径 | 语言 | 说明 |
| --- | --- | --- |
| [`crates/beni-protocol`](crates/beni-protocol) | Rust | 协议定义核心：单源 `spec/topics.yaml`（89 主题、49 条 HMS 码）、显式零值 Protobuf、64-bit 摇杆、双目 SEI 解析与 BodyProtocol 2.1 类型 |
| [`crates/beni-transport`](crates/beni-transport) | Rust | 传输层：OpenSSL 3 TLS 1.3 外部 PSK、`zenoh 1.10` 回环泵、`str0m 0.26` WebRTC（含 `recvonly` SDP 清理） |
| [`crates/beni-aec`](crates/beni-aec) | Rust | 纯 Rust 16 kHz 声学回声消除与全双工插话检测 |
| [`crates/beni-odom`](crates/beni-odom) | Rust | 可插拔轮足定位（默认 15 维 ESKF `wheel_eskf`、运动学基线 `wheel_kinematic` 与外部 VIO 透传 `external`） |
| [`crates/beni-daemon`](crates/beni-daemon) | Rust | 常驻后台服务、只读真机探针 `probe` 与内置仿真器 `mock`，整合音视频、安全限速、ROS 2 托管、UDS 与 Axum HTTP/WS |
| [`crates/beni-ros2-bridge`](crates/beni-ros2-bridge) | Rust | 纯 Rust 原生 ROS 2 DDS 桥接（36 路标准话题，支持内置托管或独立运行） |
| [`packages/protocol-ts`](packages/protocol-ts) | TypeScript | 共享 TS 协议常量、危险分级与 BodyProtocol 2.1 契约 |
| [`packages/clawspine-beni`](packages/clawspine-beni) | TypeScript | DeepSeek Harness / ClawSpine v2.1 具身插件（`insert`-only `cordis.patch.yml`、`UdsBodyClient`、`BeniEventBridge`、`BeniVoiceBridge`） |
| [`apps/dashboard`](apps/dashboard) | TypeScript / React | Web 驾驶舱（主摄 HUD + 3D 数字孪生）、ROS 2 实时监控与 89 主题协议实验室 |
| [`web`](web) | HTML / CSS / JS | 中英双语独立项目主页（[soar-lab.org/oh-my-beni/zh/](https://www.soar-lab.org/oh-my-beni/zh/)） |
| [`docs/site`](docs/site) | VitePress | 中英双语工程文档站（[soar-lab.org/oh-my-beni/docs/](https://www.soar-lab.org/oh-my-beni/docs/)） |
| [`third_party/ClawSpine`](third_party/ClawSpine) | Git Submodule | 开源仓库 [`NJU-SOARLAB/claw-spine`](https://github.com/NJU-SOARLAB/claw-spine)，锁定已测通的 **`v0.2.0`**（配套 `DSH 0.2.2-rc.5`） |
| [`third_party/Beni-SDK`](third_party/Beni-SDK) | Git Submodule | 官方 [`Mondo-Robotics/Beni-SDK`](https://github.com/Mondo-Robotics/Beni-SDK) 协议文档，供 `scripts/extract_topics.py` 生成主题表 |

---

## 快速上手

### 1. 克隆仓库与配套 Submodule

```bash
git clone --recurse-submodules https://github.com/NJU-SOARLAB/oh-my-beni.git
cd oh-my-beni

# 如果此前克隆时漏了 --recurse-submodules，可执行：
make submodules
make check-submodules
```

### 2. 环境依赖（macOS arm64 / Linux）

- **Rust** `>= 1.85`（Edition 2024）与 **Node.js** `>= 22`
- **系统库**：OpenSSL 3、`libopus`、`pkg-config` 与 `ffmpeg`（用于解码 H.265 主摄视频，未安装会自动降级）
  - macOS：`brew install openssl@3 opus pkg-config ffmpeg`（`Makefile` 会自动导出 `OPENSSL_DIR` 和 `PKG_CONFIG_PATH`）
  - Ubuntu / Debian：`sudo apt install libssl-dev libopus-dev pkg-config ffmpeg`

### 3. 没真机也能先玩（内置 M2 仿真器）

不需要真实机器人，直接在电脑上体验 3D 驾驶舱、语音链路、15 维 ESKF 里程计、ROS 2 桥接和 89 主题调试：

```bash
npm install
make all
make run-mock
# 浏览器打开 http://127.0.0.1:8765

# 如需同时开启 ROS 2 DDS 桥接（用 --ros2-domain-id 隔离局域网）：
./target/debug/beni-daemon daemon --mock --ros2 --ros2-domain-id 77 --host 127.0.0.1 --port 8765
```

### 4. 连接 MONDO Beni 真机

1. 在 Mondo App 打开局域网 SDK 模式，导出配对 JSON 并保存到被 `.gitignore` 忽略的 `secrets/beni_pairing.json`（**私钥只显示一次，千万不要提交到 Git**）。
2. 先跑只读探针验证握手、遥测和扬声器播报（不会动底盘）：

```bash
./target/debug/beni-daemon probe \
  --credentials secrets/beni_pairing.json \
  --sniff-secs 10 --test-voice
```

3. 启动后台服务（按需加 `--dsh` 托管启动 DeepSeek Harness `0.2.2-rc.5`，加 `--ros2` 开启原生 DDS 桥接）：

```bash
cargo build --release -p beni-daemon
./target/release/beni-daemon daemon \
  --credentials secrets/beni_pairing.json \
  --host 127.0.0.1 --port 8765 --ros2
```

浏览器打开 `http://127.0.0.1:8765` 即可使用（也可以在页面「设置 → 机器人连接」里直接粘贴凭据和局域网 IP）。

### 5. 从 ROS 2 终端接入

```bash
export RMW_IMPLEMENTATION=rmw_cyclonedds_cpp
export ROS_DOMAIN_ID=0
# macOS 本机建议显式绑定 lo0（跨机请改为物理网卡如 wlan0/eth0）
export CYCLONEDDS_URI='<CycloneDDS><Domain><General><Interfaces><NetworkInterface name="lo0"/></Interfaces></General></Domain></CycloneDDS>'

ros2 node list --no-daemon
ros2 topic list -t --no-daemon
ros2 topic echo --once --no-daemon /beni/status
```

### 6. 运行自动化测试

```bash
TMPDIR=/tmp make verify
```

---

## 当前实测状态

| 模块 | 仿真与自动化测试 | 真机实测状态 |
| --- | --- | --- |
| G1–G6 局域网建连（TLS 1.3 PSK / Zenoh / WebRTC / 遥测） | 通过 | **真机已测通**（建连 375–495 ms，RTT 8–11 ms） |
| G8a 主摄 H.265 实时解码与 MJPEG 视频流 | 通过 | **真机已测通**（`960×720 @ 60 fps`） |
| G7 语音播报、分层语音交互与纯 Rust AEC | 通过 | 语音交互已跑通；跨设备回声消除持续调优中 |
| 15 维 ESKF 轮足里程计（`crates/beni-odom`） | 通过（MuJoCo 4.0 10 场景） | 真机编码器极性与轮径标定待现场复核 |
| 纯 Rust ROS 2 DDS 桥接（36 路话题） | 通过（ROS 2 Humble 14/14 双向） | 真机只读遥测已通；物理运动下行与 RViz2 图像待现场确认 |
| G8b 双目拼接流（`version=2`）与 SEI | 离线单测通过 | 当前内测固件 `version=2` 返回 `ret_code=2`，待固件开放 |

> **安全提醒**：做真机运动测试前请把机器人放在空旷地面，并由监护人拿好 **物理遥控器**——它是唯一真正独立于网络的硬件急停。切勿提交 `secrets/` 目录下的任何文件。

---

## 项目主页与文档

先看 **[OhMyBeni 项目主页](https://www.soar-lab.org/oh-my-beni/zh/)** 了解全貌，详细教程与协议规范都在 **[https://www.soar-lab.org/oh-my-beni/docs/](https://www.soar-lab.org/oh-my-beni/docs/)**：

- [Day-1 真机 Bring-up 手册（G0–G10）](https://www.soar-lab.org/oh-my-beni/docs/guide/quickstart.html)
- [ROS 2 接入与使用指南](https://www.soar-lab.org/oh-my-beni/docs/guide/ros2.html)
- [系统架构与设计](https://www.soar-lab.org/oh-my-beni/docs/reference/architecture.html)
- [真机建连与视频预览排坑手册（G0–G8）](https://www.soar-lab.org/oh-my-beni/docs/reference/connection-pitfalls.html)
- [轮足里程计与 15 维 ESKF](https://www.soar-lab.org/oh-my-beni/docs/reference/odometry.html)
- [ROS 2 DDS 桥接架构与实测报告](https://www.soar-lab.org/oh-my-beni/docs/reference/ros2-bridge.html)
- [ClawSpine 通用化升级方案（RFC）](https://www.soar-lab.org/oh-my-beni/docs/spec/clawspine-upgrade-rfc.html)
- [ADR 决策记录与 Beni 协议核查](https://www.soar-lab.org/oh-my-beni/docs/spec/adr-and-protocol.html)

---

## 致谢与开源协议

- 3D Beni 数字孪生模型与 14-LED 眼灯着色器改编自 MIT 开源项目 [`vinaybothra/beni-3d-web`](https://github.com/vinaybothra/beni-3d-web)。
- 轮足尺寸常量参考 [`Mondo-Robotics/Open-Beni`](https://github.com/Mondo-Robotics/Open-Beni)（MIT），通信协议参考 [`Mondo-Robotics/Beni-SDK`](https://github.com/Mondo-Robotics/Beni-SDK)。
- 具身智能体底座配套开源项目 [`NJU-SOARLAB/claw-spine`](https://github.com/NJU-SOARLAB/claw-spine)（`v0.2.0`，LGPL-3.0）与 DeepSeek Harness `0.2.2-rc.5`；文档工作流采用 [`NJU-SOARLAB/soar-devflow`](https://github.com/NJU-SOARLAB/soar-devflow)。完整第三方声明见 [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md)。
- 本项目基于 **[GNU LGPL-3.0-or-later](LICENSE)** 协议开源（补充 GPLv3 条款见 [`COPYING`](COPYING)）。
