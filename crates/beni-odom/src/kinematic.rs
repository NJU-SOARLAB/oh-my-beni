//! Lightweight loadable localization module: SO(3) Nonlinear Complementary Filter +
//! 3D Open-Beni URDF Wheel-Legged Kinematics + Online Recursive Kinematic Gyro-Bias Observer.

use crate::kinematics::{
    cross, mat3_mul_vec, quat_from_rotvec, quat_mul, quat_normalize, quat_wxyz_from_rpy,
    rot_from_quat_wxyz, rpy_from_quat_wxyz, solve_wheel_contacts, wrap_pi,
};
use beni_protocol::{
    ImuSampleInput, JointSampleInput, LocalizationKind, LocalizationModule,
    LocalizationModuleInfo, OdomConfig, OdomEstimate, TrailPoint,
};
use std::collections::VecDeque;

const MAX_TRAIL_POINTS: usize = 2000;

/// Loadable nonlinear complementary + 3D URDF wheel-legged odometry backend (`id = "wheel_kinematic"`).
pub struct WheelKinematicModule {
    config: OdomConfig,
    last_imu_ts_ns: Option<u64>,
    last_joint_ts_ns: Option<u64>,
    last_stamp_ns: u64,
    x: f64,
    y: f64,
    z: f64,
    q_wb: [f64; 4], // [w, x, y, z]
    roll: f64,
    pitch: f64,
    yaw: f64,
    vx: f64,
    vy: f64,
    vz: f64,
    raw_gyro: [f64; 3],
    gyro_corr: [f64; 3],
    gyro_bias: [f64; 3],
    last_accel: [f64; 3],
    last_accel_norm: f64,
    distance_traveled_m: f64,
    stationary: bool,
    stationary_dur_s: f64,
    grounded: bool,
    slip_detected: bool,
    yaw_rate_residual_rads: f64,
    wheel_vel_discrepancy_ms: f64,
    imu_samples: u64,
    joint_samples: u64,
    bias_z_samples: u64,
    trail: VecDeque<TrailPoint>,
    last_trail_pt: TrailPoint,
}

impl Default for WheelKinematicModule {
    fn default() -> Self {
        Self::new(OdomConfig::default())
    }
}

impl WheelKinematicModule {
    pub fn info_static() -> LocalizationModuleInfo {
        LocalizationModuleInfo {
            id: "wheel_kinematic".to_string(),
            display_name: "Wheel-Legged Kinematic + SO(3) Complementary".to_string(),
            kind: LocalizationKind::Relative,
            description: "Lightweight deterministic 3D URDF wheel-legged kinematics + SO(3) tilt filter + online kinematic gyro-Z bias observer.".to_string(),
            supports_external_fusion: false,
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
            last_imu_ts_ns: None,
            last_joint_ts_ns: None,
            last_stamp_ns: 0,
            x: 0.0,
            y: 0.0,
            z: 0.11,
            q_wb: [1.0, 0.0, 0.0, 0.0],
            roll: 0.0,
            pitch: 0.0,
            yaw: 0.0,
            vx: 0.0,
            vy: 0.0,
            vz: 0.0,
            raw_gyro: [0.0; 3],
            gyro_corr: [0.0; 3],
            gyro_bias: [0.0; 3],
            last_accel: [0.0, 0.0, 9.81],
            last_accel_norm: 9.81,
            distance_traveled_m: 0.0,
            stationary: true,
            stationary_dur_s: 0.0,
            grounded: true,
            slip_detected: false,
            yaw_rate_residual_rads: 0.0,
            wheel_vel_discrepancy_ms: 0.0,
            imu_samples: 0,
            joint_samples: 0,
            bias_z_samples: 0,
            trail,
            last_trail_pt: origin,
        }
    }
}

impl LocalizationModule for WheelKinematicModule {
    fn info(&self) -> LocalizationModuleInfo {
        Self::info_static()
    }

