<p align="center">
  <img src="docs/site/public/logo.png" width="116" alt="OhMyBeni Logo">
</p>

<h1 align="center">OhMyBeni</h1>
<h3 align="center">面向 MONDO Beni 轮足机器人的跨平台 Rust 实时底座、全双工语音交互、3D 数字孪生、具身智能体与原生 ROS 2 工程栈</h3>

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
  <a href="https://github.com/NJU-SOARLAB/oh-my-beni/actions/workflows/ci.yml"><img src="https://github.com/NJU-SOARLAB/oh-my-beni/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
</p>

<p align="center">
  <a href="README.md">English</a> &nbsp;·&nbsp;
  <b>简体中文</b> &nbsp;·&nbsp;
  <a href="https://www.soar-lab.org/oh-my-beni/zh/">项目主页</a> &nbsp;·&nbsp;
  <a href="https://www.soar-lab.org/oh-my-beni/docs/">工程文档站</a> &nbsp;·&nbsp;
  <a href="https://www.soar-lab.org/oh-my-beni/docs/guide/quickstart.html">Day-1 真机指南</a> &nbsp;·&nbsp;
  <a href="https://www.soar-lab.org/oh-my-beni/docs/guide/ros2.html">ROS 2 接入</a>
</p>

---

**OhMyBeni**（仓库名 `oh-my-beni`）是南京大学 **SOARLAB** 面向 **MONDO Beni** 轮足陪伴机器人打造的开源跨平台全栈工程底座。它以**单常驻 Rust 守护进程（`beni-daemon`）**独占 Beni 唯一的局域网 SDK 会话，向下承载 OpenSSL 3 TLS 1.3 外部 PSK、Zenoh 1.10、WebRTC H.265/DataChannel、纯 Rust 双模 DSP 回声消除（AEC）、15 维 ESKF 轮足里程计与 L1 安全包络，向上同时并发服务 **3D Web 调试驾驶台**、**DeepSeek Harness / ClawSpine v2.1 具身智能体** 与 **零 C++ 依赖的原生 ROS 2 DDS 生态**。

<p align="center">
  <img src="docs/site/public/architecture-zh.png" width="940" alt="OhMyBeni 全栈系统架构图">
</p>

---

## 核心特性

- **单槽位唯一权威，多端并发在线**：MONDO Beni 固件同一时刻只接受 1 个局域网 SDK 客户端。`beni-daemon` 独占 `TCP/UDP 1024` 建连与暂停/模式状态唯一真相源，让 Web Dashboard、DeepSeek Harness 智能体与 ROS 2 节点同时在线互不抢占。
- **跨平台纯 Rust 协议与实时传输（macOS arm64 & Linux）**：由单源 `spec/topics.yaml` 驱动全部 **89 项主题**、49 条 HMS 故障码与显式零值 Protobuf 编解码；内置 `TxScheduler` 四级拥塞降级、`JoystickMixer` 50 Hz 单写者混控与 `VideoDecoderHub`（主摄 `960×720 @ 60 fps` H.265 → MJPEG 实时解码）。
- **语音交互第一公民 & 纯 Rust 跨设备 AEC**：内置 `libopus` 48 kHz 20 ms 音频下行、`crates/beni-aec` 跨设备双模信号处理回声消除与全双工实时插话打断、免提唤醒 + 自动 VAD、分层双脑实时语音（Qwen Omni / DeepSeek），以及 `< 10 ms` 本地停止词快停。
- **可热切换 15 维 ESKF 轮足里程计（`crates/beni-odom`）**：基于官方 `Open-Beni` URDF 几何融合 100 Hz 机身 IMU 与 50 Hz 七关节编码器，支持 3-DOF $\chi^2$ 打滑门控、运行期热切换/卸载及外部 VIO/SLAM 位姿融合。
- **零 C++ 依赖的纯 Rust 原生 ROS 2 DDS 桥接（`crates/beni-ros2-bridge`）**：基于 `ros2-client` + `rustdds` 直接实现 **36 路标准话题（17 Pub / 19 Sub）**，无需在宿主机安装完整 C++ ROS 2 即可编译运行，实测与 ROS 2 Humble（CycloneDDS / `rclpy` / `ros2cli`）双向互通。
- **零 DSH 依赖的 3D Web 驾驶台与协议实验室（`apps/dashboard`）**：支持明暗双主题、Three.js 实时 3D Beni 数字孪生与姿态 HUD、FPS 键盘驾驶、14-LED 眼灯与陪伴动作直控、握手管线诊断、ROS 2 实时监控及 89 主题脱敏抓包实验室。
- **L1 儿童安全包络与四主体权限隔离**：服务端按令牌区分 `debug`、`guardian`、`agent` 与 `child-surface` 角色；任何通道（含儿童语音停止词）均可立即急停，但**语音永远无法解除急停**，恢复仅认已认证监护人界面。

