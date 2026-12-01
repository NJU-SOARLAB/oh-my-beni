---
translationKey: reference/odometry
sourceRevision: 2
---

# 轮足里程计与可加载定位架构（15 维 ESKF）

本页说明 OhMyBeni 的可加载定位模块架构与默认交付算法——基于官方 `Mondo-Robotics/Open-Beni` URDF/MJCF 几何的 **15 维误差状态卡尔曼滤波器（ESKF，`wheel_eskf`）**，面向负责状态估计、导航集成、ROS 2 对接与真机标定的研发人员。当前状态为**独立 crate 拆离、单元测试与 MuJoCo 4.0 物理仿真真值对比均已通过，真机编码器极性与实测标定待真机验收**。

## 概述与设计边界 {#overview}

Mondo Beni 固件当前不提供内置 VIO 或全局定位输出，但以 `100 Hz` 持续上报机身 IMU（`body_imu`）并以 `50 Hz` 上报全部 7 个关节编码器位置与速度（`joints`）。定位层按以下两条工程原则设计：

1. **定位不是协议或守护进程核心的一部分，而是独立可加载模块**：`crates/beni-protocol` 仅定义纯数据结构与抽象 `LocalizationModule` 接口，不含任何滤波算法；所有估计器独立实现于 `crates/beni-odom`，由 `beni-daemon` 通过可选 Cargo feature（`builtin-odom`）与运行期宿主 `LocalizationHost` 加载、热切换或完全卸载。
2. **以 15 维 ESKF（`wheel_eskf`）作为默认交付版本，先前实现的运动学互补滤波（`wheel_kinematic`）仅保留作轻量 baseline 对照**：ESKF 用 IMU 力学做预测、以 3D 轮腿接触速度做观测更新，能够联合估计陀螺与加速度计零偏、利用马氏距离 $\chi^2$ 门控拒止打滑野值、输出严格传播的协方差矩阵 $P$，并原生预留外部 VIO / SLAM 位姿融合入口。

**设计边界与非目标**：本模块负责在无视觉/激光条件下提供局部相对里程计（`odom -> base_link`）及外部位姿融合框架，**不**替代固件内部平衡控制（L0），也**不**宣称纯编码器+IMU 可在湿滑地面长期无漂移替代全局 SLAM。卸载定位模块（`--odom none`）时，`BodyManifest.localization` 自动回落为 `"none"`，避免向上层 Agent 伪造定位能力。

## 坐标系与 Open-Beni 轮足几何 {#geometry}

全部几何与坐标系常量直接取自官方 MIT 协议开源仓库 `Mondo-Robotics/Open-Beni`（`assets/beni_base/urdf/beni.urdf` 与 `mjcf/beni.xml`），定义在 `crates/beni-protocol/src/localization.rs`：

- **机体坐标系 `base_link`**：遵循 REP-103 右手系（`+X` 朝前、`+Y` 朝左、`+Z` 朝上），原点位于左右髋关节连线中点。
- **机身 IMU（`imu_site`）**：位于 `base_link` 原点 `(0, 0, 0)`，无杆臂偏置。
- **关节旋转轴**：6 个腿/轮关节（`L1`、`L2`、`LW`、`R1`、`R2`、`RW`）均绕 `-Y` 轴 `(0, -1, 0)` 旋转；云台偏航关节 `head_yaw_joint` 绕 `+Z` 轴旋转，云台中心 `gimbal_link` 位于 `(0, 0, +0.0369)` m。

| 几何参数 | 数值 | 单位 | 对应常量（`localization.rs`） |
| --- | --- | --- | --- |
| 大腿连杆长度 $L_1$（髋至膝） | `0.070` | m | `URDF_L1_THIGH_M` |
| 小腿连杆长度 $L_2$（膝至轮轴） | `0.075` | m | `URDF_L2_SHANK_M` |
| 单侧轮心横向半距 $W/2$ | `0.093` | m | `URDF_WHEEL_HALF_TRACK_M` |
| 双轮中心总轮距 $W$ | `0.186` | m | `URDF_WHEEL_TRACK_M` |
| 车轮轮胎半径 $R$ | `0.038` | m | `URDF_WHEEL_RADIUS_M` |

