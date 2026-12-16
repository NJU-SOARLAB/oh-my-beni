#!/usr/bin/env python3
"""
Stereo camera intrinsic & extrinsic calibration for Mondo Beni binocular camera (640x480 L/R).

Supports:
  - Target types: `aprilgrid` (DICT_APRILTAG_36h11, recommended!) or `checkerboard`
  - Lens models : `pinhole` (radtan: k1,k2,p1,p2,k3) or `fisheye` (Kannala-Brandt: k1,k2,k3,k4)

Outputs:
  - `stereo_calib.yaml` (full K/D/R/T/R1/R2/P1/P2/Q + baseline_m + Kalibr/ORB-SLAM3 summary)
  - `rectified_check.png` (side-by-side stereo rectified check image with horizontal epipolar lines)

Example:
  python scripts/slam/calibrate_stereo.py \
      --dataset datasets/calib_run_euroc/mav0 \
      --board aprilgrid --cols 6 --rows 6 --size-mm 24 --spacing 0.3 \
      --model pinhole --out datasets/calib_run_euroc/stereo_calib.yaml
"""

from __future__ import annotations

import argparse
import csv
from pathlib import Path
import cv2
import numpy as np
from scipy.optimize import least_squares
import yaml


def load_paired_images(mav0_dir: Path) -> list[tuple[int, Path, Path]]:
    cam0_csv = mav0_dir / "cam0" / "data.csv"
    cam1_csv = mav0_dir / "cam1" / "data.csv"
    if not cam0_csv.is_file() or not cam1_csv.is_file():
        raise FileNotFoundError(f"Expected cam0/data.csv and cam1/data.csv under {mav0_dir}")

    def read_map(p: Path) -> dict[int, Path]:
        m: dict[int, Path] = {}
        data_dir = p.parent / "data"
        with open(p, "r", encoding="utf-8") as f:
            for row in csv.reader(f):
                if not row or row[0].startswith("#"):
                    continue
                ts = int(row[0])
                m[ts] = data_dir / row[1].strip()
        return m

    m0 = read_map(cam0_csv)
    m1 = read_map(cam1_csv)
    common = sorted(set(m0.keys()) & set(m1.keys()))
    return [(ts, m0[ts], m1[ts]) for ts in common if m0[ts].is_file() and m1[ts].is_file()]


def aprilgrid_corner_3d(
    tag_id: int,
    cols: int,
    tag_size_m: float,
    tag_spacing: float,
    kalibr_layout: bool = False,
) -> np.ndarray:
    """Return 4 corner 3D points in meters matching OpenCV ArUco corner order (c0, c1, c2, c3)."""
    r = tag_id // cols
    c = tag_id % cols
    step = tag_size_m * (1.0 + tag_spacing)
    x0 = c * step
    y0 = r * step
    if kalibr_layout:
        # Official Kalibr AprilGrid (black_border=2): id=0 at bottom-left, +X right, +Y up,
        # OpenCV ArucoDetector returns c0=BR, c1=BL, c2=TL, c3=TR.
        return np.array(
            [
                [x0 + tag_size_m, y0, 0.0],
                [x0, y0, 0.0],
                [x0, y0 + tag_size_m, 0.0],
                [x0 + tag_size_m, y0 + tag_size_m, 0.0],
            ],
            dtype=np.float32,
        )
    return np.array(
        [
            [x0, y0, 0.0],
            [x0 + tag_size_m, y0, 0.0],
            [x0 + tag_size_m, y0 + tag_size_m, 0.0],
            [x0, y0 + tag_size_m, 0.0],
        ],
        dtype=np.float32,
    )


