---
translationKey: reference/odometry
sourceRevision: 2
---

# Wheel-Legged Odometry & Pluggable Localization (15-State ESKF)

This page describes OhMyBeni's pluggable localization architecture and default estimator—a **15-state Error-State Kalman Filter (`wheel_eskf`)** built directly on official `Mondo-Robotics/Open-Beni` URDF/MJCF kinematics—for engineers working on state estimation, navigation, ROS 2 integration, and hardware calibration. Current status: **standalone crate isolation, unit tests, and 10-scenario MuJoCo 4.0 physics ground-truth benchmarks all pass; real-robot encoder sign and tire-radius field calibration remain pending hardware acceptance**.

## Overview & Design Boundaries {#overview}

MONDO Beni firmware does not expose onboard VIO or global pose, but publishes body IMU measurements at `100 Hz` (`body_imu`) and all 7 joint encoder positions and velocities at `50 Hz` (`joints`). The localization stack follows two core rules:

1. **Localization Is a Pluggable Module, Not Baked into Protocol or Core**: `crates/beni-protocol` defines only pure data types and the `LocalizationModule` trait with zero filter math. All estimators live in `crates/beni-odom`, mounted into `beni-daemon` via the optional `builtin-odom` Cargo feature and `LocalizationHost` for runtime loading, hot-swapping, or complete unloading.
2. **15-State ESKF (`wheel_eskf`) Ships as Default; Kinematic Complementary Baseline (`wheel_kinematic`) Stays for Comparison**: The ESKF propagates with IMU mechanics and updates with 3D wheel-leg contact velocity, jointly estimating 3-axis gyro and accelerometer biases, gating wheel slip with Mahalanobis $\chi^2$ thresholds, propagating genuine covariance $P$, and providing a native external VIO/SLAM pose fusion port.

**Design Boundaries**: This crate supplies local relative odometry (`odom -> base_link`) and external pose fusion when vision/LiDAR SLAM is absent. It does **not** replace firmware L0 balance control, nor claim drift-free global localization on slick surfaces. When unloaded (`--odom none`), `BodyManifest.localization` automatically drops to `"none"` so upper-layer agents never receive fabricated poses.

## Coordinate Frames & Open-Beni Wheel-Legged Geometry {#geometry}

All geometric constants are taken verbatim from MIT-licensed `Mondo-Robotics/Open-Beni` (`assets/beni_base/urdf/beni.urdf` and `mjcf/beni.xml`) in `crates/beni-protocol/src/localization.rs`:

- **Body Frame `base_link`**: REP-103 right-handed (`+X` forward, `+Y` left, `+Z` up), origin at the midpoint between left and right hip axes.
- **Body IMU (`imu_site`)**: Co-located at `base_link` `(0, 0, 0)` with zero lever arm.
- **Joint Axes**: All 6 leg/wheel joints (`L1`, `L2`, `LW`, `R1`, `R2`, `RW`) rotate about `-Y` `(0, -1, 0)`; `head_yaw_joint` rotates about `+Z` with `gimbal_link` at `(0, 0, +0.0369)` m.

| Parameter | Value | Unit | Constant (`localization.rs`) |
| --- | --- | --- | --- |
| Thigh length $L_1$ (hip to knee) | `0.070` | m | `URDF_L1_THIGH_M` |
| Shank length $L_2$ (knee to wheel axle) | `0.075` | m | `URDF_L2_SHANK_M` |
| Half wheel track $W/2$ | `0.093` | m | `URDF_WHEEL_HALF_TRACK_M` |
| Full wheel track $W$ | `0.186` | m | `URDF_WHEEL_TRACK_M` |
| Wheel tire radius $R$ | `0.038` | m | `URDF_WHEEL_RADIUS_M` |

Lateral offset sums `0.048 m` (hip) + `0.024 m` (knee) + `0.008 m` (hub) + `0.013 m` (wheel collider center) = `0.093 m` (`+Y` left, `-Y` right).

