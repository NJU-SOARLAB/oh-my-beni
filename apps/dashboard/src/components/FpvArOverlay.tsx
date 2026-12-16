import React, { useEffect, useRef } from "react";
import type { MappingStatePayload } from "../api";

export type FpvArMode = "ar_overlay" | "erase_mask" | "off";

interface FpvArOverlayProps {
  state: MappingStatePayload | null;
  camera: "main" | "stereo";
  /** Decoded camera frame dimensions reported by LiveCameraView (`onFrameSize`). */
  frameSize: { w: number; h: number };
  mode: FpvArMode;
  opacity: number;
  selectedFrontierIndex: number;
}

// Calibrated MONDO Beni OV50H main RGB camera intrinsics & extrinsics relative to cam0rect
// (mirrors `datasets/slam-20261208-065250_euroc/rgb_calib.yaml` and `coverage_mapper.rs`)
const MAIN_CALIB_W = 960;
const MAIN_CALIB_H = 720;
const MAIN_FX = 475.33528272502826;
const MAIN_FY = 473.8906139347369;
const MAIN_CX = 462.81978004741467;
const MAIN_CY = 367.50118942237833;
const MAIN_D = [
  0.0492856924639177,
  -0.07615889791214454,
  -0.0014094553834645086,
  -0.004042974634858554,
  0.0,
];
const R_MAIN_CAM0 = [
  [0.9993762525058689, 0.013383735344073552, 0.03267998708025218],
  [-0.021279597013495185, 0.9667541061319672, 0.25482087243380286],
  [-0.028183056581373496, -0.25535734550864403, 0.9664358961754836],
];
const T_MAIN_CAM0 = [-0.01177510390040516, 0.07573943730994939, -0.04441818312664523];

// Calibrated MONDO Beni SC035HGS left fisheye camera (mirrors `stereo_calib.yaml`)
const STEREO_CALIB_W = 640;
const STEREO_CALIB_H = 480;
const LEFT_FX = 257.8599469255396;
const LEFT_FY = 257.8697994176363;
const LEFT_CX = 329.8460736072344;
const LEFT_CY = 231.55880344216126;
const LEFT_D = [
  0.2833963406241735,
  -0.0914563624929022,
  0.010359416240877689,
  -0.012984890104602553,
];

interface CameraProjectionCtx {
  px: number;
  py: number;
  pz: number;
  // Rows of R_world_to_body = R(roll, pitch, yaw)^T
  r00: number;
  r01: number;
  r02: number;
  r10: number;
  r11: number;
  r12: number;
  r20: number;
  r21: number;
  r22: number;
  cosG: number;
  sinG: number;
  hasGimbalYaw: boolean;
  camera: "main" | "stereo";
  // Active rendered video rectangle inside canvas CSS pixels
  drawX: number;
  drawY: number;
  drawW: number;
  drawH: number;
}

function buildProjectionCtx(
  pose: MappingStatePayload["pose"],
  camera: "main" | "stereo",
  canvasW: number,
  canvasH: number,
  frameSize: { w: number; h: number },
): CameraProjectionCtx {
  const cr = Math.cos(pose.roll);
  const sr = Math.sin(pose.roll);
  const cp = Math.cos(pose.pitch);
  const sp = Math.sin(pose.pitch);
  const cy = Math.cos(pose.yaw);
  const sy = Math.sin(pose.yaw);

  // R_body_to_world = Rz(yaw) * Ry(pitch) * Rx(roll)
  const b2w00 = cy * cp;
  const b2w01 = cy * sp * sr - sy * cr;
  const b2w02 = cy * sp * cr + sy * sr;
  const b2w10 = sy * cp;
  const b2w11 = sy * sp * sr + cy * cr;
  const b2w12 = sy * sp * cr - cy * sr;
  const b2w20 = -sp;
  const b2w21 = cp * sr;
  const b2w22 = cp * cr;

  // Compute exact `fit="contain"` image rectangle matching LiveCameraView
  const bw = frameSize.w > 0 ? frameSize.w : camera === "main" ? MAIN_CALIB_W : STEREO_CALIB_W;
  const bh = frameSize.h > 0 ? frameSize.h : camera === "main" ? MAIN_CALIB_H : STEREO_CALIB_H * 2;
  const scale = Math.min(canvasW / bw, canvasH / bh);
  const dw = bw * scale;
  const dh = bh * scale;
  const dx = (canvasW - dw) * 0.5;
  const dy = (canvasH - dh) * 0.5;
  // For stacked 640x960 stereo frames, project AR onto the top eye (left camera)
  const effDrawH = camera === "stereo" && bh >= 900 && bh > bw ? dh * 0.5 : dh;

  const gYaw = pose.gimbal_yaw || 0;
  return {
    px: pose.x,
    py: pose.y,
    pz: pose.z,
    // Transpose of R_body_to_world -> R_world_to_body
    r00: b2w00,
    r01: b2w10,
    r02: b2w20,
    r10: b2w01,
    r11: b2w11,
    r12: b2w21,
    r20: b2w02,
    r21: b2w12,
    r22: b2w22,
    cosG: Math.cos(gYaw),
    sinG: Math.sin(gYaw),
    hasGimbalYaw: Math.abs(gYaw) > 0.015,
    camera,
    drawX: dx,
    drawY: dy,
    drawW: dw,
    drawH: effDrawH,
  };
}

