#!/usr/bin/env python3
"""
Calibrate Beni's main RGB camera (960x720 @ 60fps) intrinsics, distortion,
6-DoF rigid extrinsic T_main_cam0rect, and hardware exposure time offset dt_rgb_s
directly against calibrated metric stereo 3D points (fast precomputed-feature sweep).
"""
import argparse
import json
import os
import cv2
import numpy as np
import pandas as pd
import yaml
from scipy.optimize import least_squares
from scipy.spatial.transform import Rotation


def load_jsonl(path):
    rows = []
    with open(path, 'r', encoding='utf-8') as f:
        for line in f:
            line = line.strip()
            if line:
                rows.append(json.loads(line))
    return rows


def unwrap_rtp_32(rtp_arr):
    rtp = np.asarray(rtp_arr, dtype=np.int64)
    diffs = np.diff(rtp)
    diffs = (diffs + (1 << 31)) % (1 << 32) - (1 << 31)
    out = np.empty_like(rtp, dtype=np.int64)
    out[0] = 0
    out[1:] = np.cumsum(diffs)
    return out


def build_time_mapping(stereo_idx, main_idx):
    st_mono = np.array([r['sei']['left_mono_ns'] for r in stereo_idx], dtype=np.int64)
    st_recv_ms = np.array([r['recv_unix_ms'] for r in stereo_idx], dtype=np.float64)
    m_recv_ms = np.array([r['recv_unix_ms'] for r in main_idx], dtype=np.float64)
    m_rtp = unwrap_rtp_32([r['rtp_ts'] for r in main_idx])

    st_mono_ms = (st_mono - st_mono[0]) * 1e-6
    m_rtp_s = m_rtp / 90000.0
    st_anchor = np.percentile(st_recv_ms - st_mono_ms, 10)
    m_anchor = np.percentile(m_recv_ms - m_rtp_s * 1000.0, 10)
    m_t0_rel_s = (m_anchor - st_anchor) * 1e-3
    m_mono_ns = st_mono[0] + np.round((m_t0_rel_s + m_rtp_s) * 1e9).astype(np.int64)
    print(f'[time] initial main[0] - stereo[0] = {m_t0_rel_s*1000.0:+.1f} ms')
    return st_mono, m_mono_ns


