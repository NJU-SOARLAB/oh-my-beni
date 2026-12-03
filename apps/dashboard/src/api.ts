export type UiRole = "debug" | "guardian";

export interface LocalizationModuleInfo {
  id: string;
  display_name: string;
  kind: "none" | "relative" | "global";
  description: string;
  supports_external_fusion: boolean;
  uses_covariance_filter: boolean;
}

export interface OdomEstimate {
  stamp_ns: number;
  module_id: string;
  localization_kind: string;
  x: number;
  y: number;
  z: number;
  roll: number;
  pitch: number;
  yaw: number;
  quat: [number, number, number, number];
  vx: number;
  vy: number;
  vz: number;
  wx: number;
  wy: number;
  wz: number;
  distance_traveled_m: number;
  gyro_bias: [number, number, number];
  accel_bias: [number, number, number];
  stationary: boolean;
  grounded: boolean;
  slip_detected: boolean;
  yaw_rate_residual_rads: number;
  wheel_vel_discrepancy_ms: number;
  mahalanobis_sq: number;
  pose_cov_diag: [number, number, number, number, number, number];
  twist_cov_diag: [number, number, number, number, number, number];
  imu_samples: number;
  joint_samples: number;
  trail: Array<{ x: number; y: number; z: number; yaw: number }>;
}

export interface OdomConfig {
  wheel_radius_m: number;
  track_width_m: number;
  l1_thigh_m: number;
  l2_shank_m: number;
  joint_signs: [number, number, number, number, number, number];
  use_firmware_roll_pitch: boolean;
  enable_zupt: boolean;
}

export interface DashboardSnapshot {
  instance_id: string;
  companion_mode: boolean;
  unlocked_t2: boolean;
  unlocked_t3: boolean;
  body_state: {
    mode: "READY" | "HOLD" | "PAUSED" | "FAULT";
    pause?: { by: string; reason: string; sinceMs: number };
    fault?: { clearable: boolean; reason: string; needs?: string };
    link?: { connected: boolean; staleMs: number };
    activeGoals?: Array<{ id: string; skill: string; resources: string[]; status: string }>;
    digest: Record<string, unknown>;
  };
  connection: {
    stage?: string;
    robot_addr: string;
    stages: Array<{ stage: string; elapsed_ms: number; detail: string }>;
    offer_sdp?: string;
    answer_sdp?: string;
    session_id_hex?: string;
    last_error?: string;
  };
  audio: {
    call_open: boolean;
    speaking: boolean;
    frames_sent: number;
    last_rms: number;
    speaker_volume?: number;
    tts_provider: string;
    current_text: string;
    spoken_text: string;
  };
  tx_scheduler: {
    level: "GREEN" | "YELLOW" | "ORANGE" | "RED";
    estimated_queue_ms: number;
    buffered_bytes: number;
    session_stale_ms: number;
    last_ping_rtt_ms?: number | null;
    dropped_led: number;
    dropped_audio: number;
    dropped_rpc: number;
    neutral_forced_count: number;
  };
  joystick: {
    tx_armed: boolean;
    islock_synced: boolean;
    islock: number;
    ispause: number;
    tx_count: number;
    packed_hex: string;
    fields: Record<string, number>;
  };
  led: {
    preset: string;
    pixels: number[];
  };
  video: {
    main_frames: number;
    stereo_frames: number;
    last_main_ms?: number | null;
    last_stereo_ms?: number | null;
    last_sei?: Record<string, number> | null;
    last_main_size: number;
    last_stereo_size: number;
  };
  odometry?: OdomEstimate;
  odom_config?: OdomConfig;
  active_odom_module?: LocalizationModuleInfo;
  odom_modules?: LocalizationModuleInfo[];
  hms_faults: Array<{
    module_id: number;
    fault_code: number;
    instance_id: number;
    severity: number;
    description: string;
  }>;
  hms_synced: boolean;
  topics: Record<
    string,
    { key: string; topic: string; last_rx_ms: number; count: number; approx_hz: number; data: Record<string, unknown> }
  >;
  observed_count: number;
  total_registry_topics: number;
  undocumented_keys: Record<string, [number, number]>;
  transcript: Array<{ id: string; ts_ms: number; role: string; text: string; status: string }>;
  recent_packets: Array<{
    ts_ms: number;
    direction: string;
    key: string;
    seq_num?: number | null;
    raw_hex: string;
    data?: Record<string, unknown> | null;
    error?: string | null;
  }>;
  capture_active?: string | null;
}

