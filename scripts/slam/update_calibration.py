#!/usr/bin/env python3
"""Joint Main RGB + Stereo Board Calibration & One-Click Update Tool for OhMyBeni.

Reads a raw OhMyBeni calibration capture directly (containing `main.h265`,
`main_index.jsonl`, `stereo.h265`, `stereo_index.jsonl`, and optional `sensors.jsonl`),
calibrates Beni's main RGB camera intrinsics & distortion (objectively comparing both
`pinhole` radtan and `fisheye` Kannala-Brandt models), solves sub-pixel 6-DoF rigid
extrinsics `T_main_cam0rect` + time offset `dt_rgb_offset_s` from co-observed board
poses, generates visual check images, and optionally applies the new calibration
across OhMyBeni (repo reference + Windows portable dist + optional AGX gateway).

Examples:
  # 1) Inspect & calibrate from the latest calibration capture (dry-run preview):
  python scripts/slam/update_calibration.py --auto-latest

  # 2) Calibrate from a specific capture and apply locally + sync to AGX:
  python scripts/slam/update_calibration.py ^
      --capture dist-windows/OhMyBeni/captures/slam-20261210-190000-calibration ^
      --apply --agx-host <user>@<agx-ip>

  # 3) Use a standard checkerboard instead of the default 6x6 24mm AprilGrid:
  python scripts/slam/update_calibration.py --auto-latest ^
      --board checkerboard --cols 9 --rows 6 --size-mm 25 --apply
"""

from __future__ import annotations

import argparse
from datetime import datetime
import json
import math
from pathlib import Path
import shutil
import subprocess
import sys
from typing import Any

import cv2
import numpy as np
from scipy.optimize import least_squares
from scipy.spatial.transform import Rotation
import yaml


REPO_ROOT = Path(__file__).resolve().parents[2]
REF_DIR = REPO_ROOT / "data" / "calibration_reference"


def load_jsonl(path: Path) -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    with path.open("r", encoding="utf-8") as f:
        for line in f:
            line = line.strip()
            if line:
                rows.append(json.loads(line))
    return rows


def unwrap_rtp_32(rtp_arr: list[int]) -> np.ndarray:
    rtp = np.asarray(rtp_arr, dtype=np.int64)
    if len(rtp) == 0:
        return rtp
    diffs = np.diff(rtp)
    diffs = (diffs + (1 << 31)) % (1 << 32) - (1 << 31)
    out = np.empty_like(rtp, dtype=np.int64)
    out[0] = 0
    out[1:] = np.cumsum(diffs)
    return out


def build_time_mapping(
    stereo_idx: list[dict[str, Any]],
    main_idx: list[dict[str, Any]],
) -> tuple[np.ndarray, np.ndarray]:
    st_mono = np.array(
        [
            int((r.get("sei") or {}).get("left_mono_ns") or (int(r["recv_unix_ms"]) * 1_000_000))
            for r in stereo_idx
        ],
        dtype=np.int64,
    )
    st_recv_ms = np.array([float(r["recv_unix_ms"]) for r in stereo_idx], dtype=np.float64)
    m_recv_ms = np.array([float(r["recv_unix_ms"]) for r in main_idx], dtype=np.float64)
    m_rtp = unwrap_rtp_32([int(r["rtp_ts"]) for r in main_idx])

    st_mono_ms = (st_mono - st_mono[0]) * 1e-6
    m_rtp_s = m_rtp / 90000.0
    st_anchor = float(np.percentile(st_recv_ms - st_mono_ms, 10))
    m_anchor = float(np.percentile(m_recv_ms - m_rtp_s * 1000.0, 10))
    m_t0_rel_s = (m_anchor - st_anchor) * 1e-3
    m_mono_ns = st_mono[0] + np.round((m_t0_rel_s + m_rtp_s) * 1e9).astype(np.int64)
    print(f"[time] initial main[0] - stereo[0] = {m_t0_rel_s * 1000.0:+.1f} ms")
    return st_mono, m_mono_ns


def load_gimbal_and_imu_filters(
    sensors_path: Path,
) -> tuple[np.ndarray, np.ndarray, np.ndarray, np.ndarray, np.ndarray, np.ndarray]:
    """Extract (joint_ts_ns, gimbal_yaw_rad, imu_ts_ns, gyro_norm_rad_s, gimb_imu_ts_ns, gimb_roll_rad)."""
    if not sensors_path.is_file():
        empty_i = np.empty(0, dtype=np.int64)
        empty_f = np.empty(0, dtype=np.float64)
        return empty_i, empty_f, empty_i, empty_f, empty_i, empty_f
    jt, jy = [], []
    it, iw = [], []
    gt, gr = [], []
    with sensors_path.open("r", encoding="utf-8", errors="ignore") as f:
        for line in f:
            if "sdk_sensor_batch" not in line:
                continue
            try:
                rec = json.loads(line)
            except Exception:
                continue
            data = rec.get("data") or {}
            for s in data.get("body_imu") or []:
                ts = s.get("sample_ts_ns")
                g = s.get("gyro")
                if ts is not None and isinstance(g, list) and len(g) == 3:
                    it.append(int(ts))
                    iw.append(float(math.sqrt(g[0] ** 2 + g[1] ** 2 + g[2] ** 2)))
            for s in data.get("gimbal_imu") or []:
                ts = s.get("sample_ts_ns")
                eul = s.get("euler")
                if ts is not None and isinstance(eul, list) and len(eul) >= 1:
                    gt.append(int(ts))
                    gr.append(float(eul[0]))
            for s in data.get("joints") or []:
                ts = s.get("sample_ts_ns")
                if ts is None:
                    continue
                pos = s.get("position") or s.get("pos") or s.get("positions")
                if isinstance(pos, list) and len(pos) >= 7:
                    # localization.rs: position = [L1, L2, LW, R1, R2, RW, GIMY] rad
                    jt.append(int(ts))
                    jy.append(float(pos[6]))
                elif isinstance(pos, dict) and "GIMY" in pos:
                    jt.append(int(ts))
                    jy.append(float(pos["GIMY"]))
                elif isinstance(s.get("pos_GIMY_rad"), (int, float)):
                    jt.append(int(ts))
                    jy.append(float(s["pos_GIMY_rad"]))
    return (
        np.asarray(jt, dtype=np.int64),
        np.asarray(jy, dtype=np.float64),
        np.asarray(it, dtype=np.int64),
        np.asarray(iw, dtype=np.float64),
        np.asarray(gt, dtype=np.int64),
        np.asarray(gr, dtype=np.float64),
    )


