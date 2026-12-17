//! Optional streaming visual-motor sub-loop manager for `beni-daemon` (`BENI-46`).
//!
//! Default is OFF (`enabled: false`). When enabled, DSH (the main conversational brain) or the
//! Dashboard can launch continuous or single-shot vision-motor tasks that stream compact DSL
//! commands directly into `BeniCore`'s 50 Hz joystick mixer via short-lived velocity leases.

pub mod change_gate;
pub mod commands;
pub mod pipeline;
pub mod prompt;
pub mod providers;
pub mod speech;
pub mod telemetry;

use crate::core::{BeniCore, StreamLeaseSnapshot, StreamSignal};
use crate::dsh::DshManager;
use crate::omni_realtime::OmniRealtimeManager;
use anyhow::{bail, Result};
use change_gate::{ChangeGateSensitivity, ChangeGateSnapshot};
use pipeline::TaskControl;
use providers::{LiveVisionStreamBrain, StreamingModelOption, VisionStreamBrain};
use serde::{Deserialize, Serialize};
use serde_json::json;
use speech::{SpeechCoordinator, SpeechStatusSnapshot};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use telemetry::{
    AgentCommEntry, LatencyPoint, StreamingContextSnapshot, StreamingStatsSnapshot,
    StreamingTelemetry, StreamingTickRecord,
};
use tokio::sync::{mpsc, Mutex};
use tokio::task::JoinHandle;

/// Lock-free voice activity tracker shared between `voice_ws` / HTTP voice handlers and the
/// streaming change gate so voice is treated as a first-class wake signal.
#[derive(Default)]
pub(crate) struct VoiceActivityState {
    seq: AtomicU64,
    speaking: AtomicBool,
}

