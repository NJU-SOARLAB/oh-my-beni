import { t, fmt, getLanguage, setLanguage } from "./i18n";
import type {
  DashboardSnapshot,
  DshConsoleItem,
  LocalizationModuleInfo,
  OdomConfig,
  RegistryData,
  UiRole,
} from "./api";

const TRACKING_TOPIC = "device/data/tracking/target_data";
const SIM_FRAME_W = 1280;
const SIM_FRAME_H = 720;
/** Horizontal field of view of the synthetic first-person camera (radians). */
const SIM_FOV = 1.25;
/** The simulated armchair sits on the world +X axis, so it is centred in frame at yaw = 0. */
const SIM_CHAIR = { x: 1.9, y: 0 };

const DEMO_SESSION_PREFIX = "demo-session";
const DEMO_MODEL = { provider: "demo", id: "deepseek-v4.1-flash" };

function toBase64(text: string): string {
  // The synthetic frame is pure ASCII, so `btoa` is safe here
  return window.btoa(text);
}

const DEMO_MODULES: LocalizationModuleInfo[] = [
  {
    id: "wheel_eskf",
    display_name: "15-State Error-State Kalman Filter (ESKF)",
    kind: "relative",
    description:
      "15-DOF ESKF [dp, dv, dtheta, db_g, db_a] with IMU strapdown prediction, 3D URDF wheel-contact updates, Mahalanobis slip gating, and VIO fusion.",
    supports_external_fusion: true,
    uses_covariance_filter: true,
  },
  {
    id: "wheel_kinematic",
    display_name: "Wheel-Legged Kinematic + SO(3) Complementary",
    kind: "relative",
    description: "Lightweight 3D URDF wheel-legged kinematics + SO(3) complementary baseline.",
    supports_external_fusion: false,
    uses_covariance_filter: false,
  },
  {
    id: "external",
    display_name: "External VIO / SLAM Sidecar",
    kind: "relative",
    description: "Receives poses pushed from an external VIO / SLAM / MoCap process.",
    supports_external_fusion: true,
    uses_covariance_filter: false,
  },
  {
    id: "none",
    display_name: "Disabled (None)",
    kind: "none",
    description: "No localization module loaded; BodyManifest reports localization=none.",
    supports_external_fusion: false,
    uses_covariance_filter: false,
  },
];

function ledPixelsForPreset(preset: string, phase: number): number[] {
  const out: number[] = [];
  for (let i = 0; i < 14; i++) {
    const a = phase + (i / 14) * Math.PI * 2;
    let r = 0;
    let g = 0;
    let b = 0;
    let w = 0;
    if (preset === "estop_red") {
      const on = Math.sin(phase * 3) > 0;
      r = on ? 255 : 30;
    } else if (preset === "happy_rainbow") {
      r = Math.round(127 + 127 * Math.sin(a));
      g = Math.round(127 + 127 * Math.sin(a + 2.1));
      b = Math.round(127 + 127 * Math.sin(a + 4.2));
    } else if (preset === "listening" || preset === "speaking") {
      const v = 0.55 + 0.45 * Math.sin(a * 1.5);
      g = Math.round(200 * v);
      b = Math.round(255 * v);
      w = Math.round(60 * v);
    } else if (preset === "thinking") {
      const v = 0.4 + 0.6 * Math.max(0, Math.sin(a));
      r = Math.round(180 * v);
      b = Math.round(255 * v);
    } else {
      // idle_breath
      const v = 0.35 + 0.35 * Math.sin(phase);
      g = Math.round(160 * v);
      b = Math.round(255 * v);
      w = Math.round(45 * v);
    }
    out.push(((r & 0xff) << 24) | ((g & 0xff) << 16) | ((b & 0xff) << 8) | (w & 0xff));
  }
  return out;
}

class BrowserDemoEngine {
  private listeners = new Set<(snap: DashboardSnapshot) => void>();
  private timer: number | null = null;
  private phase = 0;
  private wheelAngleL = 0;
  private wheelAngleR = 0;
  private intentForward = 0;
  private intentTurn = 0;
  private intentGimbal = 0;
  private intentUntilMs = 0;
  private intentBoost = false;
  private jumpStartMs = 0;
  private heightAnim = 15;
  private missionId = 1;
  private subMode = 0;
  private manualAutoCruise = true;
  private registryCache: RegistryData | null = null;
  private previewMask = 0;
  private trackingId: number | null = null;

  // Scripted in-browser stand-in for the DSH console bridge (clearly labelled as simulation in every reply)
  private consoleItems: DshConsoleItem[] = [];
  private consoleSeq = 0;
  private consoleSession = 1;
  private consoleRunning = false;
  private consoleEffort = "low";
  private consoleTimers: number[] = [];
  private consoleWaiters = new Set<() => void>();
  private demoVoiceprintState: {
    engine: string;
    mode: "off" | "tag_only" | "whitelist";
    threshold: number;
    fast_stop_exempt: boolean;
    secret_path: string;
    members: Array<{
      id: string;
      name: string;
      role: string;
      sample_count: number;
      median_f0_hz: number;
      self_baseline: number;
      avg_quality: number;
      created_at_ms: number;
      updated_at_ms: number;
    }>;
    last_match: Record<string, unknown> | null;
  } = {
    engine: "pure-rust-acoustic-v3",
    mode: "off",
    threshold: 0.76,
    fast_stop_exempt: true,
    secret_path: "secrets/voiceprints.json",
    members: [
      {
        id: "spk-demo-dad",
        name: t("爸爸", "Dad"),
        role: "家长",
        sample_count: 3,
        median_f0_hz: 118.4,
        self_baseline: 0.79,
        avg_quality: 91,
        created_at_ms: Date.now() - 86_400_000,
        updated_at_ms: Date.now() - 3_600_000,
      },
      {
        id: "spk-demo-mom",
        name: t("妈妈", "Mom"),
        role: "家长",
        sample_count: 3,
        median_f0_hz: 224.8,
        self_baseline: 0.81,
        avg_quality: 93,
        created_at_ms: Date.now() - 86_400_000,
        updated_at_ms: Date.now() - 1_800_000,
      },
    ],
    last_match: null,
  };
  private demoGatekeeperDecisions: Array<Record<string, unknown>> = [
    {
      id: "gk-demo-1",
      ts_ms: Date.now() - 8_000,
      speaker: t("爸爸", "Dad"),
      speaker_role: "家长",
      utterance: t("今晚吃红烧肉还是番茄炒蛋？", "Should we have braised pork or scrambled eggs with tomatoes for dinner?"),
      action: "IGNORE",
      tone: t("平静", "Calm"),
      confidence: 0.98,
      reason: t("家人日常商量晚饭", "Family discussing dinner"),
      backend: "deepseek",
      model: "deepseek-chat",
      latency_ms: 612,
      fast_track: false,
      fallback: false,
    },
    {
      id: "gk-demo-2",
      ts_ms: Date.now() - 22_000,
      speaker: t("宝宝", "Kiddo"),
      speaker_role: "孩子",
      utterance: t("讲得真好！", "What a great story!"),
      action: "BACKCHANNEL",
      tone: t("开心", "Happy"),
      confidence: 0.96,
      reason: t("播报中附和继续", "Listener encouraged the story to continue"),
      backend: "fast_track",
      model: "deterministic",
      latency_ms: 0,
      fast_track: true,
      fallback: false,
    },
    {
      id: "gk-demo-3",
      ts_ms: Date.now() - 35_000,
      speaker: t("宝宝", "Kiddo"),
      speaker_role: "孩子",
      utterance: t("我想听小恐龙的故事", "I want to hear a dinosaur story"),
      action: "DISPATCH",
      tone: t("好奇", "Curious"),
      confidence: 0.95,
      reason: t("顺承班尼刚才提问", "Responded to Beni's previous question"),
      backend: "deepseek",
      model: "deepseek-chat",
      latency_ms: 584,
      fast_track: false,
      fallback: false,
    },
  ];
  private demoStreamingState: {
    config: Record<string, unknown>;
    phase: string;
    task_id: string | null;
    task_epoch: number;
    goal: string | null;
    mode: string | null;
    inflight: number;
    lease_active: boolean;
    last_command: string | null;
    last_result: string | null;
    last_error: string | null;
    pending_question: string | null;
    yield_source: string | null;
    speech: {
      phase: string;
      current_text: string | null;
      queued_text: string | null;
      last_text: string | null;
      elapsed_ms: number | null;
      since_last_ms: number | null;
      cooldown_remaining_ms: number;
      dropped_ambient: number;
      dropped_stale: number;
      preempted: number;
    };
    gate: {
      enabled: boolean;
      paused: boolean;
      sensitivity: string;
      heartbeat_ms: number;
      skipped_unchanged: number;
      last_reason: string | null;
      visual_score: number | null;
      last_upload_ago_ms: number | null;
    };
    server_now_ms: number;
    lease: null;
    stats: Record<string, unknown>;
    messages: Array<{ ts_ms: number; from: string; to: string; kind: string; text: string }>;
    ticks: Array<Record<string, unknown>>;
    latency_history: Array<{ ts_ms: number; req_id: number; ttft_ms: number; tick_ms: number }>;
    context: {
      system_prompt: string;
      next_user_prompt: string;
      goal: string | null;
      pending_user: Array<Record<string, unknown>>;
      dialog: Array<Record<string, unknown>>;
      memory: Array<Record<string, unknown>>;
      recent_actions: string[];
      estimated_chars: number;
      estimated_tokens: number;
    };
  } = {
    config: {
      enabled: false,
      provider: "deepseek-official",
      model: "deepseek-flash",
      reasoning_effort: "none",
      pipeline_depth: 2,
      target_tick_ms: 440,
      lease_ttl_ms: 1200,
      ramp_down_ms: 250,
      speed_scale: 0.65,
      dual_frame: false,
      max_frame_age_ms: 1500,
      continuous_watch: true,
      watch_tick_ms: 2500,
      control_mode: "global",
      change_gate_enabled: true,
      change_gate_sensitivity: "medium",
      change_gate_heartbeat_ms: 20000,
    },
    phase: "idle",
    task_id: null,
    task_epoch: 0,
    goal: null,
    mode: null,
    inflight: 0,
    lease_active: false,
    last_command: null,
    last_result: null,
    last_error: null,
    pending_question: null,
    yield_source: null,
    speech: {
      phase: "idle",
      current_text: null,
      queued_text: null,
      last_text: null,
      elapsed_ms: null,
      since_last_ms: null,
      cooldown_remaining_ms: 0,
      dropped_ambient: 0,
      dropped_stale: 0,
      preempted: 0,
    },
    gate: {
      enabled: true,
      paused: false,
      sensitivity: "medium",
      heartbeat_ms: 20000,
      skipped_unchanged: 0,
      last_reason: null,
      visual_score: null,
      last_upload_ago_ms: null,
    },
    server_now_ms: Date.now(),
    lease: null,
    stats: {
      ticks_dispatched: 0,
      ticks_completed: 0,
      commands_executed: 0,
      dropped_stale_req: 0,
      dropped_stale_epoch: 0,
      dropped_invalid: 0,
      deduped_commands: 0,
      provider_errors: 0,
      stuck_escalations: 0,
      frames_skipped_unchanged: 0,
      live_hz: 0,
      last: { observe_ms: 0, transport_ms: 0, ttft_ms: 0, line_ms: 0, dispatch_ms: 0, tick_ms: 0 },
      p50_ttft_ms: 0,
      p95_ttft_ms: 0,
      p50_tick_ms: 0,
      p95_tick_ms: 0,
    },
    messages: [],
    ticks: [],
    latency_history: [],
    context: {
      system_prompt: "",
      next_user_prompt: "",
      goal: null,
      pending_user: [],
      dialog: [],
      memory: [],
      recent_actions: [],
      estimated_chars: 0,
      estimated_tokens: 0,
    },
  };
  private demoOmniState: Record<string, unknown> = {
    configured: false,
    provider: "ohmybeni-omni",
    model: "qwen-audio-3.1-realtime-flash",
    voice_architecture: "asr_worker_tts",
    tts_provider: "deepseek",
    asr_provider: "deepseek",
    asr_configured: true,
    asr_bailian_mode: "realtime_stream",
    asr_openrouter_base_url: "https://openrouter.ai/api/v1/chat/completions",
    asr_openrouter_model: "google/gemini-3.8-flash",
    asr_custom_base_url: "",
    asr_custom_configured: false,
    asr_custom_key_masked: null,
    asr_custom_model: "whisper-1",
    asr_custom_language: getLanguage(),
    deepseek_tts_voice: "stella",
    deepseek_key_configured: true,
    deepseek_key_masked: "sk-demo****0001",
    deepseek_key_source: "dsh_credentials",
    system_tts_voice: "",
    openrouter_base_url: "https://openrouter.ai/api/v1/chat/completions",
    openrouter_configured: false,
    openrouter_key_masked: null,
    openrouter_key_source: null,
    openrouter_model: "openai/gpt-audio-mini",
    openrouter_voice: "alloy",
    openrouter_format: "pcm",
    custom_tts_base_url: "",
    custom_tts_configured: false,
    custom_tts_key_masked: null,
    custom_tts_model: "tts-1",
    custom_tts_voice: "alloy",
    custom_tts_format: "wav",
    tts_model: "qwen-audio-3.1-tts-flash",
    tts_voice: "longanwen_v3.1",
    worker_provider: "deepseek-official",
    worker_model: "deepseek-flash",
    worker_reasoning_effort: "low",
    ws_base_url: "wss://dashscope.aliyuncs.com/api-ws/v1/realtime",
    voice: "Serena",
    speak_to_beni: true,
    speaker_volume: 100,
    wake_mode: "wake_word",
    wake_words: ["Beni", "班尼", "Hey Beni", "Hi Beni"],
    awake_window_secs: 30,
    wake_reply_text: "",
    vad_threshold: 0.012,
    vad_silence_ms: 500,
    mute_while_speaking: true,
    barge_in_mode: "on",
    gatekeeper_enabled: true,
    gatekeeper_backend: "deepseek",
    gatekeeper_model: "deepseek-chat",
    gatekeeper_timeout_ms: 2500,
    gatekeeper_window_secs: 45,
    gemini_key_configured: false,
    gemini_key_masked: null,
    mailbox_ttl_secs: 35,
    mailbox_idle_coalesce_ms: 400,
    api_key_masked: null,
    secret_path: "secrets/bailian_realtime.json",
    voices: [
      { id: "Serena", name: t("苏瑶", "Su Yao"), gender: "female", category: "plain", style: t("温柔自然", "Gentle and natural") },
      { id: "Cici", name: t("绵绵", "Mianmian"), gender: "female", category: "plain", style: t("活泼可爱，软糯", "Lively, cute and soft") },
      { id: "Tina", name: t("甜甜", "Tiantian"), gender: "female", category: "plain", style: t("甜美温暖", "Sweet and warm") },
    ],
    tts_voices: [
      { id: "longanwen_v3.1", name: t("龙安温", "Long Anwen"), gender: "female", category: "plain", style: t("优雅知性（3.1 默认推荐）", "Elegant and articulate (3.1 default)") },
      { id: "longanli_v3.1", name: t("龙安莉", "Long Anli"), gender: "female", category: "plain", style: t("利落从容", "Clear and composed") },
      { id: "longanlang_v3.1", name: t("龙安朗", "Long Anlang"), gender: "male", category: "plain", style: t("清爽利落", "Crisp and clear") },
    ],
    deepseek_voices: [
      { id: "stella", name: "Stella", gender: "female", category: "plain", style: t("自然明亮、口语流畅（DeepSeek 默认推荐）", "Bright and conversational (DeepSeek default)") },
      { id: "tide", name: "Tide", gender: "male", category: "plain", style: t("低沉松弛、青年男声", "Relaxed, low-pitched young male voice") },
    ],
    openrouter_voices: [
      { id: "alloy", name: "Alloy", gender: "female", category: "plain", style: t("中性平衡（默认）", "Balanced and neutral (default)") },
      { id: "nova", name: "Nova", gender: "female", category: "plain", style: t("温暖明快女声", "Warm, bright female voice") },
      { id: "shimmer", name: "Shimmer", gender: "female", category: "plain", style: t("清透柔和女声", "Clear, soft female voice") },
      { id: "echo", name: "Echo", gender: "male", category: "plain", style: t("清晰自然男声", "Clear, natural male voice") },
      { id: "fable", name: "Fable", gender: "male", category: "plain", style: t("故事感表达", "Expressive storytelling") },
      { id: "onyx", name: "Onyx", gender: "male", category: "plain", style: t("低沉厚重男声", "Deep, resonant male voice") },
    ],
  };

