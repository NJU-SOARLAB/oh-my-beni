use beni_odom::{
    leg_axle_fk, register_builtin_modules, WheelEskfModule, WheelKinematicModule,
};
use beni_protocol::{
    ExternalPoseInput, ImuSampleInput, JointSampleInput, LocalizationHost, LocalizationKind,
    LocalizationModule, OdomConfig, URDF_WHEEL_RADIUS_M, URDF_WHEEL_TRACK_M,
};

fn run_both_backends(mut test_fn: impl FnMut(&str, &mut dyn LocalizationModule)) {
    let mut kin = WheelKinematicModule::default();
    test_fn("wheel_kinematic", &mut kin);
    let mut eskf = WheelEskfModule::default();
    test_fn("wheel_eskf", &mut eskf);
}

#[test]
fn urdf_forward_kinematics_matches_open_beni_mjcf_refpos() {
    let cfg = OdomConfig::default();
    let p_l = leg_axle_fk(1.0, 0.3, 0.5, &cfg);
    let p_r = leg_axle_fk(-1.0, 0.3, 0.5, &cfg);

    assert!((p_l[0] - (-0.0130718474)).abs() < 1e-6);
    assert!((p_l[1] - 0.093).abs() < 1e-9);
    assert!((p_l[2] - (-0.0729394178)).abs() < 1e-6);
    assert!((p_r[1] - (-0.093)).abs() < 1e-9);
    assert!((p_l[1] - p_r[1] - URDF_WHEEL_TRACK_M).abs() < 1e-9);
    let z_base = URDF_WHEEL_RADIUS_M - p_l[2];
    assert!((z_base - 0.1109394178).abs() < 1e-6);
}

#[test]
fn straight_line_forward_travel_integrates_exact_distance() {
    run_both_backends(|name, odom| {
        let v_target = 0.50;
        let dq_w = -v_target / URDF_WHEEL_RADIUS_M;
        for step in 0..=200 {
            let ts_ns = (step as u64) * 10_000_000;
            odom.update_imu(&ImuSampleInput {
                sample_ts_ns: ts_ns,
                gyro: [0.0, 0.0, 0.0],
                accel: [0.0, 0.0, 9.81],
                euler: [0.0, 0.0, 0.0],
                online: true,
            });
            if step % 2 == 0 {
                odom.update_joints(&JointSampleInput {
                    sample_ts_ns: ts_ns,
                    position: [0.3, 0.5, dq_w * (step as f64 * 0.01), 0.3, 0.5, dq_w * (step as f64 * 0.01), 0.0],
                    velocity: [0.0, 0.0, dq_w, 0.0, 0.0, dq_w, 0.0],
                    online_mask: 0x7F,
                });
            }
        }
        let est = odom.estimate();
        assert!((est.x - 1.0).abs() < 0.03, "{name}: expected x~1.0m, got {}", est.x);
        assert!(est.y.abs() < 0.01, "{name}: expected y~0, got {}", est.y);
        assert!((est.z - 0.1109).abs() < 0.005, "{name}: expected z~0.111m, got {}", est.z);
        assert!(!est.slip_detected, "{name}: unexpected slip");
    });
}

#[test]
fn in_place_yaw_turn_has_zero_pivot_drift_and_exact_lever_arm_kinematics() {
    run_both_backends(|name, odom| {
        let wz = std::f64::consts::FRAC_PI_2;
        let dq_lw = (wz * URDF_WHEEL_TRACK_M * 0.5) / URDF_WHEEL_RADIUS_M;
        let dq_rw = -dq_lw;
        let x_axle = leg_axle_fk(1.0, 0.3, 0.5, &OdomConfig::default())[0];

        let mut est_90 = None;
        for step in 0..=400 {
            let ts_ns = (step as u64) * 10_000_000;
            odom.update_imu(&ImuSampleInput {
                sample_ts_ns: ts_ns,
                gyro: [0.0, 0.0, wz],
                accel: [0.0, 0.0, 9.81],
                euler: [0.0, 0.0, 0.0],
                online: true,
            });
            if step % 2 == 0 {
                odom.update_joints(&JointSampleInput {
                    sample_ts_ns: ts_ns,
                    position: [0.3, 0.5, 0.0, 0.3, 0.5, 0.0, 0.0],
                    velocity: [0.0, 0.0, dq_lw, 0.0, 0.0, dq_rw, 0.0],
                    online_mask: 0x7F,
                });
            }
            if step == 100 {
                est_90 = Some(odom.estimate());
            }
        }
        let est90 = est_90.unwrap();
        assert!((est90.yaw - std::f64::consts::FRAC_PI_2).abs() < 0.04, "{name}: yaw90={}", est90.yaw);
        let pivot_x = est90.x + x_axle * est90.yaw.cos();
        let pivot_y = est90.y + x_axle * est90.yaw.sin();
        assert!((pivot_x - x_axle).abs() < 0.006, "{name}: pivot_x={pivot_x}");
        assert!(pivot_y.abs() < 0.006, "{name}: pivot_y={pivot_y}");

        let est360 = odom.estimate();
        assert!(est360.x.hypot(est360.y) < 0.015, "{name}: 360 loop error ({}, {})", est360.x, est360.y);
    });
}

