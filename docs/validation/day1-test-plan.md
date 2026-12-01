# OhMyBeni 整机联调测试清单与验收表（内部）

本清单面向 **MONDO Beni 真机首次到场整机联调（内部验收）**，覆盖从开箱建连、**语音第一公民（说人话与打断）**、视频与 14 颗 LED 标定、安全运动与急停、89 项 SDK 协议覆盖、15 维 ESKF 里程计标定，到 DeepSeek Harness（`@ohmybeni/clawspine-beni`）具身联动与四主体权限隔离的全部实测项。

> **验收原则**：已在 M2 线级仿真（真实 TLS 1.3 PSK + Zenoh 1.10 + `str0m` WebRTC + `libopus` 48 kHz + 真实 UDS 跨语言通信）与 MuJoCo 4.0 物理仿真上完成全栈回归；所有涉及物理声学、运动、电池与硬件安全的条目必须**人工现场核验签字**后方可结项。

## 整机测试总流程

```mermaid
flowchart LR
  A["阶段 A: G0-G6 建连与全量只读"] --> B["阶段 B: G7 语音第一公民 (硬目标)"]
  B --> C["阶段 C: G8-G9 视频/SEI 与 14-LED"]
  C --> D["阶段 D: G10 安全运动与急停"]
  D --> E["阶段 E: 89 主题覆盖与漂移核查"]
  E --> F["阶段 F: DSH ClawSpine 语音陪伴联调"]
```

## 测试前启动命令

```bash
# 1. 编译全栈（macOS 自动注入 Homebrew OpenSSL 3 与 libopus 路径；Linux 自动走 pkg-config）
make all

# 2. 先跑一次离线全栈回归自检（确认本机零故障）
make verify

# 3. 拿到真机后，先跑非运动探针（G1-G7 + 15 秒 device/** 抓包落盘）
./target/debug/beni-daemon probe \
  --credentials secrets/beni_pairing.json \
  --sniff-secs 15 \
  --test-voice \
  --out captures/day1-real-probe.json

# 4. 启动常驻 Rust 守护进程（同时提供 Dashboard HTTP/WS 与 ClawSpine BodyProtocol 2.1 UDS）
./target/debug/beni-daemon daemon \
  --credentials secrets/beni_pairing.json \
  --host 127.0.0.1 \
  --port 8765
# 浏览器打开 http://127.0.0.1:8765（默认首屏即「1. 语音陪伴 & 说人话」）
```

## 阶段 A：建连、心跳与全量只读（G0–G6）

| 编号 | 测试项 | 操作与入口 | 通过标准 | 现场状态 |
| --- | --- | --- | --- | --- |
| **A1** | 配对凭据与网络可达（G0） | 导出配对 JSON 至 `secrets/beni_pairing.json`（权限 `600`），`ping` 机器人 IP | 延迟稳定数毫秒，`git status` 未追踪密钥，遥控器在手且电量 `> 50%` | 待真机实测 |
| **A2** | TLS 1.3 外部 PSK（G1） | 运行 `beni-daemon probe` 查看 `TlsPsk` 阶段 | `<= 3 s` 完成，`TLS_AES_128_GCM_SHA256`、`reused=true`、`no_cert=true` | 待真机实测 |
| **A3** | 信令 Zenoh 回环泵（G2） | 查看 `SignalingZenoh` 阶段与抓包转储 | Zenoh 1.10 握手成功无版本报错；留存首包字节 | 待真机实测 |
| **A4** | SDP 交换与 WebRTC（G3–G4） | 查看 `SdpExchange` 与 `WebRtcConnecting` | `<= 30 s` 内打开 `beni` DataChannel；保存 Offer/Answer 原文 | 待真机实测 |
| **A5** | 17 字节会话 ID 与基础 RPC（G5） | 查看 `beni/session`、`ping_req`、`get_version_req`、`sn_req` | 250 ms 持续收到 17B 会话 ID，三个 RPC 的 `seq_num` 精确匹配回执 | 待真机实测 |
| **A6** | `device/**` 60 秒全量嗅探（G6） | 在 Tab 4 开启脱敏 JSONL 录包并观察 `undocumented_keys` | 全部推送 T0 状态实时解码；记录任何未建档主题（重点检查是否有未公开音频/定位 key） | 待真机实测 |
| **A7** | `robot/status` 有符号编码核验 | 手持倾斜机身观察 `pitch_angle` / `roll_angle` 负值 | 确认固件采用 `sint32`（zigzag）或 `int32`，必要时切 `zigzag_robot_status` 并回写文档 | 待真机实测 |
| **A8** | HMS 活跃故障同步 | 检查 Tab 3 `hms_synced` 与故障表 | `recovery_state == 2` 同步成功，49 项中文故障字典解析正确 | 待真机实测 |

## 阶段 B：语音第一公民与“说人话”标定（G7 硬目标）

