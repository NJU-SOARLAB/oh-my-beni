import { t } from "../i18n";
import { useEffect, useRef, useState } from "react";

export interface NativeGamepadSnapshot {
  connected: boolean;
  id: string;
  source?: "native" | "web";
  lx: number; // -1 left .. +1 right
  ly: number; // -1 back .. +1 forward
  rx: number; // -1 left .. +1 right
  ry: number; // -1 down .. +1 up
  lt: number; // 0 .. 1
  rt: number; // 0 .. 1
  a: boolean;
  b: boolean;
  x: boolean;
  y: boolean;
  lb: boolean;
  rb: boolean;
  dpadUp: boolean;
  dpadDown: boolean;
  dpadLeft: boolean;
  dpadRight: boolean;
  menu: boolean;
  ts?: number;
}

export interface GamepadDriveVector {
  forward: number;
  turn: number;
  gimbal_yaw: number;
  pitch: number;
  boost: boolean;
  fine: boolean;
  active: boolean;
}

export interface GamepadActionCallbacks {
  onStepUp?: () => void;
  onStepDown?: () => void;
  onCycleView?: (dir: 1 | -1) => void;
  onTogglePreview?: () => void;
  onEmergencyStop?: () => void;
}

const ZERO_VECTOR: GamepadDriveVector = {
  forward: 0,
  turn: 0,
  gimbal_yaw: 0,
  pitch: 0,
  boost: false,
  fine: false,
  active: false,
};

const STICK_DEADZONE = 0.12;
const FINE_SCALE = 0.45;
const TRIGGER_THRESHOLD = 0.35;

/** Apply deadzone + gentle cubic response curve for smooth slow/fast analog control. */
export function shapeStickAxis(raw: number, deadzone = STICK_DEADZONE): number {
  if (!Number.isFinite(raw)) return 0;
  const clamped = Math.max(-1, Math.min(1, raw));
  const mag = Math.abs(clamped);
  if (mag <= deadzone) return 0;
  const norm = (mag - deadzone) / (1 - deadzone);
  const curved = 0.65 * norm + 0.35 * norm * norm * norm;
  return Math.sign(clamped) * Math.min(1, curved);
}

function btnPressed(b: GamepadButton | undefined): boolean {
  if (!b) return false;
  return Boolean(b.pressed || b.value > 0.5);
}

function btnValue(b: GamepadButton | undefined): number {
  if (!b) return 0;
  return typeof b.value === "number" ? Math.max(0, Math.min(1, b.value)) : b.pressed ? 1 : 0;
}

function readWebGamepad(): NativeGamepadSnapshot | null {
  if (typeof navigator === "undefined" || typeof navigator.getGamepads !== "function") return null;
  let pads: (Gamepad | null)[];
  try {
    pads = Array.from(navigator.getGamepads() ?? []);
  } catch {
    return null;
  }
  const gp = pads.find((p): p is Gamepad => Boolean(p && p.connected));
  if (!gp) return null;
  const ax = gp.axes ?? [];
  const bt = gp.buttons ?? [];
  // Standard mapping (Xbox / DualSense / Switch Pro / 8BitDo):
  // axes[0]=LX, axes[1]=LY (Web Gamepad API: -1 is UP -> negate so +1 is forward)
  // axes[2]=RX, axes[3]=RY (-1 is UP -> negate so +1 is pitch up)
  return {
    connected: true,
    id: gp.id || "Gamepad",
    source: "web",
    lx: ax[0] ?? 0,
    ly: -(ax[1] ?? 0),
    rx: ax[2] ?? 0,
    ry: -(ax[3] ?? 0),
    lt: btnValue(bt[6]),
    rt: btnValue(bt[7]),
    a: btnPressed(bt[0]),
    b: btnPressed(bt[1]),
    x: btnPressed(bt[2]),
    y: btnPressed(bt[3]),
    lb: btnPressed(bt[4]),
    rb: btnPressed(bt[5]),
    dpadUp: btnPressed(bt[12]),
    dpadDown: btnPressed(bt[13]),
    dpadLeft: btnPressed(bt[14]),
    dpadRight: btnPressed(bt[15]),
    menu: btnPressed(bt[9]),
  };
}

function readNativeGamepad(): NativeGamepadSnapshot | null {
  const native = (window as unknown as {
    __OHMYBENI_NATIVE__?: { gamepad?: NativeGamepadSnapshot | null };
  }).__OHMYBENI_NATIVE__;
  const gp = native?.gamepad;
  if (!gp || !gp.connected) return null;
  return gp;
}

function shortControllerLabel(rawId: string): string {
  const s = rawId.trim();
  if (!s) return t("手柄", "Gamepad");
  if (/dualsense|ps5/i.test(s)) return "DualSense";
  if (/dualshock|ps4/i.test(s)) return "DualShock";
  if (/xbox/i.test(s)) return t("Xbox 手柄", "Xbox controller");
  if (/switch|pro controller|joy-con/i.test(s)) return t("Switch 手柄", "Switch controller");
  if (/8bitdo/i.test(s)) return "8BitDo";
  // Strip verbose USB VID/PID suffixes like "(STANDARD GAMEPAD Vendor: 045e Product: ...)"
  const clean = s.replace(/\s*\([^)]*\)\s*/g, " ").trim();
  return clean.length > 16 ? `${clean.slice(0, 15)}…` : clean || t("手柄", "Gamepad");
}

