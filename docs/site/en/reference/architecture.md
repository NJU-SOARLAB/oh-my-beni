---
translationKey: reference/architecture
sourceRevision: 7
---

# OhMyBeni System Architecture & Design

This document explains OhMyBeni's cross-platform architecture across the Rust daemon, voice interaction loop, Web cockpit, and DeepSeek Harness / ClawSpine v2.1 integration. **Full-stack implementation is verified across M2 wire-level simulation, cross-language E2E tests, and real-hardware G1–G8a bring-up**; upstream repositories [`NJU-SOARLAB/ClawSpine`](https://github.com/NJU-SOARLAB/ClawSpine) (pinned at `v0.2.0` for `DSH 0.2.2-rc.5`) and [`Mondo-Robotics/Beni-SDK`](https://github.com/Mondo-Robotics/Beni-SDK) are managed as HTTPS Git submodules under `third_party/`.

## Overview & Design Boundaries {#overview}

![OhMyBeni System Architecture](/architecture-en.png)

Four design choices shape the system: **keep one resident Rust daemon (`beni-daemon`) as the sole owner of Beni's LAN SDK socket and safety/pause state; ship a standalone Web Dashboard with zero DeepSeek Harness dependencies for straightforward Day-1 bring-up; pair a single cognitive LLM with deterministic local fast-stop and pure-Rust AEC for responsive, safe voice interaction; and align the universal body protocol with the open-source ClawSpine repository instead of maintaining a private fork**.

Three hard constraints from Beni's hardware and wire protocol drive this structure:

1. **Exclusive Single-Client Slot**: `Beni-SDK/README.md` specifies that the robot accepts only **1** LAN SDK client at a time. The Web Dashboard, ClawSpine/DSH agent, ROS 2 bridge, and voice reflexes must never dial the robot independently—all multiplex through one resident `beni-daemon` holding single authority over mode and pause state.
2. **Real-Time Multiplexing on One Ordered Channel**: Joystick control (`app/cmd/rc/joystick`) has a 500 ms failsafe timeout requiring steady 50 Hz transmission; downlink speech (`app/data/audio/playback_data`) requires 48 kHz mono Opus frames every 20 ms; both share the same reliable ordered WebRTC DataChannel (`beni`) alongside 14-LED RGBW updates and business RPCs.
3. **Asymmetric Audio Capability**: Auditing all 85+ documented topics confirms full speaker downlink support, while **raw onboard microphone audio uplink is absent from the SDK** (only 0–100 dBFS peak levels arrive on `device/status/mic/status`). Speaking works on Day-1; listening uses a decoupled host-side microphone paired with pure-Rust cross-device DSP AEC (`crates/beni-aec`).

**Explicit Non-Goals**: OhMyBeni does not replace Beni's onboard L0 balance/obstacle firmware, does not fabricate world coordinates when no global localization source is attached, and never pushes 50 Hz real-time loops, PSK-TLS, or WebRTC into Node's event loop.

## ClawSpine Upgrade Positioning & Two-Repo Boundary {#clawspine-decision}

Instead of duplicating a bespoke DSH runtime inside OhMyBeni, we **upgrade upstream ClawSpine into a universal Robot Harness (v2.1 / `@clawspine/operate`)** while preserving full backward compatibility for PiPER dual arms and G1/RoboDojo mobile simulations.

### Core Limitations Addressed by the Upgrade (Details in RFC)

- **Profile-Wide Session Pollution on Standard Install**: Legacy `@clawspine/dsh-bundle` disabled `llm-deepseek`, registered tools globally on host context in `native.ts`, and ran global fast-stop regexes across unrelated sessions in `event-bridge.ts`. `@clawspine/operate` splits host/agent/client exports, uses `insert`-only patches, and scopes events and fast-stop strictly to sessions mounting `./agent`.
- **Dual Pause Truth Sources**: Legacy `native.ts` kept a local pause latch that conflicted with multi-client resident daemons. The upgrade establishes **the daemon as sole authority for pause and mode**, downgrading runtime latches to projections while adding owner-disconnect graceful hold and enforcing that voice can never clear an E-stop.
- **Runtime & Version Coupling**: Against npm's current stable `@deepseek-ai/dsh@0.2.2-rc.5`, the upgrade widens `engines.node` to `>=22`, separates lockfile verification from external `peerDependencies` ranges, removes hard DSH dependencies from core operate, and eliminates two rc.5 upstream patches via real `cwd` and `ctx.connection.fetch.register`.
- **Morphology-Agnostic & Pose-Free Support**: Beni integrates via **`UdsBodyClient (connectOnly) → mountBodyPlugin`** (mirroring PiPER with zero stacked schedulers), backed by `BodyProtocol 2.1` (`localization`, `modalities`, `authorization`, `speech`, conformance suite) and a pose-optional `body-kernel`.