#[test]
fn crouch_and_stand_in_place_cancels_false_wheel_motion() {
    run_both_backends(|name, odom| {
        let cfg = OdomConfig::default();
        for step in 0..=200 {
            let t = step as f64 * 0.01;
            let ts_ns = (step as u64) * 10_000_000;
            let q1 = 0.3 + 0.20 * (std::f64::consts::TAU * 0.5 * t).sin();
            let dq1 = 0.20 * std::f64::consts::TAU * 0.5 * (std::f64::consts::TAU * 0.5 * t).cos();
            let q2 = 0.5 + 0.35 * (std::f64::consts::TAU * 0.5 * t).sin();
            let dq2 = 0.35 * std::f64::consts::TAU * 0.5 * (std::f64::consts::TAU * 0.5 * t).cos();
            let dp = beni_odom::leg_axle_vel(q1, q2, dq1, dq2, &cfg);
            let dq_w = dp[0] / URDF_WHEEL_RADIUS_M - dq1 - dq2;

            odom.update_imu(&ImuSampleInput {
                sample_ts_ns: ts_ns,
                gyro: [0.0, 0.0, 0.0],
                accel: [0.0, 0.0, 9.81],
                euler: [0.0, 0.0, 0.0],
                online: true,
            });
            if step % 2 == 0 {
                odom.update_joints(&JointSampleInput {
                    sample_ts_ns: ts_ns,
                    position: [q1, q2, 0.0, q1, q2, 0.0, 0.0],
                    velocity: [dq1, dq2, dq_w, dq1, dq2, dq_w, 0.0],
                    online_mask: 0x7F,
                });
            }
        }
        let est = odom.estimate();
        assert!(est.x.abs() < 0.01, "{name}: crouch x drifted {}", est.x);
        assert!(est.y.abs() < 0.01, "{name}: crouch y drifted {}", est.y);
    });
}

#[test]
fn active_two_wheel_balancing_learns_yaw_gyro_bias() {
    run_both_backends(|name, odom| {
        let true_bias_z = 0.025;
        for step in 0..=250 {
            let t = step as f64 * 0.01;
            let ts_ns = (step as u64) * 10_000_000;
            let dq_bal = 0.5 * (t * 8.0).sin();
            odom.update_imu(&ImuSampleInput {
                sample_ts_ns: ts_ns,
                gyro: [0.0, 0.0, true_bias_z],
                accel: [0.0, 0.0, 9.81],
                euler: [0.0, 0.0, 0.0],
                online: true,
            });
            if step % 2 == 0 {
                odom.update_joints(&JointSampleInput {
                    sample_ts_ns: ts_ns,
                    position: [0.3, 0.5, 0.0, 0.3, 0.5, 0.0, 0.0],
                    velocity: [0.0, 0.0, dq_bal, 0.0, 0.0, dq_bal, 0.0],
                    online_mask: 0x7F,
                });
            }
        }
        let est = odom.estimate();
        assert!(
            (est.gyro_bias[2] - true_bias_z).abs() < 0.004,
            "{name}: bias_z did not converge: {:?}",
            est.gyro_bias
        );
    });
}

#[test]
fn tipped_over_robot_halts_phantom_wheel_integration() {
    run_both_backends(|name, odom| {
        for step in 0..=100 {
            let ts_ns = (step as u64) * 10_000_000;
            odom.update_imu(&ImuSampleInput {
                sample_ts_ns: ts_ns,
                gyro: [0.0, 0.0, 0.0],
                accel: [0.0, 9.80, -0.34],
                euler: [1.605, 0.0, 0.0],
                online: true,
            });
            if step % 2 == 0 {
                odom.update_joints(&JointSampleInput {
                    sample_ts_ns: ts_ns,
                    position: [0.3, 0.5, 0.0, 0.3, 0.5, 0.0, 0.0],
                    velocity: [0.0, 0.0, -120.0, 0.0, 0.0, -120.0, 0.0],
                    online_mask: 0x7F,
                });
            }
        }
        let est = odom.estimate();
        assert!(!est.grounded, "{name}: fallen robot must not be grounded");
        assert!(est.x.hypot(est.y) < 0.05, "{name}: phantom travel ({}, {})", est.x, est.y);
    });
}