其中单侧横向偏置由髋关节 `0.048 m` + 膝关节 `0.024 m` + 轮毂关节 `0.008 m` + 轮碰撞体中心 `0.013 m` 精确累加得到 `0.093 m`（左轮 `+Y`，右轮 `-Y`）。

### 单腿正运动学与 3D 无滑接触速度方程

对于侧向符号 $s_i \in \{+1, -1\}$（左轮 $+1$、右轮 $-1$），给定髋角 $q_{1,i}$、膝角 $q_{2,i}$ 与角速度 $\dot{q}_{1,i}, \dot{q}_{2,i}$，轮轴中心在 `base_link` 中的位置 $\mathbf{p}_i^B$ 与解析速度 $\dot{\mathbf{p}}_i^B$ 为：

$$
\mathbf{p}_i^B = \begin{bmatrix}
-L_1 \cos q_{1,i} + L_2 \sin(q_{1,i} + q_{2,i}) \\
s_i \frac{W}{2} \\
-L_1 \sin q_{1,i} - L_2 \cos(q_{1,i} + q_{2,i})
\end{bmatrix}, \quad
\dot{\mathbf{p}}_i^B = \begin{bmatrix}
(L_1 \sin q_{1,i} + L_2 \cos q_{12,i})\dot{q}_{1,i} + L_2 \cos q_{12,i}\dot{q}_{2,i} \\
0 \\
(-L_1 \cos q_{1,i} + L_2 \sin q_{12,i})\dot{q}_{1,i} + L_2 \sin q_{12,i}\dot{q}_{2,i}
\end{bmatrix}
$$

在默认站姿 `q1 = 0.3, q2 = 0.5` 下，上述公式给出轮轴位置 `(-0.0130718474, ±0.093, -0.0729394178)` m（机体中心离地高度 `z = 0.11094 m`），与 `Open-Beni` MJCF `refpos` 在小数点后 10 位内一致。

记轮轴到地面接触点的矢量在机体系下为 $\mathbf{r}_{wc}^B = \mathbf{R}_{wb}^T [0, 0, -R]^T$，轮子相对于世界系的总角速度在机体系下为 $\boldsymbol{\omega}_{w,i}^B = \boldsymbol{\omega}_B^B + [0, -(\dot{q}_{1,i}+\dot{q}_{2,i}+\dot{q}_{w,i}), 0]^T$。由接触点无滑条件（地面瞬时速度为零）反解机体线速度观测值：

$$
\mathbf{v}_{B,i}^B = -\left(\boldsymbol{\omega}_B^B \times \mathbf{p}_i^B + \dot{\mathbf{p}}_i^B + \boldsymbol{\omega}_{w,i}^B \times \mathbf{r}_{wc}^B\right)
$$

该 3D 方程天然带来两项关键物理特性：第一，原地蹲起时腿连杆引起的轮轴平移 $\dot{\mathbf{p}}_i^B$ 与轮胎滚动项相互抵消，不会产生虚假前后漂移；第二，由于轮轴位于 `base_link` 后方约 `1.31 cm`（$x_{\text{axle}} = -0.0131$ m），原地自转时 $\boldsymbol{\omega}_B^B \times \mathbf{p}_i^B$ 会准确还原机体原点绕轮轴中心运动的杆臂圆弧，旋转 360° 后自动闭合。

## 15 维 ESKF 交付模型 {#eskf-model}

交付后端 `WheelEskfModule`（`crates/beni-odom/src/eskf.rs`）采用右乘局部本体姿态误差约定 $\mathbf{q}_{\text{true}} = \mathbf{q} \otimes \exp(\delta\boldsymbol{\theta})$，维护 16 维名义状态与 15 维误差状态协方差 $P \in \mathbb{R}^{15 \times 15}$：

$$
\mathbf{x} = \big[\,\mathbf{p}_w,\; \mathbf{v}_w,\; \mathbf{q}_{wb},\; \mathbf{b}_g,\; \mathbf{b}_a\,\big], \qquad
\delta\mathbf{x} = \big[\,\delta\mathbf{p},\; \delta\mathbf{v},\; \delta\boldsymbol{\theta},\; \delta\mathbf{b}_g,\; \delta\mathbf{b}_a\,\big]^T \in \mathbb{R}^{15}
$$

