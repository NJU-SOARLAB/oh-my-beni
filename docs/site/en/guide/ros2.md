---
translationKey: guide/ros2
sourceRevision: 1
---

# ROS 2 Integration & Usage Guide

This guide is for robotics developers connecting standard ROS 2 tooling (`ros2cli`, `rclpy`, `rclcpp`, `rviz2`, Nav2) to **Mondo Beni**. It covers **all 3 bridge launch modes**, **macOS `conda activate ros2` and cross-host Linux/Ubuntu discovery**, **the live Dashboard DDS monitor**, and **ready-to-run telemetry and control examples**. Current status: **the pure-Rust built-in DDS bridge and 36 standard topics are implemented and verified bidirectionally against ROS 2 Humble (full M2 mock bidirectional + real-robot read-only); real-robot physical motion commands and live camera viewing in `rviz2` await human field acceptance**.

## What You Will Learn

- Choose and start the right OhMyBeni ROS 2 bridge mode (Dashboard-managed, daemon auto-start, or standalone process) without contending for Beni's single SDK slot.
- Configure `RMW_IMPLEMENTATION` and DDS network interfaces cleanly on macOS (`conda activate ros2` ROS 2 Humble) or LAN Linux/Ubuntu hosts for reliable node and topic discovery.
- Inspect real-time topic rates, peer nodes, and command execution logs in **Dashboard → Settings → ROS 2 Bridge** and **Telemetry & Health → ROS 2 DDS Bridge Live Monitor**.
- Subscribe to sensors/odometry and safely send posture, LED, TTS speech, gimbal, and chassis velocity commands via `ros2 topic` and `rclpy`.

## Before You Start {#prerequisites}

