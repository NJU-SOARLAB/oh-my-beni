//! Head-to-head Ground-Truth Evaluator: `wheel_kinematic` vs `wheel_eskf` (15-State ESKF)
//! on official MONDO Open-Beni MuJoCo 4.0 physics rollouts.

use beni_odom::register_builtin_modules;
use beni_protocol::{ImuSampleInput, JointSampleInput, LocalizationHost, OdomConfig};
use serde::{Deserialize, Serialize};
use std::env;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;

#[derive(Debug, Deserialize)]
struct SimFrame {
    t_s: f64,
    ts_ns: u64,
    imu_acc: [f64; 3],
    imu_gyro: [f64; 3],
    imu_euler: [f64; 3],
    joint_pos: [f64; 7],
    joint_vel: [f64; 7],
    gt_pos: [f64; 3],
    gt_rpy: [f64; 3],
    gt_vel_body: [f64; 3],
}

#[derive(Debug, Serialize)]
struct ScenarioMetrics {
    scenario: String,
    module_id: String,
    mode: String,
    frames: usize,
    duration_s: f64,
    gt_distance_m: f64,
    ate_xy_rmse_m: f64,
    ate_xy_max_m: f64,
    final_xy_err_m: f64,
    final_drift_pct: f64,
    rpe_1s_trans_rmse_m: f64,
    yaw_rmse_deg: f64,
    final_yaw_err_deg: f64,
    z_rmse_m: f64,
    vx_rmse_ms: f64,
    slip_pct: f64,
    final_gyro_bias: [f64; 3],
    final_accel_bias: [f64; 3],
}

fn wrap_pi(mut a: f64) -> f64 {
    while a > std::f64::consts::PI {
        a -= std::f64::consts::TAU;
    }
    while a < -std::f64::consts::PI {
        a += std::f64::consts::TAU;
    }
    a
}

struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn uniform(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64 + 0.5) / ((1u64 << 53) as f64)
    }
    fn normal(&mut self, std: f64) -> f64 {
        let u1 = self.uniform().max(1e-12);
        let u2 = self.uniform();
        (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos() * std
    }
}