def detect_aprilgrid_pair(
    gray_l: np.ndarray,
    gray_r: np.ndarray,
    detector: cv2.aruco.ArucoDetector,
    cols: int,
    rows: int,
    tag_size_m: float,
    tag_spacing: float,
    min_tags: int,
    kalibr_layout: bool = False,
) -> tuple[np.ndarray, np.ndarray, np.ndarray] | None:
    corners_l, ids_l, _ = detector.detectMarkers(gray_l)
    corners_r, ids_r, _ = detector.detectMarkers(gray_r)
    if ids_l is None or ids_r is None:
        return None

    max_id = cols * rows - 1
    map_l = {int(i): c.reshape(4, 2) for i, c in zip(ids_l.flatten(), corners_l) if 0 <= int(i) <= max_id}
    map_r = {int(i): c.reshape(4, 2) for i, c in zip(ids_r.flatten(), corners_r) if 0 <= int(i) <= max_id}
    common_ids = sorted(set(map_l.keys()) & set(map_r.keys()))
    if len(common_ids) < min_tags:
        return None

    term = (cv2.TERM_CRITERIA_EPS + cv2.TERM_CRITERIA_MAX_ITER, 40, 0.001)
    obj_pts = []
    img_l = []
    img_r = []
    for tid in common_ids:
        cl = map_l[tid].astype(np.float32)
        cr = map_r[tid].astype(np.float32)
        if kalibr_layout:
            # Kalibr AprilGrid has black corner-touching gap squares forming true X-saddle junctions;
            # subpixel refinement locks tightly onto the saddle intersection.
            cl = cv2.cornerSubPix(gray_l, cl, (3, 3), (-1, -1), term)
            cr = cv2.cornerSubPix(gray_r, cr, (3, 3), (-1, -1), term)
        obj_pts.append(aprilgrid_corner_3d(tid, cols, tag_size_m, tag_spacing, kalibr_layout=kalibr_layout))
        img_l.append(cl)
        img_r.append(cr)

    obj_arr = np.vstack(obj_pts).astype(np.float32)
    l_arr = np.vstack(img_l).astype(np.float32)
    r_arr = np.vstack(img_r).astype(np.float32)

    # Reject frames containing any mis-decoded AprilTag ID via loose planar homography RANSAC
    Hl, mask_l = cv2.findHomography(obj_arr[:, :2], l_arr, cv2.RANSAC, 25.0)
    Hr, mask_r = cv2.findHomography(obj_arr[:, :2], r_arr, cv2.RANSAC, 25.0)
    if Hl is None or Hr is None or mask_l is None or mask_r is None:
        return None
    if min(float(mask_l.mean()), float(mask_r.mean())) < 0.85:
        return None

    return obj_arr, l_arr, r_arr


def detect_checkerboard_pair(
    gray_l: np.ndarray,
    gray_r: np.ndarray,
    cols: int,
    rows: int,
    square_size_m: float,
) -> tuple[np.ndarray, np.ndarray, np.ndarray] | None:
    pattern = (cols, rows)
    flags = cv2.CALIB_CB_NORMALIZE_IMAGE | cv2.CALIB_CB_EXHAUSTIVE | cv2.CALIB_CB_ACCURACY
    ok_l, corners_l = cv2.findChessboardCornersSB(gray_l, pattern, flags)
    if not ok_l:
        return None
    ok_r, corners_r = cv2.findChessboardCornersSB(gray_r, pattern, flags)
    if not ok_r:
        return None

    term = (cv2.TERM_CRITERIA_EPS + cv2.TERM_CRITERIA_MAX_ITER, 30, 0.001)
    corners_l = cv2.cornerSubPix(gray_l, corners_l, (5, 5), (-1, -1), term).reshape(-1, 2)
    corners_r = cv2.cornerSubPix(gray_r, corners_r, (5, 5), (-1, -1), term).reshape(-1, 2)

    objp = np.zeros((rows * cols, 3), dtype=np.float32)
    objp[:, :2] = np.mgrid[0:cols, 0:rows].T.reshape(-1, 2) * square_size_m
    return objp, corners_l, corners_r


def blur_score(gray: np.ndarray) -> float:
    return float(cv2.Laplacian(gray, cv2.CV_64F).var())


