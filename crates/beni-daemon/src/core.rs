//! BeniCore: Single source of truth for robot session, safety envelope, 50 Hz joystick mixer,
//! 14-LED RGBW animation engine, BodyProtocol 2.1 goal scheduler, watch rules, and voice-first reflex.

use crate::audio::{generate_sine_tone_pcm, AudioEngine, AudioLeaseStatus, TtsConfig};
use crate::omni_realtime::OmniRealtimeManager;
use crate::tx_scheduler::{TrafficClass, TxScheduler, TxSchedulerStats};
use crate::video::{DecodedJpegFrame, VideoDecoderHub};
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
    BeniClientSession, BeniCredentials, ConnectOptions, ConnectionStage, ConnectionTimeline,
    InboundPacket, VideoTrackKind,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::sync::{broadcast, Notify, RwLock};
use tracing::{debug, info};

const FAST_STOP_KEYWORDS: &[&str] = &[
    "停下", "停止", "别动", "住手", "暂停", "急停", "别走", "停", "stop", "halt", "freeze",
    "estop", "pause",
];

#[derive(Debug, Clone)]
pub struct DaemonConfig {
    pub companion_mode: bool,
    pub enable_stereo: bool,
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
    /// Optional JSON file persisting runtime control preferences (`secrets/control_config.json`).
    pub control_config_path: PathBuf,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        #[cfg(feature = "builtin-odom")]
        let default_odom = beni_odom::DEFAULT_ODOM_MODULE.to_string();
        #[cfg(not(feature = "builtin-odom"))]
        let default_odom = "none".to_string();
        let control_config_path = PathBuf::from("secrets/control_config.json");
        let suppress_onboard_ego = std::fs::read_to_string(&control_config_path)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| v.get("suppress_onboard_ego").and_then(Value::as_bool))
            .unwrap_or(true);
        Self {
            companion_mode: true,
            enable_stereo: false,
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
            control_config_path,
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
    motion_curve: Option<ActiveMotionCurve>,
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
            motion_curve: None,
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
    session: RwLock<Option<Arc<BeniClientSession>>>,
    timeline: RwLock<ConnectionTimeline>,
    tx_scheduler: tokio::sync::Mutex<TxScheduler>,
    odometry: tokio::sync::Mutex<LocalizationHost>,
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
    latest_topics: RwLock<HashMap<String, TopicSnapshot>>,
    observed_topics: RwLock<HashSet<String>>,
    undocumented_keys: RwLock<HashMap<String, (u64, usize)>>,
    packet_log: RwLock<VecDeque<PacketLogEntry>>,
    capture_file: tokio::sync::Mutex<Option<(String, tokio::fs::File)>>,
    video_meta: RwLock<VideoMetaState>,
    video_decoder: Arc<VideoDecoderHub>,
    transcript: RwLock<VecDeque<VoiceTranscriptEntry>>,
    unlocked_t2: AtomicBool,
    unlocked_t3: AtomicBool,
    active_session_tasks: tokio::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>,
    uds_clients: RwLock<HashMap<String, ClientRole>>,
    omni: RwLock<Option<Arc<OmniRealtimeManager>>>,
    last_auto_manual_ms: AtomicU64,
}

impl BeniCore {
    pub fn new(config: DaemonConfig) -> Arc<Self> {
        let audio = AudioEngine::new(config.tts.clone());
        let (event_tx, _) = broadcast::channel::<BodyEvent>(512);
        let (ws_tx, _) = broadcast::channel::<Value>(512);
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

        let core = Arc::new(Self {
            instance_id: format!("beni-{}", uuid::Uuid::new_v4().simple()),
            config: RwLock::new(config),
            registry,
            audio,
            session: RwLock::new(None),
            timeline: RwLock::new(ConnectionTimeline {
                stage: Some(ConnectionStage::Disconnected),
                ..Default::default()
            }),
            tx_scheduler: tokio::sync::Mutex::new(TxScheduler::default()),
            odometry: tokio::sync::Mutex::new(odom_host),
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
            latest_topics: RwLock::new(HashMap::new()),
            observed_topics: RwLock::new(HashSet::new()),
            undocumented_keys: RwLock::new(HashMap::new()),
            packet_log: RwLock::new(VecDeque::with_capacity(300)),
            capture_file: tokio::sync::Mutex::new(None),
            video_meta: RwLock::new(VideoMetaState::default()),
            video_decoder: Arc::new(VideoDecoderHub::new()),
            transcript: RwLock::new(VecDeque::with_capacity(120)),
            unlocked_t2: AtomicBool::new(false),
            unlocked_t3: AtomicBool::new(false),
            active_session_tasks: tokio::sync::Mutex::new(Vec::new()),
            uds_clients: RwLock::new(HashMap::new()),
            omni: RwLock::new(None),
            last_auto_manual_ms: AtomicU64::new(0),
        });

        core.spawn_background_loops();
        core
    }

