#!/usr/bin/env python3
"""
Export an interactive zero-dependency WebGL2 3D Point Cloud Viewer (.html) from
Mondo Beni stereo `.ply` point clouds (and optional onboard ESKF trajectory).

Open the generated HTML directly in Chrome / Edge / Safari (100% offline, no CDN needed).
Supports:
  - Orbit (left-drag), Pan (right-drag / Shift+drag), Zoom (mouse wheel / pinch)
  - Multi-frame timeline playback + frame scrubber across all recorded keyframes
  - Color modes: Real Grayscale / Depth Turbo / Height Map
  - Interactive point size, depth clip slider, camera frustum + 1m floor grid
  - Drag-and-drop any `.ply` file directly onto the browser window

Usage:
  python scripts/slam/export_3d_viewer.py \
      --ply-dir datasets/slam-20261208-065250_euroc/depth_out/pointclouds \
      --out datasets/slam-20261208-065250_euroc/depth_out/viewer_3d.html
"""

from __future__ import annotations

import argparse
import base64
import json
import zlib
from pathlib import Path
import numpy as np


def read_ply_xyzrgb(path: Path) -> np.ndarray:
    raw = path.read_bytes()
    marker = b"end_header\n"
    idx = raw.find(marker)
    if idx < 0:
        marker = b"end_header\r\n"
        idx = raw.find(marker)
    if idx < 0:
        raise ValueError(f"Invalid PLY header in {path}")
    body = raw[idx + len(marker) :]
    dt = np.dtype([("x", "<f4"), ("y", "<f4"), ("z", "<f4"), ("r", "u1"), ("g", "u1"), ("b", "u1")])
    return np.frombuffer(body, dtype=dt)


def pack_frame_b64(
    arr: np.ndarray,
    max_points: int,
    min_z: float,
    max_z: float,
) -> tuple[str, int]:
    m = (
        np.isfinite(arr["x"])
        & np.isfinite(arr["y"])
        & np.isfinite(arr["z"])
        & (arr["z"] >= min_z)
        & (arr["z"] <= max_z)
        & (np.abs(arr["x"]) <= 3.5)
        & (arr["y"] >= -2.2)
        & (arr["y"] <= 1.2)
    )
    valid = arr[m]
    if len(valid) == 0:
        return "", 0
    if len(valid) > max_points:
        pick = np.linspace(0, len(valid) - 1, max_points, dtype=int)
        valid = valid[pick]
    # Sort by depth for strong zlib compression
    valid = valid[np.argsort(valid["z"])]
    xs = np.clip(np.round(valid["x"] * 1000.0), -32000, 32000).astype("<i2")
    ys = np.clip(np.round(valid["y"] * 1000.0), -32000, 32000).astype("<i2")
    zs = np.clip(np.round(valid["z"] * 1000.0), -32000, 32000).astype("<i2")
    gr = valid["r"].astype("u1")
    blob = xs.tobytes() + ys.tobytes() + zs.tobytes() + gr.tobytes()
    comp = zlib.compress(blob, level=9)
    return base64.b64encode(comp).decode("ascii"), int(len(valid))


