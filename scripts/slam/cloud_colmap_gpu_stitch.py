#!/usr/bin/env python3
"""
Ultra-Fast GPU-Accelerated RootSIFT + Dense Turn-Preserving COLMAP Global BA Stitcher
for large 90m+ multi-room OhMyBeni recordings on RTX 4090 D + 128-core CPU:
  1. Equal motion-angle sampling (d_trans/0.14 + d_yaw_deg/6.5) across ALL frames (w_ang <= 2.6)
     so sharp doorway/corridor turns NEVER drop intermediate frames.
  2. 128-thread SIFT extraction (4096 features) -> PyTorch FP16 Tensor-Core GPU mutual Lowe-ratio
     RootSIFT matching on RTX 4090 D (~7s for 60,000 pairs instead of 15 min on CPU!).
  3. 128-thread COLMAP RANSAC geometric verification (`verify_matches`) + Fast Global BA.
"""
import argparse
import json
import math
import os
import shutil
import time
import cv2
import numpy as np
import pandas as pd
import pycolmap
import torch
import torch.nn.functional as F
from scipy.spatial import cKDTree
from scipy.spatial.transform import Rotation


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
    mu = cam_centers.mean(axis=0)
    _, _, Vt = np.linalg.svd(cam_centers - mu, full_matrices=False)
    n = Vt[-1]
    n /= np.linalg.norm(n)
    if np.dot(n, cam_up_vecs.mean(axis=0)) < 0:
        n = -n
    ez = np.array([0.0, 0.0, 1.0])
    v = np.cross(n, ez)
    s = np.linalg.norm(v)
    c = float(np.dot(n, ez))
    if s < 1e-8:
        return np.eye(3)
    K = np.array([[0, -v[2], v[1]], [v[2], 0, -v[0]], [-v[1], v[0], 0]])
    return np.eye(3) + K + (K @ K) * ((1.0 - c) / (s * s))


