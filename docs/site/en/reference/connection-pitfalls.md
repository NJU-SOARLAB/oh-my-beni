---
translationKey: reference/connection-pitfalls
sourceRevision: 1
---

# Hardware Connection & Video Preview Pitfalls (G0–G8)

This reference compiles every connection, signaling, business RPC, and main-camera H.265 video decoding pitfall reproduced, root-caused, and fixed during OhMyBeni's initial bring-up against a physical **MONDO Beni** robot (firmware protocol `major=1, minor=0`, version `0x1a0b1502`). Current status: **G1–G6 LAN handshake with 16 live telemetry topics and G8a main camera `960×720 @ 60 fps` real-time decoding are hardware-verified; binocular stacked video (`version=2`) and open-floor motion control (G10) remain pending firmware support and field acceptance**.

## Overview & Failure Surface {#overview}

MONDO Beni's LAN SDK traverses two transport planes and four sequential handshakes: **TCP 1024 for TLS 1.3 external PSK + signaling Zenoh + WebRTC SDP exchange**, followed by **UDP 1024 for WebRTC ICE/DTLS + `beni` DataChannel business Zenoh + H.265 video media tracks**. Because Beni allows only a single SDK client and funnels all telemetry and control through the `beni` DataChannel (requiring full SDP Offer/Answer even for headless telemetry), any protocol deviation can stall the session or crash the robot's onboard SDK listener.

