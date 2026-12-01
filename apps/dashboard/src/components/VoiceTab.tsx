import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  apiRequest,
  getDaemonBaseUrl,
  HEIGHT_CROUCH,
  HEIGHT_STAND,
  type DashboardSnapshot,
  type DshStatusSnapshot,
  type JoystickIntent,
  type OmniPublicStatus,
  type StandRequest,
  type UiRole,
} from "../api";
import type { HandsFreeVoiceState } from "../hooks/useHandsFreeVoice";
import { AgentConsole } from "./AgentConsole";
import { Beni3DViewport } from "./Beni3DViewport";
import { LedRing } from "./LedRing";
import { Icon, Segmented, StatusDot, type ColorMode } from "./ui";

interface VoiceTabProps {
  snap: DashboardSnapshot;
  role: UiRole;
  colorMode: ColorMode;
  demoMode: boolean;
  omni: OmniPublicStatus | null;
  handsFree: HandsFreeVoiceState;
  dshStatus: DshStatusSnapshot | null;
  onDshStatusChange: (next: DshStatusSnapshot) => void;
  onOpenFullAgent: (sessionId?: string | null) => void;
  onOpenDshSettings: () => void;
  onOpenVoiceSettings: () => void;
  onActiveSessionChange?: (sessionId: string | null) => void;
  notify: (msg: string) => void;
  onOpenSettings?: () => void;
  onConnectMock?: () => void;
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
const INTENT_PERIOD_MS = 100;
/** On-screen keycaps drive gentler than the physical keyboard. */
const POINTER_DRIVE_SCALE = 0.6;

const MOVE_KEYS = new Set(["KeyW", "KeyA", "KeyS", "KeyD"]);
const HOLD_KEYS = new Set([...MOVE_KEYS, "KeyI", "KeyJ", "KeyK", "KeyL", "Shift"]);
const TAP_KEYS = new Set(["Space", "KeyC"]);

const JUMP_LOCKED_MSG = "安全锁开启中，已限制跳跃（点击顶栏「安全锁」解锁后可跳）";
const STOWED_DRIVE_MSG = "按 Space 从收纳启动站起";

function normalizeKey(code: string): string {
  return code === "ShiftLeft" || code === "ShiftRight" ? "Shift" : code;
}

function isTypingTarget(target: EventTarget | null): boolean {
  const el = target as HTMLElement | null;
  const tag = el?.tagName;
  return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || Boolean(el?.isContentEditable);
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
    caption: "手动驾驶",
    osd: "MANUAL",
    title: "Camera / Manual 手动驾驶（使用下方驾驶模式与控制方向）",
    mission_id: 1,
    sub_mode: 0,
    ok: "已切换到 Camera / Manual 驾驶模式",
  },
  {
    id: "spotlight",
    label: "Spotlight",
    caption: "目标跟随",
    osd: "SPOTLIGHT",
    title: "Spotlight 目标锁定",
    mission_id: 1,
    sub_mode: 1,
    ok: "已切换到 Spotlight 目标锁定",
  },
  {
    id: "follow",
    label: "Follow",
    caption: "跟随行进",
    osd: "FOLLOW",
    title: "Follow 智能跟随（1.8 m）",
    mission_id: 1,
    sub_mode: 2,
    extra: { follow_distance_m: 1.8 },
    ok: "已切换到 Follow 智能跟随",
  },
  {
    id: "dock",
    label: "回充",
    caption: "返回充电",
    osd: "DOCK",
    title: "Pet 自动回充",
    mission_id: 3,
    sub_mode: 2,
    ok: "已发送 Pet 自动回充指令",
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

/** Keys mirrored by the on-screen `键盘状态` strip, in reading order. */
const OSD_KEYS: Array<[code: string, legend: string]> = [
  ["KeyW", "W"],
  ["KeyA", "A"],
  ["KeyS", "S"],
  ["KeyD", "D"],
  ["Shift", "Shift"],
  ["KeyC", "C"],
  ["Space", "Space"],
];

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
 * Circular artificial horizon. `pitchDeg` follows the odometry convention (positive = nose down, same as
 * the 3D twin), so a positive pitch raises the horizon; positive roll (right side down) tilts it left.
 */
const AttitudeBall: React.FC<{ rollDeg: number; pitchDeg: number }> = ({ rollDeg, pitchDeg }) => {
  const PX_PER_DEG = 1.45;
  const roll = Math.max(-90, Math.min(90, finite(rollDeg)));
  const shift = -Math.max(-26, Math.min(26, finite(pitchDeg))) * PX_PER_DEG;
  return (
    <svg className="pfd" viewBox="-54 -54 108 108" role="img" aria-label="姿态仪">
      <defs>
        <clipPath id="pfd-clip">
          <circle r="44" />
        </clipPath>
        <linearGradient id="pfd-sky" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0" stopColor="#2f6fb1" />
          <stop offset="1" stopColor="#6aa5d8" />
        </linearGradient>
        <linearGradient id="pfd-earth" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0" stopColor="#9a6238" />
          <stop offset="1" stopColor="#6b4124" />
        </linearGradient>
      </defs>
      <g clipPath="url(#pfd-clip)">
        <g transform={`rotate(${(-roll).toFixed(2)}) translate(0 ${shift.toFixed(2)})`}>
          <rect x="-140" y="-240" width="280" height="240" fill="url(#pfd-sky)" />
          <rect x="-140" y="0" width="280" height="240" fill="url(#pfd-earth)" />
          <line x1="-140" x2="140" y1="0" y2="0" stroke="#ffffff" strokeWidth="1.3" />
          {[-20, -10, 10, 20].map((d) => (
            <g key={d} stroke="#ffffff" strokeWidth="1" opacity="0.92">
              <line x1="-11" x2="11" y1={-d * PX_PER_DEG} y2={-d * PX_PER_DEG} />
              <text
                x="15"
                y={-d * PX_PER_DEG + 2.6}
                fontSize="7"
                fontWeight="600"
                fill="#ffffff"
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
              stroke="#ffffff"
              strokeWidth="0.9"
              opacity="0.75"
            />
          ))}
        </g>
      </g>
      {/* Fixed bank scale + bezel */}
      <circle r="44" fill="none" stroke="rgba(255,255,255,0.72)" strokeWidth="1.5" />
      {[-60, -45, -30, -20, -10, 0, 10, 20, 30, 45, 60].map((a) => (
        <line
          key={a}
          x1="0"
          x2="0"
          y1="-44"
          y2={a % 30 === 0 ? -50.5 : -48}
          stroke="#ffffff"
          strokeWidth={a === 0 ? 1.6 : 1}
          opacity="0.85"
          transform={`rotate(${a})`}
        />
      ))}
      {/* Roll pointer rides with the horizon */}
      <path d="M0 -43 -3.6 -36.5h7.2Z" fill="#ffffff" transform={`rotate(${(-roll).toFixed(2)})`} />
      {/* Fixed robot datum */}
      <g stroke="#ffb38f" strokeWidth="2.4" strokeLinecap="round" fill="none">
        <path d="M-24 0h11l4 4.5M24 0h-11l-4 4.5" />
      </g>
      <circle r="1.9" fill="#ffb38f" />
    </svg>
  );
};

const LED_PRESETS = [
  { id: "idle_breath", label: "呼吸待命", color: "#60a5fa" },
  { id: "listening_cyan", label: "倾听", color: "#14b8a6" },
  { id: "thinking_amber", label: "思考", color: "#f59e0b" },
  { id: "speaking_wave", label: "说话律动", color: "#6366f1" },
  { id: "happy_rainbow", label: "开心彩虹", color: "conic" },
  { id: "alert_red", label: "警戒红闪", color: "#ef4444" },
  { id: "off", label: "熄灭", color: "#9ca3af" },
];

const GESTURES = [
  { id: "nod", label: "点头" },
  { id: "shake_head", label: "摇头" },
  { id: "tilt_curious", label: "好奇歪头" },
  { id: "happy_wiggle", label: "开心摇摆" },
  { id: "crouch_shy", label: "害羞蹲低" },
];

const QUICK_PHRASES = ["你好班尼，今天开心吗？", "看看前面有什么", "停下！"];

const ROLE_LABEL: Record<string, string> = {
  child: "孩子",
  "child-mic": "麦克风",
  beni: "Beni",
  system: "系统安全",
  guardian: "监护人",
};

const STATUS_LABEL: Record<string, string> = {
  final: "",
  received: "",
  spoken: "已播报",
  speaking: "播报中",
  interrupted: "已打断",
  fast_stop: "快停",
  queued: "排队中",
};

export const VoiceTab: React.FC<VoiceTabProps> = ({
  snap,
  role,
  colorMode,
  demoMode,
  omni,
  handsFree,
  dshStatus,
  onDshStatusChange,
  onOpenFullAgent,
  onOpenDshSettings,
  onOpenVoiceSettings,
  onActiveSessionChange,
  notify,
  onOpenSettings,
  onConnectMock,
}) => {
  // Cockpit stage, OSD & deck sub-panel
  const [stageView, setStageView] = useState<StageView>("main");
  const [panelTab, setPanelTab] = useState<PanelTab>("mode");
  const [hudEnabled, setHudEnabled] = useState(true);
  const [isFullscreen, setIsFullscreen] = useState(false);
  const [debugOpen, setDebugOpen] = useState(false);
  const stageRef = useRef<HTMLDivElement | null>(null);
  const [stageSize, setStageSize] = useState({ w: 0, h: 0 });
  const [frameSize, setFrameSize] = useState<{ w: number; h: number } | null>(null);

  // Camera preview & visual tracking state
  const [camera, setCamera] = useState<CameraId>("main");
  const [snapshotUrl, setSnapshotUrl] = useState<string>("");
  const [streamNonce, setStreamNonce] = useState<number>(0);
  const [previewRequested, setPreviewRequested] = useState<boolean>(false);
  const [tracking, setTracking] = useState(false);
  const [fps, setFps] = useState<number | null>(null);
  /** Decoded frames arrived within the last few seconds (hysteresis so one stalled second never flips the stage). */
  const [framesFlowing, setFramesFlowing] = useState(false);

  // Driving & mode state
  const [driveMode, setDriveMode] = useState<number>(1);
  const [controlOrientation, setControlOrientation] = useState<number>(2);
  const [kbdActive, setKbdActive] = useState(false);
  const [pressed, setPressed] = useState<ReadonlySet<string>>(() => new Set());
  const [jumping, setJumping] = useState(false);
  const [hint, setHint] = useState<string | null>(null);
  const [rawOpen, setRawOpen] = useState(false);
  const kbdKeysRef = useRef<Set<string>>(new Set());
  const ptrKeysRef = useRef<Set<string>>(new Set());

  // Direct voice & speaker state
  const [sayText, setSayText] = useState("你好呀！我是你的机器人好朋友班尼，很高兴认识你！");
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
    ? "未连接机器人"
    : role !== "debug"
      ? "监护角色不可驾驶"
      : mode !== "READY"
        ? `当前 ${mode}，恢复 READY 后可驾驶`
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
  const yawAxisLabel = !hasOdomYaw && hasRstatGimbal ? "云台" : "Y";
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
        ? "避障介入"
        : oaEffective
          ? "避障中"
          : isBodyLocked && oaRequested
            ? "待站立"
            : camLux !== null && camLux < 15 && oaRequested
              ? "光暗待命"
              : oaRequested
                ? "待生效"
                : "—";
  const obstacleWarn = (obstacleM !== null && obstacleM < 0.5) || oaIntervening;
  const obstacleTitle =
    obstacleM !== null
      ? `最近障碍距离 ${obstacleM.toFixed(2)} m（双目深度避障）`
      : `双目避障状态位 0x${oaFlags.toString(16)}（已请求=${oaRequested ? "是" : "否"}，生效=${oaEffective ? "是" : "否"}，环境光 cur_lux=${camLux ?? "—"}）；站立且光线充足时返回距离`;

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

  const boosting = canDrive && !safetyLocked && pressed.has("Shift");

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

  // Measured stream FPS from the decoded-frame counter (1 s window)
  useEffect(() => {
    setFps(null);
    setFramesFlowing(false);
    if (!connected) return;
    let last = { frames: activeFramesRef.current, t: performance.now() };
    let idleTicks = 0;
    const iv = window.setInterval(() => {
      const now = performance.now();
      const df = activeFramesRef.current - last.frames;
      const dt = (now - last.t) / 1000;
      last = { frames: activeFramesRef.current, t: now };
      setFps(df >= 0 && dt > 0 ? Math.round(df / dt) : null);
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

  const clearKeys = useCallback(() => {
    if (kbdKeysRef.current.size === 0 && ptrKeysRef.current.size === 0) return;
    kbdKeysRef.current.clear();
    ptrKeysRef.current.clear();
    setPressed(new Set());
  }, []);

  /** Current WASD / IJKL vector; physical keys are full-scale, on-screen keycaps are gentler. */
  const intentVector = (): JoystickIntent => {
    const w = (code: string) =>
      kbdKeysRef.current.has(code) ? 1 : ptrKeysRef.current.has(code) ? POINTER_DRIVE_SCALE : 0;
    return {
      forward: w("KeyW") - w("KeyS"),
      turn: w("KeyD") - w("KeyA"),
      gimbal_yaw: w("KeyL") - w("KeyJ"),
      pitch: w("KeyI") - w("KeyK"),
    };
  };

  const boostHeld = () =>
    !lockedRef.current && (kbdKeysRef.current.has("Shift") || ptrKeysRef.current.has("Shift"));

  const sendIntent = (intent: JoystickIntent) =>
    apiRequest("/api/joystick/intent", { method: "POST", role: roleRef.current, body: intent });

  /** Optimistically move the posture ladder, then let live telemetry confirm (or revert on error). */
  const requestPosture = (next: PostureState) => {
    if (!connectedRef.current) return;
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
      notify(`姿态切换失败: ${(e as Error).message}`);
    });
  };

  const fireJump = () => {
    if (lockedRef.current) {
      showHint(JUMP_LOCKED_MSG, true);
      return;
    }
    if (driveBlockRef.current) {
      showHint(`暂不可跳跃：${driveBlockRef.current}`);
      return;
    }
    setJumping(true);
    if (jumpTimerRef.current !== null) window.clearTimeout(jumpTimerRef.current);
    jumpTimerRef.current = window.setTimeout(() => setJumping(false), 520);
    // Jump keeps the current WASD vector, so W + Space is a running jump
    sendIntent({ ...intentVector(), jump: true, ...(boostHeld() ? { boost: true } : {}) }).catch((e) =>
      notify(`跳跃被拒: ${(e as Error).message}`),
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
    else showHint("已是趴地收纳，按 Space 启动站起");
  };

  const actionsRef = useRef({ stepUp, stepDown });
  actionsRef.current = { stepUp, stepDown };

  // Losing the link / READY mode always drops keyboard driving and every held key
  useEffect(() => {
    if (!canDrive) {
      setKbdActive(false);
      clearKeys();
    }
  }, [canDrive, clearKeys]);

  // FPS keyboard listeners — only while explicitly armed, and never while typing in a field
  useEffect(() => {
    if (!kbdActive) return;
    const kbd = kbdKeysRef.current;
    const dropKbd = () => {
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
      if (isTypingTarget(e.target)) return;
      const code = normalizeKey(e.code);
      if (code === "Escape") {
        if (!e.shiftKey) setKbdActive(false);
        return;
      }
      if (!HOLD_KEYS.has(code) && !TAP_KEYS.has(code)) return;
      if (code !== "Shift") e.preventDefault();
      if (e.repeat || kbd.has(code)) return;
      kbd.add(code);
      syncPressed();
      if (code === "Space") actionsRef.current.stepUp();
      else if (code === "KeyC") actionsRef.current.stepDown();
      else if (MOVE_KEYS.has(code) && postureRef.current === "stowed") showHint(STOWED_DRIVE_MSG, true);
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

  // 10 Hz intent loop for held keys (keyboard or on-screen keycaps), with one neutral frame on release
  useEffect(() => {
    if (!canDrive) return;
    let wasActive = false;
    const neutral: JoystickIntent = { forward: 0, turn: 0, gimbal_yaw: 0, pitch: 0 };
    const iv = window.setInterval(() => {
      const v = intentVector();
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
    setKbdActive((v) => !v);
  };

  /** Clicking the live picture arms keyboard driving (FPS-style capture); Esc or the pill releases it. */
  const armFromStage = () => {
    if (stageIs3d) return;
    if (!canDrive) {
      if (connected && driveBlock) showHint(`暂不可键盘驾驶：${driveBlock}`);
      return;
    }
    if (kbdActive) return;
    // Nothing focusable may keep focus, or Space would re-click it instead of climbing the posture ladder
    (document.activeElement as HTMLElement | null)?.blur?.();
    setKbdActive(true);
  };

  const toggleFullscreen = () => {
    const el = stageRef.current;
    if (!el) return;
    if (document.fullscreenElement) {
      void document.exitFullscreen().catch(() => {});
    } else if (el.requestFullscreen) {
      void el.requestFullscreen().catch((e) => notify(`无法进入全屏: ${(e as Error).message}`));
    } else {
      notify("当前浏览器不支持全屏显示");
    }
  };

  const noteFrame = (img: HTMLImageElement) => {
    const w = img.naturalWidth;
    const h = img.naturalHeight;
    if (!w || !h) return;
    setFrameSize((prev) => (prev && prev.w === w && prev.h === h ? prev : { w, h }));
  };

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
    const cover = 1 - containScale / coverScale <= MAX_COVER_CROP;
    const scale = cover ? coverScale : containScale;
    const width = frameSize.w * scale;
    const height = frameSize.h * scale;
    return {
      cover,
      rect: { left: (stageSize.w - width) / 2, top: (stageSize.h - height) / 2, width, height, scale },
    };
  }, [frameSize, stageSize]);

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
        notify("已开启主摄实时预览");
      })
      .catch((e) => notify(`开启主摄失败: ${(e as Error).message}`));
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
        notify("已请求主摄与双目预览");
      })
      .catch((e) => notify(`开启预览失败: ${(e as Error).message}`));
  };

  const startPreview = () => (camera === "stereo" ? startStereoPreview() : startMainPreview());

  const selectStageView = (view: StageView) => {
    setStageView(view);
    if (view !== "3d" && view !== camera) {
      setCamera(view);
      setFrameSize(null);
    }
  };

  const trackTarget = (id: number) =>
    void post("/api/tracking", { selected_id: id, start: true }, `开始追踪目标 #${id}`).then(
      (ok) => ok && setTracking(true),
    );

  const stopTracking = () =>
    void post("/api/tracking", { selected_id: 255, start: false }, "已停止追踪").then(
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
        notify("已关闭视频预览");
      })
      .catch((e) => notify(`关闭预览失败: ${(e as Error).message}`));
  };

  const sendSay = async (textOverride?: string) => {
    const txt = (textOverride ?? sayText).trim();
    if (!txt) return;
    setBusy(true);
    try {
      await apiRequest("/api/voice/say", { method: "POST", role, body: { text: txt, provider } });
      notify(`Beni 已播报：${txt === "__tone_1khz__" ? "1 kHz 校准纯音" : txt}`);
    } catch (e) {
      notify(`播报失败: ${(e as Error).message}`);
    } finally {
      setBusy(false);
    }
  };

  const sendUtterance = async (text: string) => {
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
        body: { text: clean, speaker: "child", role: "child-surface", tz },
      });
      setChildInput("");
      notify(
        res.data.action === "fast_stop"
          ? "触发本地语音快停（<10 ms），机器人已进入 PAUSED"
          : `语音指令已送达：「${clean}」`,
      );
    } catch (e) {
      notify(`语音输入失败: ${(e as Error).message}`);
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
      notify("当前浏览器不支持 Web Speech API，请使用顶部「免提唤醒」或下方文字输入");
      return;
    }
    const rec = new Ctor();
    rec.lang = "zh-CN";
    rec.interimResults = false;
    rec.continuous = false;
    rec.onresult = (ev) => {
      const transcript = ev.results?.[0]?.[0]?.transcript;
      if (transcript) void sendUtterance(transcript);
    };
    rec.onerror = (ev) => {
      notify(`麦克风识别错误: ${ev.error}`);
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
      notify("G7 扬声器全链路校准完成");
    } catch (e) {
      notify(`G7 校准失败: ${(e as Error).message}`);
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
      notify(`LED 写入失败: ${(e as Error).message}`);
    }
  };

  const handlePartTap = (part: string) => {
    if (!connected) return;
    notify(`轻触了 Beni 的${part === "head" ? "头部" : part === "ear" ? "耳朵" : part}`);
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
    const ok = await post("/api/mode", body, m.ok, "模式切换失败: ");
    if (ok) setTracking(m.id === "spotlight" || m.id === "follow");
  };

  /** On-screen keycap: hold keys feed the same 10 Hz loop as the keyboard; tap keys fire once. */
  const keycap = (
    code: string,
    legend: string,
    sub: string,
    opts: { tap?: () => void; variant?: string } = {},
  ) => {
    const down = pressed.has(code);
    return (
      <button
        type="button"
        className={`keycap ${opts.variant ?? ""} ${down ? "is-down" : ""}`}
        disabled={opts.tap ? !connected : !canDrive}
        aria-label={`${legend}：${sub}`}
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
        title={active ? (posturePending ? "已下发，等待机身同步…" : "当前姿态") : `切换到「${label}」${shortcut}`}
      >
        <PostureGlyph posture={id} />
        <span>{label}</span>
      </button>
    );
  };

  const spaceSub = posture === "stowed" ? "起身" : posture === "crouch" ? "站立" : safetyLocked ? "跳跃已锁" : "跳跃";
  const cSub = posture === "stand" ? "蹲下" : posture === "crouch" ? "趴下" : "已收纳";
  const cameraLabel = camera === "main" ? "主摄" : "双目";

  const resumeFromPause = () =>
    apiRequest("/api/resume", { method: "POST", role, body: { by: `dashboard-${role}` } })
      .then(() => notify("监护人已解除暂停，恢复 READY"))
      .catch((e) => notify(`恢复被拒: ${(e as Error).message}`));

  /** The live picture itself: MJPEG stream, idle still, or an honest empty state. Shared by stage and mini tile. */
  const cameraMedia = (mini: boolean) => {
    const fitClass = mini || frameFit.cover ? "cover" : "";
    if (useStream) {
      return (
        <img
          key={`${camera}-${streamNonce}`}
          className={fitClass}
          src={`${getDaemonBaseUrl()}/api/video/stream?camera=${camera}&v=${streamNonce}`}
          alt={`Beni ${cameraLabel}实时画面`}
          draggable={false}
          onLoad={(e) => noteFrame(e.currentTarget)}
        />
      );
    }
    if (connected && snapshotUrl) {
      return (
        <img
          className={fitClass}
          src={snapshotUrl}
          alt={`Beni ${cameraLabel}画面预览`}
          draggable={false}
          onLoad={(e) => noteFrame(e.currentTarget)}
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
        <strong>{connected ? `${cameraLabel}预览待开启` : "未连接机器人"}</strong>
        <span>{connected ? "开启后在此显示第一视角实时画面" : "建连后可查看实时画面与姿态遥测"}</span>
        {connected ? (
          <button type="button" className="btn btn-sm btn-primary" onClick={startPreview}>
            <Icon name="play" size={13} />
            开启{cameraLabel}画面
          </button>
        ) : (
          <div className="row" style={{ justifyContent: "center", gap: 8 }}>
            {onOpenSettings && (
              <button type="button" className="btn btn-sm btn-primary" onClick={onOpenSettings}>
                <Icon name="plug" size={13} />
                配置并连接
              </button>
            )}
            {onConnectMock && (
              <button type="button" className="btn btn-sm btn-glass" onClick={onConnectMock}>
                本地 M2 仿真
              </button>
            )}
          </div>
        )}
      </div>
    );
  };

  const osd = hudEnabled && connected && !stageIs3d && (
    <div className="osd" aria-label="飞行仪表叠加层">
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
                className={fps === 0 ? "osd-alert" : ""}
                title={
                  snap.video.last_sei
                    ? `SEI L${snap.video.last_sei.left_seq} / R${snap.video.last_sei.right_seq}`
                    : `累计 ${activeFrames} 帧`
                }
              >
                {fps ?? "—"} FPS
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
                    "已发送相机手动模式 (mission=1, sub_mode=0) 与中位摇杆压制；板载自主互动彻底关闭需固件开放 SDK 开关",
                  ),
                )
                .catch((err) => notify(`切换手动压制失败: ${(err as Error).message}`));
            }}
            title="检测到 Beni 板载生物性/自主互动引擎激活 (ego_active=1)，可能短暂干扰动作或发声；点击尝试切回相机手动模式压制"
          >
            <Icon name="shield" size={12} />
            自主互动 (EGO) · 压制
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
            title="停止视觉追踪"
          >
            <Icon name="crosshair" size={12} />
            追踪中 · 停止
          </button>
        )}
      </div>

      {/* Top-right: link latency, battery, nearest obstacle */}
      <div className="osd-tr">
        <span className="osd-pill" title="数据通道往返延迟">
          <span className="osd-ico">
            <Glyph name="signal" size={13} />
          </span>
          RTT <strong>{rtt !== null && rtt !== undefined ? `${rtt} ms` : "—"}</strong>
        </span>
        <span className={`osd-pill ${soc !== null && soc < 25 ? "warn" : ""}`} title="电池电量">
          <span className="osd-ico">
            <Glyph name="battery" size={13} />
          </span>
          电量 <strong>{soc !== null ? `${Math.round(soc)}%` : "—"}</strong>
        </span>
        <span className={`osd-pill ${obstacleWarn ? "warn" : ""}`} title={obstacleTitle}>
          <span className="osd-ico">
            <Glyph name="radar" size={13} />
          </span>
          障碍 <strong>{obstacleText}</strong>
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
                title={`锁定并追踪视觉目标 #${t.id}`}
                aria-label={`追踪视觉目标 ${t.id}`}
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

      {/* Bottom-left: artificial horizon + roll / pitch / yaw (or gimbal angle when IMU batch idle) */}
      <div className="osd-bl">
        <AttitudeBall rollDeg={rollDeg} pitchDeg={pitchDeg} />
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

      {/* Bottom-right: live key state mirror */}
      <div className={`osd-br ${kbdActive ? "armed" : ""}`}>
        <span className="osd-keys-title">键盘状态{kbdActive ? " · 驾驶中" : ""}</span>
        <span className="osd-keyrow">
          {OSD_KEYS.map(([code, legend]) => (
            <kbd key={code} className={`osd-key ${pressed.has(code) ? "lit" : ""}`}>
              {legend}
            </kbd>
          ))}
        </span>
      </div>
    </div>
  );

  const panelBody =
    panelTab === "mode" ? (
      <>
        <div className="mission-grid" role="group" aria-label="任务模式">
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
        <div className="mission-params" title="Manual 参数：再次点击 Manual 后生效">
          <Segmented<number>
            compact
            ariaLabel="驾驶模式"
            value={driveMode}
            onChange={setDriveMode}
            options={[
              { value: 0, label: "标准", title: "drive_mode = 0" },
              { value: 1, label: "独立云台", title: "drive_mode = 1" },
            ]}
          />
          <Segmented<number>
            compact
            ariaLabel="控制方向"
            value={controlOrientation}
            onChange={setControlOrientation}
            options={[
              { value: 2, label: "横屏", title: "control_orientation = 2" },
              { value: 1, label: "竖屏", title: "control_orientation = 1（竖屏校验）" },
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
          <div className="swatch-row" role="group" aria-label="灯效预设">
            {LED_PRESETS.map((preset) => (
              <button
                key={preset.id}
                type="button"
                disabled={!connected}
                className={`swatch-btn ${connected && snap.led.preset === preset.id ? "selected" : ""}`}
                title={`灯效：${preset.label}`}
                aria-label={`灯效：${preset.label}`}
                aria-pressed={connected && snap.led.preset === preset.id}
                onClick={() => void post("/api/led/preset", { preset: preset.id }, `灯效切换为「${preset.label}」`)}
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
          <div className="pill-row" role="group" aria-label="陪伴动作">
            {GESTURES.map((g) => (
              <button
                key={g.id}
                type="button"
                disabled={!connected}
                className="option-pill compact-pill"
                onClick={() => void post("/api/gesture", { kind: g.id, duration_ms: 1200 }, `执行动作：${g.label}`)}
              >
                {g.label}
              </button>
            ))}
            <button
              type="button"
              className="btn btn-xs btn-ghost"
              disabled={!connected}
              title="G9 14-LED 逐灯走马自检"
              onClick={() => void post("/api/g9/led-walk", { step_ms: 220 }, "G9 14-LED 逐灯走马完成")}
            >
              <Icon name="sparkle" size={12} />
              G9 走马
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
          placeholder="输入要让 Beni 立刻说出来的话…"
        />
        <div className="pill-row">
          <button
            type="button"
            className="btn btn-xs btn-primary"
            disabled={!connected || busy || !sayText.trim()}
            onClick={() => void sendSay()}
          >
            <Icon name="play" size={11} />
            播报
          </button>
          <button
            type="button"
            className="btn btn-xs btn-subtle"
            disabled={!connected}
            onClick={() =>
              apiRequest<{ spokenText: string }>("/api/voice/cancel", { method: "POST", role, body: {} })
                .then((r) => notify(`已打断播报，已说出：「${r.spokenText}」`))
                .catch((e) => notify((e as Error).message))
            }
          >
            <Icon name="stop" size={10} />
            打断
          </button>
          <select
            aria-label="语音合成引擎"
            className="mini-select"
            disabled={!connected}
            value={provider}
            onChange={(e) => setProvider(e.target.value)}
          >
            <option value="auto">自动回退</option>
            <option value="macos_say">macOS say</option>
            <option value="http">OpenAI 兼容</option>
            <option value="tone">提示音</option>
          </select>
          <button
            type="button"
            className="btn btn-xs btn-ghost"
            disabled={!connected}
            onClick={() => void post("/api/sfx", { sound_effect_id: 0 }, "播放内置音效 0（汪汪）")}
          >
            音效 0
          </button>
          <button
            type="button"
            className="btn btn-xs btn-ghost"
            disabled={!connected}
            onClick={() => void post("/api/sfx", { sound_effect_id: 1 }, "播放内置音效 1（开心）")}
          >
            音效 1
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
            title="G7 扬声器全链路校准"
            onClick={() => void runG7()}
          >
            G7 校准
          </button>
          <span className="pill-row-note">
            {connected ? `已发送 ${snap.audio.frames_sent} 帧 Opus` : "连接后可直出语音"}
          </span>
        </div>
      </div>
    );

  /** Legacy `/api/voice/utterance` transcript + quick phrases — debug-only drawer over the Agent console. */
  const debugDrawer = debugOpen && role === "debug" && (
    <div className="ac-drawer" role="region" aria-label="旧版语音直控与原始转写调试">
      <div className="ac-drawer-head">
        <Icon name="terminal" size={13} />
        <strong>直控调试</strong>
        <span>旧版语音直控 · 原始转写（/api/voice/utterance）</span>
        <button
          type="button"
          className="ac-icon-btn"
          onClick={() => setDebugOpen(false)}
          title="关闭直控调试"
          aria-label="关闭直控调试"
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
              <strong>{connected ? "暂无原始转写" : "连接机器人后可用"}</strong>
              <span className="text-sm">
                {connected
                  ? "此处绕过 Agent，直接走本地语音直控链路；说「停下」会触发本地快停。"
                  : "建连后可注入模拟语音、查看原始转写与本地停止词快停。"}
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
                      {ROLE_LABEL[item.role] ?? item.role} · {new Date(item.ts_ms).toLocaleTimeString()}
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
                className={`option-pill compact-pill ${phrase.includes("停") ? "danger" : ""}`}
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
              title={listening ? "停止收音" : "麦克风说话（Web Speech zh-CN）"}
            >
              <Icon name={listening ? "stop" : "mic"} size={18} />
            </button>
            <input
              type="text"
              disabled={!connected || sendingUtterance}
              placeholder={
                !connected
                  ? "未连接机器人，暂不可发送语音输入"
                  : listening
                    ? "正在聆听…"
                    : "注入一句原始语音文本，回车发送（说「停下」立刻急停）"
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
              title="发送"
            >
              <Icon name="send" size={16} />
            </button>
          </div>
        </div>
      </div>
    </div>
  );

  return (
    <div className="cockpit">
      {paused && (
        <div className="notice danger cockpit-banner">
          <div>
            <strong>机器人当前处于 PAUSED 锁定状态</strong>
            触发方：{snap.body_state.pause?.by ?? "未知"} · 原因：{snap.body_state.pause?.reason ?? "急停"}
            。仅监护人或调试台可解除恢复。
          </div>
          <button type="button" className="btn btn-sm btn-ok" onClick={() => void resumeFromPause()}>
            解除暂停
          </button>
        </div>
      )}

      <div className="cockpit-grid">
        {/* Left ~62%: hero live stage + 3D twin / driving deck */}
        <div className="cockpit-main">
          <section className="stage-card" aria-label="实时舞台">
            <header className="stage-head">
              <div className="stage-views" role="tablist" aria-label="主视窗视图">
                {(
                  [
                    ["main", "主摄实景", "camera"],
                    ["stereo", "双目", "stereo"],
                    ["3d", "3D 机身", "cube"],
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
                  title={previewLive ? "关闭视频预览" : `开启${cameraLabel}实时预览`}
                >
                  <Icon name={previewLive ? "stop" : "play"} size={11} />
                  <span>{previewLive ? "停止预览" : "开启预览"}</span>
                </button>
              )}

              <div className="stage-head-right">
                <button
                  type="button"
                  className={`stage-pill kbd-pill ${kbdActive ? "armed" : ""}`}
                  aria-pressed={kbdActive}
                  disabled={!canDrive}
                  onClick={toggleKbd}
                  title={
                    driveBlock ??
                    (kbdActive
                      ? "键盘驾驶中：点击或按 Esc 退出"
                      : "点击此处或直接点击画面，键盘 WASD / Space / C 即可驾驶（输入框内不响应）")
                  }
                >
                  <Glyph name="keyboard" size={15} />
                  <span>{kbdActive ? "键盘驾驶中" : "键盘"}</span>
                  <span className="stage-pill-sub">{kbdActive ? "· Esc 退出" : "· 点击画面以控制"}</span>
                </button>
                <button
                  type="button"
                  className={`stage-pill hud-pill ${hudEnabled ? "on" : ""}`}
                  aria-pressed={hudEnabled}
                  onClick={() => setHudEnabled((v) => !v)}
                  title={hudEnabled ? "隐藏画面仪表叠加层" : "显示画面仪表叠加层"}
                >
                  HUD
                </button>
                <button
                  type="button"
                  className="stage-pill"
                  onClick={toggleFullscreen}
                  title={isFullscreen ? "退出全屏" : "全屏显示实时舞台"}
                >
                  <Glyph name={isFullscreen ? "minimize" : "maximize"} size={14} />
                  <span>{isFullscreen ? "退出" : "全屏"}</span>
                </button>
              </div>
            </header>

            <div
              ref={stageRef}
              className={`hero-stage ${kbdActive ? "armed" : ""} ${canDrive && !kbdActive && !stageIs3d ? "can-arm" : ""}`}
              data-view={stageView}
              onClick={armFromStage}
            >
              {stageIs3d ? (
                <div className="hero-3d">
                  <Beni3DViewport
                    fill
                    snap={snap}
                    colorMode={colorMode}
                    onOpenSettings={onOpenSettings}
                    onConnectMock={onConnectMock}
                    onPartTap={handlePartTap}
                  />
                </div>
              ) : (
                <div className="hero-media">{cameraMedia(false)}</div>
              )}
              {osd}
              {isFullscreen && (
                <button
                  type="button"
                  className="hero-exit-fs"
                  onClick={(e) => {
                    e.stopPropagation();
                    toggleFullscreen();
                  }}
                >
                  <Glyph name="minimize" size={13} />
                  退出全屏
                </button>
              )}
            </div>
          </section>

          <section className="deck" aria-label="数字孪生与驾驶控制">
            {/* Mini tile: the 3D twin by default; swaps to a camera picture-in-picture while 3D owns the stage */}
            <div className="deck-tile">
              {stageIs3d ? (
                <div className="tile-cam">
                  {cameraMedia(true)}
                  <span className="tile-cam-tag">{cameraLabel}</span>
                  <button
                    type="button"
                    className="tile-expand"
                    onClick={() => selectStageView(camera)}
                    title={`在主舞台显示${cameraLabel}画面`}
                    aria-label={`在主舞台显示${cameraLabel}画面`}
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
                <h2 className="deck-title">驾驶控制</h2>

                {/* Posture ladder, low → high. Click a rung, or climb with Space / descend with C */}
                <div className="ladder" role="radiogroup" aria-label="机身姿态">
                  {rung("stowed", "趴地收纳")}
                  <span className="rung-link" aria-hidden="true">
                    ⇄
                  </span>
                  {rung("crouch", "低姿蹲伏")}
                  <span className="rung-link" aria-hidden="true">
                    ⇄
                  </span>
                  {rung("stand", "正常站立")}
                  <span className="rung-link dash" aria-hidden="true" />
                  <button
                    type="button"
                    className={`rung rung-jump ${jumping ? "firing" : ""} ${
                      safetyLocked ? "locked" : posture === "stand" ? "ready" : ""
                    }`}
                    disabled={!connected}
                    onClick={() => {
                      if (posture === "stand") fireJump();
                      else showHint("需先站立才能跳跃（按 Space 逐级起身）");
                    }}
                    title={
                      safetyLocked
                        ? "安全锁开启中，跳跃已限制（顶栏「安全锁」可解除）"
                        : "站立时按 Space 跳跃，可与 W 组合边走边跳"
                    }
                  >
                    <Glyph name={safetyLocked ? "lock" : "jump"} size={13} />
                    <span>跳跃</span>
                  </button>
                </div>

                <div className="deck-status">
                  {!connected ? (
                    <span className="speed-chip">离线</span>
                  ) : safetyLocked ? (
                    <span
                      className="speed-chip limit"
                      title="安全锁开启：限速 ≤1 m/s 且禁止跳跃，可在顶栏「安全锁」解除"
                    >
                      <Glyph name="lock" size={12} />
                      限速 ≤1 m/s
                    </span>
                  ) : (
                    <span
                      className={`speed-chip boost ${boosting ? "on" : ""}`}
                      title="安全锁已解：移动时按住 Shift 进入高速"
                    >
                      <Glyph name="bolt" size={12} />
                      {boosting ? "高速中" : "Shift 高速"}
                    </span>
                  )}
                </div>
              </div>

              <div className={`deck-main ${kbdActive ? "armed" : ""}`}>
                <div className="key-cluster" role="group" aria-label="移动">
                  <span />
                  {keycap("KeyW", "W", "前进")}
                  <span />
                  {keycap("KeyA", "A", "左转")}
                  {keycap("KeyS", "S", "后退")}
                  {keycap("KeyD", "D", "右转")}
                </div>

                <div className="deck-mid">
                  <div className="mod-keys" role="group" aria-label="姿态与加速">
                    <div className="mod-row">
                      {keycap("Shift", "Shift", safetyLocked ? "限速中" : "加速", { variant: "keycap-mod" })}
                      <span className="mod-label">{safetyLocked ? "限速中" : "加速"}</span>
                    </div>
                    <div className="mod-row">
                      {keycap("KeyC", "C", cSub, { tap: stepDown, variant: "keycap-mod" })}
                      <span className="mod-label">{cSub}</span>
                    </div>
                    <div className="mod-row">
                      {keycap("Space", "Space", spaceSub, { tap: stepUp, variant: "keycap-mod" })}
                      <span className="mod-label">{spaceSub}</span>
                    </div>
                  </div>

                  <div className="gimbal">
                    <div className="key-cluster small" role="group" aria-label="云台控制">
                      <span />
                      {keycap("KeyI", "I", "抬头")}
                      <span />
                      {keycap("KeyJ", "J", "左摆")}
                      {keycap("KeyK", "K", "低头")}
                      {keycap("KeyL", "L", "右摆")}
                    </div>
                    <span className="cluster-caption">云台控制</span>
                  </div>
                </div>

                <div className="deck-panel">
                  <div className="deck-panel-tabs" role="tablist" aria-label="模式与机身直控">
                    {(
                      [
                        ["mode", "模式"],
                        ["led", "眼灯与动作"],
                        ["speaker", "扬声器"],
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

              {/* Slim status line; the raw joystick frame stays folded away (debug only) */}
              <footer className="deck-foot">
                <span className={`deck-hint ${hint ? "live" : ""}`} role="status">
                  {hint ??
                    driveBlock ??
                    (kbdActive
                      ? "WASD 移动 · IJKL 云台 · Space 起/跳 · C 蹲/趴 · Shift 加速 · Esc 退出"
                      : "WASD 移动 · IJKL 云台 · Space 起/跳 · C 蹲/趴 · Shift 加速 — 点击画面启用键盘，或按住键帽点动")}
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
                    title="展开 / 收起摇杆原始帧"
                  >
                    原始帧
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

        {/* Right ~38%: the Agent console is the single voice + text surface */}
        <div className="cockpit-side">
          <section className="agent-card">
            <AgentConsole
              role={role}
              demoMode={demoMode}
              omni={omni}
              handsFree={handsFree}
              dshStatus={dshStatus}
              onDshStatusChange={onDshStatusChange}
              onOpenFullAgent={onOpenFullAgent}
              onOpenDshSettings={onOpenDshSettings}
              onOpenVoiceSettings={onOpenVoiceSettings}
              onActiveSessionChange={onActiveSessionChange}
              notify={notify}
              headerExtra={
                role === "debug" && (
                  <button
                    type="button"
                    className={`ac-head-btn ac-debug-btn ${debugOpen ? "active" : ""}`}
                    aria-pressed={debugOpen}
                    onClick={() => setDebugOpen((v) => !v)}
                    title="旧版语音直控与原始转写调试"
                  >
                    <Icon name="terminal" size={13} />
                    <span className="ac-btn-label">直控调试</span>
                  </button>
                )
              }
              drawer={debugDrawer}
            />
          </section>
        </div>
      </div>

      {g7Report && (
        <div className="modal-backdrop" onClick={() => setG7Report(null)}>
          <div
            className="modal-dialog"
            role="dialog"
            aria-modal="true"
            aria-label="G7 校准报告"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="modal-head">
              <div>
                <h2 className="sheet-title">G7 扬声器校准报告</h2>
                <div className="sheet-sub">全链路播放与回采结果</div>
              </div>
              <button type="button" className="btn btn-sm btn-ghost" onClick={() => setG7Report(null)}>
                关闭
              </button>
            </div>
            <div className="modal-body">
              <pre className="code-block">{g7Report}</pre>
            </div>
          </div>
        </div>
      )}
    </div>
  );
};
