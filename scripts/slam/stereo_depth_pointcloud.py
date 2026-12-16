#!/usr/bin/env python3
"""
Stereo rectification, metric depth map generation, and 3D PLY point cloud export
from calibrated Mondo Beni binocular frames.

Also exports rectified stereo pairs + intrinsics JSON ready for neural stereo matchers
(FoundationStereo / IGEV-Stereo / CREStereo).

Example:
  python scripts/slam/stereo_depth_pointcloud.py \
      --calib datasets/calib_run_euroc/stereo_calib.yaml \
      --dataset datasets/slam_run_euroc/mav0 \
      --out datasets/slam_run_euroc/depth_out \
      --step 10 --max-frames 30
"""

from __future__ import annotations

import argparse
import csv
import json
from pathlib import Path
import cv2
import numpy as np
import yaml


def load_paired_images(mav0_dir: Path) -> list[tuple[int, Path, Path]]:
    cam0_csv = mav0_dir / "cam0" / "data.csv"
    cam1_csv = mav0_dir / "cam1" / "data.csv"

    def read_map(p: Path) -> dict[int, Path]:
        m: dict[int, Path] = {}
        data_dir = p.parent / "data"
        with open(p, "r", encoding="utf-8") as f:
            for row in csv.reader(f):
                if not row or row[0].startswith("#"):
                    continue
                m[int(row[0])] = data_dir / row[1].strip()
        return m

    m0 = read_map(cam0_csv)
    m1 = read_map(cam1_csv)
    common = sorted(set(m0.keys()) & set(m1.keys()))
    return [(ts, m0[ts], m1[ts]) for ts in common if m0[ts].is_file() and m1[ts].is_file()]


def write_ply_xyzrgb(path: Path, points_xyz: np.ndarray, colors_bgr: np.ndarray) -> int:
    """Write a standard binary little-endian PLY point cloud (openable in MeshLab / CloudCompare / Open3D)."""
    n = int(points_xyz.shape[0])
    rgb = colors_bgr[:, ::-1].astype(np.uint8)
    xyz = points_xyz.astype(np.float32)

    dtype = np.dtype(
        [("x", "<f4"), ("y", "<f4"), ("z", "<f4"), ("red", "u1"), ("green", "u1"), ("blue", "u1")]
    )
    arr = np.empty(n, dtype=dtype)
    arr["x"] = xyz[:, 0]
    arr["y"] = xyz[:, 1]
    arr["z"] = xyz[:, 2]
    arr["red"] = rgb[:, 0]
    arr["green"] = rgb[:, 1]
    arr["blue"] = rgb[:, 2]

    header = (
        "ply\n"
        "format binary_little_endian 1.0\n"
        f"element vertex {n}\n"
        "property float x\n"
        "property float y\n"
        "property float z\n"
        "property uchar red\n"
        "property uchar green\n"
        "property uchar blue\n"
        "end_header\n"
    ).encode("ascii")
    with open(path, "wb") as f:
        f.write(header)
        arr.tofile(f)
    return n


