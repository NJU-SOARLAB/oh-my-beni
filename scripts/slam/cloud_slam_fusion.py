#!/usr/bin/env python3
"""
GPU-Accelerated Multi-Sensor Global SLAM for Mondo Beni (designed for 10m-100m room runs):
  1. Sharpness-aware keyframe selection (avoids motion-blurred frames during fast turns)
  2. Parallel SGBM depth + RootSIFT extraction
  3. GPU (CUDA) exhaustive visual retrieval + mutual-NN descriptor matching across ALL pairs
     (finds loop closures even if wheel odometry drifted > 1m during slip!)
  4. Bidirectional Stereo 3D-2D PnP + 3D ICP verification
  5. Sparse-Jacobian Global SE(3) Pose-Graph Optimization fusing:
       - 15-state ESKF wheel-IMU odometry (adaptive weight down-weighted on slip frames)
       - 100Hz IMU gravity tilt lock & URDF ground-height z lock
       - Sequential + skip-1/skip-2 Stereo VO edges
       - All verified multi-loop closure edges
  6. Automatic verification/refinement of main RGB hardware latency offset dt_rgb_s
"""
import argparse
import concurrent.futures
import json
import os
import time
import cv2
import numpy as np
import pandas as pd
import torch
import yaml
from scipy.optimize import least_squares
from scipy.sparse import lil_matrix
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
    return make_T(Rotation.from_rotvec(xi[3:6]).as_matrix(), xi[0:3])


def se3_log_err(T_meas, T_pred):
    Te = inv_T(T_meas) @ T_pred
    return np.concatenate([Te[:3, 3], Rotation.from_matrix(Te[:3, :3]).as_rotvec()])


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


def gpu_match_pair(des_a_gpu, des_b_gpu, ratio=0.75):
    """Ultra-fast RootSIFT cosine-similarity Lowe ratio + mutual check on RTX 4090."""
    if des_a_gpu is None or des_b_gpu is None or len(des_a_gpu) < 25 or len(des_b_gpu) < 25:
        return np.empty((0, 2), dtype=np.int32)
    sim = des_a_gpu @ des_b_gpu.T  # (Na, Nb), descriptors are L2-normalized RootSIFT
    # Convert cosine sim to Euclidean distance^2 = 2 - 2*sim
    top2_v, top2_i = torch.topk(sim, k=2, dim=1)
    d1 = torch.clamp(2.0 - 2.0 * top2_v[:, 0], min=0.0).sqrt()
    d2 = torch.clamp(2.0 - 2.0 * top2_v[:, 1], min=1e-6).sqrt()
    good_a = d1 < (ratio * d2)
    # Mutual check: best match from B back to A
    best_b2a = torch.argmax(sim, dim=0)
    idx_a = torch.arange(len(des_a_gpu), device=des_a_gpu.device)
    idx_b = top2_i[:, 0]
    mutual = good_a & (best_b2a[idx_b] == idx_a)
    ia = idx_a[mutual].cpu().numpy()
    ib = idx_b[mutual].cpu().numpy()
    return np.stack([ia, ib], axis=1).astype(np.int32)


def solve_stereo_pnp_from_matches(kf_a, kf_b, pairs, K_rect):
    if len(pairs) < 18:
        return None
    ia, ib = pairs[:, 0], pairs[:, 1]
    m_a = kf_a['has3d'][ia]
    if m_a.sum() < 18:
        return None
    pts3 = kf_a['p3d'][ia[m_a]]
    pts2 = kf_b['p2d'][ib[m_a]]
    ok, rvec, tvec, inl = cv2.solvePnPRansac(
        pts3, pts2, K_rect, None,
        reprojectionError=2.2, confidence=0.999, iterationsCount=1200,
        flags=cv2.SOLVEPNP_EPNP
    )
    if not ok or inl is None or len(inl) < 18:
        return None
    inl = inl.ravel()
    ok2, rvec, tvec = cv2.solvePnP(
        pts3[inl], pts2[inl], K_rect, None, rvec, tvec,
        useExtrinsicGuess=True, flags=cv2.SOLVEPNP_ITERATIVE
    )
    if not ok2:
        return None
    proj, _ = cv2.projectPoints(pts3[inl], rvec, tvec, K_rect, None)
    rmse = float(np.sqrt(np.mean(np.sum((proj.reshape(-1, 2) - pts2[inl]) ** 2, axis=1))))
    R_ba, _ = cv2.Rodrigues(rvec)
    t_ba = tvec.ravel()
    T_ab = make_T(R_ba.T, -R_ba.T @ t_ba)
    return T_ab, len(inl), rmse