export interface RegistryTopicSpec {
  topic: string;
  key: string;
  direction: "app_to_device" | "device_to_app";
  protobuf: string;
  summary: string;
  danger_tier: "T0" | "T1" | "T2" | "T3";
  omit_header: boolean;
  response_topic?: string | null;
  user_guide_only: boolean;
  fields: Array<{
    name: string;
    tag: number;
    type: string;
    repeated: boolean;
    description: string;
  }>;
}

export interface RegistryData {
  topic_count: number;
  hms_fault_count: number;
  hms_fault_codes: Record<string, string>;
  topics: RegistryTopicSpec[];
}

export interface CredentialsSettingsData {
  credentials_path: string;
  exists: boolean;
  has_private_key: boolean;
  private_key_len: number;
  local_ip: string;
  port: number;
  sn: string;
  pair_id: string;
  public_key: string;
  device_public_key: string;
  version?: number | null;
  credential_epoch?: string | null;
  enable_stereo: boolean;
  zigzag_robot_status: boolean;
  suppress_onboard_ego?: boolean;
}

export interface SaveCredentialsResponse {
  ok: boolean;
  saved: boolean;
  connected: boolean;
  connect_error?: string;
  timeline?: DashboardSnapshot["connection"];
  data: CredentialsSettingsData;
}

export interface DshUdsClientInfo {
  client_id: string;
  role: string;
}

export interface DshStatusSnapshot {
  mode: "managed" | "external" | "stopped";
  state: "stopped" | "bootstrapping" | "starting" | "running" | "error";
  dsh_bin?: string | null;
  dsh_version?: string | null;
  dsh_available: boolean;
  profile: string;
  port: number;
  pid?: number | null;
  web_url?: string | null;
  embed_url?: string | null;
  external_url?: string | null;
  console_ready?: boolean;
  uds_path: string;
  uds_clients: DshUdsClientInfo[];
  started_at_ms?: number | null;
  last_error?: string | null;
  recent_logs: string[];
}

export interface DshConsoleToolCall {
  id: string;
  name: string;
  args: string;
}

/** Image attachment surfaced by the console bridge (e.g. the camera frame returned by `beni_look`). */
export interface DshConsoleImage {
  id: string;
  /** Daemon-relative (`/api/dsh/console/attachment?...`), absolute, or `data:` URL. */
  url: string;
  mediaType: string;
  name?: string;
}

export interface DshConsoleItem {
  seq: number;
  time?: number;
  kind: "user" | "assistant" | "tool" | "turn" | "approval" | "job";
  text?: string;
  reasoning?: string;
  calls?: DshConsoleToolCall[];
  images?: DshConsoleImage[];
  turn?: number;
  step?: number;
  callId?: string | null;
  error?: boolean | string | null;
  phase?: string;
  reason?: string | null;
  id?: string;
  toolName?: string | null;
  outcome?: string | null;
}

export interface DshConsoleModel {
  provider: string;
  providerName: string;
  id: string;
  name: string;
  efforts: Array<{ id: string; name: string }>;
  defaultEffort: string | null;
}

export interface DshConsoleOptions {
  sessionId: string | null;
  running: boolean;
  error: string | null;
  preset: string | null;
  defaultPreset: string;
  presets: Array<{ id: string; name: string; description: string; failed: boolean }>;
  models: DshConsoleModel[];
  defaultModel: { provider?: string; model?: string; reasoningEffort?: string } | null;
  model: { provider?: string; model?: string; reasoningEffort?: string } | null;
  modelError: string | null;
}

export interface DshConsoleSessionSummary {
  sessionId: string;
  title: string | null;
  updatedAt: number | null;
  running: boolean;
  preset: string | null;
}

export interface OmniVoiceOption {
  id: string;
  name: string;
  gender: "female" | "male";
  category: "plain" | "dialect" | "foreign" | "character";
  style: string;
}

export type WakeMode = "wake_word" | "continuous" | "manual";
export type VoiceArchitecture = "layered" | "asr_worker_tts" | "omni_direct";
export type WorkerReasoningEffort = "off" | "low" | "high" | "max";

