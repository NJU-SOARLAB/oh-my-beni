#!/usr/bin/env python3
"""
End-to-End Cloud Pipeline (180 CPUs + RTX 4090 D) for Mondo Beni:
  1. Select ~260 sharpest 60fps main RGB frames across the trajectory.
  2. Run pycolmap SIFT + Exhaustive Matching + Incremental SfM + Global Bundle Adjustment
     for <0.5px sub-pixel multi-view camera poses & room-wide 3D landmarks.
  3. Robust Umeyama Sim(3) align COLMAP to our metric IMU+Wheel+Stereo SLAM trajectory
     (preserving true meter scale and horizontal Z=0 lab floor).
  4. Train clean, floater-free Mip-Splatting 3D Gaussian Splatting (gsplat 1.5.x) on RTX 4090 D.
  5. Export:
       - gs_val_comparison.jpg (unseen held-out Real RGB vs 3DGS Render + PSNR)
       - gs_novel_views.jpg (ceiling-cut Top-Down & Isometric Dollhouse + 3 Interior Eye-Level renders)
       - beni_room_3dgs_tour.mp4 (smooth 30fps photorealistic orbital dollhouse + interior tour)
       - beni_room_3dgs.ply & beni_room_3dgs.splat
       - beni_lab_colored.npz / .ply (clean high-opacity Gaussian centers for fast WebGL 3D viewers!)
"""
import argparse
import json
import math
import os
import shutil
import subprocess
import time
import cv2
import gsplat
import numpy as np
import pandas as pd
import pycolmap
import torch
import torch.nn.functional as F
import yaml
from scipy.spatial import cKDTree
from scipy.spatial.transform import Rotation


C0 = 0.28209479177387814


def load_jsonl(path):
    with open(path, 'r', encoding='utf-8') as f:
        return [json.loads(line) for line in f if line.strip()]


def unwrap_rtp_32(rtp_arr):
    rtp = np.asarray(rtp_arr, dtype=np.int64)
    diffs = (np.diff(rtp) + (1 << 31)) % (1 << 32) - (1 << 31)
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
    R, t = T[:3, :3], T[:3, 3]
    Ti = np.eye(4, dtype=np.float64)
    Ti[:3, :3] = R.T
    Ti[:3, 3] = -R.T @ t
    return Ti


def interpolate_odom(odom_t, odom_xyz, odom_q, t_ns):
    idx = int(np.clip(np.searchsorted(odom_t, t_ns), 1, len(odom_t) - 1))
    t0, t1 = odom_t[idx - 1], odom_t[idx]
    a = float(np.clip((t_ns - t0) / max(1, t1 - t0), 0.0, 1.0))
    p = (1.0 - a) * odom_xyz[idx - 1] + a * odom_xyz[idx]
    q0, q1 = odom_q[idx - 1], odom_q[idx]
    if np.dot(q0, q1) < 0:
        q1 = -q1
    q = (1.0 - a) * q0 + a * q1
    q /= np.linalg.norm(q)
    return make_T(Rotation.from_quat(q).as_matrix(), p)


def umeyama_sim3(src, dst):
    """Find s, R, t minimizing || s * R @ src + t - dst ||^2."""
    mu_s = src.mean(axis=0)
    mu_d = dst.mean(axis=0)
    X = src - mu_s
    Y = dst - mu_d
    var_s = np.mean(np.sum(X * X, axis=1))
    cov = (Y.T @ X) / len(src)
    U, D, Vt = np.linalg.svd(cov)
    S = np.eye(3)
    if np.linalg.det(U) * np.linalg.det(Vt) < 0:
        S[2, 2] = -1.0
    R = U @ S @ Vt
    scale = float(np.trace(np.diag(D) @ S) / max(var_s, 1e-12))
    t = mu_d - scale * (R @ mu_s)
    return scale, R, t


def robust_sim3_align(src, dst, iters=5):
    """Iteratively trimmed Umeyama Sim(3) alignment."""
    mask = np.ones(len(src), dtype=bool)
    s, R, t = 1.0, np.eye(3), np.zeros(3)
    for _ in range(iters):
        if mask.sum() < 6:
            break
        s, R, t = umeyama_sim3(src[mask], dst[mask])
        pred = s * (src @ R.T) + t
        err = np.linalg.norm(pred - dst, axis=1)
        thr = max(float(np.percentile(err, 82)), 0.08)
        mask = err <= thr
    pred = s * (src @ R.T) + t
    err = np.linalg.norm(pred - dst, axis=1)
    return s, R, t, err


def create_ssim_window(window_size=11, channel=3, device='cuda'):
    coords = torch.arange(window_size, dtype=torch.float32, device=device) - window_size // 2
    g = torch.exp(-(coords ** 2) / (2.0 * 1.5 ** 2))
    g = g / g.sum()
    return (g[:, None] * g[None, :]).unsqueeze(0).unsqueeze(0).expand(channel, 1, window_size, window_size).contiguous()


def ssim_loss(img1, img2, window):
    pad = window.shape[-1] // 2
    mu1 = F.conv2d(img1, window, padding=pad, groups=3)
    mu2 = F.conv2d(img2, window, padding=pad, groups=3)
    mu1_sq, mu2_sq, mu12 = mu1 * mu1, mu2 * mu2, mu1 * mu2
    sig1_sq = F.conv2d(img1 * img1, window, padding=pad, groups=3) - mu1_sq
    sig2_sq = F.conv2d(img2 * img2, window, padding=pad, groups=3) - mu2_sq
    sig12 = F.conv2d(img1 * img2, window, padding=pad, groups=3) - mu12
    C1, C2 = 0.01 ** 2, 0.03 ** 2
    return 1.0 - (((2 * mu12 + C1) * (2 * sig12 + C2)) / ((mu1_sq + mu2_sq + C1) * (sig1_sq + sig2_sq + C2))).mean()


