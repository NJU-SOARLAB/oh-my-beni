---
translationKey: reference/voice-tts-benchmark
sourceRevision: 1
---

<script setup>
import { withBase } from 'vitepress'
</script>

# 语音合成（TTS）实测对比与选型说明

本页记录 OhMyBeni 在 Apple M2 Max（32 GB 统一内存、macOS 27.2.1）上对 7 路同文本中文语音合成方案的实测对比，涵盖系统离线引擎、云端商用 API 与开源本地小模型的下载成本、算力占用、运行费用及真实听感分析，并明确项目确立的语音合成产品分层。当前状态：**实测与架构决策已完成；现有代码仍采用百炼 Qwen 3.1 / Omni 与系统离线回退结构，Provider 优先菜单与 DeepSeek TTS 接入已立项（`BENI-31`）待实施。**

## 概述与选型结论 {#overview}

OhMyBeni 的具身对话主脑依赖云端大模型（DeepSeek / Gemini 等）通过 DeepSeek Harness 驱动。在设备本来就处于联网云端推理的前提下，自托管开源本地 TTS 小模型既要承担数 GB 的分发与下载成本，又会在本机长期抢占数 GB 显存，对移动端（iPhone / iPad）更是难以承受。基于实测数据，项目确立以下三条核心选型原则：

1. **彻底放弃自托管本地开源 TTS 小模型**：不再将 `Kokoro-82M`、`Qwen3-TTS-0.6B`、`VoxCPM` 或 `CosyVoice` 打包进客户端，也不引导用户自行下载离线推理权重。
2. **DeepSeek 作为第一公民（一个 Key 走天下）**：默认在线语音合成优先复用 DSH 已配置的同一把 DeepSeek API Key，直接调用 `/v1/tools/tts` 并提供可选音色（`stella` / `tide`），实现零额外密钥配置开箱即用。
3. **系统离线兜底 + 进阶模板默认隐藏**：断网或零费用场景下默认切换至系统自带的 Apple Gryphon 神经语音（`Voice 2 / Linfei`），替代机械感明显的旧版 `Tingting`；同时在进阶设置（默认折叠隐藏）中提供阿里云百炼（Bailian）、OpenRouter 配置模板以及自定义端点，满足极低单价、多音色或自建服务需求。