    fn reset_origin(&mut self) {
        self.x = 0.0;
        self.y = 0.0;
        self.yaw = 0.0;
        self.q_wb = quat_wxyz_from_rpy(self.roll, self.pitch, 0.0);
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

    fn update_imu(&mut self, s: &ImuSampleInput) {
        if !s.online {
            return;
        }
        self.imu_samples += 1;
        let dt = match self.last_imu_ts_ns {
            Some(prev) if s.sample_ts_ns > prev => {
                let d = (s.sample_ts_ns - prev) as f64 * 1e-9;
                if d <= 0.25 { d } else { 0.01 }
            }
            _ => 0.0,
        };
        self.last_imu_ts_ns = Some(s.sample_ts_ns);
        self.last_stamp_ns = self.last_stamp_ns.max(s.sample_ts_ns);
        self.raw_gyro = s.gyro;

        let [ax, ay, az] = s.accel;
        let a_norm = (ax * ax + ay * ay + az * az).sqrt();
        if a_norm.is_finite() && a_norm > 0.1 {
            self.last_accel = [ax, ay, az];
            self.last_accel_norm = a_norm;
        }

        let raw_gyro_norm =
            (s.gyro[0] * s.gyro[0] + s.gyro[1] * s.gyro[1] + s.gyro[2] * s.gyro[2]).sqrt();
        if self.config.enable_zupt && self.stationary && raw_gyro_norm < 0.08 {
            let alpha = 0.025;
            for i in 0..3 {
                self.gyro_bias[i] =
                    ((1.0 - alpha) * self.gyro_bias[i] + alpha * s.gyro[i]).clamp(-0.15, 0.15);
            }
        }

        self.gyro_corr = [
            s.gyro[0] - self.gyro_bias[0],
            s.gyro[1] - self.gyro_bias[1],
            s.gyro[2] - self.gyro_bias[2],
        ];

        let frozen_zupt = self.config.enable_zupt && self.stationary && self.stationary_dur_s > 0.12;
        if dt > 0.0 && !frozen_zupt {
            let dq = quat_from_rotvec([
                self.gyro_corr[0] * dt,
                self.gyro_corr[1] * dt,
                self.gyro_corr[2] * dt,
            ]);
            self.q_wb = quat_normalize(quat_mul(self.q_wb, dq));
        }

        let euler_valid = s.euler[0].is_finite()
            && s.euler[1].is_finite()
            && (s.euler[0].abs() > 1e-7 || s.euler[1].abs() > 1e-7 || a_norm < 0.1);
        let tilt_meas: Option<([f64; 3], f64)> = if self.config.use_firmware_roll_pitch && euler_valid {
            let (sr, cr) = s.euler[0].sin_cos();
            let (sp, cp) = s.euler[1].sin_cos();
            let g_meas = [-sp, cp * sr, cp * cr];
            let gain = if dt == 0.0 { 1.0 } else { 0.35 };
            Some((g_meas, gain))
        } else if a_norm > 1.0 {
            let g_meas = [ax / a_norm, ay / a_norm, az / a_norm];
            let gain = if dt == 0.0 {
                1.0
            } else if (a_norm - 9.81).abs() < 1.5 {
                0.025
            } else {
                0.003
            };
            Some((g_meas, gain))
        } else {
            None
        };

        if let Some((g_meas, gain)) = tilt_meas {
            let r_wb = rot_from_quat_wxyz(self.q_wb);
            let g_est = [r_wb[2][0], r_wb[2][1], r_wb[2][2]];
            let axis = cross(g_meas, g_est);
            let axis_norm = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
            let dot = (g_meas[0] * g_est[0] + g_meas[1] * g_est[1] + g_meas[2] * g_est[2])
                .clamp(-1.0, 1.0);
            if axis_norm > 1e-9 {
                let angle = axis_norm.atan2(dot) * gain;
                let s_inv = angle / axis_norm;
                let dq_tilt = quat_from_rotvec([axis[0] * s_inv, axis[1] * s_inv, axis[2] * s_inv]);
                self.q_wb = quat_normalize(quat_mul(self.q_wb, dq_tilt));
            }
        }

        let (roll, pitch, yaw) = rpy_from_quat_wxyz(self.q_wb);
        self.roll = roll;
        self.pitch = pitch;
        self.yaw = yaw;

        let r_wb_now = rot_from_quat_wxyz(self.q_wb);
        let upright = r_wb_now[2][2] > 0.65;
        let normal_accel = (self.last_accel_norm - 9.81).abs() < 4.5;
        self.grounded = upright && normal_accel;
    }

    fn update_joints(&mut self, j: &JointSampleInput) {
        if (j.online_mask & 0x3F) != 0x3F {
            return;
        }
        self.joint_samples += 1;
        let dt = match self.last_joint_ts_ns {
            Some(prev) if j.sample_ts_ns > prev => {
                let d = (j.sample_ts_ns - prev) as f64 * 1e-9;
                if d <= 0.25 { d } else { 0.02 }
            }
            _ => 0.0,
        };
        self.last_joint_ts_ns = Some(j.sample_ts_ns);
        self.last_stamp_ns = self.last_stamp_ns.max(j.sample_ts_ns);

        let r_wb = rot_from_quat_wxyz(self.q_wb);
        let sol = solve_wheel_contacts(j, self.gyro_corr, &r_wb, &self.config);

        let gyro_quiet = (self.gyro_corr[0] * self.gyro_corr[0]
            + self.gyro_corr[1] * self.gyro_corr[1]
            + self.gyro_corr[2] * self.gyro_corr[2])
            .sqrt()
            < 0.06;
        self.stationary = sol.wheel_quiet && sol.leg_quiet && gyro_quiet;
        if self.stationary {
            self.stationary_dur_s += dt;
        } else {
            self.stationary_dur_s = 0.0;
        }

        self.wheel_vel_discrepancy_ms = sol.wheel_vel_discrepancy_ms;
        self.yaw_rate_residual_rads = (self.gyro_corr[2] - sol.wz_kin).abs();

        if self.config.enable_zupt && self.grounded && dt > 0.0 {
            let v_avg_abs = 0.5 * (sol.v_wheel_l + sol.v_wheel_r).abs();
            let wheels_consistent = self.wheel_vel_discrepancy_ms < 0.10;
            let raw_wz_innovation = self.raw_gyro[2] - sol.wz_kin;
            let innovation_sane = self.yaw_rate_residual_rads < 0.15 && raw_wz_innovation.abs() < 0.18;
            let balancing_in_place = v_avg_abs < 0.08 && sol.wz_kin.abs() < 0.10;
            let dead_straight = sol.wz_kin.abs() < 0.04 && self.raw_gyro[2].abs() < 0.12;
            if wheels_consistent && innovation_sane {
                if balancing_in_place {
                    self.bias_z_samples = self.bias_z_samples.saturating_add(1);
                    let alpha_z = (1.0 / (self.bias_z_samples as f64 + 12.0)).clamp(0.006, 0.06);
                    self.gyro_bias[2] =
                        ((1.0 - alpha_z) * self.gyro_bias[2] + alpha_z * raw_wz_innovation)
                            .clamp(-0.15, 0.15);
                } else if dead_straight {
                    let alpha_z = (dt / 12.0).min(0.003);
                    self.gyro_bias[2] =
                        ((1.0 - alpha_z) * self.gyro_bias[2] + alpha_z * raw_wz_innovation)
                            .clamp(-0.15, 0.15);
                }
            }
            if balancing_in_place
                && v_avg_abs < 0.05
                && wheels_consistent
                && self.raw_gyro[0].abs() < 0.08
                && self.raw_gyro[1].abs() < 0.08
            {
                let alpha_rp = (dt / 3.5).min(0.01);
                self.gyro_bias[0] =
                    ((1.0 - alpha_rp) * self.gyro_bias[0] + alpha_rp * self.raw_gyro[0])
                        .clamp(-0.15, 0.15);
                self.gyro_bias[1] =
                    ((1.0 - alpha_rp) * self.gyro_bias[1] + alpha_rp * self.raw_gyro[1])
                        .clamp(-0.15, 0.15);
            }
        }

        let g_b = [r_wb[2][0] * 9.81, r_wb[2][1] * 9.81, r_wb[2][2] * 9.81];
        let a_lin_x = self.last_accel[0] - g_b[0];
        let v_imu_pred_x = if dt > 0.0 {
            self.vx + a_lin_x * dt
        } else {
            sol.v_avg[0]
        };
        let spinout_mismatch = dt > 0.0 && (sol.v_avg[0] - v_imu_pred_x).abs() > 0.35;

        self.slip_detected = self.yaw_rate_residual_rads > 0.45
            || self.wheel_vel_discrepancy_ms > 0.25
            || spinout_mismatch;

        let mut v_b = if !self.grounded {
            [0.0, 0.0, 0.0]
        } else if self.slip_detected {
            let err_l = (sol.v_bl[0] - v_imu_pred_x).abs();
            let err_r = (sol.v_br[0] - v_imu_pred_x).abs();
            let best_x = if (err_l - err_r).abs() > 0.20 {
                if err_l < err_r {
                    0.85 * sol.v_bl[0] + 0.15 * v_imu_pred_x
                } else {
                    0.85 * sol.v_br[0] + 0.15 * v_imu_pred_x
                }
            } else {
                0.20 * sol.v_avg[0] + 0.80 * (0.98 * v_imu_pred_x)
            };
            let clamped_x = v_imu_pred_x + (best_x - v_imu_pred_x).clamp(-0.25, 0.25);
            [clamped_x, 0.25 * (sol.v_bl[1] + sol.v_br[1]), sol.v_avg[2]]
        } else {
            sol.v_avg
        };

        if self.config.enable_zupt && self.stationary {
            v_b = [0.0, 0.0, 0.0];
        }

        self.vx = v_b[0];
        self.vy = v_b[1];
        self.vz = v_b[2];

        if dt > 0.0 && self.grounded && !(self.config.enable_zupt && self.stationary) {
            let v_w = mat3_mul_vec(&r_wb, v_b);
            let dx = v_w[0] * dt;
            let dy = v_w[1] * dt;
            self.x += dx;
            self.y += dy;
            self.distance_traveled_m += (dx * dx + dy * dy).sqrt();
        }

        if self.grounded {
            self.z = 0.7 * self.z + 0.3 * sol.z_fk;
        }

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
    }

    fn estimate(&self) -> OdomEstimate {
        let slip_mult = if !self.grounded {
            20.0
        } else if self.slip_detected {
            5.0
        } else {
            1.0
        };
        let dist_var = (0.002 + 0.01 * self.distance_traveled_m) * slip_mult;
        OdomEstimate {
            stamp_ns: self.last_stamp_ns,
            module_id: "wheel_kinematic".to_string(),
            localization_kind: "relative".to_string(),
            x: self.x,
            y: self.y,
            z: self.z,
            roll: self.roll,
            pitch: self.pitch,
            yaw: self.yaw,
            quat: [self.q_wb[1], self.q_wb[2], self.q_wb[3], self.q_wb[0]],
            vx: self.vx,
            vy: self.vy,
            vz: self.vz,
            wx: self.gyro_corr[0],
            wy: self.gyro_corr[1],
            wz: self.gyro_corr[2],
            distance_traveled_m: self.distance_traveled_m,
            gyro_bias: self.gyro_bias,
            accel_bias: [0.0; 3],
            stationary: self.stationary,
            grounded: self.grounded,
            slip_detected: self.slip_detected,
            yaw_rate_residual_rads: self.yaw_rate_residual_rads,
            wheel_vel_discrepancy_ms: self.wheel_vel_discrepancy_ms,
            mahalanobis_sq: 0.0,
            pose_cov_diag: [
                dist_var,
                dist_var,
                0.001 * slip_mult,
                0.002,
                0.002,
                0.005 * slip_mult,
            ],
            twist_cov_diag: [
                0.005 * slip_mult,
                0.01 * slip_mult,
                0.005 * slip_mult,
                0.002,
                0.002,
                0.003 * slip_mult,
            ],
            imu_samples: self.imu_samples,
            joint_samples: self.joint_samples,
            trail: self.trail.iter().copied().collect(),
        }
    }
}
