/**
 * Procedural 3D Beni Robot Rig (Three.js) — adapted for TypeScript & live Beni SDK telemetry.
 *
 * Original procedural geometry, MJCF proportions, two-link leg IK, and 14-LED eye diffuser shader
 * adapted from https://github.com/vinaybothra/beni-3d-web (`beni-model.js`), MIT License:
 *
 *   Copyright (c) 2026 Vinay Bothra
 *   Permission is hereby granted, free of charge, to any person obtaining a copy of this software
 *   and associated documentation files (the "Software"), to deal in the Software without restriction,
 *   including without limitation the rights to use, copy, modify, merge, publish, distribute,
 *   sublicense, and/or sell copies of the Software...
 *
 * Units: 1 = 1 cm. Robot faces +Z, up is +Y, robot's left side is +X.
 * Hierarchy: root (floor) -> base (hip axis) -> headYaw -> headTilt (eyes + ears), 2 legs (hip -> knee -> wheel).
 */

import * as THREE from "three";
import { RoundedBoxGeometry } from "three/examples/jsm/geometries/RoundedBoxGeometry.js";

export const BENI_DIM = {
  L1: 7.0, // hip -> knee (cm)
  L2: 7.5, // knee -> wheel axle (cm)
  REACH_MIN: 3.2,
  REACH_MAX: 13.4,
  HIP_X: 4.8,
  TRACK: 9.05,
  WHEEL_R: 3.63,
  AXLE_H: 3.66,
  STAND_H: 10.95,
  STAND_Z: -1.31,
  BELLY_H: 4.0,
  HEIGHT: 23.4,
  WIDTH: 20.3,
  LENGTH: 15.1,
  LEDS: 14, // 0..6 left eye, 7..13 right eye
} as const;

interface LoftSection {
  p: number;
  w: number;
  h: number;
  r: number;
  ox?: number;
  oy?: number;
  cut?: number;
}

interface EyeHandle {
  lens: THREE.Mesh;
  halo: THREE.Sprite;
  haloMat: THREE.SpriteMaterial;
  wallMat: THREE.MeshBasicMaterial;
  tex: THREE.CanvasTexture;
  ctx: CanvasRenderingContext2D;
  bright: number;
}

export interface LegHandle {
  hip: THREE.Group;
  knee: THREE.Group;
  wheel: THREE.Group;
  side: 1 | -1;
}

export interface StanceParams {
  h?: number;
  pitch?: number;
  roll?: number;
  zL?: number;
  zR?: number;
  liftL?: number;
  liftR?: number;
  swing?: number;
}

export interface BeniColorPalette {
  body: number | string;
  ear: number | string;
  wheel: number | string;
  glow?: string;
}

export const BENI_THEMES: Record<"white" | "black", BeniColorPalette> = {
  white: { body: 0xf1f1ee, ear: 0xe24a30, wheel: 0xacaeb1, glow: "#38bdf8" },
  black: { body: 0x262930, ear: 0xf97316, wheel: 0x3b3f47, glow: "#38bdf8" },
};

export interface BeniRig {
  root: THREE.Group;
  base: THREE.Group;
  headYaw: THREE.Group;
  headTilt: THREE.Group;
  ears: THREE.Group[];
  legs: LegHandle[];
  EAR_REST: number;
  leg: (i: number, z: number, y: number, swing?: number) => void;
  stance: (params?: StanceParams) => void;
  spin: (left: number, right?: number) => void;
  setLeds: (packedRgbw: readonly number[] | null) => void;
  setEyes: (level: number) => void;
  setColors: (palette: BeniColorPalette) => void;
  setFinish: (gloss: boolean) => void;
  update: (camera: THREE.Camera) => void;
  dispose: () => void;
}

function rrShape(w: number, h: number, r: number): THREE.Shape {
  const s = new THREE.Shape();
  const x = -w / 2;
  const y = -h / 2;
  s.moveTo(x + r, y);
  s.lineTo(x + w - r, y);
  s.absarc(x + w - r, y + r, r, -Math.PI / 2, 0, false);
  s.lineTo(x + w, y + h - r);
  s.absarc(x + w - r, y + h - r, r, 0, Math.PI / 2, false);
  s.lineTo(x + r, y + h);
  s.absarc(x + r, y + h - r, r, Math.PI / 2, Math.PI, false);
  s.lineTo(x, y + r);
  s.absarc(x + r, y + r, r, Math.PI, Math.PI * 1.5, false);
  return s;
}

function rrRing(w: number, h: number, r: number, k: number): Array<[number, number]> {
  const rr = Math.min(r, w / 2, h / 2);
  const cx = [w / 2 - rr, -(w / 2 - rr), -(w / 2 - rr), w / 2 - rr];
  const cy = [h / 2 - rr, h / 2 - rr, -(h / 2 - rr), -(h / 2 - rr)];
  const pts: Array<[number, number]> = [];
  for (let c = 0; c < 4; c++) {
    for (let i = 0; i <= k; i++) {
      const a = (c * Math.PI) / 2 + (i / k) * (Math.PI / 2);
      pts.push([cx[c] + rr * Math.cos(a), cy[c] + rr * Math.sin(a)]);
    }
  }
  return pts;
}

