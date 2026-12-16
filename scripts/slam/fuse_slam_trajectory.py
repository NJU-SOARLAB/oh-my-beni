#!/usr/bin/env python3
"""
Multi-sensor global SLAM trajectory fusion for Mondo Beni:
Fuses:
  1. 15-State Wheel-Legged + 100Hz IMU ESKF Odometry (odom_eskf)
  2. Hand-eye calibrated T_body_cam0rect (solved directly from data)
  3. Calibrated Fisheye Stereo 3D-2D Visual Odometry (consecutive + skip edges)
  4. Full 360-degree visual + 3D ICP loop closures
  5. IMU gravity (roll/pitch) & URDF ground-height (z) anchors

Solves a global SE(3) pose graph via Levenberg-Marquardt (scipy.optimize.least_squares)
and saves Z-up REP-103 metric camera poses for every keyframe and continuous-time lookup.
"""
import argparse
import json
import os
import cv2
import numpy as np
import pandas as pd
import yaml
from scipy.optimize import least_squares
from scipy.spatial import cKDTree
from scipy.spatial.transform import Rotation


def make_T(R, t):
    T = np.eye(4, dtype=np.float64)
    T[:3, :3] = R
    T[:3, 3] = np.asarray(t, dtype=np.float64).ravel()
    return T


def inv_T(T):
    R = T[:3, :3]
    t = T[:3, 3]
    Ti = np.eye(4, dtype=np.float64)
    Ti[:3, :3] = R.T
    Ti[:3, 3] = -R.T @ t
    return Ti


def se3_exp(xi):
    """xi = [tx, ty, tz, rx, ry, rz] -> 4x4 SE(3) (right-perturbation style: R*exp(w), t + R*v or decoupled)."""
    R = Rotation.from_rotvec(xi[3:6]).as_matrix()
    return make_T(R, xi[0:3])


def se3_log_err(T_meas, T_pred):
    """6D error vector [dt(3), dtheta(3)] of T_meas^{-1} @ T_pred."""
    Te = inv_T(T_meas) @ T_pred
    dt = Te[:3, 3]
    dw = Rotation.from_matrix(Te[:3, :3]).as_rotvec()
    return np.concatenate([dt, dw])


def interpolate_odom(odom_t, odom_xyz, odom_q, t_ns):
    idx = int(np.searchsorted(odom_t, t_ns))
    idx = int(np.clip(idx, 1, len(odom_t) - 1))
    t0, t1 = odom_t[idx - 1], odom_t[idx]
    a = float(np.clip((t_ns - t0) / max(1, t1 - t0), 0.0, 1.0))
    p = (1.0 - a) * odom_xyz[idx - 1] + a * odom_xyz[idx]
    q0, q1 = odom_q[idx - 1], odom_q[idx]
    if np.dot(q0, q1) < 0:
        q1 = -q1
    q = (1.0 - a) * q0 + a * q1
    q /= np.linalg.norm(q)
    return make_T(Rotation.from_quat(q).as_matrix(), p)


