---
translationKey: spec/clawspine-upgrade-rfc
sourceRevision: 2
---

# ClawSpine 通用化升级方案（RFC）

本规范目标是在**完全向后兼容现有 PiPER 双臂与 G1 / RoboDojo 移动仿真**的前提下，将 ClawSpine 从“特定实验室单会话 launcher”升级为真正**跨形态通用、可标准安装、支持无世界坐标机体与多主体安全**的 DeepSeek Harness（DSH）通用 Robot Harness，同时保证 **OhMyBeni 真机 Bring-up（G0–G10）零阻塞**。

## 升级目标与背景 {#overview}

ClawSpine v2（提交 `6051ecc`、`c0697f0`）已确立了正确的核心抽象（`BodyProtocol`、有界等待、`RobotEventBridge`、常驻 Body Daemon），但目前仅围绕双臂（PiPER）与带世界坐标的仿真人形（G1/RoboDojo）做了最小验证。引入 MONDO Beni（无全局位姿、轮足+云台+14 颗 RGBW 灯+扬声器、单 SDK 连接独占、儿童陪伴多主体）暴露出 6 类必须从根上解决的通用性缺口。

通过升级 ClawSpine 上游仓库（分为 6 个增量 PR），所有机器人形态（机械臂、带 SLAM 移动底盘、无位姿陪伴/轮足机器人）将共享同一套标准 DSH 插件底座，无需为 Beni 另起炉灶复制运行时。

```mermaid
flowchart LR
  subgraph ClawSpine["ClawSpine 上游仓库 (通用 Robot Harness)"]
    BP["PR-1: BodyProtocol 2.1 + 一致性测试套件"]
    UDS["PR-2: UdsBodyClient (spawn / connectOnly)"]
    EB["PR-3: EventBridge 作用域隔离 + voice-bridge"]
    PKG["PR-4: @clawspine/operate 标准可安装包"]
    KERN["PR-5: body-kernel (无位姿兼容 MobileBodyAdapter)"]
    UI["PR-6: dsh-ui 面板注册表 + BodyViewSource"]
    BP --> UDS --> EB --> PKG
    BP --> KERN
    BP --> UI
  end

  subgraph Robots["多形态机体接入 (零互相依赖)"]
    PIPER["PiPER 双臂 daemon.py (spawn, 兼容不改)"]
    G1["G1 / RoboDojo 仿真 (body-kernel + 移动技能包)"]
    BENI["OhMyBeni beni-daemon (connectOnly + 独立 Debug 台)"]
  end

  UDS <--> PIPER
  KERN <--> G1
  UDS <--> BENI
```

## 源码核查发现的 6 个关键漏洞 {#gaps-found}

在设计方案前，我们逐行核查了 `ClawSpine` 的 `packages/dsh-bundle/cordis.patch.yml`、`packages/dsh-runtime/src/{native,body-protocol,body-plugin,event-bridge,mobile-body-adapter}.ts`、`scripts/check_dsh_compatibility.mjs` 与 `patches/`，确认了以下 6 个必须在升级中根治的问题：

1. **标准安装形态下会污染同一 DSH Profile 的所有会话（最严重）**：
   - `packages/dsh-bundle/cordis.patch.yml` 主动禁用了 `llm-deepseek`、`tool-web` 并将 `agent-default-model` 覆盖为 `clawspine-unconfigured`；一旦用 `dsh plugin add` 装进常规 profile，会破坏所有会话的 DeepSeek 模型。
   - `native.ts:117-118` 将机器人工具与 fact card 注册在全局 host `context`，导致普通写代码会话也暴露机器人工具。
   - `event-bridge.ts:232-236` 把“第一个创建的 agent”视为主 agent，且 `:254-263` 对所有会话都跑快停正则——在无关会话里输入 `stop` 会误触发机器人急停。
   - **根治**：新包严格拆分 **Host 半边（`.`）** 与 **Agent 半边（`./agent`，仅在机器人 `dsh-agent-preset` 内挂载）**，`cordis.patch.yml` 仅执行 `insert`，事件和快停只绑定挂载了 `./agent` 的会话。
