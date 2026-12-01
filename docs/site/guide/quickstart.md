---
translationKey: guide/quickstart
sourceRevision: 3
---

# Day-1 真机 Bring-up 手册（G0–G10）

本手册面向首次拿到 MONDO Beni 真机的开发者，按 **G0 到 G10** 十一个可检验步骤，依次完成局域网配对鉴权、Zenoh/WebRTC 建连、遥测解码、**通过 SDK 播报语音（G7）**、视频预览（G8）与安全慢速驾驶（G10）。目前 **G1–G8a 已在真机上实测跑通**，建连与视频解码的实测排坑细节另见 [真机建连与视频预览排坑手册](../reference/connection-pitfalls.md)。

## 你将学会

- 安全完成 Mondo App 配对凭据导出与本地隔离存放，避免密钥泄露进 Git 仓库。
- 在不依赖视频解码的前提下，以最短路径打通 **G1–G7 让 Beni 通过 SDK 说出第一句人话**。
- 按危险分级逐项验收视频、双目 SEI、14 颗 LED 物理映射与慢速运动/急停保护，并留存真机抓包用于离线回放。

## 开始之前 {#prerequisites}

1. **硬件与现场准备**：
   - 机器人电量大于 **50%**（低于 25% 会触发低电告警并禁用跳跃/空翻）。
   - **物理遥控器在手且已配对**——它是唯一真正带外的急停手段；运动测试必须在空旷地面进行，禁止在桌面起身或行驶。
   - 机器人与开发机接入同一局域网 Wi-Fi，路由器未开启 AP 隔离，且本机放行 **TCP 1024** 与 **UDP 1024**。
2. **Mondo App 一次性配对（详见 `Beni-SDK/docs/MONDO SDK使用简介.md`）**：
   - 近场直连机器人，进入 **「固件中心」→「设备信息」** 连续点击机器人信息卡片 **5 次** 打开隐藏入口。
   - 进入 **「设备管理」→「SDK 设置」→「生成凭据」→「开始配网」→ 打开「SDK 功能」**，立即复制完整 JSON 并保存到被 `.gitignore` 忽略的 `secrets/beni-credentials.json`（私钥只展示一次，切勿提交到仓库）。
