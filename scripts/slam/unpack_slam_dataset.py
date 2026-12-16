#!/usr/bin/env python3
"""
Unpack a raw OhMyBeni SLAM capture folder (`captures/slam-.../`) into standard EuRoC
dataset structure with hardware `CLOCK_MONOTONIC` nanosecond timestamps:

  <out>/mav0/
    cam0/data/<left_mono_ns>.png       (Top half 640x480 = left eye)
    cam0/data.csv
    cam1/data/<left_mono_ns>.png       (Bottom half 640x480 = right eye)
    cam1/data.csv
    stereo_sync.csv                    (Full SEI metadata + L/R skew + drop diagnostics)
    imu0/data.csv                      (100 Hz lossless body IMU in EuRoC format)
    imu_gimbal/data.csv                (50 Hz gimbal IMU)
    wheel_joints/data.csv              (50 Hz 7-joint encoders: pos[7], vel[7], online_mask)
    odom_eskf/data.csv                 (15-state onboard ESKF reference trajectory)
    cam_main/data/<idx>.png + data.csv (Optional 960x720 gimbal main camera)
  <out>/unpack_report.json

Usage:
  python scripts/slam/unpack_slam_dataset.py --input captures/slam-20261208-... --out datasets/run1
"""

from __future__ import annotations

import argparse
import csv
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Any
import cv2
import numpy as np


def find_hevc_ffmpeg(explicit: str | None = None) -> str:
    candidates: list[str] = []
    if explicit:
        candidates.append(explicit)
    repo_root = Path(__file__).resolve().parents[2]
    env_ff = os.environ.get("FFMPEG_BIN")
    if env_ff:
        candidates.append(env_ff)
    candidates.append(str(repo_root / "dist-windows" / "OhMyBeni" / "ffmpeg.exe"))
    which_ff = shutil.which("ffmpeg")
    if which_ff:
        candidates.append(which_ff)

    for cand in candidates:
        p = Path(cand)
        if not p.is_file():
            continue
        try:
            out = subprocess.check_output(
                [str(p), "-hide_banner", "-decoders"],
                stderr=subprocess.STDOUT,
                text=True,
                timeout=10,
            )
            if "hevc" in out.lower():
                return str(p)
        except Exception:
            continue

    raise RuntimeError(
        "Could not find an FFmpeg binary with HEVC (H.265) decoder support. "
        "Pass --ffmpeg <path-to-ffmpeg> or ensure ffmpeg with HEVC decoder is on PATH."
    )


def probe_video_dimensions(ffmpeg_path: str, h265_path: Path, default_wh: tuple[int, int]) -> tuple[int, int]:
    ffprobe = Path(ffmpeg_path).with_name("ffprobe.exe" if os.name == "nt" else "ffprobe")
    if ffprobe.is_file():
        try:
            out = subprocess.check_output(
                [
                    str(ffprobe),
                    "-v",
                    "error",
                    "-f",
                    "hevc",
                    "-select_streams",
                    "v:0",
                    "-show_entries",
                    "stream=width,height",
                    "-of",
                    "csv=p=0:s=x",
                    str(h265_path),
                ],
                stderr=subprocess.DEVNULL,
                text=True,
                timeout=15,
            ).strip()
            if "x" in out:
                w_s, h_s = out.splitlines()[0].split("x", 1)
                w, h = int(w_s), int(h_s)
                if w > 0 and h > 0:
                    return w, h
        except Exception:
            pass
    return default_wh


def load_jsonl(path: Path) -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    if not path.is_file():
        return rows
    with open(path, "r", encoding="utf-8") as f:
        for line in f:
            s = line.strip()
            if not s:
                continue
            rows.append(json.loads(s))
    return rows


def decode_h265_frames(ffmpeg_path: str, h265_path: Path, width: int, height: int):
    """Yield decoded BGR24 numpy frames from a raw Annex-B HEVC file without dropping/duplicating frames."""
    cmd = [
        ffmpeg_path,
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "hevc",
        "-i",
        str(h265_path),
        "-f",
        "rawvideo",
        "-pix_fmt",
        "bgr24",
        "pipe:1",
    ]
    proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    assert proc.stdout is not None
    frame_bytes = width * height * 3
    try:
        while True:
            buf = proc.stdout.read(frame_bytes)
            if not buf or len(buf) < frame_bytes:
                break
            yield np.frombuffer(buf, dtype=np.uint8).reshape((height, width, 3))
    finally:
        proc.stdout.close()
        stderr_txt = proc.stderr.read().decode("utf-8", errors="replace").strip() if proc.stderr else ""
        rc = proc.wait()
        if rc != 0 and stderr_txt:
            print(f"[WARN] ffmpeg stderr ({h265_path.name}): {stderr_txt}", file=sys.stderr)


