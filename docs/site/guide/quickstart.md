---
translationKey: guide/quickstart
sourceRevision: 13
---

# Day-1 真机 Bring-up 手册（G0–G10）

本手册面向首次拿到 Mondo Beni 真机的开发者，按 **G0 到 G10** 十一个可检验步骤，依次完成局域网配对鉴权、Zenoh/WebRTC 建连、遥测解码、**通过 SDK 播报语音（G7）**、视频预览（G8）与安全慢速驾驶（G10）。如果你希望直接开箱使用，建议先阅读 [安装与多端构建指南](./apps.md#platforms) 下载预编译的 **macOS App（`v0.1.1`）**，或按平台自行编译 iPhone / iPad / macOS / Android 应用，再回到本页的 [App 首次配置引导](#app-onboarding)。目前 **G1–G8a 已在真机上实测跑通**，建连与视频解码的实测排坑细节另见 [真机建连与视频预览排坑手册](../reference/connection-pitfalls.md)。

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
   - 打开 Mondo App 并近场连上 Beni，进入 **「固件中心 → 设备信息」** 连续点击机器人信息卡片 **5 次** 打开隐藏入口。
   - 进入 **「设备管理 → SDK 设置」**，依次点击 **「生成凭据」**、**「开始配网」** 并打开 **「SDK 功能」** 开关，立刻复制完整 JSON（私钥只展示一次，切勿提交到仓库）。使用 iOS / macOS App 时可在新手引导里直接粘贴保存；使用桌面命令行 `beni-daemon` 时保存到被 `.gitignore` 忽略的 `secrets/beni-credentials.json`。
3. **开发机环境核查（macOS arm64 / Linux）**：
   - Rust 工具链（`rustc >= 1.85`）、Node.js `>= 22`、`ffmpeg`、`libopus` 与 OpenSSL 3（macOS 通过 `Makefile` 自动传入 `OPENSSL_DIR=/opt/homebrew/opt/openssl@3` 与 `PKG_CONFIG_PATH`）。
   - 关闭可能干扰局域网 ICE 候选地址的 VPN，并在 macOS 首次弹窗时立即允许 `beni-daemon` 接收传入网络连接（防止吃掉 SDP 后 30 秒建连窗口）。
   - 15 维 ESKF 轮足里程计与可加载定位说明见 [轮足里程计与可加载定位](../reference/odometry.md#overview)。

## 用 App 引导完成首次配置 {#app-onboarding}

安装预编译 macOS App（`v0.1.1`）或自行编译 iPhone / iPad / macOS 应用（详见 [安装与多端构建指南](./apps.md#macos-release)）后，首次启动时会自动打开 7 页新手引导，把上面的局域网配对，以及 G7 之后语音对话和 Agent 使用的模型服务按顺序配完。引导完成或点击「跳过引导」后，完成标记会直接保存在原生 `UserDefaults`（`ohmybeni.onboardingDone`）中——这是因为内嵌 `beni-daemon` 在 `8765` 端口被占用时会退避到临时端口，网页 `localStorage` 会随来源变化而重置。之后随时可在「设置」右上角点击「新手引导」重新打开；浏览器版 Dashboard 不会自动弹出，需要时在地址后追加 `?onboarding=1`。

| 引导页 | 要做的事 | 对应本手册 |
| --- | --- | --- |
| 功能介绍（3 页） | 通过实时 3D Beni 动画（对话、驾驶、起身环顾）了解三块核心能力 | — |
| 连接你的 Beni | 粘贴 Mondo App 导出的配对 JSON（可按需覆盖 IP），保存并连接真机 | 开始之前第 2 步、G0–G5 |
| 选择基础模型服务 | 选择 API 密钥预设，同时配置 Agent 和语音，或在本机托管的驾驶舱中使用 ChatGPT 账号 | G7 之后的语音对话与 Agent |
| 唤醒词与音色 | 录 2～3 遍唤醒词，试听并挑选音色（可选，可跳过） | G7 |
| 准备好了 | 核对配置清单，点击四张功能入口卡之一开始使用 | — |

![OhMyBeni 新手引导首屏：实时 3D Beni 动画与「喊一声，它就听见」功能介绍](/shots/onboarding-welcome.png)

以下四种 API 密钥预设会同时配置 Agent 和语音。如需使用 ChatGPT 账号，请参阅[在本机托管的驾驶舱中登录 ChatGPT](#chatgpt-account)。

| 选项 | 需要的密钥 | 大脑路由 / 模型 | 语音识别与合成 |
| --- | --- | --- | --- |
| 阿里云百炼 Token Plan（推荐） | Token Plan 专属 Key（`sk-sp-…`） | `bailian` / `deepseek-v4.1-flash`（主机 `token-plan.cn-beijing.maas.aliyuncs.com`） | ASR：`qwen-audio-3.0-asr-flash`（托管于 `qwen-audio-3.0-realtime-plus`）；TTS：`qwen-audio-3.0-tts-plus`（音色 `longanlingxin` 默认 / `longanlufeng`） |
| 阿里云百炼 | 百炼标准按量 API Key（`sk-…`） | `bailian` / `deepseek-v4.1-flash` | 百炼实时流式识别；TTS：`qwen-audio-3.1-tts-flash` |
| DeepSeek 官方 | DeepSeek API Key（`sk-…`） | `deepseek-official` / `deepseek-flash` | DeepSeek 识别与合成 |
| OpenRouter | OpenRouter API Key（`sk-or-…`） | `openrouter` / `deepseek/deepseek-v4.1-flash` | OpenRouter 识别与合成 |

![OhMyBeni 新手引导「选择基础模型服务」页：已选中推荐的阿里云百炼 Token Plan 预设并显示单密钥输入框](/shots/onboarding-provider.png)

使用时注意以下几点：

- **Token Plan 与标准百炼共用密钥槽位**：`beni-daemon` 内只有一个百炼密钥槽位，也没有单独的 `bailian-token-plan` 路由或独立密钥字段。后台通过已配置的 `ws_base_url` 主机是否以 `token-plan.` 开头（`is_token_plan_url`）区分两者，并自动切换对应的对话地址、托管识别模型与合成音色；Token Plan 直接使用其云端识别与合成，不再回退到本机离线语音。由于 Token Plan 不提供 HTTP 批量识别接口和独立 ASR Socket，后台始终走托管实时转写（`qwen-audio-3.0-asr-flash` on `qwen-audio-3.0-realtime-plus`）。
- **密钥只留在本机，切换无需重启 Agent**：选择 `bailian`（含 Token Plan）或 `openrouter` 时，内嵌 DSH 会把大脑请求发往 `beni-daemon` 的本机回环端点 `/api/brain/<route>/v1/chat/completions`；daemon 校验每次启动生成的回环令牌后，再附上真实密钥并流式转发上游响应，因此更换方案或密钥不需要重启 Agent。实现见 `apps/dashboard/src/baseProviders.ts`、`crates/beni-daemon/src/omni_realtime.rs`（`brain_upstream`、`handle_brain_proxy`）、`crates/beni-daemon/src/http_api.rs` 与 `packages/dsh-mobile-runtime/src/mobile-dsh-boot.mjs`（`brainProxyRoutes`）。
- **重看引导不会覆盖手动语音配置**：引导只在你输入了新密钥或所选方案与当前生效方案不同时才写入配置。如果想让大脑和语音分别走不同厂商，先在引导里配好大脑，再到「设置 → 语音」里单独修改语音引擎。
- **听觉守门员后端**：本机已有 DeepSeek Key 时保持 `deepseek`；没有 DeepSeek Key 时，两种百炼方案自动切为纯规则判定（`deterministic_only`），OpenRouter 方案切为 `gemini_audio`。

**当前状态**：

- **已验证（2026-12-03）**：使用真实 Token Plan Key 在 Token Plan OpenAI 兼容端点完成 `deepseek-v4.1-flash` 对话补全；在隔离启动的 `beni-daemon` 中应用 Token Plan 预设，使用 `longanlingxin` 与 `longanlufeng` 两个音色均完成语音合成，并正确转写了中文测试语音。在已安装的 macOS App 中，内嵌 DSH 已能列出并选用 `bailian` 与 `openrouter` 路由，回环代理对无令牌请求正确返回 HTTP `401`。
- **尚未验证**：三种非 DeepSeek 预设在物理真机上的完整语音对话闭环；百炼标准端点上的模型名 `deepseek-v4.1-flash`（目前仅在 Token Plan 端点确认）；使用真实密钥的 OpenRouter 路由；以及物理 iPhone / iPad 上的新手引导实测（界面布局、麦克风录制唤醒词、真机配对）。
- **已知限制**：`bailian` 与 `openrouter` 预设需要使用 iOS 或 macOS App 内嵌的 DSH。桌面端使用 ChatGPT 账号时，请按下文配置托管 DSH。

### 在本机托管的驾驶舱中登录 ChatGPT {#chatgpt-account}

1. 在运行 `beni-daemon` 和托管 DeepSeek Harness（DSH）的同一台电脑上，使用守护进程输出的**回环地址**打开驾驶舱。页面和 API 的协议、主机名和端口须一致。选择调试角色，并确保本地端口 `1455` 可供浏览器登录回调使用。
2. 打开**设置 → Agent 与大模型 → ChatGPT 账号**，点击**使用 ChatGPT 登录**。新手引导的模型服务页也有同一张账号卡片。在 OpenAI 页面授权使用套餐额度后返回驾驶舱。连接成功后，卡片会列出当前账号可用的模型。
3. 选择模型并点击**使用 GPT**。当前 Agent 会话会切换到所选模型，后续语音对话也会使用这个已保存的工作模型。听觉守门员会切换到本地规则判定。DSH 将账号授权保存在本机。退出账号也会影响共用同一 `DSH_HOME` 的其他配置。
4. 如需在 macOS 上使用语音，可在卡片出现**使用本地语音**时点击该按钮，分别将语音识别和语音合成切换到本机。独立运行的守护进程使用已安装的 macOS 26 对应语言识别资源，并通过 `say` 和 `ffmpeg` 合成播报。另行安装语言资源后，重启独立守护进程即可刷新可用语言列表。

**切换模型。** 在 Agent 控制台选择可用的 DeepSeek 模型即可切回。使用直连语音链路时，通过模型选择器将文字和语音对话切到 ChatGPT 也会启用本地过滤。选择器会检查账号权限和本地模型列表。切换被拒绝时，原有语音设置仍然有效。如果加载列表失败，可在 ChatGPT 账号卡片中点击**刷新模型**重试。

**每次唤醒只收一条指令。** 打开**设置 → 免提与唤醒**，选择**唤醒词触发 → 只收一条指令**，确认停顿时长为 **2000 毫秒**，保存免提设置。开启免提后，说「班尼，现在几点了？」。叫完名字或说话途中可以停顿，只要不满两秒就能继续。连续两秒没有人声，录音自动结束。如果只叫了名字，Beni 会回到待机状态。每次提问前都需要重新叫名字，包括 Beni 刚刚回答完时。

免提开启时，电脑麦克风会持续检测唤醒词。在支持本机语音识别的 Mac 上，守护进程先在本地检查，再将可能的指令交给所选的识别引擎。没有本机识别功能时，检测唤醒词可能需要云端转写。每次将语音交给 Agent 前，系统还会根据转写内容判断说话对象，过滤对旁人说的话。语意模糊时可能误判。按键说话无需唤醒词，也会检查说话对象。

**语音回复语言**。确认你在对 Beni 说话后，应用会在本机逐条判断指令的语言。英文指令用英语回复，其他指令默认用普通话回复。只说数字等无法判断语言的情况也默认用普通话。中英混说时，应用会根据提问的用语判断。使用双语识别引擎时，直接换一种语言提问即可。**CN / EN** 设置界面、文字聊天和 Apple 本地语音识别的语言。Mac 和 iPhone 的本地语音合成会根据每次回复的语言朗读简短应答和正式回答。

在语音识别 → 执行模型 → 语音合成模式下，将语音合成引擎设为 **DeepSeek**，就能用选定的音色听到中英文回复。模型处理期间，Beni 会按回复语言先说一句「收到」或「I got it」。这些短语由本机预先合成，声音可能与正式回复不同。扬声器已关闭或本机语音尚未就绪时，Beni 会跳过短语。

**如需停止播报**，在全双工免提模式下开启停止指令后，说「别说了」。也可以点击**打断**按钮，麦克风静音时同样有效。Beni 会忽略播报期间录到的普通对话，请等它说完再提下一个问题。紧急停止功能仍可独立使用。Beni 播报或移动时，如果已保存的唤醒词模板没有命中，且设备无法在本地检测停止指令，系统可能会将该段录音发送给所选的语音识别引擎。这次检查只能停止播报或移动，无法触发新的指令。

**浏览器显示成功，驾驶舱却显示登录失败。** 本机回调页只确认浏览器已返回。DSH 还要连接 `auth.openai.com` 换取令牌并保存授权，再连接 `api.openai.com` 获取模型列表。如果驾驶舱提示网络错误，且浏览器使用了代理，请检查托管 DSH 启动环境中的 `HTTPS_PROXY`，并确保 `NO_PROXY` 包含 `localhost` 和 `127.0.0.1`。调整后重启托管 DSH，重新发起登录。请勿分享回调链接。

**账号可用的模型没有出现在下拉列表中。** 点击**刷新模型**。OhMyBeni 会将账号可用的模型与托管 DSH 自带的模型库进行比对。如果卡片提示本机模型库尚未收录某个模型，请更新托管运行环境，重启 DSH 后再次刷新。例如，`@earendil-works/pi-ai` 的 `1.10.0` 版已收录 GPT-6.3 Astra 及其工具调用配置，`1.8.0` 版尚未收录。重新登录不会更新模型库。

本地集成测试使用 DSH `0.2.3-alpha.4` 和 Node.js `24.22`，先在 Pi `1.8` 上验证登录和推理流程，再在 Pi `1.10` 上验证 GPT-6.3 Astra 的模型选择、文字对话和语音请求路由。测试使用模拟响应。用自己的账号登录后，可在 Agent 控制台输入一个简短问题，确认是否收到回复。

Beni 会把用户输入的文本和本轮所需的对话上下文发给 OpenAI，语音对话还会发送识别得到的文字。ChatGPT 套餐授权适用于符合条件的 Responses API 请求，识别与合成由 Beni 中选定的语音服务处理。[ChatGPT 套餐授权说明](https://developers.openai.com/siwc/token-sharing-open-source) · [可用模型](https://developers.openai.com/siwc/token-sharing-open-source/models-and-inference) · [使用限制](https://developers.openai.com/siwc/token-sharing-open-source/preview-limitations)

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
