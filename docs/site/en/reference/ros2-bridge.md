---
translationKey: reference/ros2-bridge
sourceRevision: 1
---

# ROS 2 DDS Bridge Architecture & Verification

This reference documents OhMyBeni's pure-Rust ROS 2 DDS bridge (`crates/beni-ros2-bridge` and `crates/beni-daemon/src/ros2.rs`)—covering its end-to-end architecture, all 36 standard topic mappings, TF hierarchy, REST/persistence interfaces, and real ROS 2 Humble verification results. Current status: **36 standard topics, embedded daemon lifecycle management, Dashboard real-time monitoring, and macOS `conda activate ros2` (ROS 2 Humble) bidirectional interop are implemented and verified (full mock bidirectional + real-robot read-only); real-robot physical motion actuation and `rviz2` image display remain pending field acceptance**.

## Overview & Design Boundaries {#overview}

OhMyBeni implements native **RTPS/DDS in pure Rust (`ros2-client 0.12` + `rustdds 0.15`) embedded inside `beni-daemon`**, compiling and running with zero C++ `rclcpp` or system ROS 2 installation on the host while speaking wire-compatible DDS directly with standard ROS 2 Humble / Iron / Jazzy nodes.

Three invariants govern the bridge:

1. **Zero SDK Slot Contention**: The bridge always connects as a local client of `beni-daemon` (`ws://.../ws`, `GET /api/video/stream`, and `/api/*` REST), enabling the Web Dashboard, DeepSeek Harness embodied agent, and ROS 2 ecosystem to stay **concurrently online**.
2. **Single Safety Authority**: Every motion, posture, jump, and E-stop command from ROS 2 flows through `BeniCore`, `JoystickMixer`, and the L1 safety governor. `/beni/estop` acts **only on `true`**; publishing `false` never bypasses guardian resume.
3. **Dual Execution Modes**: The exact same bridge core runs either managed inside `beni-daemon` (`Ros2Manager`) with persisted config or as a standalone cross-host CLI binary (`beni-ros2-bridge`).

**Non-Goals**: The bridge does not replace Beni's L0 onboard balance/obstacle firmware, does not fabricate a global `map` frame without external localization, and never forces camera streaming on when preview is disabled.

## Architecture & Dataflow {#architecture}

### End-to-End System Diagram

```mermaid
flowchart TB
    subgraph Robot["MONDO Beni Robot (TCP/UDP 1024)"]
        FW["L0 Firmware Controller (Balance / Obstacle / Motors / Speaker / H.265)"]
    end

    subgraph Daemon["beni-daemon (Single SDK Session & Safety Authority)"]
        Transport["beni-transport (TLS 1.3 PSK + Zenoh + WebRTC)"]
        Core["BeniCore + JoystickMixer + AudioEngine + VideoDecoderHub"]
        Odom["15-State ESKF Odometry (beni-odom)"]
        API["HTTP/WS API (/ws, /api/*, /api/ros2/*)"]
        RosMgr["Ros2Manager (Lifecycle & secrets/ros2_config.json)"]
        Bridge["beni-ros2-bridge (RustDDS + ros2-client 0.12)"]
    end

    subgraph Clients["Concurrent Upper-Layer Consumers"]
        Dash["Web Dashboard (Settings / ROS 2 Live Monitor / 3D Cockpit)"]
        DSH["DeepSeek Harness (ClawSpine BodyProtocol 2.1 UDS)"]
        ROS2["External ROS 2 Nodes (Conda Humble / Ubuntu / rviz2 / Nav2)"]
    end

    FW <-->|"TLS+Zenoh+WebRTC DataChannel + H.265"| Transport
    Transport <--> Core
    Core <--> Odom
    Core <--> API
    API <--> Dash
    Core <-->|"Unix Domain Socket"| DSH
    RosMgr -->|"Start/Stop & Hot-Reload"| Bridge
    API <-->|"Local WS Snapshot + MJPEG + REST"| Bridge
    RosMgr -->|"Ros2MonitorSnapshot (TX/RX/Hz/Peers/Cmd Log)"| API
    Bridge <-->|"Standard RTPS/DDS over UDPv4 (36 Topics + ros_discovery_info)"| ROS2
```