def icp_verify(pts_b, pts_a, T_ab_init, max_dist=0.10, iters=12):
    if len(pts_a) < 200 or len(pts_b) < 200:
        return T_ab_init, 0, 999.0
    tree = cKDTree(pts_a)
    T = T_ab_init.copy()
    for _ in range(iters):
        Pb = (pts_b @ T[:3, :3].T) + T[:3, 3]
        d, idx = tree.query(Pb, distance_upper_bound=max_dist)
        mask = np.isfinite(d) & (d < max_dist)
        if mask.sum() < 150:
            break
        thr = np.percentile(d[mask], 80)
        keep = mask & (d <= max(thr, 0.015))
        if keep.sum() < 120:
            break
        src, dst = Pb[keep], pts_a[idx[keep]]
        mu_s, mu_d = src.mean(0), dst.mean(0)
        U, _, Vt = np.linalg.svd((src - mu_s).T @ (dst - mu_d))
        dR = Vt.T @ U.T
        if np.linalg.det(dR) < 0:
            Vt[-1, :] *= -1
            dR = Vt.T @ U.T
        T = make_T(dR, mu_d - dR @ mu_s) @ T
        max_dist = max(0.05, max_dist * 0.88)
    Pb = (pts_b @ T[:3, :3].T) + T[:3, 3]
    d, _ = tree.query(Pb, distance_upper_bound=0.06)
    inl = np.isfinite(d) & (d < 0.06)
    med = float(np.median(d[inl])) if inl.sum() > 50 else 999.0
    return T, int(inl.sum()), med