#[test]
fn eskf_mahalanobis_slip_gating_and_external_vio_fusion_and_accel_bias() {
    let mut eskf = WheelEskfModule::default();
    let true_ba_x = 0.25; // m/s^2 accelerometer bias
    for step in 0..=300 {
        let ts_ns = (step as u64) * 10_000_000;
        eskf.update_imu(&ImuSampleInput {
            sample_ts_ns: ts_ns,
            gyro: [0.0, 0.0, 0.0],
            accel: [true_ba_x, 0.0, 9.81],
            euler: [1e-4, -1e-4, 0.0],
            online: true,
        });
        if step % 2 == 0 {
            eskf.update_joints(&JointSampleInput {
                sample_ts_ns: ts_ns,
                position: [0.3, 0.5, 0.0, 0.3, 0.5, 0.0, 0.0],
                velocity: [0.0; 7],
                online_mask: 0x7F,
            });
        }
    }
    let est = eskf.estimate();
    assert!(
        (est.accel_bias[0] - true_ba_x).abs() < 0.08,
        "ESKF should learn accel bias b_a[0]~0.25, got {:?}",
        est.accel_bias
    );

    // Inject sudden ice spinout (+4.0 m/s wheel speed spike) -> Mahalanobis must flag slip!
    eskf.update_joints(&JointSampleInput {
        sample_ts_ns: 3_020_000_000,
        position: [0.3, 0.5, 0.0, 0.3, 0.5, 0.0, 0.0],
        velocity: [0.0, 0.0, -105.0, 0.0, 0.0, -105.0, 0.0],
        online_mask: 0x7F,
    });
    let slip_est = eskf.estimate();
    assert!(slip_est.slip_detected);
    assert!(slip_est.mahalanobis_sq > 11.34, "Expected d^2 > 11.34, got {}", slip_est.mahalanobis_sq);

    // Fuse external global VIO / MoCap pose (2 consecutive updates with 5 mm std converge to 2.0 m)
    for k in 0..2 {
        assert!(eskf.update_external_pose(&ExternalPoseInput {
            stamp_ns: 3_040_000_000 + k * 20_000_000,
            x: 2.0,
            y: -1.0,
            z: 0.11,
            quat: None,
            yaw: Some(0.5),
            pos_std_m: 0.005,
            yaw_std_rad: 0.005,
            frame_kind: LocalizationKind::Global,
        }));
    }
    let fused = eskf.estimate();
    assert_eq!(fused.localization_kind, "global");
    assert!((fused.x - 2.0).abs() < 0.25, "External pose update should pull x toward 2.0, got {}", fused.x);
}

#[test]
fn localization_host_hot_swaps_and_unloads_modules_cleanly() {
    let mut host = LocalizationHost::new();
    // Without builtin registration, only `none` exists
    assert_eq!(host.active_info().id, "none");
    assert_eq!(host.active_info().kind, LocalizationKind::None);
    assert_eq!(host.available_modules().len(), 1);

    // Register loadable modules from beni-odom
    register_builtin_modules(&mut host);
    assert_eq!(host.available_modules().len(), 4);

    let info = host.load("wheel_eskf").unwrap();
    assert_eq!(info.id, "wheel_eskf");
    assert!(info.uses_covariance_filter);
    assert_eq!(host.estimate().module_id, "wheel_eskf");
    assert_eq!(host.estimate().localization_kind, "relative");

    let info2 = host.load("wheel_kinematic").unwrap();
    assert_eq!(info2.id, "wheel_kinematic");
    assert!(!info2.uses_covariance_filter);

    let ext = host.load("external").unwrap();
    assert_eq!(ext.id, "external");
    assert!(host.update_external_pose(&ExternalPoseInput {
        stamp_ns: 100_000_000,
        x: 1.5,
        y: 0.75,
        z: 0.12,
        quat: None,
        yaw: Some(0.3),
        pos_std_m: 0.02,
        yaw_std_rad: 0.02,
        frame_kind: LocalizationKind::Global,
    }));
    let ext_est = host.estimate();
    assert!((ext_est.x - 1.5).abs() < 1e-9);
    assert_eq!(ext_est.localization_kind, "global");

    let unloaded = host.unload();
    assert_eq!(unloaded.id, "none");
    assert_eq!(host.estimate().localization_kind, "none");
}
