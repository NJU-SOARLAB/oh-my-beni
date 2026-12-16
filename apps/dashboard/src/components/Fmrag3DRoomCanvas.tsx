import React, { useEffect, useRef, useState } from "react";
import * as THREE from "three";
import { OrbitControls } from "three/examples/jsm/controls/OrbitControls.js";
import {
  entityColorHex,
  formatRoomTitle,
  hexToCss,
  roomColorHex,
  type FmragEntity,
  type FmragLiveSceneState,
  type FmragRoom,
  type FmragSurfelDelta,
} from "./fmrag3dTypes";

export type RoomCameraMode = "perspective" | "topdown" | "follow";

export interface FocusRequest {
  x: number;
  y: number;
  z: number;
  radius?: number;
  nonce: number;
}

interface Fmrag3DRoomCanvasProps {
  scene: FmragLiveSceneState;
  surfelQueueRef: React.MutableRefObject<FmragSurfelDelta[]>;
  surfelTick: number;
  resetEpoch: number;
  selectedEntityUid: string | null;
  selectedRoomUid: string | null;
  highlightedUids: Set<string>;
  focusRequest: FocusRequest | null;
  onSelectEntity: (uid: string | null) => void;
  onSelectRoom: (uid: string | null) => void;
}

const MAX_SURFELS = 450_000;
const STRUCT_HIDE_DEFAULT = new Set(["wall", "floor", "ceiling", "indoor wall", "wood floor", "tile floor", "tile wall"]);

/** Right-handed Z-up (ROS / FM-RAG world) -> Y-up (Three.js): (x, y, z)_w -> (x, z, -y)_three. */
function worldToThree(x: number, y: number, z: number, out = new THREE.Vector3()): THREE.Vector3 {
  return out.set(x, z, -y);
}

function createCircleSprite(): THREE.CanvasTexture | null {
  if (typeof document === "undefined") return null;
  const size = 64;
  const canvas = document.createElement("canvas");
  canvas.width = size;
  canvas.height = size;
  const ctx = canvas.getContext("2d");
  if (!ctx) return null;
  const r = size / 2;
  const g = ctx.createRadialGradient(r, r, r * 0.15, r, r, r * 0.92);
  g.addColorStop(0, "rgba(255,255,255,1)");
  g.addColorStop(0.75, "rgba(255,255,255,0.92)");
  g.addColorStop(1, "rgba(255,255,255,0)");
  ctx.fillStyle = g;
  ctx.fillRect(0, 0, size, size);
  const tex = new THREE.CanvasTexture(canvas);
  tex.needsUpdate = true;
  return tex;
}

