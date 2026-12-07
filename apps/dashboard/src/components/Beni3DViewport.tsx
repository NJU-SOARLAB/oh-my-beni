import React, { useEffect, useRef, useState } from "react";
import * as THREE from "three";
import { OrbitControls } from "three/examples/jsm/controls/OrbitControls.js";
import { apiRequest, type DashboardSnapshot } from "../api";
import { useMobilePrefs, useViewportProfile } from "../platformBridge";
import { BENI_DIM, BENI_THEMES, createBeniRig, type BeniRig } from "../three/beniModel";
import { Icon, Segmented, type ColorMode } from "./ui";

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
  trailMat: THREE.LineBasicMaterial;
  grid: THREE.GridHelper | null;
}

function applyStudioTheme(h: StudioSceneHandles, mode: ColorMode) {
  if (h.grid) {
    h.scene.remove(h.grid);
    h.grid.geometry.dispose();
    const m = h.grid.material;
    if (Array.isArray(m)) m.forEach((mm) => mm.dispose());
    else m.dispose();
  }

  if (mode === "light") {
    // Daytime: warm ceramic studio — sunlit stone floor, soft terracotta rim
    h.scene.fog = new THREE.Fog(0xf1ede6, 85, 175);
    h.hemi.color.setHex(0xfffaf3);
    h.hemi.groundColor.setHex(0xd8d1c4);
    h.hemi.intensity = 1.4;
    h.key.color.setHex(0xfff8ee);
    h.key.intensity = 1.75;
    h.rim.color.setHex(0xf0b59c);
    h.rim.intensity = 0.5;
    h.shadowMat.color.setHex(0x1c1917);
    h.shadowMat.opacity = 0.15;
    h.trailMat.color.setHex(0xcf5c36);
    const grid = new THREE.GridHelper(240, 24, 0xcbc3b5, 0xe2dcd1);
    grid.position.y = 0.02;
    h.scene.add(grid);
    h.grid = grid;
  } else {
    // Nighttime: warm obsidian studio — brighter fill so the ceramic shell stays legible, luminous coral rim
    h.scene.fog = new THREE.Fog(0x121317, 80, 170);
    h.hemi.color.setHex(0xf3ede4);
    h.hemi.groundColor.setHex(0x22232a);
    h.hemi.intensity = 1.15;
    h.key.color.setHex(0xfff4e8);
    h.key.intensity = 1.9;
    h.rim.color.setHex(0xe86b45);
    h.rim.intensity = 0.62;
    h.shadowMat.color.setHex(0x000000);
    h.shadowMat.opacity = 0.44;
    h.trailMat.color.setHex(0xe86b45);
    const grid = new THREE.GridHelper(240, 24, 0x3d3e48, 0x26272e);
    grid.position.y = 0.02;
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
  const [webglUnavailable, setWebglUnavailable] = useState(false);
  const worldPoseRef = useRef(true);
  const earImpulseRef = useRef(0);

  snapRef.current = snap;
  worldPoseRef.current = worldPose;

  useEffect(() => {
    rigRef.current?.setColors(BENI_THEMES[coat]);
  }, [coat]);

  useEffect(() => {
    rigRef.current?.setFinish(gloss);
  }, [gloss]);

  useEffect(() => {
    if (studioRef.current) applyStudioTheme(studioRef.current, colorMode);
  }, [colorMode]);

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
    const camera = new THREE.PerspectiveCamera(34, aspect, 0.5, 250);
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
    controls.maxDistance = compact ? 96 : 80;
    controls.maxPolarAngle = Math.PI * 0.49;
    // The docked mini tile only orbits — wheel zoom / pan would hijack page scroll on a 220px square
    controls.enableZoom = !compact;
    controls.enablePan = !compact;
    controls.update();
    controlsRef.current = controls;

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

    const maxTrailVerts = 500;
    const trailBuf = new Float32Array(maxTrailVerts * 3);
    const trailGeo = new THREE.BufferGeometry();
    trailGeo.setAttribute("position", new THREE.BufferAttribute(trailBuf, 3));
    trailGeo.setDrawRange(0, 0);
    const trailMat = new THREE.LineBasicMaterial({ color: 0xdf482b, transparent: true, opacity: 0.9 });
    const trailLine = new THREE.Line(trailGeo, trailMat);
    trailLine.frustumCulled = false;
    scene.add(trailLine);

    const handles: StudioSceneHandles = { scene, hemi, key, rim, shadowMat, trailMat, grid: null };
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
    // Chase rig: camera, orbit pivot, key light and shadow catcher travel with Beni so it never drives out of frame
    const lastRoot = new THREE.Vector3();
    const travel = new THREE.Vector3();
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

      const odom = s.odometry;
      // The docked mini tile is a centred product shot: stance, tilt and wheels stay live, world travel does not
      if (isConnected && odom && worldPoseRef.current && !compact) {
        const tx = THREE.MathUtils.clamp(odom.y * 100, -110, 110);
        const tz = THREE.MathUtils.clamp(odom.x * 100, -110, 110);
        rig.root.position.lerp(new THREE.Vector3(tx, 0, tz), alpha);
        rig.root.rotation.y = odom.yaw;

        const pts = odom.trail ?? [];
        const n = Math.min(pts.length, maxTrailVerts);
        for (let i = 0; i < n; i++) {
          trailBuf[i * 3] = THREE.MathUtils.clamp(pts[i].y * 100, -110, 110);
          trailBuf[i * 3 + 1] = 0.35;
          trailBuf[i * 3 + 2] = THREE.MathUtils.clamp(pts[i].x * 100, -110, 110);
        }
        trailGeo.attributes.position.needsUpdate = true;
        trailGeo.setDrawRange(0, n);
        trailLine.visible = n >= 2;
      } else {
        rig.root.position.lerp(new THREE.Vector3(0, 0, 0), alpha);
        rig.root.rotation.y = 0;
        trailLine.visible = false;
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

      travel.copy(rig.root.position).sub(lastRoot);
      if (travel.lengthSq() > 0) {
        camera.position.add(travel);
        controls.target.add(travel);
        lastRoot.copy(rig.root.position);
        floor.position.set(lastRoot.x, 0, lastRoot.z);
        key.position.copy(lastRoot).add(keyOffset);
        key.target.position.copy(lastRoot);
        key.target.updateMatrixWorld();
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
      renderer.domElement.removeEventListener("pointerdown", onPointerDown);
      renderer.domElement.removeEventListener("pointerup", onPointerUp);
      controls.dispose();
      trailGeo.dispose();
      trailMat.dispose();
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
    if (!cameraRef.current || !controlsRef.current) return;
    const c = hostRef.current;
    const aspect = c && c.clientHeight ? c.clientWidth / c.clientHeight : 1.5;
    const distScale =
      (aspect < 1.35 ? Math.min(1.45, 1.35 / Math.max(0.75, aspect)) : 1.0) * (compact ? 1.16 : fill ? 1.12 : 1);
    // Re-frame around wherever the chase rig currently is
    const at = rigRef.current?.root.position ?? new THREE.Vector3();
    cameraRef.current.position.set(at.x + 20 * distScale, 16.5 * distScale, at.z + 35 * distScale);
    controlsRef.current.target.set(at.x, 8.6, at.z);
    controlsRef.current.update();
  };

  const connected = Boolean(snap.body_state.link?.connected);
  const sched = snap.topics["device/status/scheduler/status"]?.data ?? {};
  const isLocked = Number(sched.is_locked ?? snap.joystick.islock ?? 1) === 1;
  const odom = snap.odometry;
  const odomNote = odom?.slip_detected ? "打滑" : odom?.stationary ? "静止校准" : odom ? "追踪中" : null;

  const stageTitle = connected
    ? "拖拽旋转 · 滚轮缩放 · 点击头部或耳朵互动"
    : "拖拽旋转 · 滚轮缩放（未连接机器人，静止离线模型）";

  if (compact) {
    return (
      <div
        className={`studio-stage studio-compact ${fill ? "studio-fill" : ""}`}
        style={fill ? undefined : { height }}
        title={connected ? "拖拽旋转 · 点击头部或耳朵互动" : "未连接机器人 · 静止离线模型"}
      >
        <div ref={hostRef} className="studio-canvas" />
        {webglUnavailable && (
          <div className="tile-cam-empty" style={{ color: "var(--text-subtle)", fontSize: 12 }}>
            3D WebGL 暂不可用
          </div>
        )}
        <span className="studio-compact-tag">
          <span className={`status-dot ${connected ? "ok" : "neutral"}`} aria-hidden="true" />
          {connected ? (isLocked ? "数字孪生 · 收纳" : "数字孪生 · 站立") : "数字孪生 · 离线"}
        </span>
        {onExpand && (
          <button
            type="button"
            className="tile-expand"
            onClick={onExpand}
            title="在主舞台放大 3D 机身"
            aria-label="在主舞台放大 3D 机身"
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
          <div className="tile-cam-empty" style={{ color: "var(--text-muted)", fontSize: 13 }}>
            当前环境不支持 WebGL 3D 渲染
          </div>
        )}

        <div className="stage-top-right">
          {connected ? (
            <>
              <strong>{isLocked ? "折叠" : "站立"}</strong>
              {odom && (
                <>
                  <span>
                    X <strong>{odom.x.toFixed(2)}m</strong>
                  </span>
                  <span>
                    Y <strong>{odom.y.toFixed(2)}m</strong>
                  </span>
                  <span>
                    航向 <strong>{((odom.yaw * 180) / Math.PI).toFixed(1)}°</strong>
                  </span>
                  {odomNote && (
                    <span style={{ color: odom.slip_detected ? "var(--danger)" : "var(--accent)" }}>{odomNote}</span>
                  )}
                </>
              )}
            </>
          ) : (
            <span>未连接 · 无实时遥测</span>
          )}
        </div>

        {!connected && (
          <div className="stage-offline-bar">
            <div className="text-sm">
              <strong style={{ color: "var(--text)", marginRight: 8 }}>尚未连接到 Beni 机器人</strong>
              <span className="muted">数字孪生与所有硬件动作均处于离线静止状态</span>
            </div>
            <div className="row">
              {onOpenSettings && (
                <button type="button" className="btn btn-sm btn-primary" onClick={onOpenSettings}>
                  <Icon name="plug" size={14} />
                  配置并连接
                </button>
              )}
            </div>
          </div>
        )}
      </div>

      {/* Dedicated clean studio toolbar below the canvas — never covers Beni */}
      <div className="stage-toolbar">
        <div className="row">
          <Segmented<"white" | "black">
            compact
            ariaLabel="机身涂装"
            value={coat}
            onChange={setCoat}
            options={[
              { value: "white", label: "陶瓷白" },
              { value: "black", label: "曜石黑" },
            ]}
          />
          <Segmented<"matte" | "gloss">
            compact
            ariaLabel="表面质感"
            value={gloss ? "gloss" : "matte"}
            onChange={(v) => setGloss(v === "gloss")}
            options={[
              { value: "matte", label: "磨砂" },
              { value: "gloss", label: "高光" },
            ]}
          />
        </div>

        <div className="row">
          <button
            type="button"
            className={`btn btn-sm ${connected && worldPose ? "btn-subtle" : "btn-ghost"}`}
            disabled={!connected}
            onClick={() => setWorldPose((v) => !v)}
          >
            {!connected ? "轨迹跟踪" : worldPose ? "轨迹跟踪已开" : "轨迹跟踪已关"}
          </button>
          <button
            type="button"
            className="btn btn-sm btn-ghost"
            disabled={!connected}
            onClick={() => {
              void apiRequest("/api/odom/reset", { method: "POST", body: {} }).catch(() => {});
            }}
          >
            <Icon name="crosshair" size={14} />
            归零原点
          </button>
          <button type="button" className="btn btn-sm btn-ghost" onClick={resetCamera}>
            <Icon name="refresh" size={14} />
            重置视角
          </button>
        </div>
      </div>
    </div>
  );
};
