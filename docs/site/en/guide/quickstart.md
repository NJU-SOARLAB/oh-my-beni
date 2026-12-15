---
translationKey: guide/quickstart
sourceRevision: 13
---

# Day-1 Hardware Bring-Up Runbook (G0–G10)

This runbook walks engineers through bringing up a physical **Mondo Beni** robot for the first time across eleven verifiable gates (**G0 to G10**)—covering LAN pairing and authentication, Zenoh/WebRTC session establishment, telemetry decoding, **speaking via the SDK (G7)**, camera preview (G8), and gated slow-speed driving (G10). For the fastest start, download the prebuilt **macOS App (`v0.1.1`)** or build natively for iPhone, iPad, macOS, or Android in [Install & Build Apps](./apps.md#platforms), then follow [First-Launch Setup in the App](#app-onboarding) below. Current status: **G1–G8a verified on physical hardware**; empirical protocol observations and workarounds are documented in [Hardware Connection & Video Preview Pitfalls](../reference/connection-pitfalls.md#overview).

## What You Will Learn

- Export Mondo App pairing credentials safely and isolate them locally so private keys never enter Git history.
- Reach **G1–G7 (first spoken TTS sentence through Beni's speaker)** along the shortest path without depending on video decoding.
- Verify H.265 video preview, binocular SEI timestamps, 14-LED physical mapping, and slow-speed motion/E-stop protection in escalating risk order while recording real-robot captures for offline replay.

## Before You Start {#prerequisites}

1. **Hardware and Site Readiness**:
   - Ensure robot battery SOC is above **50%** (below 25% triggers low-battery alerts and disables jumping/flips).
   - Keep the **paired physical radio controller in hand**—it is the only true out-of-band E-stop. Always run motion tests on an open floor, never on a desk.
   - Connect the robot and host workstation to the same LAN Wi-Fi subnet with router AP isolation disabled and host firewall allowing **TCP 1024** and **UDP 1024**.
2. **One-Time Pairing in the Mondo App (see `Beni-SDK/docs/MONDO SDK User Guide.en.md`)**:
   - Open the Mondo App, connect to Beni locally, go to **Firmware Center → Device Info**, and tap the robot info card **5 times** to unlock the hidden SDK menu.
   - Go to **Device Management → SDK Settings**, tap **Generate Credentials** and **Start Networking**, turn on the **SDK** toggle, and copy the full JSON immediately (private keys are displayed once—never commit them). Paste it directly into the iOS / macOS app's onboarding wizard, or save it to the gitignored path `secrets/beni-credentials.json` when running the desktop CLI `beni-daemon`.
3. **Host Environment Check (macOS arm64 / Linux)**:
   - Rust toolchain (`rustc >= 1.85`), Node.js `>= 22`, `ffmpeg`, `libopus`, and OpenSSL 3 (on macOS, `Makefile` exports `OPENSSL_DIR=/opt/homebrew/opt/openssl@3` and `PKG_CONFIG_PATH` automatically).
   - Disable VPNs that inject conflicting ICE candidates, and immediately allow incoming connections on macOS firewall prompts so the 30-second post-SDP connection window does not expire.
   - For the 15-state ESKF wheel-legged odometry and pluggable localization design, see [Wheel-Legged Odometry & Pluggable Localization](../reference/odometry.md#overview).

## First-Launch Setup in the App {#app-onboarding}

After installing the prebuilt macOS App (`v0.1.1`) or building the iPhone / iPad / macOS app from source (see [Install & Build Apps](./apps.md#macos-release)), the app opens a 7-page onboarding wizard automatically on first launch, walking through the LAN pairing above and the model provider used for voice conversation and the Agent after G7. Once finished or skipped, the completion flag is persisted natively in `UserDefaults` (`ohmybeni.onboardingDone`) because the embedded `beni-daemon` falls back to an ephemeral port whenever `8765` is busy, which changes the WebView origin and would reset `localStorage`. You can reopen the wizard at any time from the **「新手引导」** (*Onboarding*) button at the top right of Settings; the browser dashboard never opens it automatically unless `?onboarding=1` is appended to the URL.

| Wizard page | What you do | Maps to this runbook |
| --- | --- | --- |
| Feature tour (3 pages) | Preview the three core capabilities with live animated 3D Beni scenes (talking, driving, rising to look around) | — |
| Connect your Beni | Paste the Mondo App pairing JSON (with an optional IP override), save, and connect | Before You Start step 2, G0–G5 |
| Choose a base model provider | Choose an API-key preset for the Agent and speech, or use the ChatGPT account option on the managed local dashboard | Voice conversation and Agent after G7 |
| Wake word and voice | Record the wake word 2–3 times, audition voices, and pick one (optional) | G7 |
| Ready | Review the configuration checklist and pick one of the four feature entry cards | — |

![OhMyBeni onboarding first feature page with the live animated 3D Beni and voice wake-up overview](/shots/onboarding-welcome.png)

The four API-key presets below configure both the Agent and speech. For a ChatGPT account, follow [Sign in on the managed local dashboard](#chatgpt-account).

| Option | Key required | Brain route / model | Speech recognition and synthesis |
| --- | --- | --- | --- |
| Alibaba Bailian Token Plan (recommended) | Token Plan subscription key (`sk-sp-…`) | `bailian` / `deepseek-v4.1-flash` (host `token-plan.cn-beijing.maas.aliyuncs.com`) | ASR: `qwen-audio-3.0-asr-flash` hosted on `qwen-audio-3.0-realtime-plus`; TTS: `qwen-audio-3.0-tts-plus` (`longanlingxin` default / `longanlufeng`) |
| Alibaba Bailian | Standard pay-as-you-go API key (`sk-…`) | `bailian` / `deepseek-v4.1-flash` | Bailian realtime streaming ASR; TTS: `qwen-audio-3.1-tts-flash` |
| DeepSeek Official | DeepSeek API key (`sk-…`) | `deepseek-official` / `deepseek-flash` | DeepSeek ASR and TTS |
| OpenRouter | OpenRouter API key (`sk-or-…`) | `openrouter` / `deepseek/deepseek-v4.1-flash` | OpenRouter ASR and TTS |

![OhMyBeni onboarding provider page with the recommended Alibaba Bailian Token Plan preset selected and a single API key input](/shots/onboarding-provider.png)

Key details to keep in mind:

- **Token Plan and standard Bailian share one key slot.** `beni-daemon` keeps a single Bailian key slot with no separate `bailian-token-plan` route or separate Token Plan key field. It distinguishes the two by whether the configured `ws_base_url` host starts with `token-plan.` (`is_token_plan_url`) and selects the chat endpoint, ASR models, and TTS voices accordingly. Token Plan uses its own cloud ASR and TTS directly rather than falling back to on-device system voices. Because Token Plan provides neither HTTP batch ASR nor a standalone ASR socket, the daemon always uses hosted realtime transcription (`qwen-audio-3.0-asr-flash` on `qwen-audio-3.0-realtime-plus`).
- **Keys stay local, with no Agent restart on switch.** For `bailian` (including Token Plan) and `openrouter`, the embedded DSH calls `beni-daemon`'s loopback endpoint `/api/brain/<route>/v1/chat/completions`. The daemon verifies the per-boot loopback token, attaches the real provider key, and streams the upstream response, so changing the provider or key requires no Agent restart. See `apps/dashboard/src/baseProviders.ts`, `brain_upstream` and `handle_brain_proxy` in `crates/beni-daemon/src/omni_realtime.rs`, `crates/beni-daemon/src/http_api.rs`, and `brainProxyRoutes` in `packages/dsh-mobile-runtime/src/mobile-dsh-boot.mjs`.
- **Reopening does not overwrite tuned voice settings.** The wizard only writes config when a new key is entered or the chosen provider differs from the active one. To pair a brain from one provider with voice from another, pick the brain in the wizard first and adjust speech engines afterward under **「设置 → 语音」** (*Settings → Voice*).
- **Auditory gatekeeper backend.** Stays `deepseek` whenever a DeepSeek key is configured; otherwise the two Bailian presets switch to `deterministic_only` and OpenRouter switches to `gemini_audio`.

**Current status**:

- **Verified (2026-12-03)**: With a real Token Plan key, `deepseek-v4.1-flash` chat completion passed against the Token Plan OpenAI-compatible endpoint; through an isolated `beni-daemon`, applying the Token Plan preset, synthesizing audio with both `longanlingxin` and `longanlufeng`, and transcribing a Chinese test utterance all succeeded. In the installed macOS app, the embedded DSH lists and can select both `bailian` and `openrouter`, and the loopback proxy rejects requests without the token (HTTP `401`).
- **Not yet verified**: Full spoken conversation on a physical robot for any of the three non-DeepSeek presets; the standard-Bailian model name `deepseek-v4.1-flash` (confirmed on Token Plan only); the OpenRouter route with a real key; and onboarding on a physical iPhone/iPad (layout, microphone wake-word recording, and pairing).
- **Limitation**: The `bailian` and `openrouter` presets require the embedded DSH in the iOS or macOS app. For ChatGPT on a desktop, use the managed DSH setup below.

### Sign in with ChatGPT on the managed local dashboard {#chatgpt-account}

1. On the computer running `beni-daemon` and its managed DeepSeek Harness (DSH), open the dashboard at the **loopback URL printed by the daemon**, using the same scheme, hostname, and port for the dashboard and API. Use the Debug role. Keep local port `1455` free for the browser sign-in callback.
2. Open **Settings → Agent and models → ChatGPT account** and choose **Sign in with ChatGPT**. The same account card is available on the onboarding provider page. Approve the requested plan access on OpenAI’s page and return to the dashboard. When connected, the card lists the models eligible for your account.
3. Pick a model and choose **Use GPT**. This selects the model in the current Agent session, saves it as the worker for later speech turns, and switches the voice gatekeeper to local rules. DSH stores the account grant locally. Disconnecting it affects other profiles that share the same `DSH_HOME`.
4. For voice on macOS, choose **Use local speech** when the card offers it. This separately selects on-device speech recognition and synthesis. The standalone daemon uses installed macOS 26 speech assets for the selected language and uses `say` with `ffmpeg` for playback. After installing additional speech assets, restart the standalone daemon to refresh its language list.

**Switch models.** In the Agent console, choose an available DeepSeek model to switch back. In the direct speech pipeline, selecting a ChatGPT model for both text and voice also enables local filtering. The picker checks your account and the installed model catalog. If a switch is rejected, the previous voice settings stay in effect. Use **Refresh models** on the ChatGPT account card to retry a failed lookup.

**One command per wake.** Open **Settings → Hands-free and wake words**. Choose **Wake word → Listen for one command**, check that the pause is **2000 ms**, and save. Turn on hands-free listening and say “Beni, what time is it?” You can pause for less than two seconds after the name or during the question. Two seconds of silence end the recording. If you only say the name, Beni goes back to standby. Say the name again for each new question, including after a reply.

Hands-free listening uses the computer’s microphone to check for the name. On a Mac with local recognition available, the daemon checks speech locally before sending a candidate command to the selected speech recognizer. On devices without local recognition, cloud transcription may be needed to detect the name. The dashboard also checks each microphone transcript for speech addressed to someone else before handing it to the Agent. These rules can misinterpret ambiguous phrases. Push-to-talk skips the wake word and keeps the address check.

**Spoken replies.** After checking that you’re talking to Beni, the app checks the language of each command locally. English requests get English replies. Other requests, including unclear ones such as a number alone, default to Mandarin. For mixed speech, the app looks at the words you use to ask the question. With bilingual recognition, switch languages between turns by asking the next question in the other language. **CN / EN** sets the language of the dashboard, typed chat and local Apple speech recognition. On Mac and iPhone, native synthesis uses each reply’s language for the acknowledgment and answer.

In ASR → worker → TTS mode, select **DeepSeek** for speech synthesis to hear both languages in your chosen voice. While the model works, Beni can say “I got it” or “收到” in the same language as the reply. These short clips use a local voice and may sound different from the full answer. Beni skips the clip if the speaker is off or the local voice isn’t ready.

**To stop a reply**, say “Stop talking” with full-duplex hands-free listening and spoken stops enabled. You can also use **Interrupt**, including when the microphone is muted. Ordinary speech captured during playback is ignored. Wait until Beni finishes before asking your next question. Emergency stop remains available separately. If a saved wake template misses a stop while Beni is speaking or moving and no local stop detector is available, the selected recognizer may receive that clip. This check can only stop playback or motion. It cannot start a new command.

**The browser shows success but the dashboard says sign-in failed.** The local callback page confirms that the browser returned to the computer. DSH must still reach `auth.openai.com` to exchange the code, save the grant, and reach `api.openai.com` to list models. If the dashboard reports a network error and your browser uses a proxy, check the managed DSH launcher's `HTTPS_PROXY` setting. Keep `localhost` and `127.0.0.1` in `NO_PROXY`. After changing these settings, restart managed DSH and start a fresh sign-in. Never share the callback URL.

**A model is available to my account but missing from the picker.** Choose **Refresh models**. OhMyBeni checks the account list against the model catalog bundled with the managed DSH installation. If the card names a model that the catalog lacks, update the managed runtime, restart DSH, and refresh the list again. For example, `@earendil-works/pi-ai` `1.10.0` includes GPT-6.3 Astra and its tool settings. Version `1.8.0` lacks this entry. Signing in again does not update the catalog.

Local tests used DSH `0.2.3-alpha.4` and Node.js `24.22`. They covered sign-in and inference with Pi `1.8`, then GPT-6.3 Astra selection, chat, and voice routing with Pi `1.10`. These tests used mock responses. A reply in your Agent console verifies access with your account.

GPT receives the user’s text and the conversation context sent by Beni, including the transcript of a spoken turn. ChatGPT plan usage covers eligible Responses API requests. Speech recognition and synthesis use the speech providers selected in Beni. [ChatGPT plan usage](https://developers.openai.com/siwc/token-sharing-open-source) · [Model availability](https://developers.openai.com/siwc/token-sharing-open-source/models-and-inference) · [Preview limitations](https://developers.openai.com/siwc/token-sharing-open-source/preview-limitations)

## Gate Overview & Decoupled Path

**Core strategy: G7 (TTS speech playback) has zero dependency on G8 (H.265 video decoding).** Downlink audio travels inside Protobuf frames over the `beni` DataChannel; once the SDP Offer declares H.265 `recvonly` tracks and opens the `beni` DataChannel, you can pass the G7 speech milestone even if video decoding requires troubleshooting. All physical motion checks are strictly deferred to the final gate (G10).

```mermaid
flowchart LR
  G0["G0 Site & LAN"] --> G1["G1 TLS 1.3 External PSK"]
  G1 --> G2["G2 Signaling Zenoh Pump"]
  G2 --> G3["G3 SDP Exchange"]
  G3 --> G4["G4 WebRTC DataChannel (<=30s)"]
  G4 --> G5["G5 beni/session 17B"]
  G5 --> G6["G6 T0 Read-Only & Full Sniff"]
  G6 --> G7["G7 Speech Playback (Hard Goal)"]
  G6 --> G8["G8 Main/Stereo H.265 + SEI (Soft Goal)"]
  G6 --> G9["G9 14-LED Physical Map"]
  G7 --> G10["G10 Slow Motion & E-Stop (Last)"]
```

## Step-by-Step Procedure {#steps}

### G0: Network, Credentials & Site Audit

1. Inspect `sn`, `pair_id`, `private_key`, `device_public_key`, and `local_ip` in `secrets/beni-credentials.json`, noting the raw encoding format (hex / base64 / UUID string).
2. `ping` the robot's `local_ip` from the host workstation to confirm low-latency reachability; verify the physical controller is powered on and can take over immediately.
3. **Expected result**: Sub-10 ms LAN RTT, credential file mode `600`, and untracked by `git status`.

### G1: TLS 1.3 External PSK Handshake (TCP 1024)

1. Derive the 32-byte ECDH shared secret from `private_key` and `device_public_key` (X25519), then derive the 32-byte external PSK via `HKDF-SHA256(salt=pair_id_16B, info="Beni LAN TLS 1.3 external PSK v1")`.
2. Connect to `TCP 1024` with PSK identity `Beni-SDK-v1` and verify TLS 1.3 completes within 3 seconds.
3. **Mandatory assertions**: Verify `session_reused == true`, no peer certificate, and negotiated cipher suite `TLS_AES_128_GCM_SHA256`.
4. **Expected result**: Save the handshake log; if it fails, verify key encoding order and cross-check with `openssl s_client -tls1_3 -ciphersuites TLS_AES_128_GCM_SHA256 -psk <hex> -psk_identity Beni-SDK-v1`.

### G2: Signaling Zenoh Loopback Pump

1. Point a standard `zenoh` client at the local loopback TCP port (scouting disabled, `TCP_NODELAY` enabled), bridged via the byte pump to the G1 PSK-TLS stream.
2. Dump the first bidirectional Zenoh handshake bytes (verify the `InitSyn` / `InitAck` wire protocol version byte—Zenoh 1.x uses `0x09`).
3. **Expected result**: Signaling Zenoh session establishes cleanly; if a wire version mismatch ever occurs, fall back to the reserved minimal Zenoh 1.0 codec.

### G3 & G4: SDP Exchange & DataChannel Open Within 30 Seconds

1. Build a non-trickle, no-STUN/TURN, BUNDLE + `rtcp-mux` WebRTC Offer bound to the LAN NIC with 1 (main) or 2 (main + stereo) H.265 `recvonly` video transceivers and a reliable ordered binary DataChannel named `beni` (no maxPacketLifeTime or maxRetransmits). Strip `a=msid*` / `a=ssrc*` lines on `recvonly` sections before sending.
2. On signaling Zenoh, **subscribe to `device/sdk/webrtc/answer` first, then publish** the full UTF-8 SDP Offer to `app/sdk/webrtc/offer` (`encoding=application/octet-stream`, no business attachment).
3. Save the raw Answer SDP (checking `a=fmtp`, REMB/TWCC, and PLI/FIR lines) and verify the `beni` DataChannel opens within **30 seconds** after TCP 1024 closes.
4. **Expected result**: `DataChannel.readyState == "open"`, with Offer/Answer saved to local captures.

### G5 & G6: Session ID & Full T0 Read-Only Validation

![Live OhMyBeni G1-G5 Handshake Timeline, 15-State ESKF & HMS Health Monitor](/shots/telemetry-handshake-eskf.png)

1. Start the business Zenoh session over the `beni` DataChannel and subscribe to `beni/session`, confirming a 17-byte payload arrives every 250 ms (the first 16 bytes become the `attachment` for all subsequent `app/*` PUTs; the last byte is `0`).
2. Issue `ping_req` (exact 16-byte `ping_data`), `get_version_req` (`data` encoded as `12 00`), `sn_req`, and `hms/query_active`, confirming `header.seq_num` echoes match.
3. Wildcard-subscribe to `device/**` for 60 seconds, record all active keys and rates, tilt the body to confirm negative `pitch_angle` uses zigzag `sint32`, and probe whether `/cmd/parameter/query_req` responds on current firmware.
4. **Expected result**: All T0 telemetry decodes live and produces a baseline real-robot capture for refining Mock M2.

### G7: Speak Through the SDK (Day-1 Hard Milestone) {#g7-audio-matrix}

Advance step by step from simplest to full real-time TTS so variables stay isolated:

1. Send `app/cmd/speaker/play_cmd` (`sound_effect_id=0`) to confirm physical speaker output.
2. Send `app/cmd/audio/op_req` (`operation_type=0`) and wait for `device/cmd/audio/op_rsp` with `ret_code=0`.
3. Stream pre-encoded 1 kHz sine-wave Opus frames at strict 20 ms pacing (48 kHz mono, 960 PCM samples/frame, `data_size == len(data)` with zero padding) and verify clean tone playback.
4. Stream a pre-synthesized greeting phrase, then switch to live TTS input from the Dashboard.
5. Close cleanly with `op_req(operation_type=1)` and verify acknowledgement.

During G7, complete the following **11 audio characterization checks** to lock ADR-008 and ADR-009:

| # | Check Item | Target Finding |
| --- | --- | --- |
| 1 | Latency distribution across 20 `op_req(0)` calls | Size session lease pre-warming (keep open if `> 300 ms` with no side effects) |
| 2 | Idempotency (double open / close while closed) | Confirm firmware error-code semantics |
| 3 | Idle silence for 5 / 30 / 120 s after open | Detect firmware idle auto-close and `audio/status` transitions |
| 4 | Deliberately drop 1 / 5 / 25 frames | Observe PLC smoothing vs. clicks and verify `timestamp` role |
| 5 | Burst 10 frames vs. strict 20 ms pacing + mouth-to-ear recording | Estimate robot jitter-buffer depth and end-to-end playback latency |
| 6 | Send frames without `op_req(0)` | Verify silent drop behavior |
| 7 | Trigger built-in SFX and onboard prompts during active stream | Verify mixing vs. onboard prompt suppression |
| 8 | Watch `device/status/mic/status.input_level` during playback | Check if level rises as an indirect playback-active signal |
| 9 | Reconnect WebRTC after an active audio session | Verify whether call state auto-resets on reconnect |
| 10 | 0 dBFS test tone and 16/24/32/64 kbps bitrates | Determine host limiter headroom and optimal Opus bitrate |
| 11 | Continuous 10-minute playback | Check host-vs-robot clock drift for periodic underruns/glitches |

### G8 & G9: Main Camera + Attitude HUD Preview & 14-LED Mapping

1. **G8 Video**: Send `vt/sdk_preview_req` (`version=1, operation=1, enabled=1`, including the 16-byte `session_id`) to confirm `960×720 @ 60 fps` main camera H.265 keyframes, `VideoDecoderHub` MJPEG streaming, and the Dashboard Attitude HUD overlay; then probe `version=2, stream_mask=3` to test binocular stereo SEI availability on your firmware.
2. **G9 LEDs**: Illuminate LED indices `0..13` one by one via `app/cmd/led/ctrl_oneway`, map each index to its physical eye/ring location, and confirm the `timestamp_us` clock reference.

![Dashboard Main Camera with Attitude HUD and Mini 3D Twin (scenic campus demo feed)](/shots/dashboard-video-hud.png)

### G10: Slow-Speed Motion & Safety Protection (Execute Last)

1. Place Beni on an open floor with the physical controller in hand; verify `is_locked` and `is_paused` on `device/status/scheduler/status`.
2. Construct the first joystick frame strictly at neutral (`ch0=ch1=ch2=1000`, `ch3=31`) with `bit59 islock` mirroring the live `is_locked` state; test gentle gimbal yaw first, then standing and slow forward crawl.
3. Verify in order: **Dashboard Space soft E-stop**, **physical controller takeover**, and **killing `beni-daemon` to trigger the 500 ms loss-of-signal failsafe** (check for HMS `0xF0030402`).
4. Keep the 14 `nm/wifi_*` provisioning commands and I²C passthrough strictly **off physical hardware on Day-1** (offline codec and redaction unit tests only).

## Troubleshooting {#troubleshooting}

| Symptom | Likely Cause | Resolution |
| --- | --- | --- |
| TLS 1.3 handshake times out or reports cipher/PSK error | Wrong OpenSSL build, key encoding mismatch, or SDK toggle off in Mondo App | Use OpenSSL 3 (`brew install openssl@3`); confirm App shows SDK Enabled; cross-check with `openssl s_client -psk` |
| SDP succeeds but DataChannel fails to open within 30 s | macOS firewall blocks UDP 1024, VPN leaks wrong ICE candidates, or router AP isolation | Allow incoming connections, disable VPN, bind LAN IPv4 candidate, confirm same subnet |
| All business RPCs time out with no reply | Missing 16-byte `session_id` Zenoh attachment, or empty `data` omitted (`12 00`) | Verify `beni/session` arrives at 4 Hz (17 bytes); enable raw hex logs to inspect Protobuf Envelope |
| Robot spins violently or stands abruptly on first joystick frame | Non-neutral zero fields instead of `1000/31`, non-omitted `header`, or `islock` mismatch | Release controls and press physical controller E-stop immediately; route all frames through single-writer `JoystickMixer` |
| `playback_data` silent or crackling | Sent before `op_rsp ret_code=0`, zero-padded `data` to 960 B, or jittery frame pacing | Wait strictly for `op_rsp ret_code=0`; keep `data_size == len(data)` with steady 20 ms pacing |

## Architecture & Related Guides

- Field-reproduced G0–G8 connection, SDP Offer, signaling, and H.265 decoding fixes: [Hardware Connection & Video Preview Pitfalls](../reference/connection-pitfalls.md#overview).
- Full layered architecture, ClawSpine evaluation, and child-companion safety design: [System Architecture & Design](../reference/architecture.md#overview).
- Complete 16-ADR register and 85+ topic wire pitfalls: [ADR Register & Beni Protocol Audit](../spec/adr-and-protocol.md#adr-register).