export function useGamepadDrive(enabled: boolean, actions?: GamepadActionCallbacks) {
  const [connected, setConnected] = useState(false);
  const [name, setName] = useState<string | null>(null);
  const [source, setSource] = useState<"native" | "web" | null>(null);
  const [active, setActive] = useState(false);

  const vectorRef = useRef<GamepadDriveVector>({ ...ZERO_VECTOR });
  const actionsRef = useRef<GamepadActionCallbacks | undefined>(actions);
  actionsRef.current = actions;
  const enabledRef = useRef(enabled);
  enabledRef.current = enabled;

  useEffect(() => {
    let rafId = 0;
    let disposed = false;
    let lastConnected = false;
    let lastName: string | null = null;
    let lastSource: "native" | "web" | null = null;
    let lastActive = false;

    const prevBtns = {
      a: false,
      b: false,
      x: false,
      y: false,
      dpadUp: false,
      dpadDown: false,
      dpadLeft: false,
      dpadRight: false,
      menu: false,
    };

    const clearState = () => {
      vectorRef.current = { ...ZERO_VECTOR };
      if (lastActive) {
        lastActive = false;
        setActive(false);
      }
      prevBtns.a = false;
      prevBtns.b = false;
      prevBtns.x = false;
      prevBtns.y = false;
      prevBtns.dpadUp = false;
      prevBtns.dpadDown = false;
      prevBtns.dpadLeft = false;
      prevBtns.dpadRight = false;
      prevBtns.menu = false;
    };

    const tick = () => {
      if (disposed) return;
      rafId = window.requestAnimationFrame(tick);

      // Prefer native Apple GameController.framework bridge when present, else standard Web Gamepad API
      const snap = readNativeGamepad() ?? readWebGamepad();
      const isConn = Boolean(snap?.connected);
      const nextName = snap ? shortControllerLabel(snap.id) : null;
      const nextSrc: "native" | "web" | null = snap ? snap.source ?? "web" : null;

      if (isConn !== lastConnected || nextName !== lastName || nextSrc !== lastSource) {
        lastConnected = isConn;
        lastName = nextName;
        lastSource = nextSrc;
        setConnected(isConn);
        setName(nextName);
        setSource(nextSrc);
      }

      if (!snap || !isConn || document.hidden) {
        clearState();
        return;
      }

      const fine = snap.lb || snap.lt > TRIGGER_THRESHOLD;
      const boost = !fine && (snap.rb || snap.rt > TRIGGER_THRESHOLD);
      const scale = fine ? FINE_SCALE : 1.0;

      const lx = shapeStickAxis(snap.lx) * scale;
      const ly = shapeStickAxis(snap.ly) * scale;
      const rx = shapeStickAxis(snap.rx) * scale;
      const ry = shapeStickAxis(snap.ry) * scale;

      const turn = Math.abs(rx) > 0.05 && Math.abs(lx) <= 0.05 ? rx : lx;
      const isMoving = lx !== 0 || ly !== 0 || rx !== 0 || ry !== 0;

      if (enabledRef.current) {
        vectorRef.current = {
          forward: ly,
          turn,
          gimbal_yaw: rx,
          pitch: ry,
          boost,
          fine,
          active: isMoving,
        };
      } else {
        vectorRef.current = { ...ZERO_VECTOR };
      }

      if (isMoving !== lastActive) {
        lastActive = isMoving;
        setActive(isMoving);
      }

      // Edge-triggered button actions (only fire when driving is enabled or view/preview switch is requested)
      const rising = (cur: boolean, prev: boolean) => cur && !prev;
      const cb = actionsRef.current;
      if (cb) {
        if (enabledRef.current) {
          if (rising(snap.a, prevBtns.a) || rising(snap.dpadUp, prevBtns.dpadUp)) {
            cb.onStepUp?.();
          }
          if (rising(snap.b, prevBtns.b) || rising(snap.dpadDown, prevBtns.dpadDown)) {
            cb.onStepDown?.();
          }
          if (rising(snap.menu, prevBtns.menu)) {
            cb.onEmergencyStop?.();
          }
        }
        if (rising(snap.y, prevBtns.y) || rising(snap.dpadRight, prevBtns.dpadRight)) {
          cb.onCycleView?.(1);
        }
        if (rising(snap.dpadLeft, prevBtns.dpadLeft)) {
          cb.onCycleView?.(-1);
        }
        if (rising(snap.x, prevBtns.x)) {
          cb.onTogglePreview?.();
        }
      }

      prevBtns.a = snap.a;
      prevBtns.b = snap.b;
      prevBtns.x = snap.x;
      prevBtns.y = snap.y;
      prevBtns.dpadUp = snap.dpadUp;
      prevBtns.dpadDown = snap.dpadDown;
      prevBtns.dpadLeft = snap.dpadLeft;
      prevBtns.dpadRight = snap.dpadRight;
      prevBtns.menu = snap.menu;
    };

    const onGamepadChange = () => {
      // Immediate wake when browser fires gamepadconnected / gamepaddisconnected
      if (!disposed && rafId === 0) rafId = window.requestAnimationFrame(tick);
    };

    window.addEventListener("gamepadconnected", onGamepadChange);
    window.addEventListener("gamepaddisconnected", onGamepadChange);
    rafId = window.requestAnimationFrame(tick);

    return () => {
      disposed = true;
      window.cancelAnimationFrame(rafId);
      window.removeEventListener("gamepadconnected", onGamepadChange);
      window.removeEventListener("gamepaddisconnected", onGamepadChange);
      clearState();
    };
  }, []);

  return {
    gamepadConnected: connected,
    gamepadName: name,
    gamepadSource: source,
    gamepadActive: active,
    gamepadVectorRef: vectorRef,
  };
}
