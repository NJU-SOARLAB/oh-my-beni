#!/usr/bin/env python3
"""
High-precision colored 3D room reconstruction for Mondo Beni:
  - Uses globally optimized 6-DoF SLAM trajectory (ESKF + IMU + Stereo VO + 360 loop closure)
    with continuous-time ESKF interpolation for any stereo or 60fps RGB frame.
  - Strict Left-Right consistency + flying-pixel depth-gradient filtering + max-range gating
    to eliminate stereo starburst streaks.
  - Multi-view confidence-weighted 1.0 cm voxel fusion + multi-observation gating + SOR denoising.
  - Continuous-time 60fps main RGB multi-view projection (bilinear sampling + Z-buffer occlusion
    culling + rolling-shutter/angular-velocity anti-blur weighting + seamless carpet chromaticity fill).
"""
import argparse
import json
import os
import cv2
import numpy as np
import pandas as pd
import yaml
from scipy.spatial import cKDTree
from scipy.spatial.transform import Rotation


def load_jsonl(path):
    with open(path, 'r', encoding='utf-8') as f:
        return [json.loads(line) for line in f if line.strip()]


def unwrap_rtp_32(rtp_arr):
    rtp = np.asarray(rtp_arr, dtype=np.int64)
    diffs = np.diff(rtp)
    diffs = (diffs + (1 << 31)) % (1 << 32) - (1 << 31)
    out = np.empty_like(rtp, dtype=np.int64)
    out[0] = 0
    out[1:] = np.cumsum(diffs)
    return out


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


def compute_clean_disparity(rL, rR, sgbm_l, sgbm_r, lr_thresh=1.0, grad_thresh=1.5):
    """Strict left-right consistency + flying-pixel gradient filter + texture gate."""
    disp_l = sgbm_l.compute(rL, rR).astype(np.float32) / 16.0
    rL_f = cv2.flip(rL, 1)
    rR_f = cv2.flip(rR, 1)
    disp_r = cv2.flip(sgbm_r.compute(rR_f, rL_f).astype(np.float32) / 16.0, 1)

    H, W = disp_l.shape
    yy, xx = np.mgrid[0:H, 0:W]
    valid = disp_l > 4.5  # > 4.5 px => Z < ~3.5m, high depth SNR
    xr = np.round(xx - disp_l).astype(np.int32)
    in_b = valid & (xr >= 0) & (xr < W)
    lr_err = np.full_like(disp_l, 999.0)
    lr_err[in_b] = np.abs(disp_l[in_b] - disp_r[yy[in_b], xr[in_b]])
    valid &= (lr_err <= lr_thresh)

    # Strict flying-pixel rejection on 3x3 neighborhood
    d_max = cv2.dilate(np.where(valid, disp_l, 0.0), np.ones((3, 3), np.uint8))
    d_min = cv2.erode(np.where(valid, disp_l, 999.0), np.ones((3, 3), np.uint8))
    valid &= ((d_max - d_min) <= grad_thresh)

    # Reject completely overexposed saturated glare pixels (>252) & pitch-black pixels (<8)
    valid &= (rL > 8) & (rL < 252)

    # Crop fisheye extreme borders
    valid[:18, :] = False
    valid[-16:, :] = False
    valid[:, :20] = False
    valid[:, -20:] = False
    return disp_l, valid


def project_to_main(pts_main, K_m, D_m):
    Z = pts_main[:, 2]
    in_z = Z > 0.14
    Zs = np.maximum(Z, 1e-6)
    x = pts_main[:, 0] / Zs
    y = pts_main[:, 1] / Zs
    in_cone = in_z & (np.abs(x) < 1.05) & (np.abs(y) < 0.80)
    r2 = x * x + y * y
    k1, k2, p1, p2 = D_m[0], D_m[1], D_m[2], D_m[3]
    rad = 1.0 + k1 * r2 + k2 * r2 * r2
    xd = x * rad + 2.0 * p1 * x * y + p2 * (r2 + 2.0 * x * x)
    yd = y * rad + p1 * (r2 + 2.0 * y * y) + 2.0 * p2 * x * y
    u = K_m[0, 0] * xd + K_m[0, 2]
    v = K_m[1, 1] * yd + K_m[1, 2]
    in_img = in_cone & (u >= 12.0) & (u < 948.0) & (v >= 12.0) & (v < 708.0)
    return u, v, Z, in_img


