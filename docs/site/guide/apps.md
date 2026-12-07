---
translationKey: guide/apps
sourceRevision: 1
---

# 安装与多端构建指南（macOS / iPhone / iPad / Android）

本指南面向希望直接上手控制 **Mondo Beni** 的所有用户与开发者。当前版本为 **`v0.1.1`**，推荐优先使用**原生 App** 体验完整的 3D 与实景 HUD 驾驶舱、内嵌 DeepSeek Harness 语音智能体、离线关键词唤醒以及首次启动 7 页配置向导：macOS（Apple Silicon）可直接下载预编译 Release 开箱即用；macOS、iPhone 与 iPad 均已具备端到端的一键源码编译路径；Android 则推荐直接把下文提示词发给你的 Coding Agent，让 Agent 复用仓库现有的 Rust FFI 与前端底座为你编译安装 APK。

## 平台支持与获取方式 {#platforms}

```mermaid
flowchart LR
  User["选择你的设备"] --> MacRel["macOS Apple Silicon<br/>下载 v0.1.1 预编译 DMG"]
  User --> MacSrc["macOS Apple Silicon<br/>scripts/macos/build_macos_all.sh"]
  User --> IosSrc["iPhone / iPad<br/>scripts/ios/build_ios_all.sh"]
  User --> AndAgent["Android<br/>复制提示词交给 Coding Agent 编译"]
  MacRel --> Onboard["首次启动 7 页新手引导<br/>配对 Beni + 填模型 Key + 录唤醒词"]
  MacSrc --> Onboard
  IosSrc --> Onboard
  AndAgent --> Onboard
```