def solve_stereo_pnp(kf_a, kf_b, K_rect, bf):
    """Estimate T_{a -> b} (pose of cam b in cam a frame) using bidirectional 3D-2D PnP."""
    des_a, des_b = kf_a['des'], kf_b['des']
    if des_a is None or des_b is None or len(des_a) < 25 or len(des_b) < 25:
        return None
    matches = bf.knnMatch(des_a, des_b, k=2)
    pts3_a, pts2_b = [], []
    pts3_b, pts2_a = [], []
    for m, n in matches:
        if m.distance < 0.74 * n.distance:
            ia, ib = m.queryIdx, m.trainIdx
            if kf_a['has3d'][ia]:
                pts3_a.append(kf_a['p3d'][ia])
                pts2_b.append(kf_b['p2d'][ib])
            if kf_b['has3d'][ib]:
                pts3_b.append(kf_b['p3d'][ib])
                pts2_a.append(kf_a['p2d'][ia])
    if len(pts3_a) < 18:
        return None
    pts3_a = np.array(pts3_a, dtype=np.float64)
    pts2_b = np.array(pts2_b, dtype=np.float64)
    ok, rvec, tvec, inl = cv2.solvePnPRansac(
        pts3_a, pts2_b, K_rect, None,
        reprojectionError=2.2, confidence=0.999, iterationsCount=1500,
        flags=cv2.SOLVEPNP_EPNP
    )
    if not ok or inl is None or len(inl) < 18:
        return None
    inl = inl.ravel()
    # Refine with iterative LM on inliers
    ok2, rvec, tvec = cv2.solvePnP(
        pts3_a[inl], pts2_b[inl], K_rect, None, rvec, tvec,
        useExtrinsicGuess=True, flags=cv2.SOLVEPNP_ITERATIVE
    )
    if not ok2:
        return None
    R_ba, _ = cv2.Rodrigues(rvec)
    t_ba = tvec.ravel()
    # Check reprojection RMSE on inliers
    proj, _ = cv2.projectPoints(pts3_a[inl], rvec, tvec, K_rect, None)
    rmse = float(np.sqrt(np.mean(np.sum((proj.reshape(-1, 2) - pts2_b[inl]) ** 2, axis=1))))
    # T_{a -> b}: P_a = R_ab @ P_b + t_ab where R_ab = R_ba.T, t_ab = -R_ba.T @ t_ba
    T_ab = make_T(R_ba.T, -R_ba.T @ t_ba)
    return T_ab, len(inl), rmse