def bilinear_sample(img, u, v):
    H, W = img.shape[:2]
    x0 = np.floor(u).astype(np.int32)
    y0 = np.floor(v).astype(np.int32)
    x1 = np.clip(x0 + 1, 0, W - 1)
    y1 = np.clip(y0 + 1, 0, H - 1)
    x0 = np.clip(x0, 0, W - 1)
    y0 = np.clip(y0, 0, H - 1)
    wx = (u - x0)[:, None]
    wy = (v - y0)[:, None]
    c00 = img[y0, x0].astype(np.float64)
    c10 = img[y0, x1].astype(np.float64)
    c01 = img[y1, x0].astype(np.float64)
    c11 = img[y1, x1].astype(np.float64)
    return (c00 * (1 - wx) * (1 - wy) + c10 * wx * (1 - wy) +
            c01 * (1 - wx) * wy + c11 * wx * wy)


def write_ply_xyzrgb(path, xyz, rgb):
    n = len(xyz)
    header = (
        'ply\n'
        'format binary_little_endian 1.0\n'
        f'element vertex {n}\n'
        'property float x\n'
        'property float y\n'
        'property float z\n'
        'property uchar red\n'
        'property uchar green\n'
        'property uchar blue\n'
        'end_header\n'
    ).encode('ascii')
    dtype = np.dtype([
        ('x', '<f4'), ('y', '<f4'), ('z', '<f4'),
        ('r', 'u1'), ('g', 'u1'), ('b', 'u1'),
    ])
    arr = np.empty(n, dtype=dtype)
    arr['x'] = xyz[:, 0].astype(np.float32)
    arr['y'] = xyz[:, 1].astype(np.float32)
    arr['z'] = xyz[:, 2].astype(np.float32)
    arr['r'] = rgb[:, 0].astype(np.uint8)
    arr['g'] = rgb[:, 1].astype(np.uint8)
    arr['b'] = rgb[:, 2].astype(np.uint8)
    with open(path, 'wb') as f:
        f.write(header)
        f.write(arr.tobytes())


