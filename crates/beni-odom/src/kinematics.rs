//! Shared Open-Beni URDF 3D wheel-legged kinematics & SO(3) rotation helpers.

use beni_protocol::{JointSampleInput, OdomConfig};

/// Pure geometric forward kinematics for one wheel axle in `base_link` (REP-103 meters).
/// `side`: `+1.0` for left wheel (`+Y`), `-1.0` for right wheel (`-Y`).
pub fn leg_axle_fk(side: f64, q1: f64, q2: f64, cfg: &OdomConfig) -> [f64; 3] {
    let q12 = q1 + q2;
    let x = -cfg.l1_thigh_m * q1.cos() + cfg.l2_shank_m * q12.sin();
    let y = side * (cfg.track_width_m * 0.5);
    let z = -cfg.l1_thigh_m * q1.sin() - cfg.l2_shank_m * q12.cos();
    [x, y, z]
}

/// Analytic time-derivative `p_dot^B` of wheel axle position in `base_link` w.r.t. `(dq1, dq2)`.
pub fn leg_axle_vel(q1: f64, q2: f64, dq1: f64, dq2: f64, cfg: &OdomConfig) -> [f64; 3] {
    let q12 = q1 + q2;
    let dx = (cfg.l1_thigh_m * q1.sin() + cfg.l2_shank_m * q12.cos()) * dq1
        + (cfg.l2_shank_m * q12.cos()) * dq2;
    let dz = (-cfg.l1_thigh_m * q1.cos() + cfg.l2_shank_m * q12.sin()) * dq1
        + (cfg.l2_shank_m * q12.sin()) * dq2;
    [dx, 0.0, dz]
}

/// Build `R_wb` rotation matrix (row-major `[row][col]`) from ZYX Euler `(roll, pitch, yaw)`.
pub fn rot_from_rpy(roll: f64, pitch: f64, yaw: f64) -> [[f64; 3]; 3] {
    let (sr, cr) = roll.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    let (sy, cy) = yaw.sin_cos();
    [
        [cy * cp, cy * sp * sr - sy * cr, cy * sp * cr + sy * sr],
        [sy * cp, sy * sp * sr + cy * cr, sy * sp * cr - cy * sr],
        [-sp, cp * sr, cp * cr],
    ]
}

/// Unit quaternion `[x, y, z, w]` from ZYX Euler `(roll, pitch, yaw)`.
pub fn quat_from_rpy_arr(roll: f64, pitch: f64, yaw: f64) -> [f64; 4] {
    let (sr, cr) = (roll * 0.5).sin_cos();
    let (sp, cp) = (pitch * 0.5).sin_cos();
    let (sy, cy) = (yaw * 0.5).sin_cos();
    [
        sr * cp * cy - cr * sp * sy,
        cr * sp * cy + sr * cp * sy,
        cr * cp * sy - sr * sp * cy,
        cr * cp * cy + sr * sp * sy,
    ]
}

pub fn quat_wxyz_from_rpy(roll: f64, pitch: f64, yaw: f64) -> [f64; 4] {
    let [x, y, z, w] = quat_from_rpy_arr(roll, pitch, yaw);
    [w, x, y, z]
}

pub fn quat_normalize(q: [f64; 4]) -> [f64; 4] {
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if n > 1e-12 {
        [q[0] / n, q[1] / n, q[2] / n, q[3] / n]
    } else {
        [1.0, 0.0, 0.0, 0.0]
    }
}

/// Hamilton product of two `[w, x, y, z]` unit quaternions.
pub fn quat_mul(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [
        a[0] * b[0] - a[1] * b[1] - a[2] * b[2] - a[3] * b[3],
        a[0] * b[1] + a[1] * b[0] + a[2] * b[3] - a[3] * b[2],
        a[0] * b[2] - a[1] * b[3] + a[2] * b[0] + a[3] * b[1],
        a[0] * b[3] + a[1] * b[2] - a[2] * b[1] + a[3] * b[0],
    ]
}

