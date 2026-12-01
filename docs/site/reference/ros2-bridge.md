---
translationKey: reference/ros2-bridge
sourceRevision: 1
---

# ROS 2 DDS 桥接架构与实测报告

本页说明 OhMyBeni 纯 Rust ROS 2 DDS 桥接模块（`crates/beni-ros2-bridge` 与 `crates/beni-daemon/src/ros2.rs`）的系统框架、全量 36 路标准话题映射、坐标系与安全边界、配置接口以及本机与真机实测结果，面向负责机器人中间件集成、导航/视觉算法接入与底层排障的研发人员。当前状态：**36 路标准话题、Daemon 内置托管、Dashboard 配置与实时监控以及 macOS `conda activate ros2`（ROS 2 Humble）双向互通均已落地并通过自动化与真机只读验证；真机实体运动指令下发与相机图像流在 `rviz2` 中的可视化解码待人工现场验收**。

## 概述与设计边界 {#overview}

OhMyBeni 的 ROS 2 兼容层采用 **纯 Rust 原生 RTPS/DDS（`ros2-client 0.12` + `rustdds 0.15`）并内嵌于 `beni-daemon`** 的设计方案，不依赖宿主机预先安装 C++ `rclcpp` 或 `ros2` 系统库即可编译运行，同时在网络线协议层与标准 ROS 2 Humble / Iron / Jazzy 节点直接互通。

该架构严格遵守三条核心不变量：

1. **绝不抢占 Beni 唯一 SDK 连接槽位**：桥接器始终作为 `beni-daemon` 的本地客户端（消费 `ws://.../ws` 状态快照流、`GET /api/video/stream` MJPEG 流并调用 `/api/*` 控制端点），因此 Web Dashboard、DeepSeek Harness（DSH）语音陪伴大脑与 ROS 2 生态可以**同时并发在线**。
2. **安全门禁单一权威**：所有来自 ROS 2 的运动、姿态、跳跃、急停指令均进入 `beni-daemon` 的 `BeniCore`、`JoystickMixer` 与 L1 儿童安全包络统一仲裁；`/beni/estop` 仅响应 `true` 立即暂停，发送 `false` **绝不允许**绕过监护人恢复门禁。
3. **跨平台零外部依赖与双模式运行**：同一份桥接核心既可由 `beni-daemon` 内部的 `Ros2Manager` 托管并持久化配置，也可作为独立二进制 `beni-ros2-bridge` 在单独进程或跨主机运行。

**非目标声明**：桥接层不替代 Beni 固件底层的平衡与视觉避障控制（L0），不尝试在无外置定位源时伪造全局地图坐标系 `map`（默认仅发布相对里程计 `odom → base_link` 及云台/主摄子坐标系），也不在未启用相机预览时强行拉起机器人图传增加功耗。

## 系统架构与数据流 {#architecture}

### 端到端系统框架图

下图展示 ROS 2 桥接器在 OhMyBeni 整体分层中的位置，以及上行遥测/视频与下行控制指令的完整路径：

