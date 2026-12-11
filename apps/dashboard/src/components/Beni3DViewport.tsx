import { t } from "../i18n";
import React, { useEffect, useRef, useState } from "react";
import * as THREE from "three";
import { OrbitControls } from "three/examples/jsm/controls/OrbitControls.js";
import { apiRequest, type DashboardSnapshot } from "../api";
import { useMobilePrefs, useViewportProfile } from "../platformBridge";
import { BENI_DIM, BENI_THEMES, createBeniRig, type BeniRig } from "../three/beniModel";
import { Icon, Segmented, type ColorMode } from "./ui";

type CameraMode = "follow" | "overview" | "topdown";

interface Beni3DViewportProps {
  snap: DashboardSnapshot;
  colorMode: ColorMode;
  height?: number;
  /** Stretch to the parent's height instead of the fixed `height` (parent must have a definite height). */
  fill?: boolean;
  /** Docked mini-tile mode: canvas only (orbit + part tap), no info pill / offline bar / toolbar. */
  compact?: boolean;
  /** Compact mode: renders a top-right expand button that promotes the twin to the main stage. */
  onExpand?: () => void;
  onPartTap?: (part: string) => void;
  onOpenSettings?: () => void;
}

interface StudioSceneHandles {
  scene: THREE.Scene;
  hemi: THREE.HemisphereLight;
  key: THREE.DirectionalLight;
  rim: THREE.DirectionalLight;
  shadowMat: THREE.ShadowMaterial;
  trailLineMat: THREE.LineBasicMaterial;
  trailRibbonMat: THREE.MeshBasicMaterial;
  originMat: THREE.MeshBasicMaterial;
  haloMat: THREE.MeshBasicMaterial;
  trailTailColor: THREE.Color;
  trailHeadColor: THREE.Color;
  grid: THREE.GridHelper | null;
}

const MAX_TRAIL_VERTS = 2048;
const WORLD_CLAMP_CM = 10_000; // ±100 m sanity guard against invalid spikes
const GRID_SIZE_CM = 2400; // 24 m × 24 m studio grid
const GRID_DIVISIONS = 48; // 0.5 m per square
const GRID_CELL_CM = GRID_SIZE_CM / GRID_DIVISIONS; // 50 cm

function applyStudioTheme(h: StudioSceneHandles, mode: ColorMode) {
  const prevGridPos = h.grid ? h.grid.position.clone() : new THREE.Vector3(0, 0.02, 0);
  if (h.grid) {
    h.scene.remove(h.grid);
    h.grid.geometry.dispose();
    const m = h.grid.material;
    if (Array.isArray(m)) m.forEach((mm) => mm.dispose());
    else m.dispose();
  }

  if (mode === "light") {
    // Daytime: warm ceramic studio — sunlit stone floor, soft terracotta rim
    h.scene.fog = new THREE.Fog(0xf1ede6, 220, 720);
    h.hemi.color.setHex(0xfffaf3);
    h.hemi.groundColor.setHex(0xd8d1c4);
    h.hemi.intensity = 1.4;
    h.key.color.setHex(0xfff8ee);
    h.key.intensity = 1.75;
    h.rim.color.setHex(0xf0b59c);
    h.rim.intensity = 0.5;
    h.shadowMat.color.setHex(0x1c1917);
    h.shadowMat.opacity = 0.15;
    h.trailLineMat.color.setHex(0xcf5c36);
    h.trailRibbonMat.opacity = 0.72;
    h.trailTailColor.setHex(0xd6a68d);
    h.trailHeadColor.setHex(0xd94e28);
    h.originMat.color.setHex(0x2d7a64);
    h.haloMat.color.setHex(0xd94e28);
    const grid = new THREE.GridHelper(GRID_SIZE_CM, GRID_DIVISIONS, 0xc3b9a8, 0xdfd8cc);
    grid.position.copy(prevGridPos);
    h.scene.add(grid);
    h.grid = grid;
  } else {
    // Nighttime: warm obsidian studio — brighter fill so the ceramic shell stays legible, luminous coral rim
    h.scene.fog = new THREE.Fog(0x121317, 220, 720);
    h.hemi.color.setHex(0xf3ede4);
    h.hemi.groundColor.setHex(0x22232a);
    h.hemi.intensity = 1.15;
    h.key.color.setHex(0xfff4e8);
    h.key.intensity = 1.9;
    h.rim.color.setHex(0xe86b45);
    h.rim.intensity = 0.62;
    h.shadowMat.color.setHex(0x000000);
    h.shadowMat.opacity = 0.44;
    h.trailLineMat.color.setHex(0xf47a52);
    h.trailRibbonMat.opacity = 0.8;
    h.trailTailColor.setHex(0x4b5568);
    h.trailHeadColor.setHex(0xf47a52);
    h.originMat.color.setHex(0x34d399);
    h.haloMat.color.setHex(0xf47a52);
    const grid = new THREE.GridHelper(GRID_SIZE_CM, GRID_DIVISIONS, 0x454756, 0x262832);
    grid.position.copy(prevGridPos);
    h.scene.add(grid);
    h.grid = grid;
  }
}

