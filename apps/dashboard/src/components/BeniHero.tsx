import React, { useEffect, useRef, useState } from "react";
import * as THREE from "three";
import { BENI_DIM, BENI_THEMES, createBeniRig } from "../three/beniModel";
import type { ColorMode } from "./ui";

export type BeniHeroScene = "talk" | "drive" | "agent";

interface BeniHeroProps {
  scene: BeniHeroScene;
  colorMode: ColorMode;
  /** Rendered instead of the canvas when WebGL is unavailable. */
  fallback?: React.ReactNode;
}

const STAND_H = 11.2;

/**
 * Small looping 3D portrait of Beni for the onboarding feature pages. One WebGL context is kept
 * alive across pages; `scene` only switches which motion loop plays (talking, driving, looking
 * around), blended so page changes never snap.
 */
export const BeniHero: React.FC<BeniHeroProps> = ({ scene, colorMode, fallback }) => {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const sceneRef = useRef<BeniHeroScene>(scene);
  const colorModeRef = useRef<ColorMode>(colorMode);
  const applyThemeRef = useRef<((mode: ColorMode) => void) | null>(null);
  const [failed, setFailed] = useState(false);

  sceneRef.current = scene;
  colorModeRef.current = colorMode;

  useEffect(() => {
    applyThemeRef.current?.(colorMode);
  }, [colorMode]);

  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;

    let renderer: THREE.WebGLRenderer;
    try {
      renderer = new THREE.WebGLRenderer({ antialias: true, alpha: true, powerPreference: "low-power" });
    } catch {
      setFailed(true);
      return;
    }
    const reduceMotion = window.matchMedia?.("(prefers-reduced-motion: reduce)").matches ?? false;

    const world = new THREE.Scene();
    const camera = new THREE.PerspectiveCamera(30, 1, 0.5, 250);

    renderer.setClearColor(0x000000, 0);
    renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
    renderer.shadowMap.enabled = true;
    renderer.shadowMap.type = THREE.PCFSoftShadowMap;
    renderer.toneMapping = THREE.ACESFilmicToneMapping;
    renderer.toneMappingExposure = 1.08;
    host.appendChild(renderer.domElement);

    const hemi = new THREE.HemisphereLight(0xffffff, 0xd4d4ce, 1.35);
    world.add(hemi);
    const key = new THREE.DirectionalLight(0xfffdf8, 1.75);
    key.position.set(22, 36, 26);
    key.castShadow = true;
    key.shadow.mapSize.set(1024, 1024);
    key.shadow.camera.near = 5;
    key.shadow.camera.far = 90;
    key.shadow.camera.left = -24;
    key.shadow.camera.right = 24;
    key.shadow.camera.top = 24;
    key.shadow.camera.bottom = -24;
    world.add(key);
    const rim = new THREE.DirectionalLight(0x93c5fd, 0.55);
    rim.position.set(-24, 18, -22);
    world.add(rim);

    const shadowMat = new THREE.ShadowMaterial({ color: 0x161920, opacity: 0.14 });
    const floor = new THREE.Mesh(new THREE.CircleGeometry(40, 48), shadowMat);
    floor.rotation.x = -Math.PI / 2;
    floor.receiveShadow = true;
    world.add(floor);

    const rig = createBeniRig();
    world.add(rig.root);

    const applyTheme = (mode: ColorMode) => {
      const dark = mode === "dark";
      rig.setColors(BENI_THEMES.white);
      hemi.intensity = dark ? 0.95 : 1.35;
      key.intensity = dark ? 1.45 : 1.75;
      shadowMat.opacity = dark ? 0.34 : 0.14;
    };
    applyTheme(colorModeRef.current);
    applyThemeRef.current = applyTheme;

    const resize = () => {
      const w = host.clientWidth || 320;
      const h = host.clientHeight || 200;
      renderer.setSize(w, h);
      camera.aspect = w / h;
      // Narrow phone heroes are closer to square: pull back so ears and wheels stay in frame.
      const pull = 1.24 * (camera.aspect < 1.5 ? Math.min(1.3, 1.5 / Math.max(0.8, camera.aspect)) : 1);
      camera.position.set(24 * pull, 16 * pull, 40 * pull);
      camera.lookAt(0, 11.2, 0);
      camera.updateProjectionMatrix();
    };
    resize();
    const ro = new ResizeObserver(resize);
    ro.observe(host);

    // Per-scene weights, eased toward the active scene so switching pages cross-fades the motion.
    const weight: Record<BeniHeroScene, number> = { talk: 0, drive: 0, agent: 0 };
    weight[sceneRef.current] = 1;
    let wheel = 0;
    let rafId = 0;
    let disposed = false;
    let last = performance.now();

    const frame = (now: number) => {
      if (disposed) return;
      const dt = Math.max(0.001, Math.min(0.05, (now - last) / 1000));
      last = now;
      const t = now / 1000;
      const ease = 1 - Math.exp(-dt * 5);
      (Object.keys(weight) as BeniHeroScene[]).forEach((k) => {
        weight[k] += ((sceneRef.current === k ? 1 : 0) - weight[k]) * ease;
      });
      const { talk, drive, agent } = weight;

      // talk: gentle nod and lively ears, as if mid-sentence
      const speak = Math.sin(t * 13) * (0.5 + 0.5 * Math.sin(t * 2.3));
      // drive: rolling forward with a slow weave
      const weave = Math.sin(t * 1.1);
      wheel += dt * 7.5 * drive;
      // agent: rises from a crouch, then scans left and right before acting
      const rise = 0.5 - 0.5 * Math.cos(t * 0.9);
      const scan = Math.sin(t * 1.3);

      const h = STAND_H + talk * Math.sin(t * 2.1) * 0.25 + agent * (rise - 1) * (STAND_H - BENI_DIM.BELLY_H - 0.6);
      const pitch = 0.04 + talk * Math.sin(t * 2.6) * 0.035 + drive * 0.1 + agent * 0.02;
      const roll = drive * weave * 0.07;
      rig.stance({ h, pitch, roll, swing: 0 });
      rig.spin(wheel, wheel + drive * weave * 0.6);
      rig.headYaw.rotation.y = agent * scan * 0.55 + talk * Math.sin(t * 0.7) * 0.12;
      rig.headTilt.rotation.x = -pitch * 0.45 + talk * Math.sin(t * 2.6) * 0.05;
      rig.root.rotation.y = -0.35 + drive * weave * 0.35 + agent * 0.15;

      const earWobble = talk * speak * 0.16 + agent * Math.max(0, scan) * 0.12;
      rig.ears[0].rotation.x = rig.EAR_REST + earWobble;
      rig.ears[1].rotation.x = rig.EAR_REST - earWobble + agent * 0.08;
      rig.setEyes(t % 4.6 > 4.48 ? 0.1 : 1);

      rig.update(camera);
      renderer.render(world, camera);
      if (!reduceMotion) rafId = requestAnimationFrame(frame);
    };
    rafId = requestAnimationFrame(frame);

    const onVisibility = () => {
      if (document.hidden) {
        cancelAnimationFrame(rafId);
        rafId = 0;
      } else if (!disposed && rafId === 0 && !reduceMotion) {
        last = performance.now();
        rafId = requestAnimationFrame(frame);
      }
    };
    document.addEventListener("visibilitychange", onVisibility);

    return () => {
      disposed = true;
      cancelAnimationFrame(rafId);
      document.removeEventListener("visibilitychange", onVisibility);
      ro.disconnect();
      applyThemeRef.current = null;
      rig.dispose();
      floor.geometry.dispose();
      shadowMat.dispose();
      renderer.dispose();
      renderer.domElement.remove();
    };
  }, []);

  if (failed) return <>{fallback}</>;
  return <div ref={hostRef} className="onb-beni" aria-hidden="true" />;
};