def look_at_viewmat(eye, target, up=(0.0, 0.0, 1.0)):
    eye = np.asarray(eye, dtype=np.float64)
    target = np.asarray(target, dtype=np.float64)
    up = np.asarray(up, dtype=np.float64)
    fwd = target - eye
    fwd /= max(1e-9, np.linalg.norm(fwd))
    right = np.cross(fwd, up)
    if np.linalg.norm(right) < 1e-6:
        right = np.cross(fwd, np.array([1.0, 0.0, 0.0]))
    right /= max(1e-9, np.linalg.norm(right))
    down = np.cross(fwd, right)
    R_cw = np.vstack([right, down, fwd])
    return make_T(R_cw, -R_cw @ eye)


def export_3dgs_ply(path, means, sh0, shN, opacities, scales, quats):
    n = len(means)
    f_dc = sh0.reshape(n, 3).astype(np.float32)
    f_rest = np.transpose(shN, (0, 2, 1)).reshape(n, -1).astype(np.float32)
    n_rest = f_rest.shape[1]
    props = [
        ('x', '<f4'), ('y', '<f4'), ('z', '<f4'),
        ('nx', '<f4'), ('ny', '<f4'), ('nz', '<f4'),
        ('f_dc_0', '<f4'), ('f_dc_1', '<f4'), ('f_dc_2', '<f4'),
    ] + [(f'f_rest_{i}', '<f4') for i in range(n_rest)] + [
        ('opacity', '<f4'),
        ('scale_0', '<f4'), ('scale_1', '<f4'), ('scale_2', '<f4'),
        ('rot_0', '<f4'), ('rot_1', '<f4'), ('rot_2', '<f4'), ('rot_3', '<f4'),
    ]
    header = ['ply', 'format binary_little_endian 1.0', f'element vertex {n}'] + [f'property float {k}' for k, _ in props] + ['end_header\n']
    arr = np.empty(n, dtype=np.dtype(props))
    arr['x'], arr['y'], arr['z'] = means[:, 0], means[:, 1], means[:, 2]
    arr['nx'] = arr['ny'] = arr['nz'] = 0.0
    arr['f_dc_0'], arr['f_dc_1'], arr['f_dc_2'] = f_dc[:, 0], f_dc[:, 1], f_dc[:, 2]
    for i in range(n_rest):
        arr[f'f_rest_{i}'] = f_rest[:, i]
    arr['opacity'] = opacities
    arr['scale_0'], arr['scale_1'], arr['scale_2'] = scales[:, 0], scales[:, 1], scales[:, 2]
    arr['rot_0'], arr['rot_1'], arr['rot_2'], arr['rot_3'] = quats[:, 0], quats[:, 1], quats[:, 2], quats[:, 3]
    with open(path, 'wb') as f:
        f.write('\n'.join(header).encode('ascii'))
        f.write(arr.tobytes())


def export_splat(path, means, sh0, opacities_logit, log_scales, quats, max_splats=280000):
    opa = 1.0 / (1.0 + np.exp(-np.clip(opacities_logit, -20, 20)))
    sc = np.exp(np.clip(log_scales, -12, 3))
    vol = sc[:, 0] * sc[:, 1] * sc[:, 2]
    valid = (opa > 0.025) & (sc.max(axis=1) < 0.25)
    idx = np.where(valid)[0]
    score = opa[idx] * np.cbrt(vol[idx] + 1e-12)
    order = idx[np.argsort(-score)][:max_splats]
    dt = np.dtype([('pos', '<f4', 3), ('scale', '<f4', 3), ('rgba', 'u1', 4), ('rot', 'u1', 4)])
    out = np.empty(len(order), dtype=dt)
    out['pos'] = means[order].astype('<f4')
    out['scale'] = sc[order].astype('<f4')
    rgb = np.clip((0.5 + C0 * sh0[order, 0, :]) * 255.0, 0, 255).astype(np.uint8)
    a = np.clip(opa[order] * 255.0, 0, 255).astype(np.uint8)
    out['rgba'] = np.concatenate([rgb, a[:, None]], axis=1)
    q = quats[order]
    q = q / np.maximum(1e-9, np.linalg.norm(q, axis=1, keepdims=True))
    out['rot'] = np.clip(np.round(q * 128.0 + 128.0), 0, 255).astype(np.uint8)
    with open(path, 'wb') as f:
        f.write(out.tobytes())
    return len(order)


def write_ply_xyzrgb(path, xyz, rgb):
    n = len(xyz)
    header = (
        'ply\nformat binary_little_endian 1.0\n'
        f'element vertex {n}\n'
        'property float x\nproperty float y\nproperty float z\n'
        'property uchar red\nproperty uchar green\nproperty uchar blue\nend_header\n'
    ).encode('ascii')
    arr = np.empty(n, dtype=np.dtype([('x', '<f4'), ('y', '<f4'), ('z', '<f4'), ('r', 'u1'), ('g', 'u1'), ('b', 'u1')]))
    arr['x'], arr['y'], arr['z'] = xyz[:, 0], xyz[:, 1], xyz[:, 2]
    arr['r'], arr['g'], arr['b'] = rgb[:, 0], rgb[:, 1], rgb[:, 2]
    with open(path, 'wb') as f:
        f.write(header)
        f.write(arr.tobytes())