---

## 现场界面截图

<p align="center">
  <img src="docs/site/public/shots/dashboard-cockpit-dark.png" width="940" alt="OhMyBeni 3D 数字孪生与语音驾驶舱（深色主题）">
  <br>
  <sub><b>3D 数字孪生与交互驾驶舱</b>：实时 Three.js Beni 模型、姿态 HUD、WASD/IJKL 键帽控制、14-LED 与陪伴动作预设、语音交互控制台（支持深色/浅色双主题）。</sub>
</p>

<table>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/telemetry-handshake-eskf.png" alt="真机 G1-G5 握手管线、15 维 ESKF 与 HMS 监控">
      <br>
      <sub><b>真机握手管线与 15 维 ESKF 定位</b>：展示 375 ms 真机 G1–G5 建连耗时、可热切换定位后端、HMS 健康字典与 TxScheduler 状态。</sub>
    </td>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/ros2-dds-monitor.png" alt="纯 Rust ROS 2 DDS 桥接实时监控">
      <br>
      <sub><b>ROS 2 DDS 桥接实时监控</b>：实时观测全部发布/订阅话题速率、累计消息计数、主摄 CompressedImage 图像流与外部节点发现。</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/protocol-lab-89-topics.png" alt="89 主题协议实验室与实时脱敏抓包">
      <br>
      <sub><b>89 主题协议实验室</b>：按 T0–T3 危险等级检索全部 SDK 主题、实时查看解码字段与脱敏抓包流，自动标记未建档固件主题。</sub>
    </td>
    <td width="50%" valign="top">
      <img src="docs/site/public/images/eskf-vs-baseline-mujoco.png" alt="15 维 ESKF 与运动学基线 MuJoCo 4.0 真值对比">
      <br>
      <sub><b>15 维 ESKF MuJoCo 4.0 仿真对比</b>：在带零偏与噪声的官方 Open-Beni 物理仿真中，日常机动 ATE 较运动学基线降低 2–9 倍。</sub>
    </td>
  </tr>
</table>

---

## 仓库目录结构