def unpack_stereo(
    ffmpeg_path: str,
    in_dir: Path,
    mav0_dir: Path,
    img_ext: str,
    grayscale: bool,
    stride: int,
) -> dict[str, Any]:
    h265_path = in_dir / "stereo.h265"
    idx_path = in_dir / "stereo_index.jsonl"
    if not h265_path.is_file() or h265_path.stat().st_size == 0:
        return {"present": False, "frames": 0}

    index_rows = load_jsonl(idx_path)
    width, height = probe_video_dimensions(ffmpeg_path, h265_path, (640, 960))
    eye_h = height // 2

    cam0_dir = mav0_dir / "cam0" / "data"
    cam1_dir = mav0_dir / "cam1" / "data"
    cam0_dir.mkdir(parents=True, exist_ok=True)
    cam1_dir.mkdir(parents=True, exist_ok=True)

    cam0_csv = open(mav0_dir / "cam0" / "data.csv", "w", newline="", encoding="utf-8")
    cam1_csv = open(mav0_dir / "cam1" / "data.csv", "w", newline="", encoding="utf-8")
    sync_csv = open(mav0_dir / "stereo_sync.csv", "w", newline="", encoding="utf-8")

    w0 = csv.writer(cam0_csv)
    w1 = csv.writer(cam1_csv)
    ws = csv.writer(sync_csv)
    w0.writerow(["#timestamp [ns]", "filename"])
    w1.writerow(["#timestamp [ns]", "filename"])
    ws.writerow(
        [
            "frame_idx",
            "au_idx",
            "left_seq",
            "right_seq",
            "left_mono_ns",
            "right_mono_ns",
            "lr_skew_us",
            "unix_ns",
            "rtp_ts",
            "recv_unix_ms",
            "contiguous",
            "filename",
        ]
    )

    decoded = 0
    written = 0
    sei_count = 0
    skews_us: list[float] = []
    ts_list: list[int] = []
    used_ts: set[int] = set()

    try:
        for frame_idx, frame in enumerate(decode_h265_frames(ffmpeg_path, h265_path, width, height)):
            decoded += 1
            if stride > 1 and (frame_idx % stride) != 0:
                continue

            meta = index_rows[frame_idx] if frame_idx < len(index_rows) else {}
            sei = meta.get("sei") if isinstance(meta, dict) else None
            if isinstance(sei, dict) and sei.get("left_mono_ns"):
                ts_ns = int(sei["left_mono_ns"])
                right_ns = int(sei.get("right_mono_ns", ts_ns))
                skew_us = (right_ns - ts_ns) / 1000.0
                skews_us.append(skew_us)
                sei_count += 1
            else:
                # Fallback timestamp if SEI missing
                recv_ms = int(meta.get("recv_unix_ms", 0)) if isinstance(meta, dict) else 0
                ts_ns = recv_ms * 1_000_000 + frame_idx if recv_ms > 0 else frame_idx * 33_333_333
                right_ns = ts_ns
                skew_us = 0.0

            while ts_ns in used_ts:
                ts_ns += 1
            used_ts.add(ts_ns)
            ts_list.append(ts_ns)

            # Vertical stack layout=1: top = left 640x480, bottom = right 640x480
            left_img = frame[0:eye_h, 0:width]
            right_img = frame[eye_h : eye_h * 2, 0:width]
            if grayscale:
                left_img = cv2.cvtColor(left_img, cv2.COLOR_BGR2GRAY)
                right_img = cv2.cvtColor(right_img, cv2.COLOR_BGR2GRAY)

            fname = f"{ts_ns}.{img_ext}"
            cv2.imwrite(str(cam0_dir / fname), left_img)
            cv2.imwrite(str(cam1_dir / fname), right_img)

            w0.writerow([ts_ns, fname])
            w1.writerow([ts_ns, fname])
            ws.writerow(
                [
                    frame_idx,
                    meta.get("au_idx", frame_idx),
                    sei.get("left_seq", "") if isinstance(sei, dict) else "",
                    sei.get("right_seq", "") if isinstance(sei, dict) else "",
                    ts_ns,
                    right_ns,
                    f"{skew_us:.1f}",
                    sei.get("unix_ns", "") if isinstance(sei, dict) else "",
                    meta.get("rtp_ts", ""),
                    meta.get("recv_unix_ms", ""),
                    meta.get("contiguous", True),
                    fname,
                ]
            )
            written += 1
    finally:
        cam0_csv.close()
        cam1_csv.close()
        sync_csv.close()

    eff_fps = 0.0
    if len(ts_list) >= 2:
        dt_s = (ts_list[-1] - ts_list[0]) / 1e9
        if dt_s > 0:
            eff_fps = (len(ts_list) - 1) / dt_s

    return {
        "present": True,
        "full_resolution": [width, height],
        "eye_resolution": [width, eye_h],
        "index_entries": len(index_rows),
        "decoded_frames": decoded,
        "written_pairs": written,
        "index_decode_delta": decoded - len(index_rows),
        "sei_matched_frames": sei_count,
        "effective_fps": round(eff_fps, 2),
        "lr_skew_median_us": round(float(np.median(skews_us)), 2) if skews_us else None,
        "lr_skew_max_abs_us": round(float(np.max(np.abs(skews_us))), 2) if skews_us else None,
        "t_start_ns": ts_list[0] if ts_list else None,
        "t_end_ns": ts_list[-1] if ts_list else None,
    }


