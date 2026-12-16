import { DaemonRequestError } from "./daemonErrors";
import { t } from "./i18n";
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

export interface VibrationPeak {
  freq_hz: number;
  amplitude: number;
  axis: string;
}

export interface BandEnergy {
  label: string;
  min_hz: number;
  max_hz: number;
  rms: number;
}

export interface SignalSpectrum {
  unit: string;
  rms: [number, number, number];
  rms_total: number;
  peak_to_peak: number;
  crest_factor: number;
  amp_x: number[];
  amp_y: number[];
  amp_z: number[];
  amp_total: number[];
  peaks: VibrationPeak[];
  bands: BandEnergy[];
}

export interface ImuChannelReport {
  id: string;
  label: string;
  ready: boolean;
  fft_len: number;
  buffered_samples: number;
  total_samples: number;
  nominal_hz: number;
  sample_rate_hz: number;
  nyquist_hz: number;
  freq_step_hz: number;
  dt_median_ms: number;
  dt_max_ms: number;
  health: "smooth" | "moderate" | "high" | "warming_up" | string;
  diagnosis: string;
  freqs_hz: number[];
  accel: SignalSpectrum | null;
  gyro: SignalSpectrum | null;
}

export interface ImuDiagnosticsReport {
  batch_count: number;
  batch_drop_count: number;
  last_batch_seq: number | null;
  body: ImuChannelReport;
  gimbal: ImuChannelReport;
}

export interface SlamRecorderStatus {
  active: boolean;
  recording_id?: string | null;
  dir_path?: string | null;
  record_root: string;
  mode?: string | null;
  label?: string | null;
  notes?: string | null;
  started_at_ms?: number | null;
  stopped_at_ms?: number | null;
  elapsed_ms: number;
  include_stereo: boolean;
  include_main: boolean;
  require_keyframe: boolean;
  gimbal_locked?: boolean;
  stereo_waiting_keyframe: boolean;
  main_waiting_keyframe: boolean;
  stereo_frames: number;
  stereo_sei_frames: number;
  stereo_skipped_pre_idr: number;
  stereo_seq_drops: number;
  stereo_last_left_seq?: number | null;
  stereo_last_right_seq?: number | null;
  stereo_last_lr_skew_us?: number | null;
  main_frames: number;
  main_skipped_pre_idr: number;
  sensor_batches: number;
  sensor_batch_drops: number;
  body_imu_samples: number;
  gimbal_imu_samples: number;
  joint_samples: number;
  other_sensor_events: number;
  dropped_queue_events: number;
  bytes_written: number;
}

export interface SlamRecordingFileInfo {
  name: string;
  bytes: number;
}

export interface SlamRecordingEntry {
  id: string;
  dir_path: string;
  active: boolean;
  total_bytes: number;
  files: SlamRecordingFileInfo[];
  meta?: Record<string, unknown> | null;
}

export type SceneProfile = "indoor" | "outdoor";

export type FrameVerdict =
  | "keep_keyframe"
  | "keep_support"
  | "redundant"
  | "blurry"
  | "bad_exposure"
  | "slip_or_shock";

export interface MappingConfig {
  profile: SceneProfile;
  cell_size_m: number;
  voxel_size_m: number;
  max_frustum_range_m: number;
  stereo_max_depth_m: number;
  keyframe_trans_m: number;
  keyframe_rot_deg: number;
  modeled_min_sectors: number;
  modeled_min_views: number;
  redundant_hits_threshold: number;
  enable_stereo_depth: boolean;
  record_only: boolean;
  geofence_radius_m?: number;
  geofence_origin_x?: number;
  geofence_origin_y?: number;
}

export interface FrameQualityMetrics {
  source: string;
  width: number;
  height: number;
  sharpness: number;
  overexposed_pct: number;
  underexposed_pct: number;
  luma_mean: number;
  contrast: number;
  visual_novelty: number;
  from_real_image: boolean;
}

