---
translationKey: reference/voice-tts-benchmark
sourceRevision: 1
---

<script setup>
import { withBase } from 'vitepress'
</script>

# Voice Synthesis (TTS) Benchmark & Provider Selection

This page documents OhMyBeni's empirical benchmark across 7 Chinese text-to-speech (TTS) candidates measured on an Apple M2 Max (32 GB unified memory, macOS 27.2.1), covering download footprint, local compute cost, cloud operating expense, and direct listening impressions. Current status: **benchmarking and architectural decisions are complete; current code still uses Bailian Qwen 3.1 / Omni plus offline system fallback, while the Provider-first settings redesign and DeepSeek TTS backend are tracked in `BENI-31` and pending implementation.**

## Overview & Selection Decision {#overview}

OhMyBeni's embodied companion brain relies on cloud foundation models (such as DeepSeek and Gemini) orchestrated through DeepSeek Harness. Because the robot is already online for cloud reasoning, self-hosting open-source local TTS models delivers poor engineering trade-offs: lightweight models fall short on Chinese naturalness, while competitive 0.6B models demand multi-gigabyte downloads and over 7 GB of peak unified memory, which is impractical on laptops and impossible on mobile devices. Based on our measurements, the project establishes three principles:

1. **Drop self-hosted open-source local TTS models completely**: OhMyBeni will not bundle `Kokoro-82M`, `Qwen3-TTS-0.6B`, `VoxCPM`, or `CosyVoice`, nor ask users to download gigabyte-scale local synthesis weights.
2. **Make DeepSeek the first-class default (one key for everything)**: Online synthesis defaults to reusing the existing DeepSeek API key already configured for DSH, calling `/v1/tools/tts` with selectable voices (`stella` / `tide`) so new users need zero extra credentials.
3. **System offline fallback + hidden-by-default advanced templates**: Offline or zero-cost playback defaults to Apple's on-device Gryphon neural voice (`Voice 2 / Linfei`) rather than legacy compact `Tingting`. Under a collapsed Advanced Settings section, users can unlock pre-filled templates for Alibaba Bailian (Qwen 3.1, ultra-low cost and 50+ voices), OpenRouter, or custom endpoints.

