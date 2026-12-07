//! External pose pass-through module (`id = "external"`) for VIO / SLAM / MoCap sidecars.

use crate::kinematics::{quat_wxyz_from_rpy, rpy_from_quat_wxyz, wrap_pi};
use beni_protocol::{
    ExternalPoseInput, ImuSampleInput, JointSampleInput, LocalizationKind, LocalizationModule,
    LocalizationModuleInfo, OdomConfig, OdomEstimate, TrailPoint,
};
use std::collections::VecDeque;

const MAX_TRAIL_POINTS: usize = 2000;

/// Loadable external localization adapter (`id = "external"`).
/// Accepts poses pushed via `POST /api/odom/external` (or sidecar UDS/ROS2 bridge) without
/// running internal wheel dead-reckoning.
pub struct ExternalPoseModule {
    config: OdomConfig,
    frame_kind: LocalizationKind,
    last_stamp_ns: u64,
    x: f64,
    y: f64,
    z: f64,
    roll: f64,
    pitch: f64,
    yaw: f64,
    quat_xyzw: [f64; 4],
    vx: f64,
    vy: f64,
    vz: f64,
    gyro: [f64; 3],
    pos_var: f64,
    yaw_var: f64,
    distance_traveled_m: f64,
    imu_samples: u64,
    joint_samples: u64,
    trail: VecDeque<TrailPoint>,
    last_trail_pt: TrailPoint,
}

impl Default for ExternalPoseModule {
    fn default() -> Self {
        Self::new(OdomConfig::default())
    }
}

impl ExternalPoseModule {
    pub fn info_static() -> LocalizationModuleInfo {
        LocalizationModuleInfo {
            id: "external".to_string(),
            display_name: "External VIO / SLAM Sidecar".to_string(),
            kind: LocalizationKind::Relative,
            description: "Receives poses pushed from an external VIO / SLAM / MoCap process via /api/odom/external.".to_string(),
            supports_external_fusion: true,
            uses_covariance_filter: false,
        }
    }

    pub fn new(config: OdomConfig) -> Self {
        let origin = TrailPoint {
            x: 0.0,
            y: 0.0,
            z: 0.11,
            yaw: 0.0,
        };
        let mut trail = VecDeque::with_capacity(MAX_TRAIL_POINTS);
        trail.push_back(origin);
        Self {
            config,
            frame_kind: LocalizationKind::Relative,
            last_stamp_ns: 0,
            x: 0.0,
            y: 0.0,
            z: 0.11,
            roll: 0.0,
            pitch: 0.0,
            yaw: 0.0,
            quat_xyzw: [0.0, 0.0, 0.0, 1.0],
            vx: 0.0,
            vy: 0.0,
            vz: 0.0,
            gyro: [0.0; 3],
            pos_var: 0.05 * 0.05,
            yaw_var: 0.05 * 0.05,
            distance_traveled_m: 0.0,
            imu_samples: 0,
            joint_samples: 0,
            trail,
            last_trail_pt: origin,
        }
    }
}

impl LocalizationModule for ExternalPoseModule {
    fn info(&self) -> LocalizationModuleInfo {
        let mut info = Self::info_static();
        info.kind = self.frame_kind;
        info
    }

    fn reset_origin(&mut self) {
        self.x = 0.0;
        self.y = 0.0;
        self.yaw = 0.0;
        self.distance_traveled_m = 0.0;
        let pt = TrailPoint {
            x: 0.0,
            y: 0.0,
            z: self.z,
            yaw: 0.0,
        };
        self.trail.clear();
        self.trail.push_back(pt);
        self.last_trail_pt = pt;
    }

    fn set_config(&mut self, cfg: OdomConfig) {
        self.config = cfg;
    }

    fn config(&self) -> OdomConfig {
        self.config.clone()
    }

    fn update_imu(&mut self, sample: &ImuSampleInput) {
        if sample.online {
            self.imu_samples += 1;
            self.gyro = sample.gyro;
        }
    }

