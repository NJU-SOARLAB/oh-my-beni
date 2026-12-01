---
translationKey: spec/adr-and-protocol
sourceRevision: 4
---

# ADR 决策记录与 Beni 协议核查

本页汇总 OhMyBeni 与 ClawSpine 联动演进的 **16 条架构决策记录（ADR）**、对 `Beni-SDK` 全部 85 项协议的逐项核查结论、必须规避的线级坑点，以及面向 Mondo 官方的待澄清问题清单。

## ADR 架构决策清单 {#adr-register}

状态口径：**已定**表示三轮联合评审已充分收敛；**暂定**表示关键前提需等待 Day-1 开箱实测或 ClawSpine 冒烟实测确认，若证伪则按既定触发条件切换备选。

| 编号 | 核心决策 | 状态 | 关键依据与触发边界 |
| --- | --- | --- | --- |
| **ADR-001** | 升级 ClawSpine 上游为通用 Robot Harness（v2.1），OhMyBeni 作为 Beni 底座与平台层复用之 | 已定 | 通过 6 个向后兼容增量 PR 解决无世界坐标、多主体、语音与打包问题，不再另起炉灶复制运行时；详规见 [ClawSpine 升级 RFC](./clawspine-upgrade-rfc.md#pr-plan) |
| **ADR-002** | 单常驻 `beni-daemon` 独占唯一 SDK 会话 | 已定 | Beni 硬件仅接受单 SDK 客户端；多消费者共享状态与视频，由 daemon 统一仲裁控制租约与角色作用域 |
| **ADR-003** | L0–L4 协议与守护进程全面采用跨平台 Rust（OpenSSL 3 PSK + `zenoh 1.10` + `str0m 0.26` + `libopus`） | 已定 | 为满足跨平台（macOS/Linux）部署与实时 50 Hz 确定性，放弃早期 Python 起步方案，直接以原生 Rust 落地全链路并通过 M2 线级端到端实测 |
| **ADR-004** | Zenoh 采用本地回环字节泵（`zenoh 1.10`），最小手写 Zenoh 1.0 codec 作真机兜底 | 暂定 | 本地 M2 线级端到端已验证通过；待真机确认固件 Zenoh 线协议版本兼容 |
| **ADR-005** | `spec/topics.yaml` 为唯一真相源（89 主题、8 复合体、49 HMS 故障码，同时驱动 Rust 与 TS） | 已定 | 由 `scripts/extract_topics.py` 单源生成，统一驱动 Rust `beni-protocol`、TS `@ohmybeni/protocol-ts`、Dashboard 表单与强制脱敏 |
| **ADR-006** | Rust `beni-daemon` 终结 WebRTC（`str0m`）并做双目 SEI RBSP 去防竞争解析，浏览器经 HTTP/WS 展示 | 已定 | 避免浏览器后台冻结定时器并原生支持 H.265 接收轨；SEI 解析已通过 `00 00 03` 往返单测 |
| **ADR-007** | 摇杆单写者 `JoystickMixer`（中位合成、首帧镜像 `islock`、脉冲生成） | 暂定 | 避免“全零非中位”与“连接瞬间意外起身”；`roll`/`height` 中位值与控制权优雅释放待 G10 实测 |
| **ADR-008** | 唯一准入点 `TxScheduler` 分级拥塞降级，物理遥控器作带外急停 | 已定 | 正常负载 `< 15 kB/s`，治理丢包队头阻塞；丢弃序 `LED -> 非紧急 RPC -> 手势 -> 音频`，中位心跳与急停永不丢 |
| **ADR-009** | 音频通话 `op_req` 采用会话级租约，无上行时使用外置麦克风 | 暂定 | 孩子开口或回合开始预热 `op_req(0)`，空闲 20–30 s 关闭；若 G7 实测常开无副作用且开启延迟 `> 300 ms` 则改常开 |
| **ADR-010** | L1 儿童安全包络在 daemon 内确定性执行 | 已定 | 限速闭环、`obstacle_dis < 50 cm` 钳制、禁 `nav_flag=2`、陪伴档位在 Mixer 层硬锁死 `jump/flip` 位 |
| **ADR-011** | 单一 DSH 认知大脑 + 150 ms 确定性快反射（经 `voice-bridge` + `speech` 通道） | 已定 | 消除双脑记忆割裂与双重安全面；允许 DSH 内部同会话模型路由，禁止第二套独立对话 LLM |
| **ADR-012** | 四主体权限隔离，儿童语音绝非 `user`，语音永不等于恢复认证 | 已定 | 儿童语音由 daemon 发 `utterance` 事件并映射为专用 `source.kind`；解除 `PAUSED` 只认已认证监护人 UI 通道，未成年人音视频上云默认关 |
| **ADR-013** | ClawSpine 不依赖 OhMyBeni；双方共享 `BodyProtocol 2.1` 与 `BodyViewSource` 契约 | 已定 | 独立调试台保留在 OhMyBeni（`debug` 角色，零 DSH 依赖）；ClawSpine `dsh-ui` 提供面板注册表，daemon 令牌强制角色边界 |
| **ADR-014** | ClawSpine 新增标准可安装包 `@clawspine/operate`（保留旧 `dsh-bundle` 兼容） | 暂定 | 自带 `robot-operate`/`robot-dev`/`robot-companion` 模板，放宽 `engines.node >=22` 并用 esbuild 自包含打包；待无补丁冒烟门禁验证 |
| **ADR-015** | `beni-daemon` 为模式与暂停状态的唯一权威，并定义属主断连软停 | 已定 | 消除多客户端共享 daemon 时的双闩锁冲突；runtime 仅做 `BodyState` 投影；DSH 断连超过宽限期自动软停运动 goal（`onOwnerDisconnect` 可按技能声明） |
| **ADR-016** | `@clawspine/operate` 拆分 host/agent/client，patch 只做 `insert`，以 `cwd` + `fetch.register` 消除上游补丁 | 暂定 | 防止污染同 profile 普通会话与 DeepSeek 默认模型；事件与快停严格绑定挂载了 `./agent` 的会话；待 rc.5 无补丁实测核验 |

## 音频能力核查与不对称性 {#audio-asymmetry}

逐条核查 `Beni-SDK/docs/protocol-reference.md` 全部 85 项协议后，Beni SDK 的音频边界十分明确：

| 方向 | 协议能力 | 关键规格与来源 |
| --- | --- | --- |
| **下行：实时语音播放** | `app/cmd/audio/op_req` + `app/data/audio/playback_data` | 先发 `operation_type=0` 并等待 `device/cmd/audio/op_rsp`（超时 5000 ms，`ret_code=0`）；随后每 20 ms 发布一帧 Opus 48 kHz 单声道载荷（960 PCM 样本，`data_size <= 960` 且须等于实际长度不补零，附递增 `seq_num_audio` 与毫秒 `timestamp`）；结束发 `operation_type=1` |
| **下行：内置音效** | `app/cmd/speaker/play_cmd` → `device/cmd/speaker/play_rsp` | 仅支持 `sound_effect_id` 为 `0` 或 `1`，不可传文件路径；无需先开通话，1000 ms 内同音效自动去重 |
| **上行：麦克风原始流** | **完全缺失** | `device/data/*` 仅包含 `sdk_sensor_batch` 与 `tracking/target_data`；WebRTC 仅协商 1–2 条 H.265 接收视频轨与 1 条 DataChannel，无音频接收轨 |
| **上行：麦克风状态元数据** | `device/status/mic/status` | 仅上报活跃音源、蓝牙切换状态、`input_valid` 与 `input_level`（0–100 刻度，-60 至 0 dBFS 峰值）以及只读 `record_audio_enabled` |

**伴随缺口**：SDK 目前没有文字转语音接口、没有音量调节 topic、没有音频播放完毕回执、没有回声消除参考流，也不上报机器人本地语音指令（`voice_language`、`request_source=2`）的识别文本。

**工程应对路径（按优先级）**：

1. **第 1–2 周主力方案**：主机侧外置会议麦/桌面麦接入 VAD 与流式 ASR；无回声消除前按半双工运行（播报期间仅保留停止词打断），AEC 验证通过后再放开全双工打断。
2. **Day-1 只读探测**：在开启通话期间通配订阅 `device/**`，确认固件是否存在未写入文档的音频上行 key。
3. **生态推动**：向 Mondo 团队提交 SDK 音频上行轨（WebRTC audio track 或 Zenoh topic）需求——`op_req` 沿用 `START_RECORD` 命名，说明 App 侧大概率已有双向对讲链路。
4. **中期备选（谨慎评估）**：头顶配件口取电挂载自带 Wi-Fi 的独立拾音模块（注意 HMS `0xF0031006` 惯量异常阈值以及 I²C 透传带宽不足以承载音频）。

## 协议线级坑点与危险分级 {#protocol-pitfalls}

`Beni-SDK` 仓库目前未随附 `.proto` 源文件，编码层必须由机器可读的 `topics.yaml` 统一生成，并显式处理以下全部已核实的协议陷阱：

1. **Protobuf 显式零值 presence**：`app/cmd/system/payload_power_req` 明确要求即使 `duration_ms=0` 也必须编码全部字段；`app/cmd/camera/unified_cmd` 要求 16 个字段全部编码。proto3 默认省略零值标量，必须使用 proto2 或 proto3 `optional` 显式 presence，且无参数请求（如 `get_version_req`、`payload_power_status_req`）必须将 `data` 编码为空子消息 `12 00`。
2. **`RcJoystick` 三重陷阱**：
   - 必须**完全省略 `header`**，哪怕填入空 `header` 也会被固件拒收（自检黄金字节：`data.joystick = 1000` 编码为 `12 03 08 E8 07`）。
   - **全零不是中位**：`channel0/1/2` 典型范围 `0–2000`，中位是 `1000`；`channel3` 范围 `0–62`，中位是 `31`；直接按自检值 `1000` 发真机会导致转向与云台同时打满。
   - **`bit59 islock` 是电平而非边沿**：`0` 表示请求起身，`1` 表示请求收纳。首帧必须先读取 `device/status/scheduler/status.is_locked` 并原样镜像，避免刚建连就把桌面上的收纳态机器人直接站起。
3. **定长字节与安全脱敏**：`PayloadI2cTransferReq.write_data` 不足 128 字节必须尾部补零至严格 128 字节，否则会被固件静默丢弃；而 `AudioPlaybackData.data` 恰恰相反，禁止补零且 `data_size` 必须等于实际 Opus 字节数。`device/cmd/nm/wifi_scan_rsp` 的 `recent_psk` 字段包含明文 Wi-Fi 密码，录制与日志必须硬脱敏。
4. **手册与使用简介的文档漂移**：
   - 数量差异：使用简介写 78 项，协议手册写 85 项。
   - 参数接口差异：使用简介第 4.1.2 节的 4 个 `/cmd/parameter/*`（`query_req/rsp`、`update_req/rsp`，参数 ID `1/2/3/16/17/18`）未出现在 85 项协议手册中，需在 Day-1 实测固件是否开放。
   - 有符号数差异：使用简介将 `velocity`、`pitch_angle`、`gimbal_angle`、`roll_angle` 标为 `sint32`（zigzag），而协议手册写为 `i16`，需用真机负俯仰角抓包实测确认线编码。
   - 主模式差异：使用简介写 `mission_id=2` 为 Game，协议手册开放 `mission_id=1`（相机）与 `3`（宠物）。
   - 手动联动陷阱：`Camera/Manual` 的 `mode_params[4]` 不是保留位，设为 `1`（竖屏）会强制覆盖为 `drive_mode=0`；需要底盘跟随云台朝向移动时必须显式填 `01 00 00 00 02 00 00 00 00`。
5. **双目 SEI 防竞争字节**：双目流每帧 AU 开头携带 UUID `"MDSTEREOPAIRV1\0\1"`（16B）+ 34B 小端元数据（含 64 位 `left_mono_ns` / `right_mono_ns`）。64 位时间戳含大量零字节，H.265 编码器会插入 RBSP 防竞争字节 `00 00 03`，解析前必须先做去防竞争还原。

### 85 项 Topic 危险分级（T0–T3）

| 分级 | 涵盖协议范围 | Dashboard 默认策略 |
| --- | --- | --- |
| **T0 · 只读与探测** | 全部 `device/status/*`、`device/data/*`、`ping_req`、`get_version_req`、`sn_req`、`hms/query_active`、`mic/saved_list_req`、`vt/sdk_preview_req(op=0)` | 随时直接可用 |
| **T1 · 无物理运动副作用** | 预览开关、`led/ctrl_oneway`、`speaker/play_cmd`、`audio/op_req` + `playback_data`、相机变焦/防抖/拍照 | 直接可用 |
| **T2 · 运动与持久化配置** | `mission/request`、`rc/joystick`、`tracking/ctrl_cmd`、录像启停、`/cmd/parameter/update_req`（持久化且最大速度可达 8 m/s）、`time/correction_req` | 需显式“解锁”开关 |
| **T3 · 高危与破坏性** | 14 项 `nm/wifi_*` 配网（`commit` 会关热点与蓝牙导致失联）、`payload/i2c_transfer_req`、`payload_power_req`、摇杆校准、跳跃与四向空翻位 | 专家开关 + 二次确认；Day-1 不上真机，仅做编码单测 |

## 待向 Mondo 官方确认的问题清单 {#mondo-questions}

以下问题建议在 Day-1 真机实测同步记录并在 Mondo Discord 社群确认：

1. **SDK 音频上行路线图**：是否计划开放机器人麦克风实时上行流（WebRTC 音频接收轨或 Zenoh topic）及音量控制、播放完成回执？
2. **摇杆未注明字段**：`roll`（bit 39–44）与 `height`（bit 45–49）的精确中位值是多少？停止发送摇杆前是否有优雅交还控制权的方式（避免触发 HMS `0xF0030402`）？
3. **文档与固件对齐**：`/cmd/parameter/*`（ID `1/2/3/16/17/18`）在当前内测固件是否开放？`robot/status` 有符号字段在线编码是 `sint32`（zigzag）还是 `int32`？
4. **LED 与音频细节**：`/cmd/led/ctrl_oneway` 的 14 颗灯物理编号顺序与 `timestamp_us` 时钟基准；`audio/op_req(0)` 常开是否有超时限制、功耗/底噪影响或屏蔽板载语音提示？
5. **并发与硬件接口**：Mondo App 与局域网 SDK 能否同时在线（还是共用单连接槽位）？头顶配件口供电电压/电流上限及触发 `0xF0031006` 惯量异常的负载范围？
6. **SDK 关闭板载生物性（`ego_active`）与本地语音唤醒开关**：真机实测确认，即便处于相机手动模式（`current_mode=1, sub_mode=0`），`device/status/scheduler/status` 仍会上报 `ego_active=1`，且协议手册注明自主互动接管期间会拦截手动动作并产生自发行为/音效，干扰外部 Agent 与 ROS 2 接管。目前全量 89 项协议中 `ego_active` 仅只读无写接口——建议官方开放专用的 SDK 控制接口（例如关闭/暂停 `ego_active` 自主生物性引擎、板载自发音效及板载本地语音唤醒，并在 SDK 断开后自动恢复默认行为）。

ClawSpine 逐 PR 升级细则见 [ClawSpine 通用化升级方案（RFC）](./clawspine-upgrade-rfc.md#pr-plan)；系统总览见 [系统架构与设计](../reference/architecture.md#overview)；真机开箱实操见 [Day-1 真机 Bring-up 手册](../guide/quickstart.md#steps)。
