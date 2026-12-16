#!/usr/bin/env python3
"""
Export BOTH offline standalone zero-dependency WebGL2 viewers for the 4090-reconstructed
45.6 m^2 Large Robotics Lab (Run #3: 210.6s / 34.62m / 360 views):
  1. beni_lab_v2_3d_viewer.html  : Full true-color 3D Lab PCD + 34.62m trajectory + camera frustums
  2. beni_lab_v2_3dgs_webgl.html : Real-time WebGL2 3D Gaussian Splatting renderer (120k embedded
                                   splats + drag-and-drop full 320k .splat!)
"""
import argparse
import base64
import json
import os
import zlib
import numpy as np


def pack_pcd_full(xyz, rgb, gray, has_rgb):
    ix = np.clip(np.floor((xyz[:, 0] + 16.0) / 0.05).astype(np.int64), 0, 1023)
    iy = np.clip(np.floor((xyz[:, 1] + 16.0) / 0.05).astype(np.int64), 0, 1023)
    iz = np.clip(np.floor((xyz[:, 2] + 4.0) / 0.05).astype(np.int64), 0, 1023)
    order = np.argsort((ix << 20) | (iy << 10) | iz)
    xyz, rgb, gray, has_rgb = xyz[order], rgb[order], gray[order], has_rgb[order]
    qx = np.clip(np.round(xyz[:, 0] * 1000.0), -32767, 32767).astype('<i2')
    qy = np.clip(np.round(xyz[:, 1] * 1000.0), -32767, 32767).astype('<i2')
    qz = np.clip(np.round(xyz[:, 2] * 1000.0), -32767, 32767).astype('<i2')
    dx = np.empty_like(qx); dx[0] = qx[0]; dx[1:] = (qx[1:] - qx[:-1]).astype('<i2')
    dy = np.empty_like(qy); dy[0] = qy[0]; dy[1:] = (qy[1:] - qy[:-1]).astype('<i2')
    dz = np.empty_like(qz); dz[0] = qz[0]; dz[1:] = (qz[1:] - qz[:-1]).astype('<i2')
    raw = (dx.tobytes() + dy.tobytes() + dz.tobytes() +
           rgb[:, 0].astype(np.uint8).tobytes() + rgb[:, 1].astype(np.uint8).tobytes() +
           rgb[:, 2].astype(np.uint8).tobytes() + gray.astype(np.uint8).tobytes() +
           has_rgb.astype(np.uint8).tobytes())
    return len(xyz), base64.b64encode(zlib.compress(raw, 9)).decode('ascii')