```mermaid
flowchart TB
    subgraph Robot["MONDO Beni 机器人 (TCP/UDP 1024)"]
        FW["L0 固件控制器 (平衡/避障/电机/扬声器/H.265)"]
    end

    subgraph Daemon["beni-daemon (唯一 SDK 会话与安全权威)"]
        Transport["beni-transport (TLS 1.3 PSK + Zenoh + WebRTC)"]
        Core["BeniCore + JoystickMixer + AudioEngine + VideoDecoderHub"]
        Odom["15 维 ESKF 轮足里程计 (beni-odom)"]
        API["HTTP/WS API (/ws, /api/*, /api/ros2/*)"]
        RosMgr["Ros2Manager (生命周期与 secrets/ros2_config.json)"]
        Bridge["beni-ros2-bridge (RustDDS + ros2-client 0.12)"]
    end

    subgraph Clients["并发上层客户端"]
        Dash["Web Dashboard (设置 / ROS 2 实时监控 / 驾驶台)"]
        DSH["DeepSeek Harness (ClawSpine BodyProtocol 2.1 UDS)"]
        ROS2["外部 ROS 2 节点 (conda ros2 Humble / Linux Ubuntu / rviz2 / Nav2)"]
    end

    FW <-->|"TLS+Zenoh+WebRTC DataChannel + H.265"| Transport
    Transport <--> Core
    Core <--> Odom
    Core <--> API
    API <--> Dash
    Core <-->|"Unix Domain Socket"| DSH
    RosMgr -->|"启停 / 参数热重载"| Bridge
    API <-->|"本地 WS 快照 + MJPEG + REST 指令"| Bridge
    RosMgr -->|"Ros2MonitorSnapshot (TX/RX/Hz/对端节点/指令日志)"| API
    Bridge <-->|"标准 RTPS/DDS over UDPv4 (36 话题 + ros_discovery_info)"| ROS2
```

### 双向数据流与监控闭环

```mermaid
sequenceDiagram
    participant B as BeniCore (/ws & /api/video/stream)
    participant R as beni-ros2-bridge (BridgeMonitor)
    participant D as 外部 ROS 2 节点 (rclpy / ros2cli)
    participant U as Dashboard 实时监控

    Note over R,D: SPDP/SEDP 自动发现 + ros_discovery_info (Humble 16B GID)
    D-->>R: NodeEvent::ParticipantEntities (记录对端节点名)
    R-->>D: 宣告节点 /beni/beni_ros2_bridge 与 36 路话题端点

    loop 遥测与图像上行 (17 Pub)
        B->>R: WS 全量状态快照 / MJPEG 帧流
        R->>D: 发布 JointState / Imu / Odometry / TF / Battery / Diagnostics / CompressedImage 等
        R->>R: 更新每话题 count、指数平滑 Hz 与载荷摘要
    end

    loop 控制指令下行 (19 Sub)
        D->>R: 发布 cmd_vel / cmd_posture / cmd_gimbal / say / led_preset / estop 等
        R->>B: 校验映射并转发 POST /api/... (附 debug 角色与令牌)
        B-->>R: HTTP 200 或安全门禁拒绝原因
        R->>R: 写入最近 25 条指令执行日志 (ok / error)
    end

    U->>R: 轮询 GET /api/ros2/status
    R-->>U: 返回连接态、对端节点列表、36 话题实时速率与指令日志
```

### TF 坐标系与 7 轴关节约定 {#frames-and-joints}

桥接器在 `/tf` 上以动态变换发布三段串联坐标系（均遵循右手系，长度单位米、角度单位弧度）：

```mermaid
flowchart LR
    O["odom (ESKF 里程计原点)"] -->|"position=(x, y, z), orientation=quat"| B["base_link (机身质心)"]
    B -->|"translation=(0, 0, 0.0369 m), yaw=gimbal_yaw"| G["gimbal_link (云台基座)"]
    G -->|"translation=(0.045, 0, 0.015 m)"| C["camera_main_link (主摄光学安装点)"]
```

- `base_link → gimbal_link` 的 Z 向偏置 `0.0369 m` 对齐 Open-Beni URDF 中的 `head_roll_joint` 安装高度；偏航角优先取 `device/status/robot/status.gimbal_angle`（单位 `0.1°` 转弧度），缺失时回退到关节编码器索引 6。
- `/beni/joint_states` 固定发布 7 个关节名（对应 `BENI_JOINT_NAMES`）：`left_hip`、`left_knee`、`left_wheel`、`right_hip`、`right_knee`、`right_wheel`、`gimbal_yaw`。
- QoS 策略：全部发布与订阅话题统一采用 **`RELIABLE` + `VOLATILE` + `KEEP_LAST(depth=10)`**，与标准 `rclpy` / `ros2 topic echo` 默认策略兼容。

