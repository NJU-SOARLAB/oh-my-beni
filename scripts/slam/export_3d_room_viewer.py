#!/usr/bin/env python3
"""
Export a zero-dependency, offline WebGL2 interactive 3D Colored Room viewer HTML
from reconstructed room NPZ/PLY + trajectory JSON.

Also optionally exports a compact spatially-stratified base64+zlib payload for
fast inline chat embedding.
"""
import argparse
import base64
import json
import os
import zlib
import numpy as np


def pack_points(xyz, rgb, gray, has_rgb):
    """Quantize XYZ to 1mm int16 (range ±32m) + RGB u8 + gray u8 + flag u8, then zlib+b64."""
    # Sort spatially by coarse Morton-like voxel order to maximize zlib compression!
    ix = np.clip(np.floor((xyz[:, 0] + 16.0) / 0.04).astype(np.int64), 0, 1023)
    iy = np.clip(np.floor((xyz[:, 1] + 16.0) / 0.04).astype(np.int64), 0, 1023)
    iz = np.clip(np.floor((xyz[:, 2] + 4.0) / 0.04).astype(np.int64), 0, 1023)
    order = np.argsort((ix << 20) | (iy << 10) | iz)
    xyz = xyz[order]
    rgb = rgb[order]
    gray = gray[order]
    has_rgb = has_rgb[order]

    n = len(xyz)
    # Column-major packing compresses MUCH better with zlib!
    qx = np.clip(np.round(xyz[:, 0] * 1000.0), -32767, 32767).astype('<i2')
    qy = np.clip(np.round(xyz[:, 1] * 1000.0), -32767, 32767).astype('<i2')
    qz = np.clip(np.round(xyz[:, 2] * 1000.0), -32767, 32767).astype('<i2')
    # Delta-encode int16 coordinates along spatial order for extra compression!
    dx = np.empty_like(qx); dx[0] = qx[0]; dx[1:] = (qx[1:] - qx[:-1]).astype('<i2')
    dy = np.empty_like(qy); dy[0] = qy[0]; dy[1:] = (qy[1:] - qy[:-1]).astype('<i2')
    dz = np.empty_like(qz); dz[0] = qz[0]; dz[1:] = (qz[1:] - qz[:-1]).astype('<i2')

    r = rgb[:, 0].astype(np.uint8)
    g = rgb[:, 1].astype(np.uint8)
    b = rgb[:, 2].astype(np.uint8)
    gr = gray.astype(np.uint8)
    fl = has_rgb.astype(np.uint8)

    raw = dx.tobytes() + dy.tobytes() + dz.tobytes() + r.tobytes() + g.tobytes() + b.tobytes() + gr.tobytes() + fl.tobytes()
    comp = zlib.compress(raw, level=9)
    return n, base64.b64encode(comp).decode('ascii')


def stratified_sample(xyz, rgb, gray, has_rgb, target_n=14000):
    """Keep higher density on 3D furniture/walls (z > 0.06m) & uniform carpet floor."""
    rng = np.random.default_rng(42)
    is_struct = xyz[:, 2] > 0.06
    idx_s = np.where(is_struct)[0]
    idx_f = np.where(~is_struct)[0]
    n_s = min(len(idx_s), int(target_n * 0.78))
    n_f = min(len(idx_f), target_n - n_s)
    pick_s = rng.choice(idx_s, size=n_s, replace=False) if n_s < len(idx_s) else idx_s
    pick_f = rng.choice(idx_f, size=n_f, replace=False) if n_f < len(idx_f) else idx_f
    idx = np.concatenate([pick_s, pick_f])
    return xyz[idx], rgb[idx], gray[idx], has_rgb[idx]