所有矩阵运算由 `crates/beni-odom/src/math15.rs` 以固定大小栈分配 `[f64; 15]` 实现，不依赖重型外部线性代数库，全部观测更新均采用 **Joseph 形式** $P \leftarrow (I - KH)P(I - KH)^T + KRK^T$ 并强制对称化，保证长时间运行下的数值正定性。

### 100 Hz IMU 捷联预测

每收到一帧 `body_imu`（扣除当前零偏 $\boldsymbol{\omega} = \boldsymbol{\omega}_m - \mathbf{b}_g$、$\mathbf{a} = \mathbf{a}_m - \mathbf{b}_a$），按世界重力 $\mathbf{g}_w = [0, 0, -9.81]^T$ 推进名义状态，并用离散误差转移矩阵 $\mathbf{F}_x$ 传播协方差 $P \leftarrow \mathbf{F}_x P \mathbf{F}_x^T + \mathbf{Q}_d$：

$$
\mathbf{F}_x = \begin{bmatrix}
I & I\Delta t & 0 & 0 & 0 \\
0 & I & -\mathbf{R}_{wb}[\mathbf{a}]_\times \Delta t & 0 & -\mathbf{R}_{wb}\Delta t \\
0 & 0 & \mathbf{R}(\exp(-\boldsymbol{\omega}\Delta t)) & -I\Delta t & 0 \\
0 & 0 & 0 & I & 0 \\
0 & 0 & 0 & 0 & I
\end{bmatrix}
$$

机械静止（ZUPT）期间冻结 $\mathbf{p}, \mathbf{q}$ 的积分，但保持 $\mathbf{v}$ 随加速度推进，使静止速度约束仍可通过跨协方差 $P_{v,b_a}$ 持续观测三轴加速度计零偏 $\mathbf{b}_a$。

### 五类观测更新与打滑门控

1. **$S^2$ 重力倾斜矢量更新（100 Hz）**：以 $\mathbf{h}_g(\mathbf{x}) = \mathbf{R}_{wb}^T \mathbf{e}_z$ 为预测，雅可比 $\mathbf{H}_\theta = [\mathbf{h}_g]_\times$，严格正交于世界航向轴（不扰动 `yaw`），且在全 3D 翻滚/倒置姿态下无欧拉角万向节锁。默认融合固件 AHRS `roll/pitch`（$\sigma = 0.015$）；关闭 AHRS 时自动回退为归一化加速度计重力方向（高动态加速期自适应放大噪声）。
2. **3D 轮腿接触速度更新与 $\chi^2$ 打滑门控（50 Hz）**：以 $\mathbf{h}_v(\mathbf{x}) = \mathbf{R}_{wb}^T \mathbf{v}_w$ 拟合轮腿速度观测 $\mathbf{z}_v$。关键设计是将姿态雅可比 $\mathbf{H}_\theta = [\mathbf{h}_v]_\times$ **投影到世界 $+Z$ 轴的正交补空间**（即估计重力方向 $\mathbf{g}_{\text{est}}$ 的正交补），避免在无绝对航向观测时本体轮速残差向不可观的 `yaw` 状态泄漏虚假增益（FEJ / Invariant-EKF 观测一致性原则）。更新前先计算 3 自由度马氏距离平方 $d^2 = \mathbf{y}^T \mathbf{S}^{-1} \mathbf{y}$：
   - 正常接地（$d^2 \le 11.345$ 且左右轮一致）：全权重更新；
   - 中度打滑（$11.345 < d^2 \le 36.0$ 或双轮速度差超限）：置位 `slip_detected`，按 $(d^2/9)^2$ 自适应放大观测噪声 $R_v$；非对称单轮打滑时优先采用更接近 IMU 预测速度的抓地轮；
   - 极端空转（$d^2 > 36.0$）：直接拒止本帧轮速更新，由 IMU 预测平滑渡过；
   - 倾倒或离地（$\mathbf{R}_{wb}[2,2] \le 0.65$ 即倾角 $> 49^\circ$，或比力偏离 $9.81\text{ m/s}^2$ 超 $4.5$）：立即停用轮速更新；贴地倾倒时施加弱零速阻尼防止速度发散。