## 全量 36 话题对照表 {#topics}

下列话题前缀 `` `<ns>` `` 默认值为 `/beni`（可在设置或 CLI 中修改，`/tf` 始终位于根命名空间）。

### 上行发布话题（Beni → ROS 2，共 17 路）

| 话题路径 | ROS 2 消息类型 | 数据来源与内容说明 |
| --- | --- | --- |
| `` `<ns>`/joint_states `` | `sensor_msgs/msg/JointState` | `sdk_sensor_batch` 7 轴关节位置与角速度（`frame_id: base_link`） |
| `` `<ns>`/imu/body `` | `sensor_msgs/msg/Imu` | 机身 6 轴陀螺仪、加速度计与姿态四元数（`frame_id: base_link`） |
| `` `<ns>`/imu/gimbal `` | `sensor_msgs/msg/Imu` | 云台 IMU 角速度、加速度与朝向四元数（`frame_id: gimbal_link`） |
| `` `<ns>`/battery_state `` | `sensor_msgs/msg/BatteryState` | `pmu/osd_status` 电量（`percentage 0..1`）、电压（V）与温度（°C） |
| `` `<ns>`/obstacle_distance `` | `std_msgs/msg/Float32` | `robot/status.obstacle_dis` 换算的前方障碍距离（米；无有效值时为 `inf`） |
| `` `<ns>`/odom_twist `` | `geometry_msgs/msg/TwistStamped` | 机体系线速度与角速度（优先取 `odometry`，缺失时回退底盘速度） |
| `` `<ns>`/odom `` | `nav_msgs/msg/Odometry` | 15 维 ESKF 融合位姿、速度与 6×6 协方差矩阵（`odom → base_link`） |
| `` `<ns>`/odom/path `` | `nav_msgs/msg/Path` | 里程计历史轨迹航点序列（`frame_id: odom`） |
| `/tf` | `tf2_msgs/msg/TFMessage` | 3 帧动态坐标变换（`odom → base_link → gimbal_link → camera_main_link`） |
| `` `<ns>`/camera/main/image_raw/compressed `` | `sensor_msgs/msg/CompressedImage` | 主摄实时 JPEG 帧（默认开启，按 `camera_max_fps` 限频，需开启主摄预览） |
| `` `<ns>`/camera/stereo/image_raw/compressed `` | `sensor_msgs/msg/CompressedImage` | 双目拼接实时 JPEG 帧（默认关闭，需同时开启设置与双目预览） |
| `` `<ns>`/diagnostics `` | `diagnostic_msgs/msg/DiagnosticArray` | `beni_chassis` 汇总连接态、模式、安全锁、TX 等级、RTT、定位与 HMS 故障 |
| `` `<ns>`/led/pixels `` | `std_msgs/msg/UInt32MultiArray` | 14 颗 RGBW 眼灯实时像素数组（每项 32-bit `0xWWRRGGBB`） |
| `` `<ns>`/posture `` | `std_msgs/msg/String` | JSON：姿态标签、高度档位、安全锁、运行模式与 `mission_id`/`sub_mode` |
| `` `<ns>`/tracking/targets `` | `std_msgs/msg/String` | JSON：视觉目标追踪检测框与目标 ID 列表 |
| `` `<ns>`/voice/transcript `` | `std_msgs/msg/String` | JSON：新增语音对话转写条目（按条目 ID 去重增量推送） |
| `` `<ns>`/status `` | `std_msgs/msg/String` | JSON：电量、连接态、障碍、姿态、安全锁、灯效、播报、里程计与视频摘要 |

### 下行订阅话题（ROS 2 → Beni，共 19 路）