export interface KeyframeMarker {
  id: number;
  ts_ms: number;
  x: number;
  y: number;
  z: number;
  yaw: number;
  cam_yaw: number;
  verdict: FrameVerdict;
  sharpness: number;
  new_cells: number;
  new_voxels: number;
}

export interface FrontierSuggestion {
  x: number;
  y: number;
  dist_m: number;
  rel_bearing_deg: number;
  recommended_turn_deg?: number;
  recommended_step_m?: number;
  sector_count: number;
  cluster_cells: number;
  hint: string;
}

export interface LivePoseInfo {
  x: number;
  y: number;
  z: number;
  roll: number;
  pitch: number;
  yaw: number;
  gimbal_yaw: number;
  cam_yaw: number;
  obstacle_m?: number | null;
  speed_ms: number;
  yaw_rate_rads: number;
  slip_detected: boolean;
  pos_sigma_m: number;
  distance_traveled_m: number;
}

export interface CoverageSummary {
  profile: SceneProfile;
  cell_size_m: number;
  voxel_size_m: number;
  record_only: boolean;
  stereo_depth_ready: boolean;
  stereo_calib_source: string;
  rgb_calib_source?: string;
  stereo_depth_frames: number;
  total_eval_frames: number;
  useful_frames: number;
  keyframe_count: number;
  redundant_frames: number;
  rejected_frames: number;
  useful_ratio: number;
  redundant_ratio: number;
  rejected_ratio: number;
  total_cells: number;
  partial_cells: number;
  modeled_cells: number;
  redundant_cells: number;
  explored_area_m2: number;
  modeled_area_m2: number;
  partial_area_m2: number;
  redundant_area_m2: number;
  modeled_coverage_pct: number;
  total_voxels: number;
  modeled_voxels: number;
  drift_risk: "low" | "medium" | "high" | string;
  geofence_radius_m?: number;
  geofence_origin?: [number, number];
  dist_from_geofence_origin_m?: number;
  outside_geofence?: boolean;
  last_verdict?: FrameVerdict | null;
  last_quality: FrameQualityMetrics;
  coach_tone: string;
  coach_message: string;
  loaded_base_recording?: string | null;
  updated_at_ms: number;
}