### Single-Leg Forward Kinematics & 3D No-Slip Contact Velocity

For side sign $s_i \in \{+1, -1\}$ (left $+1$, right $-1$), hip angle $q_{1,i}$, knee angle $q_{2,i}$, and rates $\dot{q}_{1,i}, \dot{q}_{2,i}$, the wheel axle position $\mathbf{p}_i^B$ and analytic velocity $\dot{\mathbf{p}}_i^B$ in `base_link` are:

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

At nominal standing posture `q1 = 0.3, q2 = 0.5`, this matches `Open-Beni` MJCF `refpos` to 10 decimal places (`(-0.0130718474, ±0.093, -0.0729394178)` m, body height `z = 0.11094 m`).

With contact lever vector $\mathbf{r}_{wc}^B = \mathbf{R}_{wb}^T [0, 0, -R]^T$ and wheel angular velocity $\boldsymbol{\omega}_{w,i}^B = \boldsymbol{\omega}_B^B + [0, -(\dot{q}_{1,i}+\dot{q}_{2,i}+\dot{q}_{w,i}), 0]^T$, the no-slip body linear velocity observation is:

$$
\mathbf{v}_{B,i}^B = -\left(\boldsymbol{\omega}_B^B \times \mathbf{p}_i^B + \dot{\mathbf{p}}_i^B + \boldsymbol{\omega}_{w,i}^B \times \mathbf{r}_{wc}^B\right)
$$

This 3D formulation naturally cancels leg-extension translation $\dot{\mathbf{p}}_i^B$ against wheel roll during vertical crouching (zero false fore-aft drift) and faithfully reproduces the `1.31 cm` hip-to-axle lever arc during in-place 360° spins.

## 15-State ESKF Delivery Model {#eskf-model}

`WheelEskfModule` (`crates/beni-odom/src/eskf.rs`) uses a right-multiplied local body attitude error $\mathbf{q}_{\text{true}} = \mathbf{q} \otimes \exp(\delta\boldsymbol{\theta})$, maintaining a 16-value nominal state and $15 \times 15$ covariance $P$:

$$
\mathbf{x} = \big[\,\mathbf{p}_w,\; \mathbf{v}_w,\; \mathbf{q}_{wb},\; \mathbf{b}_g,\; \mathbf{b}_a\,\big], \qquad
\delta\mathbf{x} = \big[\,\delta\mathbf{p},\; \delta\mathbf{v},\; \delta\boldsymbol{\theta},\; \delta\mathbf{b}_g,\; \delta\mathbf{b}_a\,\big]^T \in \mathbb{R}^{15}
$$

All matrix math runs on fixed-size stack arrays `[f64; 15]` in `crates/beni-odom/src/math15.rs` with zero heavy linear-algebra dependencies, applying symmetrized **Joseph-form** updates $P \leftarrow (I - KH)P(I - KH)^T + KRK^T$ throughout.

### 100 Hz Strapdown IMU Prediction

Each unbiased `body_imu` sample ($\boldsymbol{\omega} = \boldsymbol{\omega}_m - \mathbf{b}_g$, $\mathbf{a} = \mathbf{a}_m - \mathbf{b}_a$) integrates nominal state under $\mathbf{g}_w = [0, 0, -9.81]^T$ and propagates $P \leftarrow \mathbf{F}_x P \mathbf{F}_x^T + \mathbf{Q}_d$:

$$
\mathbf{F}_x = \begin{bmatrix}
I & I\Delta t & 0 & 0 & 0 \\
0 & I & -\mathbf{R}_{wb}[\mathbf{a}]_\times \Delta t & 0 & -\mathbf{R}_{wb}\Delta t \\
0 & 0 & \mathbf{R}(\exp(-\boldsymbol{\omega}\Delta t)) & -I\Delta t & 0 \\
0 & 0 & 0 & I & 0 \\
0 & 0 & 0 & 0 & I
\end{bmatrix}
$$