function loft(secs: LoftSection[], k = 8): THREE.BufferGeometry {
  const N = 4 * (k + 1);
  const pos: number[] = [];
  const uv: number[] = [];
  const idx: number[] = [];
  for (const s of secs) {
    rrRing(s.w, s.h, s.r, k).forEach(([x, y0], j) => {
      let y = y0 + (s.oy ?? 0);
      if (s.cut !== undefined) y = Math.max(y, s.cut);
      pos.push(x + (s.ox ?? 0), y, s.p);
      uv.push(4 * Math.abs(j / N - 0.5), s.p * 0.25);
    });
  }
  for (let i = 0; i < secs.length - 1; i++) {
    for (let j = 0; j < N; j++) {
      const a = i * N + j;
      const b = i * N + ((j + 1) % N);
      const c = a + N;
      const d = b + N;
      idx.push(a, b, c, b, d, c);
    }
  }
  const L = secs.length - 1;
  const c0 = pos.length / 3;
  const c1 = c0 + 1;
  const mid = (s: LoftSection) => Math.max(s.oy ?? 0, s.cut ?? -1e9);
  pos.push(secs[0].ox ?? 0, mid(secs[0]), secs[0].p, secs[L].ox ?? 0, mid(secs[L]), secs[L].p);
  uv.push(0, 0, 0, 0);
  for (let j = 0; j < N; j++) {
    idx.push(c0, (j + 1) % N, j, c1, L * N + j, L * N + ((j + 1) % N));
  }
  const g = new THREE.BufferGeometry();
  g.setAttribute("position", new THREE.Float32BufferAttribute(pos, 3));
  g.setAttribute("uv", new THREE.Float32BufferAttribute(uv, 2));
  g.setIndex(idx);
  g.computeVertexNormals();
  return g;
}

function roundOff(s: LoftSection, R: number, dir: 1 | -1, n = 7): LoftSection[] {
  const out: LoftSection[] = [];
  for (let i = 1; i <= n; i++) {
    const t = ((i / n) * Math.PI) / 2;
    const ins = R * (1 - Math.cos(t));
    out.push({
      ...s,
      p: s.p + dir * R * Math.sin(t),
      w: s.w - 2 * ins,
      h: s.h - 2 * ins,
      r: Math.max(0.02, s.r - ins),
    });
  }
  return out;
}

function linkShape(d: number, R1: number, R2: number): THREE.Shape {
  const a = Math.PI / 2 - Math.asin((R1 - R2) / d);
  const s = new THREE.Shape();
  s.absarc(0, 0, R1, a, 2 * Math.PI - a, false);
  s.absarc(d, 0, R2, -a, a, false);
  s.closePath();
  return s;
}

const lathe = (pts: Array<[number, number]>, seg = 48) =>
  new THREE.LatheGeometry(
    pts.map(([r, y]) => new THREE.Vector2(r, y)),
    seg,
  );

const TO_Z = Math.PI / 2;

function grainTexture(): THREE.CanvasTexture {
  const c = document.createElement("canvas");
  c.width = c.height = 128;
  const x = c.getContext("2d")!;
  const d = x.createImageData(128, 128);
  for (let i = 0; i < d.data.length; i += 4) {
    const v = (112 + Math.random() * 32) | 0;
    d.data[i] = d.data[i + 1] = d.data[i + 2] = v;
    d.data[i + 3] = 255;
  }
  x.putImageData(d, 0, 0);
  const t = new THREE.CanvasTexture(c);
  t.wrapS = t.wrapT = THREE.RepeatWrapping;
  t.repeat.set(4, 4);
  return t;
}

function radialTexture(stops: Array<[number, string]>, size = 128): THREE.CanvasTexture {
  const c = document.createElement("canvas");
  c.width = c.height = size;
  const x = c.getContext("2d")!;
  const g = x.createRadialGradient(size / 2, size / 2, 0, size / 2, size / 2, size / 2);
  stops.forEach(([o, col]) => g.addColorStop(o, col));
  x.fillStyle = g;
  x.fillRect(0, 0, size, size);
  const t = new THREE.CanvasTexture(c);
  t.colorSpace = THREE.SRGBColorSpace;
  return t;
}

