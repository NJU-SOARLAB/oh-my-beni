---
translationKey: guide/quickstart
sourceRevision: 3
---

# Day-1 Hardware Bring-Up Runbook (G0–G10)

This runbook walks engineers through bringing up a physical **Mondo Beni** robot for the first time across eleven verifiable gates (**G0 to G10**)—covering LAN pairing and authentication, Zenoh/WebRTC session establishment, telemetry decoding, **speaking via the SDK (G7)**, camera preview (G8), and gated slow-speed driving (G10). Current status: **pre-provisioned hardware bring-up procedure**; empirical protocol observations and workarounds verified on real hardware are documented in [Hardware Connection & Video Preview Pitfalls](../reference/connection-pitfalls.md#overview).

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
   - Connect to the robot locally, open **Firmware Center → Device Info**, and tap the device info card **5 times** to unlock the hidden SDK menu.
   - Navigate to **Device Management → SDK Settings → Generate Credentials → Start Networking → Enable SDK**, copy the full JSON immediately, and save it to the gitignored path `secrets/beni-credentials.json` (private keys are displayed once—never commit them).
3. **Host Environment Check (macOS arm64 / Linux)**:
   - Rust toolchain (`rustc >= 1.85`), Node.js `>= 22`, `ffmpeg`, `libopus`, and OpenSSL 3 (on macOS, `Makefile` exports `OPENSSL_DIR=/opt/homebrew/opt/openssl@3` and `PKG_CONFIG_PATH` automatically).
   - Disable VPNs that inject conflicting ICE candidates, and immediately allow incoming connections on macOS firewall prompts so the 30-second post-SDP connection window does not expire.
   - For the 15-state ESKF wheel-legged odometry and pluggable localization design, see [Wheel-Legged Odometry & Pluggable Localization](../reference/odometry.md#overview).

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