### Bidirectional Dataflow & Monitoring Loop

```mermaid
sequenceDiagram
    participant B as BeniCore (/ws & /api/video/stream)
    participant R as beni-ros2-bridge (BridgeMonitor)
    participant D as External ROS 2 Node (rclpy / ros2cli)
    participant U as Dashboard Live Monitor

    Note over R,D: SPDP/SEDP discovery + ros_discovery_info (Humble 16B GID)
    D-->>R: NodeEvent::ParticipantEntities (records peer node names)
    R-->>D: Announces /beni/beni_ros2_bridge and 36 topic endpoints

    loop Telemetry & Image Uplink (17 Pub)
        B->>R: WS state snapshot / MJPEG frames
        R->>D: Publish JointState / Imu / Odometry / TF / Battery / Diagnostics / CompressedImage
        R->>R: Update per-topic count, EMA Hz & payload summary
    end

    loop Control Command Downlink (19 Sub)
        D->>R: Publish cmd_vel / cmd_posture / cmd_gimbal / say / led_preset / estop
        R->>B: Validate & forward POST /api/... (with debug role token)
        B-->>R: HTTP 200 or safety rejection reason
        R->>R: Append to recent 25 command log entries
    end

    U->>R: Poll GET /api/ros2/status
    R-->>U: State, peer list, 36-topic rates & command log
```

### TF Hierarchy & 7-Axis Joint Conventions {#frames-and-joints}

The bridge publishes a 3-transform right-handed `/tf` tree (meters and radians):

```mermaid
flowchart LR
    O["odom (ESKF Odometry Origin)"] -->|"position=(x, y, z), orientation=quat"| B["base_link (Chassis Center)"]
    B -->|"translation=(0, 0, 0.0369 m), yaw=gimbal_yaw"| G["gimbal_link (Gimbal Base)"]
    G -->|"translation=(0.045, 0, 0.015 m)"| C["camera_main_link (Main Camera Optical Mount)"]
```

- `base_link → gimbal_link` Z-offset `0.0369 m` matches Open-Beni URDF `head_roll_joint`; yaw prefers `robot/status.gimbal_angle` (`0.1°` → radians), falling back to joint index 6.
- `/beni/joint_states` publishes 7 fixed joint names (`BENI_JOINT_NAMES`): `left_hip`, `left_knee`, `left_wheel`, `right_hip`, `right_knee`, `right_wheel`, `gimbal_yaw`.
- **QoS**: All 36 topics use **`RELIABLE` + `VOLATILE` + `KEEP_LAST(depth=10)`** for seamless `rclpy` and `ros2 topic echo` compatibility.

## Full 36-Topic Matrix {#topics}

The namespace prefix `` `<ns>` `` defaults to `/beni` (configurable in Settings or CLI; `/tf` always stays at root).

### Published Topics (Beni → ROS 2, 17 Topics)