| 话题路径 | ROS 2 消息类型 | 转发端点与载荷语义 |
| --- | --- | --- |
| `` `<ns>`/cmd_vel `` | `geometry_msgs/msg/Twist` | `/api/joystick`：`linear.x` / `angular.z` 按最大速度归一化到 `[-1, 1]` |
| `` `<ns>`/cmd_gimbal `` | `geometry_msgs/msg/Vector3` | `/api/joystick`：`x` 映射云台偏航、`y` 映射云台俯仰 |
| `` `<ns>`/cmd_posture `` | `std_msgs/msg/String` | `/api/stand`：支持 `stand` / `crouch` / `stowed` 关键字或 JSON 参数 |
| `` `<ns>`/cmd_height `` | `std_msgs/msg/Float32` | `/api/joystick`：机身高度档位（`0..31` 原始档位或 `0..1` 归一化值） |
| `` `<ns>`/cmd_jump `` | `std_msgs/msg/Bool` | `/api/jump`：收到 `true` 触发跳跃（受唯一安全锁约束） |
| `` `<ns>`/cmd_mode `` | `std_msgs/msg/String` | `/api/mode`：任务模式 `manual` / `spotlight` / `follow` / `dock` |
| `` `<ns>`/cmd_tracking `` | `std_msgs/msg/Int32` | `/api/tracking`：非负整数锁定对应目标 ID，`-1` 或 `255` 停止追踪 |
| `` `<ns>`/cmd_camera `` | `std_msgs/msg/String` | `/api/preview` 或 `/api/camera/control`：`preview_on` / `stereo` / `off` / `photo` |
| `` `<ns>`/say `` | `std_msgs/msg/String` | `/api/voice/say`：通过 `AudioEngine` 与 TTS 在 Beni 扬声器播报文本 |
| `` `<ns>`/voice/cancel `` | `std_msgs/msg/Bool` | `/api/voice/cancel`：收到 `true` 立即打断当前语音播报 |
| `` `<ns>`/voice/utterance `` | `std_msgs/msg/String` | `/api/voice/utterance`：注入语义指令进入对话/Agent 主通路 |
| `` `<ns>`/sfx `` | `std_msgs/msg/Int32` | `/api/sfx`：播放机身内置音效 ID（如 `0`、`1`） |
| `` `<ns>`/led_preset `` | `std_msgs/msg/String` | `/api/led/preset`：切换灯效预设名称 |
| `` `<ns>`/led_pixels `` | `std_msgs/msg/UInt32MultiArray` | `/api/led/pixels`：直写 14 颗 RGBW 眼灯颜色数组 |
| `` `<ns>`/gesture `` | `std_msgs/msg/String` | `/api/gesture`：触发动作编排（`nod`、`shake_head`、`tilt_curious` 等） |
| `` `<ns>`/estop `` | `std_msgs/msg/Bool` | `/api/estop`：**仅 `true` 触发急停暂停，`false` 静默忽略不恢复** |
| `` `<ns>`/safety_lock `` | `std_msgs/msg/Bool` | `/api/safety/unlock`：切换唯一安全锁（`companion_mode`） |
| `` `<ns>`/odom/external_pose `` | `geometry_msgs/msg/PoseStamped` | `/api/odom/external_pose`：注入外部 SLAM/动捕位姿到 ESKF 融合 |
| `` `<ns>`/odom/reset `` | `std_msgs/msg/Bool` | `/api/odom/reset`：收到 `true` 将里程计原点与历史轨迹归零 |

## 关键参数、REST 接口与源码位置 {#parameters-and-code}

### 持久化配置参数（`secrets/ros2_config.json`）