def aprilgrid_corner_3d(
    tag_id: int,
    cols: int,
    tag_size_m: float,
    tag_spacing: float,
    kalibr_layout: bool = False,
) -> np.ndarray:
    r = tag_id // cols
    c = tag_id % cols
    step = tag_size_m * (1.0 + tag_spacing)
    x0 = c * step
    y0 = r * step
    if kalibr_layout:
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


class BoardDetector:
    def __init__(
        self,
        board: str,
        cols: int,
        rows: int,
        size_mm: float,
        spacing: float,
        min_tags: int = 8,
    ) -> None:
        self.board = board
        self.cols = cols
        self.rows = rows
        self.size_m = size_mm / 1000.0
        self.spacing = spacing
        self.min_tags = min_tags
        self.kalibr_layout = board == "kalibr_aprilgrid"
        if board in ("aprilgrid", "kalibr_aprilgrid"):
            aruco_dict = cv2.aruco.getPredefinedDictionary(cv2.aruco.DICT_APRILTAG_36h11)
            params = cv2.aruco.DetectorParameters()
            params.markerBorderBits = 2 if self.kalibr_layout else 1
            params.minMarkerPerimeterRate = 0.015
            params.cornerRefinementMethod = cv2.aruco.CORNER_REFINE_APRILTAG
            self.detector = cv2.aruco.ArucoDetector(aruco_dict, params)
        else:
            self.detector = None
            objp = np.zeros((rows * cols, 3), dtype=np.float32)
            objp[:, :2] = np.mgrid[0:cols, 0:rows].T.reshape(-1, 2) * self.size_m
            self.cb_objp = objp

    def detect_single(self, gray: np.ndarray) -> tuple[np.ndarray, np.ndarray, list[int]] | None:
        """Returns (obj_pts [N,3], img_pts [N,2], key_ids) or None."""
        if self.board == "checkerboard":
            flags = cv2.CALIB_CB_NORMALIZE_IMAGE | cv2.CALIB_CB_EXHAUSTIVE | cv2.CALIB_CB_ACCURACY
            ok, corners = cv2.findChessboardCornersSB(gray, (self.cols, self.rows), flags)
            if not ok or corners is None:
                return None
            term = (cv2.TERM_CRITERIA_EPS + cv2.TERM_CRITERIA_MAX_ITER, 30, 0.001)
            corners = cv2.cornerSubPix(gray, corners, (5, 5), (-1, -1), term).reshape(-1, 2)
            return self.cb_objp.copy(), corners.astype(np.float32), list(range(len(corners)))

        corners_list, ids, _ = self.detector.detectMarkers(gray)
        if ids is None:
            return None
        max_id = self.cols * self.rows - 1
        tag_map = {int(i): c.reshape(4, 2) for i, c in zip(ids.flatten(), corners_list) if 0 <= int(i) <= max_id}
        tids = sorted(tag_map.keys())
        if len(tids) < self.min_tags:
            return None
        term = (cv2.TERM_CRITERIA_EPS + cv2.TERM_CRITERIA_MAX_ITER, 40, 0.001)
        obj_pts, img_pts, corner_keys = [], [], []
        for tid in tids:
            c2 = tag_map[tid].astype(np.float32)
            if self.kalibr_layout:
                c2 = cv2.cornerSubPix(gray, c2, (3, 3), (-1, -1), term)
            obj_pts.append(aprilgrid_corner_3d(tid, self.cols, self.size_m, self.spacing, self.kalibr_layout))
            img_pts.append(c2)
            for k in range(4):
                corner_keys.append(tid * 4 + k)
        obj_arr = np.vstack(obj_pts).astype(np.float32)
        img_arr = np.vstack(img_pts).astype(np.float32)
        # Reject any mis-decoded AprilTag ID via loose planar homography RANSAC
        H, mask = cv2.findHomography(obj_arr[:, :2], img_arr, cv2.RANSAC, 28.0)
        if H is None or mask is None or float(mask.mean()) < 0.85:
            return None
        return obj_arr, img_arr, corner_keys


def blur_score(gray: np.ndarray) -> float:
    return float(cv2.Laplacian(gray, cv2.CV_64F).var())


def select_diverse_frames(
    candidates: list[dict[str, Any]],
    img_w: int,
    img_h: int,
    max_frames: int = 55,
    min_motion_px: float = 14.0,
) -> list[dict[str, Any]]:
    """Select sharp, spatially diverse frames prioritizing 3x3 grid corner/edge coverage."""
    if len(candidates) <= max_frames:
        return candidates

    # Compute board centroid & grid cell (0..8) for each candidate
    for c in candidates:
        pts = c["img_pts"]
        cx = float(pts[:, 0].mean())
        cy = float(pts[:, 1].mean())
        gx = min(2, max(0, int(cx * 3.0 / img_w)))
        gy = min(2, max(0, int(cy * 3.0 / img_h)))
        c["centroid"] = np.array([cx, cy], dtype=np.float64)
        c["cell"] = gy * 3 + gx
        # Bonus for edge/corner proximity to constrain radial distortion strongly
        edge_dist = max(abs(cx / img_w - 0.5), abs(cy / img_h - 0.5))
        c["score"] = float(len(pts)) * (1.0 + 1.2 * edge_dist) * min(3.0, math.sqrt(max(1.0, c["blur"]) / 50.0))

    # First pass: round-robin pick best distinct frames from each of the 9 spatial cells
    by_cell: dict[int, list[dict[str, Any]]] = {i: [] for i in range(9)}
    for c in sorted(candidates, key=lambda x: -x["score"]):
        by_cell[c["cell"]].append(c)

    selected: list[dict[str, Any]] = []
    # Prioritize outer 8 cells first, then center
    cell_order = [0, 2, 6, 8, 1, 3, 5, 7, 4]
    while len(selected) < max_frames:
        added_any = False
        for cell in cell_order:
            bucket = by_cell[cell]
            while bucket:
                cand = bucket.pop(0)
                if all(np.linalg.norm(cand["centroid"] - s["centroid"]) >= min_motion_px or abs(cand["idx"] - s["idx"]) >= 25 for s in selected):
                    selected.append(cand)
                    added_any = True
                    break
            if len(selected) >= max_frames:
                break
        if not added_any:
            break
    return sorted(selected, key=lambda x: x["idx"])