| Topic | ROS 2 Message Type | Source & Content |
| --- | --- | --- |
| `` `<ns>`/joint_states `` | `sensor_msgs/msg/JointState` | 7-axis joint positions & velocities from `sdk_sensor_batch` (`base_link`) |
| `` `<ns>`/imu/body `` | `sensor_msgs/msg/Imu` | Body 6-axis gyro, accel & orientation quaternion (`base_link`) |
| `` `<ns>`/imu/gimbal `` | `sensor_msgs/msg/Imu` | Gimbal IMU gyro, accel & orientation quaternion (`gimbal_link`) |
| `` `<ns>`/battery_state `` | `sensor_msgs/msg/BatteryState` | `pmu/osd_status` SOC (`percentage 0..1`), voltage (V) & temp (°C) |
| `` `<ns>`/obstacle_distance `` | `std_msgs/msg/Float32` | Forward obstacle distance in meters (`inf` when invalid) |
| `` `<ns>`/odom_twist `` | `geometry_msgs/msg/TwistStamped` | Body-frame linear & angular velocity |
| `` `<ns>`/odom `` | `nav_msgs/msg/Odometry` | 15-state ESKF pose, twist & 6×6 covariance (`odom → base_link`) |
| `` `<ns>`/odom/path `` | `nav_msgs/msg/Path` | Historical odometry trajectory waypoints (`odom`) |
| `/tf` | `tf2_msgs/msg/TFMessage` | Dynamic transforms (`odom → base_link → gimbal_link → camera_main_link`) |
| `` `<ns>`/camera/main/image_raw/compressed `` | `sensor_msgs/msg/CompressedImage` | Live main-camera JPEG frames (on by default, capped at `camera_max_fps`) |
| `` `<ns>`/camera/stereo/image_raw/compressed `` | `sensor_msgs/msg/CompressedImage` | Live binocular JPEG frames (off by default) |
| `` `<ns>`/diagnostics `` | `diagnostic_msgs/msg/DiagnosticArray` | `beni_chassis` summary: link, mode, safety lock, TX tier, RTT, odom & HMS |
| `` `<ns>`/led/pixels `` | `std_msgs/msg/UInt32MultiArray` | 14 RGBW eye LED values (`0xWWRRGGBB`) |
| `` `<ns>`/posture `` | `std_msgs/msg/String` | JSON: posture tag, height level, safety lock, mode & `mission_id`/`sub_mode` |
| `` `<ns>`/tracking/targets `` | `std_msgs/msg/String` | JSON: onboard visual target tracking boxes & IDs |
| `` `<ns>`/voice/transcript `` | `std_msgs/msg/String` | JSON: incremental deduplicated voice transcript entries |
| `` `<ns>`/status `` | `std_msgs/msg/String` | JSON: composite battery, link, obstacle, posture, LED, voice, odom & video summary |

### Subscribed Topics (ROS 2 → Beni, 19 Topics)

| Topic | ROS 2 Message Type | Target Endpoint & Semantics |
| --- | --- | --- |
| `` `<ns>`/cmd_vel `` | `geometry_msgs/msg/Twist` | `/api/joystick`: linear.x & angular.z scaled by max velocity into `[-1, 1]` |
| `` `<ns>`/cmd_gimbal `` | `geometry_msgs/msg/Vector3` | `/api/joystick`: `x` = yaw, `y` = pitch |
| `` `<ns>`/cmd_posture `` | `std_msgs/msg/String` | `/api/stand`: `stand` / `crouch` / `stowed` or JSON payload |
| `` `<ns>`/cmd_height `` | `std_msgs/msg/Float32` | `/api/joystick`: height (`0..31` raw or `0..1` normalized) |
| `` `<ns>`/cmd_jump `` | `std_msgs/msg/Bool` | `/api/jump`: `true` triggers jump (subject to safety lock) |
| `` `<ns>`/cmd_mode `` | `std_msgs/msg/String` | `/api/mode`: `manual` / `spotlight` / `follow` / `dock` |
| `` `<ns>`/cmd_tracking `` | `std_msgs/msg/Int32` | `/api/tracking`: non-negative locks target ID; `-1` or `255` stops |
| `` `<ns>`/cmd_camera `` | `std_msgs/msg/String` | `/api/preview` or `/api/camera/control`: `preview_on` / `stereo` / `off` / `photo` |
| `` `<ns>`/say `` | `std_msgs/msg/String` | `/api/voice/say`: synthesize & speak text via `AudioEngine` |
| `` `<ns>`/voice/cancel `` | `std_msgs/msg/Bool` | `/api/voice/cancel`: `true` interrupts active speech immediately |
| `` `<ns>`/voice/utterance `` | `std_msgs/msg/String` | `/api/voice/utterance`: inject semantic utterance into voice/agent loop |
| `` `<ns>`/sfx `` | `std_msgs/msg/Int32` | `/api/sfx`: play built-in robot sound effect ID (`0`, `1`) |
| `` `<ns>`/led_preset `` | `std_msgs/msg/String` | `/api/led/preset`: apply named eye LED preset |
| `` `<ns>`/led_pixels `` | `std_msgs/msg/UInt32MultiArray` | `/api/led/pixels`: write raw 14-pixel RGBW array |
| `` `<ns>`/gesture `` | `std_msgs/msg/String` | `/api/gesture`: run companion gesture (`nod`, `shake_head`, `tilt_curious`, etc.) |
| `` `<ns>`/estop `` | `std_msgs/msg/Bool` | `/api/estop`: **only `true` triggers E-stop; `false` is ignored** |
| `` `<ns>`/safety_lock `` | `std_msgs/msg/Bool` | `/api/safety/unlock`: toggle single safety lock (`companion_mode`) |
| `` `<ns>`/odom/external_pose `` | `geometry_msgs/msg/PoseStamped` | `/api/odom/external_pose`: fuse external SLAM/MoCap pose into ESKF |
| `` `<ns>`/odom/reset `` | `std_msgs/msg/Bool` | `/api/odom/reset`: `true` resets odometry origin & path history |