1. **A Running `beni-daemon`**:
   - Mondo Beni firmware accepts only **1** SDK client at a time, so the ROS 2 bridge always attaches to `beni-daemon` (`http://127.0.0.1:8765` by default) over local WebSocket/REST and **never** dials TCP/UDP 1024 directly.
   - If you have not paired a physical robot yet, follow the [Day-1 Hardware Bring-Up Runbook](quickstart.md#steps) or practice offline with `--mock`.
2. **A Local or LAN ROS 2 Environment**:
   - **Linux / Ubuntu**: `source /opt/ros/humble/setup.bash` (ROS 2 Humble LTS matches the default Rust build; for Iron / Jazzy / Kilted, build with `--features beni-ros2-bridge/jazzy`).
   - **macOS arm64 (Conda / RoboStack)**: Verified with Miniforge `ros2` (`ros-humble-ros-base 0.10.0`, `python 3.11.18`, `rclpy`, `ros2cli`, `colcon`, `rmw_cyclonedds_cpp 1.3.4`, `rmw_fastrtps_cpp 6.2.7`). To create the same environment on a fresh Mac:

```bash
conda create -n ros2 -c robostack-staging -c conda-forge \
  python=3.11 ros-humble-ros-base ros-humble-rmw-cyclonedds-cpp \
  ros-humble-rmw-fastrtps-cpp colcon-common-extensions
```

3. **Safety Prerequisites**:
   - Before issuing any chassis motion (`cmd_vel`, `cmd_posture`, `cmd_jump`), place Beni on an open floor with the physical radio controller in hand. The default single safety lock (`safety_lock=true`) restricts jumping and sprints above `1.0 m/s`.

## Connection Modes & Entry Points {#connection-modes}

All three launch modes share the same pure-Rust RTPS/DDS stack (`ros2-client` + `rustdds`), differing only in process ownership and network topology:

```mermaid
flowchart LR
    Beni["Mondo Beni Hardware or M2 Mock"] <-->|"Single SDK Slot (TLS+Zenoh+WebRTC)"| Daemon["beni-daemon (HTTP/WS :8765)"]
    subgraph Embedded["Mode A / B: Embedded Managed Bridge (Recommended)"]
        Daemon <-->|"localhost WS + REST"| Mgr["Ros2Manager + beni-ros2-bridge"]
    end
    subgraph Standalone["Mode C: Standalone CLI Bridge"]
        Daemon <-->|"HTTP/WS (Cross-Host Capable)"| Bin["beni-ros2-bridge CLI"]
    end
    Mgr <-->|"RTPS/DDS (UDPv4, ROS_DOMAIN_ID)"| Mac["macOS: conda activate ros2 (lo0)"]
    Mgr <-->|"RTPS/DDS (UDPv4, LAN en0)"| Linux["LAN Ubuntu/Linux ROS 2 / rviz2"]
    Bin <-->|"RTPS/DDS"| Linux
```

| Mode | Best For | Launch Entry | Config Persistence |
| --- | --- | --- | --- |
| **Mode A: Dashboard Managed (Recommended)** | Day-to-day tuning, live domain/namespace edits, start/stop toggle | Open `http://127.0.0.1:8765` → **Settings → ROS 2 Bridge** or **Telemetry & Health** | Persisted in `secrets/ros2_config.json` |
| **Mode B: Daemon CLI Auto-Start** | Boot-time bridge launch or isolated test domains | `beni-daemon daemon --ros2 [--ros2-domain-id 77]` | `--ros2-domain-id` overrides in memory only |
| **Mode C: Standalone Binary** | Separate DDS process or remote host proxy | `./target/debug/beni-ros2-bridge --daemon-url http://127.0.0.1:8765` | Controlled via CLI flags / env vars |

## Step-by-Step Guide {#steps}

### Step 1: Start and Verify the ROS 2 Bridge

#### Mode A: Configure & Start from the Dashboard

1. Confirm the top-bar principal is set to **`debug`** (`guardian` and `child-surface` are read-only for bridge lifecycle).
2. Click the top-bar **`ROS2`** badge or open **Settings → ROS 2 Bridge**:
   - Check `ROS_DOMAIN_ID` (default `0`, valid `0..=232`), topic namespace (default `/beni`), and node name (default `beni_ros2_bridge`).
   - Optionally enable "Auto-start ROS 2 bridge on daemon boot", main/stereo `CompressedImage` publishing and max FPS (default `10 FPS`), and `cmd_vel` max linear/angular scaling (default `0.8 m/s`, `1.5 rad/s`).
   - Click **Start ROS 2 Bridge** (or **Apply & Restart** when changing live settings).
3. **Expected result**: The top-bar badge turns green (`ROS2 D0`); scrolling to the bottom of **Telemetry & Health** displays **ROS 2 DDS Bridge Live Monitor** with `DDS Running · WS Connected` and steadily incrementing TX counters.

![Live ROS 2 DDS Bridge Monitor inside the OhMyBeni Dashboard Telemetry tab](/shots/ros2-dds-monitor.png)

#### Mode B: Launch with `--ros2` from CLI

```bash
# Connect to real hardware with managed DSH and embedded ROS 2 bridge
./target/debug/beni-daemon daemon \
  --credentials secrets/beni_pairing.json \
  --host 127.0.0.1 --port 8765 --dsh --ros2

# Or run hardware-free M2 mock on an isolated domain (never overwrites secrets/ros2_config.json)
./target/debug/beni-daemon daemon --mock --port 18765 --ros2 --ros2-domain-id 77
```

**Expected result**: `curl -s http://127.0.0.1:8765/api/ros2/status` reports `"state": "running"` and `monitor.ws_connected: true`.

#### Mode C: Run Standalone `beni-ros2-bridge`

```bash
ROS_DOMAIN_ID=0 ./target/debug/beni-ros2-bridge \
  --daemon-url http://127.0.0.1:8765 \
  --namespace /beni \
  --node-name beni_ros2_bridge
```

You can also run the built-in shortcut `make run-ros2-bridge`.

### Step 2: Connect from a ROS 2 Terminal and Verify Discovery

#### Scenario 1: Local macOS (`conda activate ros2`)

Because macOS hosts often carry active VPN TUN (`198.19.0.1`) or Tailscale (`100.x.x.x`) interfaces and FastDDS defaults to private POSIX shared memory (SHM), **we strongly recommend CycloneDDS with an inline `CYCLONEDDS_URI` pinned to `lo0`** (works from any directory):

```bash
conda activate ros2
export RMW_IMPLEMENTATION=rmw_cyclonedds_cpp
export CYCLONEDDS_URI='<CycloneDDS><Domain><General><Interfaces><NetworkInterface name="lo0"/></Interfaces></General></Domain></CycloneDDS>'
export ROS_DOMAIN_ID=0

ros2 node list --no-daemon
ros2 topic list -t --no-daemon
ros2 topic info -v --no-daemon /beni/odom
```

**Expected result**:
- `ros2 node list --no-daemon` lists `/beni/beni_ros2_bridge`.
- `ros2 topic list -t --no-daemon` lists ~36–38 topics (`/tf`, `/rosout`, `parameter_events`, and `/beni/*`).
- `ros2 topic info -v --no-daemon /beni/odom` shows `Node name: beni_ros2_bridge`, `Node namespace: /beni`, `Reliability: RELIABLE`, `Durability: VOLATILE`.
- The Dashboard monitor automatically lists your terminal or Python node under **Discovered External ROS 2 Nodes**.

> Inside the repo root, you may also point to the bundled config file: `export CYCLONEDDS_URI="file://$PWD/scripts/ros2/cyclonedds_local.xml"`.

#### Scenario 2: Cross-Host LAN (Linux / Ubuntu to macOS Host)

1. Verify both machines share a LAN subnet, allow DDS UDP ports (`7400–7500` for Domain 0), and use matching `ROS_DOMAIN_ID`.
2. On Linux/Ubuntu, install and prefer `rmw_cyclonedds_cpp` (`sudo apt install ros-humble-rmw-cyclonedds-cpp`) pinned to the physical LAN NIC (`eth0` / `wlan0`, or `en0` on macOS):

```bash
source /opt/ros/humble/setup.bash
export RMW_IMPLEMENTATION=rmw_cyclonedds_cpp
export CYCLONEDDS_URI='<CycloneDDS><Domain><General><Interfaces><NetworkInterface name="wlan0"/></Interfaces></General></Domain></CycloneDDS>'
export ROS_DOMAIN_ID=0

ros2 node list --no-daemon
ros2 topic echo --once --no-daemon /beni/status
```

3. If FastDDS (`rmw_fastrtps_cpp`) is required on Linux, load `scripts/ros2/fastdds_udp.xml` to disable POSIX SHM and enforce standard UDPv4 (`export FASTRTPS_DEFAULT_PROFILES_FILE=/path/to/fastdds_udp.xml`).

### Step 3: Read Telemetry and Send Control Commands

#### 1. Subscribe to Status, Battery, Diagnostics, and Odometry

```bash
# Composite JSON status summary
ros2 topic echo --once --no-daemon /beni/status

# Battery state (percentage in 0.0..1.0) and diagnostics
ros2 topic echo --once --no-daemon /beni/battery_state
ros2 topic echo --once --no-daemon /beni/diagnostics

# 7-axis joint states and 15-state ESKF odometry
ros2 topic echo --once --no-daemon /beni/joint_states
ros2 topic echo --once --no-daemon /beni/odom
```

#### 2. Non-Motion Safe Commands (LEDs, SFX, TTS Speech, Gestures)

```bash
# Switch LED eye preset (idle_breath / listening_cyan / thinking_amber / rainbow)
ros2 topic pub --once /beni/led_preset std_msgs/msg/String "{data: 'listening_cyan'}"

# Play built-in sound effect (0=bark, 1=happy chime)
ros2 topic pub --once /beni/sfx std_msgs/msg/Int32 "{data: 1}"

# Speak through Beni's speaker via beni-daemon AudioEngine & TTS
ros2 topic pub --once /beni/say std_msgs/msg/String "{data: 'Hello from ROS 2'}"

# Trigger companion gesture (nod / shake_head / tilt_curious / happy_wiggle / crouch_shy)
ros2 topic pub --once /beni/gesture std_msgs/msg/String "{data: 'nod'}"
```

#### 3. Posture, Gimbal, Chassis Velocity & E-Stop

```bash
# Posture (stand / crouch / stowed) and height (0..31 raw or 0..1 normalized)
ros2 topic pub --once /beni/cmd_posture std_msgs/msg/String "{data: 'stand'}"
ros2 topic pub --once /beni/cmd_height std_msgs/msg/Float32 "{data: 15.0}"

# Gimbal orientation (x=yaw, y=pitch, normalized -1..1)
ros2 topic pub --once /beni/cmd_gimbal geometry_msgs/msg/Vector3 "{x: 0.25, y: 0.1, z: 0.0}"

# Stream slow forward velocity at 10 Hz (stand first; send zero to stop)
ros2 topic pub -r 10 /beni/cmd_vel geometry_msgs/msg/Twist "{linear: {x: 0.15}, angular: {z: 0.0}}"

# Emergency stop (only true acts; false can NEVER bypass guardian resume)
ros2 topic pub --once /beni/estop std_msgs/msg/Bool "{data: true}"
```

#### 4. Minimal Python (`rclpy`) Subscriber & Publisher

```python
import rclpy
from rclpy.qos import DurabilityPolicy, HistoryPolicy, QoSProfile, ReliabilityPolicy
from sensor_msgs.msg import BatteryState
from std_msgs.msg import String

rclpy.init()
node = rclpy.create_node("beni_quick_demo")
qos = QoSProfile(
    reliability=ReliabilityPolicy.RELIABLE,
    durability=DurabilityPolicy.VOLATILE,
    history=HistoryPolicy.KEEP_LAST,
    depth=10,
)

def on_battery(msg: BatteryState) -> None:
    node.get_logger().info(f"Beni SOC: {msg.percentage * 100:.0f}%")

node.create_subscription(BatteryState, "/beni/battery_state", on_battery, qos)
pub_led = node.create_publisher(String, "/beni/led_preset", qos)
rclpy.spin_once(node, timeout_sec=1.0)
pub_led.publish(String(data="rainbow"))
rclpy.spin_once(node, timeout_sec=0.5)
node.destroy_node()
rclpy.shutdown()
```

**Expected result**: The terminal prints `Beni SOC: ...%`, `/beni_quick_demo` appears in the Dashboard's discovered peers list, and `/beni/led_preset` logs a green success entry under recent received commands.

## Tuning & Trade-Offs {#tuning}

- **Prefer `--no-daemon`**: `ros2cli`'s background Python `ros2-daemon` caches stale `ROS_DOMAIN_ID` and `RMW_IMPLEMENTATION` values. Pass `--no-daemon` or run `ros2 daemon stop` whenever switching domains or RMWs.
- **Camera Bandwidth Control**: Main `CompressedImage` publishing defaults to on (`10 FPS` cap), stereo off. Disable image forwarding in Settings for motion-only experiments to minimize LAN DDS bandwidth; when enabled, camera preview must also be active (`preview_on` via `/beni/cmd_camera` or the cockpit) for frames to flow.
- **Velocity Scaling & Safety Lock**: `/beni/cmd_vel` maps `linear.x` linearly against `max_linear_vel_ms` (default `0.8 m/s`) into `[-1, 1]`, always governed by `beni-daemon`'s safety lock and 500 ms deadman centering.

## Troubleshooting {#troubleshooting}

| Symptom | Likely Cause | Resolution |
| --- | --- | --- |
| `can't open configuration file file://<repo>/scripts/ros2/cyclonedds_local.xml` | Ran `$PWD`-relative `CYCLONEDDS_URI` outside the repository root | Use the inline XML `CYCLONEDDS_URI` shown above or pass an absolute path |
| `conda activate ros2` fails with `CONDA_BUILD: parameter not set` | Shell script has `set -u` active during RoboStack activation | Disable nounset (`set +u` or `set -eo pipefail`) before activating |
| `ros2 topic list` misses `/beni/*` or `echo` hangs | macOS virtual NIC interference, FastDDS SHM, or mismatched `ROS_DOMAIN_ID` | Verify Dashboard `ROS2 D<id>` matches `ROS_DOMAIN_ID`; use CycloneDDS + `lo0` (or `en0` across LAN) with `--no-daemon` |
| `ros2 node list` omits `/beni/beni_ros2_bridge` with `ROS_DISTRO` warning | Rust built with `jazzy` (24-byte GID) talking to Humble (16-byte GID) or vice versa | Use default build for Humble; compile with `--features beni-ros2-bridge/jazzy` for Iron/Jazzy/Kilted |
| Publishing `/beni/estop` `false` leaves robot `PAUSED` | Intentional asymmetric safety gate: ROS 2 topics can never clear an E-stop | Switch Dashboard to `guardian` or `debug` role and click Resume |
| `camera/main/image_raw/compressed` count stays `0` | Robot main camera preview is off or disabled in ROS 2 settings | Enable main `CompressedImage` in Settings and trigger `preview_on` via `/beni/cmd_camera` or the cockpit |

## Architecture & Related Guides

- End-to-end DDS architecture, full 36-topic matrix, TF hierarchy, and benchmark data: [ROS 2 DDS Bridge Architecture & Verification](../reference/ros2-bridge.md#overview).
- 15-state ESKF wheel-legged odometry and `/beni/odom/external_pose` fusion: [Wheel-Legged Odometry & Pluggable Localization](../reference/odometry.md#overview).
- Single-client daemon authority and safety envelope: [System Architecture & Design](../reference/architecture.md#overview).