  private snap: DashboardSnapshot;

  constructor() {
    const now = Date.now();
    this.snap = {
      instance_id: "beni-online-demo",
      companion_mode: true,
      unlocked_t2: true,
      unlocked_t3: false,
      body_state: {
        mode: "READY",
        link: { connected: true, staleMs: 12 },
        activeGoals: [],
        digest: {
          battery_soc: 87,
          robot_state: 2,
          velocity_cms: 0,
          obstacle_cm: 142,
          pitch_01deg: 8,
          gimbal_01deg: 0,
          mission_mode: 2,
          is_locked: 0,
          is_paused: 0,
          mic_level: 24,
          speaking: false,
          audio_call_open: true,
          led_preset: "idle_breath",
          localization: "relative",
        },
      },
      connection: {
        stage: "Connected",
        robot_addr: "browser-demo (Open-Beni 3D + 15D ESKF)",
        stages: [
          { stage: "TLS_1_3_PSK", elapsed_ms: 14, detail: "Simulated RFC 8446 PSK" },
          { stage: "ZENOH_SIGNAL", elapsed_ms: 28, detail: "Simulated loopback pump" },
          { stage: "WEBRTC_BENI", elapsed_ms: 62, detail: "Online interactive browser simulator" },
        ],
        session_id_hex: "de0015e5cf002026",
      },
      audio: {
        call_open: true,
        speaking: false,
        frames_sent: 0,
        last_rms: 0.04,
        tts_provider: "browser_speech_synthesis",
        current_text: "",
        spoken_text: "",
      },
      tx_scheduler: {
        level: "GREEN",
        estimated_queue_ms: 6,
        buffered_bytes: 512,
        session_stale_ms: 14,
        last_ping_rtt_ms: 11,
        dropped_led: 0,
        dropped_audio: 0,
        dropped_rpc: 0,
        neutral_forced_count: 0,
      },
      joystick: {
        tx_armed: true,
        islock_synced: true,
        islock: 0,
        ispause: 0,
        tx_count: 100,
        packed_hex: "0x0080808008808080",
        fields: { roll: 128, pitch: 128, yaw: 128, height: 15, islock: 0, ispause: 0 },
      },
      led: {
        preset: "idle_breath",
        pixels: ledPixelsForPreset("idle_breath", 0),
      },
      video: {
        main_frames: 0,
        stereo_frames: 0,
        last_main_ms: null,
        last_stereo_ms: null,
        last_sei: null,
        last_main_size: 0,
        last_stereo_size: 0,
      },
      odometry: {
        stamp_ns: now * 1_000_000,
        module_id: "wheel_eskf",
        localization_kind: "relative",
        x: 0,
        y: 0,
        z: 0.111,
        roll: 0,
        pitch: 0.014,
        yaw: 0,
        quat: [0, 0, 0, 1],
        vx: 0,
        vy: 0,
        vz: 0,
        wx: 0,
        wy: 0,
        wz: 0,
        distance_traveled_m: 0,
        gyro_bias: [0.001, -0.001, 0.002],
        accel_bias: [0.012, -0.005, 0.008],
        stationary: false,
        grounded: true,
        slip_detected: false,
        yaw_rate_residual_rads: 0.01,
        wheel_vel_discrepancy_ms: 0.003,
        mahalanobis_sq: 1.4,
        pose_cov_diag: [0.00018, 0.00018, 0.00002, 0.0003, 0.0003, 0.0004],
        twist_cov_diag: [0.0004, 0.0006, 0.0006, 0.0002, 0.0002, 0.0002],
        imu_samples: 0,
        joint_samples: 0,
        trail: [{ x: 0, y: 0, z: 0.111, yaw: 0 }],
      },
      odom_config: {
        wheel_radius_m: 0.038,
        track_width_m: 0.186,
        l1_thigh_m: 0.07,
        l2_shank_m: 0.075,
        joint_signs: [1, 1, 1, 1, 1, 1],
        use_firmware_roll_pitch: true,
        enable_zupt: true,
      },
      active_odom_module: DEMO_MODULES[0],
      odom_modules: DEMO_MODULES,
      hms_faults: [],
      hms_synced: true,
      topics: {
        "device/status/pmu/status": {
          key: "pmu_status",
          topic: "device/status/pmu/status",
          last_rx_ms: now,
          count: 1,
          approx_hz: 2,
          data: { soc: 87, voltage: 11840, temp: 31, charge_status: 0 },
        },
        "device/status/robot/status": {
          key: "robot_status",
          topic: "device/status/robot/status",
          last_rx_ms: now,
          count: 1,
          approx_hz: 20,
          data: {
            robot_state: 2,
            velocity: 0,
            obstacle_dis: 142,
            pitch_angle: 8,
            roll_angle: 0,
            gimbal_angle: 0,
            height: 111,
          },
        },
        "device/status/scheduler/status": {
          key: "scheduler_status",
          topic: "device/status/scheduler/status",
          last_rx_ms: now,
          count: 1,
          approx_hz: 5,
          data: { current_mode: 1, sub_mode: 0, is_locked: 0, is_paused: 0 },
        },
        "device/data/robot/sdk_sensor_batch": {
          key: "sdk_sensor_batch",
          topic: "device/data/robot/sdk_sensor_batch",
          last_rx_ms: now,
          count: 1,
          approx_hz: 50,
          data: {
            body_imu: [{ gyro: [0, 0, 0], accel: [0, 0, 9.81], euler: [0, 0.014, 0] }],
            joints: [{ position: [0.3, 0.5, 0, 0.3, 0.5, 0, 0], velocity: [0, 0, 0, 0, 0, 0, 0] }],
          },
        },
      },
      observed_count: 6,
      total_registry_topics: 89,
      undocumented_keys: {},
      transcript: [
        {
          id: "welcome-1",
          ts_ms: now,
          role: "system",
          text: t("当前运行在浏览器在线交互仿真模式（无需本地 beni-daemon），可直接体验 3D 数字孪生、15 维 ESKF 轨迹与模块热切换；如需连接真机，可在顶栏填写本地或远端 beni-daemon 地址。", "Explore the digital twin, 15-state ESKF trajectory, and module switching in browser simulation. To connect a real Beni, enter its local or remote daemon address in the top bar."),
          status: "spoken",
        },
      ],
      recent_packets: [],
      capture_active: null,
    };
  }