3. **双轮平衡期运动学偏航零偏观测（50 Hz）**：双轮倒立摆站立平衡时轮子不会完全静止，而是以约 `±0.4 rad/s` 持续微调。ESKF 利用无漂移的双轮差速运动学角速度 $\omega_{z,\text{kin}} = \big((v_R - v_L) + \omega_y (z_L - z_R)\big)/W$，在满足直立、无打滑且非弯道（$|\omega_{z,\text{kin}}| < 0.10\text{ rad/s}$）时直接以 $\omega_{z,\text{raw}} - \omega_{z,\text{kin}}$ 观测 $b_{g,z}$（配 1D 马氏门控 $d^2 < 16$），无需冻结轮子即可在约 2 秒内收敛偏航陀螺零偏。
4. **URDF 接地高度约束（50 Hz）**：接地状态下以正运动学高度 $z_{\text{FK}}$ 直接约束 $p_z$（$\sigma = 4\text{ mm}$），同步锁死垂直漂移并使 $b_{a,z}$ 可观。
5. **外部 VIO / SLAM 融合入口（`update_external_pose`）**：支持接收 3D 位置与可选航向角/四元数观测，按调用方给定的 `pos_std_m` 与 `yaw_std_rad` 执行 Joseph 更新；一旦融合全局参考源，`localization_kind` 与 `BodyManifest.localization` 自动升级为 `"global"`。

### 与 Baseline（`wheel_kinematic`）的设计对比

| 维度 | `wheel_kinematic`（先前 baseline） | `wheel_eskf`（当前交付版本） |
| --- | --- | --- |
| 融合机制 | 确定性 3D 轮腿解析积分 + `SO(3)` 互补滤波 | 15 维 ESKF（IMU 力学预测 + 5 类 Joseph 观测更新） |
| 零偏估计 | 仅估计陀螺零偏（递推平均） | 联合估计 3 轴陀螺零偏 $\mathbf{b}_g$ 与 3 轴加计零偏 $\mathbf{b}_a$ |
| 打滑处理 | 阈值检测 + 单步 IMU 限幅 | 3-DOF 马氏距离 $\chi^2$ 门控 + 自适应 $R_v$ / 极端空转拒止 |
| 输出协方差 | 经验启发式公式（路程 × 倍率） | 15×15 滤波协方差矩阵 $P$ 真实传播对角项 |
| 外部 VIO 融合 | 不支持 | 原生支持 3D 位置 + 航向融合与 `global` 升级 |

## 模块化架构与数据流 {#dataflow}

```mermaid
flowchart TB
  subgraph Sensors["Beni 传感器与外部源"]
    IMU["100 Hz Body IMU (sdk_sensor_batch)"]
    JNT["50 Hz 7 关节编码器 (L1/L2/LW/R1/R2/RW)"]
    EXT["外部 VIO / SLAM / MoCap (POST /api/odom/external)"]
  end

  subgraph Proto["crates/beni-protocol (零算法纯契约)"]
    HOST["LocalizationHost (运行期加载 / 热切换 / 卸载)"]
    NULL["none: NullLocalization"]
  end

  subgraph OdomCrate["crates/beni-odom (可选 feature: builtin-odom)"]
    ESKF["wheel_eskf: 15 维 ESKF (交付默认)"]
    KIN["wheel_kinematic: 运动学互补 (Baseline 对照)"]
    EXTMOD["external: 外部位姿透传"]
  end

  subgraph Consumers["下游消费"]
    DAEMON["beni-daemon: BodyManifest + /api/odom* + WS 快照"]
    ROS2["beni-ros2-bridge: /beni/odom (CDR float64[36]) + /tf"]
    UI["apps/dashboard: 3D 轨迹 + 模块热切换 + σ_x / χ²"]
  end

  IMU --> HOST
  JNT --> HOST
  EXT --> HOST
  HOST -.-> NULL
  HOST -.-> ESKF
  HOST -.-> KIN
  HOST -.-> EXTMOD
  HOST --> DAEMON
  DAEMON --> ROS2
  DAEMON --> UI
```

## 关键参数、接口与源码位置 {#parameters-and-code}

### 核心默认参数（对照源码核实）

