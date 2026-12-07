//! 15-Dimensional Error-State Kalman Filter (ESKF) Localization Module for MONDO Beni.
//!
//! Error state vector (`15 x 1`):
//!   `dx = [dp (0..3), dv (3..6), dtheta (6..9), db_g (9..12), db_a (12..15)]`
//! where:
//! - `p, v`: world-frame (`odom`) position & linear velocity of `base_link`
//! - `q`: unit quaternion `[w, x, y, z]` (`R_wb`) with right-multiplicative body error `q_true = q ⊗ exp(dtheta)`
//! - `b_g, b_a`: 3-axis gyroscope & accelerometer biases in `base_link`
//!
//! Prediction: 100 Hz IMU strapdown mechanization + exact 15x15 error-state transition `F P F^T + Q`.
//! Updates (all Joseph-form symmetric covariance updates with Mahalanobis chi-squared gating):
//! 1. S^2 gravity/tilt vector update (firmware AHRS roll/pitch or accelerometer fallback)
//! 2. 3D URDF wheel-legged contact velocity update with 3-DOF Mahalanobis slip gating & adaptive R
//! 3. 1D drift-free wheel-kinematic yaw-rate gyro-Z bias update (active during 2-wheel balancing)
//! 4. 1D URDF grounded base-height `z` constraint (locks `p_z` and observes `b_a[2]`)
//! 5. Optional external VIO / SLAM / MoCap 3D position + heading fusion (`update_external_pose`)

use crate::kinematics::{
    mat3_mul, mat3_mul_vec, mat3_t_mul_vec, quat_from_rotvec, quat_mul, quat_normalize,
    quat_wxyz_from_rpy, rot_from_quat_wxyz, rpy_from_quat_wxyz, skew, solve_wheel_contacts,
    wrap_pi,
};
use crate::math15::{
    diag15, eye15, innovation_3d, joseph_update_1d, joseph_update_3d, propagate_cov15, set_block3,
    Mat15, Vec15, N,
};
use beni_protocol::{
    ExternalPoseInput, ImuSampleInput, JointSampleInput, LocalizationKind, LocalizationModule,
    LocalizationModuleInfo, OdomConfig, OdomEstimate, TrailPoint,
};
use std::collections::VecDeque;

const MAX_TRAIL_POINTS: usize = 2000;
const GRAVITY_Z: f64 = -9.81;
// 3-DOF chi-squared 99% critical value (slip detection threshold)
const CHI2_3DOF_99: f64 = 11.345;
// Hard rejection gate (extreme ice spinout / unmodeled shock)
const CHI2_3DOF_REJECT: f64 = 36.0;

/// 15-state Error-State Kalman Filter loadable module (`id = "wheel_eskf"`).
pub struct WheelEskfModule {
    config: OdomConfig,
    frame_kind: LocalizationKind,
    last_imu_ts_ns: Option<u64>,
    last_joint_ts_ns: Option<u64>,
    last_stamp_ns: u64,

    // 16-dim nominal state
    p: [f64; 3],
    v: [f64; 3],   // world frame
    q: [f64; 4],   // [w, x, y, z]
    b_g: [f64; 3], // body frame gyro bias (rad/s)
    b_a: [f64; 3], // body frame accel bias (m/s^2)

    // 15x15 error-state covariance matrix P
    cov: Mat15,

    // Cached telemetry & diagnostics
    raw_gyro: [f64; 3],
    gyro_corr: [f64; 3],
    last_accel_norm: f64,
    distance_traveled_m: f64,
    stationary: bool,
    stationary_dur_s: f64,
    grounded: bool,
    slip_detected: bool,
    yaw_rate_residual_rads: f64,
    wheel_vel_discrepancy_ms: f64,
    mahalanobis_sq: f64,
    imu_samples: u64,
    joint_samples: u64,
    trail: VecDeque<TrailPoint>,
    last_trail_pt: TrailPoint,
}