impl VoiceActivityState {
    pub fn note(&self, speaking: Option<bool>) {
        match speaking {
            Some(true) => {
                if !self.speaking.swap(true, Ordering::Relaxed) {
                    self.seq.fetch_add(1, Ordering::Relaxed);
                }
            }
            Some(false) => {
                self.speaking.store(false, Ordering::Relaxed);
            }
            None => {
                self.seq.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    pub fn snapshot(&self) -> (u64, bool) {
        (
            self.seq.load(Ordering::Relaxed),
            self.speaking.load(Ordering::Relaxed),
        )
    }
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum StreamingMode {
    Once,
    #[default]
    Continuous,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum StreamingPhase {
    #[default]
    Idle,
    Watching,
    Running,
    SoftPaused,
    Yielded,
    Asking,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StreamingConfig {
    pub enabled: bool,
    pub provider: String,
    pub model: String,
    /// `none` | `minimal` | `low` | `medium`
    pub reasoning_effort: String,
    /// Concurrent in-flight vision requests (`1..=3`)
    pub pipeline_depth: u8,
    /// Minimum dispatch cadence in milliseconds (`120..=3000`)
    pub target_tick_ms: u64,
    /// Velocity lease TTL renewed only by fresh valid model output lines (`300..=3000`)
    pub lease_ttl_ms: u64,
    /// Smooth ramp-down duration when a lease expires or soft-pauses (`40..=1000`)
    pub ramp_down_ms: u64,
    /// Max normalized stick scale for streaming motion (`0.2..=1.0`)
    pub speed_scale: f32,
    /// Send previous + latest frame together for motion cues
    pub dual_frame: bool,
    /// Maximum acceptable frame age in milliseconds (`500..=10000`)
    pub max_frame_age_ms: u64,
    /// Continuously monitor live visual context even when there is no active physical goal
    #[serde(default = "default_continuous_watch")]
    pub continuous_watch: bool,
    /// Ambient context-monitoring cadence while `watching` (`1000..=15000 ms`)
    #[serde(default = "default_watch_tick_ms")]
    pub watch_tick_ms: u64,
    /// Output control mode: `global` (default, odom closed-loop preferred) | `local` (velocity only)
    #[serde(default = "default_control_mode")]
    pub control_mode: String,
    /// Pause uploading frames when neither the perceptual scene nor voice/user state changed (`BENI-52`)
    #[serde(default = "default_change_gate_enabled")]
    pub change_gate_enabled: bool,
    /// Perceptual change gate sensitivity: `low` | `medium` | `high`
    #[serde(default = "default_change_gate_sensitivity")]
    pub change_gate_sensitivity: String,
    /// Periodic keepalive upload interval while unchanged (`0` disables; `0..=120000 ms`)
    #[serde(default = "default_change_gate_heartbeat_ms")]
    pub change_gate_heartbeat_ms: u64,
}

fn default_continuous_watch() -> bool {
    true
}

fn default_watch_tick_ms() -> u64 {
    2500
}

fn default_control_mode() -> String {
    "global".into()
}

fn default_change_gate_enabled() -> bool {
    true
}

fn default_change_gate_sensitivity() -> String {
    "medium".into()
}

fn default_change_gate_heartbeat_ms() -> u64 {
    20_000
}

impl Default for StreamingConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: "deepseek-official".into(),
            model: "deepseek-flash".into(),
            reasoning_effort: "none".into(),
            pipeline_depth: 2,
            target_tick_ms: 440,
            lease_ttl_ms: 1200,
            ramp_down_ms: 250,
            speed_scale: 0.65,
            dual_frame: false,
            max_frame_age_ms: 1500,
            continuous_watch: true,
            watch_tick_ms: 2500,
            control_mode: "global".into(),
            change_gate_enabled: true,
            change_gate_sensitivity: "medium".into(),
            change_gate_heartbeat_ms: 20_000,
        }
    }
}

impl StreamingConfig {
    pub fn sanitize(&mut self) {
        self.provider = self.provider.trim().to_string();
        if self.provider.is_empty() {
            self.provider = "deepseek-official".into();
        }
        self.model = self.model.trim().to_string();
        if self.model.is_empty() {
            self.model = "deepseek-flash".into();
        }
        let eff = self.reasoning_effort.trim().to_ascii_lowercase();
        self.reasoning_effort = match eff.as_str() {
            "none" | "minimal" | "low" | "medium" => eff,
            _ => "none".into(),
        };
        self.pipeline_depth = self.pipeline_depth.clamp(1, 3);
        self.target_tick_ms = self.target_tick_ms.clamp(120, 3000);
        self.lease_ttl_ms = self.lease_ttl_ms.clamp(300, 3000);
        self.ramp_down_ms = self.ramp_down_ms.clamp(40, 1000);
        self.speed_scale = if self.speed_scale.is_finite() {
            self.speed_scale.clamp(0.2, 1.0)
        } else {
            0.65
        };
        self.max_frame_age_ms = self.max_frame_age_ms.clamp(500, 10_000);
        self.watch_tick_ms = self.watch_tick_ms.clamp(1000, 15_000);
        self.control_mode = prompt::normalize_control_mode(&self.control_mode).to_string();
        self.change_gate_sensitivity =
            ChangeGateSensitivity::parse(&self.change_gate_sensitivity)
                .as_str()
                .to_string();
        if self.change_gate_heartbeat_ms > 0 {
            self.change_gate_heartbeat_ms = self.change_gate_heartbeat_ms.clamp(3_000, 120_000);
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct StreamingConfigPatch {
    pub enabled: Option<bool>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub pipeline_depth: Option<u8>,
    pub target_tick_ms: Option<u64>,
    pub lease_ttl_ms: Option<u64>,
    pub ramp_down_ms: Option<u64>,
    pub speed_scale: Option<f32>,
    pub dual_frame: Option<bool>,
    pub max_frame_age_ms: Option<u64>,
    pub continuous_watch: Option<bool>,
    pub watch_tick_ms: Option<u64>,
    pub control_mode: Option<String>,
    pub change_gate_enabled: Option<bool>,
    pub change_gate_sensitivity: Option<String>,
    pub change_gate_heartbeat_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StreamingStatusSnapshot {
    pub server_now_ms: u64,
    pub config: StreamingConfig,
    pub phase: StreamingPhase,
    pub task_id: Option<String>,
    pub task_epoch: u64,
    pub goal: Option<String>,
    pub mode: Option<StreamingMode>,
    pub inflight: usize,
    pub lease_active: bool,
    pub lease: Option<StreamLeaseSnapshot>,
    pub last_command: Option<String>,
    pub last_result: Option<String>,
    pub last_error: Option<String>,
    pub pending_question: Option<String>,
    pub yield_source: Option<String>,
    pub speech: SpeechStatusSnapshot,
    pub gate: ChangeGateSnapshot,
    pub stats: StreamingStatsSnapshot,
    pub messages: Vec<AgentCommEntry>,
    pub ticks: Vec<StreamingTickRecord>,
    pub latency_history: Vec<LatencyPoint>,
    pub context: StreamingContextSnapshot,
}

pub(crate) struct StreamingInner {
    pub config: StreamingConfig,
    pub phase: StreamingPhase,
    pub active_task_id: Option<String>,
    pub task_epoch: u64,
    pub goal: Option<String>,
    pub mode: Option<StreamingMode>,
    pub inflight: usize,
    pub lease_active: bool,
    pub lease: Option<StreamLeaseSnapshot>,
    pub last_command: Option<String>,
    pub last_result: Option<String>,
    pub last_error: Option<String>,
    pub pending_question: Option<String>,
    pub yield_source: Option<String>,
    pub ctrl_tx: Option<mpsc::UnboundedSender<TaskControl>>,
    pub task_handle: Option<JoinHandle<()>>,
    pub telemetry: StreamingTelemetry,
    /// Live speech state; every snapshot reads it fresh.
    pub speech: SpeechCoordinator,
    /// Latest visual+voice change gate status.
    pub gate: ChangeGateSnapshot,
}

impl StreamingInner {
    pub(crate) fn snapshot_locked(&self, ts_ms: u64) -> StreamingStatusSnapshot {
        StreamingStatusSnapshot {
            server_now_ms: ts_ms,
            config: self.config.clone(),
            phase: self.phase,
            task_id: self.active_task_id.clone(),
            task_epoch: self.task_epoch,
            goal: self.goal.clone(),
            mode: self.mode,
            inflight: self.inflight,
            lease_active: self.lease_active,
            lease: self.lease.clone(),
            last_command: self.last_command.clone(),
            last_result: self.last_result.clone(),
            last_error: self.last_error.clone(),
            pending_question: self.pending_question.clone(),
            yield_source: self.yield_source.clone(),
            speech: self.speech.snapshot(),
            gate: self.gate.clone(),
            stats: self.telemetry.snapshot(ts_ms),
            messages: self.telemetry.recent_messages(),
            ticks: self.telemetry.recent_ticks(),
            latency_history: self.telemetry.recent_latency(),
            context: self.telemetry.context_snapshot(),
        }
    }
}

pub struct StreamingManager {
    config_path: PathBuf,
    core: Arc<BeniCore>,
    omni: Arc<OmniRealtimeManager>,
    dsh: Arc<DshManager>,
    brain: Arc<dyn VisionStreamBrain>,
    inner: Arc<Mutex<StreamingInner>>,
    speech: SpeechCoordinator,
    speech_worker: JoinHandle<()>,
    voice_state: Arc<VoiceActivityState>,
    /// Refuse goals / motion while no robot session is up (off only for offline unit tests).
    require_connected: bool,
}

const ERR_START_OFFLINE: &str = "尚未连接机器人，请先连接真机再启动流式任务";

impl StreamingManager {
    pub fn load(
        config_path: impl AsRef<Path>,
        core: Arc<BeniCore>,
        omni: Arc<OmniRealtimeManager>,
        dsh: Arc<DshManager>,
    ) -> Arc<Self> {
        let brain = Arc::new(LiveVisionStreamBrain::new(omni.clone(), dsh.clone()));
        Self::build(config_path, core, omni, dsh, brain, true)
    }

    /// Scripted-brain constructor that does not need a robot session (offline tests).
    pub fn with_brain(
        config_path: impl AsRef<Path>,
        core: Arc<BeniCore>,
        omni: Arc<OmniRealtimeManager>,
        dsh: Arc<DshManager>,
        brain: Arc<dyn VisionStreamBrain>,
    ) -> Arc<Self> {
        Self::build(config_path, core, omni, dsh, brain, false)
    }

    #[cfg(test)]
    pub(crate) fn with_brain_require_connected(
        config_path: impl AsRef<Path>,
        core: Arc<BeniCore>,
        omni: Arc<OmniRealtimeManager>,
        dsh: Arc<DshManager>,
        brain: Arc<dyn VisionStreamBrain>,
    ) -> Arc<Self> {
        Self::build(config_path, core, omni, dsh, brain, true)
    }

    fn build(
        config_path: impl AsRef<Path>,
        core: Arc<BeniCore>,
        omni: Arc<OmniRealtimeManager>,
        dsh: Arc<DshManager>,
        brain: Arc<dyn VisionStreamBrain>,
        require_connected: bool,
    ) -> Arc<Self> {
        let path = config_path.as_ref().to_path_buf();
        let mut config = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<StreamingConfig>(&raw).ok())
            .unwrap_or_default();
        config.sanitize();

        let start_enabled = config.enabled;
        let start_watch = config.continuous_watch;
        if start_enabled {
            core.set_streaming_exclusive(true);
        }

        let speech = SpeechCoordinator::new({
            let audio = core.audio.clone();
            move || audio.is_speaking()
        });
        let speech_worker = speech.spawn_worker(core.clone());
        let voice_state = Arc::new(VoiceActivityState::default());
        let initial_gate = ChangeGateSnapshot {
            enabled: config.change_gate_enabled,
            sensitivity: config.change_gate_sensitivity.clone(),
            heartbeat_ms: config.change_gate_heartbeat_ms,
            ..Default::default()
        };

        let inner = Arc::new(Mutex::new(StreamingInner {
            config,
            phase: StreamingPhase::Idle,
            active_task_id: None,
            task_epoch: 0,
            goal: None,
            mode: None,
            inflight: 0,
            lease_active: false,
            lease: None,
            last_command: None,
            last_result: None,
            last_error: None,
            pending_question: None,
            yield_source: None,
            ctrl_tx: None,
            task_handle: None,
            telemetry: StreamingTelemetry::default(),
            speech: speech.clone(),
            gate: initial_gate,
        }));

        let mgr = Arc::new(Self {
            config_path: path,
            core: core.clone(),
            omni,
            dsh,
            brain,
            inner,
            speech,
            speech_worker,
            voice_state,
            require_connected,
        });

        if start_enabled {
            let mgr_boot = mgr.clone();
            tokio::spawn(async move {
                let (robot_name, sys_prompt) = mgr_boot.build_live_system_prompt().await;
                {
                    let mut g = mgr_boot.inner.lock().await;
                    g.telemetry.set_system_prompt(sys_prompt.clone());
                }
                if start_watch {
                    let _ = mgr_boot
                        .ensure_loop_running(None, StreamingMode::Continuous, None, "system", robot_name, sys_prompt)
                        .await;
                }
            });
        }

        // Bridge `BeniCore` stop & manual takeover signals directly into the active streaming task.
        let mgr_sig = mgr.clone();
        let mut sig_rx = core.subscribe_stream_signals();
        tokio::spawn(async move {
            loop {
                match sig_rx.recv().await {
                    Ok(StreamSignal::Stopped { by, reason }) => {
                        let _ = mgr_sig
                            .stop_task(&format!("{by}: {reason}"), false)
                            .await;
                    }
                    Ok(StreamSignal::UserYield { source }) => {
                        mgr_sig.on_user_yield(&source).await;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
        });

        mgr
    }

    fn persist_config(&self, cfg: &StreamingConfig) -> Result<()> {
        if let Some(parent) = self.config_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let body = serde_json::to_string_pretty(cfg)?;
        std::fs::write(&self.config_path, body)?;
        Ok(())
    }

    pub async fn status(&self) -> StreamingStatusSnapshot {
        let lease = self.core.stream_lease_snapshot().await;
        let mut g = self.inner.lock().await;
        g.lease_active = self.core.has_active_stream_motion();
        g.lease = lease;
        g.snapshot_locked(now_ms())
    }

    pub async fn get_frame(&self, tick_id: u64) -> Option<Arc<Vec<u8>>> {
        self.inner.lock().await.telemetry.get_frame(tick_id)
    }

    pub async fn clear_history(&self) -> StreamingStatusSnapshot {
        let snap = {
            let mut g = self.inner.lock().await;
            g.telemetry.clear_history();
            g.last_command = None;
            g.last_error = None;
            g.last_result = None;
            g.gate.skipped_unchanged = 0;
            g.gate.paused = false;
            g.gate.last_reason = None;
            g.snapshot_locked(now_ms())
        };
        self.core
            .broadcast_ws(json!({ "type": "streaming", "data": &snap }));
        snap
    }

    pub async fn config(&self) -> StreamingConfig {
        self.inner.lock().await.config.clone()
    }

    pub async fn is_enabled(&self) -> bool {
        self.inner.lock().await.config.enabled
    }

    pub async fn context_snapshot(&self) -> StreamingContextSnapshot {
        let mut snap = self.inner.lock().await.telemetry.context_snapshot();
        if snap.system_prompt.is_empty() {
            let (_, sys) = self.build_live_system_prompt().await;
            let mut g = self.inner.lock().await;
            g.telemetry.set_system_prompt(sys);
            snap = g.telemetry.context_snapshot();
        }
        snap
    }

    async fn build_live_system_prompt(&self) -> (String, String) {
        let control_mode = self.inner.lock().await.config.control_mode.clone();
        let soul = self.core.read_soul_settings().await;
        let name = if soul.robot_name.trim().is_empty() {
            "Beni".to_string()
        } else {
            soul.robot_name.trim().to_string()
        };
        let prompt = prompt::load_system_prompt_for_mode(&name, Some(&soul.content), &control_mode);
        (name, prompt)
    }

    pub async fn is_active(&self) -> bool {
        let g = self.inner.lock().await;
        g.active_task_id.is_some()
            && matches!(
                g.phase,
                StreamingPhase::Running | StreamingPhase::Watching | StreamingPhase::SoftPaused | StreamingPhase::Asking | StreamingPhase::Yielded
            )
    }

    pub async fn is_running_or_paused(&self) -> bool {
        let g = self.inner.lock().await;
        matches!(
            g.phase,
            StreamingPhase::Running | StreamingPhase::Watching | StreamingPhase::SoftPaused | StreamingPhase::Asking
        )
    }

    pub async fn update_config(&self, patch: StreamingConfigPatch) -> Result<StreamingStatusSnapshot> {
        let mut enable_now = false;
        let mut disable_now = false;
        let mut watch_enabled_now = false;
        let mut watch_disabled_now = false;
        let control_mode_changed;
        let cfg_clone = {
            let mut g = self.inner.lock().await;
            let prev_control_mode = g.config.control_mode.clone();
            if let Some(v) = patch.enabled {
                if v && !g.config.enabled {
                    enable_now = true;
                } else if !v && g.config.enabled {
                    disable_now = true;
                }
                g.config.enabled = v;
            }
            if let Some(v) = patch.provider {
                g.config.provider = v;
            }
            if let Some(v) = patch.model {
                g.config.model = v;
            }
            if let Some(v) = patch.reasoning_effort {
                g.config.reasoning_effort = v;
            }
            if let Some(v) = patch.pipeline_depth {
                g.config.pipeline_depth = v;
            }
            if let Some(v) = patch.target_tick_ms {
                g.config.target_tick_ms = v;
            }
            if let Some(v) = patch.lease_ttl_ms {
                g.config.lease_ttl_ms = v;
            }
            if let Some(v) = patch.ramp_down_ms {
                g.config.ramp_down_ms = v;
            }
            if let Some(v) = patch.speed_scale {
                g.config.speed_scale = v;
            }
            if let Some(v) = patch.dual_frame {
                g.config.dual_frame = v;
            }
            if let Some(v) = patch.max_frame_age_ms {
                g.config.max_frame_age_ms = v;
            }
            if let Some(v) = patch.continuous_watch {
                if v && !g.config.continuous_watch {
                    watch_enabled_now = true;
                } else if !v && g.config.continuous_watch {
                    watch_disabled_now = true;
                }
                g.config.continuous_watch = v;
            }
            if let Some(v) = patch.watch_tick_ms {
                g.config.watch_tick_ms = v;
            }
            if let Some(v) = patch.control_mode {
                g.config.control_mode = v;
            }
            if let Some(v) = patch.change_gate_enabled {
                g.config.change_gate_enabled = v;
            }
            if let Some(v) = patch.change_gate_sensitivity {
                g.config.change_gate_sensitivity = v;
            }
            if let Some(v) = patch.change_gate_heartbeat_ms {
                g.config.change_gate_heartbeat_ms = v;
            }
            g.config.sanitize();
            control_mode_changed = g.config.control_mode != prev_control_mode;
            g.gate.enabled = g.config.change_gate_enabled;
            g.gate.sensitivity = g.config.change_gate_sensitivity.clone();
            g.gate.heartbeat_ms = g.config.change_gate_heartbeat_ms;
            if !g.config.change_gate_enabled {
                g.gate.paused = false;
            }
            g.config.clone()
        };
        let _ = self.persist_config(&cfg_clone);

        if enable_now {
            self.core.set_streaming_exclusive(true);
            self.spawn_drive_mode(0);
            self.core.stop_agent_activity_for_streaming().await;
            let dsh_c = self.dsh.clone();
            let _ = tokio::time::timeout(
                std::time::Duration::from_millis(350),
                dsh_c.proxy_console(axum::http::Method::POST, "cancel", None, b"{}".to_vec()),
            )
            .await;
            let (robot_name, sys_prompt) = self.build_live_system_prompt().await;
            {
                let mut g = self.inner.lock().await;
                g.telemetry.set_system_prompt(sys_prompt.clone());
            }
            if cfg_clone.continuous_watch {
                let _ = self
                    .ensure_loop_running(None, StreamingMode::Continuous, None, "system", robot_name, sys_prompt)
                    .await;
            }
        } else if disable_now {
            self.core.set_streaming_exclusive(false);
            let _ = self.stop_loop("流式模式开关已关闭", false).await;
            self.spawn_drive_mode(1);
        } else if cfg_clone.enabled {
            if watch_enabled_now && self.inner.lock().await.ctrl_tx.is_none() {
                let (robot_name, sys_prompt) = self.build_live_system_prompt().await;
                let _ = self
                    .ensure_loop_running(None, StreamingMode::Continuous, None, "system", robot_name, sys_prompt)
                    .await;
            } else if watch_disabled_now && self.inner.lock().await.phase == StreamingPhase::Watching {
                let _ = self.stop_loop("已暂停持续上下文监控", false).await;
            } else if control_mode_changed {
                if cfg_clone.control_mode == "local"
                    && self
                        .core
                        .stream_lease_snapshot()
                        .await
                        .is_some_and(|l| l.target.is_some())
                {
                    self.core.clear_stream_lease(false).await;
                }
                let (_, sys_prompt) = self.build_live_system_prompt().await;
                let tx = {
                    let mut g = self.inner.lock().await;
                    g.telemetry.set_system_prompt(sys_prompt.clone());
                    g.ctrl_tx.clone()
                };
                if let Some(tx) = tx {
                    let _ = tx.send(TaskControl::SetSystemPrompt(sys_prompt));
                }
            }
        } else if control_mode_changed {
            let (_, sys_prompt) = self.build_live_system_prompt().await;
            self.inner.lock().await.telemetry.set_system_prompt(sys_prompt);
        }

        let snap = self.status().await;
        self.core
            .broadcast_ws(json!({ "type": "streaming", "data": &snap }));
        Ok(snap)
    }

    /// Best-effort switch of Camera/Manual `drive_mode` (`0` = chassis steers, gimbal follows;
    /// `1` = independent gimbal, body follows) when connected to a real robot (`BENI-54`).
    fn spawn_drive_mode(&self, drive_mode: u8) {
        if !self.require_connected {
            return;
        }
        let core = self.core.clone();
        tokio::spawn(async move {
            if !core.is_connected().await {
                return;
            }
            let _ = tokio::time::timeout(
                std::time::Duration::from_millis(1000),
                core.set_mission_mode(1, 0, Some(drive_mode), Some(2)),
            )
            .await;
        });
    }

    pub async fn list_models(&self) -> Vec<StreamingModelOption> {
        providers::list_streaming_models(&self.omni, &self.dsh).await
    }

    async fn ensure_loop_running(
        &self,
        initial_goal: Option<String>,
        mode: StreamingMode,
        context: Option<String>,
        source: &str,
        robot_name: String,
        system_prompt: String,
    ) -> Result<bool> {
        let existing_tx = self.inner.lock().await.ctrl_tx.clone();
        if let Some(tx) = existing_tx {
            if let Some(goal) = initial_goal {
                let _ = tx.send(TaskControl::SetGoal {
                    goal: Some(goal),
                    mode,
                    context,
                    source: source.to_string(),
                });
            }
            return Ok(false);
        }

        self.spawn_drive_mode(0);
        let task_id = format!("st-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let (ctrl_tx, ctrl_rx) = mpsc::unbounded_channel::<TaskControl>();
        let core_c = self.core.clone();
        let brain_c = self.brain.clone();
        let inner_c = self.inner.clone();
        let tid_c = task_id.clone();
        let goal_c = initial_goal.clone();
        let ctx_c = context.clone();
        let sys_c = system_prompt.clone();
        let name_c = robot_name.clone();
        let speech_c = self.speech.clone();
        let voice_c = self.voice_state.clone();
        let require_connected = self.require_connected;
        let initial_phase = if initial_goal.is_some() {
            StreamingPhase::Running
        } else {
            StreamingPhase::Watching
        };

        {
            let mut g = self.inner.lock().await;
            g.phase = initial_phase;
            g.active_task_id = Some(task_id);
            g.task_epoch = g.task_epoch.saturating_add(1).max(1);
            g.goal = initial_goal.clone();
            g.mode = Some(mode);
            g.inflight = 0;
            g.last_error = None;
            g.pending_question = None;
            g.yield_source = None;
            g.ctrl_tx = Some(ctrl_tx);
            g.telemetry.set_system_prompt(system_prompt);
            if let Some(ref goal) = initial_goal {
                g.last_result = None;
                g.telemetry.reset_task_counters();
                g.telemetry.push_memory(now_ms(), "goal", goal);
                g.telemetry.push_message(now_ms(), source, "stream", "start", goal);
            }
            let handle = tokio::spawn(async move {
                pipeline::run_streaming_task(
                    core_c,
                    brain_c,
                    inner_c,
                    speech_c,
                    voice_c,
                    require_connected,
                    tid_c,
                    goal_c,
                    mode,
                    ctx_c,
                    name_c,
                    sys_c,
                    ctrl_rx,
                )
                .await;
            });
            g.task_handle = Some(handle);
        }
        Ok(true)
    }

    pub async fn start_task(
        &self,
        goal: String,
        mode: StreamingMode,
        context: Option<String>,
        source: &str,
    ) -> Result<StreamingStatusSnapshot> {
        let clean_goal = goal.trim().to_string();
        if clean_goal.is_empty() {
            bail!("流式任务目标不能为空");
        }
        if !self.inner.lock().await.config.enabled {
            bail!("流式处理模式尚未开启，请先打开顶栏或设置中的「流式」开关");
        }
        if !self.robot_link_ok().await {
            bail!(ERR_START_OFFLINE);
        }

        let (robot_name, sys_prompt) = self.build_live_system_prompt().await;
        let _ = self
            .ensure_loop_running(Some(clean_goal), mode, context, source, robot_name, sys_prompt)
            .await?;
        tokio::task::yield_now().await;
        let snap = self.status().await;
        self.core
            .broadcast_ws(json!({ "type": "streaming", "data": &snap }));
        Ok(snap)
    }

    /// True when motion may be commanded: a robot session is up, or this manager does not need one.
    async fn robot_link_ok(&self) -> bool {
        !self.require_connected || self.core.is_connected().await
    }

    pub async fn handle_user_message(
        &self,
        message: String,
        speaker: Option<String>,
        source: &str,
        replace_goal: bool,
    ) -> Result<StreamingStatusSnapshot> {
        let clean = message.trim().to_string();
        if clean.is_empty() {
            bail!("消息内容不能为空");
        }
        // Offline the message is still answered as chat, but it can never become a motion goal.
        let replace_goal = replace_goal && self.robot_link_ok().await;
        let cfg = self.inner.lock().await.config.clone();
        if !cfg.enabled {
            bail!("流式处理模式尚未开启，请先打开顶栏或设置中的「流式」开关");
        }

        let now_t = now_ms();
        let speaker_label = speaker
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "主人".to_string());
        let transcript_role = if source == "voice" { "child-mic" } else { "user" };
        self.core
            .push_transcript(transcript_role, &clean, "streaming")
            .await;

        {
            let mut g = self.inner.lock().await;
            g.telemetry.push_dialog(
                now_t,
                "user",
                Some(speaker_label),
                &clean,
                source,
                true,
            );
            g.telemetry.push_message(
                now_t,
                source,
                "stream",
                if replace_goal { "replace_goal" } else { "chat" },
                &clean,
            );
        }

        let existing_tx = self.inner.lock().await.ctrl_tx.clone();
        if let Some(tx) = existing_tx {
            let _ = tx.send(TaskControl::UserMessage {
                message: clean,
                replace_goal,
            });
        } else {
            let (robot_name, sys_prompt) = self.build_live_system_prompt().await;
            let init_goal = if replace_goal { Some(clean) } else { None };
            let mode = if cfg.continuous_watch || replace_goal {
                StreamingMode::Continuous
            } else {
                StreamingMode::Once
            };
            let _ = self
                .ensure_loop_running(init_goal, mode, None, source, robot_name, sys_prompt)
                .await?;
        }
        tokio::task::yield_now().await;
        let snap = self.status().await;
        self.core
            .broadcast_ws(json!({ "type": "streaming", "data": &snap }));
        Ok(snap)
    }

    pub async fn tell_task(
        &self,
        message: String,
        replace_goal: bool,
    ) -> Result<StreamingStatusSnapshot> {
        self.handle_user_message(message, None, "ui", replace_goal)
            .await
    }

    pub async fn stop_task(&self, reason: &str, emit_event: bool) -> StreamingStatusSnapshot {
        let (enabled, continuous_watch, tx) = {
            let g = self.inner.lock().await;
            (g.config.enabled, g.config.continuous_watch, g.ctrl_tx.clone())
        };
        self.speech.cancel_all();
        let _ = self.core.audio.cancel(None).await;
        if enabled && continuous_watch {
            if let Some(tx) = tx {
                let _ = tx.send(TaskControl::ClearGoal {
                    reason: reason.to_string(),
                });
                self.core.clear_stream_lease(false).await;
                self.core.set_stream_task_goal(None).await;
                tokio::task::yield_now().await;
                let snap = self.status().await;
                self.core
                    .broadcast_ws(json!({ "type": "streaming", "data": &snap }));
                return snap;
            }
        }
        self.stop_loop(reason, emit_event).await
    }

    pub async fn stop_loop(&self, reason: &str, emit_event: bool) -> StreamingStatusSnapshot {
        let (tx, handle) = {
            let mut g = self.inner.lock().await;
            let tx = g.ctrl_tx.take();
            let handle = g.task_handle.take();
            if tx.is_none() {
                g.phase = StreamingPhase::Idle;
                g.active_task_id = None;
                g.goal = None;
                g.inflight = 0;
                g.pending_question = None;
                g.yield_source = None;
            }
            (tx, handle)
        };
        if let Some(tx) = tx {
            let _ = tx.send(TaskControl::Stop {
                reason: reason.to_string(),
                emit_event,
            });
        }
        if let Some(h) = handle {
            let _ = tokio::time::timeout(std::time::Duration::from_millis(250), h).await;
        }
        // Nothing may keep talking once the loop is gone (no zombie playback after stop/disable).
        self.speech.cancel_all();
        let _ = self.core.audio.cancel(None).await;
        self.core.clear_stream_lease(false).await;
        self.core.set_stream_task_goal(None).await;
        let snap = {
            let mut g = self.inner.lock().await;
            g.phase = StreamingPhase::Idle;
            g.active_task_id = None;
            g.goal = None;
            g.ctrl_tx = None;
            g.inflight = 0;
            g.lease_active = self.core.has_active_stream_motion();
            g.lease = None;
            g.pending_question = None;
            g.yield_source = None;
            g.gate.paused = false;
            g.gate.last_reason = None;
            g.snapshot_locked(now_ms())
        };
        self.core
            .broadcast_ws(json!({ "type": "streaming", "data": &snap }));
        snap
    }

    /// Immediately clear any active or queued streaming speech (`BENI-51`).
    /// Call alongside `core.audio.cancel(None)` on voice stop/interrupt commands.
    pub fn cancel_speech(&self) {
        self.speech.cancel_all();
    }

    /// Record microphone voice activity so the visual+voice change gate treats speech as first-class.
    pub fn note_voice_activity(&self, speaking: Option<bool>) {
        self.voice_state.note(speaking);
    }

    pub async fn on_speech_state(&self, speaking: bool) {
        self.voice_state.note(Some(speaking));
        let tx = {
            let g = self.inner.lock().await;
            if g.active_task_id.is_none() {
                None
            } else if speaking && g.phase == StreamingPhase::Running {
                g.ctrl_tx.clone()
            } else if !speaking && g.phase == StreamingPhase::SoftPaused {
                g.ctrl_tx.clone()
            } else {
                None
            }
        };
        if let Some(tx) = tx {
            let _ = tx.send(if speaking {
                TaskControl::SoftPause
            } else {
                TaskControl::SoftResume
            });
        }
    }

    pub async fn on_user_yield(&self, source: &str) {
        let tx = self.inner.lock().await.ctrl_tx.clone();
        if let Some(tx) = tx {
            let _ = tx.send(TaskControl::Yield {
                source: source.to_string(),
            });
        }
    }

    pub async fn resume_task(&self) -> Result<StreamingStatusSnapshot> {
        let tx = self.inner.lock().await.ctrl_tx.clone();
        let Some(tx) = tx else {
            bail!("当前没有可继续的流式任务");
        };
        let _ = tx.send(TaskControl::SoftResume);
        tokio::task::yield_now().await;
        Ok(self.status().await)
    }

    pub async fn shutdown(&self) {
        self.core.set_streaming_exclusive(false);
        let _ = self.stop_loop("daemon shutdown", false).await;
        self.speech_worker.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{DaemonConfig, StreamingGateState};
    use crate::dsh::DshInitialConfig;
    use beni_protocol::{BodyMode, ClientRole};
    use beni_transport::VideoTrackKind;
    use providers::{BoxStreamFuture, StreamDelta, VisionStreamRequest};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct ScriptedBrain {
        calls: AtomicUsize,
        scripts: Mutex<Vec<Vec<(u64, String)>>>,
    }

    impl ScriptedBrain {
        fn new(scripts: Vec<Vec<(u64, String)>>) -> Self {
            Self {
                calls: AtomicUsize::new(0),
                scripts: Mutex::new(scripts),
            }
        }
    }

    impl VisionStreamBrain for ScriptedBrain {
        fn stream(&self, _req: VisionStreamRequest) -> BoxStreamFuture<'_> {
            Box::pin(async move {
                let idx = self.calls.fetch_add(1, Ordering::SeqCst);
                let plan = {
                    let guard = self.scripts.lock().await;
                    guard.get(idx).cloned().unwrap_or_default()
                };
                let (tx, rx) = mpsc::unbounded_channel();
                tokio::spawn(async move {
                    let _ = tx.send(Ok(StreamDelta::Connected));
                    for (delay_ms, chunk) in plan {
                        if delay_ms > 0 {
                            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                        }
                        if tx.send(Ok(StreamDelta::Text(chunk))).is_err() {
                            return;
                        }
                    }
                });
                Ok(rx)
            })
        }
    }

    fn make_fake_jpeg() -> Vec<u8> {
        vec![0xFF, 0xD8, 0xFF, 0xD9]
    }

    fn make_test_mgr(
        scripts: Vec<Vec<(u64, String)>>,
    ) -> (Arc<BeniCore>, Arc<StreamingManager>, PathBuf) {
        make_test_mgr_with(scripts, false)
    }

    fn make_test_mgr_with(
        scripts: Vec<Vec<(u64, String)>>,
        require_connected: bool,
    ) -> (Arc<BeniCore>, Arc<StreamingManager>, PathBuf) {
        let dir = std::env::temp_dir().join(format!("omb-stream-test-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = DaemonConfig::default();
        cfg.companion_mode = true;
        let core = BeniCore::new(cfg);
        let omni = OmniRealtimeManager::load(dir.join("omni.json"));
        let dsh = DshManager::new(DshInitialConfig {
            dsh_bin: None,
            profile: "test".into(),
            port: 0,
            external_url: None,
            uds_path: dir.join("body.sock"),
            daemon_http_url: "http://127.0.0.1:0".into(),
            repo_root: dir.clone(),
            omni_bridge_token: "test-token".into(),
        });
        let brain = Arc::new(ScriptedBrain::new(scripts));
        let path = dir.join("streaming.json");
        let mgr = if require_connected {
            StreamingManager::with_brain_require_connected(path, core.clone(), omni, dsh, brain)
        } else {
            StreamingManager::with_brain(path, core.clone(), omni, dsh, brain)
        };
        (core, mgr, dir)
    }

    async fn enable_watching(mgr: &StreamingManager) {
        mgr.update_config(StreamingConfigPatch {
            enabled: Some(true),
            continuous_watch: Some(true),
            watch_tick_ms: Some(5000),
            pipeline_depth: Some(1),
            target_tick_ms: Some(120),
            ..Default::default()
        })
        .await
        .unwrap();
    }

    /// Poll `status()` until `done` holds (or ~2 s pass) and return the last snapshot.
    async fn wait_status(
        mgr: &StreamingManager,
        done: impl Fn(&StreamingStatusSnapshot) -> bool,
    ) -> StreamingStatusSnapshot {
        for _ in 0..80 {
            let st = mgr.status().await;
            if done(&st) {
                return st;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        mgr.status().await
    }

    fn assistant_said(st: &StreamingStatusSnapshot, needle: &str) -> bool {
        st.context
            .dialog
            .iter()
            .any(|d| d.role == "assistant" && d.text.contains(needle))
    }

    #[tokio::test]
    async fn disabled_by_default_and_refuses_start() {
        let (_core, mgr, _dir) = make_test_mgr(vec![]);
        let st = mgr.status().await;
        assert!(!st.config.enabled);
        assert_eq!(st.config.provider, "deepseek-official");
        assert!(mgr.start_task("find ball".into(), StreamingMode::Continuous, None, "test").await.is_err());
    }

    #[tokio::test]
    async fn newer_wins_and_stale_req_dropped() {
        // Req 1 is slow (300ms) and tries to drive backward; Req 2 finishes fast and sends `ok`.
        let (core, mgr, _dir) = make_test_mgr(vec![
            vec![(350, "d -0.9 0\n".into())],
            vec![(20, "d 0.5 0.1\nok reached\n".into())],
        ]);
        mgr.update_config(StreamingConfigPatch {
            enabled: Some(true),
            pipeline_depth: Some(2),
            target_tick_ms: Some(120),
            continuous_watch: Some(false),
            ..Default::default()
        })
        .await
        .unwrap();
        core.video_decoder.inject_decoded_jpeg(VideoTrackKind::Main, make_fake_jpeg(), Some(320), Some(240)).await;
        mgr.start_task("go forward".into(), StreamingMode::Continuous, None, "dsh").await.unwrap();

        tokio::time::sleep(std::time::Duration::from_millis(140)).await;
        core.video_decoder.inject_decoded_jpeg(VideoTrackKind::Main, make_fake_jpeg(), Some(320), Some(240)).await;

        let mut ev_rx = core.subscribe_events();
        let mut saw_done = false;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(ev)) = tokio::time::timeout(std::time::Duration::from_millis(100), ev_rx.recv()).await {
                if ev.event_type == "stream.done" {
                    saw_done = true;
                    break;
                }
            }
            if mgr.status().await.phase == StreamingPhase::Idle {
                break;
            }
        }
        assert!(saw_done || mgr.status().await.last_result.as_deref() == Some("reached"));
        let st = mgr.status().await;
        assert_eq!(st.phase, StreamingPhase::Idle);
        assert_eq!(st.last_result.as_deref(), Some("reached"));
        assert_ne!(st.last_command.as_deref(), Some("d -0.90 0.00"));
    }

    #[tokio::test]
    async fn ask_pauses_and_tell_resumes_then_completes() {
        let (core, mgr, _dir) = make_test_mgr(vec![
            vec![(10, "ask left or right?\n".into())],
            vec![(10, "ok went left\n".into())],
        ]);
        mgr.update_config(StreamingConfigPatch {
            enabled: Some(true),
            pipeline_depth: Some(1),
            target_tick_ms: Some(120),
            continuous_watch: Some(false),
            ..Default::default()
        })
        .await
        .unwrap();
        core.video_decoder.inject_decoded_jpeg(VideoTrackKind::Main, make_fake_jpeg(), Some(320), Some(240)).await;
        mgr.start_task("pick cup".into(), StreamingMode::Continuous, None, "dsh").await.unwrap();

        for _ in 0..30 {
            if mgr.status().await.phase == StreamingPhase::Asking {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert_eq!(mgr.status().await.phase, StreamingPhase::Asking);
        assert_eq!(mgr.status().await.pending_question.as_deref(), Some("left or right?"));

        mgr.tell_task("go left".into(), false).await.unwrap();
        core.video_decoder.inject_decoded_jpeg(VideoTrackKind::Main, make_fake_jpeg(), Some(320), Some(240)).await;
        for _ in 0..40 {
            if mgr.status().await.phase == StreamingPhase::Idle {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert_eq!(mgr.status().await.phase, StreamingPhase::Idle);
        assert_eq!(mgr.status().await.last_result.as_deref(), Some("went left"));
    }

    #[tokio::test]
    async fn stop_in_place_keeps_ready_and_stops_streaming() {
        let (core, mgr, _dir) = make_test_mgr(vec![
            vec![(10, "d 0.6 0\n".into()), (1000, "k\n".into())],
        ]);
        mgr.update_config(StreamingConfigPatch {
            enabled: Some(true),
            pipeline_depth: Some(1),
            target_tick_ms: Some(120),
            continuous_watch: Some(false),
            ..Default::default()
        })
        .await
        .unwrap();
        core.video_decoder.inject_decoded_jpeg(VideoTrackKind::Main, make_fake_jpeg(), Some(320), Some(240)).await;
        mgr.start_task("patrol".into(), StreamingMode::Continuous, None, "dsh").await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        assert!(core.has_active_stream_motion());

        let res = core.handle_voice_utterance("停下", "child", ClientRole::ChildSurface).await.unwrap();
        assert_eq!(res["action"], "fast_stop");
        assert_eq!(res["paused"], false);
        assert_eq!(core.body_mode().await, BodyMode::Ready);
        assert!(!core.has_active_stream_motion());

        for _ in 0..30 {
            if mgr.status().await.phase == StreamingPhase::Idle {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert_eq!(mgr.status().await.phase, StreamingPhase::Idle);
    }

    #[tokio::test]
    async fn manual_takeover_yields_streaming_and_soft_pause_resumes() {
        let (core, mgr, _dir) = make_test_mgr(vec![
            vec![(10, "d 0.5 0\n".into()), (500, "k\n".into())],
            vec![(10, "k\n".into())],
        ]);
        mgr.update_config(StreamingConfigPatch {
            enabled: Some(true),
            pipeline_depth: Some(1),
            target_tick_ms: Some(120),
            continuous_watch: Some(false),
            ..Default::default()
        })
        .await
        .unwrap();
        core.video_decoder.inject_decoded_jpeg(VideoTrackKind::Main, make_fake_jpeg(), Some(320), Some(240)).await;
        mgr.start_task("roam".into(), StreamingMode::Continuous, None, "dsh").await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        mgr.on_speech_state(true).await;
        for _ in 0..20 {
            if mgr.status().await.phase == StreamingPhase::SoftPaused {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(mgr.status().await.phase, StreamingPhase::SoftPaused);

        mgr.on_speech_state(false).await;
        for _ in 0..20 {
            if mgr.status().await.phase == StreamingPhase::Running {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(mgr.status().await.phase, StreamingPhase::Running);

        // Manual joystick takeover clears lease and yields
        core.set_manual_intent_fps(ClientRole::Debug, 0.4, 0.0, 0.0, 0.0, false, false, None)
            .await
            .unwrap();
        assert!(!core.has_active_stream_motion());
        for _ in 0..20 {
            if mgr.status().await.phase == StreamingPhase::Yielded {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(mgr.status().await.phase, StreamingPhase::Yielded);

        // Stale lease while yielded is rejected
        let applied = core
            .apply_stream_lease(crate::core::StreamMotionLease {
                task_id: "old".into(),
                body_epoch: core.body_epoch(),
                task_epoch: 1,
                forward: 0.9,
                turn: 0.0,
                gimbal_yaw: 0.0,
                pitch: 0.0,
                speed_scale: 0.65,
                expires_at: std::time::Instant::now() + std::time::Duration::from_secs(1),
                ramp_down_ms: 200,
                target: None,
            })
            .await;
        assert!(!applied);
        core.set_stream_gate(StreamingGateState::Open, true).await;
        mgr.shutdown().await;
    }

    #[test]
    fn audio_ducking_scales_without_mutating_volume_pct() {
        let audio = crate::audio::AudioEngine::new(Default::default());
        audio.set_volume_pct(80);
        assert!((audio.duck_gain() - 1.0).abs() < 1e-4);
        audio.set_ducked(true);
        for _ in 0..4 {
            audio.step_duck_gain();
        }
        assert!((audio.duck_gain() - 0.25).abs() < 1e-4);
        assert_eq!(audio.volume_pct(), 80);
        audio.set_ducked(false);
        for _ in 0..4 {
            audio.step_duck_gain();
        }
        assert!((audio.duck_gain() - 1.0).abs() < 1e-4);
        assert_eq!(audio.volume_pct(), 80);
    }

    #[tokio::test]
    async fn exclusive_mode_blocks_agent_and_routes_direct_chat_with_context() {
        let (core, mgr, _dir) = make_test_mgr(vec![
            vec![(10, "s 你好呀，我这就去找杯子！\ngoal 找红杯子\n".into())],
        ]);
        mgr.update_config(StreamingConfigPatch {
            enabled: Some(true),
            continuous_watch: Some(true),
            watch_tick_ms: Some(5000),
            target_tick_ms: Some(120),
            ..Default::default()
        })
        .await
        .unwrap();

        assert!(core.is_streaming_exclusive());
        assert_eq!(mgr.status().await.phase, StreamingPhase::Watching);
        assert!(core
            .start_goal("dsh", ClientRole::Debug, "move_twist", json!({ "forward": 0.2 }))
            .await
            .is_err());

        // Direct chat works even before any camera frame is decoded.
        mgr.handle_user_message("你好呀，帮我找红杯子".into(), Some("徐浩".into()), "voice", false)
            .await
            .unwrap();

        for _ in 0..40 {
            let st = mgr.status().await;
            if st.phase == StreamingPhase::Running
                && st.context.dialog.iter().any(|d| d.role == "assistant")
                && st.context.pending_user.is_empty()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let st = mgr.status().await;
        assert_eq!(st.phase, StreamingPhase::Running);
        assert_eq!(st.goal.as_deref(), Some("找红杯子"));
        assert!(st.context.pending_user.is_empty());
        assert!(st.context.dialog.iter().any(|d| d.role == "user" && d.text.contains("红杯子")));
        assert!(st.context.dialog.iter().any(|d| d.role == "assistant" && d.text.contains("你好呀")));
        assert!(!st.context.system_prompt.is_empty());
        assert!(st.context.next_user_prompt.contains("找红杯子"));
        assert_eq!(st.ticks.last().map(|t| t.image_count), Some(0));
        assert!(st.ticks.last().is_some_and(|t| t.user_prompt.contains("PENDING_USER")));

        mgr.update_config(StreamingConfigPatch {
            enabled: Some(false),
            ..Default::default()
        })
        .await
        .unwrap();
        assert!(!core.is_streaming_exclusive());
        assert_eq!(mgr.status().await.phase, StreamingPhase::Idle);
    }

    #[tokio::test]
    async fn continuous_watch_stays_watching_dedupes_notes_and_protects_drive_from_gesture() {
        let (core, mgr, _dir) = make_test_mgr(vec![
            vec![(10, "d 0.45 0.0\ng happy_wiggle\nnote 左侧桌边有人坐着，正在打招呼\n".into())],
            vec![(10, "note 左侧桌边有人坐着，继续靠近\nok 找到人啦\n".into())],
        ]);
        mgr.update_config(StreamingConfigPatch {
            enabled: Some(true),
            continuous_watch: Some(true),
            watch_tick_ms: Some(5000),
            pipeline_depth: Some(1),
            target_tick_ms: Some(120),
            ..Default::default()
        })
        .await
        .unwrap();
        core.video_decoder
            .inject_decoded_jpeg(VideoTrackKind::Main, make_fake_jpeg(), Some(320), Some(240))
            .await;
        mgr.start_task("找人聊天".into(), StreamingMode::Continuous, None, "ui")
            .await
            .unwrap();

        tokio::time::sleep(std::time::Duration::from_millis(90)).await;
        // Same-tick `g happy_wiggle` must NOT wipe out the active `d` stream lease.
        assert!(core.has_active_stream_motion());

        core.video_decoder
            .inject_decoded_jpeg(VideoTrackKind::Main, make_fake_jpeg(), Some(320), Some(240))
            .await;
        for _ in 0..40 {
            if mgr.status().await.phase == StreamingPhase::Watching
                && mgr.status().await.last_result.as_deref() == Some("找到人啦")
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let st = mgr.status().await;
        assert_eq!(st.phase, StreamingPhase::Watching);
        assert!(st.goal.is_none());
        let obs_count = st.context.memory.iter().filter(|m| m.kind == "obs").count();
        assert_eq!(obs_count, 1, "similar obs notes within 8s should be deduplicated");
        mgr.shutdown().await;
    }

    #[tokio::test]
    async fn one_tick_with_speech_goal_and_stand_is_counted_once() {
        // Live trace: `goal` flushed this request's own state, then `up` (a later chunk of the
        // SAME request) recreated it and recorded a second sample 102 ms later => "9.8 Hz".
        let (_core, mgr, _dir) = make_test_mgr(vec![vec![
            (10, "s 好呀，我这就起来转一圈\ngoal 在屋里转一圈\n".into()),
            (100, "up\n".into()),
        ]]);
        enable_watching(&mgr).await;
        mgr.handle_user_message("起来转一圈吧".into(), None, "ui", false)
            .await
            .unwrap();

        let st = wait_status(&mgr, |st| {
            st.ticks.last().is_some_and(|t| t.commands.iter().any(|c| c == "up"))
        })
        .await;
        let tick = st.ticks.last().unwrap();
        assert_eq!(tick.commands, ["s 好呀，我这就起来转一圈", "goal 在屋里转一圈", "up"]);
        assert_eq!(st.phase, StreamingPhase::Running);
        assert_eq!(st.stats.ticks_dispatched, 1);
        assert_eq!(st.stats.ticks_completed, 1, "one request must never be counted twice");
        assert_eq!(st.stats.live_hz, 0.0);
        assert_eq!(st.latency_history.len(), 1);
        mgr.shutdown().await;
    }

    #[tokio::test]
    async fn disconnected_robot_still_chats_but_refuses_goal_and_motion() {
        let (core, mgr, _dir) = make_test_mgr_with(
            vec![vec![(10, "goal 在屋里转一圈\nup\nd 0.4 0\ns 好呀，我这就出发\n".into())]],
            true,
        );
        enable_watching(&mgr).await;
        assert!(!core.is_connected().await);

        let err = mgr
            .start_task("巡逻".into(), StreamingMode::Continuous, None, "ui")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("尚未连接机器人"), "{err}");

        // Even an explicit "replace goal" message is only answered as chat while offline.
        mgr.handle_user_message("起来转一圈吧".into(), None, "ui", true)
            .await
            .unwrap();
        let st = wait_status(&mgr, |st| {
            st.context.pending_user.is_empty() && st.ticks.last().is_some_and(|t| t.finished_ms.is_some())
        })
        .await;

        assert_eq!(st.phase, StreamingPhase::Watching, "must never enter running offline");
        assert!(st.goal.is_none());
        assert_eq!(st.last_error.as_deref(), Some("未连接机器人，无法执行运动指令"));
        assert!(!core.has_active_stream_motion());
        assert_eq!(st.stats.ticks_completed, 0);

        let tick = st.ticks.last().unwrap();
        assert!(tick.telemetry_line.starts_with("conn=no "), "{}", tick.telemetry_line);
        assert!(tick.user_prompt.contains("STATE: conn=no "));
        assert!(tick.commands.is_empty(), "{:?}", tick.commands);
        let tick_err = tick.error.as_deref().unwrap_or_default();
        for refused in ["goal 在屋里转一圈", "up", "d 0.40 0.00"] {
            assert!(tick_err.contains(refused), "{tick_err}");
        }
        // Beni tells the user once, and does not also claim to be on its way.
        assert!(assistant_said(&st, "还没连上机器人"));
        assert!(!assistant_said(&st, "我这就出发"));
        assert_eq!(tick.speech_dropped.as_deref(), Some("offline: 好呀，我这就出发"));
        mgr.shutdown().await;
    }

    #[tokio::test]
    async fn running_ignores_wait_and_only_replies_bypass_the_speech_cooldown() {
        let (core, mgr, _dir) = make_test_mgr(vec![
            vec![(10, "s 你好呀\n".into())],
            vec![(10, "s 好的，这就出发\ngoal 巡逻\nw 900\n".into())],
            vec![(10, "s 我在路上啦\nd 0.4 0\nk\n".into())],
        ]);
        enable_watching(&mgr).await;

        mgr.handle_user_message("你好".into(), None, "ui", false).await.unwrap();
        let st = wait_status(&mgr, |st| assistant_said(st, "你好呀")).await;
        assert!(assistant_said(&st, "你好呀"));
        // Offline the sentence "plays" instantly, so Beni is now cooling down.
        let st = wait_status(&mgr, |st| st.speech.phase == speech::SpeechPhase::Cooldown).await;
        assert_eq!(st.speech.phase, speech::SpeechPhase::Cooldown);
        assert_eq!(st.speech.last_text.as_deref(), Some("你好呀"));

        // A reply to a new user turn preempts: it is spoken despite the cooldown.
        mgr.handle_user_message("去巡逻吧".into(), None, "ui", false).await.unwrap();
        let st = wait_status(&mgr, |st| st.phase == StreamingPhase::Running).await;
        assert_eq!(st.phase, StreamingPhase::Running);
        assert!(assistant_said(&st, "好的，这就出发"));
        let goal_tick = st.ticks.last().unwrap();
        assert_eq!(goal_tick.commands, ["s 好的，这就出发", "goal 巡逻"], "`w` is skipped while running");

        // `w 900` must not hold back the next frame: it is dispatched well inside 900 ms.
        let running_at = std::time::Instant::now();
        core.video_decoder
            .inject_decoded_jpeg(VideoTrackKind::Main, make_fake_jpeg(), Some(320), Some(240))
            .await;
        let st = wait_status(&mgr, |st| st.last_command.as_deref() == Some("d 0.40 0.00")).await;
        assert_eq!(st.last_command.as_deref(), Some("d 0.40 0.00"));
        assert!(running_at.elapsed() < std::time::Duration::from_millis(800), "{:?}", running_at.elapsed());

        // The unprompted `s` of the driving tick is dropped, and DIALOG stays truthful.
        let drive_tick = st.ticks.iter().find(|t| t.commands.iter().any(|c| c.starts_with("d "))).unwrap();
        assert_eq!(drive_tick.commands, ["d 0.40 0.00"], "ambient `s` and trailing `k` are skipped");
        let dropped = drive_tick.speech_dropped.as_deref().unwrap_or_default();
        assert!(dropped.ends_with(": 我在路上啦"), "{dropped}");
        assert!(drive_tick.spoken.is_none());
        assert!(!assistant_said(&st, "我在路上啦"));
        assert!(!st.messages.iter().any(|m| m.text.contains("我在路上啦")));
        assert_eq!(st.speech.dropped_ambient, 1);
        mgr.shutdown().await;
    }

    #[tokio::test]
    async fn chassis_first_steering_drops_gimbal_while_driving_and_never_latches() {
        let (core, mgr, _dir) = make_test_mgr(vec![
            vec![(10, "goal 巡逻\nh 0.6 0.2\n".into())],
            vec![(10, "d 0.4 0.5 0.9\n".into())],
            vec![(10, "d 0.0 0.0 -0.5\n".into())],
            vec![(10, "k\n".into())],
        ]);
        enable_watching(&mgr).await;

        mgr.handle_user_message("转一圈".into(), None, "ui", false).await.unwrap();
        let st = wait_status(&mgr, |st| st.last_command.as_deref() == Some("h 0.60 0.20")).await;
        let lease = st.lease.as_ref().expect("stationary head nudge lease");
        assert!((lease.gimbal_yaw - 0.6).abs() < 1e-3, "{lease:?}");
        assert!((lease.pitch - 0.2).abs() < 1e-3, "{lease:?}");

        core.video_decoder
            .inject_decoded_jpeg(VideoTrackKind::Main, make_fake_jpeg(), Some(320), Some(240))
            .await;
        let st = wait_status(&mgr, |st| {
            st.ticks.last().is_some_and(|t| t.commands.iter().any(|c| c.starts_with("d 0.40 0.50")))
        })
        .await;
        let lease = st.lease.as_ref().expect("driving lease");
        assert_eq!(lease.gimbal_yaw, 0.0, "trailing g must be ignored while driving: {lease:?}");

        core.video_decoder
            .inject_decoded_jpeg(VideoTrackKind::Main, make_fake_jpeg(), Some(320), Some(240))
            .await;
        let st = wait_status(&mgr, |st| {
            st.ticks.last().is_some_and(|t| t.commands.iter().any(|c| c.contains("-0.50")))
        })
        .await;
        let lease = st.lease.as_ref().expect("stationary gimbal nudge");
        assert!((lease.gimbal_yaw + 0.5).abs() < 1e-3, "{lease:?}");

        core.video_decoder
            .inject_decoded_jpeg(VideoTrackKind::Main, make_fake_jpeg(), Some(320), Some(240))
            .await;
        let st = wait_status(&mgr, |st| {
            st.ticks.last().is_some_and(|t| t.commands.iter().any(|c| c == "k"))
        })
        .await;
        let lease = st.lease.as_ref().expect("keep lease");
        assert_eq!(lease.gimbal_yaw, 0.0, "k must not keep spinning the head: {lease:?}");
        mgr.shutdown().await;
    }

    #[tokio::test]
    async fn global_control_mode_anchors_mv_keeps_target_and_hot_switches_to_local() {
        let (core, mgr, _dir) = make_test_mgr(vec![
            vec![(10, "goal 前进\nmv 1.0 -90\n".into())],
            vec![(10, "k\n".into())],
            vec![(10, "go 2.0 0.0\nd 0.3 0.0\n".into())],
        ]);
        enable_watching(&mgr).await;
        assert_eq!(mgr.config().await.control_mode, "global");
        assert!(mgr.context_snapshot().await.system_prompt.contains("CONTROL MODE: global"));

        // Capture frame with yaw=0 at (1.0, 2.0); `mv 1.0 -90` (turn left 90 deg) -> odom (1.0, 3.0).
        core.video_decoder.update_pose_odom(1.0, 2.0, 0.0, Some(0.0));
        core.video_decoder
            .inject_decoded_jpeg(VideoTrackKind::Main, make_fake_jpeg(), Some(320), Some(240))
            .await;
        mgr.handle_user_message("往左走一米".into(), None, "ui", false).await.unwrap();
        let st = wait_status(&mgr, |st| {
            st.lease.as_ref().is_some_and(|l| l.mode == "global")
        })
        .await;
        let lease = st.lease.as_ref().unwrap();
        match lease.target.expect("waypoint target") {
            crate::core::StreamOdomTarget::Waypoint { x, y, yaw_deg, pos_reached } => {
                assert!((x - 1.0).abs() < 1e-3 && (y - 3.0).abs() < 1e-3, "({x}, {y})");
                assert!(yaw_deg.is_none() && !pos_reached);
            }
            other => panic!("expected waypoint, got {other:?}"),
        }
        assert!(st.last_command.as_deref().unwrap_or("").contains("-> go 1.00 3.00"));

        // `k` renews the global target without clobbering it into a local velocity lease.
        core.video_decoder
            .inject_decoded_jpeg(VideoTrackKind::Main, make_fake_jpeg(), Some(320), Some(240))
            .await;
        let st = wait_status(&mgr, |st| {
            st.ticks.last().is_some_and(|t| t.commands.iter().any(|c| c == "k"))
        })
        .await;
        assert_eq!(st.lease.as_ref().unwrap().mode, "global");
        assert!(st.lease.as_ref().unwrap().target.is_some());

        // Switching to `local` clears the active global lease, updates the prompt, and ignores `go`.
        let switched = mgr
            .update_config(StreamingConfigPatch {
                control_mode: Some("local".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(switched.config.control_mode, "local");
        assert!(switched.context.system_prompt.contains("CONTROL MODE: local"));
        assert!(switched.lease.is_none(), "active global target should clear when switching to local");

        core.video_decoder
            .inject_decoded_jpeg(VideoTrackKind::Main, make_fake_jpeg(), Some(320), Some(240))
            .await;
        let st = wait_status(&mgr, |st| {
            st.last_command.as_deref() == Some("d 0.30 0.00")
        })
        .await;
        let last_tick = st.ticks.last().unwrap();
        assert!(
            last_tick.invalid_lines.iter().any(|l| l.contains("go 2.00 0.00") && l.contains("局部速度模式")),
            "{:?}",
            last_tick.invalid_lines
        );
        assert_eq!(st.lease.as_ref().unwrap().mode, "local");
        mgr.shutdown().await;
    }

    #[tokio::test]
    async fn reverse_drive_clamps_speed_and_ttl_for_brief_step_back() {
        let (core, mgr, _dir) = make_test_mgr(vec![
            vec![(10, "goal 退一点\nd -0.9 0.0\n".into())],
            vec![(10, "d 0.3 0.0\n".into())],
        ]);
        enable_watching(&mgr).await;
        mgr.handle_user_message("往后退一点".into(), None, "ui", false).await.unwrap();
        let st = wait_status(&mgr, |st| {
            st.lease.as_ref().is_some_and(|l| l.forward < -0.1)
        })
        .await;
        let lease = st.lease.as_ref().unwrap();
        assert!((lease.forward + 0.55).abs() < 1e-3, "reverse speed clamped: {lease:?}");
        assert!(lease.remaining_ms <= 750, "reverse TTL capped: {lease:?}");

        core.video_decoder
            .inject_decoded_jpeg(VideoTrackKind::Main, make_fake_jpeg(), Some(320), Some(240))
            .await;
        let st = wait_status(&mgr, |st| st.last_command.as_deref() == Some("d 0.30 0.00")).await;
        assert!((st.lease.as_ref().unwrap().forward - 0.3).abs() < 1e-3);
        mgr.shutdown().await;
    }
}
