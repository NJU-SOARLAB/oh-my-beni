//! Pluggable Localization Data Contract & Runtime Module Host.
//!
//! This module contains ONLY pure protocol DTOs, official Open-Beni URDF geometric constants,
//! the abstract `LocalizationModule` trait, the zero-cost `NullLocalization` (`none`) module,
//! and the runtime `LocalizationHost` plugin loader/registry.
//!
//! Concrete estimation algorithms (`wheel_kinematic`, `wheel_eskf`, `external`, future VIO/SLAM)
//! live strictly outside `beni-protocol` (e.g., in the optional `crates/beni-odom` crate or
//! external sidecar processes) and register dynamically with `LocalizationHost`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Official Open-Beni URDF geometric parameters (SI meters, `Mondo-Robotics/Open-Beni`).
pub const URDF_L1_THIGH_M: f64 = 0.070;
pub const URDF_L2_SHANK_M: f64 = 0.075;
pub const URDF_HIP_Y_M: f64 = 0.048;
pub const URDF_KNEE_Y_OFFSET_M: f64 = 0.024;
pub const URDF_WHEEL_JOINT_Y_OFFSET_M: f64 = 0.008;
pub const URDF_WHEEL_CONTACT_Y_OFFSET_M: f64 = 0.013;
pub const URDF_WHEEL_HALF_TRACK_M: f64 = URDF_HIP_Y_M
    + URDF_KNEE_Y_OFFSET_M
    + URDF_WHEEL_JOINT_Y_OFFSET_M
    + URDF_WHEEL_CONTACT_Y_OFFSET_M; // 0.093 m
pub const URDF_WHEEL_TRACK_M: f64 = URDF_WHEEL_HALF_TRACK_M * 2.0; // 0.186 m
pub const URDF_WHEEL_RADIUS_M: f64 = 0.038;
pub const URDF_HEAD_Z_M: f64 = 0.0369;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalizationKind {
    None,
    Relative,
    Global,
}