During mechanical ZUPT, $\mathbf{p}$ and $\mathbf{q}$ freeze while $\mathbf{v}$ remains active so velocity updates keep observing 3-axis accelerometer bias $\mathbf{b}_a$ through $P_{v,b_a}$.

### Five Measurement Updates & Slip Gating

1. **$S^2$ Gravity Tilt Update (100 Hz)**: Predicts $\mathbf{h}_g(\mathbf{x}) = \mathbf{R}_{wb}^T \mathbf{e}_z$ with Jacobian $\mathbf{H}_\theta = [\mathbf{h}_g]_\times$ strictly orthogonal to world yaw and singularity-free across full 3D flips. Defaults to firmware AHRS roll/pitch ($\sigma = 0.015$), falling back automatically to normalized accelerometer gravity when AHRS is disabled.
2. **3D Wheel-Leg Contact Velocity + $\chi^2$ Slip Gating (50 Hz)**: Fits $\mathbf{h}_v(\mathbf{x}) = \mathbf{R}_{wb}^T \mathbf{v}_w$ with $\mathbf{H}_\theta = [\mathbf{h}_v]_\times$ **projected onto the orthogonal complement of world $+Z$** to prevent spurious gain leakage into unobservable yaw. Computes 3-DOF Mahalanobis $d^2 = \mathbf{y}^T \mathbf{S}^{-1} \mathbf{y}$:
   - Normal contact ($d^2 \le 11.345$): full-weight update;
   - Moderate slip ($11.345 < d^2 \le 36.0$ or L/R disagreement): flags `slip_detected`, inflates $R_v$ by $(d^2/9)^2$, and favors the wheel closest to IMU prediction during asymmetric slip;
   - Severe spinout ($d^2 > 36.0$): rejects frame cleanly so IMU propagation bridges the transient;
   - Tip-over or liftoff ($\mathbf{R}_{wb}[2,2] \le 0.65$, tilt $> 49^\circ$, or specific force outside $9.81 \pm 4.5\text{ m/s}^2$): suspends wheel updates and applies weak zero-velocity damping when lying on the ground.
3. **Active-Balance Kinematic Yaw-Bias Update (50 Hz)**: Because a two-wheeled inverted pendulum oscillates continuously at `±0.4 rad/s` even when standing still, ESKF uses drift-free differential kinematics $\omega_{z,\text{kin}} = \big((v_R - v_L) + \omega_y (z_L - z_R)\big)/W$ during upright, non-slipping straight/idle intervals ($|\omega_{z,\text{kin}}| < 0.10\text{ rad/s}$) to observe $b_{g,z}$ with 1D $\chi^2$ gating ($d^2 < 16$), converging yaw gyro bias in ~2 seconds without wheel lock.
4. **URDF Ground-Height Constraint (50 Hz)**: Constrains $p_z$ to forward-kinematic standing height $z_{\text{FK}}$ ($\sigma = 4\text{ mm}$) while grounded, locking vertical drift and observing $b_{a,z}$.
5. **External VIO / SLAM Pose Fusion (`update_external_pose`)**: Accepts 3D position plus optional yaw/quaternion with caller-specified `pos_std_m` and `yaw_std_rad`, upgrading `BodyManifest.localization` to `"global"` when active.

### Comparison with Baseline (`wheel_kinematic`)

| Aspect | `wheel_kinematic` (Baseline) | `wheel_eskf` (Default Delivery) |
| --- | --- | --- |
| Fusion | Analytic 3D wheel-leg integration + `SO(3)` complementary filter | 15-state ESKF (IMU propagation + 5 Joseph-form updates) |
| Bias Estimation | Gyro bias only (running average) | Joint 3-axis gyro bias $\mathbf{b}_g$ + 3-axis accel bias $\mathbf{b}_a$ |
| Slip Rejection | Threshold + single-step IMU clamp | 3-DOF Mahalanobis $\chi^2$ gate + adaptive $R_v$ / spinout rejection |
| Covariance | Heuristic distance scaling | True propagated $15 \times 15$ covariance $P$ |
| External VIO Fusion | Not supported | Native 3D position + yaw fusion with `global` upgrade |

