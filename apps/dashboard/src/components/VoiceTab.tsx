import { t, fmt } from "../i18n";
import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import {
  apiRequest,
  ignoredVoiceRecordingMessage,
  HEIGHT_CROUCH,
  HEIGHT_STAND,
  type DashboardSnapshot,
  type DshStatusSnapshot,
  type JoystickIntent,
  type OmniPublicStatus,
  type StandRequest,
  type UiRole,
} from "../api";
import { useGamepadDrive } from "../hooks/useGamepadDrive";
import type { HandsFreeVoiceState } from "../hooks/useHandsFreeVoice";
import type { VoiceQuickMicController } from "../hooks/useVoiceQuickMic";
import {
  requestOrientationLock,
  triggerHaptic,
  useMobilePrefs,
  useViewportProfile,
} from "../platformBridge";
import { AgentConsole } from "./AgentConsole";
import { Beni3DViewport } from "./Beni3DViewport";
import { LedRing } from "./LedRing";
import { LiveCameraView } from "./LiveCameraView";
import { TouchJoystick, type StickVector } from "./TouchJoystick";
import { VideoQualityPopoverButton } from "./VideoQualityControl";
import { Icon, Segmented, StatusDot, type ColorMode } from "./ui";

interface VoiceTabProps {
  snap: DashboardSnapshot;
  role: UiRole;
  colorMode: ColorMode;
  demoMode: boolean;
  omni: OmniPublicStatus | null;
  onOmniChange: (next: OmniPublicStatus) => void;
  handsFree: HandsFreeVoiceState;
  quickMic?: VoiceQuickMicController;
  phonePane?: "drive" | "agent";
  onPhonePaneChange?: (next: "drive" | "agent") => void;
  dshStatus: DshStatusSnapshot | null;
  onDshStatusChange: (next: DshStatusSnapshot) => void;
  onOpenFullAgent: (sessionId?: string | null) => void;
  onOpenDshSettings: () => void;
  onOpenVoiceSettings: () => void;
  onActiveSessionChange?: (sessionId: string | null) => void;
  notify: (msg: string) => void;
  onOpenSettings?: () => void;
  onTriggerEstop?: () => void;
  onToggleSafetyLock?: () => void;
  safetyBusy?: boolean;
}

interface BrowserSpeechRecognition {
  lang: string;
  interimResults: boolean;
  continuous: boolean;
  onresult: ((ev: { results: ArrayLike<ArrayLike<{ transcript: string }>> }) => void) | null;
  onerror: ((ev: { error: string }) => void) | null;
  onend: (() => void) | null;
  start(): void;
  stop(): void;
}

type CameraId = "main" | "stereo";
/** Hero stage content: one of the two cameras, or the full-stage 3D digital twin. */
type StageView = CameraId | "3d";
type PanelTab = "mode" | "led" | "speaker";

/** 3-step posture ladder: Space climbs (stowed → crouch → stand → jump), C descends. */
type PostureState = "stowed" | "crouch" | "stand";
const POSTURE_ORDER: Record<PostureState, number> = { stowed: 0, crouch: 1, stand: 2 };

/** How long an optimistic posture tap outranks live telemetry, so rapid taps chain crisply. */
const POSTURE_GRACE_MS = 1400;
const INTENT_PERIOD_MS = 50;
/** On-screen keycaps drive gentler than the physical keyboard. */
const POINTER_DRIVE_SCALE = 0.6;

const MOVE_KEYS = new Set(["KeyW", "KeyA", "KeyS", "KeyD"]);
const HOLD_KEYS = new Set([...MOVE_KEYS, "KeyI", "KeyJ", "KeyK", "KeyL", "Shift"]);
const TAP_KEYS = new Set(["Space", "KeyC", "KeyR"]);

const JUMP_LOCKED_MSG = t("安全锁开启中，已限制跳跃（点击顶栏「安全锁」解锁后可跳）", "The safety lock disables jumping. Unlock it in the top bar to jump.");
const STOWED_DRIVE_MSG = t("按 Space / 手柄 A 从收纳启动站起", "Press Space or gamepad A to stand up from the stowed position");
const GAMEPAD_LEGEND_MSG =
  t("手柄：左摇杆移动 · 右摇杆云台/转向 · A/↑ 起跳 · B/↓ 蹲趴 · RT/RB 加速 · LT/LB 慢速 · Y 切视角 · X 预览 · Menu 急停", "Gamepad: left stick to drive, right stick to aim or turn, A/↑ to jump, B/↓ to crouch, RT/RB to boost, LT/LB to slow down, Y to change view, X for preview, Menu for emergency stop");

function normalizeKey(code: string): string {
  if (code === "ShiftLeft" || code === "ShiftRight") return "Shift";
  if (code === "ArrowUp") return "KeyW";
  if (code === "ArrowDown") return "KeyS";
  if (code === "ArrowLeft") return "KeyA";
  if (code === "ArrowRight") return "KeyD";
  return code;
}

function isTypingTarget(target: EventTarget | null): boolean {
  const el = target as HTMLElement | null;
  const tag = el?.tagName;
  return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || Boolean(el?.isContentEditable);
}

function hasOpenModal(): boolean {
  return Boolean(document.querySelector('[role="dialog"], .modal-backdrop'));
}

function postureFromSnap(snap: DashboardSnapshot): PostureState {
  if (Number(snap.joystick.islock) === 1) return "stowed";
  const h = Number(snap.joystick.fields.height);
  return Number.isFinite(h) && h < (HEIGHT_CROUCH + HEIGHT_STAND) / 2 ? "crouch" : "stand";
}

const POSTURE_REQUEST: Record<PostureState, StandRequest> = {
  stowed: { stand: false },
  crouch: { stand: true, height: HEIGHT_CROUCH },
  stand: { stand: true, height: HEIGHT_STAND },
};

interface MissionPreset {
  id: "manual" | "spotlight" | "follow" | "dock";
  label: string;
  caption: string;
  /** Uppercase tag shown in the on-screen display. */
  osd: string;
  title: string;
  mission_id: number;
  sub_mode: number;
  extra?: Record<string, number>;
  ok: string;
}

const MISSIONS: MissionPreset[] = [
  {
    id: "manual",
    label: "Manual",
    caption: t("手动驾驶", "Manual drive"),
    osd: "MANUAL",
    title: t("Camera / Manual 手动驾驶（使用下方驾驶模式与控制方向）", "Camera / Manual drive (set the drive mode and orientation below)"),
    mission_id: 1,
    sub_mode: 0,
    ok: t("已切换到 Camera / Manual 驾驶模式", "Switched to Camera / Manual drive"),
  },
  {
    id: "spotlight",
    label: "Spotlight",
    caption: t("目标跟随", "Target tracking"),
    osd: "SPOTLIGHT",
    title: t("Spotlight 目标锁定", "Spotlight target lock"),
    mission_id: 1,
    sub_mode: 1,
    ok: t("已切换到 Spotlight 目标锁定", "Switched to Spotlight target lock"),
  },
  {
    id: "follow",
    label: "Follow",
    caption: t("跟随行进", "Follow"),
    osd: "FOLLOW",
    title: t("Follow 智能跟随（1.8 m）", "Smart Follow (1.8 m)"),
    mission_id: 1,
    sub_mode: 2,
    extra: { follow_distance_m: 1.8 },
    ok: t("已切换到 Follow 智能跟随", "Switched to smart follow"),
  },
  {
    id: "dock",
    label: t("回充", "Return to dock"),
    caption: t("返回充电", "Return to charge"),
    osd: "DOCK",
    title: t("Pet 自动回充", "Pet auto-docking"),
    mission_id: 3,
    sub_mode: 2,
    ok: t("已发送 Pet 自动回充指令", "Sent the auto-dock command"),
  },
];

const GLYPHS = {
  keyboard: (
    <>
      <rect x="2" y="6" width="20" height="12" rx="2.5" />
      <path d="M6 10h.01M10 10h.01M14 10h.01M18 10h.01M7.5 14h9" />
    </>
  ),
  bolt: <path d="M13 2 4 14h7l-1 8 9-12h-7l1-8Z" />,
  lock: (
    <>
      <rect x="4" y="11" width="16" height="10" rx="2.5" />
      <path d="M8 11V7a4 4 0 0 1 8 0v4" />
    </>
  ),
  unlock: (
    <>
      <rect x="4" y="11" width="16" height="10" rx="2.5" />
      <path d="M8 11V7a4 4 0 0 1 7.6-1.7" />
    </>
  ),
  jump: <path d="m7 11 5-5 5 5M7 18l5-5 5 5" />,
  chevron: <path d="m6 9 6 6 6-6" />,
  camera: (
    <>
      <rect x="2" y="6" width="14" height="12" rx="2.5" />
      <path d="m16 10.5 6-3.5v10l-6-3.5" />
    </>
  ),
  stereo: (
    <>
      <rect x="2" y="7" width="20" height="10" rx="3" />
      <circle cx="8" cy="12" r="2.2" />
      <circle cx="16" cy="12" r="2.2" />
    </>
  ),
  cube: (
    <>
      <path d="M12 2.5 3.5 7v10L12 21.5 20.5 17V7L12 2.5Z" />
      <path d="M3.5 7 12 11.5 20.5 7M12 11.5v10" />
    </>
  ),
  maximize: <path d="M8 3H3v5M16 3h5v5M8 21H3v-5M16 21h5v-5" />,
  minimize: <path d="M3 8h5V3M21 8h-5V3M3 16h5v5M21 16h-5v5" />,
  expand: <path d="M15 3h6v6M9 21H3v-6M21 3l-7 7M3 21l7-7" />,
  signal: <path d="M4 20v-3M9 20v-7M14 20V9M19 20V4" />,
  battery: (
    <>
      <rect x="2" y="7" width="17" height="10" rx="2.5" />
      <path d="M22 11v2" />
      <path d="M6 10.5v3M9.5 10.5v3" />
    </>
  ),
  radar: (
    <>
      <circle cx="12" cy="12" r="2" />
      <path d="M7.8 16.2a6 6 0 0 1 0-8.4M16.2 7.8a6 6 0 0 1 0 8.4M4.9 19.1a10 10 0 0 1 0-14.2M19.1 4.9a10 10 0 0 1 0 14.2" />
    </>
  ),
  gauge: (
    <>
      <path d="M4.5 17a8.5 8.5 0 1 1 15 0" />
      <path d="m12 13 3.5-4" />
    </>
  ),
  rotate: (
    <>
      <path d="M20 12a8 8 0 1 1-2.6-5.9" />
      <path d="M20 4v4.5h-4.5" />
    </>
  ),
  pin: (
    <>
      <path d="M12 21s6.5-5.4 6.5-10.5a6.5 6.5 0 0 0-13 0C5.5 15.6 12 21 12 21Z" />
      <circle cx="12" cy="10.5" r="2.2" />
    </>
  ),
  fitFill: (
    <>
      <rect x="3" y="5" width="18" height="14" rx="2" />
      <path d="M7 12h10M14.5 9.5 17 12l-2.5 2.5M9.5 9.5 7 12l2.5 2.5" />
    </>
  ),
  fitContain: (
    <>
      <rect x="3" y="5" width="18" height="14" rx="2" />
      <rect x="7" y="7.5" width="10" height="9" rx="1" />
    </>
  ),
};

const Glyph: React.FC<{ name: keyof typeof GLYPHS; size?: number }> = ({ name, size = 14 }) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 24 24"
    fill="none"
    stroke="currentColor"
    strokeWidth={2.1}
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
  >
    {GLYPHS[name]}
  </svg>
);

/** Tiny wheel-legged silhouette whose body height mirrors the posture rung it labels. */
const PostureGlyph: React.FC<{ posture: PostureState }> = ({ posture }) => {
  const bodyY = posture === "stowed" ? 11 : posture === "crouch" ? 8 : 4.5;
  return (
    <svg
      width={15}
      height={15}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={2}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <rect x="5.5" y={bodyY} width="13" height="6.5" rx="2.2" />
      {posture !== "stowed" && <path d={`M8 ${bodyY + 6.5} 7 18M16 ${bodyY + 6.5} 17 18`} />}
      <circle cx="7" cy="19.3" r="1.9" />
      <circle cx="17" cy="19.3" r="1.9" />
    </svg>
  );
};

const POSTURE_OSD: Record<PostureState, string> = { stowed: "STOWED", crouch: "CROUCH", stand: "STAND" };

/** Frames lost to `object-fit: cover` below this fraction are worth a full-bleed hero; beyond it we letterbox. */
const MAX_COVER_CROP = 0.12;

const finite = (n: number, fallback = 0) => (Number.isFinite(n) ? n : fallback);
const radToDeg = (rad: number) => (rad * 180) / Math.PI;
const signed = (n: number, digits = 1) => {
  const v = finite(n);
  const txt = Math.abs(v).toFixed(digits);
  return `${v < 0 && Number(txt) !== 0 ? "-" : ""}${txt}`;
};

/**
 * Translucent vector artificial horizon — stays unobtrusive over live camera video in every mode.
 * `pitchDeg` follows odometry convention (positive = nose down), so positive pitch raises the horizon.
 */
const AttitudeBall: React.FC<{ rollDeg: number; pitchDeg: number; size?: number }> = ({
  rollDeg,
  pitchDeg,
  size,
}) => {
  const uid = useId().replace(/:/g, "");
  const clipId = `pfd-clip-${uid}`;
  const PX_PER_DEG = 1.45;
  const roll = Math.max(-90, Math.min(90, finite(rollDeg)));
  const shift = -Math.max(-26, Math.min(26, finite(pitchDeg))) * PX_PER_DEG;
  return (
    <svg
      className="pfd"
      style={size ? { width: size, height: size } : undefined}
      viewBox="-54 -54 108 108"
      role="img"
      aria-label={t("姿态仪", "Attitude indicator")}
    >
      <defs>
        <clipPath id={clipId}>
          <circle r="44" />
        </clipPath>
      </defs>
      <g clipPath={`url(#${clipId})`}>
        <g transform={`rotate(${(-roll).toFixed(2)}) translate(0 ${shift.toFixed(2)})`}>
          <rect x="-140" y="-240" width="280" height="240" fill="rgba(56, 126, 198, 0.18)" />
          <rect x="-140" y="0" width="280" height="240" fill="rgba(166, 108, 66, 0.22)" />
          <line x1="-140" x2="140" y1="0" y2="0" stroke="rgba(255,255,255,0.8)" strokeWidth="1.35" />
          {[-20, -10, 10, 20].map((d) => (
            <g key={d} stroke="rgba(255,255,255,0.68)" strokeWidth="1">
              <line x1="-11" x2="11" y1={-d * PX_PER_DEG} y2={-d * PX_PER_DEG} />
              <text
                x="15"
                y={-d * PX_PER_DEG + 2.6}
                fontSize="7"
                fontWeight="600"
                fill="rgba(255,255,255,0.78)"
                stroke="none"
              >
                {Math.abs(d)}
              </text>
            </g>
          ))}
          {[-15, -5, 5, 15].map((d) => (
            <line
              key={d}
              x1="-5.5"
              x2="5.5"
              y1={-d * PX_PER_DEG}
              y2={-d * PX_PER_DEG}
              stroke="rgba(255,255,255,0.45)"
              strokeWidth="0.9"
            />
          ))}
        </g>
      </g>
      {/* Translucent bank scale + hairline bezel */}
      <circle r="44" fill="none" stroke="rgba(255,255,255,0.45)" strokeWidth="1.4" />
      {[-60, -45, -30, -20, -10, 0, 10, 20, 30, 45, 60].map((a) => (
        <line
          key={a}
          x1="0"
          x2="0"
          y1="-44"
          y2={a % 30 === 0 ? -50 : -47.5}
          stroke="rgba(255,255,255,0.62)"
          strokeWidth={a === 0 ? 1.5 : 0.9}
          transform={`rotate(${a})`}
        />
      ))}
      {/* Roll pointer rides with the horizon */}
      <path
        d="M0 -43 -3.4 -36.8h6.8Z"
        fill="rgba(255,255,255,0.88)"
        transform={`rotate(${(-roll).toFixed(2)})`}
      />
      {/* Fixed robot datum */}
      <g stroke="#ffb38f" strokeWidth="2.4" strokeLinecap="round" fill="none">
        <path d="M-22 0h10l3.8 4.2M22 0h-10l-3.8 4.2" />
      </g>
      <circle r="1.9" fill="#ffb38f" />
    </svg>
  );
};

const LED_PRESETS = [
  { id: "idle_breath", label: t("呼吸待命", "Breathing idle"), color: "#60a5fa" },
  { id: "listening_cyan", label: t("倾听", "Listening"), color: "#14b8a6" },
  { id: "thinking_amber", label: t("思考", "Thinking"), color: "#f59e0b" },
  { id: "speaking_wave", label: t("说话律动", "Speech pulse"), color: "#6366f1" },
  { id: "happy_rainbow", label: t("开心彩虹", "Happy rainbow"), color: "conic" },
  { id: "alert_red", label: t("警戒红闪", "Flashing red alert"), color: "#ef4444" },
  { id: "off", label: t("熄灭", "Lights off"), color: "#9ca3af" },
];

const GESTURES = [
  { id: "nod", label: t("点头", "Nod") },
  { id: "shake_head", label: t("摇头", "Shake head") },
  { id: "tilt_curious", label: t("好奇歪头", "Curious tilt"), compactLabel: t("歪头", "Tilt") },
  { id: "happy_wiggle", label: t("开心摇摆", "Happy wiggle"), compactLabel: t("摇摆", "Wiggle") },
  { id: "crouch_shy", label: t("害羞蹲低", "Shy crouch") },
];

const QUICK_PHRASES = [t("你好班尼，今天开心吗？", "Hi Beni, how are you today?"), t("看看前面有什么", "Look ahead and tell me what you see"), t("停下！", "Stop!")];

const ROLE_LABEL: Record<string, string> = {
  child: t("孩子", "Child"),
  "child-mic": t("麦克风", "Microphone"),
  beni: "Beni",
  system: t("系统安全", "Safety system"),
  guardian: t("监护人", "Guardian"),
};

const STATUS_LABEL: Record<string, string> = {
  final: "",
  received: "",
  spoken: t("已播报", "Spoken"),
  speaking: t("播报中", "Speaking"),
  interrupted: t("已打断", "Interrupted"),
  fast_stop: t("快停", "Quick stop"),
  queued: t("排队中", "Queued"),
};

