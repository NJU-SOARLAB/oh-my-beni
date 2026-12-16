import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  instanceVividCss,
  roomContourColor,
  type FmragLiveSceneState,
  type FmragRoom,
  type FmragSurfelDelta,
  type FmragVioStatus,
} from "./fmrag3dTypes";
import { type FocusRequest } from "./Fmrag3DRoomCanvas";

interface FmragBevElevationCanvasProps {
  scene: FmragLiveSceneState;
  surfelQueueRef: React.MutableRefObject<FmragSurfelDelta[]>;
  surfelTick: number;
  resetEpoch: number;
  selectedEntityUid: string | null;
  selectedRoomUid: string | null;
  highlightedUids: Set<string>;
  focusRequest: FocusRequest | null;
  vioStatus?: FmragVioStatus | null;
  sessionLive?: boolean;
  liveFps?: number;
  frontendFps?: number;
  onSelectEntity: (uid: string | null) => void;
  onSelectRoom: (uid: string | null) => void;
}

const MAX_SURFELS = 450_000;
const STRUCT_LABELS = new Set([
  "wall",
  "floor",
  "ceiling",
  "indoor wall",
  "wood floor",
  "tile floor",
  "tile wall",
]);

function decodeBase64Bytes(b64: string): Uint8Array {
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

function niceStep(span: number, targetTicks = 6): number {
  const raw = Math.max(1e-4, span / Math.max(2, targetTicks));
  const pow = Math.pow(10, Math.floor(Math.log10(raw)));
  const frac = raw / pow;
  if (frac <= 1.2) return 1 * pow;
  if (frac <= 2.5) return 2 * pow;
  if (frac <= 5.5) return 5 * pow;
  return 10 * pow;
}

function pointInPolygon(x: number, y: number, poly: Array<[number, number]>): boolean {
  let inside = false;
  for (let i = 0, j = poly.length - 1; i < poly.length; j = i++) {
    const [xi, yi] = poly[i];
    const [xj, yj] = poly[j];
    const intersect = yi > y !== yj > y && x < ((xj - xi) * (y - yi)) / (yj - yi + 1e-12) + xi;
    if (intersect) inside = !inside;
  }
  return inside;
}

function drawRoundedRect(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  w: number,
  h: number,
  r: number,
): void {
  const rr = Math.min(r, w * 0.5, h * 0.5);
  ctx.beginPath();
  ctx.moveTo(x + rr, y);
  ctx.lineTo(x + w - rr, y);
  ctx.quadraticCurveTo(x + w, y, x + w, y + rr);
  ctx.lineTo(x + w, y + h - rr);
  ctx.quadraticCurveTo(x + w, y + h, x + w - rr, y + h);
  ctx.lineTo(x + rr, y + h);
  ctx.quadraticCurveTo(x, y + h, x, y + h - rr);
  ctx.lineTo(x, y + rr);
  ctx.quadraticCurveTo(x, y, x + rr, y);
  ctx.closePath();
}

function packAbgr(r: number, g: number, b: number, a = 240): number {
  return ((a & 0xff) << 24) | ((b & 0xff) << 16) | ((g & 0xff) << 8) | (r & 0xff);
}

function stamp2x2(buf32: Uint32Array, w: number, h: number, px: number, py: number, abgr: number): void {
  if (px < 0 || py < 0 || px >= w || py >= h) return;
  const idx = py * w + px;
  buf32[idx] = abgr;
  if (px + 1 < w) buf32[idx + 1] = abgr;
  if (py + 1 < h) {
    buf32[idx + w] = abgr;
    if (px + 1 < w) buf32[idx + w + 1] = abgr;
  }
}

interface ViewState {
  centerX: number;
  centerY: number;
  pxPerM: number;
  zMin: number;
  zMax: number;
}

interface OffscreenRaster {
  canvas: HTMLCanvasElement;
  ctx: CanvasRenderingContext2D;
  imgData: ImageData;
  buf32: Uint32Array;
  w: number;
  h: number;
}

function ensureRaster(
  ref: React.MutableRefObject<OffscreenRaster | null>,
  targetW: number,
  targetH: number,
): OffscreenRaster | null {
  const w = Math.max(1, Math.floor(targetW));
  const h = Math.max(1, Math.floor(targetH));
  const cur = ref.current;
  if (cur && cur.w === w && cur.h === h) return cur;
  if (typeof document === "undefined") return null;
  const canvas = cur?.canvas ?? document.createElement("canvas");
  canvas.width = w;
  canvas.height = h;
  const ctx = canvas.getContext("2d");
  if (!ctx) return null;
  const imgData = ctx.createImageData(w, h);
  const buf32 = new Uint32Array(imgData.data.buffer);
  const next: OffscreenRaster = { canvas, ctx, imgData, buf32, w, h };
  ref.current = next;
  return next;
}

export const FmragBevElevationCanvas: React.FC<FmragBevElevationCanvasProps> = ({
  scene,
  surfelQueueRef,
  surfelTick,
  resetEpoch,
  selectedEntityUid,
  selectedRoomUid,
  highlightedUids,
  focusRequest,
  vioStatus,
  sessionLive = false,
  liveFps = 0,
  frontendFps = 0,
  onSelectEntity,
  onSelectRoom,
}) => {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const bevRasterRef = useRef<OffscreenRaster | null>(null);
  const elevRasterRef = useRef<OffscreenRaster | null>(null);

  const [colorMode, setColorMode] = useState<"semantic" | "rgb">("semantic");
  const [showStructures, setShowStructures] = useState<boolean>(false);
  const [showLabels, setShowLabels] = useState<boolean>(true);
  const [autoFollow, setAutoFollow] = useState<boolean>(true);
  const [renderedPoints, setRenderedPoints] = useState<number>(0);

  const autoFollowRef = useRef(autoFollow);
  autoFollowRef.current = autoFollow;

  // World-space surfel buffers (ROS/FM-RAG world coordinates: X, Y, Z-up)
  const bufRef = useRef<{
    xyz: Float32Array;
    rgb: Uint8Array;
    instRgb: Uint8Array;
    isStruct: Uint8Array;
    hasInstRgb: boolean;
    count: number;
    epoch: number;
    trail: Array<[number, number, number]>;
    robotPose: { x: number; y: number; yaw: number } | null;
    minX: number;
    maxX: number;
    minY: number;
    maxY: number;
    minZ: number;
    maxZ: number;
  }>({
    xyz: new Float32Array(MAX_SURFELS * 3),
    rgb: new Uint8Array(MAX_SURFELS * 3),
    instRgb: new Uint8Array(MAX_SURFELS * 3),
    isStruct: new Uint8Array(MAX_SURFELS),
    hasInstRgb: false,
    count: 0,
    epoch: -1,
    trail: [],
    robotPose: null,
    minX: Infinity,
    maxX: -Infinity,
    minY: Infinity,
    maxY: -Infinity,
    minZ: Infinity,
    maxZ: -Infinity,
  });

  const viewRef = useRef<ViewState>({
    centerX: 0,
    centerY: 0,
    pxPerM: 36,
    zMin: -0.6,
    zMax: 2.8,
  });
  const hasAutoFitRef = useRef<boolean>(false);
  const hitRegionsRef = useRef<{
    entities: Array<{ uid: string; x0: number; y0: number; x1: number; y1: number }>;
    rooms: Array<{ uid: string; polyPx: Array<[number, number]> }>;
  }>({ entities: [], rooms: [] });
  const dragRef = useRef<{
    active: boolean;
    moved: boolean;
    startX: number;
    startY: number;
    lastX: number;
    lastY: number;
  }>({ active: false, moved: false, startX: 0, startY: 0, lastX: 0, lastY: 0 });
  const drawScheduledRef = useRef<number | null>(null);

  const computeSceneBounds = useCallback(() => {
    const buf = bufRef.current;
    let minX = Infinity;
    let maxX = -Infinity;
    let minY = Infinity;
    let maxY = -Infinity;
    let minZ = Infinity;
    let maxZ = -Infinity;

    if (buf.count > 0) {
      const step = Math.max(1, Math.floor(buf.count / 1200));
      const xs: number[] = [];
      const ys: number[] = [];
      const zs: number[] = [];
      for (let i = 0; i < buf.count; i += step) {
        xs.push(buf.xyz[i * 3]);
        ys.push(buf.xyz[i * 3 + 1]);
        zs.push(buf.xyz[i * 3 + 2]);
      }
      xs.sort((a, b) => a - b);
      ys.sort((a, b) => a - b);
      zs.sort((a, b) => a - b);
      const lo = Math.floor(xs.length * 0.02);
      const hi = Math.max(lo, Math.min(xs.length - 1, Math.floor(xs.length * 0.98)));
      minX = xs[lo];
      maxX = xs[hi];
      minY = ys[lo];
      maxY = ys[hi];
      minZ = zs[lo];
      maxZ = zs[hi];
    }

    if (buf.robotPose) {
      if (buf.robotPose.x - 1.2 < minX) minX = buf.robotPose.x - 1.2;
      if (buf.robotPose.x + 1.2 > maxX) maxX = buf.robotPose.x + 1.2;
      if (buf.robotPose.y - 1.2 < minY) minY = buf.robotPose.y - 1.2;
      if (buf.robotPose.y + 1.2 > maxY) maxY = buf.robotPose.y + 1.2;
    }

    for (const r of scene.rooms) {
      if (r.polygon && r.polygon.length >= 3) {
        for (const [x, y] of r.polygon) {
          if (x < minX) minX = x;
          if (x > maxX) maxX = x;
          if (y < minY) minY = y;
          if (y > maxY) maxY = y;
        }
      } else if (r.bbox_xy && r.bbox_xy.length >= 4) {
        minX = Math.min(minX, r.bbox_xy[0]);
        maxX = Math.max(maxX, r.bbox_xy[2]);
        minY = Math.min(minY, r.bbox_xy[1]);
        maxY = Math.max(maxY, r.bbox_xy[3]);
      }
    }
    for (const e of scene.entities) {
      const b0 = e.bbox_min;
      const b1 = e.bbox_max;
      if (b0 && b1) {
        minX = Math.min(minX, b0[0]);
        maxX = Math.max(maxX, b1[0]);
        minY = Math.min(minY, b0[1]);
        maxY = Math.max(maxY, b1[1]);
        minZ = Math.min(minZ, b0[2]);
        maxZ = Math.max(maxZ, b1[2]);
      } else {
        minX = Math.min(minX, e.centroid[0] - 0.3);
        maxX = Math.max(maxX, e.centroid[0] + 0.3);
        minY = Math.min(minY, e.centroid[1] - 0.3);
        maxY = Math.max(maxY, e.centroid[1] + 0.3);
        minZ = Math.min(minZ, e.centroid[2] - 0.3);
        maxZ = Math.max(maxZ, e.centroid[2] + 0.5);
      }
    }

    if (!Number.isFinite(minX)) {
      minX = -4;
      maxX = 4;
      minY = -4;
      maxY = 4;
    }
    const fz = Number.isFinite(scene.floor_z) ? scene.floor_z : Number.isFinite(minZ) ? minZ : -0.3;
    if (!Number.isFinite(minZ)) {
      minZ = fz - 0.35;
      maxZ = fz + 2.6;
    } else {
      minZ = Math.min(minZ, fz) - 0.25;
      maxZ = Math.max(maxZ, fz + 2.2) + 0.3;
    }

    return { minX, maxX, minY, maxY, minZ, maxZ };
  }, [scene]);

  const getPlotLayout = (w: number, h: number) => {
    const padL = 52;
    const padR = 18;
    const topBarH = 44;
    const bevTop = topBarH + 8;
    const gapH = 34;
    const padB = 34;
    const availH = Math.max(180, h - bevTop - gapH - padB);
    const elevH = Math.max(88, Math.min(148, Math.round(availH * 0.26)));
    const bevH = Math.max(110, availH - elevH);
    const plotW = Math.max(140, w - padL - padR);
    return {
      padL,
      padR,
      plotW,
      bevTop,
      bevH,
      elevTop: bevTop + bevH + gapH,
      elevH,
    };
  };

  const fitAll = useCallback(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const w = canvas.clientWidth || 720;
    const h = canvas.clientHeight || 520;
    const lay = getPlotLayout(w, h);
    const b = computeSceneBounds();
    const spanX = Math.max(3.5, b.maxX - b.minX);
    const spanY = Math.max(3.5, b.maxY - b.minY);
    const pxPerM = Math.max(
      4,
      Math.min(180, Math.min((lay.plotW * 0.88) / spanX, (lay.bevH * 0.86) / spanY)),
    );
    viewRef.current = {
      centerX: 0.5 * (b.minX + b.maxX),
      centerY: 0.5 * (b.minY + b.maxY),
      pxPerM,
      zMin: b.minZ,
      zMax: b.maxZ,
    };
  }, [computeSceneBounds]);

  const maybeExpandViewForFollow = useCallback(() => {
    if (!autoFollowRef.current) return;
    const canvas = canvasRef.current;
    if (!canvas) return;
    const w = canvas.clientWidth || 720;
    const h = canvas.clientHeight || 520;
    const lay = getPlotLayout(w, h);
    const b = computeSceneBounds();
    const v = viewRef.current;
    const halfW = (lay.plotW * 0.44) / Math.max(1, v.pxPerM);
    const halfH = (lay.bevH * 0.44) / Math.max(1, v.pxPerM);
    const outside =
      b.minX < v.centerX - halfW ||
      b.maxX > v.centerX + halfW ||
      b.minY < v.centerY - halfH ||
      b.maxY > v.centerY + halfH;
    if (!hasAutoFitRef.current || outside) {
      hasAutoFitRef.current = true;
      fitAll();
    } else {
      v.zMin = b.minZ;
      v.zMax = b.maxZ;
    }
  }, [computeSceneBounds, fitAll]);

  const draw = useCallback(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const w = Math.max(320, canvas.clientWidth);
    const h = Math.max(260, canvas.clientHeight);
    if (canvas.width !== Math.round(w * dpr) || canvas.height !== Math.round(h * dpr)) {
      canvas.width = Math.round(w * dpr);
      canvas.height = Math.round(h * dpr);
    }
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    ctx.save();
    ctx.scale(dpr, dpr);

    // 1. Background
    ctx.fillStyle = "#10111a";
    ctx.fillRect(0, 0, w, h);

    const lay = getPlotLayout(w, h);
    const v = viewRef.current;
    const bevCx = lay.padL + lay.plotW * 0.5;
    const bevCy = lay.bevTop + lay.bevH * 0.5;
    const worldToBevX = (x: number) => bevCx + (x - v.centerX) * v.pxPerM;
    const worldToBevY = (y: number) => bevCy - (y - v.centerY) * v.pxPerM;

    const xMinWorld = v.centerX - lay.plotW / (2 * v.pxPerM);
    const xMaxWorld = v.centerX + lay.plotW / (2 * v.pxPerM);
    const yMinWorld = v.centerY - lay.bevH / (2 * v.pxPerM);
    const yMaxWorld = v.centerY + lay.bevH / (2 * v.pxPerM);

    const zSpan = Math.max(1.2, v.zMax - v.zMin);
    const worldToElevY = (z: number) =>
      lay.elevTop + lay.elevH - ((z - v.zMin) / zSpan) * lay.elevH;

    // 2. Top Title & Metrics Header
    const isD2 = vioStatus?.source === "d2slam2" || scene.counts.rooms > 0;
    const titleMain = isD2
      ? "FM-RAG-Fusion + D2SLAM2 (SuperPoint FP16 + 4-DoF Loop PGO)"
      : vioStatus?.source === "openvins"
      ? "FM-RAG-Fusion + OpenVINS VIO"
      : "FM-RAG-Fusion · Semantic BEV + Elevation";
    const subMetrics = `Segmented Rooms: ${scene.counts.rooms} | Active Object Instances: ${scene.counts.objects} (Total Entities: ${scene.counts.entities})`;

    ctx.textAlign = "left";
    ctx.fillStyle = "#f1f5f9";
    ctx.font = "700 12.5px system-ui, -apple-system, sans-serif";
    ctx.fillText(titleMain, lay.padL, 18);
    ctx.fillStyle = "#cbd5e1";
    ctx.font = "600 11.5px ui-monospace, SFMono-Regular, Menlo, monospace";
    ctx.fillText(subMetrics, lay.padL, 35);

    // 3. Plot Panel Backgrounds
    ctx.fillStyle = "#141521";
    ctx.fillRect(lay.padL, lay.bevTop, lay.plotW, lay.bevH);
    ctx.fillRect(lay.padL, lay.elevTop, lay.plotW, lay.elevH);

    // 4. Synced Metric Gridlines
    const stepX = niceStep(xMaxWorld - xMinWorld, Math.max(4, Math.floor(lay.plotW / 95)));
    const stepY = niceStep(yMaxWorld - yMinWorld, Math.max(3, Math.floor(lay.bevH / 70)));
    const stepZ = niceStep(zSpan, 3);

    const xTicks: number[] = [];
    for (let x = Math.ceil(xMinWorld / stepX) * stepX; x <= xMaxWorld + 1e-6; x += stepX) {
      xTicks.push(Number(x.toFixed(4)));
    }
    const yTicks: number[] = [];
    for (let y = Math.ceil(yMinWorld / stepY) * stepY; y <= yMaxWorld + 1e-6; y += stepY) {
      yTicks.push(Number(y.toFixed(4)));
    }
    const zTicks: number[] = [];
    for (let z = Math.ceil(v.zMin / stepZ) * stepZ; z <= v.zMax + 1e-6; z += stepZ) {
      zTicks.push(Number(z.toFixed(4)));
    }

    ctx.save();
    ctx.beginPath();
    ctx.rect(lay.padL, lay.bevTop, lay.plotW, lay.bevH);
    ctx.clip();

    ctx.strokeStyle = "rgba(148, 163, 184, 0.14)";
    ctx.lineWidth = 1;
    ctx.setLineDash([3, 4]);
    for (const x of xTicks) {
      const px = worldToBevX(x);
      ctx.beginPath();
      ctx.moveTo(px, lay.bevTop);
      ctx.lineTo(px, lay.bevTop + lay.bevH);
      ctx.stroke();
    }
    for (const y of yTicks) {
      const py = worldToBevY(y);
      ctx.beginPath();
      ctx.moveTo(lay.padL, py);
      ctx.lineTo(lay.padL + lay.plotW, py);
      ctx.stroke();
    }
    ctx.setLineDash([]);

    // 5. BEV Room Polygons (fill)
    const roomPolysPx: Array<{ uid: string; polyPx: Array<[number, number]>; room: FmragRoom; color: string }> = [];
    scene.rooms.forEach((room, idx) => {
      const color = roomContourColor(idx);
      let poly: Array<[number, number]> = room.polygon && room.polygon.length >= 3 ? room.polygon : [];
      if (poly.length < 3 && room.bbox_xy && room.bbox_xy.length >= 4) {
        const [x0, y0, x1, y1] = room.bbox_xy;
        poly = [
          [x0, y0],
          [x1, y0],
          [x1, y1],
          [x0, y1],
        ];
      }
      if (poly.length < 3) return;
      const polyPx = poly.map(([wx, wy]) => [worldToBevX(wx), worldToBevY(wy)] as [number, number]);
      roomPolysPx.push({ uid: room.uid, polyPx, room, color });

      const isSel = selectedRoomUid === room.uid;
      const isHi = highlightedUids.has(room.uid);
      ctx.beginPath();
      ctx.moveTo(polyPx[0][0], polyPx[0][1]);
      for (let i = 1; i < polyPx.length; i++) ctx.lineTo(polyPx[i][0], polyPx[i][1]);
      ctx.closePath();
      ctx.fillStyle = color;
      ctx.globalAlpha = isSel || isHi ? 0.18 : 0.065;
      ctx.fill();
      ctx.globalAlpha = 1;
    });

    // 6. Fast ImageData Point Cloud Rasterization (BEV + Elevation simultaneously)
    const buf = bufRef.current;
    const floorZVal = Number.isFinite(scene.floor_z) ? scene.floor_z : -0.3;
    const bevRaster = ensureRaster(bevRasterRef, lay.plotW, lay.bevH);
    const elevRaster = ensureRaster(elevRasterRef, lay.plotW, lay.elevH);

    if (bevRaster && elevRaster && buf.count > 0) {
      bevRaster.buf32.fill(0);
      elevRaster.buf32.fill(0);
      const bw = bevRaster.w;
      const bh = bevRaster.h;
      const eh = elevRaster.h;
      const bevBuf32 = bevRaster.buf32;
      const elevBuf32 = elevRaster.buf32;
      const halfBw = bw * 0.5;
      const halfBh = bh * 0.5;
      const pxPerM = v.pxPerM;
      const cx = v.centerX;
      const cy = v.centerY;
      const zMin = v.zMin;
      const elevScale = eh / zSpan;
      const useInstRgb = buf.hasInstRgb && colorMode === "semantic";
      const hasRealFloor = scene.floors.length > 0 || scene.floor_z > -0.8;
      const hideFloorCeilLive = !buf.hasInstRgb && !showStructures && hasRealFloor;
      const hideStructOffline = buf.hasInstRgb && !showStructures;
      const floorCutLow = floorZVal + 0.14;
      const ceilCutHigh = floorZVal + 2.35;
      const stride = buf.count > 180_000 ? 2 : 1;

      for (let i = 0; i < buf.count; i += stride) {
        if (hideStructOffline && buf.isStruct[i] === 1) continue;
        const wx = buf.xyz[i * 3];
        const wy = buf.xyz[i * 3 + 1];
        const wz = buf.xyz[i * 3 + 2];
        if (hideFloorCeilLive && (wz < floorCutLow || wz > ceilCutHigh)) continue;

        const px = Math.round(halfBw + (wx - cx) * pxPerM);
        if (px < 0 || px >= bw) continue;

        let abgr: number;
        if (useInstRgb) {
          abgr = packAbgr(buf.instRgb[i * 3], buf.instRgb[i * 3 + 1], buf.instRgb[i * 3 + 2], 242);
        } else if (buf.hasInstRgb) {
          abgr = packAbgr(buf.rgb[i * 3], buf.rgb[i * 3 + 1], buf.rgb[i * 3 + 2], 240);
        } else {
          // Live RGB surfel stream: brighten slightly for crisp dark-canvas visibility
          const r = Math.min(255, Math.round(buf.rgb[i * 3] * 1.15 + 12));
          const g = Math.min(255, Math.round(buf.rgb[i * 3 + 1] * 1.15 + 12));
          const b = Math.min(255, Math.round(buf.rgb[i * 3 + 2] * 1.15 + 12));
          abgr = packAbgr(r, g, b, 232);
        }

        const py = Math.round(halfBh - (wy - cy) * pxPerM);
        if (py >= 0 && py < bh) {
          stamp2x2(bevBuf32, bw, bh, px, py, abgr);
        }

        const pz = Math.round(eh - (wz - zMin) * elevScale);
        if (pz >= 0 && pz < eh) {
          stamp2x2(elevBuf32, bw, eh, px, pz, abgr);
        }
      }

      bevRaster.ctx.putImageData(bevRaster.imgData, 0, 0);
      elevRaster.ctx.putImageData(elevRaster.imgData, 0, 0);
      ctx.drawImage(bevRaster.canvas, lay.padL, lay.bevTop, lay.plotW, lay.bevH);
    }

    // 7. Semantic Entity Footprints (vivid overlay on live stream OR when point cloud empty)
    const showFootprints = !buf.hasInstRgb || buf.count === 0;
    const entityHitList: Array<{ uid: string; x0: number; y0: number; x1: number; y1: number }> = [];
    for (const e of scene.entities) {
      const isStruct = e.is_structure || STRUCT_LABELS.has(e.label.toLowerCase().trim());
      if (!showStructures && isStruct && selectedEntityUid !== e.uid && !highlightedUids.has(e.uid)) {
        continue;
      }
      const isSel = selectedEntityUid === e.uid;
      const isHi = highlightedUids.has(e.uid);
      const b0 = e.bbox_min;
      const b1 = e.bbox_max;
      const x0 = worldToBevX(b0 ? b0[0] : e.centroid[0] - 0.22);
      const x1 = worldToBevX(b1 ? b1[0] : e.centroid[0] + 0.22);
      const y0 = worldToBevY(b1 ? b1[1] : e.centroid[1] + 0.22);
      const y1 = worldToBevY(b0 ? b0[1] : e.centroid[1] - 0.22);
      const bx = Math.min(x0, x1);
      const by = Math.min(y0, y1);
      const bwBox = Math.max(6, Math.abs(x1 - x0));
      const bhBox = Math.max(6, Math.abs(y1 - y0));

      entityHitList.push({
        uid: e.uid,
        x0: bx - 4,
        y0: by - 4,
        x1: bx + bwBox + 4,
        y1: by + bhBox + 4,
      });

      if (showFootprints && !isStruct) {
        const css = instanceVividCss(e.cid, false);
        ctx.fillStyle = css;
        ctx.globalAlpha = buf.count === 0 ? 0.5 : 0.22;
        ctx.fillRect(bx, by, bwBox, bhBox);
        ctx.globalAlpha = buf.count === 0 ? 0.92 : 0.72;
        ctx.strokeStyle = css;
        ctx.lineWidth = 1.25;
        ctx.strokeRect(bx, by, bwBox, bhBox);
        ctx.globalAlpha = 1;
      }

      if (isSel || isHi) {
        ctx.save();
        ctx.strokeStyle = isHi ? "#fb923c" : "#fbbf24";
        ctx.lineWidth = 2.4;
        ctx.shadowColor = isHi ? "rgba(251, 146, 60, 0.85)" : "rgba(251, 191, 36, 0.85)";
        ctx.shadowBlur = 10;
        ctx.strokeRect(bx, by, bwBox, bhBox);
        ctx.restore();
      }
    }
    hitRegionsRef.current = {
      entities: entityHitList,
      rooms: roomPolysPx.map((r) => ({ uid: r.uid, polyPx: r.polyPx })),
    };

    // 8. Room Contours (crisp outlines over point cloud)
    for (const item of roomPolysPx) {
      const isSel = selectedRoomUid === item.uid;
      const isHi = highlightedUids.has(item.uid);
      ctx.beginPath();
      ctx.moveTo(item.polyPx[0][0], item.polyPx[0][1]);
      for (let i = 1; i < item.polyPx.length; i++) {
        ctx.lineTo(item.polyPx[i][0], item.polyPx[i][1]);
      }
      ctx.closePath();
      ctx.strokeStyle = isHi ? "#fb923c" : item.color;
      ctx.lineWidth = isSel || isHi ? 3.2 : 2.2;
      ctx.stroke();
    }

    // 9. Trajectory Trail & Live Robot Heading Cone
    if (buf.trail.length >= 2) {
      ctx.beginPath();
      for (let i = 0; i < buf.trail.length; i++) {
        const px = worldToBevX(buf.trail[i][0]);
        const py = worldToBevY(buf.trail[i][1]);
        if (i === 0) ctx.moveTo(px, py);
        else ctx.lineTo(px, py);
      }
      ctx.strokeStyle = "rgba(249, 115, 22, 0.88)";
      ctx.lineWidth = 1.8;
      ctx.stroke();
    }
    if (buf.robotPose) {
      const rx = worldToBevX(buf.robotPose.x);
      const ry = worldToBevY(buf.robotPose.y);
      const yaw = buf.robotPose.yaw;
      ctx.save();
      ctx.translate(rx, ry);
      ctx.rotate(-yaw);
      ctx.beginPath();
      ctx.moveTo(0, 0);
      ctx.arc(0, 0, 26, -0.45, 0.45);
      ctx.closePath();
      ctx.fillStyle = "rgba(56, 189, 248, 0.28)";
      ctx.fill();
      ctx.beginPath();
      ctx.arc(0, 0, 5.5, 0, Math.PI * 2);
      ctx.fillStyle = "#f97316";
      ctx.fill();
      ctx.strokeStyle = "#ffffff";
      ctx.lineWidth = 1.6;
      ctx.stroke();
      ctx.restore();
    }

    // 10. Anti-Overlap Labels (Room Pills + Entity Pills)
    if (showLabels) {
      const occupied: Array<{ x0: number; y0: number; x1: number; y1: number }> = [];
      const overlaps = (x0: number, y0: number, x1: number, y1: number) => {
        for (const b of occupied) {
          if (x0 < b.x1 && x1 > b.x0 && y0 < b.y1 && y1 > b.y0) return true;
        }
        return false;
      };

      ctx.font = "700 10.5px system-ui, -apple-system, sans-serif";
      roomPolysPx.forEach((item) => {
        const rm = item.room;
        const label = `R${rm.id} (${rm.area_m2.toFixed(1)}m², ${rm.room_type || "unknown"})`;
        const tw = ctx.measureText(label).width;
        const pw = tw + 12;
        const ph = 18;
        let cx = worldToBevX(rm.centroid[0]);
        let cy = worldToBevY(rm.centroid[1]);
        cx = Math.max(lay.padL + pw * 0.5 + 6, Math.min(lay.padL + lay.plotW - pw * 0.5 - 6, cx));
        cy = Math.max(lay.bevTop + ph * 0.5 + 6, Math.min(lay.bevTop + lay.bevH - ph * 0.5 - 6, cy));
        const x0 = cx - pw * 0.5;
        const y0 = cy - ph * 0.5;
        occupied.push({ x0: x0 - 2, y0: y0 - 2, x1: x0 + pw + 2, y1: y0 + ph + 2 });

        drawRoundedRect(ctx, x0, y0, pw, ph, 5);
        ctx.fillStyle = item.color;
        ctx.globalAlpha = 0.92;
        ctx.fill();
        ctx.globalAlpha = 1;
        ctx.strokeStyle = "rgba(255, 255, 255, 0.85)";
        ctx.lineWidth = 1;
        ctx.stroke();

        ctx.fillStyle = "#ffffff";
        ctx.textAlign = "center";
        ctx.textBaseline = "middle";
        ctx.fillText(label, cx, cy + 0.5);
      });

      const rankedEntities = scene.entities
        .filter((e) => {
          const isStruct = e.is_structure || STRUCT_LABELS.has(e.label.toLowerCase().trim());
          return !isStruct || selectedEntityUid === e.uid || highlightedUids.has(e.uid);
        })
        .slice()
        .sort((a, b) => {
          const pa =
            (highlightedUids.has(a.uid) ? 10000 : 0) +
            (selectedEntityUid === a.uid ? 5000 : 0) +
            a.obs * 10 +
            Math.min(50, a.pts / 100);
          const pb =
            (highlightedUids.has(b.uid) ? 10000 : 0) +
            (selectedEntityUid === b.uid ? 5000 : 0) +
            b.obs * 10 +
            Math.min(50, b.pts / 100);
          return pb - pa;
        });

      ctx.font = "600 9.5px system-ui, -apple-system, sans-serif";
      let placedEntities = 0;
      for (const e of rankedEntities) {
        if (placedEntities >= 32) break;
        const isHi = highlightedUids.has(e.uid);
        const isSel = selectedEntityUid === e.uid;
        const px = worldToBevX(e.centroid[0]);
        const py = worldToBevY(e.centroid[1]);
        if (
          px < lay.padL + 16 ||
          px > lay.padL + lay.plotW - 16 ||
          py < lay.bevTop + 12 ||
          py > lay.bevTop + lay.bevH - 12
        ) {
          continue;
        }
        const text = e.label;
        const tw = ctx.measureText(text).width;
        const pw = tw + 8;
        const ph = 14;
        const x0 = px - pw * 0.5;
        const y0 = py - ph * 0.5;
        if (!isHi && !isSel && overlaps(x0, y0, x0 + pw, y0 + ph)) continue;
        occupied.push({ x0: x0 - 2, y0: y0 - 2, x1: x0 + pw + 2, y1: y0 + ph + 2 });
        placedEntities++;

        drawRoundedRect(ctx, x0, y0, pw, ph, 3.5);
        ctx.fillStyle = isHi
          ? "rgba(207, 92, 54, 0.94)"
          : isSel
          ? "rgba(245, 158, 11, 0.94)"
          : "rgba(15, 17, 26, 0.84)";
        ctx.fill();
        ctx.strokeStyle = isHi ? "#fed7aa" : isSel ? "#fef08a" : instanceVividCss(e.cid, false);
        ctx.lineWidth = isHi || isSel ? 1.4 : 0.9;
        ctx.stroke();

        ctx.fillStyle = isSel && !isHi ? "#111827" : "#e2e8f0";
        ctx.textAlign = "center";
        ctx.textBaseline = "middle";
        ctx.fillText(text, px, py + 0.5);
      }
    }

    ctx.restore(); // end BEV clip

    // 11. Side Elevation (X-Z Profile), locked pixel-for-pixel in X with BEV
    ctx.save();
    ctx.beginPath();
    ctx.rect(lay.padL, lay.elevTop, lay.plotW, lay.elevH);
    ctx.clip();

    ctx.strokeStyle = "rgba(148, 163, 184, 0.14)";
    ctx.lineWidth = 1;
    ctx.setLineDash([3, 4]);
    for (const x of xTicks) {
      const px = worldToBevX(x);
      ctx.beginPath();
      ctx.moveTo(px, lay.elevTop);
      ctx.lineTo(px, lay.elevTop + lay.elevH);
      ctx.stroke();
    }
    for (const z of zTicks) {
      const pz = worldToElevY(z);
      ctx.beginPath();
      ctx.moveTo(lay.padL, pz);
      ctx.lineTo(lay.padL + lay.plotW, pz);
      ctx.stroke();
    }
    ctx.setLineDash([]);

    if (elevRaster && buf.count > 0) {
      ctx.drawImage(elevRaster.canvas, lay.padL, lay.elevTop, lay.plotW, lay.elevH);
    }

    for (const e of scene.entities) {
      if (selectedEntityUid !== e.uid && !highlightedUids.has(e.uid)) continue;
      if (!e.bbox_min || !e.bbox_max) continue;
      const x0 = worldToBevX(e.bbox_min[0]);
      const x1 = worldToBevX(e.bbox_max[0]);
      const z0 = worldToElevY(e.bbox_max[2]);
      const z1 = worldToElevY(e.bbox_min[2]);
      ctx.strokeStyle = highlightedUids.has(e.uid) ? "#fb923c" : "#fbbf24";
      ctx.lineWidth = 2;
      ctx.strokeRect(
        Math.min(x0, x1),
        Math.min(z0, z1),
        Math.max(6, Math.abs(x1 - x0)),
        Math.max(6, Math.abs(z1 - z0)),
      );
    }

    const floorPy = worldToElevY(floorZVal);
    ctx.strokeStyle = "#4ade80";
    ctx.lineWidth = 1.6;
    ctx.setLineDash([6, 4]);
    ctx.beginPath();
    ctx.moveTo(lay.padL, floorPy);
    ctx.lineTo(lay.padL + lay.plotW, floorPy);
    ctx.stroke();
    ctx.setLineDash([]);

    const fLabel = `Floor Z=${floorZVal.toFixed(2)}m`;
    ctx.font = "600 10px ui-monospace, SFMono-Regular, Menlo, monospace";
    const fLw = ctx.measureText(fLabel).width + 32;
    const fLx = lay.padL + lay.plotW - fLw - 8;
    const fLy = lay.elevTop + 6;
    drawRoundedRect(ctx, fLx, fLy, fLw, 19, 5);
    ctx.fillStyle = "rgba(16, 17, 26, 0.88)";
    ctx.fill();
    ctx.strokeStyle = "rgba(148, 163, 184, 0.35)";
    ctx.lineWidth = 1;
    ctx.stroke();
    ctx.strokeStyle = "#4ade80";
    ctx.lineWidth = 1.5;
    ctx.setLineDash([4, 3]);
    ctx.beginPath();
    ctx.moveTo(fLx + 7, fLy + 9.5);
    ctx.lineTo(fLx + 22, fLy + 9.5);
    ctx.stroke();
    ctx.setLineDash([]);
    ctx.fillStyle = "#e2e8f0";
    ctx.textAlign = "left";
    ctx.textBaseline = "middle";
    ctx.fillText(fLabel, fLx + 26, fLy + 10);

    ctx.restore(); // end Elev clip

    // 12. Borders & Axis Ticks
    ctx.strokeStyle = "#2b2f45";
    ctx.lineWidth = 1;
    ctx.strokeRect(lay.padL, lay.bevTop, lay.plotW, lay.bevH);
    ctx.strokeRect(lay.padL, lay.elevTop, lay.plotW, lay.elevH);

    ctx.fillStyle = "#cbd5e1";
    ctx.font = "600 11px system-ui, -apple-system, sans-serif";
    ctx.textAlign = "center";
    ctx.textBaseline = "alphabetic";
    ctx.fillText("Side Elevation (X-Z Profile)", lay.padL + lay.plotW * 0.5, lay.elevTop - 6);

    ctx.font = "500 10px ui-monospace, SFMono-Regular, Menlo, monospace";
    ctx.fillStyle = "#94a3b8";
    ctx.textAlign = "right";
    ctx.textBaseline = "middle";
    for (const y of yTicks) {
      const py = worldToBevY(y);
      if (py >= lay.bevTop + 6 && py <= lay.bevTop + lay.bevH - 6) {
        ctx.fillText(Number.isInteger(y) ? String(y) : y.toFixed(1), lay.padL - 6, py);
      }
    }
    ctx.save();
    ctx.translate(14, lay.bevTop + lay.bevH * 0.5);
    ctx.rotate(-Math.PI / 2);
    ctx.textAlign = "center";
    ctx.fillStyle = "#cbd5e1";
    ctx.fillText("Y [m]", 0, 0);
    ctx.restore();

    ctx.textAlign = "center";
    ctx.textBaseline = "top";
    ctx.fillStyle = "#94a3b8";
    for (const x of xTicks) {
      const px = worldToBevX(x);
      if (px >= lay.padL + 12 && px <= lay.padL + lay.plotW - 12) {
        ctx.fillText(Number.isInteger(x) ? String(x) : x.toFixed(1), px, lay.bevTop + lay.bevH + 3);
      }
    }

    ctx.textAlign = "right";
    ctx.textBaseline = "middle";
    ctx.fillStyle = "#94a3b8";
    for (const z of zTicks) {
      const pz = worldToElevY(z);
      if (pz >= lay.elevTop + 6 && pz <= lay.elevTop + lay.elevH - 6) {
        ctx.fillText(Number.isInteger(z) ? String(z) : z.toFixed(1), lay.padL - 6, pz);
      }
    }
    ctx.save();
    ctx.translate(14, lay.elevTop + lay.elevH * 0.5);
    ctx.rotate(-Math.PI / 2);
    ctx.textAlign = "center";
    ctx.fillStyle = "#cbd5e1";
    ctx.fillText("Z Elev [m]", 0, 0);
    ctx.restore();

    ctx.textAlign = "center";
    ctx.textBaseline = "top";
    ctx.fillStyle = "#94a3b8";
    for (const x of xTicks) {
      const px = worldToBevX(x);
      if (px >= lay.padL + 12 && px <= lay.padL + lay.plotW - 12) {
        ctx.fillText(Number.isInteger(x) ? String(x) : x.toFixed(1), px, lay.elevTop + lay.elevH + 3);
      }
    }
    ctx.fillStyle = "#cbd5e1";
    ctx.fillText("X [m]", lay.padL + lay.plotW * 0.5, lay.elevTop + lay.elevH + 17);

    ctx.restore();
  }, [colorMode, highlightedUids, scene, selectedEntityUid, selectedRoomUid, showLabels, showStructures, vioStatus?.source]);

  const drawRef = useRef(draw);
  drawRef.current = draw;
  const fitAllRef = useRef(fitAll);
  fitAllRef.current = fitAll;

  const scheduleDraw = useCallback(() => {
    if (drawScheduledRef.current !== null) return;
    drawScheduledRef.current = requestAnimationFrame(() => {
      drawScheduledRef.current = null;
      drawRef.current();
    });
  }, []);

  // Reset on epoch change
  useEffect(() => {
    const buf = bufRef.current;
    buf.count = 0;
    buf.epoch = -1;
    buf.hasInstRgb = false;
    buf.trail = [];
    buf.robotPose = null;
    buf.minX = Infinity;
    buf.maxX = -Infinity;
    buf.minY = Infinity;
    buf.maxY = -Infinity;
    buf.minZ = Infinity;
    buf.maxZ = -Infinity;
    hasAutoFitRef.current = false;
    setRenderedPoints(0);
    scheduleDraw();
  }, [resetEpoch, scheduleDraw]);

  // Ingest surfel batches
  useEffect(() => {
    const deltas = surfelQueueRef.current.splice(0);
    if (deltas.length === 0) return;
    const buf = bufRef.current;
    let updated = false;

    for (const delta of deltas) {
      if (delta.epoch !== undefined) {
        const changed = buf.epoch !== -1 && delta.epoch !== buf.epoch;
        buf.epoch = delta.epoch;
        if (changed && buf.count > 0) {
          buf.count = 0;
          buf.hasInstRgb = false;
          buf.minX = Infinity;
          buf.maxX = -Infinity;
          buf.minY = Infinity;
          buf.maxY = -Infinity;
          buf.minZ = Infinity;
          buf.maxZ = -Infinity;
          hasAutoFitRef.current = false;
        }
      }
      const batchCount = delta.batch_count ?? 0;
      const startSeq = delta.start_seq ?? 0;
      if (batchCount > 0 && delta.xyz_i16_b64 && delta.rgb_u8_b64) {
        const scale = delta.coord_scale_m ?? 0.001;
        const xyzBytes = decodeBase64Bytes(delta.xyz_i16_b64);
        const rgbBytes = decodeBase64Bytes(delta.rgb_u8_b64);
        const instBytes = delta.inst_rgb_u8_b64 ? decodeBase64Bytes(delta.inst_rgb_u8_b64) : null;
        const structBytes = delta.is_struct_u8_b64 ? decodeBase64Bytes(delta.is_struct_u8_b64) : null;
        if (instBytes && structBytes) buf.hasInstRgb = true;

        const dv = new DataView(xyzBytes.buffer, xyzBytes.byteOffset, xyzBytes.byteLength);
        const n = Math.min(batchCount, Math.floor(xyzBytes.byteLength / 6), Math.floor(rgbBytes.byteLength / 3));
        let maxW = buf.count;
        for (let i = 0; i < n; i++) {
          const dst = startSeq + i;
          if (dst >= MAX_SURFELS) break;
          const xw = dv.getInt16(i * 6, true) * scale;
          const yw = dv.getInt16(i * 6 + 2, true) * scale;
          const zw = dv.getInt16(i * 6 + 4, true) * scale;
          buf.xyz[dst * 3] = xw;
          buf.xyz[dst * 3 + 1] = yw;
          buf.xyz[dst * 3 + 2] = zw;
          if (xw < buf.minX) buf.minX = xw;
          if (xw > buf.maxX) buf.maxX = xw;
          if (yw < buf.minY) buf.minY = yw;
          if (yw > buf.maxY) buf.maxY = yw;
          if (zw < buf.minZ) buf.minZ = zw;
          if (zw > buf.maxZ) buf.maxZ = zw;

          buf.rgb[dst * 3] = rgbBytes[i * 3];
          buf.rgb[dst * 3 + 1] = rgbBytes[i * 3 + 1];
          buf.rgb[dst * 3 + 2] = rgbBytes[i * 3 + 2];
          if (instBytes && instBytes.length >= (i + 1) * 3) {
            buf.instRgb[dst * 3] = instBytes[i * 3];
            buf.instRgb[dst * 3 + 1] = instBytes[i * 3 + 1];
            buf.instRgb[dst * 3 + 2] = instBytes[i * 3 + 2];
          }
          if (structBytes && structBytes.length > i) {
            buf.isStruct[dst] = structBytes[i];
          }
          if (dst + 1 > maxW) maxW = dst + 1;
        }
        buf.count = maxW;
        updated = true;
      }
      if (delta.trail && delta.trail.length >= 2) {
        buf.trail = delta.trail;
      }
      if (delta.T_wc && delta.T_wc.length === 16) {
        const m = delta.T_wc;
        const yaw = Math.atan2(m[6], m[2]);
        buf.robotPose = { x: m[3], y: m[7], yaw };
      }
    }

    if (updated) setRenderedPoints(buf.count);
    if (buf.count > 20 || buf.robotPose || scene.rooms.length > 0 || scene.entities.length > 0) {
      maybeExpandViewForFollow();
    }
    scheduleDraw();
  }, [surfelTick, surfelQueueRef, scene.rooms.length, scene.entities.length, maybeExpandViewForFollow, scheduleDraw]);

  useEffect(() => {
    if (scene.rooms.length > 0 || scene.entities.length > 0) {
      maybeExpandViewForFollow();
    }
    scheduleDraw();
  }, [scene, colorMode, showStructures, showLabels, selectedEntityUid, selectedRoomUid, highlightedUids, maybeExpandViewForFollow, scheduleDraw]);

  // Focus request (pan to entity/room)
  useEffect(() => {
    if (!focusRequest) return;
    setAutoFollow(false);
    viewRef.current.centerX = focusRequest.x;
    viewRef.current.centerY = focusRequest.y;
    const desiredPxPerM = Math.min(95, Math.max(24, 240 / Math.max(2.0, focusRequest.radius ?? 2.6)));
    if (viewRef.current.pxPerM < desiredPxPerM) viewRef.current.pxPerM = desiredPxPerM;
    scheduleDraw();
  }, [focusRequest, scheduleDraw]);

  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;
    const ro = new ResizeObserver(() => {
      if (autoFollowRef.current) fitAllRef.current();
      scheduleDraw();
    });
    ro.observe(el);
    return () => {
      ro.disconnect();
      if (drawScheduledRef.current !== null) {
        cancelAnimationFrame(drawScheduledRef.current);
        drawScheduledRef.current = null;
      }
    };
  }, [scheduleDraw]);

  const handleWheel = (e: React.WheelEvent<HTMLCanvasElement>) => {
    e.preventDefault();
    setAutoFollow(false);
    const canvas = canvasRef.current;
    if (!canvas) return;
    const rect = canvas.getBoundingClientRect();
    const mx = e.clientX - rect.left;
    const my = e.clientY - rect.top;
    const lay = getPlotLayout(rect.width, rect.height);
    const v = viewRef.current;
    const bevCx = lay.padL + lay.plotW * 0.5;
    const bevCy = lay.bevTop + lay.bevH * 0.5;
    const worldX = v.centerX + (mx - bevCx) / v.pxPerM;
    const worldY = v.centerY - (my - bevCy) / v.pxPerM;

    const factor = e.deltaY < 0 ? 1.15 : 1 / 1.15;
    const nextPx = Math.max(4, Math.min(260, v.pxPerM * factor));
    v.pxPerM = nextPx;
    if (my <= lay.bevTop + lay.bevH) {
      v.centerX = worldX - (mx - bevCx) / nextPx;
      v.centerY = worldY + (my - bevCy) / nextPx;
    } else {
      v.centerX = worldX - (mx - bevCx) / nextPx;
    }
    scheduleDraw();
  };

  const handlePointerDown = (e: React.PointerEvent<HTMLCanvasElement>) => {
    (e.currentTarget as HTMLCanvasElement).setPointerCapture(e.pointerId);
    dragRef.current = {
      active: true,
      moved: false,
      startX: e.clientX,
      startY: e.clientY,
      lastX: e.clientX,
      lastY: e.clientY,
    };
  };

  const handlePointerMove = (e: React.PointerEvent<HTMLCanvasElement>) => {
    if (!dragRef.current.active) return;
    const dx = e.clientX - dragRef.current.lastX;
    const dy = e.clientY - dragRef.current.lastY;
    if (Math.hypot(e.clientX - dragRef.current.startX, e.clientY - dragRef.current.startY) > 4) {
      dragRef.current.moved = true;
      if (autoFollowRef.current) setAutoFollow(false);
    }
    dragRef.current.lastX = e.clientX;
    dragRef.current.lastY = e.clientY;
    const v = viewRef.current;
    v.centerX -= dx / v.pxPerM;
    v.centerY += dy / v.pxPerM;
    scheduleDraw();
  };

  const handlePointerUp = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const wasMoved = dragRef.current.moved;
    dragRef.current.active = false;
    if (wasMoved) return;
    const canvas = canvasRef.current;
    if (!canvas) return;
    const rect = canvas.getBoundingClientRect();
    const px = e.clientX - rect.left;
    const py = e.clientY - rect.top;

    for (let i = hitRegionsRef.current.entities.length - 1; i >= 0; i--) {
      const box = hitRegionsRef.current.entities[i];
      if (px >= box.x0 && px <= box.x1 && py >= box.y0 && py <= box.y1) {
        onSelectEntity(box.uid);
        return;
      }
    }
    for (const r of hitRegionsRef.current.rooms) {
      if (pointInPolygon(px, py, r.polyPx)) {
        onSelectRoom(r.uid);
        return;
      }
    }
  };

  return (
    <div
      ref={containerRef}
      style={{
        position: "relative",
        width: "100%",
        height: "100%",
        minHeight: 420,
        borderRadius: 12,
        overflow: "hidden",
        background: "#10111a",
        border: "1px solid var(--border-strong)",
      }}
    >
      <canvas
        ref={canvasRef}
        onWheel={handleWheel}
        onPointerDown={handlePointerDown}
        onPointerMove={handlePointerMove}
        onPointerUp={handlePointerUp}
        onDoubleClick={() => {
          setAutoFollow(true);
          fitAll();
          scheduleDraw();
        }}
        style={{ width: "100%", height: "100%", display: "block", cursor: "grab" }}
      />

      {/* Top-Right Compact Layer Controls */}
      <div
        style={{
          position: "absolute",
          top: 8,
          right: 12,
          display: "flex",
          gap: 5,
          zIndex: 4,
          flexWrap: "wrap",
          justifyContent: "flex-end",
        }}
      >
        <button
          type="button"
          onClick={() => setColorMode((m) => (m === "semantic" ? "rgb" : "semantic"))}
          style={{
            padding: "3px 8px",
            borderRadius: 7,
            fontSize: 11,
            fontWeight: 600,
            cursor: "pointer",
            border: "1px solid rgba(78, 168, 222, 0.55)",
            background: "rgba(20, 21, 33, 0.85)",
            color: "#e2e8f0",
          }}
        >
          {colorMode === "semantic" ? "实例着色" : "真实RGB"}
        </button>
        <button
          type="button"
          onClick={() => setShowStructures((v) => !v)}
          style={{
            padding: "3px 8px",
            borderRadius: 7,
            fontSize: 11,
            fontWeight: 600,
            cursor: "pointer",
            border: showStructures ? "1px solid rgba(61, 213, 152, 0.65)" : "1px solid rgba(255,255,255,0.16)",
            background: showStructures ? "rgba(16, 185, 129, 0.22)" : "rgba(20, 21, 33, 0.85)",
            color: showStructures ? "#a7f3d0" : "#94a3b8",
          }}
        >
          {showStructures ? "含墙地结构" : "仅物体实例"}
        </button>
        <button
          type="button"
          onClick={() => setShowLabels((v) => !v)}
          style={{
            padding: "3px 8px",
            borderRadius: 7,
            fontSize: 11,
            fontWeight: 600,
            cursor: "pointer",
            border: showLabels ? "1px solid rgba(240, 84, 84, 0.65)" : "1px solid rgba(255,255,255,0.16)",
            background: showLabels ? "rgba(240, 84, 84, 0.2)" : "rgba(20, 21, 33, 0.85)",
            color: showLabels ? "#fecaca" : "#94a3b8",
          }}
        >
          标签
        </button>
        <button
          type="button"
          onClick={() => {
            const next = !autoFollow;
            setAutoFollow(next);
            if (next) {
              fitAll();
              scheduleDraw();
            }
          }}
          style={{
            padding: "3px 8px",
            borderRadius: 7,
            fontSize: 11,
            fontWeight: 600,
            cursor: "pointer",
            border: autoFollow ? "1px solid rgba(249, 115, 22, 0.65)" : "1px solid rgba(255,255,255,0.16)",
            background: autoFollow ? "rgba(249, 115, 22, 0.22)" : "rgba(20, 21, 33, 0.85)",
            color: autoFollow ? "#fed7aa" : "#94a3b8",
          }}
        >
          自动跟随
        </button>
        <button
          type="button"
          onClick={() => {
            fitAll();
            scheduleDraw();
          }}
          style={{
            padding: "3px 8px",
            borderRadius: 7,
            fontSize: 11,
            fontWeight: 500,
            cursor: "pointer",
            border: "1px solid rgba(255,255,255,0.16)",
            background: "rgba(20, 21, 33, 0.85)",
            color: "#cbd5e1",
          }}
        >
          适配全景
        </button>
      </div>

      {/* Bottom-Right Live Telemetry & Point Count */}
      <div
        style={{
          position: "absolute",
          bottom: 6,
          right: 12,
          display: "flex",
          alignItems: "center",
          gap: 6,
          fontSize: 10.5,
          color: sessionLive ? "#a7f3d0" : "#64748b",
          fontFamily: "var(--font-mono)",
          pointerEvents: "none",
        }}
      >
        <span
          style={{
            width: 7,
            height: 7,
            borderRadius: 99,
            background: sessionLive ? "#10b981" : "#475569",
            boxShadow: sessionLive ? "0 0 8px #10b981" : "none",
          }}
        />
        <span>
          {sessionLive
            ? `LIVE · 3D ${liveFps.toFixed(1)} FPS · 语义 ${frontendFps.toFixed(1)} Hz · ${(renderedPoints / 1000).toFixed(1)}k pts`
            : `SNAPSHOT · ${(renderedPoints / 1000).toFixed(1)}k pts · 拖拽平移 · 滚轮缩放`}
        </span>
      </div>

      {renderedPoints === 0 && scene.entities.length === 0 && scene.rooms.length === 0 && (
        <div
          style={{
            position: "absolute",
            inset: 0,
            display: "flex",
            flexDirection: "column",
            alignItems: "center",
            justifyContent: "center",
            pointerEvents: "none",
            gap: 8,
            color: "#cbd5e1",
            textAlign: "center",
            padding: 24,
          }}
        >
          <div style={{ fontSize: 14.5, fontWeight: 700, color: "#f8fafc" }}>
            语义 BEV 平面 + X-Z 侧剖面视图
          </div>
          <div style={{ fontSize: 12, color: "#94a3b8", maxWidth: 380, lineHeight: 1.55 }}>
            启动回放或真机建图后，此处将同步渲染房间轮廓、高对比实例语义点云与地板基准线（Floor Z）。
          </div>
        </div>
      )}
    </div>
  );
};