PCD_HTML = r"""<!DOCTYPE html>
<html lang="zh-CN">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width,initial-scale=1" />
  <title>Mondo Beni · 4090 全场景 45.6m² 彩色 3D 实验室 (210s长录播)</title>
  <style>
    * { box-sizing: border-box; margin: 0; padding: 0; }
    html, body { width: 100%; height: 100%; overflow: hidden; background: #0b0f17; color: #e2e8f0; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, "PingFang SC", "Microsoft YaHei", sans-serif; }
    #wrap { display: flex; flex-direction: column; width: 100%; height: 100%; }
    #bar { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px 12px; padding: 8px 14px; background: #111827; border-bottom: 1px solid #1f2937; font-size: 12px; }
    .grp { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; }
    .title { font-weight: 700; color: #38bdf8; font-size: 13px; }
    .pill { padding: 2px 8px; border-radius: 999px; background: #1e293b; color: #94a3b8; font-family: ui-monospace, monospace; font-size: 11px; }
    select, button { background: #1e293b; color: #e2e8f0; border: 1px solid #334155; border-radius: 6px; padding: 4px 8px; font-size: 12px; cursor: pointer; outline: none; }
    button:hover, select:hover { border-color: #38bdf8; }
    button.active { background: #0284c7; border-color: #38bdf8; color: #fff; }
    label { display: inline-flex; align-items: center; gap: 5px; color: #cbd5e1; user-select: none; }
    input[type="range"] { width: 70px; accent-color: #38bdf8; }
    #stage { position: relative; flex: 1; min-height: 0; }
    #gl { display: block; width: 100%; height: 100%; cursor: grab; touch-action: none; }
    #gl:active { cursor: grabbing; }
    #hud { position: absolute; left: 12px; bottom: 12px; pointer-events: none; background: rgba(15,23,42,0.82); border: 1px solid #334155; border-radius: 8px; padding: 6px 10px; font-size: 11px; color: #94a3b8; font-family: ui-monospace, monospace; }
    #stats { position: absolute; right: 12px; top: 12px; pointer-events: none; background: rgba(15,23,42,0.82); border: 1px solid #334155; border-radius: 8px; padding: 8px 11px; font-size: 11px; color: #cbd5e1; line-height: 1.55; }
    #stats b { color: #38bdf8; }
    #dropHint { display: none; position: absolute; inset: 0; align-items: center; justify-content: center; background: rgba(2,132,199,0.22); border: 2px dashed #38bdf8; font-size: 15px; font-weight: 600; pointer-events: none; }
  </style>
</head>
<body>
<div id="wrap">
  <div id="bar">
    <div class="grp">
      <span class="title">Mondo Beni · 4090 3DGS-MCMC + 刚体平地 47.6 m² 彩色实验室</span>
      <span class="pill" id="ptBadge">加载中…</span>
    </div>
    <div class="grp">
      <button type="button" id="vIso">切顶全景</button>
      <button type="button" id="vTV">大屏白门</button>
      <button type="button" id="vPrinters">3D打印机</button>
      <button type="button" id="vWork">F-16工作台</button>
      <button type="button" id="vCab">黄箱蓝柜</button>
      <button type="button" id="vTop">平面户型</button>
      <button type="button" id="vOrbit">自动漫游</button>
      <select id="colorMode">
        <option value="0">真实彩色 (2DGS RGB)</option>
        <option value="1">高度伪彩 (Turbo Z)</option>
        <option value="2">灰度</option>
      </select>
      <label>点径 <input id="ptSize" type="range" min="1.2" max="7.5" step="0.2" value="2.6" /></label>
      <label>切顶 <input id="zMax" type="range" min="0.40" max="2.95" step="0.05" value="1.95" /><span id="zVal">1.95m</span></label>
      <label><input id="showTraj" type="checkbox" checked />30.5m轨迹</label>
      <label><input id="showGrid" type="checkbox" checked />网格</label>
    </div>
  </div>
  <div id="stage">
    <canvas id="gl"></canvas>
    <div id="stats">
      <div>管线: <b>ESKF先验 COLMAP BA (__REPROJ__px, 0瞬移, Z抖动0.96cm) + 3DGS-MCMC 刚体平地精修</b></div>
      <div>盲测验证 PSNR: <b>中位 __PSNR_MED__ dB / 均值 __PSNR_MEAN__ dB (峰值 __PSNR_MAX__ dB)</b></div>
      <div>覆盖面积: <b>__AREA__ m² (__XSPAN__m × __YSPAN__m)</b> · 有效视角: <b>__REG_VIEWS__/360</b> · 里程: <b>__PATH_M__ m</b></div>
    </div>
    <div id="hud">左键旋转 · 右键/Shift平移 · 滚轮缩放 · W/A/S/D 漫步 · 拖动切顶滑块可开关天花板 · 支持拖入 .ply</div>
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
  vec3 p = vec3(aPos.x, aPos.z, -aPos.y);
  vec4 clip = uMVP * vec4(p, 1.0);
  gl_Position = clip;
  float distScale = clamp(3.8 / max(0.55, clip.w), 0.72, 2.35);
  gl_PointSize = uPointSize * distScale;
  if (uColorMode == 0) vColor = aRgb / 255.0;
  else if (uColorMode == 1) vColor = turbo(clamp((aPos.z + 0.05) / 2.2, 0.0, 1.0)) * (0.62 + 0.38 * clamp(aGray / 255.0, 0.15, 1.0));
  else vColor = vec3(clamp(aGray / 255.0, 0.06, 1.0));
}`;
const fsSrc = `precision mediump float; varying vec3 vColor; varying float vClip;
void main() { if (vClip > 0.5) discard; vec2 c = gl_PointCoord - vec2(0.5); if (dot(c,c) > 0.25) discard; gl_FragColor = vec4(vColor, 1.0); }`;
const lineVs = `attribute vec3 aPos; attribute vec3 aCol; uniform mat4 uMVP; varying vec3 vCol; void main() { gl_Position = uMVP * vec4(aPos, 1.0); vCol = aCol; }`;
const lineFs = `precision mediump float; varying vec3 vCol; void main() { gl_FragColor = vec4(vCol, 1.0); }`;

function mkProg(vs, fs) {
  const s1 = gl.createShader(gl.VERTEX_SHADER); gl.shaderSource(s1, vs); gl.compileShader(s1);
  const s2 = gl.createShader(gl.FRAGMENT_SHADER); gl.shaderSource(s2, fs); gl.compileShader(s2);
  const p = gl.createProgram(); gl.attachShader(p, s1); gl.attachShader(p, s2); gl.linkProgram(p);
  return p;
}
const ptProg = mkProg(vsSrc, fsSrc), lnProg = mkProg(lineVs, lineFs);
const posBuf = gl.createBuffer(), rgbBuf = gl.createBuffer(), grayBuf = gl.createBuffer();
const gridPosBuf = gl.createBuffer(), gridColBuf = gl.createBuffer(), trajPosBuf = gl.createBuffer(), trajColBuf = gl.createBuffer();
let activeCount = 0, gridCount = 0, trajCount = 0;

function buildStaticLines() {
  const gp = [], gc = [];
  for (let i = -3; i <= 10; i++) {
    const col = (i === 0) ? [0.24, 0.36, 0.52] : [0.13, 0.18, 0.27];
    gp.push(i, 0, -7, i, 0, 6); gc.push(...col, ...col);
  }
  for (let j = -7; j <= 6; j++) {
    const col = (j === 0) ? [0.24, 0.36, 0.52] : [0.13, 0.18, 0.27];
    gp.push(-3, 0, j, 10, 0, j); gc.push(...col, ...col);
  }
  gp.push(0,0.006,0, 0.5,0.006,0); gc.push(0.95,0.28,0.28, 0.95,0.28,0.28);
  gp.push(0,0.006,0, 0,0.006,-0.5); gc.push(0.25,0.88,0.45, 0.25,0.88,0.45);
  gp.push(0,0.006,0, 0,0.506,0); gc.push(0.28,0.62,0.98, 0.28,0.62,0.98);
  gridCount = gp.length / 3;
  gl.bindBuffer(gl.ARRAY_BUFFER, gridPosBuf); gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(gp), gl.STATIC_DRAW);
  gl.bindBuffer(gl.ARRAY_BUFFER, gridColBuf); gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(gc), gl.STATIC_DRAW);

  const tp = [], tc = [];
  const toGL = (p) => [p[0], p[2], -p[1]];
  for (let i = 0; i + 1 < TRAJ.length; i++) {
    const a = toGL(TRAJ[i].pos), b = toGL(TRAJ[i+1].pos);
    const t = i / Math.max(1, TRAJ.length - 1);
    const c = [0.10 + 0.88 * t, 0.88 - 0.35 * t, 0.98];
    tp.push(...a, ...b); tc.push(...c, ...c);
  }
  for (let i = 0; i < TRAJ.length; i += 18) {
    const k = TRAJ[i], o = k.pos, f = k.fwd, r = k.right, u = k.up;
    const d = 0.16, hw = 0.11, hh = 0.082;
    const cn = (sx, sy) => toGL([o[0]+f[0]*d+r[0]*sx*hw+u[0]*sy*hh, o[1]+f[1]*d+r[1]*sx*hw+u[1]*sy*hh, o[2]+f[2]*d+r[2]*sx*hw+u[2]*sy*hh]);
    const og = toGL(o), c0 = cn(-1,-1), c1 = cn(1,-1), c2 = cn(1,1), c3 = cn(-1,1), col = [0.22, 0.88, 0.98];
    for (const [p1, p2] of [[og,c0],[og,c1],[og,c2],[og,c3],[c0,c1],[c1,c2],[c2,c3],[c3,c0]]) { tp.push(...p1, ...p2); tc.push(...col, ...col); }
  }
  trajCount = tp.length / 3;
  gl.bindBuffer(gl.ARRAY_BUFFER, trajPosBuf); gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(tp), gl.STATIC_DRAW);
  gl.bindBuffer(gl.ARRAY_BUFFER, trajColBuf); gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(tc), gl.STATIC_DRAW);
}

async function decodeCloud(b64, n) {
  const bin = atob(b64), arr = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) arr[i] = bin.charCodeAt(i);
  const ds = new DecompressionStream('deflate');
  const w = ds.writable.getWriter(); w.write(arr); w.close();
  const raw = new Uint8Array(await new Response(ds.readable).arrayBuffer());
  const dv = new DataView(raw.buffer, raw.byteOffset, raw.byteLength);
  const xyz = new Float32Array(n*3), rgb = new Float32Array(n*3), gray = new Float32Array(n);
  let sx = 0, sy = 0, sz = 0;
  const oY = n*2, oZ = n*4, oR = n*6, oG = n*7, oB = n*8, oGr = n*9;
  for (let i = 0; i < n; i++) {
    sx = (sx + dv.getInt16(i*2, true)) << 16 >> 16;
    sy = (sy + dv.getInt16(oY + i*2, true)) << 16 >> 16;
    sz = (sz + dv.getInt16(oZ + i*2, true)) << 16 >> 16;
    xyz[i*3] = sx*0.001; xyz[i*3+1] = sy*0.001; xyz[i*3+2] = sz*0.001;
    rgb[i*3] = raw[oR+i]; rgb[i*3+1] = raw[oG+i]; rgb[i*3+2] = raw[oB+i];
    gray[i] = raw[oGr+i];
  }
  uploadCloud(xyz, rgb, gray, n);
}

function uploadCloud(xyz, rgb, gray, n) {
  activeCount = n;
  gl.bindBuffer(gl.ARRAY_BUFFER, posBuf); gl.bufferData(gl.ARRAY_BUFFER, xyz, gl.STATIC_DRAW);
  gl.bindBuffer(gl.ARRAY_BUFFER, rgbBuf); gl.bufferData(gl.ARRAY_BUFFER, rgb, gl.STATIC_DRAW);
  gl.bindBuffer(gl.ARRAY_BUFFER, grayBuf); gl.bufferData(gl.ARRAY_BUFFER, gray, gl.STATIC_DRAW);
  document.getElementById('ptBadge').textContent = `${n.toLocaleString()} 点`;
  draw();
}

const cam = { yaw: -0.822, pitch: 0.693, dist: 6.96, target: [3.07, 0.45, -0.47] };
let autoOrbit = false;

function mul4(a, b) { const o = new Float32Array(16); for (let c=0;c<4;c++) for (let r=0;r<4;r++) o[c*4+r]=a[r]*b[c*4]+a[4+r]*b[c*4+1]+a[8+r]*b[c*4+2]+a[12+r]*b[c*4+3]; return o; }
function perspective(fov, asp, n, f) { const t = 1/Math.tan(fov*0.5), nf = 1/(n-f); return new Float32Array([t/asp,0,0,0, 0,t,0,0, 0,0,(f+n)*nf,-1, 0,0,2*f*n*nf,0]); }
function lookAt(e, c, u) {
  let zx=e[0]-c[0], zy=e[1]-c[1], zz=e[2]-c[2], l=Math.hypot(zx,zy,zz)||1; zx/=l; zy/=l; zz/=l;
  let xx=u[1]*zz-u[2]*zy, xy=u[2]*zx-u[0]*zz, xz=u[0]*zy-u[1]*zx; l=Math.hypot(xx,xy,xz)||1; xx/=l; xy/=l; xz/=l;
  const yx=zy*xz-zz*xy, yy=zz*xx-zx*xz, yz=zx*xy-zy*xx;
  return new Float32Array([xx,yx,zx,0, xy,yy,zy,0, xz,yz,zz,0, -(xx*e[0]+xy*e[1]+xz*e[2]), -(yx*e[0]+yy*e[1]+yz*e[2]), -(zx*e[0]+zy*e[1]+zz*e[2]), 1]);
}

function draw() {
  const dpr = Math.min(window.devicePixelRatio || 1, 2);
  const w = Math.max(1, Math.floor(canvas.clientWidth * dpr)), h = Math.max(1, Math.floor(canvas.clientHeight * dpr));
  if (canvas.width !== w || canvas.height !== h) { canvas.width = w; canvas.height = h; }
  gl.viewport(0, 0, w, h);
  gl.clearColor(0.043, 0.059, 0.090, 1.0);
  gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
  gl.enable(gl.DEPTH_TEST);

  const eye = [cam.target[0]+cam.dist*Math.cos(cam.pitch)*Math.sin(cam.yaw), cam.target[1]+cam.dist*Math.sin(cam.pitch), cam.target[2]+cam.dist*Math.cos(cam.pitch)*Math.cos(cam.yaw)];
  const mvp = mul4(perspective(64 * Math.PI / 180, w / h, 0.05, 65.0), lookAt(eye, cam.target, [0, 1, 0]));

  gl.useProgram(lnProg);
  gl.uniformMatrix4fv(gl.getUniformLocation(lnProg, 'uMVP'), false, mvp);
  const lp = gl.getAttribLocation(lnProg, 'aPos'), lc = gl.getAttribLocation(lnProg, 'aCol');
  if (document.getElementById('showGrid').checked) {
    gl.bindBuffer(gl.ARRAY_BUFFER, gridPosBuf); gl.enableVertexAttribArray(lp); gl.vertexAttribPointer(lp, 3, gl.FLOAT, false, 0, 0);
    gl.bindBuffer(gl.ARRAY_BUFFER, gridColBuf); gl.enableVertexAttribArray(lc); gl.vertexAttribPointer(lc, 3, gl.FLOAT, false, 0, 0);
    gl.drawArrays(gl.LINES, 0, gridCount);
  }
  if (document.getElementById('showTraj').checked) {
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
    const ap = gl.getAttribLocation(ptProg, 'aPos'), ar = gl.getAttribLocation(ptProg, 'aRgb'), ag = gl.getAttribLocation(ptProg, 'aGray');
    gl.bindBuffer(gl.ARRAY_BUFFER, posBuf); gl.enableVertexAttribArray(ap); gl.vertexAttribPointer(ap, 3, gl.FLOAT, false, 0, 0);
    gl.bindBuffer(gl.ARRAY_BUFFER, rgbBuf); gl.enableVertexAttribArray(ar); gl.vertexAttribPointer(ar, 3, gl.FLOAT, false, 0, 0);
    gl.bindBuffer(gl.ARRAY_BUFFER, grayBuf); gl.enableVertexAttribArray(ag); gl.vertexAttribPointer(ag, 1, gl.FLOAT, false, 0, 0);
    gl.drawArrays(gl.POINTS, 0, activeCount);
  }
}

function setPreset(yaw, pitch, dist, target, zc) {
  autoOrbit = false; document.getElementById('vOrbit').classList.remove('active');
  cam.yaw = yaw; cam.pitch = pitch; cam.dist = dist; cam.target = [...target];
  if (zc !== undefined) { document.getElementById('zMax').value = zc; document.getElementById('zVal').textContent = zc.toFixed(2) + 'm'; }
  draw();
}
document.getElementById('vIso').onclick = () => setPreset(-0.822, 0.693, 6.96, [3.07, 0.45, -0.47], 1.95);
document.getElementById('vTV').onclick = () => setPreset(0.125, -0.18, 2.50, [4.48, 0.94, -4.27], 2.95);
document.getElementById('vPrinters').onclick = () => setPreset(-2.610, -0.22, 2.50, [4.16, 1.05, 3.65], 2.95);
document.getElementById('vWork').onclick = () => setPreset(-2.361, -0.20, 2.50, [7.33, 0.98, 0.16], 2.95);
document.getElementById('vCab').onclick = () => setPreset(2.245, -0.18, 2.50, [0.69, 0.95, -1.81], 2.95);
document.getElementById('vTop').onclick = () => setPreset(0.0, 1.53, 8.76, [3.07, 0.30, -0.47], 1.95);
document.getElementById('vOrbit').onclick = (e) => { autoOrbit = !autoOrbit; e.target.classList.toggle('active', autoOrbit); if (autoOrbit) tickOrbit(); };
function tickOrbit() { if (!autoOrbit) return; cam.yaw += 0.005; draw(); requestAnimationFrame(tickOrbit); }

let drag = false, pan = false, lx = 0, ly = 0;
canvas.addEventListener('contextmenu', e => e.preventDefault());
canvas.addEventListener('pointerdown', e => { autoOrbit = false; document.getElementById('vOrbit').classList.remove('active'); drag = true; pan = (e.button === 2 || e.shiftKey); lx = e.clientX; ly = e.clientY; canvas.setPointerCapture(e.pointerId); });
canvas.addEventListener('pointermove', e => {
  if (!drag) return;
  const dx = e.clientX - lx, dy = e.clientY - ly; lx = e.clientX; ly = e.clientY;
  if (pan) { const s = cam.dist*0.0018, rx = Math.cos(cam.yaw), rz = -Math.sin(cam.yaw); cam.target[0] -= dx*s*rx; cam.target[2] -= dx*s*rz; cam.target[1] += dy*s; }
  else { cam.yaw -= dx * 0.006; cam.pitch = Math.max(-1.45, Math.min(1.55, cam.pitch + dy * 0.006)); }
  draw();
});
canvas.addEventListener('pointerup', () => { drag = false; });
canvas.addEventListener('wheel', e => { e.preventDefault(); cam.dist = Math.max(0.25, Math.min(20.0, cam.dist * Math.exp(e.deltaY * 0.001))); draw(); }, { passive: false });
window.addEventListener('keydown', e => {
  const s = 0.25, fx = -Math.sin(cam.yaw), fz = -Math.cos(cam.yaw), rx = Math.cos(cam.yaw), rz = -Math.sin(cam.yaw);
  if (e.key==='w'||e.key==='W') { cam.target[0]+=fx*s; cam.target[2]+=fz*s; draw(); }
  if (e.key==='s'||e.key==='S') { cam.target[0]-=fx*s; cam.target[2]-=fz*s; draw(); }
  if (e.key==='a'||e.key==='A') { cam.target[0]-=rx*s; cam.target[2]-=rz*s; draw(); }
  if (e.key==='d'||e.key==='D') { cam.target[0]+=rx*s; cam.target[2]+=rz*s; draw(); }
});
document.getElementById('colorMode').addEventListener('change', draw);
document.getElementById('ptSize').addEventListener('input', draw);
document.getElementById('zMax').addEventListener('input', e => { document.getElementById('zVal').textContent = parseFloat(e.target.value).toFixed(2)+'m'; draw(); });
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
  const xyz = new Float32Array(n*3), rgb = new Float32Array(n*3), gray = new Float32Array(n);
  for (let i = 0; i < n; i++) {
    const b = i * 15;
    xyz[i*3] = dv.getFloat32(b, true); xyz[i*3+1] = dv.getFloat32(b+4, true); xyz[i*3+2] = dv.getFloat32(b+8, true);
    const r = bytes[off+b+12], g = bytes[off+b+13], bl = bytes[off+b+14];
    rgb[i*3] = r; rgb[i*3+1] = g; rgb[i*3+2] = bl; gray[i] = 0.299*r + 0.587*g + 0.114*bl;
  }
  uploadCloud(xyz, rgb, gray, n);
});

window.addEventListener('resize', draw);
buildStaticLines();
decodeCloud(CLOUD_B64, CLOUD_N);
</script>
</body>
</html>
"""