def main() -> None:
    ap = argparse.ArgumentParser(description="Generate rectified stereo, depth maps, and 3D PLY point clouds")
    ap.add_argument("--calib", "-c", required=True, help="Path to stereo_calib.yaml")
    ap.add_argument("--dataset", "-d", required=True, help="Path to unpacked mav0 directory")
    ap.add_argument("--out", "-o", required=True, help="Output directory")
    ap.add_argument("--start", type=int, default=0, help="Start pair index")
    ap.add_argument("--step", type=int, default=5, help="Process every N-th pair")
    ap.add_argument("--max-frames", type=int, default=30, help="Maximum number of frames to process")
    ap.add_argument("--num-disparities", type=int, default=96, help="StereoSGBM numDisparities (multiple of 16)")
    ap.add_argument("--block-size", type=int, default=5, help="StereoSGBM blockSize (odd, 3..11)")
    ap.add_argument("--min-depth", type=float, default=0.15, help="Minimum valid depth in meters")
    ap.add_argument("--max-depth", type=float, default=5.0, help="Maximum valid depth in meters")
    ap.add_argument("--export-rectified", action="store_true", help="Also save rectified left/right PNGs for neural stereo")
    args = ap.parse_args()

    with open(args.calib, "r", encoding="utf-8") as f:
        cal = yaml.safe_load(f)

    w, h = int(cal["image_width"]), int(cal["image_height"])
    model = str(cal.get("model", "pinhole"))
    K_l = np.array(cal["K_left"], dtype=np.float64)
    D_l = np.array(cal["D_left"], dtype=np.float64)
    K_r = np.array(cal["K_right"], dtype=np.float64)
    D_r = np.array(cal["D_right"], dtype=np.float64)
    R1 = np.array(cal["R1"], dtype=np.float64)
    R2 = np.array(cal["R2"], dtype=np.float64)
    P1 = np.array(cal["P1"], dtype=np.float64)
    P2 = np.array(cal["P2"], dtype=np.float64)
    Q = np.array(cal["Q"], dtype=np.float64)
    baseline_m = float(cal["baseline_m"])
    fx_rect = float(P1[0, 0])

    if model == "fisheye":
        map1_l, map2_l = cv2.fisheye.initUndistortRectifyMap(K_l, D_l[:4], R1, P1, (w, h), cv2.CV_16SC2)
        map1_r, map2_r = cv2.fisheye.initUndistortRectifyMap(K_r, D_r[:4], R2, P2, (w, h), cv2.CV_16SC2)
    else:
        map1_l, map2_l = cv2.initUndistortRectifyMap(K_l, D_l, R1, P1, (w, h), cv2.CV_16SC2)
        map1_r, map2_r = cv2.initUndistortRectifyMap(K_r, D_r, R2, P2, (w, h), cv2.CV_16SC2)

    num_disp = max(16, (args.num_disparities // 16) * 16)
    blk = max(3, args.block_size | 1)
    sgbm = cv2.StereoSGBM_create(
        minDisparity=0,
        numDisparities=num_disp,
        blockSize=blk,
        P1=8 * 3 * blk * blk,
        P2=32 * 3 * blk * blk,
        disp12MaxDiff=1,
        uniquenessRatio=10,
        speckleWindowSize=80,
        speckleRange=2,
        preFilterCap=63,
        mode=cv2.STEREO_SGBM_MODE_SGBM_3WAY,
    )

    out_dir = Path(args.out).resolve()
    depth_mm_dir = out_dir / "depth_mm"
    depth_vis_dir = out_dir / "depth_vis"
    ply_dir = out_dir / "pointclouds"
    for d in [depth_mm_dir, depth_vis_dir, ply_dir]:
        d.mkdir(parents=True, exist_ok=True)

    if args.export_rectified:
        (out_dir / "rectified" / "left").mkdir(parents=True, exist_ok=True)
        (out_dir / "rectified" / "right").mkdir(parents=True, exist_ok=True)
        with open(out_dir / "rectified" / "intrinsics.json", "w", encoding="utf-8") as f:
            json.dump(
                {
                    "width": w,
                    "height": h,
                    "fx": float(P1[0, 0]),
                    "fy": float(P1[1, 1]),
                    "cx": float(P1[0, 2]),
                    "cy": float(P1[1, 2]),
                    "baseline_m": baseline_m,
                    "P1": P1.tolist(),
                    "P2": P2.tolist(),
                    "Q": Q.tolist(),
                },
                f,
                indent=2,
            )

    pairs = load_paired_images(Path(args.dataset).resolve())
    selected = pairs[args.start :: max(1, args.step)][: args.max_frames]
    if not selected:
        raise SystemExit("No stereo pairs matched selection range")

    print(
        f"[INFO] Processing {len(selected)} pairs (fx={fx_rect:.1f}px, B={baseline_m*1000:.2f}mm, "
        f"depth=[{args.min_depth}, {args.max_depth}]m) ..."
    )

    for idx, (ts, p_l, p_r) in enumerate(selected):
        img_l = cv2.imread(str(p_l), cv2.IMREAD_COLOR)
        img_r = cv2.imread(str(p_r), cv2.IMREAD_COLOR)
        if img_l is None or img_r is None:
            continue

        rect_l = cv2.remap(img_l, map1_l, map2_l, cv2.INTER_LINEAR)
        rect_r = cv2.remap(img_r, map1_r, map2_r, cv2.INTER_LINEAR)

        if args.export_rectified:
            cv2.imwrite(str(out_dir / "rectified" / "left" / f"{ts}.png"), rect_l)
            cv2.imwrite(str(out_dir / "rectified" / "right" / f"{ts}.png"), rect_r)

        gray_l = cv2.cvtColor(rect_l, cv2.COLOR_BGR2GRAY)
        gray_r = cv2.cvtColor(rect_r, cv2.COLOR_BGR2GRAY)

        disp = sgbm.compute(gray_l, gray_r).astype(np.float32) / 16.0
        disp_smooth = cv2.medianBlur(disp, 5)
        valid = disp_smooth > 1.0

        points_3d = cv2.reprojectImageTo3D(disp_smooth, Q)
        z_m = points_3d[:, :, 2]
        # Ensure positive depth convention regardless of Q sign
        if np.any(valid) and float(np.median(z_m[valid])) < 0:
            points_3d = -points_3d
            z_m = points_3d[:, :, 2]

        mask = valid & np.isfinite(z_m) & (z_m >= args.min_depth) & (z_m <= args.max_depth)

        # Save 16-bit metric depth PNG in millimeters (standard RGB-D / Open3D format)
        depth_mm = np.zeros((h, w), dtype=np.uint16)
        depth_mm[mask] = np.clip(np.round(z_m[mask] * 1000.0), 0, 65535).astype(np.uint16)
        cv2.imwrite(str(depth_mm_dir / f"{ts}.png"), depth_mm)

        # Save colorized depth preview side-by-side with rectified left image
        norm_depth = np.zeros((h, w), dtype=np.uint8)
        if np.any(mask):
            clipped = np.clip((z_m[mask] - args.min_depth) / max(1e-3, args.max_depth - args.min_depth), 0.0, 1.0)
            norm_depth[mask] = ((1.0 - clipped) * 255.0).astype(np.uint8)
        vis = cv2.applyColorMap(norm_depth, cv2.COLORMAP_TURBO)
        vis[~mask] = (20, 20, 20)
        cv2.imwrite(str(depth_vis_dir / f"{ts}.png"), np.hstack([rect_l, vis]))

        # Export 3D PLY point cloud
        pts = points_3d[mask]
        cols = rect_l[mask]
        n_pts = write_ply_xyzrgb(ply_dir / f"{ts}.ply", pts, cols)
        print(f"  [{idx + 1}/{len(selected)}] ts={ts} -> {n_pts} pts (valid={mask.mean() * 100:.1f}%)")

    print(f"\n[OK] Depth maps & PLY point clouds saved to: {out_dir}")


if __name__ == "__main__":
    main()
