<p align="center">
  <img src="docs/site/public/logo.png" width="116" alt="OhMyBeni Logo">
</p>

<h1 align="center">OhMyBeni</h1>
<h3 align="center">给大肥鱼一个轮足身体 · 面向 Mondo Beni 轮足机器人的开源机器人智能体与跨平台 Rust 底座</h3>

<p align="center">
  <a href="https://www.soar-lab.org/oh-my-beni/zh/#demo">
    <img src="docs/site/public/cover-zh.jpg" width="100%" alt="OhMyBeni：给大肥鱼一个轮足身体 — 南京大学智能科学与技术学院 SOARLAB">
  </a>
</p>

<p align="center">
  <a href="https://www.soar-lab.org/">
    <img src="docs/site/public/institutions.png" width="440" alt="Nanjing University · SOARLAB@NJU">
  </a>
</p>

<p align="center">
  <a href="https://github.com/NJU-SOARLAB/oh-my-beni/releases/latest"><img src="https://img.shields.io/badge/Release-v0.1.1%20macOS-f05a32?style=flat-square" alt="Release v0.1.1 macOS"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-LGPL--3.0-147d70?style=flat-square" alt="License: LGPL-3.0"></a>
  <a href="https://www.soar-lab.org/oh-my-beni/zh/"><img src="https://img.shields.io/badge/Website-OhMyBeni-0f172a?style=flat-square" alt="项目主页"></a>
  <a href="https://www.soar-lab.org/oh-my-beni/docs/"><img src="https://img.shields.io/badge/Docs-VitePress-2563eb?style=flat-square" alt="工程文档站"></a>
  <img src="https://img.shields.io/badge/Platforms-macOS%20%7C%20iOS%20%7C%20iPadOS%20%7C%20Linux-ea580c?style=flat-square" alt="支持平台">
  <img src="https://img.shields.io/badge/ROS%202-Pure--Rust%20DDS-047857?style=flat-square" alt="Pure-Rust ROS 2 DDS">
  <a href="https://github.com/NJU-SOARLAB/ClawSpine"><img src="https://img.shields.io/badge/ClawSpine-v0.2.0%20(DSH%200.2.2--rc.5)-6d28d9?style=flat-square" alt="ClawSpine v0.2.0"></a>
  <a href="https://github.com/NJU-SOARLAB/oh-my-beni/actions/workflows/ci.yml"><img src="https://github.com/NJU-SOARLAB/oh-my-beni/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
</p>

<p align="center">
  <a href="README.md">English</a> &nbsp;·&nbsp;
  <b>简体中文</b> &nbsp;·&nbsp;
  <a href="https://github.com/NJU-SOARLAB/oh-my-beni/releases/latest"><b>下载 Release（macOS v0.1.1）</b></a> &nbsp;·&nbsp;
  <a href="#2-build-by-your-own自行编译-iphone--ipad--macos--android">Build by Your Own</a> &nbsp;·&nbsp;
  <a href="#中英文语音对话">中英文语音对话</a> &nbsp;·&nbsp;
  <a href="https://www.soar-lab.org/oh-my-beni/zh/">项目主页</a> &nbsp;·&nbsp;
  <a href="https://www.soar-lab.org/oh-my-beni/docs/">文档站</a>
</p>

---

**OhMyBeni**（仓库名 `oh-my-beni`）是南京大学 **SOARLAB** 为 **Mondo Beni** 轮足机器人打造的一套开源跨平台控制、语音陪伴与工程开发套件。

Beni 官方固件同一时间只允许连一个局域网 SDK 客户端。我们把底层通信（TLS 1.3 PSK、Zenoh、WebRTC H.265）、音视频、里程计和安全保护收进同一套 Rust 实时底座（`beni-daemon` / `crates/beni-mobile-ffi`），直接打包进原生 **macOS** 与 **iPhone / iPad** 应用（也支持 Linux 命令行部署），让你同时使用 **实景 HUD 与 3D 驾驶舱**、**内嵌 DeepSeek Harness / ClawSpine 语音智能体** 和 **原生 ROS 2 话题**，彼此互不抢占连接。

---

## 下载与安装（`v0.1.1`）

