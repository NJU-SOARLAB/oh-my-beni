---
translationKey: guide/ros2
sourceRevision: 1
---

# ROS 2 接入与使用指南

本手册面向希望用标准 ROS 2 工具链（`ros2cli`、`rclpy`、`rclcpp`、`rviz2`、Nav2 等）连接并控制 MONDO Beni 的研发人员，完整覆盖 **3 种桥接启动方式**、**macOS `conda activate ros2` 与跨机 Linux/Ubuntu 连接方式**、**Dashboard 实时监控入口** 以及 **常用遥测订阅与指令下发示例**。当前状态：**纯 Rust 内置 DDS 桥接与 36 路标准话题已联调可用，已在 ROS 2 Humble 实测完成 Mock 全量双向验证与真机只读遥测验证；真机物理运动下行控制与相机图像流在 `rviz2` 中的现场验收待人工确认**。

## 你将学会

- 根据单机开发、开机自启或独立进程解耦三种场景，正确选择并启动 OhMyBeni ROS 2 桥接而不抢占机器人的唯一 SDK 槽位。
- 在 macOS（通过 `conda activate ros2` 的 ROS 2 Humble）或局域网 Linux/Ubuntu 主机上，正确配置 `RMW_IMPLEMENTATION` 与 DDS 网卡并完成节点与话题互发现。
- 通过 Dashboard「设置 → ROS 2 桥接」与「遥测与健康 → ROS 2 DDS 桥接实时监控」查看实时收发频率、对端节点与指令执行日志。
- 使用 `ros2 topic echo`、`ros2 topic pub` 与 `rclpy` 订阅传感器/里程计并安全发送姿态、灯效、语音、云台与底盘指令。

## 开始之前 {#prerequisites}