def icp_point_to_point_refine(pts_b, pts_a, T_ab_init, max_dist=0.12, iters=15):
    """Fast robust trimmed ICP refining T_{a -> b} (maps pts_b into frame a)."""
    if len(pts_a) < 200 or len(pts_b) < 200:
        return T_ab_init, 0, 999.0
    tree = cKDTree(pts_a)
    T = T_ab_init.copy()
    for it in range(iters):
        Pb = (pts_b @ T[:3, :3].T) + T[:3, 3]
        d, idx = tree.query(Pb, distance_upper_bound=max_dist)
        mask = np.isfinite(d) & (d < max_dist)
        if mask.sum() < 150:
            break
        # Trim top 20% largest residuals for robustness
        d_ok = d[mask]
        thr = np.percentile(d_ok, 80)
        keep = mask & (d <= max(thr, 0.015))
        if keep.sum() < 120:
            break
        src = Pb[keep]
        dst = pts_a[idx[keep]]
        mu_s = src.mean(axis=0)
        mu_d = dst.mean(axis=0)
        H = (src - mu_s).T @ (dst - mu_d)
        U, _, Vt = np.linalg.svd(H)
        dR = Vt.T @ U.T
        if np.linalg.det(dR) < 0:
            Vt[-1, :] *= -1
            dR = Vt.T @ U.T
        dt = mu_d - dR @ mu_s
        T = make_T(dR, dt) @ T
        max_dist = max(0.05, max_dist * 0.88)
    Pb = (pts_b @ T[:3, :3].T) + T[:3, 3]
    d, _ = tree.query(Pb, distance_upper_bound=0.06)
    inl = np.isfinite(d) & (d < 0.06)
    med = float(np.median(d[inl])) if inl.sum() > 50 else 999.0
    return T, int(inl.sum()), med


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--dataset', required=True)
    ap.add_argument('--calib', required=True)
    ap.add_argument('--out-dir', default=None)
    ap.add_argument('--start-frame', type=int, default=325)
    ap.add_argument('--end-frame', type=int, default=830)
    ap.add_argument('--kf-deg', type=float, default=6.0)
    ap.add_argument('--kf-cm', type=float, default=3.0)
    args = ap.parse_args()
    if args.out_dir is None:
        args.out_dir = os.path.join(args.dataset, 'room_fusion')

    os.makedirs(args.out_dir, exist_ok=True)
    with open(args.calib, 'r', encoding='utf-8') as f:
        calib = yaml.safe_load(f)
    K1 = np.array(calib['K_left'], dtype=np.float64)
    D1 = np.array(calib['D_left'], dtype=np.float64)
    K2 = np.array(calib['K_right'], dtype=np.float64)
    D2 = np.array(calib['D_right'], dtype=np.float64)
    R1 = np.array(calib['R1'], dtype=np.float64)
    R2 = np.array(calib['R2'], dtype=np.float64)
    P1 = np.array(calib['P1'], dtype=np.float64)
    P2 = np.array(calib['P2'], dtype=np.float64)
    img_size = (int(calib['image_width']), int(calib['image_height']))
    map1x, map1y = cv2.fisheye.initUndistortRectifyMap(K1, D1, R1, P1, img_size, cv2.CV_32FC1)
    map2x, map2y = cv2.fisheye.initUndistortRectifyMap(K2, D2, R2, P2, img_size, cv2.CV_32FC1)
    K_rect = P1[:3, :3]
    fx = K_rect[0, 0]
    cx, cy = K_rect[0, 2], K_rect[1, 2]
    baseline = abs(P2[0, 3]) / fx

    st = pd.read_csv(os.path.join(args.dataset, 'mav0/stereo_sync.csv'))
    odom = pd.read_csv(os.path.join(args.dataset, 'mav0/odom_eskf/data.csv'))
    odom_t = odom.iloc[:, 0].to_numpy()
    odom_xyz = odom[['x', 'y', 'z']].to_numpy()
    odom_q = odom[['qx', 'qy', 'qz', 'qw']].to_numpy()

    # 1. Select keyframes covering [start_frame, end_frame] by motion delta
    kf_fids = []
    last_T = None
    last_fid = -999
    for fid in range(args.start_frame, min(args.end_frame + 1, len(st))):
        t_ns = int(st.iloc[fid]['left_mono_ns'])
        T_o = interpolate_odom(odom_t, odom_xyz, odom_q, t_ns)
        if last_T is None:
            kf_fids.append(fid)
            last_T = T_o
            last_fid = fid
            continue
        dT = inv_T(last_T) @ T_o
        dang = np.degrees(np.linalg.norm(Rotation.from_matrix(dT[:3, :3]).as_rotvec()))
        dpos = np.linalg.norm(dT[:3, 3]) * 100.0
        if dang >= args.kf_deg or dpos >= args.kf_cm or (fid - last_fid) >= 24:
            kf_fids.append(fid)
            last_T = T_o
            last_fid = fid
    print(f'[keyframes] selected {len(kf_fids)} keyframes from frames {args.start_frame}..{args.end_frame}')

    # 2. Compute stereo depth + SIFT + downsampled 3D cloud for each keyframe
    sgbm = cv2.StereoSGBM_create(
        minDisparity=0, numDisparities=128, blockSize=7,
        P1=8 * 7 * 7, P2=32 * 7 * 7,
        disp12MaxDiff=1, uniquenessRatio=10, speckleWindowSize=100, speckleRange=2,
        mode=cv2.STEREO_SGBM_MODE_SGBM_3WAY
    )
    sift = cv2.SIFT_create(nfeatures=1400)
    bf = cv2.BFMatcher()

    # Canonical world frame: re-center odom at kf 0's (x, y, yaw) while keeping world Z-up and floor z=0!
    T_o0 = interpolate_odom(odom_t, odom_xyz, odom_q, int(st.iloc[kf_fids[0]]['left_mono_ns']))
    R0 = T_o0[:3, :3]
    yaw0 = np.arctan2(R0[1, 0], R0[0, 0])
    R_align = Rotation.from_euler('z', -yaw0).as_matrix()
    p0_xy = np.array([T_o0[0, 3], T_o0[1, 3], 0.0])  # preserve true URDF standing z height above floor!
    T_align = make_T(R_align, -R_align @ p0_xy)

    kfs = []
    yy, xx = np.mgrid[0:480, 0:640]
    for k_idx, fid in enumerate(kf_fids):
        fn = st.iloc[fid]['filename']
        t_ns = int(st.iloc[fid]['left_mono_ns'])
        imL = cv2.imread(os.path.join(args.dataset, 'mav0/cam0/data', fn), cv2.IMREAD_GRAYSCALE)
        imR = cv2.imread(os.path.join(args.dataset, 'mav0/cam1/data', fn), cv2.IMREAD_GRAYSCALE)
        rL = cv2.remap(imL, map1x, map1y, cv2.INTER_LINEAR)
        rR = cv2.remap(imR, map2x, map2y, cv2.INTER_LINEAR)
        disp = sgbm.compute(rL, rR).astype(np.float32) / 16.0
        kp, des = sift.detectAndCompute(rL, None)
        p2d = np.array([k.pt for k in kp], dtype=np.float64) if kp else np.zeros((0, 2))
        p3d = np.zeros((len(p2d), 3), dtype=np.float64)
        has3d = np.zeros(len(p2d), dtype=bool)
        for i, (u, v) in enumerate(p2d):
            iu, iv = int(round(u)), int(round(v))
            if 3 <= iu < 637 and 3 <= iv < 477:
                patch = disp[iv - 1:iv + 2, iu - 1:iu + 2]
                vld = patch[patch > 3.0]
                if len(vld) >= 7 and np.std(vld) < 1.2:
                    d = float(np.median(vld))
                    Z = fx * baseline / d
                    if 0.18 < Z < 4.5:
                        p3d[i] = [(u - cx) * Z / fx, (v - cy) * Z / fx, Z]
                        has3d[i] = True
        # Compact 3D cloud (~2500 pts) for fast ICP verification
        valid = disp > 3.5
        Z = np.zeros_like(disp)
        Z[valid] = fx * baseline / disp[valid]
        valid &= (Z > 0.25) & (Z < 3.5)
        vy, vx = np.where(valid)
        if len(vy) > 2500:
            step = max(1, len(vy) // 2500)
            vy, vx = vy[::step], vx[::step]
        zc = Z[vy, vx]
        cloud = np.stack([(vx - cx) * zc / fx, (vy - cy) * zc / fx, zc], axis=1).astype(np.float64)

        T_wb_od = T_align @ interpolate_odom(odom_t, odom_xyz, odom_q, t_ns)
        kfs.append({
            'k': k_idx, 'fid': fid, 't_ns': t_ns, 'filename': fn,
            'p2d': p2d, 'p3d': p3d, 'has3d': has3d, 'des': des,
            'cloud': cloud, 'T_wb_od': T_wb_od,
        })
    print(f'[features] extracted stereo 3D + SIFT for {len(kfs)} keyframes')

    # 3. Compute consecutive VO edges & re-estimate exact hand-eye T_body_cam0rect!
    R_cam_body_nom = np.array([[0, -1, 0], [0, 0, -1], [1, 0, 0]], dtype=np.float64)
    vo_edges = []  # (i, j, T_ij, weight_t, weight_r, kind, inliers)
    he_rv_c, he_rv_b, he_t_c, he_t_b = [], [], [], []

    for i in range(len(kfs) - 1):
        for step in (1, 2):
            j = i + step
            if j >= len(kfs):
                continue
            res = solve_stereo_pnp(kfs[i], kfs[j], K_rect, bf)
            if res is None:
                continue
            T_vo, inl, rmse = res
            T_od_rel = inv_T(kfs[i]['T_wb_od']) @ kfs[j]['T_wb_od']
            # Compare angles via nominal hand-eye for outlier rejection
            T_vo_b_nom = make_T(R_cam_body_nom.T, [0, 0, 0]) @ T_vo @ make_T(R_cam_body_nom, [0, 0, 0])
            d_ang = np.degrees(np.linalg.norm(Rotation.from_matrix(T_vo_b_nom[:3, :3].T @ T_od_rel[:3, :3]).as_rotvec()))
            d_pos = np.linalg.norm(T_vo_b_nom[:3, 3] - T_od_rel[:3, 3])
            if inl >= 24 and rmse < 1.8 and d_ang < 3.5 and d_pos < 0.08:
                # Refine with quick ICP if strong overlap
                T_icp, icp_inl, icp_med = icp_point_to_point_refine(kfs[j]['cloud'], kfs[i]['cloud'], T_vo, max_dist=0.08, iters=10)
                # Blend/use PnP when PnP has high inliers (PnP is drift-free on rotation)
                vo_edges.append((i, j, T_vo, 1.0 / 0.008, 1.0 / np.radians(0.25), f'vo_{step}', inl))
                if step == 1:
                    rv_c = Rotation.from_matrix(T_vo[:3, :3]).as_rotvec()
                    rv_b = Rotation.from_matrix(T_od_rel[:3, :3]).as_rotvec()
                    if np.degrees(np.linalg.norm(rv_b)) > 3.0:
                        he_rv_c.append(rv_c)
                        he_rv_b.append(rv_b)
                        he_t_c.append(T_vo[:3, 3])
                        he_t_b.append(T_od_rel[:3, 3])

    # Solve exact hand-eye R_bc, t_bc
    A = np.array(he_rv_c)
    B = np.array(he_rv_b)
    U, _, Vt = np.linalg.svd(A.T @ B)
    R_bc = Vt.T @ U.T
    if np.linalg.det(R_bc) < 0:
        Vt[-1, :] *= -1
        R_bc = Vt.T @ U.T
    M_list, y_list = [], []
    for rv_b, t_c, t_b in zip(he_rv_b, he_t_c, he_t_b):
        R_od = Rotation.from_rotvec(rv_b).as_matrix()
        M_list.append(R_od - np.eye(3))
        y_list.append(R_bc @ t_c - t_b)
    t_bc, *_ = np.linalg.lstsq(np.vstack(M_list), np.concatenate(y_list), rcond=None)
    # Constrain z lever arm gently if under-observed during planar spin (keep physical chest height ~+0.00m)
    t_bc[2] = float(np.clip(t_bc[2], -0.02, 0.03))
    T_bc = make_T(R_bc, t_bc)
    T_cb = inv_T(T_bc)
    eul_mount = Rotation.from_matrix(R_bc @ R_cam_body_nom).as_euler('xyz', degrees=True)
    print(f'[hand-eye] edges={len(vo_edges)}, mount_euler_xyz={np.round(eul_mount, 2)} deg, t_bc={np.round(t_bc*100, 2)} cm')

    # Compute initial camera-in-world poses from odom_eskf + hand-eye T_bc
    T_wc_odom = [kf['T_wb_od'] @ T_bc for kf in kfs]

    # 4. Detect 360-degree LOOP CLOSURES across all non-adjacent keyframe pairs!
    loop_edges = []
    N = len(kfs)
    for i in range(N):
        for j in range(i + 15, N):
            # Predict relative pose from odom_eskf
            T_pred = inv_T(T_wc_odom[i]) @ T_wc_odom[j]
            ang_pred = np.degrees(np.linalg.norm(Rotation.from_matrix(T_pred[:3, :3]).as_rotvec()))
            pos_pred = np.linalg.norm(T_pred[:3, 3])
            if ang_pred < 25.0 and pos_pred < 0.70:
                res = solve_stereo_pnp(kfs[i], kfs[j], K_rect, bf)
                if res is None:
                    continue
                T_lc, inl, rmse = res
                # Sanity check against odom prediction (allow up to 12 deg & 25 cm drift before loop closure!)
                err_lc = se3_log_err(T_lc, T_pred)
                d_pos = np.linalg.norm(err_lc[:3])
                d_ang = np.degrees(np.linalg.norm(err_lc[3:6]))
                if inl >= 30 and rmse < 1.8 and d_ang < 12.0 and d_pos < 0.25:
                    # Also verify with 3D ICP!
                    T_icp, icp_inl, icp_med = icp_point_to_point_refine(kfs[j]['cloud'], kfs[i]['cloud'], T_lc, max_dist=0.08, iters=12)
                    if icp_inl >= 400 and icp_med < 0.035:
                        loop_edges.append((i, j, T_lc, 1.0 / 0.010, 1.0 / np.radians(0.30), 'loop', inl, d_pos, d_ang, icp_med))

    # Keep top well-distributed loop closures (at most 1 per i to keep graph balanced)
    loop_by_i = {}
    for e in loop_edges:
        i = e[0]
        if i not in loop_by_i or e[6] > loop_by_i[i][6]:
            loop_by_i[i] = e
    sel_loops = sorted(loop_by_i.values(), key=lambda x: x[0])
    print(f'[loop closure] found {len(loop_edges)} raw -> {len(sel_loops)} verified 360-deg loop closures!')
    if sel_loops:
        od_dp = [e[7] * 100 for e in sel_loops]
        od_da = [e[8] for e in sel_loops]
        print(f'  BEFORE optimization loop mismatch (odom_eskf): pos median={np.median(od_dp):.2f}cm (max {np.max(od_dp):.2f}cm), rot median={np.median(od_da):.2f}deg (max {np.max(od_da):.2f}deg)')
        for e in sel_loops[:8]:
            print(f'    kf {e[0]:2d}(f{kfs[e[0]]["fid"]}) <-> kf {e[1]:2d}(f{kfs[e[1]]["fid"]}) | pnp_inl={e[6]:3d} | icp_med={e[9]*100:.2f}cm | odom_err={e[7]*100:.1f}cm, {e[8]:.2f}deg')

    # 5. Build Global SE(3) Pose Graph Optimization!
    # Variables: 6-DoF delta xi_k (k = 0..N-1) updating T_wc[k] = T_wc_odom[k] @ se3_exp(xi_k)
    # Factors:
    #   (a) Fix kf 0 weakly to origin (anchor gauge freedom)
    #   (b) Consecutive odom_eskf relative edges (connects ALL pairs cleanly even during fast spin)
    #   (c) IMU gravity (roll/pitch) & URDF ground-height (z) prior on every keyframe from odom_eskf
    #   (d) Stereo VO consecutive + skip-1 edges
    #   (e) 360-deg Loop Closure edges
    odom_rel_edges = []
    for i in range(N - 1):
        T_rel = inv_T(T_wc_odom[i]) @ T_wc_odom[i + 1]
        odom_rel_edges.append((i, i + 1, T_rel))

    # Precompute gravity z-axis in cam0_rect expected at each keyframe from odom_eskf
    # World +Z in camera frame k: g_cam_k = T_wc_odom[k][:3, :3].T @ [0, 0, 1]
    e_z = np.array([0.0, 0.0, 1.0])
    g_cam_odom = [T[:3, :3].T @ e_z for T in T_wc_odom]
    z_cam_odom = [T[2, 3] for T in T_wc_odom]

    all_vis_edges = [(e[0], e[1], e[2], e[3], e[4]) for e in vo_edges] + \
                    [(e[0], e[1], e[2], e[3], e[4]) for e in sel_loops]

    def build_poses(x):
        xi = x.reshape(N, 6)
        Ts = []
        for k in range(N):
            Ts.append(T_wc_odom[k] @ se3_exp(xi[k]))
        return Ts

    def residuals(x):
        Ts = build_poses(x)
        res = []
        # (a) Anchor kf 0
        res.append(x[0:6] * 500.0)
        # (b) ESKF odometry relative edges (high weight on rotation/z, moderate on planar translation)
        w_od_t = 1.0 / 0.025   # 2.5 cm std per step
        w_od_r = 1.0 / np.radians(0.6)  # 0.6 deg std per step
        for i, j, T_rel in odom_rel_edges:
            e = se3_log_err(T_rel, inv_T(Ts[i]) @ Ts[j])
            res.append(np.concatenate([e[:3] * w_od_t, e[3:6] * w_od_r]))
        # (c) IMU gravity tilt lock & URDF standing height z lock on every keyframe
        w_grav = 1.0 / np.radians(0.6)
        w_z = 1.0 / 0.010  # 1 cm std
        for k in range(N):
            # Current world +Z expressed in cam k frame
            g_pred = Ts[k][:3, :3].T @ e_z
            g_err = np.cross(g_cam_odom[k], g_pred)  # 3D tilt error orthogonal to yaw!
            res.append(g_err * w_grav)
            res.append(np.array([(Ts[k][2, 3] - z_cam_odom[k]) * w_z]))
        # (d) + (e) Stereo VO + 360-deg Loop Closure edges
        for i, j, T_meas, wt, wr in all_vis_edges:
            e = se3_log_err(T_meas, inv_T(Ts[i]) @ Ts[j])
            res.append(np.concatenate([e[:3] * wt, e[3:6] * wr]))
        return np.concatenate(res)

    print(f'[pose graph] optimizing {N} 6-DoF poses ({6*N} vars) with {len(odom_rel_edges)} ESKF + {len(vo_edges)} VO + {len(sel_loops)} loop edges...')
    x0 = np.zeros(6 * N, dtype=np.float64)
    opt = least_squares(residuals, x0, method='trf', loss='soft_l1', f_scale=2.0, max_nfev=80, verbose=0)
    T_wc_opt = build_poses(opt.x)

    # Evaluate post-optimization errors!
    if sel_loops:
        post_dp, post_da = [], []
        for e in sel_loops:
            i, j, T_lc = e[0], e[1], e[2]
            err = se3_log_err(T_lc, inv_T(T_wc_opt[i]) @ T_wc_opt[j])
            post_dp.append(np.linalg.norm(err[:3]) * 100.0)
            post_da.append(np.degrees(np.linalg.norm(err[3:6])))
        print(f'  AFTER  optimization loop mismatch (FUSED SLAM): pos median={np.median(post_dp):.2f}cm (max {np.max(post_dp):.2f}cm), rot median={np.median(post_da):.2f}deg (max {np.max(post_da):.2f}deg)')

    vo_dp, vo_da = [], []
    for i, j, T_vo, *_ in vo_edges:
        err = se3_log_err(T_vo, inv_T(T_wc_opt[i]) @ T_wc_opt[j])
        vo_dp.append(np.linalg.norm(err[:3]) * 100.0)
        vo_da.append(np.degrees(np.linalg.norm(err[3:6])))
    print(f'  VO edge consistency: pos median={np.median(vo_dp):.2f}cm, rot median={np.median(vo_da):.2f}deg')

    # Save refined poses CSV (world -> cam0_rect) AND hand-eye yaml!
    rows = []
    for k, kf in enumerate(kfs):
        T = T_wc_opt[k]
        q = Rotation.from_matrix(T[:3, :3]).as_quat()  # x,y,z,w
        To = T_wc_odom[k]
        qo = Rotation.from_matrix(To[:3, :3]).as_quat()
        rows.append({
            'k': k, 'fid': kf['fid'], 't_ns': kf['t_ns'], 'filename': kf['filename'],
            'x': T[0, 3], 'y': T[1, 3], 'z': T[2, 3],
            'qx': q[0], 'qy': q[1], 'qz': q[2], 'qw': q[3],
            'od_x': To[0, 3], 'od_y': To[1, 3], 'od_z': To[2, 3],
            'od_qx': qo[0], 'od_qy': qo[1], 'od_qz': qo[2], 'od_qw': qo[3],
        })
    poses_csv = os.path.join(args.out_dir, 'poses_world.csv')
    pd.DataFrame(rows).to_csv(poses_csv, index=False)
    print(f'[saved] {poses_csv}')

    meta = {
        'num_keyframes': N,
        'start_frame': args.start_frame,
        'end_frame': args.end_frame,
        'vo_edges': len(vo_edges),
        'loop_closures': len(sel_loops),
        'T_body_cam0rect': T_bc.tolist(),
        'T_world_odom_align': T_align.tolist(),
        'mount_euler_xyz_deg': eul_mount.tolist(),
        't_body_cam0rect_m': t_bc.tolist(),
        'vo_pos_median_cm': float(np.median(vo_dp)) if vo_dp else 0.0,
        'vo_rot_median_deg': float(np.median(vo_da)) if vo_da else 0.0,
        'loop_pos_before_cm': float(np.median([e[7]*100 for e in sel_loops])) if sel_loops else 0.0,
        'loop_rot_before_deg': float(np.median([e[8] for e in sel_loops])) if sel_loops else 0.0,
        'loop_pos_after_cm': float(np.median(post_dp)) if sel_loops else 0.0,
        'loop_rot_after_deg': float(np.median(post_da)) if sel_loops else 0.0,
    }
    with open(os.path.join(args.out_dir, 'fusion_meta.yaml'), 'w', encoding='utf-8') as f:
        yaml.safe_dump(meta, f, sort_keys=False)
    print(f'[saved] {os.path.join(args.out_dir, "fusion_meta.yaml")}')


if __name__ == '__main__':
    main()