**Scope & Non-Goals**: This page covers TTS selection, cost accounting, and listening analysis (with companion ASR pricing notes). Speaker verification whitelists, continuous-dialogue gatekeeping, and utterance coalescing live upstream in the perception pipeline; see [System Architecture & Design](./architecture.md#dataflow).

## Provider-First Tiered Architecture {#provider-architecture}

The current Dashboard settings split system offline speech, voice brain architecture, Bailian credentials, and voice selection across separate panels, creating confusing dependencies. The planned `BENI-31` refactor reorganizes both UI and backend into a clean two-step hierarchy—**choose the Provider first, then configure voices and playback controls for that Provider**—feeding into `beni-daemon`'s unified 24 kHz / 48 kHz PCM to 20 ms libopus streaming pipeline:

```mermaid
flowchart LR
  subgraph UI["Two-Step Voice Synthesis Settings (Planned BENI-31)"]
    P1["Step 1: Select Provider"]
    DS["DeepSeek (First-Class · Reuses DSH Key)"]
    SYS["System Default (Apple Gryphon Neural)"]
    ADV["Advanced Settings (Collapsed by Default)"]
    BL["Alibaba Bailian Template (Qwen 3.1 · 50+ Voices)"]
    OR["OpenRouter Template"]
    CUS["Custom Endpoint (Base URL / Key / Voice)"]
    P2["Step 2: Voice · Preview · Volume · Speaker Direct"]
    P1 --> DS --> P2
    P1 --> SYS --> P2
    P1 --> ADV
    ADV --> BL --> P2
    ADV --> OR --> P2
    ADV --> CUS --> P2
  end

  subgraph Audio["beni-daemon Unified Playback Pipeline (Implemented)"]
    PCM["24 kHz / 48 kHz Mono PCM"]
    OPUS["48 kHz · 20 ms libopus + AEC Ref Ring"]
    SPK["Beni Onboard Speaker"]
    PCM --> OPUS --> SPK
  end

  P2 --> PCM
```

Under this layout, most users enter a single DeepSeek API key at setup and immediately get reasoning, speech recognition, and natural voice output. Users who want ultra-low long-form storytelling cost or 50+ voices (including child voices) can expand Advanced Settings and apply the Bailian template with one click.

## Cost, Download & Local Compute Comparison {#cost-and-compute}

All candidates were evaluated on the exact same 102-character Mandarin conversational passage (~18–22 seconds of speech). Monthly companion cost assumes **3,000 Chinese characters/day (~10 minutes of speech) → 90,000 characters/month (~5 hours)** at `1 USD ≈ ¥7.25`.

| Voice Source / Model | Download Footprint | Local Compute (M2 Max 32 GB) | Cloud Cost (per 10k chars / mo) | Role & Status |
| --- | --- | --- | --- | --- |
| **Apple `Tingting` (compact)** | `0 MB` (preinstalled) | Minimal (CPU under 1s, tens of MB) | `¥0` | Current CLI `say` fallback |
| **Apple `Voice 2 / Linfei`** | `0 MB` (system asset) | Minimal (ANE/CPU under 1s, tens of MB) | `¥0` | **Target offline default (`BENI-31`)** |
| **DeepSeek TTS API** | `0 MB` (reuses DSH key) | `0` (HTTP 3.9–4.7s; supports WS stream) | Promo `¥3.26` / `~¥29`<br>List `¥6.53` / `~¥59` | **Target first-class online (`BENI-31`)** |
| **Bailian `qwen-audio-3.1-tts-flash`** | `0 MB` (Bailian key) | `0` (20.1s clip returned in **2.29s**) | `¥0.31` / `~¥2.8` | **Currently wired** · Advanced template |
| **Kokoro-82M** (local OSS) | `356 MB` + runtime | Cold 6.77s / 18.5s, MLX peak **3.0 GB** | `¥0` (local power) | Benchmarked & **dropped** |
| **Qwen3-TTS-0.6B** (local OSS) | `2.50 GB` (4-bit `1.69 GB`) | Warm 10.14s / 22.0s, MLX peak **7.59 GB** | `¥0` (heavy GPU/heat) | Benchmarked & **dropped** |
| **VoxCPM1.5 / CosyVoice2-3** (0.5B) | `0.63–2.50 GB` (quant/FP16) | Ref RTF `0.15–0.4×`, RAM `4–6 GB` | `¥0` (heavy GPU/heat) | Evaluated & **dropped** |

Verified billing and technical details behind the table:

- **DeepSeek `/v1/tools/tts` & `/v1/tools/asr` status**: As of December 2026, DeepSeek exposes speech synthesis and recognition strictly as managed closed-weight cloud APIs (the open-sourced `deepseek-ai/chat-demo` is a client demo only, and DSH's experimental `@deepseek-ai/dsh-experimental-voice-input-bundle` embeds Alibaba's open-source `SenseVoice` for local ASR). DeepSeek TTS bills per character with each Chinese character counting as 2 billed characters (`$0.45` list / `$0.225` 50%-off promo per 10,000 billed characters). It offers `stella` (female) and `tide` (male), supports both HTTP and `wss://api.deepseek.com/v1/tools/tts` streaming 24 kHz PCM, and includes `filter_markdown: true`.
- **Bailian `qwen-audio-3.1-tts-flash` verified token usage**: Standard Beijing-region pricing is `¥1.5 / 1M input tokens` and `¥12 / 1M output tokens`. Our 102-character (20.08 s) run returned `usage = { input_tokens: 106, output_tokens: 251 }` (~`12.5 Hz` audio tokens), costing `¥0.00317`—about `¥0.31` per 10,000 Chinese characters, roughly 10–20× cheaper than DeepSeek TTS while offering 50+ voices.
- **Companion ASR pricing**: DeepSeek `/v1/tools/asr` handles batch audio up to 120 s / 8 MiB with 21-language auto-detection at `$0.058 / hr` promo (`~¥0.42 / hr`, `$0.116 / hr` list), matching OhMyBeni's VAD utterance pipeline cleanly. Bailian `qwen3-asr-flash` is `~¥0.79 / hr` (batch) and `qwen3-asr-flash-realtime` is `~¥1.19 / hr`.

## Side-by-Side Audio Samples & Listening Analysis {#listening-benchmark}

All 7 clips below synthesize the exact same Mandarin passage and are transcoded to 48 kbps AAC (`.m4a`) for direct in-browser playback:

> 「刚才我做了联网检索，并在你这台电脑上实测了一下。默认的中文合成音落在了早期压缩拼接的婷婷音色上，所以听起来比较机械；而系统里其实已经自带了一个苹果的神经语音引擎，自然度会有明显差别。你听听看，这两个声音差别大吗？」

### 1. Apple `Tingting` (macOS default compact, 23.91 s)

<audio controls preload="none" :src="withBase('/audio/tts-benchmark/tingting-compact.m4a')"></audio>

Classic legacy unit-selection navigation speech: clipped syllable boundaries, flat prosody, almost no breathiness, and stiff question endings. Both CLI `say -v Tingting` and unfiltered `AVSpeechSynthesisVoice(language: "zh-CN")` fall back here.

### 2. Apple `Voice 2 / Linfei` (On-device Gryphon neural, 21.18 s)

<audio controls preload="none" :src="withBase('/audio/tts-benchmark/apple-gryphon-voice2.m4a')"></audio>

A massive leap over `Tingting`: timbre and clarity approach Apple's Siri neural vocoder at zero download cost and zero network latency. Its remaining limitation is typical of pure read-aloud APIs—occasional awkward micro-pauses inside long technical compounds ("默认的中文 / 合成音", "苹果的神经 / 语音引擎") and less conversational warmth than cloud models. Our code audit also found that `apps/macos/Sources/MacNativeAudioManager.swift` currently forces `pitchMultiplier = 1.05`, which introduces artificial pitch distortion on neural voices; `BENI-31` will restore natural `1.0` pitch.

### 3. DeepSeek TTS API — `stella` (Female, 19.48 s)

<audio controls preload="none" :src="withBase('/audio/tts-benchmark/deepseek-stella.m4a')"></audio>

Top-tier conversational naturalness: clear, warm timbre, natural phrasing across technical terms without choppy splits, realistic inter-clause breathing, and a genuinely human rising question inflection on the closing sentence. Its trade-off is a small voice catalog (2 built-in voices) with no speed or emotion parameters yet.

### 4. DeepSeek TTS API — `tide` (Male, 18.60 s)

<audio controls preload="none" :src="withBase('/audio/tts-benchmark/deepseek-tide.m4a')"></audio>

Relaxed, resonant male voice with slightly brisker pacing than `stella`. Breath control and clause emphasis sound natural and unscripted, free of broadcast stiffness or audible synthesis seams.

### 5. Alibaba Bailian `qwen-audio-3.1-tts-flash` — `longanwen_v3.1` (20.08 s)

<audio controls preload="none" :src="withBase('/audio/tts-benchmark/qwen31-longanwen.m4a')"></audio>

Matches DeepSeek `stella` in the top tier: gentle, articulate phrasing, smooth handling of compound nouns, and natural closing intonation. The full 20-second clip completed in `2.29 s` round-trip at 1/10–1/20 of DeepSeek TTS's per-character cost, backed by 50+ voices.

### 6. Local Open-Source — `Kokoro-82M` (`zf_xiaoxiao`, 18.52 s)

<audio controls preload="none" :src="withBase('/audio/tts-benchmark/kokoro-82m-xiaoxiao.m4a')"></audio>

Remarkably smooth for an 82M parameter model and far cleaner than `Tingting`, yet listening closely reveals G2P and tonal stiffness on Mandarin phrases ("合成音", "婷婷音色"), a slightly foreign/announcer cadence, and a flatter question ending compared to cloud APIs and `Qwen3-TTS-0.6B`.

### 7. Local Open-Source — `Qwen3-TTS-12Hz-0.6B-CustomVoice` (`serena`, 22.00 s)

<audio controls preload="none" :src="withBase('/audio/tts-benchmark/qwen3-tts-06b-serena.m4a')"></audio>

The only local open-source model tested whose listening quality genuinely rivals top cloud APIs: soft breathiness, comfortable pacing, and lively conversational intonation. However, the local cost required to reach this bar (`2.50 GB` download, `7.59 GB` peak MLX GPU memory, and `10.14 s` to synthesize a 22 s clip on an M2 Max) illustrates why bundling it into client apps is impractical.

## Why Self-Hosted Local Small Models Were Dropped {#why-drop-local-models}

Four concrete findings led to removing local open-source TTS from the roadmap:

1. **The size-versus-quality cliff**: Lightweight `Kokoro-82M` (356 MB) does not decisively beat zero-download Apple `Voice 2` in Mandarin naturalness, while competitive `Qwen3-TTS-0.6B` demands `1.69–2.50 GB` on disk and peaks at `7.59 GB` GPU memory with `RTF = 0.461` even on an M2 Max.
2. **Contradicts the cloud-LLM baseline**: Because OhMyBeni's agent brain already requires internet connectivity for cloud LLMs, paying gigabytes of app bloat, Python/MLX/ONNX runtime maintenance, and heavy background memory pressure just to avoid a few yuan per month in cloud TTS fees is a net negative.
3. **Distribution & mobile constraints**: Direct HuggingFace downloads throttled to ~`200 KB/s` in our mainland China test (hours for 1.7 GB), and even ModelScope CDN (`21.5 MB/s`) took ~2 minutes for 2.5 GB. More critically, iPhone/iPad RAM and thermal envelopes cannot keep a 0.6B neural TTS resident alongside the daemon and UI.
4. **Zero-footprint offline fallback already exists**: Apple's built-in Gryphon neural voices (`Voice 2 / Linfei`) paired with on-device `SpeechAnalyzer` cover offline fallback with zero extra app weight.

## Current Implementation & Planned Refactor (BENI-31) {#implementation-and-roadmap}

Current synthesis code paths verified in the repository:

- `crates/beni-daemon/src/omni_realtime.rs`: Implements Bailian `qwen-audio-3.1-tts-flash` (`tts_31_pcm24k`) and `qwen3.8-omni-flash-realtime` synthesis plus the `AUDIO31_VOICES` and `OMNI_VOICES` catalogs.
- `crates/beni-daemon/src/audio.rs`: Drives the unified 48 kHz / 20 ms libopus stream and AEC reference ring; standalone CLI mode falls back to `say -v Tingting` (`BENI_MACOS_VOICE = "Tingting"`), while native app builds invoke the injected `SystemTtsProvider` (`synthesize_pcm48k(text, None)`).
- `apps/macos/Sources/MacNativeAudioManager.swift`: Synthesizes 48 kHz PCM via `AVSpeechSynthesizer.write`; `preferredChineseVoice()` prefers `.premium` / `.enhanced` (picking `com.apple.ttsbundle.gryphon-neural_Linfei_zh-CN_premium` when present), though lines 275–276 currently apply `rate = default * 1.02` and `pitchMultiplier = 1.05`.
- `apps/dashboard/src/components/SettingsModal.tsx`: Currently splits offline voice toggles, voice architecture selection, Bailian keys, and voice pickers across two panels ("语音与系统朗读" and "音色与音量").

**Planned refactor tracked in `BENI-31` (not yet implemented in code)**:

- Rebuild voice settings around **Provider first → Voice & Playback second**: top-level choices are `DeepSeek (default, reuses DSH key)` and `System Default (Apple Gryphon Neural)`, while a collapsed Advanced section provides `Alibaba Bailian template`, `OpenRouter template`, and `Custom Endpoint`.
- Add native DeepSeek `/v1/tools/tts` (WebSocket streaming 24 kHz PCM + HTTP fallback, `stella` / `tide`) and configurable custom-endpoint TTS support in `beni-daemon`.
- Prioritize `gryphon-neural` Chinese voices explicitly in `MacNativeAudioManager.swift` and reset neural voice pitch to `1.0`.

## Reproduction & Known Limitations {#verification}

Reproduce the local macOS voice audit and DeepSeek TTS synthesis with:

```bash
# 1. Inspect CLI `say` Chinese voices (gryphon-neural does not appear here)
say -v '?' | grep -i zh_

# 2. Query AVFoundation for installed enhanced/neural Chinese voices
swift -e '
import AVFoundation
for v in AVSpeechSynthesisVoice.speechVoices() where v.language.hasPrefix("zh") {
  print(v.language, v.quality.rawValue, v.name, v.identifier)
}
'

# 3. Synthesize with DeepSeek TTS (note streaming WAV header length placeholder)
curl -s https://api.deepseek.com/v1/tools/tts \
  -H "Authorization: Bearer $DEEPSEEK_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{"text":"你好，我是班尼。","voice_id":"stella","format":"wav"}' \
  --output deepseek-stella.wav
```

**Known limitations & items pending verification**:

- **DeepSeek streaming WAV header**: `POST /v1/tools/tts` with `format: "wav"` writes a streaming placeholder (`0xFFFFFFFF`) for RIFF/data chunk lengths, causing some players to display bogus durations. The `beni-daemon` integration should request `format: "pcm"` (raw 24 kHz s16le) directly to bypass WAV header parsing.
- **Third-party app restriction on Apple Siri / Gryphon voices**: On-device testing confirmed that `com.apple.ttsbundle.gryphon-neural_Linfei_zh-CN_premium` is only exposed to Apple first-party signed binaries (such as `swift -e` or OS services); third-party and developer-signed macOS/iOS apps calling `AVSpeechSynthesisVoice` are filtered by the OS. Offline mode therefore selects the highest-quality public Chinese voice installed on the device (`.premium` → `.enhanced` → default `Tingting`); downloading public Enhanced/Premium Chinese voices in *System Settings → Accessibility → Spoken Content → System Voice* upgrades offline playback automatically when returning to the app.
- **Cloud pricing volatility**: DeepSeek's 50% promotional pricing and Bailian's September 2026 token rates remain subject to vendor console updates.

For hardware voice bring-up steps see the [Day-1 Hardware Bring-Up Runbook](../guide/quickstart.md#g7-audio-matrix); for overall system design see [System Architecture & Design](./architecture.md#overview).