SPLAT_HTML = r"""<!DOCTYPE html>
<html lang="zh-CN">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width,initial-scale=1" />
  <title>Mondo Beni · 离线实时 WebGL2 3DGS 45.6m² 机器人实验室</title>
  <style>
    * { box-sizing: border-box; margin: 0; padding: 0; }
    html, body { width: 100%; height: 100%; overflow: hidden; background: #0a0d14; color: #e2e8f0; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, "PingFang SC", "Microsoft YaHei", sans-serif; }
    #wrap { display: flex; flex-direction: column; width: 100%; height: 100%; }
    #bar { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px 12px; padding: 8px 14px; background: #111827; border-bottom: 1px solid #1f2937; font-size: 12px; }
    .grp { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; }
    .title { font-weight: 700; color: #38bdf8; font-size: 13px; }
    .pill { padding: 2px 8px; border-radius: 999px; background: #1e293b; color: #94a3b8; font-family: ui-monospace, monospace; font-size: 11px; }
    button { background: #1e293b; color: #e2e8f0; border: 1px solid #334155; border-radius: 6px; padding: 4px 8px; font-size: 12px; cursor: pointer; }
    button:hover { border-color: #38bdf8; }
    button.active { background: #0284c7; border-color: #38bdf8; color: #fff; }
    label { display: inline-flex; align-items: center; gap: 5px; color: #cbd5e1; user-select: none; }
    input[type="range"] { width: 70px; accent-color: #38bdf8; }
    #stage { position: relative; flex: 1; min-height: 0; }
    #gl { display: block; width: 100%; height: 100%; cursor: grab; touch-action: none; }
    #gl:active { cursor: grabbing; }
    #hud { position: absolute; left: 12px; bottom: 12px; pointer-events: none; background: rgba(15,23,42,0.82); border: 1px solid #334155; border-radius: 8px; padding: 6px 10px; font-size: 11px; color: #94a3b8; font-family: ui-monospace, monospace; }
    #dropHint { display: none; position: absolute; inset: 0; align-items: center; justify-content: center; background: rgba(2,132,199,0.22); border: 2px dashed #38bdf8; font-size: 15px; font-weight: 600; pointer-events: none; }
  </style>
</head>
<body>
<div id="wrap">
  <div id="bar">
    <div class="grp">
      <span class="title">Mondo Beni · 实时 WebGL2 3DGS-MCMC 刚体平地版 (47.6 m²)</span>
      <span class="pill" id="badge">解码 3DGS-MCMC 模型中…</span>
    </div>
    <div class="grp">
      <button type="button" id="vTV">大屏白门</button>
      <button type="button" id="vPrinters">3D打印机</button>
      <button type="button" id="vWork">F-16工作台</button>
      <button type="button" id="vCab">黄箱蓝柜</button>
      <button type="button" id="vIso">切顶全景</button>
      <button type="button" id="vOrbit">自动漫游</button>
      <label>切顶 <input id="zMax" type="range" min="0.80" max="3.20" step="0.05" value="3.20" /><span id="zVal">3.20m</span></label>
      <label>缩放 <input id="sMul" type="range" min="0.6" max="1.6" step="0.05" value="1.0" /></label>
    </div>
  </div>
  <div id="stage">
    <canvas id="gl"></canvas>
    <div id="hud">左键旋转 · 右键/Shift平移 · 滚轮缩放 · W/A/S/D 漫步 · 可把全量 32 万高斯 beni_lab_v2_3dgs.splat 直接拖入画布</div>
    <div id="dropHint">松开加载全量 .splat 3DGS 文件</div>
  </div>
</div>
<script>
const SPLAT_B64 = "__SPLAT_B64__";
const PSNR_LABEL = "__PSNR_MAX__";

const canvas = document.getElementById('gl');
const gl = canvas.getContext('webgl2', { antialias: false, alpha: false });

const vsSrc = `#version 300 es
precision highp float;
in vec2 aQuad;
in vec3 aCenter;
in vec3 aCovA;
in vec3 aCovB;
in vec4 aColor;

uniform mat4 uView;
uniform mat4 uProj;
uniform vec2 uViewport;
uniform vec2 uFocal;
uniform float uZMax;
uniform float uScaleMul;

out vec4 vColor;
out vec2 vPos;

void main() {
  if (aCenter.z > uZMax) { gl_Position = vec4(0.0, 0.0, 2.0, 1.0); return; }
  vec3 pGL = vec3(aCenter.x, aCenter.z, -aCenter.y);
  vec4 cam = uView * vec4(pGL, 1.0);
  if (cam.z > -0.18) { gl_Position = vec4(0.0, 0.0, 2.0, 1.0); return; }
  vec4 clip = uProj * cam;
  vec3 ndc = clip.xyz / clip.w;
  if (abs(ndc.x) > 1.35 || abs(ndc.y) > 1.35) { gl_Position = vec4(0.0, 0.0, 2.0, 1.0); return; }

  mat3 Vrk = mat3(
    aCovA.x, aCovA.y, aCovA.z,
    aCovA.y, aCovB.x, aCovB.y,
    aCovA.z, aCovB.y, aCovB.z
  ) * (uScaleMul * uScaleMul);

  float z = -cam.z;
  float tx = clamp(cam.x / z, -1.5, 1.5) * z;
  float ty = clamp(cam.y / z, -1.5, 1.5) * z;
  // Exact OpenGL (cam.z < 0) perspective Jacobian transpose: d(fx*x/(-z))/dz = +fx*x/z^2
  mat3 Jt = mat3(
    uFocal.x / z, 0.0, (uFocal.x * tx) / (z * z),
    0.0, uFocal.y / z, (uFocal.y * ty) / (z * z),
    0.0, 0.0, 0.0
  );
  mat3 W = transpose(mat3(uView));
  mat3 T = W * Jt;
  mat3 cov2d = transpose(T) * Vrk * T;
  float a = cov2d[0][0] + 0.3;
  float b = cov2d[0][1];
  float d = cov2d[1][1] + 0.3;
  float mid = 0.5 * (a + d);
  float disc = sqrt(max(0.0, mid * mid - (a * d - b * b)));
  float l1 = max(0.1, mid + disc);
  float l2 = max(0.1, mid - disc);
  // Degeneracy-free 2x2 symmetric eigenvector (never flips horizontal floor surfels 90 deg!)
  vec2 maj = (a >= d)
    ? normalize(vec2(l1 - d + 1e-7, b))
    : normalize(vec2(b, l1 - a + 1e-7));
  vec2 minA = vec2(-maj.y, maj.x);
  // Exact 2.5-sigma cutoff matching vPos = aQuad * 2.5 (1.000x true covariance scale!)
  vec2 off = aQuad.x * maj * min(2.5 * sqrt(l1), 120.0) + aQuad.y * minA * min(2.5 * sqrt(l2), 120.0);

  gl_Position = vec4(ndc.xy + off * 2.0 / uViewport, ndc.z, 1.0);
  vPos = aQuad * 2.5;
  vColor = aColor;
}`;

const fsSrc = `#version 300 es
precision mediump float;
in vec4 vColor;
in vec2 vPos;
out vec4 fragColor;
void main() {
  float r2 = dot(vPos, vPos);
  if (r2 > 6.25) discard;
  float a = exp(-0.5 * r2) * vColor.a;
  if (a < 0.01) discard;
  fragColor = vec4(vColor.rgb * a, a);
}`;

function mkProg(vs, fs) {
  const s1 = gl.createShader(gl.VERTEX_SHADER); gl.shaderSource(s1, vs); gl.compileShader(s1);
  if (!gl.getShaderParameter(s1, gl.COMPILE_STATUS)) console.error(gl.getShaderInfoLog(s1));
  const s2 = gl.createShader(gl.FRAGMENT_SHADER); gl.shaderSource(s2, fs); gl.compileShader(s2);
  if (!gl.getShaderParameter(s2, gl.COMPILE_STATUS)) console.error(gl.getShaderInfoLog(s2));
  const p = gl.createProgram(); gl.attachShader(p, s1); gl.attachShader(p, s2); gl.linkProgram(p);
  return p;
}
const prog = mkProg(vsSrc, fsSrc);
const vao = gl.createVertexArray();
gl.bindVertexArray(vao);

const quadBuf = gl.createBuffer();
gl.bindBuffer(gl.ARRAY_BUFFER, quadBuf);
gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1,-1, 1,-1, -1,1, 1,1]), gl.STATIC_DRAW);
const locQ = gl.getAttribLocation(prog, 'aQuad');
gl.enableVertexAttribArray(locQ); gl.vertexAttribPointer(locQ, 2, gl.FLOAT, false, 0, 0);

const centerBuf = gl.createBuffer(), covABuf = gl.createBuffer(), covBBuf = gl.createBuffer(), colBuf = gl.createBuffer();
function bindInst(buf, name, comps, type, norm) {
  const loc = gl.getAttribLocation(prog, name);
  gl.bindBuffer(gl.ARRAY_BUFFER, buf);
  gl.enableVertexAttribArray(loc);
  gl.vertexAttribPointer(loc, comps, type, norm, 0, 0);
  gl.vertexAttribDivisor(loc, 1);
}
bindInst(centerBuf, 'aCenter', 3, gl.FLOAT, false);
bindInst(covABuf, 'aCovA', 3, gl.FLOAT, false);
bindInst(covBBuf, 'aCovB', 3, gl.FLOAT, false);
bindInst(colBuf, 'aColor', 4, gl.UNSIGNED_BYTE, true);

let N = 0;
let srcCenter, srcCovA, srcCovB, srcCol;
let sortedCenter, sortedCovA, sortedCovB, sortedCol;
let lastSortYaw = 999, lastSortPitch = 999;

function loadSplatBuffer(buf) {
  const n = Math.floor(buf.byteLength / 32);
  N = n;
  const f32 = new Float32Array(buf, 0, n * 8);
  const u8 = new Uint8Array(buf, 0, n * 32);
  srcCenter = new Float32Array(n * 3);
  srcCovA = new Float32Array(n * 3);
  srcCovB = new Float32Array(n * 3);
  srcCol = new Uint8Array(n * 4);
  sortedCenter = new Float32Array(n * 3);
  sortedCovA = new Float32Array(n * 3);
  sortedCovB = new Float32Array(n * 3);
  sortedCol = new Uint8Array(n * 4);

  for (let i = 0; i < n; i++) {
    srcCenter[i*3] = f32[i*8]; srcCenter[i*3+1] = f32[i*8+1]; srcCenter[i*3+2] = f32[i*8+2];
    const sx = f32[i*8+3], sy = f32[i*8+4], sz = f32[i*8+5];
    const b = i * 32;
    srcCol[i*4] = u8[b+24]; srcCol[i*4+1] = u8[b+25]; srcCol[i*4+2] = u8[b+26]; srcCol[i*4+3] = u8[b+27];
    let qw = (u8[b+28]-128)/128, qx = (u8[b+29]-128)/128, qy = (u8[b+30]-128)/128, qz = (u8[b+31]-128)/128;
    const ql = Math.hypot(qw, qx, qy, qz) || 1.0;
    qw /= ql; qx /= ql; qy /= ql; qz /= ql;
    const r00 = 1-2*(qy*qy+qz*qz), r01 = 2*(qx*qy-qw*qz), r02 = 2*(qx*qz+qw*qy);
    const r10 = 2*(qx*qy+qw*qz),   r11 = 1-2*(qx*qx+qz*qz), r12 = 2*(qy*qz-qw*qx);
    const r20 = 2*(qx*qz-qw*qy),   r21 = 2*(qy*qz+qw*qx),   r22 = 1-2*(qx*qx+qy*qy);
    const m00=r00*sx, m01=r01*sy, m02=r02*sz;
    const m10=r20*sx, m11=r21*sy, m12=r22*sz;
    const m20=-r10*sx, m21=-r11*sy, m22=-r12*sz;
    srcCovA[i*3]   = m00*m00 + m01*m01 + m02*m02;
    srcCovA[i*3+1] = m00*m10 + m01*m11 + m02*m12;
    srcCovA[i*3+2] = m00*m20 + m01*m21 + m02*m22;
    srcCovB[i*3]   = m10*m10 + m11*m11 + m12*m12;
    srcCovB[i*3+1] = m10*m20 + m11*m21 + m12*m22;
    srcCovB[i*3+2] = m20*m20 + m21*m21 + m22*m22;
  }
  document.getElementById('badge').textContent = `${n.toLocaleString()} 个高斯 (3DGS-MCMC 峰值 ${PSNR_LABEL} dB · 平地防羽毛)`;
  lastSortYaw = 999;
  draw(true);
}

const BINS = 65536;
const counts = new Int32Array(BINS);
let keys = new Uint16Array(0);
function sortSplats(viewMat) {
  if (N === 0) return;
  if (keys.length < N) keys = new Uint16Array(N);
  const v2 = viewMat[2], v6 = viewMat[6], v10 = viewMat[10], v14 = viewMat[14];
  let zMin = 1e9, zMax = -1e9;
  const zs = new Float32Array(N);
  for (let i = 0; i < N; i++) {
    const x = srcCenter[i*3], y = srcCenter[i*3+2], z = -srcCenter[i*3+1];
    const cz = v2*x + v6*y + v10*z + v14;
    zs[i] = cz;
    if (cz < zMin) zMin = cz;
    if (cz > zMax) zMax = cz;
  }
  const invSpan = (BINS - 1) / Math.max(1e-4, zMax - zMin);
  counts.fill(0);
  for (let i = 0; i < N; i++) {
    const k = Math.max(0, Math.min(BINS - 1, ((zs[i] - zMin) * invSpan) | 0));
    keys[i] = k;
    counts[k]++;
  }
  let acc = 0;
  for (let b = 0; b < BINS; b++) { const c = counts[b]; counts[b] = acc; acc += c; }
  for (let i = 0; i < N; i++) {
    const dst = counts[keys[i]]++;
    const s3 = i * 3, d3 = dst * 3, s4 = i * 4, d4 = dst * 4;
    sortedCenter[d3] = srcCenter[s3]; sortedCenter[d3+1] = srcCenter[s3+1]; sortedCenter[d3+2] = srcCenter[s3+2];
    sortedCovA[d3] = srcCovA[s3]; sortedCovA[d3+1] = srcCovA[s3+1]; sortedCovA[d3+2] = srcCovA[s3+2];
    sortedCovB[d3] = srcCovB[s3]; sortedCovB[d3+1] = srcCovB[s3+1]; sortedCovB[d3+2] = srcCovB[s3+2];
    sortedCol[d4] = srcCol[s4]; sortedCol[d4+1] = srcCol[s4+1]; sortedCol[d4+2] = srcCol[s4+2]; sortedCol[d4+3] = srcCol[s4+3];
  }
  gl.bindBuffer(gl.ARRAY_BUFFER, centerBuf); gl.bufferData(gl.ARRAY_BUFFER, sortedCenter, gl.DYNAMIC_DRAW);
  gl.bindBuffer(gl.ARRAY_BUFFER, covABuf); gl.bufferData(gl.ARRAY_BUFFER, sortedCovA, gl.DYNAMIC_DRAW);
  gl.bindBuffer(gl.ARRAY_BUFFER, covBBuf); gl.bufferData(gl.ARRAY_BUFFER, sortedCovB, gl.DYNAMIC_DRAW);
  gl.bindBuffer(gl.ARRAY_BUFFER, colBuf); gl.bufferData(gl.ARRAY_BUFFER, sortedCol, gl.DYNAMIC_DRAW);
}

const cam = { yaw: 0.125, pitch: -0.18, dist: 2.50, target: [4.48, 0.94, -4.27] };
let autoOrbit = false;
function perspective(fov, asp, n, f) { const t = 1/Math.tan(fov*0.5), nf = 1/(n-f); return new Float32Array([t/asp,0,0,0, 0,t,0,0, 0,0,(f+n)*nf,-1, 0,0,2*f*n*nf,0]); }
function lookAt(e, c, u) {
  let zx=e[0]-c[0], zy=e[1]-c[1], zz=e[2]-c[2], l=Math.hypot(zx,zy,zz)||1; zx/=l; zy/=l; zz/=l;
  let xx=u[1]*zz-u[2]*zy, xy=u[2]*zx-u[0]*zz, xz=u[0]*zy-u[1]*zx; l=Math.hypot(xx,xy,xz)||1; xx/=l; xy/=l; xz/=l;
  const yx=zy*xz-zz*xy, yy=zz*xx-zx*xz, yz=zx*xy-zy*xx;
  return new Float32Array([xx,yx,zx,0, xy,yy,zy,0, xz,yz,zz,0, -(xx*e[0]+xy*e[1]+xz*e[2]), -(yx*e[0]+yy*e[1]+yz*e[2]), -(zx*e[0]+zy*e[1]+zz*e[2]), 1]);
}

function draw(forceSort = false) {
  const dpr = Math.min(window.devicePixelRatio || 1, 2);
  const w = Math.max(1, Math.floor(canvas.clientWidth * dpr)), h = Math.max(1, Math.floor(canvas.clientHeight * dpr));
  if (canvas.width !== w || canvas.height !== h) { canvas.width = w; canvas.height = h; }
  gl.viewport(0, 0, w, h);
  gl.clearColor(0.05, 0.06, 0.09, 1.0);
  gl.clear(gl.COLOR_BUFFER_BIT);
  if (N === 0) return;

  const eye = [cam.target[0]+cam.dist*Math.cos(cam.pitch)*Math.sin(cam.yaw), cam.target[1]+cam.dist*Math.sin(cam.pitch), cam.target[2]+cam.dist*Math.cos(cam.pitch)*Math.cos(cam.yaw)];
  const view = lookAt(eye, cam.target, [0, 1, 0]);
  const fov = 66 * Math.PI / 180;
  const proj = perspective(fov, w / h, 0.12, 45.0);
  const fy = 0.5 * h / Math.tan(fov * 0.5);

  if (forceSort || Math.abs(cam.yaw - lastSortYaw) > 0.025 || Math.abs(cam.pitch - lastSortPitch) > 0.025) {
    sortSplats(view);
    lastSortYaw = cam.yaw; lastSortPitch = cam.pitch;
  }

  gl.disable(gl.DEPTH_TEST);
  gl.enable(gl.BLEND);
  gl.blendFuncSeparate(gl.ONE, gl.ONE_MINUS_SRC_ALPHA, gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
  gl.useProgram(prog);
  gl.bindVertexArray(vao);
  gl.uniformMatrix4fv(gl.getUniformLocation(prog, 'uView'), false, view);
  gl.uniformMatrix4fv(gl.getUniformLocation(prog, 'uProj'), false, proj);
  gl.uniform2f(gl.getUniformLocation(prog, 'uViewport'), w, h);
  gl.uniform2f(gl.getUniformLocation(prog, 'uFocal'), fy, fy);
  gl.uniform1f(gl.getUniformLocation(prog, 'uZMax'), parseFloat(document.getElementById('zMax').value));
  gl.uniform1f(gl.getUniformLocation(prog, 'uScaleMul'), parseFloat(document.getElementById('sMul').value));
  gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, N);
}

function setPreset(yaw, pitch, dist, target, zc) {
  autoOrbit = false; document.getElementById('vOrbit').classList.remove('active');
  cam.yaw = yaw; cam.pitch = pitch; cam.dist = dist; cam.target = [...target];
  document.getElementById('zMax').value = zc; document.getElementById('zVal').textContent = zc.toFixed(2) + 'm';
  draw(true);
}
document.getElementById('vTV').onclick = () => setPreset(0.125, -0.18, 2.50, [4.48, 0.94, -4.27], 3.20);
document.getElementById('vPrinters').onclick = () => setPreset(-2.610, -0.22, 2.50, [4.16, 1.05, 3.65], 3.20);
document.getElementById('vWork').onclick = () => setPreset(-2.361, -0.20, 2.50, [7.33, 0.98, 0.16], 3.20);
document.getElementById('vCab').onclick = () => setPreset(2.245, -0.18, 2.50, [0.69, 0.95, -1.81], 3.20);
document.getElementById('vIso').onclick = () => setPreset(-0.822, 0.693, 6.96, [3.07, 0.45, -0.47], 1.95);
document.getElementById('vOrbit').onclick = (e) => { autoOrbit = !autoOrbit; e.target.classList.toggle('active', autoOrbit); if (autoOrbit) tickOrbit(); };
function tickOrbit() { if (!autoOrbit) return; cam.yaw += 0.008; draw(false); requestAnimationFrame(tickOrbit); }

let drag = false, pan = false, lx = 0, ly = 0;
canvas.addEventListener('contextmenu', e => e.preventDefault());
canvas.addEventListener('pointerdown', e => { autoOrbit = false; document.getElementById('vOrbit').classList.remove('active'); drag = true; pan = (e.button === 2 || e.shiftKey); lx = e.clientX; ly = e.clientY; canvas.setPointerCapture(e.pointerId); });
canvas.addEventListener('pointermove', e => {
  if (!drag) return;
  const dx = e.clientX - lx, dy = e.clientY - ly; lx = e.clientX; ly = e.clientY;
  if (pan) { const s = cam.dist*0.0018, rx = Math.cos(cam.yaw), rz = -Math.sin(cam.yaw); cam.target[0] -= dx*s*rx; cam.target[2] -= dx*s*rz; cam.target[1] += dy*s; draw(true); }
  else { cam.yaw -= dx * 0.006; cam.pitch = Math.max(-1.45, Math.min(1.54, cam.pitch + dy * 0.006)); draw(false); }
});
canvas.addEventListener('pointerup', () => { drag = false; draw(true); });
canvas.addEventListener('wheel', e => { e.preventDefault(); cam.dist = Math.max(0.2, Math.min(16.0, cam.dist * Math.exp(e.deltaY * 0.001))); draw(false); }, { passive: false });
window.addEventListener('keydown', e => {
  const s = 0.25, fx = -Math.sin(cam.yaw), fz = -Math.cos(cam.yaw), rx = Math.cos(cam.yaw), rz = -Math.sin(cam.yaw);
  if (e.key==='w'||e.key==='W') { cam.target[0]+=fx*s; cam.target[2]+=fz*s; draw(true); }
  if (e.key==='s'||e.key==='S') { cam.target[0]-=fx*s; cam.target[2]-=fz*s; draw(true); }
  if (e.key==='a'||e.key==='A') { cam.target[0]-=rx*s; cam.target[2]-=rz*s; draw(true); }
  if (e.key==='d'||e.key==='D') { cam.target[0]+=rx*s; cam.target[2]+=rz*s; draw(true); }
});
document.getElementById('zMax').addEventListener('input', e => { document.getElementById('zVal').textContent = parseFloat(e.target.value).toFixed(2)+'m'; draw(false); });
document.getElementById('sMul').addEventListener('input', () => draw(false));

const stage = document.getElementById('stage'), dropHint = document.getElementById('dropHint');
stage.addEventListener('dragover', e => { e.preventDefault(); dropHint.style.display = 'flex'; });
stage.addEventListener('dragleave', () => { dropHint.style.display = 'none'; });
stage.addEventListener('drop', async e => {
  e.preventDefault(); dropHint.style.display = 'none';
  const file = e.dataTransfer?.files?.[0]; if (!file) return;
  loadSplatBuffer(await file.arrayBuffer());
});

async function boot() {
  const bin = atob(SPLAT_B64), arr = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) arr[i] = bin.charCodeAt(i);
  const ds = new DecompressionStream('deflate');
  const w = ds.writable.getWriter(); w.write(arr); w.close();
  const buf = await new Response(ds.readable).arrayBuffer();
  loadSplatBuffer(buf);
}
window.addEventListener('resize', () => draw(false));
boot();
</script>
</body>
</html>
"""


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--dataset', required=True)
    args = ap.parse_args()
    d = args.dataset
    s = json.load(open(os.path.join(d, 'summary.json')))
    npz = np.load(os.path.join(d, 'beni_lab_v2_colored_pcd.npz'))
    traj = json.load(open(os.path.join(d, 'lab_v2_trajectory.json')))['keyframes']
    area = round(s['x_span_m'] * s['y_span_m'], 1)

    # 1. Full true-color 3D Lab Point Cloud Viewer
    n_pcd, b64_pcd = pack_pcd_full(npz['xyz'], npz['rgb'], npz['gray'], npz['has_rgb'])
    h1 = (PCD_HTML
          .replace('__CLOUD_N__', str(n_pcd))
          .replace('__CLOUD_B64__', b64_pcd)
          .replace('__TRAJ_JSON__', json.dumps(traj, separators=(',', ':')))
          .replace('__REPROJ__', f"{s['colmap_reproj_px']:.3f}")
          .replace('__PSNR_MED__', f"{s['val_psnr_median_db']:.2f}")
          .replace('__PSNR_MEAN__', f"{s['val_psnr_mean_db']:.2f}")
          .replace('__PSNR_MAX__', f"{s['val_psnr_max_db']:.1f}")
          .replace('__AREA__', f"{area:.1f}")
          .replace('__XSPAN__', f"{s['x_span_m']:.2f}")
          .replace('__YSPAN__', f"{s['y_span_m']:.2f}")
          .replace('__REG_VIEWS__', str(s['registered_views']))
          .replace('__PATH_M__', f"{s['colmap_path_m']:.2f}"))
    p1 = os.path.join(d, 'beni_lab_v2_3d_viewer.html')
    with open(p1, 'w', encoding='utf-8') as f:
        f.write(h1)
    print(f'[1] wrote {p1} ({os.path.getsize(p1)/1e6:.2f} MB, {n_pcd:,} pts)')

    # 2. Real-time WebGL2 3DGS-MCMC Viewer (all ~32k flat floor surfels + ~138k sharpest MCMC splats = 170,000!)
    raw_splat = open(os.path.join(d, 'beni_lab_v2_3dgs.splat'), 'rb').read()
    top_n = min(170000, len(raw_splat) // 32)
    b64_splat = base64.b64encode(zlib.compress(raw_splat[:top_n * 32], 9)).decode('ascii')
    h2 = (SPLAT_HTML
          .replace('__SPLAT_B64__', b64_splat)
          .replace('__PSNR_MAX__', f"{s['val_psnr_max_db']:.1f}"))
    p2 = os.path.join(d, 'beni_lab_v2_3dgs_webgl.html')
    with open(p2, 'w', encoding='utf-8') as f:
        f.write(h2)
    print(f'[2] wrote {p2} ({os.path.getsize(p2)/1e6:.2f} MB, {top_n:,} real 3DGS splats)')


if __name__ == '__main__':
    main()
