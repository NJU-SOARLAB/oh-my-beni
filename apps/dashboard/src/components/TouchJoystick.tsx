import React, { useCallback, useEffect, useRef, useState } from "react";
import { triggerHaptic } from "../platformBridge";

export interface StickVector {
  /** Horizontal axis in `-1..1` (negative = left, positive = right). */
  x: number;
  /** Vertical axis in `-1..1` (positive = up / forward, negative = down / backward). */
  y: number;
}

interface TouchJoystickProps {
  label: string;
  sublabel?: string;
  axisLabels?: { up: string; down: string; left: string; right: string };
  disabled?: boolean;
  /** `deck` integrates into the light/dark driving panel; `hud` renders as translucent glass over live video. */
  variant?: "deck" | "hud";
  /** Outer diameter in CSS pixels. */
  size?: number;
  /** Circular radial deadzone in `0..0.3`. */
  deadzone?: number;
  /** Set true when rendered inside a CSS `rotate(90deg)` landscape container on a portrait phone. */
  rotated90?: boolean;
  /** Called immediately whenever the normalized analog vector changes (including zero on release). */
  onChange: (vec: StickVector) => void;
  /** Optional callback fired on initial touch grab (e.g. to remind user if robot is stowed). */
  onGrab?: () => void;
}

const RESPONSE_GAMMA = 1.18;

function applyDeadzoneCurve(nx: number, ny: number, deadzone: number): StickVector {
  const mag = Math.hypot(nx, ny);
  if (mag <= deadzone) return { x: 0, y: 0 };
  const clamped = Math.min(1, mag);
  const scaled = Math.pow((clamped - deadzone) / (1 - deadzone), RESPONSE_GAMMA);
  const k = scaled / mag;
  return {
    x: Math.max(-1, Math.min(1, nx * k)),
    y: Math.max(-1, Math.min(1, ny * k)),
  };
}

/**
 * Multi-touch analog virtual joystick with independent `pointerId` capture.
 * Uses direct DOM transforms on the thumb puck for smooth 60 fps tracking while feeding
 * normalized `-1..1` vectors into the parent's 10 Hz `JoystickIntent` loop.
 */