impl Default for WheelEskfModule {
    fn default() -> Self {
        Self::new(OdomConfig::default())
    }
}

impl WheelEskfModule {
    pub fn info_static() -> LocalizationModuleInfo {
        LocalizationModuleInfo {
            id: "wheel_eskf".to_string(),
            display_name: "15-State Error-State Kalman Filter (ESKF)".to_string(),
            kind: LocalizationKind::Relative,
            description: "15-DOF ESKF [dp, dv, dtheta, db_g, db_a] with IMU strapdown prediction, 3D URDF wheel-contact updates, Mahalanobis slip gating, propagated covariance P, and VIO/SLAM external pose fusion.".to_string(),
            supports_external_fusion: true,
            uses_covariance_filter: true,
        }
    }

    fn initial_cov() -> Mat15 {
        diag15([
            1e-4, 1e-4, 1e-4, // dp
            1e-3, 1e-3, 1e-3, // dv
            0.02 * 0.02, 0.02 * 0.02, 1e-4, // dtheta (yaw anchored at local origin)
            0.03 * 0.03, 0.03 * 0.03, 0.04 * 0.04, // db_g
            0.25 * 0.25, 0.25 * 0.25, 0.25 * 0.25, // db_a
        ])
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
            last_imu_ts_ns: None,
            last_joint_ts_ns: None,
            last_stamp_ns: 0,
            p: [0.0, 0.0, 0.11],
            v: [0.0, 0.0, 0.0],
            q: [1.0, 0.0, 0.0, 0.0],
            b_g: [0.0; 3],
            b_a: [0.0; 3],
            cov: Self::initial_cov(),
            raw_gyro: [0.0; 3],
            gyro_corr: [0.0; 3],
            last_accel_norm: 9.81,
            distance_traveled_m: 0.0,
            stationary: true,
            stationary_dur_s: 0.0,
            grounded: true,
            slip_detected: false,
            yaw_rate_residual_rads: 0.0,
            wheel_vel_discrepancy_ms: 0.0,
            mahalanobis_sq: 0.0,
            imu_samples: 0,
            joint_samples: 0,
            trail,
            last_trail_pt: origin,
        }
    }

    fn inject_error(&mut self, dx: &Vec15) {
        self.p[0] += dx[0];
        self.p[1] += dx[1];
        self.p[2] += dx[2];
        self.v[0] += dx[3];
        self.v[1] += dx[4];
        self.v[2] += dx[5];

        let dtheta = [dx[6], dx[7], dx[8]];
        let dq = quat_from_rotvec(dtheta);
        self.q = quat_normalize(quat_mul(self.q, dq));

        for i in 0..3 {
            self.b_g[i] = (self.b_g[i] + dx[9 + i]).clamp(-0.20, 0.20);
            self.b_a[i] = (self.b_a[i] + dx[12 + i]).clamp(-1.50, 1.50);
        }
    }

    fn record_trail_if_moved(&mut self) {
        let (_, _, yaw) = rpy_from_quat_wxyz(self.q);
        let d_last = ((self.p[0] - self.last_trail_pt.x).powi(2)
            + (self.p[1] - self.last_trail_pt.y).powi(2))
        .sqrt();
        let dyaw = wrap_pi(yaw - self.last_trail_pt.yaw).abs();
        if d_last >= 0.025 || dyaw >= 0.14 {
            let pt = TrailPoint {
                x: self.p[0],
                y: self.p[1],
                z: self.p[2],
                yaw,
            };
            if self.trail.len() >= MAX_TRAIL_POINTS {
                self.trail.pop_front();
            }
            self.trail.push_back(pt);
            self.last_trail_pt = pt;
        }
    }
}

impl LocalizationModule for WheelEskfModule {
    fn info(&self) -> LocalizationModuleInfo {
        let mut info = Self::info_static();
        info.kind = self.frame_kind;
        info
    }