export interface OmniPublicStatus {
  robot_name?: string;
  configured: boolean;
  provider: string;
  model: string;
  voice_architecture: VoiceArchitecture;
  tts_model: string;
  tts_voice: string;
  worker_provider: string;
  worker_model: string;
  worker_reasoning_effort: WorkerReasoningEffort;
  ws_base_url: string;
  voice: string;
  speak_to_beni: boolean;
  speaker_volume: number;
  wake_mode: WakeMode;
  wake_words: string[];
  awake_window_secs: number;
  wake_reply_text: string;
  vad_threshold: number;
  vad_silence_ms: number;
  mute_while_speaking: boolean;
  barge_in_mode: "on" | "shadow" | "off";
  api_key_masked?: string | null;
  secret_path: string;
  voices: OmniVoiceOption[];
  tts_voices: OmniVoiceOption[];
}

export interface Ros2PersistedConfig {
  auto_start: boolean;
  domain_id: number;
  namespace: string;
  node_name: string;
  max_linear_vel_ms: number;
  max_angular_vel_rads: number;
  publish_camera: boolean;
  publish_stereo_camera: boolean;
  camera_max_fps: number;
}

export interface Ros2TopicMetric {
  name: string;
  direction: "pub" | "sub";
  msg_type: string;
  description: string;
  count: number;
  hz: number;
  last_ms?: number | null;
  last_preview: string;
}

export interface Ros2CommandLogEntry {
  ts_ms: number;
  topic: string;
  summary: string;
  ok: boolean;
  error?: string | null;
}

export interface Ros2MonitorSnapshot {
  ws_connected: boolean;
  node_fqn: string;
  published_snapshots: number;
  published_messages: number;
  received_commands: number;
  discovered_nodes: string[];
  topics: Ros2TopicMetric[];
  recent_commands: Ros2CommandLogEntry[];
}

export interface Ros2StatusSnapshot {
  state: "stopped" | "running" | "error";
  config_path: string;
  config: Ros2PersistedConfig;
  started_at_ms?: number | null;
  last_error?: string | null;
  monitor: Ros2MonitorSnapshot;
}

/** `POST /api/safety` — the single safety lock. `companion_mode: true` only blocks jumping and >1 m/s boost. */
export interface SafetyRequest {
  companion_mode: boolean;
}

/** Joystick `height` channel range is `0..=31`. */
export const HEIGHT_CROUCH = 3;
export const HEIGHT_STAND = 15;

/** `POST /api/stand` — `stand: false` folds to the ground (`islock = 1`); `height` picks crouch / full stance. */
export interface StandRequest {
  stand: boolean;
  height?: number;
}

/** `POST /api/joystick/intent` — all axes are `-1..1`; `boost` / `jump` are ignored while the safety lock is on. */
export interface JoystickIntent {
  forward: number;
  turn: number;
  gimbal_yaw: number;
  pitch: number;
  jump?: boolean;
  boost?: boolean;
  height?: number;
}

import { demoEngine } from "./demoBackend";

const DAEMON_STORAGE_KEY = "ohmybeni_daemon_url";
let demoModeActive = false;

export function isDemoMode(): boolean {
  return demoModeActive;
}

export function setDemoMode(active: boolean): void {
  demoModeActive = active;
}

export function getDaemonBaseUrl(): string {
  try {
    const params = new URLSearchParams(window.location.search);
    const q = params.get("daemon");
    if (q !== null) {
      return q.replace(/\/+$/, "");
    }
    // Native iOS/macOS/Android shells always serve Dashboard directly from their own embedded daemon.
    // Ignoring stale localStorage URLs prevents accidental cross-port failures or demoMode fallback.
    const nativePlatform = window.__OHMYBENI_NATIVE__?.platform;
    if (nativePlatform === "ios" || nativePlatform === "macos" || nativePlatform === "android") {
      return "";
    }
    const saved = window.localStorage.getItem(DAEMON_STORAGE_KEY);
    if (saved) return saved.replace(/\/+$/, "");
  } catch {
    // ignore storage errors
  }
  return "";
}

export function setDaemonBaseUrl(url: string): void {
  const clean = url.trim().replace(/\/+$/, "");
  try {
    if (clean) window.localStorage.setItem(DAEMON_STORAGE_KEY, clean);
    else window.localStorage.removeItem(DAEMON_STORAGE_KEY);
  } catch {
    // ignore
  }
}

export function getDaemonWsUrl(): string {
  const base = getDaemonBaseUrl();
  if (base) {
    const u = new URL(base);
    const proto = u.protocol === "https:" ? "wss:" : "ws:";
    return `${proto}//${u.host}${u.pathname.replace(/\/+$/, "")}/ws`;
  }
  const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
  return `${proto}//${window.location.host}/ws`;
}