def unpack_main(
    ffmpeg_path: str,
    in_dir: Path,
    mav0_dir: Path,
    img_ext: str,
    stride: int,
) -> dict[str, Any]:
    h265_path = in_dir / "main.h265"
    idx_path = in_dir / "main_index.jsonl"
    if not h265_path.is_file() or h265_path.stat().st_size == 0:
        return {"present": False, "frames": 0}

    index_rows = load_jsonl(idx_path)
    width, height = probe_video_dimensions(ffmpeg_path, h265_path, (960, 720))

    out_dir = mav0_dir / "cam_main" / "data"
    out_dir.mkdir(parents=True, exist_ok=True)
    csv_f = open(mav0_dir / "cam_main" / "data.csv", "w", newline="", encoding="utf-8")
    w = csv.writer(csv_f)
    w.writerow(["#recv_unix_ns", "filename", "frame_idx", "rtp_ts", "contiguous"])

    decoded = 0
    written = 0
    try:
        for frame_idx, frame in enumerate(decode_h265_frames(ffmpeg_path, h265_path, width, height)):
            decoded += 1
            if stride > 1 and (frame_idx % stride) != 0:
                continue
            meta = index_rows[frame_idx] if frame_idx < len(index_rows) else {}
            recv_ns = int(meta.get("recv_unix_ms", 0)) * 1_000_000 + frame_idx
            fname = f"{frame_idx:06d}_{recv_ns}.{img_ext}"
            cv2.imwrite(str(out_dir / fname), frame)
            w.writerow([recv_ns, fname, frame_idx, meta.get("rtp_ts", ""), meta.get("contiguous", True)])
            written += 1
    finally:
        csv_f.close()

    return {
        "present": True,
        "resolution": [width, height],
        "index_entries": len(index_rows),
        "decoded_frames": decoded,
        "written_frames": written,
    }