2. **暂停状态存在两个真相源**：
   - `native.ts` 持有本地 `stoppedReason / stopSource` 闩锁，常驻 daemon 持有 `BodyState.mode`。当 daemon 以 `connectOnly` 模式同时服务独立 Dashboard 与 DSH 时，监护人在 Dashboard 上解除急停后 DSH 侧仍锁死（反之亦然）。
   - **根治**：确立 **daemon 为模式与暂停状态的唯一权威**，`BodyState` 新增 `pause?: { by, reason, sinceMs }`，runtime 闩锁退化为纯投影；同时补齐 **属主断连宽限软停**（`onOwnerDisconnect: "hold" | "continue"`）与 **语音永不等于恢复认证** 原则（恢复仅认已认证 UI 通道，绝不接受 ASR/声纹推断的“家长”）。
3. **Beni 的接入接缝与 `MobileBodyAdapter` 定位错配**：
   - Beni 的 `beni-daemon` 自身已承担 50 Hz 混控、L1 安全包络与 Goal 调度，接入 ClawSpine 应像 PiPER 一样走 **`UdsBodyClient → mountBodyPlugin`**，绝不能再套一层 `MobileBodyAdapter` 造成双调度器串联。
   - `MobileBodyAdapter` 应明确定位为**给没有自带调度器的后端（如 G1 Arena / RoboDojo HTTP 后端）使用的进程内内核**，拆为通用 `body-kernel` + 可选移动技能包（并允许无 `pose` 机体跳过围栏与 `navigate`），优先级排后不阻塞 Beni；同时补齐语言无关的 **BodyProtocol 一致性测试套件** 保证 PiPER / Beni / G1 行为统一。
4. **依赖陷阱不止 `peerDependencies` 精确锁死**：
   - `packages/dsh-runtime/package.json` 的 `dependencies` 中硬依赖了 3 个精确钉在 `0.2.2-rc.5` 的 DSH 包（仅服务 `native.ts` 的 `callTool`），装进其他 DSH 版本 profile 会出现双 ABI；且 `workspace:*` 依赖无法直接发布。
   - 经 npm 核查，当前 `@deepseek-ai/dsh` 的 `latest` 正是 `0.2.2-rc.5`（`alpha` 为 `0.2.3-alpha.3`），`@deepseek-ai/cordis` 的 `latest` 是 `4.1.0`。不盲目升级到不稳定 alpha（仅作 CI 金丝雀），而是把硬依赖移出 operate 核心、用 esbuild 自包含打包、放宽 `engines.node` 到 `>=22`，并区分 lockfile 精确校验与对外 `peerDependencies` 范围（按 npm 预发布 semver 规则下界从实测版本起放开）。
   - 原地修改旧 `@clawspine/dsh-bundle` 会破坏现有 `bootstrap_dsh_profile.sh` 与 `manifest.test.mjs`，应**新增 `@clawspine/operate` 包，保留 v1 `dsh-bundle` 不动**。
5. **两个 `0.2.2-rc.5` 上游补丁应靠修正用法彻底消除，而非依赖包管理器打补丁**：
   - `dsh-api-session-controller@0.2.2-rc.5.patch` 仅因 v1 机器人会话缺少 `header.cwd`；v2 会话统一携带真实 `cwd`（PiPER 已经如此）即可消除该补丁。
   - `dsh-client-connection@0.2.2-rc.5.patch` 仅修复 `connection.rpc.handle`；ClawSpine 全仓仅 `native.ts:86` 与 `dsh-ui/src/index.ts:81` 两处调用，改为 `whalesong-studio` 验证过的 `ctx.connection.fetch.register` 即可摆脱补丁（待无补丁冒烟门禁实测验证）。
6. **层边界纠偏**：
   - `principals`（谁在说话）属于部署方的 DSH 插件配置，不应放进 `BodyManifest`；`authorization: "standing" | "per-skill"` 与现有 `supervision` 正交，细粒度权限放 `SkillSpec`；`modalities` 仅作 UI/提示词元数据提示，不驱动运行时分支；ClawSpine 永远不依赖 OhMyBeni。

## ClawSpine 与 OhMyBeni 职责切分 {#ownership}