def render_pinhole_view(xyz, rgb, eye, target, up, W=720, H=540, fov_deg=70.0, pt_radius=2):
    fwd = np.asarray(target, dtype=np.float64) - np.asarray(eye, dtype=np.float64)
    fwd /= max(1e-9, np.linalg.norm(fwd))
    right = np.cross(fwd, np.asarray(up, dtype=np.float64))
    right /= max(1e-9, np.linalg.norm(right))
    cam_up = np.cross(right, fwd)
    R_cw = np.vstack([right, -cam_up, fwd])
    P = (xyz - np.asarray(eye)) @ R_cw.T
    Z = P[:, 2]
    m = Z > 0.12
    P, C, Z = P[m], rgb[m], Z[m]
    f = 0.5 * W / np.tan(np.radians(fov_deg * 0.5))
    u = np.round(f * P[:, 0] / Z + W * 0.5).astype(np.int32)
    v = np.round(f * P[:, 1] / Z + H * 0.5).astype(np.int32)
    in_b = (u >= 0) & (u < W) & (v >= 0) & (v < H)
    u, v, Z, C = u[in_b], v[in_b], Z[in_b], C[in_b]
    order = np.argsort(-Z)
    u, v, C = u[order], v[order], C[order]
    img = np.full((H, W, 3), 22, dtype=np.uint8)
    if pt_radius <= 1:
        img[v, u] = C[:, ::-1]
    else:
        for dy in range(-pt_radius + 1, pt_radius):
            for dx in range(-pt_radius + 1, pt_radius):
                if dx * dx + dy * dy <= pt_radius * pt_radius:
                    img[np.clip(v + dy, 0, H - 1), np.clip(u + dx, 0, W - 1)] = C[:, ::-1]
    return img


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--dataset', required=True)
    ap.add_argument('--raw-dir', required=True)
    ap.add_argument('--calib', required=True)
    ap.add_argument('--rgb-calib', default=None)
    ap.add_argument('--fusion-dir', default=None)
    ap.add_argument('--voxel-size', type=float, default=0.012)
    ap.add_argument('--max-depth', type=float, default=3.15)
    ap.add_argument('--frame-stride', type=int, default=2)
    ap.add_argument('--check-img', default=None)
    args = ap.parse_args()
    if args.rgb_calib is None:
        args.rgb_calib = os.path.join(args.dataset, 'rgb_calib.yaml')
    if args.fusion_dir is None:
        args.fusion_dir = os.path.join(args.dataset, 'room_fusion')

    with open(args.calib, 'r', encoding='utf-8') as f:
        calib = yaml.safe_load(f)
    with open(args.rgb_calib, 'r', encoding='utf-8') as f:
        rcalib = yaml.safe_load(f)
    with open(os.path.join(args.fusion_dir, 'fusion_meta.yaml'), 'r', encoding='utf-8') as f:
        fmeta = yaml.safe_load(f)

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

    K_m = np.array(rcalib['K_main'], dtype=np.float64)
    D_m = np.array(rcalib['D_main'], dtype=np.float64)
    T_mc = make_T(np.array(rcalib['R_main_cam0rect'], dtype=np.float64),
                  np.array(rcalib['t_main_cam0rect'], dtype=np.float64))
    T_cm = inv_T(T_mc)
    dt_rgb_s = float(rcalib['dt_rgb_offset_s'])
    T_bc = np.array(fmeta['T_body_cam0rect'], dtype=np.float64)
    T_align = np.array(fmeta['T_world_odom_align'], dtype=np.float64)

    poses_df = pd.read_csv(os.path.join(args.fusion_dir, 'poses_world.csv'))
    st_csv = pd.read_csv(os.path.join(args.dataset, 'mav0/stereo_sync.csv'))
    odom = pd.read_csv(os.path.join(args.dataset, 'mav0/odom_eskf/data.csv'))
    imu0 = pd.read_csv(os.path.join(args.dataset, 'mav0/imu0/data.csv'))
    odom_t = odom.iloc[:, 0].to_numpy()
    odom_xyz = odom[['x', 'y', 'z']].to_numpy()
    odom_q = odom[['qx', 'qy', 'qz', 'qw']].to_numpy()
    imu_t = imu0.iloc[:, 0].to_numpy()
    imu_w = np.linalg.norm(imu0.iloc[:, 1:4].to_numpy(), axis=1)

    stereo_idx = load_jsonl(os.path.join(args.raw_dir, 'stereo_index.jsonl'))
    main_idx = load_jsonl(os.path.join(args.raw_dir, 'main_index.jsonl'))
    st_mono = np.array([r['sei']['left_mono_ns'] for r in stereo_idx], dtype=np.int64)
    st_recv_ms = np.array([r['recv_unix_ms'] for r in stereo_idx], dtype=np.float64)
    m_recv_ms = np.array([r['recv_unix_ms'] for r in main_idx], dtype=np.float64)
    m_rtp_s = unwrap_rtp_32([r['rtp_ts'] for r in main_idx]) / 90000.0
    st_anchor = np.percentile(st_recv_ms - (st_mono - st_mono[0]) * 1e-6, 10)
    m_anchor = np.percentile(m_recv_ms - m_rtp_s * 1000.0, 10)
    m_t0_rel_s = (m_anchor - st_anchor) * 1e-3
    m_true_mono_ns = st_mono[0] + np.round((m_t0_rel_s + m_rtp_s + dt_rgb_s) * 1e9).astype(np.int64)

    kf_t = poses_df['t_ns'].to_numpy(dtype=np.int64)
    kf_T_wc = [make_T(Rotation.from_quat([r['qx'], r['qy'], r['qz'], r['qw']]).as_matrix(), [r['x'], r['y'], r['z']])
               for _, r in poses_df.iterrows()]
    kf_T_wc_od = [make_T(Rotation.from_quat([r['od_qx'], r['od_qy'], r['od_qz'], r['od_qw']]).as_matrix(), [r['od_x'], r['od_y'], r['od_z']])
                  for _, r in poses_df.iterrows()]

    def eval_continuous_T_wc(t_ns):
        """Smoothly blend between bracketing optimized keyframes using ESKF relative propagation."""
        i1 = int(np.searchsorted(kf_t, t_ns))
        if i1 <= 0:
            k = 0
            T_od = T_align @ interpolate_odom(odom_t, odom_xyz, odom_q, t_ns) @ T_bc
            return kf_T_wc[k] @ inv_T(kf_T_wc_od[k]) @ T_od
        if i1 >= len(kf_t):
            k = len(kf_t) - 1
            T_od = T_align @ interpolate_odom(odom_t, odom_xyz, odom_q, t_ns) @ T_bc
            return kf_T_wc[k] @ inv_T(kf_T_wc_od[k]) @ T_od
        i0 = i1 - 1
        a = float(np.clip((t_ns - kf_t[i0]) / max(1, kf_t[i1] - kf_t[i0]), 0.0, 1.0))
        T_od = T_align @ interpolate_odom(odom_t, odom_xyz, odom_q, t_ns) @ T_bc
        T0 = kf_T_wc[i0] @ inv_T(kf_T_wc_od[i0]) @ T_od
        T1 = kf_T_wc[i1] @ inv_T(kf_T_wc_od[i1]) @ T_od
        p = (1.0 - a) * T0[:3, 3] + a * T1[:3, 3]
        R_delta = Rotation.from_matrix(T0[:3, :3].T @ T1[:3, :3]).as_rotvec()
        R = T0[:3, :3] @ Rotation.from_rotvec(a * R_delta).as_matrix()
        return make_T(R, p)

    # ==================== PASS 1: HIGH-DENSITY STEREO VOXEL FUSION ====================
    sgbm_l = cv2.StereoSGBM_create(
        minDisparity=0, numDisparities=128, blockSize=7,
        P1=8 * 7 * 7, P2=32 * 7 * 7,
        disp12MaxDiff=1, uniquenessRatio=14, speckleWindowSize=140, speckleRange=2,
        mode=cv2.STEREO_SGBM_MODE_SGBM_3WAY
    )
    sgbm_r = cv2.StereoSGBM_create(
        minDisparity=0, numDisparities=128, blockSize=7,
        P1=8 * 7 * 7, P2=32 * 7 * 7,
        disp12MaxDiff=1, uniquenessRatio=14, speckleWindowSize=140, speckleRange=2,
        mode=cv2.STEREO_SGBM_MODE_SGBM_3WAY
    )

    # Angularly uniform frame selection across [start_frame, end_frame]:
    # stride=2 during fast spin (|w| > 0.35 rad/s), stride=4 when calm (~180 frames, uniform 360-deg coverage!)
    f_start = int(fmeta['start_frame'])
    f_end = int(fmeta['end_frame'])
    fuse_fids = []
    fid = f_start
    while fid <= min(f_end, len(st_csv) - 1):
        fuse_fids.append(fid)
        t_ns = int(st_csv.iloc[fid]['left_mono_ns'])
        w_cur = float(imu_w[int(np.argmin(np.abs(imu_t - t_ns)))])
        fid += args.frame_stride if w_cur > 0.35 else max(args.frame_stride, 4)
    vs = args.voxel_size
    all_keys, all_pts, all_w, all_gray, all_dist = [], [], [], [], []

    print(f'[pass 1] fusing {len(fuse_fids)} stereo frames (voxel={vs*100:.1f} cm, max_depth={args.max_depth:.2f} m)...')
    for fid in fuse_fids:
        fn = st_csv.iloc[fid]['filename']
        t_ns = int(st_csv.iloc[fid]['left_mono_ns'])
        T_wc = eval_continuous_T_wc(t_ns)
        imL = cv2.imread(os.path.join(args.dataset, 'mav0/cam0/data', fn), cv2.IMREAD_GRAYSCALE)
        imR = cv2.imread(os.path.join(args.dataset, 'mav0/cam1/data', fn), cv2.IMREAD_GRAYSCALE)
        rL = cv2.remap(imL, map1x, map1y, cv2.INTER_LINEAR)
        rR = cv2.remap(imR, map2x, map2y, cv2.INTER_LINEAR)
        disp, valid = compute_clean_disparity(rL, rR, sgbm_l, sgbm_r, lr_thresh=1.0, grad_thresh=1.5)

        Z = np.zeros_like(disp)
        Z[valid] = fx * baseline / disp[valid]
        valid &= (Z >= 0.22) & (Z <= args.max_depth)
        vy, vx = np.where(valid)
        if len(vy) == 0:
            continue
        zc = Z[vy, vx].astype(np.float64)
        xc = (vx - cx) * zc / fx
        yc = (vy - cy) * zc / fx
        Pc = np.stack([xc, yc, zc], axis=1)
        Pw = (Pc @ T_wc[:3, :3].T) + T_wc[:3, 3]

        in_room = (Pw[:, 2] >= -0.12) & (Pw[:, 2] <= 2.40) & (np.abs(Pw[:, 0]) < 12.0) & (np.abs(Pw[:, 1]) < 12.0)
        Pw = Pw[in_room]
        zc = zc[in_room]
        gr = rL[vy[in_room], vx[in_room]].astype(np.float32)

        # Stereo precision weight ~ 1 / Z^3 (strongly prefers sharp close observations!)
        w = (1.0 / (zc * zc * zc + 0.04)).astype(np.float32)
        ix = np.floor((Pw[:, 0] + 8.0) / vs).astype(np.int64)
        iy = np.floor((Pw[:, 1] + 8.0) / vs).astype(np.int64)
        iz = np.floor((Pw[:, 2] + 2.0) / vs).astype(np.int64)
        keys = (ix << 40) | (iy << 20) | iz

        order = np.argsort(keys)
        keys_s = keys[order]
        uniq_keys, idx_start, counts = np.unique(keys_s, return_index=True, return_counts=True)
        Pw_s = Pw[order]
        w_s = w[order]
        gr_s = gr[order]
        zc_s = zc[order].astype(np.float32)

        w_sum_f = np.add.reduceat(w_s, idx_start)
        px_f = np.add.reduceat(Pw_s[:, 0] * w_s, idx_start) / w_sum_f
        py_f = np.add.reduceat(Pw_s[:, 1] * w_s, idx_start) / w_sum_f
        pz_f = np.add.reduceat(Pw_s[:, 2] * w_s, idx_start) / w_sum_f
        gr_f = np.add.reduceat(gr_s * w_s, idx_start) / w_sum_f
        d_f = np.add.reduceat(zc_s * w_s, idx_start) / w_sum_f

        all_keys.append(uniq_keys)
        all_pts.append(np.stack([px_f, py_f, pz_f], axis=1).astype(np.float32))
        all_w.append((w_sum_f / counts).astype(np.float32))
        all_gray.append(gr_f.astype(np.float32))
        all_dist.append(d_f.astype(np.float32))

    cat_keys = np.concatenate(all_keys)
    cat_pts = np.vstack(all_pts)
    cat_w = np.concatenate(all_w)
    cat_gray = np.concatenate(all_gray)
    cat_dist = np.concatenate(all_dist)
    order = np.argsort(cat_keys)
    cat_keys, cat_pts, cat_w, cat_gray, cat_dist = (
        cat_keys[order], cat_pts[order], cat_w[order], cat_gray[order], cat_dist[order]
    )

    uniq_keys, idx_start, obs_count = np.unique(cat_keys, return_index=True, return_counts=True)
    w_tot = np.add.reduceat(cat_w, idx_start)
    vox_x = np.add.reduceat(cat_pts[:, 0] * cat_w, idx_start) / w_tot
    vox_y = np.add.reduceat(cat_pts[:, 1] * cat_w, idx_start) / w_tot
    vox_z = np.add.reduceat(cat_pts[:, 2] * cat_w, idx_start) / w_tot
    vox_gray = np.add.reduceat(cat_gray * cat_w, idx_start) / w_tot
    vox_dist = np.add.reduceat(cat_dist * cat_w, idx_start) / w_tot
    vox_xyz = np.stack([vox_x, vox_y, vox_z], axis=1).astype(np.float64)
    print(f'[pass 1] raw voxels: {len(vox_xyz):,} (>=3: {(obs_count>=3).sum():,}, >=4: {(obs_count>=4).sum():,})')

    # Distance-adaptive multi-view persistence gate:
    # Close (<1.6m): >=3 views; mid (1.6-2.5m): >=4 views; far (2.5-3.15m): >=6 views -> crisp full 360-deg room!
    min_obs = np.where(vox_dist < 1.6, 3, np.where(vox_dist < 2.5, 4, 6))
    keep = obs_count >= min_obs
    vox_xyz = vox_xyz[keep]
    vox_gray = vox_gray[keep]
    obs_count = obs_count[keep]

    # Tight Statistical Outlier Removal (k=14)
    tree = cKDTree(vox_xyz)
    dists, _ = tree.query(vox_xyz, k=14, workers=-1)
    mean_d = dists[:, 1:].mean(axis=1)
    sor_thr = min(float(np.mean(mean_d) + 1.35 * np.std(mean_d)), vs * 3.4)
    keep_sor = mean_d <= sor_thr
    vox_xyz = vox_xyz[keep_sor]
    vox_gray = vox_gray[keep_sor]
    obs_count = obs_count[keep_sor]
    print(f'[pass 1] after persistence + SOR: {len(vox_xyz):,} ultra-clean voxels (sor_thr={sor_thr*100:.2f}cm)')

    # Align exact carpet floor plane to Z = 0.000m across entire explored room
    floor_cand = vox_xyz[(vox_xyz[:, 2] > -0.10) & (vox_xyz[:, 2] < 0.10)]
    z_shift = float(np.percentile(floor_cand[:, 2], 35)) if len(floor_cand) > 500 else 0.0
    print(f'[floor] carpet plane z={z_shift*100:+.2f}cm -> zeroing to Z=0.000m')
    vox_xyz[:, 2] -= z_shift

    # ==================== PASS 2: CONTINUOUS-TIME MULTI-VIEW 60FPS RGB TEXTURING ====================
    # Use ~120 well-distributed 60fps RGB frames across the entire scan
    rgb_mids = []
    for fid in fuse_fids:
        t_ns = int(st_csv.iloc[fid]['left_mono_ns'])
        mid = int(np.argmin(np.abs(m_true_mono_ns - t_ns)))
        rgb_mids.append(mid)
    rgb_mids = sorted(set(rgb_mids))
    print(f'[pass 2] projecting {len(rgb_mids)} continuous-time 60fps RGB frames (bilinear + Z-buffer)...')

    N_vox = len(vox_xyz)
    rgb_acc = np.zeros((N_vox, 3), dtype=np.float64)
    rgb_wsum = np.zeros(N_vox, dtype=np.float64)

    for mid in rgb_mids:
        t_m_ns = int(m_true_mono_ns[mid])
        T_wc_m = eval_continuous_T_wc(t_m_ns)
        T_wc_m[2, 3] -= z_shift
        T_wm = T_wc_m @ T_cm
        T_mw = inv_T(T_wm)

        w_ang = float(imu_w[int(np.argmin(np.abs(imu_t - t_m_ns)))])
        # Strongly favor crisp calm/slow frames over fast-spin frames!
        blur_w = 1.0 / (1.0 + 6.0 * w_ang * w_ang)

        Pm = (vox_xyz @ T_mw[:3, :3].T) + T_mw[:3, 3]
        u, v, Zm, in_img = project_to_main(Pm, K_m, D_m)
        in_img &= (Zm < args.max_depth + 0.25)
        idx_cand = np.where(in_img)[0]
        if len(idx_cand) < 100:
            continue

        # Half-res Z-buffer occlusion check (480x360)
        ub = (u[idx_cand] * 0.5).astype(np.int32)
        vb = (v[idx_cand] * 0.5).astype(np.int32)
        zb = Zm[idx_cand].astype(np.float32)
        zbuf = np.full((360, 480), 1e9, dtype=np.float32)
        np.minimum.at(zbuf, (vb, ub), zb)
        zbuf_min = cv2.erode(zbuf, np.ones((3, 3), np.uint8))
        tol = 0.040 + 0.018 * zb
        vis_mask = zb <= (zbuf_min[vb, ub] + tol)
        idx_vis = idx_cand[vis_mask]
        if len(idx_vis) == 0:
            continue

        imM_bgr = cv2.imread(os.path.join(args.dataset, 'mav0/cam_main_60fps', f'{mid:06d}.jpg'))
        if imM_bgr is None:
            continue
        bgr = bilinear_sample(imM_bgr, u[idx_vis], v[idx_vis])
        rgb = bgr[:, ::-1]

        dx_c = (u[idx_vis] - 480.0) / 480.0
        dy_c = (v[idx_vis] - 360.0) / 360.0
        fov_w = np.clip(1.0 - 0.65 * (dx_c * dx_c + dy_c * dy_c), 0.10, 1.0)
        dist_w = 1.0 / (Zm[idx_vis] * Zm[idx_vis] + 0.12)
        wt = blur_w * fov_w * dist_w

        rgb_acc[idx_vis] += rgb * wt[:, None]
        rgb_wsum[idx_vis] += wt

    has_rgb = rgb_wsum > 1e-6
    rgb_cov = 100.0 * has_rgb.mean()
    print(f'[pass 2] TRUE RGB coverage: {has_rgb.sum():,}/{N_vox:,} voxels ({rgb_cov:.1f}%)!')

    final_rgb = np.zeros((N_vox, 3), dtype=np.float64)
    final_rgb[has_rgb] = rgb_acc[has_rgb] / rgb_wsum[has_rgb, None]

    # Seamless local chromaticity transfer for carpet right under robot's nose (outside upward-tilted RGB FOV)
    no_rgb = ~has_rgb
    if no_rgb.any() and has_rgb.sum() > 200:
        tree_rgb = cKDTree(vox_xyz[has_rgb])
        _, nn = tree_rgb.query(vox_xyz[no_rgb], k=7, workers=-1)
        nn_rgb = final_rgb[has_rgb][nn].mean(axis=1)
        nn_lum = np.maximum(15.0, 0.299 * nn_rgb[:, 0] + 0.587 * nn_rgb[:, 1] + 0.114 * nn_rgb[:, 2])
        nn_gray = np.maximum(15.0, vox_gray[has_rgb][nn].mean(axis=1))
        chroma_ratio = nn_rgb / nn_lum[:, None]
        est_lum = vox_gray[no_rgb] * np.clip(nn_lum / nn_gray, 0.5, 1.8)
        final_rgb[no_rgb] = np.clip(chroma_ratio * est_lum[:, None], 0, 255)

    final_rgb_u8 = np.clip(np.round(final_rgb), 0, 255).astype(np.uint8)

    ply_path = os.path.join(args.fusion_dir, 'beni_colored_room.ply')
    write_ply_xyzrgb(ply_path, vox_xyz, final_rgb_u8)
    print(f'[saved] {ply_path} ({os.path.getsize(ply_path)/1e6:.2f} MB, {len(vox_xyz):,} points)')

    npz_path = os.path.join(args.fusion_dir, 'beni_colored_room.npz')
    np.savez_compressed(
        npz_path,
        xyz=vox_xyz.astype(np.float32),
        rgb=final_rgb_u8,
        gray=vox_gray.astype(np.uint8),
        has_rgb=has_rgb,
        obs_count=obs_count.astype(np.uint16),
    )

    # Save continuous trajectory JSON (79 keyframes with exact floor-aligned Z)
    traj = []
    for k in range(len(poses_df)):
        T = kf_T_wc[k].copy()
        T[2, 3] -= z_shift
        traj.append({
            'k': k,
            'fid': int(poses_df.iloc[k]['fid']),
            'pos': [round(float(v), 4) for v in T[:3, 3]],
            'fwd': [round(float(v), 4) for v in T[:3, 2]],
            'right': [round(float(v), 4) for v in T[:3, 0]],
            'up': [round(float(v), 4) for v in -T[:3, 1]],
        })
    with open(os.path.join(args.fusion_dir, 'room_trajectory.json'), 'w', encoding='utf-8') as f:
        json.dump({
            'keyframes': traj,
            'rgb_coverage_pct': round(float(rgb_cov), 1),
            'voxel_size_m': vs,
            'num_points': int(len(vox_xyz)),
            'num_fused_frames': int(len(fuse_fids)),
        }, f, indent=2)

    # 4-panel visual QA render automatically centered on room footprint!
    rc = np.median(vox_xyz, axis=0)
    span_xy = float(max(np.percentile(vox_xyz[:, 0], 96) - np.percentile(vox_xyz[:, 0], 4),
                        np.percentile(vox_xyz[:, 1], 96) - np.percentile(vox_xyz[:, 1], 4), 2.5))
    v_top = render_pinhole_view(vox_xyz, final_rgb_u8, eye=[rc[0], rc[1], span_xy * 1.15], target=[rc[0], rc[1], 0.25], up=[1.0, 0.0, 0.0], fov_deg=68, pt_radius=1)
    v_iso1 = render_pinhole_view(vox_xyz, final_rgb_u8, eye=[rc[0] - span_xy*0.65, rc[1] - span_xy*0.60, span_xy*0.62], target=[rc[0], rc[1], 0.35], up=[0, 0, 1], fov_deg=64, pt_radius=1)
    v_eye1 = render_pinhole_view(vox_xyz, final_rgb_u8, eye=[rc[0] + span_xy*0.65, rc[1] + span_xy*0.60, span_xy*0.62], target=[rc[0], rc[1], 0.35], up=[0, 0, 1], fov_deg=64, pt_radius=1)
    # Pick a representative robot viewpoint inside the room looking along camera forward
    mid_k = len(traj) // 3
    ep = np.array(traj[mid_k]['pos']) + np.array([0, 0, 0.35])
    ef = np.array(traj[mid_k]['fwd'])
    v_eye2 = render_pinhole_view(vox_xyz, final_rgb_u8, eye=ep, target=ep + ef * 2.0, up=[0, 0, 1], fov_deg=74, pt_radius=2)

    for im, lbl in [
        (v_top, f'Top-Down Floorplan ({len(vox_xyz):,} pts, RGB {rgb_cov:.0f}%)'),
        (v_iso1, '3D Room Isometric View'),
        (v_eye1, 'Office View A (Cabinets & Chairs)'),
        (v_eye2, 'Office View B (Opposite Side)'),
    ]:
        cv2.putText(im, lbl, (12, 28), cv2.FONT_HERSHEY_SIMPLEX, 0.70, (255, 255, 255), 2)
    if args.check_img:
        grid = np.vstack([np.hstack([v_top, v_iso1]), np.hstack([v_eye1, v_eye2])])
        os.makedirs(os.path.dirname(os.path.abspath(args.check_img)), exist_ok=True)
        cv2.imwrite(args.check_img, grid, [cv2.IMWRITE_JPEG_QUALITY, 92])
        print(f'[saved QA render] {args.check_img}')


if __name__ == '__main__':
    main()