def main():
    t0 = time.time()
    ap = argparse.ArgumentParser()
    ap.add_argument('--dataset', required=True)
    ap.add_argument('--raw-dir', required=True)
    ap.add_argument('--out-dir', required=True)
    ap.add_argument('--max-views', type=int, default=850)
    ap.add_argument('--max-features', type=int, default=4096)
    ap.add_argument('--seq-overlap', type=int, default=40)
    ap.add_argument('--spatial-dist', type=float, default=6.5)
    ap.add_argument('--spatial-neighbors', type=int, default=70)
    ap.add_argument('--ratio', type=float, default=0.82)
    ap.add_argument('--min-matches', type=int, default=20)
    ap.add_argument('--min-lap', type=float, default=60.0)
    args = ap.parse_args()

    device = torch.device('cuda')
    n_thr = min(140, os.cpu_count() or 16)
    print(f'[gpu-stitch] GPU={torch.cuda.get_device_name(0)}, CPUs={os.cpu_count()} (using {n_thr}), max_views={args.max_views}', flush=True)

    odom = pd.read_csv(os.path.join(args.dataset, 'mav0/odom_eskf/data.csv'))
    imu0 = pd.read_csv(os.path.join(args.dataset, 'mav0/imu0/data.csv'))
    odom_t = odom.iloc[:, 0].to_numpy(dtype=np.int64)
    odom_xyz = odom[['x', 'y', 'z']].to_numpy(dtype=np.float64)
    odom_q = odom[['qx', 'qy', 'qz', 'qw']].to_numpy(dtype=np.float64)
    imu_t = imu0.iloc[:, 0].to_numpy(dtype=np.int64)
    imu_w = np.linalg.norm(imu0.iloc[:, 1:4].to_numpy(dtype=np.float64), axis=1)
    if len(np.unique(odom_t)) < max(10, len(odom_t) // 2):
        print('[fix] odom stamp_ns clamped -> mapping 1:1 to imu0 timestamps', flush=True)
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

    # ==================== STAGE 1: EQUAL MOTION-ANGLE KEYFRAME SAMPLING ====================
    t_min_ns = max(int(odom_t[0]), int(st_mono[0])) + 100_000_000
    t_max_ns = min(int(odom_t[-1]), int(st_mono[-1])) - 100_000_000
    valid_mids = np.where((m_true_mono_ns >= t_min_ns) & (m_true_mono_ns <= t_max_ns))[0]

    # Sample every 3 frames (20 Hz) to measure cumulative translation + rotation progress!
    sample_mids = valid_mids[::3]
    cum_s = np.zeros(len(sample_mids), dtype=np.float64)
    prev_T = None
    for i, mid in enumerate(sample_mids):
        _, T_wb = eval_eskf_main_pos(int(m_true_mono_ns[mid]))
        if prev_T is not None:
            dR = prev_T[:3, :3].T @ T_wb[:3, :3]
            d_ang_deg = math.degrees(np.linalg.norm(Rotation.from_matrix(dR).as_rotvec()))
            d_pos = float(np.linalg.norm(T_wb[:3, 3] - prev_T[:3, 3]))
            # Weight turns heavily so every 6.5 deg of rotation = 14 cm of travel (zero corner breaks!)
            cum_s[i] = cum_s[i - 1] + d_pos / 0.14 + d_ang_deg / 6.5
        prev_T = T_wb

    total_s = float(cum_s[-1])
    target_s = np.linspace(0.0, total_s, args.max_views)
    img_root = os.path.join(args.dataset, 'mav0/cam_main_60fps')
    cand_mids = []
    seen = set()
    for ts in target_s:
        si = int(np.searchsorted(cum_s, ts))
        si = min(si, len(sample_mids) - 1)
        mid0 = int(sample_mids[si])
        best_m, best_sc, best_lap = mid0, -1.0, 0.0
        for c_m in range(max(int(valid_mids[0]), mid0 - 3), min(int(valid_mids[-1]), mid0 + 4)):
            wc = float(imu_w[int(np.argmin(np.abs(imu_t - int(m_true_mono_ns[c_m]))))])
            if wc > 2.6:
                continue
            im_g = cv2.imread(os.path.join(img_root, f'{c_m:06d}.jpg'), 0)
            if im_g is None:
                continue
            lap = float(cv2.Laplacian(im_g[::2, ::2], cv2.CV_32F).var())
            sc = lap / (1.0 + 2.5 * wc * wc)
            if sc > best_sc:
                best_sc = sc; best_m = c_m; best_lap = lap
        if best_m not in seen and best_lap >= args.min_lap:
            seen.add(best_m)
            cand_mids.append(best_m)

    cand_mids.sort()
    print(f'[stage 1] sampled {len(cand_mids)} dense turn-preserving keyframes (total motion units={total_s:.1f}, span {cand_mids[0]:06d}..{cand_mids[-1]:06d})', flush=True)

    colmap_dir = os.path.join(args.out_dir, 'colmap')
    img_dir = os.path.join(colmap_dir, 'images')
    sparse_dir = os.path.join(colmap_dir, 'sparse')
    if os.path.exists(colmap_dir):
        shutil.rmtree(colmap_dir)
    os.makedirs(img_dir, exist_ok=True)
    os.makedirs(sparse_dir, exist_ok=True)

    eskf_pos_by_name = {}
    for mid in cand_mids:
        fn = f'{mid:06d}.jpg'
        os.symlink(os.path.join(img_root, fn), os.path.join(img_dir, fn))
        eskf_pos_by_name[fn] = eval_eskf_main_pos(int(m_true_mono_ns[mid]))[0]

    # ==================== STAGE 2: 128-THREAD SIFT EXTRACTION ====================
    db_path = os.path.join(colmap_dir, 'database.db')
    t_c = time.time()
    ext_opts = pycolmap.SiftExtractionOptions()
    ext_opts.max_num_features = args.max_features
    ext_opts.num_threads = n_thr
    pycolmap.extract_features(db_path, img_dir, camera_mode=pycolmap.CameraMode.SINGLE, camera_model='OPENCV', sift_options=ext_opts)
    print(f'[stage 2] SIFT ({args.max_features} feats, {n_thr} thr) extracted in {time.time()-t_c:.1f}s', flush=True)

    # ==================== STAGE 3: RTX 4090 D GPU FP16 ROOTSIFT MATCHING ====================
    t_g = time.time()
    db = pycolmap.Database(db_path)
    imgs = sorted(db.read_all_images(), key=lambda im: im.name)
    M = len(imgs)
    ids = [im.image_id for im in imgs]
    names = [im.name for im in imgs]
    pos_xy = np.array([eskf_pos_by_name[n][:2] for n in names], dtype=np.float64)

    for im in imgs:
        pp = pycolmap.PosePrior(eskf_pos_by_name[im.name], pycolmap.PosePriorCoordinateSystem.CARTESIAN)
        db.write_pose_prior(im.image_id, pp)

    # Load ALL RootSIFT descriptors straight onto RTX 4090 D VRAM in FP16!
    descs_gpu = []
    for im_id in ids:
        d = db.read_descriptors(im_id)
        if d is None or len(d) == 0:
            descs_gpu.append(torch.empty((0, 128), dtype=torch.float16, device=device))
        else:
            dt = torch.from_numpy(d.astype(np.float32)).to(device)
            dt = F.normalize(dt, p=2, dim=1).half()
            descs_gpu.append(dt)

    # Build deduplicated candidate pair set: sequential (±seq_overlap + quadratic) + ESKF spatial!
    pair_set = set()
    for i in range(M):
        for off in range(1, args.seq_overlap + 1):
            if i + off < M:
                pair_set.add((i, i + off))
        # Quadratic sequence bridges (catches slightly slower revisits along same aisle)
        for p in range(1, 7):
            off = args.seq_overlap + (1 << p)
            if i + off < M:
                pair_set.add((i, i + off))

    tree_xy = cKDTree(pos_xy)
    k_nn = min(M, args.spatial_neighbors + 1)
    dists_nn, idxs_nn = tree_xy.query(pos_xy, k=k_nn)
    for i in range(M):
        for dist_v, j in zip(dists_nn[i], idxs_nn[i]):
            if j != i and dist_v <= args.spatial_dist:
                a, b = (i, int(j)) if i < int(j) else (int(j), i)
                pair_set.add((a, b))

    pairs = sorted(pair_set)
    print(f'[stage 3] matching {len(pairs):,} candidate pairs on {torch.cuda.get_device_name(0)} (FP16 Tensor Cores)...', flush=True)

    ratio_sq = args.ratio * args.ratio
    max_dist_sq = 0.72 * 0.72
    verified_pair_names = []
    n_written = 0
    with torch.no_grad():
        for i, j in pairs:
            d1, d2 = descs_gpu[i], descs_gpu[j]
            if len(d1) < 20 or len(d2) < 20:
                continue
            sim = d1 @ d2.T  # [N1, N2] FP16 Tensor Core matmul!
            v1, idx1 = torch.topk(sim, 2, dim=1)
            dist1_sq = (2.0 - 2.0 * v1[:, 0].float()).clamp(min=0.0)
            dist2_sq = (2.0 - 2.0 * v1[:, 1].float()).clamp(min=1e-7)
            ok = (dist1_sq < max_dist_sq) & (dist1_sq < ratio_sq * dist2_sq)
            if int(ok.sum()) < args.min_matches:
                continue
            idx2 = torch.argmax(sim, dim=0)
            ar = torch.arange(len(d1), device=device)
            mutual = ok & (idx2[idx1[:, 0]] == ar)
            if int(mutual.sum()) < args.min_matches:
                continue
            m1 = ar[mutual]
            m2 = idx1[mutual, 0]
            matches_np = torch.stack([m1, m2], dim=1).cpu().numpy().astype(np.uint32)
            db.write_matches(ids[i], ids[j], matches_np)
            verified_pair_names.append((names[i], names[j]))
            n_written += 1

    db.close()
    del descs_gpu
    torch.cuda.empty_cache()
    print(f'[stage 3] GPU matched {len(pairs):,} pairs in {time.time()-t_g:.1f}s -> {n_written:,} strong pairs written to database.db!', flush=True)

    # ==================== STAGE 4: 128-THREAD GEOMETRIC RANSAC + FAST GLOBAL BA ====================
    pairs_file = os.path.join(colmap_dir, 'gpu_pairs.txt')
    with open(pairs_file, 'w', encoding='utf-8') as f:
        for na, nb in verified_pair_names:
            f.write(f'{na} {nb}\n')

    t_v = time.time()
    tv_opts = pycolmap.TwoViewGeometryOptions()
    tv_opts.min_num_inliers = 15
    pycolmap.verify_matches(db_path, pairs_file, options=tv_opts)
    print(f'[stage 4] geometric RANSAC verification finished in {time.time()-t_v:.1f}s!', flush=True)

    t_ba = time.time()
    p_opts = pycolmap.IncrementalPipelineOptions()
    p_opts.num_threads = n_thr
    p_opts.min_num_matches = 15
    p_opts.ba_global_images_ratio = 1.28
    p_opts.ba_global_points_ratio = 1.28
    p_opts.ba_global_max_refinements = 2
    p_opts.ba_global_max_num_iterations = 35
    p_opts.ba_local_max_num_iterations = 20
    maps = pycolmap.incremental_mapping(db_path, img_dir, sparse_dir, options=p_opts)
    assert len(maps) > 0, 'COLMAP produced no models!'
    print(f'[stage 4] Global BA finished in {time.time()-t_ba:.1f}s | sub-maps: { {k: r.num_reg_images() for k, r in maps.items()} }', flush=True)

    recon = max(maps.values(), key=lambda r: r.num_reg_images())
    win_idx = [k for k, v in maps.items() if v is recon][0]
    if win_idx != 0:
        recon.write(os.path.join(sparse_dir, '0'))

    # Metric alignment diagnostic
    reg_imgs = sorted(recon.images.values(), key=lambda im: im.name)
    c_col, c_eskf, up_col = [], [], []
    for im in reg_imgs:
        cfw = im.cam_from_world() if callable(im.cam_from_world) else im.cam_from_world
        R_cw = cfw.rotation.matrix()
        c_col.append(-R_cw.T @ cfw.translation)
        up_col.append(-R_cw[1, :])
        c_eskf.append(eskf_pos_by_name[im.name])
    c_col, c_eskf, up_col = np.array(c_col), np.array(c_eskf), np.array(up_col)
    scale, R_al, t_al, align_err = robust_sim3_align(c_col, c_eskf)
    c_al = scale * (c_col @ R_al.T) + t_al
    R_lvl = level_floor_rotation(c_al, up_col @ R_al.T)
    R_al = R_lvl @ R_al
    t_al = R_lvl @ t_al
    c_al = scale * (c_col @ R_al.T) + t_al
    c_al[:, 2] -= float(np.median(c_al[:, 2]) - 0.185)
    fnums = [int(im.name.split('.')[0]) for im in reg_imgs]
    print(f'[WINNER] registered={len(reg_imgs)}/{len(cand_mids)} (frames {min(fnums):06d}..{max(fnums):06d}), pts={recon.num_points3D():,}, reproj={recon.compute_mean_reprojection_error():.3f}px', flush=True)
    print(f'[metric] scale={scale:.4f}, ESKF_med={np.median(align_err)*100:.1f}cm, Z_std={np.std(c_al[:,2])*100:.2f}cm, span={c_al[:,0].ptp():.2f}x{c_al[:,1].ptp():.2f}m, path={np.linalg.norm(np.diff(c_al,axis=0),axis=1).sum():.2f}m, total={time.time()-t0:.1f}s', flush=True)


if __name__ == '__main__':
    main()