    fn update_joints(&mut self, sample: &JointSampleInput) {
        if (sample.online_mask & 0x3F) == 0x3F {
            self.joint_samples += 1;
        }
    }

    fn update_external_pose(&mut self, pose: &ExternalPoseInput) -> bool {
        let dt = if self.last_stamp_ns > 0 && pose.stamp_ns > self.last_stamp_ns {
            ((pose.stamp_ns - self.last_stamp_ns) as f64 * 1e-9).clamp(1e-4, 2.0)
        } else {
            0.0
        };
        if dt > 0.0 {
            let dx = pose.x - self.x;
            let dy = pose.y - self.y;
            let dz = pose.z - self.z;
            self.distance_traveled_m += (dx * dx + dy * dy).sqrt();
            let (sy, cy) = self.yaw.sin_cos();
            let vwx = dx / dt;
            let vwy = dy / dt;
            self.vx = cy * vwx + sy * vwy;
            self.vy = -sy * vwx + cy * vwy;
            self.vz = dz / dt;
        }
        self.x = pose.x;
        self.y = pose.y;
        self.z = pose.z;
        if let Some([qx, qy, qz, qw]) = pose.quat {
            let (r, p, y) = rpy_from_quat_wxyz([qw, qx, qy, qz]);
            self.roll = r;
            self.pitch = p;
            self.yaw = y;
            self.quat_xyzw = [qx, qy, qz, qw];
        } else if let Some(yaw) = pose.yaw {
            self.yaw = wrap_pi(yaw);
            let q = quat_wxyz_from_rpy(self.roll, self.pitch, self.yaw);
            self.quat_xyzw = [q[1], q[2], q[3], q[0]];
        }
        self.pos_var = (pose.pos_std_m.max(1e-3)).powi(2);
        self.yaw_var = (pose.yaw_std_rad.max(1e-3)).powi(2);
        self.frame_kind = if pose.frame_kind == LocalizationKind::None {
            LocalizationKind::Relative
        } else {
            pose.frame_kind
        };
        self.last_stamp_ns = pose.stamp_ns;

        let d_last = ((self.x - self.last_trail_pt.x).powi(2)
            + (self.y - self.last_trail_pt.y).powi(2))
        .sqrt();
        let dyaw = wrap_pi(self.yaw - self.last_trail_pt.yaw).abs();
        if d_last >= 0.025 || dyaw >= 0.14 {
            let pt = TrailPoint {
                x: self.x,
                y: self.y,
                z: self.z,
                yaw: self.yaw,
            };
            if self.trail.len() >= MAX_TRAIL_POINTS {
                self.trail.pop_front();
            }
            self.trail.push_back(pt);
            self.last_trail_pt = pt;
        }
        true
    }

    fn estimate(&self) -> OdomEstimate {
        OdomEstimate {
            stamp_ns: self.last_stamp_ns,
            module_id: "external".to_string(),
            localization_kind: self.frame_kind.as_str().to_string(),
            x: self.x,
            y: self.y,
            z: self.z,
            roll: self.roll,
            pitch: self.pitch,
            yaw: self.yaw,
            quat: self.quat_xyzw,
            vx: self.vx,
            vy: self.vy,
            vz: self.vz,
            wx: self.gyro[0],
            wy: self.gyro[1],
            wz: self.gyro[2],
            distance_traveled_m: self.distance_traveled_m,
            gyro_bias: [0.0; 3],
            accel_bias: [0.0; 3],
            stationary: self.vx.hypot(self.vy) < 0.01,
            grounded: true,
            slip_detected: false,
            yaw_rate_residual_rads: 0.0,
            wheel_vel_discrepancy_ms: 0.0,
            mahalanobis_sq: 0.0,
            pose_cov_diag: [
                self.pos_var,
                self.pos_var,
                self.pos_var,
                0.002,
                0.002,
                self.yaw_var,
            ],
            twist_cov_diag: [0.02, 0.02, 0.02, 0.005, 0.005, 0.005],
            imu_samples: self.imu_samples,
            joint_samples: self.joint_samples,
            trail: self.trail.iter().copied().collect(),
        }
    }
}