| 配置键 | 默认值 | 允许范围 / 校验规则 | 作用 |
| --- | --- | --- | --- |
| `auto_start` | `false` | `bool` | 启动 `beni-daemon` 时自动拉起内置 ROS 2 桥接 |
| `domain_id` | `0`（或 `ROS_DOMAIN_ID`） | `0..=232` | DDS 域编号；CLI `--ros2-domain-id` 仅内存覆盖不写回此文件 |
| `namespace` | `"/beni"` | 仅字母/数字/下划线/`/` | 所有机器人话题统一前缀（`/tf` 除外） |
| `node_name` | `"beni_ros2_bridge"` | 非空字母/数字/下划线 | ROS 2 图谱中宣告的节点名 |
| `max_linear_vel_ms` | `0.8` | `0.1..=3.0` m/s | `cmd_vel.linear.x` 满杆映射线速度上限 |
| `max_angular_vel_rads` | `1.5` | `0.2..=6.0` rad/s | `cmd_vel.angular.z` 满杆映射角速度上限 |
| `publish_camera` | `true` | `bool` | 是否转发主摄 `CompressedImage` |
| `publish_stereo_camera` | `false` | `bool` | 是否转发双目 `CompressedImage` |
| `camera_max_fps` | `10.0` | `0.5..=30.0` FPS | 相机图像发布帧率上限 |

### 守护进程 HTTP 管理接口

- `GET /api/ros2/status`：返回 `state`（`stopped` / `running` / `error`）、当前配置、`started_at_ms`、`last_error` 与 `monitor`（`ws_connected`、`node_fqn`、累计发布/接收计数、`discovered_nodes`、36 话题指标表及最近 25 条指令日志）。
- `POST /api/ros2/config`（需 `debug` 角色）：校验并持久化配置；若桥接运行中且 `restart_if_running` 不为 `false`，自动热重启桥接生效。
- `POST /api/ros2/start`（需 `debug` 角色）：按当前配置（或附带临时补丁）启动/重启桥接。
- `POST /api/ros2/stop`（需 `debug` 角色）：停止桥接并释放 DDS 节点与后台协程。

### 核心源码实现位置

- `crates/beni-ros2-bridge/src/msgs.rs`：全部标准 ROS 2 消息结构体的 CDR 序列化/反序列化定义与协方差/四元数辅助函数。
- `crates/beni-ros2-bridge/src/bridge.rs`：36 路话题创建、`BridgeMonitor` 统计、WebSocket/MJPEG 消费循环、19 路指令异步订阅器与 `RunningRos2Bridge` 生命周期管理。
- `crates/beni-ros2-bridge/src/main.rs`：独立可执行文件 `beni-ros2-bridge` 的 CLI 入口与环境变量解析。
- `crates/beni-daemon/src/ros2.rs`：`Ros2Manager` 嵌入式托管、参数校验、配置持久化与 `--ros2-domain-id` 内存覆盖逻辑。
- `crates/beni-daemon/src/http_api.rs` 与 `src/main.rs`：`/api/ros2/*` 路由注册、启动参数 `--ros2` / `--ros2-domain-id` 与优雅停机清理。
- `crates/beni-daemon/tests/ros2_e2e.rs`：纯 Rust 双节点 DDS 端到端集成测试。
- `apps/dashboard/src/components/SettingsModal.tsx` 与 `TelemetryHmsTab.tsx`：设置表单、顶栏状态徽章与实时监控视图。
- `scripts/ros2/cyclonedds_local.xml` 与 `scripts/ros2/fastdds_udp.xml`：macOS / 跨厂商 RTPS 传输配置文件。

## 实测结果与复现验证 {#verification}

![真机在线状态下 Dashboard 的 ROS 2 DDS 桥接实时监控界面](/shots/ros2-dds-monitor.png)

以下全部结果均为 2026-12-02 在 macOS arm64 宿主机上的真实命令输出（测试环境：Rust workspace + Miniforge `~/miniforge3/envs/ros2` ROS 2 Humble `ros-humble-ros-base 0.10.0` + MONDO Beni 真机局域网接入）。

### 1. 自动化构建与回归测试汇总