| 平台 | 推荐获取方式 | 构建状态 | 内置能力 |
| --- | --- | --- | --- |
| **macOS（Apple Silicon，15.0+）** | 直接下载 **[`v0.1.1` Release DMG](https://github.com/NJU-SOARLAB/oh-my-beni/releases/latest)**，或本地脚本编译 | 预编译发布 & 现成编译路径 | 自包含 Rust 守护进程、原生 ROS 2 DDS 桥接、内嵌 DSH `0.2.2-rc.5`、Sherpa-ONNX 离线唤醒、VideoToolbox H.265、局域网多端访问 |
| **iPhone / iPad（iOS / iPadOS 18.0+）** | 使用 Mac 运行 `scripts/ios/build_ios_all.sh` 自行编译并直装真机 | 现成编译与 CLI 直装路径 | 通用单包支持 iPhone + iPad 双摇杆驾驶舱、内嵌 Rust 守护进程、`NodeMobile` 精简 DSH、Sherpa-ONNX 离线唤醒、VideoToolbox H.265 |
| **Android（13+ / arm64-v8a）** | 克隆仓库后，把下方提示词发给你的 Coding Agent 自动编译 APK | Agent 辅助编译（复用共享底座） | 直接复用 `crates/beni-mobile-ffi`、`apps/dashboard` 触屏界面与 `packages/dsh-mobile-runtime` |
| **Linux / 命令行开发机** | 源码编译 `beni-daemon`（见 [Day-1 真机 Bring-up 手册](./quickstart.md)） | 现成源码编译路径 | 无界面常驻守护进程、只读探针 `probe`、M2 仿真器、纯 Rust ROS 2 DDS 桥接与浏览器驾驶舱 |

## 方式一：直接下载预编译 macOS App（v0.1.1，开箱即用） {#macos-release}

如果你使用 **Apple Silicon（M1/M2/M3/M4）Mac** 且系统为 **macOS 15.0 及以上**，无需安装 Rust、Xcode、Node.js 或 Homebrew 依赖，直接从 GitHub Releases 下载独立安装包即可运行。

1. 前往 **[GitHub Releases（`v0.1.1`）](https://github.com/NJU-SOARLAB/oh-my-beni/releases/tag/v0.1.1)**（或随时访问 **[Latest Release](https://github.com/NJU-SOARLAB/oh-my-beni/releases/latest)**）下载 `OhMyBeni-0.1.1-macOS-arm64.dmg`（可选同时下载 `OhMyBeni-0.1.1-macOS-arm64.dmg.sha256`）。
2. （可选）校验安装包完整性：
   ```bash
   shasum -a 256 -c OhMyBeni-0.1.1-macOS-arm64.dmg.sha256
   ```
3. 双击打开 DMG，将 `OhMyBeni.app` 拖入右侧 `Applications`（应用程序）文件夹。
4. **首次打开去除隔离属性（重要）**：`v0.1.1` 预编译包使用 ad-hoc 签名，尚未经过 Apple 公证（Notarization）。从浏览器下载后直接双击可能会看到「已损坏，无法打开」或「无法验证开发者」提示，在终端执行一次以下命令即可正常打开：
   ```bash
   xattr -dr com.apple.quarantine /Applications/OhMyBeni.app
   ```
   也可以在「系统设置 → 隐私与安全性」底部点击「仍要打开」。
5. 启动 `OhMyBeni.app`，在系统弹窗中允许**局域网**与**麦克风**权限（离线语音识别权限按需允许）。应用首次启动会自动进入 7 页新手引导，带你粘贴 Mondo App 配对 JSON、一键选择基础模型服务并录制唤醒词；向导详情见 [用 App 引导完成首次配置](./quickstart.md#app-onboarding)。

![OhMyBeni 首次启动新手引导：实时 3D Beni 动画与功能速览](/shots/onboarding-welcome.png)

**预期结果**：`OhMyBeni.app` 在无外部依赖环境下自动拉起内嵌 Rust `beni-daemon`、ROS 2 DDS 桥接与内嵌 DeepSeek Harness，完成引导后即可在主界面查看实景 HUD、3D 数字孪生并与 Beni 语音对话。

## 方式二：自行编译 macOS App {#build-macos}

如需修改源码、自定义 `SOUL.md` 或本地打包最新主干版本，仓库已提供完整的六步一键构建脚本 `scripts/macos/build_macos_all.sh`。

### 编译前提

- Apple Silicon Mac（`arm64`，macOS 15.0+）与完整 **Xcode**（命令行工具指向 Xcode：`xcode-select -p`）
- **Rust** `>= 1.85`（默认工具链包含 `aarch64-apple-darwin`）、**Node.js** `>= 22`、**Python 3**
- Homebrew 系统库：
  ```bash
  brew install openssl@3 opus pkg-config cmake
  ```

### 一键编译与打包

```bash
git clone --recurse-submodules https://github.com/NJU-SOARLAB/oh-my-beni.git
cd oh-my-beni
npm install

# 全量编译 Rust BeniMobile.framework（含 ROS 2 与静态 OpenSSL 3）、打包便携 Node.js 与 DSH、
# 生成 Xcode 工程、产出 Release App + DMG，并安装到 /Applications 且固定到 Dock
bash scripts/macos/build_macos_all.sh

# 若只需生成构建产物，不安装到 /Applications 与 Dock：
bash scripts/macos/build_macos_all.sh --no-install
```

脚本执行完毕后会校验所有二进制均不依赖 `/opt/homebrew` 或 `/usr/local` 动态库（`otool -L`）并通过 `codesign --verify --deep --strict`，最终产物位于：

- 独立应用：`apps/macos/build/Release/OhMyBeni.app`
- 分发镜像：`apps/macos/build/OhMyBeni-macOS-arm64.dmg`

![OhMyBeni 桌面端 DeepSeek Harness Agent 控制台与实景 HUD 驾驶舱](/shots/dsh-agent-cockpit.png)

## 方式三：自行编译 iPhone / iPad App（iOS / iPadOS 通用包） {#build-ios}

`apps/ios/` 是一个同时适配 **iPhone 与 iPad**（`TARGETED_DEVICE_FAMILY = "1,2"`，iOS / iPadOS 18.0+）的通用原生应用，内置完整 Rust `BeniMobile.xcframework`、`NodeMobile.xcframework`（内嵌精简 DSH）、Sherpa-ONNX 离线唤醒模型与双摇杆触屏驾驶舱。仓库提供全自动 CLI 构建与真机部署链路，全程无需手动打开 Xcode。

![OhMyBeni iPadOS 横屏双摇杆驾驶舱与嵌入式 DeepSeek Harness 控制台](/shots/dsh-ipad-cockpit.png)

### 编译前提

1. 安装 **Xcode** 的 Mac，并在 **Xcode → Settings → Accounts** 登录一个 Apple ID（个人免费 Apple ID 可本地签名真机运行 7 天；付费 Apple Developer 账号有效期 1 年）。
2. 安装 Rust iOS 交叉编译目标与基础工具：
   ```bash
   rustup target add aarch64-apple-ios aarch64-apple-ios-sim
   brew install cmake
   ```
3. 准备好 **iOS / iPadOS 18.0+** 真机，在手机或平板上开启「设置 → 隐私与安全性 → 开发者模式」，通过数据线或同一局域网与 Mac 完成信任配对（可用 `xcrun devicectl list devices` 确认设备可见）。

### 一键编译并直装到已连接的 iPhone / iPad

```bash
git clone --recurse-submodules https://github.com/NJU-SOARLAB/oh-my-beni.git
cd oh-my-beni
npm install

# 自动交叉编译静态 OpenSSL 3.5.0 与 Rust BeniMobile.xcframework、拉取 NodeMobile、
# 打包前端与内嵌 DSH 资源、生成 Xcode 工程，并直接编译安装到所有已连接的 iPhone / iPad
bash scripts/ios/build_ios_all.sh
```

常用参数与注意事项：

- **只生成工程与框架、暂不安装真机**：运行 `bash scripts/ios/build_ios_all.sh --no-install`，之后可随时用 `bash scripts/ios/deploy_ios_devices.sh`（支持 `--device iPad`、`--config Release`、`--no-launch`）单独部署，或打开 `apps/ios/OhMyBeni.xcodeproj` 在 Xcode 中运行。
- **签名 Team ID 与 Bundle ID**：`scripts/ios/generate_xcodeproj.py` 会自动读取本机 Xcode 中的 `DEVELOPMENT_TEAM`，也支持显式指定 `OHMYBENI_DEVELOPMENT_TEAM=<TEAM_ID>` 或运行 `python3 scripts/ios/generate_xcodeproj.py --team <TEAM_ID>`。如果使用个人 Apple ID 编译时提示 `com.soarlab.ohmybeni` 已被其他团队占用，把 `scripts/ios/generate_xcodeproj.py` 中的 `PRODUCT_BUNDLE_IDENTIFIER` 和 `scripts/ios/deploy_ios_devices.sh` 中的 `BUNDLE_ID` 改成你自己的反向域名（例如 `com.yourname.ohmybeni`）即可。
- **首次在真机上信任证书**：使用个人签名首次安装后，若点开图标提示「未受信任的开发者」，前往 iPhone / iPad 的「设置 → 通用 → VPN 与设备管理」信任对应开发者证书后即可启动。

## 方式四：Android App（发一段提示词给你的 Coding Agent） {#build-android}

`v0.1.1` 暂未预编译 Android APK，但仓库已经把跨平台核心能力全部抽离就绪：纯 Rust 移动端守护库与 C-FFI（`crates/beni-mobile-ffi/include/beni_mobile.h`）、触屏响应式 Web 驾驶舱（`apps/dashboard/`）、纯 JS 嵌入式 DSH 运行时（`packages/dsh-mobile-runtime/`）以及 Sherpa-ONNX 离线唤醒模型（`scripts/fetch_sherpa_kws.sh`）。

如果你需要在 Android 手机或平板上使用 OhMyBeni，只需克隆本仓库，然后把下面这段提示词直接发给你常用的 Coding Agent（如 Claude Code、Codex、Antigravity、Cursor 等），让 Agent 参考 `apps/ios/` 为你搭建并编译安装 Android APK：

```text
请在本 OhMyBeni 仓库中新增 `apps/android/` 原生 Android（Kotlin + Gradle，minSdk 33 / arm64-v8a）应用并编译出可安装的 APK（如果检测到已通过 adb 连接的安卓设备，顺便执行 `adb install -r` 安装）。请严格复用仓库现有跨平台底座，不要重写核心协议与前端：

1. **Rust 核心与 JNI 桥接**：参考 `crates/beni-mobile-ffi/include/beni_mobile.h` 与 `apps/ios/Sources/BeniDaemonBridge.swift`，为 `aarch64-linux-android` 交叉编译 `crates/beni-mobile-ffi`（静态链接 Android arm64 OpenSSL 3，必要时在 `crates/beni-mobile-ffi` 增加轻量 JNI 导出或通过 JNA/JNI C 胶水层调用 `beni_mobile_start` / `beni_mobile_http_port` / `beni_mobile_dsh_env_json` / `beni_mobile_push_decoded_jpeg` / `beni_mobile_complete_tts` / `beni_mobile_complete_asr` / `beni_mobile_register_embedded_dsh` / `beni_mobile_on_lifecycle` / `beni_mobile_stop`），将 `libbeni_mobile_ffi.so` 打入 `jniLibs/arm64-v8a/`。
2. **静态资源与 WebView 驾驶舱**：构建 `packages/protocol-ts`、`packages/clawspine-beni`、`apps/dashboard`，把 `apps/dashboard/dist`、`SOUL.md` 与 `scripts/fetch_sherpa_kws.sh` 拉取的 `models/kws` 打包到 App 私有目录并在启动前导出 `BENI_KWS_MODEL_DIR`；参考 `apps/ios/Sources/CockpitWebView.swift` 用全屏 Android `WebView` 加载 `http://127.0.0.1:<port>/`，注入兼容的 `window.__OHMYBENI_NATIVE__` JS 桥（`platform: "android"`、触觉反馈、屏幕方向、麦克风控制、Key/偏好存储，并将 `ohmybeni.onboardingDone` 持久化在 `SharedPreferences` 中）。
3. **硬件视频、音频与内嵌 DSH**：
   - 参考 `apps/ios/Sources/VideoToolboxDecoder.swift`，用 Android `MediaCodec`（`video/hevc`）解码 `on_h265` 回调送入的 Annex-B 码流并回传 JPEG 给 `beni_mobile_push_decoded_jpeg`；
   - 配置 `INTERNET`、`ACCESS_NETWORK_STATE`、`CHANGE_WIFI_MULTICAST_STATE`、`RECORD_AUDIO` 与前台服务权限，接通麦克风权限与可选的 Android `TextToSpeech` / `SpeechRecognizer` 回调；
   - 参考 `apps/ios/Sources/EmbeddedDshRuntime.swift` 与 `scripts/ios/stage_ios_resources.sh`，集成 `nodejs-mobile` Android `arm64-v8a` 运行 `packages/dsh-mobile-runtime/src/mobile-dsh-boot.mjs`（注入 `DSH_HOME`、`OHMYBENI_UDS_PATH`、`OHMYBENI_DAEMON_URL`、`OHMYBENI_CONSOLE_TOKEN`、`OHMYBENI_CONSOLE_PORT=0`、`OHMYBENI_OMNI_BRIDGE_TOKEN`、`BENI_SOUL_PATH`）。
4. **验证与交付**：构建 Debug/Release APK，确认应用启动后不崩溃、成功拉起本地守护进程并加载首次启动引导页，最后汇报 APK 路径、已验证项与未验证局限。
```

> **提示**：执行前请确保本机已安装 Android Studio / Android SDK（含 NDK）、`cargo-ndk` 与 Rust 目标 `aarch64-linux-android`（`rustup target add aarch64-linux-android`），或者直接让 Agent 帮你检查并安装缺失工具链。

## 简单版本管理约定 {#versioning}

OhMyBeni 从 **`v0.1.0`** 起采用轻量的语义化版本管理：

- **版本号规范**：遵循 `v<major>.<minor>.<patch>`（当前为 `v0.1.1`，与 `Cargo.toml`、`package.json`、macOS/iOS `CFBundleShortVersionString` 保持一致）。
- **发版内容**：每个正式版本在 `main` 上打带注释的 Git Tag（如 `v0.1.1`），并在 [GitHub Releases](https://github.com/NJU-SOARLAB/oh-my-beni/releases) 发布可开箱使用的预编译 macOS Apple Silicon DMG 镜像与 `.sha256` 校验文件；变更记录维护在仓库根目录的 `CHANGELOG.md`。
- **端侧实测边界**：`v0.1.1` 冻结了当前已提交的全部功能；各模块在真机与仿真上的具体验证边界与待人工验收项见 [Day-1 真机 Bring-up 手册](./quickstart.md#app-onboarding) 与 [系统架构与设计](../reference/architecture.md#verification)。

## 出了问题怎么办 {#troubleshooting}

| 现象 | 可能原因 | 处理方法 |
| --- | --- | --- |
| macOS 双击 DMG 安装的 App 提示「已损坏」或「无法验证开发者」 | `v0.1.1` 预编译包为 ad-hoc 签名，被浏览器打上了 `com.apple.quarantine` 隔离标记 | 在终端执行 `xattr -dr com.apple.quarantine /Applications/OhMyBeni.app` 后重新打开 |
| macOS App 无法发现或连接局域网里的 Beni | 系统局域网权限未开启、防火墙拦截 UDP 1024，或开启了全局 VPN | 在「系统设置 → 隐私与安全性 → 局域网」允许 OhMyBeni；暂时关闭 VPN 后重试 |
| macOS 自行编译提示找不到 OpenSSL 静态库 | 未安装 Homebrew `openssl@3` 或 `OPENSSL_DIR` 指向错误 | 执行 `brew install openssl@3 opus pkg-config cmake` 后重跑 `bash scripts/macos/build_macos_all.sh` |
| iOS 编译提示缺少签名证书或 Bundle ID 不可用 | Xcode 未登录 Apple ID，或免费个人账号与默认 Bundle ID `com.soarlab.ohmybeni` 冲突 | 在 Xcode Settings → Accounts 登录账号；按需传 `--team <TEAM_ID>` 并修改 `scripts/ios/generate_xcodeproj.py` 与 `deploy_ios_devices.sh` 中的 Bundle ID |
| iPhone / iPad 安装后点开提示「未受信任的开发者」 | 个人开发者证书首次安装需手动信任 | 打开设备「设置 → 通用 → VPN 与设备管理」，选择对应开发者账号点击「信任」 |

## 原理与相关说明

- App 首次启动后的 7 页配置向导、Mondo SDK 配对导出与单密钥模型配置见 [Day-1 真机 Bring-up 手册（新手引导与 G0–G10）](./quickstart.md#app-onboarding)。
- macOS / Linux 接入外部 ROS 2 Humble / Jazzy、RViz2 与 Nav2 见 [ROS 2 接入与使用指南](./ros2.md#prerequisites)。
- 跨平台 Rust 底座、移动端 FFI、安全包络与 DeepSeek Harness / ClawSpine 分层架构见 [系统架构与设计](../reference/architecture.md#overview)。
