import React, { useEffect, useRef, useState } from "react";
import * as THREE from "three";
import { OrbitControls } from "three/examples/jsm/controls/OrbitControls.js";
import type { MappingStatePayload } from "../api";
import type { ColorMode } from "./ui";

export type MapColorScheme = "coverage" | "color" | "redundancy";
export type MapCameraMode = "follow" | "overview" | "topdown";

interface LiveMappingCanvasProps {
  state: MappingStatePayload | null;
  colorMode: ColorMode;
  colorScheme: MapColorScheme;
  cameraMode: MapCameraMode;
  showVoxels: boolean;
  showCells: boolean;
  showKeyframes: boolean;
  cameraFitNonce: number;
  selectedFrontierIndex?: number;
  focusTarget?: { x: number; y: number; nonce: number } | null;
  /** Optional mirror canvas populated by LiveCameraView to project live real camera video onto the 3D frustum. */
  liveVideoCanvasRef?: React.MutableRefObject<HTMLCanvasElement | null>;
  showFrustumVideo?: boolean;
}

const MAX_CELL_INSTANCES = 14_000;
const MAX_POINT_COUNT = 30_000;
const MAX_KF_INSTANCES = 1_000;
const MAX_FRONTIER_RINGS = 8;

function createPointSpriteTexture(): THREE.CanvasTexture | null {
  if (typeof document === "undefined") return null;
  const size = 64;
  const canvas = document.createElement("canvas");
  canvas.width = size;
  canvas.height = size;
  const ctx = canvas.getContext("2d");
  if (!ctx) return null;
  const r = size / 2;
  const grad = ctx.createRadialGradient(r, r, r * 0.12, r, r, r * 0.92);
  grad.addColorStop(0, "rgba(255,255,255,1)");
  grad.addColorStop(0.72, "rgba(255,255,255,0.96)");
  grad.addColorStop(1, "rgba(255,255,255,0)");
  ctx.fillStyle = grad;
  ctx.fillRect(0, 0, size, size);
  const tex = new THREE.CanvasTexture(canvas);
  tex.needsUpdate = true;
  return tex;
}

function colorForCoverageCell(
  status: number,
  dirMask: number,
  redundantHits: number,
  r: number,
  g: number,
  b: number,
  scheme: MapColorScheme,
  out: THREE.Color,
) {
  if (scheme === "color") {
    out.setRGB(r / 255, g / 255, b / 255);
    return;
  }
  if (scheme === "redundancy") {
    const t = Math.min(1, redundantHits / 25);
    if (t < 0.25) {
      out.setHex(0x2563eb).lerp(new THREE.Color(0x10b981), t / 0.25);
    } else if (t < 0.6) {
      out.setHex(0x10b981).lerp(new THREE.Color(0xf59e0b), (t - 0.25) / 0.35);
    } else {
      out.setHex(0xf59e0b).lerp(new THREE.Color(0xf43f5e), (t - 0.6) / 0.4);
    }
    return;
  }
  // Default: "coverage" — distinguish 1-angle (amber), 2-angle (sky), >=3-angle modeled (emerald), redundant (rose)
  if (status === 3) {
    out.setHex(0xf43f5e); // Over-captured / redundant
  } else if (status === 2) {
    out.setHex(0x10b981); // Modeled (>= 3 distinct viewing sectors)
  } else {
    // Count bits in 8-bit dirMask
    let bits = 0;
    let m = dirMask & 0xff;
    while (m) {
      bits += m & 1;
      m >>= 1;
    }
    if (bits >= 2) {
      out.setHex(0x38bdf8); // 2 viewing angles — nearly modeled
    } else {
      out.setHex(0xf59e0b); // Single viewing angle — needs multi-view fill
    }
  }
}

function colorForPoint(
  status: number,
  dirMask: number,
  r: number,
  g: number,
  b: number,
  scheme: MapColorScheme,
  out: THREE.Color,
) {
  // Always render true main-camera RGB in "coverage" (floor shows modeling status + 3D shows real RGB!)
  // and in "color" mode. Only tint 3D points by redundancy/status in "redundancy" mode.
  if (scheme === "coverage" || scheme === "color") {
    out.setRGB(r / 255, g / 255, b / 255);
    return;
  }
  if (status === 3) {
    out.setHex(0xf43f5e);
  } else if (status === 2) {
    out.setHex(0x10b981);
  } else {
    let bits = 0;
    let m = dirMask & 0xff;
    while (m) {
      bits += m & 1;
      m >>= 1;
    }
    out.setHex(bits >= 2 ? 0x38bdf8 : 0xf59e0b);
  }
}