  start() {
    if (this.timer !== null) return;
    this.timer = window.setInterval(() => this.tick(0.05), 50);
  }

  stop() {
    if (this.timer !== null) {
      window.clearInterval(this.timer);
      this.timer = null;
    }
  }

  subscribe(fn: (snap: DashboardSnapshot) => void): () => void {
    this.listeners.add(fn);
    this.start();
    fn(this.cloneSnap());
    return () => {
      this.listeners.delete(fn);
      if (this.listeners.size === 0) this.stop();
    };
  }

  private cloneSnap(): DashboardSnapshot {
    return JSON.parse(JSON.stringify(this.snap)) as DashboardSnapshot;
  }

  private emit() {
    const copy = this.cloneSnap();
    for (const fn of this.listeners) fn(copy);
  }

  private tick(dt: number) {
    const now = Date.now();
    this.phase += dt * 1.4;
    const isPaused = this.snap.body_state.mode === "PAUSED";
    const isLocked = this.snap.joystick.islock === 1;

    let fwd = 0;
    let turn = 0;
    let gimbal = 0;
    if (!isPaused && !isLocked) {
      if (now < this.intentUntilMs) {
        // Safety lock only gates boost: normal driving stays <= 1 m/s either way
        fwd = this.intentForward * (this.intentBoost && !this.snap.companion_mode ? 1.8 : 0.8);
        turn = this.intentTurn * 1.1;
        gimbal = this.intentGimbal * 0.6;
      } else if (this.manualAutoCruise) {
        // Gentle figure-8 showcase path in online preview
        fwd = 0.22;
        turn = 0.42 * Math.sin(this.phase * 0.35);
        gimbal = 0.35 * Math.sin(this.phase * 0.6);
      }
    }

    const r = this.snap.odom_config?.wheel_radius_m ?? 0.038;
    const w = this.snap.odom_config?.track_width_m ?? 0.186;
    const signs = this.snap.odom_config?.joint_signs ?? [1, 1, 1, 1, 1, 1];
    const dqL = (-(fwd - (turn * w) / 2) / r) * signs[2];
    const dqR = (-(fwd + (turn * w) / 2) / r) * signs[5];
    this.wheelAngleL += dqL * dt;
    this.wheelAngleR += dqR * dt;

    const pitch = isLocked ? 0.02 : 0.015 + fwd * 0.12 + 0.008 * Math.sin(this.phase * 2.1);
    const roll = isLocked ? 0 : -turn * 0.03 + 0.005 * Math.cos(this.phase * 1.7);
    // Ease the body toward the persisted target height (3 = low crouch, 15 = full stance)
    const targetHeight = Number(this.snap.joystick.fields.height ?? 15);
    this.heightAnim += (targetHeight - this.heightAnim) * Math.min(1, dt * 7);
    const stance = Math.max(0, Math.min(1, (this.heightAnim - 3) / 12));
    const jumpT = (now - this.jumpStartMs) / 420;
    const hop = !isLocked && jumpT >= 0 && jumpT <= 1 ? 0.06 * 4 * jumpT * (1 - jumpT) : 0;
    const q1 = isLocked ? 0.85 : 0.62 - 0.32 * stance + 0.03 * Math.sin(this.phase * 0.9);
    const q2 = isLocked ? 1.05 : 0.86 - 0.36 * stance + 0.05 * Math.sin(this.phase * 0.9);
    const zBase = isLocked ? 0.072 : 0.086 + 0.025 * stance + 0.004 * Math.sin(this.phase * 0.9) + hop;

    const odom = this.snap.odometry!;
    const mod = this.snap.active_odom_module?.id ?? "wheel_eskf";
    odom.stamp_ns = now * 1_000_000;
    odom.imu_samples += 5;
    odom.joint_samples += 2;
    if (mod !== "none" && mod !== "external") {
      const signFlip = signs[2] < 0 ? -1 : 1;
      const vxEst = fwd * signFlip;
      odom.yaw = Math.atan2(Math.sin(odom.yaw + turn * dt), Math.cos(odom.yaw + turn * dt));
      odom.x += vxEst * Math.cos(odom.yaw) * dt;
      odom.y += vxEst * Math.sin(odom.yaw) * dt;
      odom.z = zBase;
      odom.roll = roll;
      odom.pitch = pitch;
      odom.vx = vxEst;
      odom.wz = turn;
      odom.distance_traveled_m += Math.abs(vxEst) * dt;
      odom.stationary = Math.abs(vxEst) < 0.01 && Math.abs(turn) < 0.02;
      odom.grounded = true;
      odom.slip_detected = false;
      odom.mahalanobis_sq = mod === "wheel_eskf" ? 0.8 + 0.9 * Math.abs(Math.sin(this.phase)) : 0;
      const stdX = mod === "wheel_eskf" ? 0.01 + 0.0025 * Math.sqrt(odom.distance_traveled_m) : 0.03;
      odom.pose_cov_diag = [stdX * stdX, stdX * stdX, 0.000016, 0.0003, 0.0003, 0.0004];

      const last = odom.trail[odom.trail.length - 1];
      if (!last || Math.hypot(odom.x - last.x, odom.y - last.y) >= 0.025) {
        odom.trail.push({ x: odom.x, y: odom.y, z: odom.z, yaw: odom.yaw });
        if (odom.trail.length > 350) odom.trail.shift();
      }
    }

    this.snap.led.pixels = ledPixelsForPreset(this.snap.led.preset, this.phase);
    this.snap.joystick.tx_count += 2;
    this.snap.topics["device/status/robot/status"].data = {
      robot_state: isPaused ? 4 : isLocked ? 1 : 2,
      velocity: Math.round(fwd * 100),
      obstacle_dis: 138 + Math.round(8 * Math.sin(this.phase * 0.5)),
      pitch_angle: Math.round(((pitch * 180) / Math.PI) * 10),
      roll_angle: Math.round(((roll * 180) / Math.PI) * 10),
      gimbal_angle: Math.round(((gimbal * 180) / Math.PI) * 10),
      height: Math.round(zBase * 1000),
    };
    this.snap.topics["device/status/robot/status"].last_rx_ms = now;
    this.snap.topics["device/status/robot/status"].count += 1;

    this.snap.topics["device/status/scheduler/status"].data = {
      current_mode: this.missionId,
      sub_mode: this.subMode,
      is_locked: isLocked ? 1 : 0,
      is_paused: isPaused ? 1 : 0,
    };
    this.snap.topics["device/data/robot/sdk_sensor_batch"].data = {
      body_imu: [{ gyro: [0, 0, turn], accel: [0, 0, 9.81], euler: [roll, pitch, odom.yaw] }],
      joints: [
        {
          position: [q1, q2, this.wheelAngleL, q1, q2, this.wheelAngleR, gimbal],
          velocity: [0, 0, dqL, 0, 0, dqR, 0],
        },
      ],
    };
    this.snap.topics["device/data/robot/sdk_sensor_batch"].last_rx_ms = now;
    this.snap.topics["device/data/robot/sdk_sensor_batch"].count += 2;

    // Simulated camera: frame counters advance at 20 fps while a preview is requested
    if (this.previewMask & 1) {
      this.snap.video.main_frames += 1;
      this.snap.video.last_main_ms = now;
    }
    if (this.previewMask & 2) {
      this.snap.video.stereo_frames += 1;
      this.snap.video.last_stereo_ms = now;
    }
    const chair = this.chairInView();
    const targets = chair
      ? [
          {
            id: 1,
            center_pos_x: chair.cx,
            center_pos_y: chair.cy,
            width: Math.round(chair.w),
            height: Math.round(chair.h),
            target_state: this.trackingId === 1 ? 1 : 0,
          },
        ]
      : [];
    const prevTracking = this.snap.topics[TRACKING_TOPIC];
    this.snap.topics[TRACKING_TOPIC] = {
      key: "tracking_target_data",
      topic: TRACKING_TOPIC,
      last_rx_ms: now,
      count: (prevTracking?.count ?? 0) + 1,
      approx_hz: 10,
      data: { target_count: targets.length, targets },
    };

    this.emit();
  }

  /** Projects the simulated armchair into the synthetic camera frame (normalized centre + pixel box). */
  private chairInView(): { cx: number; cy: number; w: number; h: number; dist: number } | null {
    const o = this.snap.odometry;
    if (!o) return null;
    const dx = SIM_CHAIR.x - o.x;
    const dy = SIM_CHAIR.y - o.y;
    const dist = Math.hypot(dx, dy);
    const bearing = Math.atan2(dy, dx) - o.yaw;
    const rel = Math.atan2(Math.sin(bearing), Math.cos(bearing));
    if (dist < 0.45 || dist > 6 || Math.abs(rel) > SIM_FOV * 0.42) return null;
    const scale = Math.max(0.35, Math.min(2.2, 1.9 / dist));
    return {
      cx: 0.5 - rel / SIM_FOV,
      cy: Math.min(0.78, 0.5 + 0.1 * scale),
      w: 250 * scale,
      h: 300 * scale,
      dist,
    };
  }