def main() -> None:
    ap = argparse.ArgumentParser(description="Calibrate Mondo Beni binocular stereo cameras")
    ap.add_argument("--dataset", "-d", required=True, help="Path to unpacked mav0 directory (containing cam0/ and cam1/)")
    ap.add_argument("--out", "-o", default=None, help="Output YAML path (default: <dataset>/../stereo_calib.yaml)")
    ap.add_argument("--board", choices=["aprilgrid", "kalibr_aprilgrid", "checkerboard"], default="kalibr_aprilgrid")
    ap.add_argument("--cols", type=int, default=6, help="AprilGrid tagCols or Checkerboard inner cols")
    ap.add_argument("--rows", type=int, default=6, help="AprilGrid tagRows or Checkerboard inner rows")
    ap.add_argument("--size-mm", type=float, default=55.0, help="AprilTag size or Checkerboard square size in mm")
    ap.add_argument("--spacing", type=float, default=0.3, help="AprilGrid tagSpacing ratio")
    ap.add_argument("--min-tags", type=int, default=10, help="Min common AprilTags per stereo pair")
    ap.add_argument("--model", choices=["pinhole", "fisheye"], default="fisheye", help="Camera distortion model")
    ap.add_argument("--stride", type=int, default=3, help="Scan every N-th stereo frame")
    ap.add_argument("--max-pairs", type=int, default=60, help="Max diverse sharp pairs used in optimization")
    ap.add_argument("--min-blur-var", type=float, default=25.0, help="Reject blurry frames below Laplacian variance")
    ap.add_argument("--min-motion-px", type=float, default=6.0, help="Min centroid movement (px) between kept pairs")
    args = ap.parse_args()

    mav0 = Path(args.dataset).resolve()
    out_yaml = Path(args.out).resolve() if args.out else (mav0.parent / "stereo_calib.yaml")
    out_yaml.parent.mkdir(parents=True, exist_ok=True)

    pairs = load_paired_images(mav0)
    if not pairs:
        raise SystemExit(f"No matched stereo image pairs found under {mav0}")
    print(f"[INFO] Found {len(pairs)} stereo pairs; scanning with stride={args.stride} ...")

    size_m = args.size_mm / 1000.0
    kalibr_layout = args.board == "kalibr_aprilgrid"
    detector = None
    if args.board in ("aprilgrid", "kalibr_aprilgrid"):
        aruco_dict = cv2.aruco.getPredefinedDictionary(cv2.aruco.DICT_APRILTAG_36h11)
        aruco_params = cv2.aruco.DetectorParameters()
        aruco_params.markerBorderBits = 2 if kalibr_layout else 1
        aruco_params.minMarkerPerimeterRate = 0.015
        aruco_params.cornerRefinementMethod = cv2.aruco.CORNER_REFINE_APRILTAG
        detector = cv2.aruco.ArucoDetector(aruco_dict, aruco_params)

    candidates: list[tuple[float, np.ndarray, np.ndarray, np.ndarray, np.ndarray, Path, Path]] = []
    img_size: tuple[int, int] | None = None
    last_centroid: np.ndarray | None = None

    for idx in range(0, len(pairs), max(1, args.stride)):
        _ts, p_l, p_r = pairs[idx]
        img_l = cv2.imread(str(p_l), cv2.IMREAD_GRAYSCALE)
        img_r = cv2.imread(str(p_r), cv2.IMREAD_GRAYSCALE)
        if img_l is None or img_r is None:
            continue
        if img_size is None:
            img_size = (img_l.shape[1], img_l.shape[0])

        sharp = min(blur_score(img_l), blur_score(img_r))
        if sharp < args.min_blur_var:
            continue

        if args.board in ("aprilgrid", "kalibr_aprilgrid"):
            assert detector is not None
            res = detect_aprilgrid_pair(
                img_l,
                img_r,
                detector,
                args.cols,
                args.rows,
                size_m,
                args.spacing,
                args.min_tags,
                kalibr_layout=kalibr_layout,
            )
        else:
            res = detect_checkerboard_pair(img_l, img_r, args.cols, args.rows, size_m)

        if res is None:
            continue
        obj_p, pts_l, pts_r = res
        centroid = pts_l.mean(axis=0)
        if last_centroid is not None and float(np.linalg.norm(centroid - last_centroid)) < args.min_motion_px:
            continue
        last_centroid = centroid
        candidates.append((sharp, obj_p, pts_l, pts_r, centroid, p_l, p_r))

    if len(candidates) < 8:
        raise SystemExit(
            f"Only found {len(candidates)} valid stereo calibration pairs (need >= 8). "
            "Check --board/--cols/--rows/--size-mm, lighting, or lower --min-blur-var / --stride."
        )

    # Evenly sample across time if more than max_pairs
    if len(candidates) > args.max_pairs:
        pick = np.linspace(0, len(candidates) - 1, args.max_pairs, dtype=int)
        selected = [candidates[i] for i in pick]
    else:
        selected = candidates

    assert img_size is not None
    w, h = img_size
    print(f"[INFO] Using {len(selected)} sharp stereo pairs ({w}x{h}) with lens model='{args.model}' ...")

    obj_list = [c[1] for c in selected]
    l_list = [c[2] for c in selected]
    r_list = [c[3] for c in selected]

    if args.model == "pinhole":
        rms_l, K_l, D_l, rvecs_l, tvecs_l = cv2.calibrateCamera(obj_list, l_list, img_size, None, None)
        rms_r, K_r, D_r, rvecs_r, tvecs_r = cv2.calibrateCamera(obj_list, r_list, img_size, None, None)

        # Reject high-reprojection-error outlier pairs before joint stereo optimization
        keep_idx = []
        for i in range(len(obj_list)):
            pl, _ = cv2.projectPoints(obj_list[i], rvecs_l[i], tvecs_l[i], K_l, D_l)
            pr, _ = cv2.projectPoints(obj_list[i], rvecs_r[i], tvecs_r[i], K_r, D_r)
            el = float(np.sqrt(np.mean(np.sum((pl.reshape(-1, 2) - l_list[i]) ** 2, axis=1))))
            er = float(np.sqrt(np.mean(np.sum((pr.reshape(-1, 2) - r_list[i]) ** 2, axis=1))))
            if max(el, er) < 2.5:
                keep_idx.append(i)
        if len(keep_idx) >= 8 and len(keep_idx) < len(obj_list):
            print(f"[INFO] Filtered pinhole outliers: kept {len(keep_idx)}/{len(obj_list)} pairs")
            obj_list = [obj_list[i] for i in keep_idx]
            l_list = [l_list[i] for i in keep_idx]
            r_list = [r_list[i] for i in keep_idx]
            selected = [selected[i] for i in keep_idx]
            rms_l, K_l, D_l, _, _ = cv2.calibrateCamera(obj_list, l_list, img_size, K_l, D_l, flags=cv2.CALIB_USE_INTRINSIC_GUESS)
            rms_r, K_r, D_r, _, _ = cv2.calibrateCamera(obj_list, r_list, img_size, K_r, D_r, flags=cv2.CALIB_USE_INTRINSIC_GUESS)

        criteria = (cv2.TERM_CRITERIA_EPS + cv2.TERM_CRITERIA_MAX_ITER, 100, 1e-6)
        rms_st, K_l, D_l, K_r, D_r, R, T, E, F = cv2.stereoCalibrate(
            obj_list,
            l_list,
            r_list,
            K_l,
            D_l,
            K_r,
            D_r,
            img_size,
            criteria=criteria,
            flags=cv2.CALIB_USE_INTRINSIC_GUESS,
        )
        R1, R2, P1, P2, Q, roi1, roi2 = cv2.stereoRectify(K_l, D_l, K_r, D_r, img_size, R, T, alpha=0)
        map1_l, map2_l = cv2.initUndistortRectifyMap(K_l, D_l, R1, P1, img_size, cv2.CV_16SC2)
        map1_r, map2_r = cv2.initUndistortRectifyMap(K_r, D_r, R2, P2, img_size, cv2.CV_16SC2)
    else:
        # Fisheye (Kannala-Brandt equidistant) expects (1, N, 3) & (1, N, 2) float64 arrays
        obj_fe = [o.reshape(1, -1, 3).astype(np.float64) for o in obj_list]
        l_fe = [p.reshape(1, -1, 2).astype(np.float64) for p in l_list]
        r_fe = [p.reshape(1, -1, 2).astype(np.float64) for p in r_list]
        fe_flags = (
            cv2.fisheye.CALIB_RECOMPUTE_EXTRINSIC
            | cv2.fisheye.CALIB_FIX_SKEW
            | cv2.fisheye.CALIB_USE_INTRINSIC_GUESS
        )
        criteria = (cv2.TERM_CRITERIA_EPS + cv2.TERM_CRITERIA_MAX_ITER, 100, 1e-6)
        f_init = 0.45 * float(w)
        K_init = np.array([[f_init, 0.0, w * 0.5], [0.0, f_init, h * 0.5], [0.0, 0.0, 1.0]], dtype=np.float64)
        K_l, D_l = K_init.copy(), np.zeros((4, 1), dtype=np.float64)
        K_r, D_r = K_init.copy(), np.zeros((4, 1), dtype=np.float64)
        rms_l, K_l, D_l, rvecs_l, tvecs_l = cv2.fisheye.calibrate(
            obj_fe, l_fe, img_size, K_l, D_l, flags=fe_flags, criteria=criteria
        )
        rms_r, K_r, D_r, rvecs_r, tvecs_r = cv2.fisheye.calibrate(
            obj_fe, r_fe, img_size, K_r, D_r, flags=fe_flags, criteria=criteria
        )
        print(f"[INFO] Fisheye mono pass 1: RMS_L={rms_l:.4f}px, RMS_R={rms_r:.4f}px")

        # Per-view reprojection & relative-extrinsic consistency filtering
        rel_ts = []
        rel_rvecs = []
        view_errs = []
        for i in range(len(obj_fe)):
            pl, _ = cv2.fisheye.projectPoints(obj_fe[i], rvecs_l[i], tvecs_l[i], K_l, D_l)
            pr, _ = cv2.fisheye.projectPoints(obj_fe[i], rvecs_r[i], tvecs_r[i], K_r, D_r)
            el = float(np.sqrt(np.mean(np.sum((pl.reshape(-1, 2) - l_fe[i].reshape(-1, 2)) ** 2, axis=1))))
            er = float(np.sqrt(np.mean(np.sum((pr.reshape(-1, 2) - r_fe[i].reshape(-1, 2)) ** 2, axis=1))))
            view_errs.append(max(el, er))
            Rl, _ = cv2.Rodrigues(rvecs_l[i])
            Rr, _ = cv2.Rodrigues(rvecs_r[i])
            R_rel = Rr @ Rl.T
            t_rel = tvecs_r[i].reshape(3) - R_rel @ tvecs_l[i].reshape(3)
            rv_rel, _ = cv2.Rodrigues(R_rel)
            rel_ts.append(t_rel)
            rel_rvecs.append(rv_rel.reshape(3))

        rel_ts_arr = np.array(rel_ts)
        rel_rv_arr = np.array(rel_rvecs)
        t_med = np.median(rel_ts_arr, axis=0)
        rv_med = np.median(rel_rv_arr, axis=0)
        keep_idx = [
            i
            for i in range(len(obj_fe))
            if view_errs[i] < 1.0
            and float(np.linalg.norm(rel_ts_arr[i] - t_med)) < 0.010
            and float(np.linalg.norm(rel_rv_arr[i] - rv_med)) < 0.03
        ]
        if len(keep_idx) < 8:
            order = np.argsort(
                [
                    view_errs[i]
                    + 50.0 * float(np.linalg.norm(rel_ts_arr[i] - t_med))
                    + 20.0 * float(np.linalg.norm(rel_rv_arr[i] - rv_med))
                    for i in range(len(obj_fe))
                ]
            )
            keep_idx = sorted(order[: max(12, len(obj_fe) // 2)].tolist())
        print(
            f"[INFO] Fisheye stereo inliers: {len(keep_idx)}/{len(obj_fe)} "
            f"(median T={(t_med * 1000).round(2).tolist()} mm, |T|={np.linalg.norm(t_med)*1000:.2f} mm)"
        )
        obj_fe = [obj_fe[i] for i in keep_idx]
        l_fe = [l_fe[i] for i in keep_idx]
        r_fe = [r_fe[i] for i in keep_idx]
        selected = [selected[i] for i in keep_idx]

        # Re-refine mono intrinsics on clean inliers
        rms_l, K_l, D_l, rvecs_l, tvecs_l = cv2.fisheye.calibrate(
            obj_fe, l_fe, img_size, K_l, D_l, flags=fe_flags, criteria=criteria
        )
        rms_r, K_r, D_r, rvecs_r, tvecs_r = cv2.fisheye.calibrate(
            obj_fe, r_fe, img_size, K_r, D_r, flags=fe_flags, criteria=criteria
        )

        # Recompute clean initial relative extrinsics (rv_init, t_init) from refined mono poses
        rel_ts2, rel_rvs2 = [], []
        for i in range(len(obj_fe)):
            Rl, _ = cv2.Rodrigues(rvecs_l[i])
            Rr, _ = cv2.Rodrigues(rvecs_r[i])
            R_rel = Rr @ Rl.T
            t_rel = tvecs_r[i].reshape(3) - R_rel @ tvecs_l[i].reshape(3)
            rv_rel, _ = cv2.Rodrigues(R_rel)
            rel_ts2.append(t_rel)
            rel_rvs2.append(rv_rel.reshape(3))
        rv_init = np.median(np.array(rel_rvs2), axis=0)
        t_init = np.median(np.array(rel_ts2), axis=0)

        # Exact joint stereo Kannala-Brandt bundle adjustment (handles variable AprilTag counts per view!)
        # Optimizes stereo (rv_rl, t_rl) + per-view left poses (rvec_i, tvec_i) with fixed refined intrinsics,
        # then jointly refines intrinsics (K_l, D_l, K_r, D_r) + (rv_rl, t_rl) + poses.
        n_views = len(obj_fe)

        def pack_params(kl, dl, kr, dr, rv_rl, t_rl, rvs, tvs):
            parts = [
                np.array([kl[0, 0], kl[1, 1], kl[0, 2], kl[1, 2]]),
                dl.reshape(4),
                np.array([kr[0, 0], kr[1, 1], kr[0, 2], kr[1, 2]]),
                dr.reshape(4),
                rv_rl.reshape(3),
                t_rl.reshape(3),
            ]
            for rv, tv in zip(rvs, tvs):
                parts.append(rv.reshape(3))
                parts.append(tv.reshape(3))
            return np.concatenate(parts)

        def unpack_params(vec):
            kl = np.array([[vec[0], 0.0, vec[2]], [0.0, vec[1], vec[3]], [0.0, 0.0, 1.0]])
            dl = vec[4:8].reshape(4, 1)
            kr = np.array([[vec[8], 0.0, vec[10]], [0.0, vec[9], vec[11]], [0.0, 0.0, 1.0]])
            dr = vec[12:16].reshape(4, 1)
            rv_rl = vec[16:19]
            t_rl = vec[19:22]
            poses = vec[22:].reshape(n_views, 6)
            return kl, dl, kr, dr, rv_rl, t_rl, poses

        def stereo_residuals(vec):
            kl, dl, kr, dr, rv_rl, t_rl, poses = unpack_params(vec)
            R_rl, _ = cv2.Rodrigues(rv_rl)
            res = []
            for i in range(n_views):
                rv_l = poses[i, :3]
                tv_l = poses[i, 3:6]
                pl, _ = cv2.fisheye.projectPoints(obj_fe[i], rv_l, tv_l, kl, dl)
                Rl, _ = cv2.Rodrigues(rv_l)
                Rr = R_rl @ Rl
                rv_r, _ = cv2.Rodrigues(Rr)
                tv_r = R_rl @ tv_l + t_rl
                pr, _ = cv2.fisheye.projectPoints(obj_fe[i], rv_r, tv_r, kr, dr)
                res.append((pl.reshape(-1, 2) - l_fe[i].reshape(-1, 2)).ravel())
                res.append((pr.reshape(-1, 2) - r_fe[i].reshape(-1, 2)).ravel())
            return np.concatenate(res)

        x0 = pack_params(K_l, D_l, K_r, D_r, rv_init, t_init, rvecs_l, tvecs_l)
        opt = least_squares(stereo_residuals, x0, method="trf", loss="soft_l1", f_scale=1.0, max_nfev=60)
        K_l, D_l, K_r, D_r, rv_rl_opt, t_rl_opt, _ = unpack_params(opt.x)
        R, _ = cv2.Rodrigues(rv_rl_opt)
        T = t_rl_opt.reshape(3, 1)
        final_res = stereo_residuals(opt.x).reshape(-1, 2)
        rms_st = float(np.sqrt(np.mean(np.sum(final_res ** 2, axis=1))))

        E, F = np.zeros((3, 3)), np.zeros((3, 3))
        R1, R2, P1, P2, Q = cv2.fisheye.stereoRectify(
            K_l,
            D_l,
            K_r,
            D_r,
            img_size,
            R,
            T,
            flags=cv2.CALIB_ZERO_DISPARITY,
            balance=0.0,
            fov_scale=0.85,
        )
        roi1, roi2 = (0, 0, w, h), (0, 0, w, h)
        map1_l, map2_l = cv2.fisheye.initUndistortRectifyMap(K_l, D_l, R1, P1, img_size, cv2.CV_16SC2)
        map1_r, map2_r = cv2.fisheye.initUndistortRectifyMap(K_r, D_r, R2, P2, img_size, cv2.CV_16SC2)

        # Measure true rectified vertical epipolar error |y_L - y_R| across all inlier corners
        epi_diffs = []
        for i in range(n_views):
            ul = cv2.fisheye.undistortPoints(l_fe[i], K_l, D_l, R=R1, P=P1).reshape(-1, 2)
            ur = cv2.fisheye.undistortPoints(r_fe[i], K_r, D_r, R=R2, P=P2).reshape(-1, 2)
            epi_diffs.append(np.abs(ul[:, 1] - ur[:, 1]))
        epi_all = np.concatenate(epi_diffs)
        print(
            f"[INFO] Rectified epipolar |dy|: median={np.median(epi_all):.3f} px, "
            f"mean={np.mean(epi_all):.3f} px, p95={np.percentile(epi_all, 95):.3f} px"
        )

    baseline_m = float(np.linalg.norm(T))
    # Build T_c1_c0 (4x4 transform from cam0 left -> cam1 right)
    T_10 = np.eye(4, dtype=np.float64)
    T_10[:3, :3] = R
    T_10[:3, 3] = T.reshape(3)

    calib_doc = {
        "model": args.model,
        "image_width": w,
        "image_height": h,
        "pairs_used": len(selected),
        "rms_left_px": round(float(rms_l), 4),
        "rms_right_px": round(float(rms_r), 4),
        "rms_stereo_px": round(float(rms_st), 4),
        "baseline_m": round(baseline_m, 6),
        "K_left": K_l.tolist(),
        "D_left": D_l.flatten().tolist(),
        "K_right": K_r.tolist(),
        "D_right": D_r.flatten().tolist(),
        "R": R.tolist(),
        "T": T.flatten().tolist(),
        "R1": R1.tolist(),
        "R2": R2.tolist(),
        "P1": P1.tolist(),
        "P2": P2.tolist(),
        "Q": Q.tolist(),
        "roi_left": list(roi1),
        "roi_right": list(roi2),
        "kalibr_camchain_hint": {
            "cam0": {
                "camera_model": "pinhole",
                "distortion_model": "equidistant" if args.model == "fisheye" else "radtan",
                "intrinsics": [float(K_l[0, 0]), float(K_l[1, 1]), float(K_l[0, 2]), float(K_l[1, 2])],
                "distortion_coeffs": [float(x) for x in D_l.flatten()[:4]],
                "resolution": [w, h],
            },
            "cam1": {
                "camera_model": "pinhole",
                "distortion_model": "equidistant" if args.model == "fisheye" else "radtan",
                "intrinsics": [float(K_r[0, 0]), float(K_r[1, 1]), float(K_r[0, 2]), float(K_r[1, 2])],
                "distortion_coeffs": [float(x) for x in D_r.flatten()[:4]],
                "resolution": [w, h],
                "T_cn_cnm1": T_10.tolist(),
            },
        },
    }

    with open(out_yaml, "w", encoding="utf-8") as f:
        yaml.safe_dump(calib_doc, f, sort_keys=False)

    # Save visual epipolar rectification check on the sharpest selected pair
    best = max(selected, key=lambda c: c[0])
    vis_l = cv2.imread(str(best[5]))
    vis_r = cv2.imread(str(best[6]))
    rect_l = cv2.remap(vis_l, map1_l, map2_l, cv2.INTER_LINEAR)
    rect_r = cv2.remap(vis_r, map1_r, map2_r, cv2.INTER_LINEAR)
    combo = np.hstack([rect_l, rect_r])
    for y in range(24, combo.shape[0], 32):
        cv2.line(combo, (0, y), (combo.shape[1] - 1, y), (0, 220, 0), 1)
    check_path = out_yaml.with_name("rectified_check.png")
    cv2.imwrite(str(check_path), combo)

    print("\n=== Stereo Calibration Results ===")
    print(f"  Model          : {args.model}")
    print(f"  Pairs used     : {len(selected)}")
    print(f"  RMS Left / Right / Stereo : {rms_l:.4f} / {rms_r:.4f} / {rms_st:.4f} px")
    print(f"  Baseline       : {baseline_m * 1000.0:.2f} mm ({baseline_m:.6f} m)")
    print(f"  fx_L, fy_L     : {K_l[0,0]:.2f}, {K_l[1,1]:.2f} | cx_L, cy_L: {K_l[0,2]:.2f}, {K_l[1,2]:.2f}")
    print(f"  Saved YAML     : {out_yaml}")
    print(f"  Epipolar check : {check_path}")


if __name__ == "__main__":
    main()