/**
 * Project a REP-103 world point `(wx, wy, wz)` into canvas CSS pixels `(sx, sy)` and depth `zm`.
 * Returns `null` if behind camera or severely outside FOV.
 */
function projectWorldPoint(
  ctx: CameraProjectionCtx,
  wx: number,
  wy: number,
  wz: number,
  allowOffscreenMargin = false,
): { sx: number; sy: number; depth: number; inFrame: boolean } | null {
  const dx = wx - ctx.px;
  const dy = wy - ctx.py;
  const dz = wz - ctx.pz;

  // World -> Beni REP-103 body (+X fwd, +Y left, +Z up)
  const bx = ctx.r00 * dx + ctx.r01 * dy + ctx.r02 * dz;
  const by = ctx.r10 * dx + ctx.r11 * dy + ctx.r12 * dz;
  const bz = ctx.r20 * dx + ctx.r21 * dy + ctx.r22 * dz;

  // Inverse of `p_body = [zc + 0.06, -xc + 0.03, -yc + 0.20]` -> cam0rect (+X right, +Y down, +Z fwd)
  const xc = 0.03 - by;
  const yc = 0.2 - bz;
  const zc = bx - 0.06;

  if (ctx.camera === "stereo") {
    if (zc <= 0.14) return null;
    const a = xc / zc;
    const b = yc / zc;
    const r = Math.hypot(a, b);
    let xd = a;
    let yd = b;
    if (r > 1e-6) {
      const theta = Math.atan(r);
      const t2 = theta * theta;
      const thetaD =
        theta * (1 + LEFT_D[0] * t2 + LEFT_D[1] * t2 * t2 + LEFT_D[2] * t2 * t2 * t2 + LEFT_D[3] * t2 * t2 * t2 * t2);
      const s = thetaD / r;
      xd = a * s;
      yd = b * s;
    }
    const uNorm = (LEFT_FX * xd + LEFT_CX) / STEREO_CALIB_W;
    const vNorm = (LEFT_FY * yd + LEFT_CY) / STEREO_CALIB_H;
    const inFrame = uNorm >= 0 && uNorm <= 1 && vNorm >= 0 && vNorm <= 1;
    if (!inFrame && !allowOffscreenMargin) return null;
    if (uNorm < -0.5 || uNorm > 1.5 || vNorm < -0.5 || vNorm > 1.5) return null;
    return {
      sx: ctx.drawX + uNorm * ctx.drawW,
      sy: ctx.drawY + vNorm * ctx.drawH,
      depth: zc,
      inFrame,
    };
  }

  // Main RGB camera: cam0rect -> gimbal-zero main -> apply live gimbal_yaw
  const x0 = R_MAIN_CAM0[0][0] * xc + R_MAIN_CAM0[0][1] * yc + R_MAIN_CAM0[0][2] * zc + T_MAIN_CAM0[0];
  const y0 = R_MAIN_CAM0[1][0] * xc + R_MAIN_CAM0[1][1] * yc + R_MAIN_CAM0[1][2] * zc + T_MAIN_CAM0[1];
  const z0 = R_MAIN_CAM0[2][0] * xc + R_MAIN_CAM0[2][1] * yc + R_MAIN_CAM0[2][2] * zc + T_MAIN_CAM0[2];

  let xm = x0;
  const ym = y0;
  let zm = z0;
  if (ctx.hasGimbalYaw) {
    xm = x0 * ctx.cosG + z0 * ctx.sinG;
    zm = -x0 * ctx.sinG + z0 * ctx.cosG;
  }
  if (zm <= 0.16) return null;

  const xn = xm / zm;
  const yn = ym / zm;
  const r2 = xn * xn + yn * yn;
  if (r2 > 3.2) return null;
  const r4 = r2 * r2;
  const radial = 1 + MAIN_D[0] * r2 + MAIN_D[1] * r4;
  const xd = xn * radial + 2 * MAIN_D[2] * xn * yn + MAIN_D[3] * (r2 + 2 * xn * xn);
  const yd = yn * radial + MAIN_D[2] * (r2 + 2 * yn * yn) + 2 * MAIN_D[3] * xn * yn;

  const uNorm = (MAIN_FX * xd + MAIN_CX) / MAIN_CALIB_W;
  const vNorm = (MAIN_FY * yd + MAIN_CY) / MAIN_CALIB_H;
  const inFrame = uNorm >= 0 && uNorm <= 1 && vNorm >= 0 && vNorm <= 1;
  if (!inFrame && !allowOffscreenMargin) return null;
  if (uNorm < -0.45 || uNorm > 1.45 || vNorm < -0.45 || vNorm > 1.45) return null;

  return {
    sx: ctx.drawX + uNorm * ctx.drawW,
    sy: ctx.drawY + vNorm * ctx.drawH,
    depth: zm,
    inFrame,
  };
}