def print_coverage_grid(selected: list[dict[str, Any]], img_w: int, img_h: int) -> None:
    counts = np.zeros((3, 3), dtype=int)
    for s in selected:
        pts = s["img_pts"]
        for u, v in pts:
            gx = min(2, max(0, int(u * 3.0 / img_w)))
            gy = min(2, max(0, int(v * 3.0 / img_h)))
            counts[gy, gx] += 1
    print("[coverage] Detected board corners across 3x3 image regions (top -> bottom):")
    for r in range(3):
        print(f"    row {r}: {counts[r, 0]:5d} | {counts[r, 1]:5d} | {counts[r, 2]:5d}")
    min_corner = int(min(counts[0, 0], counts[0, 2], counts[2, 0], counts[2, 2]))
    if min_corner < 20:
        print(
            "[WARN] One or more image corners have <20 detected corners. "
            "Edge distortion may be under-constrained; tilt/move the board closer to all 4 corners!"
        )


def calibrate_main_pinhole(
    selected: list[dict[str, Any]], img_size: tuple[int, int]
) -> dict[str, Any]:
    objs = [s["obj_pts"].astype(np.float32) for s in selected]
    imgs = [s["img_pts"].astype(np.float32) for s in selected]
    rms, K, D, rvecs, tvecs = cv2.calibrateCamera(objs, imgs, img_size, None, None)

    # One-pass outlier frame prune (> 2.2x median frame error and > 1.2 px)
    per_err = []
    for o, im, rv, tv in zip(objs, imgs, rvecs, tvecs):
        proj, _ = cv2.projectPoints(o, rv, tv, K, D)
        err = np.linalg.norm(proj.reshape(-1, 2) - im, axis=1)
        per_err.append(float(np.sqrt(np.mean(err ** 2))))
    med_e = float(np.median(per_err))
    keep = [i for i, e in enumerate(per_err) if e <= max(1.2, 2.2 * med_e)]
    if 10 <= len(keep) < len(objs):
        objs = [objs[i] for i in keep]
        imgs = [imgs[i] for i in keep]
        rms, K, D, rvecs, tvecs = cv2.calibrateCamera(objs, imgs, img_size, None, None)

    all_errs = []
    for o, im, rv, tv in zip(objs, imgs, rvecs, tvecs):
        proj, _ = cv2.projectPoints(o, rv, tv, K, D)
        all_errs.append(np.linalg.norm(proj.reshape(-1, 2) - im, axis=1))
    errs = np.concatenate(all_errs)
    return {
        "model": "pinhole",
        "K": K,
        "D": D.reshape(-1)[:5],
        "rms_px": float(np.sqrt(np.mean(errs ** 2))),
        "median_px": float(np.median(errs)),
        "p95_px": float(np.percentile(errs, 95)),
        "frames_used": len(objs),
    }


def calibrate_main_fisheye(
    selected: list[dict[str, Any]], img_size: tuple[int, int]
) -> dict[str, Any] | None:
    objs = [s["obj_pts"].astype(np.float64).reshape(-1, 1, 3) for s in selected]
    imgs = [s["img_pts"].astype(np.float64).reshape(-1, 1, 2) for s in selected]
    flags = cv2.fisheye.CALIB_RECOMPUTE_EXTRINSIC | cv2.fisheye.CALIB_CHECK_COND | cv2.fisheye.CALIB_FIX_SKEW
    term = (cv2.TERM_CRITERIA_EPS + cv2.TERM_CRITERIA_MAX_ITER, 100, 1e-6)

    def _fit(o_list, i_list):
        K = np.zeros((3, 3), dtype=np.float64)
        D = np.zeros((4, 1), dtype=np.float64)
        rms, K, D, rvecs, tvecs = cv2.fisheye.calibrate(o_list, i_list, img_size, K, D, None, None, flags, term)
        return rms, K, D, rvecs, tvecs

    try:
        rms, K, D, rvecs, tvecs = _fit(objs, imgs)
    except cv2.error:
        # Retry without CALIB_CHECK_COND in case of one ill-conditioned view, then prune outliers
        flags_soft = cv2.fisheye.CALIB_RECOMPUTE_EXTRINSIC | cv2.fisheye.CALIB_FIX_SKEW
        try:
            K = np.zeros((3, 3), dtype=np.float64)
            D = np.zeros((4, 1), dtype=np.float64)
            rms, K, D, rvecs, tvecs = cv2.fisheye.calibrate(objs, imgs, img_size, K, D, None, None, flags_soft, term)
        except cv2.error as e:
            print(f"[WARN] Fisheye calibration failed: {e}")
            return None

    per_err = []
    for o, im, rv, tv in zip(objs, imgs, rvecs, tvecs):
        proj, _ = cv2.fisheye.projectPoints(o, rv, tv, K, D)
        err = np.linalg.norm(proj.reshape(-1, 2) - im.reshape(-1, 2), axis=1)
        per_err.append(float(np.sqrt(np.mean(err ** 2))))
    med_e = float(np.median(per_err))
    keep = [i for i, e in enumerate(per_err) if e <= max(1.2, 2.2 * med_e)]
    if 10 <= len(keep) < len(objs):
        objs = [objs[i] for i in keep]
        imgs = [imgs[i] for i in keep]
        try:
            rms, K, D, rvecs, tvecs = _fit(objs, imgs)
        except cv2.error:
            pass

    all_errs = []
    for o, im, rv, tv in zip(objs, imgs, rvecs, tvecs):
        proj, _ = cv2.fisheye.projectPoints(o, rv, tv, K, D)
        all_errs.append(np.linalg.norm(proj.reshape(-1, 2) - im.reshape(-1, 2), axis=1))
    errs = np.concatenate(all_errs)
    return {
        "model": "fisheye",
        "K": K,
        "D": D.reshape(-1)[:4],
        "rms_px": float(np.sqrt(np.mean(errs ** 2))),
        "median_px": float(np.median(errs)),
        "p95_px": float(np.percentile(errs, 95)),
        "frames_used": len(objs),
    }


def project_main_pts(
    pts3d: np.ndarray,
    rvec: np.ndarray,
    tvec: np.ndarray,
    K: np.ndarray,
    D: np.ndarray,
    model: str,
) -> np.ndarray:
    pts = pts3d.astype(np.float64).reshape(-1, 1, 3)
    if model == "fisheye":
        proj, _ = cv2.fisheye.projectPoints(pts, rvec.reshape(3, 1), tvec.reshape(3, 1), K, D.reshape(4, 1))
    else:
        proj, _ = cv2.projectPoints(pts, rvec.reshape(3, 1), tvec.reshape(3, 1), K, D.reshape(-1))
    return proj.reshape(-1, 2)