/// Exponential map `so(3) -> SO(3)` as `[w, x, y, z]` unit quaternion for rotation vector `rv`.
pub fn quat_from_rotvec(rv: [f64; 3]) -> [f64; 4] {
    let theta = (rv[0] * rv[0] + rv[1] * rv[1] + rv[2] * rv[2]).sqrt();
    if theta < 1e-9 {
        quat_normalize([1.0, 0.5 * rv[0], 0.5 * rv[1], 0.5 * rv[2]])
    } else {
        let half = 0.5 * theta;
        let s = half.sin() / theta;
        [half.cos(), rv[0] * s, rv[1] * s, rv[2] * s]
    }
}

/// Rotation matrix `R_wb` from `[w, x, y, z]` unit quaternion.
pub fn rot_from_quat_wxyz(q: [f64; 4]) -> [[f64; 3]; 3] {
    let [w, x, y, z] = q;
    [
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y - w * z),
            2.0 * (x * z + w * y),
        ],
        [
            2.0 * (x * y + w * z),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z - w * x),
        ],
        [
            2.0 * (x * z - w * y),
            2.0 * (y * z + w * x),
            1.0 - 2.0 * (x * x + y * y),
        ],
    ]
}

/// Extract ZYX Euler `(roll, pitch, yaw)` from `[w, x, y, z]` unit quaternion.
pub fn rpy_from_quat_wxyz(q: [f64; 4]) -> (f64, f64, f64) {
    let [w, x, y, z] = q;
    let roll = (2.0 * (w * x + y * z)).atan2(1.0 - 2.0 * (x * x + y * y));
    let sinp = (2.0 * (w * y - z * x)).clamp(-1.0, 1.0);
    let pitch = sinp.asin();
    let yaw = (2.0 * (w * z + x * y)).atan2(1.0 - 2.0 * (y * y + z * z));
    (roll, pitch, yaw)
}

pub fn mat3_mul_vec(r: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [
        r[0][0] * v[0] + r[0][1] * v[1] + r[0][2] * v[2],
        r[1][0] * v[0] + r[1][1] * v[1] + r[1][2] * v[2],
        r[2][0] * v[0] + r[2][1] * v[1] + r[2][2] * v[2],
    ]
}

pub fn mat3_t_mul_vec(r: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [
        r[0][0] * v[0] + r[1][0] * v[1] + r[2][0] * v[2],
        r[0][1] * v[0] + r[1][1] * v[1] + r[2][1] * v[2],
        r[0][2] * v[0] + r[1][2] * v[1] + r[2][2] * v[2],
    ]
}

pub fn mat3_mul(a: &[[f64; 3]; 3], b: &[[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let mut out = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            out[i][j] = a[i][0] * b[0][j] + a[i][1] * b[1][j] + a[i][2] * b[2][j];
        }
    }
    out
}

pub fn skew(v: [f64; 3]) -> [[f64; 3]; 3] {
    [
        [0.0, -v[2], v[1]],
        [v[2], 0.0, -v[0]],
        [-v[1], v[0], 0.0],
    ]
}

pub fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub fn wrap_pi(mut a: f64) -> f64 {
    while a > std::f64::consts::PI {
        a -= std::f64::consts::TAU;
    }
    while a < -std::f64::consts::PI {
        a += std::f64::consts::TAU;
    }
    a
}

/// Complete 3D wheel-legged no-slip contact solution for one encoder tick.
pub struct WheelContactSolution {
    pub p_l: [f64; 3],
    pub p_r: [f64; 3],
    pub v_bl: [f64; 3],
    pub v_br: [f64; 3],
    pub v_avg: [f64; 3],
    pub v_wheel_l: f64,
    pub v_wheel_r: f64,
    pub wz_kin: f64,
    pub wheel_vel_discrepancy_ms: f64,
    pub z_fk: f64,
    pub wheel_quiet: bool,
    pub leg_quiet: bool,
}