export const Beni3DViewport: React.FC<Beni3DViewportProps> = ({
  snap,
  colorMode,
  height = 420,
  fill = false,
  compact = false,
  onExpand,
  onPartTap,
  onOpenSettings,
}) => {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const snapRef = useRef<DashboardSnapshot>(snap);
  const rigRef = useRef<BeniRig | null>(null);
  const controlsRef = useRef<OrbitControls | null>(null);
  const cameraRef = useRef<THREE.PerspectiveCamera | null>(null);
  const studioRef = useRef<StudioSceneHandles | null>(null);

  const [mobilePrefs] = useMobilePrefs();
  const viewport = useViewportProfile();
  const powerSave = mobilePrefs.mobile3dPowerSaver && (viewport.isTouch || viewport.width <= 900);

  const [coat, setCoat] = useState<"white" | "black">("white");
  const [gloss, setGloss] = useState(false);
  const [worldPose, setWorldPose] = useState(true);
  const [cameraMode, setCameraMode] = useState<CameraMode>("follow");
  const [webglUnavailable, setWebglUnavailable] = useState(false);
  const worldPoseRef = useRef(true);
  const cameraModeRef = useRef<CameraMode>("follow");
  const cameraGoalRef = useRef<{ pos: THREE.Vector3; target: THREE.Vector3 } | null>(null);
  const earImpulseRef = useRef(0);

  snapRef.current = snap;
  worldPoseRef.current = worldPose;
  cameraModeRef.current = cameraMode;

  useEffect(() => {
    rigRef.current?.setColors(BENI_THEMES[coat]);
  }, [coat]);

  useEffect(() => {
    rigRef.current?.setFinish(gloss);
  }, [gloss]);

  useEffect(() => {
    if (studioRef.current) applyStudioTheme(studioRef.current, colorMode);
  }, [colorMode]);

  const computeTrailBounds = () => {
    const odom = snapRef.current.odometry;
    const at = rigRef.current?.root.position;
    let minX = 0;
    let maxX = 0;
    let minZ = 0;
    let maxZ = 0;
    const include = (x: number, z: number) => {
      if (!Number.isFinite(x) || !Number.isFinite(z)) return;
      if (x < minX) minX = x;
      if (x > maxX) maxX = x;
      if (z < minZ) minZ = z;
      if (z > maxZ) maxZ = z;
    };
    if (at) include(at.x, at.z);
    if (odom) {
      include(
        THREE.MathUtils.clamp(odom.y * 100, -WORLD_CLAMP_CM, WORLD_CLAMP_CM),
        THREE.MathUtils.clamp(odom.x * 100, -WORLD_CLAMP_CM, WORLD_CLAMP_CM),
      );
      for (const p of odom.trail ?? []) {
        include(
          THREE.MathUtils.clamp(p.y * 100, -WORLD_CLAMP_CM, WORLD_CLAMP_CM),
          THREE.MathUtils.clamp(p.x * 100, -WORLD_CLAMP_CM, WORLD_CLAMP_CM),
        );
      }
    }
    return {
      cx: 0.5 * (minX + maxX),
      cz: 0.5 * (minZ + maxZ),
      spanX: maxX - minX,
      spanZ: maxZ - minZ,
    };
  };

  const frameCamera = (mode: CameraMode, instant = false) => {
    const camera = cameraRef.current;
    const controls = controlsRef.current;
    if (!camera || !controls) return;
    const c = hostRef.current;
    const aspect = c && c.clientHeight ? c.clientWidth / c.clientHeight : 1.5;

    let pos: THREE.Vector3;
    let target: THREE.Vector3;

    if (mode === "follow" || compact) {
      const distScale =
        (aspect < 1.35 ? Math.min(1.45, 1.35 / Math.max(0.75, aspect)) : 1.0) *
        (compact ? 1.16 : fill ? 1.12 : 1);
      const at = rigRef.current?.root.position ?? new THREE.Vector3();
      pos = new THREE.Vector3(at.x + 20 * distScale, 16.5 * distScale, at.z + 35 * distScale);
      target = new THREE.Vector3(at.x, 8.6, at.z);
    } else {
      const { cx, cz, spanX, spanZ } = computeTrailBounds();
      const vFov = THREE.MathUtils.degToRad(camera.fov);
      const hFov = 2 * Math.atan(Math.tan(vFov * 0.5) * Math.max(0.6, aspect));
      const pad = 1.42;
      const effSpanX = Math.max(spanX + 45, 130);
      const effSpanZ = Math.max(spanZ + 45, 130);
      const fitV = (effSpanZ * 0.5 * pad) / Math.tan(vFov * 0.5);
      const fitH = (effSpanX * 0.5 * pad) / Math.tan(hFov * 0.5);
      const dist = THREE.MathUtils.clamp(Math.max(fitV, fitH), 140, 1700);

      if (mode === "topdown") {
        // Slight -Z offset avoids OrbitControls polar singularity while keeping +X forward pointing up on screen
        pos = new THREE.Vector3(cx, dist, cz - dist * 0.035);
        target = new THREE.Vector3(cx, 0, cz);
      } else {
        // Angled 3/4 bird's-eye overview showing the full trajectory + 3D robot posture
        pos = new THREE.Vector3(cx + dist * 0.42, dist * 0.72, cz - dist * 0.58);
        target = new THREE.Vector3(cx, 6, cz);
      }
    }

    if (instant) {
      cameraGoalRef.current = null;
      camera.position.copy(pos);
      controls.target.copy(target);
      controls.update();
    } else {
      cameraGoalRef.current = { pos, target };
    }
  };

  const handleSelectCameraMode = (next: CameraMode) => {
    setCameraMode(next);
    cameraModeRef.current = next;
    if (next !== "follow" && !worldPoseRef.current) {
      setWorldPose(true);
      worldPoseRef.current = true;
    }
    frameCamera(next, false);
  };

  useEffect(() => {
    const container = hostRef.current;
    if (!container) return;

    const scene = new THREE.Scene();
    scene.background = null;

    const w = container.clientWidth || 640;
    const h = container.clientHeight || height;
    const aspect = w / h;
    // The docked mini tile is roughly square and the hero stage is short: pull back so ears and wheels never clip
    const distScale =
      (aspect < 1.35 ? Math.min(1.45, 1.35 / Math.max(0.75, aspect)) : 1.0) * (compact ? 1.16 : fill ? 1.12 : 1);
    const camera = new THREE.PerspectiveCamera(34, aspect, 0.5, 6000);
    camera.position.set(20 * distScale, 16.5 * distScale, 35 * distScale);
    cameraRef.current = camera;

    const enableShadows = !(powerSave && compact);
    let renderer: THREE.WebGLRenderer;
    try {
      renderer = new THREE.WebGLRenderer({
        antialias: !(powerSave && compact),
        alpha: true,
        powerPreference: powerSave ? "low-power" : "default",
      });
      setWebglUnavailable(false);
    } catch {
      setWebglUnavailable(true);
      return;
    }
    renderer.setClearColor(0x000000, 0);
    renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, powerSave ? 1.5 : 2));
    renderer.setSize(w, h);
    renderer.shadowMap.enabled = enableShadows;
    renderer.shadowMap.type = THREE.PCFSoftShadowMap;
    renderer.toneMapping = THREE.ACESFilmicToneMapping;
    renderer.toneMappingExposure = 1.08;
    renderer.domElement.style.touchAction = "none";
    container.innerHTML = "";
    container.appendChild(renderer.domElement);

    const controls = new OrbitControls(camera, renderer.domElement);
    controls.enableDamping = true;
    controls.dampingFactor = 0.08;
    controls.target.set(0, 8.6, 0);
    controls.minDistance = 18;
    controls.maxDistance = compact ? 96 : 2000;
    controls.maxPolarAngle = Math.PI * 0.49;
    // The docked mini tile only orbits — wheel zoom / pan would hijack page scroll on a 220px square
    controls.enableZoom = !compact;
    controls.enablePan = !compact;
    controls.update();
    controlsRef.current = controls;

    // Cancel any programmatic camera tween the instant the user takes manual control
    const onControlStart = () => {
      cameraGoalRef.current = null;
    };
    controls.addEventListener("start", onControlStart);

    const hemi = new THREE.HemisphereLight(0xffffff, 0xd4d4ce, 1.35);
    scene.add(hemi);

    const key = new THREE.DirectionalLight(0xfffdf8, 1.75);
    key.position.set(22, 36, 26);
    key.castShadow = enableShadows;
    key.shadow.mapSize.set(powerSave ? 512 : 1024, powerSave ? 512 : 1024);
    key.shadow.camera.near = 5;
    key.shadow.camera.far = 90;
    const sc = 24;
    key.shadow.camera.left = -sc;
    key.shadow.camera.right = sc;
    key.shadow.camera.top = sc;
    key.shadow.camera.bottom = -sc;
    scene.add(key);
    scene.add(key.target);
    const keyOffset = key.position.clone();

    const rim = new THREE.DirectionalLight(0x93c5fd, 0.55);
    rim.position.set(-24, 18, -22);
    scene.add(rim);

    const shadowMat = new THREE.ShadowMaterial({ color: 0x161920, opacity: 0.14 });
    const floor = new THREE.Mesh(new THREE.CircleGeometry(52, 64), shadowMat);
    floor.rotation.x = -Math.PI / 2;
    floor.receiveShadow = true;
    scene.add(floor);

    // ---- Ground trajectory ribbon (visible at any zoom level, unlike 1px WebGL lines) ----
    const ribbonPosBuf = new Float32Array(MAX_TRAIL_VERTS * 2 * 3);
    const ribbonColBuf = new Float32Array(MAX_TRAIL_VERTS * 2 * 3);
    const ribbonIdxBuf = new Uint32Array((MAX_TRAIL_VERTS - 1) * 6);
    for (let i = 0; i < MAX_TRAIL_VERTS - 1; i++) {
      const v = i * 2;
      const o = i * 6;
      ribbonIdxBuf[o] = v;
      ribbonIdxBuf[o + 1] = v + 1;
      ribbonIdxBuf[o + 2] = v + 2;
      ribbonIdxBuf[o + 3] = v + 1;
      ribbonIdxBuf[o + 4] = v + 3;
      ribbonIdxBuf[o + 5] = v + 2;
    }
    const ribbonGeo = new THREE.BufferGeometry();
    ribbonGeo.setAttribute("position", new THREE.BufferAttribute(ribbonPosBuf, 3));
    ribbonGeo.setAttribute("color", new THREE.BufferAttribute(ribbonColBuf, 3));
    ribbonGeo.setIndex(new THREE.BufferAttribute(ribbonIdxBuf, 1));
    ribbonGeo.setDrawRange(0, 0);
    const trailRibbonMat = new THREE.MeshBasicMaterial({
      vertexColors: true,
      transparent: true,
      opacity: 0.78,
      side: THREE.DoubleSide,
      depthWrite: false,
    });
    const trailRibbon = new THREE.Mesh(ribbonGeo, trailRibbonMat);
    trailRibbon.frustumCulled = false;
    trailRibbon.visible = false;
    scene.add(trailRibbon);

    // Crisp center polyline atop the ribbon
    const trailBuf = new Float32Array(MAX_TRAIL_VERTS * 3);
    const trailGeo = new THREE.BufferGeometry();
    trailGeo.setAttribute("position", new THREE.BufferAttribute(trailBuf, 3));
    trailGeo.setDrawRange(0, 0);
    const trailLineMat = new THREE.LineBasicMaterial({ color: 0xdf482b, transparent: true, opacity: 0.95 });
    const trailLine = new THREE.Line(trailGeo, trailLineMat);
    trailLine.frustumCulled = false;
    trailLine.visible = false;
    scene.add(trailLine);

    // Origin anchor marker at (0, 0) with +X (Three.js +Z) forward tick
    const originGroup = new THREE.Group();
    originGroup.position.set(0, 0.32, 0);
    const originMat = new THREE.MeshBasicMaterial({
      color: 0x34d399,
      transparent: true,
      opacity: 0.85,
      side: THREE.DoubleSide,
      depthWrite: false,
    });
    const originRingGeo = new THREE.RingGeometry(4.2, 6.2, 32);
    originRingGeo.rotateX(-Math.PI / 2);
    originGroup.add(new THREE.Mesh(originRingGeo, originMat));
    const originDotGeo = new THREE.CircleGeometry(1.8, 20);
    originDotGeo.rotateX(-Math.PI / 2);
    originGroup.add(new THREE.Mesh(originDotGeo, originMat));
    const originArrowGeo = new THREE.BufferGeometry();
    originArrowGeo.setAttribute(
      "position",
      new THREE.BufferAttribute(new Float32Array([0, 0.05, 11.5, -2.6, 0.05, 7.0, 2.6, 0.05, 7.0]), 3),
    );
    originGroup.add(new THREE.Mesh(originArrowGeo, originMat));
    originGroup.visible = false;
    scene.add(originGroup);

    // Live robot ground halo + heading chevron (stays legible even when zoomed out to 15 m overview)
    const haloGroup = new THREE.Group();
    haloGroup.position.set(0, 0.36, 0);
    const haloMat = new THREE.MeshBasicMaterial({
      color: 0xf47a52,
      transparent: true,
      opacity: 0.88,
      side: THREE.DoubleSide,
      depthWrite: false,
    });
    const haloRingGeo = new THREE.RingGeometry(11.0, 12.8, 36);
    haloRingGeo.rotateX(-Math.PI / 2);
    haloGroup.add(new THREE.Mesh(haloRingGeo, haloMat));
    const haloArrowGeo = new THREE.BufferGeometry();
    haloArrowGeo.setAttribute(
      "position",
      new THREE.BufferAttribute(new Float32Array([0, 0.06, 18.5, -3.8, 0.06, 12.6, 3.8, 0.06, 12.6]), 3),
    );
    haloGroup.add(new THREE.Mesh(haloArrowGeo, haloMat));
    haloGroup.visible = false;
    scene.add(haloGroup);

    const handles: StudioSceneHandles = {
      scene,
      hemi,
      key,
      rim,
      shadowMat,
      trailLineMat,
      trailRibbonMat,
      originMat,
      haloMat,
      trailTailColor: new THREE.Color(0x4b5568),
      trailHeadColor: new THREE.Color(0xf47a52),
      grid: null,
    };
    applyStudioTheme(handles, colorMode);
    studioRef.current = handles;

    const rig = createBeniRig();
    rig.setColors(BENI_THEMES[coat]);
    rig.setFinish(gloss);
    scene.add(rig.root);
    rigRef.current = rig;

    const raycaster = new THREE.Raycaster();
    const pointer = new THREE.Vector2();
    let downX = 0;
    let downY = 0;
    const onPointerDown = (e: PointerEvent) => {
      downX = e.clientX;
      downY = e.clientY;
    };
    const onPointerUp = (e: PointerEvent) => {
      if (!snapRef.current.body_state.link?.connected) return;
      const tapSlop = e.pointerType === "touch" ? 12 : 6;
      if (Math.hypot(e.clientX - downX, e.clientY - downY) > tapSlop) return;
      const rect = renderer.domElement.getBoundingClientRect();
      pointer.x = ((e.clientX - rect.left) / rect.width) * 2 - 1;
      pointer.y = -((e.clientY - rect.top) / rect.height) * 2 + 1;
      raycaster.setFromCamera(pointer, camera);
      const hits = raycaster.intersectObject(rig.root, true);
      const part = hits[0]?.object?.userData?.part as string | undefined;
      if (part) {
        earImpulseRef.current = 1.0;
        onPartTap?.(part);
      }
    };
    renderer.domElement.addEventListener("pointerdown", onPointerDown);
    renderer.domElement.addEventListener("pointerup", onPointerUp);

    const ro = new ResizeObserver(() => {
      const nw = container.clientWidth || 640;
      const nh = container.clientHeight || height;
      camera.aspect = nw / nh;
      camera.updateProjectionMatrix();
      renderer.setSize(nw, nh);
    });
    ro.observe(container);

    let curH: number = BENI_DIM.STAND_H;
    let curPitch = 0;
    let curRoll = 0;
    let curSwing = 0;
    let curYaw = 0;
    let curWheelL = 0;
    let curWheelR = 0;
    let curL1 = 0.15;
    let curL2 = 0.65;
    let curR1 = 0.15;
    let curR2 = 0.65;
    let legEncInit = false;
    let lastTime = performance.now();
    let lastRenderMs = 0;
    let rafId = 0;
    let disposed = false;
    // Chase rig: camera, orbit pivot, key light and shadow catcher travel with Beni in Follow mode
    const lastRoot = new THREE.Vector3();
    const travel = new THREE.Vector3();
    const tmpColor = new THREE.Color();
    const pathX = new Float32Array(MAX_TRAIL_VERTS);
    const pathZ = new Float32Array(MAX_TRAIL_VERTS);
    const minFrameMs = powerSave && compact ? 32 : 0;

    const OFF_LEDS = new Array<number>(14).fill(0);
    const animate = (now: number) => {
      if (disposed) return;
      if (document.hidden) {
        rafId = 0;
        return;
      }
      rafId = requestAnimationFrame(animate);
      if (minFrameMs > 0 && now - lastRenderMs < minFrameMs) return;
      lastRenderMs = now;
      const dt = Math.max(0.001, Math.min(0.05, (now - lastTime) / 1000));
      lastTime = now;
      const t = now / 1000;
      const s = snapRef.current;
      const isConnected = Boolean(s.body_state.link?.connected);

      let targetH: number = BENI_DIM.BELLY_H;
      let targetPitch = 0.04;
      let targetRoll = 0;
      let targetSwing = 0.82;
      let targetYaw = 0;
      let useDirectLegEncoders = false;
      let targetL1 = curL1;
      let targetL2 = curL2;
      let targetR1 = curR1;
      let targetR2 = curR2;

      if (!isConnected) {
        // Offline resting state: completely still, powered-off eyes, no fake animations
        rig.setLeds(OFF_LEDS);
        rig.setEyes(0);
        earImpulseRef.current = 0;
        legEncInit = false;
      } else {
        if (s.led.pixels && s.led.pixels.length === 14) {
          const anyLit = s.led.pixels.some((p) => p !== 0);
          rig.setLeds(anyLit ? s.led.pixels : OFF_LEDS);
        }

        const rstat = s.topics["device/status/robot/status"]?.data ?? {};
        const sched = s.topics["device/status/scheduler/status"]?.data ?? {};
        const batch = s.topics["device/data/robot/sdk_sensor_batch"]?.data ?? {};
        const jointsArr = batch.joints as
          | Array<{ position?: number[]; velocity?: number[]; online_mask?: number }>
          | undefined;
        // Batches are sorted ascending by sample_ts_ns; take the newest sample.
        const joints = jointsArr && jointsArr.length > 0 ? jointsArr[jointsArr.length - 1] : undefined;
        const onlineMask = Number(joints?.online_mask ?? 0x7f);
        const hasLegEncoders = Boolean(
          joints?.position && joints.position.length >= 6 && (onlineMask & 0x3f) === 0x3f,
        );
        const hasGimy = Boolean(
          joints?.position && joints.position.length >= 7 && (onlineMask & 0x40) !== 0,
        );

        const isLocked = Number(sched.is_locked ?? s.joystick.islock ?? 0) === 1;
        if (hasLegEncoders && joints?.position) {
          useDirectLegEncoders = true;
          targetL1 = joints.position[0];
          targetL2 = joints.position[1];
          targetR1 = joints.position[3];
          targetR2 = joints.position[4];
          if (!legEncInit) {
            curL1 = targetL1;
            curL2 = targetL2;
            curR1 = targetR1;
            curR2 = targetR2;
            legEncInit = true;
          }
          const yL = -BENI_DIM.L1 * Math.sin(targetL1) - BENI_DIM.L2 * Math.cos(targetL1 + targetL2);
          const yR = -BENI_DIM.L1 * Math.sin(targetR1) - BENI_DIM.L2 * Math.cos(targetR1 + targetR2);
          targetH = THREE.MathUtils.clamp(BENI_DIM.AXLE_H - 0.5 * (yL + yR), BENI_DIM.BELLY_H, 14.0);
          targetPitch = isLocked ? 0.04 : THREE.MathUtils.degToRad(Number(rstat.pitch_angle ?? 0) / 10);
          targetRoll = isLocked ? 0 : THREE.MathUtils.degToRad(Number(rstat.roll_angle ?? 0) / 10);
          targetSwing = 0;
        } else if (isLocked) {
          targetH = BENI_DIM.BELLY_H;
          targetSwing = 0.82;
          targetPitch = 0.04;
          targetRoll = 0;
        } else {
          const rawH = Number(rstat.height ?? 180) / 10;
          targetH = THREE.MathUtils.clamp(rawH * 0.61, 7.2, 13.0);
          targetPitch = THREE.MathUtils.degToRad(Number(rstat.pitch_angle ?? 0) / 10);
          targetRoll = THREE.MathUtils.degToRad(Number(rstat.roll_angle ?? 0) / 10);
          targetSwing = 0;
        }

        // Prefer GIMY (relative head yaw encoder) over robot/status.gimbal_angle (world AHRS yaw)
        // so rotating rig.root by odom.yaw does not double-count body rotation.
        targetYaw =
          hasGimy && joints?.position
            ? joints.position[6]
            : THREE.MathUtils.degToRad(Number(rstat.gimbal_angle ?? 0) / 10);

        const velCms = Number(rstat.velocity ?? 0);
        if (hasLegEncoders && joints?.position) {
          // Open-Beni URDF wheel axis is -Y (right), whereas Three.js wheel axis is +X (left).
          curWheelL = -joints.position[2];
          curWheelR = -joints.position[5];
        } else {
          const omega = velCms / BENI_DIM.WHEEL_R;
          curWheelL += omega * dt;
          curWheelR += omega * dt;
        }
      }

      const alpha = 1 - Math.exp(-dt * 9);
      curH = THREE.MathUtils.lerp(curH, targetH, alpha);
      curPitch = THREE.MathUtils.lerp(curPitch, targetPitch, alpha);
      curRoll = THREE.MathUtils.lerp(curRoll, targetRoll, alpha);
      curSwing = THREE.MathUtils.lerp(curSwing, targetSwing, alpha);
      curYaw = THREE.MathUtils.lerp(curYaw, targetYaw, alpha);

      if (useDirectLegEncoders && rig.legs.length >= 2) {
        const legAlpha = 1 - Math.exp(-dt * 18);
        curL1 = THREE.MathUtils.lerp(curL1, targetL1, legAlpha);
        curL2 = THREE.MathUtils.lerp(curL2, targetL2, legAlpha);
        curR1 = THREE.MathUtils.lerp(curR1, targetR1, legAlpha);
        curR2 = THREE.MathUtils.lerp(curR2, targetR2, legAlpha);
        rig.base.position.y = curH;
        rig.base.rotation.set(curPitch, 0, curRoll);
        rig.legs[0].hip.rotation.x = -curL1;
        rig.legs[0].knee.rotation.x = -curL2;
        rig.legs[1].hip.rotation.x = -curR1;
        rig.legs[1].knee.rotation.x = -curR2;
      } else {
        rig.stance({ h: curH, pitch: curPitch, roll: curRoll, swing: curSwing });
      }
      rig.headYaw.rotation.y = curYaw;
      rig.headTilt.rotation.x = -curPitch * 0.45;
      rig.spin(curWheelL, curWheelR);

      // Camera distance drives adaptive ribbon width, marker legibility, and far fog
      const camDist = camera.position.distanceTo(controls.target);

      const odom = s.odometry;
      const showWorld = isConnected && Boolean(odom) && worldPoseRef.current && !compact;
      if (showWorld && odom) {
        const tx = THREE.MathUtils.clamp(odom.y * 100, -WORLD_CLAMP_CM, WORLD_CLAMP_CM);
        const tz = THREE.MathUtils.clamp(odom.x * 100, -WORLD_CLAMP_CM, WORLD_CLAMP_CM);
        rig.root.position.lerp(new THREE.Vector3(tx, 0, tz), alpha);
        rig.root.rotation.y = odom.yaw;

        // Collect trail vertices + append live robot position so ribbon connects seamlessly to Beni
        const pts = odom.trail ?? [];
        const maxStored = MAX_TRAIL_VERTS - 1;
        const startIdx = pts.length > maxStored ? pts.length - maxStored : 0;
        let count = 0;
        for (let i = startIdx; i < pts.length; i++) {
          const px = THREE.MathUtils.clamp(pts[i].y * 100, -WORLD_CLAMP_CM, WORLD_CLAMP_CM);
          const pz = THREE.MathUtils.clamp(pts[i].x * 100, -WORLD_CLAMP_CM, WORLD_CLAMP_CM);
          if (count > 0) {
            const dx = px - pathX[count - 1];
            const dz = pz - pathZ[count - 1];
            if (dx * dx + dz * dz < 0.25) continue; // skip sub-5mm duplicates
          }
          pathX[count] = px;
          pathZ[count] = pz;
          count++;
        }
        // Append live interpolated root position as newest tip
        const rx = rig.root.position.x;
        const rz = rig.root.position.z;
        if (count === 0 || (rx - pathX[count - 1]) ** 2 + (rz - pathZ[count - 1]) ** 2 > 0.16) {
          pathX[count] = rx;
          pathZ[count] = rz;
          count++;
        }

        if (count >= 2) {
          const halfW = THREE.MathUtils.clamp(camDist * 0.011, 1.3, 5.5);
          const tailCol = handles.trailTailColor;
          const headCol = handles.trailHeadColor;

          for (let i = 0; i < count; i++) {
            const px = pathX[i];
            const pz = pathZ[i];
            trailBuf[i * 3] = px;
            trailBuf[i * 3 + 1] = 0.48;
            trailBuf[i * 3 + 2] = pz;

            // Smoothed path tangent -> perpendicular normal on XZ plane
            const i0 = Math.max(0, i - 1);
            const i1 = Math.min(count - 1, i + 1);
            let txDir = pathX[i1] - pathX[i0];
            let tzDir = pathZ[i1] - pathZ[i0];
            const len = Math.hypot(txDir, tzDir) || 1;
            txDir /= len;
            tzDir /= len;
            const nx = -tzDir * halfW;
            const nz = txDir * halfW;

            const vOff = i * 6;
            ribbonPosBuf[vOff] = px - nx;
            ribbonPosBuf[vOff + 1] = 0.42;
            ribbonPosBuf[vOff + 2] = pz - nz;
            ribbonPosBuf[vOff + 3] = px + nx;
            ribbonPosBuf[vOff + 4] = 0.42;
            ribbonPosBuf[vOff + 5] = pz + nz;

            const frac = count > 1 ? i / (count - 1) : 1;
            tmpColor.copy(tailCol).lerp(headCol, Math.pow(frac, 0.75));
            ribbonColBuf[vOff] = tmpColor.r;
            ribbonColBuf[vOff + 1] = tmpColor.g;
            ribbonColBuf[vOff + 2] = tmpColor.b;
            ribbonColBuf[vOff + 3] = tmpColor.r;
            ribbonColBuf[vOff + 4] = tmpColor.g;
            ribbonColBuf[vOff + 5] = tmpColor.b;
          }

          trailGeo.attributes.position.needsUpdate = true;
          trailGeo.setDrawRange(0, count);
          trailLine.visible = true;

          ribbonGeo.attributes.position.needsUpdate = true;
          ribbonGeo.attributes.color.needsUpdate = true;
          ribbonGeo.setDrawRange(0, (count - 1) * 6);
          trailRibbon.visible = true;
        } else {
          trailLine.visible = false;
          trailRibbon.visible = false;
        }

        // Origin & robot footprint markers scale gracefully when zoomed far out
        const markerScale = THREE.MathUtils.clamp(camDist / 150, 1.0, 4.2);
        originGroup.visible = true;
        originGroup.scale.setScalar(markerScale);

        haloGroup.visible = camDist > 75 || cameraModeRef.current !== "follow";
        haloGroup.position.set(rx, 0.36, rz);
        haloGroup.rotation.y = odom.yaw;
        haloGroup.scale.setScalar(markerScale);
      } else {
        rig.root.position.lerp(new THREE.Vector3(0, 0, 0), alpha);
        rig.root.rotation.y = 0;
        trailLine.visible = false;
        trailRibbon.visible = false;
        originGroup.visible = false;
        haloGroup.visible = false;
      }

      if (isConnected) {
        earImpulseRef.current = Math.max(0, earImpulseRef.current - dt * 2.4);
        const speakWobble = s.audio.speaking ? Math.sin(t * 14) * (0.14 + s.audio.last_rms * 0.4) : 0;
        const tapWobble = Math.sin(t * 22) * earImpulseRef.current * 0.25;
        const pauseDroop = s.body_state.mode === "PAUSED" ? -0.45 : 0;
        rig.ears[0].rotation.x = rig.EAR_REST + pauseDroop + speakWobble + tapWobble;
        rig.ears[1].rotation.x = rig.EAR_REST + pauseDroop - speakWobble - tapWobble;

        const blinkCycle = t % 4.6;
        const eyeLevel = s.body_state.mode === "PAUSED" ? 0.55 : blinkCycle > 4.48 ? 0.1 : 1.0;
        rig.setEyes(eyeLevel);
      } else {
        rig.ears[0].rotation.x = rig.EAR_REST;
        rig.ears[1].rotation.x = rig.EAR_REST;
      }

      // Smooth programmatic camera transition (when user switches Follow / Overview / Top-Down)
      const goal = cameraGoalRef.current;
      if (goal) {
        const camAlpha = 1 - Math.exp(-dt * 7.5);
        camera.position.lerp(goal.pos, camAlpha);
        controls.target.lerp(goal.target, camAlpha);
        if (
          camera.position.distanceToSquared(goal.pos) < 0.25 &&
          controls.target.distanceToSquared(goal.target) < 0.25
        ) {
          camera.position.copy(goal.pos);
          controls.target.copy(goal.target);
          cameraGoalRef.current = null;
        }
      }

      travel.copy(rig.root.position).sub(lastRoot);
      if (travel.lengthSq() > 0) {
        // Only chase camera in Follow mode (and when not mid-transition)
        if (cameraModeRef.current === "follow" && !cameraGoalRef.current) {
          camera.position.add(travel);
          controls.target.add(travel);
        }
        lastRoot.copy(rig.root.position);
        floor.position.set(lastRoot.x, 0, lastRoot.z);
        key.position.copy(lastRoot).add(keyOffset);
        key.target.position.copy(lastRoot);
        key.target.updateMatrixWorld();
      }

      // Snap floor grid in 0.5 m increments around camera target so it never runs out in large rooms
      if (handles.grid) {
        const gx = Math.round(controls.target.x / GRID_CELL_CM) * GRID_CELL_CM;
        const gz = Math.round(controls.target.z / GRID_CELL_CM) * GRID_CELL_CM;
        handles.grid.position.set(gx, 0.02, gz);
      }

      // Adapt fog distance to zoom level so full room-scale trajectories remain crisp
      if (scene.fog instanceof THREE.Fog) {
        scene.fog.near = Math.max(180, camDist * 2.4);
        scene.fog.far = Math.max(600, camDist * 5.8);
      }

      rig.update(camera);
      controls.update();
      renderer.render(scene, camera);
    };

    const onVisibility = () => {
      if (!document.hidden && !disposed && rafId === 0) {
        lastTime = performance.now();
        rafId = requestAnimationFrame(animate);
      }
    };
    document.addEventListener("visibilitychange", onVisibility);
    rafId = requestAnimationFrame(animate);

    return () => {
      disposed = true;
      cancelAnimationFrame(rafId);
      document.removeEventListener("visibilitychange", onVisibility);
      ro.disconnect();
      controls.removeEventListener("start", onControlStart);
      renderer.domElement.removeEventListener("pointerdown", onPointerDown);
      renderer.domElement.removeEventListener("pointerup", onPointerUp);
      controls.dispose();
      trailGeo.dispose();
      trailLineMat.dispose();
      ribbonGeo.dispose();
      trailRibbonMat.dispose();
      originRingGeo.dispose();
      originDotGeo.dispose();
      originArrowGeo.dispose();
      originMat.dispose();
      haloRingGeo.dispose();
      haloArrowGeo.dispose();
      haloMat.dispose();
      shadowMat.dispose();
      if (handles.grid) {
        handles.grid.geometry.dispose();
        const m = handles.grid.material;
        if (Array.isArray(m)) m.forEach((mm) => mm.dispose());
        else m.dispose();
      }
      rig.dispose();
      renderer.dispose();
      rigRef.current = null;
      studioRef.current = null;
    };
  }, [height, compact, powerSave]);

  const resetCamera = () => {
    frameCamera(cameraModeRef.current, false);
  };

  const connected = Boolean(snap.body_state.link?.connected);
  const sched = snap.topics["device/status/scheduler/status"]?.data ?? {};
  const isLocked = Number(sched.is_locked ?? snap.joystick.islock ?? 1) === 1;
  const odom = snap.odometry;
  const odomNote = odom?.slip_detected ? t("打滑", "Slipping") : odom?.stationary ? t("静止校准", "Stationary calibration") : odom ? t("追踪中", "Tracking") : null;

  const stageTitle = connected
    ? t("拖拽旋转 · 右键平移 · 滚轮缩放（最远 20m 全景）· 点击头部或耳朵互动", "Drag to rotate, right-drag to pan, scroll to zoom (up to 20 m). Click the head or ears to interact.")
    : t("拖拽旋转 · 滚轮缩放（未连接机器人，静止离线模型）", "Drag to rotate and scroll to zoom. Robot offline.");

  if (compact) {
    return (
      <div
        className={`studio-stage studio-compact ${fill ? "studio-fill" : ""}`}
        style={fill ? undefined : { height }}
        title={connected ? t("拖拽旋转 · 点击头部或耳朵互动", "Drag to rotate. Click the head or ears to interact.") : t("未连接机器人 · 静止离线模型", "Robot offline · static model")}
      >
        <div ref={hostRef} className="studio-canvas" />
        {webglUnavailable && (
          <div className="tile-cam-empty" style={{ color: "var(--text-subtle)", fontSize: 12 }}>{t("3D WebGL 暂不可用", "3D WebGL unavailable")}</div>
        )}
        <span className="studio-compact-tag">
          <span className={`status-dot ${connected ? "ok" : "neutral"}`} aria-hidden="true" />
          {connected ? (isLocked ? t("数字孪生 · 收纳", "Digital twin · folded") : t("数字孪生 · 站立", "Digital twin · standing")) : t("数字孪生 · 离线", "Digital twin · offline")}
        </span>
        {onExpand && (
          <button
            type="button"
            className="tile-expand"
            onClick={onExpand}
            title={t("在主舞台放大 3D 机身", "Enlarge the 3D robot")}
            aria-label={t("在主舞台放大 3D 机身", "Enlarge the 3D robot")}
          >
            <svg
              width={13}
              height={13}
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth={2.2}
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <path d="M15 3h6v6M9 21H3v-6M21 3l-7 7M3 21l7-7" />
            </svg>
          </button>
        )}
      </div>
    );
  }

  return (
    <div className={fill ? "studio-fill" : undefined}>
      <div className="studio-stage" style={fill ? undefined : { height }} title={stageTitle}>
        <div ref={hostRef} className="studio-canvas" />
        {webglUnavailable && (
          <div className="tile-cam-empty" style={{ color: "var(--text-muted)", fontSize: 13 }}>{t("当前环境不支持 WebGL 3D 渲染", "WebGL 3D rendering is unavailable")}</div>
        )}

        <div className="stage-top-right">
          {connected ? (
            <>
              <strong>{isLocked ? t("折叠", "Folded") : t("站立", "Stand")}</strong>
              {odom && (
                <>
                  <span>
                    X <strong>{odom.x.toFixed(2)}m</strong>
                  </span>
                  <span>
                    Y <strong>{odom.y.toFixed(2)}m</strong>
                  </span>
                  <span>{t("航向 ", "Heading ")}<strong>{((odom.yaw * 180) / Math.PI).toFixed(1)}°</strong>
                  </span>
                  <span>{t("里程 ", "Distance ")}<strong>{odom.distance_traveled_m.toFixed(2)}m</strong>
                  </span>
                  {odomNote && (
                    <span style={{ color: odom.slip_detected ? "var(--danger)" : "var(--accent)" }}>{odomNote}</span>
                  )}
                </>
              )}
            </>
          ) : (
            <span>{t("未连接 · 无实时遥测", "Offline · no live telemetry")}</span>
          )}
        </div>

        {!connected && (
          <div className="stage-offline-bar">
            <div className="text-sm">
              <strong style={{ color: "var(--text)", marginRight: 8 }}>{t("尚未连接到 Beni 机器人", "Beni is disconnected")}</strong>
              <span className="muted">{t("数字孪生与所有硬件动作均处于离线静止状态", "Digital twin and hardware controls are idle")}</span>
            </div>
            <div className="row">
              {onOpenSettings && (
                <button type="button" className="btn btn-sm btn-primary" onClick={onOpenSettings}>
                  <Icon name="plug" size={14} />{t("配置并连接", "Set up connection")}</button>
              )}
            </div>
          </div>
        )}
      </div>

      {/* Dedicated clean studio toolbar below the canvas — never covers Beni */}
      <div className="stage-toolbar">
        <div className="row">
          <Segmented<CameraMode>
            compact
            ariaLabel={t("3D 观察视角", "3D camera view")}
            value={cameraMode}
            onChange={handleSelectCameraMode}
            options={[
              { value: "follow", label: t("聚焦跟随", "Follow") },
              { value: "overview", label: t("全景轨迹", "Track overview"), disabled: !connected },
              { value: "topdown", label: t("顶视地图", "Top view"), disabled: !connected },
            ]}
          />
          <Segmented<"white" | "black">
            compact
            ariaLabel={t("机身涂装", "Body color")}
            value={coat}
            onChange={setCoat}
            options={[
              { value: "white", label: t("陶瓷白", "Ceramic white") },
              { value: "black", label: t("曜石黑", "Obsidian black") },
            ]}
          />
          <Segmented<"matte" | "gloss">
            compact
            ariaLabel={t("表面质感", "Finish")}
            value={gloss ? "gloss" : "matte"}
            onChange={(v) => setGloss(v === "gloss")}
            options={[
              { value: "matte", label: t("磨砂", "Matte") },
              { value: "gloss", label: t("高光", "Gloss") },
            ]}
          />
        </div>

        <div className="row">
          <button
            type="button"
            className={`btn btn-sm ${connected && worldPose ? "btn-subtle" : "btn-ghost"}`}
            disabled={!connected}
            onClick={() => {
              const next = !worldPose;
              setWorldPose(next);
              if (!next && cameraMode !== "follow") {
                setCameraMode("follow");
                cameraModeRef.current = "follow";
                frameCamera("follow", false);
              }
            }}
          >
            {!connected ? t("轨迹跟踪", "Track history") : worldPose ? t("轨迹已开", "Track on") : t("轨迹已关", "Track off")}
          </button>
          <button
            type="button"
            className="btn btn-sm btn-ghost"
            disabled={!connected}
            onClick={() => {
              void apiRequest("/api/odom/reset", { method: "POST", body: {} })
                .then(() => {
                  if (cameraModeRef.current !== "follow") {
                    setTimeout(() => frameCamera(cameraModeRef.current, false), 120);
                  }
                })
                .catch(() => {});
            }}
          >
            <Icon name="crosshair" size={14} />{t("归零原点", "Reset origin")}</button>
          <button type="button" className="btn btn-sm btn-ghost" onClick={resetCamera}>
            <Icon name="refresh" size={14} />
            {cameraMode === "follow" ? t("重置视角", "Reset view") : t("适配轨迹", "Fit track")}
          </button>
        </div>
      </div>
    </div>
  );
};