  /** Synthetic first-person frame (ASCII SVG): warm room, perspective floor, and the armchair target. */
  private renderSimFrame(camera: string): string {
    const o = this.snap.odometry;
    const yaw = o?.yaw ?? 0;
    const rollDeg = ((o?.roll ?? 0) * 180) / Math.PI;
    const horizon = SIM_FRAME_H * 0.46 - (o?.pitch ?? 0) * 420;
    const vx = SIM_FRAME_W / 2;
    const floor: string[] = [];
    // Floor boards converge on the vanishing point and slide sideways with heading
    const slide = ((((yaw / SIM_FOV) * SIM_FRAME_W) % 160) + 160) % 160;
    for (let i = -8; i <= 16; i++) {
      const xb = i * 160 + slide * 3 - 640;
      floor.push(`<line x1="${vx.toFixed(0)}" y1="${horizon.toFixed(0)}" x2="${xb.toFixed(0)}" y2="${SIM_FRAME_H}"/>`);
    }
    const travel = (((o?.distance_traveled_m ?? 0) * 1.4) % 1 + 1) % 1;
    for (let k = 0; k < 7; k++) {
      const t = (k + travel) / 7;
      const y = horizon + (SIM_FRAME_H - horizon) * t * t;
      floor.push(`<line x1="0" y1="${y.toFixed(0)}" x2="${SIM_FRAME_W}" y2="${y.toFixed(0)}"/>`);
    }
    const chair = this.chairInView();
    let chairSvg = "";
    if (chair) {
      const w = chair.w;
      const h = chair.h;
      const x = chair.cx * SIM_FRAME_W - w / 2;
      const y = chair.cy * SIM_FRAME_H - h / 2;
      const n = (v: number) => v.toFixed(0);
      chairSvg =
        `<ellipse cx="${n(x + w / 2)}" cy="${n(y + h * 0.98)}" rx="${n(w * 0.62)}" ry="${n(h * 0.07)}" fill="#3b2a1e" opacity="0.28"/>` +
        `<rect x="${n(x + w * 0.1)}" y="${n(y + h * 0.72)}" width="${n(w * 0.07)}" height="${n(h * 0.26)}" rx="4" fill="#8a5a36"/>` +
        `<rect x="${n(x + w * 0.83)}" y="${n(y + h * 0.72)}" width="${n(w * 0.07)}" height="${n(h * 0.26)}" rx="4" fill="#8a5a36"/>` +
        `<rect x="${n(x + w * 0.12)}" y="${n(y)}" width="${n(w * 0.76)}" height="${n(h * 0.58)}" rx="${n(w * 0.1)}" fill="#d9cbb6"/>` +
        `<rect x="${n(x + w * 0.04)}" y="${n(y + h * 0.5)}" width="${n(w * 0.92)}" height="${n(h * 0.27)}" rx="${n(w * 0.08)}" fill="#e6dac8"/>` +
        `<rect x="${n(x)}" y="${n(y + h * 0.36)}" width="${n(w * 0.12)}" height="${n(h * 0.42)}" rx="${n(w * 0.05)}" fill="#a06a40"/>` +
        `<rect x="${n(x + w * 0.88)}" y="${n(y + h * 0.36)}" width="${n(w * 0.12)}" height="${n(h * 0.42)}" rx="${n(w * 0.05)}" fill="#a06a40"/>` +
        `<rect x="${n(x + w * 0.2)}" y="${n(y + h * 0.3)}" width="${n(w * 0.26)}" height="${n(h * 0.34)}" rx="6" fill="#c9735a" opacity="0.85"/>`;
    }
    // Window wall slides with heading so turning feels spatial
    const winX = ((((-yaw / SIM_FOV) * SIM_FRAME_W + 760) % 2400) + 2400) % 2400 - 600;
    const n0 = (v: number) => v.toFixed(0);
    return (
      `<svg xmlns="http://www.w3.org/2000/svg" width="${SIM_FRAME_W}" height="${SIM_FRAME_H}" viewBox="0 0 ${SIM_FRAME_W} ${SIM_FRAME_H}">` +
      `<defs>` +
      `<linearGradient id="wall" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#e9dfd0"/><stop offset="1" stop-color="#d8c9b4"/></linearGradient>` +
      `<linearGradient id="floor" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#b08a66"/><stop offset="1" stop-color="#7c5a3f"/></linearGradient>` +
      `<linearGradient id="sun" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#fff6e2"/><stop offset="1" stop-color="#f3dcb8"/></linearGradient>` +
      `</defs>` +
      `<g transform="rotate(${(-rollDeg).toFixed(2)} ${vx} ${n0(horizon)})">` +
      `<rect x="-400" y="-400" width="${SIM_FRAME_W + 800}" height="${n0(horizon + 400)}" fill="url(#wall)"/>` +
      `<rect x="${n0(winX)}" y="${n0(horizon - 300)}" width="420" height="250" rx="6" fill="url(#sun)" stroke="#8d7358" stroke-width="6"/>` +
      `<line x1="${n0(winX + 210)}" y1="${n0(horizon - 300)}" x2="${n0(winX + 210)}" y2="${n0(horizon - 50)}" stroke="#8d7358" stroke-width="5"/>` +
      `<rect x="-400" y="${n0(horizon)}" width="${SIM_FRAME_W + 800}" height="${SIM_FRAME_H + 400}" fill="url(#floor)"/>` +
      `<rect x="-400" y="${n0(horizon - 9)}" width="${SIM_FRAME_W + 800}" height="12" fill="#c7b499"/>` +
      `<g stroke="#5d4330" stroke-opacity="0.34" stroke-width="2">${floor.join("")}</g>` +
      `<text x="${vx}" y="${n0(horizon - 26)}" text-anchor="middle" font-family="monospace" font-size="20" letter-spacing="2" fill="#6b5a45" fill-opacity="0.55">SIM CAMERA / ${camera === "stereo" ? "STEREO" : "MAIN"}</text>` +
      chairSvg +
      `</g>` +

      `</svg>`
    );
  }

  private consoleSessionId(): string {
    return `${DEMO_SESSION_PREFIX}-${this.consoleSession}`;
  }

  private pushConsole(item: Omit<DshConsoleItem, "seq" | "time">): void {
    this.consoleItems.push({ ...item, seq: ++this.consoleSeq, time: Date.now() });
    if (this.consoleItems.length > 200) this.consoleItems.shift();
    this.flushConsoleWaiters();
  }

  private flushConsoleWaiters(): void {
    const waiters = [...this.consoleWaiters];
    this.consoleWaiters.clear();
    for (const wake of waiters) wake();
  }

  private clearConsoleScript(): void {
    for (const t of this.consoleTimers) window.clearTimeout(t);
    this.consoleTimers = [];
    this.consoleRunning = false;
  }

  /** Runs `steps` one after another with their own delays, then marks the scripted turn finished. */
  private runConsoleScript(steps: Array<{ after: number; run: () => void }>): void {
    this.consoleRunning = true;
    let at = 0;
    steps.forEach((step, idx) => {
      at += step.after;
      this.consoleTimers.push(
        window.setTimeout(() => {
          if (idx === steps.length - 1) this.consoleRunning = false;
          step.run();
          this.flushConsoleWaiters();
        }, at),
      );
    });
  }

  private scriptConsoleReply(text: string): void {
    const callId = `demo-call-${this.consoleSeq + 1}`;
    const say = (t: string) => () => this.pushConsole({ kind: "assistant", text: t });

    if (/看|前面|前方|什么|椅子|look|see/i.test(text)) {
      // Whatever the frame shows at capture time is what the follow-up sentence describes
      let seen: ReturnType<BrowserDemoEngine["chairInView"]> = null;
      this.runConsoleScript([
        {
          after: 450,
          run: () =>
            this.pushConsole({
              kind: "assistant",
              text: t("（在线仿真）好的，我用主摄看一眼前方。", "(Simulation) I'll look ahead with the main camera."),
              calls: [{ id: callId, name: "beni_look", args: JSON.stringify({ camera: "main" }) }],
            }),
        },
        {
          after: 700,
          run: () => {
            seen = this.chairInView();
            this.pushConsole({
              kind: "tool",
              callId,
              toolName: "beni_look",
              text: JSON.stringify(
                { ok: true, camera: "main", width: SIM_FRAME_W, height: SIM_FRAME_H, simulated: true },
                null,
                2,
              ),
              images: [
                {
                  id: callId,
                  url: `data:image/svg+xml;base64,${toBase64(this.renderSimFrame("main"))}`,
                  mediaType: "image/svg+xml",
                  name: "beni_look · main (sim)",
                },
              ],
            });
          },
        },
        {
          after: 600,
          run: () =>
            this.pushConsole({
              kind: "assistant",
              text: seen
                ? fmt("（在线仿真）这是我现在看到的画面：前方约 {0} 米处有一把浅米色布艺休闲椅，木质扶手，上面搭着一条橘色盖毯。", "(Simulation) About {0} m ahead I can see a beige armchair with wooden arms and an orange blanket.", seen.dist.toFixed(1))
                : t("（在线仿真）这是我现在看到的画面：视野里暂时没有明显目标，可以让我转个方向再看看。", "(Simulation) There's no clear subject in view. You can ask me to turn and look again."),
            }),
        },
      ]);
      return;
    }

    const wantsStand = /站|起来|起身|stand/i.test(text);
    const wantsSit = /趴|坐下|蹲|收纳|sit/i.test(text);
    if (wantsStand || wantsSit) {
      this.runConsoleScript([
        {
          after: 450,
          run: () =>
            this.pushConsole({
              kind: "assistant",
              text: wantsStand ? t("（在线仿真）没问题，我现在切换到站立姿态。", "(Simulation) I'll stand up now.") : t("（在线仿真）好的，我趴下休息一会儿。", "(Simulation) I'll lie down and rest."),
              calls: [
                {
                  id: callId,
                  name: "beni_stand_sit",
                  args: JSON.stringify({ action: wantsStand ? "stand" : "sit" }),
                },
              ],
            }),
        },
        {
          after: 600,
          run: () => {
            this.snap.joystick.islock = wantsStand ? 0 : 1;
            this.snap.joystick.fields.islock = wantsStand ? 0 : 1;
            if (wantsStand) this.snap.joystick.fields.height = 15;
            this.pushConsole({
              kind: "tool",
              callId,
              toolName: "beni_stand_sit",
              text: JSON.stringify({ ok: true, posture: wantsStand ? "stand" : "stowed", simulated: true }, null, 2),
            });
          },
        },
        {
          after: 500,
          run: say(
            wantsStand
              ? t("（在线仿真）我已经站起来了，当前为正常站立姿态，随时可以继续移动。", "(Simulation) I'm standing and ready to move.")
              : t("（在线仿真）我已经趴好了，需要时再叫我起来。", "(Simulation) I'm lying down. Let me know when you'd like me to get up."),
          ),
        },
      ]);
      return;
    }

    this.runConsoleScript([
      {
        after: 600,
        run: say(
          fmt("（在线仿真）我听到了「{0}」。当前是浏览器仿真回复——连接本机 beni-daemon --dsh 后，这里由 DeepSeek Harness 真实执行。可以试试「看看前面有什么」或「请站起来」。", "(Simulation) I heard “{0}”. Connect to local beni-daemon --dsh to use DeepSeek Harness. Try “Look ahead” or “Please stand up”.", text.slice(0, 60)),
        ),
      },
    ]);
  }