1. **已运行 `beni-daemon`**：
   - MONDO Beni 固件同一时刻只接受 **1 个** SDK 客户端，因此 ROS 2 桥接始终通过本地 WebSocket/REST 挂载在 `beni-daemon`（默认 `http://127.0.0.1:8765`）之上，**不会**直连机器人的 TCP/UDP 1024。
   - 若尚未完成真机首次配对或想先无硬件演练，可参考 [Day-1 真机 Bring-up 手册](quickstart.md#steps) 或使用 `--mock` 启动线级仿真机器人。
2. **本机或局域网已有 ROS 2 环境**：
   - **Linux / Ubuntu**：直接 `source /opt/ros/humble/setup.bash`（ROS 2 Humble LTS 对应桥接默认构建；若目标为 Iron / Jazzy / Kilted，编译 Rust 时需开启 `--features beni-ros2-bridge/jazzy`）。
   - **macOS arm64（Conda / RoboStack）**：本机已完成 Miniforge `ros2` 环境安装（`ros-humble-ros-base 0.10.0`、`python 3.11.18`、`rclpy`、`ros2cli`、`colcon`、`rmw_cyclonedds_cpp 1.3.4`、`rmw_fastrtps_cpp 6.2.7`）。如需在新 macOS 机器重建同名环境，执行：

```bash
conda create -n ros2 -c robostack-staging -c conda-forge \
  python=3.11 ros-humble-ros-base ros-humble-rmw-cyclonedds-cpp \
  ros-humble-rmw-fastrtps-cpp colcon-common-extensions
```

3. **安全前提**：
   - 执行任何底盘运动（`cmd_vel`、`cmd_posture`、`cmd_jump`）前，请确保机器人位于空旷地面且物理遥控器在手；默认开启的唯一安全锁（`safety_lock=true`）仅限制跳跃与超过 `1.0 m/s` 的冲刺。

## 连接方式与入口速览 {#connection-modes}

OhMyBeni 提供三种 ROS 2 桥接启动与接入方式，均接入同一套纯 Rust RTPS/DDS 协议栈，区别仅在于进程归属与网络拓扑：

```mermaid
flowchart LR
    Beni["MONDO Beni 真机或 M2 Mock"] <-->|"唯一 SDK 槽位 (TLS+Zenoh+WebRTC)"| Daemon["beni-daemon (HTTP/WS :8765)"]
    subgraph Embedded["方式 A / B: 内置托管桥接 (推荐)"]
        Daemon <-->|"localhost WS + REST"| Mgr["Ros2Manager + beni-ros2-bridge"]
    end
    subgraph Standalone["方式 C: 独立进程桥接"]
        Daemon <-->|"HTTP/WS (支持跨主机)"| Bin["beni-ros2-bridge CLI"]
    end
    Mgr <-->|"RTPS/DDS (UDPv4, ROS_DOMAIN_ID)"| Mac["macOS: conda activate ros2 (lo0)"]
    Mgr <-->|"RTPS/DDS (UDPv4, 局域网 en0)"| Linux["局域网 Ubuntu/Linux ROS 2 / rviz2"]
    Bin <-->|"RTPS/DDS"| Linux
```

| 方式 | 适用场景 | 启动入口 | 配置持久化 |
| --- | --- | --- | --- |
| **方式 A：Dashboard 一键托管（推荐）** | 日常调参、动态改域/命名空间、随时启停 | 浏览器打开 `http://127.0.0.1:8765` →「设置 → ROS 2 桥接」或「遥测与健康」 | 写入 `secrets/ros2_config.json` |
| **方式 B：守护进程参数自启** | 随 `beni-daemon` 启动即在线，或测试隔离域 | `beni-daemon daemon --ros2 [--ros2-domain-id 77]` | `--ros2-domain-id` 仅内存生效，不覆写磁盘 |
| **方式 C：独立二进制桥接** | 将 DDS 节点放在独立进程或远程代理主机 | `./target/debug/beni-ros2-bridge --daemon-url http://127.0.0.1:8765` | 由 CLI 参数 / 环境变量控制 |

## 分步操作 {#steps}

### 第一步：启动并确认 ROS 2 桥接在线

#### 方式 A：通过 Dashboard 配置与启动

1. 确保顶部角色处于 **「调试 (debug)」**（`guardian` 与 `child-surface` 角色只读查看，不可启停桥接）。
2. 点击顶部状态栏的 **`ROS2`** 徽章或进入 **「设置 → ROS 2 桥接」**：
   - 核对 `ROS_DOMAIN_ID`（默认 `0`，允许 `0..=232`）、话题命名空间（默认 `/beni`）、节点名称（默认 `beni_ros2_bridge`）。
   - 按需开启「守护进程启动时自动开启 ROS 2 桥接」、主摄/双目 `CompressedImage` 图像流与上限帧率（默认 `10 FPS`），以及 `cmd_vel` 最大线/角速度映射（默认 `0.8 m/s`、`1.5 rad/s`）。
   - 点击 **「一键启动 ROS 2 桥接」**（运行中修改参数后点击 **「应用并重启桥接」**）。
3. **预期结果**：顶部状态栏徽章变为绿点 `ROS2 D0`；切到 **「遥测与健康」** 底部可见 **「ROS 2 DDS 桥接实时监控」** 显示 `DDS 运行中 · WS 已连通`，`累计发布消息 (TX)` 持续增长。

![Dashboard 遥测与健康页内的 ROS 2 DDS 桥接实时监控面板（真机实时运行截图）](/shots/ros2-dds-monitor.png)

#### 方式 B：命令行直接带 `--ros2` 启动

```bash
# 连接真机并同时拉起 DSH 与内置 ROS 2 桥接（Domain ID 默认读取 secrets/ros2_config.json）
./target/debug/beni-daemon daemon \
  --credentials secrets/beni_pairing.json \
  --host 127.0.0.1 --port 8765 --dsh --ros2

# 或使用无硬件 Mock + 隔离测试域（不会改写 secrets/ros2_config.json）
./target/debug/beni-daemon daemon --mock --port 18765 --ros2 --ros2-domain-id 77
```

**预期结果**：访问 `curl -s http://127.0.0.1:8765/api/ros2/status` 返回 `"state": "running"` 且 `monitor.ws_connected` 为 `true`。

#### 方式 C：独立运行 `beni-ros2-bridge`

```bash
ROS_DOMAIN_ID=0 ./target/debug/beni-ros2-bridge \
  --daemon-url http://127.0.0.1:8765 \
  --namespace /beni \
  --node-name beni_ros2_bridge
```

也可直接运行仓库预设目标 `make run-ros2-bridge`。

### 第二步：在 ROS 2 终端接入并验证互发现

#### 场景 1：macOS 本机（`conda activate ros2`）

由于 macOS 常同时挂载代理 TUN（如 `198.19.0.1`）或 Tailscale（`100.x.x.x`）虚拟网卡，且 FastDDS 在 macOS 默认启用私有 POSIX 共享内存（SHM）传输，**macOS 本机强烈建议使用 CycloneDDS 并通过内联 `CYCLONEDDS_URI` 绑定 `lo0`**（在任意目录均可直接执行，不依赖当前工作路径）：

```bash
conda activate ros2
export RMW_IMPLEMENTATION=rmw_cyclonedds_cpp
export CYCLONEDDS_URI='<CycloneDDS><Domain><General><Interfaces><NetworkInterface name="lo0"/></Interfaces></General></Domain></CycloneDDS>'
export ROS_DOMAIN_ID=0

ros2 node list --no-daemon
ros2 topic list -t --no-daemon
ros2 topic info -v --no-daemon /beni/odom
```

**预期结果**：
- `ros2 node list --no-daemon` 输出 `/beni/beni_ros2_bridge`。
- `ros2 topic list -t --no-daemon` 列出约 36–38 个话题（含 `/tf`、`/rosout`、`parameter_events` 及 `/beni/*`）。
- `ros2 topic info -v --no-daemon /beni/odom` 显示 `Node name: beni_ros2_bridge`、`Node namespace: /beni`、`Reliability: RELIABLE`、`Durability: VOLATILE`。
- 同时在 Dashboard「遥测与健康 → ROS 2 DDS 桥接实时监控」中，`已发现外部 ROS 2 节点` 会自动出现当前终端或 Python 节点名称。

> 如果你在仓库根目录运行，也可改用仓库内置配置文件：`export CYCLONEDDS_URI="file://$PWD/scripts/ros2/cyclonedds_local.xml"`。

#### 场景 2：跨机局域网（Linux / Ubuntu ROS 2 主机接入 macOS 宿主）

1. 确保两台机器在同一局域网子网、放行 DDS UDP 端口（Domain 0 为 `7400–7500` 区间），且 `ROS_DOMAIN_ID` 一致。
2. 在 Linux/Ubuntu 侧安装并优先切换 `rmw_cyclonedds_cpp`（`sudo apt install ros-humble-rmw-cyclonedds-cpp`），绑定物理局域网网卡（如 `eth0` / `wlan0` / macOS 侧 `en0`）：

```bash
source /opt/ros/humble/setup.bash
export RMW_IMPLEMENTATION=rmw_cyclonedds_cpp
export CYCLONEDDS_URI='<CycloneDDS><Domain><General><Interfaces><NetworkInterface name="wlan0"/></Interfaces></General></Domain></CycloneDDS>'
export ROS_DOMAIN_ID=0

ros2 node list --no-daemon
ros2 topic echo --once --no-daemon /beni/status
```

3. 若 Linux 侧必须使用 FastDDS（`rmw_fastrtps_cpp`），请使用仓库提供的 `scripts/ros2/fastdds_udp.xml` 禁用 POSIX SHM 仅保留标准 UDPv4（`export FASTRTPS_DEFAULT_PROFILES_FILE=/path/to/fastdds_udp.xml`）。

### 第三步：实时读取遥测与发送控制指令

#### 1. 订阅核心状态、电池、诊断与里程计

```bash
# 查看综合状态摘要 JSON
ros2 topic echo --once --no-daemon /beni/status

# 查看电池电量（percentage 范围 0.0..1.0）与诊断状态
ros2 topic echo --once --no-daemon /beni/battery_state
ros2 topic echo --once --no-daemon /beni/diagnostics

# 查看 7 轴关节与 15 维 ESKF 里程计
ros2 topic echo --once --no-daemon /beni/joint_states
ros2 topic echo --once --no-daemon /beni/odom
```

#### 2. 发送非运动安全指令（灯效、音效、播报、动作）

```bash
# 切换眼灯预设（如 idle_breath / listening_cyan / thinking_amber / rainbow）
ros2 topic pub --once /beni/led_preset std_msgs/msg/String "{data: 'listening_cyan'}"

# 播放内置音效（0=吠声, 1=开心提示音）
ros2 topic pub --once /beni/sfx std_msgs/msg/Int32 "{data: 1}"

# 通过 Beni 扬声器说人话（走 beni-daemon 音频通道与 TTS）
ros2 topic pub --once /beni/say std_msgs/msg/String "{data: '你好，ROS 2 指令已收到'}"

# 执行陪伴动作（nod / shake_head / tilt_curious / happy_wiggle / crouch_shy）
ros2 topic pub --once /beni/gesture std_msgs/msg/String "{data: 'nod'}"
```

#### 3. 姿态、云台、底盘速度与急停

```bash
# 切换姿态（stand / crouch / stowed）与高度（0..31 或 0..1 归一化）
ros2 topic pub --once /beni/cmd_posture std_msgs/msg/String "{data: 'stand'}"
ros2 topic pub --once /beni/cmd_height std_msgs/msg/Float32 "{data: 15.0}"

# 转动云台（x=偏航 yaw, y=俯仰 pitch，归一化 -1..1）
ros2 topic pub --once /beni/cmd_gimbal geometry_msgs/msg/Vector3 "{x: 0.25, y: 0.1, z: 0.0}"

# 以 10 Hz 持续发送慢速前进指令（需先站立；停止时发零速度）
ros2 topic pub -r 10 /beni/cmd_vel geometry_msgs/msg/Twist "{linear: {x: 0.15}, angular: {z: 0.0}}"

# 急停（仅 true 生效；false 绝不能绕过监护人恢复）
ros2 topic pub --once /beni/estop std_msgs/msg/Bool "{data: true}"
```

#### 4. Python (`rclpy`) 最小订阅与控制脚本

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

**预期结果**：终端打印 `Beni SOC: ...%`，Dashboard 的 `ROS 2 DDS 桥接实时监控` 顶部「已发现外部 ROS 2 节点」显示 `/beni_quick_demo`，下方「最近收到的 ROS 2 控制指令」出现 `/beni/led_preset` 绿色成功记录。

## 进阶与取舍 {#tuning}

- **优先加 `--no-daemon`**：`ros2cli` 默认后台常驻的 Python `ros2-daemon` 会缓存旧的 `ROS_DOMAIN_ID` 与旧的 `RMW_IMPLEMENTATION`。切换域或 RMW 后建议统一附带 `--no-daemon`，或先执行 `ros2 daemon stop`。
- **相机流带宽控制**：默认开启主摄 `CompressedImage`（上限 `10 FPS`）、关闭双目。仅做运动/状态控制时，可在设置中关闭图像发布以减少 DDS 局域网带宽占用；开启后需同时在主控台或 `/beni/cmd_camera`（发送 `preview_on`）打开机器人视频流才会有帧推送。
- **速度映射与安全锁**：`/beni/cmd_vel` 的 `linear.x` 按 `max_linear_vel_ms`（默认 `0.8 m/s`）线性映射至摇杆 `[-1, 1]`，并始终受 `beni-daemon` 的安全锁与 `JoystickMixer` 500 ms 超时回中保护。

## 出了问题怎么办 {#troubleshooting}

| 现象 | 可能原因 | 处理方法 |
| --- | --- | --- |
| `can't open configuration file file://<repo>/scripts/ros2/cyclonedds_local.xml` | 在非仓库目录执行了带 `$PWD` 相对路径的 `CYCLONEDDS_URI` | 改用上方不依赖当前目录的内联 XML 字符串，或传入绝对路径 |
| `conda activate ros2` 在脚本中报 `CONDA_BUILD: parameter not set` | Shell 脚本启用了 `set -u`，触发 RoboStack 激活脚本未定义变量检查 | 在激活前关闭 `set +u`（使用 `set -eo pipefail` 而非 `set -euo pipefail`） |
| `ros2 topic list` 看不到 `/beni/*`，或 `ros2 topic echo` 一直卡住 | macOS 多虚拟网卡干扰、未切 `rmw_cyclonedds_cpp`、或 `ROS_DOMAIN_ID` 不一致 | 核对 Dashboard 顶栏 `ROS2 D<id>` 与终端 `ROS_DOMAIN_ID` 一致；改用 CycloneDDS + `lo0`（跨机改 `en0`）并加 `--no-daemon` |
| `ros2 node list` 看不到 `/beni/beni_ros2_bridge` 且日志报 `ROS_DISTRO` 不匹配 | Rust 侧以 `jazzy` 特征（24 字节 GID）连接 Humble（16 字节 GID）或反之 | Humble 环境使用默认构建；Iron/Jazzy/Kilted 环境使用 `cargo build --features beni-ros2-bridge/jazzy` |
| 发送 `/beni/estop` `false` 后机器人依然处于 `PAUSED` | 设计上的非对称安全门禁：ROS 2 话题永不可解除急停 | 在 Dashboard 切至 `guardian` 或 `debug` 角色点击「解除暂停」恢复 |
| `camera/main/image_raw/compressed` 计数为 `0` | 机器人尚未开启主摄预览，或设置中关闭了主摄图像流 | 在设置勾选「发布主摄 CompressedImage」，并向 `/beni/cmd_camera` 发 `preview_on` 或在首页点击开启主摄 |

## 原理与相关说明

- 完整端到端架构框架图、36 路话题映射规范、QoS/TF 坐标系设计与全部实测数据见 [ROS 2 DDS 桥接架构与实测报告](../reference/ros2-bridge.md#overview)。
- 15 维 ESKF 轮足里程计与 `/beni/odom/external_pose` 外部融合原理见 [轮足里程计与可加载定位](../reference/odometry.md#overview)。
- 守护进程单客户端独占与安全包络总览见 [系统架构与设计](../reference/architecture.md#overview)。