export function createBeniRig(): BeniRig {
  const grain = grainTexture();
  const plastic = (color: number, o: THREE.MeshPhysicalMaterialParameters = {}) =>
    new THREE.MeshPhysicalMaterial({
      color,
      roughness: 0.56,
      metalness: 0,
      bumpMap: grain,
      bumpScale: 0.25,
      envMapIntensity: 0.65,
      ...o,
    });

  const mats = {
    body: plastic(0xf1f1ee),
    ear: plastic(0xe24a30, { roughness: 0.7 }),
    slot: new THREE.MeshStandardMaterial({ color: 0x7a2010, roughness: 0.6 }),
    tyre: new THREE.MeshStandardMaterial({ color: 0xacaeb1, roughness: 0.9 }),
    stud: new THREE.MeshStandardMaterial({ color: 0xacaeb1, roughness: 0.9, flatShading: true }),
    hub: new THREE.MeshStandardMaterial({ color: 0xc3c5c9, roughness: 0.66 }),
    dark: new THREE.MeshStandardMaterial({ color: 0x17181b, roughness: 0.45 }),
    glass: new THREE.MeshPhysicalMaterial({
      color: 0x040507,
      roughness: 0.06,
      metalness: 0.3,
      clearcoat: 1,
      clearcoatRoughness: 0.05,
      envMapIntensity: 1.4,
    }),
    ring: new THREE.MeshStandardMaterial({ color: 0x2b2e35, roughness: 0.3, metalness: 0.5 }),
    metal: new THREE.MeshStandardMaterial({ color: 0xd0d3d8, roughness: 0.26, metalness: 0.92 }),
    screw: new THREE.MeshStandardMaterial({ color: 0x9da1a8, roughness: 0.4, metalness: 0.6 }),
  };

  const mesh = (
    parent: THREE.Object3D,
    geo: THREE.BufferGeometry,
    mat: THREE.Material,
    x = 0,
    y = 0,
    z = 0,
  ) => {
    const m = new THREE.Mesh(geo, mat);
    m.position.set(x, y, z);
    m.castShadow = m.receiveShadow = true;
    parent.add(m);
    return m;
  };

  const group = (parent: THREE.Object3D, x = 0, y = 0, z = 0) => {
    const g = new THREE.Group();
    g.position.set(x, y, z);
    parent.add(g);
    return g;
  };

  const screw = (parent: THREE.Object3D, x: number, y: number, z: number, axis: "x" | "y" | "z" = "x", r = 0.13) => {
    const g = new THREE.CylinderGeometry(r, r, 0.05, 14);
    if (axis === "x") g.rotateZ(Math.PI / 2);
    else if (axis === "z") g.rotateX(Math.PI / 2);
    return mesh(parent, g, mats.screw, x, y, z);
  };

  const root = new THREE.Group();
  const base = group(root, 0, BENI_DIM.STAND_H, 0);

  // ---- Body front block ----
  {
    const sec = (y: number, w: number, d: number, zc: number, r: number): LoftSection => ({
      p: y,
      w,
      h: d,
      oy: -zc,
      r,
    });
    const core = [
      sec(-2.75, 7.86, 10.1, 1.75, 1.75),
      sec(-0.75, 7.86, 10.1, 1.75, 1.75),
      sec(0.3, 7.82, 9.9, 1.65, 1.75),
      sec(2.75, 7.7, 9.3, 1.35, 1.75),
    ];
    const g = loft([...roundOff(core[0], 1.15, -1).reverse(), ...core, ...roundOff(core[3], 1.12, 1)]);
    g.rotateX(-Math.PI / 2);
    mesh(base, g, mats.body);
  }

  // Front stereo obstacle sensors
  for (const s of [1, -1] as const) {
    const g = group(base, s * 2.4, -1.55, 6.775);
    g.rotation.y = s * 0.12;
    const plug = new THREE.CylinderGeometry(0.74, 0.74, 0.5, 32);
    plug.rotateX(TO_Z);
    mesh(g, plug, mats.dark, 0, 0, -0.28);
    mesh(g, new THREE.CircleGeometry(0.72, 32), mats.glass, 0, 0, 0.012);
    mesh(g, new THREE.RingGeometry(0.3, 0.37, 24), mats.ring, 0, 0, 0.04);
    mesh(g, new THREE.CircleGeometry(0.05, 10), new THREE.MeshBasicMaterial({ color: 0x7f93bd }), -0.14, 0.14, 0.06);
  }

  // Rear tapered block
  {
    const rear: LoftSection = { p: -7.2, w: 4.9, h: 5.0, oy: 0.3, r: 1.25 };
    const front: LoftSection = { p: -2.4, w: 6.9, h: 6.4, oy: 0.2, r: 1.5 };
    mesh(base, loft([...roundOff(rear, 1.05, -1).reverse(), rear, front]), mats.body);
  }

  // Hip flanges & body screws
  for (const s of [1, -1] as const) {
    const fl = lathe([
      [0, 0],
      [2.95, 0],
      [2.95, 0.32],
      [2.8, 0.5],
      [0, 0.5],
    ]);
    fl.rotateZ((-s * Math.PI) / 2);
    mesh(base, fl, mats.body, s * 3.7, 0, 0);
    for (const z of [4.7, -1.6]) {
      mesh(base, new THREE.CylinderGeometry(0.38, 0.32, 0.3, 18), mats.body, s * 2.3, -3.98, z);
    }
    screw(base, s * 3.95, -2.55, 3.4);
    screw(base, s * 3.95, 2.2, 3.4);
  }

  // Minimal non-trademark pill badge ("BENI")
  let badgeColor = "#e24a30";
  const badgeCanvas = document.createElement("canvas");
  badgeCanvas.width = 256;
  badgeCanvas.height = 72;
  const badgeCtx = badgeCanvas.getContext("2d")!;
  const badgeTex = new THREE.CanvasTexture(badgeCanvas);
  badgeTex.colorSpace = THREE.SRGBColorSpace;
  const paintBadge = (col = badgeColor) => {
    badgeColor = col;
    badgeCtx.clearRect(0, 0, 256, 72);
    badgeCtx.fillStyle = col;
    badgeCtx.beginPath();
    badgeCtx.roundRect(4, 4, 248, 64, 32);
    badgeCtx.fill();
    badgeCtx.fillStyle = "#ffffff";
    badgeCtx.font = "800 32px -apple-system, BlinkMacSystemFont, sans-serif";
    badgeCtx.textAlign = "center";
    badgeCtx.textBaseline = "middle";
    badgeCtx.fillText("BENI", 128, 38);
    badgeTex.needsUpdate = true;
  };
  paintBadge();
  const badge = new THREE.Mesh(
    new THREE.PlaneGeometry(1.55, 0.44),
    new THREE.MeshBasicMaterial({ map: badgeTex, transparent: true, depthWrite: false, toneMapped: false }),
  );
  badge.position.set(1.7, 1.35, 6.37);
  badge.rotation.x = -0.24;
  base.add(badge);

  // Pedestal under head
  mesh(
    base,
    lathe([
      [0, 0],
      [2.6, 0],
      [2.6, 0.4],
      [0, 0.4],
    ]),
    mats.body,
    0,
    3.78,
    0,
  );

  // ---- Head: yaw -> tilt -> goggle housing, 14-LED eyes, camera, ears ----
  const headYaw = group(base, 0, 3.69, 0);
  mesh(
    headYaw,
    lathe([
      [0, 0],
      [2.75, 0],
      [2.9, 0.12],
      [2.9, 0.72],
      [2.78, 0.85],
      [0, 0.85],
    ]),
    mats.body,
    0,
    0.42,
    0,
  );
  const headTilt = group(headYaw, 0, 0.9, 0);
  const TY = 2.61;
  const EX = 3.6;
  const FACE_Z = 4.2;
  const LENS_Z = 4.52;
  const LENS_R = 2.05;

  {
    const a: LoftSection = { p: -1.6, w: 11.9, h: 4.7, r: 1.7, oy: TY - 0.05 };
    const b: LoftSection = { p: 1.5, w: 12.1, h: 4.9, r: 2.2, oy: TY };
    const c: LoftSection = { p: FACE_Z, w: 12.2, h: 5.0, r: 2.45, oy: TY };
    const g = loft([...roundOff(a, 0.6, -1).reverse(), a, b, c, ...roundOff(c, 0.22, 1, 3)], 10);
    const p = g.attributes.position;
    for (let i = 0; i < p.count; i++) {
      const x = p.getX(i);
      const y = p.getY(i);
      const z = p.getZ(i);
      if (y > TY + 1.4) {
        p.setY(i, y - 0.32 * Math.exp(-(x * x) / (1.7 * 1.7)) * THREE.MathUtils.smoothstep(z, -1.5, 3));
      }
    }
    g.computeVertexNormals();
    mesh(headTilt, g, mats.body);
  }

  // Rear deck
  {
    const rear: LoftSection = { p: -5.2, w: 8.4, h: 3.9, oy: TY - 0.35, r: 0.9 };
    const front: LoftSection = { p: -1.6, w: 8.8, h: 3.9, oy: TY - 0.35, r: 0.9 };
    mesh(headTilt, loft([...roundOff(rear, 0.6, -1).reverse(), rear, front]), mats.body);
  }

  // Eyes (14 RGBW LEDs: 0..6 left eye, 7..13 right eye)
  const eyes: EyeHandle[] = [];
  for (const s of [1, -1] as const) {
    const bez = lathe(
      [
        [2.5, 3.4],
        [2.5, 4.78],
        [2.42, 4.93],
        [2.28, 5.0],
        [2.14, 4.97],
      ],
      56,
    );
    bez.rotateX(TO_Z);
    mesh(headTilt, bez, mats.body, s * EX, TY, 0);

    const wallMat = new THREE.MeshBasicMaterial({ color: 0x555a66 });
    const wall = lathe(
      [
        [2.14, 4.97],
        [LENS_R, 4.86],
        [LENS_R, LENS_Z - 0.02],
      ],
      56,
    );
    wall.rotateX(TO_Z);
    mesh(headTilt, wall, wallMat, s * EX, TY, 0).castShadow = false;

    const canvas = document.createElement("canvas");
    canvas.width = canvas.height = 128;
    const tex = new THREE.CanvasTexture(canvas);
    tex.colorSpace = THREE.SRGBColorSpace;
    const lens = mesh(
      headTilt,
      new THREE.CircleGeometry(LENS_R, 48),
      new THREE.MeshBasicMaterial({ map: tex, toneMapped: false }),
      s * EX,
      TY,
      LENS_Z,
    );
    lens.castShadow = false;

    const haloMat = new THREE.SpriteMaterial({
      map: radialTexture([
        [0, "rgba(255,255,255,0.9)"],
        [0.35, "rgba(255,255,255,0.35)"],
        [1, "rgba(255,255,255,0)"],
      ]),
      blending: THREE.AdditiveBlending,
      depthWrite: false,
      depthTest: false,
      transparent: true,
      opacity: 0.45,
    });
    const halo = new THREE.Sprite(haloMat);
    halo.scale.set(7, 7, 1);
    halo.position.set(s * EX, TY, 5.05);
    headTilt.add(halo);
    eyes.push({ lens, halo, haloMat, wallMat, tex, ctx: canvas.getContext("2d")!, bright: 1 });
    screw(headTilt, s * 6.13, TY - 0.3, -0.9);
  }

  // Main camera between eyes
  {
    const cam = group(headTilt, 0, TY - 0.3, FACE_Z);
    mesh(cam, new RoundedBoxGeometry(2.3, 2.4, 1.3, 3, 0.3), mats.body);
    mesh(cam, new THREE.ShapeGeometry(rrShape(1.8, 1.8, 0.22), 8), mats.glass, 0, 0, 0.655);
    mesh(cam, new THREE.RingGeometry(0.4, 0.56, 32), mats.ring, 0, -0.05, 0.66);
    mesh(cam, new THREE.CircleGeometry(0.4, 32), new THREE.MeshBasicMaterial({ color: 0x05070c }), 0, -0.05, 0.661);
    mesh(cam, new THREE.CircleGeometry(0.075, 14), new THREE.MeshBasicMaterial({ color: 0xdfe8ff }), 0.2, 0.22, 0.663);
  }

  // Articulated ears
  const EAR_REST = -0.55;
  const ears: THREE.Group[] = [];
  for (const s of [1, -1] as const) {
    const boss = new THREE.CylinderGeometry(0.8, 0.8, 0.7, 20);
    boss.rotateZ(Math.PI / 2);
    mesh(headTilt, boss, mats.body, s * 4.4, TY - 0.2, -3.5);
    const ear = group(headTilt, s * 5.05, TY - 0.2, -3.5);
    ear.rotation.x = EAR_REST;
    const g = new THREE.ExtrudeGeometry(rrShape(2.7, 7.2, 0.4), {
      depth: 0.9,
      bevelEnabled: true,
      bevelThickness: 0.2,
      bevelSize: 0.2,
      bevelSegments: 3,
      curveSegments: 8,
    });
    g.translate(0.35, 2.4, -0.45);
    g.rotateY(Math.PI / 2);
    mesh(ear, g, mats.ear);
    const cap = new THREE.CylinderGeometry(0.5, 0.5, 0.1, 24);
    cap.rotateZ(Math.PI / 2);
    mesh(ear, cap, mats.ear, s * 0.66, 0, 0);
    const slot = mesh(ear, new THREE.BoxGeometry(0.03, 0.12, 0.8), mats.slot, s * 0.715, 0, 0);
    slot.rotation.x = 0.5;
    ears.push(ear);
  }

  // ---- Two-link legs & studded wheels ----
  const legs: LegHandle[] = [];
  const mapShank = new THREE.Matrix4().set(0, 0, 1, 0, -1, 0, 0, 0, 0, -1, 0, 0, 0, 0, 0, 1);

  for (const s of [1, -1] as const) {
    const hip = group(base, s * BENI_DIM.HIP_X, 0, 0);
    const bossG = new THREE.CylinderGeometry(2.3, 2.3, 1.9, 44);
    bossG.rotateZ(Math.PI / 2);
    mesh(hip, bossG, mats.body);

    const tg = new THREE.ExtrudeGeometry(linkShape(BENI_DIM.L1, 1.4, 2.05), {
      depth: 1.8,
      bevelEnabled: true,
      bevelThickness: 0.55,
      bevelSize: 0.55,
      bevelSegments: 2,
      curveSegments: 22,
    });
    tg.rotateY(Math.PI / 2);
    tg.translate(s > 0 ? 1.45 : -3.25, 0, 0);
    mesh(hip, tg, mats.body);

    const kc = lathe(
      [
        [0, 0],
        [0.74, 0],
        [0.74, 0.08],
        [0.66, 0.15],
        [0.2, 0.15],
        [0.12, 0.1],
        [0, 0.1],
      ],
      28,
    );
    kc.rotateZ((-s * Math.PI) / 2);
    mesh(hip, kc, mats.metal, s * 3.8, 0, -BENI_DIM.L1);

    const knee = group(hip, s * 2.4, 0, -BENI_DIM.L1);
    const sg = new THREE.ExtrudeGeometry(linkShape(BENI_DIM.L2, 0.5, 1.5), {
      depth: 0.5,
      bevelEnabled: true,
      bevelThickness: 0.25,
      bevelSize: 0.25,
      bevelSegments: 3,
      curveSegments: 16,
    });
    sg.applyMatrix4(mapShank);
    sg.translate(s > 0 ? -0.05 : -0.45, 0, 0);
    mesh(knee, sg, mats.hub);

    const drum = lathe(
      [
        [0, 0],
        [2.62, 0],
        [2.62, 1.0],
        [2.5, 1.38],
        [2.2, 1.6],
        [1.6, 1.7],
        [0, 1.72],
      ],
      48,
    );
    drum.rotateZ((s * Math.PI) / 2);
    mesh(knee, drum, mats.hub, s * 0.92, -BENI_DIM.L2, 0);

    const wheel = group(knee, s * 0.8, -BENI_DIM.L2, 0);
    buildWheel(wheel, s, mats, mesh);
    legs.push({ hip, knee, wheel, side: s });
  }

  // Picking metadata
  const tag = (o: THREE.Object3D, part: string) => o.traverse((c) => (c.userData.part = part));
  tag(base, "body");
  tag(headYaw, "head");
  ears.forEach((e) => tag(e, "ear"));
  legs.forEach((l) => {
    tag(l.hip, "leg");
    tag(l.wheel, "wheel");
  });

  // ---- Kinematics ----
  const leg = (i: number, z0: number, y0: number, swing = 0) => {
    const { L1, L2 } = BENI_DIM;
    const legObj = legs[i];
    if (!legObj) return;
    let z = z0;
    let y = y0;
    let d = Math.hypot(z, y) || 1e-6;
    const lim = Math.min(BENI_DIM.REACH_MAX, Math.max(BENI_DIM.REACH_MIN, d));
    if (d !== lim) {
      z *= lim / d;
      y *= lim / d;
      d = lim;
    }
    const cosArg = Math.min(1, Math.max(-1, (L1 * L1 + d * d - L2 * L2) / (2 * L1 * d)));
    const th = Math.atan2(y, z) - Math.acos(cosArg);
    const a = th + Math.PI;
    const sz = z - L1 * Math.cos(th);
    const sy = y - L1 * Math.sin(th);
    const b = Math.atan2(sz, -sy) - a;
    legObj.hip.rotation.x = -(a - swing);
    legObj.knee.rotation.x = -b;
  };

  const stance = ({
    h = BENI_DIM.STAND_H,
    pitch = 0,
    roll = 0,
    zL = BENI_DIM.STAND_Z,
    zR = BENI_DIM.STAND_Z,
    liftL = 0,
    liftR = 0,
    swing = 0,
  }: StanceParams = {}) => {
    base.position.y = h;
    base.rotation.set(pitch, 0, roll);
    const cp = Math.cos(pitch);
    const sp = Math.sin(pitch);
    const cr = Math.cos(roll) || 1e-4;
    const sr = Math.sin(roll);
    const sides: Array<[number, number, 1 | -1]> = [
      [zL, liftL, 1],
      [zR, liftR, -1],
    ];
    sides.forEach(([Z, lift, side], i) => {
      const Y = BENI_DIM.AXLE_H + lift - h;
      const A = Y * cp + Z * sp;
      leg(i, -Y * sp + Z * cp, (A - side * BENI_DIM.TRACK * sr) / cr, swing);
    });
  };

  const spin = (left: number, right = left) => {
    legs[0].wheel.rotation.x = left;
    legs[1].wheel.rotation.x = right;
  };

  // ---- 14-LED RGBW Eyes ----
  const UNLIT: [number, number, number] = [0.015, 0.016, 0.02];
  let ledFrame: Array<[number, number, number]> | null = null;
  let eyesDirty = true;
  let eyeLevel = 1;
  let glow: [number, number, number] = [0.3, 0.85, 1.0];

  const unpackRgbw = (c: number): [number, number, number] => {
    const w = c & 0xff;
    return [
      Math.min(255, ((c >>> 24) & 0xff) + w) / 255,
      Math.min(255, ((c >>> 16) & 0xff) + w) / 255,
      Math.min(255, ((c >>> 8) & 0xff) + w) / 255,
    ];
  };

  const css = (c: [number, number, number], a: number) =>
    `rgba(${Math.round(255 * Math.min(1, Math.max(0, c[0])))},${Math.round(255 * Math.min(1, Math.max(0, c[1])))},${Math.round(255 * Math.min(1, Math.max(0, c[2])))},${a})`;

  const paintEyes = () => {
    eyesDirty = false;
    const S = 128;
    const R = S * 0.27;
    const k = eyeLevel;
    eyes.forEach((e, ei) => {
      const x = e.ctx;
      const avg: [number, number, number] = [0, 0, 0];
      x.globalCompositeOperation = "source-over";
      x.fillStyle = css(UNLIT, 1);
      x.fillRect(0, 0, S, S);
      x.globalCompositeOperation = "lighter";
      for (let i = 0; i < 7; i++) {
        const src = ledFrame?.[ei * 7 + i] ?? glow;
        const c: [number, number, number] = [
          Math.pow(src[0] * k, 0.6),
          Math.pow(src[1] * k, 0.6),
          Math.pow(src[2] * k, 0.6),
        ];
        avg[0] += c[0] / 7;
        avg[1] += c[1] / 7;
        avg[2] += c[2] / 7;
        const a = -Math.PI / 2 + (i * 2 * Math.PI) / 7;
        const px = S / 2 + Math.cos(a) * R;
        const py = S / 2 + Math.sin(a) * R;
        const g = x.createRadialGradient(px, py, 0, px, py, S * 0.52);
        g.addColorStop(0, css(c, 0.44));
        g.addColorStop(0.5, css(c, 0.2));
        g.addColorStop(1, css(c, 0));
        x.fillStyle = g;
        x.fillRect(0, 0, S, S);
      }
      x.globalCompositeOperation = "multiply";
      const v = x.createRadialGradient(S / 2, S / 2, 0, S / 2, S / 2, S / 2);
      v.addColorStop(0, "#ffffff");
      v.addColorStop(0.7, "#ffffff");
      v.addColorStop(0.9, "#c2c0ff");
      v.addColorStop(1, "#8f8ce6");
      x.fillStyle = v;
      x.fillRect(0, 0, S, S);
      e.tex.needsUpdate = true;
      e.haloMat.color.setRGB(avg[0], avg[1], avg[2]);
      e.bright = Math.max(avg[0], avg[1], avg[2]);
      e.wallMat.color.setRGB(0.03 + 0.8 * avg[0] * 0.76, 0.03 + 0.8 * avg[1] * 0.75, 0.04 + 0.85 * avg[2]);
    });
  };

  const fwd = new THREE.Vector3();
  const toCam = new THREE.Vector3();
  const wp = new THREE.Vector3();

  const update = (camera: THREE.Camera) => {
    if (eyesDirty) paintEyes();
    headTilt.getWorldDirection(fwd);
    headTilt.getWorldPosition(wp);
    toCam.copy(camera.position).sub(wp).normalize();
    const facing = Math.pow(Math.max(0, fwd.dot(toCam)), 1.5);
    for (const e of eyes) {
      e.haloMat.opacity = 0.42 * facing * (e.bright ?? 1);
    }
  };

  const setLeds = (packedRgbw: readonly number[] | null) => {
    ledFrame = packedRgbw && packedRgbw.length >= 14 ? packedRgbw.slice(0, 14).map(unpackRgbw) : null;
    eyesDirty = true;
  };

  const setEyes = (level: number) => {
    if (level !== eyeLevel) {
      eyeLevel = level;
      eyesDirty = true;
    }
  };

  const setColors = ({ body, ear, wheel, glow: glowHex = "#38bdf8" }: BeniColorPalette) => {
    mats.body.color.set(body);
    mats.ear.color.set(ear);
    mats.slot.color.set(ear).multiplyScalar(0.45);
    mats.tyre.color.set(wheel);
    mats.stud.color.set(wheel);
    mats.hub.color.set(wheel).lerp(new THREE.Color(0xffffff), 0.22);
    const gc = new THREE.Color(glowHex);
    glow = [Math.pow(gc.r, 1 / 2.2), Math.pow(gc.g, 1 / 2.2), Math.pow(gc.b, 1 / 2.2)];
    eyesDirty = true;
    paintBadge("#" + new THREE.Color(ear).getHexString());
  };

  const setFinish = (gloss: boolean) => {
    for (const m of [mats.body, mats.ear]) {
      m.roughness = gloss ? 0.28 : m === mats.ear ? 0.7 : 0.56;
      m.clearcoat = gloss ? 0.55 : 0;
      m.clearcoatRoughness = 0.22;
      m.bumpScale = gloss ? 0.1 : 0.25;
    }
  };

  const dispose = () => {
    root.traverse((obj) => {
      if (obj instanceof THREE.Mesh || obj instanceof THREE.InstancedMesh) {
        obj.geometry.dispose();
        const m = obj.material;
        if (Array.isArray(m)) m.forEach((mm) => mm.dispose());
        else m.dispose();
      }
    });
    grain.dispose();
    badgeTex.dispose();
    eyes.forEach((e) => {
      e.tex.dispose();
      e.haloMat.map?.dispose();
      e.haloMat.dispose();
    });
  };

  stance();
  return {
    root,
    base,
    headYaw,
    headTilt,
    ears,
    legs,
    EAR_REST,
    leg,
    stance,
    spin,
    setLeds,
    setEyes,
    setColors,
    setFinish,
    update,
    dispose,
  };
}