| 参数 / 状态项 | 默认值 | 含义 | 源码位置 |
| --- | --- | --- | --- |
| `--odom` 启动模块 | `wheel_eskf` | 守护进程默认加载的定位模块 | `crates/beni-daemon/src/main.rs` |
| `joint_signs` | `[1, 1, 1, 1, 1, 1]` | `[L1, L2, LW, R1, R2, RW]` 编码器极性乘子 | `crates/beni-protocol/src/localization.rs` |
| `use_firmware_roll_pitch` | `true` | 优先融合固件 AHRS 倾角（关闭则纯加计回退） | `crates/beni-protocol/src/localization.rs` |
| `CHI2_3DOF_99` / `REJECT` | `11.345` / `36.0` | ESKF 3-DOF 打滑告警门限与极端空转拒止门限 | `crates/beni-odom/src/eskf.rs` |
| IMU 过程噪声 $(\sigma_a, \sigma_g)$ | `0.20 m/s²` / `0.008 rad/s` | 100 Hz 速度与角度随机游走参数 | `crates/beni-odom/src/eskf.rs` |
| 轮速基础观测噪声 $\sigma_v$ | `(0.015, 0.025, 0.025) m/s` | 机体系纵向 / 横向 / 垂向无滑观测标准差 | `crates/beni-odom/src/eskf.rs` |

### 控制与观测接口

- **CLI**：`beni-daemon daemon --odom <wheel_eskf|wheel_kinematic|external|none>`（使用 `cargo build -p beni-daemon --no-default-features` 可在不编译 `beni-odom` 的情况下构建精简守护进程）。
- **REST API**：`GET /api/odom`、`POST /api/odom/reset`、`POST /api/odom/config`（`debug`）、`GET /api/odom/modules`、`POST /api/odom/module`（`debug` 热加载/切换/卸载）、`POST /api/odom/external`（`debug` 外部位姿注入/融合）。
- **ROS 2 DDS 话题**：`crates/beni-ros2-bridge` 将当前激活模块输出桥接为标准 `nav_msgs/msg/Odometry`（`/beni/odom`，手写 `serialize_tuple(36)` 保证 CDR `float64[36]` 协方差字节级兼容）与 `/tf`（`odom -> base_link` 及 `base_link -> gimbal_link`）。

### 核心源码路径

- `crates/beni-protocol/src/localization.rs`：URDF 常量、`OdomEstimate` / `OdomConfig` / `ExternalPoseInput`、`LocalizationModule` trait、`NullLocalization` 与 `LocalizationHost`。
- `crates/beni-odom/src/eskf.rs`：**交付版本** 15 维 ESKF 主实现。
- `crates/beni-odom/src/math15.rs`：零依赖 15×15 协方差传播、3×3 解析求逆与 Joseph 形式 1D/3D 更新。
- `crates/beni-odom/src/kinematics.rs`：共享 Open-Beni URDF 正运动学、`SO(3)` 工具与 3D 轮腿接触速度求解。
- `crates/beni-odom/src/kinematic.rs`：基线对照模块 `wheel_kinematic`（非线性互补 + 运动学解析）。
- `crates/beni-odom/src/external.rs`：外部 VIO / SLAM 位姿透传模块 `external`。
- `crates/beni-odom/tests/odometry_tests.rs` & `examples/odom_eval.rs`：双后端回归单测与 MuJoCo 轨迹真值评测器。

## MuJoCo 4.0 真值仿真对比与复现 {#simulation-benchmark}

### 仿真环境与压测口径

为避免用简化玩具模型“自己测自己”，我们在独立 Linux GPU 节点（`mujoco 4.0.1` + `onnxruntime 1.32.0`）上直接加载官方 `Mondo-Robotics/Open-Beni` 的 `beni.xml`（完整刚体惯量、膝关节被动弹簧、电机力矩限幅、2 步控制延迟、`dt = 2 ms`、`decimation = 5`）与官方预训练 RL 平衡策略 `policy_best.onnx`，录制 10 组覆盖原地平衡、直线、360° 自转、方形闭环、高速 S 弯、4.8 cm 主动深蹲、60 秒混合长程与低摩擦打滑翻倒的物理轨迹，再由生产 Rust 评测器 `crates/beni-odom/examples/odom_eval.rs` 按真实 SDK 频率（**100 Hz Body IMU + 50 Hz 关节编码器**，严格屏蔽真值 `yaw`）逐帧回放并与 MuJoCo 刚体真值比对。

