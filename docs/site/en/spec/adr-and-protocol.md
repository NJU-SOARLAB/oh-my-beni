---
translationKey: spec/adr-and-protocol
sourceRevision: 4
---

# ADR Register & Beni Protocol Audit

This specification records the **16 Architecture Decision Records (ADRs)** guiding OhMyBeni and ClawSpine co-evolution, a wire-level audit of all 85+ `Beni-SDK` topics, mandatory protocol pitfalls, and open questions for Mondo Robotics.

## Architecture Decision Register {#adr-register}

Status definitions: **Accepted** means converged across review and implementation; **Provisional** means a core premise awaits final hardware or upstream smoke validation before locking permanently.

| ID | Core Decision | Status | Rationale & Trigger Boundary |
| --- | --- | --- | --- |
| **ADR-001** | Upgrade upstream ClawSpine into a universal Robot Harness (v2.1); OhMyBeni builds on it | Accepted | Solves pose-free, multi-principal, voice, and packaging gaps via 6 backward-compatible PRs; see [ClawSpine RFC](./clawspine-upgrade-rfc.md#pr-plan) |
| **ADR-002** | Single resident `beni-daemon` exclusively owns the Beni SDK session | Accepted | Hardware allows only 1 LAN SDK client; daemon arbitrates control leases and roles across all consumers |
| **ADR-003** | Implement L0–L4 protocol & daemon natively in cross-platform Rust (OpenSSL 3 PSK + `zenoh 1.10` + `str0m 0.26` + `libopus`) | Accepted | Delivers deterministic 50 Hz real-time pacing across macOS arm64 & Linux; verified on M2 and physical hardware |
| **ADR-004** | Use local loopback byte pump with official `zenoh 1.10`, keeping minimal Zenoh 1.0 codec as fallback | Provisional | Confirmed working directly on real Beni hardware (signaling 15–109 ms, business 47 ms) |
| **ADR-005** | Single-source `spec/topics.yaml` (89 topics, 8 structs, 49 HMS codes) drives both Rust and TypeScript | Accepted | Generated via `scripts/extract_topics.py` for `beni-protocol`, `@ohmybeni/protocol-ts`, Dashboard UI, and redaction |
| **ADR-006** | Terminate WebRTC (`str0m`) and binocular SEI RBSP parsing inside Rust `beni-daemon` | Accepted | Avoids browser background throttling and enables native H.265 ingest; RBSP `00 00 03` round-trip unit tested |
| **ADR-007** | Single-writer `JoystickMixer` (neutral synthesis, initial `islock` mirroring, pulse generator) | Provisional | Prevents zero-is-not-neutral jumps and unintended desk stand-ups; `roll`/`height` neutral & release verified at G10 |
| **ADR-008** | Single admission gate `TxScheduler` with 4-tier congestion shedding; physical radio as out-of-band E-stop | Accepted | Normal load `< 15 kB/s`; fixed drop order `LED -> non-urgent RPC -> gesture -> audio`; heartbeat & E-stop never dropped |
| **ADR-009** | Session-scoped `op_req` audio lease; host microphone for voice uplink | Provisional | Pre-warm `op_req(0)` on utterance start (real hardware responded in 11 ms); idle timeout 20–30 s |
| **ADR-010** | Deterministic L1 child safety envelope enforced inside `beni-daemon` | Accepted | Closed-loop speed clamp, `obstacle_dis < 50 cm` forward stop, `nav_flag=1`, mixer-level jump/flip zeroing |
| **ADR-011** | Single DSH cognitive brain + `< 150 ms` deterministic fast reflexes (`voice-bridge` + `speech`) | Accepted | Prevents split-brain memory/safety divergence; permits same-session fast/strong model routing, forbids second conversational persona |
| **ADR-012** | Four-principal isolation; child voice is never `user` and voice never authenticates resume | Accepted | Utterances map to dedicated `source.kind`; clearing `PAUSED` requires authenticated guardian UI; child media cloud upload off by default |
| **ADR-013** | ClawSpine never depends on OhMyBeni; both share `BodyProtocol 2.1` & `BodyViewSource` | Accepted | Zero-DSH Debug Cockpit stays in OhMyBeni; daemon tokens strictly isolate `debug` endpoints from `guardian`/`agent` |
| **ADR-014** | Add standard installable `@clawspine/operate` while keeping legacy `dsh-bundle` intact | Provisional | Ships `robot-operate` / `robot-dev` / `robot-companion` templates, `node >=22`, esbuild bundle; pending patchless smoke |
| **ADR-015** | `beni-daemon` is sole pause/mode authority with owner-disconnect graceful soft-hold | Accepted | Eliminates dual-latch desync across Dashboard & DSH; runtime projects `BodyState`; `onOwnerDisconnect` per skill |
| **ADR-016** | Split `@clawspine/operate` into host/agent/client, `insert`-only patch, `cwd` + `fetch.register` | Provisional | Prevents polluting regular profiles and default DeepSeek models; scopes fast-stop to `./agent` sessions |

## Audio Capability Audit & Asymmetry {#audio-asymmetry}

Auditing all 85 documented topics in `Beni-SDK/docs/protocol-reference.md` establishes a clear hardware boundary:

| Direction | Protocol Capability | Specification & Behavior |
| --- | --- | --- |
| **Downlink: Live Speech** | `app/cmd/audio/op_req` + `app/data/audio/playback_data` | Send `operation_type=0`, wait for `device/cmd/audio/op_rsp` (`ret_code=0`, 5000 ms timeout); stream 48 kHz mono Opus every 20 ms (960 PCM samples, `data_size <= 960` equal to actual bytes with **no zero padding**, incrementing `seq_num_audio` and ms `timestamp`); close with `operation_type=1` |
| **Downlink: Built-in SFX** | `app/cmd/speaker/play_cmd` → `device/cmd/speaker/play_rsp` | Only `sound_effect_id` `0` or `1` (no file paths); works without opening audio call; deduplicated within 1000 ms |
| **Uplink: Raw Microphone Stream** | **Absent from SDK** | `device/data/*` covers only `sdk_sensor_batch` and `tracking/target_data`; WebRTC negotiates H.265 video + DataChannel only (no audio track) |
| **Uplink: Mic Metadata** | `device/status/mic/status` | Reports active source, Bluetooth state, `input_valid`, `input_level` (0–100 scale, -60 to 0 dBFS peak), and read-only `record_audio_enabled` |

**Companion Gaps**: The SDK provides no onboard TTS endpoint, no volume-control topic, no playback-finished callback, no hardware AEC reference stream, and no ASR transcripts from onboard voice commands (`request_source=2`).

**Engineering Path**:
1. **Primary Architecture**: Host microphone feeding VAD + streaming ASR + pure-Rust cross-device DSP AEC (`crates/beni-aec`) with `< 10 ms` local stop-word fast pause.
2. **Hardware Wildcard Sniff**: Monitor `device/**` during active audio calls to detect any undocumented uplink keys.
3. **Ecosystem Request**: Request an official WebRTC audio uplink track or Zenoh audio topic from Mondo Robotics (`op_req` retains `START_RECORD` naming).
4. **Optional Accessory Path**: Evaluate a top-port Wi-Fi microphone module with caution (respecting HMS `0xF0031006` inertia limits; I²C bandwidth cannot carry audio).

## Wire-Level Protocol Pitfalls & Risk Tiers {#protocol-pitfalls}

Because `Beni-SDK` does not ship `.proto` source files, all encoding is driven from `spec/topics.yaml` with explicit handling for five verified wire pitfalls:

1. **Explicit-Zero Protobuf Presence**: `app/cmd/system/payload_power_req` requires every field encoded even when `duration_ms=0`; `app/cmd/camera/unified_cmd` requires all 16 fields present. Plain proto3 omits zero scalars—use explicit presence (`optional` / proto2 semantics) and encode empty parameterless requests (`get_version_req`, `payload_power_status_req`) with empty `data` bytes `12 00`.
2. **Triple `RcJoystick` Trap**:
   - **Omit `header` completely**—even an empty `header` causes firmware rejection (golden vector: `data.joystick = 1000` encodes to `12 03 08 E8 07`).
   - **All-zeros is NOT neutral**: `channel0/1/2` neutral is `1000` (range `0–2000`); `channel3` neutral is `31` (range `0–62`); sending raw `1000` as a packed u64 pegs steering and gimbal simultaneously.
   - **`bit59 islock` is level-triggered, not edge-triggered**: `0` requests stand, `1` requests stow. Mirror live `scheduler/status.is_locked` on the very first frame so a stowed robot on a desk never stands unexpectedly.
3. **Fixed Padding vs. No Padding & Mandatory Redaction**: `PayloadI2cTransferReq.write_data` must be zero-padded to exactly 128 bytes or firmware drops it silently; conversely, `AudioPlaybackData.data` must NEVER be zero-padded (`data_size == len(data)`). `device/cmd/nm/wifi_scan_rsp.recent_psk` exposes plaintext Wi-Fi credentials and is hard-redacted before logging or capture.
4. **Documentation Drift Across SDK Manuals**:
   - User guide states 78 topics vs. protocol reference's 85 topics (plus 4 `/cmd/parameter/*` entries = 89 total tracked in `spec/topics.yaml`).
   - Signed `robot/status` fields (`velocity`, `pitch_angle`, `gimbal_angle`, `roll_angle`) were hardware-verified as zigzag `sint32`.
   - `Camera/Manual` `mode_params[4]=1` (portrait) forces `drive_mode=0`; explicit `01 00 00 00 02 00 00 00 00` is required for chassis-follows-gimbal driving.
5. **Binocular SEI RBSP Emulation Prevention**: Stereo AU prefixes carry UUID `"MDSTEREOPAIRV1\0\1"` (16 B) + 34 B little-endian metadata containing 64-bit `left_mono_ns` / `right_mono_ns` timestamps whose zero runs trigger H.265 `00 00 03` emulation-prevention bytes; always de-emulate RBSP before parsing.

### Four-Tier Topic Risk Classification (T0–T3)

| Tier | Scope | Default Dashboard Policy |
| --- | --- | --- |
| **T0 · Read-Only & Probes** | All `device/status/*`, `device/data/*`, `ping_req`, `get_version_req`, `sn_req`, `hms/query_active`, `mic/saved_list_req`, `vt/sdk_preview_req(op=0)` | Always allowed |
| **T1 · Non-Motion Side Effects** | Preview toggle, `led/ctrl_oneway`, `speaker/play_cmd`, `audio/op_req` + `playback_data`, camera zoom/photo | Directly available |
| **T2 · Motion & Persistent Params** | `mission/request`, `rc/joystick`, `tracking/ctrl_cmd`, video recording, `/cmd/parameter/update_req` (persists across disconnects, up to 8 m/s), `time/correction_req` | Requires explicit unlock |
| **T3 · High-Risk / Destructive** | 14 `nm/wifi_*` provisioning commands (`commit` kills hotspot/BLE), `payload/i2c_transfer_req`, `payload_power_req`, joystick calibration, jump & 4-way flips | Expert toggle + confirmation; offline unit-tested only on Day-1 |

## Open Questions for Mondo Robotics {#mondo-questions}

1. **SDK Audio Uplink Roadmap**: Plans to expose onboard microphone streaming (WebRTC audio track or Zenoh topic), speaker volume control, and playback-complete notifications?
2. **Undocumented Joystick Neutral & Release**: Exact neutral values for `roll` (bits 39–44) and `height` (bits 45–49), and whether a graceful hand-back command avoids HMS `0xF0030402` on release.
3. **Parameter Interface Availability**: Whether `/cmd/parameter/*` (IDs `1/2/3/16/17/18`) is enabled on public firmware builds.
4. **LED Physical Index Map & Audio Lease Limits**: Physical index order `0..13` and `timestamp_us` epoch for `led/ctrl_oneway`, plus idle limits or noise-floor effects of keeping `audio/op_req(0)` open continuously.
5. **Concurrent App Access & Accessory Port Ratings**: Whether Mondo App shares the single LAN SDK slot, and exact voltage/current/inertia limits (`0xF0031006`) for the top accessory port.
6. **SDK Control Over Onboard Autonomy (`ego_active`) & Local Wake Word**: Hardware testing confirmed `scheduler/status.ego_active=1` persists even in Camera/Manual mode, causing autonomous behaviors and sounds that interfere with external Agents and ROS 2 control; `ego_active` is currently read-only across all 89 topics—requesting an official SDK toggle to pause onboard autonomous persona/sounds/wake-word while an external SDK controller is active (auto-restoring on disconnect).

See [ClawSpine Universal Upgrade RFC](./clawspine-upgrade-rfc.md#pr-plan), [System Architecture & Design](../reference/architecture.md#overview), and [Day-1 Hardware Bring-Up Runbook](../guide/quickstart.md#steps).