    pub async fn attach_omni(&self, omni: Arc<OmniRealtimeManager>) {
        let vol = omni.snapshot_config().await.speaker_volume;
        self.audio.set_volume_pct(vol);
        self.audio.attach_omni(omni.clone()).await;
        *self.omni.write().await = Some(omni);
    }

    pub async fn omni_manager(&self) -> Option<Arc<OmniRealtimeManager>> {
        self.omni.read().await.clone()
    }

    pub async fn record_agent_spoken(&self, text: &str) {
        self.push_transcript("beni", text, "spoken").await;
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

        // 3. 1 Hz Housekeeping Loop (audio idle close, watches, ping RTT, WS snapshot heartbeat)
        let core_hk = self.clone();
        tokio::spawn(async move {
            let mut iv = tokio::time::interval(Duration::from_secs(1));
            let mut tick_count = 0u64;
            loop {
                iv.tick().await;
                tick_count += 1;
                let sess = core_hk.session.read().await.clone();
                core_hk.audio.check_idle_timeout(sess.as_deref()).await;
                core_hk.evaluate_watches().await;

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
    /// (auto Camera/Manual on connect, neutral 50 Hz keepalive, anti-Pet-mode fallback),
    /// persisting the choice to `secrets/control_config.json` and applying immediately if connected.
    pub async fn set_suppress_onboard_ego(&self, enabled: bool) {
        let path = {
            let mut cfg = self.config.write().await;
            cfg.suppress_onboard_ego = enabled;
            cfg.control_config_path.clone()
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let body = json!({ "suppress_onboard_ego": enabled });
        if let Ok(s) = serde_json::to_string_pretty(&body) {
            let _ = std::fs::write(&path, format!("{s}\n"));
        }

        if enabled {
            {
                let mut j = self.joystick.lock().await;
                if j.islock_synced {
                    j.tx_armed = true;
                }
            }
            if self.current_session().await.is_some() {
                if let Ok(rsp) = self.set_mission_mode(1, 0, Some(1), Some(2)).await {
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

    /// Connect to a real Beni robot or M2 Mock Beni robot.
    pub async fn connect(self: &Arc<Self>, creds: BeniCredentials) -> Result<ConnectionTimeline> {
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
            zigzag_robot_status: cfg.zigzag_robot_status,
            ..Default::default()
        };

        let sess = match BeniClientSession::connect_with_timeline(&creds, opts).await {
            Ok(s) => Arc::new(s),
            Err((e, failed_tl)) => {
                *self.timeline.write().await = failed_tl;
                return Err(e);
            }
        };

        let tl_snap = sess.timeline.read().await.clone();
        *self.timeline.write().await = tl_snap.clone();
        *self.session.write().await = Some(sess.clone());
        self.hms.write().await.reset_for_new_session();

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
        let mut rx_vid = sess.subscribe_video();
        tasks.push(tokio::spawn(async move {
            loop {
                match rx_vid.recv().await {
                    Ok(au) => {
                        {
                            let mut vm = core_vid.video_meta.write().await;
                            match au.track {
                                VideoTrackKind::Main => {
                                    vm.main_frames += 1;
                                    vm.last_main_ms = Some(au.recv_unix_ms);
                                    vm.last_main_size = au.annexb_au.len();
                                }
                                VideoTrackKind::Stereo => {
                                    vm.stereo_frames += 1;
                                    vm.last_stereo_ms = Some(au.recv_unix_ms);
                                    vm.last_stereo_size = au.annexb_au.len();
                                    if let Some(sei) = au.sei.or_else(|| parse_stereo_sei(&au.annexb_au)) {
                                        vm.last_sei = Some(sei);
                                    }
                                }
                            }
                        }
                        core_vid.video_decoder.push_annexb(au.track, au.annexb_au).await;
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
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
                match core_init.set_mission_mode(1, 0, Some(1), Some(2)).await {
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

            // Feed 100 Hz Body IMU + 50 Hz 7-joint encoders into URDF wheel-legged odometry estimator!
            if key == "device/data/robot/sdk_sensor_batch" {
                let mut odom = self.odometry.lock().await;
                if let Some(imus) = dec.data.get("body_imu").and_then(Value::as_array) {
                    for s in imus {
                        if let Some(sample) = parse_imu_sample(s) {
                            odom.update_imu(&sample);
                        }
                    }
                }
                if let Some(joints) = dec.data.get("joints").and_then(Value::as_array) {
                    for j in joints {
                        if let Some(sample) = parse_joint_sample(j) {
                            odom.update_joints(&sample);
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
        let obstacle_cm = self
            .latest_topics
            .read()
            .await
            .get("device/status/robot/status")
            .and_then(|s| s.data.get("obstacle_dis"))
            .and_then(Value::as_u64)
            .unwrap_or(999);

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
            if !paused_or_fault && j.islock == 0 {
                // 1. Check manual intent with strict 200 ms deadman timeout!
                if let Some(ref m) = j.manual_intent {
                    if m.updated_at.elapsed() <= Duration::from_millis(200) {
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
                } else if let Some(ref curve) = j.motion_curve {
                    let elapsed = curve.started_at.elapsed();
                    if elapsed < curve.duration {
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
                                let mut fwd = curve.forward.clamp(-0.5, 0.5);
                                if cfg.companion_mode && obstacle_cm > 0 && obstacle_cm < 50 && fwd > 0.0 {
                                    fwd = 0.0;
                                }
                                f.channel0 = ((CH_NEUTRAL as f32) + fwd * 1000.0).clamp(0.0, 2000.0) as u16;
                                f.channel1 = ((CH_NEUTRAL as f32) + curve.turn.clamp(-0.6, 0.6) * 1000.0)
                                    .clamp(0.0, 2000.0) as u16;
                                f.channel2 = ((CH_NEUTRAL as f32) + curve.gimbal_yaw.clamp(-0.6, 0.6) * 1000.0)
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
            }

            let packed = f.pack();
            j.last_packed_u64 = packed;
            j.tx_count += 1;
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

    async fn tick_led_engine(&self, phase: f32) {
        let Some(sess) = self.current_session().await else {
            let mut px = self.led_pixels.write().await;
            if px.iter().any(|&v| v != 0) {
                *px = [0u32; 14];
            }
            return;
        };
        let preset = self.led_preset.read().await.clone();
        if preset == "custom" {
            return;
        }
        let rms = self.audio.status().await.last_rms;
        let pixels = render_led_preset(&preset, phase, rms);
        *self.led_pixels.write().await = pixels;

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
        let _ = sess
            .publish_topic("/cmd/led/ctrl_oneway", &json!({ "rgbw_data": pixels.to_vec() }), None)
            .await;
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
            j.motion_curve = None;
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

        self.push_transcript("system", &format!("急停已触发 ({by}): {reason}"), "fast_stop")
            .await;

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
        *self.led_preset.write().await = "idle_breath".into();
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
        let clean = text.trim();
        if clean.is_empty() {
            bail!("Empty utterance");
        }

        let is_fast_stop = Self::is_real_fast_stop_utterance(clean);
        if is_fast_stop {
            self.push_transcript(speaker, clean, "fast_stop").await;
            let st = self.emergency_stop(speaker, &format!("语音快停: {clean}")).await;
            return Ok(json!({
                "action": "fast_stop",
                "paused": true,
                "state": st,
            }));
        }

        // Barge-in if Beni is currently speaking!
        let mut barge_in_spoken: Option<String> = None;
        if self.audio.status().await.speaking {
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

        // Immediate <150ms physical acknowledgment: cyan listening ring + pre-warm audio call
        if *self.mode.read().await == BodyMode::Ready {
            *self.led_preset.write().await = "listening_cyan".into();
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
        // Emit Wake BodyEvent to DSH (`clawspine-beni` event-bridge routes to active agent turn!)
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
            json!({
                "text": clean,
                "speaker": speaker,
                "role": role,
                "bargeInSpoken": barge_in_spoken,
            }),
            None,
        )
        .await;
    }

    /// Transcribe uploaded audio (from browser microphone MediaRecorder) via Whisper-compatible HTTP ASR.
    pub async fn transcribe_audio(&self, bytes: Vec<u8>, mime_type: &str) -> Result<String> {
        let cfg = self.config.read().await.clone();
        let Some(url) = cfg.asr_url else {
            bail!("BENI_ASR_URL is not configured; set BENI_ASR_URL or use browser Web Speech / text input");
        };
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
            .text("language", "zh");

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
        let epoch=self.audio.epoch();
        if *self.mode.read().await == BodyMode::Paused {
            bail!("Robot is PAUSED; resume required before speaking");
        }
        if let Some(p) = provider_override {
            self.audio.config.write().await.provider = p.to_string();
        }
        let prev_preset = self.led_preset.read().await.clone();
        *self.led_preset.write().await = "speaking_wave".into();
        self.push_transcript("beni", text, "speaking").await;

        let res = if let Some(sess) = self.current_session().await {
            if text == "__tone_1khz__" {
                let pcm = generate_sine_tone_pcm(1000.0, 1500, 0.45);
                let ok = self.audio.play_pcm(&sess, &pcm, "1 kHz Calibration Tone", None).await?;
                Ok(("1 kHz Calibration Tone".to_string(), ok))
            } else {
                let provider = self.audio.config.read().await.provider.clone();
                let omni_opt = self.omni.read().await.clone();
                let mut spoke_via_omni = None;
                if provider == "auto" || provider == "qwen_realtime" {
                    if let Some(omni) = omni_opt {
                        if omni.is_configured().await {
                            match omni.say_pcm24k(text).await {
                                Ok((pcm24, label)) if pcm24.len() >= 2 => {
                                    let ok = self
                                        .audio
                                        .play_pcm24k_at(&sess, &pcm24, text, &label, epoch)
                                        .await?;
                                    spoke_via_omni = Some(Ok((text.to_string(), ok)));
                                }
                                Ok(_) => {}
                                Err(e) => {
                                    tracing::warn!(
                                        "Qwen Realtime say_pcm24k failed, falling back to local TTS: {e:#}"
                                    );
                                }
                            }
                        }
                    }
                }
                match spoke_via_omni {
                    Some(r) => r,
                    None => self.audio.speak_at(&sess, text, None, epoch).await,
                }
            }
        } else {
            // Offline UI testing without a connected robot
            tokio::time::sleep(Duration::from_millis(120)).await;
            Ok((text.to_string(), true))
        };

        if *self.led_preset.read().await == "speaking_wave" {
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

    pub async fn set_led_preset(&self, preset: &str) {
        *self.led_preset.write().await = preset.to_string();
    }

    pub async fn set_led_pixels(&self, pixels: [u32; 14]) -> Result<()> {
        *self.led_preset.write().await = "custom".into();
        *self.led_pixels.write().await = pixels;
        if let Some(sess) = self.current_session().await {
            sess.publish_topic("/cmd/led/ctrl_oneway", &json!({ "rgbw_data": pixels.to_vec() }), None)
                .await?;
        }
        Ok(())
    }

    /// G9 helper: step one LED pixel at a time to verify physical 0..13 ring geometry.
    pub async fn run_g9_led_walk(&self, step_ms: u64) -> Result<()> {
        *self.led_preset.write().await = "custom".into();
        for idx in 0..14 {
            let mut arr = [0u32; 14];
            arr[idx] = 0x00FF8800; // bright emerald
            self.set_led_pixels(arr).await?;
            tokio::time::sleep(Duration::from_millis(step_ms.clamp(80, 1500))).await;
        }
        *self.led_preset.write().await = "idle_breath".into();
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

        // 4. Chinese speech ("说人话")
        let t1 = Instant::now();
        let (spoken, ok_zh) = self
            .audio
            .speak_text(&sess, "你好呀，我是班尼，语音通道校准成功！", None)
            .await?;
        results.push(json!({
            "item": "Chinese TTS speech",
            "ok": ok_zh,
            "spoken": spoken,
            "elapsed_ms": t1.elapsed().as_millis()
        }));

        // 5. Close audio session cleanly
        self.audio.close_call(Some(&sess)).await;
        results.push(json!({ "item": "op_req(1) clean close", "ok": true }));

        Ok(json!({ "passed": ok_tone && ok_zh, "steps": results }))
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
        let mut j = self.joystick.lock().await;
        j.tx_armed = true;
        if let Some(h) = height {
            j.target_height = h.min(31);
        }
        if jump {
            j.jump_until = Some(Instant::now() + Duration::from_millis(220));
        }
        j.manual_intent = Some(ManualIntent {
            forward,
            turn,
            gimbal_yaw,
            pitch,
            jump,
            boost: boost && !safety_locked,
            updated_at: Instant::now(),
        });
        Ok(())
    }

    pub async fn stand_or_sit(&self, stand: bool) -> Result<()> {
        self.stand_or_sit_with_height(stand, None).await
    }

    pub async fn stand_or_sit_with_height(&self, stand: bool, height: Option<u8>) -> Result<()> {
        if stand && *self.mode.read().await != BodyMode::Ready {
            bail!("Cannot stand while robot is PAUSED or FAULT");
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

        if enabled {
            sess.request_keyframe(VideoTrackKind::Main).await;
            let req_stereo = stream_mask & 2 != 0;
            if req_stereo {
                sess.request_keyframe(VideoTrackKind::Stereo).await;
            }
            let sess_pli = sess.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(250)).await;
                sess_pli.request_keyframe(VideoTrackKind::Main).await;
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
            "hint": "Use `beni_tracking` with `selected_id` from `targets[].id` (coordinates auto-filled), then `beni_set_mode` (mission_id=1, sub_mode=1 Spotlight or sub_mode=2 Follow)."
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
                    description: "Drive Beni briefly in body frame (no global localization required); obstacle-capped at 50cm.".into(),
                    params: json!({ "forward": "-0.5..0.5", "turn": "-0.6..0.6", "gimbal_yaw": "-0.6..0.6", "duration_ms": "200..3000" }),
                    resources: vec!["base".into()],
                    default_wait_ms: 3000,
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
        let audio = self.audio.status().await;

        let odom = self.odometry.lock().await.estimate();
        let digest = json!({
            "battery_soc": pmu.and_then(|d| d.get("soc")).cloned().unwrap_or(json!(null)),
            "robot_state": rstat.and_then(|d| d.get("robot_state")).cloned().unwrap_or(json!(null)),
            "velocity_cms": rstat.and_then(|d| d.get("velocity")).cloned().unwrap_or(json!(0)),
            "obstacle_cm": rstat.and_then(|d| d.get("obstacle_dis")).cloned().unwrap_or(json!(null)),
            "pitch_01deg": rstat.and_then(|d| d.get("pitch_angle")).cloned().unwrap_or(json!(0)),
            "gimbal_01deg": rstat.and_then(|d| d.get("gimbal_angle")).cloned().unwrap_or(json!(0)),
            "mission_mode": sched.and_then(|d| d.get("current_mode")).cloned().unwrap_or(json!(null)),
            "ego_active": sched.and_then(|d| d.get("ego_active")).cloned().unwrap_or(json!(0)),
            "suppress_onboard_ego": self.config.read().await.suppress_onboard_ego,
            "is_locked": sched.and_then(|d| d.get("is_locked")).cloned().unwrap_or(json!(1)),
            "is_paused": sched.and_then(|d| d.get("is_paused")).cloned().unwrap_or(json!(0)),
            "mic_level": mic.and_then(|d| d.get("input_level")).cloned().unwrap_or(json!(0)),
            "speaking": audio.speaking,
            "audio_call_open": audio.call_open,
            "led_preset": self.led_preset.read().await.clone(),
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
            let obs = obstacle_cm.unwrap_or(0);
            if cfg.companion_mode && fwd > 0.0 && obs > 0 && obs < 50 {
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
                tokio::time::sleep(Duration::from_millis(300)).await;
                Ok(json!({ "islock": 0 }))
            }
            "sit_down" => {
                self.stand_or_sit(false).await?;
                tokio::time::sleep(Duration::from_millis(300)).await;
                Ok(json!({ "islock": 1 }))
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
                let forward = params.get("forward").and_then(Value::as_f64).unwrap_or(0.0) as f32;
                let turn = params.get("turn").and_then(Value::as_f64).unwrap_or(0.0) as f32;
                let gimbal_yaw = params.get("gimbal_yaw").and_then(Value::as_f64).unwrap_or(0.0) as f32;
                let pitch = params.get("pitch").and_then(Value::as_f64).unwrap_or(0.0) as f32;
                let dur_ms = params
                    .get("duration_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(800)
                    .clamp(200, 3000);
                {
                    let mut j = self.joystick.lock().await;
                    j.tx_armed = true;
                    j.motion_curve = Some(ActiveMotionCurve {
                        kind: "move_twist".into(),
                        started_at: Instant::now(),
                        duration: Duration::from_millis(dur_ms),
                        forward,
                        turn,
                        gimbal_yaw,
                        pitch,
                    });
                }
                let start = Instant::now();
                while start.elapsed() < Duration::from_millis(dur_ms) {
                    if cancelled.load(Ordering::Relaxed) {
                        self.joystick.lock().await.motion_curve = None;
                        bail!("move_twist cancelled");
                    }
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
                Ok(json!({ "forward": forward, "turn": turn, "gimbal_yaw": gimbal_yaw, "pitch": pitch, "duration_ms": dur_ms }))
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
            loop {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                match tokio::time::timeout(remaining, rx.recv()).await {
                    Ok(Ok(frame)) if frame.seq > prev_seq => {
                        return BodyImageFrameWire {
                            camera: camera.to_string(),
                            media_type: "image/jpeg".into(),
                            data_base64: base64::engine::general_purpose::STANDARD.encode(frame.bytes.as_slice()),
                            width: frame.width,
                            height: frame.height,
                            captured_at_ms: Some(frame.decoded_ms),
                        };
                    }
                    Ok(Ok(_)) | Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                    _ => break,
                }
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
        let _ = self.event_tx.send(ev.clone());
        let _ = self.ws_tx.send(json!({ "type": "body_event", "data": ev }));
        ev
    }

    async fn push_transcript(&self, role: &str, text: &str, status: &str) {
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
        let led = json!({
            "preset": self.led_preset.read().await.clone(),
            "pixels": self.led_pixels.read().await.to_vec(),
        });
        let hms = self.hms.read().await;
        let mut hms_faults: Vec<ActiveFault> = hms.faults.values().cloned().collect();
        hms_faults.sort_by(|a, b| b.severity.cmp(&a.severity));

        let (odometry, odom_config, active_odom_module, odom_modules) = {
            let o = self.odometry.lock().await;
            (o.estimate(), o.config(), o.active_info(), o.available_modules())
        };

        DashboardSnapshot {
            instance_id: self.instance_id.clone(),
            companion_mode: self.config.read().await.companion_mode,
            unlocked_t2: self.unlocked_t2.load(Ordering::Relaxed),
            unlocked_t3: self.unlocked_t3.load(Ordering::Relaxed),
            body_state: self.body_state().await,
            connection: self.timeline.read().await.clone(),
            audio: self.audio.status().await,
            tx_scheduler: tx_stats,
            joystick: joy,
            led,
            video: self.video_meta.read().await.clone(),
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

fn render_led_preset(preset: &str, phase: f32, rms: f32) -> [u32; 14] {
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
            let amp = (rms * 4.5).clamp(0.25, 1.0);
            for (i, p) in out.iter_mut().enumerate() {
                let v = (((phase * 3.0 + i as f32 * 0.5).sin() * 0.5 + 0.5) * 220.0 * amp) as u8;
                *p = pack_rgbw(v / 3, v, (v as f32 * 0.8) as u8, (amp * 40.0) as u8);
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
        _ => {}
    }
    out
}
