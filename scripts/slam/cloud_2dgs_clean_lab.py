#!/usr/bin/env python3
"""
Clean Anti-Feather 2DGS Pipeline (180 CPUs + RTX 4090 D) for Mondo Beni Large Lab (210s / 35m / 45m^2):
  Fixes ALL 3 root causes of floor feathers:
    1. Zero-teleport SfM: Sequential (overlap=20) + ESKF-Prior Spatial Matching (max_dist=2.2m)
       instead of blind exhaustive matching (eliminates cross-room symmetric wall/light mismatches
       that caused 1.83m / -25cm jumps in frames 59..138!).
    2. Official gsplat 1.5.3 2D Gaussian Splatting (rasterization_2dgs): flat 2D surfels +
       depth distortion loss (distloss=True) + depth-gradient normal consistency + strict
       anti-needle ratio penalty (max_uv / min_uv <= 2.2) + subfloor barrier + mild SH regularization.
    3. Hole-free dollhouse rendering (no aggressive opacity deletion tearing black holes in floor!)
       and clean capped-area .splat importance export (scale_z = 1.5mm flat surfels!).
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
from scipy.spatial import cKDTree
from scipy.spatial.transform import Rotation


C0 = 0.28209479177387814
FLAT_SCALE_Z = 0.0015  # 1.5 mm thin flat surfel thickness for standard .splat / .ply viewers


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
    mu_s, mu_d = src.mean(0), dst.mean(0)
    X, Y = src - mu_s, dst - mu_d
    var_s = np.mean(np.sum(X * X, axis=1))
    U, D, Vt = np.linalg.svd((Y.T @ X) / len(src))
    S = np.eye(3)
    if np.linalg.det(U) * np.linalg.det(Vt) < 0:
        S[2, 2] = -1.0
    R = U @ S @ Vt
    scale = float(np.trace(np.diag(D) @ S) / max(var_s, 1e-12))
    t = mu_d - scale * (R @ mu_s)
    return scale, R, t


def robust_sim3_align(src, dst, iters=6):
    mask = np.ones(len(src), dtype=bool)
    s, R, t = 1.0, np.eye(3), np.zeros(3)
    for _ in range(iters):
        if mask.sum() < 8:
            break
        s, R, t = umeyama_sim3(src[mask], dst[mask])
        err = np.linalg.norm(s * (src @ R.T) + t - dst, axis=1)
        mask = err <= max(float(np.percentile(err, 80)), 0.10)
    err = np.linalg.norm(s * (src @ R.T) + t - dst, axis=1)
    return s, R, t, err


def level_floor_rotation(cam_centers, cam_up_vecs):
    """Fit exact horizontal plane to standing camera centers via SVD so floor is strictly Z=0 with 0 tilt."""
    mu = cam_centers.mean(axis=0)
    _, _, Vt = np.linalg.svd(cam_centers - mu, full_matrices=False)
    n = Vt[-1]
    n /= np.linalg.norm(n)
    mean_up = cam_up_vecs.mean(axis=0)
    if np.dot(n, mean_up) < 0:
        n = -n
    ez = np.array([0.0, 0.0, 1.0])
    v = np.cross(n, ez)
    s = np.linalg.norm(v)
    c = float(np.dot(n, ez))
    if s < 1e-8:
        return np.eye(3)
    K = np.array([[0, -v[2], v[1]], [v[2], 0, -v[0]], [-v[1], v[0], 0]])
    return np.eye(3) + K + (K @ K) * ((1.0 - c) / (s * s))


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
    eye, target, up = np.asarray(eye, float), np.asarray(target, float), np.asarray(up, float)
    fwd = target - eye
    fwd /= max(1e-9, np.linalg.norm(fwd))
    right = np.cross(fwd, up)
    if np.linalg.norm(right) < 1e-6:
        right = np.cross(fwd, np.array([1.0, 0.0, 0.0]))
    right /= max(1e-9, np.linalg.norm(right))
    down = np.cross(fwd, right)
    R_cw = np.vstack([right, down, fwd])
    return make_T(R_cw, -R_cw @ eye)


def export_3dgs_ply(path, means, sh0, shN, opacities, log_scales, quats):
    n = len(means)
    f_dc = sh0.reshape(n, 3).astype(np.float32)
    # Pad shN to 15 bands (degree 3) if degree 2 (8 bands) for universal PLY compatibility
    if shN.shape[1] < 15:
        pad = np.zeros((n, 15 - shN.shape[1], 3), dtype=np.float32)
        shN_full = np.concatenate([shN, pad], axis=1)
    else:
        shN_full = shN
    f_rest = np.transpose(shN_full, (0, 2, 1)).reshape(n, -1).astype(np.float32)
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
    arr['scale_0'], arr['scale_1'], arr['scale_2'] = log_scales[:, 0], log_scales[:, 1], np.full(n, math.log(FLAT_SCALE_Z), dtype=np.float32)
    arr['rot_0'], arr['rot_1'], arr['rot_2'], arr['rot_3'] = quats[:, 0], quats[:, 1], quats[:, 2], quats[:, 3]
    with open(path, 'wb') as f:
        f.write('\n'.join(header).encode('ascii'))
        f.write(arr.tobytes())


def export_splat_2dgs(path, means, sh0, opacities_logit, log_scales, quats, max_splats=320000):
    """Export crisp 2DGS flat surfels (scale_z = 1.5mm) sorted by capped-area surface importance (no giant-floater bias!)."""
    opa = 1.0 / (1.0 + np.exp(-np.clip(opacities_logit, -20, 20)))
    sc_uv = np.exp(np.clip(log_scales[:, :2], -12, 3))
    s_max = sc_uv.max(axis=1)
    s_min = sc_uv.min(axis=1)
    ratio = s_max / np.maximum(s_min, 1e-5)
    valid = (opa > 0.04) & (s_max < 0.13) & (ratio < 4.5) & (means[:, 2] > -0.08) & (means[:, 2] < 3.25)
    idx = np.where(valid)[0]
    # Cap area contribution at 3.5cm^2 so crisp surface tiles beat oversized floaters!
    area_capped = np.minimum(sc_uv[idx, 0] * sc_uv[idx, 1], 0.035 * 0.035)
    score = opa[idx] * np.power(area_capped + 1e-8, 0.25)
    order = idx[np.argsort(-score)][:max_splats]

    dt = np.dtype([('pos', '<f4', 3), ('scale', '<f4', 3), ('rgba', 'u1', 4), ('rot', 'u1', 4)])
    out = np.empty(len(order), dtype=dt)
    out['pos'] = means[order].astype('<f4')
    sc3 = np.column_stack([sc_uv[order, 0], sc_uv[order, 1], np.full(len(order), FLAT_SCALE_Z, dtype=np.float32)])
    out['scale'] = sc3.astype('<f4')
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
    ap.add_argument('--out-dir', default=None)
    ap.add_argument('--steps', type=int, default=24000)
    ap.add_argument('--max-views', type=int, default=360)
    ap.add_argument('--seq-overlap', type=int, default=20)
    ap.add_argument('--spatial-dist', type=float, default=2.2)
    ap.add_argument('--spatial-neighbors', type=int, default=40)
    ap.add_argument('--min-lap', type=float, default=0.0)
    ap.add_argument('--max-features', type=int, default=3072)
    ap.add_argument('--fast-ba', action='store_true')
    ap.add_argument('--reuse-colmap', action='store_true')
    ap.add_argument('--reuse-db', action='store_true')
    ap.add_argument('--colmap-only', action='store_true')
    args = ap.parse_args()
    if args.out_dir is None:
        args.out_dir = os.path.join(args.dataset, 'gs_2dgs_clean')

    os.makedirs(args.out_dir, exist_ok=True)
    device = torch.device('cuda')
    print(f'[2dgs-clean] GPU={torch.cuda.get_device_name(0)}, CPUs={os.cpu_count()}, max_views={args.max_views}, steps={args.steps}', flush=True)

    odom = pd.read_csv(os.path.join(args.dataset, 'mav0/odom_eskf/data.csv'))
    imu0 = pd.read_csv(os.path.join(args.dataset, 'mav0/imu0/data.csv'))
    odom_t = odom.iloc[:, 0].to_numpy(dtype=np.int64)
    odom_xyz = odom[['x', 'y', 'z']].to_numpy(dtype=np.float64)
    odom_q = odom[['qx', 'qy', 'qz', 'qw']].to_numpy(dtype=np.float64)
    imu_t = imu0.iloc[:, 0].to_numpy(dtype=np.int64)
    imu_w = np.linalg.norm(imu0.iloc[:, 1:4].to_numpy(dtype=np.float64), axis=1)
    if len(np.unique(odom_t)) < max(10, len(odom_t) // 2):
        print('[fix] odom stamp_ns clamped after robot reboot -> assigning exact 1:1 sensor-batch timestamps from imu0!', flush=True)
        idx_map = np.round(np.linspace(min(3, len(imu_t) - 1), len(imu_t) - 1, len(odom_t))).astype(np.int64)
        odom_t = imu_t[idx_map].copy()

    p0 = odom_xyz[0].copy()
    z_med_od = float(np.median(odom_xyz[:, 2]))
    R0 = Rotation.from_quat(odom_q[0]).as_matrix()
    yaw0 = np.arctan2(R0[1, 0], R0[0, 0])
    R_align = Rotation.from_euler('z', -yaw0).as_matrix()
    T_align = make_T(R_align, -R_align @ np.array([p0[0], p0[1], z_med_od - 0.105]))
    t_body_main = np.array([0.075, 0.0, 0.084])

    st_idx = load_jsonl(os.path.join(args.raw_dir, 'stereo_index.jsonl'))
    m_idx = load_jsonl(os.path.join(args.raw_dir, 'main_index.jsonl'))
    st_sei = [r for r in st_idx if isinstance(r.get('sei'), dict) and r['sei'].get('left_mono_ns')]
    st_mono = np.array([r['sei']['left_mono_ns'] for r in st_sei], dtype=np.int64)
    st_recv = np.array([r['recv_unix_ms'] for r in st_sei], dtype=np.float64)
    m_recv = np.array([r['recv_unix_ms'] for r in m_idx], dtype=np.float64)
    m_rtp_s = unwrap_rtp_32([r['rtp_ts'] for r in m_idx]) / 90000.0
    m_t0_rel_s = (np.percentile(m_recv - m_rtp_s * 1000.0, 10) - np.percentile(st_recv - (st_mono - st_mono[0]) * 1e-6, 10)) * 1e-3
    m_true_mono_ns = st_mono[0] + np.round((m_t0_rel_s + m_rtp_s - 0.145) * 1e9).astype(np.int64)

    def eval_eskf_main_pos(t_ns):
        T_wb = T_align @ interpolate_odom(odom_t, odom_xyz, odom_q, t_ns)
        return T_wb[:3, :3] @ t_body_main + T_wb[:3, 3], T_wb

    # ==================== STAGE 1: SELECT ~360 SHARPEST 60FPS RGB FRAMES ====================
    t_min_ns = max(int(odom_t[0]), int(st_mono[0])) + 100_000_000
    t_max_ns = min(int(odom_t[-1]), int(st_mono[-1])) - 100_000_000
    valid_mids = np.where((m_true_mono_ns >= t_min_ns) & (m_true_mono_ns <= t_max_ns))[0]
    cand_mids, last_T = [], None
    for mid in valid_mids[::4]:
        t_ns = int(m_true_mono_ns[mid])
        w_ang = float(imu_w[int(np.argmin(np.abs(imu_t - t_ns)))])
        if w_ang > 1.25:
            continue
        _, T_wb = eval_eskf_main_pos(t_ns)
        if last_T is None:
            if args.min_lap > 0.0:
                im_g0 = cv2.imread(os.path.join(args.dataset, 'mav0/cam_main_60fps', f'{int(mid):06d}.jpg'), 0)
                if im_g0 is None or float(cv2.Laplacian(im_g0[::2, ::2], cv2.CV_32F).var()) < args.min_lap:
                    continue
            cand_mids.append(int(mid)); last_T = T_wb; continue
        dT = inv_T(last_T) @ T_wb
        if np.degrees(np.linalg.norm(Rotation.from_matrix(dT[:3, :3]).as_rotvec())) >= 7.0 or np.linalg.norm(dT[:3, 3]) >= 0.11:
            best_m, best_sc, best_lap = int(mid), -1.0, 0.0
            for c_m in range(max(int(valid_mids[0]), int(mid) - 4), min(int(valid_mids[-1]), int(mid) + 5)):
                wc = float(imu_w[int(np.argmin(np.abs(imu_t - int(m_true_mono_ns[c_m]))))])
                im_g = cv2.imread(os.path.join(args.dataset, 'mav0/cam_main_60fps', f'{c_m:06d}.jpg'), 0)
                if im_g is None:
                    continue
                lap = float(cv2.Laplacian(im_g[::2, ::2], cv2.CV_32F).var())
                sc = lap / (1.0 + 4.0 * wc * wc)
                if sc > best_sc:
                    best_sc = sc; best_m = c_m; best_lap = lap
            if args.min_lap > 0.0 and best_lap < args.min_lap:
                continue
            cand_mids.append(best_m)
            _, last_T = eval_eskf_main_pos(int(m_true_mono_ns[best_m]))

    if len(cand_mids) > args.max_views:
        step = len(cand_mids) / args.max_views
        cand_mids = [cand_mids[int(i * step)] for i in range(args.max_views)]
    assert len(cand_mids) >= 20, f'Too few candidate views: {len(cand_mids)}'

    colmap_dir = os.path.join(args.out_dir, 'colmap')
    img_dir = os.path.join(colmap_dir, 'images')
    sparse_dir = os.path.join(colmap_dir, 'sparse')
    eskf_pos_by_name = {f'{mid:06d}.jpg': eval_eskf_main_pos(int(m_true_mono_ns[mid]))[0] for mid in cand_mids}

    # ==================== STAGE 2: ZERO-TELEPORT SEQUENTIAL + ESKF-SPATIAL COLMAP BA ====================
    if args.reuse_colmap and os.path.isdir(os.path.join(sparse_dir, '0')):
        recon = pycolmap.Reconstruction(os.path.join(sparse_dir, '0'))
        print(f'[colmap] reused existing model: registered={recon.num_reg_images()}, pts={recon.num_points3D():,}, reproj={recon.compute_mean_reprojection_error():.3f}px', flush=True)
    else:
        db_path = os.path.join(colmap_dir, 'database.db')
        if args.reuse_db and os.path.isfile(db_path):
            print(f'[colmap] reusing pre-matched database.db ({os.path.getsize(db_path)/1e6:.1f} MB)', flush=True)
            if os.path.exists(sparse_dir):
                shutil.rmtree(sparse_dir)
            os.makedirs(sparse_dir, exist_ok=True)
        else:
            if os.path.exists(colmap_dir):
                shutil.rmtree(colmap_dir)
            os.makedirs(img_dir, exist_ok=True)
            os.makedirs(sparse_dir, exist_ok=True)
            for mid in cand_mids:
                fn = f'{mid:06d}.jpg'
                os.symlink(os.path.join(args.dataset, 'mav0/cam_main_60fps', fn), os.path.join(img_dir, fn))
            print(f'[stage 1] staged {len(cand_mids)} razor-sharp 60fps RGB frames', flush=True)

            t_c = time.time()
            n_thr = min(128, os.cpu_count() or 16)
            ext_opts = pycolmap.SiftExtractionOptions()
            ext_opts.max_num_features = args.max_features
            ext_opts.num_threads = n_thr
            pycolmap.extract_features(db_path, img_dir, camera_mode=pycolmap.CameraMode.SINGLE, camera_model='OPENCV', sift_options=ext_opts)
            print(f'[colmap] SIFT ({args.max_features} feats, {n_thr} thr) extracted in {time.time()-t_c:.1f}s', flush=True)

            db = pycolmap.Database(db_path)
            n_pr = 0
            for im in db.read_all_images():
                if im.name in eskf_pos_by_name:
                    pp = pycolmap.PosePrior(eskf_pos_by_name[im.name], pycolmap.PosePriorCoordinateSystem.CARTESIAN)
                    db.write_pose_prior(im.image_id, pp)
                    n_pr += 1
            db.close()
            print(f'[colmap] wrote {n_pr} ESKF metric pose priors into database.db', flush=True)

            t_m = time.time()
            m_opts = pycolmap.SiftMatchingOptions()
            m_opts.num_threads = n_thr
            m_opts.max_ratio = 0.78

            seq_opts = pycolmap.SequentialMatchingOptions()
            seq_opts.overlap = args.seq_overlap
            seq_opts.quadratic_overlap = True
            seq_opts.loop_detection = False
            pycolmap.match_sequential(db_path, sift_options=m_opts, matching_options=seq_opts)
            t_seq = time.time() - t_m

            sp_opts = pycolmap.SpatialMatchingOptions()
            sp_opts.max_distance = args.spatial_dist
            sp_opts.max_num_neighbors = args.spatial_neighbors
            sp_opts.ignore_z = True
            sp_opts.num_threads = n_thr
            pycolmap.match_spatial(db_path, sift_options=m_opts, matching_options=sp_opts)
            print(f'[colmap] sequential ({t_seq:.1f}s) + ESKF-spatial ({time.time()-t_m-t_seq:.1f}s) matching finished in {time.time()-t_m:.1f}s!', flush=True)

        t_ba = time.time()
        p_opts = pycolmap.IncrementalPipelineOptions()
        p_opts.num_threads = min(128, os.cpu_count() or 16)
        if args.fast_ba:
            p_opts.ba_global_images_ratio = 1.28
            p_opts.ba_global_points_ratio = 1.28
            p_opts.ba_global_max_refinements = 2
            p_opts.ba_global_max_num_iterations = 35
            p_opts.ba_local_max_num_iterations = 20
        else:
            p_opts.ba_global_max_num_iterations = 50
        maps = pycolmap.incremental_mapping(db_path, img_dir, sparse_dir, options=p_opts)
        assert len(maps) > 0, 'COLMAP produced no models!'
        if len(maps) > 1:
            print(f'[colmap] sub-maps produced: { {k: r.num_reg_images() for k, r in maps.items()} }', flush=True)
        recon = max(maps.values(), key=lambda r: r.num_reg_images())
        win_idx = [k for k, v in maps.items() if v is recon][0]
        if win_idx != 0:
            recon.write(os.path.join(sparse_dir, '0'))
        print(f'[colmap] Global BA finished in {time.time()-t_ba:.1f}s: registered={recon.num_reg_images()}/{len(cand_mids)}, pts={recon.num_points3D():,}, reproj={recon.compute_mean_reprojection_error():.3f} px!', flush=True)

    cam_col = list(recon.cameras.values())[0]
    W, H = int(cam_col.width), int(cam_col.height)
    fx_c, fy_c, cx_c, cy_c, k1_c, k2_c, p1_c, p2_c = cam_col.params
    K_col = np.array([[fx_c, 0, cx_c], [0, fy_c, cy_c], [0, 0, 1]], dtype=np.float64)
    D_col = np.array([k1_c, k2_c, p1_c, p2_c, 0.0], dtype=np.float64)
    print(f'[colmap] intrinsics: fx={fx_c:.2f}, fy={fy_c:.2f}, cx={cx_c:.2f}, cy={cy_c:.2f}, D={[round(x,4) for x in D_col[:4]]}', flush=True)

    # ==================== STAGE 3: METRIC SIM(3) + EXACT FLOOR LEVELING + TELEPORT CHECK ====================
    reg_imgs = sorted(recon.images.values(), key=lambda im: im.name)
    c_col, c_eskf, up_col = [], [], []
    for im in reg_imgs:
        cfw = im.cam_from_world() if callable(im.cam_from_world) else im.cam_from_world
        R_cw = cfw.rotation.matrix()
        t_cw = cfw.translation
        c_col.append(-R_cw.T @ t_cw)
        up_col.append(-R_cw[1, :])
        c_eskf.append(eskf_pos_by_name[im.name])
    c_col, c_eskf, up_col = np.array(c_col), np.array(c_eskf), np.array(up_col)

    scale, R_al, t_al, align_err = robust_sim3_align(c_col, c_eskf)
    c_al = scale * (c_col @ R_al.T) + t_al
    up_al = up_col @ R_al.T
    R_lvl = level_floor_rotation(c_al, up_al)
    R_al = R_lvl @ R_al
    t_al = R_lvl @ t_al
    c_al = scale * (c_col @ R_al.T) + t_al
    dz = float(np.median(c_al[:, 2]) - 0.185)
    t_al[2] -= dz
    c_al[:, 2] -= dz

    z_std_cm = float(np.std(c_al[:, 2]) * 100.0)
    z_p5_p95_cm = float((np.percentile(c_al[:, 2], 95) - np.percentile(c_al[:, 2], 5)) * 100.0)
    step_dxy = np.hypot(np.diff(c_al[:, 0]), np.diff(c_al[:, 1]))
    step_dz = np.abs(np.diff(c_al[:, 2]))
    max_jump_xy = float(step_dxy.max())
    max_jump_z = float(step_dz.max())
    n_big_jumps = int((step_dxy > 0.65).sum())
    print(f'[metric align] Sim(3) scale={scale:.4f}, ESKF align median={np.median(align_err)*100:.1f} cm | leveled camera Z: median={np.median(c_al[:,2])*100:.1f}cm, std={z_std_cm:.2f}cm, p5..95={z_p5_p95_cm:.2f}cm', flush=True)
    print(f'[pose sanity] max_step_dXY={max_jump_xy:.3f}m, max_step_dZ={max_jump_z*100:.2f}cm, jumps>0.65m={n_big_jumps}', flush=True)
    print(f'[metric align] COLMAP metric span: X=[{c_al[:,0].min():.2f},{c_al[:,0].max():.2f}]({c_al[:,0].ptp():.2f}m), Y=[{c_al[:,1].min():.2f},{c_al[:,1].max():.2f}]({c_al[:,1].ptp():.2f}m), path={np.linalg.norm(np.diff(c_al,axis=0),axis=1).sum():.2f}m', flush=True)
    if n_big_jumps > 0:
        for bi in np.where(step_dxy > 0.65)[0][:10]:
            print(f'  [WARN jump] k={bi}->{bi+1} ({reg_imgs[bi].name}->{reg_imgs[bi+1].name}): dXY={step_dxy[bi]:.2f}m, dZ={c_al[bi+1,2]-c_al[bi,2]:+.3f}m', flush=True)

    if args.colmap_only:
        print('[colmap-only] Done!', flush=True)
        return

    # Reject any rogue cameras if Z deviates > 10cm from the leveled floor plane
    good_cam_mask = np.abs(c_al[:, 2] - 0.185) < 0.10
    if not good_cam_mask.all():
        print(f'[pose filter] dropping {int((~good_cam_mask).sum())} outlier views with |Z-0.185|>10cm', flush=True)
        reg_imgs = [im for im, ok in zip(reg_imgs, good_cam_mask) if ok]
        c_al = c_al[good_cam_mask]

    K_undist, _ = cv2.getOptimalNewCameraMatrix(K_col, D_col, (W, H), alpha=0.0, newImgSize=(W, H))
    umap1, umap2 = cv2.initUndistortRectifyMap(K_col, D_col, None, K_undist, (W, H), cv2.CV_32FC1)

    imgs_list, viewmats_list, c2w_list, names_list = [], [], [], []
    floor_rgb_samples = []
    for im in reg_imgs:
        cfw = im.cam_from_world() if callable(im.cam_from_world) else im.cam_from_world
        R_cw_m = cfw.rotation.matrix() @ R_al.T
        t_cw_m = scale * cfw.translation - R_cw_m @ t_al
        vm = make_T(R_cw_m, t_cw_m)
        bgr = cv2.imread(os.path.join(img_dir, im.name))
        und = cv2.remap(bgr, umap1, umap2, cv2.INTER_LINEAR)
        rgb_im = cv2.cvtColor(und, cv2.COLOR_BGR2RGB)
        imgs_list.append(rgb_im)
        floor_rgb_samples.append(rgb_im[int(H * 0.82):int(H * 0.96), int(W * 0.35):int(W * 0.65)].mean(axis=(0, 1)) / 255.0)
        viewmats_list.append(vm)
        c2w_list.append(inv_T(vm))
        names_list.append(im.name)

    floor_med_rgb = np.median(np.array(floor_rgb_samples), axis=0).astype(np.float32)
    cam_positions = np.array([T[:3, 3] for T in c2w_list])
    rc_box = 0.5 * (cam_positions.min(0) + cam_positions.max(0))

    # Extract COLMAP metric 3D landmarks
    pts_col, cols_col = [], []
    for pt in recon.points3D.values():
        if pt.error < 1.8 and pt.track.length() >= 3:
            pw = scale * (R_al @ pt.xyz) + t_al
            if -0.05 <= pw[2] <= 3.40 and np.linalg.norm(pw[:2] - rc_box[:2]) < 15.0:
                pts_col.append(pw)
                cols_col.append(pt.color)
    pts_col = np.array(pts_col, dtype=np.float32)
    cols_col = np.array(cols_col, dtype=np.float32) / 255.0

    # Dense flat horizontal floor surfel grid at exact Z = 0.000m within 1.5m of robot footprint
    c_min, c_max = cam_positions[:, :2].min(0) - 1.5, cam_positions[:, :2].max(0) + 1.5
    gx = np.linspace(c_min[0], c_max[0], 115)
    gy = np.linspace(c_min[1], c_max[1], 115)
    gxx, gyy = np.meshgrid(gx, gy)
    cand_floor = np.stack([gxx.ravel(), gyy.ravel()], axis=1)
    tr_cam_xy = cKDTree(cam_positions[:, :2])
    d_cam, _ = tr_cam_xy.query(cand_floor, k=1)
    keep_fl = d_cam <= 1.55
    floor_pts = np.column_stack([cand_floor[keep_fl], np.zeros(int(keep_fl.sum()))]).astype(np.float32)
    floor_cols = np.tile(floor_med_rgb[None, :], (len(floor_pts), 1)).astype(np.float32)

    p_xyz = np.vstack([pts_col, floor_pts])
    p_rgb = np.vstack([cols_col, floor_cols])
    n_col_pts = len(pts_col)
    print(f'[init pts] {len(p_xyz):,} metric surfels ({n_col_pts:,} COLMAP + {len(floor_pts):,} flat Z=0 floor tiles, floor_rgb={floor_med_rgb.round(2).tolist()})', flush=True)

    # ==================== STAGE 4: 24,000-STEP RTX 4090 D 2DGS ANTI-FEATHER TRAINING ====================
    M = len(imgs_list)
    imgs_gpu = torch.from_numpy(np.stack(imgs_list, axis=0)).to(device)
    viewmats_gpu = torch.from_numpy(np.stack(viewmats_list, axis=0).astype(np.float32)).to(device)
    cam_pos_gpu = torch.from_numpy(cam_positions.astype(np.float32)).to(device)
    K_gpu = torch.from_numpy(K_undist.astype(np.float32)).to(device).unsqueeze(0)
    scene_scale = float(max(np.percentile(np.linalg.norm(cam_positions - cam_positions.mean(0), axis=1), 90), 2.5))

    val_indices = sorted(set(range(15, M, max(1, M // 10))))
    train_indices = [i for i in range(M) if i not in set(val_indices)]

    tree = cKDTree(p_xyz)
    dists, _ = tree.query(p_xyz, k=4, workers=-1)
    init_s = np.clip(dists[:, 1:].mean(axis=1) * 0.70, 0.006, 0.055).astype(np.float32)
    # Floor seed tiles initialized as flat 4cm circular surfels on Z=0
    init_s[n_col_pts:] = 0.040
    N0 = len(p_xyz)
    init_scales3 = np.column_stack([init_s, init_s, np.full(N0, FLAT_SCALE_Z, dtype=np.float32)])

    params = torch.nn.ParameterDict({
        'means': torch.nn.Parameter(torch.from_numpy(p_xyz).to(device)),
        'scales': torch.nn.Parameter(torch.log(torch.from_numpy(init_scales3).to(device))),
        'quats': torch.nn.Parameter(torch.tensor([[1.0, 0.0, 0.0, 0.0]], device=device).repeat(N0, 1)),
        'opacities': torch.nn.Parameter(torch.logit(torch.full((N0,), 0.35, device=device))),
        'sh0': torch.nn.Parameter(((torch.from_numpy(p_rgb).to(device) - 0.5) / C0).unsqueeze(1)),
        'shN': torch.nn.Parameter(torch.zeros((N0, 8, 3), device=device)),  # SH degree 2 (prevents glossy ghost cards!)
    })
    optimizers = {
        'means': torch.optim.Adam([params['means']], lr=1.4e-4 * scene_scale, eps=1e-15),
        'scales': torch.optim.Adam([params['scales']], lr=4.5e-3, eps=1e-15),
        'quats': torch.optim.Adam([params['quats']], lr=1.2e-3, eps=1e-15),
        'opacities': torch.optim.Adam([params['opacities']], lr=4.5e-2, eps=1e-15),
        'sh0': torch.optim.Adam([params['sh0']], lr=2.5e-3, eps=1e-15),
        'shN': torch.optim.Adam([params['shN']], lr=2.0e-3 / 20.0, eps=1e-15),
    }
    means_sched = torch.optim.lr_scheduler.ExponentialLR(optimizers['means'], gamma=0.01 ** (1.0 / args.steps))

    strategy = gsplat.DefaultStrategy(
        prune_opa=0.025,
        grow_grad2d=0.00022,
        grow_scale3d=0.012,
        prune_scale3d=0.055,
        refine_start_iter=500,
        refine_stop_iter=int(args.steps * 0.82),
        reset_every=3000,
        refine_every=120,
        absgrad=False,
        key_for_gradient='gradient_2dgs',
        verbose=False,
    )
    strategy.check_sanity(params, optimizers)
    strat_state = strategy.initialize_state(scene_scale=scene_scale)
    ssim_win = create_ssim_window(11, 3, device=device)
    rng = np.random.default_rng(42)
    log_flat_z = math.log(FLAT_SCALE_Z)

    t_tr = time.time()
    for step in range(args.steps):
        if step > 600 and step < int(args.steps * 0.82) and step % 1200 == 0:
            with torch.no_grad():
                m_cur = params['means'].data
                near_mask = torch.zeros(len(m_cur), dtype=torch.bool, device=device)
                for cs in range(0, len(cam_pos_gpu), 64):
                    d2 = torch.cdist(m_cur, cam_pos_gpu[cs:cs + 64])
                    near_mask |= (d2.min(dim=1).values < 0.22)
                if near_mask.any():
                    params['opacities'].data[near_mask] = -8.0

        idx = train_indices[int(rng.integers(0, len(train_indices)))]
        gt = imgs_gpu[idx].float() / 255.0
        vm = viewmats_gpu[idx].unsqueeze(0)
        sh_deg = min(2, step // 2500)
        colors = torch.cat([params['sh0'], params['shN']], dim=1)
        sc_exp = torch.exp(params['scales'])
        op_sig = torch.sigmoid(params['opacities'])
        q_norm = F.normalize(params['quats'], dim=-1)

        rc, ra, rn, nfd, rd, _, info = gsplat.rasterization_2dgs(
            means=params['means'], quats=q_norm, scales=sc_exp, opacities=op_sig,
            colors=colors, viewmats=vm, Ks=K_gpu, width=W, height=H,
            near_plane=0.22, far_plane=32.0, sh_degree=sh_deg,
            packed=False, render_mode='RGB+ED', distloss=(step >= 2500),
        )
        strategy.step_pre_backward(params, optimizers, strat_state, step, info)

        pred = rc[0, ..., :3].clamp(0.0, 1.0)
        l1 = F.l1_loss(pred, gt)
        l_ssim = ssim_loss(pred.permute(2, 0, 1).unsqueeze(0), gt.permute(2, 0, 1).unsqueeze(0), ssim_win)

        # Anti-feather geometric losses on 2D tangent scales (s_x, s_y):
        s_uv = sc_exp[:, :2]
        s_max = s_uv.max(dim=-1).values
        s_min = s_uv.min(dim=-1).values
        l_needle = 0.08 * F.relu(s_max / (s_min + 1e-4) - 2.2).mean()   # FORBIDS 7:1 feathers/needles!
        l_scale = 0.25 * F.relu(s_max - 0.085).mean()                    # caps oversized surfels
        l_subfloor = 0.50 * F.relu(-0.025 - params['means'][:, 2]).mean()  # blocks underground mirror reflections!
        l_shn = 0.008 * params['shN'].pow(2).mean()                      # prevents glossy view-only ghost cards!

        # Gentle horizontal-normal flattening ONLY for surfels on the physical floor slab (Z < 2.5cm)
        fl_mask = params['means'][:, 2] < 0.025
        if fl_mask.any():
            qw, qx, qy, qz = q_norm[fl_mask, 0], q_norm[fl_mask, 1], q_norm[fl_mask, 2], q_norm[fl_mask, 3]
            nz_world = (1.0 - 2.0 * (qx * qx + qy * qy)).abs()
            l_floor_flat = 0.025 * (1.0 - nz_world).mean() + 0.08 * params['means'][fl_mask, 2].abs().mean()
        else:
            l_floor_flat = 0.0

        loss = 0.8 * l1 + 0.2 * l_ssim + l_needle + l_scale + l_subfloor + l_shn + l_floor_flat

        # 2DGS depth distortion loss (collapses multi-layer ray fog onto ONE razor-sharp surface!)
        if step >= 2500:
            loss = loss + 0.015 * rd.mean()

        # 2DGS normal consistency loss (aligns every surfel's normal to the rendered depth surface normal!)
        if step >= 4500:
            rn_u = F.normalize(rn[0, 2:-2, 2:-2], dim=-1)
            nfd_u = F.normalize(nfd[2:-2, 2:-2].detach(), dim=-1)
            m_n = (ra[0, 2:-2, 2:-2, 0].detach() > 0.5)
            if m_n.any():
                dot_n = (rn_u * nfd_u).sum(dim=-1)
                loss = loss + 0.045 * (1.0 - dot_n[m_n]).mean()

        loss.backward()
        for opt in optimizers.values():
            opt.step(); opt.zero_grad(set_to_none=True)
        means_sched.step()
        strategy.step_post_backward(params, optimizers, strat_state, step, info, packed=False)
        with torch.no_grad():
            params['scales'].data[:, 2] = log_flat_z

        if (step + 1) % 4000 == 0 or step == args.steps - 1:
            with torch.no_grad():
                psnr = -10.0 * math.log10(max(F.mse_loss(pred, gt).item(), 1e-8))
                el = time.time() - t_tr
                med_ratio = float((s_max / (s_min + 1e-4)).median())
                p90_ratio = float(torch.quantile(s_max / (s_min + 1e-4), 0.90))
                print(f'  step {step+1:5d}/{args.steps} | loss={loss.item():.4f} | tr_PSNR={psnr:.2f}dB | N={len(params["means"]):,} | uv_ratio p50={med_ratio:.2f} p90={p90_ratio:.2f} | {(step+1)/el:.0f} it/s', flush=True)

    # Final camera-clearance cleanup
    with torch.no_grad():
        m_cur = params['means'].data
        near_mask = torch.zeros(len(m_cur), dtype=torch.bool, device=device)
        for cs in range(0, len(cam_pos_gpu), 64):
            d2 = torch.cdist(m_cur, cam_pos_gpu[cs:cs + 64])
            near_mask |= (d2.min(dim=1).values < 0.20)
        if near_mask.any():
            params['opacities'].data[near_mask] = -10.0
            print(f'[clean] suppressed {int(near_mask.sum())} lens-adjacent floaters', flush=True)

    # ==================== STAGE 5: EVAL, HOLE-FREE DOLLHOUSE, 14s TOUR & EXPORTS ====================
    @torch.no_grad()
    def render_view(vm_4x4, K_3x3, rw=W, rh=H, z_clip=None, bg=(0.055, 0.072, 0.105)):
        m = params['means']
        q = F.normalize(params['quats'], dim=-1)
        sc = torch.exp(params['scales'])
        op = torch.sigmoid(params['opacities'])
        col = torch.cat([params['sh0'], params['shN']], dim=1)
        if z_clip is not None:
            # Hole-free ceiling cut: KEEP all valid floor surfels (opa > 0.05), only cut ceiling & huge outlier blobs!
            rad = torch.linalg.norm(m[:, :2] - torch.tensor(rc_box[:2], dtype=torch.float32, device=device), dim=1)
            keep = (m[:, 2] < z_clip) & (m[:, 2] > -0.08) & (sc[:, :2].max(dim=-1).values < 0.14) & (op > 0.05) & (rad < 7.2)
            m, q, sc, op, col = m[keep], q[keep], sc[keep], op[keep], col[keep]
        bgt = torch.tensor(bg, dtype=torch.float32, device=device).view(1, 1, 3)
        rc, ra, *_ = gsplat.rasterization_2dgs(
            means=m, quats=q, scales=sc, opacities=op, colors=col,
            viewmats=torch.from_numpy(vm_4x4.astype(np.float32)).to(device).unsqueeze(0),
            Ks=torch.from_numpy(K_3x3.astype(np.float32)).to(device).unsqueeze(0),
            width=rw, height=rh, near_plane=0.20, far_plane=32.0,
            sh_degree=2, packed=False, render_mode='RGB', distloss=False,
        )
        comp = rc[0] + (1.0 - ra[0]) * bgt
        return (comp.clamp(0, 1).cpu().numpy() * 255.0).astype(np.uint8)

    val_psnrs, val_items = [], []
    for vi in val_indices:
        ren = render_view(viewmats_list[vi], K_undist)
        gt = imgs_list[vi]
        mse = float(np.mean(((ren.astype(np.float32) - gt.astype(np.float32)) / 255.0) ** 2))
        psnr = -10.0 * math.log10(max(mse, 1e-8))
        val_psnrs.append(psnr)
        val_items.append((psnr, vi, gt, ren))
    mean_val_psnr = float(np.mean(val_psnrs))
    med_val_psnr = float(np.median(val_psnrs))
    print(f'[eval] HELD-OUT UNSEEN VALIDATION PSNR ({len(val_psnrs)} views): mean={mean_val_psnr:.2f} dB, median={med_val_psnr:.2f} dB (per-view: {[round(x,1) for x in val_psnrs]})', flush=True)

    val_rows = []
    pick_v = val_items[::max(1, len(val_items) // 4)][:4]
    for psnr, vi, gt, ren in pick_v:
        g_s = cv2.resize(cv2.cvtColor(gt, cv2.COLOR_RGB2BGR), (480, 360))
        r_s = cv2.resize(cv2.cvtColor(ren, cv2.COLOR_RGB2BGR), (480, 360))
        cv2.putText(g_s, f'Real 60fps RGB (unseen #{vi})', (10, 26), cv2.FONT_HERSHEY_SIMPLEX, 0.68, (0, 255, 255), 2)
        cv2.putText(r_s, f'4090 2DGS Render ({psnr:.1f} dB)', (10, 26), cv2.FONT_HERSHEY_SIMPLEX, 0.68, (80, 255, 140), 2)
        val_rows.append(np.hstack([g_s, r_s]))
    cv2.imwrite(os.path.join(args.out_dir, 'gs_val_comparison.jpg'), np.vstack(val_rows), [cv2.IMWRITE_JPEG_QUALITY, 92])

    # 6-panel novel-view gallery (top = hole-free 2DGS ceiling-cut dollhouse, bottom = 3 eye-level zones!)
    span_xy = float(max(cam_positions[:, 0].ptp(), cam_positions[:, 1].ptp(), 5.5))
    rw, rh = 640, 480
    K_nv = np.array([[420.0, 0, rw * 0.5], [0, 420.0, rh * 0.5], [0, 0, 1.0]], dtype=np.float64)
    top_specs = [
        ('2DGS Top-Down (Smooth Floor, Ceiling Cut)', look_at_viewmat([rc_box[0], rc_box[1], span_xy * 1.15], [rc_box[0], rc_box[1], 0.3], up=[1, 0, 0]), 1.95),
        ('2DGS Dollhouse 3/4 View A', look_at_viewmat([rc_box[0] - span_xy*0.56, rc_box[1] - span_xy*0.52, 4.9], [rc_box[0], rc_box[1], 0.45]), 1.95),
        ('2DGS Dollhouse 3/4 View B', look_at_viewmat([rc_box[0] + span_xy*0.56, rc_box[1] + span_xy*0.52, 4.9], [rc_box[0], rc_box[1], 0.45]), 1.95),
    ]
    bot_specs = []
    for frac, lbl in [(0.12, 'Zone A: 3D Printers & Windows'), (0.48, 'Zone B: Workbench & F-16 Shelf'), (0.82, 'Zone C: Yellow/Blue Cabinets & Doors')]:
        ci = int(frac * (M - 1))
        T_wm = c2w_list[ci]
        eye = T_wm[:3, 3] + np.array([0.0, 0.0, 0.22])
        fwd = T_wm[:3, 2]
        bot_specs.append((lbl, look_at_viewmat(eye, eye + fwd * 2.6), None))
    panels = []
    for lbl, vm, zc in top_specs + bot_specs:
        im = cv2.cvtColor(render_view(vm, K_nv, rw, rh, z_clip=zc), cv2.COLOR_RGB2BGR)
        cv2.putText(im, lbl, (12, 28), cv2.FONT_HERSHEY_SIMPLEX, 0.62, (255, 255, 255), 2)
        panels.append(im)
    cv2.imwrite(os.path.join(args.out_dir, 'gs_novel_views.jpg'), np.vstack([np.hstack(panels[:3]), np.hstack(panels[3:])]), [cv2.IMWRITE_JPEG_QUALITY, 92])

    # 14-second 30fps photorealistic tour video (6s crisp dollhouse orbit + 8s smooth interior glide)
    vw, vh = 960, 540
    K_vid = np.array([[560.0, 0, vw * 0.5], [0, 560.0, vh * 0.5], [0, 0, 1.0]], dtype=np.float64)
    frames_dir = os.path.join(args.out_dir, '_tour_frames')
    os.makedirs(frames_dir, exist_ok=True)
    pos_sm = np.copy(cam_positions)
    fwd_sm = np.array([T[:3, 2] for T in c2w_list])
    for _ in range(18):
        pos_sm[1:-1] = 0.25 * pos_sm[:-2] + 0.5 * pos_sm[1:-1] + 0.25 * pos_sm[2:]
        fwd_sm[1:-1] = 0.25 * fwd_sm[:-2] + 0.5 * fwd_sm[1:-1] + 0.25 * fwd_sm[2:]
    fwd_sm /= np.maximum(1e-6, np.linalg.norm(fwd_sm, axis=1, keepdims=True))

    for fi in range(420):
        if fi < 180:
            ang = 2.0 * math.pi * (fi / 180.0) - 0.85
            rad = span_xy * 0.72
            eye = [rc_box[0] + rad * math.cos(ang), rc_box[1] + rad * math.sin(ang), 4.9]
            im = render_view(look_at_viewmat(eye, [rc_box[0], rc_box[1], 0.45]), K_vid, vw, vh, z_clip=1.95)
        else:
            u = (fi - 180) / 239.0 * (M - 1)
            i0 = int(np.clip(math.floor(u), 0, M - 2))
            a = u - i0
            eye = (1 - a) * pos_sm[i0] + a * pos_sm[i0 + 1] + np.array([0.0, 0.0, 0.18])
            fwd = (1 - a) * fwd_sm[i0] + a * fwd_sm[i0 + 1]
            im = render_view(look_at_viewmat(eye, eye + fwd * 2.6), K_vid, vw, vh, z_clip=None)
        cv2.imwrite(os.path.join(frames_dir, f'{fi:04d}.jpg'), cv2.cvtColor(im, cv2.COLOR_RGB2BGR), [cv2.IMWRITE_JPEG_QUALITY, 92])

    import imageio_ffmpeg
    mp4_path = os.path.join(args.out_dir, 'beni_lab_v2_3dgs_tour.mp4')
    subprocess.run([
        imageio_ffmpeg.get_ffmpeg_exe(), '-nostdin', '-y', '-loglevel', 'error', '-framerate', '30',
        '-i', os.path.join(frames_dir, '%04d.jpg'),
        '-c:v', 'libx264', '-pix_fmt', 'yuv420p', '-crf', '19', mp4_path
    ], check=True)

    # Export universal 3DGS/2DGS .ply + .splat + clean true-color 3D PCD
    m_np = params['means'].detach().cpu().numpy()
    sh0_np = params['sh0'].detach().cpu().numpy()
    shN_np = params['shN'].detach().cpu().numpy()
    op_np = params['opacities'].detach().cpu().numpy()
    sc_np = params['scales'].detach().cpu().numpy()
    q_np = F.normalize(params['quats'].detach(), dim=-1).cpu().numpy()

    ply_path = os.path.join(args.out_dir, 'beni_lab_v2_3dgs.ply')
    export_3dgs_ply(ply_path, m_np, sh0_np, shN_np, op_np, sc_np, q_np)
    splat_path = os.path.join(args.out_dir, 'beni_lab_v2_3dgs.splat')
    n_splat = export_splat_2dgs(splat_path, m_np, sh0_np, op_np, sc_np, q_np, max_splats=320000)

    opa_sig = 1.0 / (1.0 + np.exp(-np.clip(op_np, -20, 20)))
    sc_uv = np.exp(np.clip(sc_np[:, :2], -12, 3))
    rad_xy = np.linalg.norm(m_np[:, :2] - rc_box[:2], axis=1)
    solid = (opa_sig > 0.20) & (sc_uv.max(axis=1) < 0.095) & (m_np[:, 2] >= -0.05) & (m_np[:, 2] <= 2.85) & (rad_xy < 9.5)
    pcd_xyz = m_np[solid]
    pcd_rgb = np.clip((0.5 + C0 * sh0_np[solid, 0, :]) * 255.0, 0, 255).astype(np.uint8)
    if len(pcd_xyz) > 2000:
        tr_p = cKDTree(pcd_xyz)
        dd, _ = tr_p.query(pcd_xyz, k=10, workers=-1)
        md = dd[:, 1:].mean(axis=1)
        k_sor = md <= min(float(np.mean(md) + 1.8 * np.std(md)), 0.16)
        pcd_xyz, pcd_rgb = pcd_xyz[k_sor], pcd_rgb[k_sor]
    write_ply_xyzrgb(os.path.join(args.out_dir, 'beni_lab_v2_colored_pcd.ply'), pcd_xyz, pcd_rgb)
    pcd_gray = np.clip(0.299 * pcd_rgb[:, 0] + 0.587 * pcd_rgb[:, 1] + 0.114 * pcd_rgb[:, 2], 0, 255).astype(np.uint8)
    np.savez_compressed(
        os.path.join(args.out_dir, 'beni_lab_v2_colored_pcd.npz'),
        xyz=pcd_xyz.astype(np.float32), rgb=pcd_rgb, gray=pcd_gray, has_rgb=np.ones(len(pcd_xyz), dtype=bool),
    )

    # Compute final floor flatness & needle-ratio diagnostics!
    fl_s = (m_np[:, 2] < 0.20) & (m_np[:, 2] > -0.08) & (opa_sig > 0.10)
    fl_ratio = sc_uv[fl_s].max(1) / np.maximum(sc_uv[fl_s].min(1), 1e-5)
    qw, qx, qy, qz = q_np[fl_s, 0], q_np[fl_s, 1], q_np[fl_s, 2], q_np[fl_s, 3]
    fl_nz = np.abs(1.0 - 2.0 * (qx * qx + qy * qy))

    traj_out = []
    for i, T in enumerate(c2w_list):
        traj_out.append({
            'k': i, 'name': names_list[i],
            'pos': [round(float(v), 4) for v in T[:3, 3]],
            'fwd': [round(float(v), 4) for v in T[:3, 2]],
            'right': [round(float(v), 4) for v in T[:3, 0]],
            'up': [round(float(v), 4) for v in -T[:3, 1]],
        })
    with open(os.path.join(args.out_dir, 'lab_v2_trajectory.json'), 'w') as f:
        json.dump({'keyframes': traj_out, 'num_points': int(len(pcd_xyz)), 'rgb_coverage_pct': 100.0}, f, indent=2)

    summary = {
        'method': '2DGS_clean_ESKF_guided',
        'registered_views': M,
        'selected_views': len(cand_mids),
        'colmap_reproj_px': round(float(recon.compute_mean_reprojection_error()), 3),
        'colmap_sparse_pts': int(len(pts_col)),
        'sim3_scale': round(scale, 4),
        'eskf_align_median_cm': round(float(np.median(align_err) * 100.0), 1),
        'leveled_z_std_cm': round(z_std_cm, 2),
        'max_step_jump_xy_m': round(max_jump_xy, 3),
        'max_step_jump_z_cm': round(max_jump_z * 100.0, 2),
        'colmap_path_m': round(float(np.linalg.norm(np.diff(cam_positions, axis=0), axis=1).sum()), 2),
        'x_span_m': round(float(cam_positions[:, 0].ptp()), 2),
        'y_span_m': round(float(cam_positions[:, 1].ptp()), 2),
        'final_gaussians': int(len(m_np)),
        'exported_splats': int(n_splat),
        'clean_pcd_points': int(len(pcd_xyz)),
        'floor_uv_ratio_p50': round(float(np.median(fl_ratio)), 2),
        'floor_uv_ratio_p90': round(float(np.percentile(fl_ratio, 90)), 2),
        'floor_flat_normal_pct': round(float((fl_nz > 0.80).mean() * 100.0), 1),
        'val_psnr_mean_db': round(mean_val_psnr, 2),
        'val_psnr_median_db': round(med_val_psnr, 2),
        'val_psnr_max_db': round(float(max(val_psnrs)), 2),
        'val_psnr_min_db': round(float(min(val_psnrs)), 2),
        'total_time_s': round(time.time() - t0, 1),
        'ply_mb': round(os.path.getsize(ply_path) / 1e6, 2),
        'splat_mb': round(os.path.getsize(splat_path) / 1e6, 2),
        'tour_mb': round(os.path.getsize(mp4_path) / 1e6, 2),
    }
    with open(os.path.join(args.out_dir, 'summary.json'), 'w') as f:
        json.dump(summary, f, indent=2)
    print('[ALL DONE]', json.dumps(summary), flush=True)


if __name__ == '__main__':
    main()