3. **开发机环境核查（macOS arm64 / Linux）**：
   - Rust 工具链（`rustc >= 1.85`）、Node.js `>= 22`、`ffmpeg`、`libopus` 与 OpenSSL 3（macOS 通过 `Makefile` 自动传入 `OPENSSL_DIR=/opt/homebrew/opt/openssl@3` 与 `PKG_CONFIG_PATH`）。
   - 关闭可能干扰局域网 ICE 候选地址的 VPN，并在 macOS 首次弹窗时立即允许 `beni-daemon` 接收传入网络连接（防止吃掉 SDP 后 30 秒建连窗口）。
   - 15 维 ESKF 轮足里程计与可加载定位说明见 [轮足里程计与可加载定位](../reference/odometry.md#overview)。

## 闸门总览与解耦路径

**关键策略：G7（说人话）完全不依赖 G8（H.265 视频解码）**。音频播放经由 DataChannel 内的 Protobuf 传输，只要 Offer 正常宣告 H.265 接收轨并打开 `beni` DataChannel，即使视频解码遇到兼容问题也能先完成“说人话”硬目标；所有物理运动测试严格排在最后（G10）。

```mermaid
flowchart LR
  G0["G0 现场与网络"] --> G1["G1 TLS 1.3 外部 PSK"]
  G1 --> G2["G2 信令 Zenoh 回环泵"]
  G2 --> G3["G3 SDP 交换"]
  G3 --> G4["G4 WebRTC DataChannel (<=30s)"]
  G4 --> G5["G5 beni/session 17B"]
  G5 --> G6["G6 T0 只读与全量嗅探"]
  G6 --> G7["G7 说人话 (硬目标)"]
  G6 --> G8["G8 主摄/双目 H.265 + SEI (软目标)"]
  G6 --> G9["G9 14 颗 LED 映射"]
  G7 --> G10["G10 慢速运动与急停 (最后执行)"]
```

## 分步操作 {#steps}

### G0：网络、凭据与现场核查

1. 核对 `secrets/beni-credentials.json` 中的 `sn`、`pair_id`、`private_key`、`device_public_key`、`local_ip`，记录各字段原始编码格式（hex / base64 / UUID 字符串）。
2. 从开发机 `ping` 机器人 `local_ip`，确认低延迟可达；确认物理遥控器开机并可正常接管。
3. **预期结果**：局域网延迟稳定在数毫秒内，凭据文件权限为 `600` 且 `git status` 未追踪。

### G1：TLS 1.3 外部 PSK 握手（TCP 1024）

1. 使用 X25519 私钥与 `device_public_key` 计算 32 字节 ECDH 共享秘密，再用 `HKDF-SHA256(salt=pair_id_16B, info="Beni LAN TLS 1.3 external PSK v1")` 派生 32 字节外部 PSK。
2. 连接机器人 `TCP 1024`，PSK identity 设为 `Beni-SDK-v1`，校验 TLS 1.3 握手在 3 秒内完成。
3. **强制断言**：必须验证 `session_reused is True`、无对端证书、实际协商套件为 `TLS_AES_128_GCM_SHA256`。
4. **预期结果**：留存握手日志；若失败，按容错顺序切换密钥编码，并用 `openssl s_client -tls1_3 -ciphersuites TLS_AES_128_GCM_SHA256 -psk <hex> -psk_identity Beni-SDK-v1` 做独立对照。

### G2：信令 Zenoh 回环泵验证

1. 将标准 `zenoh` 客户端指向本地回环 TCP 端口（关闭 scouting，开启 `TCP_NODELAY`），由字节泵对接 G1 的 PSK-TLS 流。
2. 抓包转储双向首批 Zenoh 握手字节（核对 `InitSyn` / `InitAck` 线协议版本字节，Zenoh 1.x 为 `0x09`）。
3. **预期结果**：信令 Zenoh 会话成功建立；若帧格式或版本不兼容，立刻启用预留的最小手写 Zenoh 1.0 编解码器。

### G3 与 G4：SDP 交换与 30 秒内打开 DataChannel

1. 构造非 trickle、无 STUN/TURN、启用 BUNDLE 与 `rtcp-mux`、绑定局域网网卡的 WebRTC Offer：包含 1 条（先测主摄）或 2 条（主摄 + 双目）H.265 `recvonly` 视频轨，以及名为 `beni` 的可靠有序二进制 DataChannel（不设寿命和重传上限）。
2. 在信令 Zenoh 上**先订阅 `device/sdk/webrtc/answer`，再向 `app/sdk/webrtc/offer` 发布**完整 UTF-8 SDP Offer（`encoding=application/octet-stream`，不带业务 attachment）。
3. 留存机器返回的 Answer 原文（重点核查 `a=fmtp` 与 `a=rtcp-fb` 中的 REMB/TWCC 及 PLI/FIR），确认 TCP 1024 关闭后在 **30 秒内**打开 `beni` DataChannel。
4. **预期结果**：`DataChannel.readyState == "open"`，留存 Offer/Answer 原文至本地抓包目录。

### G5 与 G6：会话 ID 与 T0 全量只读验证

![OhMyBeni 真机 G1–G5 握手时间线、15 维 ESKF 与 HMS 健康监控现场截图](/shots/telemetry-handshake-eskf.png)

1. 在 `beni` DataChannel 上启动业务 Zenoh 会话并订阅 `beni/session`，确认每 250 ms 收到 17 字节载荷（前 16 字节作为后续所有 `app/*` PUT 的 `attachment`，末字节为 `0`）。
2. 发送 `ping_req`、`get_version_req`（`data` 编码为 `12 00`）、`sn_req` 与 `hms/query_active`，核对 `header.seq_num` 回执匹配。
3. 通配订阅 `device/**` 持续 60 秒，统计所有实际推送的 key、到达频率并落盘原始帧；倾斜机身验证 `pitch_angle` 负值编码是 `sint32` 还是 `int32`；试探 `/cmd/parameter/query_req` 是否在当前固件生效。
4. **预期结果**：全部 T0 遥测实时解码，产出首份真机抓包基线（后续用于修正 Mock M2）。

### G7：通过 SDK 说人话（Day-1 硬目标） {#g7-audio-matrix}

按由简到繁五步推进，避免一次性排查多个变量：

1. 先发 `app/cmd/speaker/play_cmd`（`sound_effect_id=0`），确认机器人扬声器物理发声。
2. 发 `app/cmd/audio/op_req`（`operation_type=0`），等待 `device/cmd/audio/op_rsp` 返回 `ret_code=0`。
3. 以严格 20 ms 节拍发送预生成的 1 kHz 正弦波 Opus 帧（48 kHz、单声道、960 样本/帧、`data_size == len(data)` 不补零），验证音质无破音。
4. 发送预合成中文短句（如“你好呀，我是 Beni，很高兴认识你！”），随后在 Dashboard 输入框接入实时 TTS 文本转语音。
5. 结束时发送 `op_req(operation_type=1)` 确认回执。

同时在 G7 顺手完成以下 **11 项音频行为标定**，用于定稿 ADR-008 与 ADR-009：

| # | 标定项 | 判定目标 |
| --- | --- | --- |
| 1 | 连续 20 次 `op_req(0)` 回执延迟分布 | 评估会话租约预热提前量（若 `> 300 ms` 且常开无副作用则改常开） |
| 2 | 幂等性（重复开 / 未开就关） | 确认状态机错误码处理 |
| 3 | 开启后静默 5 / 30 / 120 s | 确认是否存在固件空闲自动关断及 `audio/status` 变化 |
| 4 | 人为丢弃 1 / 5 / 25 帧（序号跳变） | 观察是 PLC 平滑补偿还是爆音，验证 `timestamp` 作用 |
| 5 | 一次突发 10 帧 vs 严格 20 ms 节拍 + 嘴到耳录音 | 推断机器人抖动缓冲深度与端到端播报延迟 |
| 6 | 未开 `op_req` 直接发送帧 | 确认是否静默丢弃 |
| 7 | 通话期间播内置音效与触发本地语音提示 | 确认是否支持混音或抑制板载提示音 |
| 8 | 播放期间观察 `device/status/mic/status.input_level` | 若电平随播报上升，可作为缺失“播放确认”的间接信号 |
| 9 | 断开 WebRTC 重连后的通话状态 | 确认重连是否自动清零 |
| 10 | 0 dBFS 测试音与 16/24/32/64 kbps 码率测试 | 确定主机侧限幅余量与推荐 Opus 码率 |
| 11 | 连续 10 分钟播报 | 检查主机与机器人时钟漂移是否引发周期性卡顿 |

### G8 与 G9：主摄视频与 HUD 预览、LED 物理映射

1. **G8 视频**：先发送 `vt/sdk_preview_req`（`version=1, operation=1, enabled=1`）验证主摄 `960×720 @ 60 fps` H.265 关键帧到达，由 `beni-daemon` 的 `VideoDecoderHub` 解码为 MJPEG 流并在 Dashboard 中叠加飞行姿态 HUD；再按需尝试 `version=2, stream_mask=3` 检查固件是否开放双目拼接与 `MDSTEREOPAIRV1\0\1` SEI。
2. **G9 LED**：通过 `app/cmd/led/ctrl_oneway` 逐颗点亮索引 `0..13`，核对 14 颗 RGBW 眼灯的物理位置映射与 `timestamp_us` 时钟基准。

![Dashboard 主摄实景叠加飞行姿态 HUD 与 3D 数字孪生小窗（校园实景演示流）](/shots/dashboard-video-hud.png)

### G10：慢速运动与安全保护（最后执行）

1. 将机器人置于空旷地面，遥控器握在手中；先通过 `device/status/scheduler/status` 核对 `is_locked` 与 `is_paused`。
2. 构造首帧摇杆，严格保持 `ch0=ch1=ch2=1000`、`ch3=31` 且 `bit59 islock` 镜像当前 `is_locked`，先试探云台微小偏航，再试探起身与低速前进。
3. 依次验证：**Dashboard 空格软急停**、**物理遥控器接管**、以及**主动终止 daemon 进程触发 500 ms 失联自保**（检查是否伴随 HMS `0xF0030402`）。
4. 14 项 `nm/wifi_*` 配网指令与 I²C 透传在 Day-1 **严禁上真机**，仅做离线编码与脱敏单测。

## 出了问题怎么办 {#troubleshooting}

| 现象 | 可能原因 | 处理方法 |
| --- | --- | --- |
| TLS 1.3 握手超时或报 cipher/PSK 错误 | 用了系统 LibreSSL Python、密钥编码格式不符、或 App 中 SDK 开关未开启 | 切换 Homebrew/uv Python 3.13/3.14；核对 App 已显示“已开启”；用 `openssl s_client -psk` 对照定位 |
| SDP 交换成功但 30 秒内 DataChannel 打不开 | macOS 防火墙拦截 UDP 1024、VPN 注入错误 ICE 候选、或路由器 AP 隔离 | 放行入站连接并关闭 VPN；强制绑定局域网网卡 IPv4 候选；确认双方在同一子网 |
| 业务请求全部无回执 | 忘记在 Zenoh `attachment` 中附带 16 字节 `session_id`，或无参请求省略了 `12 00` | 检查 `beni/session` 是否持续推送 17 字节；开启 Raw Hex 日志核对 Protobuf 外层 Envelope |
| 摇杆一发送机器人就剧烈打转或突然起身 | 漏填中位值 `1000/31`、带了空 `header`、或 `islock` 未镜像当前收纳状态 | 立刻松杆并按物理遥控器急停；强制所有摇杆走 `JoystickMixer` 单写者生成 |
| `playback_data` 无声音或有爆音 | 未等 `op_req(0)` 成功回执、把 `data` 补零到 960 字节、或发帧节奏抖动 | 严格等待 `op_rsp ret_code=0`；保证 `data_size == len(data)` 且按 20 ms 稳态节拍发送 |

## 原理与相关说明

- 真机联调实测复现的 7 类建连、SDP Offer、信令与 H.265 视频预览排坑见 [真机建连与视频预览排坑手册（G0–G8）](../reference/connection-pitfalls.md#overview)。
- 完整分层设计、ClawSpine 评估与儿童陪伴架构见 [系统架构与设计](../reference/architecture.md#overview)。
- 14 条 ADR 状态与 85 项协议坑点见 [ADR 决策记录与 Beni 协议核查](../spec/adr-and-protocol.md#adr-register)。