HTML_TEMPLATE = r"""<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>OhMyBeni 3D 双目点云预览器</title>
<style>
  :root {
    --bg: #0e1116; --panel: #161b22; --border: #2b313a; --fg: #e6edf3; --muted: #8b949e; --accent: #f05a32;
  }
  * { box-sizing: border-box; }
  html, body { margin: 0; padding: 0; width: 100%; height: 100%; overflow: hidden; background: var(--bg); color: var(--fg); font-family: system-ui, -apple-system, "Segoe UI", sans-serif; }
  #app { display: flex; flex-direction: column; width: 100%; height: 100%; }
  header { display: flex; flex-wrap: wrap; align-items: center; gap: 12px; padding: 10px 14px; background: var(--panel); border-bottom: 1px solid var(--border); font-size: 12.5px; z-index: 5; }
  header .title { font-weight: 700; font-size: 14px; color: #fff; margin-right: 4px; }
  header .badge { padding: 2px 8px; border-radius: 999px; background: rgba(240,90,50,0.16); color: #ff8b6a; font-family: ui-monospace, monospace; font-size: 11.5px; }
  label { display: inline-flex; align-items: center; gap: 6px; color: var(--muted); }
  select, button, input[type=range] { accent-color: var(--accent); }
  select, button { background: #21262d; color: var(--fg); border: 1px solid var(--border); border-radius: 6px; padding: 4px 10px; font-size: 12px; cursor: pointer; }
  button:hover { border-color: var(--accent); }
  button.active { background: var(--accent); border-color: var(--accent); color: #fff; }
  #stage { position: relative; flex: 1; min-height: 0; }
  canvas { display: block; width: 100%; height: 100%; cursor: grab; touch-action: none; }
  canvas:active { cursor: grabbing; }
  #hud { position: absolute; left: 12px; bottom: 12px; padding: 8px 12px; border-radius: 8px; background: rgba(14,17,22,0.82); border: 1px solid var(--border); font-size: 12px; font-family: ui-monospace, monospace; color: var(--muted); pointer-events: none; line-height: 1.5; }
  #hud strong { color: var(--fg); }
  #dropHint { position: absolute; inset: 0; display: none; align-items: center; justify-content: center; background: rgba(240,90,50,0.18); border: 2px dashed var(--accent); font-size: 18px; font-weight: 600; color: #fff; pointer-events: none; z-index: 20; }
</style>
</head>
<body>
<div id="app">
  <header>
    <span class="title">OhMyBeni 双目 3D 点云预览</span>
    <span id="metaBadge" class="badge">loading...</span>
    <label>帧
      <input id="frameSlider" type="range" min="0" max="0" value="0" style="width:120px" />
      <span id="frameLabel" style="font-family:ui-monospace,monospace;color:#fff;min-width:48px">1/1</span>
    </label>
    <button id="playBtn" type="button">播放</button>
    <label>着色
      <select id="colorMode">
        <option value="0">深度伪彩 (Turbo)</option>
        <option value="1">实拍灰度 + 深度</option>
        <option value="2">纯实拍灰度</option>
        <option value="3">高度着色 (Y)</option>
      </select>
    </label>
    <label>点径 <input id="ptSize" type="range" min="1" max="8" step="0.5" value="2.5" style="width:76px" /></label>
    <label>最大深度 <input id="maxDepth" type="range" min="0.6" max="4.5" step="0.1" value="3.5" style="width:82px" /><span id="maxDepthVal" style="font-family:ui-monospace,monospace;color:#fff;min-width:34px">3.5m</span></label>
    <button id="resetBtn" type="button">重置视角</button>
    <button id="topBtn" type="button">俯视</button>
  </header>
  <div id="stage">
    <canvas id="gl"></canvas>
    <div id="hud">左键拖拽旋转 · 右键/Shift拖拽平移 · 滚轮缩放 · 支持直接拖入任意 <strong>.ply</strong> 文件</div>
    <div id="dropHint">松开鼠标加载自定义 .ply 点云</div>
  </div>
</div>

<script>
const FRAMES_DATA = __FRAMES_JSON__;

const canvas = document.getElementById('gl');
const gl = canvas.getContext('webgl2', { antialias: true, preserveDrawingBuffer: false }) || canvas.getContext('webgl', { antialias: true });
if (!gl) { alert('当前浏览器不支持 WebGL'); }

const vsSrc = `
attribute vec3 aPos;
attribute float aGray;
uniform mat4 uMVP;
uniform float uPointSize;
uniform float uMaxDepth;
uniform int uColorMode;
varying vec3 vColor;
varying float vClip;

vec3 turbo(float t) {
  t = clamp(t, 0.0, 1.0);
  const vec4 r = vec4(0.13572138, 4.61539260, -42.66032258, 132.13108234);
  const vec4 g = vec4(0.09140261, 2.19418839, 4.84296658, -14.18503333);
  const vec4 b = vec4(0.10667330, 12.64194608, -60.58204836, 110.36276771);
  const vec2 r2 = vec2(-152.94239396, 59.28637943);
  const vec2 g2 = vec2(4.27729857, 2.82956604);
  const vec2 b2 = vec2(-89.90310912, 27.34824973);
  vec4 v4 = vec4(1.0, t, t*t, t*t*t);
  vec2 v2 = v4.zw * v4.z;
  return clamp(vec3(dot(v4, r) + dot(v2, r2), dot(v4, g) + dot(v2, g2), dot(v4, b) + dot(v2, b2)), 0.0, 1.0);
}

void main() {
  // OpenCV camera (+X right, +Y down, +Z forward) -> 3D viewer (+X right, +Y up, -Z forward)
  float depth = aPos.z;
  vClip = (depth <= uMaxDepth && depth >= 0.12) ? 1.0 : 0.0;
  vec3 p = vec3(aPos.x, -aPos.y, -aPos.z);
  gl_Position = uMVP * vec4(p, 1.0);
  gl_PointSize = uPointSize;
  float gVal = clamp(aGray / 255.0, 0.05, 1.0);
  if (uColorMode == 0) {
    float t = 1.0 - clamp((depth - 0.15) / max(0.3, uMaxDepth - 0.15), 0.0, 1.0);
    vColor = turbo(t) * (0.65 + 0.35 * gVal);
  } else if (uColorMode == 1) {
    float t = 1.0 - clamp((depth - 0.15) / max(0.3, uMaxDepth - 0.15), 0.0, 1.0);
    vColor = mix(vec3(gVal), turbo(t), 0.45);
  } else if (uColorMode == 2) {
    vColor = vec3(gVal);
  } else {
    float hy = clamp((-aPos.y + 0.35) / 1.4, 0.0, 1.0);
    vColor = turbo(hy) * (0.7 + 0.3 * gVal);
  }
}
`;

const fsSrc = `
precision mediump float;
varying vec3 vColor;
varying float vClip;
void main() {
  if (vClip < 0.5) discard;
  vec2 d = gl_PointCoord - vec2(0.5);
  if (dot(d, d) > 0.25) discard;
  gl_FragColor = vec4(vColor, 1.0);
}
`;

const lineVs = `
attribute vec3 aPos;
attribute vec3 aCol;
uniform mat4 uMVP;
varying vec3 vCol;
void main() {
  gl_Position = uMVP * vec4(aPos, 1.0);
  vCol = aCol;
}
`;
const lineFs = `
precision mediump float;
varying vec3 vCol;
void main() { gl_FragColor = vec4(vCol, 1.0); }
`;

function compile(type, src) {
  const s = gl.createShader(type);
  gl.shaderSource(s, src);
  gl.compileShader(s);
  if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(s));
  return s;
}
function link(vs, fs) {
  const p = gl.createProgram();
  gl.attachShader(p, compile(gl.VERTEX_SHADER, vs));
  gl.attachShader(p, compile(gl.FRAGMENT_SHADER, fs));
  gl.linkProgram(p);
  if (!gl.getProgramParameter(p, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(p));
  return p;
}

const ptProg = link(vsSrc, fsSrc);
const lnProg = link(lineVs, lineFs);

// Build 3D floor grid (y = -0.15 m roughly ground level) + camera frustum & axes
function buildSceneLines() {
  const pos = [], col = [];
  const push = (a, b, c) => { pos.push(...a, ...b); col.push(...c, ...c); };
  const gy = -0.14;
  for (let i = -3; i <= 3; i++) {
    const c = i === 0 ? [0.25, 0.30, 0.38] : [0.16, 0.20, 0.26];
    push([i, gy, 0], [i, gy, -5], c);
  }
  for (let z = 0; z <= 5; z++) {
    const c = z === 0 ? [0.25, 0.30, 0.38] : [0.16, 0.20, 0.26];
    push([-3, gy, -z], [3, gy, -z], c);
  }
  // Camera coordinate axes (0.25m)
  push([0,0,0], [0.25,0,0], [0.95,0.3,0.3]);
  push([0,0,0], [0,0.25,0], [0.3,0.9,0.4]);
  push([0,0,0], [0,0,-0.25], [0.35,0.65,1.0]);
  // Stereo camera frustum
  const fw = 0.20, fh = 0.15, fz = -0.22;
  const fc = [0.95, 0.55, 0.25];
  const corners = [[-fw, fh, fz], [fw, fh, fz], [fw, -fh, fz], [-fw, -fh, fz]];
  for (let i = 0; i < 4; i++) {
    push([0,0,0], corners[i], fc);
    push(corners[i], corners[(i+1)%4], fc);
  }
  const pb = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, pb); gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(pos), gl.STATIC_DRAW);
  const cb = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, cb); gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(col), gl.STATIC_DRAW);
  return { pb, cb, count: pos.length / 3 };
}
const sceneLines = buildSceneLines();

// Matrix math (column-major)
function mul4(a, b) {
  const o = new Float32Array(16);
  for (let c = 0; c < 4; c++)
    for (let r = 0; r < 4; r++)
      o[c*4+r] = a[r]*b[c*4] + a[4+r]*b[c*4+1] + a[8+r]*b[c*4+2] + a[12+r]*b[c*4+3];
  return o;
}
function persp(fovy, aspect, near, far) {
  const f = 1.0 / Math.tan(fovy / 2), nf = 1 / (near - far);
  return new Float32Array([f/aspect,0,0,0, 0,f,0,0, 0,0,(far+near)*nf,-1, 0,0,2*far*near*nf,0]);
}
function lookAt(eye, target, up) {
  let zx = eye[0]-target[0], zy = eye[1]-target[1], zz = eye[2]-target[2];
  let zl = Math.hypot(zx, zy, zz) || 1; zx/=zl; zy/=zl; zz/=zl;
  let xx = up[1]*zz - up[2]*zy, xy = up[2]*zx - up[0]*zz, xz = up[0]*zy - up[1]*zx;
  let xl = Math.hypot(xx, xy, xz) || 1; xx/=xl; xy/=xl; xz/=xl;
  let yx = zy*xz - zz*xy, yy = zz*xx - zx*xz, yz = zx*xy - zy*xx;
  return new Float32Array([
    xx, yx, zx, 0,
    xy, yy, zy, 0,
    xz, yz, zz, 0,
    -(xx*eye[0]+xy*eye[1]+xz*eye[2]),
    -(yx*eye[0]+yy*eye[1]+yz*eye[2]),
    -(zx*eye[0]+zy*eye[1]+zz*eye[2]),
    1
  ]);
}

const cam = { yaw: 0.28, pitch: 0.32, dist: 2.3, target: [0.0, 0.05, -1.25] };
function resetView() { cam.yaw = 0.28; cam.pitch = 0.32; cam.dist = 2.3; cam.target = [0.0, 0.05, -1.25]; draw(); }
function topView() { cam.yaw = 0.0; cam.pitch = 1.48; cam.dist = 3.2; cam.target = [0.0, 0.0, -1.5]; draw(); }

const posBuf = gl.createBuffer();
const grayBuf = gl.createBuffer();
let activeCount = 0;
const decodedCache = new Map();

async function inflateB64(b64) {
  const bin = atob(b64);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  const ds = new DecompressionStream('deflate');
  const writer = ds.writable.getWriter();
  writer.write(bytes);
  writer.close();
  const chunks = [];
  const reader = ds.readable.getReader();
  while (true) {
    const { done, value } = await reader.read();
    if (done) break;
    chunks.push(value);
  }
  const total = chunks.reduce((s, c) => s + c.length, 0);
  const out = new Uint8Array(total);
  let off = 0;
  for (const c of chunks) { out.set(c, off); off += c.length; }
  return out;
}

async function loadFrame(idx) {
  const f = FRAMES_DATA[idx];
  if (!f) return;
  let dec = decodedCache.get(idx);
  if (!dec) {
    const raw = await inflateB64(f.b64);
    const n = f.n;
    const dv = new DataView(raw.buffer, raw.byteOffset, raw.byteLength);
    const xyz = new Float32Array(n * 3);
    const gr = new Float32Array(n);
    const yOff = n * 2, zOff = n * 4, gOff = n * 6;
    for (let i = 0; i < n; i++) {
      xyz[i*3]   = dv.getInt16(i * 2, true) * 0.001;
      xyz[i*3+1] = dv.getInt16(yOff + i * 2, true) * 0.001;
      xyz[i*3+2] = dv.getInt16(zOff + i * 2, true) * 0.001;
      gr[i] = raw[gOff + i];
    }
    dec = { xyz, gr, n, label: f.label };
    decodedCache.set(idx, dec);
  }
  uploadCloud(dec.xyz, dec.gr, dec.n, dec.label);
}

function uploadCloud(xyz, gr, n, label) {
  gl.bindBuffer(gl.ARRAY_BUFFER, posBuf);
  gl.bufferData(gl.ARRAY_BUFFER, xyz, gl.STATIC_DRAW);
  gl.bindBuffer(gl.ARRAY_BUFFER, grayBuf);
  gl.bufferData(gl.ARRAY_BUFFER, gr, gl.STATIC_DRAW);
  activeCount = n;
  document.getElementById('metaBadge').textContent = `${label} · ${n.toLocaleString()} pts`;
  draw();
}

function draw() {
  const dpr = Math.min(window.devicePixelRatio || 1, 2);
  const w = Math.floor(canvas.clientWidth * dpr);
  const h = Math.floor(canvas.clientHeight * dpr);
  if (canvas.width !== w || canvas.height !== h) { canvas.width = w; canvas.height = h; }
  gl.viewport(0, 0, w, h);
  gl.clearColor(0.055, 0.067, 0.086, 1.0);
  gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
  gl.enable(gl.DEPTH_TEST);

  const cp = Math.cos(cam.pitch), sp = Math.sin(cam.pitch);
  const cy = Math.cos(cam.yaw), sy = Math.sin(cam.yaw);
  const eye = [
    cam.target[0] + cam.dist * cp * sy,
    cam.target[1] + cam.dist * sp,
    cam.target[2] + cam.dist * cp * cy,
  ];
  const mvp = mul4(persp(55 * Math.PI / 180, w / Math.max(1, h), 0.05, 50.0), lookAt(eye, cam.target, [0, 1, 0]));

  // Draw grid & frustum
  gl.useProgram(lnProg);
  gl.uniformMatrix4fv(gl.getUniformLocation(lnProg, 'uMVP'), false, mvp);
  const lp = gl.getAttribLocation(lnProg, 'aPos');
  const lc = gl.getAttribLocation(lnProg, 'aCol');
  gl.bindBuffer(gl.ARRAY_BUFFER, sceneLines.pb); gl.enableVertexAttribArray(lp); gl.vertexAttribPointer(lp, 3, gl.FLOAT, false, 0, 0);
  gl.bindBuffer(gl.ARRAY_BUFFER, sceneLines.cb); gl.enableVertexAttribArray(lc); gl.vertexAttribPointer(lc, 3, gl.FLOAT, false, 0, 0);
  gl.drawArrays(gl.LINES, 0, sceneLines.count);

  // Draw point cloud
  if (activeCount > 0) {
    gl.useProgram(ptProg);
    gl.uniformMatrix4fv(gl.getUniformLocation(ptProg, 'uMVP'), false, mvp);
    gl.uniform1f(gl.getUniformLocation(ptProg, 'uPointSize'), parseFloat(document.getElementById('ptSize').value) * dpr);
    gl.uniform1f(gl.getUniformLocation(ptProg, 'uMaxDepth'), parseFloat(document.getElementById('maxDepth').value));
    gl.uniform1i(gl.getUniformLocation(ptProg, 'uColorMode'), parseInt(document.getElementById('colorMode').value, 10));
    const ap = gl.getAttribLocation(ptProg, 'aPos');
    const ag = gl.getAttribLocation(ptProg, 'aGray');
    gl.bindBuffer(gl.ARRAY_BUFFER, posBuf); gl.enableVertexAttribArray(ap); gl.vertexAttribPointer(ap, 3, gl.FLOAT, false, 0, 0);
    gl.bindBuffer(gl.ARRAY_BUFFER, grayBuf); gl.enableVertexAttribArray(ag); gl.vertexAttribPointer(ag, 1, gl.FLOAT, false, 0, 0);
    gl.drawArrays(gl.POINTS, 0, activeCount);
  }
}

// Pointer controls (orbit + pan + wheel zoom)
let dragging = false, panMode = false, lx = 0, ly = 0;
canvas.addEventListener('contextmenu', e => e.preventDefault());
canvas.addEventListener('pointerdown', e => {
  dragging = true; panMode = (e.button === 2 || e.shiftKey); lx = e.clientX; ly = e.clientY;
  canvas.setPointerCapture(e.pointerId);
});
canvas.addEventListener('pointermove', e => {
  if (!dragging) return;
  const dx = e.clientX - lx, dy = e.clientY - ly; lx = e.clientX; ly = e.clientY;
  if (panMode) {
    const s = cam.dist * 0.0018;
    const rx = Math.cos(cam.yaw), rz = -Math.sin(cam.yaw);
    cam.target[0] -= dx * s * rx; cam.target[2] -= dx * s * rz; cam.target[1] += dy * s;
  } else {
    cam.yaw -= dx * 0.006;
    cam.pitch = Math.max(-1.45, Math.min(1.52, cam.pitch + dy * 0.006));
  }
  draw();
});
canvas.addEventListener('pointerup', () => { dragging = false; });
canvas.addEventListener('wheel', e => {
  e.preventDefault();
  cam.dist = Math.max(0.35, Math.min(14.0, cam.dist * Math.exp(e.deltaY * 0.001)));
  draw();
}, { passive: false });

// UI wiring
const slider = document.getElementById('frameSlider');
const frameLabel = document.getElementById('frameLabel');
slider.max = Math.max(0, FRAMES_DATA.length - 1);
slider.value = Math.min(7, Math.max(0, FRAMES_DATA.length - 1));
const syncLabel = () => { frameLabel.textContent = `${parseInt(slider.value,10)+1}/${FRAMES_DATA.length}`; };
slider.addEventListener('input', () => { syncLabel(); loadFrame(parseInt(slider.value, 10)); });
document.getElementById('colorMode').addEventListener('change', draw);
document.getElementById('ptSize').addEventListener('input', draw);
document.getElementById('maxDepth').addEventListener('input', e => {
  document.getElementById('maxDepthVal').textContent = `${parseFloat(e.target.value).toFixed(1)}m`;
  draw();
});
document.getElementById('resetBtn').addEventListener('click', resetView);
document.getElementById('topBtn').addEventListener('click', topView);

let playTimer = null;
const playBtn = document.getElementById('playBtn');
playBtn.addEventListener('click', () => {
  if (playTimer) { clearInterval(playTimer); playTimer = null; playBtn.textContent = '播放'; playBtn.classList.remove('active'); return; }
  playBtn.textContent = '暂停'; playBtn.classList.add('active');
  playTimer = setInterval(() => {
    slider.value = String((parseInt(slider.value, 10) + 1) % FRAMES_DATA.length);
    syncLabel();
    loadFrame(parseInt(slider.value, 10));
  }, 650);
});

// Drag-and-drop custom binary PLY support
const stage = document.getElementById('stage');
const dropHint = document.getElementById('dropHint');
stage.addEventListener('dragover', e => { e.preventDefault(); dropHint.style.display = 'flex'; });
stage.addEventListener('dragleave', () => { dropHint.style.display = 'none'; });
stage.addEventListener('drop', async e => {
  e.preventDefault(); dropHint.style.display = 'none';
  const file = e.dataTransfer?.files?.[0];
  if (!file) return;
  const buf = await file.arrayBuffer();
  const bytes = new Uint8Array(buf);
  const dec = new TextDecoder('ascii');
  const headText = dec.decode(bytes.subarray(0, Math.min(4096, bytes.length)));
  const endMarker = headText.indexOf('end_header');
  if (endMarker < 0) return;
  let off = endMarker + 'end_header'.length;
  if (bytes[off] === 13) off++;
  if (bytes[off] === 10) off++;
  const stride = 15; // 3*f32 + 3*u8
  const n = Math.floor((bytes.length - off) / stride);
  const dv = new DataView(buf, off);
  const xyz = new Float32Array(n * 3);
  const gr = new Float32Array(n);
  for (let i = 0; i < n; i++) {
    const base = i * stride;
    xyz[i*3] = dv.getFloat32(base, true);
    xyz[i*3+1] = dv.getFloat32(base + 4, true);
    xyz[i*3+2] = dv.getFloat32(base + 8, true);
    gr[i] = bytes[off + base + 12];
  }
  uploadCloud(xyz, gr, n, file.name);
});

window.addEventListener('resize', draw);
syncLabel();
loadFrame(parseInt(slider.value, 10));
</script>
</body>
</html>
"""