  private handleConsole<T>(
    path: string,
    options: { method?: string; body?: unknown; signal?: AbortSignal },
  ): Promise<T> {
    const [route, query = ""] = path.slice("/api/dsh/console".length).split("?");
    const body = (options.body ?? {}) as Record<string, unknown>;
    const snapshot = (after: number) => ({
      sessionId: this.consoleSessionId(),
      running: this.consoleRunning,
      items: this.consoleItems.filter((it) => it.seq > after),
      cursor: this.consoleSeq,
    });

    if (route === "/events") {
      const params = new URLSearchParams(query);
      const afterRaw = params.get("after");
      if (afterRaw === null) return Promise.resolve(snapshot(0) as T);
      const after = Number(afterRaw) || 0;
      const waitMs = Math.min(25, Math.max(0, Number(params.get("wait") ?? 0))) * 1000;
      if (this.consoleSeq > after || waitMs === 0) return Promise.resolve(snapshot(after) as T);
      // Long-poll: resolve on the next console event (or running-state change), or when the wait elapses
      return new Promise<T>((resolve, reject) => {
        let done = false;
        const finish = () => {
          if (done) return;
          done = true;
          window.clearTimeout(timer);
          this.consoleWaiters.delete(finish);
          resolve(snapshot(after) as T);
        };
        const timer = window.setTimeout(finish, waitMs);
        this.consoleWaiters.add(finish);
        options.signal?.addEventListener("abort", () => {
          if (done) return;
          done = true;
          window.clearTimeout(timer);
          this.consoleWaiters.delete(finish);
          reject(new DOMException("Aborted", "AbortError"));
        });
      });
    }
    if (route === "/options") {
      return Promise.resolve({
        sessionId: this.consoleSessionId(),
        running: this.consoleRunning,
        error: null,
        preset: "beni-companion",
        defaultPreset: "beni-companion",
        presets: [{ id: "beni-companion", name: t("Beni 语音陪伴", "Beni voice companion"), description: t("浏览器仿真", "Browser simulation"), failed: false }],
        models: [
          {
            provider: DEMO_MODEL.provider,
            providerName: t("浏览器仿真", "Browser simulation"),
            id: DEMO_MODEL.id,
            name: t("DeepSeek-V4.1-Flash（仿真）", "DeepSeek-V4.1-Flash (simulation)"),
            efforts: [
              { id: "off", name: "Off" },
              { id: "low", name: "Low" },
              { id: "high", name: "High" },
            ],
            defaultEffort: "low",
          },
        ],
        defaultModel: { provider: DEMO_MODEL.provider, model: DEMO_MODEL.id, reasoningEffort: "low" },
        model: { provider: DEMO_MODEL.provider, model: DEMO_MODEL.id, reasoningEffort: this.consoleEffort },
        modelError: null,
      } as T);
    }
    if (route === "/sessions") {
      return Promise.resolve({
        sessionId: this.consoleSessionId(),
        items: [
          {
            sessionId: this.consoleSessionId(),
            title: fmt("仿真会话 {0}", "Simulated session {0}", this.consoleSession),
            updatedAt: Date.now(),
            running: this.consoleRunning,
            preset: "beni-companion",
          },
        ],
      } as T);
    }
    if (route === "/prompt") {
      const text = String(body.text ?? "").trim();
      if (!text) return Promise.reject(new Error(t("空指令", "Empty command")));
      this.clearConsoleScript();
      this.pushConsole({ kind: "user", text });
      this.scriptConsoleReply(text);
      return Promise.resolve({ accepted: true, sessionId: this.consoleSessionId() } as T);
    }
    if (route === "/cancel") {
      const wasRunning = this.consoleRunning;
      this.clearConsoleScript();
      if (wasRunning) this.pushConsole({ kind: "assistant", text: t("（在线仿真）已停止当前生成。", "(Simulation) Generation stopped.") });
      else this.flushConsoleWaiters();
      return Promise.resolve({ ok: true } as T);
    }
    if (route === "/new") {
      this.clearConsoleScript();
      this.consoleSession += 1;
      this.consoleItems = [];
      this.flushConsoleWaiters();
      return Promise.resolve({ sessionId: this.consoleSessionId(), preset: "beni-companion" } as T);
    }
    if (route === "/model") {
      if (typeof body.reasoningEffort === "string") this.consoleEffort = body.reasoningEffort;
      return Promise.resolve({ ok: true } as T);
    }
    return Promise.resolve({ ok: true } as T);
  }