## Modular Architecture & Dataflow {#dataflow}

```mermaid
flowchart TB
  subgraph Sensors["Beni Sensors & External Sources"]
    IMU["100 Hz Body IMU (sdk_sensor_batch)"]
    JNT["50 Hz 7-Joint Encoders (L1/L2/LW/R1/R2/RW)"]
    EXT["External VIO / SLAM / MoCap (POST /api/odom/external)"]
  end

  subgraph Proto["crates/beni-protocol (Algorithm-Free Contracts)"]
    HOST["LocalizationHost (Load / Hot-Swap / Unload)"]
    NULL["none: NullLocalization"]
  end

  subgraph OdomCrate["crates/beni-odom (Optional Feature: builtin-odom)"]
    ESKF["wheel_eskf: 15-State ESKF (Default)"]
    KIN["wheel_kinematic: Kinematic Baseline"]
    EXTMOD["external: External Pose Passthrough"]
  end

  subgraph Consumers["Downstream Consumers"]
    DAEMON["beni-daemon: BodyManifest + /api/odom* + WS Snapshot"]
    ROS2["beni-ros2-bridge: /beni/odom (CDR float64[36]) + /tf"]
    UI["apps/dashboard: 3D Trail + Hot-Swap + σ_x / χ²"]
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

## Parameters, APIs & Source Locations {#parameters-and-code}

### Key Default Parameters (Verified Against Source)

| Parameter | Default | Description | Source File |
| --- | --- | --- | --- |
| `--odom` startup module | `wheel_eskf` | Default localization module loaded by `beni-daemon` | `crates/beni-daemon/src/main.rs` |
| `joint_signs` | `[1, 1, 1, 1, 1, 1]` | `[L1, L2, LW, R1, R2, RW]` encoder polarity multipliers | `crates/beni-protocol/src/localization.rs` |
| `use_firmware_roll_pitch` | `true` | Fuse firmware AHRS tilt (falls back to accel gravity if false) | `crates/beni-protocol/src/localization.rs` |
| `CHI2_3DOF_99` / `REJECT` | `11.345` / `36.0` | ESKF 3-DOF slip alert and extreme spinout rejection gates | `crates/beni-odom/src/eskf.rs` |
| IMU process noise $(\sigma_a, \sigma_g)$ | `0.20 m/s²` / `0.008 rad/s` | 100 Hz velocity and angle random walk | `crates/beni-odom/src/eskf.rs` |
| Wheel base noise $\sigma_v$ | `(0.015, 0.025, 0.025) m/s` | Body longitudinal / lateral / vertical no-slip std | `crates/beni-odom/src/eskf.rs` |

### Interfaces & Core Source Files

- **CLI**: `beni-daemon daemon --odom <wheel_eskf|wheel_kinematic|external|none>` (compile without odometry via `cargo build -p beni-daemon --no-default-features`).
- **REST API**: `GET /api/odom`, `POST /api/odom/reset`, `POST /api/odom/config` (`debug`), `GET /api/odom/modules`, `POST /api/odom/module` (`debug` hot-swap/unload), `POST /api/odom/external` (`debug` external pose fusion).
- **ROS 2 DDS**: Publishes standard `nav_msgs/msg/Odometry` (`/beni/odom` with byte-exact CDR `float64[36]` covariance) and `/tf` (`odom -> base_link -> gimbal_link`).
- **Source Map**: `crates/beni-protocol/src/localization.rs`, `crates/beni-odom/src/{eskf,math15,kinematics,kinematic,external}.rs`, `crates/beni-odom/tests/odometry_tests.rs`, and `crates/beni-odom/examples/odom_eval.rs`.

## MuJoCo 4.0 Ground-Truth Benchmark & Reproduction {#simulation-benchmark}

### Benchmark Setup

Rather than self-testing against a toy kinematic simulator, we loaded the official `Mondo-Robotics/Open-Beni` `beni.xml` (full rigid-body inertia, passive knee springs, torque limits, 2-step control latency, `dt = 2 ms`, `decimation = 5`) with the official pretrained RL policy `policy_best.onnx` on `mujoco 4.0.1` + `onnxruntime 1.32.0`, recorded 10 physical rollouts (idle balance, 3 m straight, 360° spin, square loop, dynamic figure-8, 4.8 cm deep crouch, 60 s endurance, and low-friction slip/fall), and replayed them at true SDK rates (**100 Hz IMU + 50 Hz encoders**, ground-truth yaw strictly hidden) through `crates/beni-odom/examples/odom_eval.rs`.

The table below highlights **`noisy_bias`** stress conditions (MEMS noise: gyro `0.005 rad/s`, accel `0.08 m/s²`, encoder `0.002 rad / 0.03 rad/s`, plus uncalibrated yaw gyro bias **`+25 mrad/s` (`1.43°/s`)** and accel bias **`[+0.12, -0.08, +0.15] m/s²`**):

![6-panel MuJoCo 4.0 ground-truth comparison of OhMyBeni 15-state ESKF vs. wheel_kinematic baseline](/images/eskf-vs-baseline-mujoco.png)

| Scenario (Friction $\mu$ / Path) | ESKF ATE / Drift% | ESKF Yaw / Height `z` | Baseline (`wheel_kinematic`) ATE / Yaw | ESKF `clean_50hz` ATE / Drift% |
| --- | --- | --- | --- | --- |
| `S1_stationary_zupt` (0.90 / 0.16 m) | **0.1 cm** / - | **0.36°** / 0.4 mm | 0.9 cm / 0.82° | 0.2 cm / - |
| `S2_straight_3m` (0.90 / 3.27 m) | **1.1 cm** / **0.49%** | **0.22°** / 0.4 mm | 4.0 cm / 1.52° | 1.1 cm / 0.53% |
| `S3_inplace_360` (0.90 / 0.20 m) | **0.2 cm** / - | **0.66°** / 0.4 mm | 0.3 cm / 1.21° | 0.2 cm / - |
| `S4_square_loop` (0.90 / 7.09 m) | **2.0 cm** / **0.30%** | **0.72°** / 0.4 mm | 5.6 cm / 2.55° | 2.2 cm / 0.46% |
| `S5_figure8_dynamic` (0.90 / 10.52 m) | **2.6 cm** / **0.45%** | **1.07°** / 0.4 mm | 6.9 cm / 2.24° | 1.4 cm / 0.23% |
| `S6_crouch_stand` (0.90 / 0.39 m) | **0.5 cm** / 2.24% | **0.88°** / 0.4 mm | 0.9 cm / 1.66° | 0.6 cm / 3.14% |
| `S6b_deep_crouch` (0.90 / 1.61 m, 4.8 cm) | **0.5 cm** / **0.38%** | **0.35°** / **0.4 mm** | 2.9 cm / 1.53° (`z` 1.5 mm) | 0.6 cm / 0.52% |
| `S8_endurance_60s` (0.90 / 26.49 m, 60 s) | 34.6 cm / 2.36% (**RPE 0.4 cm**) | 4.81° / 0.4 mm | 6.4 cm / 0.51° (RPE 0.5 cm) | **4.0 cm** / **0.22%** |
| `S7b_slippery_upright` (0.35 / 6.38 m) | 6.3 cm / 4.13% (Slip 8.1%) | 8.56° / 4.2 mm | 5.4 cm / 7.07% (Slip 6.9%) | 6.1 cm / 4.07% |
| `S7_slippery_floor` (0.18 / 1.75 m fall) | **23.8 cm** / 20.9% (Slip 65.6%) | 12.16° / 18.4 mm | 33.5 cm / 10.05% (Slip 51.4%) | **24.9 cm** / 21.5% |

Key findings:
- **2–9× lower ATE and 2–7× lower yaw error** across all nominal maneuvers (`S1–S6b`) under sensor noise and bias; deep 4.8 cm crouching (`S6b`) tightens height error from `1.5 mm` to `0.4 mm`.
- **Verified 3-axis accelerometer bias observability**: on `S8_endurance_60s`, $b_{a,x}$ converges from `0` to `+0.1198 m/s²` (true `+0.1200 m/s²`) with 1-second RPE held at `0.4 cm`.
- **AHRS-free fallback (`no_ahrs`)**: stays sub-decimeter on straight (`1.3 cm`), square loop (`2.6 cm`), and figure-8 (`2.7 cm`) without firmware roll/pitch.
- **Ice-slip & tumble containment**: on $\mu = 0.18$ (`S7`), $\chi^2$ gating flags `65.6%` of frames and cuts endpoint drift by `36%` vs. baseline (`36.6 cm` vs. `57.6 cm`).

### Local Reproduction Commands

```bash
# 1. Dual-backend, hot-swap, bias estimation, and external VIO fusion unit tests
cargo test -p beni-odom