pub fn solve_wheel_contacts(
    j: &JointSampleInput,
    gyro_corr: [f64; 3],
    r_wb: &[[f64; 3]; 3],
    cfg: &OdomConfig,
) -> WheelContactSolution {
    let s = cfg.joint_signs;
    let q_l1 = j.position[0] * s[0];
    let q_l2 = j.position[1] * s[1];
    let q_r1 = j.position[3] * s[3];
    let q_r2 = j.position[4] * s[4];

    let dq_l1 = j.velocity[0] * s[0];
    let dq_l2 = j.velocity[1] * s[1];
    let dq_lw = j.velocity[2] * s[2];
    let dq_r1 = j.velocity[3] * s[3];
    let dq_r2 = j.velocity[4] * s[4];
    let dq_rw = j.velocity[5] * s[5];

    let wheel_quiet = dq_lw.abs() < 0.05 && dq_rw.abs() < 0.05;
    let leg_quiet =
        dq_l1.abs() < 0.05 && dq_l2.abs() < 0.05 && dq_r1.abs() < 0.05 && dq_r2.abs() < 0.05;

    let p_l = leg_axle_fk(1.0, q_l1, q_l2, cfg);
    let p_r = leg_axle_fk(-1.0, q_r1, q_r2, cfg);
    let dp_l = leg_axle_vel(q_l1, q_l2, dq_l1, dq_l2, cfg);
    let dp_r = leg_axle_vel(q_r1, q_r2, dq_r1, dq_r2, cfg);

    let r_wc_b = mat3_t_mul_vec(r_wb, [0.0, 0.0, -cfg.wheel_radius_m]);
    let w_l_b = [gyro_corr[0], gyro_corr[1] - (dq_l1 + dq_l2 + dq_lw), gyro_corr[2]];
    let w_r_b = [gyro_corr[0], gyro_corr[1] - (dq_r1 + dq_r2 + dq_rw), gyro_corr[2]];

    let wxp_l = cross(gyro_corr, p_l);
    let wxp_r = cross(gyro_corr, p_r);
    let wlr_l = cross(w_l_b, r_wc_b);
    let wlr_r = cross(w_r_b, r_wc_b);

    let v_bl = [
        -(wxp_l[0] + dp_l[0] + wlr_l[0]),
        -(wxp_l[1] + dp_l[1] + wlr_l[1]),
        -(wxp_l[2] + dp_l[2] + wlr_l[2]),
    ];
    let v_br = [
        -(wxp_r[0] + dp_r[0] + wlr_r[0]),
        -(wxp_r[1] + dp_r[1] + wlr_r[1]),
        -(wxp_r[2] + dp_r[2] + wlr_r[2]),
    ];
    let v_avg = [
        0.5 * (v_bl[0] + v_br[0]),
        0.5 * (v_bl[1] + v_br[1]),
        0.5 * (v_bl[2] + v_br[2]),
    ];

    let v_wheel_l = -(dp_l[0] + wlr_l[0]);
    let v_wheel_r = -(dp_r[0] + wlr_r[0]);
    let track = cfg.track_width_m.max(0.05);
    let wz_kin = ((v_wheel_r - v_wheel_l) + gyro_corr[1] * (p_l[2] - p_r[2])) / track;
    let wheel_vel_discrepancy_ms = (v_bl[0] - v_br[0]).abs();

    let p_lw = mat3_mul_vec(r_wb, p_l);
    let p_rw = mat3_mul_vec(r_wb, p_r);
    let z_fk = (cfg.wheel_radius_m - 0.5 * (p_lw[2] + p_rw[2])).clamp(0.035, 0.22);

    WheelContactSolution {
        p_l,
        p_r,
        v_bl,
        v_br,
        v_avg,
        v_wheel_l,
        v_wheel_r,
        wz_kin,
        wheel_vel_discrepancy_ms,
        z_fk,
        wheel_quiet,
        leg_quiet,
    }
}