Full 6-PR breakdown, source references, compatibility guarantees, and 7 merge gates appear in [ClawSpine Universal Upgrade RFC](../spec/clawspine-upgrade-rfc.md#pr-plan).

### Clean Separation Across Repositories

| Dimension | ClawSpine (Upstream Universal Harness) | OhMyBeni (Beni Engineering Stack) |
| --- | --- | --- |
| Protocol & Runtime | `BodyProtocol 2.1`, conformance suite, `UdsBodyClient`, `EventBridge`, `voice-bridge`, `@clawspine/operate` | `beni-daemon` (BodyProtocol 2.1 server) + Beni platform presets + companion persona |
| Hardware Link & Control | Zero hardware-specific wire code | PSK-TLS, Zenoh loopback pump, WebRTC H.265/SEI, 89-topic `topics.yaml`, Mixer, TxScheduler, L1 Governor |
| UI & Interaction | `@clawspine/dsh-ui` operate panel registry & `BodyViewSource` | Zero-DSH standalone Debug Dashboard + Beni operate/guardian panels registered via ClawSpine |

## Layered Dataflow & L0 Transport Stack {#dataflow}

The system centers on one resident `beni-daemon` exposing crisp seams to concurrent consumers:

```mermaid
flowchart TB
  subgraph Robot["Mondo Beni Robot (L0 Firmware)"]
    TLS["TCP 1024: TLS 1.3 External PSK + Signaling Zenoh"]
    RTC["UDP 1024: WebRTC (DataChannel 'beni' + H.265 Main/Stereo)"]
  end

  subgraph Daemon["beni-daemon (Cross-Platform Rust Daemon, Exclusive SDK & Pause Authority)"]
    L0_TLS["L0: OpenSSL 3 Native TLS 1.3 External PSK + Zenoh 1.10 Loopback Pump"]
    L0_RTC["L0: str0m WebRTC (H.265 Main/Stereo SEI + 'beni' DataChannel)"]
    L1["L1: beni-protocol (89-Topic spec/topics.yaml + Explicit-Zero Protobuf + 16B Attachment)"]
    TX["TxScheduler: 4-Tier Congestion Shedding (Green/Yellow/Orange/Red)"]
    L2["L2: BeniCore + HMS + JoystickMixer(50Hz) + libopus 48kHz + beni-aec + 14-LED"]
    GOV["L3 Safety Governor: Companion Speed Cap / No-Stunts / Obstacle Clamp / 200ms Deadman"]
    API["L4 Local Gateways: Axum HTTP/WS (apps/dashboard) + UDS NDJSON (BodyProtocol 2.1 + speech)"]

    L0_TLS --> L0_RTC
    L0_RTC <--> L1
    L1 <--> TX
    TX <--> L2
    L2 <--> GOV
    GOV <--> API
  end

  subgraph Consumers["Concurrent Role-Isolated Consumers"]
    DASH["apps/dashboard (Voice-First 3D Cockpit & 89-Topic Lab, debug/guardian)"]
    CS["packages/clawspine-beni (TypeScript DSH Plugin: UdsBodyClient + EventBridge + VoiceBridge)"]
    ROS["crates/beni-ros2-bridge (Pure-Rust Native ROS 2 DDS Bridge, 36 Topics)"]
  end

  TLS <--> L0_TLS
  RTC <--> L0_RTC
  API <--> DASH
  API <--> CS
  API <--> ROS
```

### Cross-Platform Engineering Split: Rust Real-Time Core + TypeScript DSH/UI

To achieve identical deployment across macOS (`arm64`) and Linux (`x86_64`/`arm64`), all protocol codecs, DSP, odometry, transport, and DDS bridging live in the **Rust Workspace (`crates/`)**, while DSH plugins and the Web UI live in the **TypeScript Workspace (`packages/`, `apps/`)**:

1. **`crates/beni-protocol`**: Generated from `spec/topics.yaml` (**89 topics**, 8 compound structs, 49 HMS fault codes) via `scripts/extract_topics.py`, implementing explicit-zero presence Protobuf encoding, headerless 64-bit `RcJoystick` packing, strict 128-byte padding for `PayloadI2cTransferReq` vs. unpadded `AudioPlaybackData`, mandatory `wifi_scan_rsp.recent_psk` redaction, H.265 binocular SEI RBSP de-emulation, `HmsSyncState`, and BodyProtocol 2.1 contracts.
2. **`crates/beni-transport`**: Native OpenSSL 3 RFC 8446 callbacks for `TLS_AES_128_GCM_SHA256` external PSK (`session_reused=true`, zero peer cert); official `zenoh 1.10` loopback byte pump; `str0m 0.26` (`openssl`) WebRTC with `recvonly` Offer sanitization, LAN IPv4 candidate pinning, `buffered_amount()`, and PLI keyframe requests.
3. **`crates/beni-aec`**: Streaming 16 kHz pure-Rust acoustic echo canceller (`delay` lock, MDF linear adaptive filter, nonlinear residual suppression, and full-duplex barge-in state machine) bridging host mic input against robot speaker playback.
4. **`crates/beni-odom` & `crates/beni-ros2-bridge`**: Pluggable wheel-legged localization (`wheel_eskf` 15-state ESKF default, `wheel_kinematic` baseline, `external` VIO passthrough; details in [Wheel-Legged Odometry](./odometry.md)) and zero-C++ pure-Rust ROS 2 DDS bridging across 36 topics (`ros2-client` + `rustdds`).
5. **`crates/beni-daemon`**: Resident daemon + Day-1 `probe` + M2 wire-level `mock` robot hosting 50 Hz `JoystickMixer`, 14-LED RGBW engine, `libopus` 48 kHz voice engine, `TxScheduler`, `LocalizationHost`, `VideoDecoderHub`, `Ros2Manager`, UDS BodyProtocol 2.1 server, and Axum HTTP/WS serving `apps/dashboard`.
6. **`packages/protocol-ts` & `packages/clawspine-beni`**: Shared TypeScript registry constants and DSH plugin with `insert`-only `cordis.patch.yml`, `UdsBodyClient`, session-scoped `BeniEventBridge`, and streaming `BeniVoiceBridge`.
7. **`crates/beni-mobile-ffi`, `crates/beni-kws`, `packages/dsh-mobile-runtime` & Native Shells (`apps/macos`, `apps/ios`)**: Exposes `beni-daemon`, `beni-odom`, `beni-aec`, Sherpa-ONNX offline KWS + Silero VAD (`crates/beni-kws`), and (on macOS) the pure-Rust ROS 2 DDS bridge over one C-FFI (`crates/beni-mobile-ffi/include/beni_mobile.h`). Paired with the pure-JS embedded DSH runtime and hardware H.265 / native audio shells, this powers the prebuilt **`v0.1.0` Apple Silicon macOS app**, the **Universal iPhone / iPad source build**, and serves as the shared foundation for Agent-assisted Android builds (see [Install & Build Apps](../guide/apps.md#platforms)).

### Single Ordered DataChannel Congestion Control (`TxScheduler`)

All `zenoh.put` traffic enters a single admission controller (`TxScheduler`) that estimates queue delay `D = bufferedAmount / drain_rate`, cross-checked against 1 Hz `ping_req` RTT and 250 ms `beni/session` heartbeat intervals:

| Level | Trigger Condition | Scheduling Policy |
| --- | --- | --- |
| **Green** | `D < 60 ms` | All lanes open; LED capped at 20 Hz |
| **Yellow** | `60 ms <= D < 150 ms` | LED throttled to 5 Hz (latest only); defer polling RPCs; block jump/flip pulses |
| **Orange** | `150 ms <= D < 300 ms` | Freeze LEDs; force neutral joystick keepalive; pause audio at sentence boundaries & drop frames `> 100 ms` old |
| **Red** | `D >= 300 ms` or 750 ms missing `beni/session` | Keep only neutral joystick heartbeat & E-stop; re-sync `islock` and HMS `0xF0030402` on recovery |

Drop precedence is strictly fixed: `LED -> non-urgent RPC -> gestures -> audio`; neutral heartbeats and E-stops are never dropped. Because reliable ordered channels cannot physically preempt queued packets, the **independent physical radio controller remains the only true out-of-band E-stop** and is mandatory during child play.

## Child Safety Envelope & Companion Interaction {#safety-and-companion}

### Single Cognitive Brain + Deterministic Fast Reflexes

OhMyBeni pairs a single DSH cognitive brain (with optional same-session fast/strong model routing) with deterministic `< 150 ms` reflexes in `beni-daemon`, wired natively through `voice-bridge` and `BodyClient.speech`:

```mermaid
sequenceDiagram
  participant Child as Child (Host Mic)
  participant L1 as beni-daemon Fast Reflex (<150ms)
  participant CS as ClawSpine EventBridge + voice-bridge
  participant DSH as Single DSH Cognitive Brain (robot-companion)

  Child->>L1: Speech (VAD + Streaming ASR + Stop-Word Detector)
  alt Stop word matched (e.g. "Stop / Don't move")
    L1->>L1: Set ispause=1 immediately & update BodyState.mode=PAUSED
    L1-->>CS: Broadcast BodyState projection update
  else Normal child utterance
    L1->>L1: Listening LED + gimbal orient + cached filler (<150ms) + pre-warm op_req(0)
    L1-->>CS: Emit BodyEvent(type="utterance", level="wake")
    CS->>DSH: Map to source.kind = beni-child-utterance in scoped session
    DSH-->>CS: Stream assistant text deltas
    CS->>L1: speech.push(textDelta) -> Sentence TTS -> 48kHz Opus 20ms
  end
```

- **Latency Target**: End-to-end **p50 ≤ 2.0 s**, masked by deterministic visual/gimbal/auditory acknowledgments under 150 ms.
- **Interruption & Honest History**: When barge-in interrupts speech (via stop-word detector or validated full-duplex `beni-aec`), `speech.cancel()` returns exact `spokenText`, appended by `voice-bridge` so the agent never hallucinates that an interrupted sentence finished.

### Four-Principal Isolation & L1 Child Safety Envelope

Because Beni hardware can reach 8 m/s, 250°/s yaw, and perform jumps/flips with persistent parameters, `beni-daemon` enforces deterministic safety invariants:

- **Asymmetric Stop/Resume**: Connections carry token-scoped principals (`debug`, `guardian`, `agent`, `child-surface`). **Any principal can stop**, including child stop words, **while resume requires an authenticated guardian UI channel** (voice/ASR never authenticates resume, and child utterances never map to `user`).
- **Sole Pause Authority & Owner-Disconnect Hold**: `beni-daemon` owns `BodyState.mode` and `pause`; if DSH crashes or disconnects beyond grace, daemon soft-holds active `onOwnerDisconnect="hold"` motion goals while letting single `continue` speech utterances finish.
- **Companion Mode Hard Clamps**: Verifies parameters 1/2/3 on connect, caps speed with closed-loop `velocity` centering, clamps forward velocity when `obstacle_dis < 50 cm`, keeps `nav_flag=1` (no auto-jump), and hard-zeroes `jump_cmd`, `flip_cmd`, and `jump_mode` in `JoystickMixer`.
- **Health & Privacy Guardrails**: Blocks all motion when `robot_state != Active`, `is_locked == 1`, `is_paused == 1`, HMS severity `>= 2`, or `abnormal_flags != 0`; centers controls after 200 ms heartbeat loss; disables child video/photo cloud uploads by default.

## Shared Contracts & Dual UI Architecture {#ui-and-dsh}

![OhMyBeni Desktop DeepSeek Harness Agent Console with beni_look Image Attachment (Simulation Preview)](/shots/dsh-agent-cockpit.png)

![OhMyBeni iPadOS Unified Dual-Stick Cockpit with Embedded DeepSeek Harness Console (Simulation Preview)](/shots/dsh-ipad-cockpit.png)

![Standalone OhMyBeni 3D Digital Twin Cockpit and Voice Console (Dark Theme)](/shots/dashboard-cockpit-dark.png)

ClawSpine never depends on OhMyBeni; both share the **`BodyProtocol 2.1` + `BodyViewSource`** contract:

| Component | Repository | Responsibility |
| --- | --- | --- |
| `apps/dashboard` (Standalone Cockpit) | OhMyBeni | Zero-DSH startup directly over `beni-daemon` local WS (`debug` / `guardian`), covering handshake timeline, 3D digital twin, 60 fps H.265 video, WASD/IJKL driving, voice/LEDs, ROS 2 live monitor, and 89-topic lab |
| `@clawspine/dsh-ui` Registry | ClawSpine | Provides `registerPanel({ id, when, component })`, lazy 3D URDF views, and manifest-driven operate views consuming `BodyViewSource` |
| Beni Operate / Guardian Plugin | OhMyBeni | Mounts Beni-specific voice/LED/privacy controls via ClawSpine's panel registry without exposing raw `debug` 89-topic APIs |

Daemon-side token enforcement guarantees that `guardian` and `agent` connections can never invoke raw `debug` `topic.call` endpoints.

## Four-Phase Parallel Roadmap {#roadmap}

ClawSpine upgrades and physical Beni bring-up proceed independently; **Day-1 G0–G10 hardware bring-up has zero ClawSpine blockers**:

| Phase | Window | OhMyBeni Track | Upstream ClawSpine Track | Exit Criteria |
| --- | --- | --- | --- | --- |
| **P0** | Pre-Hardware | Architecture & RFC, SOAR DevFlow, VitePress docs & G0–G10 runbook, `.gitignore` hardening | Review RFC; log PR-1..6 tasks | `check_docs.py --check` & site build green; 7 gates agreed |
| **P1** | Day-1 Bring-Up | **Zero ClawSpine deps**: Zenoh pump, `topics.yaml`, G0–G7 speech milestone & G8–G10 soft goals | Parallel rc.5 patchless checks & Node 22 matrix | G1–G7 captures saved, Beni speaks TTS, T0 live telemetry, pitfalls logged |
| **P2** | Week 1 | Full 89-topic coverage, capture replay, Mixer/TxScheduler/Governor v1, UDS v2.1 server | Land **PR-1 → PR-4** (Protocol 2.1, `UdsBodyClient`, scoping, `@clawspine/operate`) | Gates 1–5 green; 2 h soak without drop, joystick p99 `< 30 ms`, text TTFA p50 `<= 1.5 s` |
| **P3** | Week 2 | Host mic + VAD/ASR + DSP AEC barge-in, companion persona, guardian panel | Land `voice-bridge`, **PR-6** (UI registry), **PR-5** (`body-kernel`) | Gates 6–7 green; reflex `<= 150 ms`, turn latency p50 `<= 2.0 s`, zero L1 violations |

## Verification & Known Limitations {#verification}

- **Automated & Simulation Verification Passing**:
  - `cargo test --workspace`: Full Rust unit & integration suite covering `beni-protocol`, `beni-odom` (15-state ESKF & kinematic baseline), `beni-aec` (DSP echo cancellation), `beni-transport` (live TLS 1.3 PSK + Zenoh 1.10 + `str0m` WebRTC E2E), `beni-daemon` (M2 voice Opus frames, headerless joystick, UDS BodyProtocol 2.1 disconnect hold, and `ros2_e2e`).
  - `npm run build && npm run typecheck && npm run test`: `@ohmybeni/protocol-ts`, `@ohmybeni/clawspine-beni` (Vitest), and `@ohmybeni/dashboard` production bundle all green.
  - `node scripts/verify_e2e_stack.mjs` & `beni-daemon probe --mock --test-voice`: Cross-process Rust daemon ↔ TypeScript `UdsBodyClient` verified alongside 48 kHz Opus streaming and 4-principal isolation.
- **Hardware Field Status**: Real-robot G1–G6 handshake (375–495 ms), 16 live telemetry topics, G8a main camera (`960×720 @ 60 fps`), and read-only ROS 2 Humble interop are hardware-verified; real-robot odometry encoder sign calibration, binocular `version=2` streaming (firmware-gated), and physical motion acceptance remain tracked as pending human field verification.

See [ClawSpine Universal Upgrade RFC](../spec/clawspine-upgrade-rfc.md#pr-plan), [ADR Register & Beni Protocol Audit](../spec/adr-and-protocol.md#adr-register), [ROS 2 DDS Bridge Architecture & Verification](./ros2-bridge.md#overview), and [Day-1 Hardware Bring-Up Runbook](../guide/quickstart.md#steps).