export interface MappingStatePayload {
  config: MappingConfig;
  summary: CoverageSummary;
  pose: LivePoseInfo;
  /** `[ix, iy, status(1=partial,2=modeled,3=redundant), dir_mask, good_views, redundant_hits, r, g, b]` */
  cells: Array<[number, number, number, number, number, number, number, number, number]>;
  /** `[vx, vy, vz, status(1=partial,2=modeled,3=redundant), dir_mask, r, g, b]` */
  voxels: Array<[number, number, number, number, number, number, number, number]>;
  keyframes: KeyframeMarker[];
  frontiers: FrontierSuggestion[];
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
    main_decoded_frames?: number;
    stereo_decoded_frames?: number;
    last_main_decoded_ms?: number | null;
    last_stereo_decoded_ms?: number | null;
    main_bitrate_kbps?: number;
    stereo_bitrate_kbps?: number;
    main_ingress_kbps?: number;
    stereo_ingress_kbps?: number;
    main_fps?: number;
    stereo_fps?: number;
    main_discontinuities?: number;
    stereo_discontinuities?: number;
    main_loss_pct?: number;
    main_nacks?: number;
    main_plis?: number;
    active_stream_mask?: number;
    stereo_negotiated?: boolean;
    target_bitrate_kbps?: number;
    remb_kbps?: number;
    jpeg_quality?: number;
    target_fps?: number;
    stereo_on_demand?: boolean;
    enable_stereo?: boolean;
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
  slam_recorder?: SlamRecorderStatus;
  coverage_summary?: CoverageSummary;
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

export interface LanEndpoint {
  ip: string;
  url: string;
  primary: boolean;
}

export interface ServerNetworkInfo {
  bind_host: string;
  port: number;
  lan_enabled: boolean;
  local_url: string;
  primary_lan_url: string | null;
  lan_urls: LanEndpoint[];
  hostname: string | null;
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
  stereo_on_demand?: boolean;
  video_bitrate_kbps?: number;
  video_jpeg_quality?: number;
  video_target_fps?: number;
  zigzag_robot_status: boolean;
  suppress_onboard_ego?: boolean;
  speech_body_sway?: boolean;
  silent_action_loop?: boolean;
}

export interface VideoSettingsData {
  enable_stereo: boolean;
  stereo_on_demand: boolean;
  video_bitrate_kbps: number;
  video_jpeg_quality: number;
  video_target_fps: number;
  active_stream_mask: number;
  stereo_negotiated: boolean;
  main_bitrate_kbps: number;
  stereo_bitrate_kbps: number;
  main_ingress_kbps: number;
  stereo_ingress_kbps: number;
  main_fps: number;
  stereo_fps: number;
  main_loss_pct: number;
  main_discontinuities: number;
  remb_kbps: number;
  firmware_vt_bitrate_kbps: number;
  firmware_vt_width: number;
  firmware_vt_height: number;
  firmware_vt_fps: number;
  live_remb_applied?: boolean;
  reconnect_recommended?: boolean;
  reconnected?: boolean;
}

export interface SoulSettingsData {
  path: string;
  exists: boolean;
  is_customized: boolean;
  robot_name: string;
  content: string;
  default_content: string;
  updated_at_ms?: number | null;
  silent_action_loop: boolean;
}

export interface KwsEngineStatus {
  compiled_with_sherpa: boolean;
  kws_ready: boolean;
  neural_vad_ready: boolean;
  engine: string;
  model_dir?: string | null;
  active_keywords: string[];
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
  mode: "managed" | "embedded" | "external" | "stopped";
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
  coalescedCount?: number;
}

export interface DshConsoleModel {
  provider: string;
  /** Distinguishes the managed ChatGPT grant from another OpenAI provider in DSH. */
  chatgpt?: boolean;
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
export type TtsProvider = "deepseek" | "system" | "bailian" | "openrouter" | "custom";
export type TtsAudioFormat = "pcm" | "wav" | "mp3";
export type AsrProvider = "deepseek" | "system" | "bailian" | "openrouter" | "custom";
export type AsrBailianMode = "realtime_stream" | "http_batch";
export type GatekeeperBackend = "deepseek" | "gemini_audio" | "deterministic_only";
export type GatekeeperAction = "IGNORE" | "BACKCHANNEL" | "INTERRUPT_AND_DISPATCH" | "DISPATCH";

export interface SystemTtsVoiceInfo {
  name: string;
  identifier: string;
  quality: string;
  is_neural: boolean;
}

export interface SystemVoiceStatus {
  system_tts_available: boolean;
  system_asr_available: boolean;
  use_system_tts: boolean;
  use_system_asr: boolean;
  system_tts_voice?: SystemTtsVoiceInfo | null;
}

export interface OmniAuditionResponse {
  ok: boolean;
  data: {
    completed: boolean;
    voice?: string;
    provider?: string;
    offline?: boolean;
    audio_wav_base64?: string;
  };
}

export interface OmniPublicStatus {
  configured: boolean;
  provider: string;
  model: string;
  voice_architecture: VoiceArchitecture;
  tts_provider: TtsProvider;
  asr_provider: AsrProvider;
  asr_configured: boolean;
  asr_bailian_mode: AsrBailianMode;
  asr_openrouter_base_url: string;
  asr_openrouter_model: string;
  asr_custom_base_url: string;
  asr_custom_configured: boolean;
  asr_custom_key_masked?: string | null;
  asr_custom_model: string;
  asr_custom_language: string;
  asr_custom_follow_language?: boolean;
  deepseek_tts_voice: string;
  deepseek_key_configured: boolean;
  deepseek_key_masked?: string | null;
  deepseek_key_source?: "custom" | "env" | "app_secret" | "dsh_credentials" | null;
  system_tts_voice: string;
  openrouter_base_url: string;
  openrouter_configured: boolean;
  openrouter_key_masked?: string | null;
  openrouter_key_source?: "custom" | "env" | "dsh_credentials" | null;
  openrouter_model: string;
  openrouter_voice: string;
  openrouter_format: TtsAudioFormat;
  custom_tts_base_url: string;
  custom_tts_configured: boolean;
  custom_tts_key_masked?: string | null;
  custom_tts_model: string;
  custom_tts_voice: string;
  custom_tts_format: TtsAudioFormat;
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
  robot_name?: string;
  awake_window_secs: number;
  wake_reply_text: string;
  vad_threshold: number;
  vad_silence_ms: number;
  mute_while_speaking: boolean;
  barge_in_mode: "on" | "shadow" | "off";
  gatekeeper_enabled: boolean;
  gatekeeper_backend: GatekeeperBackend;
  gatekeeper_model: string;
  gatekeeper_timeout_ms: number;
  gatekeeper_window_secs: number;
  gemini_key_configured: boolean;
  gemini_key_masked?: string | null;
  /** The Bailian key slot holds a Token Plan subscription key (token-plan host). */
  bailian_token_plan?: boolean;
  mailbox_ttl_secs: number;
  mailbox_idle_coalesce_ms: number;
  api_key_masked?: string | null;
  secret_path: string;
  voices: OmniVoiceOption[];
  tts_voices: OmniVoiceOption[];
  deepseek_voices: OmniVoiceOption[];
  openrouter_voices: OmniVoiceOption[];
  kws?: KwsEngineStatus | null;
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

import { getDaemonBaseUrl } from "./daemonUrl";
export { getDaemonBaseUrl, setDaemonBaseUrl } from "./daemonUrl";
let demoModeActive = false;

export function isDemoMode(): boolean {
  return demoModeActive;
}

export function setDemoMode(active: boolean): void {
  demoModeActive = active;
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
    throw new DaemonRequestError(json.error ?? `HTTP ${res.status}`);
  }
  return json as T;
}

export interface AecTelemetry {
  session: string;
  device_label?: string;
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

export type VoiceprintMode = "off" | "tag_only" | "whitelist";

export interface VoiceprintMemberSummary {
  id: string;
  name: string;
  role: string;
  sample_count: number;
  median_f0_hz: number;
  self_baseline: number;
  avg_quality: number;
  created_at_ms: number;
  updated_at_ms: number;
}

export interface SpeakerScore {
  member_id: string;
  name: string;
  role: string;
  score: number;
  raw_score: number;
}

export interface SpeakerMatchInfo {
  mode: VoiceprintMode;
  allowed: boolean;
  matched: boolean;
  speaker_id?: string | null;
  speaker_name?: string | null;
  speaker_role?: string | null;
  score: number;
  second_score?: number | null;
  threshold: number;
  latency_ms: number;
  duration_ms: number;
  voiced_ms: number;
  fast_stop_exempt: boolean;
  empty_whitelist_bypass: boolean;
  candidates: SpeakerScore[];
}

export interface VoiceprintMatchTelemetry {
  ts_ms: number;
  source: string;
  mode: VoiceprintMode;
  allowed: boolean;
  matched: boolean;
  blocked: boolean;
  speaker_id?: string | null;
  speaker_name?: string | null;
  speaker_role?: string | null;
  score: number;
  threshold: number;
  latency_ms: number;
  voiced_ms: number;
  candidates: SpeakerScore[];
}

export interface VoiceprintPublicStatus {
  engine: string;
  mode: VoiceprintMode;
  threshold: number;
  fast_stop_exempt: boolean;
  secret_path: string;
  member_count: number;
  members: VoiceprintMemberSummary[];
  last_match?: VoiceprintMatchTelemetry | null;
}

export interface EnrollVoiceprintResult {
  member: VoiceprintMemberSummary;
  sample_count: number;
  quality_score: number;
  voiced_ms: number;
  duration_ms: number;
  estimated_f0_hz: number;
  peak_rms: number;
  recommended_more_samples: number;
  data: VoiceprintPublicStatus;
}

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

export interface GatekeeperCounters {
  ignored: number;
  backchannel: number;
  dispatched: number;
  interrupted: number;
  fast_track: number;
  fallback: number;
}

export interface GatekeeperAmbientEntry {
  ts_ms: number;
  speaker?: string | null;
  speaker_role?: string | null;
  text: string;
}

export interface MailboxStatusSnapshot {
  online?: boolean;
  pendingCount: number;
  pending?: Array<{
    text: string;
    speaker?: string | null;
    tone?: string | null;
    priority: string;
    receivedAtMs: number;
  }>;
  config: {
    ttlMs?: number;
    ttlSecs?: number;
    idleCoalesceMs: number;
    maxPending?: number;
    maxBuffered?: number;
  };
  stats: {
    enqueued: number;
    flushedTurns: number;
    coalescedUtterances: number;
    droppedExpired: number;
    droppedOverflow: number;
    preemptions: number;
  };
}

export interface GatekeeperStatusSnapshot {
  enabled: boolean;
  backend: GatekeeperBackend;
  model: string;
  timeout_ms: number;
  window_secs: number;
  mailbox_ttl_secs: number;
  mailbox_idle_coalesce_ms: number;
  counters: GatekeeperCounters;
  ambient_count: number;
  main_turn_count: number;
  recent_decisions: GatekeeperDecisionRecord[];
  ambient_window: GatekeeperAmbientEntry[];
  mailbox?: MailboxStatusSnapshot;
}

export interface MailboxPromptAck {
  accepted?: boolean;
  queued?: boolean;
  pendingCount?: number;
  coalesced?: boolean;
  preempted?: boolean;
  droppedExpired?: number;
}

export function ignoredVoiceRecordingMessage(action?: string): string | undefined {
  if (action === "ignored_while_speaking") {
    return t("Beni 还在说话。请等播报结束后再说。", "Beni is still speaking. Try again after playback.");
  }
  if (action?.startsWith("ignored_")) {
    return t("这段录音未作为指令发送给 Beni。", "This recording was filtered before reaching Beni.");
  }
}

export interface VoiceAudioUploadResult {
  ok: boolean;
  action?:
    | "fast_stop"
    | "stopped_speaking"
    | "ignored_no_wake"
    | "ignored_echo"
    | "ignored_while_speaking"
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
    overlappedReply?: boolean;
    contentType?: string;
  } = {},
): Promise<VoiceAudioUploadResult> {
  if (demoModeActive) {
    throw new Error(t("浏览器仿真模式不支持上传实时语音流，请连接本机 beni-daemon。", "Connect to the local beni-daemon to stream microphone audio."));
  }
  const base = getDaemonBaseUrl();
  const params = new URLSearchParams();
  if (options.dispatchToDsh) params.set("dispatch", "dsh");
  if (options.mode) params.set("mode", options.mode);
  if (options.awake !== undefined) params.set("awake", options.awake ? "true" : "false");
  if (options.overlappedReply) params.set("overlapped_reply", "true");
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
    throw new DaemonRequestError(json.error ?? `HTTP ${res.status}`);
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
    throw new Error(t("浏览器仿真模式不支持录制唤醒词样本", "Wake-word recording requires a connected daemon."));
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
    throw new DaemonRequestError(json.error ?? `HTTP ${res.status}`);
  }
  return {
    transcript: json.transcript ?? "",
    added_word: json.added_word ?? "",
    peak_rms: json.peak_rms ?? 0,
    recommended_vad: json.recommended_vad ?? 0.012,
    data: json.data,
  };
}

export async function getVoiceSpeakers(): Promise<VoiceprintPublicStatus> {
  const res = await apiRequest<{ data: VoiceprintPublicStatus }>("/api/voice/speakers");
  return res.data;
}

export async function updateVoiceSpeakersConfig(
  patch: { mode?: VoiceprintMode; threshold?: number; fast_stop_exempt?: boolean },
  role: UiRole = "debug",
): Promise<VoiceprintPublicStatus> {
  const res = await apiRequest<{ data: VoiceprintPublicStatus }>("/api/voice/speakers/config", {
    method: "POST",
    role,
    body: patch,
  });
  return res.data;
}

export async function updateVoiceSpeaker(
  id: string,
  patch: { name?: string; role?: string },
  uiRole: UiRole = "debug",
): Promise<VoiceprintPublicStatus> {
  const res = await apiRequest<{ data: VoiceprintPublicStatus }>(
    `/api/voice/speakers/${encodeURIComponent(id)}`,
    {
      method: "POST",
      role: uiRole,
      body: patch,
    },
  );
  return res.data;
}

export async function deleteVoiceSpeaker(
  id: string,
  uiRole: UiRole = "debug",
): Promise<VoiceprintPublicStatus> {
  const res = await apiRequest<{ data: VoiceprintPublicStatus }>(
    `/api/voice/speakers/${encodeURIComponent(id)}`,
    {
      method: "DELETE",
      role: uiRole,
    },
  );
  return res.data;
}

export async function enrollVoiceSpeakerSample(
  pcm16k: ArrayBuffer,
  opts: { id?: string; name: string; role?: string; replace?: boolean },
  uiRole: UiRole = "debug",
): Promise<EnrollVoiceprintResult> {
  if (demoModeActive) {
    return demoEngine.handleApi<EnrollVoiceprintResult>("/api/voice/speakers/enroll", {
      method: "POST",
      role: uiRole,
      body: opts,
    });
  }
  const base = getDaemonBaseUrl();
  const params = new URLSearchParams();
  if (opts.id) params.set("id", opts.id);
  if (opts.name) params.set("name", opts.name);
  if (opts.role) params.set("role", opts.role);
  if (opts.replace) params.set("replace", "true");
  const res = await fetch(`${base}/api/voice/speakers/enroll?${params.toString()}`, {
    method: "POST",
    headers: {
      "content-type": "audio/pcm",
      "x-beni-role": uiRole,
    },
    body: pcm16k,
  });
  const json = (await res.json()) as { ok?: boolean; error?: string } & Partial<EnrollVoiceprintResult>;
  if (!res.ok || json.ok === false || !json.data || !json.member) {
    throw new DaemonRequestError(json.error ?? `HTTP ${res.status}`);
  }
  return {
    member: json.member,
    sample_count: json.sample_count ?? json.member.sample_count,
    quality_score: json.quality_score ?? 80,
    voiced_ms: json.voiced_ms ?? 1500,
    duration_ms: json.duration_ms ?? 2500,
    estimated_f0_hz: json.estimated_f0_hz ?? json.member.median_f0_hz,
    peak_rms: json.peak_rms ?? 0.1,
    recommended_more_samples: json.recommended_more_samples ?? 0,
    data: json.data,
  };
}

export async function verifyVoiceSpeakerSample(
  pcm16k: ArrayBuffer,
  uiRole: UiRole = "debug",
): Promise<{ data: SpeakerMatchInfo; status: VoiceprintPublicStatus }> {
  if (demoModeActive) {
    return demoEngine.handleApi<{ data: SpeakerMatchInfo; status: VoiceprintPublicStatus }>(
      "/api/voice/speakers/verify",
      { method: "POST", role: uiRole },
    );
  }
  const base = getDaemonBaseUrl();
  const res = await fetch(`${base}/api/voice/speakers/verify`, {
    method: "POST",
    headers: {
      "content-type": "audio/pcm",
      "x-beni-role": uiRole,
    },
    body: pcm16k,
  });
  const json = (await res.json()) as {
    ok?: boolean;
    error?: string;
    data?: SpeakerMatchInfo;
    status?: VoiceprintPublicStatus;
  };
  if (!res.ok || json.ok === false || !json.data || !json.status) {
    throw new DaemonRequestError(json.error ?? `HTTP ${res.status}`);
  }
  return { data: json.data, status: json.status };
}

export async function getVoiceGatekeeperStatus(): Promise<GatekeeperStatusSnapshot> {
  const res = await apiRequest<{ data: GatekeeperStatusSnapshot }>("/api/voice/gatekeeper");
  return res.data;
}

export async function updateVoiceGatekeeperConfig(
  patch: {
    gatekeeper_enabled?: boolean;
    gatekeeper_backend?: GatekeeperBackend;
    gatekeeper_model?: string;
    gatekeeper_timeout_ms?: number;
    gatekeeper_window_secs?: number;
    gemini_api_key?: string;
    mailbox_ttl_secs?: number;
    mailbox_idle_coalesce_ms?: number;
  },
  role: UiRole = "debug",
): Promise<GatekeeperStatusSnapshot> {
  const res = await apiRequest<{ data: GatekeeperStatusSnapshot }>("/api/voice/gatekeeper/config", {
    method: "POST",
    role,
    body: patch,
  });
  return res.data;
}

export async function clearVoiceGatekeeperLog(role: UiRole = "debug"): Promise<GatekeeperStatusSnapshot> {
  const res = await apiRequest<{ data: GatekeeperStatusSnapshot }>("/api/voice/gatekeeper/clear", {
    method: "POST",
    role,
    body: {},
  });
  return res.data;
}

export interface FmragConfig {
  agx_url: string;
  profile: string;
  vlm_lifecycle: "online" | "deferred" | string;
  stream_hz: number;
  include_stereo: boolean;
  sync_optimized_pose: boolean;
}

export interface FmragStreamStats {
  streaming: boolean;
  frames_sent: number;
  frames_failed: number;
  frames_skipped_stale: number;
  poses_synced_back: number;
  last_rtt_ms?: number | null;
  last_sent_ms?: number | null;
  last_error?: string | null;
}

export interface FmragRemoteHealth {
  ok?: boolean;
  host?: string;
  device?: string;
  memory?: { total_gb: number; available_gb: number; used_gb: number };
  disk_data_avail_gb?: number;
  vlm?: { running: boolean; provider?: string; model?: string; endpoint?: string };
  clip_service?: { running: boolean; port?: number; model?: string; frontend?: string };
  mapping_stack?: {
    running: boolean;
    mode?: string;
    profile?: string;
    output_dir?: string;
    frames_ingested?: number;
    last_frame_ms?: number | null;
    ros_connected?: boolean;
  };
  rag_db?: {
    path?: string | null;
    exists?: boolean;
    counts?: { floors: number; rooms: number; entities: number; events: number };
  };
}

export interface FmragStatusSnapshot {
  config: FmragConfig;
  reachable: boolean;
  probe_rtt_ms?: number | null;
  probe_error?: string | null;
  remote_health?: FmragRemoteHealth | null;
  stream: FmragStreamStats;
}

export interface FmragSceneGraphPayload {
  ok?: boolean;
  db_path?: string | null;
  revision?: number | null;
  counts?: { floors: number; rooms: number; entities: number; events: number };
  floors?: Array<{
    floor_uid: string;
    floor_index?: number;
    display_floor?: number;
    z_min?: number;
    z_max?: number;
  }>;
  rooms?: Array<{
    room_uid: string;
    floor_uid?: string;
    room_type?: string;
    functions?: string[];
    description?: string;
    entity_count?: number;
    centroid?: [number, number, number];
  }>;
  entities?: Array<{
    entity_uid: string;
    label: string;
    room_uid?: string | null;
    floor_uid?: string | null;
    centroid?: [number, number, number];
    visual_caption?: string | null;
    temporal_state?: string | null;
  }>;
}

export interface FmragQueryResponse {
  ok?: boolean;
  question?: string;
  answer?: string;
  latency_ms?: number;
  db_path?: string;
  grounded_targets?: Array<{
    uid?: string;
    label?: string;
    floor?: string | number | null;
    room?: string | null;
    centroid?: [number, number, number] | null;
    visual_caption?: string | null;
    score?: number | null;
  }>;
  evidence_count?: number;
  error?: string;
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
    throw new DaemonRequestError(json.error ?? `HTTP ${res.status}`);
  }
  return json;
}