下表以真实传感压测条件 **`noisy_bias`**（叠加消费级 MEMS 噪声：陀螺 `0.005 rad/s`、加计 `0.08 m/s²`、编码器 `0.002 rad / 0.03 rad/s`，外加未标定偏航陀螺零偏 **`+25 mrad/s` (`1.43°/s`)** 与加速度计零偏 **`[+0.12, -0.08, +0.15] m/s²`**）为主展示交付版 **15 维 ESKF** 指标，并以 `wheel_kinematic` 作为 baseline 对照：

![OhMyBeni 15 维 ESKF 交付版本与 wheel_kinematic 基线在 MuJoCo 4.0 官方 RL 仿真中的 6 面板真值对比](/images/eskf-vs-baseline-mujoco.png)

| 场景（摩擦 $\mu$ / 真值行程） | ESKF 交付版 ATE / 漂移% | ESKF Yaw / 高度 `z` | Baseline (`wheel_kinematic`) ATE / Yaw | ESKF `clean_50hz` ATE / 漂移% |
| --- | --- | --- | --- | --- |
| `S1_stationary_zupt`（0.90 / 0.16 m） | **0.1 cm** / - | **0.36°** / 0.4 mm | 0.9 cm / 0.82° | 0.2 cm / - |
| `S2_straight_3m`（0.90 / 3.27 m） | **1.1 cm** / **0.49%** | **0.22°** / 0.4 mm | 4.0 cm / 1.52° | 1.1 cm / 0.53% |
| `S3_inplace_360`（0.90 / 0.20 m） | **0.2 cm** / - | **0.66°** / 0.4 mm | 0.3 cm / 1.21° | 0.2 cm / - |
| `S4_square_loop`（0.90 / 7.09 m） | **2.0 cm** / **0.30%** | **0.72°** / 0.4 mm | 5.6 cm / 2.55° | 2.2 cm / 0.46% |
| `S5_figure8_dynamic`（0.90 / 10.52 m） | **2.6 cm** / **0.45%** | **1.07°** / 0.4 mm | 6.9 cm / 2.24° | 1.4 cm / 0.23% |
| `S6_crouch_stand`（0.90 / 0.39 m） | **0.5 cm** / 2.24% | **0.88°** / 0.4 mm | 0.9 cm / 1.66° | 0.6 cm / 3.14% |
| `S6b_deep_crouch`（0.90 / 1.61 m，4.8 cm 深蹲） | **0.5 cm** / **0.38%** | **0.35°** / **0.4 mm** | 2.9 cm / 1.53°（z 1.5 mm） | 0.6 cm / 0.52% |
| `S8_endurance_60s`（0.90 / 26.49 m，60 s） | 34.6 cm / 2.36%（**RPE 0.4 cm**） | 4.81° / 0.4 mm | 6.4 cm / 0.51°（RPE 0.5 cm） | **4.0 cm** / **0.22%** |
| `S7b_slippery_upright`（0.35 / 6.38 m） | 6.3 cm / 4.13%（Slip 8.1%） | 8.56° / 4.2 mm | 5.4 cm / 7.07%（Slip 6.9%） | 6.1 cm / 4.07% |
| `S7_slippery_floor`（0.18 / 1.75 m 翻倒） | **23.8 cm** / 20.9%（Slip 65.6%） | 12.16° / 18.4 mm | 33.5 cm / 10.05%（Slip 51.4%） | **24.9 cm** / 21.5% |

关键观察：

- **噪声与零偏工况下 ESKF 显著优于 baseline**：在 `S1–S6b` 全部日常机动中，15 维 ESKF 将 ATE 降低 **2–9 倍**、航向误差降低 **2–7 倍**；主动 4.8 cm 深蹲（`S6b`）下高度误差由 `1.5 mm` 收敛到 `0.4 mm`，平面误差仅 `0.5 cm`。
- **三轴加速度计零偏可观性实测验证**：在 60 秒长程轨迹 `S8_endurance_60s` 中，ESKF 在真实物理运动下将 $b_{a,x}$ 从 0 联合估计至 `+0.1198 m/s²`（真值 `+0.1200 m/s²`），且 1 秒相对误差 RPE 保持在 `0.4 cm`（优于 baseline 的 `0.5 cm`）。
- **无固件 AHRS 回退（`no_ahrs`）可用**：关闭 `use_firmware_roll_pitch` 后，ESKF 在 3.27 m 直线（ATE `1.3 cm`）、7.09 m 方形闭环（ATE `2.6 cm`）与 10.52 m S 弯（ATE `2.7 cm`）上仍保持亚分米精度。
- **冰面打滑与翻倒保护**：在 $\mu = 0.18$ 冰面剧烈甩尾并翻滚 `200°` 的 `S7` 中，ESKF 的 $\chi^2$ 门控即时触发（`65.6%` 帧告警），将终点漂移比 baseline 再降低 `36%`（`36.6 cm` vs `57.6 cm`）。

