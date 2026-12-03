---
translationKey: reference/architecture
sourceRevision: 7
---

# OhMyBeni 系统架构与设计

本页介绍 OhMyBeni 的跨平台架构设计，涵盖 Rust 协议与后台服务、语音交互、Web 驾驶舱，以及 DeepSeek Harness / ClawSpine v2.1 的接入边界。目前 **全栈代码已落地，M2 线级仿真、跨语言端到端测试与真机 G1–G8a 联调均已跑通**；上游依赖仓库 [`NJU-SOARLAB/ClawSpine`](https://github.com/NJU-SOARLAB/ClawSpine)（锁定 `v0.2.0`，配套 `DSH 0.2.2-rc.5`）与 [`Mondo-Robotics/Beni-SDK`](https://github.com/Mondo-Robotics/Beni-SDK) 通过 `.gitmodules` 作为 HTTPS Git Submodule 挂载在 `third_party/` 下。

## 概述与设计边界 {#overview}

![OhMyBeni 系统架构图](/architecture-zh.png)

整套设计的核心可以归结为四点：**用单独的常驻 Rust 服务 `beni-daemon` 独占 Beni 的局域网 SDK 连接并统一管安全与急停；保留不依赖 DeepSeek Harness 的独立 Web 驾驶舱，方便首次真机排障；用一个主认知大模型搭配本地确定性快停和语音回声消除，保证交互既流畅又安全；同时把通用的机器人接入协议沉淀到开源仓库 ClawSpine 中，而不是为 Beni 另造私有运行时**。

这套架构受三条来自 Beni 硬件与协议的硬约束驱动：

1. **单客户端独占**：`Beni-SDK/README.md` 明确规定机器人同一时间只接受 **1 个** SDK 客户端连接。独立调试 Dashboard、ClawSpine/DSH Agent 与语音快反射绝不能各自直连机器人，必须统一经由一个常驻 `beni-daemon` 复用连接，并由 daemon 持有模式与暂停状态的唯一权威。
2. **共享单有序通道的实时约束**：摇杆指令（`app/cmd/rc/joystick`）有 500 ms 失联保护，需稳定 50 Hz 发送；下行语音（`app/data/audio/playback_data`）要求每 20 ms 发送一帧 48 kHz 单声道 Opus 载荷；两者还与 14 颗 RGBW 灯控、业务 RPC 共用同一条可靠有序 WebRTC DataChannel（`beni`）。
3. **音频能力单向不对称**：扫描协议手册全部 85 项 topic 后确认，SDK 具备完整的扬声器下行通路，但**完全不提供机器人麦克风音频上行流**（仅在 `device/status/mic/status` 上报 0–100 dBFS 峰值电平）。因此“先通过 SDK 说人话”可在 Day-1 打通，而陪伴交互的“听”现阶段必须通过主机侧外置麦克风解耦接入。

**非目标声明**：本仓库不尝试替代机器人固件内部的平衡与避障控制器（L0），不强行给无 SLAM/位姿的 Beni 伪造世界坐标，也不把 50 Hz 实时链路、PSK-TLS 或 WebRTC 塞进 DSH 的 Node 事件循环。

## ClawSpine 升级定位与两仓库边界 {#clawspine-decision}

相比在 OhMyBeni 内部复制一套私有 DSH 运行时，我们决定**直接把 ClawSpine 升级为真正跨形态通用的 Robot Harness（v2.1 / `@clawspine/operate`）**，从根上消除现有通用性瓶颈与奇怪限制，同时保持对 PiPER 双臂与 G1/RoboDojo 的完整向后兼容。

### 需要升级消除的核心限制（详规见 RFC）

- **标准安装会污染同 profile 其他会话**：旧 `@clawspine/dsh-bundle` 禁用了 `llm-deepseek`，`native.ts` 在全局 host 注册工具，`event-bridge.ts` 把首个 agent 视为主 agent 且全局跑快停正则。升级后新增 `@clawspine/operate`（host/agent/client 拆分、`insert`-only patch、事件与快停按会话作用域隔离）。
- **暂停状态双真相源**：旧 `native.ts` 自持本地闩锁，与多客户端共享的常驻 daemon 冲突。升级后确立 **daemon 为暂停/模式唯一权威**，runtime 仅作投影，并补齐属主断连软停与“语音永不可解除急停”原则。
- **运行时与版本耦合**：经 npm 核查 `@deepseek-ai/dsh` 当前最新稳定版即 `0.2.2-rc.5`（不盲升不稳定 alpha），升级重点是放宽 `engines.node` 到 `>=22`、拆分 lockfile 校验与对外 `peerDependencies` 范围、移出 3 个硬依赖 DSH 包、并用真实 `cwd` + `ctx.connection.fetch.register` 消除对两个 rc.5 上游补丁的依赖。
- **跨形态与无世界坐标兼容**：Beni 走 **`UdsBodyClient (connectOnly) → mountBodyPlugin`**（与 PiPER 同架构，不串联双调度器），新增 `BodyProtocol 2.1`（`localization`、`modalities`、`authorization`、`speech` 通道、一致性测试套件）；`MobileBodyAdapter` 另行内核化为 `body-kernel` 并支持无 `pose` 机体与自定义技能。

完整 6 个 PR 清单、源码位置对照、兼容承诺与 7 项验证门禁见 [ClawSpine 通用化升级方案（RFC）](../spec/clawspine-upgrade-rfc.md#pr-plan)。

### 两仓库清晰切分

| 维度 | ClawSpine（上游通用底座） | OhMyBeni（Beni 专属工程） |
| --- | --- | --- |
| 协议与运行时 | `BodyProtocol 2.1`、一致性套件、`UdsBodyClient`、`EventBridge`、`voice-bridge`、`@clawspine/operate` | `beni-daemon`（实现 BodyProtocol 2.1 服务端）+ 平台配置行 + 儿童陪伴人设 |
| 底层链路与控制 | 不碰硬件私有协议 | PSK-TLS、Zenoh 回环泵、WebRTC H.265/SEI、85 项 `topics.yaml`、Mixer、TxScheduler、L1 Governor |
| 界面与交互 | `@clawspine/dsh-ui` 通用 operate 面板注册表与 `BodyViewSource` | 零 DSH 依赖的独立调试 Dashboard（`debug` 面板）+ 注册进 ClawSpine 的 Beni operate/监护人面板 |

## 分层数据流与 L0 传输栈 {#dataflow}

系统按“唯一常驻 `beni-daemon` + 清晰接缝 + 独立调试台 & 标准 ClawSpine 插件”组织，核心数据流如下：

```mermaid
flowchart TB
  subgraph Robot["Mondo Beni 机器人 (L0 固件)"]
    TLS["TCP 1024: TLS 1.3 外部 PSK + 信令 Zenoh"]
    RTC["UDP 1024: WebRTC (DataChannel 'beni' + H.265 主摄/双目)"]
  end

  subgraph Daemon["beni-daemon (跨平台 Rust 守护进程，独占 SDK 会话与暂停权威)"]
    L0_TLS["L0: OpenSSL 3 原生 TLS 1.3 外部 PSK + Zenoh 1.10 回环泵"]
    L0_RTC["L0: str0m WebRTC (H.265 主摄/双目 SEI + 'beni' DataChannel)"]
    L1["L1: beni-protocol (89 主题 spec/topics.yaml + 显式存在 Protobuf + 16B Attachment)"]
    TX["TxScheduler: 拥塞分级降级 (Green/Yellow/Orange/Red)"]
    L2["L2: BeniCore + HMS 状态机 + JoystickMixer(50Hz) + libopus 48kHz AudioEngine + 14-LED"]
    GOV["L3 安全包络 Governor: 陪伴限速/禁特技/近距钳制/200ms Deadman/角色隔离/断连软停"]
    API["L4 本地接口: Axum HTTP/WS (apps/dashboard) + UDS NDJSON (BodyProtocol 2.1 + speech)"]

    L0_TLS --> L0_RTC
    L0_RTC <--> L1
    L1 <--> TX
    TX <--> L2
    L2 <--> GOV
    GOV <--> API
  end

  subgraph Consumers["多消费者与权限隔离"]
    DASH["apps/dashboard (语音优先 + 89 主题调试台，debug/guardian 角色)"]
    CS["packages/clawspine-beni (TypeScript DSH 插件: UdsBodyClient + EventBridge + VoiceBridge)"]
    MIC["语音入口 (浏览器麦 / 外置麦 / 停止词 <10ms 快路径)"]
  end

  TLS <--> L0_TLS
  RTC <--> L0_RTC
  API <--> DASH
  API <--> CS
  MIC --> API
```

### 跨平台工程分层：Rust 协议与实时底座 + TypeScript DSH/UI

为保证代码在 macOS（arm64）与 Linux（x86_64/arm64 边缘板卡）间零差异部署，我们将协议编解码与实时控制底座全面落地在 **Rust Workspace（`crates/`）**，将与 DeepSeek Harness 强亲和的插件及界面全面落地在 **TypeScript Workspace（`packages/`、`apps/`）**，上游参考克隆隔离在 `third_party/`（已 `.gitignore`）：

1. **`crates/beni-protocol`（纯 Rust 协议库）**：由 `scripts/extract_topics.py` 从 `third_party/Beni-SDK/docs/` 提取生成的 `spec/topics.yaml`（**89 项主题**、8 个复合结构体、49 条 HMS 故障码）驱动，内置显式零值 presence Protobuf 编解码、无 header 的 `RcJoystick` 64 位位域打包、`PayloadI2cTransferReq` 128B 补零 vs `AudioPlaybackData` 严禁补零、`wifi_scan_rsp.recent_psk` 强制脱敏、H.265 双目 SEI RBSP 去防竞争解析、`HmsSyncState` 增量状态机及 BodyProtocol 2.1 类型。
2. **`crates/beni-transport`（纯 Rust 传输栈）**：通过 OpenSSL 3 原生 RFC 8446 回调实现 `TLS_AES_128_GCM_SHA256` 外部 PSK（校验 `session_reused=true` 且无对端证书）；通过官方 `zenoh 1.10` 本地回环字节泵透传信令与业务会话；通过 `str0m 0.26`（`openssl` feature）原生启用 H.265 接收轨、局域网 IPv4 候选与 `beni` DataChannel，暴露 `buffered_amount()` 与 PLI 关键帧请求。
3. **`crates/beni-daemon`（常驻进程 + Day-1 探针 + M2 仿真机器人）**：承载 50 Hz 单写者摇杆混控、14-LED RGBW 动画引擎、`libopus` 48 kHz 20 ms 语音下行（支持离线 `macos_say` / Linux `espeak-ng` / HTTP TTS / 1 kHz 校准音与流式分句打断）、`TxScheduler`、可加载定位宿主 `LocalizationHost`（通过可选 feature `builtin-odom` 挂载独立定位 crate `crates/beni-odom`，默认交付 15 维 ESKF，支持运行期热切换/卸载与外部 VIO 注入，设计细节与 MuJoCo 仿真对比见 [轮足里程计与可加载定位（15 维 ESKF）](./odometry.md)）、BodyProtocol 2.1 UDS NDJSON 服务端与 Axum HTTP/WS 服务（同时托管 `apps/dashboard/dist`）。
4. **`crates/beni-odom` 与 `crates/beni-ros2-bridge`（可插拔定位与纯 Rust ROS 2 桥接）**：`beni-odom` 提供 `wheel_eskf`（15 维 ESKF 交付默认）、`wheel_kinematic`（运动学互补基线对照）与 `external` 三个可加载定位模块；`beni-ros2-bridge` 基于 `ros2-client` + `rustdds` 零 C++ 依赖桥接 `/beni/odom`、`/tf`、`joint_states`、双 IMU 与双向控制话题。
5. **`packages/protocol-ts` 与 `packages/clawspine-beni`（TypeScript DSH 生态）**：共享由同一 `spec/topics.yaml` 生成的 TS 常量与 BodyProtocol 2.1 契约，提供 `insert`-only 的 `cordis.patch.yml`、`UdsBodyClient`（`connectOnly`/`spawn` + v2.1 协商 + 断线重连）、会话隔离的 `BeniEventBridge`、流式语音 `BeniVoiceBridge` 及无全局 CSS 污染的 DSH 状态面板。
6. **`crates/beni-mobile-ffi`、`crates/beni-kws`、`packages/dsh-mobile-runtime` 与原生端壳（`apps/macos`、`apps/ios`）**：将 `beni-daemon`、`beni-odom`、`beni-aec`、`beni-kws`（Sherpa-ONNX 离线流式关键词唤醒 + Silero VAD）以及 macOS 下的纯 Rust ROS 2 DDS 封装为统一 C-FFI（`crates/beni-mobile-ffi/include/beni_mobile.h`），搭配纯 JS 精简 DSH 运行时与原生硬件 H.265 解码/音视频壳，分别交付预编译 **`v0.1.0` macOS Apple Silicon 独立 App** 与 **iPhone / iPad 通用源码构建包**，并可直接作为 Android Coding Agent 辅助编译的跨平台底座（安装与编译方式见 [安装与多端构建指南](../guide/apps.md#platforms)）。

### 单有序 DataChannel 拥塞治理（`TxScheduler`）

50 Hz 摇杆、50 Hz Opus 音频（合计正常带宽低于 15 kB/s）与 14 颗 LED 共用一条可靠有序通道，Wi-Fi 丢包会触发队头阻塞。字节一旦进入 Zenoh/TCP/SCTP 缓冲便无法撤回，因此所有 `zenoh.put` 必须经过唯一准入点 `TxScheduler`，依据估计排队时延 `D = bufferedAmount / drain_rate`（并以每秒 1 次的 `ping_req` RTT 与 `beni/session` 250 ms 心跳间隔交叉校验）分级降级：

| 拥塞等级 | 触发条件 | 调度动作 |
| --- | --- | --- |
| **Green** | `D < 60 ms` | 全部通道放行；LED 上限 20 Hz |
| **Yellow** | `60 ms <= D < 150 ms` | LED 降为 5 Hz 且只保留最新帧；轮询类 RPC 推迟；禁止触发跳跃与空翻脉冲 |
| **Orange** | `150 ms <= D < 300 ms` | LED 冻结；运动通道强制回中位（仅发保活心跳）；音频在句边界暂停并丢弃超过 100 ms 的陈旧帧 |
| **Red** | `D >= 300 ms` 或 750 ms 未收到 `beni/session` | 仅保留中位摇杆心跳与急停帧，其余全部停发；恢复后重读调度状态镜像 `islock` 并核查 HMS `0xF0030402` |

丢弃优先级严格固定为：`LED -> 非紧急 RPC -> 手势运动 -> 音频`，中位心跳与急停永不丢弃。需要清醒认识到，**在有序可靠通道上急停无法物理插队**：除 Orange 提前回中位和停发摇杆触发 500 ms 自保外，**物理遥控器（独立无线电）是唯一真正带外的急停手段**，儿童试玩必须由监护人手持遥控器。

## 儿童安全包络与陪伴交互架构 {#safety-and-companion}

### 单一 DSH 认知大脑 + 确定性快反射

我们**否决**在语音侧引入独立“快 LLM”的双脑方案，收敛为**单一 DSH 认知大脑 + 确定性快反射**，并通过 ClawSpine `voice-bridge` + `BodyClient.speech` 通道原生打通：

```mermaid
sequenceDiagram
  participant Child as 孩子 (外置麦)
  participant L1 as beni-daemon 快反射 (<150ms)
  participant CS as ClawSpine EventBridge + voice-bridge
  participant DSH as 单一 DSH 认知大脑 (robot-companion preset)

  Child->>L1: 说话（VAD + 流式 ASR + 停止词检测）
  alt 命中停止词（如“停下/别动”）
    L1->>L1: 直接置 ispause=1 并更新 BodyState.mode=PAUSED
    L1-->>CS: 广播 BodyState 变更（runtime 投影同步）
  else 正常儿童话语
    L1->>L1: 亮“聆听灯” + 云台转向 + 缓存短拟声“嗯？” (<150ms) + 预热 op_req(0)
    L1-->>CS: 推送 BodyEvent(type="utterance", level="wake")
    CS->>DSH: 映射为 source.kind = beni-child-utterance 注入会话
    DSH-->>CS: agent/assistant-stream 流式文本增量
    Note over DSH,CS: 调工具前先说“我去看看哦”；1.2s 无增量播一次缓存填充语
    CS->>L1: speech.push(textDelta) -> 分句流式 TTS -> 48kHz Opus 20ms
  end
```

- **现实延迟目标**：完整链路验收口径定为 **p50 ≤ 2.0 s**，依靠 150 ms 内的确定性听觉/视觉/姿态反馈遮盖等待空窗。
- **打断与回写纪律**：外置麦克风在未通过回声消除（AEC）验收前处于半双工阶段，**禁止裸 VAD 打断**，仅允许停止词识别器打断；打断后 `speech.cancel()` 返回 `spokenText`，由 `voice-bridge` 作为追加消息写回会话（不改写历史），避免模型误以为整段话已播完。
- **快模型红线**：允许在 DSH 内部做同会话模型路由（常规闲聊走非思考快模型，多步规划升级强模型）及在 L1/L2 使用无状态小分类器；**禁止**任何拥有独立上下文或独立人设的第二套对话 LLM。

### 四主体权限隔离与 L1 儿童安全包络

Beni 硬件最大速度可达 8 m/s、转向 250°/s 且具备跳跃与四向空翻，参数修改掉线不还原、SDK 无位姿与悬崖感知，因此必须在 `beni-daemon` 内部以确定性逻辑守住安全底线：

- **四主体隔离与非对称停/恢**：连接按令牌划分 `debug`、`guardian`、`agent`、`child-surface`。**任何人都能停**（含儿童语音停止词直接触发 `PAUSED`），**但恢复只认已认证的监护人 UI 通道**（语音/ASR 声称“我是家长”永不构成认证，儿童话语绝不映射为 `user`）。
- **暂停唯一权威与属主断连保护**：`beni-daemon` 是 `BodyState.mode` 与 `pause` 的唯一真相源；当 DSH 进程崩溃或断连超过宽限期时，daemon 自动软停该属主名下 `onOwnerDisconnect="hold"` 的运动 goal（允许 `onOwnerDisconnect="continue"` 的单句语音播完）。
- **陪伴档位硬钳制**：连接时查询并核验运行参数 1/2/3；固定慢速挡并按目标上限缩放摇杆幅值，用实测 `velocity` 闭环超限回中位；`obstacle_dis < 50 cm` 前进分量清零、跟踪距离小于 80 cm 停止靠近、`nav_flag` 恒为 1（禁止自动跳跃）；在 `JoystickMixer` 层将 `jump_cmd`、`flip_cmd`、`jump_mode` 强制写零。
- **健康与隐私守门**：当 `robot_state != Active`、`is_locked == 1`、`is_paused == 1`、HMS 严重度 ≥ 2 或 `abnormal_flags != 0` 时禁止一切运动，仅允许语音播报；浏览器/Agent 心跳 200 ms 超时回中位；涉及未成年人的录像、拍照与视频帧上云默认关闭，优先使用板载 `/data/tracking/target_data` 做存在感判断。

## 共享契约与双界面架构 {#ui-and-dsh}

![OhMyBeni 桌面端 DeepSeek Harness Agent 控制台与 beni_look 图像附件调用界面（仿真视图）](/shots/dsh-agent-cockpit.png)

![OhMyBeni iPadOS 横屏统一双摇杆驾驶舱与嵌入式 DeepSeek Harness 控制台（仿真视图）](/shots/dsh-ipad-cockpit.png)

![OhMyBeni 独立 3D 数字孪生驾驶台与语音控制台（深色主题现场截图）](/shots/dashboard-cockpit-dark.png)

ClawSpine 永远不依赖 OhMyBeni；两边共享的是 **`BodyProtocol 2.1` + `BodyViewSource` 数据契约**，避免互相耦合拖累开发节奏：

| 组件 / 应用 | 所在仓库 | 职责边界 |
| --- | --- | --- |
| `apps/dashboard`（独立调试台） | OhMyBeni | Day-1 零 DSH 依赖启动，直连 `beni-daemon` 本地 WS（`debug` 角色），覆盖握手时间线、85 项 Topic Explorer、全速 H.265/双目 SEI、摇杆/手柄、说人话、LED 映射与录制回放 |
| `@clawspine/dsh-ui` 通用 operate 面板 + 注册表 | ClawSpine | 提供 `registerPanel({ id, when, component })`、按需加载 3D 点云与由 manifest 生成的通用 operate 视图（模式、健康、goal、急停恢复、技能按钮、相机静帧），消费 `BodyViewSource` |
| Beni operate / 监护人面板插件 | OhMyBeni | 仅通过 ClawSpine 面板注册表挂载 Beni 专属语音/灯效/监护人隐私开关面板；经 DSH fetch 路由（1–2 fps JPEG）通信，不含任何底层 `debug` 接口 |

真正的防污染防线在 `beni-daemon` 侧按连接令牌强制角色权限：`guardian` 与 `agent` 角色在服务端根本不暴露原始 85 项 `topic.call`。

## 两仓库并行四阶段路线图 {#roadmap}

升级 ClawSpine 的节奏与 Beni 真机联调完全解耦，**Day-1 真机 G0–G10 零依赖 ClawSpine 改动**：

| 阶段 | 时间窗口 | OhMyBeni 轨道 | ClawSpine 上游轨道 | 退出标准 |
| --- | --- | --- | --- | --- |
| **P0** | 准备阶段（无真机） | 架构与升级 RFC 定稿、SOAR DevFlow 接入、VitePress 文档站与 G0–G10 Runbook、`.gitignore` 防护 | 只审方案不动代码；在各自任务系统登记 PR-1..6 | `check_docs.py --check` 与 `npm run build` 全绿；RFC 明确兼容承诺与 7 项门禁 |
| **P1** | Day-1 真机首测 | **零 ClawSpine 依赖**：开箱前完成 Zenoh 回环泵 spike 与 `topics.yaml`；开箱后攻克 G0–G7（说人话硬目标）与 G8–G10（软目标），daemon 内部按 BodyProtocol 2.1 词汇建模 | 可并行做 4 项前提实测（无补丁 `fetch.register`、preset 隔离、Node 22 矩阵） | **硬标准**：G1–G7 留存抓包、Beni 说出 TTS、T0 全量实时解码、勘误写回文档站；硬件任务保持待人工验收 |
| **P2** | 第 1 周 | 85 项协议覆盖、录制回放与真机修正 Mock、Mixer/TxScheduler/Governor v1、开放 UDS 服务端并通过一致性套件；文本 Agent 跑通 `say`/`perform`/`look` | 依次合入 **PR-1 → PR-2 → PR-3 → PR-4**（协议 2.1、`UdsBodyClient`、作用域隔离、`@clawspine/operate`）；若 PR-4 延期则先用 overlay 兜底 | ClawSpine 门禁 1–5 全绿；Beni 2 小时浸泡无不明断连且摇杆 p99 `< 30 ms`；文本输入 TTFA p50 `<= 1.5 s` |
| **P3** | 第 2 周 | 外置麦克风 + VAD/ASR + 停止词打断回写、`robot-companion` 人设与主体映射、监护人面板注册进 ClawSpine UI | 合入 `voice-bridge` / `speech` 通道、**PR-6**（UI 注册表）、**PR-5**（`body-kernel` 无位姿适配，可顺延） | ClawSpine 门禁 6–7 与 G1 回归全绿；确定性应答 `<= 150 ms`、说完到出声 p50 `<= 2.0 s`、儿童话语无法解除 `PAUSED`、15 分钟看护试玩 L1 零违规 |

## 复现验证与已知局限 {#verification}

- **已完成自动化验证（非真机）**：
  - `cargo test --workspace`：**25/25 通过**（含 `beni-protocol`、`beni-odom` 15 维 ESKF 与运动学单测、`beni-transport` 真实 TLS 1.3 PSK + Zenoh 1.10 + `str0m` WebRTC 端到端、`beni-daemon` M2 语音 Opus 帧、无 header 摇杆与 UDS BodyProtocol 2.1 断连软停）。
  - `npm run build && npm run typecheck && npm run test`：`@ohmybeni/protocol-ts`、`@ohmybeni/clawspine-beni`（Vitest 3/3）、`@ohmybeni/dashboard`（Vite 生产包）全绿。
  - `node scripts/verify_e2e_stack.mjs` 与 `beni-daemon probe --mock --test-voice`：Rust 守护进程与 TypeScript `UdsBodyClient` 跨进程真实 UDS 互通、离线 `macos-say` 274 帧 48 kHz Opus 推流与四主体安全隔离全绿。
- **待真机现场验收**：真机开箱操作流程见 [Day-1 真机 Bring-up 手册](../guide/quickstart.md#steps)；可加载轮足里程计（默认 `wheel_eskf` 15 维 ESKF，支持热切换至外部 VIO 或 `none`）见 [轮足里程计与可加载定位](./odometry.md#overview)。

ClawSpine 逐 PR 升级细则见 [ClawSpine 通用化升级方案（RFC）](../spec/clawspine-upgrade-rfc.md#pr-plan)；16 条 ADR 与协议坑点见 [ADR 决策记录与 Beni 协议核查](../spec/adr-and-protocol.md#adr-register)；纯 Rust ROS 2 DDS 双向桥接与实测报告见 [ROS 2 DDS 桥接架构与实测报告](./ros2-bridge.md#overview) 与 [ROS 2 接入与使用指南](../guide/ros2.md#steps)；真机开箱操作见 [Day-1 真机 Bring-up 手册](../guide/quickstart.md#steps)。