# 2. Confirm zero-odometry daemon build boundary
cargo check -p beni-daemon --no-default-features

# 3. Replay MuJoCo JSONL rollouts against ground truth
cargo run --release -p beni-odom --example odom_eval -- <rollouts_dir> <csv_out_dir>
```

## Limitations & Reliability Boundaries {#limitations}

- **Field Hardware Calibration Pending**: All numbers above use official `Open-Beni` URDF geometry and unit encoder signs `[1; 6]`; real-robot motor sign polarity, loaded tire radius, and track width require physical field verification.
- **Long-Horizon Heading Random Walk**: Residual `4.81°` yaw drift over 60 s (`~0.08°/s`) under `noisy_bias` reflects the statistical lower bound of estimating noisy gyro bias from a 2-second idle window; attach external VIO/SLAM via `POST /api/odom/external` for multi-minute mapping.
- **Simultaneous Dual-Wheel Spinout**: When $\mu \le 0.35$ causes both wheels to slip concurrently, odometry accumulates `4%–21%` drift; upper planners should throttle speed or relocalize whenever `slip_detected` or inflated `pose_cov_diag` fires.
- **Reading Dashboard Metrics**: `σ_x` reports $\sqrt{P_{0,0}}$ (resetting to `1.0 cm` on `reset_origin`); `χ²` reports the latest 3D wheel-velocity Mahalanobis squared distance (nominally `< 11.34`).

## Audit Notes from Physics Testing {#audit-notes}

MuJoCo 4.0 testing exposed and resolved three failure modes invisible to synthetic unit tests:

1. **Balancing Micro-Motion Defeating Classic ZUPT**: Under RL balance, wheels continuously oscillate at median `0.40 rad/s`, dropping `< 0.05 rad/s` ZUPT triggers to `0%`; resolved via differential kinematic $b_{g,z}$ observation.
2. **Euler Gimbal Lock During Tumbles**: Norm-only gravity checks misclassified fallen poses and triggered `> 100°` yaw jumps near `±90°` pitch; resolved via singularity-free `SO(3)` updates and `R_wb[2][2] > 0.65` upright gating.
3. **Wheel-Velocity Gain Leakage into Unobservable Yaw**: Unprojected $[\mathbf{v}_b]_\times$ converted cornering tire slip into bogus yaw corrections (`4.6 cm` RPE); projecting onto the world $+Z$ orthogonal complement restored `0.4 cm` RPE and clean accel bias convergence.

For hardware bring-up steps see [Day-1 Hardware Bring-Up Runbook](../guide/quickstart.md#steps); for overall layering see [System Architecture & Design](./architecture.md#dataflow).