**Scope Boundary**: This document covers field-reproduced transport and video pitfalls, verified firmware behaviors, and exact source fixes. For step-by-step bring-up instructions see [Day-1 Hardware Bring-Up Runbook](../guide/quickstart.md#steps); for the complete 85+ topic risk table see [ADR Register & Beni Protocol Audit](../spec/adr-and-protocol.md#protocol-pitfalls).

## Handshake Sequence & Fault Isolation {#handshake-flow}

The sequence diagram below maps the full G1–G8 exchange alongside the 6 field pitfalls hit during bring-up:

```mermaid
sequenceDiagram
    participant C as OhMyBeni Client (Rust)
    participant R as MONDO Beni Hardware (1024)
    Note over C,R: Pitfall 1: macOS Local Network Privacy triggers os error 65 on TCP 1024
    C->>R: G1 TCP 1024 TLS 1.3 External PSK (Beni-SDK-v1)
    R-->>C: TLS_AES_128_GCM_SHA256 (18-24 ms)
    C->>R: G2 Signaling Zenoh (Local Loopback Byte Pump, 15-109 ms)
    Note over C,R: Pitfall 2: recvonly Offer with a=msid/a=ssrc crashes robot SDK on port 1024
    Note over C,R: Pitfall 3: Avoid ** wildcard on signaling; robot closes TCP right after Answer (500ms drain)
    C->>R: G3 Subscribe device/sdk/webrtc/answer only, publish sanitized Offer
    R-->>C: sendonly Answer (1672-1677 B, 254-299 ms) then immediate TCP 1024 close
    C->>R: G4 UDP 1024 WebRTC ICE/DTLS + DataChannel beni (59-75 ms)
    C->>R: G5 Business Zenoh pre-subscribes beni/session & device/**
    R-->>C: 17 B beni/session every 250 ms (total 415-495 ms)
    Note over C,R: Pitfall 4: ping_req.ping_data must be exactly 16 bytes or firmware drops silently
    C->>R: G6 RPC (16B ping_req / get_version / sn) & 16 telemetry topics
    R-->>C: ping RTT 8-11 ms, continuous status & tracking telemetry
    Note over C,R: Pitfall 5: sdk_preview_req requires 16B session_id; firmware only accepts version=1
    C->>R: G8a sdk_preview_req (version=1, enabled=1, session_id=16B) + RTCP PLI
    R-->>C: ret_code=0, streams 960x720 60 fps H.265 Annex-B
    Note over C,R: Pitfall 6: FFmpeg 8.0 decoding needs yuvj420p and must omit -fflags nobuffer
```

Use the minimal decision tree below to isolate bring-up failures without sending malformed Offers that wedge the single SDK slot:

```mermaid
flowchart TD
    S["Connection Failed"] --> P1{"Does ping and nc TCP 1024 succeed?"}
    P1 -- "Terminal OK, daemon gets os error 65" --> F1["Check macOS Local Network privacy; restart daemon from verified terminal"]
    P1 -- "Both TCP 1024 & UDP 1024 ECONNREFUSED" --> F2["Robot SDK listener exited or off; verify App toggle & reboot robot"]
    P1 -- "TCP 1024 reachable" --> P2{"Can TLS+Zenoh reconnect repeatedly without Offer?"}
    P2 -- "Yes, dies right after Offer" --> F3["Audit Offer SDP for residual a=msid / a=ssrc / a=msid-semantic lines"]
    P2 -- "Got Answer, DataChannel times out" --> F4["Check UDP 1024 firewall, VPN candidate leaks, and LAN IPv4 pinning"]
    P2 -- "Online, but RPC timeout or blank video" --> F5["Verify 16B attachment/ping_data, 16B session_id, and preview version=1"]
```

## Field-Reproduced Pitfalls & Root Causes {#pitfalls}

![Live Protocol Lab and decoded telemetry right after a 375 ms real-robot G1-G5 handshake](/shots/protocol-lab-89-topics.png)

| # | Stage | Observed Symptom | True Root Cause | Fix Implemented |
| --- | --- | --- | --- | --- |
| 1 | G0/G1 TCP | `ping`/`nc` work, daemon gets `No route to host (os error 65)` | macOS Local Network Privacy isolates outbound LAN access per parent process context | Grant Local Network permission and launch `beni-daemon` from an authorized terminal |
| 2 | G3 SDP Offer | 20 s timeout with no Answer, then TCP/UDP 1024 permanently `Connection refused` | `str0m` emits `a=msid`/`a=ssrc`/`a=msid-semantic` on `recvonly` tracks, crashing firmware SDK | Strip all four send-source SDP attributes in `sanitize_beni_offer_sdp()` before publish |
| 3 | G2/G3 Diagnostics | Peer drops instantly yet client waits 20 s and shows empty captures/SDP | Wildcard `**` on signaling, unpropagated TLS EOF, and immediate loopback close risking TCP RST | Subscribe only to `answer`, add 500 ms half-close drain, fail fast & retain `ConnectionTimeline` |
| 4 | G5/G6 First RPC | `ping_req` times out after 5000 ms; `last_ping_rtt_ms` stays null | `ping_data` sent 3 bytes instead of fixed 16 bytes; `device/**` subscribed too late | Send exact 16-byte `ping_data` and declare `device/**` before awaiting `beni/session` |
| 5 | G8a Video Toggle | UI reports success yet `main_frames` remains 0 | Missing 16-byte `session_id` and beta firmware rejects `version=2` (`ret_code=2`) | Always populate `session_id`, default main camera to `version=1` with fallback, check `ret_code==0` |
| 6 | G8a H.265 Decode | 60 fps H.265 arrives yet no video renders or FFmpeg outputs 0 frames | FFmpeg 8.0 rejects non-full-range `yuv420p` in `mjpeg` and `-fflags nobuffer` drops raw HEVC | `video.rs` uses `yuvj420p` + `mpjpeg` framed by exact `Content-Length` on `/api/video/stream` |
| 7 | Ops & Runtime | Reconnect `ECONNREFUSED`, managed DSH exits, rapid battery drain | Stale daemon holding port/slot, subshell `SIGHUP`, high 60 fps camera draw | Replace stale processes cleanly, run in persistent terminal, pass `TMPDIR=/tmp` for UDS tests |

### Pitfall 1: macOS Local Network Privacy (`os error 65`)

Even when `ping` and `nc -vz <robot-ip> 1024` succeed from an interactive shell, a background `beni-daemon` spawned from an unapproved parent process fails immediately with `EHOSTUNREACH (os error 65)`. Authorize the host terminal under **System Settings → Privacy & Security → Local Network** and restart the daemon from that context; TLS 1.3 external PSK then completes in `18–24 ms`.

### Pitfall 2 (Critical Blocker): `a=msid` / `a=ssrc` on `recvonly` Offer Crashes Robot SDK

Controlled isolation proved that TLS 1.3 PSK + signaling Zenoh could reconnect indefinitely, whereas publishing an unsanitized Offer caused a 20 s silence followed by permanent `Connection refused` on both TCP 1024 and UDP 1024 until robot reboot. `str0m 0.26.0` unconditionally writes `a=msid-semantic:`, `a=msid:`, `a=ssrc:`, and `a=ssrc-group:` even on `Direction::RecvOnly` media sections. Adding `sanitize_beni_offer_sdp()` in `crates/beni-transport/src/rtc.rs` resolved the crash completely: real hardware replied with a `1672–1677 B` `a=sendonly` Answer in **254–299 ms**, and three consecutive reconnects passed G1–G5 in **415–966 ms** without rebooting.

### Pitfall 3: Signaling Wildcard Subscription, Half-Close Race & Blind Failures

We removed the extraneous signaling `**` subscription, added millisecond-stamped wire hex dumps (up to 32 frames, 64 bytes each), added a `wait_remote_closed()` signal with a **500 ms half-close drain** after remote TLS EOF (since the robot immediately closes TCP 1024 after sending Answer), and added `connect_with_timeline()` so every failure preserves full `offer_sdp`, `answer_sdp`, stage timings, and wire dumps in `/api/state`.

### Pitfall 4: 16-Byte `ping_data` Requirement & `device/**` Race

`CommonPingReq.ping_data` requires exact `u8 [16]` length; shorter payloads are dropped silently by firmware. Pre-declaring `device/**` before awaiting `beni/session` and sending 16-byte `ping_data` brought real-hardware ping RTT to a steady **8–11 ms**.

### Pitfall 5: Missing `session_id` & Firmware `version=2` Rejection

`set_preview` now mandates the 16-byte `session_id`, uses `version=1` for single main camera and stop requests, attempts `version=2` only for stereo (`stream_mask & 2 != 0`) with automatic `ret_code=2` fallback to `version=1`, rejects any non-zero `ret_code`, and dispatches RTCP PLI at 0 ms and 250 ms for instant keyframe decode.

### Pitfall 6: FFmpeg 8.0 Raw HEVC Decoding Traps

FFmpeg 8.0's `mjpeg` encoder rejects `yuv420p` unless `-strict unofficial -pix_fmt yuvj420p` is specified, and `-fflags nobuffer` / `-fps_mode passthrough` drops timestamp-less raw `-f hevc` streams. `crates/beni-daemon/src/video.rs` launches a lazy per-track `VideoDecoderHub` using `mpjpeg` with exact `Content-Length` frame splitting:

```bash
ffmpeg -hide_banner -loglevel error \
  -probesize 131072 -analyzeduration 200000 -flags low_delay \
  -f hevc -i pipe:0 \
  -an -strict unofficial -pix_fmt yuvj420p \
  -f mpjpeg -boundary_tag BENIFRAMEDELIM -q:v 5 pipe:1
```

On real hardware this delivers crisp **960×720 @ 60 fps** (~42 KB/frame) to both `GET /api/video/snapshot` (and ClawSpine `look()`) and `GET /api/video/stream?camera=main`.

### Pitfall 7: Single-Slot Contention, `SIGHUP`, Battery Draw & `SUN_LEN`

Always terminate previous `beni-daemon` instances cleanly before relaunching so the single SDK slot is never contested; avoid ephemeral subshell `nohup` wrappers when running `--dsh`; keep Beni on power during prolonged 60 fps video sessions (~12% drop per 15 min); and pass `TMPDIR=/tmp` when running `cargo test -p beni-daemon` if your default sandbox `TMPDIR` exceeds macOS's 104-byte Unix socket `SUN_LEN`.

## Verified Hardware Protocol Facts {#firmware-facts}

| Audit Item | Hardware-Verified Finding | Evidence |
| --- | --- | --- |
| Zenoh wire compatibility (ADR-004) | Official `zenoh 1.10.2` loopback pump works natively; no custom fallback needed | Signaling 15–109 ms, business Zenoh 47 ms across repeated runs |
| Signed `robot/status` angles | Confirmed **zigzag `sint32`** (`zigzag_robot_status = true`) | Live `pitch_angle=-14` (`-1.4°`), `roll_angle=-8`, `gimbal_angle=-1224` |
| Main preview protocol version | Beta firmware (`major=1, minor=0`) accepts `version=1` only | `version=2` returns `ret_code=2`; `version=1` streams `960×720 @ 60 fps` |
| SDP Answer capabilities | Robot responds `a=sendonly` with `a=msid:beni ...` | `H265/90000` (`level-id=93`) + `rtx/90000`, single LAN UDP 1024 candidate |
| Undocumented active topics | Two live firmware topics not listed in public docs | `device/data/vt/perf_data` (26 B, ~1 Hz) and `device/status/camera/relative_trajectory_replay_status` (61 B, ~1 Hz) |
| Audio call open latency | `app/cmd/audio/op_req(0)` responds rapidly | **11 ms** round-trip on real hardware |

## Key Implementation Locations {#implementation}

- `crates/beni-transport/src/rtc.rs`: `sanitize_beni_offer_sdp()` and ICE/DataChannel state logging.
- `crates/beni-transport/src/zenoh_pump.rs`: Timestamped TX/RX/EOF wire dumps, `wait_remote_closed()`, and 500 ms graceful half-close drain.
- `crates/beni-transport/src/session.rs`: Minimal signaling subscription, pre-declared `device/**`, and failure-preserving `connect_with_timeline()`.
- `crates/beni-transport/tests/transport_e2e.rs`: Regression tests for SDP sanitization and fast remote-close failure.
- `crates/beni-daemon/src/video.rs` & `core.rs` & `http_api.rs`: `VideoDecoderHub`, `set_preview()` `session_id` + `v2 -> v1` fallback, 16-byte `ping_req`, and `GET /api/video/stream`.

## Reproduction & Verification {#verification}

1. **Offline Unit & M2 Wire-Level E2E Tests**:

```bash
TMPDIR=/tmp OPENSSL_DIR=/opt/homebrew/opt/openssl@3 \
PKG_CONFIG_PATH=/opt/homebrew/opt/opus/lib/pkgconfig \
cargo test -p beni-transport -p beni-daemon
```

2. **Real-Hardware Read-Only Probe (G1–G6)**:

```bash
RUST_LOG=info,beni_daemon=debug,beni_transport=info,str0m=warn,zenoh=warn \
./target/debug/beni-daemon probe \
  --credentials secrets/beni_pairing.json \
  --sniff-secs 5 \
  --out captures/day1-real-probe.json
```

3. **Resident Dashboard & 60 fps Main Camera Verification**:

```bash
./target/debug/beni-daemon daemon \
  --credentials secrets/beni_pairing.json \
  --dsh --host 127.0.0.1 --port 8765

curl -s -X POST -H 'Content-Type: application/json' -H 'x-beni-role: debug' \
  -d '{"version":1,"enabled":true,"stream_mask":1}' \
  http://127.0.0.1:8765/api/preview
```

## Known Limitations {#limitations}

- **Binocular Stacked Stream (`version=2`)**: Rejected (`ret_code=2`) by current beta firmware; requests for stereo fall back cleanly to `version=1` main camera until firmware adds support.
- **Host `ffmpeg` Dependency**: Real-time H.265 → MJPEG decoding requires `ffmpeg` on `PATH`; if unavailable, `/api/video/snapshot` falls back to a status SVG without affecting telemetry, voice, or control.
- **Remaining Field Gates**: Full G9 14-LED physical map, G10 open-floor motion/E-stop checks, and live `hms_synced` fault tests remain tracked for physical field verification.

For step-by-step setup see [Day-1 Hardware Bring-Up Runbook](../guide/quickstart.md#steps); for the full ADR and protocol table see [ADR Register & Beni Protocol Audit](../spec/adr-and-protocol.md#protocol-pitfalls).