/** Resolve a daemon-relative media URL against the configured daemon base; absolute and `data:` URLs pass through. */
export function resolveDaemonUrl(url: string): string {
  return url.startsWith("/") ? `${getDaemonBaseUrl()}${url}` : url;
}

export async function dshConsoleRequest<T = unknown>(
  subpath: string,
  options: { method?: string; body?: unknown; signal?: AbortSignal } = {},
): Promise<T> {
  if (demoModeActive) {
    return demoEngine.handleApi<T>(`/api/dsh/console${subpath}`, options);
  }
  const base = getDaemonBaseUrl();
  const res = await fetch(`${base}/api/dsh/console${subpath}`, {
    method: options.method ?? "GET",
    headers: options.body !== undefined ? { "content-type": "application/json" } : undefined,
    body: options.body !== undefined ? JSON.stringify(options.body) : undefined,
    signal: options.signal,
  });
  const text = await res.text();
  let json: Record<string, unknown> = {};
  try {
    json = text ? (JSON.parse(text) as Record<string, unknown>) : {};
  } catch {
    throw new Error(`HTTP ${res.status}: ${text.slice(0, 120)}`);
  }
  if (!res.ok) {
    throw new Error(String(json.error ?? `HTTP ${res.status}`));
  }
  return json as T;
}

export interface AecTelemetry {
  session: string;
  aec_mode: "full_duplex" | "half_duplex" | "shadow";
  delay_locked: boolean;
  delay_ms: number;
  drift_ppm: number;
  erle_db: number;
  suppression_db?: number;
  env_corr?: number;
  nl_ready?: boolean;
  dtd_state: string;
  barge_in_count: number;
}

export type GatekeeperAction = "IGNORE" | "BACKCHANNEL" | "INTERRUPT_AND_DISPATCH" | "DISPATCH";

export type VoiceprintMode = "off" | "tag_only" | "whitelist";

export interface GatekeeperDecisionRecord {
  id: string;
  ts_ms: number;
  speaker?: string | null;
  speaker_role?: string | null;
  utterance: string;
  action: GatekeeperAction;
  tone: string;
  confidence: number;
  reason: string;
  backend: string;
  model: string;
  latency_ms: number;
  fast_track: boolean;
  fallback: boolean;
}

export interface MailboxPromptAck {
  accepted?: boolean;
  queued?: boolean;
  pendingCount?: number;
  coalesced?: boolean;
  preempted?: boolean;
  droppedExpired?: number;
}

export interface VoiceAudioUploadResult {
  ok: boolean;
  action?:
    | "fast_stop"
    | "stopped_speaking"
    | "ignored_no_wake"
    | "ignored_echo"
    | "ignored_noise"
    | "ignored_backchannel"
    | "ignored_side_chat"
    | "ignored_non_whitelist"
    | "woke_up"
    | "dispatched";
  voice_architecture?: VoiceArchitecture;
  transcript: string;
  command?: string;
  layered_ack?: string | null;
  delegated_task?: string | null;
  awake_secs?: number;
  dsh_dispatched?: boolean;
  voiceprint_mode?: VoiceprintMode;
  speaker_matched?: boolean;
  speaker_id?: string | null;
  speaker_name?: string | null;
  speaker_role?: string | null;
  speaker_score?: number;
  voiceprint_threshold?: number;
  fast_stop_exempt?: boolean;
  gatekeeper?: GatekeeperDecisionRecord | null;
  mailbox?: MailboxPromptAck | null;
}

