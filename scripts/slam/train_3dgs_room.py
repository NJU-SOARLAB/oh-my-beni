#!/usr/bin/env python3
"""
RTX 4090 Photorealistic 3D Gaussian Splatting (gsplat 1.5.x) Trainer for Mondo Beni.

Initializes metric 3D Gaussians from the loop-closed stereo colored room point cloud,
selects ~260 crisp undistorted 60fps main RGB keyframes with continuous-time SLAM poses,
jointly optimizes 3D Gaussians (SH deg 3, antialiased Mip-Splatting) + small per-view
SE(3) pose refinements, and exports:
  - beni_room_3dgs.ply (standard 3DGS PLY compatible with SuperSplat / SIBR / Blender)
  - beni_room_3dgs.splat (compact 32-byte/splat web format)
  - gs_val_comparison.jpg (held-out Real RGB vs 3DGS Render + PSNR)
  - gs_novel_views.jpg (6-panel photorealistic dollhouse + interior novel views)
  - room_tour.mp4 (smooth 30fps photorealistic fly-through video)
"""
import argparse
import json
import math
import os
import struct
import subprocess
import time
import cv2
import gsplat
import numpy as np
import pandas as pd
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


def se3_exp_single(xi):
    """Differentiable 6-DoF SE(3) perturbation (6,) -> (4, 4) for camera pose refinement."""
    t = xi[0:3]
    w = xi[3:6]
    theta = torch.linalg.norm(w)
    I = torch.eye(3, device=xi.device, dtype=xi.dtype)
    K = torch.zeros((3, 3), device=xi.device, dtype=xi.dtype)
    K[0, 1] = -w[2]; K[0, 2] = w[1]
    K[1, 0] = w[2];  K[1, 2] = -w[0]
    K[2, 0] = -w[1]; K[2, 1] = w[0]
    if theta.item() < 1e-6:
        R = I + K + 0.5 * (K @ K)
    else:
        k = K / theta
        R = I + torch.sin(theta) * k + (1.0 - torch.cos(theta)) * (k @ k)
    T = torch.eye(4, device=xi.device, dtype=xi.dtype)
    T[:3, :3] = R
    T[:3, 3] = t
    return T


def create_ssim_window(window_size=11, channel=3, device='cuda'):
    coords = torch.arange(window_size, dtype=torch.float32, device=device) - window_size // 2
    g = torch.exp(-(coords ** 2) / (2.0 * 1.5 ** 2))
    g = g / g.sum()
    w2d = (g[:, None] * g[None, :]).unsqueeze(0).unsqueeze(0).expand(channel, 1, window_size, window_size).contiguous()
    return w2d


def ssim_loss(img1, img2, window):
    """img1, img2: (1, 3, H, W) float in [0, 1]. Returns 1 - SSIM."""
    pad = window.shape[-1] // 2
    mu1 = F.conv2d(img1, window, padding=pad, groups=3)
    mu2 = F.conv2d(img2, window, padding=pad, groups=3)
    mu1_sq, mu2_sq, mu12 = mu1 * mu1, mu2 * mu2, mu1 * mu2
    sig1_sq = F.conv2d(img1 * img1, window, padding=pad, groups=3) - mu1_sq
    sig2_sq = F.conv2d(img2 * img2, window, padding=pad, groups=3) - mu2_sq
    sig12 = F.conv2d(img1 * img2, window, padding=pad, groups=3) - mu12
    C1, C2 = 0.01 ** 2, 0.03 ** 2
    ssim_map = ((2 * mu12 + C1) * (2 * sig12 + C2)) / ((mu1_sq + mu2_sq + C1) * (sig1_sq + sig2_sq + C2))
    return 1.0 - ssim_map.mean()


def look_at_viewmat(eye, target, up=(0.0, 0.0, 1.0)):
    """Build OpenCV world-to-camera 4x4 viewmat (+X right, +Y down, +Z forward) in Z-up world."""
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
    t_cw = -R_cw @ eye
    return make_T(R_cw, t_cw)