impl LocalizationKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Relative => "relative",
            Self::Global => "global",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalizationModuleInfo {
    pub id: String,
    pub display_name: String,
    pub kind: LocalizationKind,
    pub description: String,
    pub supports_external_fusion: bool,
    pub uses_covariance_filter: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OdomConfig {
    /// Wheel tire radius in meters (URDF default: 0.038 m).
    pub wheel_radius_m: f64,
    /// Center-to-center wheel track width in meters (URDF default: 0.186 m).
    pub track_width_m: f64,
    /// Thigh link length hip->knee in meters (URDF default: 0.070 m).
    pub l1_thigh_m: f64,
    /// Shank link length knee->wheel axle in meters (URDF default: 0.075 m).
    pub l2_shank_m: f64,
    /// Runtime sign multipliers for `[L1, L2, LW, R1, R2, RW]` to match firmware encoder polarity.
    pub joint_signs: [f64; 6],
    /// Use firmware AHRS roll/pitch from `body_imu.euler[0..2]` when available.
    pub use_firmware_roll_pitch: bool,
    /// Enable online stationary/kinematic gyro bias calibration & ZUPT.
    pub enable_zupt: bool,
}

impl Default for OdomConfig {
    fn default() -> Self {
        Self {
            wheel_radius_m: URDF_WHEEL_RADIUS_M,
            track_width_m: URDF_WHEEL_TRACK_M,
            l1_thigh_m: URDF_L1_THIGH_M,
            l2_shank_m: URDF_L2_SHANK_M,
            joint_signs: [1.0; 6],
            use_firmware_roll_pitch: true,
            enable_zupt: true,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ImuSampleInput {
    pub sample_ts_ns: u64,
    pub gyro: [f64; 3],  // rad/s in base_link
    pub accel: [f64; 3], // m/s^2 in base_link
    pub euler: [f64; 3], // [roll, pitch, yaw] rad from firmware AHRS
    pub online: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct JointSampleInput {
    pub sample_ts_ns: u64,
    pub position: [f64; 7], // [L1, L2, LW, R1, R2, RW, GIMY] rad
    pub velocity: [f64; 7], // rad/s
    pub online_mask: u8,
}

/// External localization observation (e.g., from VIO / SLAM / OptiTrack / AprilTag sidecar).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ExternalPoseInput {
    pub stamp_ns: u64,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// Optional orientation quaternion `[x, y, z, w]` in world frame.
    pub quat: Option<[f64; 4]>,
    /// Optional heading angle `yaw` (rad) if full quaternion is not provided.
    pub yaw: Option<f64>,
    /// 1-sigma position uncertainty in meters (default ~0.05 m for VIO).
    pub pos_std_m: f64,
    /// 1-sigma heading uncertainty in radians (default ~0.05 rad for VIO).
    pub yaw_std_rad: f64,
    /// Frame fidelity reported by the external source (`relative` or `global`).
    pub frame_kind: LocalizationKind,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct TrailPoint {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OdomEstimate {
    pub stamp_ns: u64,
    /// Active loadable module identifier (`wheel_eskf`, `wheel_kinematic`, `external`, `none`).
    pub module_id: String,
    /// Effective BodyManifest localization level (`none`, `relative`, `global`).
    pub localization_kind: String,
    /// Position of `base_link` in `odom` world frame (meters, REP-103).
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// Attitude of `base_link` in `odom` world frame (radians, ZYX roll/pitch/yaw).
    pub roll: f64,
    pub pitch: f64,
    pub yaw: f64,
    /// Unit quaternion `[x, y, z, w]` representing `R_wb`.
    pub quat: [f64; 4],
    /// Linear velocity of `base_link` expressed in `base_link` body frame (m/s).
    pub vx: f64,
    pub vy: f64,
    pub vz: f64,
    /// Bias-corrected angular velocity expressed in `base_link` body frame (rad/s).
    pub wx: f64,
    pub wy: f64,
    pub wz: f64,
    /// Cumulative traveled distance since reset (m).
    pub distance_traveled_m: f64,
    /// Online learned 3-axis gyro bias (rad/s).
    pub gyro_bias: [f64; 3],
    /// Online learned 3-axis accelerometer bias (m/s^2; populated by ESKF).
    pub accel_bias: [f64; 3],
    /// Kinematic / filter diagnostics.
    pub stationary: bool,
    pub grounded: bool,
    pub slip_detected: bool,
    pub yaw_rate_residual_rads: f64,
    pub wheel_vel_discrepancy_ms: f64,
    /// Squared Mahalanobis distance `y^T S^-1 y` of latest wheel velocity update (ESKF).
    pub mahalanobis_sq: f64,
    /// Diagonal pose covariance `[x, y, z, roll, pitch, yaw]` for ROS 2 `nav_msgs/Odometry`.
    pub pose_cov_diag: [f64; 6],
    /// Diagonal twist covariance `[vx, vy, vz, wx, wy, wz]` for ROS 2 `nav_msgs/Odometry`.
    pub twist_cov_diag: [f64; 6],
    pub imu_samples: u64,
    pub joint_samples: u64,
    pub trail: Vec<TrailPoint>,
}

/// Abstract interface implemented by every loadable localization module.
pub trait LocalizationModule: Send {
    fn info(&self) -> LocalizationModuleInfo;
    fn reset_origin(&mut self);
    fn set_config(&mut self, cfg: OdomConfig);
    fn config(&self) -> OdomConfig;
    fn update_imu(&mut self, sample: &ImuSampleInput);
    fn update_joints(&mut self, sample: &JointSampleInput);
    /// Ingest or fuse an external pose update (returns `true` if accepted).
    fn update_external_pose(&mut self, _pose: &ExternalPoseInput) -> bool {
        false
    }
    fn estimate(&self) -> OdomEstimate;
}

/// Built-in unloaded / disabled localization module (`id = "none"`).
pub struct NullLocalization {
    config: OdomConfig,
    last_stamp_ns: u64,
    imu_samples: u64,
    joint_samples: u64,
}

impl NullLocalization {
    pub fn info_static() -> LocalizationModuleInfo {
        LocalizationModuleInfo {
            id: "none".to_string(),
            display_name: "Disabled (None)".to_string(),
            kind: LocalizationKind::None,
            description: "No localization module loaded; BodyManifest reports localization=none."
                .to_string(),
            supports_external_fusion: false,
            uses_covariance_filter: false,
        }
    }

    pub fn new(config: OdomConfig) -> Self {
        Self {
            config,
            last_stamp_ns: 0,
            imu_samples: 0,
            joint_samples: 0,
        }
    }
}

impl LocalizationModule for NullLocalization {
    fn info(&self) -> LocalizationModuleInfo {
        Self::info_static()
    }

    fn reset_origin(&mut self) {}

    fn set_config(&mut self, cfg: OdomConfig) {
        self.config = cfg;
    }

    fn config(&self) -> OdomConfig {
        self.config.clone()
    }

    fn update_imu(&mut self, sample: &ImuSampleInput) {
        if sample.online {
            self.imu_samples += 1;
            self.last_stamp_ns = self.last_stamp_ns.max(sample.sample_ts_ns);
        }
    }

    fn update_joints(&mut self, sample: &JointSampleInput) {
        if (sample.online_mask & 0x3F) == 0x3F {
            self.joint_samples += 1;
            self.last_stamp_ns = self.last_stamp_ns.max(sample.sample_ts_ns);
        }
    }

    fn estimate(&self) -> OdomEstimate {
        OdomEstimate {
            stamp_ns: self.last_stamp_ns,
            module_id: "none".to_string(),
            localization_kind: "none".to_string(),
            x: 0.0,
            y: 0.0,
            z: 0.11,
            roll: 0.0,
            pitch: 0.0,
            yaw: 0.0,
            quat: [0.0, 0.0, 0.0, 1.0],
            vx: 0.0,
            vy: 0.0,
            vz: 0.0,
            wx: 0.0,
            wy: 0.0,
            wz: 0.0,
            distance_traveled_m: 0.0,
            gyro_bias: [0.0; 3],
            accel_bias: [0.0; 3],
            stationary: true,
            grounded: true,
            slip_detected: false,
            yaw_rate_residual_rads: 0.0,
            wheel_vel_discrepancy_ms: 0.0,
            mahalanobis_sq: 0.0,
            pose_cov_diag: [1e6; 6],
            twist_cov_diag: [1e6; 6],
            imu_samples: self.imu_samples,
            joint_samples: self.joint_samples,
            trail: vec![TrailPoint {
                x: 0.0,
                y: 0.0,
                z: 0.11,
                yaw: 0.0,
            }],
        }
    }
}

pub type ModuleFactory = Box<dyn Fn(OdomConfig) -> Box<dyn LocalizationModule> + Send + Sync>;

struct RegisteredFactory {
    info: LocalizationModuleInfo,
    factory: ModuleFactory,
}

/// Runtime pluggable localization host managing dynamic module registration, hot-swapping, and unloading.
pub struct LocalizationHost {
    factories: BTreeMap<String, RegisteredFactory>,
    active: Box<dyn LocalizationModule>,
    shared_config: OdomConfig,
}

impl Default for LocalizationHost {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalizationHost {
    pub fn new() -> Self {
        let mut host = Self {
            factories: BTreeMap::new(),
            active: Box::new(NullLocalization::new(OdomConfig::default())),
            shared_config: OdomConfig::default(),
        };
        host.register_factory(
            NullLocalization::info_static(),
            Box::new(|cfg| Box::new(NullLocalization::new(cfg))),
        );
        host
    }

    pub fn register_factory(&mut self, info: LocalizationModuleInfo, factory: ModuleFactory) {
        self.factories
            .insert(info.id.clone(), RegisteredFactory { info, factory });
    }

    pub fn available_modules(&self) -> Vec<LocalizationModuleInfo> {
        self.factories.values().map(|f| f.info.clone()).collect()
    }

    pub fn active_info(&self) -> LocalizationModuleInfo {
        self.active.info()
    }

    pub fn load(&mut self, module_id: &str) -> Result<LocalizationModuleInfo, String> {
        let entry = self.factories.get(module_id).ok_or_else(|| {
            let names: Vec<_> = self.factories.keys().cloned().collect();
            format!(
                "unknown localization module '{module_id}' (available: {})",
                names.join(", ")
            )
        })?;
        self.active = (entry.factory)(self.shared_config.clone());
        Ok(self.active.info())
    }

    pub fn unload(&mut self) -> LocalizationModuleInfo {
        self.active = Box::new(NullLocalization::new(self.shared_config.clone()));
        self.active.info()
    }

    pub fn reset_origin(&mut self) {
        self.active.reset_origin();
    }

    pub fn set_config(&mut self, cfg: OdomConfig) {
        self.shared_config = cfg.clone();
        self.active.set_config(cfg);
    }

    pub fn config(&self) -> OdomConfig {
        self.active.config()
    }

    pub fn update_imu(&mut self, sample: &ImuSampleInput) {
        self.active.update_imu(sample);
    }

    pub fn update_joints(&mut self, sample: &JointSampleInput) {
        self.active.update_joints(sample);
    }

    pub fn update_external_pose(&mut self, pose: &ExternalPoseInput) -> bool {
        self.active.update_external_pose(pose)
    }

    pub fn estimate(&self) -> OdomEstimate {
        self.active.estimate()
    }
}