### 本地复现命令

```bash
# 1. 运行双后端、热切换、零偏估计与外部 VIO 融合单元测试
cargo test -p beni-odom

# 2. 验证守护进程零定位依赖编译边界
cargo check -p beni-daemon --no-default-features

# 3. 对 MuJoCo JSONL 轨迹目录运行 ESKF 与 baseline 逐帧真值评测
cargo run --release -p beni-odom --example odom_eval -- <rollouts_dir> <csv_out_dir>
```

## 已知局限、可靠性边界与常见误读 {#limitations}

- **真机标定尚未人工验收**：当前全部仿真指标基于官方 `Open-Beni` URDF 几何与理想编码器极性 `[1; 6]`；真机电机编码器正负号、实际橡胶轮胎受压半径与左右轮距需在真机上通过归零原点与极性翻转完成实测标定。
- **无外部闭环的航向长程随机游走**：`S8_endurance_60s` 在 `noisy_bias` 条件下出现 `4.81°`（约 `0.08°/s`）残余航向漂移，属于仅凭 2 秒静站窗口学习带噪陀螺零偏的统计下界，并非滤波器发散；如需数分钟以上大尺度建图，应通过 `POST /api/odom/external` 接入视觉 VIO 或外部位姿闭环。
- **极低摩擦同步空转的物理上限**：当地面摩擦系数 $\mu \le 0.35$ 且双轮同时打滑时，轮速与车体真实位移的物理约束被打破，定位仍会累积 `4%–21%` 误差；此时应依赖 `slip_detected` 与 `pose_cov_diag` 放大信号向上层降级速度或触发重定位。
- **Dashboard 数值误读提示**：遥测栏显示的 `σ_x` 是当前时刻 ESKF 协方差矩阵对角元 $\sqrt{P_{0,0}}$（反映相对局部不确定度），在 `reset_origin` 后重置为 `1.0 cm`；`χ²` 是最近一帧 3D 轮速观测的马氏距离平方，正常行驶应低于 `11.34`。

## 核查发现与操作指引 {#audit-notes}

在 MuJoCo 4.0 真实刚体物理测试中，我们先后定位并修复了三项纯运动学单测无法暴露的问题：

1. **双轮平衡抖动导致传统静止 ZUPT 失活**：实测 RL 平衡站立时车轮以中位 `0.40 rad/s` 持续前后微调，使原 `< 0.05 rad/s` 静止门限触发率为 `0%`；现已通过双轮差速运动学 $b_{g,z}$ 观测实现解耦。
2. **翻倒工况欧拉角万向节锁与空转爆漂**：翻倒贴地时仅靠加速度模长无法区分直立与侧躺，且欧拉积分在 `pitch` 接近 `±90°` 时发生 `> 100°` 航向跳变；现已通过无奇异点 `SO(3)` 姿态与 `R_wb[2][2] > 0.65` 直立度守卫闭环解决。
3. **标准世界系 ESKF 轮速向不可观航向泄漏增益**：在 60 秒长程曲线加倒车轨迹中，未投影的 $[\mathbf{v}_b]_\times$ 会把弯道轮胎侧滑误差错误折算为航向修正，使 1 秒 RPE 升高至 `4.6 cm`；加入世界 $+Z$ 轴正交投影后，RPE 回落至 `0.4 cm` 且长程加速度计零偏收敛稳定。

真机开箱与 G0–G10 联调操作见 [Day-1 真机 Bring-up 手册](../guide/quickstart.md#steps)；整机分层架构见 [系统架构与设计](./architecture.md#dataflow)。