| 测试层级 | 执行命令 | 实测结果 |
| --- | --- | --- |
| Rust 工作区编译 | `TMPDIR=/tmp cargo build --workspace` | 0 警告、0 错误通过 |
| 守护进程单元测试 + E2E | `TMPDIR=/tmp cargo test -p beni-daemon` | 9 项单元 + 3 项 `daemon_e2e` + 1 项 `ros2_e2e`（2.53s）全部通过 |
| Dashboard 前端检查 | `cd apps/dashboard && npm run typecheck && npm run build` | 0 TypeScript 错误，构建耗时 `< 1 s` |
| ClawSpine DSH 插件测试 | `cd packages/clawspine-beni && npm run build && npm test` | 5/5 测试通过 |
| 全栈跨语言 E2E（含 DSH） | `node scripts/verify_e2e_stack.mjs` | 全 7 阶段通过（含托管 DSH `0.2.2-rc.5` UDS 桥接） |

### 2. 真实 ROS 2 Humble 双向互通实测（隔离域 D77 + M2 Mock）

在独立端口 `:18767` 与隔离域 `--ros2-domain-id 77` 下，启动真实 `conda activate ros2` Python `rclpy` 节点，同时订阅 14 路非相机遥测并向 14 路控制话题发送指令：

- **协议版本对齐**：守护进程日志确认 `ROS_DISTRO='humble' matches the ros2-client build.`（无 16B/24B GID 冲突）。
- **配置隔离验证**：运行 `--ros2-domain-id 77` 后核查 `secrets/ros2_config.json`，持久化 `domain_id` 保持 `0` 未被覆盖。
- **CycloneDDS（`rmw_cyclonedds_cpp` + `lo0`）双向指标**：
  - **上行遥测**：**0.72 s** 内完整解码 **14/14** 话题（`missing=[]`），实测校验 `SOC=86%`、`joints=7`、`tf=3 frames`、`diag=READY · TX GREEN`。
  - **下行控制**：**14/14** 指令发布端全部完成 DDS 匹配，实测 **13/13** 指令回写执行成功（`ok: true`，涵盖 `cmd_posture`、`cmd_height`、`cmd_gimbal`、`cmd_vel`、`cmd_mode`、`cmd_tracking`、`sfx`、`led_preset`、`led_pixels`、`gesture`、`say`、`odom/external_pose`、`odom/reset`）。
  - **双向节点互发现**：ROS 2 Humble `get_node_names_and_namespaces()` 正确识别 `('beni_ros2_bridge', '/beni')`；同时 `beni-daemon` 的 `/api/ros2/status` 监控字段 `discovered_nodes` 实时上报 `['/humble_cyclone_verifier']`。

### 3. 真机 Beni 实时只读实测（D0，192.168.31.177:1024）

在真机建连在线（RTT `10 ms`、电量 `100%`）状态下，通过 `conda activate ros2` 终端执行只读 `ros2cli` 验证：

- `ros2 node list --no-daemon`：输出 `/beni/beni_ros2_bridge`。
- `ros2 topic list -t --no-daemon`：发现 **38** 个话题（35 路活跃桥接话题 + `/rosout`、`/parameter_events`、`/clock`）。
- `ros2 topic info -v --no-daemon /beni/odom`：确认节点名 `beni_ros2_bridge`、命名空间 `/beni`、`Publisher count: 1`、`Reliability: RELIABLE`、`Durability: VOLATILE`。
- `ros2 topic echo --once --no-daemon` 实测输出摘录：
  - `/beni/status`：`{"battery_soc":100.0,"connected":true,"height":15,"led_preset":"idle_breath","localization":"wheel_eskf","mode":"READY",...}`
  - `/beni/battery_state`：`frame_id: base_link`、`percentage: 1.0`
  - `/beni/diagnostics`：`name: beni_chassis`、`message: READY · TX GREEN`、`connected: true`、`safety_lock: true`、`tx_level: GREEN`、`rtt_ms: 10`

### 4. CycloneDDS 与 FastDDS 在 macOS 上的对照结论