export async function uploadVoiceAudio(
  payload: Blob | ArrayBuffer,
  options: {
    dispatchToDsh?: boolean;
    role?: UiRole;
    mode?: WakeMode;
    awake?: boolean;
    contentType?: string;
  } = {},
): Promise<VoiceAudioUploadResult> {
  if (demoModeActive) {
    throw new Error("浏览器仿真模式不支持上传实时语音流，请连接本机 beni-daemon。");
  }
  const base = getDaemonBaseUrl();
  const params = new URLSearchParams();
  if (options.dispatchToDsh) params.set("dispatch", "dsh");
  if (options.mode) params.set("mode", options.mode);
  if (options.awake !== undefined) params.set("awake", options.awake ? "true" : "false");
  try {
    const tz = Intl.DateTimeFormat().resolvedOptions().timeZone;
    if (tz) params.set("tz", tz);
  } catch {
    // ignore
  }
  const qs = params.toString() ? `?${params.toString()}` : "";
  const contentType =
    options.contentType ?? (payload instanceof Blob ? payload.type || "audio/webm" : "audio/pcm");
  const res = await fetch(`${base}/api/voice/audio${qs}`, {
    method: "POST",
    headers: {
      "content-type": contentType,
      "x-beni-role": options.role ?? "debug",
    },
    body: payload,
  });
  const json = (await res.json()) as {
    ok?: boolean;
    error?: string;
    action?: VoiceAudioUploadResult["action"];
    voice_architecture?: VoiceArchitecture;
    transcript?: string;
    command?: string;
    layered_ack?: string | null;
    delegated_task?: string | null;
    awake_secs?: number;
    dsh_dispatched?: boolean;
    voiceprint_mode?: VoiceprintMode;
    speaker_matched?: boolean;
    speaker_id?: string | null;
    speaker_name?: string | null;
    speaker_role?: string | null;
    speaker_score?: number;
    voiceprint_threshold?: number;
    fast_stop_exempt?: boolean;
    gatekeeper?: GatekeeperDecisionRecord | null;
    mailbox?: MailboxPromptAck | null;
  };
  if (!res.ok || json.ok === false) {
    throw new Error(json.error ?? `HTTP ${res.status}`);
  }
  return {
    ok: true,
    action: json.action,
    voice_architecture: json.voice_architecture,
    transcript: json.transcript ?? "",
    command: json.command,
    layered_ack: json.layered_ack ?? null,
    delegated_task: json.delegated_task ?? null,
    awake_secs: json.awake_secs,
    dsh_dispatched: Boolean(json.dsh_dispatched),
    voiceprint_mode: json.voiceprint_mode,
    speaker_matched: json.speaker_matched,
    speaker_id: json.speaker_id ?? null,
    speaker_name: json.speaker_name ?? null,
    speaker_role: json.speaker_role ?? null,
    speaker_score: json.speaker_score,
    voiceprint_threshold: json.voiceprint_threshold,
    fast_stop_exempt: json.fast_stop_exempt,
    gatekeeper: json.gatekeeper ?? null,
    mailbox: json.mailbox ?? null,
  };
}

export async function triggerLocalWake(
  info: { label?: string; score?: number },
  role: UiRole = "debug",
): Promise<{ awake_secs: number }> {
  const res = await apiRequest<{ awake_secs?: number }>("/api/voice/wake", {
    method: "POST",
    role,
    body: { source: "local_acoustic", label: info.label ?? "", score: info.score ?? 1 },
  });
  return { awake_secs: res.awake_secs ?? 15 };
}

export async function enrollWakeSample(
  pcm16k: ArrayBuffer,
  role: UiRole = "debug",
): Promise<{
  transcript: string;
  added_word: string;
  peak_rms: number;
  recommended_vad: number;
  data: OmniPublicStatus;
}> {
  if (demoModeActive) {
    throw new Error("浏览器仿真模式不支持录制唤醒词样本");
  }
  const base = getDaemonBaseUrl();
  const res = await fetch(`${base}/api/voice/enroll`, {
    method: "POST",
    headers: {
      "content-type": "audio/pcm",
      "x-beni-role": role,
    },
    body: pcm16k,
  });
  const json = (await res.json()) as {
    ok?: boolean;
    error?: string;
    transcript?: string;
    added_word?: string;
    peak_rms?: number;
    recommended_vad?: number;
    data?: OmniPublicStatus;
  };
  if (!res.ok || json.ok === false || !json.data) {
    throw new Error(json.error ?? `HTTP ${res.status}`);
  }
  return {
    transcript: json.transcript ?? "",
    added_word: json.added_word ?? "",
    peak_rms: json.peak_rms ?? 0,
    recommended_vad: json.recommended_vad ?? 0.012,
    data: json.data,
  };
}

export async function apiRequest<T = unknown>(
  path: string,
  options: { method?: string; body?: unknown; role?: UiRole } = {},
): Promise<T> {
  if (demoModeActive) {
    return demoEngine.handleApi<T>(path, options);
  }
  const base = getDaemonBaseUrl();
  const res = await fetch(`${base}${path}`, {
    method: options.method ?? "GET",
    headers: {
      "content-type": "application/json",
      "x-beni-role": options.role ?? "debug",
    },
    body: options.body !== undefined ? JSON.stringify(options.body) : undefined,
  });
  const json = (await res.json()) as { ok?: boolean; error?: string } & T;
  if (!res.ok || json.ok === false) {
    throw new Error(json.error ?? `HTTP ${res.status}`);
  }
  return json;
}