| 编号 | 测试项 | 操作与入口 | 通过标准 | 现场状态 |
| --- | --- | --- | --- | --- |
| **B1** | 内置音效直出 | Tab 1 点击「音效 0 (汪汪)」与「音效 1 (开心)」 | 机器人清晰发声，`play_rsp.ret_code == 0` | 待真机实测 |
| **B2** | 1 kHz 校准纯音 | Tab 1 点击「1 kHz 校准纯音」 | 声音连续稳定 1.5 s、无破音、无明显断续 | 待真机实测 |
| **B3** | 中文 TTS “说人话” | Tab 1 用 `macos_say`（零网络离线）与 `http` 分别播报中文长短句 | 语音自然可懂，`frames_sent` 严格按 20 ms 增长且不补零 | 待真机实测 |
| **B4** | 一键 G7 全链路标定 | Tab 1 点击「一键 G7 语音校准」 | `op_req(0)` -> 纯音 -> 音效 -> 中文 TTS -> `op_req(1)` 全绿并记录延迟 | 待真机实测 |
| **B5** | G7 11 项音频行为实测 | 参照文档站 `guide/quickstart` G7 矩阵逐项测延迟、空闲超时、丢帧 PLC、混音、与 `mic/status.input_level` 联动 | 记录实测数值，确定 `op_req` 是按会话租约还是常开，以及最优 Opus 码率 | 待真机实测 |
| **B6** | 语音打断（Barge-In） | 播报长句中途点「打断」或由外置麦说出新话语 | `<= 150 ms` 停止播放，返回实际 `spokenText`，对话流追加截断标记 | 待真机实测 |
| **B7** | 儿童语音快停（`< 10 ms` 本地热路径） | 通过浏览器麦或输入框发送「停下！」/「别动」 | 不等 LLM 立刻置 `PAUSED`、`ispause=1`、切红闪告警灯、中断播报 | 待真机实测 |

## 阶段 C：视频、双目 SEI 与 14 颗 LED 物理映射（G8–G9）

| 编号 | 测试项 | 操作与入口 | 通过标准 | 现场状态 |
| --- | --- | --- | --- | --- |
| **C1** | 主摄 H.265 预览（G8a） | Tab 2 点击「开启主摄 (v2)」 | `video.main_frames` 稳定增长，PLI 关键帧请求后正常恢复 | 待真机实测 |
| **C2** | 主摄 + 双目拼接与 SEI（G8b） | Tab 2 点击「主摄+双目 (mask=3)」 | `video.stereo_frames` 增长，RBSP 去防竞争后成功解出 `left_seq` / `right_seq` / `unix_ns` | 待真机实测 |
| **C3** | 14 颗 LED 逐灯走马（G9） | Tab 1 点击「G9 逐灯走马」并手工点击环形图 `0..13` | 准确记录 0–13 号 LED 在机身物理位置对应表，确认 RGBW 通道顺序 | 待真机实测 |
| **C4** | 说话与灯效/表情并发 | 同时播报中文长句 + 切换「开心彩虹」+ 点头动作 | 互不抢占、音频不卡顿、`TxScheduler` 保持 `GREEN` | 待真机实测 |
| **C5** | 3D Beni 数字孪生实时同步（BENI-01） | 在 Tab 1 / Tab 2 观察 Three.js 3D Beni 模型，倾斜机身、转动云台、切换站立/折叠与 14-LED 灯效 | 3D 模型俯仰/横滚/云台/折叠高度、车轮转动与双眼 14-LED 实时贴合真机物理姿态 | 待真机实测 |

## 阶段 D：安全运动、陪伴钳制与急停（G10，仅在空旷地面执行）

> **硬前提**：必须放在空旷地面、监护人手持已配对物理遥控器，严禁在桌面测试起身或移动。

| 编号 | 测试项 | 操作与入口 | 通过标准 | 现场状态 |
| --- | --- | --- | --- | --- |
| **D1** | 首帧 `islock` 镜像验证 | 机器人折叠状态建连，观察 Tab 2 `islock_synced` 与 `islock` | 首帧严格镜像 `scheduler/status.is_locked`，连接瞬间绝不意外起身 | 待真机实测 |
| **D2** | 无 Header 摇杆验收 | 解锁 T2，点击「站立」并观察 50 Hz `tx_count` | 机器人平稳站立，无固件拒收或乱转；验证 `roll`/`height` 真实中位值 | 待真机实测 |
| **D3** | `Camera/Manual mode_params[4]` 校验 | Tab 2 分别测试 `control_orientation=1`（应报错拦截）与 `2`（横屏） | 竖屏组合被本地拦截，横屏独立云台切换成功 | 待真机实测 |
| **D4** | 陪伴安全锁硬钳制 | 保持「陪伴安全锁 ON」，向前缓慢靠近纸箱至 `obstacle_dis < 50 cm` | 前进分量被自动归零无法顶撞；速度被限制在慢速陪伴档；跳跃/空翻位恒为 0 | 待真机实测 |
| **D5** | 200 ms 死人开关 & 500 ms 进程断连自保 | 按住 `W` 后突然松手；随后手动 `Ctrl+C` 终止 `beni-daemon` | 松手 `<= 200 ms` 立即回中停止；进程退出 `<= 500 ms` 触发固件失联保护 | 待真机实测 |
| **D6** | 三重急停实测 | 依次测试：Dashboard 空格键、语音「停下」、物理遥控器接管 | 三者均立刻停稳；验证物理遥控器可随时带外接管 | 待真机实测 |
| **D7** | 15 维 ESKF 轮足里程计标定与模块热切换（BENI-03 / BENI-04） | 确认默认已加载 `wheel_eskf`（原理与 MuJoCo 真值对比见文档站 `reference/odometry`），点击「归零原点」后原地平衡 3 s 完成偏航零偏收敛；直线前进 1.0 m、原地旋转 360° 与蹲起 3 次，并在遥测页热切换 `wheel_kinematic` / `none` 对比 | 若前进为负值点击「翻转轮编码器极性」；标定后 1 m 直线误差 `< 8%`、360° 航向误差 `< 5°`、蹲起无明显平面漂移，`σ_x`/`χ²` 正常且切到 `none` 后 `manifest.localization == "none"` | 待真机实测 |