export const VoiceTab: React.FC<VoiceTabProps> = ({
  snap,
  role,
  colorMode,
  demoMode,
  omni,
  onOmniChange,
  handsFree,
  quickMic,
  phonePane = "drive",
  dshStatus,
  onDshStatusChange,
  onOpenFullAgent,
  onOpenDshSettings,
  onOpenVoiceSettings,
  onActiveSessionChange,
  notify,
  onOpenSettings,
  onTriggerEstop,
  onToggleSafetyLock,
  safetyBusy = false,
}) => {
  // Mobile preferences & responsive viewport profile
  const [mobilePrefs, setMobilePrefs] = useMobilePrefs();
  const viewport = useViewportProfile();

  // Cockpit stage, OSD & deck sub-panel
  const [stageView, setStageView] = useState<StageView>("main");
  const [panelTab, setPanelTab] = useState<PanelTab>("mode");
  const [hudEnabled, setHudEnabled] = useState(true);
  const [isFullscreen, setIsFullscreen] = useState(false);
  const [hudDrivingOpen, setHudDrivingOpen] = useState(false);
  const [ipadAgentOpen, setIpadAgentOpen] = useState(true);
  const [hudAgentOpen, setHudAgentOpen] = useState(false);
  const [touchExtrasOpen, setTouchExtrasOpen] = useState(false);
  const [debugOpen, setDebugOpen] = useState(false);
  const stageRef = useRef<HTMLDivElement | null>(null);
  const [stageSize, setStageSize] = useState({ w: 0, h: 0 });
  const [frameSize, setFrameSize] = useState<{ w: number; h: number } | null>(null);
  const autoEnteredHudRef = useRef(false);
  const landscapeDismissedRef = useRef(false);

  // Camera preview & visual tracking state
  const [camera, setCamera] = useState<CameraId>("main");
  const [snapshotUrl, setSnapshotUrl] = useState<string>("");
  const [streamNonce, setStreamNonce] = useState<number>(0);
  const [previewRequested, setPreviewRequested] = useState<boolean>(false);
  const [tracking, setTracking] = useState(false);
  const [fps, setFps] = useState<number | null>(null);
  const [streamFps, setStreamFps] = useState<number | null>(null);
  /** Decoded frames arrived within the last few seconds (hysteresis so one stalled second never flips the stage). */
  const [framesFlowing, setFramesFlowing] = useState(false);

  // Driving & mode state
  const [driveMode, setDriveMode] = useState<number>(1);
  const [controlOrientation, setControlOrientation] = useState<number>(2);
  const [kbdActive, setKbdActive] = useState(false);
  const kbdUserMutedRef = useRef(false);
  const [pressed, setPressed] = useState<ReadonlySet<string>>(() => new Set());
  const [spinDir, setSpinDir] = useState<0 | 1 | -1>(0);
  const spinRef = useRef<{
    active: boolean;
    dir: 1 | -1;
    accumRad: number;
    lastYaw: number | null;
    startedMs: number;
  }>({ active: false, dir: 1, accumRad: 0, lastYaw: null, startedMs: 0 });
  const snapOdomYawRef = useRef<number | null>(null);
  snapOdomYawRef.current =
    typeof snap.odometry?.yaw === "number" && Number.isFinite(snap.odometry.yaw) ? snap.odometry.yaw : null;
  const [stickBoost, setStickBoost] = useState(false);
  const [jumping, setJumping] = useState(false);
  const [hint, setHint] = useState<string | null>(null);
  const [rawOpen, setRawOpen] = useState(false);
  const kbdKeysRef = useRef<Set<string>>(new Set());
  const ptrKeysRef = useRef<Set<string>>(new Set());
  const moveStickRef = useRef<StickVector>({ x: 0, y: 0 });
  const gimbalStickRef = useRef<StickVector>({ x: 0, y: 0 });
  const stickBoostRef = useRef(false);

  // Direct voice & speaker state
  const [sayText, setSayText] = useState(t("你好呀！我是你的机器人好朋友班尼，很高兴认识你！", "Hi! I'm Beni, your robot friend. It's nice to meet you!"));
  const [provider, setProvider] = useState("auto");
  const [childInput, setChildInput] = useState("");
  const [sendingUtterance, setSendingUtterance] = useState(false);
  const [listening, setListening] = useState(false);
  const [g7Report, setG7Report] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const recRef = useRef<BrowserSpeechRecognition | null>(null);
  const chatRef = useRef<HTMLDivElement | null>(null);

  const connected = Boolean(snap.body_state.link?.connected);
  const mode = snap.body_state.mode;
  const paused = connected && mode === "PAUSED";
  const safetyLocked = snap.companion_mode;

  // Keyboard driving is never gated by the safety lock — only by link, role and READY mode.
  const driveBlock = !connected
    ? t("未连接机器人", "Robot disconnected")
    : role !== "debug"
      ? t("监护角色不可驾驶", "Guardians cannot drive")
      : mode !== "READY"
        ? fmt("当前 {0}，恢复 READY 后可驾驶", "Currently {0}. Driving is available in READY mode.", mode)
        : null;
  const canDrive = driveBlock === null;

  const activeFrames = camera === "main" ? snap.video.main_frames : snap.video.stereo_frames;
  /** A preview is running: the user asked for one, or frames are demonstrably arriving. */
  const previewLive = connected && (previewRequested || framesFlowing);
  /** Browser simulation has no MJPEG endpoint — it animates fast synthetic snapshots instead. */
  const useStream = previewLive && !demoMode;
  const stageIs3d = stageView === "3d";
  const targets = connected
    ? ((snap.topics["device/data/tracking/target_data"]?.data?.targets as
        | Array<Record<string, number>>
        | undefined) ?? [])
    : [];
  const f = snap.joystick.fields;
  const rtt = snap.tx_scheduler.last_ping_rtt_ms;
  const sched = snap.topics["device/status/scheduler/status"]?.data ?? {};
  const rstat = snap.topics["device/status/robot/status"]?.data ?? {};
  const liveMission = connected
    ? MISSIONS.find((m) => Number(sched.current_mode) === m.mission_id && Number(sched.sub_mode) === m.sub_mode)
    : undefined;
  const velocityCms = finite(Number(rstat.velocity ?? snap.body_state.digest?.velocity_cms ?? 0));

  // OSD telemetry — prefer live IMU/odometry when streaming, otherwise fall back to 10 Hz `device/status/robot/status`
  const odom = connected ? snap.odometry : undefined;
  const hasOdomImu = Boolean(
    odom && (odom.imu_samples > 0 || Math.abs(odom.roll) > 1e-4 || Math.abs(odom.pitch) > 1e-4),
  );
  const hasOdomYaw = Boolean(odom && (odom.imu_samples > 0 || Math.abs(odom.yaw) > 1e-4));
  const hasRstatRoll = rstat.roll_angle !== undefined && rstat.roll_angle !== null;
  const hasRstatPitch = rstat.pitch_angle !== undefined && rstat.pitch_angle !== null;
  const hasRstatGimbal = rstat.gimbal_angle !== undefined && rstat.gimbal_angle !== null;
  const rollDeg = connected
    ? finite(hasOdomImu ? radToDeg(odom!.roll) : hasRstatRoll ? Number(rstat.roll_angle) / 10 : 0)
    : 0;
  const pitchDeg = connected
    ? finite(hasOdomImu ? radToDeg(odom!.pitch) : hasRstatPitch ? Number(rstat.pitch_angle) / 10 : 0)
    : 0;
  const yawDeg = connected
    ? finite(hasOdomYaw ? radToDeg(odom!.yaw) : hasRstatGimbal ? Number(rstat.gimbal_angle) / 10 : 0)
    : 0;
  const yawAxisLabel = !hasOdomYaw && hasRstatGimbal ? t("云台", "Gimbal") : "Y";
  const socRaw =
    snap.body_state.digest?.battery_soc ??
    snap.topics["device/status/pmu/osd_status"]?.data?.soc ??
    snap.topics["device/status/pmu/status"]?.data?.soc;
  const soc = socRaw === undefined || socRaw === null || !Number.isFinite(Number(socRaw)) ? null : Number(socRaw);
  const obstacleRaw = rstat.obstacle_dis ?? snap.body_state.digest?.obstacle_cm;
  const obstacleCm = obstacleRaw === undefined || obstacleRaw === null ? Number.NaN : Number(obstacleRaw);
  /** Firmware uses `0xFFFF` for invalid range, and `0` while folded/inactive. */
  const obstacleM = Number.isFinite(obstacleCm) && obstacleCm > 0 && obstacleCm < 0xffff ? obstacleCm / 100 : null;
  const oaFlags = Number(sched.obstacle_avoidance_flags ?? 0);
  const oaRequested = (oaFlags & 0b0001) !== 0;
  const oaEffective = (oaFlags & 0b0010) !== 0;
  const oaIntervening = (oaFlags & 0b0100) !== 0;
  const camLuxRaw = snap.topics["device/status/camera/status"]?.data?.cur_lux;
  const camLux = camLuxRaw === undefined || camLuxRaw === null ? null : Number(camLuxRaw);
  const isBodyLocked = Number(sched.is_locked ?? snap.joystick.islock ?? 1) === 1;
  const egoActive = Number(sched.ego_active ?? 0) === 1;
  const obstacleText =
    obstacleM !== null
      ? `${obstacleM.toFixed(2)} m`
      : oaIntervening
        ? t("避障介入", "Obstacle avoidance active")
        : oaEffective
          ? t("避障中", "Avoiding obstacle")
          : isBodyLocked && oaRequested
            ? t("待站立", "Waiting for standing posture")
            : camLux !== null && camLux < 15 && oaRequested
              ? t("光暗待命", "Waiting for more light")
              : oaRequested
                ? t("待生效", "Pending")
                : "—";
  const obstacleWarn = (obstacleM !== null && obstacleM < 0.5) || oaIntervening;
  const obstacleTitle =
    obstacleM !== null
      ? fmt("最近障碍距离 {0} m（双目深度避障）", "Nearest obstacle: {0} m (stereo depth)", obstacleM.toFixed(2))
      : fmt("双目避障状态位 0x{0}（已请求={1}，生效={2}，环境光 cur_lux={3}）；站立且光线充足时返回距离", "Stereo avoidance flags 0x{0} (requested: {1}, active: {2}, ambient light cur_lux: {3}). Distance is available when standing in sufficient light.", oaFlags.toString(16), oaRequested ? t("是", "Yes") : t("否", "No"), oaEffective ? t("是", "Yes") : t("否", "No"), camLux ?? "—");

  // Live posture from hardware + an optimistic overlay that wins for a short grace window
  const livePosture: PostureState = connected ? postureFromSnap(snap) : "stowed";
  const [posture, setPosture] = useState<PostureState>(livePosture);
  const postureRef = useRef(posture);
  const livePostureRef = useRef(livePosture);
  livePostureRef.current = livePosture;
  const graceUntilRef = useRef(0);
  const graceTimerRef = useRef<number | null>(null);
  const posturePending = connected && posture !== livePosture;

  // Latest-value refs for long-lived key / interval handlers
  const roleRef = useRef(role);
  roleRef.current = role;
  const connectedRef = useRef(connected);
  connectedRef.current = connected;
  const lockedRef = useRef(safetyLocked);
  lockedRef.current = safetyLocked;
  const driveBlockRef = useRef(driveBlock);
  driveBlockRef.current = driveBlock;
  const activeFramesRef = useRef(activeFrames);
  activeFramesRef.current = activeFrames;
  const hintTimerRef = useRef<number | null>(null);
  const jumpTimerRef = useRef<number | null>(null);
  const lastToastRef = useRef({ msg: "", at: 0 });

  const boosting = canDrive && !safetyLocked && (pressed.has("Shift") || stickBoost);
  const useJoystickDeck =
    mobilePrefs.driveControlMode === "joystick" ||
    (mobilePrefs.driveControlMode === "auto" && (viewport.isTouch || viewport.width <= 900));
  const displayFps = streamFps !== null && streamFps > 0 ? streamFps : fps;
  const forceRotate90 = hudDrivingOpen && viewport.layoutClass === "phone" && viewport.height > viewport.width;

  useEffect(() => {
    const el = chatRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [snap.transcript.length, debugOpen]);

  // The legacy direct-voice drawer is a debug-only surface
  useEffect(() => {
    if (role !== "debug") setDebugOpen(false);
  }, [role]);

  // Track the hero stage box (drives cover / letterbox framing and target reticle placement)
  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const ro = new ResizeObserver(([entry]) => {
      const { width, height } = entry.contentRect;
      setStageSize((prev) =>
        Math.abs(prev.w - width) < 1 && Math.abs(prev.h - height) < 1 ? prev : { w: width, h: height },
      );
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  useEffect(() => {
    const onChange = () => setIsFullscreen(document.fullscreenElement === stageRef.current);
    document.addEventListener("fullscreenchange", onChange);
    return () => document.removeEventListener("fullscreenchange", onChange);
  }, []);

  // Follow the hardware whenever no optimistic tap is in flight
  useEffect(() => {
    if (Date.now() >= graceUntilRef.current) {
      postureRef.current = livePosture;
      setPosture(livePosture);
    }
  }, [livePosture]);

  useEffect(
    () => () => {
      for (const t of [graceTimerRef.current, hintTimerRef.current, jumpTimerRef.current]) {
        if (t !== null) window.clearTimeout(t);
      }
    },
    [],
  );

  const refreshSnapshot = async () => {
    if (!connected || useStream) {
      if (!connected) setSnapshotUrl("");
      return;
    }
    try {
      const res = await apiRequest<{ data: { mediaType: string; dataBase64: string } }>(
        `/api/video/snapshot?camera=${camera}`,
        { role },
      );
      setSnapshotUrl(`data:${res.data.mediaType};base64,${res.data.dataBase64}`);
    } catch {
      // ignore offline / idle preview
    }
  };

  useEffect(() => {
    if (!connected) {
      setSnapshotUrl("");
      setPreviewRequested(false);
      setTracking(false);
      return;
    }
    if (useStream) return;
    void refreshSnapshot();
    // Simulation "streams" by refreshing synthetic frames quickly; otherwise this is a slow idle still
    const t = setInterval(() => void refreshSnapshot(), demoMode && previewLive ? 220 : 1500);
    return () => clearInterval(t);
  }, [camera, connected, useStream, demoMode, previewLive]);

  // Measured stream FPS from the decoded-frame counter (1 s window, ignoring initial hydration jumps)
  useEffect(() => {
    setFps(null);
    setFramesFlowing(false);
    if (!connected) return;
    let last = { frames: activeFramesRef.current, t: performance.now() };
    let idleTicks = 0;
    const iv = window.setInterval(() => {
      const now = performance.now();
      const cur = activeFramesRef.current;
      // Guard against first WebSocket snapshot hydrating cumulative count from 0 -> 7000+
      if (last.frames === 0 && cur > 120) {
        last = { frames: cur, t: now };
        setFramesFlowing(true);
        return;
      }
      const df = cur - last.frames;
      const dt = (now - last.t) / 1000;
      last = { frames: cur, t: now };
      const rate = df >= 0 && dt > 0 ? Math.round(df / dt) : null;
      setFps(rate !== null && rate <= 120 ? rate : null);
      if (df > 0) {
        idleTicks = 0;
        setFramesFlowing(true);
      } else if (++idleTicks >= 3) {
        setFramesFlowing(false);
      }
    }, 1000);
    return () => window.clearInterval(iv);
  }, [camera, connected]);

  /** Inline dock hint; `toast` also raises a (throttled) global toast for when the dock is out of view. */
  const showHint = useCallback(
    (msg: string, toast = false) => {
      setHint(msg);
      if (hintTimerRef.current !== null) window.clearTimeout(hintTimerRef.current);
      hintTimerRef.current = window.setTimeout(() => setHint(null), 3200);
      if (toast) {
        const now = Date.now();
        if (lastToastRef.current.msg !== msg || now - lastToastRef.current.at > 4000) {
          lastToastRef.current = { msg, at: now };
          notify(msg);
        }
      }
    },
    [notify],
  );

  const syncPressed = useCallback(() => {
    setPressed(new Set([...kbdKeysRef.current, ...ptrKeysRef.current]));
  }, []);

  const clearSticks = useCallback(() => {
    moveStickRef.current = { x: 0, y: 0 };
    gimbalStickRef.current = { x: 0, y: 0 };
    if (stickBoostRef.current) {
      stickBoostRef.current = false;
      setStickBoost(false);
    }
  }, []);

  const stopSpin = useCallback((msg?: string) => {
    if (!spinRef.current.active) return;
    spinRef.current.active = false;
    spinRef.current.accumRad = 0;
    spinRef.current.lastYaw = null;
    setSpinDir(0);
    if (msg) showHint(msg);
  }, [showHint]);

  const clearKeys = useCallback(() => {
    stopSpin();
    clearSticks();
    if (kbdKeysRef.current.size === 0 && ptrKeysRef.current.size === 0) return;
    kbdKeysRef.current.clear();
    ptrKeysRef.current.clear();
    setPressed(new Set());
  }, [clearSticks, stopSpin]);

  const openDrivingHud = useCallback((auto = false) => {
    autoEnteredHudRef.current = auto;
    setHudDrivingOpen(true);
    triggerHaptic("medium");
    if (!auto) requestOrientationLock("landscape");
  }, []);

  const closeDrivingHud = useCallback(() => {
    if (viewport.isPhoneLandscape) {
      landscapeDismissedRef.current = true;
    }
    autoEnteredHudRef.current = false;
    setHudDrivingOpen(false);
    clearSticks();
    requestOrientationLock("auto");
  }, [viewport.isPhoneLandscape, clearSticks]);

  // Optional auto-enter Driving HUD on phone landscape rotation (opt-in via Settings, default OFF)
  useEffect(() => {
    if (!viewport.isPhoneLandscape) {
      landscapeDismissedRef.current = false;
      if (autoEnteredHudRef.current && hudDrivingOpen) {
        autoEnteredHudRef.current = false;
        setHudDrivingOpen(false);
        clearSticks();
      }
      return;
    }
    if (mobilePrefs.autoLandscapeHud && !hudDrivingOpen && !landscapeDismissedRef.current) {
      openDrivingHud(true);
    }
  }, [viewport.isPhoneLandscape, mobilePrefs.autoLandscapeHud, hudDrivingOpen, openDrivingHud, clearSticks]);

  // Lock page scroll & allow Esc exit when Fullscreen FPS Cockpit is open
  useEffect(() => {
    if (!hudDrivingOpen) return;
    const prevOverflow = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    const onKey = (e: KeyboardEvent) => {
      if (e.code === "Escape" && !e.shiftKey) {
        closeDrivingHud();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => {
      document.body.style.overflow = prevOverflow;
      window.removeEventListener("keydown", onKey);
    };
  }, [hudDrivingOpen, closeDrivingHud]);

  /**
   * Combined FPS dual-stick + keyboard + hardware gamepad vector:
   * - Left stick / WASD / Arrow keys: movement (forward/backward + steering)
   * - Right stick / IJKL: FPS direction/look (turns robot heading + pans/tilts gimbal)
   */
  const intentVector = (): JoystickIntent => {
    const w = (code: string) =>
      kbdKeysRef.current.has(code) ? 1 : ptrKeysRef.current.has(code) ? POINTER_DRIVE_SCALE : 0;
    const merge3 = (a: number, b: number, c: number) => {
      let best = a;
      if (Math.abs(b) > Math.abs(best)) best = b;
      if (Math.abs(c) > Math.abs(best)) best = c;
      return Math.max(-1, Math.min(1, best));
    };
    const gp = gamepadVectorRef.current;
    const stickTurn =
      Math.abs(gimbalStickRef.current.x) > 0.05 ? gimbalStickRef.current.x : moveStickRef.current.x;
    return {
      forward: merge3(w("KeyW") - w("KeyS"), moveStickRef.current.y, gp.forward),
      turn: merge3(w("KeyD") - w("KeyA"), stickTurn, gp.turn),
      gimbal_yaw: merge3(w("KeyL") - w("KeyJ"), gimbalStickRef.current.x, gp.gimbal_yaw),
      pitch: merge3(w("KeyI") - w("KeyK"), gimbalStickRef.current.y, gp.pitch),
    };
  };

  const boostHeld = () =>
    !lockedRef.current &&
    (kbdKeysRef.current.has("Shift") ||
      ptrKeysRef.current.has("Shift") ||
      stickBoostRef.current ||
      gamepadVectorRef.current.boost);

  const sendIntent = (intent: JoystickIntent) =>
    apiRequest("/api/joystick/intent", { method: "POST", role: roleRef.current, body: intent });

  /** Optimistically move the posture ladder, then let live telemetry confirm (or revert on error). */
  const requestPosture = (next: PostureState) => {
    if (!connectedRef.current) return;
    triggerHaptic("medium");
    postureRef.current = next;
    setPosture(next);
    graceUntilRef.current = Date.now() + POSTURE_GRACE_MS;
    if (graceTimerRef.current !== null) window.clearTimeout(graceTimerRef.current);
    const settle = () => {
      graceUntilRef.current = 0;
      postureRef.current = livePostureRef.current;
      setPosture(livePostureRef.current);
    };
    graceTimerRef.current = window.setTimeout(settle, POSTURE_GRACE_MS);
    apiRequest("/api/stand", { method: "POST", role: roleRef.current, body: POSTURE_REQUEST[next] }).catch((e) => {
      if (graceTimerRef.current !== null) window.clearTimeout(graceTimerRef.current);
      settle();
      notify(fmt("姿态切换失败: {0}", "Posture change failed: {0}", (e as Error).message));
    });
  };

  const fireJump = () => {
    if (lockedRef.current) {
      triggerHaptic("warning");
      showHint(JUMP_LOCKED_MSG, true);
      return;
    }
    if (driveBlockRef.current) {
      showHint(fmt("暂不可跳跃：{0}", "Jump unavailable: {0}", driveBlockRef.current));
      return;
    }
    triggerHaptic("heavy");
    setJumping(true);
    if (jumpTimerRef.current !== null) window.clearTimeout(jumpTimerRef.current);
    jumpTimerRef.current = window.setTimeout(() => setJumping(false), 520);
    // Jump keeps the current WASD / analog stick vector, so W + Space is a running jump
    sendIntent({ ...intentVector(), jump: true, ...(boostHeld() ? { boost: true } : {}) }).catch((e) =>
      notify(fmt("跳跃被拒: {0}", "Jump rejected: {0}", (e as Error).message)),
    );
  };

  /** Space: stowed → crouch → stand → jump. */
  const stepUp = () => {
    const p = postureRef.current;
    if (p === "stowed") requestPosture("crouch");
    else if (p === "crouch") requestPosture("stand");
    else fireJump();
  };

  /** C: stand → crouch → stowed. */
  const stepDown = () => {
    const p = postureRef.current;
    if (p === "stand") requestPosture("crouch");
    else if (p === "crouch") requestPosture("stowed");
    else showHint(t("已是趴地收纳，按 Space 启动站起", "Already stowed. Press Space to stand up."));
  };

  const toggleSpin = (dir: 1 | -1 = 1) => {
    if (postureRef.current === "stowed") {
      showHint(STOWED_DRIVE_MSG, true);
      return;
    }
    if (!canDrive) return;
    if (spinRef.current.active) {
      stopSpin(t("已停止原地转圈", "Stopped in-place spin"));
      return;
    }
    triggerHaptic("light");
    spinRef.current = {
      active: true,
      dir,
      accumRad: 0,
      lastYaw: snapOdomYawRef.current,
      startedMs: Date.now(),
    };
    setSpinDir(dir);
    showHint(t("开始慢速原地转圈 360°（按 R 或任意方向键停止）", "Starting slow 360° in-place spin (press R or any move key to stop)"));
  };

  const actionsRef = useRef({
    stepUp,
    stepDown,
    toggleSpin,
    stopSpin,
    cycleView: (_dir: 1 | -1) => {},
    togglePreview: () => {},
    estop: () => {},
  });
  actionsRef.current.stepUp = stepUp;
  actionsRef.current.stepDown = stepDown;
  actionsRef.current.toggleSpin = toggleSpin;
  actionsRef.current.stopSpin = stopSpin;

  const { gamepadConnected, gamepadName, gamepadActive, gamepadVectorRef } = useGamepadDrive(canDrive, {
    onStepUp: () => actionsRef.current.stepUp(),
    onStepDown: () => actionsRef.current.stepDown(),
    onCycleView: (dir) => actionsRef.current.cycleView(dir),
    onTogglePreview: () => actionsRef.current.togglePreview(),
    onEmergencyStop: () => actionsRef.current.estop(),
  });

  // Auto-arm keyboard driving on desktop across 主摄 / 双目 / 3D 机身 whenever connected & drivable,
  // unless the user explicitly muted it with Esc or the keyboard pill.
  useEffect(() => {
    if (!canDrive) {
      setKbdActive(false);
      clearKeys();
    } else if (!viewport.isPhone && !kbdUserMutedRef.current) {
      setKbdActive(true);
    }
  }, [canDrive, viewport.isPhone, clearKeys]);

  // FPS keyboard listeners — works across 主摄 / 双目 / 3D 机身 while armed, never while typing or inside modals
  useEffect(() => {
    if (!kbdActive) return;
    const kbd = kbdKeysRef.current;
    const dropKbd = () => {
      actionsRef.current.stopSpin();
      if (kbd.size === 0) return;
      kbd.clear();
      syncPressed();
    };
    const onDown = (e: KeyboardEvent) => {
      // macOS never delivers keyup for keys released under Cmd — drop everything rather than stick
      if (e.metaKey || e.ctrlKey || e.altKey) {
        dropKbd();
        return;
      }
      if (isTypingTarget(e.target) || hasOpenModal()) return;
      const code = normalizeKey(e.code);
      if (code === "Escape") {
        actionsRef.current.stopSpin(t("已停止原地转圈", "Stopped in-place spin"));
        if (!e.shiftKey) {
          kbdUserMutedRef.current = true;
          setKbdActive(false);
        }
        return;
      }
      if (!HOLD_KEYS.has(code) && !TAP_KEYS.has(code)) return;
      if (code !== "Shift") e.preventDefault();
      if (e.repeat || kbd.has(code)) return;
      kbd.add(code);
      syncPressed();
      if (code === "KeyR") {
        actionsRef.current.toggleSpin(e.shiftKey ? -1 : 1);
      } else if (code === "Space") {
        actionsRef.current.stopSpin();
        actionsRef.current.stepUp();
      } else if (code === "KeyC") {
        actionsRef.current.stopSpin();
        actionsRef.current.stepDown();
      } else if (MOVE_KEYS.has(code)) {
        actionsRef.current.stopSpin();
        if (postureRef.current === "stowed") showHint(STOWED_DRIVE_MSG, true);
      }
    };
    const onUp = (e: KeyboardEvent) => {
      const code = normalizeKey(e.code);
      // Stop a focused button from "clicking" when Space is released
      if (code === "Space" && !isTypingTarget(e.target)) e.preventDefault();
      if (kbd.delete(code)) syncPressed();
    };
    const onHide = () => {
      if (document.hidden) dropKbd();
    };
    window.addEventListener("keydown", onDown);
    window.addEventListener("keyup", onUp);
    window.addEventListener("blur", dropKbd);
    document.addEventListener("visibilitychange", onHide);
    return () => {
      window.removeEventListener("keydown", onDown);
      window.removeEventListener("keyup", onUp);
      window.removeEventListener("blur", dropKbd);
      document.removeEventListener("visibilitychange", onHide);
      dropKbd();
    };
  }, [kbdActive, syncPressed, showHint]);

  // 20 Hz intent loop for keyboard / on-screen keycaps / analog sticks / hardware gamepad, with one neutral frame on release
  useEffect(() => {
    if (!canDrive) return;
    let wasActive = false;
    const neutral: JoystickIntent = { forward: 0, turn: 0, gimbal_yaw: 0, pitch: 0 };
    const iv = window.setInterval(() => {
      let v = intentVector();
      if (v.forward !== 0 || v.turn !== 0) {
        actionsRef.current.stopSpin();
      } else if (spinRef.current.active) {
        const curYaw = snapOdomYawRef.current;
        if (curYaw !== null) {
          if (spinRef.current.lastYaw !== null) {
            const delta = Math.atan2(
              Math.sin(curYaw - spinRef.current.lastYaw),
              Math.cos(curYaw - spinRef.current.lastYaw),
            );
            if (Math.abs(delta) < 1.2) {
              spinRef.current.accumRad += Math.abs(delta);
            }
          }
          spinRef.current.lastYaw = curYaw;
        }
        if (
          spinRef.current.accumRad >= Math.PI * 2 - 0.08 ||
          Date.now() - spinRef.current.startedMs >= 14_000
        ) {
          actionsRef.current.stopSpin(t("已完成原地 360° 转圈", "Completed 360° in-place spin"));
        } else {
          v = {
            forward: 0,
            turn: spinRef.current.dir * 0.55,
            gimbal_yaw: v.gimbal_yaw,
            pitch: v.pitch,
          };
        }
      }
      const active = v.forward !== 0 || v.turn !== 0 || v.gimbal_yaw !== 0 || v.pitch !== 0;
      if (!active) {
        if (wasActive) {
          wasActive = false;
          sendIntent(neutral).catch(() => {});
        }
        return;
      }
      wasActive = true;
      sendIntent(boostHeld() ? { ...v, boost: true } : v).catch(() => {});
    }, INTENT_PERIOD_MS);
    return () => {
      window.clearInterval(iv);
      if (wasActive) sendIntent(neutral).catch(() => {});
    };
  }, [canDrive]);

  const pressPointer = (code: string) => {
    if (ptrKeysRef.current.has(code)) return;
    ptrKeysRef.current.add(code);
    syncPressed();
    if (MOVE_KEYS.has(code) && postureRef.current === "stowed") showHint(STOWED_DRIVE_MSG);
  };

  const releasePointer = (code: string) => {
    if (ptrKeysRef.current.delete(code)) syncPressed();
  };

  const toggleKbd = () => {
    if (!canDrive) return;
    // Drop focus so Space / Enter can't re-trigger this switch while driving
    if (!kbdActive) (document.activeElement as HTMLElement | null)?.blur?.();
    const next = !kbdActive;
    kbdUserMutedRef.current = !next;
    setKbdActive(next);
  };

  /** Clicking any stage view (主摄 / 双目 / 3D 机身) re-arms keyboard driving if previously paused. */
  const armFromStage = () => {
    if (viewport.isPhone) return;
    if (!canDrive) {
      if (connected && driveBlock) showHint(fmt("暂不可键盘驾驶：{0}", "Keyboard drive unavailable: {0}", driveBlock));
      return;
    }
    if (kbdActive) return;
    // Nothing focusable may keep focus, or Space would re-click it instead of climbing the posture ladder
    (document.activeElement as HTMLElement | null)?.blur?.();
    kbdUserMutedRef.current = false;
    setKbdActive(true);
  };

  const toggleFullscreen = () => {
    // On touch phones/tablets, fullscreen always opens the dedicated landscape FPS cockpit (Mode 2 / Mode 4)
    if (viewport.layoutClass !== "desktop") {
      if (hudDrivingOpen) closeDrivingHud();
      else openDrivingHud(false);
      return;
    }
    const el = stageRef.current;
    if (!el) return;
    if (document.fullscreenElement) {
      void document.exitFullscreen().catch(() => {});
    } else if (typeof el.requestFullscreen === "function") {
      void el.requestFullscreen().catch(() => openDrivingHud(false));
    } else {
      openDrivingHud(false);
    }
  };

  const noteFrameSize = useCallback((size: { w: number; h: number }) => {
    setFrameSize((prev) => (prev && prev.w === size.w && prev.h === size.h ? prev : size));
  }, []);

  /**
   * How the camera frame sits inside the hero stage. Near-matching aspect ratios go full-bleed (`cover`);
   * otherwise the whole field of view is preserved (`contain`). `rect` is the frame's box in stage pixels,
   * which is what normalized tracking coordinates are relative to.
   */
  const frameFit = useMemo(() => {
    if (!frameSize || stageSize.w <= 0 || stageSize.h <= 0) return { cover: false, rect: null };
    const sx = stageSize.w / frameSize.w;
    const sy = stageSize.h / frameSize.h;
    const coverScale = Math.max(sx, sy);
    const containScale = Math.min(sx, sy);
    const autoCover = 1 - containScale / coverScale <= MAX_COVER_CROP;
    const cover =
      mobilePrefs.videoFit === "cover"
        ? true
        : mobilePrefs.videoFit === "contain"
          ? false
          : autoCover;
    const scale = cover ? coverScale : containScale;
    const width = frameSize.w * scale;
    const height = frameSize.h * scale;
    return {
      cover,
      rect: { left: (stageSize.w - width) / 2, top: (stageSize.h - height) / 2, width, height, scale },
    };
  }, [frameSize, stageSize, mobilePrefs.videoFit]);

  /** POST with toast feedback; resolves `true` on success so callers can update local state. */
  const post = (path: string, body: unknown, ok: string, errPrefix = ""): Promise<boolean> =>
    apiRequest(path, { method: "POST", role, body })
      .then(() => {
        notify(ok);
        return true;
      })
      .catch((e) => {
        notify(`${errPrefix}${(e as Error).message}`);
        return false;
      });

  const startMainPreview = () => {
    void apiRequest("/api/preview", {
      method: "POST",
      role,
      body: { version: 1, enabled: true, stream_mask: 1 },
    })
      .then(() => {
        setPreviewRequested(true);
        setStreamNonce((n) => n + 1);
        notify(t("已开启主摄实时预览", "Main camera preview started"));
      })
      .catch((e) => notify(fmt("开启主摄失败: {0}", "Could not start main camera: {0}", (e as Error).message)));
  };

  const startStereoPreview = () => {
    void apiRequest("/api/preview", {
      method: "POST",
      role,
      body: { version: 2, enabled: true, stream_mask: 3 },
    })
      .then(() => {
        setPreviewRequested(true);
        setStreamNonce((n) => n + 1);
        notify(t("已请求主摄与双目预览", "Requested main and stereo previews"));
      })
      .catch((e) => notify(fmt("开启预览失败: {0}", "Could not start preview: {0}", (e as Error).message)));
  };

  const startPreview = () => (camera === "stereo" ? startStereoPreview() : startMainPreview());

  const selectStageView = (view: StageView) => {
    setStageView(view);
    if (view !== "3d" && view !== camera) {
      setCamera(view);
      setFrameSize(null);
      if (connected && previewLive) {
        const activeMask = snap.video.active_stream_mask ?? 0;
        const stereoOnDemand = snap.video.stereo_on_demand !== false;
        if (view === "stereo") {
          if (snap.video.stereo_negotiated === false) {
            notify(t("当前连接未协商双目轨，可在「画质」面板开启双目轨并重连", "This connection has no stereo track. Enable it in Video quality and reconnect."));
          } else if ((activeMask & 2) === 0) {
            void apiRequest("/api/preview", {
              method: "POST",
              role,
              body: { version: 2, enabled: true, stream_mask: 3 },
            })
              .then(() => setStreamNonce((n) => n + 1))
              .catch((e) => notify(fmt("开启双目预览失败: {0}", "Could not start stereo preview: {0}", (e as Error).message)));
          }
        } else if (view === "main" && stereoOnDemand && (activeMask & 2) !== 0) {
          // Automatically shut down stereo stream when returning to main view so 100% bandwidth stays on main!
          void apiRequest("/api/preview", {
            method: "POST",
            role,
            body: { version: 1, enabled: true, stream_mask: 1 },
          }).catch(() => undefined);
        }
      }
    }
  };

  const trackTarget = (id: number) =>
    void post("/api/tracking", { selected_id: id, start: true }, fmt("开始追踪目标 #{0}", "Tracking target #{0}", id)).then(
      (ok) => ok && setTracking(true),
    );

  const stopTracking = () =>
    void post("/api/tracking", { selected_id: 255, start: false }, t("已停止追踪", "Tracking stopped")).then(
      (ok) => ok && setTracking(false),
    );

  const stopPreview = () => {
    void apiRequest("/api/preview", {
      method: "POST",
      role,
      body: { version: 1, enabled: false, stream_mask: 0 },
    })
      .then(() => {
        setPreviewRequested(false);
        notify(t("已关闭视频预览", "Video preview stopped"));
      })
      .catch((e) => notify(fmt("关闭预览失败: {0}", "Could not stop preview: {0}", (e as Error).message)));
  };

  actionsRef.current.cycleView = (dir: 1 | -1) => {
    const order: StageView[] = ["main", "stereo", "3d"];
    const idx = order.indexOf(stageView);
    const next = order[(idx + dir + order.length) % order.length];
    selectStageView(next);
    showHint(fmt("视角已切换：{0}", "Switched view to {0}", next === "main" ? t("主摄", "Main camera") : next === "stereo" ? t("双目", "Stereo") : t("3D 机身", "3D body")));
  };
  actionsRef.current.togglePreview = () => {
    if (!connectedRef.current) return;
    if (previewLive) stopPreview();
    else startPreview();
  };
  actionsRef.current.estop = () => {
    if (!connectedRef.current) return;
    triggerHaptic("heavy");
    void apiRequest("/api/estop", { method: "POST", role: roleRef.current, body: {} })
      .then(() => notify(t("手柄已触发急停保护", "Gamepad emergency stop activated")))
      .catch((e) => notify(fmt("急停失败: {0}", "Emergency stop failed: {0}", (e as Error).message)));
  };

  const sendSay = async (textOverride?: string) => {
    const txt = (textOverride ?? sayText).trim();
    if (!txt) return;
    setBusy(true);
    try {
      await apiRequest("/api/voice/say", { method: "POST", role, body: { text: txt, provider } });
      notify(fmt("Beni 已播报：{0}", "Beni said: {0}", txt === "__tone_1khz__" ? t("1 kHz 校准纯音", "1 kHz calibration tone") : txt));
    } catch (e) {
      notify(fmt("播报失败: {0}", "Playback failed: {0}", (e as Error).message));
    } finally {
      setBusy(false);
    }
  };

  const sendUtterance = async (text: string, fromMicrophone = false) => {
    const clean = text.trim();
    if (!clean || sendingUtterance) return;
    setSendingUtterance(true);
    try {
      let tz: string | undefined;
      try {
        tz = Intl.DateTimeFormat().resolvedOptions().timeZone;
      } catch {
        // ignore
      }
      const res = await apiRequest<{ data: { action: string } }>("/api/voice/utterance", {
        method: "POST",
        role,
        body: { text: clean, speaker: "child", role: "child-surface", tz, ...(fromMicrophone && { from_microphone: true }) },
      });
      setChildInput("");
      const ignoredMessage = ignoredVoiceRecordingMessage(res.data.action);
      if (ignoredMessage && (fromMicrophone || res.data.action === "ignored_while_speaking")) {
        notify(ignoredMessage);
        return;
      }
      notify(
        res.data.action === "fast_stop"
          ? t("触发本地语音快停（<10 ms），机器人已进入 PAUSED", "Local voice stop triggered (<10 ms). Beni is now PAUSED.")
          : fmt("语音指令已送达：「{0}」", "Voice command delivered: “{0}”", clean),
      );
    } catch (e) {
      notify(fmt("语音输入失败: {0}", "Voice input failed: {0}", (e as Error).message));
    } finally {
      setSendingUtterance(false);
    }
  };

  const toggleBrowserMic = () => {
    if (listening) {
      recRef.current?.stop();
      setListening(false);
      return;
    }
    const w = window as unknown as {
      SpeechRecognition?: new () => BrowserSpeechRecognition;
      webkitSpeechRecognition?: new () => BrowserSpeechRecognition;
    };
    const Ctor = w.SpeechRecognition ?? w.webkitSpeechRecognition;
    if (!Ctor) {
      notify(t("当前浏览器不支持 Web Speech API，请使用顶部「免提唤醒」或下方文字输入", "This browser does not support the Web Speech API. Use hands-free wake at the top or type below."));
      return;
    }
    const rec = new Ctor();
    rec.lang = t("zh-CN", "en-US");
    rec.interimResults = false;
    rec.continuous = false;
    rec.onresult = (ev) => {
      const transcript = ev.results?.[0]?.[0]?.transcript;
      if (transcript) void sendUtterance(transcript, true);
    };
    rec.onerror = (ev) => {
      notify(fmt("麦克风识别错误: {0}", "Microphone recognition error: {0}", ev.error));
      setListening(false);
    };
    rec.onend = () => setListening(false);
    recRef.current = rec;
    setListening(true);
    rec.start();
  };

  const runG7 = async () => {
    setBusy(true);
    try {
      const res = await apiRequest<{ data: unknown }>("/api/g7/calibrate", { method: "POST", role, body: {} });
      setG7Report(JSON.stringify(res.data, null, 2));
      notify(t("G7 扬声器全链路校准完成", "G7 speaker calibration complete"));
    } catch (e) {
      notify(fmt("G7 校准失败: {0}", "G7 calibration failed: {0}", (e as Error).message));
    } finally {
      setBusy(false);
    }
  };

  const toggleLedPixel = async (idx: number) => {
    const next = [...(snap.led.pixels.length === 14 ? snap.led.pixels : new Array<number>(14).fill(0))];
    next[idx] = next[idx] === 0 ? 0x00d8ff00 : 0;
    try {
      await apiRequest("/api/led/pixels", { method: "POST", role, body: { pixels: next } });
    } catch (e) {
      notify(fmt("LED 写入失败: {0}", "LED update failed: {0}", (e as Error).message));
    }
  };

  const handlePartTap = (part: string) => {
    if (!connected) return;
    notify(fmt("轻触了 Beni 的{0}", "Touched Beni's {0}", part === "head" ? t("头部", "head") : part === "ear" ? t("耳朵", "ear") : part));
    if (part === "head") {
      void apiRequest("/api/gesture", {
        method: "POST",
        role,
        body: { kind: "nod", duration_ms: 900 },
      }).catch(() => {});
    } else if (part === "ear") {
      void apiRequest("/api/sfx", {
        method: "POST",
        role,
        body: { sound_effect_id: 1 },
      }).catch(() => {});
    }
  };

  const selectMission = async (m: MissionPreset) => {
    const body =
      m.id === "manual"
        ? {
            mission_id: m.mission_id,
            sub_mode: m.sub_mode,
            drive_mode: driveMode,
            control_orientation: controlOrientation,
          }
        : { mission_id: m.mission_id, sub_mode: m.sub_mode, ...m.extra };
    const ok = await post("/api/mode", body, m.ok, t("模式切换失败: ", "Mode change failed: "));
    if (ok) setTracking(m.id === "spotlight" || m.id === "follow");
  };

  /** On-screen keycap: hold keys feed the same 10 Hz loop as the keyboard; tap keys fire once. */
  const keycap = (
    code: string,
    legend: string,
    sub: string,
    opts: { tap?: () => void; variant?: string } = {},
  ) => {
    const down = pressed.has(code) || (code === "KeyR" && spinDir !== 0);
    return (
      <button
        type="button"
        className={`keycap ${opts.variant ?? ""} ${down ? "is-down" : ""}`}
        disabled={opts.tap ? !connected : !canDrive}
        aria-label={fmt("{0}：{1}", "{0}: {1}", legend, sub)}
        aria-pressed={down}
        title={`${legend} · ${sub}`}
        onPointerDown={(e) => {
          if (e.button !== 0) return;
          e.currentTarget.setPointerCapture(e.pointerId);
          pressPointer(code);
          opts.tap?.();
        }}
        onPointerUp={() => releasePointer(code)}
        onPointerCancel={() => releasePointer(code)}
        onLostPointerCapture={() => releasePointer(code)}
        onClick={(e) => {
          // Keyboard activation (Enter on a focused keycap) has no pointer phase
          if (e.detail === 0) opts.tap?.();
        }}
        onContextMenu={(e) => e.preventDefault()}
      >
        <span className="keycap-legend">{legend}</span>
      </button>
    );
  };

  const rung = (id: PostureState, label: string) => {
    const active = posture === id;
    const delta = POSTURE_ORDER[id] - POSTURE_ORDER[posture];
    const shortcut = delta === 1 ? "（Space）" : delta === -1 ? "（C）" : "";
    return (
      <button
        type="button"
        role="radio"
        aria-checked={active}
        className={`rung ${active ? "active" : ""} ${active && posturePending ? "pending" : ""}`}
        disabled={!connected}
        onClick={() => {
          if (!active) requestPosture(id);
        }}
        title={active ? (posturePending ? t("已下发，等待机身同步…", "Sent. Waiting for the robot…") : t("当前姿态", "Current posture")) : fmt("切换到「{0}」{1}", "Switch to {0}{1}", label, shortcut)}
      >
        <PostureGlyph posture={id} />
        <span>{label}</span>
      </button>
    );
  };

  const spaceSub = posture === "stowed" ? t("起身", "Rise") : posture === "crouch" ? t("站立", "Stand") : safetyLocked ? t("跳跃已锁", "Jump locked") : t("跳跃", "Jump");
  const cSub = posture === "stand" ? t("蹲下", "Crouch") : posture === "crouch" ? t("趴下", "Lie down") : t("已收纳", "Stowed");
  const cameraLabel = camera === "main" ? t("主摄", "Main camera") : t("双目", "Stereo");

  const resumeFromPause = () =>
    apiRequest("/api/resume", { method: "POST", role, body: { by: `dashboard-${role}` } })
      .then(() => notify(t("监护人已解除暂停，恢复 READY", "Guardian resumed the robot. State is READY.")))
      .catch((e) => notify(fmt("恢复被拒: {0}", "Resume rejected: {0}", (e as Error).message)));

  const resolveVideoFit = (preferCover = false): "cover" | "contain" => {
    if (mobilePrefs.videoFit === "cover") return "cover";
    if (mobilePrefs.videoFit === "contain") return "contain";
    return preferCover || frameFit.cover ? "cover" : "contain";
  };

  const toggleVideoFit = (preferCover = false) => {
    const next = resolveVideoFit(preferCover) === "cover" ? "contain" : "cover";
    triggerHaptic("light");
    setMobilePrefs({ videoFit: next });
  };

  /** The live picture itself: reliable canvas MJPEG stream, idle still, or an honest empty state. */
  const cameraMedia = (mini: boolean, preferCover = false) => {
    const fit: "cover" | "contain" = mini ? "cover" : resolveVideoFit(preferCover);
    if (useStream || (connected && snapshotUrl)) {
      return (
        <LiveCameraView
          camera={camera}
          streamNonce={streamNonce}
          useStream={useStream}
          snapshotUrl={connected ? snapshotUrl : ""}
          alt={fmt("Beni {0}实时画面", "Beni {0} live feed", cameraLabel)}
          fit={fit}
          onFrameSize={noteFrameSize}
          onMeasuredFps={mini ? undefined : setStreamFps}
        />
      );
    }
    if (mini) {
      return (
        <div className="tile-cam-empty">
          <Icon name={connected ? "eye" : "eyeOff"} size={18} />
        </div>
      );
    }
    return (
      // Stop clicks on the empty-state actions from arming keyboard driving
      <div className="hero-empty" onClick={(e) => e.stopPropagation()}>
        <span className="hero-empty-icon">
          <Icon name={connected ? "eye" : "eyeOff"} size={20} />
        </span>
        <strong>{connected ? fmt("{0}预览待开启", "{0} preview is off", cameraLabel) : t("未连接机器人", "Robot disconnected")}</strong>
        <span>{connected ? t("开启后在此显示第一视角实时画面", "Start the preview to see Beni's live view") : t("建连后可查看实时画面与姿态遥测", "Connect to see live video and attitude telemetry")}</span>
        {connected ? (
          <button type="button" className="btn btn-sm btn-primary" onClick={startPreview}>
            <Icon name="play" size={13} />
            {t("开启", "Start")}{cameraLabel}{t("画面", "video")}
          </button>
        ) : (
          <div className="row" style={{ justifyContent: "center", gap: 8 }}>
            {onOpenSettings && (
              <button type="button" className="btn btn-sm btn-primary" onClick={onOpenSettings}>
                <Icon name="plug" size={13} />
                {t("配置并连接", "Configure and connect")}
              </button>
            )}
          </div>
        )}
      </div>
    );
  };

  const osd = hudEnabled && connected && !stageIs3d && (
    <div className="osd" aria-label={t("飞行仪表叠加层", "Instrument overlay")}>
      {/* Top-left: identity · mode · posture · safety lock (+ measured stream FPS) */}
      <div className="osd-tl">
        <span className="osd-pill osd-ident">
          <span>MONDO BENI</span>
          <i className="osd-sep" aria-hidden="true" />
          <span className={mode !== "READY" ? "osd-alert" : ""}>{mode !== "READY" ? mode : (liveMission?.osd ?? "AUTO")}</span>
          <i className="osd-sep" aria-hidden="true" />
          <span>{POSTURE_OSD[posture]}</span>
          <i className="osd-sep" aria-hidden="true" />
          <span className={`osd-lock ${safetyLocked ? "" : "open"}`}>
            <Glyph name={safetyLocked ? "lock" : "unlock"} size={12} />
            {safetyLocked ? "LOCK" : "UNLOCK"}
          </span>
          {previewLive && (
            <>
              <i className="osd-sep" aria-hidden="true" />
              <span
                role="button"
                tabIndex={0}
                style={{ cursor: "pointer", pointerEvents: "auto" }}
                className={displayFps === 0 ? "osd-alert" : ""}
                onClick={(e) => {
                  e.stopPropagation();
                  setStreamNonce((n) => n + 1);
                  notify(t("正在重连视频画面流…", "Reconnecting to video stream…"));
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    e.stopPropagation();
                    setStreamNonce((n) => n + 1);
                    notify(t("正在重连视频画面流…", "Reconnecting to video stream…"));
                  }
                }}
                title={
                  (snap.video.last_sei
                    ? `SEI L${snap.video.last_sei.left_seq} / R${snap.video.last_sei.right_seq}`
                    : fmt("累计 {0} 帧", "{0} frames received", activeFrames)) + t("（点击重连画面流）", "(Click to reconnect video)")
                }
              >
                {displayFps ?? "—"} FPS
              </span>
            </>
          )}
        </span>
        {egoActive && (
          <button
            type="button"
            className="osd-pill osd-action osd-ego"
            onClick={(e) => {
              e.stopPropagation();
              void apiRequest("/api/mode", {
                method: "POST",
                role,
                body: {
                  mission_id: 1,
                  sub_mode: 0,
                  drive_mode: driveMode,
                  control_orientation: controlOrientation,
                },
              })
                .then(() =>
                  sendIntent({ forward: 0, turn: 0, gimbal_yaw: 0, pitch: 0 }).catch(() => undefined),
                )
                .then(() =>
                  notify(
                    t("已发送相机手动模式 (mission=1, sub_mode=0) 与中位摇杆压制；板载自主互动彻底关闭需固件开放 SDK 开关", "Requested Camera / Manual mode (mission=1, sub_mode=0) and neutral joystick. Fully disabling onboard interaction requires firmware support."),
                  ),
                )
                .catch((err) => notify(fmt("切换手动压制失败: {0}", "Could not switch to manual override: {0}", (err as Error).message)));
            }}
            title={t("检测到 Beni 板载生物性/自主互动引擎激活 (ego_active=1)，可能短暂干扰动作或发声；点击尝试切回相机手动模式压制", "Onboard autonomous interaction is active (ego_active=1) and may briefly affect motion or audio. Click to request Camera / Manual mode.")}
          >
            <Icon name="shield" size={12} />
            {t("自主互动 (EGO) · 压制", "Override autonomous interaction (EGO)")}
          </button>
        )}
        {boosting && (
          <span className="osd-pill osd-boost">
            <Glyph name="bolt" size={12} />
            BOOST
          </span>
        )}
        {tracking && (
          <button
            type="button"
            className="osd-pill osd-action"
            onClick={(e) => {
              e.stopPropagation();
              stopTracking();
            }}
            title={t("停止视觉追踪", "Stop visual tracking")}
          >
            <Icon name="crosshair" size={12} />
            {t("追踪中 · 停止", "Tracking · Stop")}
          </button>
        )}
      </div>

      {/* Top-right: link latency, battery, nearest obstacle */}
      <div className="osd-tr">
        <span className="osd-pill" title={t("数据通道往返延迟", "Data channel round-trip time")}>
          <span className="osd-ico">
            <Glyph name="signal" size={13} />
          </span>
          RTT <strong>{rtt !== null && rtt !== undefined ? `${rtt} ms` : "—"}</strong>
        </span>
        <span className={`osd-pill ${soc !== null && soc < 25 ? "warn" : ""}`} title={t("电池电量", "Battery level")}>
          <span className="osd-ico">
            <Glyph name="battery" size={13} />
          </span>
          {t("电量", "Battery")} <strong>{soc !== null ? `${Math.round(soc)}%` : "—"}</strong>
        </span>
        <span className={`osd-pill ${obstacleWarn ? "warn" : ""}`} title={obstacleTitle}>
          <span className="osd-ico">
            <Glyph name="radar" size={13} />
          </span>
          {t("障碍", "Obstacle")} <strong>{obstacleText}</strong>
        </span>
      </div>

      {/* Centre crosshair */}
      <svg className="osd-cross" viewBox="-17 -17 34 34" aria-hidden="true">
        <path d="M0 -13V-4M0 4v9M-13 0h9M4 0h9" />
      </svg>

      {/* Visual-target reticles, positioned in camera-frame coordinates */}
      {targets.length > 0 && (
        <div
          className="osd-targets"
          style={
            frameFit.rect
              ? {
                  left: frameFit.rect.left,
                  top: frameFit.rect.top,
                  width: frameFit.rect.width,
                  height: frameFit.rect.height,
                }
              : undefined
          }
        >
          {targets.map((t) => {
            const scale = frameFit.rect?.scale;
            const w = scale && t.width > 0 ? Math.max(56, t.width * scale) : undefined;
            const h = scale && t.height > 0 ? Math.max(56, t.height * scale) : undefined;
            return (
              <button
                key={t.id}
                type="button"
                className={`osd-target ${Number(t.target_state) === 1 ? "locked" : ""}`}
                style={{
                  left: `${finite(Number(t.center_pos_x), 0.5) * 100}%`,
                  top: `${finite(Number(t.center_pos_y), 0.5) * 100}%`,
                  width: w ?? "18%",
                  height: h ?? "32%",
                }}
                title={fmt("锁定并追踪视觉目标 #{0}", "Lock on and track target #{0}", t.id)}
                aria-label={fmt("追踪视觉目标 {0}", "Track visual target {0}", t.id)}
                onClick={(e) => {
                  e.stopPropagation();
                  trackTarget(t.id);
                }}
              >
                <i className="tl" />
                <i className="tr" />
                <i className="bl" />
                <i className="br" />
                <span className="osd-target-id">#{t.id}</span>
              </button>
            );
          })}
        </div>
      )}

      {/* Bottom-left: translucent artificial horizon + roll / pitch / yaw */}
      <div className="osd-bl osd-attitude-glass">
        <AttitudeBall rollDeg={rollDeg} pitchDeg={pitchDeg} size={78} />
        <dl className="osd-rpy">
          <dt>R</dt>
          <dd>{signed(rollDeg)}°</dd>
          <dt>P</dt>
          <dd>{signed(pitchDeg)}°</dd>
          <dt>{yawAxisLabel}</dt>
          <dd>{signed(yawDeg)}°</dd>
        </dl>
      </div>

      {/* Bottom-centre: velocity / yaw-rate / position strip */}
      <div className="osd-bc">
        <span className="osd-pill osd-strip">
          <span>
            <Glyph name="gauge" size={13} />v <strong>{signed(velocityCms / 100, 2)}</strong> m/s
          </span>
          <span className="osd-wz">
            <Glyph name="rotate" size={13} />
            wz <strong>{signed(odom?.wz ?? 0, 2)}</strong> rad/s
          </span>
          <span className="osd-xy">
            <Glyph name="pin" size={13} />X <strong>{signed(odom?.x ?? 0, 2)}</strong> m&ensp;Y{" "}
            <strong>{signed(odom?.y ?? 0, 2)}</strong> m
          </span>
        </span>
      </div>
    </div>
  );

  const panelBody =
    panelTab === "mode" ? (
      <>
        <div className="mission-grid" role="group" aria-label={t("任务模式", "Mission mode")}>
          {MISSIONS.map((m) => (
            <button
              key={m.id}
              type="button"
              className={`mission-card ${liveMission?.id === m.id ? "selected" : ""}`}
              aria-pressed={liveMission?.id === m.id}
              disabled={!connected}
              title={m.title}
              onClick={() => void selectMission(m)}
            >
              <strong>
                {m.id === "dock" && <Glyph name="bolt" size={11} />}
                {m.label}
              </strong>
              <span>{m.caption}</span>
            </button>
          ))}
        </div>
        <div className="mission-params" title={t("Manual 参数：再次点击 Manual 后生效", "Manual settings apply when you click Manual again")}>
          <Segmented<number>
            compact
            ariaLabel={t("驾驶模式", "Drive mode")}
            value={driveMode}
            onChange={setDriveMode}
            options={[
              { value: 0, label: t("标准", "Standard"), title: "drive_mode = 0" },
              { value: 1, label: t("独立云台", "Independent gimbal"), title: "drive_mode = 1" },
            ]}
          />
          <Segmented<number>
            compact
            ariaLabel={t("控制方向", "Control orientation")}
            value={controlOrientation}
            onChange={setControlOrientation}
            options={[
              { value: 2, label: t("横屏", "Landscape"), title: "control_orientation = 2" },
              { value: 1, label: t("竖屏", "Portrait"), title: t("control_orientation = 1（竖屏校验）", "control_orientation = 1 (portrait check)") },
            ]}
          />
        </div>
      </>
    ) : panelTab === "led" ? (
      <div className="led-compact">
        <div className="led-compact-ring">
          <LedRing
            pixels={connected ? snap.led.pixels : []}
            onTogglePixel={connected ? (i) => void toggleLedPixel(i) : undefined}
          />
        </div>
        <div className="led-compact-side">
          <div className="swatch-row" role="group" aria-label={t("灯效预设", "Lighting presets")}>
            {LED_PRESETS.map((preset) => (
              <button
                key={preset.id}
                type="button"
                disabled={!connected}
                className={`swatch-btn ${connected && snap.led.preset === preset.id ? "selected" : ""}`}
                title={fmt("灯效：{0}", "Lighting: {0}", preset.label)}
                aria-label={fmt("灯效：{0}", "Lighting: {0}", preset.label)}
                aria-pressed={connected && snap.led.preset === preset.id}
                onClick={() => void post("/api/led/preset", { preset: preset.id }, fmt("灯效切换为「{0}」", "Switched lighting to {0}", preset.label))}
              >
                <span
                  style={{
                    background:
                      preset.color === "conic"
                        ? "conic-gradient(#ef4444, #f59e0b, #22c55e, #06b6d4, #6366f1, #ec4899, #ef4444)"
                        : preset.color,
                  }}
                />
              </button>
            ))}
          </div>
          <div className="pill-row" role="group" aria-label={t("陪伴动作", "Companion gestures")}>
            {GESTURES.map((g) => (
              <button
                key={g.id}
                type="button"
                disabled={!connected}
                className="option-pill compact-pill"
                onClick={() => void post("/api/gesture", { kind: g.id, duration_ms: 1200 }, fmt("执行动作：{0}", "Run gesture: {0}", g.label))}
              >
                {g.label}
              </button>
            ))}
            <button
              type="button"
              className="btn btn-xs btn-ghost"
              disabled={!connected}
              title={t("G9 14-LED 逐灯走马自检", "G9 sequential test of all 14 LEDs")}
              onClick={() => void post("/api/g9/led-walk", { step_ms: 220 }, t("G9 14-LED 逐灯走马完成", "G9 test of all 14 LEDs complete"))}
            >
              <Icon name="sparkle" size={12} />
              {t("G9 走马", "G9 LED test")}
            </button>
          </div>
        </div>
      </div>
    ) : (
      <div className="speaker-compact">
        <textarea
          rows={2}
          className="speaker-input"
          disabled={!connected}
          value={sayText}
          onChange={(e) => setSayText(e.target.value)}
          placeholder={t("输入要让 Beni 立刻说出来的话…", "Enter something for Beni to say…")}
        />
        <div className="pill-row">
          <button
            type="button"
            className="btn btn-xs btn-primary"
            disabled={!connected || busy || !sayText.trim()}
            onClick={() => void sendSay()}
          >
            <Icon name="play" size={11} />
            {t("播报", "Speak")}
          </button>
          <button
            type="button"
            className="btn btn-xs btn-subtle"
            disabled={!connected}
            onClick={() =>
              apiRequest<{ spokenText: string }>("/api/voice/cancel", { method: "POST", role, body: {} })
                .then((r) => notify(fmt("已打断播报，已说出：「{0}」", "Speech interrupted. Spoken so far: “{0}”", r.spokenText)))
                .catch((e) => notify((e as Error).message))
            }
          >
            <Icon name="stop" size={10} />
            {t("打断", "Interrupt")}
          </button>
          <select
            aria-label={t("语音合成引擎", "Speech synthesis engine")}
            className="mini-select"
            disabled={!connected}
            value={provider}
            onChange={(e) => setProvider(e.target.value)}
          >
            <option value="auto">{t("跟随当前设置", "Use current settings")}</option>
            <option value="deepseek">DeepSeek TTS</option>
            <option value="system">{t("系统默认 (Apple Gryphon)", "System default (Apple Gryphon)")}</option>
            <option value="bailian">{t("阿里云百炼", "Alibaba Cloud Bailian")}</option>
            <option value="openrouter">OpenRouter</option>
            <option value="custom">{t("自定义端点", "Custom endpoint")}</option>
            <option value="tone">{t("提示音", "Sounds")}</option>
          </select>
          <button
            type="button"
            className="btn btn-xs btn-ghost"
            disabled={!connected}
            onClick={() => void post("/api/sfx", { sound_effect_id: 0 }, t("播放内置音效 0（汪汪）", "Play built-in sound 0 (bark)"))}
          >
            {t("音效 0", "Sound 0")}
          </button>
          <button
            type="button"
            className="btn btn-xs btn-ghost"
            disabled={!connected}
            onClick={() => void post("/api/sfx", { sound_effect_id: 1 }, t("播放内置音效 1（开心）", "Play built-in sound 1 (happy)"))}
          >
            {t("音效 1", "Sound 1")}
          </button>
          <button
            type="button"
            className="btn btn-xs btn-ghost"
            disabled={!connected || busy}
            onClick={() => void sendSay("__tone_1khz__")}
          >
            1 kHz
          </button>
          <button
            type="button"
            className="btn btn-xs btn-ghost"
            disabled={!connected || busy}
            title={t("G7 扬声器全链路校准", "G7 end-to-end speaker calibration")}
            onClick={() => void runG7()}
          >
            {t("G7 校准", "G7 calibration")}
          </button>
          <span className="pill-row-note">
            {connected ? fmt("已发送 {0} 帧 Opus", "Sent {0} Opus frames", snap.audio.frames_sent) : t("连接后可直出语音", "Connect to play speech")}
          </span>
        </div>
      </div>
    );

  /** Legacy `/api/voice/utterance` transcript + quick phrases — debug-only drawer over the Agent console. */
  const debugDrawer = debugOpen && role === "debug" && (
    <div className="ac-drawer" role="region" aria-label={t("旧版语音直控与原始转写调试", "Legacy direct voice control and raw transcript debugging")}>
      <div className="ac-drawer-head">
        <Icon name="terminal" size={13} />
        <strong>{t("直控调试", "Direct control")}</strong>
        <span>{t("旧版语音直控 · 原始转写（/api/voice/utterance）", "Legacy direct voice control · Raw transcript (/api/voice/utterance)")}</span>
        <button
          type="button"
          className="ac-icon-btn"
          onClick={() => setDebugOpen(false)}
          title={t("关闭直控调试", "Close direct controls")}
          aria-label={t("关闭直控调试", "Close direct controls")}
        >
          <Icon name="close" size={13} />
        </button>
      </div>
      <div className="voice-direct">
        <div className="chat-stream" ref={chatRef}>
          {snap.transcript.length === 0 ? (
            <div className="chat-empty">
              <span className="chat-empty-icon">
                <Icon name="mic" size={20} />
              </span>
              <strong>{connected ? t("暂无原始转写", "No raw transcripts yet") : t("连接机器人后可用", "Available when connected")}</strong>
              <span className="text-sm">
                {connected
                  ? t("此处绕过 Agent，直接走本地语音直控链路；说「停下」会触发本地快停。", "This sends speech directly to local voice control. Say “stop” for an immediate stop.")
                  : t("建连后可注入模拟语音、查看原始转写与本地停止词快停。", "Connect to inject simulated speech, inspect raw transcripts, or test local stop words.")}
              </span>
            </div>
          ) : (
            snap.transcript.map((item) => {
              const st = STATUS_LABEL[item.status] ?? item.status;
              const bubbleRole = item.role === "child-mic" ? "child" : item.role;
              return (
                <div key={item.id} className={`chat-msg ${bubbleRole}`}>
                  {(bubbleRole === "child" || bubbleRole === "beni") && (
                    <div className="chat-meta">
                      {ROLE_LABEL[item.role] ?? item.role} · {new Date(item.ts_ms).toLocaleTimeString(t("zh-CN", "en-US"))}
                      {st ? ` · ${st}` : ""}
                    </div>
                  )}
                  <div className="chat-bubble">{item.text}</div>
                </div>
              );
            })
          )}
        </div>

        <div className="voice-direct-foot">
          <div className="pill-row">
            {QUICK_PHRASES.map((phrase) => (
              <button
                key={phrase}
                type="button"
                disabled={!connected || sendingUtterance}
                className={`option-pill compact-pill ${phrase.includes(t("停", "Stop")) ? "danger" : ""}`}
                onClick={() => void sendUtterance(phrase)}
              >
                {phrase}
              </button>
            ))}
          </div>

          <div className="voice-composer">
            <button
              type="button"
              disabled={!connected}
              className={`mic-trigger ${listening ? "live" : ""}`}
              onClick={toggleBrowserMic}
              title={listening ? t("停止收音", "Stop listening") : t("麦克风说话（Web Speech zh-CN）", "Speak into the microphone (Web Speech, English)")}
            >
              <Icon name={listening ? "stop" : "mic"} size={18} />
            </button>
            <input
              type="text"
              disabled={!connected || sendingUtterance}
              placeholder={
                !connected
                  ? t("未连接机器人，暂不可发送语音输入", "Connect the robot to send voice input")
                  : listening
                    ? t("正在聆听…", "Listening…")
                    : t("注入一句原始语音文本，回车发送（说「停下」立刻急停）", "Type a voice command and press Enter. Say “stop” for an immediate stop.")
              }
              value={childInput}
              onChange={(e) => setChildInput(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && connected && !sendingUtterance) void sendUtterance(childInput);
              }}
            />
            <button
              type="button"
              className="btn btn-primary btn-icon"
              disabled={!connected || sendingUtterance || !childInput.trim()}
              onClick={() => void sendUtterance(childInput)}
              title={t("发送", "Send")}
            >
              <Icon name="send" size={16} />
            </button>
          </div>
        </div>
      </div>
    </div>
  );

  const renderAgentConsole = (opts?: { onCollapse?: () => void; compact?: boolean }) => (
    <AgentConsole
      role={role}
      demoMode={demoMode}
      omni={omni}
      onOmniChange={onOmniChange}
      handsFree={handsFree}
      dshStatus={dshStatus}
      onDshStatusChange={onDshStatusChange}
      onOpenFullAgent={onOpenFullAgent}
      onOpenDshSettings={onOpenDshSettings}
      onOpenVoiceSettings={onOpenVoiceSettings}
      onActiveSessionChange={onActiveSessionChange}
      onCollapse={opts?.onCollapse}
      compact={opts?.compact}
      notify={notify}
      headerExtra={
        !opts?.compact && role === "debug" ? (
          <button
            type="button"
            className={`ac-head-btn ac-debug-btn ${debugOpen ? "active" : ""}`}
            aria-pressed={debugOpen}
            onClick={() => setDebugOpen((v) => !v)}
            title={t("旧版语音直控与原始转写调试", "Legacy direct voice control and raw transcript debugging")}
          >
            <Icon name="terminal" size={13} />
            <span className="ac-btn-label">{t("直控调试", "Direct control")}</span>
          </button>
        ) : undefined
      }
      drawer={debugDrawer}
    />
  );
  const agentConsoleEl = renderAgentConsole();

  const boostPointerHandlers = {
    onPointerDown: (e: React.PointerEvent<HTMLButtonElement>) => {
      if (!canDrive || safetyLocked) return;
      try {
        e.currentTarget.setPointerCapture(e.pointerId);
      } catch {
        // ignore
      }
      stickBoostRef.current = true;
      setStickBoost(true);
      triggerHaptic("light");
    },
    onPointerUp: () => {
      stickBoostRef.current = false;
      setStickBoost(false);
    },
    onPointerCancel: () => {
      stickBoostRef.current = false;
      setStickBoost(false);
    },
    onLostPointerCapture: () => {
      stickBoostRef.current = false;
      setStickBoost(false);
    },
    onContextMenu: (e: React.MouseEvent) => e.preventDefault(),
  };

  /** Compact collapsible 3D Digital Twin PiP overlaid in a corner of the camera stage. */
  const renderCorner3dPip = (pipTheme: ColorMode, extraClass = "") => {
    if (stageIs3d) return null;
    if (!mobilePrefs.show3dPip) {
      return (
        <button
          type="button"
          className={`corner-3d-toggle ${extraClass}`}
          onClick={(e) => {
            e.stopPropagation();
            triggerHaptic("light");
            setMobilePrefs({ show3dPip: true });
          }}
          title={t("展开 3D 数字孪生小窗", "Expand 3D digital twin")}
        >
          <Glyph name="cube" size={12} />
          <span>3D</span>
        </button>
      );
    }
    return (
      <div
        className={`corner-3d-pip ${pipTheme === "dark" ? "is-dark" : ""} ${extraClass}`}
        onClick={(e) => e.stopPropagation()}
      >
        <Beni3DViewport
          compact
          fill
          snap={snap}
          colorMode={pipTheme}
          onPartTap={handlePartTap}
        />
        <button
          type="button"
          className="corner-3d-close"
          onClick={() => {
            triggerHaptic("light");
            setMobilePrefs({ show3dPip: false });
          }}
          title={t("收起 3D 小窗", "Collapse 3D view")}
          aria-label={t("收起 3D 小窗", "Collapse 3D view")}
        >
          <Icon name="close" size={11} />
        </button>
      </div>
    );
  };

  const pauseBanner = paused && (
    <div className="notice danger cockpit-banner">
      <div>
        <strong>{t("机器人当前处于 PAUSED 锁定状态", "Robot is locked in PAUSED state")}</strong>
        {t("触发方：", "Triggered by: ")}{snap.body_state.pause?.by ?? t("未知", "Unknown")} {t("· 原因：", "· Reason: ")}{snap.body_state.pause?.reason ?? t("急停", "Emergency stop")}
        {t("。仅监护人或调试台可解除恢复。", ". Only a guardian or the debug console can resume.")}
      </div>
      <button type="button" className="btn btn-sm btn-ok" onClick={() => void resumeFromPause()}>
        {t("解除暂停", "Resume")}
      </button>
    </div>
  );

  // =========================================================================
  // MODE 1: Dedicated iPhone Portrait Layout (1A Drive + 1B Agent, 100dvh)
  // =========================================================================
  const phoneLayout = (
    <div className="phone-cockpit">
      {pauseBanner}

      {/* Top Live Stage — larger in Drive pane, compact pinned strip in Agent pane */}
      <section
        className={`phone-stage ${phonePane === "agent" ? "is-compact" : ""}`}
        aria-label={t("实时主画面", "Live main view")}
      >
        <div className="hero-media">
          {hudDrivingOpen ? (
            <div className="hero-empty">
              <Icon name="joystick" size={20} />
              <strong>{t("全屏横屏驾驶中", "Fullscreen landscape drive")}</strong>
            </div>
          ) : stageIs3d ? (
            <div className="hero-3d">
              <Beni3DViewport
                fill
                snap={snap}
                colorMode={colorMode}
                onOpenSettings={onOpenSettings}
                onPartTap={handlePartTap}
              />
            </div>
          ) : (
            cameraMedia(false, true)
          )}
        </div>

        {/* Clean non-overlapping top floating overlay */}
        <div className="touch-stage-top">
          <div className="touch-stage-group">
            <div className="touch-cam-seg" role="tablist" aria-label={t("画面切换", "Switch view")}>
              {(
                [
                  ["main", t("主摄", "Main camera")],
                  ["stereo", t("双目", "Stereo")],
                ] as Array<[CameraId, string]>
              ).map(([c, label]) => (
                <button
                  key={c}
                  type="button"
                  role="tab"
                  aria-selected={!stageIs3d && camera === c}
                  className={!stageIs3d && camera === c ? "active" : ""}
                  onClick={() => selectStageView(c)}
                >
                  {label}
                </button>
              ))}
            </div>

            {connected && (
              <button
                type="button"
                className={`touch-glass-pill ${previewLive ? "is-live" : ""}`}
                onClick={previewLive ? stopPreview : startPreview}
              >
                <Icon name={previewLive ? "stop" : "play"} size={11} />
                <span>{previewLive ? (displayFps ? `${displayFps}fps` : t("停流", "Stop stream")) : t("开流", "Start stream")}</span>
              </button>
            )}

            {connected && !stageIs3d && (
              <VideoQualityPopoverButton
                variant="touch"
                snap={snap}
                connected={connected}
                role={role}
                notify={notify}
                onForceMainView={() => {
                  setStageView("main");
                  setCamera("main");
                }}
                onStreamChanged={() => setStreamNonce((n) => n + 1)}
                onOpenRobotSettings={onOpenSettings}
              />
            )}
          </div>

          <div className="touch-stage-group">
            {!stageIs3d && (() => {
              const isCover = resolveVideoFit(true) === "cover";
              return (
                <button
                  type="button"
                  className={`touch-glass-pill ${isCover ? "is-active" : ""}`}
                  aria-pressed={isCover}
                  onClick={() => toggleVideoFit(true)}
                  title={
                    isCover
                      ? t("当前：铺满画面（裁切部分视野）· 点击切换为完整视野", "Current: fill (cropped). Click for the full field of view.")
                      : t("当前：完整视野（保留全部画面）· 点击切换为铺满画面", "Current: fit (full image). Click to fill the screen.")
                  }
                >
                  <Glyph name={isCover ? "fitFill" : "fitContain"} size={12} />
                  <span>{isCover ? t("铺满", "Fill") : t("完整", "Fit")}</span>
                </button>
              );
            })()}
            <button
              type="button"
              className="touch-glass-pill is-accent"
              onClick={() => openDrivingHud(false)}
              title={t("进入全屏横屏 FPS 驾驶模式", "Enter fullscreen landscape first-person drive")}
            >
              <Glyph name="maximize" size={12} />
              <span>{phonePane === "agent" ? t("全屏", "Fullscreen") : t("全屏横屏", "Fullscreen landscape")}</span>
            </button>
          </div>
        </div>

        {/* Bottom-left translucent AttitudeBall + speed (shown over active live stream so empty-state CTA stays clear) */}
        {connected && previewLive && !stageIs3d && !hudDrivingOpen && (
          <div className="touch-stage-bl">
            <div className="osd-attitude-glass is-compact">
              <AttitudeBall rollDeg={rollDeg} pitchDeg={pitchDeg} size={phonePane === "agent" ? 36 : 46} />
              <div className="touch-att-meta">
                <span>
                  P {signed(pitchDeg)}°{phonePane === "drive" ? ` · R ${signed(rollDeg)}°` : ""}
                </span>
                <strong>
                  {(velocityCms / 100).toFixed(2)} m/s · {POSTURE_OSD[posture]}
                </strong>
              </div>
            </div>
          </div>
        )}

        {/* Bottom-right collapsible 3D Digital Twin PiP (only when connected so offline connect/mock CTAs stay clear) */}
        {connected && !hudDrivingOpen && renderCorner3dPip(colorMode, phonePane === "agent" ? "is-mini" : "")}
      </section>

      {/* Bottom primary area: 1A Touch Driving Deck OR 1B Full Agent Console */}
      {phonePane === "drive" ? (
        <section className="phone-drive-card" aria-label={t("触控驾驶控制", "Touch drive controls")}>
          <div className="phone-posture-grid" role="radiogroup" aria-label={t("机身姿态", "Body posture")}>
            {(
              [
                ["stowed", t("收纳", "Stow")],
                ["crouch", t("蹲伏", "Crouch")],
                ["stand", t("站立", "Stand")],
              ] as Array<[PostureState, string]>
            ).map(([id, label]) => (
              <button
                key={id}
                type="button"
                role="radio"
                aria-checked={posture === id}
                className={`phone-rung ${posture === id ? "active" : ""}`}
                disabled={!connected}
                onClick={() => {
                  if (posture !== id) requestPosture(id);
                }}
              >
                <PostureGlyph posture={id} />
                <span>{label}</span>
              </button>
            ))}
            <button
              type="button"
              className={`phone-rung jump ${jumping ? "firing" : ""} ${safetyLocked ? "locked" : ""}`}
              disabled={!connected}
              onClick={() => {
                if (posture === "stand") fireJump();
                else showHint(t("需先站立再跳跃", "Stand up before jumping"), true);
              }}
            >
              <Glyph name={safetyLocked ? "lock" : "jump"} size={13} />
              <span>{t("跳跃", "Jump")}</span>
            </button>
          </div>

          <div className="phone-sticks-zone">
            <TouchJoystick
              label={t("位移", "Movement")}
              axisLabels={{ up: t("前", "Forward"), down: t("后", "Back"), left: t("左", "Left"), right: t("右", "Right") }}
              disabled={!canDrive}
              size={viewport.width <= 375 ? 116 : 128}
              onGrab={() => {
                if (postureRef.current === "stowed") showHint(t("请先点上方「站立」离开收纳", "Select Stand above to leave the stowed position"), true);
              }}
              onChange={(vec) => {
                moveStickRef.current = vec;
              }}
            />

            <div className="phone-center-col">
              <button
                type="button"
                className={`phone-side-act ${stickBoost ? "is-down" : ""}`}
                disabled={!canDrive || safetyLocked}
                {...boostPointerHandlers}
              >
                <Glyph name={safetyLocked ? "lock" : "bolt"} size={13} />
                <span>{safetyLocked ? t("已限速", "Speed limited") : t("按住加速", "Hold to boost")}</span>
              </button>

              {onToggleSafetyLock && (
                <button
                  type="button"
                  className={`phone-side-act ${safetyLocked ? "" : "is-warn"}`}
                  disabled={safetyBusy || role !== "debug"}
                  onClick={onToggleSafetyLock}
                >
                  <Glyph name={safetyLocked ? "lock" : "unlock"} size={13} />
                  <span>{safetyLocked ? t("安全锁", "Safety lock") : t("已解锁", "Unlocked")}</span>
                </button>
              )}

              <button
                type="button"
                className="phone-side-act"
                onClick={() => {
                  triggerHaptic("light");
                  setPanelTab("led");
                  setTouchExtrasOpen(true);
                }}
              >
                <Icon name="sparkle" size={13} />
                <span>{t("眼灯/语音", "Eyes / voice")}</span>
              </button>
            </div>

            <TouchJoystick
              label={t("方向 / 云台", "Steering / gimbal")}
              axisLabels={{ up: t("仰", "Up"), down: t("俯", "Down"), left: t("左转", "Turn left"), right: t("右转", "Turn right") }}
              disabled={!canDrive}
              size={viewport.width <= 375 ? 116 : 128}
              onChange={(vec) => {
                gimbalStickRef.current = vec;
              }}
            />
          </div>

          <div className="phone-mission-row" role="group" aria-label={t("任务模式", "Mission mode")}>
            {MISSIONS.map((m) => (
              <button
                key={m.id}
                type="button"
                className={`phone-mission-pill ${liveMission?.id === m.id ? "active" : ""}`}
                disabled={!connected}
                onClick={() => void selectMission(m)}
              >
                {m.label}
              </button>
            ))}
          </div>
        </section>
      ) : (
        <section className="agent-card phone-agent-card">{agentConsoleEl}</section>
      )}
    </div>
  );

  // =========================================================================
  // MODE 3: Unified iPad Landscape Cockpit (Unobstructed Camera + Upper-Right Agent + Full-Width Bottom Deck)
  //         Switches directly with Mode 4 Fullscreen FPS HUD via the top-right「全屏」button.
  // =========================================================================
  const tabletLayout = (
    <div className="ipad-cockpit">
      {pauseBanner}

      <div className={`ipad-shell mode-deck ${ipadAgentOpen ? "agent-open" : "agent-hidden"}`}>
        {/* Upper-left Unobstructed Live Camera Stage */}
        <section className="ipad-stage" aria-label={t("iPad 主视窗", "iPad main view")}>
          <div className="hero-media">
            {hudDrivingOpen ? (
              <div className="hero-empty">
                <Icon name="joystick" size={22} />
                <strong>{t("全屏横屏驾驶中", "Fullscreen landscape drive")}</strong>
              </div>
            ) : stageIs3d ? (
              <div className="hero-3d">
                <Beni3DViewport
                  fill
                  snap={snap}
                  colorMode={colorMode}
                  onOpenSettings={onOpenSettings}
                  onPartTap={handlePartTap}
                />
              </div>
            ) : (
              cameraMedia(false, true)
            )}
          </div>

          {/* Subtle crosshair & visual targets */}
          {connected && !stageIs3d && !hudDrivingOpen && (
            <>
              <svg className="osd-cross" viewBox="-17 -17 34 34" aria-hidden="true">
                <path d="M0 -13V-4M0 4v9M-13 0h9M4 0h9" />
              </svg>
              {targets.length > 0 && (
                <div className="osd-targets">
                  {targets.map((t) => (
                    <button
                      key={t.id}
                      type="button"
                      className={`osd-target ${Number(t.target_state) === 1 ? "locked" : ""}`}
                      style={{
                        left: `${finite(Number(t.center_pos_x), 0.5) * 100}%`,
                        top: `${finite(Number(t.center_pos_y), 0.5) * 100}%`,
                        width: "16%",
                        height: "28%",
                      }}
                      onClick={() => trackTarget(t.id)}
                    >
                      <i className="tl" />
                      <i className="tr" />
                      <i className="bl" />
                      <i className="br" />
                      <span className="osd-target-id">#{t.id}</span>
                    </button>
                  ))}
                </div>
              )}
            </>
          )}

          {/* Clean Top Stage Bar: Camera | Fit | Agent | Fullscreen */}
          <div className={`touch-stage-top ipad-stage-top ${ipadAgentOpen ? "is-compact" : ""}`}>
            <div className="touch-stage-group">
              <div className="touch-cam-seg" role="tablist" aria-label={t("画面切换", "Switch view")}>
                {(
                  [
                    ["main", ipadAgentOpen ? t("主摄", "Main camera") : t("主摄实景", "Main camera feed")],
                    ["stereo", t("双目", "Stereo")],
                    ["3d", "3D"],
                  ] as Array<[StageView, string]>
                ).map(([v, label]) => (
                  <button
                    key={v}
                    type="button"
                    role="tab"
                    aria-selected={stageView === v}
                    className={stageView === v ? "active" : ""}
                    onClick={() => selectStageView(v)}
                  >
                    {label}
                  </button>
                ))}
              </div>

              {connected && !stageIs3d && (
                <button
                  type="button"
                  className={`touch-glass-pill ${previewLive ? "is-live" : ""}`}
                  onClick={previewLive ? stopPreview : startPreview}
                >
                  <Icon name={previewLive ? "stop" : "play"} size={12} />
                  <span>
                    {previewLive
                      ? ipadAgentOpen
                        ? `${displayFps ?? "—"} FPS`
                        : fmt("{0} FPS · 停流", "{0} FPS · Stop stream", displayFps ?? "—")
                      : t("开启预览", "Start preview")}
                  </span>
                </button>
              )}

              {connected && !stageIs3d && (
                <VideoQualityPopoverButton
                  variant="touch"
                  snap={snap}
                  connected={connected}
                  role={role}
                  notify={notify}
                  onForceMainView={() => {
                    setStageView("main");
                    setCamera("main");
                  }}
                  onStreamChanged={() => setStreamNonce((n) => n + 1)}
                  onOpenRobotSettings={onOpenSettings}
                />
              )}

              {connected && (
                <span className={`touch-glass-pill ${obstacleWarn ? "is-warn" : ""}`}>
                  <Glyph name="radar" size={12} />
                  <span>{obstacleText}</span>
                </span>
              )}
            </div>

            <div className="touch-stage-group">
              {!stageIs3d && (() => {
                const isCover = resolveVideoFit(true) === "cover";
                return (
                  <button
                    type="button"
                    className={`touch-glass-pill ${isCover ? "is-active" : ""}`}
                    aria-pressed={isCover}
                    onClick={() => toggleVideoFit(true)}
                    title={
                      isCover
                        ? t("当前：铺满画面 · 点击切换为完整视野", "Current: fill. Click to fit the full image.")
                        : t("当前：完整视野 · 点击切换为铺满画面", "Current: fit. Click to fill the screen.")
                    }
                  >
                    <Glyph name={isCover ? "fitFill" : "fitContain"} size={13} />
                    <span>{isCover ? t("铺满", "Fill") : ipadAgentOpen ? t("完整", "Fit") : t("完整视野", "Full view")}</span>
                  </button>
                );
              })()}

              <button
                type="button"
                className={`touch-glass-pill ${ipadAgentOpen ? "is-active" : ""}`}
                aria-pressed={ipadAgentOpen}
                onClick={() => {
                  triggerHaptic("light");
                  setIpadAgentOpen((v) => !v);
                }}
                title={ipadAgentOpen ? t("收起右上 Agent", "Collapse agent panel") : t("展开右上 Agent", "Expand agent panel")}
              >
                <Icon name="panelRight" size={12} />
                <span>Agent</span>
              </button>

              <button
                type="button"
                className="touch-glass-pill is-accent"
                onClick={() => openDrivingHud(false)}
                title={t("切换到 100% 画面全屏模式", "Switch to video-only fullscreen")}
              >
                <Glyph name="maximize" size={13} />
                <span>{ipadAgentOpen ? t("全屏", "Fullscreen") : t("画面全屏", "Fullscreen video")}</span>
              </button>
            </div>
          </div>

          {/* Left-top Translucent AttitudeBall (below top bar) */}
          {connected && !stageIs3d && !hudDrivingOpen && (
            <div className="ipad-stage-att">
              <div className="osd-attitude-glass">
                <AttitudeBall rollDeg={rollDeg} pitchDeg={pitchDeg} size={54} />
                <div className="touch-att-meta">
                  <span>
                    R {signed(rollDeg)}° · P {signed(pitchDeg)}° · {yawAxisLabel} {signed(yawDeg)}°
                  </span>
                  <strong>
                    {(velocityCms / 100).toFixed(2)} m/s · {POSTURE_OSD[posture]}
                  </strong>
                </div>
              </div>
            </div>
          )}
        </section>

        {/* Upper-Right Agent Console (directly above the right joystick; stays mounted via CSS when hidden) */}
        <aside
          className={`agent-card ipad-deck-agent ${ipadAgentOpen ? "" : "is-collapsed"}`}
          aria-hidden={!ipadAgentOpen}
        >
          {!hudDrivingOpen &&
            renderAgentConsole({
              onCollapse: () => {
                triggerHaptic("light");
                setIpadAgentOpen(false);
              },
            })}
        </aside>

        {/* Full-Width Bottom Cockpit Deck:
            Far-Left Move Stick | Posture & Mode · Quick Gestures & LED · 3D Digital Twin | Far-Right Direction/Look Stick */}
        {!hudDrivingOpen && (
          <section className="ipad-bottom-deck" aria-label={t("iPad 底部驾驶控制栏", "iPad drive controls")}>
            <div className="ipad-deck-stick left">
              <TouchJoystick
                variant="deck"
                label={t("位移", "Movement")}
                axisLabels={{ up: t("前", "Forward"), down: t("后", "Back"), left: t("左", "Left"), right: t("右", "Right") }}
                disabled={!canDrive}
                size={114}
                onGrab={() => {
                  if (postureRef.current === "stowed") showHint(t("请先点「站立」离开收纳", "Select Stand to leave the stowed position"), true);
                }}
                onChange={(vec) => {
                  moveStickRef.current = vec;
                }}
              />
            </div>

            <div className="ipad-deck-center">
              {/* Group 1: Posture + Mission + Boost */}
              <div className="ipad-deck-group">
                <div className="ipad-deck-label">{t("姿态与模式", "Posture and mode")}</div>
                <div className="ipad-deck-row">
                  {(
                    [
                      ["stowed", t("收纳", "Stow")],
                      ["crouch", t("蹲伏", "Crouch")],
                      ["stand", t("站立", "Stand")],
                    ] as Array<[PostureState, string]>
                  ).map(([id, label]) => (
                    <button
                      key={id}
                      type="button"
                      className={`ipad-deck-btn ${posture === id ? "active" : ""}`}
                      disabled={!connected}
                      onClick={() => {
                        if (posture !== id) requestPosture(id);
                      }}
                    >
                      {label}
                    </button>
                  ))}
                  <button
                    type="button"
                    className={`ipad-deck-btn ${jumping ? "active" : ""} ${safetyLocked ? "locked" : ""}`}
                    disabled={!connected}
                    onClick={() => {
                      if (posture === "stand") fireJump();
                      else showHint(t("请先站立再跳跃", "Stand up before jumping"), true);
                    }}
                  >
                    {t("跳跃", "Jump")}
                  </button>
                </div>
                <div className="ipad-deck-row">
                  {MISSIONS.filter((m) => m.id !== "spotlight").map((m) => (
                    <button
                      key={m.id}
                      type="button"
                      className={`ipad-deck-btn subtle ${liveMission?.id === m.id ? "active" : ""}`}
                      disabled={!connected}
                      onClick={() => void selectMission(m)}
                    >
                      {m.label}
                    </button>
                  ))}
                  <button
                    type="button"
                    className={`ipad-deck-btn boost ${stickBoost ? "is-down" : ""}`}
                    disabled={!canDrive || safetyLocked}
                    {...boostPointerHandlers}
                    title={t("按住双倍摇杆速度", "Hold for double joystick speed")}
                  >
                    <Glyph name="bolt" size={12} />
                    <span>{stickBoost ? "BOOST" : t("加速", "Boost")}</span>
                  </button>
                </div>
              </div>

              <span className="ipad-deck-divider" aria-hidden="true" />

              {/* Group 2: Quick Gestures + LED/Speaker + Telemetry */}
              <div className="ipad-deck-group">
                <div className="ipad-deck-label">{t("快捷动作与机身", "Quick actions and body controls")}</div>
                <div className="ipad-deck-row">
                  {GESTURES.slice(0, 4).map((g) => (
                    <button
                      key={g.id}
                      type="button"
                      className="ipad-deck-btn subtle"
                      disabled={!connected}
                      onClick={() => void post("/api/gesture", { kind: g.id, duration_ms: 1200 }, fmt("执行动作：{0}", "Run gesture: {0}", g.label))}
                    >
                      {g.compactLabel ?? g.label}
                    </button>
                  ))}
                </div>
                <div className="ipad-deck-row">
                  <button
                    type="button"
                    className="ipad-deck-btn subtle"
                    onClick={() => {
                      triggerHaptic("light");
                      setPanelTab("led");
                      setTouchExtrasOpen(true);
                    }}
                  >
                    <Icon name="volume" size={12} />
                    <span>{t("眼灯 / 扬声器", "Eyes / speaker")}</span>
                  </button>
                  <span className={`ipad-deck-stat ${obstacleWarn ? "warn" : ""}`}>
                    {connected ? `${(velocityCms / 100).toFixed(2)} m/s · ${obstacleText}` : t("未连接机身", "Robot disconnected")}
                  </span>
                </div>
              </div>

              {/* Group 3: Embedded 3D Digital Twin (zero camera obstruction) */}
              {!stageIs3d && mobilePrefs.show3dPip && (
                <>
                  <span className="ipad-deck-divider" aria-hidden="true" />
                  <div className={`ipad-deck-3d ${colorMode === "dark" ? "is-dark" : ""}`}>
                    <Beni3DViewport
                      compact
                      fill
                      snap={snap}
                      colorMode={colorMode}
                      onPartTap={handlePartTap}
                    />
                  </div>
                </>
              )}
            </div>

            <div className="ipad-deck-stick right">
              <TouchJoystick
                variant="deck"
                label={t("方向 / 视角", "Steering / view")}
                axisLabels={{ up: t("仰", "Up"), down: t("俯", "Down"), left: t("左转", "Turn left"), right: t("右转", "Turn right") }}
                disabled={!canDrive}
                size={114}
                onChange={(vec) => {
                  gimbalStickRef.current = vec;
                }}
              />
            </div>
          </section>
        )}
      </div>
    </div>
  );

  // =========================================================================
  // DESKTOP LAYOUT (preserved studio ergonomics + clean translucent OSD, no WASD)
  // =========================================================================
  const desktopLayout = (
    <div className="cockpit">
      {pauseBanner}

      <div className="cockpit-grid">
        {/* Left ~62%: hero live stage + 3D twin / driving deck */}
        <div className="cockpit-main">
          <section className="stage-card" aria-label={t("实时舞台", "Live view")}>
            <header className="stage-head">
              <div className="stage-views" role="tablist" aria-label={t("主视窗视图", "Main view")}>
                {(
                  [
                    ["main", t("主摄实景", "Main camera feed"), "camera"],
                    ["stereo", t("双目", "Stereo"), "stereo"],
                    ["3d", t("3D 机身", "3D body"), "cube"],
                  ] as Array<[StageView, string, keyof typeof GLYPHS]>
                ).map(([view, label, glyph]) => (
                  <button
                    key={view}
                    type="button"
                    role="tab"
                    aria-selected={stageView === view}
                    className={`stage-view ${stageView === view ? "active" : ""}`}
                    onClick={() => selectStageView(view)}
                  >
                    <Glyph name={glyph} size={14} />
                    <span>{label}</span>
                  </button>
                ))}
              </div>

              {connected && (
                <button
                  type="button"
                  className={`stage-quick ${previewLive ? "live" : ""}`}
                  onClick={previewLive ? stopPreview : startPreview}
                  title={previewLive ? t("关闭视频预览", "Stop video preview") : fmt("开启{0}实时预览", "Start {0} preview", cameraLabel)}
                >
                  <Icon name={previewLive ? "stop" : "play"} size={11} />
                  <span>{previewLive ? t("停止预览", "Stop preview") : t("开启预览", "Start preview")}</span>
                </button>
              )}

              {connected && (
                <VideoQualityPopoverButton
                  variant="stage"
                  snap={snap}
                  connected={connected}
                  role={role}
                  notify={notify}
                  onForceMainView={() => {
                    setStageView("main");
                    setCamera("main");
                  }}
                  onStreamChanged={() => setStreamNonce((n) => n + 1)}
                  onOpenRobotSettings={onOpenSettings}
                />
              )}

              <div className="stage-head-right">
                <button
                  type="button"
                  className={`stage-pill kbd-pill stage-kbd-desktop ${kbdActive ? "armed" : ""}`}
                  aria-pressed={kbdActive}
                  disabled={!canDrive}
                  onClick={toggleKbd}
                  title={
                    driveBlock ??
                    (kbdActive
                      ? t("键盘驾驶已启用（主摄/双目/3D 机身通用）：WASD/方向键移动 · IJKL 云台 · Space 起跳 · C 蹲趴 · Esc 暂停", "Keyboard drive active in all views. Move with WASD or arrows, aim with IJKL, jump with Space, crouch with C, pause with Esc.")
                      : t("点击此处或画面即可启用键盘驾驶（输入框与弹窗内自动静音）", "Click here or the video to enable keyboard drive. It pauses in text fields and dialogs."))
                  }
                >
                  <Glyph name="keyboard" size={15} />
                  <span>{kbdActive ? t("键盘控制中", "Keyboard active") : t("键盘", "Keyboard")}</span>
                  <span className="stage-pill-sub">{kbdActive ? t("· Esc 暂停", "· Esc to pause") : t("· 点击启用", "· Click to enable")}</span>
                </button>
                <button
                  type="button"
                  className={`stage-pill kbd-pill ${gamepadConnected ? "armed" : ""}`}
                  onClick={() =>
                    showHint(
                      gamepadConnected
                        ? fmt("{0} 已连接 — {1}", "{0} connected — {1}", gamepadName ?? t("手柄", "Gamepad"), GAMEPAD_LEGEND_MSG)
                        : t(`尚未检测到手柄：连接蓝牙或 USB 游戏手柄（Xbox / DualSense / Switch Pro 等）并轻按任意键即自动激活`, "No gamepad detected. Connect a Bluetooth or USB controller (Xbox, DualSense, Switch Pro, etc.) and press any button."),
                    )
                  }
                  title={gamepadConnected ? fmt("{0} 已连接 · {1}", "{0} connected · {1}", gamepadName ?? t("手柄", "Gamepad"), GAMEPAD_LEGEND_MSG) : t("连接蓝牙/USB 手柄后按任意键即自动接入控制", "Connect a Bluetooth or USB gamepad and press any button")}
                >
                  <StatusDot tone={gamepadActive ? "accent" : gamepadConnected ? "ok" : "neutral"} />
                  <span>{gamepadConnected ? (gamepadName ?? t("手柄已连", "Gamepad connected")) : t("手柄", "Gamepad")}</span>
                  {gamepadConnected && (
                    <span className="stage-pill-sub">{gamepadActive ? t("· 操控中", "· Controlling") : t("· 就绪", "· Ready")}</span>
                  )}
                </button>
                <button
                  type="button"
                  className={`stage-pill hud-drive-pill ${hudDrivingOpen ? "active" : ""}`}
                  onClick={() => openDrivingHud(false)}
                  title={t("打开全屏触控 FPS 驾驶模式", "Open fullscreen touch driving controls")}
                >
                  <Icon name="joystick" size={14} />
                  <span>{t("驾驶 HUD", "Drive HUD")}</span>
                </button>
                {!stageIs3d && (() => {
                  const isCover = resolveVideoFit(false) === "cover";
                  return (
                    <button
                      type="button"
                      className={`stage-pill hud-pill ${isCover ? "on" : ""}`}
                      aria-pressed={isCover}
                      onClick={() => toggleVideoFit(false)}
                      title={
                        isCover
                          ? t("当前：铺满画面（牺牲部分上下/左右视野填满视窗）· 点击切换为「完整视野」", "Current: fill (cropped to fit). Click to see the full field of view.")
                          : t("当前：完整视野（保留全部上下/左右视野不裁切）· 点击切换为「铺满画面」", "Current: full field of view. Click to fill the screen.")
                      }
                    >
                      <Glyph name={isCover ? "fitFill" : "fitContain"} size={14} />
                      <span>{isCover ? t("铺满", "Fill") : t("完整视野", "Full view")}</span>
                    </button>
                  );
                })()}
                <button
                  type="button"
                  className={`stage-pill hud-pill ${hudEnabled ? "on" : ""}`}
                  aria-pressed={hudEnabled}
                  onClick={() => setHudEnabled((v) => !v)}
                  title={hudEnabled ? t("隐藏画面仪表叠加层", "Hide instrument overlay") : t("显示画面仪表叠加层", "Show instrument overlay")}
                >
                  HUD
                </button>
                <button
                  type="button"
                  className="stage-pill"
                  onClick={toggleFullscreen}
                  title={isFullscreen ? t("退出全屏", "Exit fullscreen") : t("全屏显示实时舞台", "Show live view fullscreen")}
                >
                  <Glyph name={isFullscreen ? "minimize" : "maximize"} size={14} />
                  <span>{isFullscreen ? t("退出", "Exit") : t("全屏", "Fullscreen")}</span>
                </button>
              </div>
            </header>

            <div
              ref={stageRef}
              className={`hero-stage ${kbdActive || gamepadActive ? "armed" : ""} ${canDrive && !kbdActive ? "can-arm" : ""}`}
              data-view={stageView}
              onClick={armFromStage}
            >
              {hudDrivingOpen ? (
                <div className="hero-empty" onClick={(e) => e.stopPropagation()}>
                  <span className="hero-empty-icon">
                    <Icon name="joystick" size={20} />
                  </span>
                  <strong>{t("全屏驾驶 HUD 运行中", "Fullscreen drive HUD active")}</strong>
                  <span>{t("退出 HUD 后恢复常规舞台画面", "Exit the HUD to return to the standard view")}</span>
                </div>
              ) : stageIs3d ? (
                <div className="hero-3d">
                  <Beni3DViewport
                    fill
                    snap={snap}
                    colorMode={colorMode}
                    onOpenSettings={onOpenSettings}
                    onPartTap={handlePartTap}
                  />
                </div>
              ) : (
                <div className="hero-media">{cameraMedia(false)}</div>
              )}
              {!hudDrivingOpen && osd}
              {isFullscreen && !hudDrivingOpen && (
                <button
                  type="button"
                  className="hero-exit-fs"
                  onClick={(e) => {
                    e.stopPropagation();
                    toggleFullscreen();
                  }}
                >
                  <Glyph name="minimize" size={13} />
                  {t("退出全屏", "Exit fullscreen")}
                </button>
              )}
            </div>
          </section>

          <section className="deck" aria-label={t("数字孪生与驾驶控制", "Digital twin and drive controls")}>
            <div className="deck-tile">
              {hudDrivingOpen ? (
                <div className="tile-cam-empty">
                  <Icon name="joystick" size={18} />
                </div>
              ) : stageIs3d ? (
                <div className="tile-cam">
                  {cameraMedia(true, true)}
                  <span className="tile-cam-tag">{cameraLabel}</span>
                  <button
                    type="button"
                    className="tile-expand"
                    onClick={() => selectStageView(camera)}
                    title={fmt("在主舞台显示{0}画面", "Show {0} in the main view", cameraLabel)}
                    aria-label={fmt("在主舞台显示{0}画面", "Show {0} in the main view", cameraLabel)}
                  >
                    <Glyph name="expand" size={13} />
                  </button>
                </div>
              ) : (
                <Beni3DViewport
                  compact
                  fill
                  snap={snap}
                  colorMode={colorMode}
                  onPartTap={handlePartTap}
                  onExpand={() => selectStageView("3d")}
                />
              )}
            </div>

            <div className="deck-ctl">
              <div className="deck-top">
                <h2 className="deck-title">{t("驾驶控制", "Drive controls")}</h2>

                <div className="ladder" role="radiogroup" aria-label={t("机身姿态", "Body posture")}>
                  {rung("stowed", t("趴地收纳", "Stowed"))}
                  <span className="rung-link" aria-hidden="true">
                    ⇄
                  </span>
                  {rung("crouch", t("低姿蹲伏", "Low crouch"))}
                  <span className="rung-link" aria-hidden="true">
                    ⇄
                  </span>
                  {rung("stand", t("正常站立", "Standing"))}
                  <span className="rung-link dash" aria-hidden="true" />
                  <button
                    type="button"
                    className={`rung rung-jump ${jumping ? "firing" : ""} ${
                      safetyLocked ? "locked" : posture === "stand" ? "ready" : ""
                    }`}
                    disabled={!connected}
                    onClick={() => {
                      if (posture === "stand") fireJump();
                      else showHint(t("需先站立才能跳跃（点击「正常站立」或按 Space 逐级起身）", "Stand up before jumping. Select Standing or press Space to rise one step at a time."));
                    }}
                    title={
                      safetyLocked
                        ? t("安全锁开启中，跳跃已限制（顶栏「安全锁」可解除）", "Safety lock is on. Unlock it in the top bar to jump.")
                        : t("站立时按 Space 或点击跳跃，可边走边跳", "While standing, press Space or click Jump. Beni can jump while moving.")
                    }
                  >
                    <Glyph name={safetyLocked ? "lock" : "jump"} size={13} />
                    <span>{t("跳跃", "Jump")}</span>
                  </button>
                </div>

                <div className="deck-top-right">
                  <button
                    type="button"
                    className={`deck-mode-btn ${useJoystickDeck ? "is-stick" : ""}`}
                    onClick={() => {
                      triggerHaptic("light");
                      setMobilePrefs({ driveControlMode: useJoystickDeck ? "keyboard" : "joystick" });
                    }}
                  >
                    {useJoystickDeck ? <Glyph name="keyboard" size={13} /> : <Icon name="joystick" size={13} />}
                    <span>{useJoystickDeck ? t("切键帽", "Key controls") : t("双摇杆", "Dual sticks")}</span>
                  </button>

                  <div className="deck-status">
                    {!connected ? (
                      <span className="speed-chip">{t("离线", "Offline")}</span>
                    ) : safetyLocked ? (
                      <span className="speed-chip limit">
                        <Glyph name="lock" size={12} />
                        {t("限速 ≤1 m/s", "Limit ≤1 m/s")}
                      </span>
                    ) : (
                      <span className={`speed-chip boost ${boosting ? "on" : ""}`}>
                        <Glyph name="bolt" size={12} />
                        {boosting ? t("高速中", "Boosting") : t("可高速", "Boost available")}
                      </span>
                    )}
                  </div>
                </div>
              </div>

              <div className={`deck-main ${kbdActive ? "armed" : ""} ${useJoystickDeck ? "mode-joystick" : ""}`}>
                {useJoystickDeck ? (
                  <div className="touch-drive-zone">
                    <TouchJoystick
                      label={t("位移", "Movement")}
                      sublabel={t("前后 / 转向", "Forward / turn")}
                      axisLabels={{ up: t("前", "Forward"), down: t("后", "Back"), left: t("左", "Left"), right: t("右", "Right") }}
                      disabled={!canDrive}
                      size={128}
                      onGrab={() => {
                        if (postureRef.current === "stowed") showHint(t("请先点击「正常站立」离开趴地收纳", "Select Standing to leave the stowed position"), true);
                      }}
                      onChange={(vec) => {
                        moveStickRef.current = vec;
                      }}
                    />

                    <div className="touch-deck-actions" role="group" aria-label={t("快捷动作与加速", "Quick actions and boost")}>
                      <button
                        type="button"
                        className={`touch-act-btn boost ${stickBoost ? "is-down" : ""}`}
                        disabled={!canDrive || safetyLocked}
                        {...boostPointerHandlers}
                      >
                        <Glyph name={safetyLocked ? "lock" : "bolt"} size={13} />
                        <span>{safetyLocked ? t("限速中", "Speed limited") : t("按住加速", "Hold to boost")}</span>
                      </button>
                      <button type="button" className="touch-act-btn" disabled={!connected} onClick={stepUp}>
                        <Glyph name="jump" size={13} />
                        <span>{spaceSub}</span>
                      </button>
                      <button type="button" className="touch-act-btn" disabled={!connected} onClick={stepDown}>
                        <Glyph name="chevron" size={13} />
                        <span>{cSub}</span>
                      </button>
                    </div>

                    <TouchJoystick
                      label={t("方向 / 云台", "Steering / gimbal")}
                      sublabel={t("仰俯 / 摆头", "Tilt / pan")}
                      axisLabels={{ up: t("仰", "Up"), down: t("俯", "Down"), left: t("左转", "Turn left"), right: t("右转", "Turn right") }}
                      disabled={!canDrive}
                      size={128}
                      onChange={(vec) => {
                        gimbalStickRef.current = vec;
                      }}
                    />
                  </div>
                ) : (
                  <>
                    <div className="key-cluster" role="group" aria-label={t("移动", "Move")}>
                      <span />
                      {keycap("KeyW", "W", t("前进", "Forward"))}
                      <span />
                      {keycap("KeyA", "A", t("左转", "Turn left"))}
                      {keycap("KeyS", "S", t("后退", "Backward"))}
                      {keycap("KeyD", "D", t("右转", "Turn right"))}
                    </div>

                    <div className="deck-mid">
                      <div className="mod-keys" role="group" aria-label={t("姿态与加速", "Posture and boost")}>
                        <div className="mod-row">
                          {keycap("Shift", "Shift", safetyLocked ? t("限速中", "Speed limited") : t("加速", "Boost"), { variant: "keycap-mod" })}
                          <span className="mod-label">{safetyLocked ? t("限速中", "Speed limited") : t("加速", "Boost")}</span>
                        </div>
                        <div className="mod-row">
                          {keycap("KeyC", "C", cSub, { tap: stepDown, variant: "keycap-mod" })}
                          <span className="mod-label">{cSub}</span>
                        </div>
                        <div className="mod-row">
                          {keycap("Space", "Space", spaceSub, { tap: stepUp, variant: "keycap-mod" })}
                          <span className="mod-label">{spaceSub}</span>
                        </div>
                        <div className="mod-row">
                          {keycap("KeyR", "R", spinDir !== 0 ? t("停转", "Stop") : t("转圈", "Spin"), {
                            tap: () => toggleSpin(1),
                            variant: "keycap-mod",
                          })}
                          <span className="mod-label">{spinDir !== 0 ? t("转圈中 · 停", "Spinning · Stop") : t("原地转圈", "Spin 360°")}</span>
                        </div>
                      </div>

                      <div className="gimbal">
                        <div className="key-cluster small" role="group" aria-label={t("云台控制", "Gimbal controls")}>
                          <span />
                          {keycap("KeyI", "I", t("抬头", "Tilt up"))}
                          <span />
                          {keycap("KeyJ", "J", t("左摆", "Pan left"))}
                          {keycap("KeyK", "K", t("低头", "Tilt down"))}
                          {keycap("KeyL", "L", t("右摆", "Pan right"))}
                        </div>
                        <span className="cluster-caption">{t("云台控制", "Gimbal controls")}</span>
                      </div>
                    </div>
                  </>
                )}

                <div className="deck-panel">
                  <div className="deck-panel-tabs" role="tablist" aria-label={t("模式与机身直控", "Mode and body controls")}>
                    {(
                      [
                        ["mode", t("模式", "Mode")],
                        ["led", t("眼灯与动作", "Eyes and gestures")],
                        ["speaker", t("扬声器", "Speaker")],
                      ] as Array<[PanelTab, string]>
                    ).map(([id, label]) => (
                      <button
                        key={id}
                        type="button"
                        role="tab"
                        aria-selected={panelTab === id}
                        className={`deck-panel-tab ${panelTab === id ? "active" : ""}`}
                        onClick={() => setPanelTab(id)}
                      >
                        {label}
                      </button>
                    ))}
                  </div>
                  <div className="deck-panel-body" role="tabpanel">
                    {panelBody}
                  </div>
                </div>
              </div>

              <footer className="deck-foot">
                <span className={`deck-hint ${hint ? "live" : ""}`} role="status">
                  {hint ??
                    driveBlock ??
                    (gamepadConnected
                      ? fmt("{0} 已就绪 · 左摇杆移动 · 右摇杆云台 · A 起跳 · B 蹲趴 · Y 切视角（主摄/双目/3D）", "{0} ready · Left stick to move · Right stick for gimbal · A to jump · B to crouch · Y to switch main/stereo/3D views", gamepadName ?? t("手柄", "Gamepad"))
                      : useJoystickDeck
                        ? t("左摇杆位移 · 右摇杆方向与云台 · 点上方「驾驶 HUD」进入全屏 FPS 驾驶", "Left stick to move, right stick to steer and aim. Select Drive HUD above for fullscreen first-person drive.")
                        : kbdActive
                          ? t("WASD/方向键 移动 · R 原地转圈 · IJKL 云台 · Space 起/跳 · C 蹲/趴 · Shift 加速 · 主摄/双目/3D 通用 · Esc 暂停", "WASD/arrows to move · R to spin · IJKL for gimbal · Space to rise/jump · C to crouch/stow · Shift to boost · Esc to pause · Works in all views")
                          : t("WASD/方向键 移动 · R 原地转圈 · IJKL 云台 · Space 起/跳 · C 蹲/趴 · 点击启用键盘或连接蓝牙/USB 手柄", "WASD/arrows to move · R to spin · IJKL for gimbal · Space to rise/jump · C to crouch/stow · Click to enable keyboard or connect a gamepad"))}
                </span>
                {connected && (
                  <span className="deck-telemetry mono">
                    <span>
                      <StatusDot tone={snap.joystick.tx_armed ? "accent" : "neutral"} />
                      {(velocityCms / 100).toFixed(2)} m/s
                    </span>
                    <span>H{f.height ?? "—"}</span>
                  </span>
                )}
                {role === "debug" && (
                  <button
                    type="button"
                    className={`deck-raw-toggle ${rawOpen ? "open" : ""}`}
                    aria-expanded={rawOpen}
                    onClick={() => setRawOpen((v) => !v)}
                    title={t("展开 / 收起摇杆原始帧", "Expand or collapse raw joystick frames")}
                  >
                    {t("原始帧", "Raw frames")}
                    <Glyph name="chevron" size={12} />
                  </button>
                )}
              </footer>
              {rawOpen && role === "debug" && (
                <div className="deck-raw mono">
                  <span>{snap.joystick.packed_hex}</span>
                  <span>tx {snap.joystick.tx_count}</span>
                  <span>
                    lock {snap.joystick.islock}/{snap.joystick.ispause}
                  </span>
                  <span>
                    ch {f.channel0}/{f.channel1}/{f.channel2}/{f.channel3}
                  </span>
                </div>
              )}
            </div>
          </section>
        </div>

        <div className="cockpit-side">
          <section className="agent-card">{agentConsoleEl}</section>
        </div>
      </div>
    </div>
  );

  // =========================================================================
  // MODE 2 (iPhone) & MODE 4 (iPad): Fullscreen Landscape FPS Cockpit
  // =========================================================================
  const hudStickSize = viewport.layoutClass === "phone" ? 120 : 144;
  const fpsFullscreenOverlay = hudDrivingOpen && (
    <div
      className={`driving-hud-overlay ${forceRotate90 ? "is-rotated-90" : ""} ${
        viewport.layoutClass === "phone" ? "is-phone-hud" : "is-tablet-hud"
      }`}
      role="dialog"
      aria-modal="true"
      aria-label={t("全屏横屏 FPS 驾驶模式", "Fullscreen landscape first-person drive")}
      onContextMenu={(e) => e.preventDefault()}
    >
      {/* Full-bleed live camera feed or 3D twin */}
      <div className="driving-hud-stage">
        {stageIs3d ? (
          <div className="hero-3d">
            <Beni3DViewport
              fill
              snap={snap}
              colorMode="dark"
              onOpenSettings={onOpenSettings}
              onPartTap={handlePartTap}
            />
          </div>
        ) : (
          <div className="hero-media">{cameraMedia(false, true)}</div>
        )}

        {connected && !stageIs3d && (
          <>
            <svg className="osd-cross driving-hud-cross" viewBox="-17 -17 34 34" aria-hidden="true">
              <path d="M0 -13V-4M0 4v9M-13 0h9M4 0h9" />
            </svg>
            {targets.length > 0 && (
              <div className="osd-targets">
                {targets.map((t) => (
                  <button
                    key={t.id}
                    type="button"
                    className={`osd-target ${Number(t.target_state) === 1 ? "locked" : ""}`}
                    style={{
                      left: `${finite(Number(t.center_pos_x), 0.5) * 100}%`,
                      top: `${finite(Number(t.center_pos_y), 0.5) * 100}%`,
                      width: "16%",
                      height: "28%",
                    }}
                    onClick={() => trackTarget(t.id)}
                  >
                    <i className="tl" />
                    <i className="tr" />
                    <i className="bl" />
                    <i className="br" />
                    <span className="osd-target-id">#{t.id}</span>
                  </button>
                ))}
              </div>
            )}
          </>
        )}
      </div>

      {/* Non-overlapping top frosted glass HUD strip */}
      <header className="driving-hud-top">
        <div className="driving-hud-top-left">
          <button
            type="button"
            className="hud-chip-btn hud-exit-btn"
            onClick={closeDrivingHud}
            title={t("退出全屏横屏驾驶 (Esc)", "Exit fullscreen landscape drive (Esc)")}
          >
            <Icon name="close" size={13} />
            <span>{t("退出", "Exit")}</span>
          </button>

          <div className="driving-hud-views" role="tablist" aria-label={t("HUD 画面视图", "HUD view")}>
            {(
              [
                ["main", t("主摄", "Main camera")],
                ["stereo", t("双目", "Stereo")],
                ["3d", "3D"],
              ] as Array<[StageView, string]>
            ).map(([v, label]) => (
              <button
                key={v}
                type="button"
                role="tab"
                aria-selected={stageView === v}
                className={`hud-chip-btn ${stageView === v ? "active" : ""}`}
                onClick={() => selectStageView(v)}
              >
                {label}
              </button>
            ))}
          </div>

          {connected && !stageIs3d && (
            <button
              type="button"
              className={`hud-chip-btn ${previewLive ? "live" : ""}`}
              onClick={previewLive ? stopPreview : startPreview}
            >
              <Icon name={previewLive ? "stop" : "play"} size={11} />
              <span>{previewLive ? t("停流", "Stop stream") : t("开流", "Start stream")}</span>
            </button>
          )}

          {connected && !stageIs3d && (
            <VideoQualityPopoverButton
              variant="hud"
              snap={snap}
              connected={connected}
              role={role}
              notify={notify}
              onForceMainView={() => {
                setStageView("main");
                setCamera("main");
              }}
              onStreamChanged={() => setStreamNonce((n) => n + 1)}
              onOpenRobotSettings={onOpenSettings}
            />
          )}

          {viewport.layoutClass !== "phone" &&
            connected &&
            MISSIONS.filter((m) => m.id !== "spotlight").map((m) => (
              <button
                key={m.id}
                type="button"
                className={`hud-chip-btn ${liveMission?.id === m.id ? "active" : ""}`}
                onClick={() => void selectMission(m)}
              >
                {m.label}
              </button>
            ))}
        </div>

        {connected && (
          <div className="driving-hud-telemetry" aria-label={t("实时遥测", "Live telemetry")}>
            <span className="hud-stat">
              <Glyph name="signal" size={12} />
              {rtt !== null && rtt !== undefined ? `${rtt}ms` : "—"}
            </span>
            <span className={`hud-stat ${soc !== null && soc < 25 ? "warn" : ""}`}>
              <Glyph name="battery" size={12} />
              {soc !== null ? `${Math.round(soc)}%` : "—"}
            </span>
            <span className={`hud-stat ${obstacleWarn ? "warn" : ""}`}>
              <Glyph name="radar" size={12} />
              {obstacleText}
            </span>
            {previewLive && <span className="hud-stat">{displayFps ?? "—"} FPS</span>}
          </div>
        )}

        <div className="driving-hud-top-right">
          {!stageIs3d && (() => {
            const isCover = resolveVideoFit(true) === "cover";
            return (
              <button
                type="button"
                className={`hud-chip-btn ${isCover ? "active" : ""}`}
                aria-pressed={isCover}
                onClick={() => toggleVideoFit(true)}
                title={
                  isCover
                    ? t("当前：铺满画面（裁切部分视野）· 点击切换为完整视野", "Current: fill (cropped). Click for the full field of view.")
                    : t("当前：完整视野（保留全部视野）· 点击切换为铺满画面", "Current: fit (full field of view). Click to fill the screen.")
                }
              >
                <Glyph name={isCover ? "fitFill" : "fitContain"} size={13} />
                <span className="hud-btn-text">{isCover ? t("铺满", "Fill") : t("完整", "Fit")}</span>
              </button>
            );
          })()}

          {viewport.layoutClass !== "phone" && (
            <button
              type="button"
              className={`hud-chip-btn ${hudAgentOpen ? "active" : ""}`}
              onClick={() => setHudAgentOpen((v) => !v)}
            >
              <Icon name="sparkle" size={13} />
              <span className="hud-btn-text">{t("Agent 浮窗", "Agent overlay")}</span>
            </button>
          )}

          {onToggleSafetyLock && (
            <button
              type="button"
              className={`hud-chip-btn ${safetyLocked ? "" : "warn"}`}
              disabled={safetyBusy || role !== "debug"}
              onClick={onToggleSafetyLock}
            >
              <Glyph name={safetyLocked ? "lock" : "unlock"} size={13} />
              <span className="hud-btn-text">{safetyLocked ? t("已锁", "Locked") : t("已解", "Unlocked")}</span>
            </button>
          )}

          {paused && (
            <button type="button" className="hud-chip-btn ok" onClick={() => void resumeFromPause()}>
              {t("解除暂停", "Resume")}
            </button>
          )}

          {onTriggerEstop && (
            <button
              type="button"
              className="hud-estop-btn"
              disabled={!connected}
              onClick={() => {
                triggerHaptic("error");
                onTriggerEstop();
              }}
            >
              <Icon name="octagon" size={14} stroke={2.2} />
              <span>{t("急停", "Emergency stop")}</span>
            </button>
          )}
        </div>
      </header>

      {/* Top-left translucent AttitudeBall + telemetry */}
      {connected && !stageIs3d && (
        <div className="driving-hud-attitude" aria-hidden="true">
          <div className="osd-attitude-glass">
            <AttitudeBall rollDeg={rollDeg} pitchDeg={pitchDeg} size={viewport.layoutClass === "phone" ? 54 : 66} />
            <div className="touch-att-meta">
              <span>
                R {signed(rollDeg)}° · P {signed(pitchDeg)}°
              </span>
              <strong>
                {(velocityCms / 100).toFixed(2)} m/s · {POSTURE_OSD[posture]}
              </strong>
            </div>
          </div>
        </div>
      )}

      {/* Top-right collapsible 3D Digital Twin PiP (never blocks right thumb stick) */}
      {!hudAgentOpen && renderCorner3dPip("dark", "is-hud-pip")}

      {/* Mode 4 optional slide-over Agent floating panel */}
      {viewport.layoutClass !== "phone" && hudAgentOpen && (
        <aside className="agent-card hud-agent-float">
          {renderAgentConsole({
            compact: true,
            onCollapse: () => {
              triggerHaptic("light");
              setHudAgentOpen(false);
            },
          })}
        </aside>
      )}

      {/* Hint pill above controls */}
      {(hint || driveBlock) && <div className="driving-hud-hint-float">{hint ?? driveBlock}</div>}

      {/* Bottom FPS Controls: Left Move Stick + Right Direction/Look Stick + Arc Action Buttons */}
      <div className="driving-hud-controls">
        <div className="driving-hud-stick-col left">
          {canDrive && !safetyLocked && (
            <button
              type="button"
              className={`hud-boost-btn ${stickBoost ? "is-down" : ""}`}
              {...boostPointerHandlers}
            >
              <Glyph name="bolt" size={13} />
              <span>{stickBoost ? t("BOOST 中", "Boosting") : t("按住加速", "Hold to boost")}</span>
            </button>
          )}
          <TouchJoystick
            variant="hud"
            label={t("位移", "Movement")}
            axisLabels={{ up: t("前", "Forward"), down: t("后", "Back"), left: t("左", "Left"), right: t("右", "Right") }}
            disabled={!canDrive}
            rotated90={forceRotate90}
            size={hudStickSize}
            onGrab={() => {
              if (postureRef.current === "stowed") showHint(t("请先点右侧「站立」离开收纳", "Select Stand on the right to leave the stowed position"), true);
            }}
            onChange={(vec) => {
              moveStickRef.current = vec;
            }}
          />
        </div>

        <div className="driving-hud-right-cluster">
          {/* FPS Arc Action Cluster (Right thumb quick posture + jump + voice mic) */}
          <div className="fps-arc-cluster" role="group" aria-label={t("快捷姿态与语音", "Quick posture and voice")}>
            <div className="fps-arc-row">
              {quickMic && (
                <button
                  type="button"
                  className={`fps-mic-btn ${
                    quickMic.pttRecording ? "is-ptt" : quickMic.handsFreeOn ? "is-hf" : ""
                  }`}
                  aria-label={t("按住说话，单击切换免提", "Hold to talk, tap to toggle hands-free")}
                  {...quickMic.handlers}
                >
                  <Icon
                    name={quickMic.pttRecording || quickMic.handsFreeOn ? "waveform" : "mic"}
                    size={16}
                  />
                </button>
              )}
              <button
                type="button"
                className={`fps-arc-btn primary ${jumping ? "firing" : ""} ${safetyLocked ? "locked" : ""}`}
                disabled={!connected}
                onClick={() => {
                  if (posture === "stand") fireJump();
                  else showHint(t("请先切换到「站立」再跳跃", "Select Stand before jumping"));
                }}
              >
                <Glyph name={safetyLocked ? "lock" : "jump"} size={13} />
                <span>{t("跳跃", "Jump")}</span>
              </button>
            </div>
            <div className="fps-arc-row">
              {(
                [
                  ["stand", t("站立", "Stand")],
                  ["crouch", t("蹲伏", "Crouch")],
                  ["stowed", t("收纳", "Stow")],
                ] as Array<[PostureState, string]>
              ).map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  className={`fps-arc-btn ${posture === id ? "active" : ""}`}
                  disabled={!connected}
                  onClick={() => {
                    if (posture !== id) requestPosture(id);
                  }}
                >
                  <span>{label}</span>
                </button>
              ))}
            </div>
          </div>

          <div className="driving-hud-stick-col right">
            <TouchJoystick
              variant="hud"
              label={t("方向 / 视角", "Steering / view")}
              axisLabels={{ up: t("仰", "Up"), down: t("俯", "Down"), left: t("左转", "Turn left"), right: t("右转", "Turn right") }}
              disabled={!canDrive}
              rotated90={forceRotate90}
              size={hudStickSize}
              onChange={(vec) => {
                gimbalStickRef.current = vec;
              }}
            />
          </div>
        </div>
      </div>
    </div>
  );

  // Quick LED / Gestures / Speaker Sheet for iPhone & iPad touch layouts
  const touchExtrasModal = touchExtrasOpen && (
    <div className="modal-backdrop" onClick={() => setTouchExtrasOpen(false)}>
      <div
        className="modal-dialog touch-extras-dialog"
        role="dialog"
        aria-modal="true"
        aria-label={t("眼灯、动作与扬声器控制", "Eye lights, gestures, and speaker")}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="modal-head">
          <div>
            <h2 className="sheet-title">{t("机身直控", "Body controls")}</h2>
            <div className="sheet-sub">{t("眼灯表情、陪伴动作、扬声器播报与手动参数", "Eye expressions, companion gestures, speech, and manual settings")}</div>
          </div>
          <button type="button" className="btn btn-sm btn-ghost" onClick={() => setTouchExtrasOpen(false)}>
            {t("关闭", "Close")}
          </button>
        </div>
        <div className="modal-body">
          <div className="deck-panel-tabs" role="tablist" aria-label={t("直控分组", "Control groups")}>
            {(
              [
                ["led", t("眼灯与动作", "Eyes and gestures")],
                ["speaker", t("扬声器", "Speaker")],
                ["mode", t("任务模式", "Mission mode")],
              ] as Array<[PanelTab, string]>
            ).map(([id, label]) => (
              <button
                key={id}
                type="button"
                role="tab"
                aria-selected={panelTab === id}
                className={`deck-panel-tab ${panelTab === id ? "active" : ""}`}
                onClick={() => setPanelTab(id)}
              >
                {label}
              </button>
            ))}
          </div>
          <div className="touch-extras-body">{panelBody}</div>
        </div>
      </div>
    </div>
  );

  return (
    <>
      {viewport.layoutClass === "phone"
        ? phoneLayout
        : viewport.layoutClass === "tablet"
          ? tabletLayout
          : desktopLayout}
      {fpsFullscreenOverlay && typeof document !== "undefined"
        ? createPortal(fpsFullscreenOverlay, document.body)
        : fpsFullscreenOverlay}
      {touchExtrasModal}
      {g7Report && (
        <div className="modal-backdrop" onClick={() => setG7Report(null)}>
          <div
            className="modal-dialog"
            role="dialog"
            aria-modal="true"
            aria-label={t("G7 校准报告", "G7 calibration report")}
            onClick={(e) => e.stopPropagation()}
          >
            <div className="modal-head">
              <div>
                <h2 className="sheet-title">{t("G7 扬声器校准报告", "G7 speaker calibration report")}</h2>
                <div className="sheet-sub">{t("全链路播放与回采结果", "Playback and loopback results")}</div>
              </div>
              <button type="button" className="btn btn-sm btn-ghost" onClick={() => setG7Report(null)}>
                {t("关闭", "Close")}
              </button>
            </div>
            <div className="modal-body">
              <pre className="code-block">{g7Report}</pre>
            </div>
          </div>
        </div>
      )}
    </>
  );
};