def solve_board_pnp(
    obj_pts: np.ndarray,
    img_pts: np.ndarray,
    K: np.ndarray,
    D: np.ndarray | None,
    model: str,
) -> tuple[np.ndarray, np.ndarray] | None:
    """Solve board-to-camera pose (R, t) for either pinhole or fisheye camera."""
    if model == "fisheye" and D is not None:
        und = cv2.fisheye.undistortPoints(
            img_pts.astype(np.float64).reshape(-1, 1, 2), K, D.reshape(4, 1), P=K
        ).reshape(-1, 2)
        ok, rv, tv = cv2.solvePnP(obj_pts.astype(np.float64), und, K, None, flags=cv2.SOLVEPNP_ITERATIVE)
    else:
        ok, rv, tv = cv2.solvePnP(
            obj_pts.astype(np.float64),
            img_pts.astype(np.float64),
            K,
            None if D is None else D.astype(np.float64),
            flags=cv2.SOLVEPNP_ITERATIVE,
        )
    if not ok:
        return None
    R, _ = cv2.Rodrigues(rv)
    return R, tv.reshape(3)


def make_undistort_maps(K: np.ndarray, D: np.ndarray, img_size: tuple[int, int], model: str):
    if model == "fisheye":
        return cv2.fisheye.initUndistortRectifyMap(K, D[:4], np.eye(3, dtype=np.float64), K, img_size, cv2.CV_16SC2)
    return cv2.initUndistortRectifyMap(K, D, None, K, img_size, cv2.CV_16SC2)