def main() -> None:
    ap = argparse.ArgumentParser(description="Export interactive WebGL2 3D point cloud HTML viewer")
    ap.add_argument("--ply-dir", required=True, help="Directory containing binary XYZRGB .ply point clouds")
    ap.add_argument("--out", required=True, help="Output HTML path")
    ap.add_argument("--max-points", type=int, default=45000, help="Max points per frame embedded")
    ap.add_argument("--min-depth", type=float, default=0.15)
    ap.add_argument("--max-depth", type=float, default=4.2)
    args = ap.parse_args()

    ply_files = sorted(Path(args.ply_dir).glob("*.ply"))
    if not ply_files:
        raise SystemExit(f"No .ply files found in {args.ply_dir}")

    frames = []
    for idx, p in enumerate(ply_files):
        arr = read_ply_xyzrgb(p)
        b64, n = pack_frame_b64(arr, args.max_points, args.min_depth, args.max_depth)
        if n > 0:
            frames.append({"label": f"帧 #{idx + 1} ({p.stem[-6:]})", "n": n, "b64": b64})
            print(f"  packed {p.name}: {n} pts ({len(b64) // 1024} KB b64)")

    html = HTML_TEMPLATE.replace("__FRAMES_JSON__", json.dumps(frames, ensure_ascii=False))
    out_p = Path(args.out).resolve()
    out_p.parent.mkdir(parents=True, exist_ok=True)
    out_p.write_text(html, encoding="utf-8")
    print(f"\n[OK] Interactive 3D viewer written to: {out_p} ({out_p.stat().st_size / 1024:.1f} KB)")


if __name__ == "__main__":
    main()