| 能力域 | ClawSpine（上游仓库） | OhMyBeni（Beni 专属仓库） |
| --- | --- | --- |
| BodyProtocol 2.1 类型、版本协商与一致性测试套件 | **拥有** | 实现服务端并通过一致性套件验证 |
| `UdsBodyClient`（`spawn` / `connectOnly` + 断线重连） | **拥有** | `beni-daemon` 实现 UDS 服务端 |
| `EventBridge`、有界等待工具面、`voice-bridge` 语音流桥 | **拥有** | 消费（接入 `speech` 通道） |
| `@clawspine/operate` 标准可安装包（host/agent/client + 3 preset 模板） | **拥有** | 提供 Beni 平台行配置与人设提示 |
| `@clawspine/dsh-ui` 通用 operate 组件、面板注册表与 `BodyViewSource` | **拥有** | 通过面板注册表贡献 Beni 专属 operate 面板 |
| Beni 底层协议（PSK-TLS、Zenoh 回环泵、WebRTC H.265/SEI、85 项 `topics.yaml`） | 不碰 | **拥有** |
| `JoystickMixer`、`TxScheduler`、儿童 L1 安全包络 Governor、TTS/ASR 引擎 | 不碰 | **拥有** |
| 零 DSH 依赖的独立调试 Dashboard（`debug` 面板 + 录制回放 + 85 项覆盖） | 不碰 | **拥有** |
| 主体到通道的部署映射、儿童人设与监护人控制策略 | 仅提供机制 | **拥有策略** |

> 仓库纪律：本地 `OhMyBeni/ClawSpine/` 仅作参考检出；实际改动遵循 ClawSpine 仓库的分支/PR 流程，执行 `pnpm check`，不自动提交推送。

## 六个增量 PR 升级清单 {#pr-plan}

### PR-1：`BodyProtocol 2.1` 增量扩展与一致性测试套件

- **涉及文件**：`packages/dsh-runtime/src/body-protocol.ts` + 新增语言无关一致性测试套件（Node 驱动任意 `BodyClient`）。
- **增量契约（全部可选，零破坏）**：
  - `BodyManifest` 新增：`protocolVersion?: string`、`localization?: "world" | "relative" | "none"`、`modalities?: readonly string[]`、`authorization?: "standing" | "per-skill"`、`envelopeEnforcement?: { hz: number; by: "daemon" | "firmware" | "adapter" }`。
  - `SkillSpec` 新增：`tier?: "T0" | "T1" | "T2" | "T3"`、`roles?: readonly string[]`、`onOwnerDisconnect?: "hold" | "continue"`。
  - `BodyState` 新增：`pause?: { by: string; reason: string; sinceMs: number }`、`link?: { connected: boolean; staleMs: number }`、`health?: readonly { code: string; severity: number; text: string }[]`。
  - `BodyClient` 新增可选 `speech?: { begin(); push(textDelta); end(); cancel() -> Promise<{ spokenText: string }> }`（仅声明 `audio_out` 的机体实现）；`stop` / `resume` 增加可选 `principal` / `authorizedBy`（保留旧布尔参数）；`CheckPlanResult` 新增 `ok`（保留 `reachable` 别名）。
  - `buildOperateFactCard()` 按 `authorization` 生成文案（`"standing"` 保持逐字不变），L1 频率说明读取 `envelopeEnforcement`（不再把 50 ms Node 轮询写成“≥100 Hz”）。

### PR-2：通用 `UdsBodyClient` 沉淀进 `@clawspine/dsh-runtime`

- **涉及文件**：从 `playground/tools/piper/body-client.mjs` 提升为 `@clawspine/dsh-runtime/uds-body-client`。
- **核心能力**：
  - 显式双模式：`spawn`（插件托管子进程，`dispose` 时终止，兼容 PiPER）与 `connectOnly`（连接外部常驻 daemon，`dispose` 仅关 socket，服务 Beni）。
  - `hello` 版本协商（主版本必须一致、次版本取小，返回 `instanceId` 与特性列表；旧 daemon 不识别 `hello` 时自动回退 2.0，**PiPER `daemon.py` 零改动兼容**）。
  - 1 s 心跳、连续 3 次失败指数退避重连（0.2–5 s）：重连比对 `instanceId`——一致则按 `afterSeq` 补事件（有缺口发一次 `body.events_lost` + 状态同步），不同则判定 daemon 重启并将未完成 goal 标未知并发一次 `interrupt`。
  - 断连期间工具调用立返可重试错误，运动命令绝不排队重放；多客户端共享 daemon 时 goal 携带属主，事件广播携带来源。