## Configuration, REST API & Source Locations {#parameters-and-code}

### Persisted Configuration (`secrets/ros2_config.json`)

| Key | Default | Valid Range | Purpose |
| --- | --- | --- | --- |
| `auto_start` | `false` | `bool` | Auto-start embedded ROS 2 bridge when `beni-daemon` boots |
| `domain_id` | `0` (or `ROS_DOMAIN_ID`) | `0..=232` | DDS domain ID (`--ros2-domain-id` overrides in memory only) |
| `namespace` | `"/beni"` | `[A-Za-z0-9_/]` | Prefix for all robot topics except `/tf` |
| `node_name` | `"beni_ros2_bridge"` | `[A-Za-z0-9_]+` | Node name announced in the ROS 2 graph |
| `max_linear_vel_ms` | `0.8` | `0.1..=3.0` m/s | Full-stick linear velocity scale for `cmd_vel.linear.x` |
| `max_angular_vel_rads` | `1.5` | `0.2..=6.0` rad/s | Full-stick angular velocity scale for `cmd_vel.angular.z` |
| `publish_camera` | `true` | `bool` | Forward main camera `CompressedImage` |
| `publish_stereo_camera` | `false` | `bool` | Forward stereo `CompressedImage` |
| `camera_max_fps` | `10.0` | `0.5..=30.0` FPS | Max camera image publishing rate |

### Management REST Endpoints & Source Files

- `GET /api/ros2/status`, `POST /api/ros2/config` (`debug`), `POST /api/ros2/start` (`debug`), `POST /api/ros2/stop` (`debug`).
- Core implementation: `crates/beni-ros2-bridge/src/{msgs,bridge,main}.rs`, `crates/beni-daemon/src/{ros2,http_api,main}.rs`, `crates/beni-daemon/tests/ros2_e2e.rs`, `apps/dashboard/src/components/{SettingsModal,TelemetryHmsTab}.tsx`, and `scripts/ros2/{cyclonedds_local,fastdds_udp}.xml`.

## Verification Results {#verification}

![Live ROS 2 DDS Bridge Monitor running against real MONDO Beni hardware](/shots/ros2-dds-monitor.png)

All results below were measured on macOS arm64 (`Rust workspace` + Miniforge `~/miniforge3/envs/ros2` ROS 2 Humble `ros-humble-ros-base 0.10.0` + physical MONDO Beni over LAN):

### 1. Automated Build & Regression Suite

| Layer | Command | Result |
| --- | --- | --- |
| Rust workspace build | `TMPDIR=/tmp cargo build --workspace` | 0 warnings, 0 errors |
| Daemon unit + E2E tests | `TMPDIR=/tmp cargo test -p beni-daemon` | Unit tests + `daemon_e2e` + `ros2_e2e` (2.53 s) passing |
| Dashboard typecheck & build | `cd apps/dashboard && npm run typecheck && npm run build` | 0 TS errors, `< 1 s` bundle |
| ClawSpine plugin tests | `cd packages/clawspine-beni && npm run build && npm test` | 5/5 passing |
| Cross-language stack E2E | `node scripts/verify_e2e_stack.mjs` | All 7 stages green (including DSH `0.2.2-rc.5` UDS) |

### 2. Real ROS 2 Humble Bidirectional Interop (Isolated Domain 77 + M2 Mock)