def render_undistort_check(
    sample_bgr: np.ndarray,
    K: np.ndarray,
    D: np.ndarray,
    model: str,
    rms_px: float,
    out_path: Path,
) -> None:
    h, w = sample_bgr.shape[:2]
    m1, m2 = make_undistort_maps(K, D, (w, h), model)
    und = cv2.remap(sample_bgr, m1, m2, cv2.INTER_LINEAR)

    def draw_grid(img: np.ndarray, title: str) -> np.ndarray:
        vis = img.copy()
        for gx in range(w // 8, w, w // 8):
            cv2.line(vis, (gx, 0), (gx, h), (220, 220, 60), 1, cv2.LINE_AA)
        for gy in range(h // 6, h, h // 6):
            cv2.line(vis, (0, gy), (w, gy), (220, 220, 60), 1, cv2.LINE_AA)
        cv2.rectangle(vis, (0, 0), (w, 36), (18, 22, 28), -1)
        cv2.putText(vis, title, (12, 25), cv2.FONT_HERSHEY_SIMPLEX, 0.65, (240, 245, 250), 2, cv2.LINE_AA)
        return vis

    left = draw_grid(sample_bgr, f"Raw Main RGB ({w}x{h})")
    right = draw_grid(und, f"Undistorted ({model}, rms={rms_px:.3f}px)")
    combo = np.hstack([left, right])
    cv2.imwrite(str(out_path), combo)
    print(f"[QA] Saved undistortion check: {out_path}")


def render_align_check(
    sample_bgr: np.ndarray,
    main_pts: np.ndarray,
    proj_pts: np.ndarray,
    K: np.ndarray,
    D: np.ndarray,
    model: str,
    rms_px: float,
    med_px: float,
    out_path: Path,
) -> None:
    vis = sample_bgr.copy()
    for (um, vm), (up, vp) in zip(main_pts, proj_pts):
        cv2.circle(vis, (int(round(um)), int(round(vm))), 4, (60, 230, 80), 1, cv2.LINE_AA)
        cv2.drawMarker(vis, (int(round(up)), int(round(vp))), (60, 80, 255), cv2.MARKER_CROSS, 7, 1, cv2.LINE_AA)
        cv2.line(vis, (int(round(um)), int(round(vm))), (int(round(up)), int(round(vp))), (0, 220, 255), 1, cv2.LINE_AA)
    cv2.rectangle(vis, (0, 0), (vis.shape[1], 40), (18, 22, 28), -1)
    cv2.putText(
        vis,
        f"RGB<->Stereo Extrinsic Check ({model}) | Green=Main, Red=Stereo->Main | RMS={rms_px:.2f}px Med={med_px:.2f}px",
        (12, 27),
        cv2.FONT_HERSHEY_SIMPLEX,
        0.55,
        (240, 245, 250),
        1,
        cv2.LINE_AA,
    )
    cv2.imwrite(str(out_path), vis)
    print(f"[QA] Saved RGB<->Stereo alignment check: {out_path}")


def find_latest_calibration_capture() -> Path | None:
    roots = [
        REPO_ROOT / "dist-windows" / "OhMyBeni" / "captures",
        REPO_ROOT / "captures",
        REPO_ROOT / "data" / "calibration_raw",
    ]
    found: list[Path] = []
    for r in roots:
        if r.is_dir():
            for d in r.iterdir():
                if d.is_dir() and "calib" in d.name.lower() and (d / "main.h265").is_file():
                    found.append(d)
    if not found:
        return None
    found.sort(key=lambda p: p.stat().st_mtime, reverse=True)
    return found[0]


def apply_calibration_files(
    rgb_yaml_path: Path,
    stereo_yaml_path: Path | None,
    agx_host: str | None,
) -> None:
    ts = datetime.now().strftime("%Y%m%d_%H%M%S")
    rgb_targets = [
        REF_DIR / "rgb_calib.yaml",
        REPO_ROOT / "dist-windows" / "OhMyBeni" / "rgb_calib.yaml",
        REPO_ROOT / "datasets" / "slam-20261208-065250_euroc" / "rgb_calib.yaml",
    ]
    for tgt in rgb_targets:
        if tgt.parent.is_dir() or tgt.parent == REF_DIR:
            tgt.parent.mkdir(parents=True, exist_ok=True)
            if tgt.is_file():
                bak = tgt.with_name(f"{tgt.name}.bak_{ts}")
                shutil.copy2(tgt, bak)
            shutil.copy2(rgb_yaml_path, tgt)
            print(f"[APPLY] Updated {tgt}")

    if stereo_yaml_path is not None and stereo_yaml_path.is_file():
        st_targets = [
            REF_DIR / "stereo_calib.yaml",
            REPO_ROOT / "dist-windows" / "OhMyBeni" / "stereo_calib.yaml",
            REPO_ROOT / "datasets" / "calib_euroc" / "stereo_calib.yaml",
        ]
        for tgt in st_targets:
            if tgt.parent.is_dir() or tgt.parent == REF_DIR:
                tgt.parent.mkdir(parents=True, exist_ok=True)
                if tgt.is_file():
                    shutil.copy2(tgt, tgt.with_name(f"{tgt.name}.bak_{ts}"))
                shutil.copy2(stereo_yaml_path, tgt)
                print(f"[APPLY] Updated {tgt}")

    if agx_host:
        for local_p, remote_p in [
            (rgb_yaml_path, "/mnt/data/fmrag/gateway/rgb_calib.yaml"),
            *(([(stereo_yaml_path, "/mnt/data/fmrag/gateway/stereo_calib.yaml")] if stereo_yaml_path else [])),
        ]:
            raw = local_p.read_bytes().replace(b"\r\n", b"\n")
            p = subprocess.run(
                ["ssh", "-o", "BatchMode=yes", agx_host, f"cat > {remote_p}"],
                input=raw,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            if p.returncode != 0:
                raise RuntimeError(f"Failed syncing {remote_p} to {agx_host}: {p.stderr.decode(errors='ignore')}")
            print(f"[AGX] Synced {local_p.name} -> {agx_host}:{remote_p} ({len(raw)} B)")


def main() -> None:
    ap = argparse.ArgumentParser(description="Joint Main RGB + Stereo Board Calibration & Updater for OhMyBeni")
    ap.add_argument("--capture", type=Path, default=None, help="Path to raw OhMyBeni capture directory (main.h265 + stereo.h265)")
    ap.add_argument("--auto-latest", action="store_true", help="Automatically select the newest *calib* capture containing main.h265")
    ap.add_argument("--stereo-calib", type=Path, default=REF_DIR / "stereo_calib.yaml", help="Existing stereo_calib.yaml path")
    ap.add_argument("--board", choices=["kalibr_aprilgrid", "aprilgrid", "checkerboard"], default="kalibr_aprilgrid")
    ap.add_argument("--cols", type=int, default=6, help="AprilGrid tagCols or checkerboard inner cols")
    ap.add_argument("--rows", type=int, default=6, help="AprilGrid tagRows or checkerboard inner rows")
    ap.add_argument("--size-mm", type=float, default=55.0, help="AprilTag size or checkerboard square size (mm)")
    ap.add_argument("--spacing", type=float, default=0.3, help="AprilGrid tagSpacing ratio")
    ap.add_argument("--min-tags", type=int, default=8, help="Minimum detected AprilTags per frame")
    ap.add_argument("--rgb-model", choices=["auto", "pinhole", "fisheye"], default="auto", help="Main RGB distortion model")
    ap.add_argument("--main-stride", type=int, default=5, help="Scan every N-th main RGB frame")
    ap.add_argument("--stereo-stride", type=int, default=2, help="Scan every N-th stereo frame")
    ap.add_argument("--max-frames", type=int, default=55, help="Max diverse sharp frames for intrinsic optimization")
    ap.add_argument("--min-blur", type=float, default=20.0, help="Min Laplacian blur variance")
    ap.add_argument("--apply", action="store_true", help="Write calibrated rgb_calib.yaml to OhMyBeni reference & dist paths")
    ap.add_argument("--agx-host", type=str, default=None, help="Optional SSH host (e.g. <user>@<agx-ip>) to sync rgb_calib.yaml")
    args = ap.parse_args()

    cap_dir = args.capture
    if args.auto_latest and cap_dir is None:
        cap_dir = find_latest_calibration_capture()
        if cap_dir is None:
            raise SystemExit(
                "No calibration capture containing main.h265 found. "
                "Record a new capture in OhMyBeni ('联合标定' mode) first, or pass --capture <dir>."
            )
    if cap_dir is None or not cap_dir.is_dir():
        raise SystemExit("Please specify --capture <capture_dir> or --auto-latest.")

    main_h265 = cap_dir / "main.h265"
    main_idx_p = cap_dir / "main_index.jsonl"
    stereo_h265 = cap_dir / "stereo.h265"
    stereo_idx_p = cap_dir / "stereo_index.jsonl"
    if not main_h265.is_file():
        raise SystemExit(
            f"{main_h265} not found!\n"
            "This capture only has stereo (older stereo-only calibration preset). "
            "Please record a new calibration capture with the updated OhMyBeni '联合标定（主摄 + 双目）' mode."
        )

    out_dir = cap_dir / "calib_out"
    out_dir.mkdir(parents=True, exist_ok=True)
    detector = BoardDetector(args.board, args.cols, args.rows, args.size_mm, args.spacing, args.min_tags)

    print(f"[INFO] Capture: {cap_dir}")
    print(f"[INFO] Board  : {args.board} {args.cols}x{args.rows} size={args.size_mm}mm spacing={args.spacing}")

    # 1. Scan main.h265 for board detections
    cap_m = cv2.VideoCapture(str(main_h265))
    if not cap_m.isOpened():
        raise SystemExit(f"Failed to open {main_h265}")

    main_dets: dict[int, dict[str, Any]] = {}
    sample_bgr: np.ndarray | None = None
    best_sample_tags = -1
    img_w, img_h = 0, 0
    f_idx = 0
    while True:
        ok, frame = cap_m.read()
        if not ok:
            break
        if img_w == 0:
            img_h, img_w = frame.shape[:2]
        if f_idx % max(1, args.main_stride) == 0:
            gray = cv2.cvtColor(frame, cv2.COLOR_BGR2GRAY)
            bvar = blur_score(gray)
            if bvar >= args.min_blur:
                det = detector.detect_single(gray)
                if det is not None:
                    obj_pts, img_pts, keys = det
                    main_dets[f_idx] = {
                        "idx": f_idx,
                        "obj_pts": obj_pts,
                        "img_pts": img_pts,
                        "keys": keys,
                        "blur": bvar,
                    }
                    # Save a sharp frame with many corners for visual check
                    if len(keys) > best_sample_tags:
                        best_sample_tags = len(keys)
                        sample_bgr = frame.copy()
        f_idx += 1
    cap_m.release()
    print(f"[main] Decoded {f_idx} frames ({img_w}x{img_h}), board detected on {len(main_dets)} sampled frames.")
    if len(main_dets) < 10:
        raise SystemExit(
            f"Too few valid main RGB board detections ({len(main_dets)} < 10). "
            "Check --board/--cols/--rows/--size-mm and ensure the board is sharp & clearly visible."
        )

    selected_main = select_diverse_frames(list(main_dets.values()), img_w, img_h, max_frames=args.max_frames)
    print(f"[main] Selected {len(selected_main)} diverse sharp frames for intrinsic calibration.")
    print_coverage_grid(selected_main, img_w, img_h)

    # 2. Calibrate Main RGB intrinsics & distortion (compare pinhole vs fisheye objectively)
    res_pinhole = calibrate_main_pinhole(selected_main, (img_w, img_h))
    res_fisheye = calibrate_main_fisheye(selected_main, (img_w, img_h))

    print("\n=== MAIN RGB INTRINSIC MODEL COMPARISON ===")
    print(
        f"  pinhole (radtan 5p) : rms={res_pinhole['rms_px']:.4f} px | med={res_pinhole['median_px']:.4f} px | "
        f"p95={res_pinhole['p95_px']:.4f} px | fx={res_pinhole['K'][0,0]:.2f} fy={res_pinhole['K'][1,1]:.2f} "
        f"D={np.round(res_pinhole['D'], 5).tolist()}"
    )
    if res_fisheye is not None:
        print(
            f"  fisheye (KB 4p)     : rms={res_fisheye['rms_px']:.4f} px | med={res_fisheye['median_px']:.4f} px | "
            f"p95={res_fisheye['p95_px']:.4f} px | fx={res_fisheye['K'][0,0]:.2f} fy={res_fisheye['K'][1,1]:.2f} "
            f"D={np.round(res_fisheye['D'], 5).tolist()}"
        )

    if args.rgb_model == "pinhole":
        chosen = res_pinhole
    elif args.rgb_model == "fisheye":
        if res_fisheye is None:
            raise SystemExit("Requested --rgb-model fisheye, but fisheye calibration did not converge.")
        chosen = res_fisheye
    else:
        if res_fisheye is not None and res_fisheye["rms_px"] < res_pinhole["rms_px"] * 0.95:
            chosen = res_fisheye
        else:
            chosen = res_pinhole

    K_main = chosen["K"]
    D_main = chosen["D"]
    rgb_model = chosen["model"]
    print(f"[main] Selected model: {rgb_model} (rms={chosen['rms_px']:.4f} px)")

    if sample_bgr is not None:
        render_undistort_check(sample_bgr, K_main, D_main, rgb_model, chosen["rms_px"], out_dir / "rgb_undistort_check.png")

    # 3. Load existing stereo_calib.yaml & solve joint RGB<->Stereo extrinsic T_main_cam0rect
    existing_rgb = {}
    if (REF_DIR / "rgb_calib.yaml").is_file():
        existing_rgb = yaml.safe_load((REF_DIR / "rgb_calib.yaml").read_text(encoding="utf-8")) or {}

    R_mc = np.array(existing_rgb.get("R_main_cam0rect", np.eye(3)), dtype=np.float64)
    t_mc = np.array(existing_rgb.get("t_main_cam0rect", [0.0, 0.0, 0.0]), dtype=np.float64)
    dt_best_s = float(existing_rgb.get("dt_rgb_offset_s", -0.14))
    ext_rms_px = chosen["rms_px"]
    ext_med_px = chosen["median_px"]
    ext_inliers = int(sum(len(s["keys"]) for s in selected_main))
    main_t0_mono_ns = int(existing_rgb.get("main_t0_mono_ns", 0))

    if stereo_h265.is_file() and stereo_idx_p.is_file() and main_idx_p.is_file() and args.stereo_calib.is_file():
        print("\n=== JOINT MAIN RGB <-> STEREO EXTRINSIC CALIBRATION ===")
        st_cal = yaml.safe_load(args.stereo_calib.read_text(encoding="utf-8"))
        sw, sh = int(st_cal["image_width"]), int(st_cal["image_height"])
        K_l = np.array(st_cal["K_left"], dtype=np.float64)
        D_l = np.array(st_cal["D_left"], dtype=np.float64)
        R1 = np.array(st_cal["R1"], dtype=np.float64)
        P1 = np.array(st_cal["P1"], dtype=np.float64)
        K_rect = P1[:3, :3].copy()
        if str(st_cal.get("model", "fisheye")).lower() == "fisheye":
            m1l, m2l = cv2.fisheye.initUndistortRectifyMap(K_l, D_l[:4], R1, P1, (sw, sh), cv2.CV_16SC2)
        else:
            m1l, m2l = cv2.initUndistortRectifyMap(K_l, D_l, R1, P1, (sw, sh), cv2.CV_16SC2)

        stereo_idx = load_jsonl(stereo_idx_p)
        main_idx = load_jsonl(main_idx_p)
        st_mono, m_mono = build_time_mapping(stereo_idx, main_idx)
        main_t0_mono_ns = int(m_mono[0]) if len(m_mono) else 0
        j_t, j_gimy, imu_t, imu_w, g_t, g_roll = load_gimbal_and_imu_filters(cap_dir / "sensors.jsonl")
        if len(j_gimy) > 0:
            g_deg = np.rad2deg(j_gimy)
            max_abs_deg = float(np.max(np.abs(g_deg)))
            p95_abs_deg = float(np.percentile(np.abs(g_deg), 95))
            print(
                f"[gimbal] Recorded GIMY yaw across {len(j_gimy)} samples: "
                f"min={float(np.min(g_deg)):+.2f} deg, max={float(np.max(g_deg)):+.2f} deg, p95|yaw|={p95_abs_deg:.2f} deg"
            )
            if max_abs_deg > 1.0:
                print(
                    "[gimbal] Compensating live GIMY yaw + gimbal EIS roll leveling during extrinsic solve "
                    "to recover exact zero-gimbal, level-horizon T_main_cam0rect."
                )

        # Scan stereo.h265 (rectified left eye -> exact metric board 3D poses via solvePnP!)
        cap_s = cv2.VideoCapture(str(stereo_h265))
        stereo_dets: dict[int, dict[str, Any]] = {}
        s_idx = 0
        while True:
            ok, st_fr = cap_s.read()
            if not ok:
                break
            if s_idx % max(1, args.stereo_stride) == 0 and s_idx < len(st_mono):
                t_ns = int(st_mono[s_idx])
                # Filter out fast motion frames (reduces rolling-shutter & EIS lag)
                skip_sensor = False
                if len(imu_t) > 0:
                    w_val = float(imu_w[int(np.argmin(np.abs(imu_t - t_ns)))])
                    if w_val > 0.28:
                        skip_sensor = True
                if not skip_sensor:
                    H_st = st_fr.shape[0]
                    left_raw = st_fr[: H_st // 2, :] if H_st >= st_fr.shape[1] else st_fr[:, : st_fr.shape[1] // 2]
                    if left_raw.shape[1] != sw or left_raw.shape[0] != sh:
                        left_raw = cv2.resize(left_raw, (sw, sh))
                    rL = cv2.remap(left_raw, m1l, m2l, cv2.INTER_LINEAR)
                    gray_l = cv2.cvtColor(rL, cv2.COLOR_BGR2GRAY) if rL.ndim == 3 else rL
                    if blur_score(gray_l) >= args.min_blur * 0.7:
                        det = detector.detect_single(gray_l)
                        if det is not None:
                            obj_pts, img_pts, keys = det
                            pnp = solve_board_pnp(obj_pts, img_pts, K_rect, None, "pinhole")
                            if pnp is not None:
                                R_cb, t_cb = pnp
                                pts_cam0 = (obj_pts.astype(np.float64) @ R_cb.T) + t_cb.reshape(1, 3)
                                gimy_rad = float(j_gimy[int(np.argmin(np.abs(j_t - t_ns)))]) if len(j_t) else 0.0
                                roll_rad = float(g_roll[int(np.argmin(np.abs(g_t - t_ns)))]) if len(g_t) else 0.0
                                stereo_dets[s_idx] = {
                                    "idx": s_idx,
                                    "t_ns": t_ns,
                                    "gimy": gimy_rad,
                                    "g_roll": roll_rad,
                                    "R_cb": R_cb,
                                    "t_cb": t_cb,
                                    "key_to_p3": {k: p for k, p in zip(keys, pts_cam0)},
                                }
            s_idx += 1
        cap_s.release()
        print(f"[stereo] Decoded {s_idx} frames, board detected in {len(stereo_dets)} low-motion rectified cam0 frames.")

        # Build fast lookup of main detections by timestamp
        main_det_ids = sorted(i for i in main_dets.keys() if i < len(m_mono))
        main_det_ts = np.array([m_mono[i] for i in main_det_ids], dtype=np.int64)

        def project_with_kinematics(
            p3: np.ndarray,
            rvec: np.ndarray,
            tvec: np.ndarray,
            gimy_arr: np.ndarray,
            roll_arr: np.ndarray,
        ) -> np.ndarray:
            R_mat, _ = cv2.Rodrigues(rvec.reshape(3))
            Pm = p3 @ R_mat.T + tvec.reshape(1, 3)
            # 1) Compensate live GIMY yaw (+psi CCW around -Y_cam, matching coverage_mapper.rs)
            cy, sy = np.cos(gimy_arr), np.sin(gimy_arr)
            Pm = np.stack([Pm[:, 0] * cy + Pm[:, 2] * sy, Pm[:, 1], -Pm[:, 0] * sy + Pm[:, 2] * cy], axis=1)
            # 2) Compensate main camera EIS horizon-leveling roll (+roll around +Z_cam)
            cr, sr = np.cos(roll_arr), np.sin(roll_arr)
            Pm = np.stack([Pm[:, 0] * cr - Pm[:, 1] * sr, Pm[:, 0] * sr + Pm[:, 1] * cr, Pm[:, 2]], axis=1)
            return project_main_pts(Pm, np.zeros(3), np.zeros(3), K_main, D_main, rgb_model)

        def collect_pairs(dt_s: float, max_gap_ms: float = 30.0):
            p3_all, p2_all, gimy_all, roll_all = [], [], [], []
            r_inits, t_inits = [], []
            best_vis_pair = None
            for sd in stereo_dets.values():
                if len(main_det_ts) == 0:
                    continue
                target_ns = sd["t_ns"] - int(round(dt_s * 1e9))
                pos = int(np.searchsorted(main_det_ts, target_ns))
                best_k, best_diff = -1, 1e18
                for cand_pos in (pos - 1, pos):
                    if 0 <= cand_pos < len(main_det_ts):
                        diff = abs(int(main_det_ts[cand_pos]) - target_ns)
                        if diff < best_diff:
                            best_diff = diff
                            best_k = cand_pos
                if best_k < 0 or best_diff > max_gap_ms * 1e6:
                    continue
                md = main_dets[main_det_ids[best_k]]
                m_map = {k: pt for k, pt in zip(md["keys"], md["img_pts"])}
                common = sorted(set(sd["key_to_p3"].keys()) & set(m_map.keys()))
                if len(common) < 16:
                    continue
                p3 = np.array([sd["key_to_p3"][k] for k in common], dtype=np.float64)
                p2 = np.array([m_map[k] for k in common], dtype=np.float64)
                p3_all.append(p3)
                p2_all.append(p2)
                gimy_all.append(np.full(len(common), sd["gimy"], dtype=np.float64))
                roll_all.append(np.full(len(common), sd["g_roll"], dtype=np.float64))
                if best_vis_pair is None or len(common) > len(best_vis_pair[1]):
                    best_vis_pair = (md["idx"], p3, p2, sd["gimy"], sd["g_roll"])
                pnp_m = solve_board_pnp(md["obj_pts"], md["img_pts"], K_main, D_main, rgb_model)
                if pnp_m is not None:
                    R_mb, t_mb = pnp_m
                    R_rel = R_mb @ sd["R_cb"].T
                    t_rel = t_mb - R_rel @ sd["t_cb"]
                    r_inits.append(Rotation.from_matrix(R_rel).as_rotvec())
                    t_inits.append(t_rel)
            if not p3_all:
                return None
            return (
                np.vstack(p3_all),
                np.vstack(p2_all),
                np.concatenate(gimy_all),
                np.concatenate(roll_all),
                np.median(np.array(r_inits), axis=0) if r_inits else cv2.Rodrigues(R_mc)[0].reshape(3),
                np.median(np.array(t_inits), axis=0) if t_inits else t_mc.copy(),
                len(p3_all),
                best_vis_pair,
            )

        def fit_extrinsic(
            p3: np.ndarray,
            p2: np.ndarray,
            gimy_arr: np.ndarray,
            roll_arr: np.ndarray,
            r0: np.ndarray,
            t0: np.ndarray,
        ):
            x0 = np.concatenate([r0.reshape(3), t0.reshape(3)])
            sol = least_squares(
                lambda x: (project_with_kinematics(p3, x[:3], x[3:6], gimy_arr, roll_arr) - p2).reshape(-1),
                x0,
                loss="huber",
                f_scale=2.0,
                max_nfev=120,
            )
            proj = project_with_kinematics(p3, sol.x[:3], sol.x[3:6], gimy_arr, roll_arr)
            errs = np.linalg.norm(proj - p2, axis=1)
            inlier = errs < max(3.0, 2.5 * float(np.median(errs)))
            if int(inlier.sum()) >= 40:
                sol = least_squares(
                    lambda x: (
                        project_with_kinematics(p3[inlier], x[:3], x[3:6], gimy_arr[inlier], roll_arr[inlier])
                        - p2[inlier]
                    ).reshape(-1),
                    sol.x,
                    loss="soft_l1",
                    f_scale=1.5,
                    max_nfev=120,
                )
                proj = project_with_kinematics(p3[inlier], sol.x[:3], sol.x[3:6], gimy_arr[inlier], roll_arr[inlier])
                errs = np.linalg.norm(proj - p2[inlier], axis=1)
            R_opt, _ = cv2.Rodrigues(sol.x[:3])
            t_opt = sol.x[3:6]
            return R_opt, t_opt, float(np.sqrt(np.mean(errs ** 2))), float(np.median(errs)), int(inlier.sum())

        # Coarse-to-fine time offset sweep
        best_res = None
        for dt_cand in np.linspace(-0.26, 0.14, 21):
            pack = collect_pairs(float(dt_cand))
            if pack is None or pack[6] < 3:
                continue
            p3, p2, ga, ra, r0, t0, n_pairs, vis_pair = pack
            R_opt, t_opt, rms_e, med_e, n_in = fit_extrinsic(p3, p2, ga, ra, r0, t0)
            if best_res is None or med_e < best_res[3]:
                best_res = (R_opt, t_opt, rms_e, med_e, n_in, float(dt_cand), n_pairs, vis_pair)

        if best_res is not None:
            dt_center = best_res[5]
            for dt_cand in np.linspace(dt_center - 0.025, dt_center + 0.025, 11):
                pack = collect_pairs(float(dt_cand))
                if pack is None or pack[6] < 3:
                    continue
                p3, p2, ga, ra, r0, t0, n_pairs, vis_pair = pack
                R_opt, t_opt, rms_e, med_e, n_in = fit_extrinsic(p3, p2, ga, ra, r0, t0)
                if med_e < best_res[3]:
                    best_res = (R_opt, t_opt, rms_e, med_e, n_in, float(dt_cand), n_pairs, vis_pair)

            R_mc, t_mc, ext_rms_px, ext_med_px, ext_inliers, dt_best_s, n_pairs, vis_pair = best_res
            print(
                f"[extrinsic] Matched {n_pairs} synced board pairs ({ext_inliers} inlier corners) | "
                f"dt_rgb_offset_s={dt_best_s:+.4f}s | RMS={ext_rms_px:.3f} px | median={ext_med_px:.3f} px"
            )
            if vis_pair is not None:
                vis_mid, vp3, vp2, vgimy, vroll = vis_pair
                cap_v = cv2.VideoCapture(str(main_h265))
                vis_fr = None
                cur = 0
                while cur <= vis_mid:
                    ok_v, fr_v = cap_v.read()
                    if not ok_v:
                        break
                    if cur == vis_mid:
                        vis_fr = fr_v
                    cur += 1
                cap_v.release()
                if vis_fr is not None:
                    rvec_mc, _ = cv2.Rodrigues(R_mc)
                    vproj = project_with_kinematics(
                        vp3,
                        rvec_mc,
                        t_mc,
                        np.full(len(vp3), vgimy, dtype=np.float64),
                        np.full(len(vp3), vroll, dtype=np.float64),
                    )
                    render_align_check(vis_fr, vp2, vproj, K_main, D_main, rgb_model, ext_rms_px, ext_med_px, out_dir / "rgb_stereo_align_check.png")
        else:
            print("[WARN] Could not find >=3 synchronized stereo+main board pairs; keeping existing R/t_main_cam0rect!")
    else:
        print("[INFO] Stereo capture/calib not all present; calibrating main RGB intrinsics only and preserving existing R/t.")

    c_main_in_cam0 = (-R_mc.T @ t_mc).reshape(3)
    euler_deg = Rotation.from_matrix(R_mc).as_euler("xyz", degrees=True)

    d_list = [float(x) for x in D_main]
    if rgb_model == "pinhole" and len(d_list) < 5:
        d_list += [0.0] * (5 - len(d_list))

    rgb_yaml_data = {
        "model": rgb_model,
        "image_width": int(img_w),
        "image_height": int(img_h),
        "intrinsic_rms_px": round(float(chosen["rms_px"]), 5),
        "intrinsic_median_px": round(float(chosen["median_px"]), 5),
        "intrinsic_frames": int(chosen["frames_used"]),
        "inliers": int(ext_inliers),
        "rms_px": round(float(ext_rms_px), 5),
        "median_px": round(float(ext_med_px), 5),
        "K_main": [[float(v) for v in row] for row in K_main],
        "D_main": d_list,
        "R_main_cam0rect": [[float(v) for v in row] for row in R_mc],
        "t_main_cam0rect": [float(v) for v in t_mc],
        "c_main_in_cam0rect_m": [float(v) for v in c_main_in_cam0],
        "main_rel_cam0rect_euler_xyz_deg": [float(v) for v in euler_deg],
        "dt_rgb_offset_s": round(float(dt_best_s), 4),
        "main_t0_mono_ns": int(main_t0_mono_ns),
        "calibrated_from": cap_dir.name,
        "calibrated_at": datetime.now().isoformat(timespec="seconds"),
    }

    out_rgb_yaml = out_dir / "rgb_calib.yaml"
    out_rgb_yaml.write_text(yaml.safe_dump(rgb_yaml_data, sort_keys=False), encoding="utf-8")
    print(f"\n[OK] Wrote calibrated {out_rgb_yaml}")
    print(
        f"     model={rgb_model} | intrinsic_rms={chosen['rms_px']:.4f}px | "
        f"extrinsic_rms={ext_rms_px:.4f}px | euler_xyz_deg={np.round(euler_deg, 2).tolist()}"
    )

    if args.apply:
        apply_calibration_files(out_rgb_yaml, None, args.agx_host)
    else:
        print(
            "\n[DRY-RUN] Inspect the check images in:\n"
            f"  {out_dir}\n"
            "Then re-run with `--apply` (and optional `--agx-host <user>@<agx-ip>`) to update OhMyBeni & AGX."
        )


if __name__ == "__main__":
    main()