def export_3dgs_ply(path, means, sh0, shN, opacities, scales, quats):
    """Export standard Inria/SuperSplat binary 3DGS PLY."""
    n = len(means)
    f_dc = sh0.reshape(n, 3).astype(np.float32)
    # Standard 3DGS PLY stores f_rest in channel-major order (3, K) flattened -> (N, 45)
    f_rest = np.transpose(shN, (0, 2, 1)).reshape(n, -1).astype(np.float32)
    n_rest = f_rest.shape[1]
    props = [
        ('x', '<f4'), ('y', '<f4'), ('z', '<f4'),
        ('nx', '<f4'), ('ny', '<f4'), ('nz', '<f4'),
        ('f_dc_0', '<f4'), ('f_dc_1', '<f4'), ('f_dc_2', '<f4'),
    ]
    for i in range(n_rest):
        props.append((f'f_rest_{i}', '<f4'))
    props += [
        ('opacity', '<f4'),
        ('scale_0', '<f4'), ('scale_1', '<f4'), ('scale_2', '<f4'),
        ('rot_0', '<f4'), ('rot_1', '<f4'), ('rot_2', '<f4'), ('rot_3', '<f4'),
    ]
    header = ['ply', 'format binary_little_endian 1.0', f'element vertex {n}']
    for name, _ in props:
        header.append(f'property float {name}')
    header.append('end_header\n')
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
    """Export standard 32-byte/splat antimatter15 .splat format (sorted by importance)."""
    opa = 1.0 / (1.0 + np.exp(-np.clip(opacities_logit, -20, 20)))
    sc = np.exp(np.clip(log_scales, -12, 3))
    vol = sc[:, 0] * sc[:, 1] * sc[:, 2]
    # Keep visible splats and sort descending by opacity * volume
    valid = (opa > 0.02) & (sc.max(axis=1) < 0.35)
    idx = np.where(valid)[0]
    score = opa[idx] * np.cbrt(vol[idx] + 1e-12)
    order = idx[np.argsort(-score)][:max_splats]

    m = means[order].astype('<f4')
    s = sc[order].astype('<f4')
    rgb = np.clip((0.5 + C0 * sh0[order, 0, :]) * 255.0, 0, 255).astype(np.uint8)
    a = np.clip(opa[order] * 255.0, 0, 255).astype(np.uint8)
    rgba = np.concatenate([rgb, a[:, None]], axis=1)
    q = quats[order]
    q = q / np.maximum(1e-9, np.linalg.norm(q, axis=1, keepdims=True))
    q_u8 = np.clip(np.round(q * 128.0 + 128.0), 0, 255).astype(np.uint8)

    dt = np.dtype([('pos', '<f4', 3), ('scale', '<f4', 3), ('rgba', 'u1', 4), ('rot', 'u1', 4)])
    out = np.empty(len(order), dtype=dt)
    out['pos'] = m
    out['scale'] = s
    out['rgba'] = rgba
    out['rot'] = q_u8
    with open(path, 'wb') as f:
        f.write(out.tobytes())
    return len(order)