function decodeBase64Bytes(b64: string): Uint8Array {
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

function disposeGroup(group: THREE.Group): void {
  while (group.children.length > 0) {
    const child = group.children[0];
    group.remove(child);
    child.traverse((obj) => {
      const mesh = obj as THREE.Mesh;
      if (mesh.geometry) mesh.geometry.dispose();
      const mat = mesh.material;
      if (Array.isArray(mat)) {
        mat.forEach((m) => m.dispose());
      } else if (mat) {
        mat.dispose();
      }
    });
  }
}

interface ProjectedTag {
  id: string;
  kind: "room" | "entity" | "relation";
  text: string;
  subtext?: string;
  color: string;
  worldPos: THREE.Vector3;
  priority: number;
  selected?: boolean;
  highlighted?: boolean;
}

export const Fmrag3DRoomCanvas: React.FC<Fmrag3DRoomCanvasProps> = ({
  scene,
  surfelQueueRef,
  surfelTick,
  resetEpoch,
  selectedEntityUid,
  selectedRoomUid,
  highlightedUids,
  focusRequest,
  onSelectEntity,
  onSelectRoom,
}) => {
  const mountRef = useRef<HTMLDivElement | null>(null);
  const labelsLayerRef = useRef<HTMLDivElement | null>(null);
  const currentEpochRef = useRef<number>(-1);

  const [cameraMode, setCameraMode] = useState<RoomCameraMode>("perspective");
  const [showPointCloud, setShowPointCloud] = useState(true);
  const [showRooms, setShowRooms] = useState(true);
  const [showObjects, setShowObjects] = useState(true);
  const [showRelations, setShowRelations] = useState(true);
  const [showStructures, setShowStructures] = useState(false);
  const [showLabels, setShowLabels] = useState(true);
  const [renderedPoints, setRenderedPoints] = useState(0);

  const cameraModeRef = useRef(cameraMode);
  cameraModeRef.current = cameraMode;
  const showLabelsRef = useRef(showLabels);
  showLabelsRef.current = showLabels;
  const onSelectEntityRef = useRef(onSelectEntity);
  onSelectEntityRef.current = onSelectEntity;
  const onSelectRoomRef = useRef(onSelectRoom);
  onSelectRoomRef.current = onSelectRoom;

  // Mutable Three.js scene handles shared across effects
  const threeRef = useRef<{
    renderer: THREE.WebGLRenderer;
    threeScene: THREE.Scene;
    camera: THREE.PerspectiveCamera;
    controls: OrbitControls;
    floorGrid: THREE.GridHelper;
    pointCloud: THREE.Points;
    pointPos: Float32Array;
    pointCol: Float32Array;
    pointCount: number;
    roomsGroup: THREE.Group;
    entitiesGroup: THREE.Group;
    relationsGroup: THREE.Group;
    eventsGroup: THREE.Group;
    robotGroup: THREE.Group;
    trailLine: THREE.Line;
    pickableMeshes: THREE.Mesh[];
    tags: ProjectedTag[];
    robotWorldPos: THREE.Vector3;
    hasRobotPose: boolean;
    hasAutoFitted: boolean;
    flyAnim: {
      startPos: THREE.Vector3;
      endPos: THREE.Vector3;
      startTarget: THREE.Vector3;
      endTarget: THREE.Vector3;
      t0: number;
      dur: number;
    } | null;
    pulseMeshes: THREE.Mesh[];
  } | null>(null);

  const startFlyTo = (targetThree: THREE.Vector3, offset: THREE.Vector3, durMs = 520) => {
    const t = threeRef.current;
    if (!t) return;
    t.flyAnim = {
      startPos: t.camera.position.clone(),
      endPos: targetThree.clone().add(offset),
      startTarget: t.controls.target.clone(),
      endTarget: targetThree.clone(),
      t0: performance.now(),
      dur: durMs,
    };
  };

  const fitOverview = (topDown = false) => {
    const t = threeRef.current;
    if (!t) return;
    const box = new THREE.Box3();
    let hasBounds = false;
    for (const r of scene.rooms) {
      if (r.bbox_xy && r.bbox_xy.length >= 4) {
        box.expandByPoint(worldToThree(r.bbox_xy[0], r.bbox_xy[1], scene.floor_z));
        box.expandByPoint(worldToThree(r.bbox_xy[2], r.bbox_xy[3], scene.floor_z + 2.2));
        hasBounds = true;
      }
    }
    for (const e of scene.entities) {
      if (!e.is_structure) {
        box.expandByPoint(worldToThree(e.centroid[0], e.centroid[1], e.centroid[2]));
        hasBounds = true;
      }
    }
    if (!hasBounds && t.pointCount > 20) {
      const step = Math.max(1, Math.floor(t.pointCount / 300));
      for (let i = 0; i < t.pointCount; i += step) {
        box.expandByPoint(new THREE.Vector3(t.pointPos[i * 3], t.pointPos[i * 3 + 1], t.pointPos[i * 3 + 2]));
      }
      hasBounds = true;
    }
    if (!hasBounds && t.hasRobotPose) {
      box.expandByPoint(t.robotWorldPos);
      hasBounds = true;
    }
    const center = hasBounds ? box.getCenter(new THREE.Vector3()) : new THREE.Vector3(0, 0, 0);
    const size = hasBounds ? box.getSize(new THREE.Vector3()) : new THREE.Vector3(6, 2.5, 6);
    const span = Math.max(4.0, Math.hypot(size.x, size.z));
    if (topDown) {
      startFlyTo(center, new THREE.Vector3(0, span * 1.15, 0.01));
    } else {
      startFlyTo(center, new THREE.Vector3(span * 0.72, span * 0.68, span * 0.78));
    }
  };

  // ── 1. Initialize WebGL Scene once ──
  useEffect(() => {
    const container = mountRef.current;
    if (!container) return;

    const threeScene = new THREE.Scene();
    threeScene.background = new THREE.Color(0x111318);
    threeScene.fog = new THREE.Fog(0x111318, 48, 125);

    const w = Math.max(320, container.clientWidth);
    const h = Math.max(240, container.clientHeight);
    const camera = new THREE.PerspectiveCamera(48, w / h, 0.05, 180);
    camera.position.set(5.5, 5.2, 6.2);

    const renderer = new THREE.WebGLRenderer({ antialias: true, powerPreference: "high-performance" });
    renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
    renderer.setSize(w, h);
    renderer.toneMapping = THREE.ACESFilmicToneMapping;
    renderer.toneMappingExposure = 1.08;
    container.appendChild(renderer.domElement);

    const controls = new OrbitControls(camera, renderer.domElement);
    controls.enableDamping = true;
    controls.dampingFactor = 0.08;
    controls.maxPolarAngle = Math.PI * 0.495;
    controls.minDistance = 0.8;
    controls.maxDistance = 90;
    controls.target.set(0, 0, 0);

    // Architectural studio lighting
    threeScene.add(new THREE.AmbientLight(0xdbe4f0, 0.9));
    const hemi = new THREE.HemisphereLight(0xf8fafc, 0x1e293b, 0.55);
    threeScene.add(hemi);
    const dir = new THREE.DirectionalLight(0xffffff, 0.95);
    dir.position.set(9, 16, 10);
    threeScene.add(dir);
    const fill = new THREE.DirectionalLight(0x93c5fd, 0.35);
    fill.position.set(-10, 8, -8);
    threeScene.add(fill);

    const floorGrid = new THREE.GridHelper(80, 80, 0x3b4252, 0x1f2430);
    floorGrid.position.y = -0.92;
    threeScene.add(floorGrid);

    // Pre-allocated incremental point cloud
    const pointPos = new Float32Array(MAX_SURFELS * 3);
    const pointCol = new Float32Array(MAX_SURFELS * 3);
    const pointGeom = new THREE.BufferGeometry();
    pointGeom.setAttribute("position", new THREE.BufferAttribute(pointPos, 3));
    pointGeom.setAttribute("color", new THREE.BufferAttribute(pointCol, 3));
    pointGeom.setDrawRange(0, 0);
    const sprite = createCircleSprite();
    const pointMat = new THREE.PointsMaterial({
      size: 0.082,
      vertexColors: true,
      map: sprite || undefined,
      alphaTest: 0.25,
      transparent: true,
      opacity: 0.88,
      sizeAttenuation: true,
    });
    const pointCloud = new THREE.Points(pointGeom, pointMat);
    pointCloud.frustumCulled = false;
    threeScene.add(pointCloud);

    const roomsGroup = new THREE.Group();
    const entitiesGroup = new THREE.Group();
    const relationsGroup = new THREE.Group();
    const eventsGroup = new THREE.Group();
    threeScene.add(roomsGroup, entitiesGroup, relationsGroup, eventsGroup);

    // Robot + camera FOV frustum group
    const robotGroup = new THREE.Group();
    robotGroup.visible = false;
    const bodyMesh = new THREE.Mesh(
      new THREE.CylinderGeometry(0.14, 0.16, 0.22, 18),
      new THREE.MeshStandardMaterial({ color: 0xcf5c36, roughness: 0.35, metalness: 0.2 }),
    );
    robotGroup.add(bodyMesh);
    const headMesh = new THREE.Mesh(
      new THREE.SphereGeometry(0.08, 14, 14),
      new THREE.MeshStandardMaterial({ color: 0xf8fafc, roughness: 0.25 }),
    );
    headMesh.position.set(0, 0.14, 0);
    robotGroup.add(headMesh);

    // Camera frustum wireframe (in camera optical frame: +Z forward, +X right, +Y down)
    const fz = 0.58;
    const fx = 0.42;
    const fy = 0.31;
    const frustumPts = [
      new THREE.Vector3(0, 0, 0), new THREE.Vector3(-fx, -fy, fz),
      new THREE.Vector3(0, 0, 0), new THREE.Vector3(fx, -fy, fz),
      new THREE.Vector3(0, 0, 0), new THREE.Vector3(fx, fy, fz),
      new THREE.Vector3(0, 0, 0), new THREE.Vector3(-fx, fy, fz),
      new THREE.Vector3(-fx, -fy, fz), new THREE.Vector3(fx, -fy, fz),
      new THREE.Vector3(fx, -fy, fz), new THREE.Vector3(fx, fy, fz),
      new THREE.Vector3(fx, fy, fz), new THREE.Vector3(-fx, fy, fz),
      new THREE.Vector3(-fx, fy, fz), new THREE.Vector3(-fx, -fy, fz),
    ];
    const frustumGeom = new THREE.BufferGeometry().setFromPoints(frustumPts);
    const frustumLine = new THREE.LineSegments(
      frustumGeom,
      new THREE.LineBasicMaterial({ color: 0x38bdf8, transparent: true, opacity: 0.92 }),
    );
    frustumLine.name = "camera_frustum";
    robotGroup.add(frustumLine);
    threeScene.add(robotGroup);

    // Driven trajectory trail
    const trailGeom = new THREE.BufferGeometry();
    const trailLine = new THREE.Line(
      trailGeom,
      new THREE.LineBasicMaterial({ color: 0xf97316, transparent: true, opacity: 0.85 }),
    );
    trailLine.frustumCulled = false;
    threeScene.add(trailLine);

    const stateObj = {
      renderer,
      threeScene,
      camera,
      controls,
      floorGrid,
      pointCloud,
      pointPos,
      pointCol,
      pointCount: 0,
      roomsGroup,
      entitiesGroup,
      relationsGroup,
      eventsGroup,
      robotGroup,
      trailLine,
      pickableMeshes: [] as THREE.Mesh[],
      tags: [] as ProjectedTag[],
      robotWorldPos: new THREE.Vector3(),
      hasRobotPose: false,
      hasAutoFitted: false,
      flyAnim: null as {
        startPos: THREE.Vector3;
        endPos: THREE.Vector3;
        startTarget: THREE.Vector3;
        endTarget: THREE.Vector3;
        t0: number;
        dur: number;
      } | null,
      pulseMeshes: [] as THREE.Mesh[],
    };
    threeRef.current = stateObj;

    // Click-to-select raycasting (distinguish orbit drag vs tap)
    const raycaster = new THREE.Raycaster();
    const pointerNdc = new THREE.Vector2();
    let downX = 0;
    let downY = 0;
    const onPointerDown = (e: PointerEvent) => {
      downX = e.clientX;
      downY = e.clientY;
    };
    const onPointerUp = (e: PointerEvent) => {
      if (Math.hypot(e.clientX - downX, e.clientY - downY) > 5) return;
      const rect = renderer.domElement.getBoundingClientRect();
      pointerNdc.x = ((e.clientX - rect.left) / rect.width) * 2 - 1;
      pointerNdc.y = -((e.clientY - rect.top) / rect.height) * 2 + 1;
      raycaster.setFromCamera(pointerNdc, camera);
      const hits = raycaster.intersectObjects(stateObj.pickableMeshes, false);
      if (hits.length > 0) {
        const ud = hits[0].object.userData;
        if (ud?.kind === "entity" && ud.uid) {
          onSelectEntityRef.current(String(ud.uid));
          return;
        }
        if (ud?.kind === "room" && ud.uid) {
          onSelectRoomRef.current(String(ud.uid));
          return;
        }
      }
    };
    renderer.domElement.addEventListener("pointerdown", onPointerDown);
    renderer.domElement.addEventListener("pointerup", onPointerUp);

    // Resize observer
    const ro = new ResizeObserver(() => {
      const cw = Math.max(240, container.clientWidth);
      const ch = Math.max(200, container.clientHeight);
      camera.aspect = cw / ch;
      camera.updateProjectionMatrix();
      renderer.setSize(cw, ch);
    });
    ro.observe(container);

    // Animation & 2D HTML tag projection loop
    let rafId = 0;
    const projV = new THREE.Vector3();
    const labelEls = new Map<string, HTMLDivElement>();

    const animate = (now: number) => {
      rafId = requestAnimationFrame(animate);

      if (stateObj.flyAnim) {
        const u = Math.min(1, (now - stateObj.flyAnim.t0) / stateObj.flyAnim.dur);
        const ease = 1 - Math.pow(1 - u, 3);
        camera.position.lerpVectors(stateObj.flyAnim.startPos, stateObj.flyAnim.endPos, ease);
        controls.target.lerpVectors(stateObj.flyAnim.startTarget, stateObj.flyAnim.endTarget, ease);
        if (u >= 1) stateObj.flyAnim = null;
      } else if (cameraModeRef.current === "follow" && stateObj.hasRobotPose) {
        const desiredTarget = stateObj.robotWorldPos.clone();
        controls.target.lerp(desiredTarget, 0.08);
      }

      // Subtle pulse on selected / QA-highlighted rings
      const pulse = 1 + 0.14 * Math.sin(now * 0.005);
      for (const m of stateObj.pulseMeshes) {
        m.scale.set(pulse, 1, pulse);
      }

      controls.update();
      renderer.render(threeScene, camera);

      // Update projected crisp HTML badges without React re-renders
      const layer = labelsLayerRef.current;
      if (layer) {
        const cw = renderer.domElement.clientWidth;
        const ch = renderer.domElement.clientHeight;
        const activeIds = new Set<string>();

        if (showLabelsRef.current && cw > 0 && ch > 0) {
          const placed: Array<{ x: number; y: number; w: number; h: number }> = [];
          const sortedTags = [...stateObj.tags].sort((a, b) => b.priority - a.priority);
          let count = 0;
          for (const tag of sortedTags) {
            if (count >= 28 && !tag.selected && !tag.highlighted && tag.kind !== "room") continue;
            projV.copy(tag.worldPos).project(camera);
            if (projV.z < -1 || projV.z > 1) continue;
            const sx = (projV.x * 0.5 + 0.5) * cw;
            const sy = (-projV.y * 0.5 + 0.5) * ch;
            if (sx < 16 || sx > cw - 16 || sy < 16 || sy > ch - 16) continue;

            const estW = Math.min(180, Math.max(64, tag.text.length * 7.5 + 20));
            const estH = tag.subtext ? 34 : 22;
            const mustShow = tag.selected || tag.highlighted || tag.kind === "room" || tag.kind === "relation";
            if (!mustShow) {
              let overlaps = false;
              for (const b of placed) {
                if (Math.abs(sx - b.x) < (estW + b.w) * 0.45 && Math.abs(sy - b.y) < (estH + b.h) * 0.45) {
                  overlaps = true;
                  break;
                }
              }
              if (overlaps) continue;
            }
            placed.push({ x: sx, y: sy, w: estW, h: estH });
            activeIds.add(tag.id);
            count++;

            let el = labelEls.get(tag.id);
            if (!el) {
              el = document.createElement("div");
              el.style.position = "absolute";
              el.style.left = "0";
              el.style.top = "0";
              el.style.pointerEvents = tag.kind === "relation" ? "none" : "auto";
              el.style.cursor = tag.kind === "relation" ? "default" : "pointer";
              el.style.userSelect = "none";
              el.style.whiteSpace = "nowrap";
              el.style.transition = "border-color 0.15s";
              if (tag.kind === "entity") {
                const uid = tag.id.slice(2);
                el.onclick = (ev) => {
                  ev.stopPropagation();
                  onSelectEntityRef.current(uid);
                };
              } else if (tag.kind === "room") {
                const uid = tag.id.slice(2);
                el.onclick = (ev) => {
                  ev.stopPropagation();
                  onSelectRoomRef.current(uid);
                };
              }
              layer.appendChild(el);
              labelEls.set(tag.id, el);
            }

            if (tag.kind === "room") {
              el.style.padding = "3px 9px";
              el.style.borderRadius = "999px";
              el.style.fontSize = "11px";
              el.style.fontWeight = "700";
              el.style.letterSpacing = "0.01em";
              el.style.background = tag.selected ? "rgba(207, 92, 54, 0.92)" : "rgba(15, 23, 42, 0.84)";
              el.style.color = "#f8fafc";
              el.style.border = `1px solid ${tag.selected ? "#fdba74" : tag.color}`;
              el.style.boxShadow = "0 4px 12px rgba(0,0,0,0.35)";
              el.textContent = tag.subtext ? `${tag.text} · ${tag.subtext}` : tag.text;
            } else if (tag.kind === "relation") {
              el.style.padding = "1px 6px";
              el.style.borderRadius = "6px";
              el.style.fontSize = "10px";
              el.style.fontWeight = "600";
              el.style.background = "rgba(14, 116, 144, 0.88)";
              el.style.color = "#ecfeff";
              el.style.border = "1px solid rgba(103, 232, 249, 0.65)";
              el.textContent = tag.text;
            } else {
              el.style.padding = "2px 7px";
              el.style.borderRadius = "6px";
              el.style.fontSize = "11px";
              el.style.fontWeight = tag.selected || tag.highlighted ? "700" : "500";
              el.style.background = tag.highlighted
                ? "rgba(207, 92, 54, 0.94)"
                : tag.selected
                ? "rgba(245, 158, 11, 0.94)"
                : "rgba(17, 24, 39, 0.78)";
              el.style.color = tag.selected && !tag.highlighted ? "#111827" : "#f8fafc";
              el.style.border = `1px solid ${
                tag.highlighted ? "#fed7aa" : tag.selected ? "#fef08a" : tag.color
              }`;
              el.style.boxShadow =
                tag.selected || tag.highlighted ? "0 0 14px rgba(251, 146, 60, 0.55)" : "0 2px 6px rgba(0,0,0,0.3)";
              el.textContent = tag.subtext ? `${tag.text} (${tag.subtext})` : tag.text;
            }

            el.style.display = "block";
            el.style.transform = `translate(-50%, -100%) translate(${sx.toFixed(1)}px, ${sy.toFixed(1)}px)`;
          }
        }

        // Hide/remove stale elements
        for (const [id, el] of labelEls.entries()) {
          if (!activeIds.has(id)) {
            if (!stateObj.tags.some((tg) => tg.id === id)) {
              el.remove();
              labelEls.delete(id);
            } else {
              el.style.display = "none";
            }
          }
        }
      }
    };
    rafId = requestAnimationFrame(animate);

    return () => {
      cancelAnimationFrame(rafId);
      ro.disconnect();
      renderer.domElement.removeEventListener("pointerdown", onPointerDown);
      renderer.domElement.removeEventListener("pointerup", onPointerUp);
      controls.dispose();
      pointGeom.dispose();
      pointMat.dispose();
      if (sprite) sprite.dispose();
      trailGeom.dispose();
      disposeGroup(roomsGroup);
      disposeGroup(entitiesGroup);
      disposeGroup(relationsGroup);
      disposeGroup(eventsGroup);
      renderer.dispose();
      if (renderer.domElement.parentNode === container) {
        container.removeChild(renderer.domElement);
      }
      labelEls.forEach((el) => el.remove());
      labelEls.clear();
      threeRef.current = null;
    };
  }, []);

  // ── 2. Reset point cloud & trajectory on new session epoch ──
  useEffect(() => {
    const t = threeRef.current;
    if (!t) return;
    currentEpochRef.current = -1;
    t.pointCount = 0;
    t.pointCloud.geometry.setDrawRange(0, 0);
    t.trailLine.geometry.setFromPoints([]);
    t.robotGroup.visible = false;
    t.hasRobotPose = false;
    t.hasAutoFitted = false;
    setRenderedPoints(0);
  }, [resetEpoch]);

  // ── 3. Apply incremental surfel point cloud batches, robot pose & trail ──
  useEffect(() => {
    const t = threeRef.current;
    if (!t) return;
    const deltas = surfelQueueRef.current.splice(0);
    if (deltas.length === 0) return;

    let updatedPoints = false;
    let latestPoseDelta: FmragSurfelDelta | null = null;
    for (const delta of deltas) {
      const batchCount = delta.batch_count ?? 0;
      const startSeq = delta.start_seq ?? 0;
      if (delta.epoch !== undefined) {
        const epochChanged = currentEpochRef.current !== -1 && delta.epoch !== currentEpochRef.current;
        currentEpochRef.current = delta.epoch;
        if (epochChanged && t.pointCount > 0) {
          t.pointCount = 0;
          t.pointCloud.geometry.setDrawRange(0, 0);
        }
      }
      if (batchCount > 0 && delta.xyz_i16_b64 && delta.rgb_u8_b64) {
        const coordScale = delta.coord_scale_m ?? 0.001;
        const xyzBytes = decodeBase64Bytes(delta.xyz_i16_b64);
        const rgbBytes = decodeBase64Bytes(delta.rgb_u8_b64);
        const dv = new DataView(xyzBytes.buffer, xyzBytes.byteOffset, xyzBytes.byteLength);
        const n = Math.min(batchCount, Math.floor(xyzBytes.byteLength / 6), Math.floor(rgbBytes.byteLength / 3));
        let maxWritten = t.pointCount;
        for (let i = 0; i < n; i++) {
          const dst = startSeq + i;
          if (dst >= MAX_SURFELS) break;
          const xw = dv.getInt16(i * 6, true) * coordScale;
          const yw = dv.getInt16(i * 6 + 2, true) * coordScale;
          const zw = dv.getInt16(i * 6 + 4, true) * coordScale;
          t.pointPos[dst * 3] = xw;
          t.pointPos[dst * 3 + 1] = zw;
          t.pointPos[dst * 3 + 2] = -yw;
          t.pointCol[dst * 3] = rgbBytes[i * 3] / 255;
          t.pointCol[dst * 3 + 1] = rgbBytes[i * 3 + 1] / 255;
          t.pointCol[dst * 3 + 2] = rgbBytes[i * 3 + 2] / 255;
          if (dst + 1 > maxWritten) maxWritten = dst + 1;
        }
        t.pointCount = maxWritten;
        updatedPoints = true;
      }
      if ((delta.T_wc && delta.T_wc.length === 16) || (delta.trail && delta.trail.length >= 2)) {
        latestPoseDelta = delta;
      }
    }

    if (updatedPoints) {
      const posAttr = t.pointCloud.geometry.getAttribute("position") as THREE.BufferAttribute;
      const colAttr = t.pointCloud.geometry.getAttribute("color") as THREE.BufferAttribute;
      posAttr.needsUpdate = true;
      colAttr.needsUpdate = true;
      t.pointCloud.geometry.setDrawRange(0, t.pointCount);
      setRenderedPoints(t.pointCount);
    }

    // Update live camera / robot pose (T_wc 4x4 row-major)
    if (latestPoseDelta?.T_wc && latestPoseDelta.T_wc.length === 16) {
      const m = latestPoseDelta.T_wc;
      const posW = worldToThree(m[3], m[7], m[11]);
      t.robotWorldPos.copy(posW);
      t.hasRobotPose = true;
      t.robotGroup.visible = true;
      t.robotGroup.position.copy(posW);

      // Transform camera frustum orientation from camera optical frame -> ROS world -> Three.js Y-up
      const frustum = t.robotGroup.getObjectByName("camera_frustum");
      if (frustum) {
        const cx = worldToThree(m[0], m[4], m[8]);
        const cy = worldToThree(m[1], m[5], m[9]);
        const cz = worldToThree(m[2], m[6], m[10]);
        const rotMat = new THREE.Matrix4().makeBasis(cx, cy, cz);
        frustum.quaternion.setFromRotationMatrix(rotMat);
      }
    }

    // Update driven trajectory line
    if (latestPoseDelta?.trail && latestPoseDelta.trail.length >= 2) {
      const pts = latestPoseDelta.trail.map((p) => worldToThree(p[0], p[1], p[2]));
      t.trailLine.geometry.dispose();
      t.trailLine.geometry = new THREE.BufferGeometry().setFromPoints(pts);
    }

    if (!t.hasAutoFitted && t.pointCount > 400) {
      t.hasAutoFitted = true;
      fitOverview(false);
    }
  }, [surfelTick]);

  // ── 4. Rebuild 3D Rooms, Semantic Objects, Relations & Dynamic Events strictly from FM-RAG SQLite ──
  useEffect(() => {
    const t = threeRef.current;
    if (!t) return;

    const floorZ = Number.isFinite(scene.floor_z) ? scene.floor_z : -0.92;
    t.floorGrid.position.y = floorZ;
    t.pointCloud.visible = showPointCloud;

    disposeGroup(t.roomsGroup);
    disposeGroup(t.entitiesGroup);
    disposeGroup(t.relationsGroup);
    disposeGroup(t.eventsGroup);
    t.pickableMeshes = [];
    t.pulseMeshes = [];

    const tags: ProjectedTag[] = [];
    const entityByUid = new Map<string, FmragEntity>();
    for (const e of scene.entities) entityByUid.set(e.uid, e);

    // 4a. Rooms (real watershed outline_xy polygons + subtle architectural boundary walls)
    if (showRooms) {
      scene.rooms.forEach((room: FmragRoom, idx: number) => {
        const colorHex = roomColorHex(room.room_type, idx);
        const isSel = selectedRoomUid === room.uid;
        const isHi = highlightedUids.has(room.uid);
        let poly2d: Array<[number, number]> = room.polygon && room.polygon.length >= 3 ? room.polygon : [];
        if (poly2d.length < 3 && room.bbox_xy && room.bbox_xy.length >= 4) {
          const [x0, y0, x1, y1] = room.bbox_xy;
          poly2d = [
            [x0, y0],
            [x1, y0],
            [x1, y1],
            [x0, y1],
          ];
        }
        if (poly2d.length >= 3) {
          // Shape in XY where shape.x = x_w, shape.y = y_w -> rotated -PI/2 around X puts (x_w, 0, -y_w)
          const shape = new THREE.Shape();
          shape.moveTo(poly2d[0][0], poly2d[0][1]);
          for (let i = 1; i < poly2d.length; i++) shape.lineTo(poly2d[i][0], poly2d[i][1]);
          shape.closePath();

          const floorGeo = new THREE.ShapeGeometry(shape);
          floorGeo.rotateX(-Math.PI / 2);
          const floorMesh = new THREE.Mesh(
            floorGeo,
            new THREE.MeshBasicMaterial({
              color: isHi ? 0xf97316 : colorHex,
              transparent: true,
              opacity: isSel || isHi ? 0.34 : 0.16,
              side: THREE.DoubleSide,
              depthWrite: false,
            }),
          );
          floorMesh.position.y = floorZ + 0.015;
          floorMesh.userData = { kind: "room", uid: room.uid };
          t.roomsGroup.add(floorMesh);
          t.pickableMeshes.push(floorMesh);

          // Low translucent architectural wall ribbon (height = 0.28 m)
          const wallH = isSel || isHi ? 0.42 : 0.24;
          const wallPositions: number[] = [];
          const borderPts: THREE.Vector3[] = [];
          for (let i = 0; i < poly2d.length; i++) {
            const [ax, ay] = poly2d[i];
            const [bx, by] = poly2d[(i + 1) % poly2d.length];
            const a0 = worldToThree(ax, ay, floorZ + 0.02);
            const b0 = worldToThree(bx, by, floorZ + 0.02);
            const a1 = worldToThree(ax, ay, floorZ + 0.02 + wallH);
            const b1 = worldToThree(bx, by, floorZ + 0.02 + wallH);
            borderPts.push(a0);
            wallPositions.push(
              a0.x, a0.y, a0.z, b0.x, b0.y, b0.z, b1.x, b1.y, b1.z,
              a0.x, a0.y, a0.z, b1.x, b1.y, b1.z, a1.x, a1.y, a1.z,
            );
          }
          const wallGeo = new THREE.BufferGeometry();
          wallGeo.setAttribute("position", new THREE.Float32BufferAttribute(wallPositions, 3));
          wallGeo.computeVertexNormals();
          const wallMesh = new THREE.Mesh(
            wallGeo,
            new THREE.MeshBasicMaterial({
              color: isHi ? 0xf97316 : colorHex,
              transparent: true,
              opacity: isSel || isHi ? 0.36 : 0.18,
              side: THREE.DoubleSide,
              depthWrite: false,
            }),
          );
          t.roomsGroup.add(wallMesh);

          const borderGeo = new THREE.BufferGeometry().setFromPoints(borderPts);
          const borderLine = new THREE.LineLoop(
            borderGeo,
            new THREE.LineBasicMaterial({
              color: isSel || isHi ? 0xfdba74 : colorHex,
              transparent: true,
              opacity: isSel || isHi ? 1.0 : 0.85,
            }),
          );
          t.roomsGroup.add(borderLine);
        }

        tags.push({
          id: `r:${room.uid}`,
          kind: "room",
          text: formatRoomTitle(room.room_type, room.id),
          subtext: `${room.area_m2.toFixed(1)} m²`,
          color: hexToCss(colorHex),
          worldPos: worldToThree(room.centroid[0], room.centroid[1], floorZ + 1.55),
          priority: 1000 + room.area_m2,
          selected: isSel,
          highlighted: isHi,
        });
      });
    }

    // 4b. Semantic 3D Objects inside rooms (exact FM-RAG bbox_min..bbox_max)
    if (showObjects) {
      for (const ent of scene.entities) {
        const lblLower = ent.label.toLowerCase().trim();
        const isBigStruct = ent.is_structure && STRUCT_HIDE_DEFAULT.has(lblLower);
        if (isBigStruct && !showStructures) continue;

        const isSel = selectedEntityUid === ent.uid;
        const isHi = highlightedUids.has(ent.uid);
        const colorHex = entityColorHex(ent.label, ent.is_structure);

        let minW: [number, number, number];
        let maxW: [number, number, number];
        if (ent.bbox_min && ent.bbox_max) {
          minW = ent.bbox_min;
          maxW = ent.bbox_max;
        } else {
          const r = 0.16;
          minW = [ent.centroid[0] - r, ent.centroid[1] - r, ent.centroid[2] - r];
          maxW = [ent.centroid[0] + r, ent.centroid[1] + r, ent.centroid[2] + r];
        }

        const sx = Math.max(0.1, Math.min(4.5, maxW[0] - minW[0]));
        const sy = Math.max(0.1, Math.min(4.5, maxW[1] - minW[1]));
        const sz = Math.max(0.1, Math.min(3.5, maxW[2] - minW[2]));
        const cx = 0.5 * (minW[0] + maxW[0]);
        const cy = 0.5 * (minW[1] + maxW[1]);
        const cz = 0.5 * (minW[2] + maxW[2]);
        const centerThree = worldToThree(cx, cy, cz);

        // BoxGeometry(width_X, height_Y=world_Z, depth_Z=world_Y)
        const boxGeo = new THREE.BoxGeometry(sx, sz, sy);
        const fillOpacity = isHi ? 0.52 : isSel ? 0.46 : ent.is_structure ? 0.12 : 0.28;
        const boxMat = new THREE.MeshStandardMaterial({
          color: isHi ? 0xf97316 : isSel ? 0xfbbf24 : colorHex,
          transparent: true,
          opacity: fillOpacity,
          roughness: 0.45,
          metalness: 0.1,
          depthWrite: false,
        });
        const boxMesh = new THREE.Mesh(boxGeo, boxMat);
        boxMesh.position.copy(centerThree);
        boxMesh.userData = { kind: "entity", uid: ent.uid };
        t.entitiesGroup.add(boxMesh);
        t.pickableMeshes.push(boxMesh);

        const edgeGeo = new THREE.EdgesGeometry(boxGeo);
        const edgeMat = new THREE.LineBasicMaterial({
          color: isHi ? 0xffedd5 : isSel ? 0xfef08a : colorHex,
          transparent: true,
          opacity: isHi || isSel ? 1.0 : ent.is_structure ? 0.42 : 0.88,
        });
        const edgeLine = new THREE.LineSegments(edgeGeo, edgeMat);
        edgeLine.position.copy(centerThree);
        t.entitiesGroup.add(edgeLine);

        // Glowing beacon ring on the floor for selected or QA-grounded target
        if (isSel || isHi) {
          const ringR = Math.max(0.28, 0.55 * Math.hypot(sx, sy));
          const ringGeo = new THREE.RingGeometry(ringR * 0.82, ringR, 32);
          ringGeo.rotateX(-Math.PI / 2);
          const ringMesh = new THREE.Mesh(
            ringGeo,
            new THREE.MeshBasicMaterial({
              color: isHi ? 0xf97316 : 0xfbbf24,
              transparent: true,
              opacity: 0.85,
              side: THREE.DoubleSide,
              depthWrite: false,
            }),
          );
          ringMesh.position.set(centerThree.x, floorZ + 0.03, centerThree.z);
          t.entitiesGroup.add(ringMesh);
          t.pulseMeshes.push(ringMesh);
        }

        if (!ent.is_structure || lblLower === "door" || lblLower === "window" || isSel || isHi) {
          tags.push({
            id: `e:${ent.uid}`,
            kind: "entity",
            text: ent.label,
            subtext: ent.visual ? "VLM" : undefined,
            color: hexToCss(colorHex),
            worldPos: worldToThree(cx, cy, maxW[2] + 0.12),
            priority: (isHi ? 900 : isSel ? 850 : 0) + (ent.visual ? 60 : 0) + Math.min(40, ent.obs * 2),
            selected: isSel,
            highlighted: isHi,
          });
        }
      }
    }

    // 4c. 3D Spatial Relations Arcs (scene_entity_relations)
    if (showRelations && scene.relations.length > 0) {
      let drawn = 0;
      for (const rel of scene.relations) {
        const involvesSel =
          selectedEntityUid !== null &&
          (rel.subject_uid === selectedEntityUid || rel.object_uid === selectedEntityUid);
        if (!involvesSel) {
          if (rel.predicate === "near") continue;
          if (drawn >= 45) continue;
        }
        const a = entityByUid.get(rel.subject_uid);
        const b = entityByUid.get(rel.object_uid);
        if (!a || !b) continue;
        const p0 = worldToThree(a.centroid[0], a.centroid[1], a.centroid[2]);
        const p2 = worldToThree(b.centroid[0], b.centroid[1], b.centroid[2]);
        const dist = p0.distanceTo(p2);
        if (dist < 0.05 || dist > 8.0) continue;
        const mid = p0.clone().add(p2).multiplyScalar(0.5);
        mid.y += Math.min(0.85, 0.22 + dist * 0.14);

        const curve = new THREE.QuadraticBezierCurve3(p0, mid, p2);
        const curvePts = curve.getPoints(18);
        const arcGeo = new THREE.BufferGeometry().setFromPoints(curvePts);
        const arcMat = new THREE.LineBasicMaterial({
          color: involvesSel ? 0x22d3ee : 0x64748b,
          transparent: true,
          opacity: involvesSel ? 0.92 : 0.45,
        });
        t.relationsGroup.add(new THREE.Line(arcGeo, arcMat));
        drawn++;

        if (involvesSel && drawn <= 12) {
          tags.push({
            id: `rel:${rel.subject_uid}->${rel.object_uid}:${rel.predicate}`,
            kind: "relation",
            text: rel.predicate,
            color: "#22d3ee",
            worldPos: curve.getPoint(0.5),
            priority: 750,
          });
        }
      }
    }

    // 4d. Dynamic Events Beacons (scene_dynamic_events)
    for (const ev of scene.events.slice(0, 12)) {
      if (!ev.centroid) continue;
      const pos = worldToThree(ev.centroid[0], ev.centroid[1], ev.centroid[2] + 0.35);
      const oct = new THREE.Mesh(
        new THREE.OctahedronGeometry(0.08, 0),
        new THREE.MeshStandardMaterial({
          color: ev.event_type === "moved" ? 0xf43f5e : 0xa855f7,
          emissive: ev.event_type === "moved" ? 0x881337 : 0x581c87,
          roughness: 0.3,
        }),
      );
      oct.position.copy(pos);
      t.eventsGroup.add(oct);
    }

    t.tags = tags;
  }, [scene, showPointCloud, showRooms, showObjects, showRelations, showStructures, selectedEntityUid, selectedRoomUid, highlightedUids]);

  // ── 5. Smooth camera fly-to when an object, room, or QA result is focused ──
  useEffect(() => {
    if (!focusRequest) return;
    const target = worldToThree(focusRequest.x, focusRequest.y, focusRequest.z);
    const r = Math.max(1.8, focusRequest.radius ?? 2.6);
    setCameraMode("perspective");
    startFlyTo(target, new THREE.Vector3(r * 0.8, r * 0.72, r * 0.85), 540);
  }, [focusRequest]);

  const handleCameraPreset = (mode: RoomCameraMode) => {
    setCameraMode(mode);
    if (mode === "topdown") {
      fitOverview(true);
    } else if (mode === "perspective") {
      fitOverview(false);
    } else if (mode === "follow" && threeRef.current?.hasRobotPose) {
      startFlyTo(threeRef.current.robotWorldPos, new THREE.Vector3(2.4, 2.2, 2.6), 420);
    }
  };

  return (
    <div
      style={{
        position: "relative",
        width: "100%",
        height: "100%",
        minHeight: 420,
        borderRadius: 12,
        overflow: "hidden",
        background: "#111318",
        border: "1px solid var(--border-strong)",
      }}
    >
      <div ref={mountRef} style={{ width: "100%", height: "100%" }} />
      <div
        ref={labelsLayerRef}
        style={{
          position: "absolute",
          inset: 0,
          pointerEvents: "none",
          overflow: "hidden",
        }}
      />

      {/* Top-Left Camera Mode Bar */}
      <div
        style={{
          position: "absolute",
          top: 10,
          left: 10,
          display: "flex",
          gap: 6,
          flexWrap: "wrap",
          zIndex: 4,
        }}
      >
        {(
          [
            ["perspective", "3D 透视"],
            ["topdown", "俯视平面"],
            ["follow", "跟随机器人"],
          ] as Array<[RoomCameraMode, string]>
        ).map(([m, label]) => (
          <button
            key={m}
            type="button"
            onClick={() => handleCameraPreset(m)}
            style={{
              padding: "4px 10px",
              borderRadius: 8,
              fontSize: 12,
              fontWeight: 600,
              cursor: "pointer",
              border: cameraMode === m ? "1px solid #f97316" : "1px solid rgba(255,255,255,0.16)",
              background: cameraMode === m ? "rgba(207, 92, 54, 0.9)" : "rgba(17, 20, 28, 0.78)",
              color: "#f8fafc",
              backdropFilter: "blur(6px)",
            }}
          >
            {label}
          </button>
        ))}
        <button
          type="button"
          onClick={() => fitOverview(cameraMode === "topdown")}
          style={{
            padding: "4px 10px",
            borderRadius: 8,
            fontSize: 12,
            fontWeight: 500,
            cursor: "pointer",
            border: "1px solid rgba(255,255,255,0.16)",
            background: "rgba(17, 20, 28, 0.78)",
            color: "#cbd5e1",
            backdropFilter: "blur(6px)",
          }}
        >
          适配全景
        </button>
      </div>

      {/* Top-Right Layer Toggles */}
      <div
        style={{
          position: "absolute",
          top: 10,
          right: 10,
          display: "flex",
          gap: 5,
          flexWrap: "wrap",
          justifyContent: "flex-end",
          zIndex: 4,
        }}
      >
        {(
          [
            ["点云", showPointCloud, () => setShowPointCloud((v) => !v)],
            ["房间", showRooms, () => setShowRooms((v) => !v)],
            ["物体", showObjects, () => setShowObjects((v) => !v)],
            ["关系", showRelations, () => setShowRelations((v) => !v)],
            ["标签", showLabels, () => setShowLabels((v) => !v)],
            ["墙地结构", showStructures, () => setShowStructures((v) => !v)],
          ] as Array<[string, boolean, () => void]>
        ).map(([lbl, active, toggle]) => (
          <button
            key={lbl}
            type="button"
            onClick={toggle}
            style={{
              padding: "4px 9px",
              borderRadius: 8,
              fontSize: 11.5,
              fontWeight: 600,
              cursor: "pointer",
              border: active ? "1px solid rgba(56, 189, 248, 0.65)" : "1px solid rgba(255,255,255,0.14)",
              background: active ? "rgba(14, 116, 144, 0.78)" : "rgba(17, 20, 28, 0.72)",
              color: active ? "#f0f9ff" : "#94a3b8",
              backdropFilter: "blur(6px)",
            }}
          >
            {lbl}
          </button>
        ))}
      </div>

      {/* Bottom-Left Subtle Legend / Controls Hint */}
      <div
        style={{
          position: "absolute",
          bottom: 10,
          left: 10,
          padding: "4px 10px",
          borderRadius: 8,
          background: "rgba(17, 20, 28, 0.76)",
          border: "1px solid rgba(255,255,255,0.1)",
          color: "#94a3b8",
          fontSize: 11,
          display: "flex",
          gap: 10,
          alignItems: "center",
          backdropFilter: "blur(6px)",
          pointerEvents: "none",
        }}
      >
        <span>左键旋转 · 右键平移 · 滚轮缩放 · 点击物体/房间查看论文记忆</span>
        <span style={{ color: "#e2e8f0", fontFamily: "var(--font-mono)" }}>
          {(renderedPoints / 1000).toFixed(1)}k pts
        </span>
      </div>

      {/* Empty State Helper */}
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
          <div style={{ fontSize: 15, fontWeight: 700, color: "#f8fafc" }}>实时 3D 语义房间视图</div>
          <div style={{ fontSize: 12.5, color: "#94a3b8", maxWidth: 380, lineHeight: 1.55 }}>
            在左侧点击「开始虚拟回放」或连接真机 Beni 开启建图，此处将严格按 FM-RAG-Fusion 论文流程实时生长 3D
            点云、房间分区、物体 3D 包围盒、Qwen3-VL 视觉描述与空间关系。
          </div>
        </div>
      )}
    </div>
  );
};