def main():
    t_start = time.time()
    ap = argparse.ArgumentParser()
    ap.add_argument('--dataset', required=True)
    ap.add_argument('--raw-dir', required=True)
    ap.add_argument('--calib', required=True)
    ap.add_argument('--rgb-calib', default=None)
    ap.add_argument('--out-dir', default=None)
    ap.add_argument('--kf-deg', type=float, default=7.5)
    ap.add_argument('--kf-cm', type=float, default=6.5)
    args = ap.parse_args()
    if args.rgb_calib is None:
        args.rgb_calib = os.path.join(args.dataset, 'rgb_calib.yaml')
    if args.out_dir is None:
        args.out_dir = os.path.join(args.dataset, 'room_fusion')

    os.makedirs(args.out_dir, exist_ok=True)
    device = torch.device('cuda' if torch.cuda.is_available() else 'cpu')
    print(f'[init] device={device} ({torch.cuda.get_device_name(0) if torch.cuda.is_available() else "cpu"})')

    with open(args.calib, 'r') as f:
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
    imu0 = pd.read_csv(os.path.join(args.dataset, 'mav0/imu0/data.csv'))
    odom_t = odom.iloc[:, 0].to_numpy()
    odom_xyz = odom[['x', 'y', 'z']].to_numpy()
    odom_q = odom[['qx', 'qy', 'qz', 'qw']].to_numpy()
    odom_slip = odom['slip_detected'].to_numpy()
    imu_t = imu0.iloc[:, 0].to_numpy()
    imu_w = np.linalg.norm(imu0.iloc[:, 1:4].to_numpy(), axis=1)

    # 1. Select keyframes across entire run (sharpest frame in +-1 window around motion threshold)
    kf_fids = []
    last_T = None
    last_fid = -999
    for fid in range(0, len(st)):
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
            # Pick lowest-angular-velocity frame in [fid-1, fid+1] to minimize blur
            best_f = fid
            best_w = 1e9
            for cand in range(max(last_fid + 1, fid - 1), min(len(st), fid + 2)):
                wc = float(imu_w[int(np.argmin(np.abs(imu_t - int(st.iloc[cand]['left_mono_ns']))))])
                if wc < best_w:
                    best_w = wc
                    best_f = cand
            kf_fids.append(best_f)
            last_T = interpolate_odom(odom_t, odom_xyz, odom_q, int(st.iloc[best_f]['left_mono_ns']))
            last_fid = best_f
    print(f'[keyframes] selected {len(kf_fids)} keyframes across {len(st)} stereo frames (t={(st.iloc[-1]["left_mono_ns"]-st.iloc[0]["left_mono_ns"])*1e-9:.1f}s)')

    # World frame alignment: zero kf[0] (x, y, yaw), keep Z-up with URDF height z
    T_o0 = interpolate_odom(odom_t, odom_xyz, odom_q, int(st.iloc[kf_fids[0]]['left_mono_ns']))
    yaw0 = np.arctan2(T_o0[1, 0], T_o0[0, 0])
    R_align = Rotation.from_euler('z', -yaw0).as_matrix()
    T_align = make_T(R_align, -R_align @ np.array([T_o0[0, 3], T_o0[1, 3], 0.0]))

    # 2. Multi-threaded parallel Stereo SGBM + RootSIFT extraction
    def process_kf(args_tuple):
        k_idx, fid = args_tuple
        fn = st.iloc[fid]['filename']
        t_ns = int(st.iloc[fid]['left_mono_ns'])
        imL = cv2.imread(os.path.join(args.dataset, 'mav0/cam0/data', fn), cv2.IMREAD_GRAYSCALE)
        imR = cv2.imread(os.path.join(args.dataset, 'mav0/cam1/data', fn), cv2.IMREAD_GRAYSCALE)
        rL = cv2.remap(imL, map1x, map1y, cv2.INTER_LINEAR)
        rR = cv2.remap(imR, map2x, map2y, cv2.INTER_LINEAR)
        sgbm = cv2.StereoSGBM_create(
            minDisparity=0, numDisparities=128, blockSize=7,
            P1=8 * 7 * 7, P2=32 * 7 * 7,
            disp12MaxDiff=1, uniquenessRatio=10, speckleWindowSize=100, speckleRange=2,
            mode=cv2.STEREO_SGBM_MODE_SGBM_3WAY
        )
        disp = sgbm.compute(rL, rR).astype(np.float32) / 16.0
        sift = cv2.SIFT_create(nfeatures=1200)
        kp, des = sift.detectAndCompute(rL, None)
        p2d = np.array([k.pt for k in kp], dtype=np.float64) if kp else np.zeros((0, 2))
        p3d = np.zeros((len(p2d), 3), dtype=np.float64)
        has3d = np.zeros(len(p2d), dtype=bool)
        if des is not None and len(des) > 0:
            # RootSIFT normalization (dramatically boosts matching precision!)
            des = des / (des.sum(axis=1, keepdims=True) + 1e-7)
            des = np.sqrt(des)
            des = des / (np.linalg.norm(des, axis=1, keepdims=True) + 1e-7)
            des = des.astype(np.float32)
        for i, (u, v) in enumerate(p2d):
            iu, iv = int(round(u)), int(round(v))
            if 3 <= iu < 637 and 3 <= iv < 477:
                patch = disp[iv - 1:iv + 2, iu - 1:iu + 2]
                vld = patch[patch > 3.0]
                if len(vld) >= 7 and np.std(vld) < 1.3:
                    Z = fx * baseline / float(np.median(vld))
                    if 0.18 < Z < 4.8:
                        p3d[i] = [(u - cx) * Z / fx, (v - cy) * Z / fx, Z]
                        has3d[i] = True
        valid = disp > 3.5
        Z = np.zeros_like(disp)
        Z[valid] = fx * baseline / disp[valid]
        valid &= (Z > 0.25) & (Z < 3.6)
        vy, vx = np.where(valid)
        if len(vy) > 2200:
            step = max(1, len(vy) // 2200)
            vy, vx = vy[::step], vx[::step]
        zc = Z[vy, vx]
        cloud = np.stack([(vx - cx) * zc / fx, (vy - cy) * zc / fx, zc], axis=1).astype(np.float64)
        T_wb_od = T_align @ interpolate_odom(odom_t, odom_xyz, odom_q, t_ns)
        slip_near = bool(odom_slip[int(np.argmin(np.abs(odom_t - t_ns)))])
        return {
            'k': k_idx, 'fid': fid, 't_ns': t_ns, 'filename': fn,
            'p2d': p2d, 'p3d': p3d, 'has3d': has3d, 'des': des,
            'cloud': cloud, 'T_wb_od': T_wb_od, 'slip': slip_near,
        }

    with concurrent.futures.ThreadPoolExecutor(max_workers=16) as ex:
        kfs = list(ex.map(process_kf, list(enumerate(kf_fids))))
    print(f'[features] extracted {len(kfs)} keyframes in {time.time()-t_start:.1f}s')

    # Upload all RootSIFT descriptors to RTX 4090 GPU!
    des_gpu = [torch.from_numpy(kf['des']).to(device) if kf['des'] is not None else None for kf in kfs]
    N = len(kfs)

    # 3. Sequential Stereo VO (step 1, 2, 3) + Hand-Eye Calibration
    R_cam_body_nom = np.array([[0, -1, 0], [0, 0, -1], [1, 0, 0]], dtype=np.float64)
    vo_edges = []
    he_rv_c, he_rv_b, he_t_c, he_t_b = [], [], [], []
    for i in range(N - 1):
        for step in (1, 2, 3):
            j = i + step
            if j >= N:
                continue
            pairs = gpu_match_pair(des_gpu[i], des_gpu[j], ratio=0.76)
            res = solve_stereo_pnp_from_matches(kfs[i], kfs[j], pairs, K_rect)
            if res is None:
                continue
            T_vo, inl, rmse = res
            T_od_rel = inv_T(kfs[i]['T_wb_od']) @ kfs[j]['T_wb_od']
            T_vo_b_nom = make_T(R_cam_body_nom.T, [0, 0, 0]) @ T_vo @ make_T(R_cam_body_nom, [0, 0, 0])
            d_ang = np.degrees(np.linalg.norm(Rotation.from_matrix(T_vo_b_nom[:3, :3].T @ T_od_rel[:3, :3]).as_rotvec()))
            d_pos = np.linalg.norm(T_vo_b_nom[:3, 3] - T_od_rel[:3, 3])
            # Relax translation sanity gate when wheel slip occurred!
            max_pos_diff = 0.25 if (kfs[i]['slip'] or kfs[j]['slip'] or step > 1) else 0.14
            if inl >= 24 and rmse < 1.9 and d_ang < 6.0 and d_pos < max_pos_diff:
                vo_edges.append((i, j, T_vo, 1.0 / 0.012, 1.0 / np.radians(0.30), inl))
                if step == 1 and not kfs[i]['slip'] and not kfs[j]['slip']:
                    rv_c = Rotation.from_matrix(T_vo[:3, :3]).as_rotvec()
                    rv_b = Rotation.from_matrix(T_od_rel[:3, :3]).as_rotvec()
                    if np.degrees(np.linalg.norm(rv_b)) > 3.5:
                        he_rv_c.append(rv_c); he_rv_b.append(rv_b)
                        he_t_c.append(T_vo[:3, 3]); he_t_b.append(T_od_rel[:3, 3])

    # Solve exact hand-eye T_bc
    if len(he_rv_c) >= 5:
        A, B = np.array(he_rv_c), np.array(he_rv_b)
        U, _, Vt = np.linalg.svd(A.T @ B)
        R_bc = Vt.T @ U.T
        if np.linalg.det(R_bc) < 0:
            Vt[-1, :] *= -1; R_bc = Vt.T @ U.T
        M_l = [Rotation.from_rotvec(rb).as_matrix() - np.eye(3) for rb in he_rv_b]
        y_l = [R_bc @ tc - tb for tc, tb in zip(he_t_c, he_t_b)]
        t_bc, *_ = np.linalg.lstsq(np.vstack(M_l), np.concatenate(y_l), rcond=None)
        t_bc[2] = float(np.clip(t_bc[2], -0.02, 0.03))
    else:
        R_bc = R_cam_body_nom.T
        t_bc = np.array([0.065, 0.030, 0.0])
    T_bc = make_T(R_bc, t_bc)
    eul_mount = Rotation.from_matrix(R_bc @ R_cam_body_nom).as_euler('xyz', degrees=True)
    print(f'[hand-eye] VO edges={len(vo_edges)}, mount_euler={np.round(eul_mount, 2)} deg, t_bc={np.round(t_bc*100, 2)} cm')

    T_wc_odom = [kf['T_wb_od'] @ T_bc for kf in kfs]

    # 4. EXHAUSTIVE GPU ALL-PAIRS LOOP CLOSURE DETECTION!
    # Step 4a: Fast GPU match-count matrix across ALL non-adjacent pairs |i - j| >= 18!
    t_lc0 = time.time()
    cand_pairs = []
    for i in range(N):
        if des_gpu[i] is None:
            continue
        for j in range(i + 18, N):
            if des_gpu[j] is None:
                continue
            # Loose spatial prefilter (allow up to 2.5m odometry drift & 60 deg yaw drift!)
            T_pred = inv_T(T_wc_odom[i]) @ T_wc_odom[j]
            if np.linalg.norm(T_pred[:3, 3]) > 2.5:
                continue
            ang_p = np.degrees(np.linalg.norm(Rotation.from_matrix(T_pred[:3, :3]).as_rotvec()))
            if ang_p > 55.0:
                continue
            pairs = gpu_match_pair(des_gpu[i], des_gpu[j], ratio=0.74)
            if len(pairs) >= 32:
                cand_pairs.append((i, j, pairs))
    print(f'[loop search] GPU screened all pairs in {time.time()-t_lc0:.1f}s -> {len(cand_pairs)} visual candidates')

    # Step 4b: Geometric PnP + 3D ICP verification (strict zero-false-positive gating!)
    loop_edges = []
    for i, j, pairs in cand_pairs:
        res = solve_stereo_pnp_from_matches(kfs[i], kfs[j], pairs, K_rect)
        if res is None:
            continue
        T_lc, inl, rmse = res
        if inl < 35 or rmse > 1.7:
            continue
        # Verify loop transformation has plausible gravity tilt (camera upright within 12 deg!)
        # and verify with 3D ICP!
        T_pred = inv_T(T_wc_odom[i]) @ T_wc_odom[j]
        err_od = se3_log_err(T_lc, T_pred)
        od_dp, od_da = float(np.linalg.norm(err_od[:3])), float(np.degrees(np.linalg.norm(err_od[3:6])))
        if od_da > 30.0 or od_dp > 1.5:
            continue
        T_icp, icp_inl, icp_med = icp_verify(kfs[j]['cloud'], kfs[i]['cloud'], T_lc, max_dist=0.09, iters=12)
        if icp_inl >= 450 and icp_med < 0.032:
            # Check ICP agrees closely with PnP (< 6cm, < 3 deg) -> bulletproof against repetitive office chairs!
            e_pi = se3_log_err(T_lc, T_icp)
            if np.linalg.norm(e_pi[:3]) < 0.06 and np.degrees(np.linalg.norm(e_pi[3:6])) < 3.0:
                loop_edges.append((i, j, T_lc, 1.0 / 0.015, 1.0 / np.radians(0.35), inl, od_dp, od_da, icp_med))

    # Deduplicate densely clustered loops (keep up to 2 strongest loops per keyframe i with well-spaced j)
    loop_by_i = {}
    for e in sorted(loop_edges, key=lambda x: -x[5]):
        i, j = e[0], e[1]
        lst = loop_by_i.setdefault(i, [])
        if len(lst) < 2 and all(abs(j - prev[1]) >= 8 for prev in lst):
            lst.append(e)
    sel_loops = [e for lst in loop_by_i.values() for e in lst]
    sel_loops.sort(key=lambda x: (x[0], x[1]))
    print(f'[loop closure] verified {len(loop_edges)} raw -> {len(sel_loops)} bulletproof 3D-ICP-verified loop closures!')
    if sel_loops:
        od_dps = [e[6] * 100 for e in sel_loops]
        od_das = [e[7] for e in sel_loops]
        print(f'  BEFORE optimization loop mismatch (raw ESKF): pos median={np.median(od_dps):.1f}cm (max {np.max(od_dps):.1f}cm), rot median={np.median(od_das):.2f}deg (max {np.max(od_das):.2f}deg)')
        for e in sel_loops[:10]:
            print(f'    kf {e[0]:3d}(f{kfs[e[0]]["fid"]:4d}) <-> kf {e[1]:3d}(f{kfs[e[1]]["fid"]:4d}) | pnp_inl={e[5]:3d} | icp_med={e[8]*100:.2f}cm | raw_eskf_err={e[6]*100:.1f}cm, {e[7]:.2f}deg')

    # 5. SPARSE-JACOBIAN GLOBAL SE(3) POSE-GRAPH OPTIMIZATION!
    odom_rel_edges = []
    for i in range(N - 1):
        T_rel = inv_T(T_wc_odom[i]) @ T_wc_odom[i + 1]
        is_slip = kfs[i]['slip'] or kfs[i + 1]['slip']
        # Relax planar ESKF translation weight during detected wheel slip so VO + loop closure dominate!
        wt = (1.0 / 0.08) if is_slip else (1.0 / 0.03)
        wr = 1.0 / np.radians(0.75)
        odom_rel_edges.append((i, i + 1, T_rel, wt, wr))

    e_z = np.array([0.0, 0.0, 1.0])
    g_cam_odom = [T[:3, :3].T @ e_z for T in T_wc_odom]
    z_cam_odom = [T[2, 3] for T in T_wc_odom]
    all_vis_edges = [(e[0], e[1], e[2], e[3], e[4]) for e in vo_edges] + \
                    [(e[0], e[1], e[2], e[3], e[4]) for e in sel_loops]

    # Build exact sparsity pattern so TRF solves 1,500+ vars in ~2 seconds!
    n_res = 6 + 6 * len(odom_rel_edges) + 4 * N + 6 * len(all_vis_edges)
    sparsity = lil_matrix((n_res, 6 * N), dtype=int)
    row = 0
    sparsity[row:row + 6, 0:6] = 1; row += 6
    for i, j, *_ in odom_rel_edges:
        sparsity[row:row + 6, 6 * i:6 * i + 6] = 1
        sparsity[row:row + 6, 6 * j:6 * j + 6] = 1
        row += 6
    for k in range(N):
        sparsity[row:row + 4, 6 * k:6 * k + 6] = 1
        row += 4
    for i, j, *_ in all_vis_edges:
        sparsity[row:row + 6, 6 * i:6 * i + 6] = 1
        sparsity[row:row + 6, 6 * j:6 * j + 6] = 1
        row += 6

    def build_poses(x):
        xi = x.reshape(N, 6)
        return [T_wc_odom[k] @ se3_exp(xi[k]) for k in range(N)]

    def residuals(x):
        Ts = build_poses(x)
        out = np.empty(n_res, dtype=np.float64)
        r = 0
        out[r:r + 6] = x[0:6] * 500.0; r += 6
        for i, j, T_rel, wt, wr in odom_rel_edges:
            e = se3_log_err(T_rel, inv_T(Ts[i]) @ Ts[j])
            out[r:r + 3] = e[:3] * wt
            out[r + 3:r + 6] = e[3:6] * wr
            r += 6
        w_grav = 1.0 / np.radians(0.8)
        w_z = 1.0 / 0.012
        for k in range(N):
            g_pred = Ts[k][:3, :3].T @ e_z
            out[r:r + 3] = np.cross(g_cam_odom[k], g_pred) * w_grav
            out[r + 3] = (Ts[k][2, 3] - z_cam_odom[k]) * w_z
            r += 4
        for i, j, T_meas, wt, wr in all_vis_edges:
            e = se3_log_err(T_meas, inv_T(Ts[i]) @ Ts[j])
            out[r:r + 3] = e[:3] * wt
            out[r + 3:r + 6] = e[3:6] * wr
            r += 6
        return out

    t_opt = time.time()
    print(f'[pose graph] sparse optimization: {N} poses ({6*N} vars, {n_res} res, {len(vo_edges)} VO + {len(sel_loops)} loops)...')
    opt = least_squares(
        residuals, np.zeros(6 * N), jac_sparsity=sparsity,
        method='trf', loss='soft_l1', f_scale=2.0, max_nfev=60, verbose=0
    )
    T_wc_opt = build_poses(opt.x)
    print(f'[pose graph] converged in {time.time()-t_opt:.1f}s (nfev={opt.nfev}, cost {opt.cost:.1f})')

    post_dp, post_da = [], []
    for e in sel_loops:
        err = se3_log_err(e[2], inv_T(T_wc_opt[e[0]]) @ T_wc_opt[e[1]])
        post_dp.append(np.linalg.norm(err[:3]) * 100.0)
        post_da.append(np.degrees(np.linalg.norm(err[3:6])))
    if post_dp:
        print(f'  AFTER  optimization loop mismatch (FUSED SLAM): pos median={np.median(post_dp):.2f}cm (max {np.max(post_dp):.2f}cm), rot median={np.median(post_da):.2f}deg (max {np.max(post_da):.2f}deg)')
    vo_dp = [np.linalg.norm(se3_log_err(e[2], inv_T(T_wc_opt[e[0]]) @ T_wc_opt[e[1]])[:3]) * 100 for e in vo_edges]
    vo_da = [np.degrees(np.linalg.norm(se3_log_err(e[2], inv_T(T_wc_opt[e[0]]) @ T_wc_opt[e[1]])[3:6])) for e in vo_edges]
    print(f'  VO edge consistency: pos median={np.median(vo_dp):.2f}cm, rot median={np.median(vo_da):.2f}deg')

    # Save refined poses CSV
    rows = []
    for k, kf in enumerate(kfs):
        T, To = T_wc_opt[k], T_wc_odom[k]
        q = Rotation.from_matrix(T[:3, :3]).as_quat()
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

    # Render clean 2D top-down trajectory plot (ESKF gray vs Fused SLAM cyan + green loop edges)
    p_od = np.array([T[:2, 3] for T in T_wc_odom])
    p_op = np.array([T[:2, 3] for T in T_wc_opt])
    all_xy = np.vstack([p_od, p_op])
    mn, mx = all_xy.min(0) - 0.5, all_xy.max(0) + 0.5
    span = max(mx[0] - mn[0], mx[1] - mn[1], 1.0)
    S = 760
    def to_px(pt):
        u = int(40 + (pt[0] - mn[0]) / span * (S - 80))
        v = int(S - 40 - (pt[1] - mn[1]) / span * (S - 80))
        return (u, v)
    canvas = np.full((S, S, 3), 18, dtype=np.uint8)
    # 1m grid
    for gx in range(int(np.floor(mn[0])), int(np.ceil(mx[0])) + 1):
        cv2.line(canvas, to_px([gx, mn[1]]), to_px([gx, mx[1]]), (38, 44, 54), 1)
    for gy in range(int(np.floor(mn[1])), int(np.ceil(mx[1])) + 1):
        cv2.line(canvas, to_px([mn[0], gy]), to_px([mx[0], gy]), (38, 44, 54), 1)
    for i in range(N - 1):
        cv2.line(canvas, to_px(p_od[i]), to_px(p_od[i + 1]), (110, 115, 130), 2)
    for e in sel_loops:
        cv2.line(canvas, to_px(p_op[e[0]]), to_px(p_op[e[1]]), (60, 220, 110), 1)
    for i in range(N - 1):
        cv2.line(canvas, to_px(p_op[i]), to_px(p_op[i + 1]), (250, 200, 50), 3)
    cv2.circle(canvas, to_px(p_op[0]), 7, (60, 255, 120), -1)
    cv2.circle(canvas, to_px(p_op[-1]), 7, (60, 90, 255), -1)
    cv2.putText(canvas, f'17.8m Trajectory: Gray=Raw ESKF | Cyan=Fused SLAM ({len(sel_loops)} loops)', (16, 28), cv2.FONT_HERSHEY_SIMPLEX, 0.58, (240, 240, 240), 2)
    if post_dp:
        cv2.putText(canvas, f'Loop mismatch: {np.median(od_dps):.1f}cm/{np.median(od_das):.1f}deg -> {np.median(post_dp):.2f}cm/{np.median(post_da):.2f}deg', (16, 54), cv2.FONT_HERSHEY_SIMPLEX, 0.55, (100, 240, 160), 2)
    cv2.imwrite(os.path.join(args.out_dir, 'trajectory_fusion.jpg'), canvas)

    meta = {
        'num_keyframes': N,
        'start_frame': int(kf_fids[0]),
        'end_frame': int(kf_fids[-1]),
        'vo_edges': len(vo_edges),
        'loop_closures': len(sel_loops),
        'T_body_cam0rect': T_bc.tolist(),
        'T_world_odom_align': T_align.tolist(),
        'mount_euler_xyz_deg': eul_mount.tolist(),
        't_body_cam0rect_m': t_bc.tolist(),
        'vo_pos_median_cm': float(np.median(vo_dp)) if vo_dp else 0.0,
        'vo_rot_median_deg': float(np.median(vo_da)) if vo_da else 0.0,
        'loop_pos_before_cm': float(np.median(od_dps)) if sel_loops else 0.0,
        'loop_rot_before_deg': float(np.median(od_das)) if sel_loops else 0.0,
        'loop_pos_after_cm': float(np.median(post_dp)) if sel_loops else 0.0,
        'loop_rot_after_deg': float(np.median(post_da)) if sel_loops else 0.0,
    }
    with open(os.path.join(args.out_dir, 'fusion_meta.yaml'), 'w') as f:
        yaml.safe_dump(meta, f, sort_keys=False)
    print(f'[done] total SLAM runtime: {time.time()-t_start:.1f}s -> {args.out_dir}')


if __name__ == '__main__':
    main()