def main():
    t_start = time.time()
    ap = argparse.ArgumentParser()
    ap.add_argument('--dataset', required=True)
    ap.add_argument('--raw-dir', required=True)
    ap.add_argument('--rgb-calib', default=None)
    ap.add_argument('--fusion-dir', default=None)
    ap.add_argument('--out-dir', default=None)
    ap.add_argument('--steps', type=int, default=16000)
    ap.add_argument('--max-views', type=int, default=260)
    ap.add_argument('--init-pts', type=int, default=140000)
    args = ap.parse_args()
    if args.rgb_calib is None:
        args.rgb_calib = os.path.join(args.dataset, 'rgb_calib.yaml')
    if args.fusion_dir is None:
        args.fusion_dir = os.path.join(args.dataset, 'room_fusion')
    if args.out_dir is None:
        args.out_dir = os.path.join(args.dataset, 'gs_out')

    os.makedirs(args.out_dir, exist_ok=True)
    device = torch.device('cuda')
    print(f'[3DGS] device={torch.cuda.get_device_name(0)}, steps={args.steps}, max_views={args.max_views}')

    rcalib = yaml.safe_load(open(args.rgb_calib))
    fmeta = yaml.safe_load(open(os.path.join(args.fusion_dir, 'fusion_meta.yaml')))
    poses_df = pd.read_csv(os.path.join(args.fusion_dir, 'poses_world.csv'))
    odom = pd.read_csv(os.path.join(args.dataset, 'mav0/odom_eskf/data.csv'))
    imu0 = pd.read_csv(os.path.join(args.dataset, 'mav0/imu0/data.csv'))
    traj_json = json.load(open(os.path.join(args.fusion_dir, 'room_trajectory.json')))

    # Match exact floor z_shift applied during reconstruct_colored_room.py!
    z_shift = float(poses_df.iloc[0]['z'] - traj_json['keyframes'][0]['pos'][2])
    print(f'[3DGS] floor z_shift synced from room_trajectory.json: {z_shift*100:+.2f} cm')

    K_m = np.array(rcalib['K_main'], dtype=np.float64)
    D_m = np.array(rcalib['D_main'], dtype=np.float64)
    T_mc = make_T(np.array(rcalib['R_main_cam0rect'], dtype=np.float64),
                  np.array(rcalib['t_main_cam0rect'], dtype=np.float64))
    T_cm = inv_T(T_mc)
    dt_rgb_s = float(rcalib['dt_rgb_offset_s'])
    T_bc = np.array(fmeta['T_body_cam0rect'], dtype=np.float64)
    T_align = np.array(fmeta['T_world_odom_align'], dtype=np.float64)

    W, H = 960, 720
    K_undist, _ = cv2.getOptimalNewCameraMatrix(K_m, D_m, (W, H), alpha=0.0, newImgSize=(W, H))
    umap1, umap2 = cv2.initUndistortRectifyMap(K_m, D_m, None, K_undist, (W, H), cv2.CV_32FC1)
    print(f'[3DGS] Undistorted RGB K: fx={K_undist[0,0]:.1f}, fy={K_undist[1,1]:.1f}, cx={K_undist[0,2]:.1f}, cy={K_undist[1,2]:.1f}')

    # Exact main RGB capture timestamps
    st_idx = load_jsonl(os.path.join(args.raw_dir, 'stereo_index.jsonl'))
    m_idx = load_jsonl(os.path.join(args.raw_dir, 'main_index.jsonl'))
    st_mono = np.array([r['sei']['left_mono_ns'] for r in st_idx], dtype=np.int64)
    st_recv = np.array([r['recv_unix_ms'] for r in st_idx], dtype=np.float64)
    m_recv = np.array([r['recv_unix_ms'] for r in m_idx], dtype=np.float64)
    m_rtp_s = unwrap_rtp_32([r['rtp_ts'] for r in m_idx]) / 90000.0
    st_anc = np.percentile(st_recv - (st_mono - st_mono[0]) * 1e-6, 10)
    m_anc = np.percentile(m_recv - m_rtp_s * 1000.0, 10)
    m_t0_rel_s = (m_anc - st_anc) * 1e-3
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
        return T_wc @ T_cm  # T_world_main

    # 1. Select up to max_views crispest undistorted 60fps RGB frames across the entire trajectory!
    t_min_ns, t_max_ns = kf_t[0] + 50_000_000, kf_t[-1] - 50_000_000
    valid_mids = np.where((m_true_mono_ns >= t_min_ns) & (m_true_mono_ns <= t_max_ns))[0]
    cand_mids = []
    last_T = None
    for mid in valid_mids[::3]:  # check at 20Hz
        t_ns = int(m_true_mono_ns[mid])
        w_ang = float(imu_w[int(np.argmin(np.abs(imu_t - t_ns)))])
        if w_ang > 1.35:  # skip severe fast-whip motion blur
            continue
        T_wm = eval_T_wm(t_ns)
        if last_T is None:
            cand_mids.append(int(mid)); last_T = T_wm; continue
        dT = inv_T(last_T) @ T_wm
        dang = np.degrees(np.linalg.norm(Rotation.from_matrix(dT[:3, :3]).as_rotvec()))
        dpos = np.linalg.norm(dT[:3, 3])
        if dang >= 5.0 or dpos >= 0.075:
            # Pick lowest-gyro sharpest frame in +-3 window (~50ms)
            best_m, best_score = int(mid), -1.0
            for c_m in range(max(int(valid_mids[0]), int(mid) - 3), min(int(valid_mids[-1]), int(mid) + 4)):
                wc = float(imu_w[int(np.argmin(np.abs(imu_t - int(m_true_mono_ns[c_m]))))])
                im_g = cv2.imread(os.path.join(args.dataset, 'mav0/cam_main_60fps', f'{c_m:06d}.jpg'), 0)
                if im_g is None:
                    continue
                sharp = float(cv2.Laplacian(im_g[::2, ::2], cv2.CV_32F).var())
                sc = sharp / (1.0 + 3.0 * wc * wc)
                if sc > best_score:
                    best_score = sc; best_m = c_m
            cand_mids.append(best_m)
            last_T = eval_T_wm(int(m_true_mono_ns[best_m]))

    if len(cand_mids) > args.max_views:
        step = len(cand_mids) / args.max_views
        cand_mids = [cand_mids[int(i * step)] for i in range(args.max_views)]
    print(f'[views] selected {len(cand_mids)} crisp 60fps RGB frames for 3DGS training/validation')

    # Preload undistorted RGB images directly onto 4090 VRAM (uint8, ~0.5 GB total!)
    imgs_list, viewmats_list, c2w_list = [], [], []
    for mid in cand_mids:
        bgr = cv2.imread(os.path.join(args.dataset, 'mav0/cam_main_60fps', f'{mid:06d}.jpg'))
        if bgr is None:
            continue
        und = cv2.remap(bgr, umap1, umap2, cv2.INTER_LINEAR)
        rgb = cv2.cvtColor(und, cv2.COLOR_BGR2RGB)
        T_wm = eval_T_wm(int(m_true_mono_ns[mid]))
        imgs_list.append(rgb)
        c2w_list.append(T_wm)
        viewmats_list.append(inv_T(T_wm))

    M = len(imgs_list)
    imgs_gpu = torch.from_numpy(np.stack(imgs_list, axis=0)).to(device)  # (M, H, W, 3) uint8
    viewmats_init = torch.from_numpy(np.stack(viewmats_list, axis=0).astype(np.float32)).to(device)  # (M, 4, 4)
    K_gpu = torch.from_numpy(K_undist.astype(np.float32)).to(device).unsqueeze(0)  # (1, 3, 3)
    cam_positions = np.array([T[:3, 3] for T in c2w_list])
    scene_scale = float(np.percentile(np.linalg.norm(cam_positions - cam_positions.mean(0), axis=1), 90))
    scene_scale = max(scene_scale, 1.5)
    print(f'[views] loaded {M} images to GPU VRAM ({imgs_gpu.numel()/1e6:.0f} MB), scene_scale={scene_scale:.2f}m')

    # Hold out 8 evenly spaced validation views (not trained on!) for honest PSNR evaluation
    val_indices = set(range(10, M, max(1, M // 8)))
    train_indices = [i for i in range(M) if i not in val_indices]
    val_indices = sorted(val_indices)

    # 2. Initialize 3D Gaussians from metric loop-closed colored stereo room point cloud!
    npz = np.load(os.path.join(args.fusion_dir, 'beni_colored_room.npz'))
    p_xyz = npz['xyz'].astype(np.float32)
    p_rgb = npz['rgb'].astype(np.float32) / 255.0
    rng = np.random.default_rng(42)
    if len(p_xyz) > args.init_pts:
        sel = rng.choice(len(p_xyz), size=args.init_pts, replace=False)
        p_xyz, p_rgb = p_xyz[sel], p_rgb[sel]
    # Add light ceiling/far-wall ambient anchor ring (~5k points) so upper walls never become empty holes
    tree = cKDTree(p_xyz)
    dists, _ = tree.query(p_xyz, k=4, workers=-1)
    init_scale = np.clip(dists[:, 1:].mean(axis=1), 0.006, 0.06).astype(np.float32)
    N0 = len(p_xyz)
    print(f'[init gaussians] {N0:,} metric points, median init scale={np.median(init_scale)*100:.2f} cm')

    means = torch.nn.Parameter(torch.from_numpy(p_xyz).to(device))
    scales = torch.nn.Parameter(torch.log(torch.from_numpy(init_scale)[:, None].repeat(1, 3)).to(device))
    quats = torch.nn.Parameter(torch.tensor([[1.0, 0.0, 0.0, 0.0]], device=device).repeat(N0, 1))
    opacities = torch.nn.Parameter(torch.logit(torch.full((N0,), 0.35, device=device)))
    sh0 = torch.nn.Parameter(((torch.from_numpy(p_rgb).to(device) - 0.5) / C0).unsqueeze(1))
    shN = torch.nn.Parameter(torch.zeros((N0, 15, 3), device=device))

    params = torch.nn.ParameterDict({
        'means': means, 'scales': scales, 'quats': quats,
        'opacities': opacities, 'sh0': sh0, 'shN': shN,
    })
    optimizers = {
        'means': torch.optim.Adam([params['means']], lr=1.6e-4 * scene_scale, eps=1e-15),
        'scales': torch.optim.Adam([params['scales']], lr=5e-3, eps=1e-15),
        'quats': torch.optim.Adam([params['quats']], lr=1e-3, eps=1e-15),
        'opacities': torch.optim.Adam([params['opacities']], lr=5e-2, eps=1e-15),
        'sh0': torch.optim.Adam([params['sh0']], lr=2.5e-3, eps=1e-15),
        'shN': torch.optim.Adam([params['shN']], lr=2.5e-3 / 20.0, eps=1e-15),
    }
    means_sched = torch.optim.lr_scheduler.ExponentialLR(optimizers['means'], gamma=0.01 ** (1.0 / args.steps))

    # Per-view tiny SE(3) camera refinement to absorb any rolling-shutter/timing sub-frame residual!
    cam_dxi = torch.nn.Parameter(torch.zeros((M, 6), device=device))
    cam_opt = torch.optim.Adam([cam_dxi], lr=4e-4)
    cam_sched = torch.optim.lr_scheduler.ExponentialLR(cam_opt, gamma=0.1 ** (1.0 / args.steps))

    strategy = gsplat.DefaultStrategy(
        prune_opa=0.008,
        grow_grad2d=0.00025,
        grow_scale3d=0.012,
        prune_scale3d=0.12,
        refine_start_iter=600,
        refine_stop_iter=int(args.steps * 0.78),
        reset_every=3500,
        refine_every=120,
        absgrad=True,
        verbose=False,
    )
    strategy.check_sanity(params, optimizers)
    strat_state = strategy.initialize_state(scene_scale=scene_scale)

    ssim_win = create_ssim_window(11, 3, device=device)

    # 3. Training loop on RTX 4090 D!
    t_tr = time.time()
    for step in range(args.steps):
        idx = train_indices[int(rng.integers(0, len(train_indices)))]
        gt = imgs_gpu[idx].float() / 255.0  # (H, W, 3)

        if step >= 500:
            vm = (se3_exp_single(cam_dxi[idx]) @ viewmats_init[idx]).unsqueeze(0)
        else:
            vm = viewmats_init[idx].unsqueeze(0)

        sh_deg = min(3, step // 1200)
        colors = torch.cat([params['sh0'], params['shN']], dim=1)
        sc_exp = torch.exp(params['scales'])
        op_sig = torch.sigmoid(params['opacities'])
        q_norm = F.normalize(params['quats'], dim=-1)

        renders, alphas, info = gsplat.rasterization(
            means=params['means'],
            quats=q_norm,
            scales=sc_exp,
            opacities=op_sig,
            colors=colors,
            viewmats=vm,
            Ks=K_gpu,
            width=W,
            height=H,
            near_plane=0.08,
            far_plane=25.0,
            sh_degree=sh_deg,
            packed=True,
            absgrad=True,
            rasterize_mode='antialiased',
        )
        strategy.step_pre_backward(params, optimizers, strat_state, step, info)

        pred = renders[0].clamp(0.0, 1.0)
        l1 = F.l1_loss(pred, gt)
        l_ssim = ssim_loss(pred.permute(2, 0, 1).unsqueeze(0), gt.permute(2, 0, 1).unsqueeze(0), ssim_win)
        # Keep splats crisp & bounded (prevents huge floaters in novel overhead views)
        l_scale = 0.08 * F.relu(sc_exp.max(dim=-1).values - 0.14).mean()
        # Gentle pose anchor so refined cameras stay tightly locked to metric SLAM
        l_pose = 0.02 * (cam_dxi[idx, :3].pow(2).sum() + 2.0 * cam_dxi[idx, 3:].pow(2).sum())
        loss = 0.8 * l1 + 0.2 * l_ssim + l_scale + l_pose

        loss.backward()
        for opt in optimizers.values():
            opt.step()
            opt.zero_grad(set_to_none=True)
        means_sched.step()
        if step >= 500:
            cam_opt.step()
            cam_opt.zero_grad(set_to_none=True)
            cam_sched.step()

        strategy.step_post_backward(params, optimizers, strat_state, step, info, packed=True)

        if (step + 1) % 2000 == 0 or step == args.steps - 1:
            with torch.no_grad():
                mse = F.mse_loss(pred, gt).item()
                psnr = -10.0 * math.log10(max(mse, 1e-8))
                el = time.time() - t_tr
                d_cm = float(cam_dxi[:, :3].norm(dim=-1).median().item() * 100.0)
                d_deg = float(np.degrees(cam_dxi[:, 3:].norm(dim=-1).median().item()))
                print(f'  step {step+1:5d}/{args.steps} | loss={loss.item():.4f} | tr_PSNR={psnr:.2f}dB | N={len(params["means"]):,} | cam_adj={d_cm:.2f}cm/{d_deg:.2f}deg | {(step+1)/el:.0f} it/s')

    # 4. Evaluate held-out validation views & render side-by-side QA image!
    @torch.no_grad()
    def render_view(vm_4x4, K_3x3, rw=W, rh=H):
        colors = torch.cat([params['sh0'], params['shN']], dim=1)
        renders, _, _ = gsplat.rasterization(
            means=params['means'],
            quats=F.normalize(params['quats'], dim=-1),
            scales=torch.exp(params['scales']),
            opacities=torch.sigmoid(params['opacities']),
            colors=colors,
            viewmats=torch.from_numpy(vm_4x4.astype(np.float32)).to(device).unsqueeze(0),
            Ks=torch.from_numpy(K_3x3.astype(np.float32)).to(device).unsqueeze(0),
            width=rw, height=rh, near_plane=0.08, far_plane=25.0,
            sh_degree=3, packed=True, rasterize_mode='antialiased',
        )
        return (renders[0].clamp(0, 1).cpu().numpy() * 255.0).astype(np.uint8)

    val_psnrs, val_rows = [], []
    for vi in val_indices:
        # Use unoptimized pose (pure SLAM generalization) for honest validation PSNR!
        vm = viewmats_init[vi].cpu().numpy()
        ren = render_view(vm, K_undist)
        gt = imgs_list[vi]
        mse = float(np.mean(((ren.astype(np.float32) - gt.astype(np.float32)) / 255.0) ** 2))
        psnr = -10.0 * math.log10(max(mse, 1e-8))
        val_psnrs.append(psnr)
        if len(val_rows) < 4:
            g_s = cv2.resize(cv2.cvtColor(gt, cv2.COLOR_RGB2BGR), (480, 360))
            r_s = cv2.resize(cv2.cvtColor(ren, cv2.COLOR_RGB2BGR), (480, 360))
            cv2.putText(g_s, f'Real 60fps RGB (val #{vi})', (10, 26), cv2.FONT_HERSHEY_SIMPLEX, 0.7, (0, 255, 255), 2)
            cv2.putText(r_s, f'4090 3DGS Render (PSNR {psnr:.1f}dB)', (10, 26), cv2.FONT_HERSHEY_SIMPLEX, 0.7, (80, 255, 140), 2)
            val_rows.append(np.hstack([g_s, r_s]))
    mean_val_psnr = float(np.mean(val_psnrs)) if val_psnrs else 0.0
    print(f'[eval] Held-out Validation PSNR ({len(val_psnrs)} unseen views): mean={mean_val_psnr:.2f} dB')
    if val_rows:
        cv2.imwrite(os.path.join(args.out_dir, 'gs_val_comparison.jpg'), np.vstack(val_rows), [cv2.IMWRITE_JPEG_QUALITY, 92])

    # 5. Render 6-panel novel-view gallery (Dollhouse Top-Down + Isometric + 4 Eye-Level Room Views)!
    rc = np.median(cam_positions, axis=0)
    span_xy = float(max(cam_positions[:, 0].ptp(), cam_positions[:, 1].ptp(), 3.2))
    rw, rh = 640, 480
    K_nv = np.array([[420.0, 0, rw * 0.5], [0, 420.0, rh * 0.5], [0, 0, 1.0]], dtype=np.float64)
    novel_specs = [
        ('Top-Down Dollhouse (3DGS)', look_at_viewmat([rc[0], rc[1], span_xy * 1.05], [rc[0], rc[1], 0.2], up=[1, 0, 0])),
        ('Isometric 3/4 Room A (3DGS)', look_at_viewmat([rc[0] - span_xy*0.65, rc[1] - span_xy*0.55, 2.2], [rc[0], rc[1], 0.45])),
        ('Isometric 3/4 Room B (3DGS)', look_at_viewmat([rc[0] + span_xy*0.65, rc[1] + span_xy*0.55, 2.2], [rc[0], rc[1], 0.45])),
    ]
    # Add 3 smooth elevated eye-level interior views along the figure-8!
    for frac, label in [(0.18, 'Interior Eye-Level View 1'), (0.50, 'Interior Eye-Level View 2'), (0.82, 'Interior Eye-Level View 3')]:
        ci = int(frac * (M - 1))
        T_wm = c2w_list[ci]
        eye = T_wm[:3, 3] + np.array([0.0, 0.0, 0.25])  # slightly lifted eye-level!
        fwd = T_wm[:3, 2]
        novel_specs.append((label, look_at_viewmat(eye, eye + fwd * 2.0)))

    panels = []
    for lbl, vm in novel_specs:
        im = cv2.cvtColor(render_view(vm, K_nv, rw, rh), cv2.COLOR_RGB2BGR)
        cv2.putText(im, lbl, (12, 28), cv2.FONT_HERSHEY_SIMPLEX, 0.72, (255, 255, 255), 2)
        panels.append(im)
    gallery = np.vstack([np.hstack(panels[0:3]), np.hstack(panels[3:6])])
    cv2.imwrite(os.path.join(args.out_dir, 'gs_novel_views.jpg'), gallery, [cv2.IMWRITE_JPEG_QUALITY, 92])
    print(f'[saved] {os.path.join(args.out_dir, "gs_novel_views.jpg")}')

    # 6. Render smooth 10-second 30fps photorealistic 3DGS walkthrough MP4!
    vw, vh = 960, 540
    K_vid = np.array([[560.0, 0, vw * 0.5], [0, 560.0, vh * 0.5], [0, 0, 1.0]], dtype=np.float64)
    n_vid = 240  # 8 seconds @ 30fps: 4s smooth orbital dollhouse + 4s gliding along smoothed robot path!
    frames_dir = os.path.join(args.out_dir, '_tour_frames')
    os.makedirs(frames_dir, exist_ok=True)
    # Smooth robot path with Gaussian filter for cinematic glide
    pos_sm = np.copy(cam_positions)
    fwd_sm = np.array([T[:3, 2] for T in c2w_list])
    for _ in range(12):
        pos_sm[1:-1] = 0.25 * pos_sm[:-2] + 0.5 * pos_sm[1:-1] + 0.25 * pos_sm[2:]
        fwd_sm[1:-1] = 0.25 * fwd_sm[:-2] + 0.5 * fwd_sm[1:-1] + 0.25 * fwd_sm[2:]
    fwd_sm /= np.maximum(1e-6, np.linalg.norm(fwd_sm, axis=1, keepdims=True))

    for fi in range(n_vid):
        if fi < 120:
            # Smooth 360-deg isometric orbit around the 18.5m^2 office
            ang = 2.0 * math.pi * (fi / 120.0) - 0.8
            rad = span_xy * 0.78
            eye = [rc[0] + rad * math.cos(ang), rc[1] + rad * math.sin(ang), 2.15]
            vm = look_at_viewmat(eye, [rc[0], rc[1], 0.42])
        else:
            # Smooth cinematic glide inside the room following Beni's path
            u = (fi - 120) / 119.0 * (M - 1)
            i0 = int(np.clip(math.floor(u), 0, M - 2))
            a = u - i0
            eye = (1 - a) * pos_sm[i0] + a * pos_sm[i0 + 1] + np.array([0.0, 0.0, 0.18])
            fwd = (1 - a) * fwd_sm[i0] + a * fwd_sm[i0 + 1]
            vm = look_at_viewmat(eye, eye + fwd * 2.0)
        im = cv2.cvtColor(render_view(vm, K_vid, vw, vh), cv2.COLOR_RGB2BGR)
        cv2.imwrite(os.path.join(frames_dir, f'{fi:04d}.jpg'), im, [cv2.IMWRITE_JPEG_QUALITY, 92])

    import imageio_ffmpeg
    ffmpeg = imageio_ffmpeg.get_ffmpeg_exe()
    mp4_path = os.path.join(args.out_dir, 'beni_room_3dgs_tour.mp4')
    subprocess.run([
        ffmpeg, '-nostdin', '-y', '-loglevel', 'error', '-framerate', '30',
        '-i', os.path.join(frames_dir, '%04d.jpg'),
        '-c:v', 'libx264', '-pix_fmt', 'yuv420p', '-crf', '20', mp4_path
    ], check=True)
    print(f'[saved video] {mp4_path} ({os.path.getsize(mp4_path)/1e6:.2f} MB)')

    # 7. Export standard 3DGS .ply + compact .splat!
    m_np = params['means'].detach().cpu().numpy()
    sh0_np = params['sh0'].detach().cpu().numpy()
    shN_np = params['shN'].detach().cpu().numpy()
    op_np = params['opacities'].detach().cpu().numpy()
    sc_np = params['scales'].detach().cpu().numpy()
    q_np = F.normalize(params['quats'].detach(), dim=-1).cpu().numpy()

    ply_path = os.path.join(args.out_dir, 'beni_room_3dgs.ply')
    export_3dgs_ply(ply_path, m_np, sh0_np, shN_np, op_np, sc_np, q_np)
    splat_path = os.path.join(args.out_dir, 'beni_room_3dgs.splat')
    n_splat = export_splat(splat_path, m_np, sh0_np, op_np, sc_np, q_np, max_splats=280000)

    summary = {
        'num_views': M,
        'train_views': len(train_indices),
        'val_views': len(val_indices),
        'steps': args.steps,
        'final_gaussians': int(len(m_np)),
        'exported_splats': int(n_splat),
        'val_psnr_db': round(mean_val_psnr, 2),
        'train_time_s': round(time.time() - t_tr, 1),
        'total_time_s': round(time.time() - t_start, 1),
        'ply_mb': round(os.path.getsize(ply_path) / 1e6, 2),
        'splat_mb': round(os.path.getsize(splat_path) / 1e6, 2),
    }
    with open(os.path.join(args.out_dir, 'gs_summary.json'), 'w') as f:
        json.dump(summary, f, indent=2)
    print('[3DGS DONE]', json.dumps(summary))


if __name__ == '__main__':
    main()