### PR-3：会话作用域隔离、多主体与 `voice-bridge`

- **涉及文件**：`packages/dsh-runtime/src/{event-bridge,body-plugin,native}.ts`、`packages/dsh-runtime/src/compat/rc6.ts` + 新增 `voice-bridge.ts`。
- **核心改动**：
  - 事件与快停严格绑定挂载了机器人 `./agent` 的会话；删除“首个创建的 agent 即主 agent”逻辑。
  - 落地非对称原则：`stopAllowedSourceKinds` 默认全部；`resumeAllowedSourceKinds` 默认 `["user"]`，陪伴预设只认已认证 UI 通道，语音来源永不可恢复。
  - 儿童话语走标准 `BodyEvent`（`type: "utterance"`，`level: "wake"`），由 `EventBridge` 映射为专用 `source.kind`（在 `MessageSourceMap` 声明），不新增独立 `publishUtterance` 入口。
  - 新增 `voice-bridge`：订阅 `agent/assistant-stream` 文本增量推入 `BodyClient.speech`；被打断时将 `cancel()` 返回的 `spokenText` 作为追加消息写回会话，不篡改历史。
  - 清理 `native.ts` 与 `body-plugin.ts` 遗留限制：

| 源码位置 | 遗留限制 | 升级处理 |
| --- | --- | --- |
| `native.ts:27` | `robotId` 默认值写死 `"g1-sim"` | 改为必填或由 manifest 提供 |
| `native.ts:40-44, 338` | `OPERATE_RULES` 硬编码“端到端授权” | 统一由 `buildOperateFactCard` 策略生成 |
| `native.ts:86-101` | UI 恢复接口一律视为 `"human"` | 从连接身份推导角色 |
| `native.ts:148-153` | 非 operate 档位硬编码 G1 专用指引 | 迁回 G1 平台包 |
| `native.ts:251` | 是否闩锁看 `bodyProtocol` 布尔值 | 退化为 daemon `BodyState` 投影 |
| `native.ts:260` | 第二个 body 注册恢复处理器直接抛错 | 新 API 全部携带 `robotId` 索引 |
| `body-plugin.ts:242` | `look`/`stop`/`wait` 易与其他插件撞名 | 增加可选 `toolPrefix`（默认空兼容旧调用） |

### PR-4：标准无补丁可安装包 `@clawspine/operate` 与工具链解绑

- **涉及文件**：新增 `packages/operate/`、`scripts/check_dsh_compatibility.mjs`、根与子包 `package.json`。
- **核心改动**：
  - 参照 `whalesong-studio` 形态：导出 `.`（host）、`./agent`、`./client`，`cordis.patch.yml` **只做 `insert`**，自带 `robot-operate`、`robot-dev`、`robot-companion` 三个 preset 模板。
  - 平台插件通过 host 服务注册 `BodyClient`，彻底告别相对路径 import `dist/`；两处 `connection.rpc.handle` 改用 `ctx.connection.fetch.register`，会话均带真实 `cwd`，**消除对两个 rc.5 上游补丁的依赖**。
  - 移出 operate 核心中 3 个硬依赖 DSH rc.5 包，用 esbuild 自包含打包；`engines.node` 放宽为 `>=22`。
  - `check_dsh_compatibility.mjs` 拆为三条规则：保留 lockfile 单一 ABI 与 `dependencies/devDependencies` 精确对齐，允许对外 `peerDependencies` 使用上界 `<0.3.0` 的已测范围。
  - 保留旧 `@clawspine/dsh-bundle` 与 `launch.mjs` 原样不动。