| RMW 实现 | 实测配置 | 节点互发现 (`ros2 node list`) | 全量 14+ 话题双向表现 | 推荐结论 |
| --- | --- | --- | --- | --- |
| `rmw_cyclonedds_cpp` | 内联 XML 绑定 `lo0`（或跨机 `en0`） | 正常识别 `/beni/beni_ros2_bridge` 与对端节点 | **0.72 s** 全量 14/14 遥测 + 14/14 指令全通 | **macOS 与跨机均首选推荐** |
| `rmw_fastrtps_cpp` | 默认配置（含 POSIX SHM + 4 网卡） | 无法稳定建连 | 多订阅下常出现 0 收包 | macOS 不建议默认使用 |
| `rmw_fastrtps_cpp` | `fastdds_udp.xml` 禁用 SHM（纯 UDPv4） | 见下方核查发现 | 单/少量话题或禁用节点发现时可通（0.80–1.94 s） | 仅作备选，优先选 CycloneDDS |

## 已知局限与核查发现 {#limitations}

### 尚待人工现场验收项

1. **真机物理动作与语音下行控制**：`cmd_vel`、`cmd_posture`、`cmd_gimbal`、`cmd_jump`、`say` 与 `led_pixels` 已在 M2 线级仿真与 Rust/Humble 双向测试中验证链路和回执，但真机地面实测物理响应与 `safety_lock` 解锁后的跳跃行为需人工现场核验。
2. **相机 `CompressedImage` 可视化验证**：主摄与双目 MJPEG → `CompressedImage` 转发逻辑已接入，但在真实 `rviz2` / `rqt_image_view` 中开启主摄/双目预览并观测连续帧解码与带宽占用尚待人工验证。
3. **跨机 Linux/Ubuntu 局域网实测**：当前完整双向验证均在 macOS 本机回路与真机 Wi-Fi 局域网完成，独立 Ubuntu 主机通过 `en0`/`wlan0` 跨机接入待实际双机联调确认。

### 联调核查发现（已修复或已规避）

1. **`ros2-client` 发行版 GID 差异**：`ros2-client 0.12` 默认特性为 `jazzy`（24 字节 GID），对接 ROS 2 Humble（16 字节 GID）会导致 `ros_discovery_info` 双方互相解析失败，表现为 `ros2 node list` 看不到节点且监控 `discovered_nodes` 为空。已在 `Cargo.toml` 显式切换为 `default-features = false, features = ["dds", "humble", "mio_1", "mio_06"]`，并在 `crates/beni-ros2-bridge/Cargo.toml` 保留可选 `jazzy` 特征。
2. **`Node` 生命周期保活**：早期版本在 `start_bridge` 返回时丢弃了局部变量 `node`（仅保留 `Context`），虽然已创建的发布/订阅器仍可收发数据，但 `ros_discovery_info` 会立刻撤销并关闭 `NodeEvent` 通道。现已在 `RunningRos2Bridge` 中于 `_context` 之前保活 `_node: ros2_client::Node`。
3. **FastDDS 在 macOS 下的大包 `ros_discovery_info` 现象**：启用完整 36 端点节点宣告后，`rustdds` 发出的单条 `ros_discovery_info` 达 ~8.8 KB；CycloneDDS 在 `lo0`（MTU 16384）上无障碍接收，而 macOS 上的 FastDDS 在开启节点发现后易因 SHM/UDP 缓冲与分片差异出现丢包。因此文档与 Dashboard 统一推荐 `rmw_cyclonedds_cpp`。
4. **CLI 域参数覆写持久化修复**：早期 `--ros2-domain-id` 直接调用 `update_config()` 导致测试域号（如 `77`）误写入 `secrets/ros2_config.json`，现已改为调用 `Ros2Manager::set_runtime_domain_id()` 仅作用于当前进程内存。

---

操作步骤与终端拷贝命令见 [ROS 2 接入与使用指南](../guide/ros2.md#steps)。
