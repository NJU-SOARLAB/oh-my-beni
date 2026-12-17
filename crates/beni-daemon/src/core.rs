//! BeniCore: Single source of truth for robot session, safety envelope, 50 Hz joystick mixer,
//! 14-LED RGBW animation engine, BodyProtocol 2.1 goal scheduler, watch rules, and voice-first reflex.

use crate::audio::{generate_sine_tone_pcm, AudioEngine, AudioLeaseStatus, TtsConfig};
use crate::omni_realtime::{OmniRealtimeManager, SynthesizedTts};
use crate::tx_scheduler::{TrafficClass, TxScheduler, TxSchedulerStats};
use crate::video::{
    clamp_jpeg_quality, clamp_target_fps, contains_hevc_irap, DecodedJpegFrame, VideoDecoderHub,
    DEFAULT_VIDEO_JPEG_QUALITY, DEFAULT_VIDEO_TARGET_FPS,
};
use anyhow::{anyhow, bail, Result};
use base64::Engine as _;
use beni_protocol::{
    build_camera_manual_mode_params, parse_stereo_sei, ActiveFault, BodyEvent, BodyFaultInfo,
    BodyGoal, BodyGoalSummary, BodyImageFrameWire, BodyLinkInfo, BodyManifest, BodyMode,
    BodyPauseInfo, BodyState, CheckPlanResult, ClientRole, DangerTier, EnvelopeEnforcement,
    EventLevel, ExternalPoseInput, GoalStatus, HmsSyncState, ImuSampleInput, JointSampleInput,
    JoystickFrame, LocalizationHost, LocalizationKind, LocalizationModuleInfo, OdomConfig,
    OdomEstimate, OnAttentionPolicy, OnOwnerDisconnectPolicy, PreemptiblePolicy, SignalSpec,
    SkillSpec, StereoSeiMetadata, SupersededByRule, TopicRegistry, WatchSpec,
    BODY_PROTOCOL_VERSION, CH_NEUTRAL, DEFAULT_HEIGHT_NEUTRAL, DEFAULT_ROLL_NEUTRAL, PITCH_NEUTRAL,
};
use beni_transport::{
    normalize_target_bitrate_kbps, BeniClientSession, BeniCredentials, ConnectOptions,
    ConnectionStage, ConnectionTimeline, InboundPacket, VideoTrackKind,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::AsyncWriteExt;
use tokio::sync::{broadcast, Notify, RwLock};
use tracing::{debug, info};

const FAST_STOP_KEYWORDS: &[&str] = &[
    "停下", "停止", "别动", "住手", "暂停", "急停", "别走", "停", "stop", "halt", "freeze",
    "estop", "pause",
];

/// Default companion persona & embodied behavior contract (`SOUL.md` in workspace root).
pub const DEFAULT_SOUL_MD: &str = include_str!("../../../SOUL.md");

/// Default user-facing call-name for the robot (editable at the top of the SOUL settings page,
/// automatically injected into system prompts, ASR hotword vocabularies, and offline KWS).
pub const DEFAULT_ROBOT_NAME: &str = "Beni";

/// Normalize user-edited robot call-name (trims whitespace/quotes, caps length, defaults to `"Beni"`).
pub fn normalize_robot_name(raw: &str) -> String {
    let cleaned = raw
        .trim()
        .trim_matches(|c: char| {
            c.is_whitespace() || matches!(c, '「' | '」' | '『' | '』' | '"' | '\'' | '“' | '”' | '‘' | '’')
        })
        .trim();
    if cleaned.is_empty() {
        return DEFAULT_ROBOT_NAME.to_string();
    }
    cleaned.chars().take(24).collect()
}

/// True when `name` refers to the built-in Beni / 班尼 family (enables bilingual Beni/班尼 aliases).
pub fn is_beni_family_name(name: &str) -> bool {
    let lower = name.trim().to_lowercase();
    ["beni", "benny", "benni", "bennie", "班尼", "本尼", "巴尼", "板尼"]
        .iter()
        .any(|k| lower.contains(k))
}

fn is_default_beni_wake_term(term: &str) -> bool {
    matches!(
        term.trim().to_lowercase().as_str(),
        "beni" | "hey beni" | "hi beni" | "班尼" | "本尼"
    )
}

/// Build authoritative ASR hotword / contextual bias terms from `robot_name` + optional extra wake words.
/// Strictly excludes fast-stop words (`停下`, `别动`, `stop`, etc.) so ASR hotwords can never
/// hallucinate emergency stops on silence.
pub fn expand_robot_name_terms(
    robot_name: &str,
    extra_wake_words: &[String],
    max_terms: usize,
) -> Vec<String> {
    const FORBIDDEN: [&str; 9] = [
        "停下", "停止", "别动", "住手", "暂停", "急停", "闭嘴", "stop", "halt",
    ];
    let name = normalize_robot_name(robot_name);
    let beni_family = is_beni_family_name(&name);
    let mut terms: Vec<String> = Vec::new();
    let mut push_unique = |cand: String| {
        let trimmed = cand.trim();
        let lower = trimmed.to_lowercase();
        if trimmed.is_empty()
            || FORBIDDEN.iter().any(|bad| lower.contains(bad))
            || terms.iter().any(|t| t.eq_ignore_ascii_case(trimmed))
        {
            return;
        }
        if terms.len() < max_terms {
            terms.push(trimmed.to_string());
        }
    };

    push_unique(name.clone());
    if name.is_ascii() {
        push_unique(format!("Hey {name}"));
        push_unique(format!("Hi {name}"));
    } else {
        push_unique(format!("嘿{name}"));
        push_unique(format!("嗨{name}"));
    }
    if beni_family {
        for alias in ["Hey Beni", "Hi Beni", "Beni", "班尼", "本尼"] {
            push_unique(alias.to_string());
        }
    }
    for w in extra_wake_words {
        let trimmed = w.trim();
        // When user customized the robot name away from Beni, skip legacy default Beni wake entries
        // so the custom call-name dominates the ASR hotword budget.
        if !beni_family && is_default_beni_wake_term(trimmed) {
            continue;
        }
        push_unique(trimmed.to_string());
    }
    terms
}

/// Combine `robot_name` + user `wake_words` into the active wake-word list used by text matching
/// and Sherpa-ONNX streaming KWS.
pub fn effective_wake_words(robot_name: &str, extra_wake_words: &[String]) -> Vec<String> {
    expand_robot_name_terms(robot_name, extra_wake_words, 16)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SoulSettingsView {
    pub path: String,
    pub exists: bool,
    pub is_customized: bool,
    pub robot_name: String,
    pub content: String,
    pub default_content: String,
    pub updated_at_ms: Option<u64>,
    pub silent_action_loop: bool,
}

#[derive(Debug, Clone)]
pub struct DaemonConfig {
    pub companion_mode: bool,
    pub enable_stereo: bool,
    /// When true (default), stereo streaming is enabled only while actively viewing stereo and
    /// automatically turns back off (`stream_mask=1`) when returning to main camera so 100% of
    /// Wi-Fi airtime and WebRTC bandwidth goes to the main H.265 stream.
    pub stereo_on_demand: bool,
    /// Optional WebRTC video target bitrate in kbps (`0` = auto / firmware native max, `500..=12000` = explicit).
    pub video_bitrate_kbps: u32,
    /// Local H.265 -> JPEG transcode quality (`60..=98`, default `90`).
    pub video_jpeg_quality: u8,
    /// Local display JPEG target frame rate (`10..=60`, default `30`).
    pub video_target_fps: u8,
    pub roll_neutral: u8,
    pub height_neutral: u8,
    pub zigzag_robot_status: bool,
    pub record_dir: PathBuf,
    pub tts: TtsConfig,
    pub asr_url: Option<String>,
    pub asr_api_key: Option<String>,
    pub asr_model: String,
    pub debug_token: Option<String>,
    pub guardian_token: Option<String>,
    /// Initial loadable localization module (`wheel_eskf`, `wheel_kinematic`, `external`, `none`).
    pub odom_module: String,
    /// Optional SDK-side suppression of Beni's onboard biological/lifelike idle behaviors
    /// (auto Camera/Manual on connect, neutral 50 Hz keepalive, anti-Pet-mode fallback).
    pub suppress_onboard_ego: bool,
    /// Optional expressive whole-body speaking groove (gentle in-place torso wiggle, body roll,
    /// leg height bounce, and head nod/sway while speaking aloud in standing Camera/Manual mode).
    pub speech_body_sway: bool,
    /// Default-on silent action-observation loop: execute motion/navigation checks quietly and
    /// reply with a brief natural acknowledgment unless the user asked about the scene or action failed.
    pub silent_action_loop: bool,
    /// Authoritative user call-name for the robot (default `"Beni"`), persisted in `secrets/control_config.json`.
    pub robot_name: String,
    /// Path to editable `SOUL.md` persona file (defaults to `./SOUL.md` or `BENI_SOUL_PATH`).
    pub soul_path: PathBuf,
    /// Optional JSON file persisting runtime control preferences (`secrets/control_config.json`).
    pub control_config_path: PathBuf,
    /// HTTP bind host (default `0.0.0.0` so iPhone/iPad on the same LAN can connect out of the box).
    pub bind_host: String,
    /// HTTP listen port (default `8765`).
    pub bind_port: u16,
}

impl DaemonConfig {
    /// Create a daemon configuration anchored inside an explicit writable sandbox directory
    /// (used by embedded iOS/Android hosts so nothing reads or writes relative to CWD).
    pub fn for_data_dir(data_dir: &std::path::Path) -> Self {
        #[cfg(feature = "builtin-odom")]
        let default_odom = beni_odom::DEFAULT_ODOM_MODULE.to_string();
        #[cfg(not(feature = "builtin-odom"))]
        let default_odom = "none".to_string();
        let control_config_path = data_dir.join("secrets/control_config.json");
        let saved_control = std::fs::read_to_string(&control_config_path)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok());
        let enable_stereo = saved_control
            .as_ref()
            .and_then(|v| v.get("enable_stereo").and_then(Value::as_bool))
            .unwrap_or(true);
        let stereo_on_demand = saved_control
            .as_ref()
            .and_then(|v| v.get("stereo_on_demand").and_then(Value::as_bool))
            .unwrap_or(true);
        let video_bitrate_kbps = saved_control
            .as_ref()
            .and_then(|v| v.get("video_bitrate_kbps").and_then(Value::as_u64))
            .and_then(|n| normalize_target_bitrate_kbps(Some(n as u32)))
            .unwrap_or(0);
        let video_jpeg_quality = saved_control
            .as_ref()
            .and_then(|v| v.get("video_jpeg_quality").and_then(Value::as_u64))
            .map(|n| clamp_jpeg_quality(n as u8))
            .unwrap_or(DEFAULT_VIDEO_JPEG_QUALITY);
        let video_target_fps = saved_control
            .as_ref()
            .and_then(|v| v.get("video_target_fps").and_then(Value::as_u64))
            .map(|n| clamp_target_fps(n as u8))
            .unwrap_or(DEFAULT_VIDEO_TARGET_FPS);
        let suppress_onboard_ego = saved_control
            .as_ref()
            .and_then(|v| v.get("suppress_onboard_ego").and_then(Value::as_bool))
            .unwrap_or(true);
        let speech_body_sway = saved_control
            .as_ref()
            .and_then(|v| v.get("speech_body_sway").and_then(Value::as_bool))
            .unwrap_or(true);
        let silent_action_loop = saved_control
            .as_ref()
            .and_then(|v| v.get("silent_action_loop").and_then(Value::as_bool))
            .unwrap_or(true);
        let robot_name = saved_control
            .as_ref()
            .and_then(|v| v.get("robot_name").and_then(Value::as_str))
            .map(normalize_robot_name)
            .unwrap_or_else(|| DEFAULT_ROBOT_NAME.to_string());
        Self {
            companion_mode: true,
            enable_stereo,
            stereo_on_demand,
            video_bitrate_kbps,
            video_jpeg_quality,
            video_target_fps,
            roll_neutral: DEFAULT_ROLL_NEUTRAL,
            height_neutral: DEFAULT_HEIGHT_NEUTRAL,
            zigzag_robot_status: true,
            record_dir: data_dir.join("captures"),
            tts: TtsConfig::default(),
            asr_url: std::env::var("BENI_ASR_URL").ok(),
            asr_api_key: std::env::var("BENI_ASR_API_KEY")
                .or_else(|_| std::env::var("OPENAI_API_KEY"))
                .ok(),
            asr_model: std::env::var("BENI_ASR_MODEL").unwrap_or_else(|_| "whisper-1".into()),
            debug_token: std::env::var("BENI_DEBUG_TOKEN").ok(),
            guardian_token: std::env::var("BENI_GUARDIAN_TOKEN").ok(),
            odom_module: default_odom,
            suppress_onboard_ego,
            speech_body_sway,
            silent_action_loop,
            robot_name,
            soul_path: data_dir.join("SOUL.md"),
            control_config_path,
            bind_host: "127.0.0.1".into(),
            bind_port: 0,
        }
    }
}

impl Default for DaemonConfig {
    fn default() -> Self {
        #[cfg(feature = "builtin-odom")]
        let default_odom = beni_odom::DEFAULT_ODOM_MODULE.to_string();
        #[cfg(not(feature = "builtin-odom"))]
        let default_odom = "none".to_string();
        let control_config_path = PathBuf::from("secrets/control_config.json");
        let saved_control = std::fs::read_to_string(&control_config_path)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok());
        let enable_stereo = saved_control
            .as_ref()
            .and_then(|v| v.get("enable_stereo").and_then(Value::as_bool))
            .unwrap_or(true);
        let stereo_on_demand = saved_control
            .as_ref()
            .and_then(|v| v.get("stereo_on_demand").and_then(Value::as_bool))
            .unwrap_or(true);
        let video_bitrate_kbps = saved_control
            .as_ref()
            .and_then(|v| v.get("video_bitrate_kbps").and_then(Value::as_u64))
            .and_then(|n| normalize_target_bitrate_kbps(Some(n as u32)))
            .unwrap_or(0);
        let video_jpeg_quality = saved_control
            .as_ref()
            .and_then(|v| v.get("video_jpeg_quality").and_then(Value::as_u64))
            .map(|n| clamp_jpeg_quality(n as u8))
            .unwrap_or(DEFAULT_VIDEO_JPEG_QUALITY);
        let video_target_fps = saved_control
            .as_ref()
            .and_then(|v| v.get("video_target_fps").and_then(Value::as_u64))
            .map(|n| clamp_target_fps(n as u8))
            .unwrap_or(DEFAULT_VIDEO_TARGET_FPS);
        let suppress_onboard_ego = saved_control
            .as_ref()
            .and_then(|v| v.get("suppress_onboard_ego").and_then(Value::as_bool))
            .unwrap_or(true);
        let speech_body_sway = saved_control
            .as_ref()
            .and_then(|v| v.get("speech_body_sway").and_then(Value::as_bool))
            .unwrap_or(true);
        let silent_action_loop = saved_control
            .as_ref()
            .and_then(|v| v.get("silent_action_loop").and_then(Value::as_bool))
            .unwrap_or(true);
        let robot_name = saved_control
            .as_ref()
            .and_then(|v| v.get("robot_name").and_then(Value::as_str))
            .map(normalize_robot_name)
            .unwrap_or_else(|| DEFAULT_ROBOT_NAME.to_string());
        let soul_path = std::env::var("BENI_SOUL_PATH")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("SOUL.md"));
        Self {
            companion_mode: true,
            enable_stereo,
            stereo_on_demand,
            video_bitrate_kbps,
            video_jpeg_quality,
            video_target_fps,
            roll_neutral: DEFAULT_ROLL_NEUTRAL,
            height_neutral: DEFAULT_HEIGHT_NEUTRAL,
            zigzag_robot_status: true,
            record_dir: PathBuf::from("captures"),
            tts: TtsConfig::default(),
            asr_url: std::env::var("BENI_ASR_URL").ok(),
            asr_api_key: std::env::var("BENI_ASR_API_KEY")
                .or_else(|_| std::env::var("OPENAI_API_KEY"))
                .ok(),
            asr_model: std::env::var("BENI_ASR_MODEL").unwrap_or_else(|_| "whisper-1".into()),
            debug_token: std::env::var("BENI_DEBUG_TOKEN").ok(),
            guardian_token: std::env::var("BENI_GUARDIAN_TOKEN").ok(),
            odom_module: default_odom,
            suppress_onboard_ego,
            speech_body_sway,
            silent_action_loop,
            robot_name,
            soul_path,
            control_config_path,
            bind_host: "0.0.0.0".into(),
            bind_port: 8765,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TopicSnapshot {
    pub key: String,
    pub topic: String,
    pub last_rx_ms: u64,
    pub count: u64,
    pub approx_hz: f32,
    pub data: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PacketLogEntry {
    pub ts_ms: u64,
    pub direction: String,
    pub key: String,
    pub seq_num: Option<u32>,
    pub raw_hex: String,
    pub data: Option<Value>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceTranscriptEntry {
    pub id: String,
    pub ts_ms: u64,
    pub role: String, // "child" | "beni" | "guardian" | "system"
    pub text: String,
    pub status: String, // "received" | "speaking" | "spoken" | "interrupted" | "fast_stop"
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VideoMetaState {
    pub main_frames: u64,
    pub stereo_frames: u64,
    pub last_main_ms: Option<u64>,
    pub last_stereo_ms: Option<u64>,
    pub last_sei: Option<StereoSeiMetadata>,
    pub last_main_size: usize,
    pub last_stereo_size: usize,
    #[serde(default)]
    pub main_decoded_frames: u64,
    #[serde(default)]
    pub stereo_decoded_frames: u64,
    #[serde(default)]
    pub last_main_decoded_ms: Option<u64>,
    #[serde(default)]
    pub last_stereo_decoded_ms: Option<u64>,
    /// Rolling incoming H.265 payload bitrate (kbps) on main camera.
    #[serde(default)]
    pub main_bitrate_kbps: u32,
    /// Rolling incoming H.265 payload bitrate (kbps) on stereo camera.
    #[serde(default)]
    pub stereo_bitrate_kbps: u32,
    /// Wire-level RTP ingress bitrate reported by str0m (kbps).
    #[serde(default)]
    pub main_ingress_kbps: u32,
    #[serde(default)]
    pub stereo_ingress_kbps: u32,
    /// Incoming H.265 frame rate (fps) on main & stereo tracks.
    #[serde(default)]
    pub main_fps: f32,
    #[serde(default)]
    pub stereo_fps: f32,
    /// WebRTC packet health counters from str0m.
    #[serde(default)]
    pub main_discontinuities: u64,
    #[serde(default)]
    pub stereo_discontinuities: u64,
    #[serde(default)]
    pub main_loss_pct: f32,
    #[serde(default)]
    pub main_nacks: u64,
    #[serde(default)]
    pub main_plis: u64,
    /// Current active preview stream mask (`0=off, 1=main, 2=stereo, 3=both`).
    #[serde(default)]
    pub active_stream_mask: u8,
    /// Whether the active WebRTC session negotiated the 2nd stereo video track.
    #[serde(default)]
    pub stereo_negotiated: bool,
    /// Effective video settings mirrored in `/api/state` for instant HUD rendering.
    #[serde(default)]
    pub target_bitrate_kbps: u32,
    #[serde(default)]
    pub remb_kbps: u32,
    #[serde(default)]
    pub jpeg_quality: u8,
    #[serde(default)]
    pub target_fps: u8,
    #[serde(default)]
    pub stereo_on_demand: bool,
    #[serde(default)]
    pub enable_stereo: bool,
}

#[derive(Debug, Clone)]
pub struct ManualIntent {
    pub forward: f32,     // -1.0 .. 1.0
    pub turn: f32,        // -1.0 .. 1.0
    pub gimbal_yaw: f32,  // -1.0 .. 1.0
    pub pitch: f32,       // -1.0 .. 1.0
    pub jump: bool,       // only active when companion_mode == false
    pub boost: bool,      // high-speed (>1m/s) only active when companion_mode == false
    pub updated_at: Instant,
}

#[derive(Debug, Clone)]
pub struct ActiveMotionCurve {
    pub kind: String,
    pub started_at: Instant,
    pub duration: Duration,
    pub forward: f32,
    pub turn: f32,
    pub gimbal_yaw: f32,
    pub pitch: f32,
}

/// High-priority transient light-language cues rendered briefly on top of the active LED state
/// (both automatic presets and user-locked custom colors), then seamlessly restoring it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LedCueKind {
    /// Crisp cyan-white double-pulse welcome bloom when Beni is woken up.
    Wake,
    /// Crisp warm-amber double-blink inward sweep when Beni's speech is interrupted.
    BargeIn,
}

impl LedCueKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Wake => "wake",
            Self::BargeIn => "barge_in",
        }
    }

    pub fn duration(self) -> Duration {
        match self {
            Self::Wake => Duration::from_millis(850),
            Self::BargeIn => Duration::from_millis(750),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct LedCueOverlay {
    kind: LedCueKind,
    started_at: Instant,
    duration: Duration,
}

/// Cross-component signal broadcast from `BeniCore` to `StreamingManager` on stop or manual takeover.
#[derive(Debug, Clone)]
pub enum StreamSignal {
    Stopped { by: String, reason: String },
    UserYield { source: String },
}

/// Gate controlling whether the 50 Hz joystick mixer may apply an active streaming motion lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamingGateState {
    Open,
    SoftPaused,
    Yielded,
}

/// Global odom-frame target tracked at 50 Hz by the joystick mixer (`BENI-55`).
/// Coordinates follow ROS REP-103 (`+x` fwd at yaw=0, `+y` left, `+yaw` CCW/left).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StreamOdomTarget {
    Waypoint {
        x: f64,
        y: f64,
        #[serde(skip_serializing_if = "Option::is_none")]
        yaw_deg: Option<f64>,
        #[serde(default)]
        pos_reached: bool,
    },
    Heading {
        yaw_deg: f64,
    },
}

/// Short-lived motion lease written by the Rust streaming sub-loop and renewed only by
/// fresh valid model output lines. When `target` is `Some`, the 50 Hz joystick mixer runs
/// a closed-loop odom tracker and writes the live normalized `forward`/`turn` back each tick.
#[derive(Debug, Clone)]
pub struct StreamMotionLease {
    pub task_id: String,
    pub body_epoch: u64,
    pub task_epoch: u64,
    pub forward: f32,
    pub turn: f32,
    pub gimbal_yaw: f32,
    pub pitch: f32,
    pub speed_scale: f32,
    pub expires_at: Instant,
    pub ramp_down_ms: u64,
    pub target: Option<StreamOdomTarget>,
}

/// Public snapshot of the active streaming lease for live Dashboard monitoring.
#[derive(Debug, Clone, Serialize)]
pub struct StreamLeaseSnapshot {
    pub forward: f32,
    pub turn: f32,
    pub gimbal_yaw: f32,
    pub pitch: f32,
    pub speed_scale: f32,
    pub remaining_ms: u64,
    pub ramp_down_ms: u64,
    pub gate: StreamingGateState,
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<StreamOdomTarget>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dist_m: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub yaw_err_deg: Option<f64>,
}

#[derive(Debug, Clone)]
struct JoystickControlState {
    tx_armed: bool,
    islock_synced: bool,
    islock: u8,
    ispause: u8,
    nav_flag: u8,
    max_speed: u8,
    target_height: u8,
    jump_until: Option<Instant>,
    manual_intent: Option<ManualIntent>,
    stream_lease: Option<StreamMotionLease>,
    stream_gate: StreamingGateState,
    stream_last_axes: [f32; 4],
    stream_ramp_start: Option<Instant>,
    stream_ramp_ms: u64,
    motion_curve: Option<ActiveMotionCurve>,
    speech_sway_env: f32,
    speech_sway_phase: f32,
    speech_sway_rms_ema: f32,
    last_packed_u64: u64,
    tx_count: u64,
}

impl Default for JoystickControlState {
    fn default() -> Self {
        Self {
            tx_armed: false,
            islock_synced: false,
            islock: 1, // SAFE default: folded/locked until synced or explicitly stood up
            ispause: 0,
            nav_flag: 1, // Obstacle avoidance ON
            max_speed: 0, // Slow speed by default
            target_height: 15, // Standard standing neutral height (0..=31; 3 = low crouch)
            jump_until: None,
            manual_intent: None,
            stream_lease: None,
            stream_gate: StreamingGateState::Open,
            stream_last_axes: [0.0; 4],
            stream_ramp_start: None,
            stream_ramp_ms: 250,
            motion_curve: None,
            speech_sway_env: 0.0,
            speech_sway_phase: 0.0,
            speech_sway_rms_ema: 0.35,
            last_packed_u64: JoystickFrame::default().pack(),
            tx_count: 0,
        }
    }
}

struct GoalRecord {
    goal: BodyGoal,
    owner_client: String,
    on_owner_disconnect: OnOwnerDisconnectPolicy,
    cancelled: Arc<AtomicBool>,
    done_notify: Arc<Notify>,
}

struct WatchRecord {
    spec: WatchSpec,
    owner_client: String,
    created_at_ms: u64,
    matched_since_ms: Option<u64>,
    fired: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DashboardSnapshot {
    pub instance_id: String,
    pub companion_mode: bool,
    pub unlocked_t2: bool,
    pub unlocked_t3: bool,
    pub body_state: BodyState,
    pub connection: ConnectionTimeline,
    pub audio: AudioLeaseStatus,
    pub tx_scheduler: TxSchedulerStats,
    pub joystick: Value,
    pub led: Value,
    pub video: VideoMetaState,
    pub odometry: OdomEstimate,
    pub odom_config: OdomConfig,
    pub active_odom_module: LocalizationModuleInfo,
    pub odom_modules: Vec<LocalizationModuleInfo>,
    pub hms_faults: Vec<ActiveFault>,
    pub hms_synced: bool,
    pub topics: HashMap<String, TopicSnapshot>,
    pub observed_count: usize,
    pub total_registry_topics: usize,
    pub undocumented_keys: HashMap<String, (u64, usize)>,
    pub transcript: Vec<VoiceTranscriptEntry>,
    pub recent_packets: Vec<PacketLogEntry>,
    pub capture_active: Option<String>,
}

pub struct BeniCore {
    pub instance_id: String,
    pub config: RwLock<DaemonConfig>,
    pub registry: TopicRegistry,
    pub audio: Arc<AudioEngine>,
    pub kws: Arc<beni_kws::KwsEngine>,
    pub gatekeeper: Arc<crate::gatekeeper::GatekeeperManager>,
    session: RwLock<Option<Arc<BeniClientSession>>>,
    timeline: RwLock<ConnectionTimeline>,
    tx_scheduler: tokio::sync::Mutex<TxScheduler>,
    odometry: tokio::sync::Mutex<LocalizationHost>,
    imu_diag: tokio::sync::Mutex<crate::imu_diag::ImuDiagnostics>,
    localization_kind: std::sync::RwLock<LocalizationKind>,
    hms: RwLock<HmsSyncState>,
    mode: RwLock<BodyMode>,
    pause_info: RwLock<Option<BodyPauseInfo>>,
    fault_info: RwLock<Option<BodyFaultInfo>>,
    epoch: AtomicU64,
    event_seq: AtomicU64,
    event_history: tokio::sync::Mutex<VecDeque<BodyEvent>>,
    event_tx: broadcast::Sender<BodyEvent>,
    ws_tx: broadcast::Sender<Value>,
    goals: RwLock<HashMap<String, Arc<tokio::sync::Mutex<GoalRecord>>>>,
    watches: RwLock<HashMap<String, WatchRecord>>,
    joystick: tokio::sync::Mutex<JoystickControlState>,
    led_preset: RwLock<String>,
    led_pixels: RwLock<[u32; 14]>,
    led_user_locked: AtomicBool,
    led_seq: AtomicU32,
    led_cue: RwLock<Option<LedCueOverlay>>,
    latest_topics: RwLock<HashMap<String, TopicSnapshot>>,
    observed_topics: RwLock<HashSet<String>>,
    undocumented_keys: RwLock<HashMap<String, (u64, usize)>>,
    packet_log: RwLock<VecDeque<PacketLogEntry>>,
    capture_file: tokio::sync::Mutex<Option<(String, tokio::fs::File)>>,
    video_meta: RwLock<VideoMetaState>,
    pub video_decoder: Arc<VideoDecoderHub>,
    transcript: RwLock<VecDeque<VoiceTranscriptEntry>>,
    unlocked_t2: AtomicBool,
    unlocked_t3: AtomicBool,
    active_session_tasks: tokio::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>,
    uds_clients: RwLock<HashMap<String, ClientRole>>,
    omni: RwLock<Option<Arc<OmniRealtimeManager>>>,
    last_auto_manual_ms: AtomicU64,
    stream_signal_tx: broadcast::Sender<StreamSignal>,
    stream_motion_active: AtomicBool,
    streaming_exclusive: AtomicBool,
    stream_task_goal_id: tokio::sync::Mutex<Option<String>>,
}

impl BeniCore {
    pub fn new(config: DaemonConfig) -> Arc<Self> {
        Self::with_gatekeeper(config, crate::gatekeeper::GatekeeperManager::new())
    }

    pub fn with_gatekeeper(
        config: DaemonConfig,
        gatekeeper: Arc<crate::gatekeeper::GatekeeperManager>,
    ) -> Arc<Self> {
        let audio = AudioEngine::new(config.tts.clone());
        let kws = beni_kws::KwsEngine::load_auto(None);
        let (event_tx, _) = broadcast::channel::<BodyEvent>(512);
        let (ws_tx, _) = broadcast::channel::<Value>(512);
        let (stream_signal_tx, _) = broadcast::channel::<StreamSignal>(64);
        let registry = TopicRegistry::default_global().clone();
        let mut odom_host = LocalizationHost::new();
        #[cfg(feature = "builtin-odom")]
        beni_odom::register_builtin_modules(&mut odom_host);
        let initial_info = match odom_host.load(&config.odom_module) {
            Ok(info) => {
                info!(module = %info.id, kind = ?info.kind, "Loaded localization module");
                info
            }
            Err(err) => {
                tracing::warn!(%err, "Falling back to unloaded localization module `none`");
                odom_host.unload()
            }
        };
        let initial_kind = initial_info.kind;
        let initial_video_q = config.video_jpeg_quality;
        let initial_video_fps = config.video_target_fps;

        let core = Arc::new(Self {
            instance_id: format!("beni-{}", uuid::Uuid::new_v4().simple()),
            config: RwLock::new(config),
            registry,
            audio,
            kws,
            gatekeeper,
            session: RwLock::new(None),
            timeline: RwLock::new(ConnectionTimeline {
                stage: Some(ConnectionStage::Disconnected),
                ..Default::default()
            }),
            tx_scheduler: tokio::sync::Mutex::new(TxScheduler::default()),
            odometry: tokio::sync::Mutex::new(odom_host),
            imu_diag: tokio::sync::Mutex::new(crate::imu_diag::ImuDiagnostics::new()),
            localization_kind: std::sync::RwLock::new(initial_kind),
            hms: RwLock::new(HmsSyncState::default()),
            mode: RwLock::new(BodyMode::Ready),
            pause_info: RwLock::new(None),
            fault_info: RwLock::new(None),
            epoch: AtomicU64::new(1),
            event_seq: AtomicU64::new(0),
            event_history: tokio::sync::Mutex::new(VecDeque::with_capacity(512)),
            event_tx,
            ws_tx,
            goals: RwLock::new(HashMap::new()),
            watches: RwLock::new(HashMap::new()),
            joystick: tokio::sync::Mutex::new(JoystickControlState::default()),
            led_preset: RwLock::new("idle_breath".into()),
            led_pixels: RwLock::new([0u32; 14]),
            led_user_locked: AtomicBool::new(false),
            led_seq: AtomicU32::new(0),
            led_cue: RwLock::new(None),
            latest_topics: RwLock::new(HashMap::new()),
            observed_topics: RwLock::new(HashSet::new()),
            undocumented_keys: RwLock::new(HashMap::new()),
            packet_log: RwLock::new(VecDeque::with_capacity(300)),
            capture_file: tokio::sync::Mutex::new(None),
            video_meta: RwLock::new(VideoMetaState::default()),
            video_decoder: Arc::new(VideoDecoderHub::with_params(
                initial_video_q,
                initial_video_fps,
            )),
            transcript: RwLock::new(VecDeque::with_capacity(120)),
            unlocked_t2: AtomicBool::new(false),
            unlocked_t3: AtomicBool::new(false),
            active_session_tasks: tokio::sync::Mutex::new(Vec::new()),
            uds_clients: RwLock::new(HashMap::new()),
            omni: RwLock::new(None),
            last_auto_manual_ms: AtomicU64::new(0),
            stream_signal_tx,
            stream_motion_active: AtomicBool::new(false),
            streaming_exclusive: AtomicBool::new(false),
            stream_task_goal_id: tokio::sync::Mutex::new(None),
        });

        core.spawn_background_loops();
        core
    }

    pub async fn attach_omni(&self, omni: Arc<OmniRealtimeManager>) {
        let robot_name = self.robot_name().await;
        omni.set_robot_name(&robot_name).await;
        let cfg = omni.snapshot_config().await;
        self.audio.set_volume_pct(cfg.speaker_volume);
        self.audio.set_use_system_tts(cfg.tts_provider == "system");
        self.audio.set_use_system_asr(cfg.asr_provider == "system");
        self.audio.attach_omni(omni.clone()).await;
        *self.omni.write().await = Some(omni);
    }

    pub async fn omni_manager(&self) -> Option<Arc<OmniRealtimeManager>> {
        self.omni.read().await.clone()
    }

    pub async fn record_agent_spoken(&self, text: &str) {
        self.push_transcript("beni", text, "spoken").await;
        self.gatekeeper.note_main_turn("beni", None, text).await;
    }

    pub fn broadcast_ws(&self, payload: Value) {
        let _ = self.ws_tx.send(payload);
    }

    pub fn body_epoch(&self) -> u64 {
        self.epoch.load(Ordering::Relaxed)
    }

    pub fn subscribe_stream_signals(&self) -> broadcast::Receiver<StreamSignal> {
        self.stream_signal_tx.subscribe()
    }

    pub fn has_active_stream_motion(&self) -> bool {
        self.stream_motion_active.load(Ordering::Relaxed)
    }

    /// When true, streaming mode owns voice/chat/motion exclusively and DSH Agent mode is disabled.
    pub fn set_streaming_exclusive(&self, enabled: bool) {
        self.streaming_exclusive.store(enabled, Ordering::Relaxed);
    }

    pub fn is_streaming_exclusive(&self) -> bool {
        self.streaming_exclusive.load(Ordering::Relaxed)
    }

    /// Cancel any in-flight DSH agent speech, motion curves, and non-streaming body goals when
    /// entering exclusive streaming mode (without locking into `BodyMode::Paused`).
    pub async fn stop_agent_activity_for_streaming(&self) {
        let _ = self.audio.cancel(None).await;
        self.audio.clear_recent_speaking();
        {
            let mut j = self.joystick.lock().await;
            j.motion_curve = None;
        }
        let goal_arcs: Vec<Arc<tokio::sync::Mutex<GoalRecord>>> =
            self.goals.read().await.values().cloned().collect();
        for g_arc in goal_arcs {
            let mut g = g_arc.lock().await;
            if g.goal.skill != "stream_task"
                && matches!(g.goal.status, GoalStatus::Accepted | GoalStatus::Running)
            {
                g.cancelled.store(true, Ordering::Relaxed);
                g.goal.status = GoalStatus::Preempted;
                g.goal.error = Some("Preempted by exclusive streaming mode".into());
                g.done_notify.notify_waiters();
            }
        }
    }

    pub async fn stream_lease_snapshot(&self) -> Option<StreamLeaseSnapshot> {
        let odom = self.odometry.lock().await.estimate();
        let j = self.joystick.lock().await;
        let now = Instant::now();
        if let Some(ref l) = j.stream_lease {
            let remaining_ms = l.expires_at.saturating_duration_since(now).as_millis() as u64;
            let (dist_m, yaw_err_deg) = l
                .target
                .as_ref()
                .map(|t| stream_target_metrics(t, odom.x, odom.y, odom.yaw))
                .unwrap_or((None, None));
            return Some(StreamLeaseSnapshot {
                forward: l.forward,
                turn: l.turn,
                gimbal_yaw: l.gimbal_yaw,
                pitch: l.pitch,
                speed_scale: l.speed_scale,
                remaining_ms,
                ramp_down_ms: l.ramp_down_ms,
                gate: j.stream_gate,
                mode: if l.target.is_some() { "global" } else { "local" }.into(),
                target: l.target,
                dist_m,
                yaw_err_deg,
            });
        }
        None
    }

    /// Current odometry `(x_m, y_m, yaw_rad)` in REP-103 `odom` frame.
    pub async fn odom_xy_yaw(&self) -> (f64, f64, f64) {
        let odom = self.odometry.lock().await.estimate();
        (odom.x, odom.y, odom.yaw)
    }

    /// Extend an existing live streaming lease (preserving any active global odom target while
    /// keeping `gimbal_yaw` centered). Returns `true` if a live lease was renewed.
    pub async fn renew_stream_lease_if_active(
        &self,
        task_id: &str,
        body_epoch: u64,
        task_epoch: u64,
        local_ttl: Duration,
        global_min_ttl: Duration,
    ) -> bool {
        if self.body_epoch() != body_epoch || *self.mode.read().await != BodyMode::Ready {
            return false;
        }
        let mut j = self.joystick.lock().await;
        if j.stream_gate != StreamingGateState::Open {
            return false;
        }
        let now = Instant::now();
        if let Some(ref mut lease) = j.stream_lease {
            if lease.task_id == task_id
                && lease.body_epoch == body_epoch
                && lease.task_epoch == task_epoch
                && now <= lease.expires_at
            {
                let ttl = if lease.target.is_some() {
                    local_ttl.max(global_min_ttl)
                } else {
                    local_ttl
                };
                lease.gimbal_yaw = 0.0;
                lease.expires_at = lease.expires_at.max(now + ttl);
                j.stream_ramp_start = None;
                self.stream_motion_active.store(true, Ordering::Relaxed);
                return true;
            }
        }
        false
    }

    pub async fn is_connected(&self) -> bool {
        self.current_session().await.is_some()
    }

    pub async fn body_mode(&self) -> BodyMode {
        *self.mode.read().await
    }

    /// Apply or renew a streaming motion lease if `body_epoch` matches and gate is open.
    pub async fn apply_stream_lease(&self, lease: StreamMotionLease) -> bool {
        if self.body_epoch() != lease.body_epoch || *self.mode.read().await != BodyMode::Ready {
            return false;
        }
        let mut j = self.joystick.lock().await;
        if j.stream_gate != StreamingGateState::Open {
            return false;
        }
        j.tx_armed = true;
        j.stream_ramp_ms = lease.ramp_down_ms.max(40);
        j.stream_ramp_start = None;
        j.stream_lease = Some(lease);
        self.stream_motion_active.store(true, Ordering::Relaxed);
        true
    }

    pub async fn set_stream_gate(&self, gate: StreamingGateState, clear_lease: bool) {
        let mut j = self.joystick.lock().await;
        j.stream_gate = gate;
        if clear_lease {
            j.stream_lease = None;
        }
        if gate == StreamingGateState::Yielded {
            j.stream_last_axes = [0.0; 4];
            j.stream_ramp_start = None;
        } else if gate == StreamingGateState::SoftPaused {
            if j.stream_last_axes.iter().any(|a| a.abs() > 0.005) {
                j.stream_ramp_start.get_or_insert_with(Instant::now);
            }
        } else {
            j.stream_ramp_start = None;
        }
        let active = j.stream_lease.is_some() || j.stream_ramp_start.is_some();
        self.stream_motion_active.store(active, Ordering::Relaxed);
    }

    pub async fn clear_stream_lease(&self, immediate: bool) {
        let mut j = self.joystick.lock().await;
        j.stream_lease = None;
        if immediate || j.stream_last_axes.iter().all(|a| a.abs() <= 0.005) {
            j.stream_last_axes = [0.0; 4];
            j.stream_ramp_start = None;
        } else {
            j.stream_ramp_start.get_or_insert_with(Instant::now);
        }
        let active = j.stream_ramp_start.is_some();
        self.stream_motion_active.store(active, Ordering::Relaxed);
    }

    pub async fn trigger_stream_yield(&self, source: &str) {
        let had_stream = {
            let mut j = self.joystick.lock().await;
            let had = j.stream_lease.is_some()
                || j.stream_ramp_start.is_some()
                || self.stream_motion_active.load(Ordering::Relaxed);
            j.stream_lease = None;
            j.stream_gate = StreamingGateState::Yielded;
            j.stream_last_axes = [0.0; 4];
            j.stream_ramp_start = None;
            self.stream_motion_active.store(false, Ordering::Relaxed);
            had
        };
        let has_goal = self.stream_task_goal_id.lock().await.is_some();
        if had_stream || has_goal {
            let _ = self.stream_signal_tx.send(StreamSignal::UserYield {
                source: source.to_string(),
            });
        }
    }

    /// Register or clear a synthetic `stream_task` goal holding `["base", "gimbal"]` so
    /// `body_state.active_goals`, `robot_is_moving()`, and resource preemption stay coherent.
    pub async fn set_stream_task_goal(&self, task_id: Option<&str>) {
        let mut slot = self.stream_task_goal_id.lock().await;
        if let Some(prev_id) = slot.take() {
            if let Some(rec) = self.goals.write().await.remove(&prev_id) {
                let mut g = rec.lock().await;
                g.cancelled.store(true, Ordering::Relaxed);
                if matches!(g.goal.status, GoalStatus::Accepted | GoalStatus::Running) {
                    g.goal.status = GoalStatus::Succeeded;
                }
                g.done_notify.notify_waiters();
            }
        }
        if let Some(tid) = task_id {
            let goal_id = format!("stream-{tid}");
            let goal = BodyGoal {
                id: goal_id.clone(),
                skill: "stream_task".into(),
                params: json!({ "task_id": tid }),
                resources: vec!["base".into(), "gimbal".into()],
                epoch: self.body_epoch(),
                deadline_ms: None,
                status: GoalStatus::Running,
                result: None,
                error: None,
            };
            let rec = Arc::new(tokio::sync::Mutex::new(GoalRecord {
                goal,
                owner_client: "beni-streaming".into(),
                on_owner_disconnect: OnOwnerDisconnectPolicy::Hold,
                cancelled: Arc::new(AtomicBool::new(false)),
                done_notify: Arc::new(Notify::new()),
            }));
            self.goals.write().await.insert(goal_id.clone(), rec);
            *slot = Some(goal_id);
        }
    }

    /// Play a non-blocking gesture curve on the 50 Hz joystick mixer (used by streaming `gesture`).
    pub async fn trigger_gesture_curve(&self, kind: &str, duration_ms: u64) {
        let mut j = self.joystick.lock().await;
        j.tx_armed = true;
        j.stream_lease = None;
        j.stream_last_axes = [0.0; 4];
        j.stream_ramp_start = None;
        self.stream_motion_active.store(false, Ordering::Relaxed);
        j.motion_curve = Some(ActiveMotionCurve {
            kind: kind.to_string(),
            started_at: Instant::now(),
            duration: Duration::from_millis(duration_ms.clamp(300, 4000)),
            forward: 0.0,
            turn: 0.0,
            gimbal_yaw: 0.0,
            pitch: 0.0,
        });
    }

    /// Ensure the main camera H.265 preview is requested using protocol v1 (beta firmware rejects v2).
    pub async fn ensure_main_preview_v1(&self) -> Result<()> {
        if self.current_session().await.is_none() {
            return Ok(());
        }
        let _ = self.set_preview(1, true, 1).await?;
        Ok(())
    }

    /// Compact telemetry snapshot for the streaming sub-loop prompt builder (no heavy payloads).
    pub async fn streaming_telemetry_snapshot(&self) -> Value {
        let topics = self.latest_topics.read().await;
        let rstat = topics.get("device/status/robot/status").map(|s| &s.data);
        let sched = topics.get("device/status/scheduler/status").map(|s| &s.data);
        let pmu = topics.get("device/status/pmu/osd_status").map(|s| &s.data);
        let targets = topics.get("device/status/tracking/target_info").map(|s| &s.data);
        let track = topics.get("device/status/tracking/status").map(|s| &s.data);
        let sbatch = topics.get("device/data/robot/sdk_sensor_batch").map(|s| &s.data);
        let odom = self.odometry.lock().await.estimate();
        let connected = self.current_session().await.is_some();
        let mode = *self.mode.read().await;
        let (islock_joy, lease_summary) = {
            let j = self.joystick.lock().await;
            let ls = j.stream_lease.as_ref().map(|l| {
                let (dist_m, yaw_err_deg) = l
                    .target
                    .as_ref()
                    .map(|t| stream_target_metrics(t, odom.x, odom.y, odom.yaw))
                    .unwrap_or((None, None));
                let mut obj = json!({
                    "f": (l.forward * 100.0).round() / 100.0,
                    "t": (l.turn * 100.0).round() / 100.0,
                    "g": (l.gimbal_yaw * 100.0).round() / 100.0,
                    "p": (l.pitch * 100.0).round() / 100.0,
                    "mode": if l.target.is_some() { "global" } else { "local" },
                });
                if let Some(t) = l.target {
                    obj["target"] = json!(t);
                    if let Some(d) = dist_m {
                        obj["dist_m"] = json!(d);
                    }
                    if let Some(e) = yaw_err_deg {
                        obj["yaw_err_deg"] = json!(e);
                    }
                }
                obj
            });
            (j.islock, ls)
        };
        let is_locked = sched
            .and_then(|d| d.get("is_locked"))
            .and_then(Value::as_u64)
            .unwrap_or(islock_joy as u64);
        json!({
            "connected": connected,
            "mode": format!("{mode:?}").to_lowercase(),
            "is_locked": is_locked,
            "velocity_cms": rstat.and_then(|d| d.get("velocity")).and_then(Value::as_i64).unwrap_or(0),
            "pitch_01deg": rstat.and_then(|d| d.get("pitch_angle")).and_then(Value::as_i64).unwrap_or(0),
            "gimbal_01deg": rstat.and_then(|d| d.get("gimbal_angle")).and_then(Value::as_i64).unwrap_or(0),
            "gimbal_rel_deg": sbatch.and_then(Value::as_object).and_then(extract_gimbal_rel_deg),
            "obstacle_cm": rstat.and_then(|d| d.get("obstacle_dis")).and_then(Value::as_u64),
            "battery_soc": pmu.and_then(|d| d.get("soc")).and_then(Value::as_u64),
            "odom_x": odom.x,
            "odom_y": odom.y,
            "odom_yaw_deg": odom.yaw.to_degrees(),
            "odom_dist_m": odom.distance_traveled_m,
            "tracking_status": track.and_then(|d| d.get("status")).and_then(Value::as_u64).unwrap_or(0),
            "targets": targets.and_then(|d| d.get("targets").or_else(|| d.get("target_list"))).cloned().unwrap_or(json!([])),
            "lease": lease_summary,
            "speaking": self.audio.is_speaking(),
        })
    }

    fn spawn_background_loops(self: &Arc<Self>) {
        // 1. 50 Hz Single-Writer Joystick Mixer Loop
        let core_joy = self.clone();
        tokio::spawn(async move {
            let mut iv = tokio::time::interval(Duration::from_millis(20));
            loop {
                iv.tick().await;
                core_joy.tick_joystick_50hz().await;
            }
        });

        // 2. 15 Hz LED RGBW Engine Loop (gated through TxScheduler)
        let core_led = self.clone();
        tokio::spawn(async move {
            let mut iv = tokio::time::interval(Duration::from_millis(66));
            let mut phase = 0.0f32;
            loop {
                iv.tick().await;
                phase = (phase + 0.14) % (std::f32::consts::TAU);
                core_led.tick_led_engine(phase).await;
            }
        });

        // 3. 1 Hz Housekeeping Loop (audio idle close, watches, decoder-stall PLI, ping RTT, WS snapshot heartbeat)
        let core_hk = self.clone();
        tokio::spawn(async move {
            let mut iv = tokio::time::interval(Duration::from_secs(1));
            let mut tick_count = 0u64;
            let mut last_stall_pli_main = 0u64;
            let mut last_stall_pli_stereo = 0u64;
            loop {
                iv.tick().await;
                tick_count += 1;
                let sess = core_hk.session.read().await.clone();
                core_hk.audio.check_idle_timeout(sess.as_deref()).await;
                core_hk.evaluate_watches().await;

                // Video decoder-stall PLI watchdog: if raw H.265 AUs are actively arriving
                // but decoded JPEG output has stalled for >= 2.5s (e.g. VideoToolbox session
                // reset after Wi-Fi loss or iOS foreground resume), automatically send RTCP PLI!
                if let Some(ref s) = sess {
                    let vm = core_hk.video_meta.read().await.clone();
                    let now = now_ms();
                    if vm
                        .last_main_ms
                        .is_some_and(|raw_ms| now.saturating_sub(raw_ms) <= 2_500)
                    {
                        let dec_stale = core_hk
                            .video_decoder
                            .last_decoded_ms(VideoTrackKind::Main)
                            .is_none_or(|d| now.saturating_sub(d) >= 2_500);
                        if dec_stale && now.saturating_sub(last_stall_pli_main) >= 2_000 {
                            last_stall_pli_main = now;
                            tracing::warn!(
                                raw_frames = vm.main_frames,
                                decoded_frames = core_hk.video_decoder.decoded_count(VideoTrackKind::Main),
                                "Main video decoder stall detected; requesting RTCP PLI keyframe"
                            );
                            s.request_keyframe(VideoTrackKind::Main).await;
                        }
                    }
                    if vm
                        .last_stereo_ms
                        .is_some_and(|raw_ms| now.saturating_sub(raw_ms) <= 2_500)
                    {
                        let dec_stale = core_hk
                            .video_decoder
                            .last_decoded_ms(VideoTrackKind::Stereo)
                            .is_none_or(|d| now.saturating_sub(d) >= 2_500);
                        if dec_stale && now.saturating_sub(last_stall_pli_stereo) >= 2_000 {
                            last_stall_pli_stereo = now;
                            tracing::warn!(
                                raw_frames = vm.stereo_frames,
                                decoded_frames = core_hk.video_decoder.decoded_count(VideoTrackKind::Stereo),
                                "Stereo video decoder stall detected; requesting RTCP PLI keyframe"
                            );
                            s.request_keyframe(VideoTrackKind::Stereo).await;
                        }
                    }
                }

                // Periodic 5s ping RTT measurement for TxScheduler
                if tick_count % 5 == 0 {
                    if let Some(ref s) = sess {
                        let t0 = Instant::now();
                        if s.call_rpc(
                            "/cmd/common/ping_req",
                            &json!({ "ping_data": "hex:4F4D4200000000000000000000000001" }),
                            Some(Duration::from_millis(1200)),
                        )
                        .await
                        .is_ok()
                        {
                            let rtt = t0.elapsed().as_millis() as u64;
                            core_hk.tx_scheduler.lock().await.last_ping_rtt_ms = Some(rtt);
                        }
                    }
                }

                // Broadcast lightweight dashboard tick over WS
                let snap = core_hk.dashboard_snapshot().await;
                let _ = core_hk.ws_tx.send(json!({ "type": "snapshot", "data": snap }));
            }
        });
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<BodyEvent> {
        self.event_tx.subscribe()
    }

    pub fn subscribe_ws(&self) -> broadcast::Receiver<Value> {
        self.ws_tx.subscribe()
    }

    pub async fn events_since(&self, after_seq: u64) -> (Vec<BodyEvent>, bool) {
        let hist = self.event_history.lock().await;
        if let Some(first) = hist.front() {
            if after_seq > 0 && after_seq + 1 < first.seq {
                return (Vec::new(), true); // Gap -> caller emits body.events_lost
            }
        }
        let missed: Vec<BodyEvent> = hist.iter().filter(|e| e.seq > after_seq).cloned().collect();
        (missed, false)
    }

    pub async fn current_session(&self) -> Option<Arc<BeniClientSession>> {
        self.session.read().await.clone()
    }

    pub fn set_unlock_tiers(&self, t2: Option<bool>, t3: Option<bool>) {
        if let Some(v) = t2 {
            self.unlocked_t2.store(v, Ordering::Relaxed);
            if !v {
                self.unlocked_t3.store(false, Ordering::Relaxed);
            }
        }
        if let Some(v) = t3 {
            self.unlocked_t3.store(v, Ordering::Relaxed);
            if v {
                self.unlocked_t2.store(true, Ordering::Relaxed);
            }
        }
    }

    pub async fn set_companion_mode(&self, enabled: bool) {
        self.config.write().await.companion_mode = enabled;
        if enabled {
            let mut j = self.joystick.lock().await;
            j.max_speed = 0;
            j.nav_flag = 1;
        }
    }

    /// Toggle SDK-side suppression of Beni's onboard biological/lifelike idle behaviors
    async fn persist_control_config(&self) {
        let (
            path,
            enable_stereo,
            stereo_on_demand,
            video_bitrate_kbps,
            video_jpeg_quality,
            video_target_fps,
            sup,
            sway,
            silent_loop,
            robot_name,
        ) = {
            let cfg = self.config.read().await;
            (
                cfg.control_config_path.clone(),
                cfg.enable_stereo,
                cfg.stereo_on_demand,
                cfg.video_bitrate_kbps,
                cfg.video_jpeg_quality,
                cfg.video_target_fps,
                cfg.suppress_onboard_ego,
                cfg.speech_body_sway,
                cfg.silent_action_loop,
                cfg.robot_name.clone(),
            )
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let body = json!({
            "enable_stereo": enable_stereo,
            "stereo_on_demand": stereo_on_demand,
            "video_bitrate_kbps": video_bitrate_kbps,
            "video_jpeg_quality": video_jpeg_quality,
            "video_target_fps": video_target_fps,
            "suppress_onboard_ego": sup,
            "speech_body_sway": sway,
            "silent_action_loop": silent_loop,
            "robot_name": robot_name,
        });
        if let Ok(s) = serde_json::to_string_pretty(&body) {
            let _ = std::fs::write(&path, format!("{s}\n"));
        }
    }

    /// Enable or disable dual-track stereo WebRTC negotiation, persisting to `secrets/control_config.json`.
    pub async fn set_enable_stereo(&self, enabled: bool) {
        {
            let mut cfg = self.config.write().await;
            cfg.enable_stereo = enabled;
        }
        self.persist_control_config().await;
    }

    /// Return current persisted + live video settings and telemetry summary.
    pub async fn video_settings_snapshot(&self) -> Value {
        let cfg = self.config.read().await.clone();
        let vm = self.video_meta.read().await.clone();
        let rtc_stats = self.current_session().await.map(|s| s.rtc_stats());
        let cam_status = self
            .latest_topics
            .read()
            .await
            .get("device/status/camera/status")
            .map(|t| t.data.clone());
        let fw_vt_bitrate_kbps = cam_status
            .as_ref()
            .and_then(|d| d.get("vt_bitrate").and_then(Value::as_u64))
            .unwrap_or(0) as u32;
        let fw_vt_width = cam_status
            .as_ref()
            .and_then(|d| d.get("vt_width").and_then(Value::as_u64))
            .unwrap_or(0) as u32;
        let fw_vt_height = cam_status
            .as_ref()
            .and_then(|d| d.get("vt_height").and_then(Value::as_u64))
            .unwrap_or(0) as u32;
        let fw_vt_fps = cam_status
            .as_ref()
            .and_then(|d| d.get("vt_frame_rate").and_then(Value::as_u64))
            .unwrap_or(0) as u32;
        json!({
            "enable_stereo": cfg.enable_stereo,
            "stereo_on_demand": cfg.stereo_on_demand,
            "video_bitrate_kbps": cfg.video_bitrate_kbps,
            "video_jpeg_quality": cfg.video_jpeg_quality,
            "video_target_fps": cfg.video_target_fps,
            "active_stream_mask": vm.active_stream_mask,
            "stereo_negotiated": vm.stereo_negotiated,
            "main_bitrate_kbps": vm.main_bitrate_kbps,
            "stereo_bitrate_kbps": vm.stereo_bitrate_kbps,
            "main_ingress_kbps": rtc_stats.as_ref().map(|r| r.main_ingress_kbps).unwrap_or(0),
            "stereo_ingress_kbps": rtc_stats.as_ref().map(|r| r.stereo_ingress_kbps).unwrap_or(0),
            "main_fps": vm.main_fps,
            "stereo_fps": vm.stereo_fps,
            "main_loss_pct": rtc_stats.as_ref().map(|r| r.main_loss_pct).unwrap_or(0.0),
            "main_discontinuities": rtc_stats.as_ref().map(|r| r.main_discontinuities).unwrap_or(0),
            "remb_kbps": rtc_stats.as_ref().map(|r| r.remb_kbps).unwrap_or(0),
            "firmware_vt_bitrate_kbps": fw_vt_bitrate_kbps,
            "firmware_vt_width": fw_vt_width,
            "firmware_vt_height": fw_vt_height,
            "firmware_vt_fps": fw_vt_fps,
        })
    }

    /// Update video bitrate / JPEG quality / FPS / stereo policy, persisting to `secrets/control_config.json`
    /// and applying immediately to the live WebRTC session & decoder without requiring reconnect where possible.
    pub async fn update_video_settings(
        &self,
        enable_stereo: Option<bool>,
        stereo_on_demand: Option<bool>,
        video_bitrate_kbps: Option<u32>,
        video_jpeg_quality: Option<u8>,
        video_target_fps: Option<u8>,
        stereo_stream_enabled: Option<bool>,
    ) -> Result<Value> {
        let mut sdp_changed = false;
        let (q, fps, target_kbps) = {
            let mut cfg = self.config.write().await;
            if let Some(es) = enable_stereo {
                if cfg.enable_stereo != es {
                    sdp_changed = true;
                }
                cfg.enable_stereo = es;
            }
            if let Some(od) = stereo_on_demand {
                cfg.stereo_on_demand = od;
            }
            if let Some(br) = video_bitrate_kbps {
                let normalized = normalize_target_bitrate_kbps(Some(br)).unwrap_or(0);
                if cfg.video_bitrate_kbps != normalized {
                    sdp_changed = true;
                }
                cfg.video_bitrate_kbps = normalized;
            }
            if let Some(jq) = video_jpeg_quality {
                cfg.video_jpeg_quality = clamp_jpeg_quality(jq);
            }
            if let Some(tf) = video_target_fps {
                cfg.video_target_fps = clamp_target_fps(tf);
            }
            (cfg.video_jpeg_quality, cfg.video_target_fps, cfg.video_bitrate_kbps)
        };

        self.persist_control_config().await;
        self.video_decoder.set_encode_params(q, fps).await;

        let mut live_remb_applied = false;
        let mut live_preview_rsp: Option<Value> = None;
        if let Some(sess) = self.current_session().await {
            if video_bitrate_kbps.is_some() {
                sess.set_target_bitrate_kbps(normalize_target_bitrate_kbps(Some(target_kbps)))
                    .await;
                live_remb_applied = true;
            }
            if let Some(want_stereo) = stereo_stream_enabled {
                let cur_mask = self.video_meta.read().await.active_stream_mask;
                if want_stereo {
                    if cur_mask & 2 == 0 {
                        match self.set_preview(2, true, 3).await {
                            Ok(r) => live_preview_rsp = Some(r),
                            Err(e) => tracing::warn!("Live enable stereo preview failed: {e:#}"),
                        }
                    }
                } else if cur_mask & 2 != 0 || cur_mask == 0 {
                    // Turning off stereo switches cleanly to main-only (v1, stream_mask=1)
                    match self.set_preview(1, true, 1).await {
                        Ok(r) => live_preview_rsp = Some(r),
                        Err(e) => tracing::warn!("Live disable stereo preview failed: {e:#}"),
                    }
                }
            }
        }

        let mut snap = self.video_settings_snapshot().await;
        if let Some(obj) = snap.as_object_mut() {
            obj.insert("live_remb_applied".into(), json!(live_remb_applied));
            obj.insert("reconnect_recommended".into(), json!(sdp_changed && self.current_session().await.is_some()));
            if let Some(r) = live_preview_rsp {
                obj.insert("preview_rsp".into(), r);
            }
        }
        Ok(snap)
    }

    /// Enable or disable SDK-side suppression of Beni's onboard biological/lifelike idle behaviors
    /// (auto Camera/Manual on connect, neutral 50 Hz keepalive, anti-Pet-mode fallback),
    /// persisting the choice to `secrets/control_config.json` and applying immediately if connected.
    pub async fn set_suppress_onboard_ego(&self, enabled: bool) {
        {
            let mut cfg = self.config.write().await;
            cfg.suppress_onboard_ego = enabled;
        }
        self.persist_control_config().await;

        if enabled {
            {
                let mut j = self.joystick.lock().await;
                if j.islock_synced {
                    j.tx_armed = true;
                }
            }
            if self.current_session().await.is_some() {
                let dm = self.preferred_manual_drive_mode();
                if let Ok(rsp) = self.set_mission_mode(1, 0, Some(dm), Some(2)).await {
                    self.last_auto_manual_ms.store(now_ms(), Ordering::Relaxed);
                    info!(?rsp, "Enabled SDK ego suppression -> switched to Camera/Manual");
                }
            }
        } else {
            let paused = *self.mode.read().await == BodyMode::Paused;
            let mut j = self.joystick.lock().await;
            let actively_moving = j
                .manual_intent
                .as_ref()
                .map(|m| m.updated_at.elapsed() <= Duration::from_millis(300))
                .unwrap_or(false)
                || j.motion_curve.is_some();
            if !paused && !actively_moving {
                j.tx_armed = false;
            }
            info!("Disabled SDK ego suppression (neutral 50 Hz keepalive disarmed while idle)");
        }
    }

    /// Enable or disable expressive whole-body speaking groove while Beni speaks aloud,
    /// persisting to `secrets/control_config.json` and applying immediately.
    pub async fn set_speech_body_sway(&self, enabled: bool) {
        {
            let mut cfg = self.config.write().await;
            cfg.speech_body_sway = enabled;
        }
        self.persist_control_config().await;
        if !enabled {
            let mut j = self.joystick.lock().await;
            j.speech_sway_env = 0.0;
        }
        info!(enabled, "Updated speech_body_sway setting");
    }

    /// Enable or disable the default silent action-observation loop (quietly observe & execute
    /// motion commands with minimal natural acknowledgment unless asked or blocked).
    pub async fn set_silent_action_loop(&self, enabled: bool) {
        {
            let mut cfg = self.config.write().await;
            cfg.silent_action_loop = enabled;
        }
        self.persist_control_config().await;
        info!(enabled, "Updated silent_action_loop setting");
    }

    /// Read the active user-facing robot call-name (defaults to `"Beni"`).
    pub async fn robot_name(&self) -> String {
        self.config.read().await.robot_name.clone()
    }

    /// Update the authoritative user-facing robot call-name, persisting to `secrets/control_config.json`
    /// and syncing into the attached `OmniRealtimeManager` (ASR hotword corpus + wake matching).
    pub async fn set_robot_name(&self, name: &str) -> String {
        let normalized = normalize_robot_name(name);
        {
            let mut cfg = self.config.write().await;
            cfg.robot_name = normalized.clone();
        }
        self.persist_control_config().await;
        if let Some(omni) = self.omni_manager().await {
            omni.set_robot_name(&normalized).await;
        }
        info!(robot_name = %normalized, "Updated robot_name setting");
        normalized
    }

    /// Authoritative ASR hotword / contextual bias strings (for Apple Speech `contextualStrings`,
    /// Bailian ASR `corpus.text`, and OpenAI/Whisper `prompt`).
    pub async fn asr_hotwords(&self) -> Vec<String> {
        let name = self.robot_name().await;
        let extra = if let Some(omni) = self.omni_manager().await {
            omni.snapshot_config().await.wake_words
        } else {
            Vec::new()
        };
        expand_robot_name_terms(&name, &extra, 12)
    }

    /// Non-blocking snapshot of ASR hotwords safe to call from C FFI / Tokio callbacks without `block_on`.
    pub fn try_asr_hotwords(&self) -> Vec<String> {
        let name = self
            .config
            .try_read()
            .map(|c| c.robot_name.clone())
            .unwrap_or_else(|_| DEFAULT_ROBOT_NAME.to_string());
        let extra = self
            .omni
            .try_read()
            .ok()
            .and_then(|o| o.as_ref().cloned())
            .map(|o| o.try_wake_words())
            .unwrap_or_default();
        expand_robot_name_terms(&name, &extra, 12)
    }

    /// Read the active `SOUL.md` persona document, call-name, and silent action-loop preference.
    pub async fn read_soul_settings(&self) -> SoulSettingsView {
        let (soul_path, silent_action_loop, robot_name) = {
            let cfg = self.config.read().await;
            (
                cfg.soul_path.clone(),
                cfg.silent_action_loop,
                cfg.robot_name.clone(),
            )
        };
        let resolved = std::fs::canonicalize(&soul_path).unwrap_or_else(|_| {
            if soul_path.is_absolute() {
                soul_path.clone()
            } else {
                std::env::current_dir()
                    .map(|d| d.join(&soul_path))
                    .unwrap_or_else(|_| soul_path.clone())
            }
        });
        let meta = std::fs::metadata(&soul_path).ok();
        let exists = meta.as_ref().map(|m| m.is_file()).unwrap_or(false);
        let updated_at_ms = meta
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64);
        let disk_content = std::fs::read_to_string(&soul_path)
            .ok()
            .filter(|s| !s.trim().is_empty());
        let content = disk_content.unwrap_or_else(|| DEFAULT_SOUL_MD.to_string());
        let is_customized = content.trim() != DEFAULT_SOUL_MD.trim();
        SoulSettingsView {
            path: resolved.display().to_string(),
            exists,
            is_customized,
            robot_name,
            content,
            default_content: DEFAULT_SOUL_MD.to_string(),
            updated_at_ms,
            silent_action_loop,
        }
    }

    /// Save updated `SOUL.md` persona content (or reset to built-in default), `robot_name`,
    /// and/or `silent_action_loop`, writing atomically so DSH, ASR, and KWS hot-reload immediately.
    pub async fn save_soul_settings(
        &self,
        content: Option<String>,
        silent_action_loop: Option<bool>,
        robot_name: Option<String>,
        reset_default: bool,
    ) -> Result<SoulSettingsView> {
        if let Some(silent) = silent_action_loop {
            self.set_silent_action_loop(silent).await;
        }
        if let Some(name) = robot_name {
            self.set_robot_name(&name).await;
        }
        let soul_path = self.config.read().await.soul_path.clone();
        let next_text = if reset_default {
            Some(DEFAULT_SOUL_MD.to_string())
        } else {
            content
        };
        if let Some(raw) = next_text {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                bail!("SOUL.md content cannot be empty");
            }
            if raw.len() > 24_000 {
                bail!("SOUL.md exceeds maximum supported size (24 KB)");
            }
            if let Some(parent) = soul_path.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent)?;
            }
            let normalized = if raw.ends_with('\n') {
                raw
            } else {
                format!("{raw}\n")
            };
            let tmp_path = soul_path.with_extension("md.tmp");
            std::fs::write(&tmp_path, &normalized)?;
            std::fs::rename(&tmp_path, &soul_path)?;
            info!(
                path = %soul_path.display(),
                reset_default,
                bytes = normalized.len(),
                "Saved SOUL.md persona"
            );
        }
        Ok(self.read_soul_settings().await)
    }

    /// Connect to a real Beni robot or M2 Mock Beni robot.
    pub async fn connect(self: &Arc<Self>, creds: BeniCredentials) -> Result<ConnectionTimeline> {
        let had_session = self.session.read().await.is_some();
        self.disconnect().await;

        {
            let mut tl = self.timeline.write().await;
            *tl = ConnectionTimeline {
                stage: Some(ConnectionStage::TlsPsk),
                robot_addr: format!("{}:{}", creds.local_ip, creds.port),
                ..Default::default()
            };
        }

        let cfg = self.config.read().await.clone();
        let opts = ConnectOptions {
            enable_stereo: cfg.enable_stereo,
            target_bitrate_kbps: normalize_target_bitrate_kbps(Some(cfg.video_bitrate_kbps)),
            zigzag_robot_status: cfg.zigzag_robot_status,
            ..Default::default()
        };

        // Beni robot closes TCP 1024 while a WebRTC session is active and re-opens it 1–4 s
        // after the previous peer disconnects. Retry ConnectionRefused cleanly, both on
        // in-process reconnects and on a cold start right after the previous daemon exited
        // (a fresh process has no session yet, but the robot is still re-opening the port).
        let (max_attempts, initial_delay, retry_delay) =
            connect_retry_policy(&creds.local_ip, had_session);
        if !initial_delay.is_zero() {
            tokio::time::sleep(initial_delay).await;
        }
        let mut attempt = 0usize;
        let sess = loop {
            attempt += 1;
            match BeniClientSession::connect_with_timeline(&creds, opts.clone()).await {
                Ok(s) => break Arc::new(s),
                Err((e, failed_tl)) => {
                    let msg = format!("{e:#}");
                    if attempt < max_attempts && is_transient_connect_error(&msg, had_session) {
                        debug!(attempt, max_attempts, error = %msg, "Robot TCP 1024 still reopening after disconnect; retrying...");
                        tokio::time::sleep(retry_delay).await;
                        continue;
                    }
                    *self.timeline.write().await = failed_tl;
                    return Err(e);
                }
            }
        };

        let tl_snap = sess.timeline.read().await.clone();
        *self.timeline.write().await = tl_snap.clone();
        *self.session.write().await = Some(sess.clone());
        self.hms.write().await.reset_for_new_session();
        {
            let mut vm = self.video_meta.write().await;
            vm.stereo_negotiated = cfg.enable_stereo;
            vm.active_stream_mask = 0;
        }

        // Spawn inbound packet & video consumers
        let mut tasks = self.active_session_tasks.lock().await;
        tasks.clear();

        let core_in = self.clone();
        let mut rx_in = sess.subscribe_inbound();
        tasks.push(tokio::spawn(async move {
            loop {
                match rx_in.recv().await {
                    Ok(pkt) => core_in.on_inbound_packet(pkt).await,
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        debug!("Inbound packet subscriber lagged by {n}");
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }));

        let core_vid = self.clone();
        let sess_vid = sess.clone();
        let mut rx_vid = sess.subscribe_video();
        tasks.push(tokio::spawn(async move {
            const RATE_WINDOW_MS: u64 = 2_000;
            let mut main_win: VecDeque<(u64, usize)> = VecDeque::with_capacity(160);
            let mut stereo_win: VecDeque<(u64, usize)> = VecDeque::with_capacity(96);
            let mut main_win_bytes: usize = 0;
            let mut stereo_win_bytes: usize = 0;
            let mut needs_irap_main = false;
            let mut needs_irap_stereo = false;

            loop {
                match rx_vid.recv().await {
                    Ok(au) => {
                        let ts = au.recv_unix_ms;
                        let sz = au.annexb_au.len();
                        let is_irap = contains_hevc_irap(&au.annexb_au);

                        // Update rolling 2s bitrate & incoming FPS counters
                        let (win, sum_bytes, br_kbps, fps) = match au.track {
                            VideoTrackKind::Main => {
                                main_win.push_back((ts, sz));
                                main_win_bytes += sz;
                                while let Some(&(old_ts, old_sz)) = main_win.front() {
                                    if ts.saturating_sub(old_ts) > RATE_WINDOW_MS {
                                        main_win.pop_front();
                                        main_win_bytes = main_win_bytes.saturating_sub(old_sz);
                                    } else {
                                        break;
                                    }
                                }
                                let span_ms = main_win
                                    .front()
                                    .map(|&(f, _)| ts.saturating_sub(f))
                                    .unwrap_or(0)
                                    .max(250);
                                let kbps = if main_win.len() >= 2 {
                                    ((main_win_bytes as u64 * 8) / span_ms).min(u32::MAX as u64) as u32
                                } else {
                                    0
                                };
                                let fps = if main_win.len() >= 2 {
                                    ((main_win.len().saturating_sub(1)) as f32 * 1000.0) / (span_ms as f32)
                                } else {
                                    0.0
                                };
                                (&main_win, main_win_bytes, kbps, fps)
                            }
                            VideoTrackKind::Stereo => {
                                stereo_win.push_back((ts, sz));
                                stereo_win_bytes += sz;
                                while let Some(&(old_ts, old_sz)) = stereo_win.front() {
                                    if ts.saturating_sub(old_ts) > RATE_WINDOW_MS {
                                        stereo_win.pop_front();
                                        stereo_win_bytes = stereo_win_bytes.saturating_sub(old_sz);
                                    } else {
                                        break;
                                    }
                                }
                                let span_ms = stereo_win
                                    .front()
                                    .map(|&(f, _)| ts.saturating_sub(f))
                                    .unwrap_or(0)
                                    .max(250);
                                let kbps = if stereo_win.len() >= 2 {
                                    ((stereo_win_bytes as u64 * 8) / span_ms).min(u32::MAX as u64) as u32
                                } else {
                                    0
                                };
                                let fps = if stereo_win.len() >= 2 {
                                    ((stereo_win.len().saturating_sub(1)) as f32 * 1000.0) / (span_ms as f32)
                                } else {
                                    0.0
                                };
                                (&stereo_win, stereo_win_bytes, kbps, fps)
                            }
                        };
                        let _ = (win, sum_bytes);

                        {
                            let mut vm = core_vid.video_meta.write().await;
                            match au.track {
                                VideoTrackKind::Main => {
                                    vm.main_frames += 1;
                                    vm.last_main_ms = Some(ts);
                                    vm.last_main_size = sz;
                                    vm.main_bitrate_kbps = br_kbps;
                                    vm.main_fps = (fps * 10.0).round() / 10.0;
                                    vm.active_stream_mask |= 1;
                                }
                                VideoTrackKind::Stereo => {
                                    vm.stereo_frames += 1;
                                    vm.last_stereo_ms = Some(ts);
                                    vm.last_stereo_size = sz;
                                    vm.stereo_bitrate_kbps = br_kbps;
                                    vm.stereo_fps = (fps * 10.0).round() / 10.0;
                                    vm.active_stream_mask |= 2;
                                    if let Some(sei) = au.sei.or_else(|| parse_stereo_sei(&au.annexb_au)) {
                                        vm.last_sei = Some(sei);
                                    }
                                }
                            }
                        }

                        // Clean IRAP discontinuity gate: if str0m flagged an RTP gap (`!au.contiguous`)
                        // or broadcast lagged, drop orphaned inter-predicted P-frames until the next
                        // IRAP keyframe arrives (rtc.rs already fired RTCP PLI) so VideoToolbox/FFmpeg
                        // never suffer `-12909` cascades or macroblock smearing.
                        let gate = match au.track {
                            VideoTrackKind::Main => &mut needs_irap_main,
                            VideoTrackKind::Stereo => &mut needs_irap_stereo,
                        };
                        if !au.contiguous {
                            *gate = true;
                        }
                        if *gate {
                            if is_irap {
                                *gate = false;
                            } else {
                                continue;
                            }
                        }

                        core_vid.video_decoder.push_annexb(au.track, au.annexb_au).await;
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        debug!(skipped, "Video AU subscriber lagged; gating decoder until next IRAP");
                        needs_irap_main = true;
                        needs_irap_stereo = true;
                        sess_vid.request_keyframe(VideoTrackKind::Main).await;
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }));
        drop(tasks);

        // Kick off initial safe bring-up queries (version, SN, HMS snapshot) and switch
        // into Camera/Manual (`mission_id=1, sub_mode=0`) to suppress onboard Pet-mode idle behaviors.
        let core_init = self.clone();
        let sess_init = sess.clone();
        tokio::spawn(async move {
            let _ = sess_init.call_rpc("/cmd/common/get_version_req", &json!({}), None).await;
            let _ = sess_init.call_rpc("/cmd/robot/sn_req", &json!({ "sn_type": 0 }), None).await;
            let req_id = 1u64;
            core_init.hms.write().await.pending_request_id = Some(req_id);
            let _ = sess_init
                .publish_topic("/status/hms/query_active", &json!({ "request_id": req_id }), None)
                .await;
            if core_init.config.read().await.suppress_onboard_ego {
                let dm = core_init.preferred_manual_drive_mode();
                match core_init.set_mission_mode(1, 0, Some(dm), Some(2)).await {
                    Ok(rsp) => {
                        core_init.last_auto_manual_ms.store(now_ms(), Ordering::Relaxed);
                        info!(?rsp, "Auto-switched Beni to Camera/Manual (mission=1, sub_mode=0) on connect");
                    }
                    Err(e) => {
                        debug!("Initial auto Camera/Manual switch skipped/failed: {e:#}");
                    }
                }
            }
        });

        self.emit_event(
            "link.connected",
            None,
            EventLevel::Ambient,
            SupersededByRule::NewerSameKey,
            Some("link".into()),
            None,
            json!({ "robotAddr": tl_snap.robot_addr, "sessionId": tl_snap.session_id_hex }),
            None,
        )
        .await;

        Ok(tl_snap)
    }

    pub async fn disconnect(&self) {
        self.audio.reset_for_disconnect();
        self.video_decoder.clear_pose();
        self.video_decoder.reset().await;
        *self.video_meta.write().await = VideoMetaState::default();
        let mut tasks = self.active_session_tasks.lock().await;
        for t in tasks.drain(..) {
            t.abort();
        }
        if let Some(sess) = self.session.write().await.take() {
            if let Ok(owned) = Arc::try_unwrap(sess) {
                owned.close().await;
            }
        }
        {
            let mut j = self.joystick.lock().await;
            j.tx_armed = false;
            j.islock_synced = false;
            j.manual_intent = None;
            j.motion_curve = None;
        }
        *self.led_pixels.write().await = [0u32; 14];
        let mut tl = self.timeline.write().await;
        tl.stage = Some(ConnectionStage::Disconnected);
    }

    async fn on_inbound_packet(&self, pkt: InboundPacket) {
        let key = pkt.key.clone();
        let is_known = self.registry.resolve(&key).is_some();
        if !is_known {
            let mut u = self.undocumented_keys.write().await;
            let entry = u.entry(key.clone()).or_insert((0, 0));
            entry.0 += 1;
            entry.1 = pkt.raw_hex.len() / 2;
        } else {
            self.observed_topics.write().await.insert(key.clone());
        }

        if let Some(ref dec) = pkt.decoded {
            // Update latest topic map & Hz estimation
            {
                let mut map = self.latest_topics.write().await;
                let prev = map.get(&key).cloned();
                let count = prev.as_ref().map(|p| p.count + 1).unwrap_or(1);
                let approx_hz = prev
                    .as_ref()
                    .and_then(|p| {
                        let dt = pkt.recv_unix_ms.saturating_sub(p.last_rx_ms);
                        if dt > 0 {
                            Some(0.7 * p.approx_hz + 0.3 * (1000.0 / dt as f32))
                        } else {
                            None
                        }
                    })
                    .unwrap_or(1.0);
                map.insert(
                    key.clone(),
                    TopicSnapshot {
                        key: key.clone(),
                        topic: dec.topic.clone(),
                        last_rx_ms: pkt.recv_unix_ms,
                        count,
                        approx_hz,
                        data: Value::Object(dec.data.clone()),
                    },
                );
            }

            // Feed 100 Hz Body IMU + 50 Hz 7-joint encoders into URDF wheel-legged odometry estimator,
            // strictly interleaved by device monotonic timestamp `sample_ts_ns` (IMU predict before joint update on tie),
            // and feed full lossless 100 Hz body + 50 Hz gimbal IMU streams into real-time FFT vibration diagnostics.
            if key == "device/status/robot/status" {
                let vel = dec.data.get("velocity").and_then(Value::as_i64).unwrap_or(0) as i32;
                let pitch = dec.data.get("pitch_angle").and_then(Value::as_f64).unwrap_or(0.0) as f32 / 10.0;
                self.video_decoder.update_pose_body(vel, pitch);
            }

            if key == "device/data/robot/sdk_sensor_batch" {
                {
                    let mut odom = self.odometry.lock().await;
                    feed_sensor_batch_interleaved(&mut odom, &dec.data);
                    let est = odom.estimate();
                    let gimbal_rel_deg = extract_gimbal_rel_deg(&dec.data);
                    self.video_decoder.update_pose_odom(
                        est.x as f32,
                        est.y as f32,
                        est.yaw.to_degrees() as f32,
                        gimbal_rel_deg,
                    );
                }
                {
                    let mut diag = self.imu_diag.lock().await;
                    if let Some(seq) = dec.data.get("batch_seq").and_then(Value::as_u64) {
                        diag.record_batch_seq(seq as u32);
                    }
                    if let Some(imus) = dec.data.get("body_imu").and_then(Value::as_array) {
                        for s in imus {
                            if let Some(sample) = parse_imu_sample(s) {
                                diag.push_body(sample);
                            }
                        }
                    }
                    if let Some(gimus) = dec.data.get("gimbal_imu").and_then(Value::as_array) {
                        for s in gimus {
                            if let Some(sample) = parse_imu_sample(s) {
                                diag.push_gimbal(sample);
                            }
                        }
                    }
                }
            }

            // Sync joystick initial islock from first scheduler/status so we never flip stand/fold,
            // and when `suppress_onboard_ego` is enabled, arm neutral 50 Hz keepalive + guard Pet fallback.
            if key == "device/status/scheduler/status" {
                let suppress_ego = self.config.read().await.suppress_onboard_ego;
                if let Some(is_locked) = dec.data.get("is_locked").and_then(Value::as_u64) {
                    let mut j = self.joystick.lock().await;
                    if !j.islock_synced {
                        j.islock = if is_locked == 0 { 0 } else { 1 };
                        j.islock_synced = true;
                        if suppress_ego {
                            j.tx_armed = true; // Neutral keepalive with exact mirrored islock suppresses idle takeover
                        }
                        info!(
                            "Synced initial joystick islock={} from scheduler/status (suppress_ego={}, tx_armed={})",
                            j.islock, suppress_ego, j.tx_armed
                        );
                    }
                }
                // If firmware autonomously falls back to Pet mode (mission=3, request_source=3),
                // re-assert Camera/Manual (mission=1, sub_mode=0) at most once every 5s when enabled.
                // Explicit user Pet/Dock requests have request_source=0 and are NEVER overridden.
                let cur_mode = dec.data.get("current_mode").and_then(Value::as_u64).unwrap_or(0);
                let req_src = dec.data.get("request_source").and_then(Value::as_u64).unwrap_or(0);
                if req_src == 1 {
                    self.trigger_stream_yield("physical-rc").await;
                }
                if suppress_ego && cur_mode == 3 && req_src == 3 {
                    let now = now_ms();
                    let prev = self.last_auto_manual_ms.load(Ordering::Relaxed);
                    if now.saturating_sub(prev) >= 5_000
                        && self
                            .last_auto_manual_ms
                            .compare_exchange(prev, now, Ordering::SeqCst, Ordering::Relaxed)
                            .is_ok()
                    {
                        if let Some(sess) = self.current_session().await {
                            tokio::spawn(async move {
                                if let Ok(mp) = build_camera_manual_mode_params(1, 0, 2) {
                                    let payload = json!({
                                        "version": 1,
                                        "mission_id": 1,
                                        "sub_mode": 0,
                                        "mode_params": format!("hex:{}", hex::encode(mp)),
                                    });
                                    match sess.call_rpc("/cmd/mission/request", &payload, None).await {
                                        Ok(rsp) => info!(?rsp.data, "Re-asserted Camera/Manual after autonomous Pet-mode fallback"),
                                        Err(e) => debug!("Re-assert Camera/Manual failed: {e:#}"),
                                    }
                                }
                            });
                        }
                    }
                }
            }

            // Physical RC joystick deflection yields any active streaming motion immediately.
            if key == "device/status/rc/joystick_raw" {
                let x = dec.data.get("x").and_then(Value::as_u64).unwrap_or(0) as u8 as i8;
                let y = dec.data.get("y").and_then(Value::as_u64).unwrap_or(0) as u8 as i8;
                if x.unsigned_abs() > 15 || y.unsigned_abs() > 15 {
                    self.trigger_stream_yield("physical-rc-stick").await;
                }
            }

            // HMS active_snapshot & event state machine
            if key == "device/status/hms/active_snapshot" {
                let ok = self.hms.write().await.apply_snapshot(&dec.data);
                if ok {
                    self.check_hms_safety().await;
                }
            } else if key == "device/status/hms/event" {
                let ok = self.hms.write().await.apply_event(&dec.data);
                if ok {
                    self.check_hms_safety().await;
                } else if let Some(sess) = self.current_session().await {
                    let req_id = now_ms();
                    self.hms.write().await.pending_request_id = Some(req_id);
                    let _ = sess
                        .publish_topic("/status/hms/query_active", &json!({ "request_id": req_id }), None)
                        .await;
                }
            }
        }

        // Log scrubbed packet into ring buffer (skip 25Hz sensor batch spam unless recording)
        let entry = PacketLogEntry {
            ts_ms: pkt.recv_unix_ms,
            direction: "rx".into(),
            key: key.clone(),
            seq_num: pkt.decoded.as_ref().and_then(|d| d.header_seq_num),
            raw_hex: if pkt.raw_hex.len() > 256 {
                format!("{}...", &pkt.raw_hex[..256])
            } else {
                pkt.raw_hex.clone()
            },
            data: pkt.decoded.as_ref().map(|d| Value::Object(d.data.clone())),
            error: pkt.decode_error.clone(),
        };

        if key != "device/data/robot/sdk_sensor_batch" {
            let mut log = self.packet_log.write().await;
            if log.len() >= 300 {
                log.pop_front();
            }
            log.push_back(entry.clone());
        }

        self.write_capture_line(&entry).await;
    }

    async fn check_hms_safety(&self) {
        let max_sev = self.hms.read().await.max_severity().unwrap_or(0);
        if max_sev >= 2 {
            let items = self.hms.read().await.to_health_items();
            let reason = items
                .first()
                .map(|i| format!("{} {}", i.code, i.text))
                .unwrap_or_else(|| "HMS severity >= 2 fault".into());
            *self.mode.write().await = BodyMode::Fault;
            *self.fault_info.write().await = Some(BodyFaultInfo {
                clearable: max_sev < 3,
                reason: reason.clone(),
                needs: Some("Inspect hardware HMS faults and clear before resuming".into()),
            });
            self.epoch.fetch_add(1, Ordering::Relaxed);
            *self.led_preset.write().await = "alert_red".into();
            self.emit_event(
                "fault.hms",
                None,
                EventLevel::Interrupt,
                SupersededByRule::Never,
                Some("hms".into()),
                None,
                json!({ "severity": max_sev, "reason": reason, "faults": items }),
                None,
            )
            .await;
        }
    }

    async fn tick_joystick_50hz(&self) {
        let Some(sess) = self.current_session().await else {
            return;
        };
        let cfg = self.config.read().await.clone();
        let mode = *self.mode.read().await;
        let (obstacle_cm, scheduler_manual_mode) = {
            let topics = self.latest_topics.read().await;
            let obs = topics
                .get("device/status/robot/status")
                .and_then(|s| s.data.get("obstacle_dis"))
                .and_then(Value::as_u64)
                .unwrap_or(999);
            let sched = topics.get("device/status/scheduler/status").map(|s| &s.data);
            let cur_mode = sched.and_then(|d| d.get("current_mode")).and_then(Value::as_u64);
            let sub_mode = sched.and_then(|d| d.get("sub_mode")).and_then(Value::as_u64);
            // Allow gentle speaking head-sway only in Camera/Manual (1, 0) or before first scheduler frame
            let manual_ok = match (cur_mode, sub_mode) {
                (Some(1), Some(0)) | (None, _) => true,
                _ => false,
            };
            (obs, manual_ok)
        };
        let audio_speaking = self.audio.is_speaking();
        let voice_env = if audio_speaking {
            self.audio.voice_envelope().await
        } else {
            0.0
        };

        let odom_pose = {
            let odom = self.odometry.lock().await.estimate();
            StreamOdomPose {
                x: odom.x,
                y: odom.y,
                yaw: odom.yaw,
                vx: odom.vx,
                wz: odom.wz,
            }
        };

        let (frame, is_neutral_or_estop, should_tx) = {
            let mut j = self.joystick.lock().await;
            if !j.tx_armed {
                return;
            }
            let paused_or_fault = matches!(mode, BodyMode::Paused | BodyMode::Fault);
            let mut f = JoystickFrame::neutral(
                j.islock,
                if paused_or_fault { 1 } else { j.ispause },
                if cfg.companion_mode { 1 } else { j.nav_flag },
                if cfg.companion_mode { 0 } else { j.max_speed },
                cfg.roll_neutral,
                j.target_height.min(31),
            );

            // Safety lock (`companion_mode == true`) ONLY restricts jumping/flipping and >1m/s high speed.
            f.jump_cmd = 0;
            f.flip_cmd = 0;
            f.jump_mode = 0;

            let mut active_motion = false;
            let mut clear_speech_sway = false;
            if !paused_or_fault && j.islock == 0 {
                // 1. Check manual intent with strict 200 ms deadman timeout!
                if let Some(ref m) = j.manual_intent {
                    if m.updated_at.elapsed() <= Duration::from_millis(200) {
                        clear_speech_sway = true;
                        let allow_high_speed = !cfg.companion_mode && m.boost;
                        let scale = if cfg.companion_mode {
                            0.45 // Safety lock ON: smooth <= 1 m/s
                        } else if allow_high_speed {
                            0.85 // Safety lock OFF + Shift boost: high speed > 1 m/s
                        } else {
                            0.50 // Standard comfortable cruise
                        };
                        f.max_speed = if allow_high_speed { 1 } else { 0 };
                        let mut fwd = m.forward.clamp(-1.0, 1.0) * scale;
                        // In Beni SDK `obstacle_dis == 0` means no echo / out of range, NOT 0cm collision.
                        if cfg.companion_mode && obstacle_cm > 0 && obstacle_cm < 50 && fwd > 0.0 {
                            fwd = 0.0; // Obstacle hard cap!
                        }
                        let turn = m.turn.clamp(-1.0, 1.0) * scale;
                        let gim = m.gimbal_yaw.clamp(-1.0, 1.0) * 0.6;
                        f.channel0 = ((CH_NEUTRAL as f32) + fwd * 1000.0).clamp(0.0, 2000.0) as u16;
                        f.channel1 = ((CH_NEUTRAL as f32) + turn * 1000.0).clamp(0.0, 2000.0) as u16;
                        f.channel2 = ((CH_NEUTRAL as f32) + gim * 1000.0).clamp(0.0, 2000.0) as u16;
                        f.channel3 = ((PITCH_NEUTRAL as f32) + m.pitch.clamp(-1.0, 1.0) * 20.0)
                            .clamp(0.0, 62.0) as u8;
                        if !cfg.companion_mode && m.jump {
                            f.jump_cmd = 1;
                            f.jump_mode = 1;
                        }
                        active_motion = true;
                    } else {
                        j.manual_intent = None;
                    }
                } else if let Some(axes) = compute_stream_axes(&mut j, Instant::now(), odom_pose) {
                    clear_speech_sway = true;
                    f.nav_flag = 1; // Keep onboard obstacle avoidance active; no extra hard clamps.
                    f.channel0 = ((CH_NEUTRAL as f32) + axes[0] * 1000.0).clamp(0.0, 2000.0) as u16;
                    f.channel1 = ((CH_NEUTRAL as f32) + axes[1] * 1000.0).clamp(0.0, 2000.0) as u16;
                    f.channel2 = ((CH_NEUTRAL as f32) + axes[2] * 1000.0).clamp(0.0, 2000.0) as u16;
                    if axes[3].abs() > 0.001 {
                        f.channel3 = ((PITCH_NEUTRAL as f32) + axes[3] * 20.0).clamp(0.0, 62.0) as u8;
                    }
                    active_motion = true;
                } else if let Some(ref curve) = j.motion_curve {
                    let elapsed = curve.started_at.elapsed();
                    if elapsed < curve.duration {
                        clear_speech_sway = true;
                        let t = elapsed.as_secs_f32() / curve.duration.as_secs_f32().max(0.05);
                        let wave = (t * std::f32::consts::TAU).sin();
                        match curve.kind.as_str() {
                            "nod" => {
                                f.channel3 = ((PITCH_NEUTRAL as f32) + wave * 12.0).clamp(10.0, 52.0) as u8;
                            }
                            "shake_head" => {
                                f.channel2 = ((CH_NEUTRAL as f32) + wave * 280.0).clamp(200.0, 1800.0) as u16;
                            }
                            "tilt_curious" => {
                                f.roll = ((cfg.roll_neutral as f32) + 8.0 * (t * std::f32::consts::PI).sin())
                                    .clamp(5.0, 55.0) as u8;
                            }
                            "happy_wiggle" => {
                                f.channel1 = ((CH_NEUTRAL as f32) + wave * 200.0).clamp(300.0, 1700.0) as u16;
                                f.channel2 = ((CH_NEUTRAL as f32) - wave * 220.0).clamp(300.0, 1700.0) as u16;
                            }
                            "crouch_shy" => {
                                f.height = (cfg.height_neutral.saturating_sub(4)).max(3);
                            }
                            "move_twist" => {
                                let mut fwd = curve.forward.clamp(-0.78, 0.78);
                                if cfg.companion_mode && obstacle_cm > 0 && obstacle_cm < 50 && fwd > 0.0 {
                                    fwd = 0.0;
                                }
                                f.channel0 = ((CH_NEUTRAL as f32) + fwd * 1000.0).clamp(0.0, 2000.0) as u16;
                                f.channel1 = ((CH_NEUTRAL as f32) + curve.turn.clamp(-0.78, 0.78) * 1000.0)
                                    .clamp(0.0, 2000.0) as u16;
                                f.channel2 = ((CH_NEUTRAL as f32) + curve.gimbal_yaw.clamp(-0.65, 0.65) * 1000.0)
                                    .clamp(0.0, 2000.0) as u16;
                                if curve.pitch.abs() > 0.001 {
                                    f.channel3 = ((PITCH_NEUTRAL as f32) + curve.pitch.clamp(-1.0, 1.0) * 20.0)
                                        .clamp(0.0, 62.0) as u8;
                                }
                            }
                            _ => {}
                        }
                        active_motion = true;
                    } else {
                        j.motion_curve = None;
                    }
                } else {
                    // 3. Expressive whole-body speaking groove ("说话时全身跟随律动：扭腰 + 倾身 + 腿部微起伏 + 摇头点头").
                    // Strictly zero forward/back wheel travel (`channel0 == CH_NEUTRAL`), gated by `speech_body_sway`
                    // setting, and only active while standing in Camera/Manual mode with no conflicting drive/gesture.
                    let want_sway = cfg.speech_body_sway && audio_speaking && scheduler_manual_mode;
                    if want_sway {
                        j.speech_sway_env = (j.speech_sway_env + 0.05).min(1.0);
                        let target_rms = voice_env.max(0.35);
                        j.speech_sway_rms_ema = j.speech_sway_rms_ema * 0.85 + target_rms * 0.15;
                    } else {
                        j.speech_sway_env = (j.speech_sway_env - 0.045).max(0.0);
                    }
                    if j.speech_sway_env > 0.01 {
                        j.speech_sway_phase = (j.speech_sway_phase + 0.02) % 600.0;
                        let sway = compute_speech_sway_offsets(
                            j.speech_sway_phase,
                            j.speech_sway_env,
                            j.speech_sway_rms_ema,
                        );
                        f.channel1 = ((CH_NEUTRAL as f32) + sway.turn_delta).clamp(800.0, 1200.0) as u16;
                        f.channel2 = ((CH_NEUTRAL as f32) + sway.yaw_delta).clamp(800.0, 1200.0) as u16;
                        f.channel3 = ((PITCH_NEUTRAL as f32) + sway.pitch_delta).clamp(20.0, 42.0) as u8;
                        f.roll = ((cfg.roll_neutral as f32) + sway.roll_delta).clamp(20.0, 42.0) as u8;
                        let base_h = j.target_height.min(31) as f32;
                        let min_h = (base_h - 3.0).max(4.0);
                        let max_h = (base_h + 3.0).min(28.0);
                        f.height = (base_h + sway.height_delta).round().clamp(min_h, max_h) as u8;
                        active_motion = true;
                    }
                }
                if clear_speech_sway {
                    j.speech_sway_env = 0.0;
                }

                // Single-shot Space jump pulse (~220 ms) works both stationary and while moving (W + Space!)
                if !cfg.companion_mode {
                    if let Some(until) = j.jump_until {
                        if Instant::now() < until {
                            f.jump_cmd = 1;
                            f.jump_mode = 1;
                            active_motion = true;
                        } else {
                            j.jump_until = None;
                        }
                    }
                } else {
                    j.jump_until = None;
                }
            } else {
                j.speech_sway_env = 0.0;
            }

            let packed = f.pack();
            j.last_packed_u64 = packed;
            j.tx_count += 1;
            self.stream_motion_active.store(
                j.stream_lease.is_some() || j.stream_ramp_start.is_some(),
                Ordering::Relaxed,
            );
            (f, !active_motion || paused_or_fault, true)
        };

        if !should_tx {
            return;
        }

        let stats = sess.rtc_stats();
        let stale = sess.session_stale_ms();
        let class = if is_neutral_or_estop {
            TrafficClass::EStopOrNeutralHeartbeat
        } else {
            TrafficClass::MotionControl
        };

        let admitted = self
            .tx_scheduler
            .lock()
            .await
            .admit(class, stats.buffered_amount, stale, 0);

        let final_frame = if admitted {
            frame
        } else {
            // Forced neutral heartbeat under Orange/Red congestion!
            JoystickFrame::neutral(
                frame.islock,
                frame.ispause,
                frame.nav_flag,
                0,
                cfg.roll_neutral,
                cfg.height_neutral,
            )
        };

        // `RcJoystick` omits header automatically via `spec/topics.yaml` `omit_header: true`!
        let _ = sess
            .publish_topic("/cmd/rc/joystick", &json!({ "joystick": final_frame.pack() }), None)
            .await;
    }

    async fn publish_led_frame(&self, sess: &BeniClientSession, pixels: [u32; 14]) -> Result<()> {
        let seq = self.led_seq.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        let timestamp_us = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros() as u64;
        sess.publish_topic(
            "/cmd/led/ctrl_oneway",
            &json!({
                "seq": seq,
                "timestamp_us": timestamp_us,
                "rgbw_data": pixels.to_vec(),
            }),
            None,
        )
        .await?;
        Ok(())
    }

    /// Trigger a short, unmistakable transient light-language cue (`Wake` or `BargeIn`)
    /// layered briefly on top of either automatic presets or user-locked custom eye colors,
    /// then automatically returning to the underlying LED state once it completes.
    pub async fn trigger_led_cue(&self, kind: LedCueKind) {
        let cue = LedCueOverlay {
            kind,
            started_at: Instant::now(),
            duration: kind.duration(),
        };
        *self.led_cue.write().await = Some(cue);
        let first_frame = render_led_cue(kind, 0.05);
        if let Some(sess) = self.current_session().await {
            let _ = self.publish_led_frame(&sess, first_frame).await;
        }
    }

    async fn active_led_cue_name(&self) -> Option<&'static str> {
        let guard = self.led_cue.read().await;
        guard
            .filter(|c| c.started_at.elapsed() < c.duration)
            .map(|c| c.kind.as_str())
    }

    async fn tick_led_engine(&self, phase: f32) {
        let Some(sess) = self.current_session().await else {
            let mut px = self.led_pixels.write().await;
            if px.iter().any(|&v| v != 0) {
                *px = [0u32; 14];
            }
            return;
        };

        // 1. High-priority transient wake / barge-in light language overlay (never destroys user-locked color!)
        let cue_frame = {
            let mut cue_guard = self.led_cue.write().await;
            match *cue_guard {
                Some(cue) => {
                    let elapsed = cue.started_at.elapsed();
                    if elapsed < cue.duration {
                        let p = (elapsed.as_secs_f32() / cue.duration.as_secs_f32().max(0.05))
                            .clamp(0.0, 1.0);
                        Some(render_led_cue(cue.kind, p))
                    } else {
                        *cue_guard = None;
                        None
                    }
                }
                None => None,
            }
        };

        let pixels = if let Some(cue_px) = cue_frame {
            cue_px
        } else {
            let preset = self.led_preset.read().await.clone();
            let speaking = self.audio.is_speaking();
            let voice_env = if speaking {
                self.audio.voice_envelope().await
            } else {
                0.0
            };
            if preset == "custom" {
                // Keep refreshing custom pixel colors so onboard firmware never times out and overrides them;
                // when speaking, apply a subtle brightness shimmer while preserving exact user hue.
                let base = *self.led_pixels.read().await;
                if speaking {
                    apply_speaking_shimmer(base, phase, voice_env)
                } else {
                    base
                }
            } else {
                let effective_preset = if !self.led_user_locked.load(Ordering::Relaxed) && speaking {
                    "speaking_wave"
                } else {
                    preset.as_str()
                };
                let mut rendered = render_led_preset(effective_preset, phase, voice_env);
                *self.led_pixels.write().await = rendered;
                if self.led_user_locked.load(Ordering::Relaxed)
                    && speaking
                    && effective_preset != "off"
                {
                    rendered = apply_speaking_shimmer(rendered, phase, voice_env);
                }
                rendered
            }
        };

        let stats = sess.rtc_stats();
        let stale = sess.session_stale_ms();
        if !self
            .tx_scheduler
            .lock()
            .await
            .admit(TrafficClass::LedFrame, stats.buffered_amount, stale, 0)
        {
            return;
        }
        let _ = self.publish_led_frame(&sess, pixels).await;
    }

    /// Emergency stop / pause callable by ANY role (child, guardian, agent, debug).
    /// Immediately sets `BodyMode::Paused`, cancels voice, neutralizes joystick with `ispause=1`, preempts goals.
    pub async fn emergency_stop(&self, by: &str, reason: &str) -> BodyState {
        let now = now_ms();
        let prev_spoken = self.audio.cancel(None).await;
        self.audio.clear_recent_speaking();
        if let Some(omni) = self.omni.read().await.clone() {
            omni.clear_live().await;
        }
        *self.mode.write().await = BodyMode::Paused;
        *self.pause_info.write().await = Some(BodyPauseInfo {
            by: by.to_string(),
            reason: reason.to_string(),
            since_ms: now,
        });
        let epoch = self.epoch.fetch_add(1, Ordering::Relaxed) + 1;
        *self.led_preset.write().await = "alert_red".into();

        // Force neutral joystick with ispause=1 immediately
        let packed_estop = {
            let cfg = self.config.read().await.clone();
            let mut j = self.joystick.lock().await;
            j.ispause = 1;
            j.manual_intent = None;
            j.stream_lease = None;
            j.stream_gate = StreamingGateState::Yielded;
            j.stream_last_axes = [0.0; 4];
            j.stream_ramp_start = None;
            j.motion_curve = None;
            self.stream_motion_active.store(false, Ordering::Relaxed);
            let f = JoystickFrame::neutral(j.islock, 1, 1, 0, cfg.roll_neutral, cfg.height_neutral);
            j.last_packed_u64 = f.pack();
            j.tx_armed = true;
            f.pack()
        };

        if let Some(sess) = self.current_session().await {
            let _ = sess
                .publish_topic("/cmd/rc/joystick", &json!({ "joystick": packed_estop }), None)
                .await;
            // Also stop active visual tracking if any
            let _ = sess
                .publish_topic(
                    "/cmd/tracking/ctrl_cmd",
                    &json!({ "selected_id": 255, "start_tracking": 0, "reserved": 0 }),
                    None,
                )
                .await;
        }

        // Preempt all active goals
        let goal_arcs: Vec<Arc<tokio::sync::Mutex<GoalRecord>>> =
            self.goals.read().await.values().cloned().collect();
        for g_arc in goal_arcs {
            let mut g = g_arc.lock().await;
            if matches!(g.goal.status, GoalStatus::Accepted | GoalStatus::Running) {
                g.cancelled.store(true, Ordering::Relaxed);
                g.goal.status = GoalStatus::Preempted;
                g.goal.error = Some(format!("Preempted by pause ({by}: {reason})"));
                g.done_notify.notify_waiters();
            }
        }

        self.set_stream_task_goal(None).await;
        self.push_transcript("system", &format!("急停已触发 ({by}): {reason}"), "fast_stop")
            .await;
        let _ = self.stream_signal_tx.send(StreamSignal::Stopped {
            by: by.to_string(),
            reason: reason.to_string(),
        });

        self.emit_event(
            "paused",
            None,
            EventLevel::Interrupt,
            SupersededByRule::Never,
            Some("pause".into()),
            Some(by.to_string()),
            json!({
                "by": by,
                "reason": reason,
                "epoch": epoch,
                "spokenText": prev_spoken,
            }),
            None,
        )
        .await;

        self.body_state().await
    }

    /// Stop all active motion, tracking, goals, streaming leases, and speech in place WITHOUT
    /// locking the robot into `BodyMode::Paused`. Keeps `BodyMode::Ready` (or preserves `Fault`)
    /// so the very next voice or dashboard command runs immediately without guardian unlock.
    pub async fn stop_in_place(&self, by: &str, reason: &str) -> BodyState {
        let prev_spoken = self.audio.cancel(None).await;
        self.audio.clear_recent_speaking();
        if let Some(omni) = self.omni.read().await.clone() {
            omni.clear_live().await;
        }
        {
            let mut mode = self.mode.write().await;
            if *mode != BodyMode::Fault {
                *mode = BodyMode::Ready;
                *self.pause_info.write().await = None;
            }
        }
        let epoch = self.epoch.fetch_add(1, Ordering::Relaxed) + 1;

        let packed_neutral = {
            let cfg = self.config.read().await.clone();
            let mut j = self.joystick.lock().await;
            j.ispause = 0;
            j.manual_intent = None;
            j.stream_lease = None;
            j.stream_gate = StreamingGateState::Yielded;
            j.stream_last_axes = [0.0; 4];
            j.stream_ramp_start = None;
            j.motion_curve = None;
            self.stream_motion_active.store(false, Ordering::Relaxed);
            let f = JoystickFrame::neutral(j.islock, 0, 1, 0, cfg.roll_neutral, cfg.height_neutral);
            j.last_packed_u64 = f.pack();
            j.tx_armed = true;
            f.pack()
        };

        if let Some(sess) = self.current_session().await {
            let _ = sess
                .publish_topic("/cmd/rc/joystick", &json!({ "joystick": packed_neutral }), None)
                .await;
            let _ = sess
                .publish_topic(
                    "/cmd/tracking/ctrl_cmd",
                    &json!({ "selected_id": 255, "start_tracking": 0, "reserved": 0 }),
                    None,
                )
                .await;
        }

        let goal_arcs: Vec<Arc<tokio::sync::Mutex<GoalRecord>>> =
            self.goals.read().await.values().cloned().collect();
        for g_arc in goal_arcs {
            let mut g = g_arc.lock().await;
            if matches!(g.goal.status, GoalStatus::Accepted | GoalStatus::Running) {
                g.cancelled.store(true, Ordering::Relaxed);
                g.goal.status = GoalStatus::Preempted;
                g.goal.error = Some(format!("Stopped in place ({by}: {reason})"));
                g.done_notify.notify_waiters();
            }
        }
        self.set_stream_task_goal(None).await;

        self.trigger_led_cue(LedCueKind::BargeIn).await;
        self.set_led_auto_preset("idle_breath").await;

        let _ = self.stream_signal_tx.send(StreamSignal::Stopped {
            by: by.to_string(),
            reason: reason.to_string(),
        });

        self.push_transcript("system", &format!("原地停止 ({by}): {reason}"), "fast_stop")
            .await;

        self.emit_event(
            "stopped",
            None,
            EventLevel::Interrupt,
            SupersededByRule::Never,
            Some("stop".into()),
            Some(by.to_string()),
            json!({
                "by": by,
                "reason": reason,
                "epoch": epoch,
                "paused": false,
                "spokenText": prev_spoken,
            }),
            None,
        )
        .await;

        self.body_state().await
    }

    /// Resume from PAUSED — strictly enforces guardian or debug principal!
    pub async fn resume(&self, role: ClientRole, by: &str) -> Result<BodyState> {
        if !role.can_resume_from_pause() {
            bail!(
                "Forbidden: role `{role:?}` cannot resume from PAUSED; guardian or debug authority required"
            );
        }
        let max_sev = self.hms.read().await.max_severity().unwrap_or(0);
        if max_sev >= 2 {
            bail!("Cannot resume while active HMS fault with severity {max_sev} exists");
        }
        *self.pause_info.write().await = None;
        *self.mode.write().await = BodyMode::Ready;
        self.epoch.fetch_add(1, Ordering::Relaxed);
        {
            let mut j = self.joystick.lock().await;
            j.ispause = 0;
        }
        if !self.led_user_locked.load(Ordering::Relaxed) {
            *self.led_preset.write().await = "idle_breath".into();
        } else if *self.led_preset.read().await == "alert_red" {
            let has_custom = self.led_pixels.read().await.iter().any(|&p| p != 0);
            *self.led_preset.write().await = if has_custom {
                "custom".into()
            } else {
                "idle_breath".into()
            };
        }
        self.push_transcript("guardian", &format!("已由 {by} 解除暂停，恢复待命"), "received")
            .await;

        self.emit_event(
            "resumed",
            None,
            EventLevel::Ambient,
            SupersededByRule::Never,
            Some("pause".into()),
            Some(by.to_string()),
            json!({ "by": by, "role": role }),
            None,
        )
        .await;

        Ok(self.body_state().await)
    }

    /// First-class Voice Ingress: receives a child/user voice utterance (from mic ASR or UI).
    /// Runs local <10ms fast-stop check first; otherwise triggers barge-in + listening LED + Wake BodyEvent.
    pub async fn handle_voice_utterance(
        self: &Arc<Self>,
        text: &str,
        speaker: &str,
        role: ClientRole,
    ) -> Result<Value> {
        self.handle_voice_utterance_ex(text, speaker, role, true)
            .await
    }

    /// True only for genuine, concise human fast-stop commands (never a long comma-separated ASR
    /// hotword dump or unrelated paragraph).
    pub fn is_real_fast_stop_utterance(text: &str) -> bool {
        let clean = text.trim();
        if clean.is_empty() {
            return false;
        }
        let comma_count = clean.chars().filter(|&c| matches!(c, ',' | '，' | '、')).count();
        if comma_count >= 3 || clean.chars().count() > 36 {
            return false;
        }
        let lower = clean.to_lowercase();
        FAST_STOP_KEYWORDS.iter().any(|kw| lower.contains(kw))
    }

    pub async fn handle_voice_utterance_ex(
        self: &Arc<Self>,
        text: &str,
        speaker: &str,
        role: ClientRole,
        emit_wake_event: bool,
    ) -> Result<Value> {
        self.handle_voice_utterance_full(text, speaker, role, emit_wake_event, true)
            .await
    }

    pub async fn handle_voice_utterance_full(
        self: &Arc<Self>,
        text: &str,
        speaker: &str,
        role: ClientRole,
        emit_wake_event: bool,
        cancel_speaking: bool,
    ) -> Result<Value> {
        let clean = text.trim();
        if clean.is_empty() {
            bail!("Empty utterance");
        }

        let is_fast_stop = Self::is_real_fast_stop_utterance(clean);
        if is_fast_stop {
            self.push_transcript(speaker, clean, "fast_stop").await;
            let st = self.stop_in_place(speaker, &format!("语音原地停: {clean}")).await;
            return Ok(json!({
                "action": "fast_stop",
                "paused": false,
                "state": st,
            }));
        }

        // Barge-in if Beni is currently speaking AND caller requested immediate interruption
        // (e.g. Gatekeeper `INTERRUPT_AND_DISPATCH` or explicit wake barge-in; non-interrupting
        // `DISPATCH` keeps Beni's ongoing speech alive until the Agent decides!).
        let mut barge_in_spoken: Option<String> = None;
        if cancel_speaking
            && (self.audio.status().await.speaking
                || self.audio.speaking_or_recently_spoke(400)
                || self.audio.has_active_stream().await)
        {
            let spoken = self.audio.cancel(None).await;
            barge_in_spoken = Some(spoken.clone());
            self.emit_event(
                "speech.barge_in",
                None,
                EventLevel::Interrupt,
                SupersededByRule::Never,
                Some("speech".into()),
                Some("beni-child-utterance".into()),
                json!({ "spokenText": spoken, "interruptedBy": clean }),
                None,
            )
            .await;
        }

        // Immediate <150ms physical acknowledgment: barge-in cue if interrupted, plus cyan listening ring
        if *self.mode.read().await == BodyMode::Ready {
            if barge_in_spoken.is_some() {
                self.trigger_led_cue(LedCueKind::BargeIn).await;
            }
            self.set_led_auto_preset("listening_cyan").await;
        }
        if let Some(sess) = self.current_session().await {
            let audio = self.audio.clone();
            tokio::spawn(async move {
                let _ = audio.ensure_call_open(&sess).await;
            });
        }

        self.push_transcript(speaker, clean, "received").await;

        if emit_wake_event {
            self.emit_voice_wake_event(clean, speaker, role, barge_in_spoken.as_deref())
                .await;
        }

        Ok(json!({
            "action": if emit_wake_event { "wake_emitted" } else { "recorded" },
            "text": clean,
            "barge_in_spoken": barge_in_spoken,
        }))
    }

    pub async fn emit_voice_wake_event(
        &self,
        clean: &str,
        speaker: &str,
        role: ClientRole,
        barge_in_spoken: Option<&str>,
    ) {
        self.emit_voice_wake_event_with_speaker(clean, speaker, role, barge_in_spoken, None, None, None)
            .await;
    }

    pub async fn emit_voice_wake_event_with_speaker(
        &self,
        clean: &str,
        speaker: &str,
        role: ClientRole,
        barge_in_spoken: Option<&str>,
        speaker_id: Option<&str>,
        speaker_role: Option<&str>,
        speaker_score: Option<f32>,
    ) {
        // Emit Wake BodyEvent to DSH (`clawspine-beni` event-bridge routes to active agent turn!)
        let mut payload = json!({
            "text": clean,
            "speaker": speaker,
            "role": role,
            "bargeInSpoken": barge_in_spoken,
        });
        if let Some(obj) = payload.as_object_mut() {
            if let Some(id) = speaker_id {
                obj.insert("speakerId".into(), json!(id));
                obj.insert("speakerName".into(), json!(speaker));
            }
            if let Some(sr) = speaker_role {
                obj.insert("speakerRole".into(), json!(sr));
            }
            if let Some(sc) = speaker_score {
                obj.insert("speakerScore".into(), json!(sc));
            }
        }
        self.emit_event(
            "utterance",
            None,
            EventLevel::Wake,
            SupersededByRule::Never,
            None,
            Some(match role {
                ClientRole::ChildSurface => "beni-child-utterance".into(),
                ClientRole::Guardian => "beni-guardian".into(),
                ClientRole::Debug => "beni-debug".into(),
                ClientRole::Agent => "beni-agent".into(),
            }),
            payload,
            None,
        )
        .await;
    }

    /// Transcribe uploaded audio (from browser microphone MediaRecorder) via Whisper-compatible HTTP ASR.
    async fn conversation_language(&self) -> crate::omni_realtime::ConversationLanguage {
        match self.omni_manager().await {
            Some(omni) => omni.conversation_language().await,
            None => crate::omni_realtime::ConversationLanguage::default(),
        }
    }

    pub async fn transcribe_audio(&self, bytes: Vec<u8>, mime_type: &str) -> Result<String> {
        let cfg = self.config.read().await.clone();
        let Some(url) = cfg.asr_url else {
            bail!("BENI_ASR_URL is not configured; set BENI_ASR_URL or use browser Web Speech / text input");
        };
        let language = self.conversation_language().await;
        let ext = if mime_type.contains("wav") {
            "wav"
        } else if mime_type.contains("mp4") {
            "m4a"
        } else {
            "webm"
        };
        let part = reqwest::multipart::Part::bytes(bytes)
            .file_name(format!("utterance.{ext}"))
            .mime_str(mime_type)?;
        let form = reqwest::multipart::Form::new()
            .part("file", part)
            .text("model", cfg.asr_model)
            .text("language", language.code());

        let client = reqwest::Client::builder().timeout(Duration::from_secs(20)).build()?;
        let mut req = client.post(&url).multipart(form);
        if let Some(key) = cfg.asr_api_key {
            req = req.bearer_auth(key);
        }
        let resp: Value = req.send().await?.error_for_status()?.json().await?;
        let text = resp
            .get("text")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("ASR response missing `text` field"))?
            .trim()
            .to_string();
        Ok(text)
    }

    /// Speak text immediately ("说人话") over Beni speaker, updating LEDs and transcript.
    pub async fn speak_now(&self, text: &str, provider_override: Option<&str>) -> Result<Value> {
        let epoch = self.audio.epoch();
        if *self.mode.read().await == BodyMode::Paused {
            bail!("Robot is PAUSED; resume required before speaking");
        }
        let prev_preset = self.led_preset.read().await.clone();
        self.set_led_auto_preset("speaking_wave").await;
        self.push_transcript("beni", text, "speaking").await;

        let res = if let Some(sess) = self.current_session().await {
            if text == "__tone_1khz__" {
                let pcm = generate_sine_tone_pcm(1000.0, 1500, 0.45);
                let ok = self.audio.play_pcm(&sess, &pcm, "1 kHz Calibration Tone", None).await?;
                Ok(("1 kHz Calibration Tone".to_string(), ok))
            } else {
                let req_provider = provider_override
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_lowercase);
                let is_explicit = req_provider.as_deref().is_some_and(|p| p != "auto");
                let omni_opt = self.omni.read().await.clone();
                let mut system_voice_hint: Option<String> = None;

                let effective_provider = match req_provider.as_deref() {
                    Some("qwen_realtime") => "bailian".to_string(),
                    Some(p) if p != "auto" => p.to_string(),
                    _ => match omni_opt.as_ref() {
                        Some(omni) => omni.snapshot_config().await.tts_provider,
                        None => "auto".to_string(),
                    },
                };

                let mut spoke: Option<Result<(String, bool)>> = None;
                if let Some(ref omni) = omni_opt {
                    let cfg = omni.snapshot_config().await;
                    if !cfg.system_tts_voice.trim().is_empty() {
                        system_voice_hint = Some(cfg.system_tts_voice.clone());
                    }
                    match effective_provider.as_str() {
                        "deepseek" => {
                            match omni
                                .stream_deepseek_tts_to_audio(&self.audio, &sess, text, None, epoch)
                                .await
                            {
                                Ok(ok) => spoke = Some(Ok((text.to_string(), ok))),
                                Err(e) if is_explicit => spoke = Some(Err(e)),
                                Err(e) => {
                                    tracing::warn!(
                                        "DeepSeek TTS failed, falling back to system offline TTS: {e:#}"
                                    );
                                }
                            }
                        }
                        "bailian" | "openrouter" | "custom" => {
                            match omni
                                .synthesize_provider_tts(text, Some(&effective_provider), None)
                                .await
                            {
                                Ok(SynthesizedTts::Pcm24k { bytes, label }) if bytes.len() >= 2 => {
                                    let ok = self
                                        .audio
                                        .play_pcm24k_at(&sess, &bytes, text, &label, epoch)
                                        .await?;
                                    spoke = Some(Ok((text.to_string(), ok)));
                                }
                                Ok(SynthesizedTts::Pcm48k { samples, label }) if !samples.is_empty() => {
                                    let ok = self
                                        .audio
                                        .play_pcm48k_at(&sess, &samples, text, &label, None, epoch)
                                        .await?;
                                    spoke = Some(Ok((text.to_string(), ok)));
                                }
                                Ok(SynthesizedTts::UseSystem { voice_hint }) => {
                                    if voice_hint.is_some() {
                                        system_voice_hint = voice_hint;
                                    }
                                }
                                Ok(_) => {}
                                Err(e) if is_explicit => spoke = Some(Err(e)),
                                Err(e) => {
                                    tracing::warn!(
                                        "Cloud TTS ({effective_provider}) failed, falling back to system offline TTS: {e:#}"
                                    );
                                }
                            }
                        }
                        _ => {}
                    }
                } else if is_explicit
                    && matches!(
                        effective_provider.as_str(),
                        "deepseek" | "bailian" | "openrouter" | "custom"
                    )
                {
                    spoke = Some(Err(anyhow!("TTS 管理器尚未初始化")));
                }

                match spoke {
                    Some(r) => r,
                    None => {
                        let local_provider = match effective_provider.as_str() {
                            "macos_say" | "http" | "tone" | "espeak" => Some(effective_provider.as_str()),
                            "auto" => None,
                            _ => Some("system"),
                        };
                        self.audio
                            .speak_at_with_options(
                                &sess,
                                text,
                                system_voice_hint.as_deref(),
                                local_provider,
                                None,
                                epoch,
                            )
                            .await
                    }
                }
            }
        } else {
            // Offline UI testing without a connected robot
            tokio::time::sleep(Duration::from_millis(120)).await;
            Ok((text.to_string(), true))
        };

        if !self.led_user_locked.load(Ordering::Relaxed)
            && *self.led_preset.read().await == "speaking_wave"
        {
            *self.led_preset.write().await = if prev_preset == "alert_red" {
                "idle_breath".into()
            } else {
                prev_preset
            };
        }

        let (spoken, completed) = res?;
        self.push_transcript(
            "beni",
            &spoken,
            if completed { "spoken" } else { "interrupted" },
        )
        .await;
        Ok(json!({
            "spokenText": spoken,
            "completed": completed,
            "audio": self.audio.status().await,
        }))
    }

    pub async fn play_sfx(&self, sound_effect_id: u32) -> Result<Value> {
        if sound_effect_id > 1 {
            bail!("Beni SDK supports sound_effect_id 0 (bark) or 1 (happy) only");
        }
        let sess = self
            .current_session()
            .await
            .ok_or_else(|| anyhow!("Robot not connected"))?;
        self.audio
            .note_unreferenced_playback(sound_effect_id, if sound_effect_id == 0 { 700 } else { 450 });
        let rsp = sess
            .call_rpc("/cmd/speaker/play_cmd", &json!({ "sound_effect_id": sound_effect_id }), None)
            .await?;
        Ok(Value::Object(rsp.data))
    }

    /// Explicit user/Agent/Dashboard/ROS2 LED preset selection.
    /// `"auto"` / `"default"` / `"reset"` / `"idle_breath"` returns LEDs to automatic voice-reactive mode;
    /// any other preset locks LEDs so voice listening/speaking animations do NOT clobber the chosen effect.
    pub async fn set_led_preset(&self, preset: &str) {
        let trimmed = preset.trim();
        let (effective, locked) = match trimmed {
            "" | "auto" | "default" | "reset" | "idle_breath" => ("idle_breath", false),
            other => (other, true),
        };
        self.led_user_locked.store(locked, Ordering::Relaxed);
        *self.led_preset.write().await = effective.to_string();
        let voice_env = self.audio.voice_envelope().await;
        let pixels = render_led_preset(effective, 0.0, voice_env);
        *self.led_pixels.write().await = pixels;
        if let Some(sess) = self.current_session().await {
            let _ = self.publish_led_frame(&sess, pixels).await;
        }
    }

    /// Automatic voice/attention lifecycle LED hint (no-op while the user/Agent holds an explicit LED color/preset).
    pub async fn set_led_auto_preset(&self, preset: &str) {
        if self.led_user_locked.load(Ordering::Relaxed) {
            return;
        }
        *self.led_preset.write().await = preset.to_string();
    }

    /// Undo the `speaking_wave` override left behind when a `speak_now` future is dropped
    /// mid-flight (cancelled streaming speech) and so never reaches its own LED restore.
    pub(crate) async fn release_speaking_led(&self) {
        if self.led_user_locked.load(Ordering::Relaxed) {
            return;
        }
        let mut preset = self.led_preset.write().await;
        if *preset == "speaking_wave" {
            *preset = "idle_breath".into();
        }
    }

    /// Explicitly paint 14 RGBW LEDs and lock them against automatic voice-state overwrites
    /// until the user/Agent switches back to `"idle_breath"` / `"auto"`.
    pub async fn set_led_pixels(&self, pixels: [u32; 14]) -> Result<()> {
        self.led_user_locked.store(true, Ordering::Relaxed);
        *self.led_preset.write().await = "custom".into();
        *self.led_pixels.write().await = pixels;
        if let Some(sess) = self.current_session().await {
            self.publish_led_frame(&sess, pixels).await?;
        }
        Ok(())
    }

    /// G9 helper: step one LED pixel at a time to verify physical 0..13 ring geometry.
    pub async fn run_g9_led_walk(&self, step_ms: u64) -> Result<()> {
        let prev_locked = self.led_user_locked.load(Ordering::Relaxed);
        let prev_preset = self.led_preset.read().await.clone();
        let prev_pixels = *self.led_pixels.read().await;
        for idx in 0..14 {
            let mut arr = [0u32; 14];
            arr[idx] = 0x00FF8800; // bright emerald
            self.set_led_pixels(arr).await?;
            tokio::time::sleep(Duration::from_millis(step_ms.clamp(80, 1500))).await;
        }
        self.led_user_locked.store(prev_locked, Ordering::Relaxed);
        *self.led_preset.write().await = prev_preset;
        *self.led_pixels.write().await = prev_pixels;
        Ok(())
    }

    /// G7 11-item hardware audio calibration test runner.
    pub async fn run_g7_calibration(&self) -> Result<Value> {
        let sess = self
            .current_session()
            .await
            .ok_or_else(|| anyhow!("Robot not connected for G7 calibration"))?;
        let mut results = Vec::new();

        // 1. op_req(0) latency
        let open_ms = self.audio.ensure_call_open(&sess).await?;
        results.push(json!({ "item": "op_req(0) open", "ok": true, "latency_ms": open_ms }));

        // 2. 1 kHz pure sine tone 1.5s
        let t0 = Instant::now();
        let pcm = generate_sine_tone_pcm(1000.0, 1500, 0.45);
        let ok_tone = self.audio.play_pcm(&sess, &pcm, "G7 1kHz Sine", None).await?;
        results.push(json!({ "item": "1kHz sine tone (1.5s)", "ok": ok_tone, "elapsed_ms": t0.elapsed().as_millis() }));

        // 3. Built-in SFX 0 & 1
        let sfx0 = self.play_sfx(0).await.is_ok();
        let sfx1 = self.play_sfx(1).await.is_ok();
        results.push(json!({ "item": "SFX 0 (bark) & SFX 1 (happy)", "ok": sfx0 && sfx1 }));

        // 4. Speak the calibration result in the selected language.
        let t1 = Instant::now();
        let (line, label) = match self.conversation_language().await {
            crate::omni_realtime::ConversationLanguage::En => ("Hi, I'm Beni. The voice channel check passed.", "English TTS speech"),
            crate::omni_realtime::ConversationLanguage::Zh => ("你好呀，我是班尼，语音通道校准成功！", "Chinese TTS speech"),
        };
        let (spoken, ok_speech) = self.audio.speak_text(&sess, line, None).await?;
        results.push(json!({
            "item": label,
            "ok": ok_speech,
            "spoken": spoken,
            "elapsed_ms": t1.elapsed().as_millis()
        }));

        // 5. Close audio session cleanly
        self.audio.close_call(Some(&sess)).await;
        results.push(json!({ "item": "op_req(1) clean close", "ok": true }));

        Ok(json!({ "passed": ok_tone && ok_speech, "steps": results }))
    }

    pub async fn set_manual_intent(
        &self,
        role: ClientRole,
        forward: f32,
        turn: f32,
        gimbal_yaw: f32,
        pitch: f32,
    ) -> Result<()> {
        self.set_manual_intent_fps(role, forward, turn, gimbal_yaw, pitch, false, false, None)
            .await
    }

    pub async fn set_manual_intent_ex(
        &self,
        role: ClientRole,
        forward: f32,
        turn: f32,
        gimbal_yaw: f32,
        pitch: f32,
        jump: bool,
    ) -> Result<()> {
        self.set_manual_intent_fps(role, forward, turn, gimbal_yaw, pitch, jump, false, None)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn set_manual_intent_fps(
        &self,
        role: ClientRole,
        forward: f32,
        turn: f32,
        gimbal_yaw: f32,
        pitch: f32,
        jump: bool,
        boost: bool,
        height: Option<u8>,
    ) -> Result<()> {
        self.set_manual_intent_from(
            "manual", role, forward, turn, gimbal_yaw, pitch, jump, boost, height,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn set_manual_intent_from(
        &self,
        source: &str,
        role: ClientRole,
        forward: f32,
        turn: f32,
        gimbal_yaw: f32,
        pitch: f32,
        jump: bool,
        boost: bool,
        height: Option<u8>,
    ) -> Result<()> {
        if role != ClientRole::Debug {
            bail!("Manual joystick intent requires debug role");
        }
        if *self.mode.read().await != BodyMode::Ready {
            bail!("Robot is not in READY mode");
        }
        let safety_locked = self.config.read().await.companion_mode;
        if jump && safety_locked {
            bail!("安全锁开启中，已限制跳跃（关闭顶栏「安全锁」后可跳跃）");
        }
        let is_active_input = forward.abs() > 0.02
            || turn.abs() > 0.02
            || gimbal_yaw.abs() > 0.02
            || pitch.abs() > 0.02
            || jump;
        let should_yield_stream = {
            let mut j = self.joystick.lock().await;
            j.tx_armed = true;
            if let Some(h) = height {
                j.target_height = h.min(31);
            }
            if jump {
                j.jump_until = Some(Instant::now() + Duration::from_millis(220));
            }
            let had_stream = if is_active_input {
                // Immediately clear any in-flight autonomous curve or streaming lease so old
                // motion never resurrects once the 200 ms manual deadman expires.
                j.motion_curve = None;
                let had = j.stream_lease.is_some()
                    || j.stream_ramp_start.is_some()
                    || self.stream_motion_active.load(Ordering::Relaxed);
                j.stream_lease = None;
                j.stream_last_axes = [0.0; 4];
                j.stream_ramp_start = None;
                if had {
                    j.stream_gate = StreamingGateState::Yielded;
                }
                self.stream_motion_active.store(false, Ordering::Relaxed);
                had
            } else {
                false
            };
            j.manual_intent = Some(ManualIntent {
                forward,
                turn,
                gimbal_yaw,
                pitch,
                jump,
                boost: boost && !safety_locked,
                updated_at: Instant::now(),
            });
            had_stream
        };
        if is_active_input {
            let has_goal = self.stream_task_goal_id.lock().await.is_some();
            if should_yield_stream || has_goal {
                let _ = self.stream_signal_tx.send(StreamSignal::UserYield {
                    source: source.to_string(),
                });
            }
        }
        Ok(())
    }

    pub async fn stand_or_sit(&self, stand: bool) -> Result<()> {
        self.stand_or_sit_with_height(stand, None).await
    }

    pub async fn stand_or_sit_with_height(&self, stand: bool, height: Option<u8>) -> Result<()> {
        if stand && *self.mode.read().await != BodyMode::Ready {
            bail!("Cannot stand while robot is PAUSED or FAULT");
        }
        // When standing up, ensure firmware is actually in Camera/Manual mode (1, 0) so
        // joystick `islock=0` frames are accepted instead of silently ignored by Pet/Standby mode.
        if stand && self.current_session().await.is_some() {
            let need_manual = {
                let topics = self.latest_topics.read().await;
                topics.get("device/status/scheduler/status").map(|t| {
                    let cm = t.data.get("current_mode").and_then(Value::as_u64).unwrap_or(1);
                    let sm = t.data.get("sub_mode").and_then(Value::as_u64).unwrap_or(0);
                    cm != 1 || sm != 0
                })
            };
            if need_manual == Some(true) {
                let dm = self.preferred_manual_drive_mode();
                let _ = tokio::time::timeout(
                    Duration::from_millis(1800),
                    self.set_mission_mode(1, 0, Some(dm), Some(2)),
                )
                .await;
            }
        }
        let neutral_h = self.config.read().await.height_neutral;
        let mut j = self.joystick.lock().await;
        j.tx_armed = true;
        j.islock_synced = true;
        j.islock = if stand { 0 } else { 1 };
        if stand {
            j.target_height = height.unwrap_or(neutral_h).min(31);
        } else {
            j.target_height = neutral_h;
            j.jump_until = None;
        }
        Ok(())
    }

    async fn read_scheduler_posture(&self) -> Option<(u8, u64, u64, u64)> {
        let topics = self.latest_topics.read().await;
        let t = topics.get("device/status/scheduler/status")?;
        let is_locked = t.data.get("is_locked").and_then(Value::as_u64)? as u8;
        let cm = t.data.get("current_mode").and_then(Value::as_u64).unwrap_or(0);
        let sm = t.data.get("sub_mode").and_then(Value::as_u64).unwrap_or(0);
        let ego = t.data.get("ego_active").and_then(Value::as_u64).unwrap_or(0);
        Some((is_locked, cm, sm, ego))
    }

    async fn verify_hardware_posture(&self, target_islock: u8) -> Result<Value> {
        if self.read_scheduler_posture().await.is_none() {
            tokio::time::sleep(Duration::from_millis(250)).await;
            return Ok(json!({ "islock": target_islock, "verified": false }));
        }
        let started = Instant::now();
        let mut retried_manual = false;
        while started.elapsed() < Duration::from_millis(2600) {
            if let Some((hw_locked, cm, sm, ego)) = self.read_scheduler_posture().await {
                if (hw_locked == 0) == (target_islock == 0) {
                    return Ok(json!({
                        "islock": target_islock,
                        "hardware_is_locked": hw_locked,
                        "current_mode": cm,
                        "sub_mode": sm,
                        "ego_active": ego,
                        "verified": true,
                        "elapsed_ms": started.elapsed().as_millis() as u64,
                    }));
                }
                if target_islock == 0 && !retried_manual && started.elapsed() >= Duration::from_millis(900) {
                    retried_manual = true;
                    let dm = self.preferred_manual_drive_mode();
                    let _ = tokio::time::timeout(
                        Duration::from_millis(1200),
                        self.set_mission_mode(1, 0, Some(dm), Some(2)),
                    )
                    .await;
                }
            }
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
        let (hw_locked, cm, sm, ego) = self
            .read_scheduler_posture()
            .await
            .unwrap_or((if target_islock == 0 { 1 } else { 0 }, 0, 0, 0));
        // Mirror actual hardware lock state back so Dashboard/3D view does not show a false posture
        {
            let mut j = self.joystick.lock().await;
            j.islock = if hw_locked == 0 { 0 } else { 1 };
        }
        let action_cn = if target_islock == 0 { "站立" } else { "趴下收纳" };
        let hw_cn = if hw_locked == 0 { "站立(is_locked=0)" } else { "折叠锁定(is_locked=1)" };
        bail!(
            "已下发{action_cn}指令，但真机硬件反馈仍处于{hw_cn} (current_mode={cm}, sub_mode={sm}, ego_active={ego})，机器人实际并未完成{action_cn}，请如实告知用户并检查是否处于充电/待机或被固件拦截"
        )
    }

    /// Preferred Camera/Manual `drive_mode`: `0` (chassis steers, gimbal follows) while
    /// exclusive streaming mode is active so the head stays aligned with motion (`BENI-54`);
    /// `1` (independent gimbal, body follows) for regular manual piloting.
    pub(crate) fn preferred_manual_drive_mode(&self) -> u8 {
        if self.is_streaming_exclusive() { 0 } else { 1 }
    }

    pub async fn set_mission_mode(
        &self,
        mission_id: u8,
        sub_mode: u8,
        drive_mode: Option<u8>,
        control_orientation: Option<u8>,
    ) -> Result<Value> {
        self.set_mission_mode_ex(mission_id, sub_mode, drive_mode, control_orientation, None, None)
            .await
    }

    pub async fn set_mission_mode_ex(
        &self,
        mission_id: u8,
        sub_mode: u8,
        drive_mode: Option<u8>,
        control_orientation: Option<u8>,
        follow_distance_m: Option<f32>,
        parallel_follow: Option<bool>,
    ) -> Result<Value> {
        let sess = self
            .current_session()
            .await
            .ok_or_else(|| anyhow!("Robot not connected"))?;
        let mode_params: [u8; 9] = if mission_id == 1 && sub_mode == 0 {
            let dm = drive_mode.unwrap_or(1);
            let co = control_orientation.unwrap_or(2); // Default landscape so drive_mode=1 works!
            build_camera_manual_mode_params(dm, 0, co)?
        } else if mission_id == 1 && sub_mode == 2 {
            // Ordinary trailing (0) or parallel (1) follow: [0]=mode, [1..5]=f32 LE meters, [5..7]=i16 LE angle deg
            let mut mp = [0u8; 9];
            mp[0] = u8::from(parallel_follow.unwrap_or(false));
            let dist = follow_distance_m.unwrap_or(1.8).clamp(0.8, 5.0);
            mp[1..5].copy_from_slice(&dist.to_le_bytes());
            mp
        } else {
            [0u8; 9]
        };
        let payload = json!({
            "version": 1,
            "mission_id": mission_id,
            "sub_mode": sub_mode,
            "mode_params": format!("hex:{}", hex::encode(mode_params)),
        });
        let rsp = sess.call_rpc("/cmd/mission/request", &payload, None).await?;
        Ok(Value::Object(rsp.data))
    }

    pub async fn set_preview(&self, version: u8, enabled: bool, stream_mask: u8) -> Result<Value> {
        let sess = self
            .current_session()
            .await
            .ok_or_else(|| anyhow!("Robot not connected"))?;
        let sid_hex = format!("hex:{}", hex::encode(sess.session_id().await));
        // Main-only or disable prefers version=1 (beta firmware rejects version=2 with ret_code=2).
        // When stereo (bit1) is requested, try version=2 and auto-fallback to v1 if firmware returns ret_code=2.
        let try_v2 = version >= 2 && enabled && (stream_mask & 2 != 0);
        let mut rsp = if try_v2 {
            let payload = json!({
                "version": 2,
                "operation": 1,
                "enabled": 1,
                "session_id": sid_hex,
                "stream_mask": stream_mask,
            });
            let r = sess.call_rpc("/cmd/vt/sdk_preview_req", &payload, None).await?;
            let rc = r.data.get("ret_code").and_then(Value::as_u64).unwrap_or(255);
            if rc == 2 {
                tracing::warn!("sdk_preview_req v2 rejected (ret_code=2); falling back to v1 main camera");
                let fallback = json!({
                    "version": 1,
                    "operation": 1,
                    "enabled": 1,
                    "session_id": sid_hex,
                });
                sess.call_rpc("/cmd/vt/sdk_preview_req", &fallback, None).await?
            } else {
                r
            }
        } else {
            let payload = json!({
                "version": 1,
                "operation": 1,
                "enabled": u8::from(enabled),
                "session_id": sid_hex,
            });
            sess.call_rpc("/cmd/vt/sdk_preview_req", &payload, None).await?
        };

        let ret_code = rsp.data.get("ret_code").and_then(Value::as_u64).unwrap_or(255);
        if ret_code != 0 {
            bail!("Robot rejected sdk_preview_req (ret_code={ret_code}): {:?}", rsp.data);
        }

        let effective_mask = rsp
            .data
            .get("stream_mask")
            .and_then(Value::as_u64)
            .map(|v| v as u8)
            .unwrap_or_else(|| if enabled { if try_v2 { stream_mask } else { 1 } } else { 0 });

        {
            let mut vm = self.video_meta.write().await;
            vm.active_stream_mask = effective_mask;
            if effective_mask & 2 == 0 {
                vm.stereo_bitrate_kbps = 0;
                vm.stereo_fps = 0.0;
            }
            if effective_mask & 1 == 0 {
                vm.main_bitrate_kbps = 0;
                vm.main_fps = 0.0;
            }
        }

        if enabled && effective_mask != 0 {
            let req_main = effective_mask & 1 != 0;
            let req_stereo = effective_mask & 2 != 0;
            if req_main {
                sess.request_keyframe(VideoTrackKind::Main).await;
            }
            if req_stereo {
                sess.request_keyframe(VideoTrackKind::Stereo).await;
            }
            let sess_pli = sess.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(250)).await;
                if req_main {
                    sess_pli.request_keyframe(VideoTrackKind::Main).await;
                }
                if req_stereo {
                    sess_pli.request_keyframe(VideoTrackKind::Stereo).await;
                }
            });
        } else {
            self.video_decoder.reset().await;
            let mut vm = self.video_meta.write().await;
            vm.main_frames = 0;
            vm.stereo_frames = 0;
            vm.last_main_ms = None;
            vm.last_stereo_ms = None;
            vm.last_main_size = 0;
            vm.last_stereo_size = 0;
            vm.main_bitrate_kbps = 0;
            vm.stereo_bitrate_kbps = 0;
            vm.main_fps = 0.0;
            vm.stereo_fps = 0.0;
            vm.active_stream_mask = 0;
        }
        Ok(Value::Object(std::mem::take(&mut rsp.data)))
    }

    pub async fn set_tracking(&self, selected_id: u8, start: bool) -> Result<Value> {
        self.set_tracking_ex(selected_id, start, None, None, None).await
    }

    pub async fn set_tracking_ex(
        &self,
        selected_id: u8,
        start: bool,
        selected_pos_x: Option<f32>,
        selected_pos_y: Option<f32>,
        request_mode: Option<u8>,
    ) -> Result<Value> {
        let sess = self
            .current_session()
            .await
            .ok_or_else(|| anyhow!("Robot not connected"))?;

        // Auto-resolve normalized center_pos_x / center_pos_y from live `device/data/tracking/target_data`
        let (mut px, mut py) = (selected_pos_x.unwrap_or(0.0), selected_pos_y.unwrap_or(0.0));
        if start && (selected_pos_x.is_none() || selected_pos_y.is_none()) {
            let topics = self.latest_topics.read().await;
            if let Some(obs) = topics.get("device/data/tracking/target_data") {
                if let Some(arr) = obs.data.get("targets").and_then(Value::as_array) {
                    if let Some(t) = arr
                        .iter()
                        .find(|item| item.get("id").and_then(Value::as_u64) == Some(selected_id as u64))
                    {
                        if selected_pos_x.is_none() {
                            if let Some(x) = t.get("center_pos_x").and_then(Value::as_f64) {
                                px = x as f32;
                            }
                        }
                        if selected_pos_y.is_none() {
                            if let Some(y) = t.get("center_pos_y").and_then(Value::as_f64) {
                                py = y as f32;
                            }
                        }
                    }
                }
            }
        }
        if !start {
            px = 0.0;
            py = 0.0;
        }
        let req_mode = request_mode.unwrap_or(0);
        let rsp = sess
            .call_rpc(
                "/cmd/tracking/ctrl_cmd",
                &json!({
                    "selected_id": selected_id,
                    "start_tracking": u8::from(start),
                    "selected_pos_x": px,
                    "selected_pos_y": py,
                    "request_mode": req_mode,
                    "reserved1": 0,
                    "reserved2": 0,
                    "reserved3": 0
                }),
                None,
            )
            .await?;
        Ok(json!({
            "ack": Value::Object(rsp.data),
            "sent": {
                "selected_id": selected_id,
                "start_tracking": u8::from(start),
                "selected_pos_x": px,
                "selected_pos_y": py,
                "request_mode": req_mode,
            }
        }))
    }

    /// Return live visual tracking targets (`device/data/tracking/target_data`) and tracking status.
    /// Auto-starts camera preview if requested and no recent video frames are flowing.
    pub async fn vision_targets(&self, ensure_preview: bool) -> Value {
        if ensure_preview && self.current_session().await.is_some() {
            let needs_preview = self
                .video_decoder
                .latest_frame(VideoDecoderHub::parse_camera("main"))
                .await
                .is_none_or(|f| now_ms().saturating_sub(f.decoded_ms) > 3_000);
            if needs_preview {
                let _ = self.set_preview(2, true, 1).await;
                let is_local_mock = self.timeline.read().await.robot_addr.starts_with("127.0.0.1:");
                tokio::time::sleep(Duration::from_millis(if is_local_mock { 120 } else { 700 })).await;
            }
        }
        let topics = self.latest_topics.read().await;
        let target_obs = topics.get("device/data/tracking/target_data");
        let status_obs = topics.get("device/status/tracking/status");
        let sched_obs = topics.get("device/status/scheduler/status");
        let vm = self.video_meta.read().await.clone();

        let target_data = target_obs
            .map(|o| o.data.clone())
            .unwrap_or_else(|| json!({ "target_count": 0, "targets": [] }));
        let tracking_status = status_obs
            .map(|o| o.data.clone())
            .unwrap_or_else(|| json!({}));
        let scheduler_status = sched_obs
            .map(|o| o.data.clone())
            .unwrap_or_else(|| json!({}));

        json!({
            "target_count": target_data.get("target_count").and_then(Value::as_u64).unwrap_or(0),
            "targets": target_data.get("targets").cloned().unwrap_or_else(|| json!([])),
            "target_data_updated_ms": target_obs.map(|o| o.last_rx_ms),
            "tracking_status": tracking_status,
            "scheduler_status": scheduler_status,
            "video": {
                "main_frames": vm.main_frames,
                "stereo_frames": vm.stereo_frames,
            },
            "hint": "Use `beni_tracking` with `selected_id` from `targets[].id` (coordinates auto-filled), then `beni_set_mode` (mission_id=1, sub_mode=1 Spotlight or sub_mode=2 Follow). When `tracking_status.status==1` and `0 < horizontal_dis < 65535`, `horizontal_dis` is the measured horizontal target distance in cm."
        })
    }

    /// Control Beni's onboard camera (status / photo / zoom / record_start / record_stop).
    pub async fn camera_control(&self, action: &str, zoom: Option<f32>) -> Result<Value> {
        let act = action.trim().to_lowercase();
        if act == "status" {
            let topics = self.latest_topics.read().await;
            let status = topics
                .get("device/status/camera/status")
                .map(|o| o.data.clone())
                .unwrap_or_else(|| json!({}));
            let controls = topics
                .get("device/status/camera/capture_controls")
                .map(|o| o.data.clone())
                .unwrap_or_else(|| json!({}));
            return Ok(json!({ "status": status, "capture_controls": controls }));
        }
        let sess = self
            .current_session()
            .await
            .ok_or_else(|| anyhow!("Robot not connected"))?;
        match act.as_str() {
            "photo" | "capture" | "take_photo" => {
                let payload = json!({
                    "cmd_type": 1,
                    "trigger_flags": 1,
                    "zoom_data": 0,
                    "eis_enable": 0,
                    "eis_level": 0,
                    "horizon_lock": 0,
                    "storage_type": 0,
                    "raw_record_enable": 0,
                    "record_profile_id": 0,
                    "vt_config_index": 0,
                    "pro_mode_enable": 0,
                    "exp_time_index": 0
                });
                sess.publish_topic("/cmd/camera/unified_cmd", &payload, None).await?;
                Ok(json!({ "action": "photo", "sent": true }))
            }
            "zoom" => {
                let z = (zoom.unwrap_or(1.0).clamp(1.0, 2.0) * 10.0).round() as u8;
                let payload = json!({
                    "cmd_type": 4,
                    "trigger_flags": 0,
                    "zoom_data": z,
                    "eis_enable": 0,
                    "eis_level": 0,
                    "horizon_lock": 0,
                    "storage_type": 0,
                    "raw_record_enable": 0,
                    "record_profile_id": 0,
                    "vt_config_index": 0,
                    "pro_mode_enable": 0,
                    "exp_time_index": 0
                });
                sess.publish_topic("/cmd/camera/unified_cmd", &payload, None).await?;
                Ok(json!({ "action": "zoom", "zoom_x": (z as f32) / 10.0, "zoom_data": z }))
            }
            "record_start" | "start_record" => {
                let req_id = now_ms();
                let rsp = sess
                    .call_rpc(
                        "/cmd/camera/record_req",
                        &json!({ "action": 1, "request_id": req_id }),
                        None,
                    )
                    .await?;
                Ok(json!({ "action": "record_start", "ack": Value::Object(rsp.data) }))
            }
            "record_stop" | "stop_record" => {
                let req_id = now_ms();
                let rsp = sess
                    .call_rpc(
                        "/cmd/camera/record_req",
                        &json!({ "action": 2, "request_id": req_id }),
                        None,
                    )
                    .await?;
                Ok(json!({ "action": "record_stop", "ack": Value::Object(rsp.data) }))
            }
            _ => bail!("Unknown camera action `{action}`; expected status|photo|zoom|record_start|record_stop"),
        }
    }

    /// Raw SDK topic publisher/RPC caller for the Protocol Explorer (`debug` role ONLY!).
    pub async fn send_raw_topic(
        &self,
        role: ClientRole,
        topic_or_key: &str,
        data: Value,
        expect_rpc: bool,
    ) -> Result<Value> {
        if !role.can_call_raw_topics() {
            bail!("Forbidden: raw topic explorer requires `debug` role (guardian/agent blocked)");
        }
        let spec = self
            .registry
            .resolve(topic_or_key)
            .ok_or_else(|| anyhow!("Unknown SDK topic: {topic_or_key}"))?;
        match spec.danger_tier {
            DangerTier::T2 if !self.unlocked_t2.load(Ordering::Relaxed) => {
                bail!("Topic {} is tier T2 (motion/mode); unlock T2 in Dashboard first", spec.topic);
            }
            DangerTier::T3 if !self.unlocked_t3.load(Ordering::Relaxed) => {
                bail!("Topic {} is tier T3 (system/destructive); unlock T3 in Dashboard first", spec.topic);
            }
            _ => {}
        }
        let sess = self
            .current_session()
            .await
            .ok_or_else(|| anyhow!("Robot not connected"))?;

        self.observed_topics.write().await.insert(spec.key.clone());

        if expect_rpc && spec.response_topic.is_some() {
            let rsp = sess.call_rpc(&spec.topic, &data, None).await?;
            self.log_tx(&spec.key, rsp.header_seq_num, &data).await;
            Ok(json!({
                "mode": "rpc",
                "request_topic": spec.topic,
                "response_topic": rsp.topic,
                "seq_num": rsp.header_seq_num,
                "data": rsp.data,
            }))
        } else {
            let raw = sess.publish_topic(&spec.topic, &data, None).await?;
            self.log_tx(&spec.key, None, &data).await;
            Ok(json!({
                "mode": "oneway",
                "topic": spec.topic,
                "bytes_hex": hex::encode(raw),
            }))
        }
    }

    async fn log_tx(&self, key: &str, seq_num: Option<u32>, data: &Value) {
        let entry = PacketLogEntry {
            ts_ms: now_ms(),
            direction: "tx".into(),
            key: key.to_string(),
            seq_num,
            raw_hex: String::new(),
            data: Some(data.clone()),
            error: None,
        };
        let mut log = self.packet_log.write().await;
        if log.len() >= 300 {
            log.pop_front();
        }
        log.push_back(entry.clone());
        drop(log);
        self.write_capture_line(&entry).await;
    }

    pub async fn toggle_capture(&self, enable: bool) -> Result<Option<String>> {
        let mut guard = self.capture_file.lock().await;
        if !enable {
            *guard = None;
            return Ok(None);
        }
        if let Some((path, _)) = guard.as_ref() {
            return Ok(Some(path.clone()));
        }
        let dir = self.config.read().await.record_dir.clone();
        tokio::fs::create_dir_all(&dir).await?;
        let filename = format!("beni-capture-{}.jsonl", chrono::Utc::now().format("%Y%m%d-%H%M%S"));
        let full = dir.join(&filename);
        let file = tokio::fs::File::create(&full).await?;
        let path_str = full.to_string_lossy().to_string();
        *guard = Some((path_str.clone(), file));
        Ok(Some(path_str))
    }

    async fn write_capture_line(&self, entry: &PacketLogEntry) {
        let mut guard = self.capture_file.lock().await;
        if let Some((_, file)) = guard.as_mut() {
            if let Ok(mut line) = serde_json::to_string(entry) {
                line.push('\n');
                let _ = file.write_all(line.as_bytes()).await;
            }
        }
    }

    pub async fn reset_odometry(&self) -> OdomEstimate {
        let mut odom = self.odometry.lock().await;
        odom.reset_origin();
        odom.estimate()
    }

    pub async fn update_odom_config(&self, cfg: OdomConfig) -> OdomConfig {
        let mut odom = self.odometry.lock().await;
        odom.set_config(cfg.clone());
        cfg
    }

    pub async fn odometry_estimate(&self) -> OdomEstimate {
        self.odometry.lock().await.estimate()
    }

    pub async fn imu_diagnostics_report(&self) -> crate::imu_diag::ImuDiagnosticsReport {
        self.imu_diag.lock().await.report()
    }

    pub async fn reset_imu_diagnostics(&self) -> crate::imu_diag::ImuDiagnosticsReport {
        let mut diag = self.imu_diag.lock().await;
        diag.reset();
        diag.report()
    }

    pub async fn odom_modules(&self) -> (LocalizationModuleInfo, Vec<LocalizationModuleInfo>) {
        let odom = self.odometry.lock().await;
        (odom.active_info(), odom.available_modules())
    }

    pub async fn load_odom_module(&self, module_id: &str) -> Result<LocalizationModuleInfo, String> {
        let mut odom = self.odometry.lock().await;
        let info = odom.load(module_id)?;
        if let Ok(mut guard) = self.localization_kind.write() {
            *guard = info.kind;
        }
        info!(module = %info.id, kind = ?info.kind, "Hot-swapped localization module");
        Ok(info)
    }

    pub async fn inject_external_pose(&self, pose: ExternalPoseInput) -> Result<OdomEstimate, String> {
        let mut odom = self.odometry.lock().await;
        if !odom.update_external_pose(&pose) {
            return Err(format!(
                "Active localization module '{}' does not accept external pose fusion (load `wheel_eskf` or `external`)",
                odom.active_info().id
            ));
        }
        let info = odom.active_info();
        if let Ok(mut guard) = self.localization_kind.write() {
            *guard = info.kind;
        }
        Ok(odom.estimate())
    }

    // -------------------------------------------------------------------------
    // ClawSpine BodyProtocol 2.1 Implementation
    // -------------------------------------------------------------------------

    pub fn body_manifest(&self) -> BodyManifest {
        let loc_kind = self
            .localization_kind
            .read()
            .map(|g| *g)
            .unwrap_or(LocalizationKind::None);
        let mut modalities = vec![
            "vision".into(),
            "voice_egress".into(),
            "mic_level".into(),
            "led_14".into(),
            "sfx".into(),
            "imu".into(),
            "encoders".into(),
            "joystick".into(),
        ];
        let mut frames = vec![
            "base_link".into(),
            "gimbal_link".into(),
            "camera_main".into(),
            "camera_stereo".into(),
        ];
        if loc_kind != LocalizationKind::None {
            modalities.push("wheel_odometry".into());
            frames.insert(0, "odom".into());
        }
        BodyManifest {
            protocol_version: BODY_PROTOCOL_VERSION.into(),
            robot_id: "beni-01".into(),
            embodiment: "wheeled_biped".into(),
            localization: loc_kind.as_str().into(),
            modalities,
            authorization: "guardian_required_for_resume".into(),
            envelope_enforcement: EnvelopeEnforcement {
                hz: 50,
                by: "beni-daemon".into(),
            },
            frames,
            cameras: vec!["main".into(), "stereo".into()],
            signals: vec![
                SignalSpec { name: "battery_soc".into(), unit: "%".into(), hz: 5.0 },
                SignalSpec { name: "velocity_cms".into(), unit: "cm/s".into(), hz: 5.0 },
                SignalSpec { name: "obstacle_cm".into(), unit: "cm".into(), hz: 5.0 },
                SignalSpec { name: "mic_level".into(), unit: "dBFS_0_100".into(), hz: 5.0 },
                SignalSpec { name: "pitch_deg".into(), unit: "deg".into(), hz: 5.0 },
                SignalSpec { name: "gimbal_deg".into(), unit: "deg".into(), hz: 5.0 },
            ],
            resources: vec![
                "base".into(),
                "gimbal".into(),
                "voice".into(),
                "led".into(),
                "camera".into(),
                "stunt".into(),
            ],
            skills: vec![
                SkillSpec {
                    name: "say".into(),
                    description: "Speak natural text through Beni's speaker (48kHz Opus downlink).".into(),
                    params: json!({ "text": "string" }),
                    resources: vec!["voice".into()],
                    default_wait_ms: 8000,
                    on_attention: OnAttentionPolicy::Continue,
                    preemptible: PreemptiblePolicy::Anytime,
                    stage: "prod".into(),
                    tier: Some("T0".into()),
                    roles: Some(vec!["agent".into(), "guardian".into(), "debug".into()]),
                    on_owner_disconnect: Some(OnOwnerDisconnectPolicy::Continue),
                },
                SkillSpec {
                    name: "play_sfx".into(),
                    description: "Play built-in Beni expressive sound effect (0=bark, 1=happy).".into(),
                    params: json!({ "sound_effect_id": "0|1" }),
                    resources: vec!["voice".into()],
                    default_wait_ms: 1500,
                    on_attention: OnAttentionPolicy::Continue,
                    preemptible: PreemptiblePolicy::Anytime,
                    stage: "prod".into(),
                    tier: Some("T0".into()),
                    roles: Some(vec!["agent".into(), "guardian".into(), "debug".into()]),
                    on_owner_disconnect: Some(OnOwnerDisconnectPolicy::Continue),
                },
                SkillSpec {
                    name: "set_led".into(),
                    description: "Set Beni's 14-LED RGBW ring to an expressive emotion preset.".into(),
                    params: json!({ "preset": "idle_breath|listening_cyan|thinking_amber|speaking_wave|happy_rainbow|alert_red|off" }),
                    resources: vec!["led".into()],
                    default_wait_ms: 500,
                    on_attention: OnAttentionPolicy::Continue,
                    preemptible: PreemptiblePolicy::Anytime,
                    stage: "prod".into(),
                    tier: Some("T0".into()),
                    roles: Some(vec!["agent".into(), "guardian".into(), "debug".into()]),
                    on_owner_disconnect: Some(OnOwnerDisconnectPolicy::Continue),
                },
                SkillSpec {
                    name: "gesture".into(),
                    description: "Perform a safe expressive companion gesture (nod, shake_head, tilt_curious, happy_wiggle, crouch_shy).".into(),
                    params: json!({ "kind": "nod|shake_head|tilt_curious|happy_wiggle|crouch_shy", "duration_ms": "number (default 1400)" }),
                    resources: vec!["gimbal".into(), "base".into()],
                    default_wait_ms: 2500,
                    on_attention: OnAttentionPolicy::Slow,
                    preemptible: PreemptiblePolicy::Anytime,
                    stage: "prod".into(),
                    tier: Some("T1".into()),
                    roles: Some(vec!["agent".into(), "guardian".into(), "debug".into()]),
                    on_owner_disconnect: Some(OnOwnerDisconnectPolicy::Hold),
                },
                SkillSpec {
                    name: "move_twist".into(),
                    description: "Drive or turn Beni safely in body frame with real-odometry closed-loop `distance_m` and calibrated `angle_deg` (obstacle-capped at 50cm). Prefer `distance_m` (+forward/-backward in meters, e.g. 0.5) and `angle_deg` (NEGATIVE=LEFT/左转 e.g. -90, POSITIVE=RIGHT/右转 e.g. +90). SIGN CONVENTION (joystick right-positive, OPPOSITE of ROS yaw): turn < 0 = TURN LEFT (左转), turn > 0 = TURN RIGHT (右转); forward > 0 = FORWARD (前进), forward < 0 = BACKWARD (后退); gimbal_yaw < 0 = LOOK LEFT (向左转头), gimbal_yaw > 0 = LOOK RIGHT (向右转头); pitch > 0 = UP (抬头), pitch < 0 = DOWN (低头).".into(),
                    params: json!({
                        "distance_m": "Optional closed-loop target distance in meters (-2.5..2.5; +forward/前进, -backward/后退, e.g. 0.5 for 50cm)",
                        "angle_deg": "Optional calibrated yaw turn in degrees (-180..180; NEGATIVE=LEFT/左转 e.g. -90, POSITIVE=RIGHT/右转 e.g. +90)",
                        "forward": "-0.78..0.78 (+forward/前进, -backward/后退; auto deadzone-compensated)",
                        "turn": "-0.78..0.78 (NEGATIVE=LEFT/左转, POSITIVE=RIGHT/右转; auto deadzone-compensated)",
                        "gimbal_yaw": "-0.65..0.65 (NEGATIVE=LEFT/向左看, POSITIVE=RIGHT/向右看)",
                        "pitch": "-1.0..1.0 (POSITIVE=UP/抬头, NEGATIVE=DOWN/低头)",
                        "duration_ms": "200..8000 (default 1400 for wheel moves, 800 for gimbal-only)"
                    }),
                    resources: vec!["base".into()],
                    default_wait_ms: 10_000,
                    on_attention: OnAttentionPolicy::Slow,
                    preemptible: PreemptiblePolicy::Anytime,
                    stage: "prod".into(),
                    tier: Some("T2".into()),
                    roles: Some(vec!["agent".into(), "guardian".into(), "debug".into()]),
                    on_owner_disconnect: Some(OnOwnerDisconnectPolicy::Hold),
                },
                SkillSpec {
                    name: "stand_up".into(),
                    description: "Stand Beni up (islock=0).".into(),
                    params: json!({}),
                    resources: vec!["base".into()],
                    default_wait_ms: 2000,
                    on_attention: OnAttentionPolicy::Slow,
                    preemptible: PreemptiblePolicy::AtSafePoint,
                    stage: "prod".into(),
                    tier: Some("T2".into()),
                    roles: Some(vec!["agent".into(), "guardian".into(), "debug".into()]),
                    on_owner_disconnect: Some(OnOwnerDisconnectPolicy::Hold),
                },
                SkillSpec {
                    name: "sit_down".into(),
                    description: "Safely fold/sit Beni down (islock=1).".into(),
                    params: json!({}),
                    resources: vec!["base".into()],
                    default_wait_ms: 2000,
                    on_attention: OnAttentionPolicy::Continue,
                    preemptible: PreemptiblePolicy::AtSafePoint,
                    stage: "prod".into(),
                    tier: Some("T1".into()),
                    roles: Some(vec!["agent".into(), "guardian".into(), "debug".into()]),
                    on_owner_disconnect: Some(OnOwnerDisconnectPolicy::Continue),
                },
                SkillSpec {
                    name: "track_target".into(),
                    description: "Start or stop visual target tracking on a detected target ID.".into(),
                    params: json!({ "selected_id": "number", "start": "boolean" }),
                    resources: vec!["base".into(), "gimbal".into(), "camera".into()],
                    default_wait_ms: 1500,
                    on_attention: OnAttentionPolicy::Slow,
                    preemptible: PreemptiblePolicy::Anytime,
                    stage: "prod".into(),
                    tier: Some("T2".into()),
                    roles: Some(vec!["agent".into(), "guardian".into(), "debug".into()]),
                    on_owner_disconnect: Some(OnOwnerDisconnectPolicy::Hold),
                },
                SkillSpec {
                    name: "set_preview".into(),
                    description: "Toggle main/stereo H.265 video preview stream.".into(),
                    params: json!({ "enabled": "boolean", "stream_mask": "1=main,2=stereo,3=both" }),
                    resources: vec!["camera".into()],
                    default_wait_ms: 1500,
                    on_attention: OnAttentionPolicy::Continue,
                    preemptible: PreemptiblePolicy::Anytime,
                    stage: "prod".into(),
                    tier: Some("T0".into()),
                    roles: Some(vec!["agent".into(), "guardian".into(), "debug".into()]),
                    on_owner_disconnect: Some(OnOwnerDisconnectPolicy::Continue),
                },
                SkillSpec {
                    name: "stream_task".into(),
                    description: "Continuous visual-motor streaming sub-loop holding base and gimbal.".into(),
                    params: json!({ "task_id": "string" }),
                    resources: vec!["base".into(), "gimbal".into()],
                    default_wait_ms: 60_000,
                    on_attention: OnAttentionPolicy::Slow,
                    preemptible: PreemptiblePolicy::Anytime,
                    stage: "prod".into(),
                    tier: Some("T2".into()),
                    roles: Some(vec!["agent".into(), "guardian".into(), "debug".into()]),
                    on_owner_disconnect: Some(OnOwnerDisconnectPolicy::Hold),
                },
            ],
            envelope: json!({
                "maxSpeedCompanionMs": 0.4,
                "minObstacleCm": 50,
                "stuntsDisabledInCompanion": true,
                "deadmanMs": 200,
            }),
            supervision: "companion_safety_envelope".into(),
        }
    }

    pub async fn body_state(&self) -> BodyState {
        let mode = *self.mode.read().await;
        let pause = self.pause_info.read().await.clone();
        let fault = self.fault_info.read().await.clone();
        let sess = self.current_session().await;
        let link = Some(BodyLinkInfo {
            connected: sess.is_some(),
            stale_ms: sess.as_ref().map(|s| s.session_stale_ms()).unwrap_or(999_999),
        });
        let health = self.hms.read().await.to_health_items();

        let mut active_goals = Vec::new();
        for g_arc in self.goals.read().await.values() {
            let g = g_arc.lock().await;
            if matches!(g.goal.status, GoalStatus::Accepted | GoalStatus::Running) {
                active_goals.push(BodyGoalSummary {
                    id: g.goal.id.clone(),
                    skill: g.goal.skill.clone(),
                    resources: g.goal.resources.clone(),
                    epoch: g.goal.epoch,
                    status: g.goal.status,
                });
            }
        }

        let topics = self.latest_topics.read().await;
        let rstat = topics.get("device/status/robot/status").map(|s| &s.data);
        let sched = topics.get("device/status/scheduler/status").map(|s| &s.data);
        let pmu = topics.get("device/status/pmu/osd_status").map(|s| &s.data);
        let mic = topics.get("device/status/mic/status").map(|s| &s.data);
        let cam = topics.get("device/status/camera/status").map(|s| &s.data);
        let track = topics.get("device/status/tracking/status").map(|s| &s.data);
        let audio = self.audio.status().await;

        let is_locked_val = sched
            .and_then(|d| d.get("is_locked"))
            .and_then(Value::as_u64)
            .unwrap_or(1);
        let body_height_mm = rstat
            .and_then(|d| d.get("height"))
            .and_then(Value::as_u64)
            .filter(|&h| h > 0);
        // Open-Beni MJCF/URDF geometry: camera optical center sits 7.2 cm above hip axle
        // (headYaw 3.69 + headTilt 0.90 + lens TY 2.61 cm).
        let camera_lens_height_cm = body_height_mm
            .map(|h| ((h as f64 / 10.0 + 7.2) * 10.0).round() / 10.0)
            .unwrap_or(if is_locked_val == 0 { 18.0 } else { 12.0 });
        let camera_zoom_x = cam
            .and_then(|d| d.get("zoom_data"))
            .and_then(Value::as_u64)
            .filter(|&z| z > 0)
            .map(|z| (z as f64) / 10.0);
        let camera_eis_status = cam
            .and_then(|d| d.get("eis_status"))
            .cloned()
            .unwrap_or(json!(null));
        let tracking_distance_cm = track.and_then(|d| {
            let active = d.get("status").and_then(Value::as_u64) == Some(1);
            let dis = d.get("horizontal_dis").and_then(Value::as_u64)?;
            if active && dis > 0 && dis < 65535 {
                Some(dis)
            } else {
                None
            }
        });

        let odom = self.odometry.lock().await.estimate();
        let digest = json!({
            "battery_soc": pmu.and_then(|d| d.get("soc")).cloned().unwrap_or(json!(null)),
            "robot_state": rstat.and_then(|d| d.get("robot_state")).cloned().unwrap_or(json!(null)),
            "velocity_cms": rstat.and_then(|d| d.get("velocity")).cloned().unwrap_or(json!(0)),
            "obstacle_cm": rstat.and_then(|d| d.get("obstacle_dis")).cloned().unwrap_or(json!(null)),
            "body_height_mm": body_height_mm,
            "camera_lens_height_cm": camera_lens_height_cm,
            "camera_zoom_x": camera_zoom_x,
            "camera_eis_status": camera_eis_status,
            "tracking_distance_cm": tracking_distance_cm,
            "pitch_01deg": rstat.and_then(|d| d.get("pitch_angle")).cloned().unwrap_or(json!(0)),
            "gimbal_01deg": rstat.and_then(|d| d.get("gimbal_angle")).cloned().unwrap_or(json!(0)),
            "mission_mode": sched.and_then(|d| d.get("current_mode")).cloned().unwrap_or(json!(null)),
            "ego_active": sched.and_then(|d| d.get("ego_active")).cloned().unwrap_or(json!(0)),
            "suppress_onboard_ego": self.config.read().await.suppress_onboard_ego,
            "speech_body_sway": self.config.read().await.speech_body_sway,
            "silent_action_loop": self.config.read().await.silent_action_loop,
            "robot_name": self.config.read().await.robot_name,
            "soul_path": self.config.read().await.soul_path.display().to_string(),
            "is_locked": is_locked_val,
            "is_paused": sched.and_then(|d| d.get("is_paused")).cloned().unwrap_or(json!(0)),
            "mic_level": mic.and_then(|d| d.get("input_level")).cloned().unwrap_or(json!(0)),
            "speaking": audio.speaking,
            "audio_call_open": audio.call_open,
            "led_preset": self.led_preset.read().await.clone(),
            "led_locked": self.led_user_locked.load(Ordering::Relaxed),
            "localization": odom.localization_kind,
            "odom": {
                "module": odom.module_id,
                "x": odom.x,
                "y": odom.y,
                "z": odom.z,
                "yaw": odom.yaw,
                "vx": odom.vx,
                "wz": odom.wz,
                "distance_m": odom.distance_traveled_m,
                "slip": odom.slip_detected,
                "mahalanobis_sq": odom.mahalanobis_sq,
                "stationary": odom.stationary,
                "grounded": odom.grounded,
            },
        });

        BodyState {
            mode,
            fault,
            pause,
            link,
            health,
            active_goals,
            digest,
        }
    }

    pub async fn check_plan(&self, skill: &str, params: &Value) -> CheckPlanResult {
        let mut violations = Vec::new();
        let mode = *self.mode.read().await;
        if mode == BodyMode::Paused {
            violations.push("Robot is PAUSED; guardian resume required".into());
        }
        if mode == BodyMode::Fault {
            violations.push("Robot has active HMS FAULT".into());
        }
        let manifest = self.body_manifest();
        let spec = manifest.skills.iter().find(|s| s.name == skill);
        if spec.is_none() {
            violations.push(format!("Unknown skill: {skill}"));
        }
        let cfg = self.config.read().await.clone();
        if cfg.companion_mode && (skill == "jump" || skill == "flip" || skill.contains("stunt")) {
            violations.push("Stunts are hard-disabled in companion mode".into());
        }
        let obstacle_cm = self
            .latest_topics
            .read()
            .await
            .get("device/status/robot/status")
            .and_then(|s| s.data.get("obstacle_dis"))
            .and_then(Value::as_u64);
        if skill == "move_twist" {
            let fwd = params.get("forward").and_then(Value::as_f64).unwrap_or(0.0);
            let dist = params.get("distance_m").and_then(Value::as_f64).unwrap_or(0.0);
            let obs = obstacle_cm.unwrap_or(0);
            if cfg.companion_mode && (fwd > 0.0 || dist > 0.0) && obs > 0 && obs < 50 {
                violations.push(format!(
                    "Forward motion blocked: obstacle at {}cm (< 50cm)",
                    obs
                ));
            }
        }
        CheckPlanResult {
            ok: violations.is_empty(),
            reachable: spec.is_some(),
            min_clearance_m: obstacle_cm.map(|c| c as f64 / 100.0),
            estimated_duration_s: params
                .get("duration_ms")
                .and_then(Value::as_f64)
                .map(|ms| ms / 1000.0)
                .or(Some(1.5)),
            violations,
            details: None,
        }
    }

    pub async fn start_goal(
        self: &Arc<Self>,
        owner_client: &str,
        role: ClientRole,
        skill: &str,
        params: Value,
    ) -> Result<BodyGoal> {
        let mode = *self.mode.read().await;
        if self.is_streaming_exclusive() && skill != "stream_task" {
            bail!("流式模式已开启，原 Agent 模式已禁用");
        }
        if mode == BodyMode::Paused {
            bail!("Robot is PAUSED; guardian resume required before starting skill `{skill}`");
        }
        if mode == BodyMode::Fault {
            bail!("Robot is in FAULT mode; clear HMS faults first");
        }
        let manifest = self.body_manifest();
        let spec = manifest
            .skills
            .iter()
            .find(|s| s.name == skill)
            .ok_or_else(|| anyhow!("Unknown skill `{skill}`"))?
            .clone();

        if self.config.read().await.companion_mode && spec.resources.iter().any(|r| r == "stunt") {
            bail!("Stunt skills are hard-disabled in companion mode");
        }
        if role == ClientRole::ChildSurface {
            bail!("ChildSurface role cannot directly invoke actuator skills; use voice utterance");
        }

        // Preempt ONLY running goals with overlapping resources (disjoint goals run concurrently!)
        let new_res: HashSet<&str> = spec.resources.iter().map(String::as_str).collect();
        let existing: Vec<Arc<tokio::sync::Mutex<GoalRecord>>> =
            self.goals.read().await.values().cloned().collect();
        for g_arc in existing {
            let mut g = g_arc.lock().await;
            if matches!(g.goal.status, GoalStatus::Accepted | GoalStatus::Running) {
                let overlaps = g.goal.resources.iter().any(|r| new_res.contains(r.as_str()));
                if overlaps {
                    g.cancelled.store(true, Ordering::Relaxed);
                    g.goal.status = GoalStatus::Preempted;
                    g.goal.error = Some(format!("Preempted by new skill `{skill}`"));
                    g.done_notify.notify_waiters();
                    if g.goal.skill == "stream_task" && skill != "stream_task" {
                        let _ = self.stream_signal_tx.send(StreamSignal::Stopped {
                            by: "goal-preempt".into(),
                            reason: format!("Preempted by skill `{skill}`"),
                        });
                    }
                }
            }
        }

        let goal_id = format!("g-{}", uuid::Uuid::new_v4().simple());
        let epoch = self.epoch.load(Ordering::Relaxed);
        let goal = BodyGoal {
            id: goal_id.clone(),
            skill: skill.to_string(),
            params: params.clone(),
            resources: spec.resources.clone(),
            epoch,
            deadline_ms: Some(now_ms() + spec.default_wait_ms),
            status: GoalStatus::Running,
            result: None,
            error: None,
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        let done_notify = Arc::new(Notify::new());
        let record = Arc::new(tokio::sync::Mutex::new(GoalRecord {
            goal: goal.clone(),
            owner_client: owner_client.to_string(),
            on_owner_disconnect: spec
                .on_owner_disconnect
                .unwrap_or(OnOwnerDisconnectPolicy::Hold),
            cancelled: cancelled.clone(),
            done_notify: done_notify.clone(),
        }));
        self.goals.write().await.insert(goal_id.clone(), record.clone());

        let core_run = self.clone();
        let skill_owned = skill.to_string();
        tokio::spawn(async move {
            let exec_res = core_run
                .execute_skill(&skill_owned, &params, cancelled.clone())
                .await;
            let mut g = record.lock().await;
            if !matches!(g.goal.status, GoalStatus::Preempted | GoalStatus::Held) {
                match exec_res {
                    Ok(val) => {
                        g.goal.status = GoalStatus::Succeeded;
                        g.goal.result = Some(val);
                    }
                    Err(e) => {
                        g.goal.status = GoalStatus::Failed;
                        g.goal.error = Some(e.to_string());
                    }
                }
            }
            let finished = g.goal.clone();
            g.done_notify.notify_waiters();
            drop(g);

            core_run
                .emit_event(
                    match finished.status {
                        GoalStatus::Succeeded => "goal.succeeded",
                        GoalStatus::Preempted => "goal.preempted",
                        GoalStatus::Held => "goal.held",
                        _ => "goal.failed",
                    },
                    Some(finished.id.clone()),
                    EventLevel::Ambient,
                    SupersededByRule::GoalEnd,
                    Some(format!("goal:{}", finished.id)),
                    None,
                    json!({
                        "skill": finished.skill,
                        "status": finished.status,
                        "result": finished.result,
                        "error": finished.error,
                    }),
                    None,
                )
                .await;
        });

        Ok(goal)
    }

    async fn execute_skill(
        &self,
        skill: &str,
        params: &Value,
        cancelled: Arc<AtomicBool>,
    ) -> Result<Value> {
        match skill {
            "say" => {
                let text = params
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("`say` requires `text`"))?;
                self.speak_now(text, None).await
            }
            "play_sfx" => {
                let id = params.get("sound_effect_id").and_then(Value::as_u64).unwrap_or(1) as u32;
                self.play_sfx(id).await
            }
            "set_led" => {
                let preset = params
                    .get("preset")
                    .and_then(Value::as_str)
                    .unwrap_or("idle_breath");
                self.set_led_preset(preset).await;
                Ok(json!({ "preset": preset }))
            }
            "stand_up" => {
                self.stand_or_sit(true).await?;
                self.verify_hardware_posture(0).await
            }
            "sit_down" => {
                self.stand_or_sit(false).await?;
                self.verify_hardware_posture(1).await
            }
            "gesture" => {
                let kind = params.get("kind").and_then(Value::as_str).unwrap_or("nod");
                let dur_ms = params
                    .get("duration_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(1200)
                    .clamp(300, 4000);
                {
                    let mut j = self.joystick.lock().await;
                    j.tx_armed = true;
                    j.motion_curve = Some(ActiveMotionCurve {
                        kind: kind.to_string(),
                        started_at: Instant::now(),
                        duration: Duration::from_millis(dur_ms),
                        forward: 0.0,
                        turn: 0.0,
                        gimbal_yaw: 0.0,
                        pitch: 0.0,
                    });
                }
                let start = Instant::now();
                while start.elapsed() < Duration::from_millis(dur_ms) {
                    if cancelled.load(Ordering::Relaxed) {
                        self.joystick.lock().await.motion_curve = None;
                        bail!("Gesture cancelled");
                    }
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
                Ok(json!({ "gesture": kind, "duration_ms": dur_ms }))
            }
            "move_twist" => {
                let raw_forward = params.get("forward").and_then(Value::as_f64).unwrap_or(0.0) as f32;
                let raw_turn = params.get("turn").and_then(Value::as_f64).unwrap_or(0.0) as f32;
                let gimbal_yaw = params.get("gimbal_yaw").and_then(Value::as_f64).unwrap_or(0.0) as f32;
                let pitch = params.get("pitch").and_then(Value::as_f64).unwrap_or(0.0) as f32;
                let distance_m_opt = params
                    .get("distance_m")
                    .and_then(Value::as_f64)
                    .filter(|d| d.is_finite() && d.abs() >= 0.03);
                let angle_deg_opt = params
                    .get("angle_deg")
                    .and_then(Value::as_f64)
                    .filter(|a| a.is_finite() && a.abs() >= 5.0);
                let explicit_dur_ms = params.get("duration_ms").and_then(Value::as_u64);

                let wants_wheel_motion = distance_m_opt.is_some()
                    || angle_deg_opt.is_some()
                    || raw_forward.abs() >= 0.02
                    || raw_turn.abs() >= 0.02;
                if wants_wheel_motion && self.current_session().await.is_some() {
                    let is_locked = self.joystick.lock().await.islock != 0;
                    if is_locked {
                        bail!("Beni is currently folded/sitting (islock=1); call beni_stand_sit({{ stand: true }}) first before moving.");
                    }
                }

                let read_robot_motion = || async {
                    let topics = self.latest_topics.read().await;
                    let rstat = topics.get("device/status/robot/status").map(|s| &s.data);
                    let odom = rstat.and_then(|d| d.get("session_odom_dis")).and_then(Value::as_f64);
                    let vel = rstat.and_then(|d| d.get("velocity")).and_then(Value::as_i64).unwrap_or(0);
                    let obs = rstat.and_then(|d| d.get("obstacle_dis")).and_then(Value::as_u64).unwrap_or(0);
                    let gimbal = rstat.and_then(|d| d.get("gimbal_angle")).and_then(Value::as_i64);
                    (odom, vel, obs, gimbal)
                };

                let companion_mode = self.config.read().await.companion_mode;

                // Helper closure for IMU-yaw closed-loop turning (`gimbal_angle` tracks chassis heading when gimbal_yaw == 0)
                let turn_cancelled = cancelled.clone();
                let run_closed_loop_turn = |raw_ang: f64| {
                    let turn_cancelled = turn_cancelled.clone();
                    async move {
                    let ang = raw_ang.clamp(-180.0, 180.0);
                    let target_abs = ang.abs();
                    let sign = if ang >= 0.0 { 1.0f32 } else { -1.0f32 };
                    let t_stick = if raw_turn.abs() >= 0.05 {
                        map_move_stick(raw_turn.abs(), 0.42, 0.76)
                    } else {
                        0.55
                    };
                    let (_, _, _, gimbal_start) = read_robot_motion().await;
                    let use_yaw_loop = gimbal_start.is_some() && gimbal_yaw.abs() < 0.01 && explicit_dur_ms.is_none();
                    let est_ms = ((target_abs / 58.0) * 1000.0 + 300.0).clamp(420.0, 5500.0) as u64;
                    let max_turn_ms = if use_yaw_loop {
                        ((target_abs / 40.0) * 1000.0 + 900.0).clamp(900.0, 6500.0) as u64
                    } else {
                        explicit_dur_ms.unwrap_or(est_ms).clamp(200, 8000)
                    };
                    let yaw_brake_lead_deg = 11.0_f64.min(target_abs * 0.25);
                    {
                        let mut j = self.joystick.lock().await;
                        j.tx_armed = true;
                        j.motion_curve = Some(ActiveMotionCurve {
                            kind: "move_twist".into(),
                            started_at: Instant::now(),
                            duration: Duration::from_millis(max_turn_ms),
                            forward: 0.0,
                            turn: sign * t_stick,
                            gimbal_yaw,
                            pitch,
                        });
                    }
                    let t_start = Instant::now();
                    let mut prev_gimbal = gimbal_start;
                    let mut actual_right_deg = 0.0_f64;
                    let mut stopped_by = if use_yaw_loop { "timeout" } else { "duration" };
                    while t_start.elapsed() < Duration::from_millis(max_turn_ms) {
                        if turn_cancelled.load(Ordering::Relaxed) {
                            self.joystick.lock().await.motion_curve = None;
                            bail!("move_twist cancelled");
                        }
                        let (_, _, _, cur_g) = read_robot_motion().await;
                        if let (Some(pg), Some(cg)) = (prev_gimbal, cur_g) {
                            // Empirically verified on Beni: LEFT turn (-angle_deg) increases gimbal_angle (+delta)
                            actual_right_deg -= wrap_delta_01deg(pg, cg);
                            prev_gimbal = Some(cg);
                        }
                        if use_yaw_loop && actual_right_deg * f64::from(sign) >= target_abs - yaw_brake_lead_deg {
                            self.joystick.lock().await.motion_curve = None;
                            stopped_by = "target_reached";
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(40)).await;
                    }
                    self.joystick.lock().await.motion_curve = None;
                    let elapsed_ms = t_start.elapsed().as_millis() as u64;
                    if gimbal_start.is_some() {
                        for _ in 0..8 {
                            tokio::time::sleep(Duration::from_millis(40)).await;
                            let (_, _, _, cur_g) = read_robot_motion().await;
                            if let (Some(pg), Some(cg)) = (prev_gimbal, cur_g) {
                                actual_right_deg -= wrap_delta_01deg(pg, cg);
                                prev_gimbal = Some(cg);
                            }
                        }
                    }
                    let reported_deg = if gimbal_start.is_some() {
                        Some((actual_right_deg * 10.0).round() / 10.0)
                    } else {
                        None
                    };
                    Ok::<_, anyhow::Error>((
                        ang,
                        reported_deg,
                        sign * t_stick,
                        elapsed_ms,
                        stopped_by,
                        use_yaw_loop,
                    ))
                    }
                };

                // Mode A: Real-odometry closed-loop linear distance move (`distance_m`).
                // If `angle_deg` is also provided in the same call, execute the closed-loop turn first, then walk.
                if let Some(raw_dist) = distance_m_opt {
                    let mut turned_deg: Option<f64> = None;
                    let mut actual_turned_deg: Option<f64> = None;
                    if let Some(raw_ang) = angle_deg_opt {
                        let (target_a, actual_a, _, _, _, _) = run_closed_loop_turn(raw_ang).await?;
                        turned_deg = Some(target_a);
                        actual_turned_deg = actual_a;
                    }

                    let (odom_start, _, initial_obs, _) = read_robot_motion().await;
                    let dir = if raw_dist >= 0.0 { 1.0f32 } else { -1.0f32 };
                    let target_m = raw_dist.abs().clamp(0.05, 2.5);
                    if companion_mode && dir > 0.0 && initial_obs > 0 && initial_obs < 50 {
                        bail!("Forward motion blocked: obstacle detected at {initial_obs} cm (< 50 cm)");
                    }
                    let cruise_mag = if raw_forward.abs() >= 0.05 {
                        map_move_stick(raw_forward.abs(), 0.46, 0.72)
                    } else if target_m >= 0.8 {
                        0.60
                    } else {
                        0.52
                    };
                    let approach_mag = 0.36f32.min(cruise_mag);
                    let max_dur_ms = if odom_start.is_some() {
                        ((target_m / 0.12) * 1000.0 + 2400.0).clamp(2500.0, 9500.0) as u64
                    } else {
                        ((target_m / 0.30) * 1000.0 + 650.0).clamp(800.0, 8000.0) as u64
                    };
                    let turn_cmd = if turned_deg.is_some() {
                        0.0
                    } else {
                        map_move_stick(raw_turn, 0.30, 0.78)
                    };
                    {
                        let mut j = self.joystick.lock().await;
                        j.tx_armed = true;
                        j.motion_curve = Some(ActiveMotionCurve {
                            kind: "move_twist".into(),
                            started_at: Instant::now(),
                            duration: Duration::from_millis(max_dur_ms),
                            forward: dir * cruise_mag,
                            turn: turn_cmd,
                            gimbal_yaw,
                            pitch,
                        });
                    }
                    let start = Instant::now();
                    let mut peak_vel_cms: i64 = 0;
                    let mut stopped_by = if odom_start.is_some() { "timeout" } else { "duration" };
                    let mut obs_at_stop: u64 = 0;
                    while start.elapsed() < Duration::from_millis(max_dur_ms) {
                        if cancelled.load(Ordering::Relaxed) {
                            self.joystick.lock().await.motion_curve = None;
                            bail!("move_twist cancelled");
                        }
                        let (cur_odom, vel, obs, _) = read_robot_motion().await;
                        if vel.abs() > peak_vel_cms.abs() {
                            peak_vel_cms = vel;
                        }
                        if companion_mode && dir > 0.0 && obs > 0 && obs < 50 {
                            self.joystick.lock().await.motion_curve = None;
                            stopped_by = "obstacle";
                            obs_at_stop = obs;
                            break;
                        }
                        if let (Some(o0), Some(o1)) = (odom_start, cur_odom) {
                            let moved_m = (o1 - o0).abs();
                            let brake_lead_m = predictive_brake_lead_m(vel, target_m);
                            if moved_m >= target_m - brake_lead_m {
                                self.joystick.lock().await.motion_curve = None;
                                stopped_by = "target_reached";
                                break;
                            }
                            let v_ms = (vel.abs() as f64) / 100.0;
                            if target_m - moved_m <= (v_ms * 0.65).max(0.22) {
                                let mut j = self.joystick.lock().await;
                                if let Some(ref mut c) = j.motion_curve {
                                    c.forward = dir * approach_mag;
                                }
                            }
                        }
                        tokio::time::sleep(Duration::from_millis(40)).await;
                    }
                    self.joystick.lock().await.motion_curve = None;
                    let drive_elapsed_ms = start.elapsed().as_millis() as u64;
                    if odom_start.is_some() {
                        tokio::time::sleep(Duration::from_millis(460)).await;
                    }
                    let (odom_end, _, _, _) = read_robot_motion().await;
                    let actual_m = match (odom_start, odom_end) {
                        (Some(o0), Some(o1)) => (o1 - o0).abs(),
                        _ => target_m,
                    };
                    let actual_cm = (actual_m * 1000.0).round() / 10.0;
                    return Ok(json!({
                        "mode": if turned_deg.is_some() { "closed_loop_angle_then_distance" } else { "closed_loop_distance" },
                        "target_angle_deg": turned_deg,
                        "actual_angle_deg": actual_turned_deg,
                        "target_distance_m": ((target_m * f64::from(dir)) * 1000.0).round() / 1000.0,
                        "actual_distance_m": (actual_m * 1000.0).round() / 1000.0,
                        "actual_distance_cm": actual_cm,
                        "commanded_forward": dir * cruise_mag,
                        "peak_velocity_cms": peak_vel_cms,
                        "elapsed_ms": drive_elapsed_ms,
                        "stopped_by": stopped_by,
                        "obstacle_cm": obs_at_stop,
                    }));
                }

                // Mode B: Pure IMU-yaw closed-loop turn (`angle_deg` without forward arc)
                if let Some(raw_ang) = angle_deg_opt {
                    if raw_forward.abs() < 0.02 {
                        let (target_a, actual_a, turn_cmd, elapsed_ms, stopped_by, used_yaw_loop) =
                            run_closed_loop_turn(raw_ang).await?;
                        return Ok(json!({
                            "mode": if used_yaw_loop { "closed_loop_angle" } else { "calibrated_angle" },
                            "target_angle_deg": target_a,
                            "actual_angle_deg": actual_a,
                            "turn": turn_cmd,
                            "gimbal_yaw": gimbal_yaw,
                            "pitch": pitch,
                            "elapsed_ms": elapsed_ms,
                            "stopped_by": stopped_by,
                        }));
                    }
                }

                let (odom_start, _, _, _) = read_robot_motion().await;

                // Mode C: Deadzone-compensated open-loop twist (or combined arc turn)
                let (forward_cmd, turn_cmd, dur_ms, mode_label) = if let Some(raw_ang) = angle_deg_opt {
                    let ang = raw_ang.clamp(-180.0, 180.0);
                    let sign = if ang >= 0.0 { 1.0f32 } else { -1.0f32 };
                    let t_stick = if raw_turn.abs() >= 0.05 {
                        map_move_stick(raw_turn.abs(), 0.42, 0.76)
                    } else {
                        0.55
                    };
                    let est_ms = ((ang.abs() / 58.0) * 1000.0 + 300.0).clamp(420.0, 5500.0) as u64;
                    (
                        map_move_stick(raw_forward, 0.36, 0.78),
                        sign * t_stick,
                        explicit_dur_ms.unwrap_or(est_ms).clamp(200, 8000),
                        "calibrated_angle",
                    )
                } else {
                    let fwd = map_move_stick(raw_forward, 0.36, 0.78);
                    let trn = map_move_stick(raw_turn, 0.30, 0.78);
                    let default_ms = if fwd.abs() > 0.01 || trn.abs() > 0.01 { 1400 } else { 800 };
                    (
                        fwd,
                        trn,
                        explicit_dur_ms.unwrap_or(default_ms).clamp(200, 8000),
                        "open_loop_compensated",
                    )
                };

                {
                    let mut j = self.joystick.lock().await;
                    j.tx_armed = true;
                    j.motion_curve = Some(ActiveMotionCurve {
                        kind: "move_twist".into(),
                        started_at: Instant::now(),
                        duration: Duration::from_millis(dur_ms),
                        forward: forward_cmd,
                        turn: turn_cmd,
                        gimbal_yaw,
                        pitch,
                    });
                }
                let start = Instant::now();
                let mut peak_vel_cms: i64 = 0;
                let mut stopped_by = "duration";
                let mut obs_at_stop: u64 = 0;
                while start.elapsed() < Duration::from_millis(dur_ms) {
                    if cancelled.load(Ordering::Relaxed) {
                        self.joystick.lock().await.motion_curve = None;
                        bail!("move_twist cancelled");
                    }
                    let (_, vel, obs, _) = read_robot_motion().await;
                    if vel.abs() > peak_vel_cms.abs() {
                        peak_vel_cms = vel;
                    }
                    if companion_mode && forward_cmd > 0.0 && obs > 0 && obs < 50 {
                        self.joystick.lock().await.motion_curve = None;
                        stopped_by = "obstacle";
                        obs_at_stop = obs;
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
                self.joystick.lock().await.motion_curve = None;
                let drive_elapsed_ms = start.elapsed().as_millis() as u64;
                if odom_start.is_some() && forward_cmd.abs() > 0.01 {
                    tokio::time::sleep(Duration::from_millis(380)).await;
                }
                let (odom_end, _, _, _) = read_robot_motion().await;
                let actual_m = match (odom_start, odom_end) {
                    (Some(o0), Some(o1)) => Some(((o1 - o0).abs() * 1000.0).round() / 1000.0),
                    _ => None,
                };
                Ok(json!({
                    "mode": mode_label,
                    "forward": forward_cmd,
                    "turn": turn_cmd,
                    "gimbal_yaw": gimbal_yaw,
                    "pitch": pitch,
                    "angle_deg": angle_deg_opt,
                    "duration_ms": dur_ms,
                    "elapsed_ms": drive_elapsed_ms,
                    "actual_distance_m": actual_m,
                    "actual_distance_cm": actual_m.map(|m| (m * 1000.0).round() / 10.0),
                    "peak_velocity_cms": peak_vel_cms,
                    "stopped_by": stopped_by,
                    "obstacle_cm": obs_at_stop,
                }))
            }
            "track_target" => {
                let id = params.get("selected_id").and_then(Value::as_u64).unwrap_or(1) as u8;
                let start = params.get("start").and_then(Value::as_bool).unwrap_or(true);
                let px = params.get("selected_pos_x").and_then(Value::as_f64).map(|v| v as f32);
                let py = params.get("selected_pos_y").and_then(Value::as_f64).map(|v| v as f32);
                let mode = params.get("request_mode").and_then(Value::as_u64).map(|v| v as u8);
                self.set_tracking_ex(id, start, px, py, mode).await
            }
            "set_preview" => {
                let enabled = params.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                let mask = params.get("stream_mask").and_then(Value::as_u64).unwrap_or(1) as u8;
                self.set_preview(2, enabled, mask).await
            }
            "stream_task" => {
                while !cancelled.load(Ordering::Relaxed) {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Ok(json!({ "stopped": true }))
            }
            _ => bail!("Unimplemented skill: {skill}"),
        }
    }

    pub async fn await_goal(&self, goal_id: &str, timeout_ms: u64) -> Result<BodyGoal> {
        let rec = self
            .goals
            .read()
            .await
            .get(goal_id)
            .cloned()
            .ok_or_else(|| anyhow!("Unknown goal_id: {goal_id}"))?;
        let notify = {
            let g = rec.lock().await;
            if !matches!(g.goal.status, GoalStatus::Accepted | GoalStatus::Running) {
                return Ok(g.goal.clone());
            }
            g.done_notify.clone()
        };
        let _ = tokio::time::timeout(Duration::from_millis(timeout_ms), notify.notified()).await;
        let g = rec.lock().await;
        Ok(g.goal.clone())
    }

    pub async fn cancel_goal(&self, goal_id: &str) -> Result<BodyGoal> {
        let rec = self
            .goals
            .read()
            .await
            .get(goal_id)
            .cloned()
            .ok_or_else(|| anyhow!("Unknown goal_id: {goal_id}"))?;
        let mut g = rec.lock().await;
        g.cancelled.store(true, Ordering::Relaxed);
        if matches!(g.goal.status, GoalStatus::Accepted | GoalStatus::Running) {
            g.goal.status = GoalStatus::Preempted;
            g.goal.error = Some("Cancelled by client".into());
            g.done_notify.notify_waiters();
        }
        Ok(g.goal.clone())
    }

    pub async fn register_uds_client(&self, client_id: &str, role: ClientRole) {
        self.uds_clients
            .write()
            .await
            .insert(client_id.to_string(), role);
    }

    pub async fn unregister_uds_client(&self, client_id: &str) {
        self.uds_clients.write().await.remove(client_id);
    }

    pub async fn list_uds_clients(&self) -> Vec<crate::dsh::UdsClientInfo> {
        let mut list: Vec<crate::dsh::UdsClientInfo> = self
            .uds_clients
            .read()
            .await
            .iter()
            .map(|(cid, role)| crate::dsh::UdsClientInfo {
                client_id: cid.clone(),
                role: format!("{role:?}").to_lowercase(),
            })
            .collect();
        list.sort_by(|a, b| a.client_id.cmp(&b.client_id));
        list
    }

    /// Soft-hold any active goals whose owner disconnected with `on_owner_disconnect == Hold`.
    pub async fn handle_client_disconnect(&self, owner_client: &str) {
        self.unregister_uds_client(owner_client).await;
        let goals: Vec<Arc<tokio::sync::Mutex<GoalRecord>>> =
            self.goals.read().await.values().cloned().collect();
        let mut held_ids = Vec::new();
        for g_arc in goals {
            let mut g = g_arc.lock().await;
            if g.owner_client == owner_client
                && g.on_owner_disconnect == OnOwnerDisconnectPolicy::Hold
                && matches!(g.goal.status, GoalStatus::Accepted | GoalStatus::Running)
            {
                g.cancelled.store(true, Ordering::Relaxed);
                g.goal.status = GoalStatus::Held;
                g.goal.error = Some(format!("Owner client `{owner_client}` disconnected -> soft hold"));
                held_ids.push(g.goal.id.clone());
                g.done_notify.notify_waiters();
            }
        }
        if !held_ids.is_empty() {
            let mut j = self.joystick.lock().await;
            j.motion_curve = None;
            j.manual_intent = None;
            drop(j);
            for gid in held_ids {
                self.emit_event(
                    "goal.held",
                    Some(gid),
                    EventLevel::Interrupt,
                    SupersededByRule::GoalEnd,
                    None,
                    Some(owner_client.to_string()),
                    json!({ "reason": "owner_disconnected" }),
                    None,
                )
                .await;
            }
        }
        // Remove watches owned by disconnected client
        self.watches
            .write()
            .await
            .retain(|_, w| w.owner_client != owner_client);
    }

    pub async fn register_watch(&self, owner_client: &str, spec: WatchSpec) {
        self.watches.write().await.insert(
            spec.id.clone(),
            WatchRecord {
                spec,
                owner_client: owner_client.to_string(),
                created_at_ms: now_ms(),
                matched_since_ms: None,
                fired: false,
            },
        );
    }

    pub async fn remove_watch(&self, id: &str) {
        self.watches.write().await.remove(id);
    }

    async fn evaluate_watches(&self) {
        let state = self.body_state().await;
        let now = now_ms();
        let mut to_emit = Vec::new();
        let mut trigger_stop = false;

        {
            let mut map = self.watches.write().await;
            map.retain(|_, w| {
                if let Some(ttl) = w.spec.ttl_ms {
                    if now.saturating_sub(w.created_at_ms) > ttl {
                        return false;
                    }
                }
                true
            });

            for w in map.values_mut() {
                if w.fired && w.spec.once.unwrap_or(true) {
                    continue;
                }
                let matched = eval_watch_expr(&w.spec.when, &state.digest);
                if matched {
                    let since = *w.matched_since_ms.get_or_insert(now);
                    if now.saturating_sub(since) >= w.spec.for_ms.unwrap_or(0) {
                        w.fired = true;
                        if w.spec.reflex.as_deref() == Some("stop") {
                            trigger_stop = true;
                        }
                        to_emit.push((w.spec.id.clone(), w.spec.when.clone()));
                    }
                } else {
                    w.matched_since_ms = None;
                }
            }
        }

        if trigger_stop {
            self.emergency_stop("watch-reflex", "Watch rule triggered stop reflex")
                .await;
        }
        for (wid, when) in to_emit {
            self.emit_event(
                "watch.triggered",
                None,
                EventLevel::Wake,
                SupersededByRule::NewerSameKey,
                Some(format!("watch:{wid}")),
                None,
                json!({ "watchId": wid, "when": when }),
                None,
            )
            .await;
        }
    }

    /// Request an immediate H.265 IDR keyframe via RTCP PLI on the specified camera
    /// (`"main"` / `"stereo"`), or on all tracks that have received frames when `camera` is `None`.
    pub async fn request_video_keyframe(&self, camera: Option<&str>) -> bool {
        let Some(sess) = self.current_session().await else {
            return false;
        };
        if let Some(cam) = camera {
            let track = VideoDecoderHub::parse_camera(cam);
            sess.request_keyframe(track).await;
            return true;
        }
        let vm = self.video_meta.read().await.clone();
        let mut sent = false;
        if vm.main_frames > 0 {
            sess.request_keyframe(VideoTrackKind::Main).await;
            sent = true;
        }
        if vm.stereo_frames > 0 {
            sess.request_keyframe(VideoTrackKind::Stereo).await;
            sent = true;
        }
        sent
    }

    /// Subscribe to real-time decoded JPEG frames for `/api/video/stream`.
    pub async fn subscribe_decoded_video(
        &self,
        camera: &str,
    ) -> (Option<DecodedJpegFrame>, broadcast::Receiver<DecodedJpegFrame>) {
        let track = VideoDecoderHub::parse_camera(camera);
        self.video_decoder.subscribe(track).await
    }

    /// Return a fresh live JPEG frame (auto-enabling camera preview if idle and waiting for
    /// a newly decoded live H.265->JPEG frame), falling back to a clean SVG status card only if offline/unavailable.
    pub async fn look(&self, camera: &str) -> BodyImageFrameWire {
        let track = VideoDecoderHub::parse_camera(camera);
        let prev_frame = self.video_decoder.latest_frame(track).await;
        let prev_seq = prev_frame.as_ref().map(|f| f.seq).unwrap_or(0);
        let very_fresh = prev_frame
            .as_ref()
            .is_some_and(|f| now_ms().saturating_sub(f.decoded_ms) <= 250);

        if very_fresh {
            if let Some(frame) = prev_frame {
                return BodyImageFrameWire {
                    camera: camera.to_string(),
                    media_type: "image/jpeg".into(),
                    data_base64: base64::engine::general_purpose::STANDARD.encode(frame.bytes.as_slice()),
                    width: frame.width,
                    height: frame.height,
                    captured_at_ms: Some(frame.decoded_ms),
                };
            }
        }

        // Auto-start camera preview when connected and wait for a brand-new live JPEG frame!
        if self.current_session().await.is_some() {
            let stream_mask = if camera == "stereo" { 3 } else { 1 };
            let prev_mask = self.video_meta.read().await.active_stream_mask;
            let restore_main_only = camera == "stereo"
                && self.config.read().await.stereo_on_demand
                && (prev_mask & 2 == 0)
                && self.video_decoder.subscriber_count(VideoTrackKind::Stereo) == 0;
            let (_, mut rx) = self.video_decoder.subscribe(track).await;
            let preview_was_stale = prev_frame
                .as_ref()
                .is_none_or(|f| now_ms().saturating_sub(f.decoded_ms) > 1_500);
            if preview_was_stale {
                let _ = self.set_preview(2, true, stream_mask).await;
            }
            let is_local_mock = self.timeline.read().await.robot_addr.starts_with("127.0.0.1:");
            let wait_budget = Duration::from_millis(if is_local_mock {
                250
            } else if preview_was_stale {
                2_800
            } else {
                900
            });
            let deadline = tokio::time::Instant::now() + wait_budget;
            let mut fresh_frame: Option<DecodedJpegFrame> = None;
            loop {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                match tokio::time::timeout(remaining, rx.recv()).await {
                    Ok(Ok(frame)) if frame.seq > prev_seq => {
                        fresh_frame = Some(frame);
                        break;
                    }
                    Ok(Ok(_)) | Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                    _ => break,
                }
            }
            if restore_main_only && preview_was_stale {
                // Agent only needed a one-shot stereo snapshot — turn stereo back off right away
                // so it doesn't silently stay on and contend with main camera bandwidth.
                let _ = self.set_preview(1, true, 1).await;
            }
            if let Some(frame) = fresh_frame {
                return BodyImageFrameWire {
                    camera: camera.to_string(),
                    media_type: "image/jpeg".into(),
                    data_base64: base64::engine::general_purpose::STANDARD.encode(frame.bytes.as_slice()),
                    width: frame.width,
                    height: frame.height,
                    captured_at_ms: Some(frame.decoded_ms),
                };
            }
            // Fall back to the newest cached decoded frame only if stream did not emit a newer frame within budget
            if let Some(frame) = self.video_decoder.latest_frame(track).await {
                return BodyImageFrameWire {
                    camera: camera.to_string(),
                    media_type: "image/jpeg".into(),
                    data_base64: base64::engine::general_purpose::STANDARD.encode(frame.bytes.as_slice()),
                    width: frame.width,
                    height: frame.height,
                    captured_at_ms: Some(frame.decoded_ms),
                };
            }
        }

        let st = self.body_state().await;
        let vm = self.video_meta.read().await.clone();
        let svg = format!(
            "<svg xmlns='http://www.w3.org/2000/svg' width='640' height='360' viewBox='0 0 640 360'>\
            <rect width='640' height='360' fill='#0f172a'/>\
            <text x='28' y='46' fill='#38bdf8' font-family='monospace' font-size='22'>MONDO Beni [{camera}]</text>\
            <text x='28' y='88' fill='#e2e8f0' font-family='monospace' font-size='16'>Mode: {:?} | Connected: {} | MainFrames: {} | StereoFrames: {}</text>\
            <text x='28' y='124' fill='#a7f3d0' font-family='monospace' font-size='15'>Battery: {}% | Obstacle: {} cm | Mic: {} dBFS | Speaking: {}</text>\
            <text x='28' y='164' fill='#94a3b8' font-family='monospace' font-size='13'>Preview is off or waiting for first H.265 keyframe — click Enable Main Camera</text>\
            </svg>",
            st.mode,
            st.link.as_ref().map(|l| l.connected).unwrap_or(false),
            vm.main_frames,
            vm.stereo_frames,
            st.digest.get("battery_soc").and_then(Value::as_u64).unwrap_or(0),
            st.digest.get("obstacle_cm").and_then(Value::as_u64).unwrap_or(0),
            st.digest.get("mic_level").and_then(Value::as_u64).unwrap_or(0),
            st.digest.get("speaking").and_then(Value::as_bool).unwrap_or(false),
        );
        BodyImageFrameWire {
            camera: camera.to_string(),
            media_type: "image/svg+xml".into(),
            data_base64: base64::engine::general_purpose::STANDARD.encode(svg.as_bytes()),
            width: Some(640),
            height: Some(360),
            captured_at_ms: Some(now_ms()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn emit_event(
        &self,
        event_type: &str,
        goal_id: Option<String>,
        level: EventLevel,
        superseded_by: SupersededByRule,
        coalesce_key: Option<String>,
        source_client: Option<String>,
        facts: Value,
        image: Option<BodyImageFrameWire>,
    ) -> BodyEvent {
        let seq = self.event_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let epoch = self.epoch.load(Ordering::Relaxed);
        let state = self.body_state().await;
        let ev = BodyEvent {
            event_type: event_type.to_string(),
            goal_id,
            epoch,
            seq,
            t: now_ms(),
            level,
            superseded_by,
            coalesce_key,
            source_client,
            facts,
            state,
            image,
        };
        {
            let mut hist = self.event_history.lock().await;
            if hist.len() >= 512 {
                hist.pop_front();
            }
            hist.push_back(ev.clone());
        }
        let suppress_uds = self.is_streaming_exclusive()
            && matches!(
                event_type,
                "utterance"
                    | "stream.done"
                    | "stream.ask"
                    | "stream.fail"
                    | "stream.note"
                    | "stream.yielded"
                    | "body.wake"
            );
        if !suppress_uds {
            let _ = self.event_tx.send(ev.clone());
        }
        let _ = self.ws_tx.send(json!({ "type": "body_event", "data": ev }));
        ev
    }

    pub(crate) async fn push_transcript(&self, role: &str, text: &str, status: &str) {
        let entry = VoiceTranscriptEntry {
            id: format!("vt-{}", uuid::Uuid::new_v4().simple()),
            ts_ms: now_ms(),
            role: role.to_string(),
            text: text.to_string(),
            status: status.to_string(),
        };
        {
            let mut t = self.transcript.write().await;
            if t.len() >= 120 {
                t.pop_front();
            }
            t.push_back(entry.clone());
        }
        let _ = self.ws_tx.send(json!({ "type": "transcript", "data": entry }));
    }

    pub async fn dashboard_snapshot(&self) -> DashboardSnapshot {
        let sess = self.current_session().await;
        let (buf_bytes, stale_ms) = match &sess {
            Some(s) => (s.rtc_stats().buffered_amount, s.session_stale_ms()),
            None => (0, 0),
        };
        let tx_stats = self.tx_scheduler.lock().await.stats(buf_bytes, stale_ms);
        let joy = {
            let j = self.joystick.lock().await;
            let unpacked = JoystickFrame::unpack(j.last_packed_u64);
            json!({
                "tx_armed": j.tx_armed,
                "islock_synced": j.islock_synced,
                "islock": j.islock,
                "ispause": j.ispause,
                "tx_count": j.tx_count,
                "packed_hex": format!("0x{:016X}", j.last_packed_u64),
                "fields": unpacked,
            })
        };
        let active_cue = self.active_led_cue_name().await;
        let display_pixels = match *self.led_cue.read().await {
            Some(cue) if cue.started_at.elapsed() < cue.duration => {
                let p = (cue.started_at.elapsed().as_secs_f32()
                    / cue.duration.as_secs_f32().max(0.05))
                .clamp(0.0, 1.0);
                render_led_cue(cue.kind, p).to_vec()
            }
            _ => self.led_pixels.read().await.to_vec(),
        };
        let led = json!({
            "preset": self.led_preset.read().await.clone(),
            "locked": self.led_user_locked.load(Ordering::Relaxed),
            "cue": active_cue,
            "pixels": display_pixels,
        });
        let hms = self.hms.read().await;
        let mut hms_faults: Vec<ActiveFault> = hms.faults.values().cloned().collect();
        hms_faults.sort_by(|a, b| b.severity.cmp(&a.severity));

        let (odometry, odom_config, active_odom_module, odom_modules) = {
            let o = self.odometry.lock().await;
            (o.estimate(), o.config(), o.active_info(), o.available_modules())
        };

        let cfg_snap = self.config.read().await.clone();
        let rtc_stats = self.current_session().await.map(|s| s.rtc_stats());
        let now = now_ms();
        let mut video = self.video_meta.read().await.clone();
        video.main_decoded_frames = self.video_decoder.decoded_count(VideoTrackKind::Main);
        video.stereo_decoded_frames = self.video_decoder.decoded_count(VideoTrackKind::Stereo);
        video.last_main_decoded_ms = self.video_decoder.last_decoded_ms(VideoTrackKind::Main);
        video.last_stereo_decoded_ms = self.video_decoder.last_decoded_ms(VideoTrackKind::Stereo);
        let main_stale = video
            .last_main_ms
            .is_none_or(|t| now.saturating_sub(t) > 2_500);
        let stereo_stale = video
            .last_stereo_ms
            .is_none_or(|t| now.saturating_sub(t) > 2_500);
        if main_stale {
            video.main_bitrate_kbps = 0;
            video.main_fps = 0.0;
            video.active_stream_mask &= !1;
        }
        if stereo_stale {
            video.stereo_bitrate_kbps = 0;
            video.stereo_fps = 0.0;
            video.active_stream_mask &= !2;
        }
        if let Some(rs) = rtc_stats {
            video.main_discontinuities = rs.main_discontinuities;
            video.stereo_discontinuities = rs.stereo_discontinuities;
            video.main_ingress_kbps = if main_stale { 0 } else { rs.main_ingress_kbps };
            video.stereo_ingress_kbps = if stereo_stale { 0 } else { rs.stereo_ingress_kbps };
            video.main_loss_pct = rs.main_loss_pct;
            video.main_nacks = rs.main_nacks;
            video.main_plis = rs.main_plis;
            video.remb_kbps = rs.remb_kbps;
        }
        video.target_bitrate_kbps = cfg_snap.video_bitrate_kbps;
        video.jpeg_quality = cfg_snap.video_jpeg_quality;
        video.target_fps = cfg_snap.video_target_fps;
        video.stereo_on_demand = cfg_snap.stereo_on_demand;
        video.enable_stereo = cfg_snap.enable_stereo;

        DashboardSnapshot {
            instance_id: self.instance_id.clone(),
            companion_mode: cfg_snap.companion_mode,
            unlocked_t2: self.unlocked_t2.load(Ordering::Relaxed),
            unlocked_t3: self.unlocked_t3.load(Ordering::Relaxed),
            body_state: self.body_state().await,
            connection: self.timeline.read().await.clone(),
            audio: self.audio.status().await,
            tx_scheduler: tx_stats,
            joystick: joy,
            led,
            video,
            odometry,
            odom_config,
            active_odom_module,
            odom_modules,
            hms_faults,
            hms_synced: hms.synced,
            topics: self.latest_topics.read().await.clone(),
            observed_count: self.observed_topics.read().await.len(),
            total_registry_topics: self.registry.topics.len(),
            undocumented_keys: self.undocumented_keys.read().await.clone(),
            transcript: self.transcript.read().await.iter().cloned().collect(),
            recent_packets: self.packet_log.read().await.iter().rev().take(60).cloned().collect(),
            capture_active: self.capture_file.lock().await.as_ref().map(|(p, _)| p.clone()),
        }
    }
}

fn now_ms() -> u64 {
    chrono::Utc::now().timestamp_millis() as u64
}

fn parse_f64_arr3(v: Option<&Value>) -> [f64; 3] {
    let mut out = [0.0; 3];
    if let Some(a) = v.and_then(Value::as_array) {
        for (i, item) in a.iter().take(3).enumerate() {
            out[i] = item.as_f64().unwrap_or(0.0);
        }
    }
    out
}

fn parse_f64_arr7(v: Option<&Value>) -> Option<[f64; 7]> {
    let a = v?.as_array()?;
    if a.len() < 6 {
        return None;
    }
    let mut out = [0.0; 7];
    for (i, item) in a.iter().take(7).enumerate() {
        out[i] = item.as_f64().unwrap_or(0.0);
    }
    Some(out)
}

fn parse_imu_sample(v: &Value) -> Option<ImuSampleInput> {
    let ts = v.get("sample_ts_ns").and_then(Value::as_u64)?;
    let online = v.get("online").and_then(Value::as_u64).unwrap_or(1) != 0;
    Some(ImuSampleInput {
        sample_ts_ns: ts,
        gyro: parse_f64_arr3(v.get("gyro")),
        accel: parse_f64_arr3(v.get("accel")),
        euler: parse_f64_arr3(v.get("euler")),
        online,
    })
}

/// Wrap an angle in degrees to `(-180.0, 180.0]`.
pub(crate) fn wrap_deg_180(deg: f64) -> f32 {
    let mut d = (deg + 180.0).rem_euclid(360.0) - 180.0;
    if d <= -180.0 {
        d += 360.0;
    }
    d as f32
}

/// Extract the latest head-relative gimbal yaw angle (deg, `0` = centered with body) from
/// `device/data/robot/sdk_sensor_batch` (`joints[-1].position[6]` in rad; `online_mask` bit 6).
fn extract_gimbal_rel_deg(data: &serde_json::Map<String, Value>) -> Option<f32> {
    let last = data.get("joints")?.as_array()?.last()?;
    let mask = last.get("online_mask").and_then(Value::as_u64).unwrap_or(0x7F);
    if (mask & (1 << 6)) == 0 {
        return None;
    }
    let rad = last.get("position")?.as_array()?.get(6)?.as_f64()?;
    if !rad.is_finite() {
        return None;
    }
    Some(wrap_deg_180(rad.to_degrees()))
}

fn parse_joint_sample(v: &Value) -> Option<JointSampleInput> {
    let ts = v.get("sample_ts_ns").and_then(Value::as_u64)?;
    let position = parse_f64_arr7(v.get("position"))?;
    let velocity = parse_f64_arr7(v.get("velocity"))?;
    let online_mask = v.get("online_mask").and_then(Value::as_u64).unwrap_or(0x7F) as u8;
    Some(JointSampleInput {
        sample_ts_ns: ts,
        position,
        velocity,
        online_mask,
    })
}

#[derive(Debug, Clone, Copy)]
enum SensorBatchEvent {
    Imu(ImuSampleInput),
    Joint(JointSampleInput),
}

impl SensorBatchEvent {
    fn sort_key(&self) -> (u64, u8) {
        match self {
            Self::Imu(s) => (s.sample_ts_ns, 0),
            Self::Joint(j) => (j.sample_ts_ns, 1),
        }
    }
}

fn collect_interleaved_sensor_events(
    data: &serde_json::Map<String, Value>,
) -> Vec<SensorBatchEvent> {
    let mut events = Vec::with_capacity(8);
    if let Some(imus) = data.get("body_imu").and_then(Value::as_array) {
        for s in imus {
            if let Some(sample) = parse_imu_sample(s) {
                events.push(SensorBatchEvent::Imu(sample));
            }
        }
    }
    if let Some(joints) = data.get("joints").and_then(Value::as_array) {
        for j in joints {
            if let Some(sample) = parse_joint_sample(j) {
                events.push(SensorBatchEvent::Joint(sample));
            }
        }
    }
    events.sort_by_key(SensorBatchEvent::sort_key);
    events
}

fn feed_sensor_batch_interleaved(
    odom: &mut LocalizationHost,
    data: &serde_json::Map<String, Value>,
) {
    for ev in collect_interleaved_sensor_events(data) {
        match ev {
            SensorBatchEvent::Imu(s) => odom.update_imu(&s),
            SensorBatchEvent::Joint(j) => odom.update_joints(&j),
        }
    }
}

/// Simple safe watch predicate evaluator, e.g. `"battery_soc < 20"` or `"obstacle_cm < 50"`.
fn eval_watch_expr(expr: &str, digest: &Value) -> bool {
    let parts: Vec<&str> = expr.split_whitespace().collect();
    if parts.len() != 3 {
        return false;
    }
    let Some(lhs) = digest.get(parts[0]).and_then(Value::as_f64) else {
        return false;
    };
    let Ok(rhs) = parts[2].parse::<f64>() else {
        return false;
    };
    match parts[1] {
        "<" => lhs < rhs,
        "<=" => lhs <= rhs,
        ">" => lhs > rhs,
        ">=" => lhs >= rhs,
        "==" => (lhs - rhs).abs() < 1e-6,
        "!=" => (lhs - rhs).abs() >= 1e-6,
        _ => false,
    }
}

fn pack_rgbw(r: u8, g: u8, b: u8, w: u8) -> u32 {
    ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | (w as u32)
}

fn scale_rgbw(px: u32, factor: f32) -> u32 {
    let f = factor.clamp(0.0, 1.0);
    let r = (((px >> 24) & 0xFF) as f32 * f).round().clamp(0.0, 255.0) as u8;
    let g = (((px >> 16) & 0xFF) as f32 * f).round().clamp(0.0, 255.0) as u8;
    let b = (((px >> 8) & 0xFF) as f32 * f).round().clamp(0.0, 255.0) as u8;
    let w = ((px & 0xFF) as f32 * f).round().clamp(0.0, 255.0) as u8;
    pack_rgbw(r, g, b, w)
}

/// Render unmistakable transient light-language cues symmetrically across both 7-LED eyes (0..6, 7..13).
pub(crate) fn render_led_cue(kind: LedCueKind, progress: f32) -> [u32; 14] {
    let p = progress.clamp(0.0, 1.0);
    let mut out = [0u32; 14];
    match kind {
        LedCueKind::Wake => {
            // Double-pulse bright cyan-white welcome bloom with symmetrical ring sweep
            let pulse = if p < 0.36 {
                ((p / 0.36) * std::f32::consts::PI).sin()
            } else if p < 0.48 {
                0.16
            } else {
                let q = (p - 0.48) / 0.52;
                (q * std::f32::consts::PI).sin().max(0.28 * (1.0 - q))
            };
            for (i, dst) in out.iter_mut().enumerate() {
                let eye_i = (i % 7) as f32;
                let sweep = ((p * 2.5 - eye_i / 7.0) * std::f32::consts::TAU).cos() * 0.16 + 0.84;
                let amp = (pulse * sweep).clamp(0.0, 1.0);
                *dst = pack_rgbw(
                    (35.0 * amp) as u8,
                    (235.0 * amp) as u8,
                    (255.0 * amp) as u8,
                    (185.0 * amp) as u8,
                );
            }
        }
        LedCueKind::BargeIn => {
            // Crisp double-blink warm amber-orange acknowledgment (distinct from cyan Wake & deep alert_red)
            let pulse = if p < 0.24 {
                ((p / 0.24) * std::f32::consts::PI).sin()
            } else if p < 0.38 {
                0.04
            } else if p < 0.70 {
                (((p - 0.38) / 0.32) * std::f32::consts::PI).sin()
            } else {
                0.20 * (1.0 - (p - 0.70) / 0.30)
            };
            for (i, dst) in out.iter_mut().enumerate() {
                let eye_i = (i % 7) as f32;
                let wave = ((p * 3.0 + eye_i / 7.0) * std::f32::consts::TAU).cos() * 0.12 + 0.88;
                let amp = (pulse * wave).clamp(0.0, 1.0);
                *dst = pack_rgbw(
                    (255.0 * amp) as u8,
                    (115.0 * amp) as u8,
                    0,
                    (50.0 * amp) as u8,
                );
            }
        }
    }
    out
}

/// Apply a subtle, alive brightness shimmer to a base 14-LED pattern while Beni is speaking,
/// preserving exact user-selected hues and leaving completely off (`0`) LEDs dark.
pub(crate) fn apply_speaking_shimmer(base: [u32; 14], phase: f32, voice_env: f32) -> [u32; 14] {
    let env = voice_env.clamp(0.0, 1.0);
    let mut out = [0u32; 14];
    for (i, (&px, dst)) in base.iter().zip(out.iter_mut()).enumerate() {
        if px == 0 {
            *dst = 0;
            continue;
        }
        let eye_i = (i % 7) as f32;
        let ripple = (phase * 1.8 + eye_i * 0.48).sin() * 0.5 + 0.5;
        let scale = 0.76 + 0.24 * (0.40 + 0.60 * env) * (0.55 + 0.45 * ripple);
        *dst = scale_rgbw(px, scale);
    }
    out
}

/// Map a normalized logical move input (`-1.0..=1.0`) past Beni's self-balancing joystick deadzone
/// (`~15–20%` stick deflection + slow `alpha=0.025` ramp) onto the active safe companion drive band.
pub(crate) fn map_move_stick(raw: f32, deadzone_floor: f32, max_stick: f32) -> f32 {
    if !raw.is_finite() || raw.abs() < 0.02 {
        return 0.0;
    }
    let sign = raw.signum();
    let mag = raw.abs().min(1.0);
    let mapped = deadzone_floor + mag * (max_stick - deadzone_floor);
    sign * mapped.min(max_stick)
}

#[derive(Debug, Clone, Copy, Default)]
struct StreamOdomPose {
    x: f64,
    y: f64,
    yaw: f64,
    vx: f64,
    wz: f64,
}

const STREAM_WP_POS_TOL_M: f64 = 0.08;
const STREAM_WP_YAW_TOL_DEG: f64 = 6.0;
/// Matches the ~11° empirical yaw brake lead at ~58 deg/s (`1.01 rad/s`).
const STREAM_WP_YAW_LEAD_S: f64 = 0.18;
const STREAM_WP_TURN_IN_PLACE_RAD: f64 = 0.65;
const STREAM_WP_DRIVE_YAW_DEADBAND_DEG: f64 = 4.0;
const STREAM_WP_KP_DIST: f64 = 1.15;
const STREAM_WP_KP_YAW: f64 = 1.25;

fn wrap_rad_pi(rad: f64) -> f64 {
    let tau = std::f64::consts::TAU;
    let pi = std::f64::consts::PI;
    let mut r = (rad + pi).rem_euclid(tau) - pi;
    if r <= -pi {
        r += tau;
    }
    r
}

fn stream_target_metrics(
    target: &StreamOdomTarget,
    x: f64,
    y: f64,
    yaw: f64,
) -> (Option<f64>, Option<f64>) {
    match target {
        StreamOdomTarget::Waypoint {
            x: tx,
            y: ty,
            yaw_deg,
            pos_reached,
        } => {
            let dx = tx - x;
            let dy = ty - y;
            let dist = dx.hypot(dy);
            let yaw_err = if *pos_reached {
                yaw_deg.map(|d| wrap_rad_pi(d.to_radians() - yaw).to_degrees())
            } else {
                Some(wrap_rad_pi(dy.atan2(dx) - yaw).to_degrees())
            };
            (
                Some((dist * 100.0).round() / 100.0),
                yaw_err.map(|e| (e * 10.0).round() / 10.0),
            )
        }
        StreamOdomTarget::Heading { yaw_deg } => {
            let yaw_err = wrap_rad_pi(yaw_deg.to_radians() - yaw).to_degrees();
            (None, Some((yaw_err * 10.0).round() / 10.0))
        }
    }
}

fn eval_heading_target(target_deg: f64, pose: StreamOdomPose) -> Option<(f32, f32)> {
    if !target_deg.is_finite() || !pose.yaw.is_finite() {
        return None;
    }
    let wz = if pose.wz.is_finite() { pose.wz } else { 0.0 };
    let err_rad = wrap_rad_pi(target_deg.to_radians() - pose.yaw);
    let pred_err = wrap_rad_pi(err_rad - wz * STREAM_WP_YAW_LEAD_S);
    let tol_rad = STREAM_WP_YAW_TOL_DEG.to_radians();
    if err_rad.abs() <= tol_rad && (wz.abs() < 0.25 || pred_err.abs() <= tol_rad) {
        return None;
    }
    if pred_err.abs() < (STREAM_WP_YAW_TOL_DEG * 0.75).to_radians() {
        return Some((0.0, 0.0));
    }
    // Odom yaw is CCW/left-positive; joystick turn is right-positive (`-left / +right`).
    let turn = (-STREAM_WP_KP_YAW * pred_err).clamp(-1.0, 1.0) as f32;
    Some((0.0, turn))
}

/// Evaluate a global odom-frame target into normalized `[-1, 1]` `(forward, turn)` commands.
/// Returns `None` once the target is reached (or invalid).
fn eval_odom_target(target: &mut StreamOdomTarget, pose: StreamOdomPose) -> Option<(f32, f32)> {
    if !pose.x.is_finite() || !pose.y.is_finite() || !pose.yaw.is_finite() {
        return None;
    }
    let vx = if pose.vx.is_finite() { pose.vx } else { 0.0 };
    let wz = if pose.wz.is_finite() { pose.wz } else { 0.0 };
    match target {
        StreamOdomTarget::Heading { yaw_deg } => eval_heading_target(*yaw_deg, pose),
        StreamOdomTarget::Waypoint {
            x,
            y,
            yaw_deg,
            pos_reached,
        } => {
            if !x.is_finite() || !y.is_finite() {
                return None;
            }
            if !*pos_reached {
                let dx = *x - pose.x;
                let dy = *y - pose.y;
                let dist = dx.hypot(dy);
                let bearing = dy.atan2(dx);
                let err_rad = wrap_rad_pi(bearing - pose.yaw);
                let vel_toward = (vx * err_rad.cos()).max(0.0);
                let brake_lead = (vel_toward * 0.35).clamp(0.0, 0.22);
                let stop_dist = STREAM_WP_POS_TOL_M.max(brake_lead);
                if dist <= stop_dist {
                    *pos_reached = true;
                } else {
                    let pred_err = wrap_rad_pi(err_rad - wz * STREAM_WP_YAW_LEAD_S);
                    if err_rad.abs() > STREAM_WP_TURN_IN_PLACE_RAD {
                        let turn = if pred_err.abs() < STREAM_WP_DRIVE_YAW_DEADBAND_DEG.to_radians()
                        {
                            0.0
                        } else {
                            (-STREAM_WP_KP_YAW * pred_err).clamp(-1.0, 1.0) as f32
                        };
                        return Some((0.0, turn));
                    }
                    let fwd = ((dist - STREAM_WP_POS_TOL_M * 0.4).max(0.0) * STREAM_WP_KP_DIST)
                        .clamp(0.0, 1.0)
                        * err_rad.cos().max(0.0);
                    let turn = if pred_err.abs() < STREAM_WP_DRIVE_YAW_DEADBAND_DEG.to_radians() {
                        0.0
                    } else {
                        (-STREAM_WP_KP_YAW * pred_err).clamp(-1.0, 1.0) as f32
                    };
                    return Some((fwd as f32, turn));
                }
            }
            match *yaw_deg {
                Some(deg) => eval_heading_target(deg, pose),
                None => None,
            }
        }
    }
}

/// Evaluate the streaming lease / smooth ramp-down slot for the 50 Hz joystick mixer.
/// Returns `Some([forward, turn, gimbal_yaw, pitch])` in scaled stick units when active,
/// or `None` when idle/yielded/finished ramping.
fn compute_stream_axes(
    j: &mut JoystickControlState,
    now: Instant,
    odom: StreamOdomPose,
) -> Option<[f32; 4]> {
    if j.stream_gate == StreamingGateState::Yielded {
        j.stream_lease = None;
        j.stream_ramp_start = None;
        j.stream_last_axes = [0.0; 4];
        return None;
    }
    if j.stream_gate == StreamingGateState::Open {
        let mut arrived = false;
        if let Some(ref mut lease) = j.stream_lease {
            if now <= lease.expires_at {
                if let Some(ref mut target) = lease.target {
                    match eval_odom_target(target, odom) {
                        Some((fwd_norm, turn_norm)) => {
                            lease.forward = fwd_norm;
                            lease.turn = turn_norm;
                            lease.gimbal_yaw = 0.0;
                        }
                        None => {
                            arrived = true;
                        }
                    }
                }
                if !arrived {
                    let scale = lease.speed_scale.clamp(0.15, 1.0);
                    let fwd =
                        map_move_stick(lease.forward.clamp(-1.0, 1.0), 0.32f32.min(scale), scale);
                    let turn =
                        map_move_stick(lease.turn.clamp(-1.0, 1.0), 0.28f32.min(scale), scale);
                    let gim = if lease.gimbal_yaw.is_finite() {
                        // Scale gimbal yaw gently with `speed_scale` so brief stationary nudges never
                        // whip the camera far ahead of the chassis (`BENI-54`).
                        lease.gimbal_yaw.clamp(-1.0, 1.0) * (0.35 * scale)
                    } else {
                        0.0
                    };
                    let pitch = if lease.pitch.is_finite() {
                        lease.pitch.clamp(-1.0, 1.0)
                    } else {
                        0.0
                    };
                    let axes = [fwd, turn, gim, pitch];
                    j.stream_last_axes = axes;
                    j.stream_ramp_ms = lease.ramp_down_ms.max(40);
                    j.stream_ramp_start = None;
                    return Some(axes);
                }
            }
        }
        // Lease arrived or expired — drop it and transition smoothly to neutral over `stream_ramp_ms`.
        if let Some(ended) = j.stream_lease.take() {
            if j.stream_last_axes.iter().any(|a| a.abs() > 0.005) {
                let start = if arrived { now } else { ended.expires_at.min(now) };
                j.stream_ramp_start.get_or_insert(start);
            }
        }
    } else if j.stream_gate == StreamingGateState::SoftPaused {
        j.stream_lease = None;
        if j.stream_last_axes.iter().any(|a| a.abs() > 0.005) {
            j.stream_ramp_start.get_or_insert(now);
        }
    }

    if let Some(ramp_start) = j.stream_ramp_start {
        let ramp_ms = j.stream_ramp_ms.max(40) as f32;
        let elapsed_ms = now.saturating_duration_since(ramp_start).as_secs_f32() * 1000.0;
        let alpha = (1.0 - elapsed_ms / ramp_ms).clamp(0.0, 1.0);
        if alpha > 0.01 && j.stream_last_axes.iter().any(|a| (a * alpha).abs() > 0.005) {
            return Some([
                j.stream_last_axes[0] * alpha,
                j.stream_last_axes[1] * alpha,
                j.stream_last_axes[2] * alpha,
                j.stream_last_axes[3] * alpha,
            ]);
        }
        j.stream_ramp_start = None;
        j.stream_last_axes = [0.0; 4];
    }
    None
}

/// Velocity-proportional predictive braking lead (meters) to compensate for Beni's
/// self-balancing deceleration coast (`param_id=17` LPF `alpha=0.025`, `tau=0.80s`).
/// Empirically calibrated on real Beni hardware: ~5.5cm coast at 18cm/s, ~22cm coast at 55cm/s.
pub(crate) fn predictive_brake_lead_m(vel_cms: i64, target_m: f64) -> f64 {
    let v_ms = (vel_cms.abs() as f64) / 100.0;
    let dyn_lead = (v_ms * 0.42).clamp(0.055, 0.26);
    dyn_lead.min(target_m * 0.52)
}

/// Shortest signed angular increment in degrees between consecutive `gimbal_angle`
/// readings (0.1 deg units, wrapping modulo 360.0 deg / 3600 units).
pub(crate) fn wrap_delta_01deg(prev_01deg: i64, cur_01deg: i64) -> f64 {
    let diff = cur_01deg - prev_01deg;
    let wrapped = (diff + 1800).rem_euclid(3600) - 1800;
    wrapped as f64 / 10.0
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SpeechSwayFrame {
    pub turn_delta: f32,
    pub yaw_delta: f32,
    pub pitch_delta: f32,
    pub roll_delta: f32,
    pub height_delta: f32,
}

/// Compute coordinated, zero-mean, in-place whole-body speaking groove offsets
/// ("全身一起跟着晃": gentle torso wiggle + counter-phased head pan + body roll + leg bounce + nod).
/// Forward/reverse wheel channel (`channel0`) stays strictly neutral.
pub(crate) fn compute_speech_sway_offsets(phase_s: f32, env: f32, voice_rms: f32) -> SpeechSwayFrame {
    let e = env.clamp(0.0, 1.0);
    if e <= 0.001 {
        return SpeechSwayFrame {
            turn_delta: 0.0,
            yaw_delta: 0.0,
            pitch_delta: 0.0,
            roll_delta: 0.0,
            height_delta: 0.0,
        };
    }
    let energy = voice_rms.clamp(0.0, 1.0);
    let amp_slow = e * (0.55 + 0.45 * energy);
    let primary = (phase_s * 1.45).sin();
    // Gentle zero-mean in-place torso wiggle + counter-phased head sway so Beni stays facing forward
    let turn_delta = primary * 135.0 * amp_slow;
    let yaw_delta = (-primary * 90.0 + (phase_s * 2.55 + 0.6).sin() * 55.0) * amp_slow;
    let pitch_delta = (0.70 * (phase_s * 2.6 + 0.4).sin() + 0.30 * (phase_s * 4.1).sin())
        * 6.0
        * e
        * (0.50 + 0.50 * energy);
    let roll_delta = (phase_s * 1.45 + 0.35).sin() * 6.5 * e * (0.60 + 0.40 * energy);
    // Double-frequency leg bounce (dips at center, rises gently on each side)
    let height_delta = (phase_s * 2.9).sin() * 2.8 * e * (0.50 + 0.50 * energy);
    SpeechSwayFrame {
        turn_delta,
        yaw_delta,
        pitch_delta,
        roll_delta,
        height_delta,
    }
}

fn render_led_preset(preset: &str, phase: f32, voice_env: f32) -> [u32; 14] {
    let mut out = [0u32; 14];
    match preset {
        "off" => {}
        "idle_breath" => {
            let b = ((phase.sin() * 0.5 + 0.5) * 40.0 + 12.0) as u8;
            for p in &mut out {
                *p = pack_rgbw(0, b / 2, b, b / 3);
            }
        }
        "listening_cyan" => {
            for (i, p) in out.iter_mut().enumerate() {
                let wave = ((phase * 2.0 + i as f32 * 0.45).sin() * 0.5 + 0.5) * 200.0 + 30.0;
                *p = pack_rgbw(0, wave as u8, (wave * 0.9) as u8, 10);
            }
        }
        "thinking_amber" => {
            let head = ((phase / std::f32::consts::TAU) * 14.0) as usize % 14;
            for (i, p) in out.iter_mut().enumerate() {
                let dist = (i + 14 - head) % 14;
                let intensity = if dist < 4 { (220 - dist * 55) as u8 } else { 15 };
                *p = pack_rgbw(intensity, (intensity as f32 * 0.55) as u8, 0, 0);
            }
        }
        "speaking_wave" => {
            // Gentle, soothing symmetrical pearl-cyan shimmer synced smoothly to speech envelope
            let env = voice_env.clamp(0.0, 1.0);
            let base_amp = 0.28 + 0.48 * env;
            for (i, p) in out.iter_mut().enumerate() {
                let eye_i = (i % 7) as f32;
                let ripple = (phase * 1.65 + eye_i * 0.55).sin() * 0.20 + 0.80;
                let amp = (base_amp * ripple).clamp(0.18, 0.82);
                *p = pack_rgbw(
                    (52.0 * amp) as u8,
                    (175.0 * amp) as u8,
                    (195.0 * amp) as u8,
                    (78.0 * amp) as u8,
                );
            }
        }
        "happy_rainbow" => {
            for (i, p) in out.iter_mut().enumerate() {
                let a = phase * 2.0 + (i as f32 / 14.0) * std::f32::consts::TAU;
                let r = ((a.sin() * 0.5 + 0.5) * 200.0) as u8;
                let g = (((a + 2.094).sin() * 0.5 + 0.5) * 200.0) as u8;
                let b = (((a + 4.188).sin() * 0.5 + 0.5) * 200.0) as u8;
                *p = pack_rgbw(r, g, b, 0);
            }
        }
        "alert_red" => {
            let on = phase.sin() > 0.0;
            let r = if on { 230 } else { 35 };
            for p in &mut out {
                *p = pack_rgbw(r, 0, 0, 0);
            }
        }
        "red" | "solid_red" => out.fill(pack_rgbw(255, 0, 0, 0)),
        "green" | "solid_green" => out.fill(pack_rgbw(0, 255, 0, 0)),
        "blue" | "solid_blue" => out.fill(pack_rgbw(0, 80, 255, 0)),
        "yellow" | "solid_yellow" => out.fill(pack_rgbw(255, 200, 0, 0)),
        "orange" | "solid_orange" => out.fill(pack_rgbw(255, 90, 0, 0)),
        "purple" | "violet" | "solid_purple" => out.fill(pack_rgbw(180, 0, 255, 0)),
        "pink" | "magenta" | "solid_pink" => out.fill(pack_rgbw(255, 40, 140, 0)),
        "cyan" | "solid_cyan" => out.fill(pack_rgbw(0, 220, 255, 0)),
        "white" | "solid_white" => out.fill(pack_rgbw(180, 180, 180, 255)),
        "warm_white" | "solid_warm_white" => out.fill(pack_rgbw(255, 170, 68, 180)),
        _ => {}
    }
    out
}

/// `(max_attempts, delay before the first attempt, delay between attempts)` for the TLS-PSK
/// dial on TCP 1024. Loopback (mock robot / offline tests) never retries.
fn connect_retry_policy(local_ip: &str, had_session: bool) -> (usize, Duration, Duration) {
    let ip = local_ip.trim();
    let is_lan = !ip.is_empty() && !ip.starts_with("127.") && ip != "localhost";
    if !is_lan {
        (1, Duration::ZERO, Duration::ZERO)
    } else if had_session {
        // We just dropped our own session: the port is certainly closed for a moment.
        (12, Duration::from_millis(600), Duration::from_millis(500))
    } else {
        // Cold start: dial immediately, and only wait if the robot is still re-opening the port.
        (10, Duration::ZERO, Duration::from_millis(450))
    }
}

/// A refused dial means the robot is reachable but still re-opening TCP 1024. Timeouts are only
/// retried on in-process reconnects, so a cold start with the robot powered off fails fast.
fn is_transient_connect_error(msg: &str, had_session: bool) -> bool {
    let refused = msg.contains("Connection refused") || msg.contains("os error 61");
    let timed_out = msg.contains("timed out") || msg.contains("deadline has elapsed");
    refused || (had_session && timed_out)
}

#[cfg(test)]
mod connect_retry_tests {
    use super::*;

    #[test]
    fn cold_start_retries_refused_lan_dial_but_loopback_stays_single_shot() {
        let (attempts, initial, retry) = connect_retry_policy("192.168.31.141", false);
        assert_eq!((attempts, initial, retry), (10, Duration::ZERO, Duration::from_millis(450)));
        assert_eq!(connect_retry_policy("192.168.31.141", true).0, 12);
        for loopback in ["127.0.0.1", "localhost", ""] {
            assert_eq!(connect_retry_policy(loopback, false).0, 1);
            assert_eq!(connect_retry_policy(loopback, true).0, 1);
        }
        let refused = "TCP connect to 192.168.31.141:1024 failed: Connection refused (os error 61)";
        assert!(is_transient_connect_error(refused, false));
        assert!(!is_transient_connect_error("TCP connect timed out", false));
        assert!(is_transient_connect_error("TCP connect timed out", true));
        assert!(!is_transient_connect_error("PSK handshake rejected", true));
    }
}

#[cfg(test)]
mod led_tests {
    use super::*;

    #[tokio::test]
    async fn explicit_led_color_locks_against_auto_voice_overwrites_until_auto_reset() {
        let core = BeniCore::new(DaemonConfig::default());
        assert!(!core.led_user_locked.load(Ordering::Relaxed));

        // Automatic transitions work before explicit lock
        core.set_led_auto_preset("speaking_wave").await;
        assert_eq!(*core.led_preset.read().await, "speaking_wave");

        // Explicit pixel color locks LEDs and persists through auto speaking/idle transitions
        let red = [pack_rgbw(255, 0, 0, 0); 14];
        core.set_led_pixels(red).await.unwrap();
        assert!(core.led_user_locked.load(Ordering::Relaxed));
        assert_eq!(*core.led_preset.read().await, "custom");
        assert_eq!(*core.led_pixels.read().await, red);

        core.set_led_auto_preset("speaking_wave").await;
        core.set_led_auto_preset("idle_breath").await;
        assert_eq!(*core.led_preset.read().await, "custom");
        assert_eq!(*core.led_pixels.read().await, red);

        // Explicit solid preset also locks
        core.set_led_preset("purple").await;
        assert!(core.led_user_locked.load(Ordering::Relaxed));
        assert_eq!(*core.led_preset.read().await, "purple");
        assert_eq!(core.led_pixels.read().await[0], pack_rgbw(180, 0, 255, 0));

        // Returning to "auto" / "idle_breath" releases lock
        core.set_led_preset("auto").await;
        assert!(!core.led_user_locked.load(Ordering::Relaxed));
        assert_eq!(*core.led_preset.read().await, "idle_breath");
        core.set_led_auto_preset("listening_cyan").await;
        assert_eq!(*core.led_preset.read().await, "listening_cyan");
    }

    #[tokio::test]
    async fn wake_and_barge_in_led_cues_overlay_cleanly_without_destroying_user_color() {
        let core = BeniCore::new(DaemonConfig::default());
        let purple = [pack_rgbw(180, 0, 255, 0); 14];
        core.set_led_pixels(purple).await.unwrap();

        // Trigger wake cue -> bright cyan-white active cue, user purple stays preserved underneath
        core.trigger_led_cue(LedCueKind::Wake).await;
        assert_eq!(core.active_led_cue_name().await, Some("wake"));
        let wake_px = render_led_cue(LedCueKind::Wake, 0.18);
        assert!(
            ((wake_px[0] >> 8) & 0xFF) > 150 && ((wake_px[0] >> 16) & 0xFF) > 150,
            "Wake cue should bloom bright cyan-white"
        );
        assert_eq!(*core.led_pixels.read().await, purple);
        assert!(core.led_user_locked.load(Ordering::Relaxed));

        // Trigger barge-in cue -> unmistakable warm amber-orange (high R, medium G, zero B)
        core.trigger_led_cue(LedCueKind::BargeIn).await;
        assert_eq!(core.active_led_cue_name().await, Some("barge_in"));
        let barge_px = render_led_cue(LedCueKind::BargeIn, 0.12);
        let r = (barge_px[0] >> 24) & 0xFF;
        let g = (barge_px[0] >> 16) & 0xFF;
        let b = (barge_px[0] >> 8) & 0xFF;
        assert!(r > 200 && g > 70 && b == 0, "Barge-in cue should be vivid warm amber: r={r}, g={g}, b={b}");

        // Speaking shimmer preserves hue and keeps off LEDs dark
        let shimmer = apply_speaking_shimmer(purple, 1.0, 0.8);
        assert!(((shimmer[0] >> 8) & 0xFF) > 180);
        assert_eq!((shimmer[0] >> 16) & 0xFF, 0);
        let off_shimmer = apply_speaking_shimmer([0; 14], 1.0, 0.9);
        assert_eq!(off_shimmer, [0; 14]);
    }

    #[test]
    fn speech_sway_offsets_are_gentle_smooth_and_zero_when_idle() {
        let idle = compute_speech_sway_offsets(1.0, 0.0, 0.8);
        assert_eq!(
            idle,
            SpeechSwayFrame {
                turn_delta: 0.0,
                yaw_delta: 0.0,
                pitch_delta: 0.0,
                roll_delta: 0.0,
                height_delta: 0.0,
            }
        );
        let mut max_turn = 0.0f32;
        let mut max_yaw = 0.0f32;
        let mut max_pitch = 0.0f32;
        let mut max_roll = 0.0f32;
        let mut max_height = 0.0f32;
        for step in 0..300 {
            let t = step as f32 * 0.05;
            let f = compute_speech_sway_offsets(t, 1.0, 0.75);
            max_turn = max_turn.max(f.turn_delta.abs());
            max_yaw = max_yaw.max(f.yaw_delta.abs());
            max_pitch = max_pitch.max(f.pitch_delta.abs());
            max_roll = max_roll.max(f.roll_delta.abs());
            max_height = max_height.max(f.height_delta.abs());
        }
        assert!(max_turn > 70.0 && max_turn <= 140.0, "max_turn={max_turn}");
        assert!(max_yaw > 60.0 && max_yaw <= 150.0, "max_yaw={max_yaw}");
        assert!(max_pitch > 2.5 && max_pitch <= 6.5, "max_pitch={max_pitch}");
        assert!(max_roll > 3.5 && max_roll <= 7.0, "max_roll={max_roll}");
        assert!(max_height > 1.5 && max_height <= 3.0, "max_height={max_height}");
    }

    #[test]
    fn move_stick_deadzone_compensation_clears_stiction_without_zero_drift() {
        assert_eq!(map_move_stick(0.0, 0.36, 0.78), 0.0);
        assert_eq!(map_move_stick(0.01, 0.36, 0.78), 0.0);
        // Cautious LLM `forward: 0.25` maps above deadzone (~0.465 -> ~20 cm/s) instead of stalling at 1 cm/s
        let fwd25 = map_move_stick(0.25, 0.36, 0.78);
        assert!(fwd25 > 0.44 && fwd25 < 0.49, "fwd25={fwd25}");
        let rev25 = map_move_stick(-0.25, 0.36, 0.78);
        assert!((rev25 + fwd25).abs() < 1e-6);
        // Clamped cleanly at max_stick
        assert!((map_move_stick(1.0, 0.36, 0.78) - 0.78).abs() < 1e-6);
        assert!((map_move_stick(-2.0, 0.36, 0.78) + 0.78).abs() < 1e-6);

        // Velocity-proportional predictive braking lead scales with speed & respects short targets
        assert!((predictive_brake_lead_m(10, 0.5) - 0.055).abs() < 1e-6);
        assert!((predictive_brake_lead_m(40, 0.5) - 0.168).abs() < 1e-6);
        assert!((predictive_brake_lead_m(-55, 0.45) - 0.231).abs() < 1e-6);
        assert!((predictive_brake_lead_m(50, 0.15) - 0.078).abs() < 1e-6);

        // Gimbal IMU yaw wrap-around across ±180° boundary
        assert!((wrap_delta_01deg(1790, -1790) - 2.0).abs() < 1e-6);
        assert!((wrap_delta_01deg(-1790, 1790) + 2.0).abs() < 1e-6);
        assert!((wrap_delta_01deg(-1430, -455) - 97.5).abs() < 1e-6);
    }

    #[tokio::test]
    async fn soul_settings_reads_persists_and_resets_cleanly() {
        let dir = std::env::temp_dir().join(format!(
            "beni-soul-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = DaemonConfig {
            soul_path: dir.join("SOUL.md"),
            control_config_path: dir.join("control_config.json"),
            silent_action_loop: true,
            ..DaemonConfig::default()
        };
        let core = BeniCore::new(cfg);

        // Falls back cleanly to built-in default when file does not exist yet
        let init = core.read_soul_settings().await;
        assert!(!init.exists);
        assert!(!init.is_customized);
        assert_eq!(init.robot_name, DEFAULT_ROBOT_NAME);
        assert!(init.silent_action_loop);
        assert!(!init.content.contains("班尼"));

        // Save custom SOUL.md, custom robot_name, and toggle silent_action_loop=false
        let custom = "# SOUL.md\n我是安静听话的小狗机器人。";
        let saved = core
            .save_soul_settings(Some(custom.into()), Some(false), Some("团子".into()), false)
            .await
            .unwrap();
        assert!(saved.exists);
        assert!(saved.is_customized);
        assert_eq!(saved.robot_name, "团子");
        assert!(!saved.silent_action_loop);
        assert_eq!(saved.content.trim(), custom);
        let hotwords = core.asr_hotwords().await;
        assert!(hotwords.iter().any(|w| w == "团子"));

        // Reset restores built-in SOUL default cleanly while preserving custom robot_name unless changed
        let reset = core
            .save_soul_settings(None, Some(true), None, true)
            .await
            .unwrap();
        assert!(reset.exists);
        assert!(!reset.is_customized);
        assert_eq!(reset.robot_name, "团子");
        assert!(reset.silent_action_loop);
        assert_eq!(reset.content.trim(), DEFAULT_SOUL_MD.trim());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sensor_batch_interleaves_imu_and_joints_chronologically() {
        let batch = json!({
            "body_imu": [
                { "sample_ts_ns": 10_000_000u64, "gyro": [0, 0, 0], "accel": [0, 0, 9.81], "euler": [0, 0, 0], "online": 1 },
                { "sample_ts_ns": 20_000_000u64, "gyro": [0, 0, 0], "accel": [0, 0, 9.81], "euler": [0, 0, 0], "online": 1 },
                { "sample_ts_ns": 30_000_000u64, "gyro": [0, 0, 0], "accel": [0, 0, 9.81], "euler": [0, 0, 0], "online": 1 },
                { "sample_ts_ns": 40_000_000u64, "gyro": [0, 0, 0], "accel": [0, 0, 9.81], "euler": [0, 0, 0], "online": 1 }
            ],
            "joints": [
                { "sample_ts_ns": 20_000_000u64, "position": [0.1, 0.6, 0.0, 0.1, 0.6, 0.0, 0.0], "velocity": [0, 0, 0, 0, 0, 0, 0], "online_mask": 127 },
                { "sample_ts_ns": 39_500_000u64, "position": [0.1, 0.6, 0.0, 0.1, 0.6, 0.0, 0.0], "velocity": [0, 0, 0, 0, 0, 0, 0], "online_mask": 127 }
            ]
        });
        let events = collect_interleaved_sensor_events(batch.as_object().unwrap());
        let order: Vec<(&str, u64)> = events
            .iter()
            .map(|e| match e {
                SensorBatchEvent::Imu(s) => ("imu", s.sample_ts_ns),
                SensorBatchEvent::Joint(j) => ("joint", j.sample_ts_ns),
            })
            .collect();
        assert_eq!(
            order,
            vec![
                ("imu", 10_000_000),
                ("imu", 20_000_000),
                ("joint", 20_000_000),
                ("imu", 30_000_000),
                ("joint", 39_500_000),
                ("imu", 40_000_000),
            ]
        );
    }

    #[tokio::test]
    async fn enable_stereo_defaults_true_and_persists_across_reload() {
        let dir = std::env::temp_dir().join(format!(
            "beni-stereo-cfg-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = DaemonConfig::for_data_dir(&dir);
        assert!(cfg.enable_stereo, "enable_stereo should default to true for new firmware");
        let core = BeniCore::new(cfg);

        core.set_enable_stereo(false).await;
        let reloaded_off = DaemonConfig::for_data_dir(&dir);
        assert!(!reloaded_off.enable_stereo);

        core.set_enable_stereo(true).await;
        let reloaded_on = DaemonConfig::for_data_dir(&dir);
        assert!(reloaded_on.enable_stereo);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn video_settings_persist_and_sync_decoder_params() {
        let dir = std::env::temp_dir().join(format!(
            "beni-video-cfg-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = DaemonConfig::for_data_dir(&dir);
        assert!(cfg.stereo_on_demand);
        assert_eq!(cfg.video_bitrate_kbps, 0);
        assert_eq!(cfg.video_jpeg_quality, 90);
        assert_eq!(cfg.video_target_fps, 30);

        let core = BeniCore::new(cfg);
        assert_eq!(core.video_decoder.encode_params(), (90, 30));

        let snap = core
            .update_video_settings(Some(false), Some(false), Some(6000), Some(96), Some(60), None)
            .await
            .unwrap();
        assert_eq!(snap["enable_stereo"], false);
        assert_eq!(snap["stereo_on_demand"], false);
        assert_eq!(snap["video_bitrate_kbps"], 6000);
        assert_eq!(snap["video_jpeg_quality"], 96);
        assert_eq!(snap["video_target_fps"], 60);
        assert_eq!(core.video_decoder.encode_params(), (96, 60));

        let reloaded = DaemonConfig::for_data_dir(&dir);
        assert!(!reloaded.enable_stereo);
        assert!(!reloaded.stereo_on_demand);
        assert_eq!(reloaded.video_bitrate_kbps, 6000);
        assert_eq!(reloaded.video_jpeg_quality, 96);
        assert_eq!(reloaded.video_target_fps, 60);

        // HEVC IRAP detector sanity
        assert!(contains_hevc_irap(&[0, 0, 0, 1, 19 << 1, 1, 0xaa])); // IDR_W_RADL
        assert!(!contains_hevc_irap(&[0, 0, 0, 1, 1 << 1, 1, 0xbb])); // TRAIL_R P-frame

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stream_lease_expires_with_smooth_ramp_and_never_renews_blindly() {
        let mut j = JoystickControlState::default();
        let t0 = Instant::now();
        j.stream_lease = Some(StreamMotionLease {
            task_id: "t1".into(),
            body_epoch: 1,
            task_epoch: 1,
            forward: 0.8,
            turn: 0.0,
            gimbal_yaw: 0.0,
            pitch: 0.0,
            speed_scale: 0.6,
            expires_at: t0 + Duration::from_millis(200),
            ramp_down_ms: 200,
            target: None,
        });
        let z = StreamOdomPose::default();
        let active = compute_stream_axes(&mut j, t0 + Duration::from_millis(50), z).unwrap();
        assert!(active[0] > 0.4, "active forward={}", active[0]);

        // Halfway through ramp-down after TTL expiry (no renewal received)
        let mid = compute_stream_axes(&mut j, t0 + Duration::from_millis(300), z).unwrap();
        assert!(mid[0] > 0.05 && mid[0] < active[0], "mid={}", mid[0]);

        // After ramp finishes, cleanly zero/None
        assert!(compute_stream_axes(&mut j, t0 + Duration::from_millis(450), z).is_none());
        assert!(j.stream_lease.is_none());
    }

    #[tokio::test]
    async fn manual_intent_clears_motion_curve_and_stream_lease() {
        let core = BeniCore::new(DaemonConfig::default());
        {
            let mut j = core.joystick.lock().await;
            j.motion_curve = Some(ActiveMotionCurve {
                kind: "move_twist".into(),
                started_at: Instant::now(),
                duration: Duration::from_secs(5),
                forward: 0.5,
                turn: 0.0,
                gimbal_yaw: 0.0,
                pitch: 0.0,
            });
        }
        assert!(
            core.apply_stream_lease(StreamMotionLease {
                task_id: "t1".into(),
                body_epoch: core.body_epoch(),
                task_epoch: 1,
                forward: 0.5,
                turn: 0.0,
                gimbal_yaw: 0.0,
                pitch: 0.0,
                speed_scale: 0.65,
                expires_at: Instant::now() + Duration::from_secs(2),
                ramp_down_ms: 200,
                target: None,
            })
            .await
        );
        core.set_manual_intent_fps(ClientRole::Debug, 0.3, 0.0, 0.0, 0.0, false, false, None)
            .await
            .unwrap();
        let j = core.joystick.lock().await;
        assert!(j.motion_curve.is_none(), "old motion_curve must not resurrect");
        assert!(j.stream_lease.is_none(), "stream_lease must be cleared on manual takeover");
        assert_eq!(j.stream_gate, StreamingGateState::Yielded);
    }

    #[test]
    fn gimbal_rel_deg_extraction_and_gentle_stream_scale() {
        let centered = json!({
            "joints": [{ "online_mask": 127, "position": [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.00019] }]
        });
        let deg = extract_gimbal_rel_deg(centered.as_object().unwrap()).unwrap();
        assert!(deg.abs() < 0.05, "deg={deg}");

        let wrapped = json!({
            "joints": [{ "online_mask": 127, "position": [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 3.3161255] }]
        });
        let wdeg = extract_gimbal_rel_deg(wrapped.as_object().unwrap()).unwrap();
        assert!((wdeg + 170.0).abs() < 0.1, "wdeg={wdeg}");

        let offline = json!({
            "joints": [{ "online_mask": 0x3F, "position": [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0] }]
        });
        assert!(extract_gimbal_rel_deg(offline.as_object().unwrap()).is_none());

        let mut j = JoystickControlState::default();
        let t0 = Instant::now();
        j.stream_lease = Some(StreamMotionLease {
            task_id: "t1".into(),
            body_epoch: 1,
            task_epoch: 1,
            forward: 0.0,
            turn: 0.0,
            gimbal_yaw: 1.0,
            pitch: 0.0,
            speed_scale: 0.65,
            expires_at: t0 + Duration::from_millis(200),
            ramp_down_ms: 100,
            target: None,
        });
        let axes =
            compute_stream_axes(&mut j, t0 + Duration::from_millis(20), StreamOdomPose::default())
                .unwrap();
        assert!((axes[2] - 0.35 * 0.65).abs() < 1e-4, "gim={}", axes[2]);
    }

    #[test]
    fn global_odom_target_tracks_signs_latches_and_stops_on_arrival() {
        let mut j = JoystickControlState::default();
        let t0 = Instant::now();
        let origin = StreamOdomPose::default();

        // Target straight ahead (+x)
        j.stream_lease = Some(StreamMotionLease {
            task_id: "t1".into(),
            body_epoch: 1,
            task_epoch: 1,
            forward: 0.0,
            turn: 0.0,
            gimbal_yaw: 0.5,
            pitch: 0.0,
            speed_scale: 0.65,
            expires_at: t0 + Duration::from_secs(5),
            ramp_down_ms: 150,
            target: Some(StreamOdomTarget::Waypoint {
                x: 1.0,
                y: 0.0,
                yaw_deg: Some(90.0),
                pos_reached: false,
            }),
        });
        let a = compute_stream_axes(&mut j, t0 + Duration::from_millis(20), origin).unwrap();
        assert!(a[0] > 0.5 && a[1].abs() < 1e-4 && a[2] == 0.0, "fwd={a:?}");
        assert!(j.stream_lease.as_ref().unwrap().forward > 0.8);

        // Once position is reached, latch `pos_reached` and turn LEFT (negative turn stick) to +90 deg.
        let at_wp = StreamOdomPose { x: 0.96, y: 0.0, yaw: 0.0, vx: 0.0, wz: 0.0 };
        let b = compute_stream_axes(&mut j, t0 + Duration::from_millis(40), at_wp).unwrap();
        assert_eq!(b[0], 0.0, "must stop driving while aligning final yaw: {b:?}");
        assert!(b[1] < -0.4, "REP-103 +90 deg left must produce negative turn stick: {b:?}");

        // Small backward drift (0.12 m) after latch does NOT re-trigger driving while aligning yaw.
        let drifted = StreamOdomPose { x: 0.88, y: 0.0, yaw: 30f64.to_radians(), vx: 0.0, wz: 0.0 };
        let c = compute_stream_axes(&mut j, t0 + Duration::from_millis(60), drifted).unwrap();
        assert_eq!(c[0], 0.0, "pos_reached must stay latched: {c:?}");
        assert!(c[1] < -0.3, "{c:?}");

        // Once final yaw is within tolerance, lease is dropped and ramp-down starts.
        let aligned = StreamOdomPose { x: 0.98, y: 0.0, yaw: 88f64.to_radians(), vx: 0.0, wz: 0.0 };
        let _ = compute_stream_axes(&mut j, t0 + Duration::from_millis(80), aligned);
        assert!(j.stream_lease.is_none(), "lease must drop on arrival");
        assert!(compute_stream_axes(&mut j, t0 + Duration::from_millis(300), aligned).is_none());

        // Heading target to the RIGHT (-45 deg) produces positive turn stick; predictive lead coasts.
        j.stream_lease = Some(StreamMotionLease {
            task_id: "t1".into(),
            body_epoch: 1,
            task_epoch: 1,
            forward: 0.0,
            turn: 0.0,
            gimbal_yaw: 0.0,
            pitch: 0.0,
            speed_scale: 0.65,
            expires_at: t0 + Duration::from_secs(5),
            ramp_down_ms: 100,
            target: Some(StreamOdomTarget::Heading { yaw_deg: -45.0 }),
        });
        let r = compute_stream_axes(&mut j, t0 + Duration::from_millis(320), origin).unwrap();
        assert_eq!(r[0], 0.0);
        assert!(r[1] > 0.3, "right turn (-45 deg) must produce positive turn stick: {r:?}");
        let coasting = StreamOdomPose {
            x: 0.0,
            y: 0.0,
            yaw: -35f64.to_radians(),
            vx: 0.0,
            wz: -1.0, // rotating right toward -45 deg; 0.18s lead ~= -10.3 deg
        };
        let co = compute_stream_axes(&mut j, t0 + Duration::from_millis(340), coasting).unwrap();
        assert_eq!(co[1], 0.0, "predictive lead should coast instead of overshooting: {co:?}");
        assert!(j.stream_lease.is_some());
    }
}