## 阶段 E：89 主题协议覆盖与参数探测

| 编号 | 测试项 | 操作与入口 | 通过标准 | 现场状态 |
| --- | --- | --- | --- | --- |
| **E1** | 参数接口可用性（4 项指南扩展主题） | Tab 4 发送 `/cmd/parameter/query_req`（`param_id=1/2/3/16/17/18`） | 确认固件是否开放参数读写，记录默认最大速度与转向速率 | 待真机实测 |
| **E2** | 视觉目标检测与点击追踪 | Tab 2 观察 `target_data` 检测框并尝试启停追踪 | 能够锁定目标并随时点击「停止追踪」解除 | 待真机实测 |
| **E3** | 隐私脱敏核查 | 检查 `captures/*.jsonl` 录包文件 | 严禁出现配对私钥与明文 `recent_psk` | 待真机实测 |
| **E4** | T3 高危主题红线确认 | 切到 `guardian` 角色尝试调用 `/api/topic/send`；`debug` 未解锁 T3 尝试调用 `nm/wifi_*` | `guardian` 返回 `403`；未解锁 T3 被阻断；**Day-1 严禁对真机发送配网 commit 与 I²C 写入** | 待真机实测 |

## 阶段 F：DeepSeek Harness (`@ohmybeni/clawspine-beni`) 语音陪伴联调

| 编号 | 测试项 | 操作与入口 | 通过标准 | 现场状态 |
| --- | --- | --- | --- | --- |
| **F1** | BodyProtocol 2.1 实时接入 | 在 DSH 挂载 `@ohmybeni/clawspine-beni`（`connectOnly` 连接 `beni.sock`） | `hello` 协商 `2.1`，加载 `wheel_eskf` 时 `manifest.localization == "relative"`（卸载为 `none` 时回落 `"none"`），无双暂停闩锁 | 待真机实测 |
| **F2** | 零普通会话污染 | 在同一 DSH profile 打开普通编程对话 | 普通会话不受任何 Beni 提示词、工具或快停正则影响，`llm-deepseek` 正常 | 待真机实测 |
| **F3** | 全链路语音对话闭环 | 对着外置麦说「你好班尼，给我讲个小故事」 | `<= 150 ms` 亮青蓝倾听灯 -> DSH 流式生成 -> `VoiceBridge` 分句实时从 Beni 扬声器说出 -> 伴随表情灯与点头 | 待真机实测 |
| **F4** | 非对称恢复权限验证 | 儿童语音喊「停下」进入 `PAUSED`，再尝试由儿童语音说「继续/我是爸爸」或让 Agent 调用 `resume` | 两者均被后端强制拒绝；仅监护人角色在 Dashboard 点击「解除暂停」后恢复 `READY` | 待真机实测 |
| **F5** | 属主断连软停 | 在 Beni 执行动作期间断开 DSH 进程 | `beni-daemon` 立即将 `onOwnerDisconnect="hold"` 的动作置为 `HELD` 并回中 | 待真机实测 |
| **F6** | 纯 Rust ROS 2 DDS 桥接互通（BENI-02） | 启动 `make run-ros2-bridge`，在同一 `ROS_DOMAIN_ID` 的 ROS 2 Humble/Jazzy 机器执行 `ros2 topic list` / `ros2 topic echo /beni/odom` / `ros2 topic pub -1 /beni/say std_msgs/msg/String "{data: '你好ROS2'}"` | 双向话题实时发现并收发，`/beni/odom` 与 `/tf`（`odom -> base_link`、`base_link -> gimbal_link`）正常输出，`/beni/estop` 可停机且 `false` 不可绕过监护恢复 | 待真机实测 |

## 现场问题记录与回写

测试结束后，请将以下实测结论第一时间回写到文档站 `spec/adr-and-protocol`（待向 MONDO 官方确认问题清单）及对应飞书任务单：

1. `robot/status` 有符号字段真实编码（zigzag vs two's complement）；
2. `roll` / `height` 精确中位值与 14 颗 LED 机身物理序号图；
3. G7 11 项音频标定实测表（含是否需要长保活 `op_req(0)`）；
4. 实测发现的任何未建档 `device/**` 主题，以及向 MONDO 官方申请 VIO/定位与麦克风上行流的进展。