    fn reset_origin(&mut self) {
        let (roll, pitch, _) = rpy_from_quat_wxyz(self.q);
        self.p[0] = 0.0;
        self.p[1] = 0.0;
        self.q = quat_wxyz_from_rpy(roll, pitch, 0.0);
        self.distance_traveled_m = 0.0;
        // Re-anchor planar position & yaw uncertainty while preserving learned bias covariances
        self.cov[0][0] = 1e-4;
        self.cov[1][1] = 1e-4;
        self.cov[8][8] = 1e-4;
        let pt = TrailPoint {
            x: 0.0,
            y: 0.0,
            z: self.p[2],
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

        let [ax_m, ay_m, az_m] = s.accel;
        let a_norm = (ax_m * ax_m + ay_m * ay_m + az_m * az_m).sqrt();
        if a_norm.is_finite() && a_norm > 0.1 {
            self.last_accel_norm = a_norm;
        }

        // First-sample initial tilt alignment (preserve yaw = 0)
        if dt == 0.0 {
            let euler_valid = s.euler[0].is_finite()
                && s.euler[1].is_finite()
                && (s.euler[0].abs() > 1e-7 || s.euler[1].abs() > 1e-7 || a_norm < 0.1);
            if self.config.use_firmware_roll_pitch && euler_valid {
                self.q = quat_wxyz_from_rpy(s.euler[0], s.euler[1], 0.0);
            } else if a_norm > 1.0 {
                let r0 = ay_m.atan2(az_m);
                let p0 = (-ax_m).atan2((ay_m * ay_m + az_m * az_m).sqrt());
                self.q = quat_wxyz_from_rpy(r0, p0, 0.0);
            }
        }

        let omega = [
            s.gyro[0] - self.b_g[0],
            s.gyro[1] - self.b_g[1],
            s.gyro[2] - self.b_g[2],
        ];
        self.gyro_corr = omega;
        let accel = [
            ax_m - self.b_a[0],
            ay_m - self.b_a[1],
            az_m - self.b_a[2],
        ];

        // 1. Nominal IMU mechanization + 15x15 Error-State Covariance Propagation
        let frozen_zupt = self.config.enable_zupt && self.stationary && self.stationary_dur_s > 0.12;
        if dt > 0.0 {
            let r0 = rot_from_quat_wxyz(self.q);
            let a_body_world = mat3_mul_vec(&r0, accel);
            let a_w = [a_body_world[0], a_body_world[1], a_body_world[2] + GRAVITY_Z];

            if !frozen_zupt {
                let dx_p = self.v[0] * dt + 0.5 * a_w[0] * dt * dt;
                let dy_p = self.v[1] * dt + 0.5 * a_w[1] * dt * dt;
                let dz_p = self.v[2] * dt + 0.5 * a_w[2] * dt * dt;
                self.p[0] += dx_p;
                self.p[1] += dy_p;
                self.p[2] += dz_p;
                if self.grounded {
                    self.distance_traveled_m += (dx_p * dx_p + dy_p * dy_p).sqrt();
                }
                let dq = quat_from_rotvec([omega[0] * dt, omega[1] * dt, omega[2] * dt]);
                self.q = quat_normalize(quat_mul(self.q, dq));
            }
            // Always propagate nominal velocity with IMU accel so ZUPT velocity updates observe b_a!
            self.v[0] += a_w[0] * dt;
            self.v[1] += a_w[1] * dt;
            self.v[2] += a_w[2] * dt;

            // Build exact 15x15 error-state transition matrix F_x
            let mut f = eye15();
            // F_pv = I * dt
            for i in 0..3 {
                f[i][3 + i] = dt;
            }
            // F_v_theta = -R_wb * [a]_x * dt
            let sk_a = skew(accel);
            let r_ska = mat3_mul(&r0, &sk_a);
            let mut f_vt = [[0.0; 3]; 3];
            let mut f_vba = [[0.0; 3]; 3];
            for r in 0..3 {
                for c in 0..3 {
                    f_vt[r][c] = -r_ska[r][c] * dt;
                    f_vba[r][c] = -r0[r][c] * dt;
                }
            }
            set_block3(&mut f, 3, 6, &f_vt);
            set_block3(&mut f, 3, 12, &f_vba);

            // F_theta_theta = R(exp(-omega * dt)), F_theta_bg = -I * dt
            let f_tt = rot_from_quat_wxyz(quat_from_rotvec([
                -omega[0] * dt,
                -omega[1] * dt,
                -omega[2] * dt,
            ]));
            set_block3(&mut f, 6, 6, &f_tt);
            for i in 0..3 {
                f[6 + i][9 + i] = -dt;
            }

            // Continuous-to-discrete IMU process noise Q_d
            let q_a_vel = 0.20 * 0.20 * dt; // velocity random walk
            let q_a_pos = 0.25 * q_a_vel * dt * dt + 1e-9;
            let q_g_ang = 0.008 * 0.008 * dt; // angle random walk
            let q_bg_rw = 0.00015 * 0.00015 * dt; // gyro bias instability random walk
            let q_ba_rw = 0.004 * 0.004 * dt; // accel bias random walk
            let q_diag = [
                q_a_pos, q_a_pos, q_a_pos,
                q_a_vel, q_a_vel, q_a_vel,
                q_g_ang, q_g_ang, q_g_ang,
                q_bg_rw, q_bg_rw, q_bg_rw,
                q_ba_rw, q_ba_rw, q_ba_rw,
            ];
            self.cov = propagate_cov15(&f, &self.cov, &q_diag);
        }

        // 2. S^2 Gravity / Tilt ESKF Update (yaw-orthogonal, singularity-free at all 3D angles!)
        let euler_valid = s.euler[0].is_finite()
            && s.euler[1].is_finite()
            && (s.euler[0].abs() > 1e-7 || s.euler[1].abs() > 1e-7 || a_norm < 0.1);
        let tilt_obs: Option<([f64; 3], f64)> = if self.config.use_firmware_roll_pitch && euler_valid {
            let (sr, cr) = s.euler[0].sin_cos();
            let (sp, cp) = s.euler[1].sin_cos();
            Some(([-sp, cp * sr, cp * cr], 0.015))
        } else if a_norm > 1.0 {
            let g_meas = [ax_m / a_norm, ay_m / a_norm, az_m / a_norm];
            let sigma = if (a_norm - 9.81).abs() < 1.2 { 0.08 } else { 0.65 };
            Some((g_meas, sigma))
        } else {
            None
        };

        if let Some((g_meas, base_sigma)) = tilt_obs {
            let r_wb = rot_from_quat_wxyz(self.q);
            let g_est = [r_wb[2][0], r_wb[2][1], r_wb[2][2]];
            let y_g = [g_meas[0] - g_est[0], g_meas[1] - g_est[1], g_meas[2] - g_est[2]];
            let sk_g = skew(g_est);
            let mut h_g = [[0.0; N]; 3];
            for r in 0..3 {
                for c in 0..3 {
                    h_g[r][6 + c] = sk_g[r][c];
                }
            }
            // Adaptive inflation if large shock mismatch occurs
            let y_norm = (y_g[0] * y_g[0] + y_g[1] * y_g[1] + y_g[2] * y_g[2]).sqrt();
            let sigma = if y_norm > 0.35 {
                (base_sigma * (1.0 + 3.0 * y_norm)).min(0.8)
            } else {
                base_sigma
            };
            let r_var = sigma * sigma;
            if let Some((dx, _)) = joseph_update_3d(&mut self.cov, &h_g, y_g, [r_var; 3]) {
                self.inject_error(&dx);
            }
        }

        // 3. Strict mechanical standstill ZUPT gyro-bias observation (folded/braked)
        let raw_gyro_norm =
            (s.gyro[0] * s.gyro[0] + s.gyro[1] * s.gyro[1] + s.gyro[2] * s.gyro[2]).sqrt();
        if self.config.enable_zupt && self.stationary && raw_gyro_norm < 0.08 {
            let mut h_bg = [[0.0; N]; 3];
            h_bg[0][9] = 1.0;
            h_bg[1][10] = 1.0;
            h_bg[2][11] = 1.0;
            let y_bg = [
                s.gyro[0] - self.b_g[0],
                s.gyro[1] - self.b_g[1],
                s.gyro[2] - self.b_g[2],
            ];
            let r_bg = 0.015 * 0.015;
            if let Some((dx, _)) = joseph_update_3d(&mut self.cov, &h_bg, y_bg, [r_bg; 3]) {
                self.inject_error(&dx);
            }
        }

        self.gyro_corr = [
            s.gyro[0] - self.b_g[0],
            s.gyro[1] - self.b_g[1],
            s.gyro[2] - self.b_g[2],
        ];

        let r_wb_now = rot_from_quat_wxyz(self.q);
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

        let r_wb = rot_from_quat_wxyz(self.q);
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

        // 1. 3D Wheel-Legged Contact Velocity ESKF Update with Mahalanobis chi-squared slip gating
        let v_pred_b = mat3_t_mul_vec(&r_wb, self.v);
        let mut h_v = [[0.0; N]; 3];
        // H_v = R_wb^T (cols 3..6).
        // H_theta = [R_wb^T v_w]_x projected orthogonal to world-Z (`g_est`) so unobservable world yaw
        // never suffers spurious observability leakage from body-frame wheel velocity residuals (FEJ/IEKF property).
        let sk_vb = skew(v_pred_b);
        let g_est = [r_wb[2][0], r_wb[2][1], r_wb[2][2]];
        for r in 0..3 {
            let dot_g = sk_vb[r][0] * g_est[0] + sk_vb[r][1] * g_est[1] + sk_vb[r][2] * g_est[2];
            for c in 0..3 {
                h_v[r][3 + c] = r_wb[c][r];
                h_v[r][6 + c] = sk_vb[r][c] - dot_g * g_est[c];
            }
        }

        if !self.grounded {
            // Fallen over or airborne: never fuse spinning wheels in thin air!
            let y_raw = [
                sol.v_avg[0] - v_pred_b[0],
                sol.v_avg[1] - v_pred_b[1],
                sol.v_avg[2] - v_pred_b[2],
            ];
            let base_r = [0.03 * 0.03, 0.04 * 0.04, 0.04 * 0.04];
            if let Some((_, _, d2)) = innovation_3d(&self.cov, &h_v, y_raw, base_r) {
                self.mahalanobis_sq = d2;
            }
            self.slip_detected =
                self.yaw_rate_residual_rads > 0.45 || self.wheel_vel_discrepancy_ms > 0.25 || self.mahalanobis_sq > CHI2_3DOF_99;

            // If fallen statically on the floor (tilted, not freefalling), softly damp runaway IMU velocity
            if r_wb[2][2] <= 0.65 && (self.last_accel_norm - 9.81).abs() < 3.0 {
                let y_zero = [-v_pred_b[0], -v_pred_b[1], -v_pred_b[2]];
                let r_damp = [0.15 * 0.15; 3];
                if let Some((dx, _)) = joseph_update_3d(&mut self.cov, &h_v, y_zero, r_damp) {
                    self.inject_error(&dx);
                }
            }
        } else {
            let z_v = if self.config.enable_zupt && self.stationary {
                [0.0, 0.0, 0.0]
            } else if self.wheel_vel_discrepancy_ms > 0.25 {
                // Asymmetric wheel slip: choose the gripping wheel closest to IMU-predicted velocity
                if (sol.v_bl[0] - v_pred_b[0]).abs() < (sol.v_br[0] - v_pred_b[0]).abs() {
                    sol.v_bl
                } else {
                    sol.v_br
                }
            } else {
                sol.v_avg
            };

            let y_v = [z_v[0] - v_pred_b[0], z_v[1] - v_pred_b[1], z_v[2] - v_pred_b[2]];
            let base_r = if self.config.enable_zupt && self.stationary {
                [0.005 * 0.005; 3]
            } else {
                [0.015 * 0.015, 0.025 * 0.025, 0.025 * 0.025]
            };

            if let Some((_, _, d2)) = innovation_3d(&self.cov, &h_v, y_v, base_r) {
                self.mahalanobis_sq = d2;
                let kin_slip =
                    self.yaw_rate_residual_rads > 0.45 || self.wheel_vel_discrepancy_ms > 0.25;
                // Allow initial 2 ticks to bootstrap if daemon attaches while robot is already moving
                let bootstrapped = self.joint_samples > 2;
                self.slip_detected = (bootstrapped && d2 > CHI2_3DOF_99) || kin_slip;

                if !bootstrapped || d2 <= CHI2_3DOF_REJECT {
                    let r_scale = if self.slip_detected {
                        ((d2 / 9.0).max(2.5)).powi(2).min(100.0)
                    } else {
                        1.0
                    };
                    let r_eff = [base_r[0] * r_scale, base_r[1] * r_scale, base_r[2] * r_scale];
                    if let Some((dx, _)) = joseph_update_3d(&mut self.cov, &h_v, y_v, r_eff) {
                        self.inject_error(&dx);
                    }
                }
                // If bootstrapped && d2 > CHI2_3DOF_REJECT (extreme ice spinout > 6-sigma): reject wheel velocity update!
            }

            // 2. 1D Kinematic Yaw-Rate Gyro-Z Bias ESKF Update (active during 2-wheel balancing, excludes curves!)
            if self.config.enable_zupt && !self.slip_detected && dt > 0.0 {
                let v_avg_abs = 0.5 * (sol.v_wheel_l + sol.v_wheel_r).abs();
                let wheels_consistent = self.wheel_vel_discrepancy_ms < 0.10;
                let raw_wz_innovation = self.raw_gyro[2] - sol.wz_kin;
                let innovation_sane =
                    self.yaw_rate_residual_rads < 0.15 && raw_wz_innovation.abs() < 0.18;
                let balancing_in_place = v_avg_abs < 0.08 && sol.wz_kin.abs() < 0.10;
                let dead_straight = sol.wz_kin.abs() < 0.04 && self.raw_gyro[2].abs() < 0.12;

                if wheels_consistent && innovation_sane && (balancing_in_place || dead_straight) {
                    let mut h_bgz = [0.0; N];
                    h_bgz[11] = 1.0;
                    let y_bgz = raw_wz_innovation - self.b_g[2];
                    let r_var = if balancing_in_place {
                        0.020 * 0.020
                    } else {
                        0.090 * 0.090
                    };
                    if let Some((dx, _)) =
                        joseph_update_1d(&mut self.cov, &h_bgz, y_bgz, r_var, Some(16.0))
                    {
                        self.inject_error(&dx);
                    }
                }
            }

            // 3. 1D URDF Ground Height `z` ESKF Update (locks p_z and observes vertical accel bias b_a[2])
            let mut h_z = [0.0; N];
            h_z[2] = 1.0;
            let y_z = sol.z_fk - self.p[2];
            if let Some((dx, _)) = joseph_update_1d(&mut self.cov, &h_z, y_z, 0.004 * 0.004, Some(25.0))
            {
                self.inject_error(&dx);
            }
        }

        self.record_trail_if_moved();
    }

    fn update_external_pose(&mut self, pose: &ExternalPoseInput) -> bool {
        let pos_var = pose.pos_std_m.max(1e-3).powi(2);
        let mut h_p = [[0.0; N]; 3];
        h_p[0][0] = 1.0;
        h_p[1][1] = 1.0;
        h_p[2][2] = 1.0;
        let y_p = [pose.x - self.p[0], pose.y - self.p[1], pose.z - self.p[2]];
        if let Some((dx, _)) = joseph_update_3d(&mut self.cov, &h_p, y_p, [pos_var; 3]) {
            self.inject_error(&dx);
        }

        let ext_yaw = if let Some([qx, qy, qz, qw]) = pose.quat {
            Some(rpy_from_quat_wxyz([qw, qx, qy, qz]).2)
        } else {
            pose.yaw
        };
        if let Some(yaw_meas) = ext_yaw {
            let (_, _, yaw_est) = rpy_from_quat_wxyz(self.q);
            let y_yaw = wrap_pi(yaw_meas - yaw_est);
            let r_wb = rot_from_quat_wxyz(self.q);
            let mut h_yaw = [0.0; N];
            // World-Z yaw perturbation expressed in body error-angle dtheta
            h_yaw[6] = r_wb[2][0];
            h_yaw[7] = r_wb[2][1];
            h_yaw[8] = r_wb[2][2];
            let yaw_var = pose.yaw_std_rad.max(1e-3).powi(2);
            if let Some((dx, _)) = joseph_update_1d(&mut self.cov, &h_yaw, y_yaw, yaw_var, None) {
                self.inject_error(&dx);
            }
        }

        if pose.frame_kind == LocalizationKind::Global {
            self.frame_kind = LocalizationKind::Global;
        }
        self.last_stamp_ns = self.last_stamp_ns.max(pose.stamp_ns);
        self.record_trail_if_moved();
        true
    }

    fn estimate(&self) -> OdomEstimate {
        let (roll, pitch, yaw) = rpy_from_quat_wxyz(self.q);
        let r_wb = rot_from_quat_wxyz(self.q);
        let v_b = mat3_t_mul_vec(&r_wb, self.v);

        // Rotate world velocity covariance P_vv into body frame for TwistWithCovariance
        let mut p_vb_diag = [0.0; 3];
        for axis in 0..3 {
            let mut var = 0.0;
            for i in 0..3 {
                for j in 0..3 {
                    var += r_wb[i][axis] * self.cov[3 + i][3 + j] * r_wb[j][axis];
                }
            }
            p_vb_diag[axis] = var.max(1e-6);
        }

        let gyro_noise_var = 0.015 * 0.015;
        OdomEstimate {
            stamp_ns: self.last_stamp_ns,
            module_id: "wheel_eskf".to_string(),
            localization_kind: self.frame_kind.as_str().to_string(),
            x: self.p[0],
            y: self.p[1],
            z: self.p[2],
            roll,
            pitch,
            yaw,
            quat: [self.q[1], self.q[2], self.q[3], self.q[0]],
            vx: v_b[0],
            vy: v_b[1],
            vz: v_b[2],
            wx: self.gyro_corr[0],
            wy: self.gyro_corr[1],
            wz: self.gyro_corr[2],
            distance_traveled_m: self.distance_traveled_m,
            gyro_bias: self.b_g,
            accel_bias: self.b_a,
            stationary: self.stationary,
            grounded: self.grounded,
            slip_detected: self.slip_detected,
            yaw_rate_residual_rads: self.yaw_rate_residual_rads,
            wheel_vel_discrepancy_ms: self.wheel_vel_discrepancy_ms,
            mahalanobis_sq: self.mahalanobis_sq,
            pose_cov_diag: [
                self.cov[0][0],
                self.cov[1][1],
                self.cov[2][2],
                self.cov[6][6],
                self.cov[7][7],
                self.cov[8][8],
            ],
            twist_cov_diag: [
                p_vb_diag[0],
                p_vb_diag[1],
                p_vb_diag[2],
                self.cov[9][9] + gyro_noise_var,
                self.cov[10][10] + gyro_noise_var,
                self.cov[11][11] + gyro_noise_var,
            ],
            imu_samples: self.imu_samples,
            joint_samples: self.joint_samples,
            trail: self.trail.iter().copied().collect(),
        }
    }
}