优先推荐直接从 **GitHub Releases** 下载开箱即用的 **macOS 预编译 App（`v0.1.1`）**；其他平台或需定制源码时按下方 **Build by Your Own** 路径自行编译。完整图文说明见 **[安装与多端构建指南](https://www.soar-lab.org/oh-my-beni/docs/guide/apps.html)**。

### 1. 直接下载预编译 Release（macOS Apple Silicon · 开箱即用）

- **GitHub Releases**：**[https://github.com/NJU-SOARLAB/oh-my-beni/releases/latest](https://github.com/NJU-SOARLAB/oh-my-beni/releases/latest)**（`v0.1.1`）
- **DMG 直链下载**：**[`OhMyBeni-0.1.1-macOS-arm64.dmg`](https://github.com/NJU-SOARLAB/oh-my-beni/releases/download/v0.1.1/OhMyBeni-0.1.1-macOS-arm64.dmg)**（[`.sha256`](https://github.com/NJU-SOARLAB/oh-my-beni/releases/download/v0.1.1/OhMyBeni-0.1.1-macOS-arm64.dmg.sha256)）—— 面向 Apple Silicon（`arm64`）、macOS 15.0+ 的零依赖自包含安装包，内置 Rust 守护进程、ROS 2 DDS、便携 Node.js、DSH `0.2.2-rc.5`、离线唤醒与 7 页新手引导。

1. 打开 `OhMyBeni-0.1.1-macOS-arm64.dmg`，将 `OhMyBeni.app` 拖入 `Applications`。
2. `v0.1.1` 为 ad-hoc 签名（暂未做 Apple 公证），首次打开前在终端执行一次去隔离命令：
   ```bash
   xattr -dr com.apple.quarantine /Applications/OhMyBeni.app
   ```
3. 启动 `OhMyBeni.app`，允许**局域网**与**麦克风**权限，按自动弹出的 **7 页新手引导** 粘贴 Mondo App 配对 JSON、填入一个模型密钥（推荐阿里云百炼 Token Plan）并按需录制唤醒词即可使用。

### 2. Build by Your Own（自行编译 iPhone / iPad / macOS / Android）

| 平台 | 构建方式 | 说明 |
| --- | --- | --- |
| **macOS（Apple Silicon，15.0+）** | `bash scripts/macos/build_macos_all.sh` | 现成一键脚本，产出 `.app` + `.dmg` 并自动安装到 `/Applications` 与 Dock |
| **iPhone / iPad（iOS / iPadOS 18.0+）** | `bash scripts/ios/build_ios_all.sh` | 现成一键 CLI 编译与真机直装路径，无需手动打开 Xcode |
| **Android（13+ / arm64-v8a）** | **复制下方提示词发给你的 Coding Agent** | 直接复用 `crates/beni-mobile-ffi`、`apps/dashboard` 与 `packages/dsh-mobile-runtime` |
| **Linux / 命令行开发机** | `make all` 与 `beni-daemon` | 无界面后台服务、M2 线级仿真器、Day-1 只读探针与 ROS 2 DDS 桥接 |

#### macOS、iPhone 与 iPad（现成编译路径）

先克隆仓库及锁定的 Submodule（`NJU-SOARLAB/ClawSpine@v0.2.0` 与 `Mondo-Robotics/Beni-SDK`）：

```bash
git clone --recurse-submodules https://github.com/NJU-SOARLAB/oh-my-beni.git
cd oh-my-beni
npm install
```

- **macOS（Apple Silicon，macOS 15.0+，Xcode + Rust >= 1.85 + Node >= 22）**：
  ```bash
  brew install openssl@3 opus pkg-config cmake
  bash scripts/macos/build_macos_all.sh
  # 产出 apps/macos/build/Release/OhMyBeni.app 与 OhMyBeni-macOS-arm64.dmg（加 --no-install 可跳过安装到 /Applications 与 Dock）
  ```
- **iPhone / iPad（iOS / iPadOS 18.0+ 通用包，Xcode 登录 Apple ID + 真机开启开发者模式）**：
  ```bash
  rustup target add aarch64-apple-ios aarch64-apple-ios-sim
  brew install cmake
  bash scripts/ios/build_ios_all.sh
  # 自动编译 BeniMobile.xcframework、拉取 NodeMobile、打包 DSH 与离线唤醒模型，并直接安装到已连接的 iPhone / iPad
  ```
  个人 Apple ID 签名与 Bundle ID 调整说明见 [iPhone / iPad 编译文档](https://www.soar-lab.org/oh-my-beni/docs/guide/apps.html#build-ios)。

#### Android（复制提示词交给你的 Coding Agent 编译）

`v0.1.1` 暂未预编译 Android APK，但底层 Rust FFI（`crates/beni-mobile-ffi`）、触屏驾驶舱（`apps/dashboard`）与纯 JS 嵌入式 DSH（`packages/dsh-mobile-runtime`）已就绪。克隆仓库后，直接把以下提示词发给你的 Coding Agent（Claude Code、Codex、Antigravity、Cursor 等）即可：

```text
请在本 OhMyBeni 仓库中新增 `apps/android/` 原生 Android（Kotlin + Gradle，minSdk 33 / arm64-v8a）应用并编译出可安装的 APK（如果检测到已通过 adb 连接的安卓设备，顺便执行 `adb install -r` 安装）。请严格复用仓库现有跨平台底座，不要重写核心协议与前端：

1. Rust 核心与 JNI 桥接：参考 `crates/beni-mobile-ffi/include/beni_mobile.h` 与 `apps/ios/Sources/BeniDaemonBridge.swift`，为 `aarch64-linux-android` 交叉编译 `crates/beni-mobile-ffi`（静态链接 Android arm64 OpenSSL 3）并暴露 JNI 绑定覆盖 `beni_mobile_start` / `beni_mobile_http_port` / `beni_mobile_dsh_env_json` / `beni_mobile_push_decoded_jpeg` / `beni_mobile_complete_tts` / `beni_mobile_complete_asr` / `beni_mobile_register_embedded_dsh` / `beni_mobile_on_lifecycle` / `beni_mobile_stop`，将 `libbeni_mobile_ffi.so` 打入 `jniLibs/arm64-v8a/`。
2. 静态资源与 WebView 驾驶舱：构建 `packages/protocol-ts`、`packages/clawspine-beni`、`apps/dashboard`，把 `apps/dashboard/dist`、`SOUL.md` 与 `scripts/fetch_sherpa_kws.sh` 拉取的 `models/kws` 打包到 App 私有目录并在启动前导出 `BENI_KWS_MODEL_DIR`；参考 `apps/ios/Sources/CockpitWebView.swift` 用全屏 Android `WebView` 加载 `http://127.0.0.1:<port>/`，注入兼容的 `window.__OHMYBENI_NATIVE__` JS 桥（`platform: "android"`、触觉反馈、屏幕方向、麦克风控制、Key/偏好存储，并将 `ohmybeni.onboardingDone` 持久化在 `SharedPreferences` 中）。
3. 硬件视频、音频与内嵌 DSH：参考 `apps/ios/Sources/VideoToolboxDecoder.swift` 用 Android `MediaCodec`（`video/hevc`）解码 `on_h265` 并回传 JPEG 给 `beni_mobile_push_decoded_jpeg`；配置 `INTERNET`、`ACCESS_NETWORK_STATE`、`CHANGE_WIFI_MULTICAST_STATE`、`RECORD_AUDIO` 与前台服务权限，接通麦克风与可选的 Android `TextToSpeech` / `SpeechRecognizer`；参考 `apps/ios/Sources/EmbeddedDshRuntime.swift` 集成 `nodejs-mobile` Android `arm64-v8a` 运行 `packages/dsh-mobile-runtime/src/mobile-dsh-boot.mjs`。
4. 验证与交付：构建 APK，确认应用正常启动并加载首次引导页，最后汇报 APK 路径、已验证项与未验证局限。
```

#### Linux / 命令行服务、离线仿真与 ROS 2

在 Linux 或开发机上直接运行 CLI 守护进程或无硬件 M2 仿真器（需 Rust `>= 1.85`、Node.js `>= 22`、OpenSSL 3、`libopus`、`pkg-config` 及可选 `ffmpeg`）：

```bash
# 无硬件 M2 仿真机器人 + Web 驾驶舱（http://127.0.0.1:8765）
make all && make run-mock

# 局域网连接真机（在 Mondo App 导出配对 JSON 保存至被忽略路径 secrets/beni_pairing.json）
./target/debug/beni-daemon probe --credentials secrets/beni_pairing.json --sniff-secs 10 --test-voice
cargo build --release -p beni-daemon
./target/release/beni-daemon daemon --credentials secrets/beni_pairing.json --host 127.0.0.1 --port 8765 --ros2

# 运行完整自动化验证
TMPDIR=/tmp make verify
```

---

## 中英文语音对话

以下功能需要使用本仓库的源码构建，**v0.1.1** 预编译版本尚未包含这些功能。

要**切换默认语言**，点击顶部麦克风旁的 **CN**（中文）或 **EN**（英文）。控制台会保存选择并刷新页面，界面和文字对话会使用所选语言。

使用支持中英文的识别引擎时，**直接换一种语言提问**即可切换语音回复的语言。Beni 会逐条判断识别结果，英文指令用英语回答，其他情况用普通话回答。界面语言保持不变。

| 你说 | Beni 的语音回复 |
| --- | --- |
| “班尼，现在几点了？” | 普通话 |
| “Beni, what time is it?” | 英语 |

- **识别文字有误？** Mac 和 iPhone 上的本地识别会跟随 **CN / EN** 设置。请选择你正在说的语言，并安装对应的语音资源。要在保持界面语言不变的情况下交替使用中英文，请在 **设置 → 免提与唤醒** 中选择双语识别引擎。
- **想测试回复语言？** 先问“Beni, battery level?”，再问“班尼，还有多少电？” 如果只说“42”这样的数字，Beni 默认用普通话回答。

### 设置麦克风和扬声器

1. 打开 **设置 → 免提与唤醒**，选择 **唤醒词触发（推荐）→ 只收一条指令**，将停顿时长设为 **2000 毫秒**，点击 **保存免提设置**。开启免提后，每次提问前先叫一声“班尼”。连续两秒没有人声时，录音自动结束。手动按键说话时可省略唤醒词。
2. 打开 **设置 → 语音合成与音色**，开启 **直出 Beni 扬声器**。如需用 DeepSeek 朗读中英文回复，选择 **DeepSeek**，配置 API 密钥，选好音色后点击 **试听**。简短应答使用本地语音，音色可能不同。
3. Beni 会判断你是否在对它说话，等待模型回答时可以先说“收到”或“I got it”。播报期间会忽略普通说话声。点击 **打断** 可停止播报。开启全双工免提和语音停止指令后，也可以说“别说了”或“Stop talking”。如果设备无法在本地检测停止指令，Beni 在播报或移动时可能会将一段录音发送给所选的语音识别引擎，检查是否需要停止。

### 选择 ChatGPT 或 DeepSeek

在运行守护进程和托管版 DeepSeek Harness（DSH）的电脑上，打开守护进程输出的本机控制台地址，切换到 **Debug** 角色。进入 **设置 → Agent 与大模型 → ChatGPT 账号 → 使用 ChatGPT 登录**，在浏览器中完成授权。等控制台显示 **已登录** 后，选择可用模型，点击 **使用 GPT**。

点击 **使用 GPT** 后，文字和语音对话都会使用所选模型，语音守门员会切换为本地规则。对话上下文和语音指令的识别文本会发给 OpenAI。要将文字和语音对话切回 DeepSeek，请在 Agent 控制台的模型选择器中选择已配置的 DeepSeek 模型。切回 DeepSeek 会保留当前的语音过滤设置。通过模型选择器将文字和语音对话切换到 ChatGPT 时，守门员也会改用本地规则。

语音识别和合成可单独设置。例如，可以用 ChatGPT 对话，用 DeepSeek 识别语音和朗读回复。在支持的 Mac 上，点击 **使用本地语音** 可同时启用本地识别和合成。

登录排查、模型可用性和语音配置详见[快速上手指南](docs/site/guide/quickstart.md)。

---

## 系统架构与核心能力

<p align="center">
  <img src="docs/site/public/architecture-zh.png" width="940" alt="OhMyBeni 系统架构图">
</p>

- **开箱即用的原生多端应用与 7 页新手引导**：macOS 预编译发布与 iPhone/iPad 通用原生构建，首次启动可视化引导完成 SDK 配对、单密钥模型预设（百炼 Token Plan / 百炼 / DeepSeek / OpenRouter）与唤醒词录制。
- **解决单连接限制，多端同时在线**：由 `beni-daemon` 独占机器人的局域网端口（`TCP/UDP 1024`）并统一管理急停与工作模式，驾驶舱、AI 智能体与 ROS 2 节点同时在线互不打架。
- **纯 Rust 协议、H.265 实时视频与 50 Hz 控制**：单源 `spec/topics.yaml` 驱动全部 **89 项 SDK 主题** 与 49 条故障码，支持 `960×720 @ 60 fps` 主摄解码（Apple 平台走 VideoToolbox 硬解，CLI 走 FFmpeg）、14 颗眼灯动画与拥塞调度。
- **全双工语音、离线唤醒与快停打断**：整合 48 kHz Opus 扬声器播报、纯 Rust 回声消除（`crates/beni-aec`）、Sherpa-ONNX 离线关键词唤醒与 Silero VAD（`crates/beni-kws`），以及 `< 10 ms` 本地停止词急停。
- **抗打滑轮足里程计**：`crates/beni-odom` 基于 `Open-Beni` 几何尺寸用 15 维 ESKF 融合 100 Hz IMU 与 50 Hz 七关节编码器，带卡方打滑剔除并支持运行期热切换外部 VIO / SLAM。
- **零 C++ 依赖原生 ROS 2 DDS 桥接**：`crates/beni-ros2-bridge` 开箱提供 **36 路标准话题**（17 发布 / 19 订阅），已在 ROS 2 Humble（CycloneDDS / `rclpy` / `ros2cli`）双向测通。
- **面向家庭与陪伴场景的安全保护**：按令牌隔离 `debug`、`guardian`、`agent`、`child-surface` 四种角色，内置陪伴限速与 200 ms 断联软停，且 **语音永远不能解除急停**。

---

## 实景界面与截图

<table>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/dashboard-video-hud.png" alt="主摄实景画面叠加飞行姿态 HUD 与 3D 小窗">
      <br>
      <sub><b>主摄实景 + 飞行姿态 HUD</b>：叠加人工地平线、横滚/俯仰/航向读数、障碍距离、驾驶面板与左下角 3D 小窗（为保护隐私，画面为校园实景演示流）。</sub>
    </td>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/dsh-agent-cockpit.png" alt="macOS 桌面端内嵌 DeepSeek Harness Agent 控制台">
      <br>
      <sub><b>macOS 嵌入式 Agent 驾驶舱</b>：内置 DeepSeek Harness 0.2.2-rc.5 控制台，支持 <code>beni_look</code> 实时视觉附件回传与动作控制。</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/dsh-ipad-cockpit.png" alt="iPadOS 通用双摇杆与嵌入式 DSH 驾驶舱">
      <br>
      <sub><b>iPhone / iPad 通用原生应用</b>：触屏双摇杆驾驶舱、实时主摄画面、3D 数字孪生与嵌入式 DeepSeek Harness 一体化布局。</sub>
    </td>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/onboarding-welcome.png" alt="首次启动 7 页新手引导与实时 3D Beni 动画">
      <br>
      <sub><b>首次启动 7 页配置向导</b>：实时 3D Beni 动画展示核心能力，依次完成 SDK 配对、一键模型预设与唤醒词录制。</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/telemetry-handshake-eskf.png" alt="真机 G1-G5 握手管线与 15 维 ESKF 监控">
      <br>
      <sub><b>握手诊断与 15 维 ESKF 定位</b>：展示 375 ms 真机 G1–G5 建连耗时、运行期热切换定位后端、HMS 故障码与发送队列状态。</sub>
    </td>
    <td width="50%" valign="top">
      <img src="docs/site/public/shots/ros2-dds-monitor.png" alt="纯 Rust ROS 2 DDS 桥接实时监控">
      <br>
      <sub><b>ROS 2 DDS 实时监控</b>：实时查看 36 路标准话题频率、收发计数、主摄压缩图像帧率与外部 ROS 2 节点发现。</sub>
    </td>
  </tr>
</table>

---

## 目录结构与配套 Submodule

| 路径 | 语言 | 说明 |
| --- | --- | --- |
| [`apps/macos`](apps/macos) | Swift / AppKit | 独立自包含 macOS Apple Silicon 应用（发布为 `v0.1.1` DMG），内置 Rust 守护进程、ROS 2、便携 Node.js DSH、离线唤醒与 VideoToolbox |
| [`apps/ios`](apps/ios) | Swift / SwiftUI | 通用 iPhone & iPad 应用（iOS / iPadOS 18.0+），内置 `BeniMobile.xcframework`、`NodeMobile.xcframework`、离线唤醒与 VideoToolbox |
| [`apps/dashboard`](apps/dashboard) | TypeScript / React | 响应式 3D 与 HUD 驾驶舱、7 页新手引导、ROS 2 实时监控与 89 主题协议实验室 |
| [`crates/beni-mobile-ffi`](crates/beni-mobile-ffi) | Rust / C-FFI | 跨平台嵌入式守护进程 C-FFI 库（`include/beni_mobile.h`），驱动 macOS、iOS/iPadOS 与 Android 构建 |
| [`crates/beni-daemon`](crates/beni-daemon) | Rust | 常驻后台服务、只读探针 `probe` 与内置仿真器 `mock`，整合音视频、安全限速、ROS 2 托管、UDS 与 Axum HTTP/WS |
| [`crates/beni-protocol`](crates/beni-protocol) | Rust | 协议核心：单源 `spec/topics.yaml`（89 主题、49 条 HMS 码）、显式零值 Protobuf、64-bit 摇杆、双目 SEI 与 BodyProtocol 2.1 |
| [`crates/beni-transport`](crates/beni-transport) | Rust | 传输层：OpenSSL 3 TLS 1.3 外部 PSK、`zenoh 1.10` 回环泵、`str0m 0.26` WebRTC（含 `recvonly` SDP 清理） |
| [`crates/beni-aec`](crates/beni-aec) | Rust | 纯 Rust 16 kHz 声学回声消除与全双工插话检测 |
| [`crates/beni-kws`](crates/beni-kws) | Rust | Sherpa-ONNX 离线流式关键词唤醒与 Silero VAD 语音端点检测 |
| [`crates/beni-odom`](crates/beni-odom) | Rust | 可插拔轮足定位（15 维 ESKF `wheel_eskf`、运动学基线 `wheel_kinematic` 与外部 VIO `external`） |
| [`crates/beni-ros2-bridge`](crates/beni-ros2-bridge) | Rust | 纯 Rust 原生 ROS 2 DDS 桥接（36 路标准话题，内置托管或独立运行） |
| [`packages/dsh-mobile-runtime`](packages/dsh-mobile-runtime) | TypeScript / JS | 面向原生应用的纯 JS 嵌入式 DeepSeek Harness `0.2.2-rc.5` 运行时与回环大脑代理 |
| [`packages/clawspine-beni`](packages/clawspine-beni) | TypeScript | DeepSeek Harness / ClawSpine v2.1 具身插件（`UdsBodyClient`、`BeniEventBridge`、`BeniVoiceBridge`） |
| [`packages/protocol-ts`](packages/protocol-ts) | TypeScript | 共享 TS 协议常量、危险分级与 BodyProtocol 2.1 契约 |
| [`web`](web) 与 [`docs/site`](docs/site) | HTML / VitePress | 中英双语项目主页（[soar-lab.org/oh-my-beni/zh/](https://www.soar-lab.org/oh-my-beni/zh/)）与文档站（[soar-lab.org/oh-my-beni/docs/](https://www.soar-lab.org/oh-my-beni/docs/)） |
| [`third_party/ClawSpine`](third_party/ClawSpine) 与 [`Beni-SDK`](third_party/Beni-SDK) | Git Submodules | 锁定 [`NJU-SOARLAB/ClawSpine@v0.2.0`](https://github.com/NJU-SOARLAB/ClawSpine)（`DSH 0.2.2-rc.5`）与 [`Mondo-Robotics/Beni-SDK`](https://github.com/Mondo-Robotics/Beni-SDK) |

---

## 当前实测状态（`v0.1.1`）

| 模块 | 仿真与自动化测试 | 真机实测状态 |
| --- | --- | --- |
| G1–G6 局域网建连（TLS 1.3 PSK / Zenoh / WebRTC / 遥测） | 通过 | **真机已测通**（建连 375–495 ms，RTT 8–11 ms） |
| G8a 主摄 H.265 实时解码与 MJPEG 视频流 | 通过 | **真机已测通**（`960×720 @ 60 fps`） |
| 新手引导与单密钥 Token Plan 大脑 / ASR / TTS | 通过 | 引导流程已通过验收；非 DeepSeek 方案真机完整语音对话与 iPhone/iPad 真机引导待实测 |
| G7 语音播报、分层语音交互与纯 Rust AEC | 通过 | 语音交互已跑通；跨设备回声消除持续调优中 |
| 15 维 ESKF 轮足里程计（`crates/beni-odom`）与 100 Hz IMU FFT | 通过（MuJoCo 4.0 10 场景 + FFT 单测） | **真机已验证**（固件 `hex:1a0c0301`，50 Hz 7 关节编码器 + 100 Hz IMU 交错，默认极性 `cos=+0.993`）；真值对照精标待后续迭代 |
| 纯 Rust ROS 2 DDS 桥接（36 路话题） | 通过（ROS 2 Humble 14/14 双向） | 真机只读遥测已通；物理运动下行与 RViz2 图像待现场确认 |
| G8b 双目拼接流（`version=2`）与 SEI | 离线单测通过 | **真机已测通**（固件 `hex:1a0c0301`，`640×960 @ 30 fps`，左右眼 SEI 同步 ~20 μs 且与 IMU/编码器同源单调时钟） |

> **安全提醒**：做真机运动测试前请把机器人放在空旷地面，并由监护人拿好 **物理遥控器**——它是唯一真正独立于网络的硬件急停。切勿提交 `secrets/` 目录下的任何文件。

---

## 版本发布、项目主页与文档

- **最新版本**：**[OhMyBeni `v0.1.1`（macOS Apple Silicon DMG）](https://github.com/NJU-SOARLAB/oh-my-beni/releases/latest)** · 变更记录见 [`CHANGELOG.md`](CHANGELOG.md)
- **项目主页**：**[soar-lab.org/oh-my-beni/zh/](https://www.soar-lab.org/oh-my-beni/zh/)**
- **工程文档站**：**[soar-lab.org/oh-my-beni/docs/](https://www.soar-lab.org/oh-my-beni/docs/)**
  - [安装与多端构建指南（macOS Release、iPhone/iPad、Android Agent 提示词）](https://www.soar-lab.org/oh-my-beni/docs/guide/apps.html)
  - [Day-1 真机 Bring-up 手册与新手引导（G0–G10）](https://www.soar-lab.org/oh-my-beni/docs/guide/quickstart.html)
  - [ROS 2 接入与使用指南](https://www.soar-lab.org/oh-my-beni/docs/guide/ros2.html)
  - [系统架构与设计](https://www.soar-lab.org/oh-my-beni/docs/reference/architecture.html)
  - [真机建连与视频预览排坑手册（G0–G8）](https://www.soar-lab.org/oh-my-beni/docs/reference/connection-pitfalls.html)
  - [轮足里程计与 15 维 ESKF](https://www.soar-lab.org/oh-my-beni/docs/reference/odometry.html)
  - [ADR 决策记录与 Beni 协议核查](https://www.soar-lab.org/oh-my-beni/docs/spec/adr-and-protocol.html)

---

## 致谢与开源协议

- 3D Beni 数字孪生模型与 14-LED 眼灯着色器改编自 MIT 开源项目 [`vinaybothra/beni-3d-web`](https://github.com/vinaybothra/beni-3d-web)。
- 轮足尺寸常量参考 [`Mondo-Robotics/Open-Beni`](https://github.com/Mondo-Robotics/Open-Beni)（MIT），通信协议参考 [`Mondo-Robotics/Beni-SDK`](https://github.com/Mondo-Robotics/Beni-SDK)。
- 具身智能体底座配套开源项目 [`NJU-SOARLAB/ClawSpine`](https://github.com/NJU-SOARLAB/ClawSpine)（`v0.2.0`，LGPL-3.0）与 DeepSeek Harness `0.2.2-rc.5`；文档工作流采用 [`NJU-SOARLAB/soar-devflow`](https://github.com/NJU-SOARLAB/soar-devflow)。完整第三方声明见 [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md)。
- 本项目基于 **[GNU LGPL-3.0-or-later](LICENSE)** 协议开源（补充 GPLv3 条款见 [`COPYING`](COPYING)）。

---

## 引用方式

如果你在科研论文、实验演示或工程项目中使用了 **OhMyBeni**，欢迎按以下方式引用本开源项目（也可直接点击 GitHub 右侧栏 **Cite this repository**，由 [`CITATION.cff`](CITATION.cff) 自动提供）：

```bibtex
@misc{xu2026ohmybeni,
  author       = {Xu, Hao},
  title        = {{OhMyBeni}: Open-Source Cross-Platform {Rust} Stack and Native Apps for Wheel-Legged Robots},
  year         = {2026},
  howpublished = {\url{https://github.com/NJU-SOARLAB/oh-my-beni}},
  note         = {Project homepage: \url{https://www.soar-lab.org/oh-my-beni/}}
}
```

**纯文本引用：**

> Hao Xu, "OhMyBeni: Open-Source Cross-Platform Rust Stack and Native Apps for Wheel-Legged Robots," GitHub repository, 2026. https://github.com/NJU-SOARLAB/oh-my-beni