export const LiveMappingCanvas: React.FC<LiveMappingCanvasProps> = ({
  state,
  colorMode,
  colorScheme,
  cameraMode,
  showVoxels,
  showCells,
  showKeyframes,
  cameraFitNonce,
  selectedFrontierIndex = 0,
  focusTarget = null,
  liveVideoCanvasRef,
  showFrustumVideo = true,
}) => {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const stateRef = useRef<MappingStatePayload | null>(state);
  const schemeRef = useRef<MapColorScheme>(colorScheme);
  const cameraModeRef = useRef<MapCameraMode>(cameraMode);
  const showVoxelsRef = useRef(showVoxels);
  const showCellsRef = useRef(showCells);
  const showKfRef = useRef(showKeyframes);
  const selectedFrontierRef = useRef(selectedFrontierIndex);
  const videoCanvasPropRef = useRef(liveVideoCanvasRef);
  const showFrustumVideoRef = useRef(showFrustumVideo);

  const [webglError, setWebglError] = useState(false);

  stateRef.current = state;
  schemeRef.current = colorScheme;
  cameraModeRef.current = cameraMode;
  showVoxelsRef.current = showVoxels;
  showCellsRef.current = showCells;
  showKfRef.current = showKeyframes;
  selectedFrontierRef.current = selectedFrontierIndex;
  videoCanvasPropRef.current = liveVideoCanvasRef;
  showFrustumVideoRef.current = showFrustumVideo;

  const sceneSyncRef = useRef<(() => void) | null>(null);
  const themeApplyRef = useRef<((mode: ColorMode) => void) | null>(null);
  const frameCameraRef = useRef<((mode: MapCameraMode, instant?: boolean) => void) | null>(null);
  const focusPointRef = useRef<((worldX: number, worldY: number) => void) | null>(null);

  useEffect(() => {
    sceneSyncRef.current?.();
  }, [state, colorScheme, showVoxels, showCells, showKeyframes, selectedFrontierIndex]);

  useEffect(() => {
    themeApplyRef.current?.(colorMode);
  }, [colorMode]);

  useEffect(() => {
    frameCameraRef.current?.(cameraMode, false);
  }, [cameraMode, cameraFitNonce]);

  useEffect(() => {
    if (focusTarget) {
      focusPointRef.current?.(focusTarget.x, focusTarget.y);
    }
  }, [focusTarget]);

  useEffect(() => {
    const container = hostRef.current;
    if (!container) return;

    const scene = new THREE.Scene();
    const w = container.clientWidth || 720;
    const h = container.clientHeight || 520;

    const camera = new THREE.PerspectiveCamera(42, w / Math.max(1, h), 0.05, 400);
    camera.position.set(3.2, 4.4, -3.6);

    let renderer: THREE.WebGLRenderer;
    try {
      renderer = new THREE.WebGLRenderer({ antialias: true, alpha: true, powerPreference: "high-performance" });
      setWebglError(false);
    } catch {
      setWebglError(true);
      return;
    }
    renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
    renderer.setSize(w, h);
    renderer.setClearColor(0x000000, 0);
    renderer.domElement.style.display = "block";
    renderer.domElement.style.width = "100%";
    renderer.domElement.style.height = "100%";
    renderer.domElement.style.touchAction = "none";
    container.innerHTML = "";
    container.appendChild(renderer.domElement);

    const controls = new OrbitControls(camera, renderer.domElement);
    controls.enableDamping = true;
    controls.dampingFactor = 0.09;
    controls.maxPolarAngle = Math.PI * 0.495;
    controls.minDistance = 0.9;
    controls.maxDistance = 180;
    controls.target.set(0, 0, 0);
    controls.update();

    let camGoal: { pos: THREE.Vector3; target: THREE.Vector3 } | null = null;
    let userOrbitedInFollow = false;
    const onControlStart = () => {
      camGoal = null;
      userOrbitedInFollow = true;
    };
    controls.addEventListener("start", onControlStart);

    // Lighting
    const hemi = new THREE.HemisphereLight(0xffffff, 0x333742, 1.25);
    scene.add(hemi);
    const dirLight = new THREE.DirectionalLight(0xfff6eb, 1.0);
    dirLight.position.set(8, 16, 6);
    scene.add(dirLight);

    // Reference ground grid (40m x 40m, 1m cells; dynamically centers on robot)
    let grid: THREE.GridHelper | null = null;
    const applyTheme = (mode: ColorMode) => {
      const prevPos = grid ? grid.position.clone() : new THREE.Vector3(0, -0.005, 0);
      if (grid) {
        scene.remove(grid);
        grid.geometry.dispose();
        const m = grid.material;
        if (Array.isArray(m)) m.forEach((mm) => mm.dispose());
        else m.dispose();
      }
      if (mode === "light") {
        scene.fog = new THREE.Fog(0xf1ede6, 35, 160);
        grid = new THREE.GridHelper(60, 60, 0xc3b9a8, 0xe1dbd0);
      } else {
        scene.fog = new THREE.Fog(0x131419, 35, 160);
        grid = new THREE.GridHelper(60, 60, 0x3a3e4d, 0x222530);
      }
      grid.position.copy(prevPos);
      scene.add(grid);
    };
    applyTheme(colorMode);
    themeApplyRef.current = applyTheme;

    // Origin anchor marker (green ring + crosshair)
    const originGroup = new THREE.Group();
    const originRing = new THREE.Mesh(
      new THREE.RingGeometry(0.14, 0.21, 32),
      new THREE.MeshBasicMaterial({ color: 0x10b981, side: THREE.DoubleSide, transparent: true, opacity: 0.8 }),
    );
    originRing.rotation.x = -Math.PI / 2;
    originRing.position.y = 0.008;
    originGroup.add(originRing);
    scene.add(originGroup);

    // Circular Geofence boundary ring on floor (visible when geofence_radius_m > 0)
    const geofenceMat = new THREE.MeshBasicMaterial({
      color: 0x06b6d4,
      side: THREE.DoubleSide,
      transparent: true,
      opacity: 0.72,
      depthWrite: false,
    });
    const geofenceRing = new THREE.Mesh(new THREE.RingGeometry(0.982, 1.0, 72), geofenceMat);
    geofenceRing.rotation.x = -Math.PI / 2;
    geofenceRing.position.y = 0.032;
    geofenceRing.visible = false;
    scene.add(geofenceRing);

    // 1. 2D Multi-View Coverage Cells (Instanced translucent floor tiles)
    const cellGeo = new THREE.BoxGeometry(1, 0.02, 1);
    const cellMat = new THREE.MeshBasicMaterial({
      color: 0xffffff,
      transparent: true,
      opacity: 0.62,
      depthWrite: false,
    });
    const cellMesh = new THREE.InstancedMesh(cellGeo, cellMat, MAX_CELL_INSTANCES);
    cellMesh.count = 0;
    cellMesh.frustumCulled = false;
    scene.add(cellMesh);

    // 2. 3D Stereo + Main-RGB True-Color Point Cloud (crisp circular splat dots, zero bulky cubes!)
    const pointPositions = new Float32Array(MAX_POINT_COUNT * 3);
    const pointColors = new Float32Array(MAX_POINT_COUNT * 3);
    const pointGeo = new THREE.BufferGeometry();
    pointGeo.setAttribute("position", new THREE.BufferAttribute(pointPositions, 3));
    pointGeo.setAttribute("color", new THREE.BufferAttribute(pointColors, 3));
    pointGeo.setDrawRange(0, 0);
    const dotTex = createPointSpriteTexture();
    const pointMat = new THREE.PointsMaterial({
      size: 0.085,
      sizeAttenuation: true,
      vertexColors: true,
      map: dotTex ?? undefined,
      alphaTest: 0.28,
      transparent: true,
      opacity: 0.95,
    });
    const pointCloud = new THREE.Points(pointGeo, pointMat);
    pointCloud.frustumCulled = false;
    scene.add(pointCloud);

    // 3. Keyframe Markers (Instanced spheres colored by verdict)
    const kfGeo = new THREE.SphereGeometry(0.065, 10, 8);
    const kfMat = new THREE.MeshBasicMaterial({ color: 0xffffff });
    const kfMesh = new THREE.InstancedMesh(kfGeo, kfMat, MAX_KF_INSTANCES);
    kfMesh.count = 0;
    kfMesh.frustumCulled = false;
    scene.add(kfMesh);

    // 4. Trajectory polyline connecting keyframes
    const trajMax = MAX_KF_INSTANCES + 4;
    const trajPositions = new Float32Array(trajMax * 3);
    const trajGeo = new THREE.BufferGeometry();
    trajGeo.setAttribute("position", new THREE.BufferAttribute(trajPositions, 3));
    trajGeo.setDrawRange(0, 0);
    const trajMat = new THREE.LineBasicMaterial({ color: 0xef6c44, transparent: true, opacity: 0.9 });
    const trajLine = new THREE.Line(trajGeo, trajMat);
    trajLine.frustumCulled = false;
    scene.add(trajLine);

    // 5. Frontier Blind-Spot Target Rings + Active 3D Guide Line & Beacon Pin
    const frontierRings: THREE.Mesh[] = [];
    const frontierGeo = new THREE.RingGeometry(0.22, 0.34, 28);
    for (let i = 0; i < MAX_FRONTIER_RINGS; i++) {
      const mat = new THREE.MeshBasicMaterial({
        color: 0xf59e0b,
        side: THREE.DoubleSide,
        transparent: true,
        opacity: 0.85,
      });
      const ring = new THREE.Mesh(frontierGeo, mat);
      ring.rotation.x = -Math.PI / 2;
      ring.position.y = 0.05;
      ring.visible = false;
      scene.add(ring);
      frontierRings.push(ring);
    }

    // Active suggested blind-spot guiding line (dashed line from robot to selected frontier)
    const guidePositions = new Float32Array(6);
    const guideGeo = new THREE.BufferGeometry();
    guideGeo.setAttribute("position", new THREE.BufferAttribute(guidePositions, 3));
    const guideMat = new THREE.LineDashedMaterial({
      color: 0x06b6d4,
      dashSize: 0.22,
      gapSize: 0.14,
      transparent: true,
      opacity: 0.92,
    });
    const guideLine = new THREE.Line(guideGeo, guideMat);
    guideLine.frustumCulled = false;
    guideLine.visible = false;
    scene.add(guideLine);

    // Floating beacon pin above the selected blind-spot target
    const beaconGroup = new THREE.Group();
    const beaconPoleGeo = new THREE.CylinderGeometry(0.018, 0.018, 0.65, 10);
    const beaconPoleMat = new THREE.MeshBasicMaterial({ color: 0x06b6d4, transparent: true, opacity: 0.88 });
    const beaconPole = new THREE.Mesh(beaconPoleGeo, beaconPoleMat);
    beaconPole.position.y = 0.36;
    beaconGroup.add(beaconPole);
    const beaconHeadGeo = new THREE.OctahedronGeometry(0.11, 0);
    const beaconHeadMat = new THREE.MeshBasicMaterial({ color: 0x22d3ee });
    const beaconHead = new THREE.Mesh(beaconHeadGeo, beaconHeadMat);
    beaconHead.position.y = 0.78;
    beaconGroup.add(beaconHead);
    beaconGroup.visible = false;
    scene.add(beaconGroup);

    // 6. Live Robot Marker + Dynamic Camera FOV Frustum
    const robotGroup = new THREE.Group();
    const robotDisk = new THREE.Mesh(
      new THREE.CylinderGeometry(0.16, 0.19, 0.22, 24),
      new THREE.MeshLambertMaterial({ color: 0xcf5c36 }),
    );
    robotDisk.position.y = 0.14;
    robotGroup.add(robotDisk);

    const noseCone = new THREE.Mesh(
      new THREE.ConeGeometry(0.08, 0.2, 16),
      new THREE.MeshBasicMaterial({ color: 0xffffff }),
    );
    noseCone.rotation.x = Math.PI / 2;
    noseCone.position.set(0, 0.26, 0.2);
    robotGroup.add(noseCone);

    // Frustum attached to camera yaw pivot (rotates independently with gimbal_yaw)
    const camPivot = new THREE.Group();
    camPivot.position.y = 0.24;
    robotGroup.add(camPivot);

    const buildFrustumLines = (range: number, halfHFov: number, halfVFov: number) => {
      const wFar = Math.tan(halfHFov) * range;
      const hFar = Math.tan(halfVFov) * range;
      const pts = [
        // 4 rays from origin to far corners
        0, 0, 0, -wFar, -hFar, range,
        0, 0, 0, wFar, -hFar, range,
        0, 0, 0, wFar, hFar, range,
        0, 0, 0, -wFar, hFar, range,
        // far rectangle
        -wFar, -hFar, range, wFar, -hFar, range,
        wFar, -hFar, range, wFar, hFar, range,
        wFar, hFar, range, -wFar, hFar, range,
        -wFar, hFar, range, -wFar, -hFar, range,
      ];
      const g = new THREE.BufferGeometry();
      g.setAttribute("position", new THREE.Float32BufferAttribute(pts, 3));
      return g;
    };

    const frustumLines = new THREE.LineSegments(
      buildFrustumLines(1.0, 0.78, 0.56),
      new THREE.LineBasicMaterial({ color: 0x38bdf8, transparent: true, opacity: 0.9 }),
    );
    camPivot.add(frustumLines);

    // Live camera video billboard mounted on the camera frustum (NeRFStudio/COLMAP style)
    // Sized for Beni's ~90deg x 74deg OV50H main lens at z = 0.78m, tilted up slightly to match +14.7deg mount
    const bbZ = 0.78;
    const bbW = 2 * Math.tan(0.79) * bbZ * 0.78;
    const bbH = bbW * (3 / 4);
    const frustumVideoGeo = new THREE.PlaneGeometry(bbW, bbH);
    const frustumVideoMat = new THREE.MeshBasicMaterial({
      color: 0xffffff,
      side: THREE.DoubleSide,
      transparent: true,
      opacity: 0.72,
      depthWrite: false,
    });
    const frustumVideoMesh = new THREE.Mesh(frustumVideoGeo, frustumVideoMat);
    // Rotate PI around Y so u=0 (left of camera image) maps to robot +X (left) and front faces -Z (chase cam)
    frustumVideoMesh.rotation.y = Math.PI;
    frustumVideoMesh.position.set(0, 0.34, bbZ);
    frustumVideoMesh.visible = false;
    camPivot.add(frustumVideoMesh);

    const frustumFrameGeo = new THREE.EdgesGeometry(frustumVideoGeo);
    const frustumFrameMat = new THREE.LineBasicMaterial({
      color: 0x22d3ee,
      transparent: true,
      opacity: 0.9,
    });
    const frustumFrame = new THREE.LineSegments(frustumFrameGeo, frustumFrameMat);
    frustumVideoMesh.add(frustumFrame);

    let frustumVideoTex: THREE.CanvasTexture | null = null;
    let boundVideoCanvas: HTMLCanvasElement | null = null;
    let lastVideoUploadAt = 0;

    // Ground scan fan wedge (gives instant intuitive view of current camera footprint on floor)
    const fanShape = new THREE.Shape();
    fanShape.moveTo(0, 0);
    const fanHalf = 0.82;
    const fanSegs = 20;
    for (let i = 0; i <= fanSegs; i++) {
      const a = -fanHalf + (i / fanSegs) * (2 * fanHalf);
      fanShape.lineTo(Math.sin(a), Math.cos(a));
    }
    fanShape.closePath();
    const fanGeo = new THREE.ShapeGeometry(fanShape);
    fanGeo.rotateX(Math.PI / 2); // now lies on XZ with +Z forward
    const fanMesh = new THREE.Mesh(
      fanGeo,
      new THREE.MeshBasicMaterial({
        color: 0x38bdf8,
        side: THREE.DoubleSide,
        transparent: true,
        opacity: 0.14,
        depthWrite: false,
      }),
    );
    fanMesh.position.y = -0.21;
    camPivot.add(fanMesh);

    scene.add(robotGroup);

    const dummy = new THREE.Object3D();
    const tmpCol = new THREE.Color();
    const lastRobotPos = new THREE.Vector3();

    const computeBounds = () => {
      const st = stateRef.current;
      let minX = -2;
      let maxX = 2;
      let minZ = -2;
      let maxZ = 2;
      if (st) {
        const rx = st.pose.y;
        const rz = st.pose.x;
        minX = rx - 2;
        maxX = rx + 2;
        minZ = rz - 2;
        maxZ = rz + 2;
        const cs = st.config.cell_size_m;
        for (let i = 0; i < st.cells.length; i++) {
          const [ix, iy] = st.cells[i];
          const px = (iy + 0.5) * cs;
          const pz = (ix + 0.5) * cs;
          if (px < minX) minX = px;
          if (px > maxX) maxX = px;
          if (pz < minZ) minZ = pz;
          if (pz > maxZ) maxZ = pz;
        }
      }
      return {
        cx: 0.5 * (minX + maxX),
        cz: 0.5 * (minZ + maxZ),
        spanX: Math.max(3, maxX - minX),
        spanZ: Math.max(3, maxZ - minZ),
      };
    };

    const frameCamera = (mode: MapCameraMode, instant = false) => {
      userOrbitedInFollow = false;
      const st = stateRef.current;
      const rx = st ? st.pose.y : 0;
      const rz = st ? st.pose.x : 0;
      const yaw = st ? st.pose.yaw : 0;
      const range = st?.config.profile === "outdoor" ? 9.5 : 4.2;
      let pos: THREE.Vector3;
      let target: THREE.Vector3;

      if (mode === "follow") {
        // True third-person behind-the-robot chase perspective aligned with Beni's live heading
        const fwdX = Math.sin(yaw);
        const fwdZ = Math.cos(yaw);
        pos = new THREE.Vector3(rx - fwdX * range * 0.92, range * 0.68, rz - fwdZ * range * 0.92);
        target = new THREE.Vector3(rx + fwdX * 1.4, 0.28, rz + fwdZ * 1.4);
      } else {
        const b = computeBounds();
        const span = Math.max(b.spanX, b.spanZ, 4.5);
        const dist = THREE.MathUtils.clamp(span * 1.18, 4.5, 130);
        if (mode === "topdown") {
          pos = new THREE.Vector3(b.cx, dist, b.cz - dist * 0.02);
          target = new THREE.Vector3(b.cx, 0, b.cz);
        } else {
          pos = new THREE.Vector3(b.cx + dist * 0.45, dist * 0.78, b.cz - dist * 0.58);
          target = new THREE.Vector3(b.cx, 0.15, b.cz);
        }
      }

      if (instant) {
        camGoal = null;
        camera.position.copy(pos);
        controls.target.copy(target);
        controls.update();
      } else {
        camGoal = { pos, target };
      }
    };
    frameCameraRef.current = frameCamera;

    focusPointRef.current = (worldX: number, worldY: number) => {
      const st = stateRef.current;
      const tx = worldY;
      const tz = worldX;
      const rx = st ? st.pose.y : 0;
      const rz = st ? st.pose.x : 0;
      const mx = 0.5 * (rx + tx);
      const mz = 0.5 * (rz + tz);
      const span = Math.max(3.2, Math.hypot(tx - rx, tz - rz) * 1.35);
      camGoal = {
        pos: new THREE.Vector3(mx + span * 0.52, span * 0.72, mz - span * 0.62),
        target: new THREE.Vector3(tx, 0.25, tz),
      };
    };

    const syncSceneData = () => {
      const st = stateRef.current;
      if (!st) return;
      const scheme = schemeRef.current;

      // Update robot pose (REP-103 x,y,z -> Three.js y,z,x)
      const rx = st.pose.y;
      const ry = Math.max(0, st.pose.z);
      const rz = st.pose.x;
      robotGroup.position.set(rx, ry, rz);
      robotGroup.rotation.y = st.pose.yaw;
      camPivot.rotation.y = st.pose.gimbal_yaw;

      const frustumScale = THREE.MathUtils.clamp(
        st.pose.obstacle_m && st.pose.obstacle_m > 0.35
          ? Math.min(st.pose.obstacle_m, st.config.max_frustum_range_m)
          : st.config.max_frustum_range_m,
        1.2,
        14.0,
      );
      frustumLines.scale.setScalar(frustumScale);
      fanMesh.scale.set(frustumScale, 1, frustumScale);

      // Snap grid center to integer meters near robot so outdoor runs never leave the grid
      if (grid) {
        grid.position.set(Math.round(rx / 5) * 5, -0.005, Math.round(rz / 5) * 5);
      }

      // 1. Update 2D Coverage Cells
      if (showCellsRef.current && st.cells.length > 0) {
        const cs = st.config.cell_size_m;
        const n = Math.min(st.cells.length, MAX_CELL_INSTANCES);
        for (let i = 0; i < n; i++) {
          const [ix, iy, status, dirMask, _good, redHits, r, g, b] = st.cells[i];
          const wx = (iy + 0.5) * cs;
          const wz = (ix + 0.5) * cs;
          const tileScale = cs * 0.92;
          dummy.position.set(wx, 0.012, wz);
          dummy.rotation.set(0, 0, 0);
          dummy.scale.set(tileScale, 1, tileScale);
          dummy.updateMatrix();
          cellMesh.setMatrixAt(i, dummy.matrix);
          colorForCoverageCell(status, dirMask, redHits, r, g, b, scheme, tmpCol);
          cellMesh.setColorAt(i, tmpCol);
        }
        cellMesh.count = n;
        cellMesh.instanceMatrix.needsUpdate = true;
        if (cellMesh.instanceColor) cellMesh.instanceColor.needsUpdate = true;
        cellMesh.visible = true;
      } else {
        cellMesh.count = 0;
        cellMesh.visible = false;
      }

      // 2. Update 3D True-RGB Point Cloud
      if (showVoxelsRef.current && st.voxels.length > 0) {
        const vs = st.config.voxel_size_m;
        const n = Math.min(st.voxels.length, MAX_POINT_COUNT);
        pointMat.size = THREE.MathUtils.clamp(vs * 1.45, 0.065, 0.34);
        for (let i = 0; i < n; i++) {
          const [vx, vy, vz, status, dirMask, r, g, b] = st.voxels[i];
          const wx = (vy + 0.5) * vs;
          const wy = (vz + 0.5) * vs;
          const wz = (vx + 0.5) * vs;
          const o = i * 3;
          pointPositions[o] = wx;
          pointPositions[o + 1] = wy;
          pointPositions[o + 2] = wz;
          colorForPoint(status, dirMask, r, g, b, scheme, tmpCol);
          pointColors[o] = tmpCol.r;
          pointColors[o + 1] = tmpCol.g;
          pointColors[o + 2] = tmpCol.b;
        }
        pointGeo.attributes.position.needsUpdate = true;
        pointGeo.attributes.color.needsUpdate = true;
        pointGeo.setDrawRange(0, n);
        pointCloud.visible = true;
      } else {
        pointGeo.setDrawRange(0, 0);
        pointCloud.visible = false;
      }

      // 3. Update Keyframe markers + path line
      if (showKfRef.current && st.keyframes.length > 0) {
        const n = Math.min(st.keyframes.length, MAX_KF_INSTANCES);
        for (let i = 0; i < n; i++) {
          const kf = st.keyframes[i];
          const kx = kf.y;
          const ky = Math.max(0.09, kf.z + 0.14);
          const kz = kf.x;
          dummy.position.set(kx, ky, kz);
          dummy.rotation.set(0, 0, 0);
          const s = kf.verdict === "keep_keyframe" ? 1.0 : 1.18;
          dummy.scale.setScalar(s);
          dummy.updateMatrix();
          kfMesh.setMatrixAt(i, dummy.matrix);
          if (kf.verdict === "keep_keyframe") tmpCol.setHex(0x10b981);
          else if (kf.verdict === "keep_support") tmpCol.setHex(0x38bdf8);
          else if (kf.verdict === "redundant") tmpCol.setHex(0xf59e0b);
          else tmpCol.setHex(0xef4444);
          kfMesh.setColorAt(i, tmpCol);

          trajPositions[i * 3] = kx;
          trajPositions[i * 3 + 1] = 0.07;
          trajPositions[i * 3 + 2] = kz;
        }
        kfMesh.count = n;
        kfMesh.instanceMatrix.needsUpdate = true;
        if (kfMesh.instanceColor) kfMesh.instanceColor.needsUpdate = true;
        kfMesh.visible = true;

        trajPositions[n * 3] = rx;
        trajPositions[n * 3 + 1] = 0.07;
        trajPositions[n * 3 + 2] = rz;
        trajGeo.attributes.position.needsUpdate = true;
        trajGeo.setDrawRange(0, n + 1);
        trajLine.visible = n >= 1;
      } else {
        kfMesh.count = 0;
        kfMesh.visible = false;
        trajLine.visible = false;
      }

      // 4. Update Frontier Blind-Spot Target Rings + Active 3D Guiding Line & Beacon
      const activeIdx =
        st.frontiers.length > 0
          ? Math.min(Math.max(0, selectedFrontierRef.current), st.frontiers.length - 1)
          : -1;
      for (let i = 0; i < MAX_FRONTIER_RINGS; i++) {
        const f = st.frontiers[i];
        const ring = frontierRings[i];
        if (f) {
          ring.position.set(f.y, 0.055, f.x);
          const mat = ring.material as THREE.MeshBasicMaterial;
          if (i === activeIdx) {
            mat.color.setHex(0x06b6d4);
            mat.opacity = 0.96;
          } else {
            mat.color.setHex(0xf59e0b);
            mat.opacity = 0.65;
          }
          ring.visible = true;
        } else {
          ring.visible = false;
        }
      }

      if (activeIdx >= 0) {
        const targetF = st.frontiers[activeIdx];
        guidePositions[0] = rx;
        guidePositions[1] = 0.12;
        guidePositions[2] = rz;
        guidePositions[3] = targetF.y;
        guidePositions[4] = 0.12;
        guidePositions[5] = targetF.x;
        guideGeo.attributes.position.needsUpdate = true;
        guideLine.computeLineDistances();
        guideLine.visible = true;

        beaconGroup.position.set(targetF.y, 0.04, targetF.x);
        beaconGroup.visible = true;
      } else {
        guideLine.visible = false;
        beaconGroup.visible = false;
      }

      // 5. Update Circular Geofence Boundary Ring
      const gfR = st.config.geofence_radius_m ?? st.summary.geofence_radius_m ?? 0;
      if (gfR > 0.1) {
        const gfOx = st.config.geofence_origin_x ?? st.summary.geofence_origin?.[0] ?? 0;
        const gfOy = st.config.geofence_origin_y ?? st.summary.geofence_origin?.[1] ?? 0;
        geofenceRing.position.set(gfOy, 0.032, gfOx);
        geofenceRing.scale.setScalar(gfR);
        geofenceMat.color.setHex(st.summary.outside_geofence ? 0xef4444 : 0x06b6d4);
        geofenceRing.visible = true;
      } else {
        geofenceRing.visible = false;
      }
    };
    sceneSyncRef.current = syncSceneData;
    syncSceneData();
    frameCamera(cameraModeRef.current, true);

    const ro = new ResizeObserver(() => {
      const cw = container.clientWidth;
      const ch = container.clientHeight;
      if (cw > 0 && ch > 0) {
        camera.aspect = cw / ch;
        camera.updateProjectionMatrix();
        renderer.setSize(cw, ch);
      }
    });
    ro.observe(container);

    let raf = 0;
    const clock = new THREE.Clock();
    const travel = new THREE.Vector3();
    const desiredPos = new THREE.Vector3();
    const desiredTarget = new THREE.Vector3();

    const animate = () => {
      raf = requestAnimationFrame(animate);
      const dt = Math.min(clock.getDelta(), 0.1);
      const t = clock.elapsedTime;

      // Pulse frontier target rings & rotate floating beacon
      const pulse = 1.0 + Math.sin(t * 4.2) * 0.18;
      const activeIdx = selectedFrontierRef.current;
      for (let i = 0; i < frontierRings.length; i++) {
        const ring = frontierRings[i];
        if (ring.visible) {
          ring.scale.setScalar(i === activeIdx ? pulse * 1.25 : pulse);
        }
      }
      if (beaconGroup.visible) {
        beaconHead.rotation.y = t * 2.2;
        beaconHead.position.y = 0.78 + Math.sin(t * 3.6) * 0.07;
      }

      // Sync live camera video texture onto 3D frustum billboard at ~18 Hz
      const vc = videoCanvasPropRef.current?.current ?? null;
      if (showFrustumVideoRef.current && vc && vc.width > 0 && vc.height > 0) {
        if (vc !== boundVideoCanvas) {
          frustumVideoTex?.dispose();
          frustumVideoTex = new THREE.CanvasTexture(vc);
          frustumVideoTex.colorSpace = THREE.SRGBColorSpace;
          frustumVideoTex.minFilter = THREE.LinearFilter;
          frustumVideoTex.magFilter = THREE.LinearFilter;
          frustumVideoMat.map = frustumVideoTex;
          frustumVideoMat.needsUpdate = true;
          boundVideoCanvas = vc;
        }
        if (frustumVideoTex && t - lastVideoUploadAt >= 0.055) {
          frustumVideoTex.needsUpdate = true;
          lastVideoUploadAt = t;
        }
        frustumVideoMesh.visible = true;
      } else {
        frustumVideoMesh.visible = false;
      }

      // Smooth programmatic camera tween
      if (camGoal) {
        const a = 1 - Math.exp(-dt * 7.0);
        camera.position.lerp(camGoal.pos, a);
        controls.target.lerp(camGoal.target, a);
        if (
          camera.position.distanceToSquared(camGoal.pos) < 0.01 &&
          controls.target.distanceToSquared(camGoal.target) < 0.01
        ) {
          camera.position.copy(camGoal.pos);
          controls.target.copy(camGoal.target);
          camGoal = null;
        }
      }

      // Smoothly chase robot position & heading in Follow (third-person) mode
      const curSt = stateRef.current;
      travel.copy(robotGroup.position).sub(lastRobotPos);
      if (cameraModeRef.current === "follow" && !camGoal && curSt) {
        if (!userOrbitedInFollow) {
          const yaw = curSt.pose.yaw;
          const range = curSt.config.profile === "outdoor" ? 9.5 : 4.2;
          const fwdX = Math.sin(yaw);
          const fwdZ = Math.cos(yaw);
          desiredPos.set(
            robotGroup.position.x - fwdX * range * 0.92,
            range * 0.68,
            robotGroup.position.z - fwdZ * range * 0.92,
          );
          desiredTarget.set(
            robotGroup.position.x + fwdX * 1.4,
            0.28,
            robotGroup.position.z + fwdZ * 1.4,
          );
          const chaseAlpha = 1 - Math.exp(-dt * 3.6);
          camera.position.lerp(desiredPos, chaseAlpha);
          controls.target.lerp(desiredTarget, chaseAlpha);
        } else if (travel.lengthSq() > 1e-6) {
          camera.position.add(travel);
          controls.target.add(travel);
        }
        lastRobotPos.copy(robotGroup.position);
      } else if (travel.lengthSq() > 1e-6) {
        lastRobotPos.copy(robotGroup.position);
      }

      controls.update();
      renderer.render(scene, camera);
    };
    animate();

    return () => {
      cancelAnimationFrame(raf);
      ro.disconnect();
      controls.removeEventListener("start", onControlStart);
      controls.dispose();
      cellGeo.dispose();
      cellMat.dispose();
      pointGeo.dispose();
      pointMat.dispose();
      dotTex?.dispose();
      kfGeo.dispose();
      kfMat.dispose();
      trajGeo.dispose();
      trajMat.dispose();
      frontierGeo.dispose();
      frontierRings.forEach((r) => (r.material as THREE.Material).dispose());
      guideGeo.dispose();
      guideMat.dispose();
      beaconPoleGeo.dispose();
      beaconPoleMat.dispose();
      beaconHeadGeo.dispose();
      beaconHeadMat.dispose();
      frustumVideoGeo.dispose();
      frustumVideoMat.dispose();
      frustumFrameGeo.dispose();
      frustumFrameMat.dispose();
      frustumVideoTex?.dispose();
      geofenceRing.geometry.dispose();
      geofenceMat.dispose();
      renderer.dispose();
      sceneSyncRef.current = null;
      themeApplyRef.current = null;
      frameCameraRef.current = null;
      focusPointRef.current = null;
    };
  }, []);

  if (webglError) {
    return (
      <div className="mapping-canvas-fallback">
        当前 WebView 环境不支持 WebGL，无法渲染实时 3D 建图视口。
      </div>
    );
  }

  return <div ref={hostRef} className="mapping-canvas-host" />;
};