- **Distro Alignment**: Daemon confirmed `ROS_DISTRO='humble' matches the ros2-client build.` (16-byte GID alignment).
- **Config Isolation**: `--ros2-domain-id 77` left persisted `domain_id: 0` in `secrets/ros2_config.json` untouched.
- **CycloneDDS (`rmw_cyclonedds_cpp` + `lo0`)**:
  - **Uplink**: Decoded **14/14** non-camera telemetry topics in **0.72 s** (`SOC=86%`, `joints=7`, `tf=3 frames`, `diag=READY · TX GREEN`).
  - **Downlink**: Matched **14/14** command topics with **13/13** verified end-to-end executions (`cmd_posture`, `cmd_height`, `cmd_gimbal`, `cmd_vel`, `cmd_mode`, `cmd_tracking`, `sfx`, `led_preset`, `led_pixels`, `gesture`, `say`, `odom/external_pose`, `odom/reset`).
  - **Bidirectional Peer Discovery**: ROS 2 discovered `('beni_ros2_bridge', '/beni')` while `/api/ros2/status` reported `['/humble_cyclone_verifier']`.

### 3. Real-Hardware Read-Only Interop (Domain 0)

With real MONDO Beni online (RTT `10 ms`, battery `100%`), `ros2cli` discovered `/beni/beni_ros2_bridge` and **38 topics**, decoding live `/beni/status`, `/beni/battery_state` (`percentage: 1.0`), and `/beni/diagnostics` (`READY · TX GREEN`, `rtt_ms: 10`).

### 4. CycloneDDS vs. FastDDS on macOS

| RMW Implementation | Configuration | Peer Discovery | Full 14+ Topic Interop | Recommendation |
| --- | --- | --- | --- | --- |
| `rmw_cyclonedds_cpp` | Inline XML bound to `lo0` (or `en0` LAN) | Clean bidirectional discovery | **0.72 s** full 14/14 telemetry + 14/14 control | **Recommended on macOS & LAN** |
| `rmw_fastrtps_cpp` | Default (POSIX SHM + multi-NIC) | Unstable | Frequent 0-packet drops on multi-sub | Not recommended on macOS |
| `rmw_fastrtps_cpp` | `fastdds_udp.xml` (UDPv4 only) | See audit note below | Works for small topic subsets (0.80–1.94 s) | Fallback only |

## Known Limitations & Audit Notes {#limitations}

### Pending Field Acceptance

1. **Real-Robot Motion & Speech Downlink**: Verified in M2 simulation and Rust/Humble bidirectional tests; live open-floor physical response and unlocked jumping await human field acceptance.
2. **Camera `CompressedImage` Visualization**: Forwarding logic is live (confirmed `~9 Hz` JPEG TX in Dashboard monitor); continuous decoding inside `rviz2` / `rqt_image_view` awaits manual check.
3. **Cross-Host Ubuntu LAN Interop**: Full tests ran on macOS loopback and real-robot Wi-Fi LAN; standalone Ubuntu-to-macOS LAN testing remains open.

### Integration Findings Resolved

1. **Humble vs. Jazzy GID Width**: Switched `ros2-client 0.12` from default `jazzy` (24-byte GID) to `humble` (16-byte GID) in `Cargo.toml`, keeping optional `jazzy` feature in `crates/beni-ros2-bridge/Cargo.toml`.
2. **`Node` Lifetime Retention**: `RunningRos2Bridge` retains `_node: ros2_client::Node` ahead of `_context` so `ros_discovery_info` stays alive for the bridge's full lifetime.
3. **FastDDS Large Discovery Packets on macOS**: Announcing all 36 endpoints produces an ~8.8 KB `ros_discovery_info` packet handled effortlessly by CycloneDDS over `lo0` (MTU 16384), whereas macOS FastDDS suffers fragmentation/SHM drops—hence CycloneDDS is recommended across docs and Dashboard.
4. **CLI Domain Override Isolation**: `--ros2-domain-id` updates memory-only via `Ros2Manager::set_runtime_domain_id()` without overwriting `secrets/ros2_config.json`.

---

For step-by-step terminal commands, see [ROS 2 Integration & Usage Guide](../guide/ros2.md#steps).