def project_points(pts3d, rvec, tvec, fx, fy, cx, cy, k1, k2, p1, p2):
    R, _ = cv2.Rodrigues(rvec)
    P = pts3d @ R.T + tvec.reshape(1, 3)
    Z = np.maximum(P[:, 2], 1e-6)
    x = P[:, 0] / Z
    y = P[:, 1] / Z
    r2 = x * x + y * y
    rad = 1.0 + k1 * r2 + k2 * r2 * r2
    xd = x * rad + 2.0 * p1 * x * y + p2 * (r2 + 2.0 * x * x)
    yd = y * rad + p1 * (r2 + 2.0 * y * y) + 2.0 * p2 * x * y
    u = fx * xd + cx
    v = fy * yd + cy
    return np.stack([u, v], axis=1), P[:, 2]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--dataset', required=True)
    ap.add_argument('--raw-dir', required=True)
    ap.add_argument('--calib', required=True)
    ap.add_argument('--out-yaml', default=None)
    ap.add_argument('--check-img', default=None)
    args = ap.parse_args()
    if args.out_yaml is None:
        args.out_yaml = os.path.join(args.dataset, 'rgb_calib.yaml')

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
    fx_s = K_rect[0, 0]
    cx_s, cy_s = K_rect[0, 2], K_rect[1, 2]
    baseline = abs(P2[0, 3]) / fx_s

    stereo_idx = load_jsonl(os.path.join(args.raw_dir, 'stereo_index.jsonl'))
    main_idx = load_jsonl(os.path.join(args.raw_dir, 'main_index.jsonl'))
    st_mono, m_mono_ns = build_time_mapping(stereo_idx, main_idx)

    st_csv = pd.read_csv(os.path.join(args.dataset, 'mav0/stereo_sync.csv'))
    joints = pd.read_csv(os.path.join(args.dataset, 'mav0/wheel_joints/data.csv'))
    imu0 = pd.read_csv(os.path.join(args.dataset, 'mav0/imu0/data.csv'))
    j_t = joints.iloc[:, 0].to_numpy()
    j_gimy = joints['pos_GIMY_rad'].to_numpy()
    imu_t = imu0.iloc[:, 0].to_numpy()
    imu_w = np.linalg.norm(imu0.iloc[:, 1:4].to_numpy(), axis=1)

    sgbm = cv2.StereoSGBM_create(
        minDisparity=0, numDisparities=128, blockSize=7,
        P1=8 * 7 * 7, P2=32 * 7 * 7,
        disp12MaxDiff=1, uniquenessRatio=12, speckleWindowSize=100, speckleRange=2,
        mode=cv2.STEREO_SGBM_MODE_SGBM_3WAY
    )
    sift = cv2.SIFT_create(nfeatures=1500)
    bf = cv2.BFMatcher()

    static_fids, spin_fids = [], []
    for fid in range(320, 840, 4):
        t_ns = int(st_mono[fid])
        gimy = abs(j_gimy[int(np.argmin(np.abs(j_t - t_ns)))])
        w = imu_w[int(np.argmin(np.abs(imu_t - t_ns)))]
        if gimy < 0.015:
            if w < 0.20:
                static_fids.append(fid)
            elif w > 0.65:
                spin_fids.append(fid)
    static_fids = static_fids[::max(1, len(static_fids) // 25)]
    spin_fids = spin_fids[::max(1, len(spin_fids) // 20)]
    print(f'[select] static_fids={len(static_fids)}, spin_fids={len(spin_fids)}')

    # Precompute stereo 3D features ONCE per stereo frame!
    stereo_cache = {}
    for fid in sorted(set(static_fids + spin_fids)):
        fn = st_csv.iloc[fid]['filename']
        imL = cv2.imread(os.path.join(args.dataset, 'mav0/cam0/data', fn), cv2.IMREAD_GRAYSCALE)
        imR = cv2.imread(os.path.join(args.dataset, 'mav0/cam1/data', fn), cv2.IMREAD_GRAYSCALE)
        rL = cv2.remap(imL, map1x, map1y, cv2.INTER_LINEAR)
        rR = cv2.remap(imR, map2x, map2y, cv2.INTER_LINEAR)
        disp = sgbm.compute(rL, rR).astype(np.float32) / 16.0
        kp1, des1 = sift.detectAndCompute(rL, None)
        if des1 is None:
            continue
        p3_list, keep_idx = [], []
        for i, k in enumerate(kp1):
            u1, v1 = k.pt
            iu, iv = int(round(u1)), int(round(v1))
            if 4 <= iu < 636 and 4 <= iv < 476:
                patch = disp[iv - 2:iv + 3, iu - 2:iu + 3]
                valid = patch[patch > 3.5]
                if len(valid) >= 20 and np.std(valid) < 0.8:
                    d = float(np.median(valid))
                    Z = fx_s * baseline / d
                    if 0.25 < Z < 4.5:
                        p3_list.append([(u1 - cx_s) * Z / fx_s, (v1 - cy_s) * Z / fx_s, Z])
                        keep_idx.append(i)
        if len(keep_idx) >= 20:
            stereo_cache[fid] = (np.array(p3_list, dtype=np.float64), des1[keep_idx])

    main_cache = {}
    def get_main_feat(mid):
        if mid not in main_cache:
            rgb_path = os.path.join(args.dataset, 'mav0/cam_main_60fps', f'{mid:06d}.jpg')
            imM_gray = cv2.imread(rgb_path, cv2.IMREAD_GRAYSCALE)
            kp2, des2 = sift.detectAndCompute(imM_gray, None)
            pts2 = np.array([k.pt for k in kp2], dtype=np.float64) if kp2 else np.zeros((0, 2))
            main_cache[mid] = (pts2, des2)
        return main_cache[mid]

    def match_set(frame_ids, dt_offset_s):
        all_3d, all_2d = [], []
        for fid in frame_ids:
            if fid not in stereo_cache:
                continue
            p3, des1 = stereo_cache[fid]
            t_ns = int(st_mono[fid])
            target_ns = t_ns - int(round(dt_offset_s * 1e9))
            mid = int(np.argmin(np.abs(m_mono_ns - target_ns)))
            pts2, des2 = get_main_feat(mid)
            if des2 is None or len(pts2) < 20:
                continue
            matches = bf.knnMatch(des1, des2, k=2)
            for m, n in matches:
                if m.distance < 0.72 * n.distance:
                    all_3d.append(p3[m.queryIdx])
                    all_2d.append(pts2[m.trainIdx])
        return np.array(all_3d, dtype=np.float64), np.array(all_2d, dtype=np.float64)

    # 1. Static initial calibration
    pts3d_s, pts2d_s = match_set(static_fids, 0.0)
    print(f'[static] raw 3D-2D matches: {len(pts3d_s)}')
    best_inl, best_fx, best_rt = None, 480.0, None
    for fx0 in [440.0, 480.0, 520.0, 560.0]:
        K0 = np.array([[fx0, 0, 480.0], [0, fx0, 360.0], [0, 0, 1.0]], dtype=np.float64)
        ok, rv, tv, inl = cv2.solvePnPRansac(
            pts3d_s, pts2d_s, K0, None,
            reprojectionError=8.0, confidence=0.999, iterationsCount=2000,
            flags=cv2.SOLVEPNP_EPNP
        )
        if ok and inl is not None and (best_inl is None or len(inl) > len(best_inl)):
            best_inl = inl.ravel()
            best_fx = fx0
            best_rt = (rv.ravel(), tv.ravel())

    x0 = np.array([
        best_rt[0][0], best_rt[0][1], best_rt[0][2],
        best_rt[1][0], best_rt[1][1], best_rt[1][2],
        best_fx, best_fx, 480.0, 360.0, 0.0, 0.0, 0.0, 0.0
    ], dtype=np.float64)

    def resid(x, P3, P2):
        uv, _ = project_points(P3, x[0:3], x[3:6], *x[6:14])
        return (uv - P2).ravel()

    res = least_squares(resid, x0, args=(pts3d_s[best_inl], pts2d_s[best_inl]), loss='cauchy', f_scale=2.0, max_nfev=500)
    x_opt = res.x
    uv_s, _ = project_points(pts3d_s, x_opt[0:3], x_opt[3:6], *x_opt[6:14])
    inl_s = np.linalg.norm(uv_s - pts2d_s, axis=1) < 4.5
    res = least_squares(resid, x_opt, args=(pts3d_s[inl_s], pts2d_s[inl_s]), loss='soft_l1', f_scale=1.5, max_nfev=500)
    x_opt = res.x
    uv_s, _ = project_points(pts3d_s[inl_s], x_opt[0:3], x_opt[3:6], *x_opt[6:14])
    err_s = np.linalg.norm(uv_s - pts2d_s[inl_s], axis=1)
    print(f'[static opt] inliers={inl_s.sum()}/{len(pts3d_s)}, median={np.median(err_s):.2f}px, RMS={np.sqrt(np.mean(err_s**2)):.2f}px')

    # 2. Wide temporal sweep [-400ms .. +100ms] step 16ms (~1 frame @ 60fps) on spinning frames!
    print('\n=== WIDE TEMPORAL SWEEP ON FAST-SPINNING FRAMES ===')
    best_dt = 0.0
    best_score = -1.0
    for dt_ms in range(-400, 105, 16):
        p3_sp, p2_sp = match_set(spin_fids, dt_ms * 1e-3)
        if len(p3_sp) < 20:
            continue
        uv_sp, _ = project_points(p3_sp, x_opt[0:3], x_opt[3:6], *x_opt[6:14])
        e = np.linalg.norm(uv_sp - p2_sp, axis=1)
        inl5 = int((e < 5.0).sum())
        med = float(np.median(e[e < 15.0])) if (e < 15.0).sum() > 15 else 99.0
        score = inl5 / max(1.0, med)
        if inl5 >= 10 or dt_ms % 64 == 0:
            print(f'  dt={dt_ms:+4d}ms | n={len(p3_sp):4d} | inl(<5px)={inl5:4d} | med(<15px)={med:5.2f}px')
        if score > best_score:
            best_score = score
            best_dt = dt_ms * 1e-3

    # Fine 4ms sweep around best_dt
    center_ms = int(round(best_dt * 1000))
    print(f'\n=== FINE SWEEP around {center_ms:+d}ms ===')
    best_med = 1e9
    for dt_ms in range(center_ms - 40, center_ms + 44, 4):
        p3_sp, p2_sp = match_set(spin_fids, dt_ms * 1e-3)
        if len(p3_sp) < 20:
            continue
        uv_sp, _ = project_points(p3_sp, x_opt[0:3], x_opt[3:6], *x_opt[6:14])
        e = np.linalg.norm(uv_sp - p2_sp, axis=1)
        inl5 = int((e < 5.0).sum())
        med = float(np.median(e[e < 12.0])) if (e < 12.0).sum() > 20 else 99.0
        print(f'  [fine] dt={dt_ms:+4d}ms | inl(<5px)={inl5:4d} | med={med:5.2f}px')
        if inl5 > 50 and med < best_med:
            best_med = med
            best_dt = dt_ms * 1e-3

    print(f'[time] OPTIMAL dt_rgb_offset = {best_dt*1000.0:+.1f} ms (spin median err = {best_med:.2f} px)')

    # 3. Joint optimization over static + spinning frames at optimal best_dt
    p3_all, p2_all = match_set(sorted(set(static_fids + spin_fids)), best_dt)
    uv_all, _ = project_points(p3_all, x_opt[0:3], x_opt[3:6], *x_opt[6:14])
    inl_all = np.linalg.norm(uv_all - p2_all, axis=1) < 5.0
    res = least_squares(resid, x_opt, args=(p3_all[inl_all], p2_all[inl_all]), loss='soft_l1', f_scale=1.5, max_nfev=800)
    x_opt = res.x
    uv_fin, _ = project_points(p3_all[inl_all], x_opt[0:3], x_opt[3:6], *x_opt[6:14])
    e_fin = np.linalg.norm(uv_fin - p2_all[inl_all], axis=1)

    R_mc, _ = cv2.Rodrigues(x_opt[0:3])
    t_mc = x_opt[3:6]
    c_main_in_cam0 = -R_mc.T @ t_mc
    eul_deg = Rotation.from_matrix(R_mc.T).as_euler('xyz', degrees=True)
    print('\n=== FINAL CALIBRATED MAIN RGB CAMERA ===')
    print(f'Inliers: {inl_all.sum()}/{len(p3_all)}, median={np.median(e_fin):.2f}px, RMS={np.sqrt(np.mean(e_fin**2)):.2f}px')
    print(f'Intrinsics: fx={x_opt[6]:.2f}, fy={x_opt[7]:.2f}, cx={x_opt[8]:.2f}, cy={x_opt[9]:.2f}')
    print(f'Distortion: k1={x_opt[10]:.4f}, k2={x_opt[11]:.4f}, p1={x_opt[12]:.4f}, p2={x_opt[13]:.4f}')
    print(f'Main optical center in cam0_rect (X right, Y down, Z fwd) cm: {np.round(c_main_in_cam0*100, 2)}')
    print(f'Main orientation rel cam0_rect Euler XYZ deg: {np.round(eul_deg, 2)}')

    out_data = {
        'image_width': 960,
        'image_height': 720,
        'inliers': int(inl_all.sum()),
        'rms_px': float(np.sqrt(np.mean(e_fin ** 2))),
        'median_px': float(np.median(e_fin)),
        'K_main': [
            [float(x_opt[6]), 0.0, float(x_opt[8])],
            [0.0, float(x_opt[7]), float(x_opt[9])],
            [0.0, 0.0, 1.0],
        ],
        'D_main': [float(x_opt[10]), float(x_opt[11]), float(x_opt[12]), float(x_opt[13]), 0.0],
        'R_main_cam0rect': R_mc.tolist(),
        't_main_cam0rect': t_mc.tolist(),
        'c_main_in_cam0rect_m': c_main_in_cam0.tolist(),
        'main_rel_cam0rect_euler_xyz_deg': eul_deg.tolist(),
        'dt_rgb_offset_s': float(best_dt),
        'main_t0_mono_ns': int(m_mono_ns[0]),
    }
    with open(args.out_yaml, 'w', encoding='utf-8') as f:
        yaml.safe_dump(out_data, f, sort_keys=False)
    print(f'[saved] {args.out_yaml}')

    # Visual check with Z-buffer occlusion culling on BOTH static (#380, #623) and fast-spinning (#431, #510) frames!
    rows = []
    for fid in [380, 431, 510, 623]:
        fn = st_csv.iloc[fid]['filename']
        t_ns = int(st_mono[fid])
        mid = int(np.argmin(np.abs(m_mono_ns - (t_ns - int(round(best_dt * 1e9))))))
        imL = cv2.imread(os.path.join(args.dataset, 'mav0/cam0/data', fn), cv2.IMREAD_GRAYSCALE)
        imR = cv2.imread(os.path.join(args.dataset, 'mav0/cam1/data', fn), cv2.IMREAD_GRAYSCALE)
        rL = cv2.remap(imL, map1x, map1y, cv2.INTER_LINEAR)
        rR = cv2.remap(imR, map2x, map2y, cv2.INTER_LINEAR)
        disp = sgbm.compute(rL, rR).astype(np.float32) / 16.0
        imM = cv2.imread(os.path.join(args.dataset, 'mav0/cam_main_60fps', f'{mid:06d}.jpg'))

        H, W = rL.shape
        yy, xx = np.mgrid[0:H, 0:W]
        valid = disp > 2.5
        Z = np.zeros_like(disp)
        Z[valid] = fx_s * baseline / disp[valid]
        valid &= (Z > 0.15) & (Z < 4.5)
        X = (xx - cx_s) * Z / fx_s
        Y = (yy - cy_s) * Z / fx_s
        pts = np.stack([X[valid], Y[valid], Z[valid]], axis=1)
        uv, zm = project_points(pts, x_opt[0:3], x_opt[3:6], *x_opt[6:14])
        u = np.round(uv[:, 0]).astype(np.int32)
        v = np.round(uv[:, 1]).astype(np.int32)
        in_img = (zm > 0.05) & (u >= 0) & (u < 960) & (v >= 0) & (v < 720)

        # Depth-buffer occlusion culling in RGB camera image (3x3 dilated min depth)!
        zbuf = np.full((720, 960), 1e9, dtype=np.float32)
        u_in, v_in, z_in = u[in_img], v[in_img], zm[in_img].astype(np.float32)
        np.minimum.at(zbuf, (v_in, u_in), z_in)
        # Erode min-depth slightly to cover sparse gaps between projected pixels
        zbuf_min = cv2.erode(zbuf, np.ones((5, 5), np.uint8))
        vis = z_in <= (zbuf_min[v_in, u_in] + 0.08)

        color_on_stereo = (cv2.cvtColor(rL, cv2.COLOR_GRAY2BGR) * 0.55).astype(np.uint8)
        vy, vx = np.where(valid)
        idx_in = np.where(in_img)[0][vis]
        color_on_stereo[vy[idx_in], vx[idx_in]] = imM[v[idx_in], u[idx_in]]

        edges = cv2.Canny(rL, 60, 140)
        overlay = color_on_stereo.copy()
        overlay[edges > 0] = [0, 255, 0]
        rL_bgr = cv2.cvtColor(rL, cv2.COLOR_GRAY2BGR)
        cv2.putText(rL_bgr, f'Stereo #{fid}', (10, 26), cv2.FONT_HERSHEY_SIMPLEX, 0.75, (0, 255, 255), 2)
        cv2.putText(color_on_stereo, f'RGB->Stereo dt={best_dt*1000:+.0f}ms', (10, 26), cv2.FONT_HERSHEY_SIMPLEX, 0.75, (0, 255, 255), 2)
        cv2.putText(overlay, 'RGB + Stereo Edges', (10, 26), cv2.FONT_HERSHEY_SIMPLEX, 0.75, (0, 255, 255), 2)
        rows.append(np.hstack([rL_bgr, color_on_stereo, overlay]))

    if args.check_img:
        os.makedirs(os.path.dirname(os.path.abspath(args.check_img)), exist_ok=True)
        cv2.imwrite(args.check_img, np.vstack(rows), [cv2.IMWRITE_JPEG_QUALITY, 90])
        print(f'[saved check] {args.check_img}')


if __name__ == '__main__':
    main()