function buildWheel(
  wheel: THREE.Group,
  s: 1 | -1,
  mats: { tyre: THREE.Material; hub: THREE.Material; dark: THREE.Material; stud: THREE.Material },
  mesh: (
    parent: THREE.Object3D,
    geo: THREE.BufferGeometry,
    mat: THREE.Material,
    x?: number,
    y?: number,
    z?: number,
  ) => THREE.Mesh,
) {
  const W = 2.19;
  const out = (g: THREE.BufferGeometry) => {
    g.rotateZ((-s * Math.PI) / 2);
    return g;
  };
  const profile: Array<[number, number]> = [
    [2.55, 0.36],
    [2.6, 0.16],
    [2.82, 0.04],
    [3.06, 0.06],
    [3.25, 0.22],
    [3.37, 0.5],
    [3.42, W / 2],
    [3.37, W - 0.5],
    [3.25, W - 0.22],
    [3.06, W - 0.06],
    [2.82, W - 0.04],
    [2.6, W - 0.16],
    [2.55, W - 0.36],
  ];
  mesh(wheel, out(lathe(profile, 64)), mats.tyre);
  mesh(
    wheel,
    out(
      lathe(
        [
          [0, 0.3],
          [2.56, 0.3],
          [2.56, 1.9],
          [0, 1.9],
        ],
        40,
      ),
    ),
    mats.hub,
  );
  mesh(
    wheel,
    out(
      lathe(
        [
          [0, 0.13],
          [2.5, 0.13],
          [2.57, 0.2],
          [2.57, 0.42],
        ],
        48,
      ),
    ),
    mats.hub,
  );
  mesh(
    wheel,
    out(
      lathe(
        [
          [2.57, 1.75],
          [2.57, 1.98],
          [2.5, 2.05],
          [2.12, 2.05],
          [2.07, 1.99],
          [2.07, 1.8],
        ],
        48,
      ),
    ),
    mats.hub,
  );
  mesh(
    wheel,
    out(
      lathe(
        [
          [2.0, 1.7],
          [2.0, 1.99],
          [1.93, 2.05],
          [1.82, 2.02],
          [1.62, 1.89],
          [0.62, 1.84],
          [0.47, 1.95],
          [0.32, 2.05],
          [0, 2.07],
        ],
        48,
      ),
    ),
    mats.hub,
  );

  // Instanced flat-topped tread studs
  const N = 48;
  const rows: Array<[number, number, number]> = [
    [0.2, 3.2, -0.8],
    [0.43, 3.32, -0.35],
    [0.65, 3.385, -0.12],
    [0.87, 3.41, 0],
    [W / 2, 3.42, 0],
    [W - 0.87, 3.41, 0],
    [W - 0.65, 3.385, 0.12],
    [W - 0.43, 3.32, 0.35],
    [W - 0.2, 3.2, 0.8],
  ];
  const block = new THREE.CylinderGeometry(0.125, 0.225, 0.21, 4, 1);
  block.rotateY(Math.PI / 4);
  const studs = new THREE.InstancedMesh(block, mats.stud, N * rows.length);
  const m = new THREE.Matrix4();
  const q = new THREE.Quaternion();
  const qa = new THREE.Quaternion();
  const qb = new THREE.Quaternion();
  const X = new THREE.Vector3(1, 0, 0);
  const Z = new THREE.Vector3(0, 0, 1);
  const p = new THREE.Vector3();
  const one = new THREE.Vector3(1, 1, 1);
  rows.forEach(([x, r, lean], k) => {
    for (let j = 0; j < N; j++) {
      const phi = ((j + (k % 2 ? 0.5 : 0)) / N) * Math.PI * 2;
      qa.setFromAxisAngle(X, phi);
      qb.setFromAxisAngle(Z, -s * lean);
      q.copy(qa).multiply(qb);
      p.set(s * (x + lean * 0.06), (r + 0.085) * Math.cos(phi), (r + 0.085) * Math.sin(phi));
      studs.setMatrixAt(k * N + j, m.compose(p, q, one));
    }
  });
  studs.castShadow = studs.receiveShadow = true;
  wheel.add(studs);
}