function countBits8(mask: number): number {
  let m = mask & 0xff;
  let c = 0;
  while (m) {
    c += m & 1;
    m >>= 1;
  }
  return c;
}

export const FpvArOverlay: React.FC<FpvArOverlayProps> = ({
  state,
  camera,
  frameSize,
  mode,
  opacity,
  selectedFrontierIndex,
}) => {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;

    const render = () => {
      const rect = canvas.getBoundingClientRect();
      if (rect.width < 2 || rect.height < 2) return;
      const dpr = Math.min(window.devicePixelRatio || 1, 2);
      const cw = Math.round(rect.width * dpr);
      const ch = Math.round(rect.height * dpr);
      if (canvas.width !== cw || canvas.height !== ch) {
        canvas.width = cw;
        canvas.height = ch;
      }
      const g = canvas.getContext("2d");
      if (!g) return;
      g.setTransform(dpr, 0, 0, dpr, 0, 0);
      g.clearRect(0, 0, rect.width, rect.height);

      if (mode === "off" || !state) return;

      const proj = buildProjectionCtx(state.pose, camera, rect.width, rect.height, frameSize);
      const op = Math.max(0.15, Math.min(1, opacity));
      const maxRange = state.config.profile === "outdoor" ? 9.0 : 5.2;

      // Clip all floor/surface overlays strictly to the live video image region
      g.save();
      g.beginPath();
      g.rect(proj.drawX, proj.drawY, proj.drawW, proj.drawH);
      g.clip();

      if (mode === "ar_overlay") {
        // 1. AR Floor Coverage Quads (world z = 0)
        const cs = state.config.cell_size_m;
        const pad = cs * 0.04;
        const rx = state.pose.x;
        const ry = state.pose.y;
        const maxRangeSq = maxRange * maxRange;

        for (let i = 0; i < state.cells.length; i++) {
          const [ix, iy, status, dirMask] = state.cells[i];
          const cx = (ix + 0.5) * cs;
          const cy = (iy + 0.5) * cs;
          const d2 = (cx - rx) * (cx - rx) + (cy - ry) * (cy - ry);
          if (d2 > maxRangeSq || d2 < 0.04) continue;

          const x0 = ix * cs + pad;
          const x1 = (ix + 1) * cs - pad;
          const y0 = iy * cs + pad;
          const y1 = (iy + 1) * cs - pad;

          const p0 = projectWorldPoint(proj, x0, y0, 0, true);
          const p1 = projectWorldPoint(proj, x1, y0, 0, true);
          const p2 = projectWorldPoint(proj, x1, y1, 0, true);
          const p3 = projectWorldPoint(proj, x0, y1, 0, true);
          if (!p0 || !p1 || !p2 || !p3) continue;
          if (!p0.inFrame && !p1.inFrame && !p2.inFrame && !p3.inFrame) continue;

          let fill: string;
          let stroke: string;
          if (status === 2) {
            fill = `rgba(16, 185, 129, ${(0.22 * op).toFixed(3)})`;
            stroke = `rgba(52, 211, 153, ${(0.34 * op).toFixed(3)})`;
          } else if (status === 3) {
            fill = `rgba(244, 63, 94, ${(0.24 * op).toFixed(3)})`;
            stroke = `rgba(251, 113, 133, ${(0.38 * op).toFixed(3)})`;
          } else if (countBits8(dirMask) >= 2) {
            fill = `rgba(56, 189, 248, ${(0.2 * op).toFixed(3)})`;
            stroke = `rgba(56, 189, 248, ${(0.34 * op).toFixed(3)})`;
          } else {
            fill = `rgba(245, 158, 11, ${(0.24 * op).toFixed(3)})`;
            stroke = `rgba(251, 191, 36, ${(0.42 * op).toFixed(3)})`;
          }

          g.beginPath();
          g.moveTo(p0.sx, p0.sy);
          g.lineTo(p1.sx, p1.sy);
          g.lineTo(p2.sx, p2.sy);
          g.lineTo(p3.sx, p3.sy);
          g.closePath();
          g.fillStyle = fill;
          g.fill();
          g.strokeStyle = stroke;
          g.lineWidth = 0.85;
          g.stroke();
        }

        // 2. AR 3D Surface Points colored by modeling status (green = multi-view done, sky = 2 views, amber = 1 view)
        const vs = state.config.voxel_size_m;
        const voxStep = Math.max(1, Math.floor(state.voxels.length / 4200));
        for (let i = 0; i < state.voxels.length; i += voxStep) {
          const [vx, vy, vz, status, dirMask] = state.voxels[i];
          const wx = (vx + 0.5) * vs;
          const wy = (vy + 0.5) * vs;
          const wz = (vz + 0.5) * vs;
          const d2 = (wx - rx) * (wx - rx) + (wy - ry) * (wy - ry);
          if (d2 > maxRangeSq || d2 < 0.09) continue;

          const pt = projectWorldPoint(proj, wx, wy, wz, false);
          if (!pt) continue;

          const rad = Math.max(1.8, Math.min(4.6, 5.2 / Math.max(0.6, pt.depth)));
          if (status === 2) {
            g.fillStyle = `rgba(52, 211, 153, ${(0.72 * op).toFixed(3)})`;
          } else if (countBits8(dirMask) >= 2) {
            g.fillStyle = `rgba(56, 189, 248, ${(0.66 * op).toFixed(3)})`;
          } else {
            g.fillStyle = `rgba(251, 191, 36, ${(0.68 * op).toFixed(3)})`;
          }
          g.beginPath();
          g.arc(pt.sx, pt.sy, rad, 0, Math.PI * 2);
          g.fill();
        }
      } else if (mode === "erase_mask") {
        // Erase-style scan grid (like Polycam / LiDAR Scanner):
        // Unscanned screen tiles show soft diagonal hatch; well-modeled tiles wipe completely clear!
        const COLS = 20;
        const ROWS = 14;
        const modeledHits = new Uint16Array(COLS * ROWS);
        const partialHits = new Uint16Array(COLS * ROWS);

        const rx = state.pose.x;
        const ry = state.pose.y;
        const maxRangeSq = maxRange * maxRange;

        const stampBucket = (sx: number, sy: number, status: number, weight: number) => {
          const c = Math.floor(((sx - proj.drawX) / proj.drawW) * COLS);
          const r = Math.floor(((sy - proj.drawY) / proj.drawH) * ROWS);
          if (c < 0 || c >= COLS || r < 0 || r >= ROWS) return;
          const idx = r * COLS + c;
          if (status === 2) modeledHits[idx] += weight;
          else partialHits[idx] += weight;
        };

        // Accumulate floor cells
        const cs = state.config.cell_size_m;
        for (let i = 0; i < state.cells.length; i++) {
          const [ix, iy, status] = state.cells[i];
          const wx = (ix + 0.5) * cs;
          const wy = (iy + 0.5) * cs;
          const d2 = (wx - rx) * (wx - rx) + (wy - ry) * (wy - ry);
          if (d2 > maxRangeSq || d2 < 0.06) continue;
          const pt = projectWorldPoint(proj, wx, wy, 0.02, false);
          if (pt) stampBucket(pt.sx, pt.sy, status, 2);
        }

        // Accumulate 3D surface voxels (tables, chairs, walls)
        const vs = state.config.voxel_size_m;
        const voxStep = Math.max(1, Math.floor(state.voxels.length / 5500));
        for (let i = 0; i < state.voxels.length; i += voxStep) {
          const [vx, vy, vz, status] = state.voxels[i];
          const wx = (vx + 0.5) * vs;
          const wy = (vy + 0.5) * vs;
          const wz = (vz + 0.5) * vs;
          const d2 = (wx - rx) * (wx - rx) + (wy - ry) * (wy - ry);
          if (d2 > maxRangeSq || d2 < 0.09) continue;
          const pt = projectWorldPoint(proj, wx, wy, wz, false);
          if (pt) stampBucket(pt.sx, pt.sy, status, 1);
        }

        const tileW = proj.drawW / COLS;
        const tileH = proj.drawH / ROWS;

        for (let r = 0; r < ROWS; r++) {
          for (let c = 0; c < COLS; c++) {
            const idx = r * COLS + c;
            const tx = proj.drawX + c * tileW;
            const ty = proj.drawY + r * tileH;
            const mCnt = modeledHits[idx];
            const pCnt = partialHits[idx];

            if (mCnt >= 2) {
              // Fully modeled -> wiped clean (just a faint green completion tick on corner)
              g.strokeStyle = `rgba(16, 185, 129, ${(0.2 * op).toFixed(3)})`;
              g.lineWidth = 0.8;
              g.strokeRect(tx + 1, ty + 1, tileW - 2, tileH - 2);
            } else if (pCnt >= 1 || mCnt === 1) {
              // Under-observed (1-2 angles) -> soft amber tile reminding you to orbit to another side
              g.fillStyle = `rgba(245, 158, 11, ${(0.2 * op).toFixed(3)})`;
              g.fillRect(tx + 1, ty + 1, tileW - 2, tileH - 2);
              g.strokeStyle = `rgba(251, 191, 36, ${(0.35 * op).toFixed(3)})`;
              g.lineWidth = 0.8;
              g.strokeRect(tx + 1, ty + 1, tileW - 2, tileH - 2);
            } else if (r >= 2) {
              // Completely unscanned (skip top 2 ceiling rows) -> soft cyan hatch
              g.fillStyle = `rgba(14, 165, 233, ${(0.18 * op).toFixed(3)})`;
              g.fillRect(tx + 1, ty + 1, tileW - 2, tileH - 2);
              g.strokeStyle = `rgba(56, 189, 248, ${(0.32 * op).toFixed(3)})`;
              g.lineWidth = 0.8;
              g.beginPath();
              g.moveTo(tx + 2, ty + tileH - 2);
              g.lineTo(tx + tileW - 2, ty + 2);
              g.stroke();
            }
          }
        }
      }

      // 3. AR Floating Blind-Spot Beacons (drawn in BOTH ar_overlay and erase_mask!)
      const frontiers = state.frontiers ?? [];
      const activeIdx =
        frontiers.length > 0
          ? Math.min(Math.max(0, selectedFrontierIndex), frontiers.length - 1)
          : -1;
      let leftEdgeSlots = 0;
      let rightEdgeSlots = 0;

      for (let i = 0; i < Math.min(frontiers.length, 4); i++) {
        const f = frontiers[i];
        const isSel = i === activeIdx;
        const accent = isSel ? "#22d3ee" : "#fbbf24";
        const bg = isSel ? "rgba(8, 47, 73, 0.86)" : "rgba(32, 23, 8, 0.8)";

        const pTop = projectWorldPoint(proj, f.x, f.y, 0.36, false);
        const pFloor = projectWorldPoint(proj, f.x, f.y, 0.02, true);

        if (pTop && pTop.inFrame) {
          // Draw vertical dashed stem to floor + pulsing target diamond + floating label
          if (pFloor) {
            g.save();
            g.setLineDash([4, 3]);
            g.strokeStyle = accent;
            g.lineWidth = isSel ? 2 : 1.3;
            g.beginPath();
            g.moveTo(pTop.sx, pTop.sy + 8);
            g.lineTo(pFloor.sx, pFloor.sy);
            g.stroke();
            g.restore();

            g.beginPath();
            g.ellipse(pFloor.sx, pFloor.sy, isSel ? 12 : 8, isSel ? 5 : 3.5, 0, 0, Math.PI * 2);
            g.strokeStyle = accent;
            g.lineWidth = isSel ? 2 : 1.4;
            g.stroke();
          }

          // Diamond pin
          const s = isSel ? 8 : 6;
          g.beginPath();
          g.moveTo(pTop.sx, pTop.sy - s);
          g.lineTo(pTop.sx + s, pTop.sy);
          g.lineTo(pTop.sx, pTop.sy + s);
          g.lineTo(pTop.sx - s, pTop.sy);
          g.closePath();
          g.fillStyle = accent;
          g.fill();

          // Tag pill
          const label = `#${i + 1} 补拍 · ${f.dist_m.toFixed(1)}m (${f.sector_count}视角)`;
          g.font = isSel ? "600 11.5px ui-monospace, SFMono-Regular, monospace" : "500 10.5px ui-monospace, monospace";
          const tw = g.measureText(label).width + 14;
          const th = 20;
          const bx = Math.max(proj.drawX + 6, Math.min(proj.drawX + proj.drawW - tw - 6, pTop.sx - tw * 0.5));
          const by = Math.max(proj.drawY + 42, pTop.sy - s - th - 6);

          g.fillStyle = bg;
          g.strokeStyle = accent;
          g.lineWidth = isSel ? 1.5 : 1;
          g.beginPath();
          g.roundRect(bx, by, tw, th, 6);
          g.fill();
          g.stroke();

          g.fillStyle = "#f8fafc";
          g.textAlign = "center";
          g.textBaseline = "middle";
          g.fillText(label, bx + tw * 0.5, by + th * 0.5 + 0.5);
        } else if (isSel || i < 2) {
          // Off-screen blind-spot edge indicator clamped to left/right edge of active video
          const isLeft = f.rel_bearing_deg >= 0;
          const slot = isLeft ? leftEdgeSlots++ : rightEdgeSlots++;
          const label = isLeft
            ? `◀ #${i + 1} ${f.dist_m.toFixed(1)}m`
            : `#${i + 1} ${f.dist_m.toFixed(1)}m ▶`;
          g.font = "600 11px ui-monospace, SFMono-Regular, monospace";
          const tw = g.measureText(label).width + 14;
          const th = 22;
          const bx = isLeft ? proj.drawX + 8 : proj.drawX + proj.drawW - tw - 8;
          const by = proj.drawY + proj.drawH * 0.42 + slot * 28;

          g.fillStyle = bg;
          g.strokeStyle = accent;
          g.lineWidth = isSel ? 1.6 : 1;
          g.beginPath();
          g.roundRect(bx, by, tw, th, 999);
          g.fill();
          g.stroke();

          g.fillStyle = accent;
          g.textAlign = "center";
          g.textBaseline = "middle";
          g.fillText(label, bx + tw * 0.5, by + th * 0.5 + 0.5);
        }
      }

      g.restore();
    };

    render();
    const ro = new ResizeObserver(render);
    ro.observe(canvas);
    return () => ro.disconnect();
  }, [state, camera, frameSize, mode, opacity, selectedFrontierIndex]);

  if (mode === "off") return null;

  return <canvas ref={canvasRef} className="mapping-fpv-ar-canvas" aria-hidden="true" />;
};