### PR-5：`MobileBodyAdapter` 内核化与无位姿兼容（可顺延至 P3）

- **涉及文件**：`packages/dsh-runtime/src/mobile-body-adapter.ts` + 新增 `body-kernel.ts`。
- **核心改动**：抽出通用 `body-kernel`（goal 表、资源归属、watch、四状态机），`createMobileBodyClient` 保留原签名，内部变为“内核 + 移动技能包”；`pose` 改为可选，无位姿时自动跳过世界坐标围栏且不注册 `navigate`；开放 `extraSkills`、`disableDefaultSkills`、`checkSkill`，未知技能资源直接读取 `SkillSpec.resources`。

### PR-6：`@clawspine/dsh-ui` 面板注册表与 `BodyViewSource`（最小改动）

- **涉及文件**：`packages/dsh-ui/src/`（不重写既有 7000+ 行代码）。
- **核心改动**：增加 `registerPanel({ id, when: manifest => boolean, component })`；3D URDF / 点云面板改为按需加载（仅机体提供模型时挂载）；新增由 manifest 驱动的通用 operate 面板（模式、健康、goal、急停恢复、技能按钮、相机静帧），通过 `BodyViewSource` 接口消费数据（DSH fetch 路由与 Beni daemon WS 各自适配）。

## 向后兼容保证与 7 项验证门禁 {#compatibility-and-gates}

### 向后兼容承诺

- 所有新增协议字段全部可选，缺省行为与当前 `c0697f0` 完全一致；所有旧导出路径（含 `compat/rc6` 别名）保留。
- G1 `body-adapter.ts` 与 PiPER `daemon.py` / `plugin.mjs` / `launch.mjs` **无需改动即可运行**。
- 唯一有意的行为变更：事件与快停作用域收窄至挂载了机器人 `./agent` 的会话（单会话 launcher 下表现完全不变）。

### 合并前 7 项强制验证门禁

1. **现有回归零改动全绿**：`body-protocol.test.ts`、`mobile-body-adapter.test.ts`、`test_v2_e2e.mjs`、`manifest.test.mjs`。
2. **双 Node 矩阵**：`pnpm check` 在 **Node 22** 与 **Node 24** 上全部通过。
3. **一致性套件三端验证**：PiPER daemon（mock）、`MobileBodyAdapter`（假后端）、Beni daemon（mock）全部通过同一套 BodyProtocol 2.1 一致性测试。
4. **无补丁标准安装冒烟**：全新 `DSH_HOME` + 未打补丁的 `0.2.2-rc.5` 执行 `dsh plugin add` 安装 tarball，创建会话、调用急停路由并断言工具面。
5. **零污染断言**：同一 profile 内普通会话看不到机器人工具、DeepSeek 模型正常可用、在普通会话发 `stop` 不触发急停。
6. **主体与状态同步断言**：儿童语音无法解除 `PAUSED`；在独立 Dashboard 解除暂停后 DSH 侧状态自动同步。
7. **断连安全断言**：杀掉 DSH 进程后活跃运动 goal 在宽限期内软停；杀掉 daemon 进程后 agent 收到恰好一次 `interrupt`。

## 实施前待实测核验的 4 个前提 {#open-checks}

以下 4 项为源码静态推断、尚未实跑，开工 PR-3/PR-4 前须第一时间用最小冒烟脚本验证：

1. 未打补丁的 DSH `0.2.2-rc.5` 上 `ctx.connection.fetch.register` 是否在无补丁环境下完全可用（决定 `dsh-client-connection` 补丁能否彻底移除）。
2. DSH `dsh-agent-preset` 的插件列表作用域隔离机制——`./agent` 半边注册的工具是否严格仅对选中该 preset 的会话可见。
3. `dsh plugin add` 对 `peerDependencies` 预发布版本范围的实际解析策略。
4. ClawSpine 现有工作区代码在 Node 22 下运行 `pnpm check` 是否全绿。

整套系统分层与两仓库联动节奏见 [系统架构与设计](../reference/architecture.md#roadmap)；完整 16 条 ADR 见 [ADR 决策记录与 Beni 协议核查](../spec/adr-and-protocol.md#adr-register)。
