#!/usr/bin/env python3
"""
Generate a print-ready AprilGrid (36h11) or Checkerboard calibration target (PNG + Kalibr YAML).

Recommended for Mondo Beni binocular stereo (640x480 per eye) + 100 Hz IMU calibration:
  python scripts/slam/generate_calib_board.py --type aprilgrid --out captures/boards

Print at 100% scale ("Actual Size" / "实际大小", disable "Fit to Page") on A4 paper,
mount flat on a rigid board, and verify the printed 100 mm scale bar with a ruler.
"""

from __future__ import annotations

import argparse
from pathlib import Path
import cv2
import numpy as np
import yaml


def generate_aprilgrid(
    out_dir: Path,
    cols: int,
    rows: int,
    tag_size_mm: float,
    tag_spacing: float,
    dpi: int,
) -> None:
    out_dir.mkdir(parents=True, exist_ok=True)
    px_per_mm = dpi / 25.4

    # A4 landscape or portrait: pick orientation that fits cleanly
    a4_w_mm, a4_h_mm = 297.0, 210.0
    board_w_mm = cols * tag_size_mm + (cols - 1) * (tag_size_mm * tag_spacing)
    board_h_mm = rows * tag_size_mm + (rows - 1) * (tag_size_mm * tag_spacing)

    page_w_mm = max(a4_w_mm, board_w_mm + 24.0)
    page_h_mm = max(a4_h_mm, board_h_mm + 34.0)

    canvas_w = int(round(page_w_mm * px_per_mm))
    canvas_h = int(round(page_h_mm * px_per_mm))
    img = np.full((canvas_h, canvas_w), 255, dtype=np.uint8)

    aruco_dict = cv2.aruco.getPredefinedDictionary(cv2.aruco.DICT_APRILTAG_36h11)

    tag_px = int(round(tag_size_mm * px_per_mm))
    gap_px = int(round(tag_size_mm * tag_spacing * px_per_mm))
    step_px = tag_px + gap_px
    total_w_px = cols * tag_px + (cols - 1) * gap_px
    total_h_px = rows * tag_px + (rows - 1) * gap_px

    ox = (canvas_w - total_w_px) // 2
    oy = int(round(12.0 * px_per_mm)) + (canvas_h - int(round(26.0 * px_per_mm)) - total_h_px) // 2

    # Kalibr AprilGrid convention: row 0 is bottom (or top in image coords; consistent with calibrate_stereo.py)
    tag_id = 0
    for r in range(rows):
        for c in range(cols):
            marker = cv2.aruco.generateImageMarker(aruco_dict, tag_id, tag_px)
            x0 = ox + c * step_px
            y0 = oy + r * step_px
            img[y0 : y0 + tag_px, x0 : x0 + tag_px] = marker
            tag_id += 1

    # Add 100 mm physical verification ruler bar at the bottom
    bar_mm = 100.0
    bar_px = int(round(bar_mm * px_per_mm))
    bar_x0 = ox
    bar_y0 = canvas_h - int(round(11.0 * px_per_mm))
    bar_h = max(6, int(round(2.0 * px_per_mm)))
    cv2.rectangle(img, (bar_x0, bar_y0), (bar_x0 + bar_px, bar_y0 + bar_h), 0, -1)

    label = (
        f"OhMyBeni AprilGrid 36h11 {cols}x{rows} | tagSize={tag_size_mm:.1f}mm "
        f"tagSpacing={tag_spacing:.2f} | Black bar = 100.0 mm (Print at 100% / Actual Size)"
    )
    cv2.putText(
        img,
        label,
        (bar_x0, bar_y0 - int(round(2.5 * px_per_mm))),
        cv2.FONT_HERSHEY_SIMPLEX,
        max(0.5, dpi / 380.0),
        0,
        max(1, dpi // 150),
        cv2.LINE_AA,
    )

    png_path = out_dir / f"aprilgrid_{cols}x{rows}_{int(round(tag_size_mm))}mm_{dpi}dpi.png"
    cv2.imwrite(str(png_path), img)

    kalibr_yaml = {
        "target_type": "aprilgrid",
        "tagCols": cols,
        "tagRows": rows,
        "tagSize": round(tag_size_mm / 1000.0, 6),
        "tagSpacing": float(tag_spacing),
    }
    yaml_path = out_dir / f"aprilgrid_{cols}x{rows}.yaml"
    with open(yaml_path, "w", encoding="utf-8") as f:
        yaml.safe_dump(kalibr_yaml, f, sort_keys=False)

    print(f"[OK] AprilGrid PNG saved : {png_path} ({canvas_w}x{canvas_h} @ {dpi} DPI)")
    print(f"[OK] Kalibr YAML saved   : {yaml_path}")
    print(f"     Board active area   : {board_w_mm:.1f} mm x {board_h_mm:.1f} mm")


def generate_checkerboard(
    out_dir: Path,
    inner_cols: int,
    inner_rows: int,
    square_mm: float,
    dpi: int,
) -> None:
    out_dir.mkdir(parents=True, exist_ok=True)
    px_per_mm = dpi / 25.4
    squares_x = inner_cols + 1
    squares_y = inner_rows + 1
    board_w_mm = squares_x * square_mm
    board_h_mm = squares_y * square_mm

    page_w_mm = max(297.0, board_w_mm + 24.0)
    page_h_mm = max(210.0, board_h_mm + 34.0)
    canvas_w = int(round(page_w_mm * px_per_mm))
    canvas_h = int(round(page_h_mm * px_per_mm))
    img = np.full((canvas_h, canvas_w), 255, dtype=np.uint8)

    sq_px = int(round(square_mm * px_per_mm))
    ox = (canvas_w - squares_x * sq_px) // 2
    oy = int(round(10.0 * px_per_mm)) + (canvas_h - int(round(24.0 * px_per_mm)) - squares_y * sq_px) // 2

    for r in range(squares_y):
        for c in range(squares_x):
            if (r + c) % 2 == 0:
                x0 = ox + c * sq_px
                y0 = oy + r * sq_px
                img[y0 : y0 + sq_px, x0 : x0 + sq_px] = 0

    bar_px = int(round(100.0 * px_per_mm))
    bar_y0 = canvas_h - int(round(11.0 * px_per_mm))
    bar_h = max(6, int(round(2.0 * px_per_mm)))
    cv2.rectangle(img, (ox, bar_y0), (ox + bar_px, bar_y0 + bar_h), 0, -1)
    label = (
        f"OhMyBeni Checkerboard {inner_cols}x{inner_rows} inner | square={square_mm:.1f}mm "
        f"| Black bar = 100.0 mm (Print at 100%)"
    )
    cv2.putText(
        img,
        label,
        (ox, bar_y0 - int(round(2.5 * px_per_mm))),
        cv2.FONT_HERSHEY_SIMPLEX,
        max(0.5, dpi / 380.0),
        0,
        max(1, dpi // 150),
        cv2.LINE_AA,
    )

    png_path = out_dir / f"checkerboard_{inner_cols}x{inner_rows}_{int(round(square_mm))}mm_{dpi}dpi.png"
    cv2.imwrite(str(png_path), img)

    yaml_path = out_dir / f"checkerboard_{inner_cols}x{inner_rows}.yaml"
    with open(yaml_path, "w", encoding="utf-8") as f:
        yaml.safe_dump(
            {
                "target_type": "checkerboard",
                "targetCols": inner_cols,
                "targetRows": inner_rows,
                "rowSpacingMeters": round(square_mm / 1000.0, 6),
                "colSpacingMeters": round(square_mm / 1000.0, 6),
            },
            f,
            sort_keys=False,
        )
    print(f"[OK] Checkerboard PNG saved : {png_path} ({canvas_w}x{canvas_h} @ {dpi} DPI)")
    print(f"[OK] Kalibr YAML saved      : {yaml_path}")


def main() -> None:
    ap = argparse.ArgumentParser(description="Generate calibration board for Mondo Beni stereo + IMU")
    ap.add_argument("--type", choices=["aprilgrid", "checkerboard"], default="aprilgrid")
    ap.add_argument("--out", default="captures/boards", help="Output directory")
    ap.add_argument("--cols", type=int, default=6, help="Tag cols (aprilgrid) or inner corner cols (checkerboard)")
    ap.add_argument("--rows", type=int, default=6, help="Tag rows (aprilgrid) or inner corner rows (checkerboard)")
    ap.add_argument("--size-mm", type=float, default=24.0, help="Tag size or square size in mm (24mm fits 6x6 on A4)")
    ap.add_argument("--spacing", type=float, default=0.3, help="AprilGrid tagSpacing ratio (gap / tagSize)")
    ap.add_argument("--dpi", type=int, default=300, help="Print DPI")
    args = ap.parse_args()

    out_dir = Path(args.out)
    if args.type == "aprilgrid":
        generate_aprilgrid(out_dir, args.cols, args.rows, args.size_mm, args.spacing, args.dpi)
    else:
        generate_checkerboard(out_dir, args.cols, args.rows, args.size_mm, args.dpi)


if __name__ == "__main__":
    main()