**设计边界与非目标**：本页聚焦语音合成（TTS）的选型与实测，并附带对应平台 ASR 计费参考；前端声纹白名单、连续对话寻址守门员与指令聚合邮箱属于上游感知链路，见 [系统架构与设计](./architecture.md#dataflow)。

## Provider 优先的分层架构 {#provider-architecture}

当前仪表盘设置页将「语音与系统朗读」「音色与音量」「语音大脑架构」分散在多个区块中，用户配置路径割裂。下一阶段声音合成重构（`BENI-31`）将交互与后端统一收敛为**先选 Provider、再选该 Provider 对应音色与参数**的两级结构，下游统一汇聚到 `beni-daemon` 的 24 kHz / 48 kHz PCM 转 20 ms libopus 推流管线：

```mermaid
flowchart LR
  subgraph UI["两级语音合成设置 (计划重构 BENI-31)"]
    P1["第一级: 选择 Provider"]
    DS["DeepSeek (第一公民 · 复用 DSH Key)"]
    SYS["系统默认 (Apple Gryphon 神经语音)"]
    ADV["进阶设置 (默认折叠隐藏)"]
    BL["阿里云百炼模板 (Qwen 3.1 · 50+ 音色)"]
    OR["OpenRouter 模板"]
    CUS["自定义端点 (Base URL / Key / Voice)"]
    P2["第二级: 音色选择 · 试听 · 音量 · 直出开关"]
    P1 --> DS --> P2
    P1 --> SYS --> P2
    P1 --> ADV
    ADV --> BL --> P2
    ADV --> OR --> P2
    ADV --> CUS --> P2
  end

  subgraph Audio["beni-daemon 统一播放管线 (现已实现)"]
    PCM["24 kHz / 48 kHz Mono PCM"]
    OPUS["48 kHz · 20 ms libopus + AEC 参考环"]
    SPK["Beni 机身扬声器"]
    PCM --> OPUS --> SPK
  end

  P2 --> PCM
```

在这一分层下，绝大多数用户只需在初次启动时填入一把 DeepSeek Key，即可同时获得主脑对话、语音识别与自然语音播报；需要压缩长期大流量播报费用或切换 50+ 音色（如童声）的用户，展开进阶设置一键套用阿里云百炼模板即可。

## 成本、下载与本机算力对比 {#cost-and-compute}

测试统一使用一段 102 汉字（约 18–22 秒）的中文口语文本。家庭陪伴月度费用按**每天播报 3,000 汉字（约 10 分钟）→ 每月 9 万汉字（约 5 小时）**估算，美元汇率按 `1 USD ≈ ¥7.25` 折算。

| 音源 / 模型 | 下载与包体成本 | 本机计算成本（M2 Max 32 GB） | 云端费用（万字 / 月均） | 定位与状态 |
| --- | --- | --- | --- | --- |
| **Apple `Tingting` (compact)** | `0 MB`（系统预装） | 极低（CPU 不足 1s，内存几十 MB） | `¥0` | 当前 CLI `say` 兜底 |
| **Apple `Voice 2 / Linfei`** | `0 MB`（系统自带） | 极低（ANE/CPU 不足 1s，内存几十 MB） | `¥0` | **离线默认目标（`BENI-31`）** |
| **DeepSeek TTS API** | `0 MB`（复用 DSH Key） | `0`（整句 3.9–4.7s，支持 WS 流式） | 半价 `¥3.26` / `~¥29`<br>原价 `¥6.53` / `~¥59` | **在线第一公民目标（`BENI-31`）** |
| **千问百炼 `qwen-audio-3.1-tts-flash`** | `0 MB`（需百炼 Key） | `0`（整句 20.1s 耗时 **2.29s**） | `¥0.31` / `~¥2.8` | **当前已接入** · 进阶模板 |
| **Kokoro-82M**（开源本地） | `356 MB` + 运行时 | 实测冷启 6.77s / 18.5s，MLX 峰值 **3.0 GB** | `¥0`（耗本机电量） | 实测后**放弃** |
| **Qwen3-TTS-0.6B**（开源本地） | `2.50 GB`（4-bit `1.69 GB`） | 实测热态 10.14s / 22.0s，MLX 峰值 **7.59 GB** | `¥0`（高显存/发热） | 实测后**放弃** |
| **VoxCPM1.5 / CosyVoice2-3**（0.5B） | `0.63–2.50 GB`（量化/FP16） | M 芯片参考 RTF `0.15–0.4×`，内存 `4–6 GB` | `¥0`（高显存/发热） | 评估后**放弃** |

关键计费细节与补充核实如下：

- **DeepSeek `/v1/tools/tts` 与 `/v1/tools/asr` 性质核实**：截至 2026 年 12 月，DeepSeek 官方语音能力以闭源托管云端 API 提供（官方仅开源前端演示仓库 `deepseek-ai/chat-demo`，未发布语音模型权重）；DeepSeek Harness 官方实验性本地语音插件 `@deepseek-ai/dsh-experimental-voice-input-bundle` 内置的离线 ASR 实为阿里开源的 `SenseVoice`。TTS 按计费字符收费（1 个汉字计 2 个计费字符），原价 `$0.45 / 万计费字符`，限时半价 `$0.225 / 万计费字符`；提供 `stella`（女声）与 `tide`（男声），支持 `POST` 整段返回及 `wss://api.deepseek.com/v1/tools/tts` 实时流式 24 kHz PCM，内置 `filter_markdown: true`。
- **千问 `qwen-audio-3.1-tts-flash` 实测 Token 成本**：华北 2（北京）地域原价为输入 `¥1.5 / 百万 Token`、输出 `¥12 / 百万 Token`。本次 102 汉字（20.08 秒）实测返回 `usage = { input_tokens: 106, output_tokens: 251 }`（对应约 `12.5 Hz` 音频 Token），单次成本仅 `¥0.00317`，折合每万汉字约 `¥0.31`，比 DeepSeek TTS 便宜 10–20 倍，且内置 50+ 音色（含童声与外语）。
- **ASR 配套费用参考**：DeepSeek `/v1/tools/asr` 为非流式整段转写（单次上限 120 秒 / 8 MiB，支持 21 语种自动检测），半价 `$0.058 / 小时`（约 `¥0.42 / 小时`，原价 `¥0.84 / 小时`），与 OhMyBeni 现有 VAD 切句上传链路天然契合；阿里云百炼 `qwen3-asr-flash` 文件版约 `¥0.79 / 小时`，实时版 `qwen3-asr-flash-realtime` 约 `¥1.19 / 小时`。

## 7 路同文本试听与听感分析 {#listening-benchmark}

以下 7 段音频均使用完全相同的中文文本生成，并转码为 48 kbps AAC（`.m4a`）以便在文档站直接试听。朗读原文：

> 刚才我做了联网检索，并在你这台电脑上实测了一下。默认的中文合成音落在了早期压缩拼接的婷婷音色上，所以听起来比较机械；而系统里其实已经自带了一个苹果的神经语音引擎，自然度会有明显差别。你听听看，这两个声音差别大吗？

### 1. Apple `Tingting`（macOS 默认 compact，23.91s）

<audio controls preload="none" :src="withBase('/audio/tts-benchmark/tingting-compact.m4a')"></audio>

典型的早期单元拼接导航腔：一字一顿、音素拼接痕迹明显，句内几乎没有呼吸感与语调起伏，“实测了一下”和结尾疑问句都念得僵硬发平。命令行 `say -v Tingting` 以及未按质量筛选的默认 `AVSpeechSynthesisVoice(language: "zh-CN")` 都会落到这一档。

### 2. Apple `Voice 2 / Linfei`（本机 Gryphon 神经语音，21.18s）

<audio controls preload="none" :src="withBase('/audio/tts-benchmark/apple-gryphon-voice2.m4a')"></audio>

音色底色和细腻度比 `Tingting` 跃升了两个档次，已接近 Siri 中文女声的神经声码器质感，且无需联网、零额外下载。但它仍保留“纯朗读 API”的局限：遇到“默认的中文 / 合成音”“苹果的神经 / 语音引擎”这类较长技术短语时，容易插入不自然的微小停顿，缺少真人对话时的情绪连贯性。此外，我们在代码核查中发现 [MacNativeAudioManager.swift](https://github.com/NJU-SOARLAB/oh-my-beni) 目前对系统合成统一设置了 `pitchMultiplier = 1.05`——对神经语音强行拉高音高反而会引入电音感，后续在 `BENI-31` 中需恢复为原声 `1.0`。

### 3. DeepSeek TTS API — `stella`（女声，19.48s）

<audio controls preload="none" :src="withBase('/audio/tts-benchmark/deepseek-stella.m4a')"></audio>

实测表现属于第一梯队：声线明亮柔和，长句断句准确流畅，“默认的中文合成音”“苹果的神经语音引擎”一口气自然带过，句间换气清晰真实；尤其最后一句“你听听看，这两个声音差别大吗？”的轻重音和尾音上扬非常像真人面对面聊天。短板是官方当前仅提供两个音色且不支持语速或情绪参数调节。

### 4. DeepSeek TTS API — `tide`（男声，18.60s）

<audio controls preload="none" :src="withBase('/audio/tts-benchmark/deepseek-tide.m4a')"></audio>

低沉松弛的青年男声，语速略快于 `stella`，气口和语句重心控制同样自然，听不出播音腔或机械切分痕迹，适合偏好沉稳陪伴音色的场景。

### 5. 千问百炼 `qwen-audio-3.1-tts-flash` — `longanwen_v3.1`（龙安温，20.08s）

<audio controls preload="none" :src="withBase('/audio/tts-benchmark/qwen31-longanwen.m4a')"></audio>

与 DeepSeek `stella` 同属第一梯队：吐字温润知性、换气自然，长复合名词无异常卡顿，结尾问句语气自然上扬；整句 20 秒音频云端往返仅 `2.29s`，且单价只有 DeepSeek TTS 的 1/10 到 1/20，外加 50+ 音色可选，是最具性价比的进阶选择。

### 6. 开源本地 — `Kokoro-82M`（`zf_xiaoxiao`，18.52s）

<audio controls preload="none" :src="withBase('/audio/tts-benchmark/kokoro-82m-xiaoxiao.m4a')"></audio>

以 82M 参数量来说表现已远好于 `Tingting`，语速流畅、几乎无杂音；但中文回听能明显察觉受限于前端 G2P 与语料规模，部分词组声调偏僵硬（如“合成音”“婷婷音色”），带有轻微“播音/外腔感”，结尾疑问句语调也偏平，整体听感明显落后于云端 API 和 `Qwen3-TTS-0.6B`。

### 7. 开源本地 — `Qwen3-TTS-12Hz-0.6B-CustomVoice`（`serena`，22.00s）

<audio controls preload="none" :src="withBase('/audio/tts-benchmark/qwen3-tts-06b-serena.m4a')"></audio>

本地开源模型中唯一在听感上真正追平云端第一梯队的方案：气声细腻、停顿舒服、问句起伏自然，完全不像传统离线语音。然而它为这份自然度付出的本地资源代价（2.5 GB 下载、M2 Max 上 7.59 GB 峰值显存、合成 22 秒耗时 10.14 秒）也直接证明了在客户端内置本地大 TTS 并不划算。

## 为什么彻底放弃自托管本地开源小模型 {#why-drop-local-models}

结合上述实测，放弃本地开源 TTS 小模型并非拍脑袋决策，而是四笔硬账叠加后的必然结论：

1. **轻的不好听，好听的太重**：`Kokoro-82M` 虽然权重仅 356 MB，但中文口语自然度甚至难以全面压过零下载的 Apple `Voice 2`；真正能打的 `Qwen3-TTS-0.6B` 则需要 `1.69–2.50 GB` 权重，且在 M2 Max 32 GB 机器上单次热态推理峰值显存高达 `7.59 GB`、RTF 为 `0.461`（生成 22 秒需 10.14 秒）。
2. **与云端主脑前提矛盾**：OhMyBeni 的核心交互本来就需要联网调用云端大模型（DeepSeek / Gemini），用户为了省下每月几元到几十元的云端 TTS 费用，去承担数 GB 下载、多套 Python/ONNX/MLX 运行时打包维护和常驻显存占用，投入产出比极低。
3. **分发网络与移动端不可行**：本次实测中，国内直连 HuggingFace 下载被限速至约 `200 KB/s`（下载 1.7 GB 需 2 小时以上），即便切至 ModelScope（21.5 MB/s）也需近 2 分钟下载 2.5 GB；更重要的是 iPhone / iPad 的可用内存和散热预算根本无法让 0.6B 级 TTS 模型常驻后台。
4. **断网兜底已有零成本正解**：macOS 与 iOS 生态已内置系统级神经语音（`Voice 2 / Linfei` 等 Gryphon 资产）与离线语音识别（`SpeechAnalyzer`），不增加 1 字节安装包体积即可满足断网回退。

## 当前实现位置与后续重构规划 {#implementation-and-roadmap}

核查当前仓库源码，语音合成相关逻辑分布如下：

- `crates/beni-daemon/src/omni_realtime.rs`：当前实现百炼 `qwen-audio-3.1-tts-flash`（`tts_31_pcm24k`，约 600 ms 首包）与 `qwen3.8-omni-flash-realtime` 合成，以及 50+ 音色表 `AUDIO31_VOICES` 与 `OMNI_VOICES`。
- `crates/beni-daemon/src/audio.rs`：管理统一 48 kHz / 20 ms libopus 音频推流与 AEC 参考信号；非原生 App 模式下离线回退到 `say -v Tingting`（默认值 `BENI_MACOS_VOICE = "Tingting"`）；原生 App 模式下优先走注入的 `SystemTtsProvider`（`synthesize_pcm48k(text, None)`）。
- `apps/macos/Sources/MacNativeAudioManager.swift`：封装 macOS `AVSpeechSynthesizer.write` 48 kHz 离线合成；`preferredChineseVoice()` 优先匹配 `.premium` / `.enhanced`（在已安装本机神经语音的 Mac 上会命中 `com.apple.ttsbundle.gryphon-neural_Linfei_zh-CN_premium`），但目前第 275–276 行硬编码了 `rate = default * 1.02` 与 `pitchMultiplier = 1.05`。
- `apps/dashboard/src/components/SettingsModal.tsx`：当前将系统离线语音、语音大脑架构、百炼密钥与音色分散在「语音与系统朗读」和「音色与音量」两个面板中。

**下一阶段重构范围（已登记至 `BENI-31`，暂未改代码）**：

- 重构设置页为**先选 Provider → 再选音色与参数**的清晰层级：顶层暴露 `DeepSeek（默认，复用 DSH Key）` 与 `系统默认（Apple Gryphon 神经语音）`；进阶折叠区提供 `阿里云百炼模板`、`OpenRouter 模板` 与 `自定义端点`。
- 在 `beni-daemon` 补齐 DeepSeek `/v1/tools/tts`（WebSocket 流式 24 kHz PCM + HTTP 降级，`stella` / `tide` 可选）以及可配置 OpenAI-Compatible / 自定义端点 TTS 后端。
- 在 `MacNativeAudioManager.swift` 中显式优先 `gryphon-neural` 中文音色并默认恢复 `pitchMultiplier = 1.0`，消除对神经语音的人为变调畸变。

## 复现方式与已知局限 {#verification}

可在 macOS 本机使用以下命令快速核查可用系统语音并复现云端 TTS 对比：

```bash
# 1. 查看 macOS 命令行 say 可见中文音色（通常看不到 gryphon-neural）
say -v '?' | grep -i zh_

# 2. 通过 AVFoundation 枚举实际可用的高阶与神经中文音色
swift -e '
import AVFoundation
for v in AVSpeechSynthesisVoice.speechVoices() where v.language.hasPrefix("zh") {
  print(v.language, v.quality.rawValue, v.name, v.identifier)
}
'

# 3. 复现 DeepSeek TTS（返回流式 WAV，部分播放器需修正 RIFF/data 头长度）
curl -s https://api.deepseek.com/v1/tools/tts \
  -H "Authorization: Bearer $DEEPSEEK_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{"text":"你好，我是班尼。","voice_id":"stella","format":"wav"}' \
  --output deepseek-stella.wav
```

**已知局限与待核实项**：

- **DeepSeek 流式 WAV 头**：`POST /v1/tools/tts` 在 `format: "wav"` 时返回的 RIFF/data 区块长度为流式占位值（`0xFFFFFFFF`），直接用部分播放器打开会显示异常总时长；后续在 `beni-daemon` 接入时应直接使用 `format: "pcm"`（原始 24 kHz s16le）进入统一推流管线，绕过 WAV 头解析。
- **第三方 App 无法直接调用 Apple Siri / Gryphon 私有神经语音**：实机验证确认，`com.apple.ttsbundle.gryphon-neural_Linfei_zh-CN_premium` 仅对 Apple 官方签名二进制（如 `swift -e` / 系统内置语音服务）可见；第三方与自签名 macOS / iOS App（即便使用 `Apple Development` 证书签名）调用 `AVSpeechSynthesisVoice` 时会被系统过滤。因此离线模式会自动选用本机已安装的最高阶公开中文语音（`.premium` → `.enhanced` → 默认 `Tingting`）；如需更自然的离线效果，可在「系统设置 → 辅助功能 → 朗读内容 → 系统声音 → 中文（中国大陆）」下载公开的增强/高级中文语音（如 Tingting 增强 / Lili 高级 / Yue 高级），切回 App 即自动生效。
- **云端单价时效性**：DeepSeek 半价促销与百炼 2026 年 9 月调价后的单价均以对应平台控制台实时计费为准。

上手部署与真机语音链路操作见 [Day-1 真机 Bring-up 手册](../guide/quickstart.md#g7-audio-matrix)，整体架构见 [系统架构与设计](./architecture.md#overview)。