def unpack_sensors(in_dir: Path, mav0_dir: Path) -> dict[str, Any]:
    sensors_path = in_dir / "sensors.jsonl"
    if not sensors_path.is_file():
        return {"present": False}

    body_imu: dict[int, tuple[list[float], list[float], list[float], int]] = {}
    gimbal_imu: dict[int, tuple[list[float], list[float], list[float], int]] = {}
    joints: dict[int, tuple[list[float], list[float], int]] = {}
    odom_rows: list[list[Any]] = []
    batch_seqs: list[int] = []

    with open(sensors_path, "r", encoding="utf-8") as f:
        for line in f:
            s = line.strip()
            if not s:
                continue
            row = json.loads(s)
            if row.get("key") != "device/data/robot/sdk_sensor_batch":
                continue
            data = row.get("data") or {}
            if "batch_seq" in data:
                batch_seqs.append(int(data["batch_seq"]))

            for item in data.get("body_imu") or []:
                ts = int(item.get("sample_ts_ns", 0))
                if ts > 0:
                    body_imu[ts] = (
                        list(item.get("gyro", [0.0, 0.0, 0.0])),
                        list(item.get("accel", [0.0, 0.0, 0.0])),
                        list(item.get("euler", [0.0, 0.0, 0.0])),
                        int(item.get("online", 1)),
                    )

            for item in data.get("gimbal_imu") or []:
                ts = int(item.get("sample_ts_ns", 0))
                if ts > 0:
                    gimbal_imu[ts] = (
                        list(item.get("gyro", [0.0, 0.0, 0.0])),
                        list(item.get("accel", [0.0, 0.0, 0.0])),
                        list(item.get("euler", [0.0, 0.0, 0.0])),
                        int(item.get("online", 1)),
                    )

            for item in data.get("joints") or []:
                ts = int(item.get("sample_ts_ns", 0))
                pos = list(item.get("position", []))
                vel = list(item.get("velocity", []))
                if ts > 0 and len(pos) >= 7 and len(vel) >= 7:
                    joints[ts] = (pos[:7], vel[:7], int(item.get("online_mask", 127)))

            odom = row.get("odom")
            if isinstance(odom, dict) and odom.get("stamp_ns"):
                q = odom.get("quat", [0.0, 0.0, 0.0, 1.0])
                odom_rows.append(
                    [
                        int(odom["stamp_ns"]),
                        odom.get("x", 0.0),
                        odom.get("y", 0.0),
                        odom.get("z", 0.0),
                        q[0],
                        q[1],
                        q[2],
                        q[3],
                        odom.get("vx", 0.0),
                        odom.get("vy", 0.0),
                        odom.get("vz", 0.0),
                        odom.get("wx", 0.0),
                        odom.get("wy", 0.0),
                        odom.get("wz", 0.0),
                        int(bool(odom.get("slip_detected", False))),
                        odom.get("mahalanobis_sq", 0.0),
                    ]
                )

    def write_imu_csv(sub: str, table: dict[int, tuple[list[float], list[float], list[float], int]]) -> tuple[int, float, int | None, int | None]:
        out_p = mav0_dir / sub / "data.csv"
        out_p.parent.mkdir(parents=True, exist_ok=True)
        keys = sorted(table.keys())
        with open(out_p, "w", newline="", encoding="utf-8") as f:
            w = csv.writer(f)
            # Standard EuRoC IMU header (Kalibr / ORB-SLAM3 / VINS-Fusion / Basalt compatible)
            w.writerow(
                [
                    "#timestamp [ns]",
                    "w_RS_S_x [rad s^-1]",
                    "w_RS_S_y [rad s^-1]",
                    "w_RS_S_z [rad s^-1]",
                    "a_RS_S_x [m s^-2]",
                    "a_RS_S_y [m s^-2]",
                    "a_RS_S_z [m s^-2]",
                ]
            )
            for ts in keys:
                gyro, accel, _euler, _online = table[ts]
                w.writerow([ts, gyro[0], gyro[1], gyro[2], accel[0], accel[1], accel[2]])
        hz = 0.0
        if len(keys) >= 2 and keys[-1] > keys[0]:
            hz = (len(keys) - 1) / ((keys[-1] - keys[0]) / 1e9)
        return len(keys), hz, (keys[0] if keys else None), (keys[-1] if keys else None)

    n_body, hz_body, t0_imu, t1_imu = write_imu_csv("imu0", body_imu)
    n_gimbal, hz_gimbal, _, _ = write_imu_csv("imu_gimbal", gimbal_imu)

    joints_path = mav0_dir / "wheel_joints" / "data.csv"
    joints_path.parent.mkdir(parents=True, exist_ok=True)
    j_keys = sorted(joints.keys())
    with open(joints_path, "w", newline="", encoding="utf-8") as f:
        w = csv.writer(f)
        w.writerow(
            [
                "#timestamp [ns]",
                "pos_L1_rad",
                "pos_L2_rad",
                "pos_LW_rad",
                "pos_R1_rad",
                "pos_R2_rad",
                "pos_RW_rad",
                "pos_GIMY_rad",
                "vel_L1_rads",
                "vel_L2_rads",
                "vel_LW_rads",
                "vel_R1_rads",
                "vel_R2_rads",
                "vel_RW_rads",
                "vel_GIMY_rads",
                "online_mask",
            ]
        )
        for ts in j_keys:
            pos, vel, mask = joints[ts]
            w.writerow([ts, *pos, *vel, mask])
    hz_joints = (len(j_keys) - 1) / ((j_keys[-1] - j_keys[0]) / 1e9) if len(j_keys) >= 2 and j_keys[-1] > j_keys[0] else 0.0

    if odom_rows:
        odom_path = mav0_dir / "odom_eskf" / "data.csv"
        odom_path.parent.mkdir(parents=True, exist_ok=True)
        with open(odom_path, "w", newline="", encoding="utf-8") as f:
            w = csv.writer(f)
            w.writerow(
                [
                    "#timestamp [ns]",
                    "x",
                    "y",
                    "z",
                    "qx",
                    "qy",
                    "qz",
                    "qw",
                    "vx",
                    "vy",
                    "vz",
                    "wx",
                    "wy",
                    "wz",
                    "slip_detected",
                    "mahalanobis_sq",
                ]
            )
            w.writerows(odom_rows)

    batch_drops = 0
    for a, b in zip(batch_seqs, batch_seqs[1:]):
        if b > a + 1:
            batch_drops += b - a - 1

    return {
        "present": True,
        "sensor_batches": len(batch_seqs),
        "sensor_batch_drops": batch_drops,
        "body_imu_samples": n_body,
        "body_imu_hz": round(hz_body, 2),
        "gimbal_imu_samples": n_gimbal,
        "gimbal_imu_hz": round(hz_gimbal, 2),
        "joint_samples": len(j_keys),
        "joint_hz": round(hz_joints, 2),
        "odom_samples": len(odom_rows),
        "imu_t_start_ns": t0_imu,
        "imu_t_end_ns": t1_imu,
    }