  async handleApi<T>(
    path: string,
    options: { method?: string; body?: unknown; role?: UiRole; signal?: AbortSignal } = {},
  ): Promise<T> {
    const role = options.role ?? "debug";
    const body = (options.body ?? {}) as Record<string, unknown>;

    if (path === "/api/settings/language") {
      if (options.method === "POST") {
        if (body.language !== "en" && body.language !== "zh") {
          throw new Error(t("不支持的语言", "Unsupported language"));
        }
        setLanguage(body.language);
      }
      return { ok: true, data: { language: getLanguage() } } as T;
    }
    if (path.startsWith("/api/dsh/console")) {
      return this.handleConsole<T>(path, options);
    }
    if (path.startsWith("/api/video/snapshot")) {
      const camera = new URLSearchParams(path.split("?")[1] ?? "").get("camera") ?? "main";
      return {
        ok: true,
        data: { mediaType: "image/svg+xml", dataBase64: toBase64(this.renderSimFrame(camera)), simulated: true },
      } as T;
    }
    if (path === "/api/preview") {
      this.previewMask = body.enabled ? Number(body.stream_mask ?? 1) : 0;
      this.snap.video.active_stream_mask = this.previewMask;
      return { ok: true, data: { ret_code: 0, enabled: this.previewMask ? 1 : 0, stream_mask: this.previewMask } } as T;
    }
    if (path === "/api/video/keyframe") {
      return { ok: true, requested: true, camera: String(body.camera ?? "main") } as T;
    }
    if (path === "/api/video/settings") {
      if (options.method === "POST") {
        if (body.enable_stereo !== undefined) this.snap.video.enable_stereo = Boolean(body.enable_stereo);
        if (body.stereo_on_demand !== undefined) this.snap.video.stereo_on_demand = Boolean(body.stereo_on_demand);
        if (body.video_bitrate_kbps !== undefined) this.snap.video.target_bitrate_kbps = Number(body.video_bitrate_kbps) || 0;
        if (body.video_jpeg_quality !== undefined) this.snap.video.jpeg_quality = Number(body.video_jpeg_quality) || 90;
        if (body.video_target_fps !== undefined) this.snap.video.target_fps = Number(body.video_target_fps) || 30;
        if (body.stereo_stream_enabled !== undefined) {
          this.previewMask = body.stereo_stream_enabled ? 3 : 1;
          this.snap.video.active_stream_mask = this.previewMask;
        }
        this.emit();
      }
      return {
        ok: true,
        data: {
          enable_stereo: this.snap.video.enable_stereo ?? true,
          stereo_on_demand: this.snap.video.stereo_on_demand ?? true,
          video_bitrate_kbps: this.snap.video.target_bitrate_kbps ?? 0,
          video_jpeg_quality: this.snap.video.jpeg_quality ?? 90,
          video_target_fps: this.snap.video.target_fps ?? 30,
          active_stream_mask: this.previewMask,
          stereo_negotiated: this.snap.video.enable_stereo ?? true,
          main_bitrate_kbps: this.previewMask & 1 ? (this.snap.video.target_bitrate_kbps || 3800) : 0,
          stereo_bitrate_kbps: this.previewMask & 2 ? 1200 : 0,
          main_ingress_kbps: this.previewMask & 1 ? (this.snap.video.target_bitrate_kbps || 3800) : 0,
          stereo_ingress_kbps: this.previewMask & 2 ? 1200 : 0,
          main_fps: this.previewMask & 1 ? 60 : 0,
          stereo_fps: this.previewMask & 2 ? 30 : 0,
          main_loss_pct: 0,
          main_discontinuities: 0,
          remb_kbps: this.snap.video.target_bitrate_kbps ?? 0,
          firmware_vt_bitrate_kbps: 4000,
          firmware_vt_width: 960,
          firmware_vt_height: 720,
          firmware_vt_fps: 60,
          live_remb_applied: options.method === "POST",
          reconnect_recommended: false,
        },
      } as T;
    }
    if (path === "/api/tracking") {
      this.trackingId = body.start ? Number(body.selected_id ?? 1) : null;
      return { ok: true } as T;
    }

    if (path === "/api/state") {
      return { ok: true, data: this.cloneSnap() } as T;
    }
    if (path === "/api/registry") {
      if (!this.registryCache) {
        const res = await fetch(`${import.meta.env.BASE_URL}registry-demo.json`);
        this.registryCache = (await res.json()) as RegistryData;
      }
      return { ok: true, data: this.registryCache } as T;
    }
    if (path === "/api/estop") {
      this.snap.body_state.mode = "PAUSED";
      this.snap.body_state.pause = {
        by: String(body.by ?? "dashboard"),
        reason: String(body.reason ?? t("急停", "Emergency stop")),
        sinceMs: Date.now(),
      };
      this.snap.joystick.ispause = 1;
      this.snap.led.preset = "estop_red";
      this.emit();
      return { ok: true, state: this.snap.body_state } as T;
    }
    if (path === "/api/resume") {
      if (role !== "guardian" && role !== "debug") {
        throw new Error(t("非对称恢复策略：仅监护人或调试角色可解除急停", "Only guardians and users in the debug role can clear an emergency stop"));
      }
      this.snap.body_state.mode = "READY";
      this.snap.body_state.pause = undefined;
      this.snap.joystick.ispause = 0;
      this.snap.led.preset = "idle_breath";
      this.emit();
      return { ok: true, state: this.snap.body_state } as T;
    }
    if (path === "/api/safety" || path === "/api/safety/unlock") {
      if (role !== "debug") throw new Error("Only `debug` role may change T2/T3/companion locks");
      if (typeof body.companion_mode === "boolean") this.snap.companion_mode = body.companion_mode;
      if (typeof body.t2 === "boolean") this.snap.unlocked_t2 = body.t2;
      if (typeof body.t3 === "boolean") this.snap.unlocked_t3 = body.t3;
      this.emit();
      return { ok: true } as T;
    }
    if (path === "/api/stand") {
      const stand = Boolean(body.stand);
      this.snap.joystick.islock = stand ? 0 : 1;
      this.snap.joystick.fields.islock = stand ? 0 : 1;
      if (stand) {
        const h = Number(body.height ?? 15);
        this.snap.joystick.fields.height = Math.max(0, Math.min(31, Number.isFinite(h) ? Math.round(h) : 15));
      }
      this.emit();
      return { ok: true } as T;
    }
    if (path === "/api/mode") {
      this.missionId = Number(body.mission_id ?? 1);
      this.subMode = Number(body.sub_mode ?? 0);
      this.emit();
      return { ok: true } as T;
    }
    if (path === "/api/led/preset") {
      this.snap.led.preset = String(body.preset ?? "idle_breath");
      this.emit();
      return { ok: true } as T;
    }
    if (path === "/api/joystick/intent") {
      this.manualAutoCruise = false;
      this.intentForward = Number(body.forward ?? 0);
      this.intentTurn = Number(body.turn ?? 0);
      this.intentGimbal = Number(body.gimbal_yaw ?? 0);
      this.intentBoost = body.boost === true;
      this.intentUntilMs = Date.now() + 350;
      if (typeof body.height === "number" && Number.isFinite(body.height)) {
        this.snap.joystick.fields.height = Math.max(0, Math.min(31, Math.round(body.height)));
      }
      // Jump pulse: blocked by the safety lock, and only meaningful when not stowed
      if (body.jump === true && !this.snap.companion_mode && this.snap.joystick.islock !== 1) {
        this.jumpStartMs = Date.now();
      }
      return { ok: true } as T;
    }
    if (path === "/api/voice/say" || path === "/api/voice/utterance") {
      const text = String(body.text ?? "").trim();
      const now = Date.now();
      const isStop = /(停下|停止|别动|住手|急停|stop|halt)/i.test(text);
      this.snap.transcript.push({
        id: `demo-${now}`,
        ts_ms: now,
        role: path === "/api/voice/utterance" ? "child" : "beni",
        text,
        status: isStop ? "fast_stop" : "spoken",
      });
      if (isStop) {
        this.snap.body_state.mode = "PAUSED";
        this.snap.joystick.ispause = 1;
        this.snap.led.preset = "estop_red";
      } else {
        const reply =
          path === "/api/voice/utterance"
            ? fmt("（在线仿真回复）你好呀！我听到你说「{0}」，我的 15 维 ESKF 正在实时追踪姿态。", "(Simulation) Hello! I heard “{0}”. My 15-state ESKF is tracking my attitude in real time.", text)
            : text;
        if (path === "/api/voice/utterance") {
          this.snap.transcript.push({
            id: `demo-reply-${now + 1}`,
            ts_ms: now + 1,
            role: "beni",
            text: reply,
            status: "spoken",
          });
        }
        this.snap.audio.frames_sent += 45;
        this.snap.audio.current_text = reply;
        this.snap.audio.spoken_text = reply;
        if ("speechSynthesis" in window && reply) {
          try {
            window.speechSynthesis.cancel();
            const u = new SpeechSynthesisUtterance(reply);
            u.lang = t("zh-CN", "en-US");
            window.speechSynthesis.speak(u);
          } catch {
            // ignore headless speechSynthesis restrictions
          }
        }
      }
      this.emit();
      return { ok: true, data: { text } } as T;
    }
    if (path === "/api/imu/diagnostics" || path === "/api/imu/diagnostics/reset") {
      const makeChannel = (id: string, label: string, fftLen: number, hz: number) => {
        const bins = fftLen / 2 + 1;
        const df = hz / fftLen;
        const freqs_hz = Array.from({ length: bins }, (_, k) => Number((k * df).toFixed(2)));
        const mkSpec = (unit: string, peakHz: number, peakAmp: number) => {
          const amp_x = freqs_hz.map((f, i) => (i === 0 ? 0 : 0.012 + peakAmp * 0.45 * Math.exp(-((f - peakHz) ** 2) / 1.8)));
          const amp_y = freqs_hz.map((f, i) => (i === 0 ? 0 : 0.01 + peakAmp * 0.35 * Math.exp(-((f - 2.4) ** 2) / 1.2)));
          const amp_z = freqs_hz.map((f, i) => (i === 0 ? 0 : 0.015 + peakAmp * 0.85 * Math.exp(-((f - peakHz) ** 2) / 1.4)));
          const amp_total = freqs_hz.map((_, i) => Math.hypot(amp_x[i], amp_y[i], amp_z[i]));
          return {
            unit,
            rms: [peakAmp * 0.35, peakAmp * 0.28, peakAmp * 0.62],
            rms_total: peakAmp * 0.76,
            peak_to_peak: peakAmp * 2.4,
            crest_factor: 2.35,
            amp_x,
            amp_y,
            amp_z,
            amp_total,
            peaks: [
              { freq_hz: peakHz, amplitude: peakAmp, axis: "Z" },
              { freq_hz: 2.4, amplitude: peakAmp * 0.38, axis: "Y" },
            ],
            bands: [
              { label: t("低频摆动", "Low-frequency sway"), min_hz: 0.5, max_hz: 5.0, rms: peakAmp * 0.25 },
              { label: t("中频共振", "Mid-frequency resonance"), min_hz: 5.0, max_hz: hz >= 60 ? 20.0 : 15.0, rms: peakAmp * 0.68 },
              { label: hz >= 60 ? t("高频电机", "High-frequency motor") : t("高频抖动", "High-frequency vibration"), min_hz: hz >= 60 ? 20.0 : 15.0, max_hz: hz * 0.5, rms: peakAmp * 0.14 },
            ],
          };
        };
        return {
          id,
          label,
          ready: true,
          fft_len: fftLen,
          buffered_samples: fftLen,
          total_samples: fftLen * 12,
          nominal_hz: hz,
          sample_rate_hz: hz,
          nyquist_hz: hz * 0.5,
          freq_step_hz: df,
          dt_median_ms: 1000 / hz,
          dt_max_ms: 1000 / hz + 1.2,
          health: "smooth",
          diagnosis: fmt("平稳（加速度 RMS 0.21 m/s²，角速度 RMS 0.08 rad/s） · 主峰 {0} Hz（Z轴 0.28 m/s²，中频腿部/底盘共振）", "Stable (acceleration RMS 0.21 m/s², angular velocity RMS 0.08 rad/s) · Peak {0} Hz (Z axis 0.28 m/s², mid-frequency leg/chassis resonance)", id === "body" ? "11.8" : "8.2"),
          freqs_hz,
          accel: mkSpec("m/s²", id === "body" ? 11.8 : 8.2, 0.28),
          gyro: mkSpec("rad/s", id === "body" ? 11.8 : 8.2, 0.09),
        };
      };
      return {
        ok: true,
        data: {
          batch_count: 1024,
          batch_drop_count: 0,
          last_batch_seq: 1024,
          body: makeChannel("body", t("机身 IMU (100 Hz)", "Body IMU (100 Hz)"), 256, 100),
          gimbal: makeChannel("gimbal", t("云台 IMU (50 Hz)", "Gimbal IMU (50 Hz)"), 128, 50),
        },
      } as T;
    }
    if (path === "/api/odom/reset") {
      const o = this.snap.odometry!;
      o.x = 0;
      o.y = 0;
      o.yaw = 0;
      o.distance_traveled_m = 0;
      o.trail = [{ x: 0, y: 0, z: o.z, yaw: 0 }];
      this.emit();
      return { ok: true, data: o } as T;
    }
    if (path === "/api/odom/config") {
      if (role !== "debug") throw new Error("Only `debug` role may modify odometry calibration parameters");
      this.snap.odom_config = body as unknown as OdomConfig;
      this.emit();
      return { ok: true, data: this.snap.odom_config } as T;
    }
    if (path === "/api/odom/module") {
      if (role !== "debug") throw new Error("Only `debug` role may switch localization modules");
      const id = String(body.module ?? "wheel_eskf");
      const found = DEMO_MODULES.find((m) => m.id === id);
      if (!found) throw new Error(`Unknown localization module: ${id}`);
      this.snap.active_odom_module = found;
      const o = this.snap.odometry!;
      o.module_id = found.id;
      o.localization_kind = found.kind;
      o.x = 0;
      o.y = 0;
      o.yaw = 0;
      o.distance_traveled_m = 0;
      o.trail = [{ x: 0, y: 0, z: o.z, yaw: 0 }];
      this.emit();
      return { ok: true, data: found } as T;
    }
    if (path === "/api/settings/credentials") {
      const demoSettings = {
        credentials_path: t("secrets/beni_pairing.json (浏览器仿真只读)", "secrets/beni_pairing.json (read-only in browser simulation)"),
        exists: false,
        has_private_key: false,
        private_key_len: 0,
        local_ip: String(body.local_ip ?? "192.168.31.177"),
        port: Number(body.port ?? 1024),
        sn: String(body.sn ?? "BENI-DEMO"),
        pair_id: String(body.pair_id ?? ""),
        public_key: String(body.public_key ?? ""),
        device_public_key: String(body.device_public_key ?? ""),
        enable_stereo: Boolean(body.enable_stereo ?? false),
        zigzag_robot_status: Boolean(body.zigzag_robot_status ?? true),
        suppress_onboard_ego: Boolean(body.suppress_onboard_ego ?? true),
        speech_body_sway: Boolean(body.speech_body_sway ?? true),
        silent_action_loop: Boolean(body.silent_action_loop ?? true),
      };
      if (options.method === "POST") {
        if (role !== "debug") throw new Error(t("仅 debug 角色可修改配对凭据与机器人 IP 配置", "Only the debug role can change pairing credentials or the robot IP"));
        return {
          ok: true,
          saved: false,
          connected: false,
          connect_error: t("当前处于纯浏览器仿真模式，请先连接本机 Rust beni-daemon (http://127.0.0.1:8765) 后保存并连接真机。", "Browser simulation is active. Connect to local beni-daemon at http://127.0.0.1:8765 to save credentials and connect to the robot."),
          data: demoSettings,
        } as T;
      }
      return { ok: true, data: demoSettings } as T;
    }
    if (path === "/api/settings/soul") {
      const defaultSoul =
        t("# SOUL.md — 人设与相处默契\n\n我是一台陪伴在主人身边的小型轮足机器伙伴，像机灵听话的小狗或小朋友一样自然行动、轻松交流。\n执行移动、转向、站起、坐下等指令时静默完成看路与动作闭环，顺利完成只简短应一声（如「好了」「到了」「过来了」），仅在被问到或受阻时详细汇报。\n", "# SOUL.md — Personality and interaction\n\nI am a small wheeled companion robot. I move and talk naturally, like a curious puppy or a child.\nWhen asked to move, turn, stand or sit, I check my path and carry out the action quietly. I acknowledge success briefly, and give details when asked or if something gets in the way.\n");
      const soulKey = "ohmybeni_demo_soul_md";
      const nameKey = "ohmybeni_demo_robot_name";
      const silentKey = "ohmybeni_demo_silent_action_loop";
      let content = defaultSoul;
      let robotName = "Beni";
      let silentLoop = true;
      try {
        content = window.localStorage.getItem(soulKey) || defaultSoul;
        robotName = window.localStorage.getItem(nameKey) || "Beni";
        const savedSilent = window.localStorage.getItem(silentKey);
        if (savedSilent === "false") silentLoop = false;
      } catch {
        // ignore storage errors
      }
      if (options.method === "POST") {
        if (role !== "debug") throw new Error(t("仅 debug 角色可修改人设 SOUL.md 与称呼配置", "Only the debug role can change SOUL.md or names"));
        if (typeof body.robot_name === "string" && body.robot_name.trim()) {
          robotName = body.robot_name.trim().slice(0, 24);
          try {
            window.localStorage.setItem(nameKey, robotName);
          } catch {
            // ignore
          }
        }
        if (body.reset_default) {
          content = defaultSoul;
          try {
            window.localStorage.removeItem(soulKey);
          } catch {
            // ignore
          }
        } else if (typeof body.content === "string" && body.content.trim()) {
          content = body.content;
          try {
            window.localStorage.setItem(soulKey, content);
          } catch {
            // ignore
          }
        }
        if (typeof body.silent_action_loop === "boolean") {
          silentLoop = body.silent_action_loop;
          try {
            window.localStorage.setItem(silentKey, String(silentLoop));
          } catch {
            // ignore
          }
        }
      }
      return {
        ok: true,
        data: {
          path: t("SOUL.md (浏览器仿真)", "SOUL.md (browser simulation)"),
          exists: true,
          is_customized: content.trim() !== defaultSoul.trim(),
          robot_name: robotName,
          content,
          default_content: defaultSoul,
          updated_at_ms: Date.now(),
          silent_action_loop: silentLoop,
        },
      } as T;
    }
    if (path === "/api/dsh/status" || path === "/api/dsh/config" || path === "/api/dsh/start" || path === "/api/dsh/stop") {
      const storageKey = "ohmybeni_demo_dsh_url";
      let externalUrl = "";
      try {
        externalUrl = window.localStorage.getItem(storageKey) ?? "";
      } catch {
        // ignore
      }
      if (path === "/api/dsh/config" && options.method === "POST") {
        if (role !== "debug") throw new Error(t("仅 debug 角色可修改 DeepSeek Harness 配置", "Only the debug role can change DeepSeek Harness settings"));
        const nextUrl = String(body.external_url ?? "").trim();
        if (nextUrl && !nextUrl.startsWith("http://") && !nextUrl.startsWith("https://")) {
          throw new Error(t("DSH 地址必须以 http:// 或 https:// 开头", "A DSH address must begin with http:// or https://"));
        }
        externalUrl = nextUrl;
        try {
          if (nextUrl) window.localStorage.setItem(storageKey, nextUrl);
          else window.localStorage.removeItem(storageKey);
        } catch {
          // ignore
        }
      } else if (path === "/api/dsh/start") {
        throw new Error(t("当前处于纯浏览器仿真模式，无法由后端托管拉起本机进程；请先启动本机 beni-daemon，或直接粘贴运行中的 DSH URL 嵌入。", "Browser simulation cannot start a local service. Start local beni-daemon or embed a running DSH URL."));
      } else if (path === "/api/dsh/stop") {
        externalUrl = "";
        try {
          window.localStorage.removeItem(storageKey);
        } catch {
          // ignore
        }
      }
      const cleanUrl = externalUrl ? externalUrl.split("?")[0] : null;
      return {
        ok: true,
        data: {
          mode: externalUrl ? "external" : "stopped",
          state: externalUrl ? "running" : "stopped",
          dsh_bin: null,
          dsh_version: null,
          dsh_available: false,
          profile: "ohmybeni",
          port: 8890,
          pid: null,
          web_url: cleanUrl,
          embed_url: externalUrl || null,
          external_url: externalUrl || null,
          console_ready: false,
          uds_path: "/tmp/ohmybeni-demo/beni.sock",
          uds_clients: [],
          started_at_ms: null,
          last_error: null,
          recent_logs: [
            t("[demo] 浏览器仿真模式：可粘贴本机运行中的 DSH Web 地址直接嵌入，或启动本机 Rust beni-daemon --dsh 获得一键托管。", "[demo] Embed a running local DSH web address or start local beni-daemon --dsh for managed startup."),
          ],
        },
      } as T;
    }
    if (path === "/api/ros2/status" || path === "/api/ros2/config" || path === "/api/ros2/start" || path === "/api/ros2/stop") {
      if (path === "/api/ros2/start") {
        throw new Error(t("当前处于纯浏览器仿真模式，无法在浏览器内启动原生 RTPS/DDS 节点；请连接本机 Rust beni-daemon。", "Browser simulation cannot start a native RTPS/DDS node. Connect to local beni-daemon."));
      }
      return {
        ok: true,
        data: {
          state: "stopped",
          config_path: "secrets/ros2_config.json",
          config: {
            auto_start: false,
            domain_id: 0,
            namespace: "/beni",
            node_name: "beni_ros2_bridge",
            max_linear_vel_ms: 0.8,
            max_angular_vel_rads: 1.5,
            publish_camera: true,
            publish_stereo_camera: false,
            camera_max_fps: 10,
          },
          started_at_ms: null,
          last_error: null,
          monitor: {
            ws_connected: false,
            node_fqn: "/beni/beni_ros2_bridge",
            published_snapshots: 0,
            published_messages: 0,
            received_commands: 0,
            discovered_nodes: [],
            topics: [
              { name: "/beni/odom", direction: "pub", msg_type: "nav_msgs/msg/Odometry", description: t("融合 3D 里程计位姿与协方差", "Fused 3D odometry pose and covariance"), count: 0, hz: 0, last_ms: null, last_preview: "" },
              { name: "/beni/joint_states", direction: "pub", msg_type: "sensor_msgs/msg/JointState", description: t("7 轴轮腿与云台关节状态", "Seven wheel, leg, and gimbal joint states"), count: 0, hz: 0, last_ms: null, last_preview: "" },
              { name: "/beni/camera/main/image_raw/compressed", direction: "pub", msg_type: "sensor_msgs/msg/CompressedImage", description: t("主摄实时 JPEG 图像流", "Live JPEG stream from the main camera"), count: 0, hz: 0, last_ms: null, last_preview: "" },
              { name: "/beni/cmd_vel", direction: "sub", msg_type: "geometry_msgs/msg/Twist", description: t("底盘速度指令 (linear.x / angular.z)", "Chassis velocity command (linear.x / angular.z)"), count: 0, hz: 0, last_ms: null, last_preview: "" },
              { name: "/beni/cmd_posture", direction: "sub", msg_type: "std_msgs/msg/String", description: t("姿态切换 (stand/crouch/stowed)", "Change posture (stand/crouch/stowed)"), count: 0, hz: 0, last_ms: null, last_preview: "" },
            ],
            recent_commands: [],
          },
        },
      } as T;
    }
    if (path === "/api/voice/system") {
      return {
        ok: true,
        data: {
          system_tts_available: true,
          system_asr_available: true,
          use_system_tts: this.demoOmniState.tts_provider === "system",
          use_system_asr: this.demoOmniState.asr_provider === "system",
          system_tts_voice: {
            name: "Voice 2",
            identifier: "com.apple.ttsbundle.gryphon-neural_Linfei_zh-CN_premium",
            quality: "gryphon-neural",
            is_neural: true,
          },
        },
      } as T;
    }
    if (path === "/api/voice/speakers" || path.startsWith("/api/voice/speakers/")) {
      const snapshotVp = () =>
        JSON.parse(
          JSON.stringify({
            ...this.demoVoiceprintState,
            member_count: this.demoVoiceprintState.members.length,
          }),
        );
      if (path === "/api/voice/speakers") {
        return { ok: true, data: snapshotVp() } as T;
      }
      if (path === "/api/voice/speakers/config" && options.method === "POST") {
        if (role !== "debug") throw new Error(t("仅调试角色可修改家庭成员声纹与白名单配置", "Only the debug role can change family voiceprints and the allowlist"));
        if (body.mode === "off" || body.mode === "tag_only" || body.mode === "whitelist") {
          this.demoVoiceprintState.mode = body.mode;
        }
        if (typeof body.threshold === "number") {
          this.demoVoiceprintState.threshold = Math.max(0.45, Math.min(0.95, body.threshold));
        }
        if (typeof body.fast_stop_exempt === "boolean") {
          this.demoVoiceprintState.fast_stop_exempt = body.fast_stop_exempt;
        }
        return { ok: true, data: snapshotVp() } as T;
      }
      if (path === "/api/voice/speakers/enroll" && options.method === "POST") {
        if (role !== "debug") throw new Error(t("仅调试角色可录入家庭成员声纹样本", "Only the debug role can enroll family voice samples"));
        const now = Date.now();
        const name = String(body.name ?? "").trim();
        const roleTag = String(body.role ?? "家人").trim() || "家人";
        const targetId = typeof body.id === "string" ? body.id.trim() : "";
        let member = this.demoVoiceprintState.members.find(
          (m) => (targetId && m.id === targetId) || (name && m.name === name),
        );
        if (member) {
          if (name) member.name = name;
          member.role = roleTag;
          member.sample_count = body.replace ? 1 : Math.min(8, member.sample_count + 1);
          member.updated_at_ms = now;
        } else {
          if (!name) throw new Error(t("请填写家庭成员昵称", "Enter a nickname for the family member"));
          member = {
            id: `spk-demo-${now.toString(36).slice(-5)}`,
            name,
            role: roleTag,
            sample_count: 1,
            median_f0_hz: roleTag === "孩子" ? 295.0 : 196.0,
            self_baseline: 0.79,
            avg_quality: 90,
            created_at_ms: now,
            updated_at_ms: now,
          };
          this.demoVoiceprintState.members.push(member);
        }
        const status = snapshotVp();
        return {
          ok: true,
          member: { ...member },
          sample_count: member.sample_count,
          quality_score: 90,
          voiced_ms: 1950,
          duration_ms: 2600,
          estimated_f0_hz: member.median_f0_hz,
          peak_rms: 0.14,
          recommended_more_samples: Math.max(0, 3 - member.sample_count),
          data: status,
        } as T;
      }
      if (path === "/api/voice/speakers/verify" && options.method === "POST") {
        const first = this.demoVoiceprintState.members[0] ?? null;
        const score = first ? 0.86 : 0;
        const matched = Boolean(first && score >= this.demoVoiceprintState.threshold);
        const res = {
          mode: this.demoVoiceprintState.mode,
          allowed: this.demoVoiceprintState.mode !== "whitelist" || matched || !first,
          matched,
          speaker_id: matched && first ? first.id : null,
          speaker_name: matched && first ? first.name : null,
          speaker_role: matched && first ? first.role : null,
          score,
          second_score: this.demoVoiceprintState.members[1] ? 0.42 : null,
          threshold: this.demoVoiceprintState.threshold,
          latency_ms: 3.2,
          duration_ms: 2400,
          voiced_ms: 1850,
          fast_stop_exempt: this.demoVoiceprintState.fast_stop_exempt,
          empty_whitelist_bypass: !first && this.demoVoiceprintState.mode === "whitelist",
          candidates: this.demoVoiceprintState.members.map((m, i) => ({
            member_id: m.id,
            name: m.name,
            role: m.role,
            score: i === 0 ? 0.86 : 0.42,
            raw_score: i === 0 ? 0.81 : 0.39,
          })),
        };
        this.demoVoiceprintState.last_match = {
          ts_ms: Date.now(),
          source: "verify",
          ...res,
          blocked: !res.allowed,
        };
        return { ok: true, data: res, status: snapshotVp() } as T;
      }
      const memberId = decodeURIComponent(path.slice("/api/voice/speakers/".length));
      if (options.method === "DELETE") {
        if (role !== "debug") throw new Error(t("仅调试角色可删除家庭成员声纹档案", "Only the debug role can delete a family voiceprint"));
        this.demoVoiceprintState.members = this.demoVoiceprintState.members.filter((m) => m.id !== memberId);
        return { ok: true, data: snapshotVp() } as T;
      }
      if (options.method === "POST") {
        if (role !== "debug") throw new Error(t("仅调试角色可修改家庭成员声纹名称或角色", "Only the debug role can rename a family voiceprint or change its role"));
        const m = this.demoVoiceprintState.members.find((x) => x.id === memberId);
        if (!m) throw new Error(t("未找到指定家庭成员声纹档案", "Family voiceprint not found"));
        if (typeof body.name === "string" && body.name.trim()) m.name = body.name.trim();
        if (typeof body.role === "string" && body.role.trim()) m.role = body.role.trim();
        m.updated_at_ms = Date.now();
        return { ok: true, data: snapshotVp() } as T;
      }
    }
    if (
      path === "/api/voice/gatekeeper" ||
      path === "/api/voice/gatekeeper/config" ||
      path === "/api/voice/gatekeeper/clear" ||
      path === "/api/voice/mailbox"
    ) {
      const mailboxSnap = () => ({
        online: true,
        pendingCount: 0,
        pending: [],
        config: {
          ttlSecs: Number(this.demoOmniState.mailbox_ttl_secs ?? 35),
          idleCoalesceMs: Number(this.demoOmniState.mailbox_idle_coalesce_ms ?? 400),
          maxPending: 12,
        },
        stats: {
          enqueued: 3,
          flushedTurns: 2,
          coalescedUtterances: 1,
          droppedExpired: 0,
          droppedOverflow: 0,
          preemptions: 0,
        },
      });
      const gkSnap = () => ({
        enabled: Boolean(this.demoOmniState.gatekeeper_enabled),
        backend: String(this.demoOmniState.gatekeeper_backend ?? "deepseek"),
        model: String(this.demoOmniState.gatekeeper_model ?? "deepseek-chat"),
        timeout_ms: Number(this.demoOmniState.gatekeeper_timeout_ms ?? 2500),
        window_secs: Number(this.demoOmniState.gatekeeper_window_secs ?? 45),
        mailbox_ttl_secs: Number(this.demoOmniState.mailbox_ttl_secs ?? 35),
        mailbox_idle_coalesce_ms: Number(this.demoOmniState.mailbox_idle_coalesce_ms ?? 400),
        counters: {
          ignored: this.demoGatekeeperDecisions.filter((d) => d.action === "IGNORE").length,
          backchannel: this.demoGatekeeperDecisions.filter((d) => d.action === "BACKCHANNEL").length,
          dispatched: this.demoGatekeeperDecisions.filter((d) => d.action === "DISPATCH").length,
          interrupted: this.demoGatekeeperDecisions.filter((d) => d.action === "INTERRUPT_AND_DISPATCH").length,
          fast_track: this.demoGatekeeperDecisions.filter((d) => d.fast_track).length,
          fallback: 0,
        },
        ambient_count: 1,
        main_turn_count: 2,
        recent_decisions: [...this.demoGatekeeperDecisions],
        ambient_window: [],
        mailbox: mailboxSnap(),
      });
      if (path === "/api/voice/mailbox") {
        return { ok: true, data: mailboxSnap() } as T;
      }
      if (path === "/api/voice/gatekeeper/clear" && options.method === "POST") {
        if (role !== "debug") throw new Error(t("仅 debug 角色可清空听觉守门员记录", "Only the debug role can clear speech filter history"));
        this.demoGatekeeperDecisions = [];
        return { ok: true, data: gkSnap() } as T;
      }
      if (path === "/api/voice/gatekeeper/config" && options.method === "POST") {
        if (role !== "debug") throw new Error(t("仅 debug 角色可修改听觉守门员与信箱配置", "Only the debug role can change speech filter and mailbox settings"));
        for (const k of [
          "gatekeeper_enabled",
          "gatekeeper_backend",
          "gatekeeper_model",
          "gatekeeper_timeout_ms",
          "gatekeeper_window_secs",
          "mailbox_ttl_secs",
          "mailbox_idle_coalesce_ms",
        ]) {
          if (body[k] !== undefined) this.demoOmniState[k] = body[k];
        }
        if (typeof body.gemini_api_key === "string") {
          this.demoOmniState.gemini_key_configured = Boolean(body.gemini_api_key.trim());
          this.demoOmniState.gemini_key_masked = body.gemini_api_key.trim() ? "AIza****9999" : null;
        }
        return { ok: true, data: gkSnap() } as T;
      }
      return { ok: true, data: gkSnap() } as T;
    }
    if (path === "/api/omni/config") {
      if (options.method === "POST") {
        if (role !== "debug") throw new Error(t("仅 debug 角色可修改语音合成与实时语音配置", "Only the debug role can change speech synthesis and live voice settings"));
        const next = { ...this.demoOmniState };
        for (const k of [
          "tts_provider",
          "asr_provider",
          "asr_bailian_mode",
          "asr_openrouter_base_url",
          "asr_openrouter_model",
          "asr_custom_base_url",
          "asr_custom_model",
          "asr_custom_language",
          "deepseek_tts_voice",
          "system_tts_voice",
          "openrouter_base_url",
          "openrouter_model",
          "openrouter_voice",
          "openrouter_format",
          "custom_tts_base_url",
          "custom_tts_model",
          "custom_tts_voice",
          "custom_tts_format",
          "tts_model",
          "tts_voice",
          "voice",
          "voice_architecture",
          "model",
          "worker_provider",
          "worker_model",
          "worker_reasoning_effort",
          "speak_to_beni",
          "speaker_volume",
          "wake_mode",
          "wake_words",
          "awake_window_secs",
          "wake_reply_text",
          "vad_threshold",
          "vad_silence_ms",
          "mute_while_speaking",
          "barge_in_mode",
          "gatekeeper_enabled",
          "gatekeeper_backend",
          "gatekeeper_model",
          "gatekeeper_timeout_ms",
          "gatekeeper_window_secs",
          "mailbox_ttl_secs",
          "mailbox_idle_coalesce_ms",
        ]) {
          if (body[k] !== undefined) next[k] = body[k];
        }
        if (typeof body.api_key === "string" && body.api_key.trim()) {
          next.configured = true;
          next.api_key_masked = "sk-demo****9999";
        }
        if (typeof body.deepseek_api_key === "string" && body.deepseek_api_key.trim()) {
          next.deepseek_key_configured = true;
          next.deepseek_key_masked = "sk-demo****8888";
          next.deepseek_key_source = "custom";
        }
        if (typeof body.ws_base_url === "string") {
          next.ws_base_url = body.ws_base_url;
          next.bailian_token_plan = body.ws_base_url.includes("//token-plan.");
        }
        if (typeof body.openrouter_api_key === "string") {
          next.openrouter_configured = Boolean(body.openrouter_api_key.trim());
          next.openrouter_key_masked = body.openrouter_api_key.trim() ? "sk-or-****9999" : null;
        }
        if (typeof body.custom_tts_base_url === "string") {
          next.custom_tts_configured = Boolean(body.custom_tts_base_url.trim());
        }
        if (typeof body.asr_custom_base_url === "string") {
          next.asr_custom_configured = Boolean(body.asr_custom_base_url.trim());
        }
        if (typeof body.asr_custom_api_key === "string") {
          next.asr_custom_key_masked = body.asr_custom_api_key.trim() ? "sk-asr-****9999" : null;
        }
        next.asr_configured =
          next.asr_provider === "system"
            ? true
            : next.asr_provider === "deepseek"
              ? Boolean(next.deepseek_key_configured)
              : next.asr_provider === "bailian"
                ? Boolean(next.configured)
                : next.asr_provider === "openrouter"
                  ? Boolean(next.openrouter_configured)
                  : Boolean(next.asr_custom_configured);
        this.demoOmniState = next;
      }
      return {
        ok: true,
        data: JSON.parse(JSON.stringify(this.demoOmniState)),
      } as T;
    }
    if (path === "/api/omni/audition") {
      const text = String(body.text ?? t("你好呀，我是班尼！", "Hi, I'm Beni!"));
      if ("speechSynthesis" in window && text) {
        try {
          window.speechSynthesis.cancel();
          const u = new SpeechSynthesisUtterance(text);
          u.lang = t("zh-CN", "en-US");
          window.speechSynthesis.speak(u);
        } catch {
          // ignore headless restrictions
        }
      }
      return {
        ok: true,
        data: {
          completed: true,
          voice: String(body.voice ?? this.demoOmniState.deepseek_tts_voice ?? "stella"),
          provider: String(body.provider ?? this.demoOmniState.tts_provider ?? "deepseek"),
          offline: true,
        },
      } as T;
    }
    if (path === "/api/streaming/status") {
      this.demoStreamingState.server_now_ms = Date.now();
      return { ok: true, data: JSON.parse(JSON.stringify(this.demoStreamingState)) } as T;
    }
    if (path === "/api/streaming/config") {
      if (options.method === "POST") {
        this.demoStreamingState.config = { ...this.demoStreamingState.config, ...body };
        if (this.demoStreamingState.config.enabled === false) {
          this.demoStreamingState.phase = "idle";
          this.demoStreamingState.lease_active = false;
          this.demoStreamingState.goal = null;
        } else if (this.demoStreamingState.config.continuous_watch && this.demoStreamingState.phase === "idle") {
          this.demoStreamingState.phase = "watching";
        }
        return { ok: true, data: JSON.parse(JSON.stringify(this.demoStreamingState)) } as T;
      }
      return { ok: true, data: JSON.parse(JSON.stringify(this.demoStreamingState.config)) } as T;
    }
    if (path === "/api/streaming/models") {
      return {
        ok: true,
        data: [
          { provider: "deepseek-official", model: "deepseek-flash", label: "DeepSeek Flash (默认)", via: "direct", available: true },
          { provider: "bailian", model: "qwen3.5-flash", label: "百炼 Qwen3.5 Flash", via: "direct", available: true },
          { provider: "openai", model: "gpt-5", label: "ChatGPT (DSH OAuth)", via: "dsh-bridge", available: false, hint: "演示模式" },
        ],
      } as T;
    }
    if (path === "/api/streaming/start") {
      const goal = String(body.goal ?? "").trim();
      this.demoStreamingState.phase = "running";
      this.demoStreamingState.goal = goal;
      this.demoStreamingState.task_id = "demo-st";
      this.demoStreamingState.last_command = "d 0.35 0.00";
      this.demoStreamingState.messages.push({ ts_ms: Date.now(), from: "ui", to: "stream", kind: "start", text: goal });
      return { ok: true, data: JSON.parse(JSON.stringify(this.demoStreamingState)) } as T;
    }
    if (path === "/api/streaming/tell" || path === "/api/streaming/chat") {
      const msg = String(body.message ?? "").trim();
      const now = Date.now();
      if (body.replace_goal) {
        this.demoStreamingState.goal = msg;
        this.demoStreamingState.phase = "running";
      }
      this.demoStreamingState.messages.push({ ts_ms: now, from: "ui", to: "stream", kind: "chat", text: msg });
      this.demoStreamingState.context.dialog.push(
        { id: now, ts_ms: now, role: "user", speaker: "主人", text: msg, source: "ui" },
        { id: now + 1, ts_ms: now + 50, role: "assistant", speaker: "Beni", text: `（演示模式）收到啦：${msg}`, source: "stream" },
      );
      this.demoStreamingState.context.next_user_prompt = `MODE: ${this.demoStreamingState.goal ? "active" : "watching"}\nGOAL: ${this.demoStreamingState.goal ?? "none"}\nDIALOG:\n- [0s] 主人: ${msg}\n`;
      return { ok: true, data: JSON.parse(JSON.stringify(this.demoStreamingState)) } as T;
    }
    if (path === "/api/streaming/context") {
      return { ok: true, data: JSON.parse(JSON.stringify(this.demoStreamingState.context)) } as T;
    }
    if (path === "/api/streaming/stop") {
      this.demoStreamingState.goal = null;
      this.demoStreamingState.phase = this.demoStreamingState.config.enabled && this.demoStreamingState.config.continuous_watch ? "watching" : "idle";
      this.demoStreamingState.lease_active = false;
      return { ok: true, data: JSON.parse(JSON.stringify(this.demoStreamingState)) } as T;
    }
    if (path === "/api/streaming/resume") {
      if (this.demoStreamingState.task_id) this.demoStreamingState.phase = "running";
      return { ok: true, data: JSON.parse(JSON.stringify(this.demoStreamingState)) } as T;
    }
    if (path === "/api/streaming/clear") {
      this.demoStreamingState.ticks = [];
      this.demoStreamingState.messages = [];
      this.demoStreamingState.latency_history = [];
      this.demoStreamingState.last_command = null;
      this.demoStreamingState.last_error = null;
      this.demoStreamingState.last_result = null;
      this.demoStreamingState.context.dialog = [];
      this.demoStreamingState.context.pending_user = [];
      this.demoStreamingState.context.memory = [];
      this.demoStreamingState.context.recent_actions = [];
      this.demoStreamingState.context.next_user_prompt = "";
      return { ok: true, data: JSON.parse(JSON.stringify(this.demoStreamingState)) } as T;
    }
    if (path === "/api/connect") {
      this.manualAutoCruise = true;
      this.emit();
      return { ok: true, data: { connected: true, demo: true } } as T;
    }
    if (path === "/api/topic/send" && role !== "debug") {
      throw new Error("Only `debug` role may send raw protocol topics");
    }
    return { ok: true, data: { demo: true, path } } as T;
  }
}

export const demoEngine = new BrowserDemoEngine();