export const TouchJoystick: React.FC<TouchJoystickProps> = ({
  label,
  sublabel,
  axisLabels,
  disabled = false,
  variant = "deck",
  size = 132,
  deadzone = 0.08,
  rotated90 = false,
  onChange,
  onGrab,
}) => {
  const baseRef = useRef<HTMLDivElement | null>(null);
  const knobRef = useRef<HTMLDivElement | null>(null);
  const pointerIdRef = useRef<number | null>(null);
  const lastEventAtRef = useRef<number>(0);
  const centerRef = useRef<{ x: number; y: number; maxR: number }>({ x: 0, y: 0, maxR: 40 });
  const lastVecRef = useRef<StickVector>({ x: 0, y: 0 });
  const crossedEdgeRef = useRef(false);
  const onChangeRef = useRef(onChange);
  onChangeRef.current = onChange;
  const onGrabRef = useRef(onGrab);
  onGrabRef.current = onGrab;

  const [active, setActive] = useState(false);

  const knobSize = Math.round(size * 0.42);
  const maxTravel = Math.max(24, (size - knobSize) * 0.52);

  const setKnobOffset = useCallback((dx: number, dy: number) => {
    const el = knobRef.current;
    if (el) {
      el.style.transform = `translate3d(${dx.toFixed(1)}px, ${dy.toFixed(1)}px, 0)`;
    }
  }, []);

  const resetStick = useCallback(() => {
    const wasActive =
      pointerIdRef.current !== null || lastVecRef.current.x !== 0 || lastVecRef.current.y !== 0;
    pointerIdRef.current = null;
    lastEventAtRef.current = 0;
    crossedEdgeRef.current = false;
    setKnobOffset(0, 0);
    setActive(false);
    if (wasActive) {
      lastVecRef.current = { x: 0, y: 0 };
      onChangeRef.current({ x: 0, y: 0 });
    }
  }, [setKnobOffset]);

  useEffect(() => {
    if (disabled) resetStick();
  }, [disabled, resetStick]);

  const updateFromClient = useCallback(
    (clientX: number, clientY: number) => {
      const { x: cx, y: cy, maxR } = centerRef.current;
      const vx = clientX - cx;
      const vy = clientY - cy;
      // When inside a CSS `rotate(90deg)` (CW) overlay on a portrait phone:
      // visual right (+dx) = physical down (+vy), visual down (+dy) = physical left (-vx).
      let dx = rotated90 ? vy : vx;
      let dy = rotated90 ? -vx : vy;
      const dist = Math.hypot(dx, dy);
      if (dist > maxR) {
        const ratio = maxR / dist;
        dx *= ratio;
        dy *= ratio;
        if (!crossedEdgeRef.current) {
          crossedEdgeRef.current = true;
          triggerHaptic("light");
        }
      } else if (dist < maxR * 0.82) {
        crossedEdgeRef.current = false;
      }

      setKnobOffset(dx, dy);
      const nx = dx / maxR;
      // Screen Y grows downward; invert so pushing thumb up yields positive forward/pitch
      const ny = -dy / maxR;
      const vec = applyDeadzoneCurve(nx, ny, deadzone);
      lastVecRef.current = vec;
      onChangeRef.current(vec);
    },
    [deadzone, rotated90, setKnobOffset],
  );

  // Bulletproof global release guard for iOS WKWebView multi-touch:
  // `setPointerCapture` on iOS WebKit can drop `pointerup`/`lostpointercapture` when a thumb
  // slides onto screen edges, home indicator, or overlapping buttons. Capture-phase window
  // listeners + zero-touches fallback guarantee a joystick can NEVER stay stuck after release.
  useEffect(() => {
    const onWindowPointerMove = (e: PointerEvent) => {
      if (pointerIdRef.current !== e.pointerId) return;
      lastEventAtRef.current = Date.now();
      updateFromClient(e.clientX, e.clientY);
    };
    const onWindowPointerEnd = (e: PointerEvent) => {
      if (pointerIdRef.current !== e.pointerId) return;
      resetStick();
    };
    const onWindowTouchEnd = (e: TouchEvent) => {
      if (pointerIdRef.current === null) return;
      if (e.touches.length === 0) {
        resetStick();
      }
    };
    const onHide = () => {
      if (document.hidden) resetStick();
    };
    window.addEventListener("pointermove", onWindowPointerMove, { capture: true, passive: true });
    window.addEventListener("pointerup", onWindowPointerEnd, { capture: true });
    window.addEventListener("pointercancel", onWindowPointerEnd, { capture: true });
    window.addEventListener("touchend", onWindowTouchEnd, { capture: true, passive: true });
    window.addEventListener("touchcancel", onWindowTouchEnd, { capture: true, passive: true });
    window.addEventListener("blur", resetStick);
    document.addEventListener("visibilitychange", onHide);
    return () => {
      window.removeEventListener("pointermove", onWindowPointerMove, { capture: true });
      window.removeEventListener("pointerup", onWindowPointerEnd, { capture: true });
      window.removeEventListener("pointercancel", onWindowPointerEnd, { capture: true });
      window.removeEventListener("touchend", onWindowTouchEnd, { capture: true });
      window.removeEventListener("touchcancel", onWindowTouchEnd, { capture: true });
      window.removeEventListener("blur", resetStick);
      document.removeEventListener("visibilitychange", onHide);
      resetStick();
    };
  }, [resetStick, updateFromClient]);

  const handlePointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (disabled) return;
    if (e.pointerType === "mouse" && e.button !== 0) return;
    // Recover cleanly if a previous pointer was orphaned by an OS gesture
    if (pointerIdRef.current !== null && pointerIdRef.current !== e.pointerId) {
      if (Date.now() - lastEventAtRef.current < 800) return;
      resetStick();
    }
    e.stopPropagation();

    const base = baseRef.current;
    if (!base) return;
    const rect = base.getBoundingClientRect();
    centerRef.current = {
      x: rect.left + rect.width / 2,
      y: rect.top + rect.height / 2,
      maxR: maxTravel,
    };
    pointerIdRef.current = e.pointerId;
    lastEventAtRef.current = Date.now();
    try {
      e.currentTarget.setPointerCapture(e.pointerId);
    } catch {
      // ignore pointer capture issues on exotic browsers
    }
    setActive(true);
    triggerHaptic("light");
    onGrabRef.current?.();
    updateFromClient(e.clientX, e.clientY);
  };

  const handlePointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    if (pointerIdRef.current !== e.pointerId) return;
    e.stopPropagation();
    lastEventAtRef.current = Date.now();
    updateFromClient(e.clientX, e.clientY);
  };

  const handlePointerEnd = (e: React.PointerEvent<HTMLDivElement>) => {
    if (pointerIdRef.current !== e.pointerId) return;
    e.stopPropagation();
    try {
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
    } catch {
      // ignore
    }
    resetStick();
  };

  return (
    <div
      className={`touch-stick-wrap variant-${variant} ${disabled ? "is-disabled" : ""} ${active ? "is-active" : ""}`}
      onContextMenu={(e) => e.preventDefault()}
    >
      <div
        ref={baseRef}
        role="application"
        aria-label={`${label}${sublabel ? `（${sublabel}）` : ""}`}
        aria-disabled={disabled || undefined}
        className={`touch-stick-base ${active ? "is-active" : ""}`}
        style={{ width: size, height: size }}
        onPointerDown={handlePointerDown}
        onPointerMove={handlePointerMove}
        onPointerUp={handlePointerEnd}
        onPointerCancel={handlePointerEnd}
        onLostPointerCapture={handlePointerEnd}
      >
        <div className="touch-stick-ring" aria-hidden="true" />
        <div className="touch-stick-cross" aria-hidden="true" />
        {axisLabels && (
          <>
            <span className="touch-stick-dir up" aria-hidden="true">
              {axisLabels.up}
            </span>
            <span className="touch-stick-dir down" aria-hidden="true">
              {axisLabels.down}
            </span>
            <span className="touch-stick-dir left" aria-hidden="true">
              {axisLabels.left}
            </span>
            <span className="touch-stick-dir right" aria-hidden="true">
              {axisLabels.right}
            </span>
          </>
        )}
        <div
          ref={knobRef}
          className={`touch-stick-knob ${active ? "is-active" : ""}`}
          style={{ width: knobSize, height: knobSize }}
          aria-hidden="true"
        >
          <span className="touch-stick-knob-dot" />
        </div>
      </div>

      <div className="touch-stick-meta">
        <span className="touch-stick-label">{label}</span>
        {sublabel && <span className="touch-stick-sub">{sublabel}</span>}
      </div>
    </div>
  );
};