| 路径 | 语言 | 职责说明 |
| --- | --- | --- |
| [`crates/beni-protocol`](crates/beni-protocol) | Rust | 纯协议层：单源 `spec/topics.yaml`（89 主题、49 HMS 故障码）、显式零值 Protobuf、无 Header 64-bit 摇杆、双目 SEI RBSP、BodyProtocol 2.1 类型与 `LocalizationHost` |
| [`crates/beni-transport`](crates/beni-transport) | Rust | 传输栈：OpenSSL 3 原生 TLS 1.3 外部 PSK、`zenoh 1.10` 回环字节泵、`str0m 0.26` WebRTC（含 `recvonly` Offer 清理与线级诊断） |
| [`crates/beni-aec`](crates/beni-aec) | Rust | 纯 Rust 实时 16 kHz 声学回声消除（时延跟踪、MDF 线性滤波、非线性残差抑制与全双工插话状态机） |
| [`crates/beni-odom`](crates/beni-odom) | Rust | 可加载轮足定位 crate：默认 15 维 ESKF（`wheel_eskf`）、运动学基线（`wheel_kinematic`）与外部 VIO 透传（`external`） |
| [`crates/beni-daemon`](crates/beni-daemon) | Rust | 单常驻守护进程、Day-1 探针（`probe`）与 M2 线级仿真机器人（`mock`），内置语音引擎、视频解码、安全包络、ROS 2 托管、UDS 与 Axum HTTP/WS 服务 |
| [`crates/beni-ros2-bridge`](crates/beni-ros2-bridge) | Rust | 纯 Rust 原生 ROS 2 DDS 桥接（36 路标准话题，支持内置托管与独立 CLI 运行） |
| [`packages/protocol-ts`](packages/protocol-ts) | TypeScript | 共享 TS 协议常量、危险分级与 BodyProtocol 2.1 契约 |
| [`packages/clawspine-beni`](packages/clawspine-beni) | TypeScript | DeepSeek Harness / ClawSpine v2.1 通用具身插件（`insert`-only `cordis.patch.yml`、`UdsBodyClient`、会话隔离 `BeniEventBridge`、`BeniVoiceBridge`） |
| [`apps/dashboard`](apps/dashboard) | TypeScript / React | 语音优先陪伴驾驶台、Three.js 3D 数字孪生、ROS 2 实时监控与 89 主题协议实验室 |
| [`web`](web) | HTML / CSS / JS | 中英双语独立项目介绍主页（[soar-lab.org/oh-my-beni/zh/](https://www.soar-lab.org/oh-my-beni/zh/)），承接项目展示并直达文档站 |
| [`docs/site`](docs/site) | VitePress | 中英双语单源工程文档站（[soar-lab.org/oh-my-beni/docs/](https://www.soar-lab.org/oh-my-beni/docs/)） |

---

## 快速开始

### 1. 环境准备（macOS arm64 / Linux）

- **Rust** `>= 1.85`（Cargo workspace edition 2024）
- **Node.js** `>= 22` 与 `npm`
- **系统依赖**：OpenSSL 3、`libopus`、`pkg-config`、`ffmpeg`（用于 H.265 实时解码，缺失时自动优雅降级）
  - macOS（Homebrew）：`brew install openssl@3 opus pkg-config ffmpeg`（`Makefile` 会自动配置 `OPENSSL_DIR` 与 `PKG_CONFIG_PATH`）
  - Ubuntu / Debian：`sudo apt install libssl-dev libopus-dev pkg-config ffmpeg`

### 2. 无硬件离线仿真一键体验（M2 线级仿真机器人）

无需连接真实机器人即可完整体验 3D 数字孪生、语音交互、15 维 ESKF 定位、ROS 2 桥接与 89 主题协议调试：

```bash
# 安装前端依赖并编译全栈（Rust + TypeScript + Dashboard）
npm install
make all

# 启动内置 M2 仿真机器人 + Dashboard（浏览器访问 http://127.0.0.1:8765）
make run-mock

# 如需同时开启模拟 ROS 2 DDS 桥接（默认 Domain ID 0，可加 --ros2-domain-id 77 隔离）
./target/debug/beni-daemon daemon --mock --ros2 --host 127.0.0.1 --port 8765
```

### 3. 连接 MONDO Beni 真机

1. 在 Mondo App 中打开局域网 SDK 开关并导出配对凭据 JSON，保存到本地被 `.gitignore` 忽略的路径 `secrets/beni_pairing.json`（**私钥只展示一次，切勿提交到 Git**）。
2. 先执行只读 Day-1 探针验收 G1–G7 建连、遥测嗅探与扬声器播报：

```bash
./target/debug/beni-daemon probe \
  --credentials secrets/beni_pairing.json \
  --sniff-secs 10 --test-voice
```

3. 启动常驻守护进程（按需附加 `--dsh` 托管 DeepSeek Harness 与 `--ros2` 启动原生 DDS 桥接）：

```bash
cargo build --release -p beni-daemon
./target/release/beni-daemon daemon \
  --credentials secrets/beni_pairing.json \
  --host 127.0.0.1 --port 8765 --ros2
```

打开 `http://127.0.0.1:8765` 即可进入控制台（也可在 Dashboard「设置 → 机器人连接」在线粘贴凭据与局域网 IP）。

### 4. ROS 2 终端接入（macOS Conda / Linux Ubuntu）

```bash
# macOS (RoboStack conda activate ros2) 或 Linux (source /opt/ros/humble/setup.bash)
export RMW_IMPLEMENTATION=rmw_cyclonedds_cpp
export ROS_DOMAIN_ID=0
# macOS 本机推荐显式绑定 lo0（跨机 Linux 请改为物理网卡如 wlan0/eth0）
export CYCLONEDDS_URI='<CycloneDDS><Domain><General><Interfaces><NetworkInterface name="lo0"/></Interfaces></General></Domain></CycloneDDS>'

ros2 node list --no-daemon
ros2 topic list -t --no-daemon
ros2 topic echo --once --no-daemon /beni/status
```

### 5. 运行全栈自动化验证

```bash
TMPDIR=/tmp make verify
```

---

## 当前实测验证状态

| 模块 / 能力 | 自动化与仿真验证 | 真机硬件验收状态 |
| --- | --- | --- |
| G1–G6 局域网建连（TLS 1.3 PSK / Zenoh / WebRTC / 16 路遥测） | 全绿（`beni-transport` + M2 E2E） | **已通过真机实测**（375–495 ms 建连，RTT 8–11 ms） |
| G8a 主摄 H.265 实时解码与 Dashboard 视频流 | 全绿（FFmpeg `mpjpeg` 管线） | **已通过真机实测**（960×720 @ 60 fps） |
| G7 语音下行、分层双脑实时语音与全双工 AEC | 全绿（`beni-aec` + `voice_ws_e2e`） | 语音播报与交互已联调；跨设备 AEC 极端场景持续调优中 |
| 15 维 ESKF 轮足里程计（`crates/beni-odom`） | 全绿（MuJoCo 4.0 10 场景真值对比） | 真机编码器极性与轮胎半径标定待现场确认 |
| 纯 Rust ROS 2 DDS 桥接（36 话题） | 全绿（ROS 2 Humble CycloneDDS 14/14 双向实测） | 真机只读遥测已实测；真机物理运动下行与 `rviz2` 图像待现场验收 |
| G8b 双目拼接流（`version=2`）与 SEI | 离线去防竞争往返单测全绿 | 当前内测固件 `version=2` 返回 `ret_code=2`，待固件开放 |

> **安全提醒**：执行任何底盘运动测试前请将机器人置于空旷地面，并由监护人手持**物理遥控器**（独立无线电是唯一真正带外急停）；请妥善保管 `secrets/` 下的配对私钥与 API 凭据。

---

## 项目主页与文档导航

先访问 **[OhMyBeni 项目主页](https://www.soar-lab.org/oh-my-beni/zh/)** 浏览系统全貌，完整中英双语教程、架构参考、排坑实录与协议规范统一维护在 `docs/site/` 并发布至 **[https://www.soar-lab.org/oh-my-beni/docs/](https://www.soar-lab.org/oh-my-beni/docs/)**：

- [Day-1 真机 Bring-up 手册（G0–G10）](https://www.soar-lab.org/oh-my-beni/docs/guide/quickstart.html)
- [ROS 2 接入与使用指南](https://www.soar-lab.org/oh-my-beni/docs/guide/ros2.html)
- [系统架构与设计](https://www.soar-lab.org/oh-my-beni/docs/reference/architecture.html)
- [真机建连与视频预览排坑手册（G0–G8）](https://www.soar-lab.org/oh-my-beni/docs/reference/connection-pitfalls.html)
- [轮足里程计与可加载定位（15 维 ESKF）](https://www.soar-lab.org/oh-my-beni/docs/reference/odometry.html)
- [ROS 2 DDS 桥接架构与实测报告](https://www.soar-lab.org/oh-my-beni/docs/reference/ros2-bridge.html)
- [ClawSpine 通用化升级方案（RFC）](https://www.soar-lab.org/oh-my-beni/docs/spec/clawspine-upgrade-rfc.html)
- [ADR 决策记录与 Beni 协议核查](https://www.soar-lab.org/oh-my-beni/docs/spec/adr-and-protocol.html)

---

## 致谢与第三方声明

- 3D Beni 数字孪生程序化几何与 14-LED 眼灯着色器参考并适配自 MIT 协议开源项目 [`vinaybothra/beni-3d-web`](https://github.com/vinaybothra/beni-3d-web)。
- 轮足运动学与连杆尺寸常量遵循官方 MIT 协议开源项目 [`Mondo-Robotics/Open-Beni`](https://github.com/Mondo-Robotics/Open-Beni)，通信协议参考 [`Mondo-Robotics/Beni-SDK`](https://github.com/Mondo-Robotics/Beni-SDK)。
- 具身智能接入层面向 [`NJU-SOARLAB/ClawSpine`](https://github.com/NJU-SOARLAB/ClawSpine) 与 DeepSeek Harness；文档站工作流采用 [`NJU-SOARLAB/soar-devflow`](https://github.com/NJU-SOARLAB/soar-devflow)。
- 完整版权归属声明见 [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md)。

## 开源协议

本项目采用 **[GNU Lesser General Public License v3.0 or later (LGPL-3.0-or-later)](LICENSE)** 协议开源（完整补充条款见 [`COPYING`](COPYING)）。