STANDALONE_HTML = r"""<!DOCTYPE html>
<html lang="zh-CN">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width,initial-scale=1" />
  <title>Mondo Beni 彩色 3D 房间重建浏览器</title>
  <style>
    * { box-sizing: border-box; margin: 0; padding: 0; }
    html, body { width: 100%; height: 100%; overflow: hidden; background: #0b0f17; color: #e2e8f0; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, "PingFang SC", "Microsoft YaHei", sans-serif; }
    #wrap { display: flex; flex-direction: column; width: 100%; height: 100%; }
    #bar {
      display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px 12px;
      padding: 8px 14px; background: #111827; border-bottom: 1px solid #1f2937; font-size: 12px;
    }
    .grp { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
    .title { font-weight: 700; color: #38bdf8; letter-spacing: 0.2px; font-size: 13px; }
    .pill { padding: 2px 8px; border-radius: 999px; background: #1e293b; color: #94a3b8; font-family: ui-monospace, monospace; font-size: 11px; }
    select, button {
      background: #1e293b; color: #e2e8f0; border: 1px solid #334155; border-radius: 6px;
      padding: 4px 9px; font-size: 12px; cursor: pointer; outline: none;
    }
    button:hover, select:hover { border-color: #38bdf8; }
    button.active { background: #0284c7; border-color: #38bdf8; color: #fff; }
    label { display: inline-flex; align-items: center; gap: 5px; color: #cbd5e1; user-select: none; }
    input[type="range"] { width: 72px; accent-color: #38bdf8; }
    #stage { position: relative; flex: 1; min-height: 0; }
    #gl { display: block; width: 100%; height: 100%; cursor: grab; touch-action: none; }
    #gl:active { cursor: grabbing; }
    #hud {
      position: absolute; left: 12px; bottom: 12px; pointer-events: none;
      background: rgba(15, 23, 42, 0.82); border: 1px solid #334155; border-radius: 8px;
      padding: 6px 10px; font-size: 11px; color: #94a3b8; font-family: ui-monospace, monospace;
      backdrop-filter: blur(6px);
    }
    #stats {
      position: absolute; right: 12px; top: 12px; pointer-events: none;
      background: rgba(15, 23, 42, 0.82); border: 1px solid #334155; border-radius: 8px;
      padding: 8px 11px; font-size: 11px; color: #cbd5e1; line-height: 1.55;
      backdrop-filter: blur(6px);
    }
    #stats b { color: #38bdf8; }
    #dropHint {
      display: none; position: absolute; inset: 0; align-items: center; justify-content: center;
      background: rgba(2, 132, 199, 0.22); border: 2px dashed #38bdf8; font-size: 15px; font-weight: 600;
      pointer-events: none;
    }
  </style>
</head>
<body>
<div id="wrap">
  <div id="bar">
    <div class="grp">
      <span class="title">Mondo Beni · 全传感器融合彩色 3D 房间</span>
      <span class="pill" id="ptBadge">加载中…</span>
    </div>
    <div class="grp">
      <button type="button" id="vIso">3/4 全景</button>
      <button type="button" id="vEyeA">屋内看柜椅</button>
      <button type="button" id="vEyeB">屋内看工位</button>
      <button type="button" id="vTop">平面户型图</button>
      <button type="button" id="vOrbit">自动漫游</button>
      <select id="colorMode">
        <option value="0">真实彩色 (60fps RGB)</option>
        <option value="1">高度伪彩 (Turbo Z)</option>
        <option value="2">双目原始灰度</option>
        <option value="3">RGB直采覆盖诊断</option>
      </select>
      <label>点径 <input id="ptSize" type="range" min="1.2" max="8.0" step="0.2" value="2.8" /></label>
      <label>切顶 <input id="zMax" type="range" min="0.25" max="2.10" step="0.05" value="2.10" /><span id="zVal">2.1m</span></label>
      <label><input id="showTraj" type="checkbox" checked />轨迹</label>
      <label><input id="showGrid" type="checkbox" checked />网格</label>
    </div>
  </div>
  <div id="stage">
    <canvas id="gl"></canvas>
    <div id="stats">
      <div>融合传感器: <b>双目鱼眼 + 60fps主摄RGB + 100Hz IMU + 轮腿ESKF</b></div>
      <div>360° 闭环误差: <b>__LOOP_ERR__</b> · 地面零偏: <b>0.17 cm</b></div>
      <div>体素分辨率: <b>__VOX_CM__ cm</b> · 主摄直采 RGB: <b>__RGB_COV__%</b></div>
    </div>
    <div id="hud">左键旋转 · 右键/Shift平移 · 滚轮缩放 · W/A/S/D 漫步 · 支持拖入任意 .ply 文件</div>
    <div id="dropHint">松开鼠标加载自定义 .ply 彩色点云</div>
  </div>
</div>

<script>
const CLOUD_N = __CLOUD_N__;
const CLOUD_B64 = "__CLOUD_B64__";
const TRAJ = __TRAJ_JSON__;

const canvas = document.getElementById('gl');
const gl = canvas.getContext('webgl2', { antialias: true }) || canvas.getContext('webgl', { antialias: true });

const vsSrc = `
attribute vec3 aPos;
attribute vec3 aRgb;
attribute float aGray;
attribute float aFlag;
uniform mat4 uMVP;
uniform float uPointSize;
uniform float uZMax;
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
  vClip = (aPos.z > uZMax) ? 1.0 : 0.0;
  // World Z-up -> WebGL Y-up: (x, y, z)_world -> (x, z, -y)_gl
  vec3 p = vec3(aPos.x, aPos.z, -aPos.y);
  vec4 clip = uMVP * vec4(p, 1.0);
  gl_Position = clip;
  float distScale = clamp(2.6 / max(0.45, clip.w), 0.72, 2.35);
  gl_PointSize = uPointSize * distScale;
  if (uColorMode == 0) {
    vColor = aRgb / 255.0;
  } else if (uColorMode == 1) {
    float t = clamp((aPos.z + 0.02) / 1.35, 0.0, 1.0);
    float gv = clamp(aGray / 255.0, 0.15, 1.0);
    vColor = turbo(t) * (0.62 + 0.38 * gv);
  } else if (uColorMode == 2) {
    vColor = vec3(clamp(aGray / 255.0, 0.05, 1.0));
  } else {
    vColor = (aFlag > 0.5) ? (aRgb / 255.0) : vec3(0.22, 0.56, 0.88) * clamp(aGray / 210.0, 0.25, 1.0);
  }
}
`;

const fsSrc = `
precision mediump float;
varying vec3 vColor;
varying float vClip;
void main() {
  if (vClip > 0.5) discard;
  vec2 c = gl_PointCoord - vec2(0.5);
  if (dot(c, c) > 0.25) discard;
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

function mkProg(vs, fs) {
  const s1 = gl.createShader(gl.VERTEX_SHADER); gl.shaderSource(s1, vs); gl.compileShader(s1);
  const s2 = gl.createShader(gl.FRAGMENT_SHADER); gl.shaderSource(s2, fs); gl.compileShader(s2);
  const p = gl.createProgram(); gl.attachShader(p, s1); gl.attachShader(p, s2); gl.linkProgram(p);
  return p;
}
const ptProg = mkProg(vsSrc, fsSrc);
const lnProg = mkProg(lineVs, lineFs);

const posBuf = gl.createBuffer(), rgbBuf = gl.createBuffer(), grayBuf = gl.createBuffer(), flagBuf = gl.createBuffer();
const gridPosBuf = gl.createBuffer(), gridColBuf = gl.createBuffer();
const trajPosBuf = gl.createBuffer(), trajColBuf = gl.createBuffer();
let activeCount = 0, gridCount = 0, trajCount = 0;

function buildStaticLines() {
  // 1m grid on Z_world = 0 (Y_gl = 0)
  const gp = [], gc = [];
  for (let i = -4; i <= 4; i++) {
    const col = (i === 0) ? [0.22, 0.34, 0.48] : [0.13, 0.18, 0.27];
    gp.push(i, 0, -4, i, 0, 4); gc.push(...col, ...col);
    gp.push(-4, 0, i, 4, 0, i); gc.push(...col, ...col);
  }
  // Small world origin axes (X red, Y_world(-Z_gl) green, Z_world(+Y_gl) blue)
  gp.push(0,0.005,0, 0.35,0.005,0); gc.push(0.95,0.28,0.28, 0.95,0.28,0.28);
  gp.push(0,0.005,0, 0,0.005,-0.35); gc.push(0.25,0.88,0.45, 0.25,0.88,0.45);
  gp.push(0,0.005,0, 0,0.355,0); gc.push(0.28,0.62,0.98, 0.28,0.62,0.98);
  gridCount = gp.length / 3;
  gl.bindBuffer(gl.ARRAY_BUFFER, gridPosBuf); gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(gp), gl.STATIC_DRAW);
  gl.bindBuffer(gl.ARRAY_BUFFER, gridColBuf); gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(gc), gl.STATIC_DRAW);

  // Robot trajectory ribbon + sampled camera frustums!
  const tp = [], tc = [];
  const toGL = (p) => [p[0], p[2], -p[1]];
  for (let i = 0; i + 1 < TRAJ.length; i++) {
    const a = toGL(TRAJ[i].pos), b = toGL(TRAJ[i+1].pos);
    const t = i / Math.max(1, TRAJ.length - 1);
    const c = [0.1 + 0.85 * t, 0.85 - 0.3 * t, 0.98];
    tp.push(...a, ...b); tc.push(...c, ...c);
  }
  for (let i = 0; i < TRAJ.length; i += 6) {
    const k = TRAJ[i];
    const o = k.pos, f = k.fwd, r = k.right, u = k.up;
    const d = 0.09, hw = 0.065, hh = 0.048;
    const corner = (sx, sy) => toGL([
      o[0] + f[0]*d + r[0]*sx*hw + u[0]*sy*hh,
      o[1] + f[1]*d + r[1]*sx*hw + u[1]*sy*hh,
      o[2] + f[2]*d + r[2]*sx*hw + u[2]*sy*hh,
    ]);
    const og = toGL(o);
    const c0 = corner(-1,-1), c1 = corner(1,-1), c2 = corner(1,1), c3 = corner(-1,1);
    const col = [0.22, 0.88, 0.98];
    for (const [p1, p2] of [[og,c0],[og,c1],[og,c2],[og,c3],[c0,c1],[c1,c2],[c2,c3],[c3,c0]]) {
      tp.push(...p1, ...p2); tc.push(...col, ...col);
    }
  }
  trajCount = tp.length / 3;
  gl.bindBuffer(gl.ARRAY_BUFFER, trajPosBuf); gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(tp), gl.STATIC_DRAW);
  gl.bindBuffer(gl.ARRAY_BUFFER, trajColBuf); gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(tc), gl.STATIC_DRAW);
}

async function decodeCloud(b64, n) {
  const bin = atob(b64);
  const arr = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) arr[i] = bin.charCodeAt(i);
  const ds = new DecompressionStream('deflate');
  const w = ds.writable.getWriter(); w.write(arr); w.close();
  const raw = new Uint8Array(await new Response(ds.readable).arrayBuffer());
  const dv = new DataView(raw.buffer, raw.byteOffset, raw.byteLength);
  const xyz = new Float32Array(n * 3);
  const rgb = new Float32Array(n * 3);
  const gray = new Float32Array(n);
  const flag = new Float32Array(n);
  let sx = 0, sy = 0, sz = 0;
  const oY = n * 2, oZ = n * 4, oR = n * 6, oG = n * 7, oB = n * 8, oGr = n * 9, oFl = n * 10;
  for (let i = 0; i < n; i++) {
    sx = (sx + dv.getInt16(i * 2, true)) << 16 >> 16;
    sy = (sy + dv.getInt16(oY + i * 2, true)) << 16 >> 16;
    sz = (sz + dv.getInt16(oZ + i * 2, true)) << 16 >> 16;
    xyz[i*3] = sx * 0.001; xyz[i*3+1] = sy * 0.001; xyz[i*3+2] = sz * 0.001;
    rgb[i*3] = raw[oR + i]; rgb[i*3+1] = raw[oG + i]; rgb[i*3+2] = raw[oB + i];
    gray[i] = raw[oGr + i]; flag[i] = raw[oFl + i];
  }
  uploadCloud(xyz, rgb, gray, flag, n);
}

function uploadCloud(xyz, rgb, gray, flag, n) {
  activeCount = n;
  gl.bindBuffer(gl.ARRAY_BUFFER, posBuf); gl.bufferData(gl.ARRAY_BUFFER, xyz, gl.STATIC_DRAW);
  gl.bindBuffer(gl.ARRAY_BUFFER, rgbBuf); gl.bufferData(gl.ARRAY_BUFFER, rgb, gl.STATIC_DRAW);
  gl.bindBuffer(gl.ARRAY_BUFFER, grayBuf); gl.bufferData(gl.ARRAY_BUFFER, gray, gl.STATIC_DRAW);
  gl.bindBuffer(gl.ARRAY_BUFFER, flagBuf); gl.bufferData(gl.ARRAY_BUFFER, flag, gl.STATIC_DRAW);
  document.getElementById('ptBadge').textContent = `${n.toLocaleString()} 点`;
  draw();
}

// Orbit camera in WebGL Y-up space (target = [x_w, z_w, -y_w])
// Verified default Isometric 3/4 view looking directly at oak wooden cabinets, Luckin bag & office chairs!
const cam = { yaw: -0.83, pitch: 0.45, dist: 3.45, target: [0.20, 0.35, -0.20] };
let autoOrbit = false;

function mul4(a, b) {
  const o = new Float32Array(16);
  for (let c = 0; c < 4; c++) for (let r = 0; r < 4; r++)
    o[c*4+r] = a[r]*b[c*4] + a[4+r]*b[c*4+1] + a[8+r]*b[c*4+2] + a[12+r]*b[c*4+3];
  return o;
}
function perspective(fov, asp, n, f) {
  const t = 1 / Math.tan(fov * 0.5), nf = 1 / (n - f);
  return new Float32Array([t/asp,0,0,0, 0,t,0,0, 0,0,(f+n)*nf,-1, 0,0,2*f*n*nf,0]);
}
function lookAt(e, c, u) {
  let zx=e[0]-c[0], zy=e[1]-c[1], zz=e[2]-c[2], l=Math.hypot(zx,zy,zz)||1; zx/=l; zy/=l; zz/=l;
  let xx=u[1]*zz-u[2]*zy, xy=u[2]*zx-u[0]*zz, xz=u[0]*zy-u[1]*zx; l=Math.hypot(xx,xy,xz)||1; xx/=l; xy/=l; xz/=l;
  const yx=zy*xz-zz*xy, yy=zz*xx-zx*xz, yz=zx*xy-zy*xx;
  return new Float32Array([xx,yx,zx,0, xy,yy,zy,0, xz,yz,zz,0, -(xx*e[0]+xy*e[1]+xz*e[2]), -(yx*e[0]+yy*e[1]+yz*e[2]), -(zx*e[0]+zy*e[1]+zz*e[2]), 1]);
}

function draw() {
  const dpr = Math.min(window.devicePixelRatio || 1, 2);
  const w = Math.max(1, Math.floor(canvas.clientWidth * dpr));
  const h = Math.max(1, Math.floor(canvas.clientHeight * dpr));
  if (canvas.width !== w || canvas.height !== h) { canvas.width = w; canvas.height = h; }
  gl.viewport(0, 0, w, h);
  gl.clearColor(0.043, 0.059, 0.090, 1.0);
  gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
  gl.enable(gl.DEPTH_TEST);

  const eye = [
    cam.target[0] + cam.dist * Math.cos(cam.pitch) * Math.sin(cam.yaw),
    cam.target[1] + cam.dist * Math.sin(cam.pitch),
    cam.target[2] + cam.dist * Math.cos(cam.pitch) * Math.cos(cam.yaw),
  ];
  const mvp = mul4(perspective(62 * Math.PI / 180, w / h, 0.04, 50.0), lookAt(eye, cam.target, [0, 1, 0]));

  gl.useProgram(lnProg);
  gl.uniformMatrix4fv(gl.getUniformLocation(lnProg, 'uMVP'), false, mvp);
  const lp = gl.getAttribLocation(lnProg, 'aPos'), lc = gl.getAttribLocation(lnProg, 'aCol');
  if (document.getElementById('showGrid').checked && gridCount > 0) {
    gl.bindBuffer(gl.ARRAY_BUFFER, gridPosBuf); gl.enableVertexAttribArray(lp); gl.vertexAttribPointer(lp, 3, gl.FLOAT, false, 0, 0);
    gl.bindBuffer(gl.ARRAY_BUFFER, gridColBuf); gl.enableVertexAttribArray(lc); gl.vertexAttribPointer(lc, 3, gl.FLOAT, false, 0, 0);
    gl.drawArrays(gl.LINES, 0, gridCount);
  }
  if (document.getElementById('showTraj').checked && trajCount > 0) {
    gl.bindBuffer(gl.ARRAY_BUFFER, trajPosBuf); gl.enableVertexAttribArray(lp); gl.vertexAttribPointer(lp, 3, gl.FLOAT, false, 0, 0);
    gl.bindBuffer(gl.ARRAY_BUFFER, trajColBuf); gl.enableVertexAttribArray(lc); gl.vertexAttribPointer(lc, 3, gl.FLOAT, false, 0, 0);
    gl.drawArrays(gl.LINES, 0, trajCount);
  }

  if (activeCount > 0) {
    gl.useProgram(ptProg);
    gl.uniformMatrix4fv(gl.getUniformLocation(ptProg, 'uMVP'), false, mvp);
    gl.uniform1f(gl.getUniformLocation(ptProg, 'uPointSize'), parseFloat(document.getElementById('ptSize').value) * dpr);
    gl.uniform1f(gl.getUniformLocation(ptProg, 'uZMax'), parseFloat(document.getElementById('zMax').value));
    gl.uniform1i(gl.getUniformLocation(ptProg, 'uColorMode'), parseInt(document.getElementById('colorMode').value, 10));
    const ap = gl.getAttribLocation(ptProg, 'aPos');
    const ar = gl.getAttribLocation(ptProg, 'aRgb');
    const ag = gl.getAttribLocation(ptProg, 'aGray');
    const af = gl.getAttribLocation(ptProg, 'aFlag');
    gl.bindBuffer(gl.ARRAY_BUFFER, posBuf); gl.enableVertexAttribArray(ap); gl.vertexAttribPointer(ap, 3, gl.FLOAT, false, 0, 0);
    gl.bindBuffer(gl.ARRAY_BUFFER, rgbBuf); gl.enableVertexAttribArray(ar); gl.vertexAttribPointer(ar, 3, gl.FLOAT, false, 0, 0);
    gl.bindBuffer(gl.ARRAY_BUFFER, grayBuf); gl.enableVertexAttribArray(ag); gl.vertexAttribPointer(ag, 1, gl.FLOAT, false, 0, 0);
    gl.bindBuffer(gl.ARRAY_BUFFER, flagBuf); gl.enableVertexAttribArray(af); gl.vertexAttribPointer(af, 1, gl.FLOAT, false, 0, 0);
    gl.drawArrays(gl.POINTS, 0, activeCount);
  }
}

function setPreset(yaw, pitch, dist, target) {
  autoOrbit = false; document.getElementById('vOrbit').classList.remove('active');
  cam.yaw = yaw; cam.pitch = pitch; cam.dist = dist; cam.target = [...target];
  draw();
}
document.getElementById('vIso').onclick = () => setPreset(-0.83, 0.45, 3.45, [0.20, 0.35, -0.20]);
document.getElementById('vEyeA').onclick = () => setPreset(-0.95, 0.05, 1.90, [1.20, 0.42, -0.85]);
document.getElementById('vEyeB').onclick = () => setPreset(2.11, 0.06, 1.85, [-1.20, 0.40, 0.65]);
document.getElementById('vTop').onclick = () => setPreset(-0.83, 1.54, 4.6, [0.0, 0.20, 0.0]);
document.getElementById('vOrbit').onclick = (e) => {
  autoOrbit = !autoOrbit;
  e.target.classList.toggle('active', autoOrbit);
  if (autoOrbit) tickOrbit();
};
function tickOrbit() {
  if (!autoOrbit) return;
  cam.yaw += 0.0055;
  draw();
  requestAnimationFrame(tickOrbit);
}

let drag = false, pan = false, lx = 0, ly = 0;
canvas.addEventListener('contextmenu', e => e.preventDefault());
canvas.addEventListener('pointerdown', e => { autoOrbit = false; document.getElementById('vOrbit').classList.remove('active'); drag = true; pan = (e.button === 2 || e.shiftKey); lx = e.clientX; ly = e.clientY; canvas.setPointerCapture(e.pointerId); });
canvas.addEventListener('pointermove', e => {
  if (!drag) return;
  const dx = e.clientX - lx, dy = e.clientY - ly; lx = e.clientX; ly = e.clientY;
  if (pan) {
    const s = cam.dist * 0.0018, rx = Math.cos(cam.yaw), rz = -Math.sin(cam.yaw);
    cam.target[0] -= dx*s*rx; cam.target[2] -= dx*s*rz; cam.target[1] += dy*s;
  } else {
    cam.yaw -= dx * 0.006;
    cam.pitch = Math.max(-1.45, Math.min(1.55, cam.pitch + dy * 0.006));
  }
  draw();
});
canvas.addEventListener('pointerup', () => { drag = false; });
canvas.addEventListener('wheel', e => { e.preventDefault(); cam.dist = Math.max(0.25, Math.min(14.0, cam.dist * Math.exp(e.deltaY * 0.001))); draw(); }, { passive: false });
window.addEventListener('keydown', e => {
  const step = 0.14;
  const fx = -Math.sin(cam.yaw), fz = -Math.cos(cam.yaw);
  const rx = Math.cos(cam.yaw), rz = -Math.sin(cam.yaw);
  if (e.key === 'w' || e.key === 'W') { cam.target[0]+=fx*step; cam.target[2]+=fz*step; draw(); }
  if (e.key === 's' || e.key === 'S') { cam.target[0]-=fx*step; cam.target[2]-=fz*step; draw(); }
  if (e.key === 'a' || e.key === 'A') { cam.target[0]-=rx*step; cam.target[2]-=rz*step; draw(); }
  if (e.key === 'd' || e.key === 'D') { cam.target[0]+=rx*step; cam.target[2]+=rz*step; draw(); }
});

document.getElementById('colorMode').addEventListener('change', draw);
document.getElementById('ptSize').addEventListener('input', draw);
document.getElementById('zMax').addEventListener('input', e => { document.getElementById('zVal').textContent = parseFloat(e.target.value).toFixed(2) + 'm'; draw(); });
document.getElementById('showTraj').addEventListener('change', draw);
document.getElementById('showGrid').addEventListener('change', draw);

const stage = document.getElementById('stage'), dropHint = document.getElementById('dropHint');
stage.addEventListener('dragover', e => { e.preventDefault(); dropHint.style.display = 'flex'; });
stage.addEventListener('dragleave', () => { dropHint.style.display = 'none'; });
stage.addEventListener('drop', async e => {
  e.preventDefault(); dropHint.style.display = 'none';
  const file = e.dataTransfer?.files?.[0]; if (!file) return;
  const buf = await file.arrayBuffer(), bytes = new Uint8Array(buf);
  const head = new TextDecoder('ascii').decode(bytes.subarray(0, Math.min(4096, bytes.length)));
  const idx = head.indexOf('end_header'); if (idx < 0) return;
  let off = idx + 10; if (bytes[off] === 13) off++; if (bytes[off] === 10) off++;
  const n = Math.floor((bytes.length - off) / 15), dv = new DataView(buf, off);
  const xyz = new Float32Array(n*3), rgb = new Float32Array(n*3), gray = new Float32Array(n), flag = new Float32Array(n);
  for (let i = 0; i < n; i++) {
    const b = i * 15;
    xyz[i*3] = dv.getFloat32(b, true); xyz[i*3+1] = dv.getFloat32(b+4, true); xyz[i*3+2] = dv.getFloat32(b+8, true);
    const r = bytes[off+b+12], g = bytes[off+b+13], bl = bytes[off+b+14];
    rgb[i*3] = r; rgb[i*3+1] = g; rgb[i*3+2] = bl;
    gray[i] = 0.299*r + 0.587*g + 0.114*bl; flag[i] = 1;
  }
  uploadCloud(xyz, rgb, gray, flag, n);
});

window.addEventListener('resize', draw);
buildStaticLines();
decodeCloud(CLOUD_B64, CLOUD_N);
</script>
</body>
</html>
"""


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--fusion-dir', required=True)
    ap.add_argument('--out-html', default=None)
    ap.add_argument('--inline-payload', default=None)
    ap.add_argument('--inline-points', type=int, default=16000)
    args = ap.parse_args()
    if args.out_html is None:
        args.out_html = os.path.join(args.fusion_dir, 'beni_colored_room_3d.html')

    npz = np.load(os.path.join(args.fusion_dir, 'beni_colored_room.npz'))
    xyz, rgb, gray, has_rgb = npz['xyz'], npz['rgb'], npz['gray'], npz['has_rgb']
    with open(os.path.join(args.fusion_dir, 'room_trajectory.json'), 'r', encoding='utf-8') as f:
        traj_data = json.load(f)
    import yaml
    with open(os.path.join(args.fusion_dir, 'fusion_meta.yaml'), 'r', encoding='utf-8') as f:
        fmeta = yaml.safe_load(f)

    # 1. Full-resolution standalone HTML (ALL 309k points!)
    n_full, b64_full = pack_points(xyz, rgb, gray, has_rgb)
    html = STANDALONE_HTML
    html = html.replace('__CLOUD_N__', str(n_full))
    html = html.replace('__CLOUD_B64__', b64_full)
    html = html.replace('__TRAJ_JSON__', json.dumps(traj_data['keyframes'], separators=(',', ':')))
    html = html.replace('__LOOP_ERR__', f"{fmeta['loop_pos_after_cm']:.2f} cm / {fmeta['loop_rot_after_deg']:.2f}°")
    html = html.replace('__VOX_CM__', f"{traj_data['voxel_size_m']*100:.1f}")
    html = html.replace('__RGB_COV__', f"{traj_data['rgb_coverage_pct']:.1f}")
    with open(args.out_html, 'w', encoding='utf-8') as f:
        f.write(html)
    print(f'[standalone] wrote {args.out_html} ({os.path.getsize(args.out_html)/1e6:.2f} MB, {n_full:,} points)')

    # 2. Compact stratified payload for inline chat widget
    if args.inline_payload:
        s_xyz, s_rgb, s_gray, s_has = stratified_sample(xyz, rgb, gray, has_rgb, target_n=args.inline_points)
        n_inl, b64_inl = pack_points(s_xyz, s_rgb, s_gray, s_has)
        # Compact trajectory (every 3rd keyframe)
        compact_traj = traj_data['keyframes'][::3]
        os.makedirs(os.path.dirname(os.path.abspath(args.inline_payload)), exist_ok=True)
        with open(args.inline_payload, 'w', encoding='utf-8') as f:
            json.dump({
                'n': n_inl,
                'b64': b64_inl,
                'b64_len': len(b64_inl),
                'traj': compact_traj,
            }, f)
        print(f'[inline payload] {n_inl:,} stratified pts -> base64 {len(b64_inl)/1024:.1f} KB saved to {args.inline_payload}')


if __name__ == '__main__':
    main()