def main():
    t0 = time.time()
    ap = argparse.ArgumentParser()
    ap.add_argument('--dataset', required=True)
    ap.add_argument('--raw-dir', required=True)
    ap.add_argument('--rgb-calib', default=None)
    ap.add_argument('--fusion-dir', default=None)
    ap.add_argument('--out-dir', default=None)
    ap.add_argument('--steps', type=int, default=18000)
    ap.add_argument('--max-views', type=int, default=260)
    ap.add_argument('--reuse-colmap', action='store_true')
    args = ap.parse_args()
    if args.rgb_calib is None:
        args.rgb_calib = os.path.join(args.dataset, 'rgb_calib.yaml')
    if args.fusion_dir is None:
        args.fusion_dir = os.path.join(args.dataset, 'room_fusion')
    if args.out_dir is None:
        args.out_dir = os.path.join(args.dataset, 'gs_colmap')

    os.makedirs(args.out_dir, exist_ok=True)
    device = torch.device('cuda')
    print(f'[pipeline] GPU={torch.cuda.get_device_name(0)}, CPUs={os.cpu_count()}')

    rcalib = yaml.safe_load(open(args.rgb_calib))
    fmeta = yaml.safe_load(open(os.path.join(args.fusion_dir, 'fusion_meta.yaml')))
    poses_df = pd.read_csv(os.path.join(args.fusion_dir, 'poses_world.csv'))
    odom = pd.read_csv(os.path.join(args.dataset, 'mav0/odom_eskf/data.csv'))
    imu0 = pd.read_csv(os.path.join(args.dataset, 'mav0/imu0/data.csv'))
    traj_json = json.load(open(os.path.join(args.fusion_dir, 'room_trajectory.json')))
    z_shift = float(poses_df.iloc[0]['z'] - traj_json['keyframes'][0]['pos'][2])

    T_mc = make_T(np.array(rcalib['R_main_cam0rect'], dtype=np.float64),
                  np.array(rcalib['t_main_cam0rect'], dtype=np.float64))
    T_cm = inv_T(T_mc)
    dt_rgb_s = float(rcalib['dt_rgb_offset_s'])
    T_bc = np.array(fmeta['T_body_cam0rect'], dtype=np.float64)
    T_align = np.array(fmeta['T_world_odom_align'], dtype=np.float64)

    # Exact main RGB monotonic timestamps
    st_idx = load_jsonl(os.path.join(args.raw_dir, 'stereo_index.jsonl'))
    m_idx = load_jsonl(os.path.join(args.raw_dir, 'main_index.jsonl'))
    st_mono = np.array([r['sei']['left_mono_ns'] for r in st_idx], dtype=np.int64)
    st_recv = np.array([r['recv_unix_ms'] for r in st_idx], dtype=np.float64)
    m_recv = np.array([r['recv_unix_ms'] for r in m_idx], dtype=np.float64)
    m_rtp_s = unwrap_rtp_32([r['rtp_ts'] for r in m_idx]) / 90000.0
    m_t0_rel_s = (np.percentile(m_recv - m_rtp_s * 1000.0, 10) - np.percentile(st_recv - (st_mono - st_mono[0]) * 1e-6, 10)) * 1e-3
    m_true_mono_ns = st_mono[0] + np.round((m_t0_rel_s + m_rtp_s + dt_rgb_s) * 1e9).astype(np.int64)

    odom_t = odom.iloc[:, 0].to_numpy()
    odom_xyz = odom[['x', 'y', 'z']].to_numpy()
    odom_q = odom[['qx', 'qy', 'qz', 'qw']].to_numpy()
    imu_t = imu0.iloc[:, 0].to_numpy()
    imu_w = np.linalg.norm(imu0.iloc[:, 1:4].to_numpy(), axis=1)

    kf_t = poses_df['t_ns'].to_numpy(dtype=np.int64)
    kf_T_wc = [make_T(Rotation.from_quat([r['qx'], r['qy'], r['qz'], r['qw']]).as_matrix(), [r['x'], r['y'], r['z'] - z_shift])
               for _, r in poses_df.iterrows()]
    kf_T_wc_od = [make_T(Rotation.from_quat([r['od_qx'], r['od_qy'], r['od_qz'], r['od_qw']]).as_matrix(), [r['od_x'], r['od_y'], r['od_z'] - z_shift])
                  for _, r in poses_df.iterrows()]

    def eval_T_wm(t_ns):
        i1 = int(np.searchsorted(kf_t, t_ns))
        T_od = T_align @ interpolate_odom(odom_t, odom_xyz, odom_q, t_ns) @ T_bc
        T_od[2, 3] -= z_shift
        if i1 <= 0:
            T_wc = kf_T_wc[0] @ inv_T(kf_T_wc_od[0]) @ T_od
        elif i1 >= len(kf_t):
            T_wc = kf_T_wc[-1] @ inv_T(kf_T_wc_od[-1]) @ T_od
        else:
            i0 = i1 - 1
            a = float(np.clip((t_ns - kf_t[i0]) / max(1, kf_t[i1] - kf_t[i0]), 0.0, 1.0))
            T0 = kf_T_wc[i0] @ inv_T(kf_T_wc_od[i0]) @ T_od
            T1 = kf_T_wc[i1] @ inv_T(kf_T_wc_od[i1]) @ T_od
            p = (1.0 - a) * T0[:3, 3] + a * T1[:3, 3]
            R_d = Rotation.from_matrix(T0[:3, :3].T @ T1[:3, :3]).as_rotvec()
            T_wc = make_T(T0[:3, :3] @ Rotation.from_rotvec(a * R_d).as_matrix(), p)
        return T_wc @ T_cm

    # ==================== STAGE 1: SELECT 260 CRISP 60FPS RGB FRAMES ====================
    t_min_ns, t_max_ns = kf_t[0] + 50_000_000, kf_t[-1] - 50_000_000
    valid_mids = np.where((m_true_mono_ns >= t_min_ns) & (m_true_mono_ns <= t_max_ns))[0]
    cand_mids, last_T = [], None
    for mid in valid_mids[::3]:
        t_ns = int(m_true_mono_ns[mid])
        w_ang = float(imu_w[int(np.argmin(np.abs(imu_t - t_ns)))])
        if w_ang > 1.35:
            continue
        T_wm = eval_T_wm(t_ns)
        if last_T is None:
            cand_mids.append(int(mid)); last_T = T_wm; continue
        dT = inv_T(last_T) @ T_wm
        if np.degrees(np.linalg.norm(Rotation.from_matrix(dT[:3, :3]).as_rotvec())) >= 5.0 or np.linalg.norm(dT[:3, 3]) >= 0.075:
            best_m, best_sc = int(mid), -1.0
            for c_m in range(max(int(valid_mids[0]), int(mid) - 3), min(int(valid_mids[-1]), int(mid) + 4)):
                wc = float(imu_w[int(np.argmin(np.abs(imu_t - int(m_true_mono_ns[c_m]))))])
                im_g = cv2.imread(os.path.join(args.dataset, 'mav0/cam_main_60fps', f'{c_m:06d}.jpg'), 0)
                if im_g is None:
                    continue
                sc = float(cv2.Laplacian(im_g[::2, ::2], cv2.CV_32F).var()) / (1.0 + 3.0 * wc * wc)
                if sc > best_sc:
                    best_sc = sc; best_m = c_m
            cand_mids.append(best_m)
            last_T = eval_T_wm(int(m_true_mono_ns[best_m]))

    if len(cand_mids) > args.max_views:
        step = len(cand_mids) / args.max_views
        cand_mids = [cand_mids[int(i * step)] for i in range(args.max_views)]

    # Stage images into clean colmap_imgs/ directory (filenames = f'{mid:06d}.jpg')
    colmap_dir = os.path.join(args.out_dir, 'colmap')
    img_dir = os.path.join(colmap_dir, 'images')
    sparse_dir = os.path.join(colmap_dir, 'sparse')
    slam_poses_by_name = {f'{mid:06d}.jpg': eval_T_wm(int(m_true_mono_ns[mid])) for mid in cand_mids}

    if args.reuse_colmap and os.path.isdir(os.path.join(sparse_dir, '0')):
        print(f'[colmap] reusing existing COLMAP Global BA reconstruction in {sparse_dir}/0!')
        recon = pycolmap.Reconstruction(os.path.join(sparse_dir, '0'))
        print(f'[colmap] loaded registered={recon.num_reg_images()} views, 3D points={recon.num_points3D():,}, mean reproj={recon.compute_mean_reprojection_error():.3f} px')
    else:
        if os.path.exists(colmap_dir):
            shutil.rmtree(colmap_dir)
        os.makedirs(img_dir, exist_ok=True)
        os.makedirs(sparse_dir, exist_ok=True)
        for mid in cand_mids:
            fn = f'{mid:06d}.jpg'
            src_p = os.path.join(args.dataset, 'mav0/cam_main_60fps', fn)
            os.symlink(src_p, os.path.join(img_dir, fn))
        print(f'[stage 1] staged {len(cand_mids)} crisp 60fps RGB views for COLMAP Global BA')

        # ==================== STAGE 2: PYCOLMAP EXHAUSTIVE SFM + GLOBAL BA ====================
        t_col = time.time()
        db_path = os.path.join(colmap_dir, 'database.db')
        sift_ext_opts = pycolmap.SiftExtractionOptions()
        sift_ext_opts.max_num_features = 4096
        sift_ext_opts.num_threads = min(64, os.cpu_count() or 16)
        pycolmap.extract_features(
            db_path, img_dir,
            camera_mode=pycolmap.CameraMode.SINGLE,
            camera_model='OPENCV',
            sift_options=sift_ext_opts,
        )
        print(f'[colmap] extracted SIFT features in {time.time()-t_col:.1f}s')

        t_m = time.time()
        sift_m_opts = pycolmap.SiftMatchingOptions()
        sift_m_opts.num_threads = min(64, os.cpu_count() or 16)
        pycolmap.match_exhaustive(db_path, sift_options=sift_m_opts)
        print(f'[colmap] exhaustive matching finished in {time.time()-t_m:.1f}s')

        t_ba = time.time()
        pipe_opts = pycolmap.IncrementalPipelineOptions()
        pipe_opts.num_threads = min(64, os.cpu_count() or 16)
        pipe_opts.ba_global_max_num_iterations = 40
        maps = pycolmap.incremental_mapping(db_path, img_dir, sparse_dir, options=pipe_opts)
        assert len(maps) > 0, 'COLMAP failed to reconstruct any model!'
        recon = max(maps.values(), key=lambda r: r.num_reg_images())
        print(f'[colmap] SfM + Global BA finished in {time.time()-t_ba:.1f}s: '
              f'registered={recon.num_reg_images()}/{len(cand_mids)} views, '
              f'3D points={recon.num_points3D():,}, '
              f'mean reproj err={recon.compute_mean_reprojection_error():.3f} px!')

    # Extract COLMAP calibrated OPENCV intrinsics (fx, fy, cx, cy, k1, k2, p1, p2)
    cam_col = list(recon.cameras.values())[0]
    W, H = int(cam_col.width), int(cam_col.height)
    fx_c, fy_c, cx_c, cy_c, k1_c, k2_c, p1_c, p2_c = cam_col.params
    K_col = np.array([[fx_c, 0, cx_c], [0, fy_c, cy_c], [0, 0, 1]], dtype=np.float64)
    D_col = np.array([k1_c, k2_c, p1_c, p2_c, 0.0], dtype=np.float64)
    print(f'[colmap] refined intrinsics: fx={fx_c:.2f}, fy={fy_c:.2f}, cx={cx_c:.2f}, cy={cy_c:.2f}, D={[round(x,4) for x in D_col[:4]]}')

    # ==================== STAGE 3: METRIC SIM(3) ALIGNMENT TO SLAM ====================
    # Align COLMAP camera centers -> Metric SLAM camera centers (preserves exact meters & Z-up floor!)
    reg_imgs = sorted(recon.images.values(), key=lambda im: im.name)
    c_col, c_slam = [], []
    for im in reg_imgs:
        # pycolmap 3.11: im.cam_from_world is Rigid3d (rotation.matrix(), translation)
        cfw = im.cam_from_world() if callable(im.cam_from_world) else im.cam_from_world
        R_cw = cfw.rotation.matrix()
        t_cw = cfw.translation
        center_col = -R_cw.T @ t_cw
        c_col.append(center_col)
        c_slam.append(slam_poses_by_name[im.name][:3, 3])
    c_col = np.array(c_col, dtype=np.float64)
    c_slam = np.array(c_slam, dtype=np.float64)

    scale, R_al, t_al, align_err = robust_sim3_align(c_col, c_slam)
    print(f'[metric align] Sim(3) scale={scale:.4f}, camera alignment median={np.median(align_err)*100:.1f} cm (p90={np.percentile(align_err,90)*100:.1f} cm)')

    # Also refine exact floor Z so mean standing cam_main height sits at exact physical height (~0.19m above Z=0)
    c_aligned = scale * (c_col @ R_al.T) + t_al
    # Check median z difference vs SLAM z
    dz_floor = float(np.median(c_aligned[:, 2] - c_slam[:, 2]))
    t_al[2] -= dz_floor
    c_aligned[:, 2] -= dz_floor
    print(f'[metric align] aligned cam_main height Z median={np.median(c_aligned[:,2])*100:.1f} cm (SLAM={np.median(c_slam[:,2])*100:.1f} cm)')

    # Build exact metric world-to-camera viewmats for all registered COLMAP views
    # If P_w = s * R_al @ P_col + t_al, then:
    # P_cam = R_cw @ P_col + t_cw = (R_cw @ R_al^T) @ ((P_w - t_al)/s) + t_cw
    # Wait: in camera frame, depth is in COLMAP units unless we scale t_cw by s!
    # Metric P_cam_m = s * P_cam = (R_cw @ R_al^T) @ P_w + (s * t_cw - (R_cw @ R_al^T) @ t_al)
    K_undist, _ = cv2.getOptimalNewCameraMatrix(K_col, D_col, (W, H), alpha=0.0, newImgSize=(W, H))
    umap1, umap2 = cv2.initUndistortRectifyMap(K_col, D_col, None, K_undist, (W, H), cv2.CV_32FC1)

    imgs_list, viewmats_list, c2w_list, names_list = [], [], [], []
    for im in reg_imgs:
        cfw = im.cam_from_world() if callable(im.cam_from_world) else im.cam_from_world
        R_cw_m = cfw.rotation.matrix() @ R_al.T
        t_cw_m = scale * cfw.translation - R_cw_m @ t_al
        vm = make_T(R_cw_m, t_cw_m)
        bgr = cv2.imread(os.path.join(img_dir, im.name))
        und = cv2.remap(bgr, umap1, umap2, cv2.INTER_LINEAR)
        imgs_list.append(cv2.cvtColor(und, cv2.COLOR_BGR2RGB))
        viewmats_list.append(vm)
        c2w_list.append(inv_T(vm))
        names_list.append(im.name)

    # Extract COLMAP metric 3D sparse points (cleaned of extreme far outliers)
    pts_col, cols_col = [], []
    for pt in recon.points3D.values():
        if pt.error < 2.0 and pt.track.length() >= 3:
            pw = scale * (R_al @ pt.xyz) + t_al
            if -0.20 <= pw[2] <= 3.40 and np.linalg.norm(pw[:2] - c_aligned[:, :2].mean(0)) < 12.0:
                pts_col.append(pw)
                cols_col.append(pt.color)
    pts_col = np.array(pts_col, dtype=np.float32)
    cols_col = np.array(cols_col, dtype=np.float32) / 255.0
    print(f'[init pts] COLMAP crisp metric 3D landmarks: {len(pts_col):,} pts (X=[{pts_col[:,0].min():.2f},{pts_col[:,0].max():.2f}], Y=[{pts_col[:,1].min():.2f},{pts_col[:,1].max():.2f}], Z=[{pts_col[:,2].min():.2f},{pts_col[:,2].max():.2f}])')

    # Add gentle uniform floor seed points on Z=0 inside the lab footprint so the smooth gray floor converges fast with zero holes!
    c_min = c_aligned[:, :2].min(0) - 2.0
    c_max = c_aligned[:, :2].max(0) + 2.0
    gx = np.linspace(c_min[0], c_max[0], 90)
    gy = np.linspace(c_min[1], c_max[1], 90)
    gxx, gyy = np.meshgrid(gx, gy)
    floor_pts = np.stack([gxx.ravel(), gyy.ravel(), np.zeros(gxx.size)], axis=1).astype(np.float32)
    floor_cols = np.full_like(floor_pts, 0.42, dtype=np.float32)
    p_xyz = np.vstack([pts_col, floor_pts])
    p_rgb = np.vstack([cols_col, floor_cols])

    # ==================== STAGE 4: CLEAN FLOATER-FREE 4090 3DGS TRAINING ====================
    M = len(imgs_list)
    imgs_gpu = torch.from_numpy(np.stack(imgs_list, axis=0)).to(device)
    viewmats_gpu = torch.from_numpy(np.stack(viewmats_list, axis=0).astype(np.float32)).to(device)
    K_gpu = torch.from_numpy(K_undist.astype(np.float32)).to(device).unsqueeze(0)
    cam_positions = np.array([T[:3, 3] for T in c2w_list])
    scene_scale = float(max(np.percentile(np.linalg.norm(cam_positions - cam_positions.mean(0), axis=1), 90), 2.0))

    val_indices = sorted(set(range(12, M, max(1, M // 8))))
    train_indices = [i for i in range(M) if i not in set(val_indices)]

    tree = cKDTree(p_xyz)
    dists, _ = tree.query(p_xyz, k=4, workers=-1)
    init_scale = np.clip(dists[:, 1:].mean(axis=1) * 0.7, 0.008, 0.08).astype(np.float32)
    N0 = len(p_xyz)
    print(f'[3DGS init] {N0:,} metric points ({len(pts_col):,} COLMAP + {len(floor_pts):,} floor grid), scene_scale={scene_scale:.2f}m')

    params = torch.nn.ParameterDict({
        'means': torch.nn.Parameter(torch.from_numpy(p_xyz).to(device)),
        'scales': torch.nn.Parameter(torch.log(torch.from_numpy(init_scale)[:, None].repeat(1, 3)).to(device)),
        'quats': torch.nn.Parameter(torch.tensor([[1.0, 0.0, 0.0, 0.0]], device=device).repeat(N0, 1)),
        'opacities': torch.nn.Parameter(torch.logit(torch.full((N0,), 0.25, device=device))),
        'sh0': torch.nn.Parameter(((torch.from_numpy(p_rgb).to(device) - 0.5) / C0).unsqueeze(1)),
        'shN': torch.nn.Parameter(torch.zeros((N0, 15, 3), device=device)),
    })
    optimizers = {
        'means': torch.optim.Adam([params['means']], lr=1.4e-4 * scene_scale, eps=1e-15),
        'scales': torch.optim.Adam([params['scales']], lr=4.5e-3, eps=1e-15),
        'quats': torch.optim.Adam([params['quats']], lr=1e-3, eps=1e-15),
        'opacities': torch.optim.Adam([params['opacities']], lr=4.5e-2, eps=1e-15),
        'sh0': torch.optim.Adam([params['sh0']], lr=2.5e-3, eps=1e-15),
        'shN': torch.optim.Adam([params['shN']], lr=2.5e-3 / 20.0, eps=1e-15),
    }
    means_sched = torch.optim.lr_scheduler.ExponentialLR(optimizers['means'], gamma=0.01 ** (1.0 / args.steps))

    # Clean, disciplined DefaultStrategy: crisp walls & humanoid robot, ZERO 1.7M floater bloat!
    strategy = gsplat.DefaultStrategy(
        prune_opa=0.012,
        grow_grad2d=0.0005,
        grow_scale3d=0.012,
        prune_scale3d=0.08,
        refine_start_iter=500,
        refine_stop_iter=int(args.steps * 0.78),
        reset_every=3000,
        refine_every=120,
        absgrad=True,
        verbose=False,
    )
    strategy.check_sanity(params, optimizers)
    strat_state = strategy.initialize_state(scene_scale=scene_scale)
    ssim_win = create_ssim_window(11, 3, device=device)
    rng = np.random.default_rng(42)

    t_tr = time.time()
    for step in range(args.steps):
        idx = train_indices[int(rng.integers(0, len(train_indices)))]
        gt = imgs_gpu[idx].float() / 255.0
        vm = viewmats_gpu[idx].unsqueeze(0)
        sh_deg = min(3, step // 1200)
        colors = torch.cat([params['sh0'], params['shN']], dim=1)
        sc_exp = torch.exp(params['scales'])
        op_sig = torch.sigmoid(params['opacities'])
        q_norm = F.normalize(params['quats'], dim=-1)

        renders, _, info = gsplat.rasterization(
            means=params['means'], quats=q_norm, scales=sc_exp, opacities=op_sig,
            colors=colors, viewmats=vm, Ks=K_gpu, width=W, height=H,
            near_plane=0.08, far_plane=30.0, sh_degree=sh_deg,
            packed=True, absgrad=True, rasterize_mode='antialiased',
        )
        strategy.step_pre_backward(params, optimizers, strat_state, step, info)

        pred = renders[0].clamp(0.0, 1.0)
        l1 = F.l1_loss(pred, gt)
        l_ssim = ssim_loss(pred.permute(2, 0, 1).unsqueeze(0), gt.permute(2, 0, 1).unsqueeze(0), ssim_win)
        # Keep splats crisp and compact (< 12 cm), suppress hazy low-opacity floaters!
        l_scale = 0.12 * F.relu(sc_exp.max(dim=-1).values - 0.12).mean()
        l_aniso = 0.01 * F.relu(sc_exp.max(dim=-1).values / (sc_exp.min(dim=-1).values + 1e-4) - 10.0).mean()
        loss = 0.8 * l1 + 0.2 * l_ssim + l_scale + l_aniso

        loss.backward()
        for opt in optimizers.values():
            opt.step(); opt.zero_grad(set_to_none=True)
        means_sched.step()
        strategy.step_post_backward(params, optimizers, strat_state, step, info, packed=True)

        if (step + 1) % 3000 == 0 or step == args.steps - 1:
            with torch.no_grad():
                psnr = -10.0 * math.log10(max(F.mse_loss(pred, gt).item(), 1e-8))
                el = time.time() - t_tr
                print(f'  step {step+1:5d}/{args.steps} | loss={loss.item():.4f} | tr_PSNR={psnr:.2f}dB | N={len(params["means"]):,} | {(step+1)/el:.0f} it/s')

    # ==================== STAGE 5: HONEST EVAL, CEILING-CUT DOLLHOUSE & EXPORTS ====================
    @torch.no_grad()
    def render_view(vm_4x4, K_3x3, rw=W, rh=H, z_clip=None, bg=(0.06, 0.08, 0.11)):
        m = params['means']
        q = F.normalize(params['quats'], dim=-1)
        sc = torch.exp(params['scales'])
        op = torch.sigmoid(params['opacities'])
        col = torch.cat([params['sh0'], params['shN']], dim=1)
        if z_clip is not None:
            keep = (m[:, 2] < z_clip) & (m[:, 2] > -0.15) & (sc.max(dim=-1).values < 0.22)
            m, q, sc, op, col = m[keep], q[keep], sc[keep], op[keep], col[keep]
        bgt = torch.tensor(bg, dtype=torch.float32, device=device).view(1, 1, 3)
        renders, alphas, _ = gsplat.rasterization(
            means=m, quats=q, scales=sc, opacities=op, colors=col,
            viewmats=torch.from_numpy(vm_4x4.astype(np.float32)).to(device).unsqueeze(0),
            Ks=torch.from_numpy(K_3x3.astype(np.float32)).to(device).unsqueeze(0),
            width=rw, height=rh, near_plane=0.08, far_plane=30.0,
            sh_degree=3, packed=True, rasterize_mode='antialiased',
        )
        comp = renders[0] + (1.0 - alphas[0]) * bgt
        return (comp.clamp(0, 1).cpu().numpy() * 255.0).astype(np.uint8)

    # Validation PSNR on held-out unseen views (pure zero-cheat generalization!)
    val_psnrs, val_rows = [], []
    for vi in val_indices:
        ren = render_view(viewmats_list[vi], K_undist)
        gt = imgs_list[vi]
        mse = float(np.mean(((ren.astype(np.float32) - gt.astype(np.float32)) / 255.0) ** 2))
        psnr = -10.0 * math.log10(max(mse, 1e-8))
        val_psnrs.append(psnr)
        if len(val_rows) < 4:
            g_s = cv2.resize(cv2.cvtColor(gt, cv2.COLOR_RGB2BGR), (480, 360))
            r_s = cv2.resize(cv2.cvtColor(ren, cv2.COLOR_RGB2BGR), (480, 360))
            cv2.putText(g_s, f'Real 60fps RGB (unseen #{vi})', (10, 26), cv2.FONT_HERSHEY_SIMPLEX, 0.68, (0, 255, 255), 2)
            cv2.putText(r_s, f'COLMAP+4090 3DGS ({psnr:.1f} dB)', (10, 26), cv2.FONT_HERSHEY_SIMPLEX, 0.68, (80, 255, 140), 2)
            val_rows.append(np.hstack([g_s, r_s]))
    mean_val_psnr = float(np.mean(val_psnrs))
    print(f'[eval] HELD-OUT UNSEEN VALIDATION PSNR ({len(val_psnrs)} views): mean={mean_val_psnr:.2f} dB (per-view: {[round(x,1) for x in val_psnrs]})')
    cv2.imwrite(os.path.join(args.out_dir, 'gs_val_comparison.jpg'), np.vstack(val_rows), [cv2.IMWRITE_JPEG_QUALITY, 92])

    # 6-panel novel-view gallery: TOP ROW = Ceiling-cut Dollhouse (z < 2.15m!), BOTTOM ROW = Full Photorealistic Interior!
    rc = np.median(cam_positions, axis=0)
    span_xy = float(max(cam_positions[:, 0].ptp(), cam_positions[:, 1].ptp(), 4.2))
    rw, rh = 640, 480
    K_nv = np.array([[420.0, 0, rw * 0.5], [0, 420.0, rh * 0.5], [0, 0, 1.0]], dtype=np.float64)

    top_specs = [
        ('Dollhouse Top-Down (Ceiling Cut)', look_at_viewmat([rc[0], rc[1], span_xy * 1.15], [rc[0], rc[1], 0.3], up=[1, 0, 0]), 2.10),
        ('Dollhouse 3/4 View A (Ceiling Cut)', look_at_viewmat([rc[0] - span_xy*0.72, rc[1] - span_xy*0.68, 3.1], [rc[0], rc[1], 0.45]), 2.10),
        ('Dollhouse 3/4 View B (Ceiling Cut)', look_at_viewmat([rc[0] + span_xy*0.72, rc[1] + span_xy*0.68, 3.1], [rc[0], rc[1], 0.45]), 2.10),
    ]
    bot_specs = []
    for frac, lbl in [(0.06, 'Lab View 1 (Humanoid Robot)'), (0.36, 'Lab View 2 (Big Screen & Doors)'), (0.72, 'Lab View 3 (Workbenches & Chairs)')]:
        ci = int(frac * (M - 1))
        T_wm = c2w_list[ci]
        eye = T_wm[:3, 3] + np.array([0.0, 0.0, 0.18])
        fwd = T_wm[:3, 2]
        bot_specs.append((lbl, look_at_viewmat(eye, eye + fwd * 2.5), None))

    panels = []
    for lbl, vm, zc in top_specs + bot_specs:
        im = cv2.cvtColor(render_view(vm, K_nv, rw, rh, z_clip=zc), cv2.COLOR_RGB2BGR)
        cv2.putText(im, lbl, (12, 28), cv2.FONT_HERSHEY_SIMPLEX, 0.68, (255, 255, 255), 2)
        panels.append(im)
    cv2.imwrite(os.path.join(args.out_dir, 'gs_novel_views.jpg'), np.vstack([np.hstack(panels[:3]), np.hstack(panels[3:])]), [cv2.IMWRITE_JPEG_QUALITY, 92])

    # Render smooth 10-second 30fps photorealistic tour video (5s ceiling-cut dollhouse orbit + 5s interior lab walkthrough!)
    vw, vh = 960, 540
    K_vid = np.array([[560.0, 0, vw * 0.5], [0, 560.0, vh * 0.5], [0, 0, 1.0]], dtype=np.float64)
    frames_dir = os.path.join(args.out_dir, '_tour_frames')
    os.makedirs(frames_dir, exist_ok=True)
    pos_sm = np.copy(cam_positions)
    fwd_sm = np.array([T[:3, 2] for T in c2w_list])
    for _ in range(15):
        pos_sm[1:-1] = 0.25 * pos_sm[:-2] + 0.5 * pos_sm[1:-1] + 0.25 * pos_sm[2:]
        fwd_sm[1:-1] = 0.25 * fwd_sm[:-2] + 0.5 * fwd_sm[1:-1] + 0.25 * fwd_sm[2:]
    fwd_sm /= np.maximum(1e-6, np.linalg.norm(fwd_sm, axis=1, keepdims=True))

    for fi in range(300):
        if fi < 150:
            ang = 2.0 * math.pi * (fi / 150.0) - 0.9
            rad = span_xy * 0.85
            eye = [rc[0] + rad * math.cos(ang), rc[1] + rad * math.sin(ang), 3.1]
            im = render_view(look_at_viewmat(eye, [rc[0], rc[1], 0.45]), K_vid, vw, vh, z_clip=2.10)
        else:
            u = (fi - 150) / 149.0 * (M - 1)
            i0 = int(np.clip(math.floor(u), 0, M - 2))
            a = u - i0
            eye = (1 - a) * pos_sm[i0] + a * pos_sm[i0 + 1] + np.array([0.0, 0.0, 0.16])
            fwd = (1 - a) * fwd_sm[i0] + a * fwd_sm[i0 + 1]
            im = render_view(look_at_viewmat(eye, eye + fwd * 2.5), K_vid, vw, vh, z_clip=None)
        cv2.imwrite(os.path.join(frames_dir, f'{fi:04d}.jpg'), cv2.cvtColor(im, cv2.COLOR_RGB2BGR), [cv2.IMWRITE_JPEG_QUALITY, 92])

    import imageio_ffmpeg
    mp4_path = os.path.join(args.out_dir, 'beni_lab_3dgs_tour.mp4')
    subprocess.run([
        imageio_ffmpeg.get_ffmpeg_exe(), '-nostdin', '-y', '-loglevel', 'error', '-framerate', '30',
        '-i', os.path.join(frames_dir, '%04d.jpg'),
        '-c:v', 'libx264', '-pix_fmt', 'yuv420p', '-crf', '19', mp4_path
    ], check=True)

    # Export standard 3DGS .ply + .splat + clean high-opacity 3D Lab Point Cloud (for WebGL viewer!)
    m_np = params['means'].detach().cpu().numpy()
    sh0_np = params['sh0'].detach().cpu().numpy()
    shN_np = params['shN'].detach().cpu().numpy()
    op_np = params['opacities'].detach().cpu().numpy()
    sc_np = params['scales'].detach().cpu().numpy()
    q_np = F.normalize(params['quats'].detach(), dim=-1).cpu().numpy()

    ply_path = os.path.join(args.out_dir, 'beni_lab_3dgs.ply')
    export_3dgs_ply(ply_path, m_np, sh0_np, shN_np, op_np, sc_np, q_np)
    splat_path = os.path.join(args.out_dir, 'beni_lab_3dgs.splat')
    n_splat = export_splat(splat_path, m_np, sh0_np, op_np, sc_np, q_np, max_splats=280000)

    # Extract ultra-clean true-color 3D Lab Point Cloud from solid high-opacity Gaussians!
    opa_sig = 1.0 / (1.0 + np.exp(-np.clip(op_np, -20, 20)))
    sc_real = np.exp(np.clip(sc_np, -12, 3))
    rad_xy = np.linalg.norm(m_np[:, :2] - rc[:2], axis=1)
    solid = (opa_sig > 0.25) & (sc_real.max(axis=1) < 0.085) & (m_np[:, 2] >= -0.08) & (m_np[:, 2] <= 2.75) & (rad_xy < 7.5)
    pcd_xyz = m_np[solid]
    pcd_rgb = np.clip((0.5 + C0 * sh0_np[solid, 0, :]) * 255.0, 0, 255).astype(np.uint8)
    # Remove isolated far speckles via SOR
    if len(pcd_xyz) > 2000:
        tr_p = cKDTree(pcd_xyz)
        dd, _ = tr_p.query(pcd_xyz, k=10, workers=-1)
        md = dd[:, 1:].mean(axis=1)
        k_sor = md <= min(float(np.mean(md) + 1.8 * np.std(md)), 0.16)
        pcd_xyz, pcd_rgb = pcd_xyz[k_sor], pcd_rgb[k_sor]
    pcd_ply = os.path.join(args.out_dir, 'beni_lab_colored_pcd.ply')
    write_ply_xyzrgb(pcd_ply, pcd_xyz, pcd_rgb)
    pcd_gray = np.clip(0.299 * pcd_rgb[:, 0] + 0.587 * pcd_rgb[:, 1] + 0.114 * pcd_rgb[:, 2], 0, 255).astype(np.uint8)
    np.savez_compressed(
        os.path.join(args.out_dir, 'beni_lab_colored_pcd.npz'),
        xyz=pcd_xyz.astype(np.float32), rgb=pcd_rgb, gray=pcd_gray, has_rgb=np.ones(len(pcd_xyz), dtype=bool),
    )

    # Save metric COLMAP camera trajectory JSON for 3D viewer!
    traj_out = []
    for i, T in enumerate(c2w_list):
        traj_out.append({
            'k': i, 'name': names_list[i],
            'pos': [round(float(v), 4) for v in T[:3, 3]],
            'fwd': [round(float(v), 4) for v in T[:3, 2]],
            'right': [round(float(v), 4) for v in T[:3, 0]],
            'up': [round(float(v), 4) for v in -T[:3, 1]],
        })
    with open(os.path.join(args.out_dir, 'lab_trajectory.json'), 'w') as f:
        json.dump({'keyframes': traj_out, 'num_points': int(len(pcd_xyz)), 'rgb_coverage_pct': 100.0, 'voxel_size_m': 0.015}, f, indent=2)

    summary = {
        'registered_views': M,
        'colmap_reproj_px': round(float(recon.compute_mean_reprojection_error()), 3),
        'colmap_sparse_pts': int(len(pts_col)),
        'sim3_scale': round(scale, 4),
        'slam_align_median_cm': round(float(np.median(align_err) * 100.0), 1),
        'final_gaussians': int(len(m_np)),
        'exported_splats': int(n_splat),
        'clean_pcd_points': int(len(pcd_xyz)),
        'val_psnr_db': round(mean_val_psnr, 2),
        'total_time_s': round(time.time() - t0, 1),
        'ply_mb': round(os.path.getsize(ply_path) / 1e6, 2),
        'splat_mb': round(os.path.getsize(splat_path) / 1e6, 2),
        'tour_mb': round(os.path.getsize(mp4_path) / 1e6, 2),
    }
    with open(os.path.join(args.out_dir, 'summary.json'), 'w') as f:
        json.dump(summary, f, indent=2)
    print('[ALL DONE]', json.dumps(summary))


if __name__ == '__main__':
    main()