def main() -> None:
    ap = argparse.ArgumentParser(description="Unpack raw OhMyBeni SLAM capture to EuRoC layout")
    ap.add_argument("--input", "-i", required=True, help="Raw capture directory (captures/slam-...)")
    ap.add_argument("--out", "-o", default=None, help="Output directory (default: <input>_euroc)")
    ap.add_argument("--ffmpeg", default=None, help="Explicit path to HEVC-capable ffmpeg executable")
    ap.add_argument("--ext", choices=["png", "jpg"], default="png", help="Output image format (png recommended for calib)")
    ap.add_argument("--grayscale", action="store_true", help="Convert stereo cam0/cam1 to 8-bit grayscale (EuRoC/Kalibr native)")
    ap.add_argument("--stereo-stride", type=int, default=1, help="Keep every N-th stereo frame")
    ap.add_argument("--main-stride", type=int, default=1, help="Keep every N-th main camera frame")
    ap.add_argument("--skip-main", action="store_true", help="Skip decoding main gimbal camera")
    args = ap.parse_args()

    in_dir = Path(args.input).resolve()
    if not in_dir.is_dir():
        raise SystemExit(f"Input directory not found: {in_dir}")

    out_dir = Path(args.out).resolve() if args.out else in_dir.with_name(in_dir.name + "_euroc")
    mav0_dir = out_dir / "mav0"
    mav0_dir.mkdir(parents=True, exist_ok=True)

    meta_src = in_dir / "meta.json"
    if meta_src.is_file():
        shutil.copy2(meta_src, out_dir / "meta.json")

    need_video = (in_dir / "stereo.h265").is_file() and (in_dir / "stereo.h265").stat().st_size > 0
    need_main = (not args.skip_main) and (in_dir / "main.h265").is_file() and (in_dir / "main.h265").stat().st_size > 0
    ffmpeg_path = find_hevc_ffmpeg(args.ffmpeg) if (need_video or need_main) else ""
    if ffmpeg_path:
        print(f"[INFO] Using HEVC FFmpeg: {ffmpeg_path}")

    stereo_rep = (
        unpack_stereo(ffmpeg_path, in_dir, mav0_dir, args.ext, args.grayscale, max(1, args.stereo_stride))
        if need_video
        else {"present": False}
    )
    main_rep = (
        unpack_main(ffmpeg_path, in_dir, mav0_dir, args.ext, max(1, args.main_stride))
        if need_main
        else {"present": False}
    )
    sensor_rep = unpack_sensors(in_dir, mav0_dir)

    clock_overlap_s = None
    if (
        stereo_rep.get("t_start_ns")
        and stereo_rep.get("t_end_ns")
        and sensor_rep.get("imu_t_start_ns")
        and sensor_rep.get("imu_t_end_ns")
    ):
        ov_start = max(stereo_rep["t_start_ns"], sensor_rep["imu_t_start_ns"])
        ov_end = min(stereo_rep["t_end_ns"], sensor_rep["imu_t_end_ns"])
        clock_overlap_s = round(max(0, ov_end - ov_start) / 1e9, 3)

    report = {
        "input_dir": str(in_dir),
        "output_dir": str(out_dir),
        "stereo": stereo_rep,
        "main": main_rep,
        "sensors": sensor_rep,
        "stereo_imu_monotonic_overlap_s": clock_overlap_s,
    }
    report_path = out_dir / "unpack_report.json"
    with open(report_path, "w", encoding="utf-8") as f:
        json.dump(report, f, indent=2, ensure_ascii=False)

    print("\n=== Unpack Summary ===")
    print(json.dumps(report, indent=2, ensure_ascii=False))
    print(f"\n[OK] EuRoC dataset written to: {out_dir}")


if __name__ == "__main__":
    main()