fn eval_one(
    path: &Path,
    module_id: &str,
    mode: &str,
    joint_stride: usize,
    noisy: bool,
    use_ahrs: bool,
    csv_out_dir: Option<&Path>,
) -> ScenarioMetrics {
    let scenario = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_string();
    let f = File::open(path).expect("open rollout jsonl");
    let frames: Vec<SimFrame> = BufReader::new(f)
        .lines()
        .map(|l| serde_json::from_str::<SimFrame>(&l.unwrap()).unwrap())
        .collect();

    let mut host = LocalizationHost::new();
    register_builtin_modules(&mut host);
    let mut cfg = OdomConfig::default();
    cfg.use_firmware_roll_pitch = use_ahrs;
    host.set_config(cfg);
    host.load(module_id).expect("load module");

    let x0 = frames[0].gt_pos[0];
    let y0 = frames[0].gt_pos[1];
    let yaw0 = frames[0].gt_rpy[2];
    let (s0, c0) = (-yaw0).sin_cos();

    let mut rng = Rng::new(2026_1201);
    let gyro_bias_true = if noisy { [0.015, -0.012, 0.025] } else { [0.0; 3] };
    let accel_bias_true = if noisy { [0.12, -0.08, 0.15] } else { [0.0; 3] };

    let mut gt_traj = Vec::with_capacity(frames.len());
    let mut est_traj = Vec::with_capacity(frames.len());
    let mut csv_file = csv_out_dir.map(|dir| {
        let _ = fs::create_dir_all(dir);
        let mut cf = File::create(dir.join(format!("{scenario}_{module_id}_{mode}.csv"))).unwrap();
        writeln!(
            cf,
            "t_s,gt_x,gt_y,gt_z,gt_yaw,est_x,est_y,est_z,est_yaw,gt_vx,est_vx,slip,maha_sq,bias_gz,bias_ax,std_x"
        )
        .unwrap();
        cf
    });

    let mut gt_dist = 0.0f64;
    let mut sum_xy_sq = 0.0f64;
    let mut max_xy = 0.0f64;
    let mut sum_yaw_sq = 0.0f64;
    let mut sum_z_sq = 0.0f64;
    let mut sum_vx_sq = 0.0f64;
    let mut slip_cnt = 0usize;

    for (idx, fr) in frames.iter().enumerate() {
        let dx_w = fr.gt_pos[0] - x0;
        let dy_w = fr.gt_pos[1] - y0;
        let gx = c0 * dx_w - s0 * dy_w;
        let gy = s0 * dx_w + c0 * dy_w;
        let gz = fr.gt_pos[2];
        let gyaw = wrap_pi(fr.gt_rpy[2] - yaw0);
        if idx > 0 {
            let prev: (f64, f64, f64, f64) = gt_traj[idx - 1];
            gt_dist += ((gx - prev.0).powi(2) + (gy - prev.1).powi(2)).sqrt();
        }
        gt_traj.push((gx, gy, gz, gyaw));

        let mut gyro = fr.imu_gyro;
        let mut acc = fr.imu_acc;
        let mut euler = fr.imu_euler;
        let mut jpos = fr.joint_pos;
        let mut jvel = fr.joint_vel;

        if noisy {
            for k in 0..3 {
                gyro[k] += gyro_bias_true[k] + rng.normal(0.005);
                acc[k] += accel_bias_true[k] + rng.normal(0.08);
            }
            euler[0] += rng.normal(0.005);
            euler[1] += rng.normal(0.005);
            for k in 0..7 {
                jpos[k] += rng.normal(0.002);
                jvel[k] += rng.normal(0.03);
            }
        }

        host.update_imu(&ImuSampleInput {
            sample_ts_ns: fr.ts_ns,
            gyro,
            accel: acc,
            euler,
            online: true,
        });
        if idx % joint_stride == 0 {
            host.update_joints(&JointSampleInput {
                sample_ts_ns: fr.ts_ns,
                position: jpos,
                velocity: jvel,
                online_mask: 0x7F,
            });
        }

        let est = host.estimate();
        est_traj.push((est.x, est.y, est.z, est.yaw));

        let xy_err = ((est.x - gx).powi(2) + (est.y - gy).powi(2)).sqrt();
        let yaw_err = wrap_pi(est.yaw - gyaw).abs();
        sum_xy_sq += xy_err * xy_err;
        max_xy = max_xy.max(xy_err);
        sum_yaw_sq += yaw_err * yaw_err;
        sum_z_sq += (est.z - gz).powi(2);
        sum_vx_sq += (est.vx - fr.gt_vel_body[0]).powi(2);
        if est.slip_detected {
            slip_cnt += 1;
        }

        if let Some(cf) = csv_file.as_mut() {
            writeln!(
                cf,
                "{:.4},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{},{:.3},{:.6},{:.6},{:.6}",
                fr.t_s,
                gx,
                gy,
                gz,
                gyaw,
                est.x,
                est.y,
                est.z,
                est.yaw,
                fr.gt_vel_body[0],
                est.vx,
                if est.slip_detected { 1 } else { 0 },
                est.mahalanobis_sq,
                est.gyro_bias[2],
                est.accel_bias[0],
                est.pose_cov_diag[0].max(0.0).sqrt(),
            )
            .unwrap();
        }
    }

    let delta = 100usize;
    let mut rpe_t_sq = 0.0f64;
    let mut rpe_n = 0usize;
    if frames.len() > delta {
        for i in 0..(frames.len() - delta) {
            let (gx1, gy1, _, gyaw1) = gt_traj[i];
            let (gx2, gy2, _, _) = gt_traj[i + delta];
            let (ex1, ey1, _, eyaw1) = est_traj[i];
            let (ex2, ey2, _, _) = est_traj[i + delta];
            let (sg, cg) = (-gyaw1).sin_cos();
            let g_dx = cg * (gx2 - gx1) - sg * (gy2 - gy1);
            let g_dy = sg * (gx2 - gx1) + cg * (gy2 - gy1);
            let (se, ce) = (-eyaw1).sin_cos();
            let e_dx = ce * (ex2 - ex1) - se * (ey2 - ey1);
            let e_dy = se * (ex2 - ex1) + ce * (ey2 - ey1);
            rpe_t_sq += (e_dx - g_dx).powi(2) + (e_dy - g_dy).powi(2);
            rpe_n += 1;
        }
    }

    let n = frames.len() as f64;
    let last_gt = *gt_traj.last().unwrap();
    let last_est = *est_traj.last().unwrap();
    let final_xy_err = ((last_est.0 - last_gt.0).powi(2) + (last_est.1 - last_gt.1).powi(2)).sqrt();
    let final_yaw_err = wrap_pi(last_est.3 - last_gt.3).abs();
    let final_est = host.estimate();

    ScenarioMetrics {
        scenario,
        module_id: module_id.to_string(),
        mode: mode.to_string(),
        frames: frames.len(),
        duration_s: frames.last().unwrap().t_s - frames[0].t_s,
        gt_distance_m: gt_dist,
        ate_xy_rmse_m: (sum_xy_sq / n).sqrt(),
        ate_xy_max_m: max_xy,
        final_xy_err_m: final_xy_err,
        final_drift_pct: if gt_dist > 0.2 {
            final_xy_err / gt_dist * 100.0
        } else {
            0.0
        },
        rpe_1s_trans_rmse_m: if rpe_n > 0 {
            (rpe_t_sq / rpe_n as f64).sqrt()
        } else {
            0.0
        },
        yaw_rmse_deg: (sum_yaw_sq / n).sqrt().to_degrees(),
        final_yaw_err_deg: final_yaw_err.to_degrees(),
        z_rmse_m: (sum_z_sq / n).sqrt(),
        vx_rmse_ms: (sum_vx_sq / n).sqrt(),
        slip_pct: slip_cnt as f64 / n * 100.0,
        final_gyro_bias: final_est.gyro_bias,
        final_accel_bias: final_est.accel_bias,
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        eprintln!("Usage: odom_eval <rollouts_dir> [csv_out_dir]");
        std::process::exit(2);
    }
    let dir = Path::new(&args[1]);
    let csv_dir = args.get(2).map(Path::new);

    let mut files: Vec<_> = fs::read_dir(dir)
        .expect("read rollouts dir")
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("jsonl"))
        .collect();
    files.sort();

    let mut all = Vec::new();
    println!(
        "{:<20} {:<15} {:<11} {:>6} {:>7} {:>7} {:>7} {:>7} {:>7} {:>6} {:>6}",
        "Scenario", "Module", "Mode", "Dist", "ATE", "EndE", "Drift%", "RPE1s", "YawE", "zRMSE", "Slip%"
    );
    println!("{}", "-".repeat(112));

    for path in &files {
        for (mode, noisy, use_ahrs) in [
            ("clean_50hz", false, true),
            ("noisy_bias", true, true),
            ("no_ahrs", false, false),
        ] {
            for module_id in ["wheel_kinematic", "wheel_eskf"] {
                let save_csv = if mode != "no_ahrs" { csv_dir } else { None };
                let m = eval_one(path, module_id, mode, 2, noisy, use_ahrs, save_csv);
                println!(
                    "{:<20} {:<15} {:<11} {:>5.2}m {:>5.1}cm {:>5.1}cm {:>6.2}% {:>5.1}cm {:>5.2}° {:>4.1}mm {:>5.1}%",
                    m.scenario,
                    m.module_id,
                    m.mode,
                    m.gt_distance_m,
                    m.ate_xy_rmse_m * 100.0,
                    m.final_xy_err_m * 100.0,
                    m.final_drift_pct,
                    m.rpe_1s_trans_rmse_m * 100.0,
                    m.yaw_rmse_deg,
                    m.z_rmse_m * 1000.0,
                    m.slip_pct,
                );
                all.push(m);
            }
        }
    }

    if let Some(dir) = csv_dir {
        fs::write(
            dir.join("summary.json"),
            serde_json::to_string_pretty(&all).unwrap(),
        )
        .unwrap();
    }
}
