//! Overlapped multi-frame streaming visual-motor pipeline.
//!
//! Keeps up to `pipeline_depth` (`1..=3`) vision requests in flight, executes parsed lines
//! strictly in-order on a single consumer with newer-wins preemption (`req_id` + `(body_epoch,
//! task_epoch)`), renews velocity leases ONLY on fresh valid model output lines, and emits
//! bidirectional `BodyEvent` updates to DSH (`stream.done`, `stream.ask`, `stream.fail`,
//! `stream.note`, `stream.yielded`).

use super::change_gate::{extract_target_sigs, ChangeGate, ChangeGateSensitivity, GateParams, SceneSignals};
use super::commands::{ParseOutcome, StreamCommand, StreamCommandParser};
use super::prompt::{build_user_prompt, fold_recent_history, format_telemetry_line};
use super::providers::{StreamDelta, VisionStreamBrain, VisionStreamRequest};
use super::speech::{SpeechCoordinator, SpeechEnqueueOutcome, SpeechPhase, SpeechPriority};
use super::telemetry::{StageTimingSample, StreamingTickRecord, StreamingTickStatus};
use super::{now_ms, StreamingConfig, StreamingInner, StreamingMode, StreamingPhase, VoiceActivityState};
use crate::core::{wrap_deg_180, BeniCore, StreamMotionLease, StreamOdomTarget, StreamingGateState};
use crate::video::{FrameMeta, FramePose};
use beni_protocol::{BodyMode, EventLevel, SupersededByRule};
use beni_transport::VideoTrackKind;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, Mutex};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

const DISCRETE_DEDUPE_MS: u64 = 1500;
const GESTURE_DEDUPE_MS: u64 = 4000;
const STUCK_REPEAT_THRESHOLD: usize = 5;
const STUCK_ODOM_EPS_CM: i64 = 3;
/// Local velocity steering decided on a frame older than this is discarded instead of driven blind.
const MAX_MOTION_CMD_AGE_MS: u64 = 2200;
/// Pose-invariant global odom targets tolerate slightly more latency than raw velocity pulses,
/// but still get dropped once too old so slow replies never apply stale movement (`BENI-56`).
const MAX_GLOBAL_CMD_AGE_MS: u64 = 2800;
/// Cap a single `go` displacement from current odom so a hallucinated coordinate cannot run away.
const MAX_GLOBAL_STEP_M: f64 = 6.0;
/// Beni's camera and obstacle avoidance only face forward: allow brief step-backs (`<= ~0.55 m`
/// or `2.2 s`) while blocking long blind reversing until the robot turns or moves forward.
const MAX_REVERSE_PULSE_TTL_MS: u64 = 700;
const MAX_REVERSE_SPEED: f32 = 0.55;
const MAX_CONSEC_REVERSE_M: f64 = 0.55;
const MAX_CONSEC_REVERSE_MS: u64 = 2200;
const REVERSE_RESET_IDLE_MS: u64 = 3500;
const REVERSE_RESET_TURN_DEG: f64 = 45.0;
const REVERSE_BLOCKED_CTX: &str = "Reverse limit reached (~0.5 m). Beni cannot see behind; turn around first (mv 0 180 / face / go) and drive forward.";
/// Longest `w <ms>` honoured (and only while not actively driving).
const MAX_WAIT_MS: u64 = 2000;
/// Discrete body RPCs must never stall `Stop` / `ClearGoal` in the control `select!`.
const DISCRETE_RPC_TIMEOUT_MS: u64 = 1000;
const HEARTBEAT_BROADCAST_MS: u64 = 2000;
const ERR_OFFLINE_MOTION: &str = "未连接机器人，无法执行运动指令";
const ERR_LINK_LOST: &str = "机器人连接已断开，已停止当前任务";
const OFFLINE_NOTICE: &str = "还没连上机器人，没法移动，请先点击重新连接真机。";

fn is_disconnect_error(err: Option<&str>) -> bool {
    matches!(err, Some(ERR_OFFLINE_MOTION | ERR_LINK_LOST))
}

#[derive(Debug)]
pub(crate) enum TaskControl {
    UserMessage {
        message: String,
        replace_goal: bool,
    },
    SetGoal {
        goal: Option<String>,
        mode: StreamingMode,
        context: Option<String>,
        source: String,
    },
    ClearGoal {
        reason: String,
    },
    SoftPause,
    SoftResume,
    Yield {
        source: String,
    },
    SetSystemPrompt(String),
    Stop {
        reason: String,
        emit_event: bool,
    },
}

struct InFlightReq {
    req_id: u64,
    handle: JoinHandle<()>,
}

struct RequestEvent {
    req_id: u64,
    tick_id: u64,
    body_epoch: u64,
    task_epoch: u64,
    started_at: Instant,
    observe_ms: u64,
    kind: RequestEventKind,
}

enum RequestEventKind {
    Connected,
    Chunk(String),
    FinishReason(String),
    Error(String),
    Finished,
}

#[derive(Default)]
struct ReverseGuard {
    started_at: Option<Instant>,
    last_at: Option<Instant>,
    start_x: f64,
    start_y: f64,
    start_yaw_deg: f64,
}

impl ReverseGuard {
    fn reset(&mut self) {
        self.started_at = None;
        self.last_at = None;
    }

    fn try_reverse(&mut self, now: Instant, x: f64, y: f64, yaw_rad: f64) -> Result<(), String> {
        let yaw_deg = yaw_rad.to_degrees();
        let should_reset = match (self.started_at, self.last_at) {
            (None, _) => true,
            (_, Some(last))
                if now.duration_since(last).as_millis() as u64 >= REVERSE_RESET_IDLE_MS =>
            {
                true
            }
            _ => (wrap_deg_180(yaw_deg - self.start_yaw_deg).abs() as f64) >= REVERSE_RESET_TURN_DEG,
        };
        if should_reset {
            self.started_at = Some(now);
            self.last_at = Some(now);
            self.start_x = x;
            self.start_y = y;
            self.start_yaw_deg = yaw_deg;
            return Ok(());
        }
        let elapsed_ms = now.duration_since(self.started_at.unwrap()).as_millis() as u64;
        let dist_m = (x - self.start_x).hypot(y - self.start_y);
        if dist_m >= MAX_CONSEC_REVERSE_M || elapsed_ms >= MAX_CONSEC_REVERSE_MS {
            return Err(format!(
                "已连续后退 {dist_m:.2} m（{:.1} s），请先转身再朝能看到的方向前进",
                elapsed_ms as f64 / 1000.0
            ));
        }
        self.last_at = Some(now);
        Ok(())
    }
}

#[derive(Default)]
struct PerReqState {
    parser: StreamCommandParser,
    transport_ms: u64,
    ttft_ms: u64,
    first_line_ms: u64,
    dispatch_ms: u64,
    recorded_sample: bool,
    saw_any_command: bool,
    drove_this_tick: bool,
    /// A `d` / `h` already wrote the lease this tick, so a trailing `k` is redundant.
    wrote_motion_this_tick: bool,
    spoke_this_tick: bool,
    pending_max_id: u64,
    /// This tick was dispatched to answer a `PENDING_USER` (survives the ack of `pending_max_id`).
    had_pending_user: bool,
    /// A motion line was refused because the robot is not connected.
    offline_rejected: bool,
    /// Capture pose of the latest image attached to this request (anchor for `mv`).
    capture_pose: Option<FramePose>,
    finish_reason: Option<String>,
}

impl PerReqState {
    /// A direct reply to the user cuts in; a second sentence of the same tick waits its turn.
    fn reply_priority(&self) -> SpeechPriority {
        if self.had_pending_user && !self.spoke_this_tick {
            SpeechPriority::Preempt
        } else {
            SpeechPriority::AfterCurrent
        }
    }
}

/// `(already spoke this tick, priority for the next sentence)` of a request.
fn speech_turn(st: Option<&PerReqState>) -> (bool, SpeechPriority) {
    st.map(|st| (st.spoke_this_tick, st.reply_priority()))
        .unwrap_or((false, SpeechPriority::AfterCurrent))
}

/// Record on the tick why an `s` line was deliberately not spoken.
async fn note_speech_dropped(inner: &Mutex<StreamingInner>, tick_id: u64, reason: &str, text: &str) {
    debug!(reason, text, "Streaming speech dropped");
    let mut g = inner.lock().await;
    g.telemetry.deduped_commands += 1;
    g.telemetry.update_tick(tick_id, |t| {
        t.speech_dropped = Some(format!("{reason}: {text}"));
    });
}

/// Route one sentence through the single-slot coordinator. Returns `true` when it will be
/// spoken (and so belongs in DIALOG); a dropped sentence is only noted on its tick.
async fn submit_speech(
    speech: &SpeechCoordinator,
    inner: &Mutex<StreamingInner>,
    tick_id: u64,
    text: &str,
    priority: SpeechPriority,
) -> bool {
    match speech.enqueue(text, priority) {
        SpeechEnqueueOutcome::Dropped(reason) => {
            note_speech_dropped(inner, tick_id, reason, text).await;
            false
        }
        SpeechEnqueueOutcome::Started
        | SpeechEnqueueOutcome::Queued
        | SpeechEnqueueOutcome::Preempted => true,
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct ActiveAxes {
    forward: f32,
    turn: f32,
    gimbal_yaw: f32,
    pitch: f32,
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_streaming_task(
    core: Arc<BeniCore>,
    brain: Arc<dyn VisionStreamBrain>,
    inner: Arc<Mutex<StreamingInner>>,
    speech: SpeechCoordinator,
    voice_state: Arc<VoiceActivityState>,
    require_connected: bool,
    task_id: String,
    initial_goal: Option<String>,
    mut mode: StreamingMode,
    mut context: Option<String>,
    robot_name: String,
    mut system_prompt: String,
    mut ctrl_rx: mpsc::UnboundedReceiver<TaskControl>,
) {
    let mut goal: Option<String> = initial_goal.filter(|s| !s.trim().is_empty());
    let mut goal_started_ms: Option<u64> = goal.as_ref().map(|_| now_ms());
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<RequestEvent>();
    let mut inflight: Vec<InFlightReq> = Vec::new();
    let mut req_states: HashMap<u64, PerReqState> = HashMap::new();
    let mut next_req_id: u64 = 1;
    let mut latest_executed_req_id: u64 = 0;
    // Requests in `(owner, until)` were flushed by a state-mutating line of `owner`; any of
    // their chunks still queued in `ev_rx` are stale.
    let mut flushed_newer: (u64, u64) = (0, 0);
    let mut task_epoch: u64 = 1;
    let mut current_axes = ActiveAxes::default();
    let mut last_motion_was_global = false;
    let mut reverse_guard = ReverseGuard::default();
    let mut reverse_blocked_hint = false;
    let mut last_dedupe: HashMap<String, Instant> = HashMap::new();
    let mut history: Vec<String> = Vec::new();
    let mut prev_frame: Option<(u64, Arc<Vec<u8>>, FrameMeta)> = None;
    let mut change_gate = ChangeGate::default();
    let mut last_seen_voice_seq: u64 = voice_state.snapshot().0;
    let mut last_dispatched_seq: Option<u64> = None;
    let mut last_dispatch_at: Option<Instant> = None;
    let mut last_odom_dist_m: Option<f64> = None;
    let mut last_stuck_sig: Option<String> = None;
    let mut stuck_count: usize = 0;
    let mut escalate_next_tick = false;
    let mut wait_until: Option<Instant> = None;
    let mut phase = if goal.is_some() {
        StreamingPhase::Running
    } else {
        StreamingPhase::Watching
    };
    let mut last_broadcast_at = Instant::now() - Duration::from_secs(1);
    let mut last_broadcast_live_hz: f32 = 0.0;
    let mut last_speech_phase = speech.snapshot().phase;
    let mut once_dispatched = false;
    let mut preview_requested = false;
    let mut consecutive_errors: u32 = 0;
    let mut consecutive_empty: u32 = 0;
    let mut last_telem_line = format_telemetry_line(
        &core.streaming_telemetry_snapshot().await,
        None,
        0,
        &speech.snapshot(),
        !require_connected,
    );
    // A hard stop silences Beni at once; a natural finish lets the last sentence play out.
    let mut silence_on_exit = false;

    core.set_stream_gate(StreamingGateState::Open, true).await;
    if goal.is_some() {
        core.set_stream_task_goal(Some(&task_id)).await;
    }

    // Throttle for the per-event status broadcast (`force` bypasses it).
    let broadcast_due = |force: bool, last: &mut Instant| {
        let now = Instant::now();
        if !force && now.duration_since(*last) < Duration::from_millis(180) {
            return false;
        }
        *last = now;
        true
    };

    let flush_inflight = |inflight: &mut Vec<InFlightReq>, req_states: &mut HashMap<u64, PerReqState>| {
        for r in inflight.drain(..) {
            r.handle.abort();
        }
        req_states.clear();
    };

    let abort_older = |inflight: &mut Vec<InFlightReq>,
                       req_states: &mut HashMap<u64, PerReqState>,
                       req_id: u64| {
        inflight.retain(|r| {
            if r.req_id < req_id {
                r.handle.abort();
                false
            } else {
                true
            }
        });
        req_states.retain(|&id, _| id >= req_id);
    };

    info!(task_id = %task_id, goal = ?goal, mode = ?mode, phase = ?phase, "Streaming loop started");
    let mut ticker = tokio::time::interval(Duration::from_millis(25));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mode_label_for = |ph: StreamingPhase, md: StreamingMode| -> &'static str {
        if md == StreamingMode::Once {
            "once"
        } else if ph == StreamingPhase::Watching {
            "watching"
        } else {
            "active"
        }
    };

    let mut last_cmd_str: Option<String> = None;
    let mut last_err_str: Option<String> = None;
    let mut final_phase = StreamingPhase::Idle;
    let mut final_note: Option<String> = None;

    loop {
        tokio::select! {
            biased;

            Some(ctrl) = ctrl_rx.recv() => {
                match ctrl {
                    TaskControl::UserMessage { message, replace_goal } => {
                        let msg = message.trim().to_string();
                        if !msg.is_empty() {
                            // A new user turn interrupts whatever Beni was saying.
                            speech.cancel_all();
                            let _ = core.audio.cancel(None).await;
                            if replace_goal {
                                goal = Some(msg.clone());
                                goal_started_ms = Some(now_ms());
                                reverse_guard.reset();
                                reverse_blocked_hint = false;
                                context = None;
                                mode = StreamingMode::Continuous;
                                phase = StreamingPhase::Running;
                                core.set_stream_task_goal(Some(&task_id)).await;
                                core.set_stream_gate(StreamingGateState::Open, true).await;
                            } else if matches!(
                                phase,
                                StreamingPhase::Asking | StreamingPhase::SoftPaused | StreamingPhase::Yielded
                            ) {
                                phase = if goal.is_some() {
                                    StreamingPhase::Running
                                } else {
                                    StreamingPhase::Watching
                                };
                                core.set_stream_gate(StreamingGateState::Open, true).await;
                            }
                            task_epoch += 1;
                            latest_executed_req_id = next_req_id;
                            flush_inflight(&mut inflight, &mut req_states);
                            stuck_count = 0;
                            last_stuck_sig = None;
                            wait_until = None;
                            last_dispatch_at = None;
                            last_dispatched_seq = None;
                            change_gate.reset();
                            if mode == StreamingMode::Once {
                                once_dispatched = false;
                            }
                            let snap = {
                                let now_t = now_ms();
                                let mut g = inner.lock().await;
                                g.phase = phase;
                                g.goal = goal.clone();
                                g.mode = Some(mode);
                                g.task_epoch = task_epoch;
                                g.inflight = 0;
                                g.pending_question = None;
                                g.telemetry.mark_all_inflight_superseded(&task_id, now_t);
                                if replace_goal {
                                    g.telemetry.push_memory(now_t, "goal", &msg);
                                }
                                let preview = build_user_prompt(
                                    mode_label_for(phase, mode),
                                    goal.as_deref(),
                                    context.as_deref(),
                                    &last_telem_line,
                                    &history,
                                    &g.telemetry.memory_entries(),
                                    &g.telemetry.dialog_entries(),
                                    &g.telemetry.pending_user_entries(),
                                    &speech.snapshot(),
                                    &[],
                                    true,
                                    1,
                                    now_t,
                                );
                                g.telemetry.set_context_preview(
                                    None,
                                    preview,
                                    goal.clone(),
                                    fold_recent_history(&history, 12),
                                );
                                g.snapshot_locked(now_t)
                            };
                            core.broadcast_ws(json!({ "type": "streaming", "data": snap }));
                        }
                    }
                    TaskControl::SetGoal {
                        goal: next_goal,
                        mode: next_mode,
                        context: next_ctx,
                        source,
                    } => {
                        let clean = next_goal.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
                        goal = clean;
                        goal_started_ms = goal.as_ref().map(|_| now_ms());
                        reverse_guard.reset();
                        reverse_blocked_hint = false;
                        mode = next_mode;
                        context = next_ctx;
                        task_epoch += 1;
                        latest_executed_req_id = next_req_id;
                        flush_inflight(&mut inflight, &mut req_states);
                        current_axes = ActiveAxes::default();
                        stuck_count = 0;
                        last_stuck_sig = None;
                        wait_until = None;
                        last_dispatch_at = None;
                        last_dispatched_seq = None;
                        change_gate.reset();
                        once_dispatched = false;
                        consecutive_errors = 0;
                        consecutive_empty = 0;
                        phase = if goal.is_some() {
                            core.set_stream_task_goal(Some(&task_id)).await;
                            core.set_stream_gate(StreamingGateState::Open, true).await;
                            StreamingPhase::Running
                        } else {
                            core.clear_stream_lease(false).await;
                            core.set_stream_task_goal(None).await;
                            StreamingPhase::Watching
                        };
                        let snap = {
                            let now_t = now_ms();
                            let mut g = inner.lock().await;
                            g.phase = phase;
                            g.goal = goal.clone();
                            g.mode = Some(mode);
                            g.task_epoch = task_epoch;
                            g.inflight = 0;
                            g.last_error = None;
                            g.last_result = None;
                            g.pending_question = None;
                            g.yield_source = None;
                            g.telemetry.mark_all_inflight_superseded(&task_id, now_t);
                            if let Some(ref gl) = goal {
                                g.telemetry.reset_task_counters();
                                g.telemetry.push_memory(now_t, "goal", gl);
                                g.telemetry.push_message(now_t, &source, "stream", "start", gl);
                            }
                            let preview = build_user_prompt(
                                mode_label_for(phase, mode),
                                goal.as_deref(),
                                context.as_deref(),
                                &last_telem_line,
                                &history,
                                &g.telemetry.memory_entries(),
                                &g.telemetry.dialog_entries(),
                                &g.telemetry.pending_user_entries(),
                                &speech.snapshot(),
                                &[],
                                true,
                                1,
                                now_t,
                            );
                            g.telemetry.set_context_preview(
                                None,
                                preview,
                                goal.clone(),
                                fold_recent_history(&history, 12),
                            );
                            g.snapshot_locked(now_t)
                        };
                        core.broadcast_ws(json!({ "type": "streaming", "data": snap }));
                    }
                    TaskControl::ClearGoal { reason } => {
                        speech.cancel_all();
                        let _ = core.audio.cancel(None).await;
                        let had_goal = goal.take().is_some();
                        goal_started_ms = None;
                        reverse_guard.reset();
                        reverse_blocked_hint = false;
                        context = None;
                        mode = StreamingMode::Continuous;
                        phase = StreamingPhase::Watching;
                        task_epoch += 1;
                        latest_executed_req_id = next_req_id;
                        flush_inflight(&mut inflight, &mut req_states);
                        current_axes = ActiveAxes::default();
                        core.clear_stream_lease(false).await;
                        core.set_stream_task_goal(None).await;
                        stuck_count = 0;
                        last_stuck_sig = None;
                        wait_until = None;
                        last_dispatch_at = None;
                        change_gate.reset();
                        let snap = {
                            let now_t = now_ms();
                            let mut g = inner.lock().await;
                            g.phase = phase;
                            g.goal = None;
                            g.mode = Some(mode);
                            g.task_epoch = task_epoch;
                            g.inflight = 0;
                            g.lease_active = false;
                            g.lease = None;
                            g.pending_question = None;
                            g.yield_source = None;
                            g.telemetry.mark_all_inflight_superseded(&task_id, now_t);
                            if had_goal && !reason.trim().is_empty() {
                                g.telemetry.push_memory(now_t, "event", &reason);
                                g.telemetry.push_message(now_t, "system", "stream", "stop", &reason);
                                g.last_result = Some(reason);
                            }
                            let preview = build_user_prompt(
                                "watching",
                                None,
                                None,
                                &last_telem_line,
                                &history,
                                &g.telemetry.memory_entries(),
                                &g.telemetry.dialog_entries(),
                                &g.telemetry.pending_user_entries(),
                                &speech.snapshot(),
                                &[],
                                true,
                                1,
                                now_t,
                            );
                            g.telemetry.set_context_preview(
                                None,
                                preview,
                                None,
                                fold_recent_history(&history, 12),
                            );
                            g.snapshot_locked(now_t)
                        };
                        core.broadcast_ws(json!({ "type": "streaming", "data": snap }));
                    }
                    TaskControl::SoftPause => {
                        if phase == StreamingPhase::Running {
                            phase = StreamingPhase::SoftPaused;
                            task_epoch += 1;
                            flush_inflight(&mut inflight, &mut req_states);
                            core.set_stream_gate(StreamingGateState::SoftPaused, true).await;
                            current_axes = ActiveAxes::default();
                            let snap = {
                                let now_t = now_ms();
                                let mut g = inner.lock().await;
                                g.phase = phase;
                                g.task_epoch = task_epoch;
                                g.inflight = 0;
                                g.lease_active = false;
                                g.lease = None;
                                g.telemetry.mark_all_inflight_superseded(&task_id, now_t);
                                g.snapshot_locked(now_t)
                            };
                            core.broadcast_ws(json!({ "type": "streaming", "data": snap }));
                        }
                    }
                    TaskControl::SoftResume => {
                        if matches!(phase, StreamingPhase::SoftPaused | StreamingPhase::Yielded) {
                            phase = if goal.is_some() {
                                StreamingPhase::Running
                            } else {
                                StreamingPhase::Watching
                            };
                            task_epoch += 1;
                            last_dispatch_at = None;
                            last_dispatched_seq = None;
                            core.set_stream_gate(StreamingGateState::Open, true).await;
                            let snap = {
                                let mut g = inner.lock().await;
                                g.phase = phase;
                                g.task_epoch = task_epoch;
                                g.yield_source = None;
                                g.snapshot_locked(now_ms())
                            };
                            core.broadcast_ws(json!({ "type": "streaming", "data": snap }));
                        }
                    }
                    TaskControl::Yield { source } => {
                        if matches!(phase, StreamingPhase::Running | StreamingPhase::SoftPaused | StreamingPhase::Asking) {
                            phase = StreamingPhase::Yielded;
                            task_epoch += 1;
                            // Let the current sentence finish, but say nothing further.
                            speech.clear_waiting();
                            flush_inflight(&mut inflight, &mut req_states);
                            core.set_stream_gate(StreamingGateState::Yielded, true).await;
                            current_axes = ActiveAxes::default();
                            let snap = {
                                let now_t = now_ms();
                                let mut g = inner.lock().await;
                                g.phase = phase;
                                g.task_epoch = task_epoch;
                                g.inflight = 0;
                                g.lease_active = false;
                                g.lease = None;
                                g.yield_source = Some(source.clone());
                                g.telemetry.mark_all_inflight_superseded(&task_id, now_t);
                                g.telemetry.push_message(
                                    now_t,
                                    "body",
                                    "user",
                                    "stream.yielded",
                                    format!("已让权给 {source}"),
                                );
                                g.snapshot_locked(now_t)
                            };
                            core.broadcast_ws(json!({ "type": "streaming", "data": snap }));
                            core.emit_event(
                                "stream.yielded",
                                None,
                                EventLevel::Ambient,
                                SupersededByRule::NewerSameKey,
                                Some("stream.yielded".into()),
                                Some("beni-streaming".into()),
                                json!({ "task_id": task_id, "source": source }),
                                None,
                            )
                            .await;
                        }
                    }
                    TaskControl::SetSystemPrompt(next_prompt) => {
                        system_prompt = next_prompt;
                    }
                    TaskControl::Stop { reason, emit_event } => {
                        speech.cancel_all();
                        let _ = core.audio.cancel(None).await;
                        silence_on_exit = true;
                        flush_inflight(&mut inflight, &mut req_states);
                        core.clear_stream_lease(false).await;
                        final_phase = StreamingPhase::Idle;
                        final_note = Some(reason.clone());
                        if emit_event {
                            let mut g = inner.lock().await;
                            g.telemetry.push_message(now_ms(), "system", "stream", "stop", &reason);
                        }
                        break;
                    }
                }
            }

            Some(ev) = ev_rx.recv() => {
                let current_body_epoch = core.body_epoch();
                let is_dispatch_phase = matches!(phase, StreamingPhase::Running | StreamingPhase::Watching);
                if ev.task_epoch != task_epoch || ev.body_epoch != current_body_epoch || !is_dispatch_phase {
                    if !matches!(ev.kind, RequestEventKind::Finished) {
                        inner.lock().await.telemetry.dropped_stale_epoch += 1;
                    }
                    if matches!(ev.kind, RequestEventKind::Finished) {
                        inflight.retain(|r| r.req_id != ev.req_id);
                        req_states.remove(&ev.req_id);
                    }
                    continue;
                }
                let was_flushed = ev.req_id > flushed_newer.0 && ev.req_id < flushed_newer.1;
                if ev.req_id < latest_executed_req_id || was_flushed {
                    if !matches!(ev.kind, RequestEventKind::Finished) {
                        inner.lock().await.telemetry.dropped_stale_req += 1;
                    }
                    if matches!(ev.kind, RequestEventKind::Finished) {
                        inflight.retain(|r| r.req_id != ev.req_id);
                        req_states.remove(&ev.req_id);
                    }
                    continue;
                }

                let state = req_states.entry(ev.req_id).or_default();
                let mut outcomes: Vec<ParseOutcome> = Vec::new();
                let mut finished = false;
                let mut req_err: Option<String> = None;

                match ev.kind {
                    RequestEventKind::Connected => {
                        let t_ms = ev.started_at.elapsed().as_millis() as u64;
                        state.transport_ms = t_ms;
                        inner.lock().await.telemetry.update_tick(ev.tick_id, |t| {
                            t.timing.transport_ms = t_ms;
                        });
                    }
                    RequestEventKind::Chunk(text) => {
                        let is_first = state.ttft_ms == 0;
                        if is_first {
                            state.ttft_ms = ev.started_at.elapsed().as_millis() as u64;
                        }
                        let ttft = state.ttft_ms;
                        {
                            let mut g = inner.lock().await;
                            g.telemetry.append_tick_raw(ev.tick_id, &text);
                            if is_first {
                                g.telemetry.update_tick(ev.tick_id, |t| {
                                    t.timing.ttft_ms = ttft;
                                });
                            }
                        }
                        outcomes = state.parser.push(&text);
                    }
                    RequestEventKind::FinishReason(reason) => {
                        state.finish_reason = Some(reason.clone());
                        inner.lock().await.telemetry.update_tick(ev.tick_id, |t| {
                            t.finish_reason = Some(reason);
                        });
                    }
                    RequestEventKind::Error(err) => {
                        req_err = Some(err);
                        finished = true;
                    }
                    RequestEventKind::Finished => {
                        outcomes = state.parser.finish();
                        finished = true;
                    }
                }

                if let Some(err) = req_err {
                    consecutive_errors += 1;
                    last_err_str = Some(err.clone());
                    warn!(task_id = %task_id, req_id = ev.req_id, error = %err, "Streaming provider error");
                    let now_t = now_ms();
                    let snap = {
                        let mut g = inner.lock().await;
                        g.telemetry.provider_errors += 1;
                        g.telemetry.update_tick(ev.tick_id, |t| {
                            t.status = StreamingTickStatus::Error;
                            t.finished_ms = Some(now_t);
                            t.error = Some(err.clone());
                            t.timing.tick_ms = ev.started_at.elapsed().as_millis() as u64;
                        });
                        g.last_error = Some(err.clone());
                        g.inflight = inflight.len().saturating_sub(1);
                        g.snapshot_locked(now_t)
                    };
                    core.broadcast_ws(json!({ "type": "streaming", "data": snap }));
                    inflight.retain(|r| r.req_id != ev.req_id);
                    req_states.remove(&ev.req_id);
                    if consecutive_errors >= 3 {
                        flush_inflight(&mut inflight, &mut req_states);
                        core.clear_stream_lease(false).await;
                        core.set_stream_task_goal(None).await;
                        let cfg_err = inner.lock().await.config.clone();
                        core.emit_event(
                            "stream.fail",
                            None,
                            EventLevel::Wake,
                            SupersededByRule::Never,
                            Some("stream.result".into()),
                            Some("beni-streaming".into()),
                            json!({ "task_id": task_id, "goal": goal.clone().unwrap_or_default(), "reason": err }),
                            None,
                        )
                        .await;
                        {
                            let mut g = inner.lock().await;
                            g.telemetry.push_memory(now_ms(), "error", &err);
                            g.telemetry.push_message(
                                now_ms(),
                                "stream",
                                "user",
                                "stream.fail",
                                &err,
                            );
                        }
                        if cfg_err.continuous_watch && cfg_err.enabled {
                            goal = None;
                            phase = StreamingPhase::Watching;
                            consecutive_errors = 0;
                            wait_until = Some(Instant::now() + Duration::from_secs(4));
                            let snap = {
                                let now_t = now_ms();
                                let mut g = inner.lock().await;
                                g.phase = phase;
                                g.goal = None;
                                g.inflight = 0;
                                g.lease = None;
                                g.lease_active = false;
                                g.telemetry.mark_all_inflight_superseded(&task_id, now_t);
                                g.snapshot_locked(now_t)
                            };
                            core.broadcast_ws(json!({ "type": "streaming", "data": snap }));
                            continue;
                        }
                        final_phase = StreamingPhase::Idle;
                        final_note = Some(err);
                        break;
                    }
                    continue;
                }

                let mut should_break = false;
                let mut flush_others = false;
                // `ok` / `ask` / `err` end this request too, not only the other in-flight ones.
                let mut flush_self = false;
                let cfg = inner.lock().await.config.clone();
                let conn_ok = !require_connected || core.is_connected().await;

                for outcome in outcomes {
                    match outcome {
                        ParseOutcome::Invalid { line, reason } => {
                            debug!(line = %line, reason = %reason, "Ignored invalid streaming line");
                            let mut g = inner.lock().await;
                            g.telemetry.dropped_invalid += 1;
                            g.telemetry.update_tick(ev.tick_id, |t| {
                                if t.invalid_lines.len() < 4 {
                                    t.invalid_lines.push(format!("{line} ({reason})"));
                                }
                            });
                        }
                        ParseOutcome::Command(cmd) => {
                            // Re-check epoch and newer-wins before every single command write.
                            if core.body_epoch() != ev.body_epoch
                                || ev.task_epoch != task_epoch
                                || ev.req_id < latest_executed_req_id
                            {
                                inner.lock().await.telemetry.dropped_stale_epoch += 1;
                                break;
                            }
                            if let Some(st) = req_states.get_mut(&ev.req_id) {
                                if st.first_line_ms == 0 {
                                    st.first_line_ms = ev.started_at.elapsed().as_millis() as u64;
                                }
                            }
                            // Newer-wins: abort any older still-running requests once a newer request yields a valid command.
                            if ev.req_id > latest_executed_req_id {
                                latest_executed_req_id = ev.req_id;
                                abort_older(&mut inflight, &mut req_states, ev.req_id);
                                inner
                                    .lock()
                                    .await
                                    .telemetry
                                    .mark_inflight_superseded_before(&task_id, ev.req_id, now_ms());
                            }

                            // Steering decided on an old frame is worse than none: drop it.
                            let age_ms = ev.started_at.elapsed().as_millis() as u64;
                            let max_motion_age_ms = if cmd.is_global_target() {
                                MAX_GLOBAL_CMD_AGE_MS
                            } else {
                                MAX_MOTION_CMD_AGE_MS
                            };
                            if cmd.is_steering() && age_ms > max_motion_age_ms {
                                let label = cmd.short_label();
                                debug!(req_id = ev.req_id, age_ms, cmd = %label, "Dropped stale steering command");
                                if let Some(st) = req_states.get_mut(&ev.req_id) {
                                    st.saw_any_command = true;
                                }
                                let mut g = inner.lock().await;
                                g.telemetry.dropped_stale_req += 1;
                                g.telemetry.update_tick(ev.tick_id, |t| {
                                    if t.status == StreamingTickStatus::Inflight {
                                        t.status = StreamingTickStatus::Superseded;
                                    }
                                    t.error = Some(format!("运动指令已过期（{age_ms} ms），已丢弃: {label}"));
                                });
                                continue;
                            }

                            // No robot link: never move, never commit to a goal, and say so once.
                            if !conn_ok && cmd.requires_robot() {
                                let label = cmd.short_label();
                                last_err_str = Some(ERR_OFFLINE_MOTION.into());
                                let mut ack_pending_id = 0u64;
                                let mut notice = None;
                                if let Some(st) = req_states.get_mut(&ev.req_id) {
                                    st.saw_any_command = true;
                                    ack_pending_id = std::mem::take(&mut st.pending_max_id);
                                    let first = !std::mem::replace(&mut st.offline_rejected, true);
                                    if first && st.had_pending_user {
                                        notice = Some(st.reply_priority());
                                    }
                                }
                                if ack_pending_id > 0 {
                                    inner.lock().await.telemetry.ack_pending_up_to(ack_pending_id);
                                }
                                let said = match notice {
                                    Some(priority) => {
                                        submit_speech(&speech, &inner, ev.tick_id, OFFLINE_NOTICE, priority).await
                                    }
                                    None => false,
                                };
                                if said {
                                    if let Some(st) = req_states.get_mut(&ev.req_id) {
                                        st.spoke_this_tick = true;
                                    }
                                }
                                let now_t = now_ms();
                                let mut g = inner.lock().await;
                                if said {
                                    g.telemetry.push_dialog(
                                        now_t,
                                        "assistant",
                                        Some(robot_name.clone()),
                                        OFFLINE_NOTICE,
                                        "stream",
                                        false,
                                    );
                                    g.telemetry.push_message(now_t, "stream", "user", "say", OFFLINE_NOTICE);
                                }
                                g.last_error = last_err_str.clone();
                                g.telemetry.update_tick(ev.tick_id, |t| {
                                    if t.status == StreamingTickStatus::Inflight {
                                        t.status = StreamingTickStatus::Error;
                                    }
                                    t.error = Some(match t.error.take() {
                                        Some(prev) if prev.starts_with(ERR_OFFLINE_MOTION) => format!("{prev} | {label}"),
                                        _ => format!("{ERR_OFFLINE_MOTION}: {label}"),
                                    });
                                });
                                continue;
                            }

                            // Discrete command deduplication window
                            if let Some(key) = cmd.dedupe_key() {
                                let win_ms = if matches!(cmd, StreamCommand::Gesture { .. }) {
                                    GESTURE_DEDUPE_MS
                                } else {
                                    DISCRETE_DEDUPE_MS
                                };
                                if let Some(&prev) = last_dedupe.get(&key) {
                                    if prev.elapsed() < Duration::from_millis(win_ms) {
                                        inner.lock().await.telemetry.deduped_commands += 1;
                                        continue;
                                    }
                                }
                                last_dedupe.insert(key, Instant::now());
                            }

                            consecutive_errors = 0;
                            consecutive_empty = 0;
                            // A disconnect error stays up until the link is back (see the ticker).
                            if !is_disconnect_error(last_err_str.as_deref()) {
                                last_err_str = None;
                            }
                            let mut ack_pending_id = 0u64;
                            if let Some(st) = req_states.get_mut(&ev.req_id) {
                                st.saw_any_command = true;
                                if st.pending_max_id > 0 {
                                    ack_pending_id = st.pending_max_id;
                                    st.pending_max_id = 0;
                                }
                            }
                            if ack_pending_id > 0 {
                                inner.lock().await.telemetry.ack_pending_up_to(ack_pending_id);
                            }
                            // While driving, a `w` would stall the next frame and a `k` right after
                            // this tick's own `d` / `h` adds nothing: skip both.
                            let redundant = match &cmd {
                                StreamCommand::Wait { .. } => phase == StreamingPhase::Running,
                                StreamCommand::Keep => req_states
                                    .get(&ev.req_id)
                                    .is_some_and(|st| st.wrote_motion_this_tick),
                                _ => false,
                            };
                            if redundant {
                                debug!(cmd = %cmd.short_label(), "Skipped redundant streaming command");
                                inner.lock().await.telemetry.deduped_commands += 1;
                                continue;
                            }
                            if cmd.is_global_target() && cfg.control_mode == "local" {
                                let label = cmd.short_label();
                                debug!(cmd = %label, "Ignored global target command in local velocity mode");
                                let mut g = inner.lock().await;
                                g.telemetry.dropped_invalid += 1;
                                g.telemetry.update_tick(ev.tick_id, |t| {
                                    if t.invalid_lines.len() < 4 {
                                        t.invalid_lines.push(format!("{label} (当前为局部速度模式)"));
                                    }
                                });
                                continue;
                            }
                            let dispatch_t0 = Instant::now();
                            let mut label = cmd.short_label();
                            let is_mut = cmd.is_state_mutating();

                            // Track stuck repetition on non-keep commands
                            if let Some(sig) = cmd.stuck_signature() {
                                if last_stuck_sig.as_deref() == Some(sig.as_str()) {
                                    stuck_count += 1;
                                } else {
                                    last_stuck_sig = Some(sig);
                                    stuck_count = 1;
                                }
                                let odom_now = core
                                    .streaming_telemetry_snapshot()
                                    .await
                                    .get("odom_dist_m")
                                    .and_then(Value::as_f64)
                                    .unwrap_or(0.0);
                                let delta_cm = last_odom_dist_m
                                    .map(|p| ((odom_now - p).abs() * 100.0).round() as i64)
                                    .unwrap_or(0);
                                if delta_cm > STUCK_ODOM_EPS_CM {
                                    stuck_count = 1;
                                    last_odom_dist_m = Some(odom_now);
                                } else if stuck_count >= STUCK_REPEAT_THRESHOLD {
                                    escalate_next_tick = true;
                                    stuck_count = 0;
                                    inner.lock().await.telemetry.stuck_escalations += 1;
                                }
                            }

                            let ttl = Duration::from_millis(cfg.lease_ttl_ms.clamp(300, 3000));
                            let head_nudge_ttl = ttl.min(Duration::from_millis(450));
                            let rpc_timeout = Duration::from_millis(DISCRETE_RPC_TIMEOUT_MS);
                            let mut executed = true;
                            match &cmd {
                                StreamCommand::Go { x, y, yaw_deg } => {
                                    let (ox, oy, _) = core.odom_xy_yaw().await;
                                    let dx = (*x as f64) - ox;
                                    let dy = (*y as f64) - oy;
                                    let raw_dist = dx.hypot(dy);
                                    let (tx, ty, dist) = if raw_dist > MAX_GLOBAL_STEP_M {
                                        let r = MAX_GLOBAL_STEP_M / raw_dist;
                                        (ox + dx * r, oy + dy * r, MAX_GLOBAL_STEP_M)
                                    } else {
                                        (*x as f64, *y as f64, raw_dist)
                                    };
                                    let wp_ttl_ms = ((dist / 0.15) * 1000.0 + 3000.0)
                                        .clamp(3500.0, 12_000.0)
                                        as u64;
                                    current_axes.forward = 0.0;
                                    current_axes.turn = 0.0;
                                    current_axes.gimbal_yaw = 0.0;
                                    last_motion_was_global = true;
                                    reverse_guard.reset();
                                    reverse_blocked_hint = false;
                                    if let Some(st) = req_states.get_mut(&ev.req_id) {
                                        st.wrote_motion_this_tick = true;
                                        st.drove_this_tick = true;
                                    }
                                    executed = core
                                        .apply_stream_lease(StreamMotionLease {
                                            task_id: task_id.clone(),
                                            body_epoch: ev.body_epoch,
                                            task_epoch,
                                            forward: 0.0,
                                            turn: 0.0,
                                            gimbal_yaw: 0.0,
                                            pitch: current_axes.pitch,
                                            speed_scale: cfg.speed_scale,
                                            expires_at: Instant::now() + Duration::from_millis(wp_ttl_ms),
                                            ramp_down_ms: cfg.ramp_down_ms,
                                            target: Some(StreamOdomTarget::Waypoint {
                                                x: tx,
                                                y: ty,
                                                yaw_deg: yaw_deg.map(|d| d as f64),
                                                pos_reached: false,
                                            }),
                                        })
                                        .await;
                                }
                                StreamCommand::Face { yaw_deg } => {
                                    current_axes.forward = 0.0;
                                    current_axes.turn = 0.0;
                                    current_axes.gimbal_yaw = 0.0;
                                    last_motion_was_global = true;
                                    reverse_guard.reset();
                                    reverse_blocked_hint = false;
                                    if let Some(st) = req_states.get_mut(&ev.req_id) {
                                        st.wrote_motion_this_tick = true;
                                        st.drove_this_tick = true;
                                    }
                                    executed = core
                                        .apply_stream_lease(StreamMotionLease {
                                            task_id: task_id.clone(),
                                            body_epoch: ev.body_epoch,
                                            task_epoch,
                                            forward: 0.0,
                                            turn: 0.0,
                                            gimbal_yaw: 0.0,
                                            pitch: current_axes.pitch,
                                            speed_scale: cfg.speed_scale,
                                            expires_at: Instant::now() + Duration::from_millis(5000),
                                            ramp_down_ms: cfg.ramp_down_ms,
                                            target: Some(StreamOdomTarget::Heading {
                                                yaw_deg: *yaw_deg as f64,
                                            }),
                                        })
                                        .await;
                                }
                                StreamCommand::MoveRel { dist_m, turn_deg } => {
                                    let anchor = req_states
                                        .get(&ev.req_id)
                                        .and_then(|st| st.capture_pose);
                                    let (ax, ay, ayaw_rad) = if let Some(p) = anchor {
                                        (p.x_m as f64, p.y_m as f64, (p.yaw_deg as f64).to_radians())
                                    } else {
                                        core.odom_xy_yaw().await
                                    };
                                    // `turn_deg` is right-positive (`-left / +right`); odom yaw is CCW/left.
                                    let target_yaw_rad = ayaw_rad - (*turn_deg as f64).to_radians();
                                    let target_yaw_deg = wrap_deg_180(target_yaw_rad.to_degrees()) as f64;
                                    let dist = (*dist_m as f64).clamp(-2.0, 4.0);
                                    let (target, wp_ttl_ms, resolved) = if dist.abs() < 0.05 {
                                        (
                                            StreamOdomTarget::Heading {
                                                yaw_deg: target_yaw_deg,
                                            },
                                            5000u64,
                                            format!("face {target_yaw_deg:.0}"),
                                        )
                                    } else {
                                        let tx = ax + dist * target_yaw_rad.cos();
                                        let ty = ay + dist * target_yaw_rad.sin();
                                        let ttl_ms = ((dist.abs() / 0.15) * 1000.0 + 3000.0)
                                            .clamp(3500.0, 12_000.0)
                                            as u64;
                                        (
                                            StreamOdomTarget::Waypoint {
                                                x: tx,
                                                y: ty,
                                                yaw_deg: None,
                                                pos_reached: false,
                                            },
                                            ttl_ms,
                                            format!("go {tx:.2} {ty:.2}"),
                                        )
                                    };
                                    label = format!("{label} -> {resolved}");
                                    current_axes.forward = 0.0;
                                    current_axes.turn = 0.0;
                                    current_axes.gimbal_yaw = 0.0;
                                    last_motion_was_global = true;
                                    reverse_guard.reset();
                                    reverse_blocked_hint = false;
                                    if let Some(st) = req_states.get_mut(&ev.req_id) {
                                        st.wrote_motion_this_tick = true;
                                        st.drove_this_tick = true;
                                    }
                                    executed = core
                                        .apply_stream_lease(StreamMotionLease {
                                            task_id: task_id.clone(),
                                            body_epoch: ev.body_epoch,
                                            task_epoch,
                                            forward: 0.0,
                                            turn: 0.0,
                                            gimbal_yaw: 0.0,
                                            pitch: current_axes.pitch,
                                            speed_scale: cfg.speed_scale,
                                            expires_at: Instant::now() + Duration::from_millis(wp_ttl_ms),
                                            ramp_down_ms: cfg.ramp_down_ms,
                                            target: Some(target),
                                        })
                                        .await;
                                }
                                StreamCommand::Drive {
                                    forward,
                                    turn,
                                    gimbal_yaw,
                                    pitch,
                                } => {
                                    last_motion_was_global = false;
                                    let is_reverse = *forward < -0.05;
                                    if is_reverse {
                                        let (ox, oy, oyaw) = core.odom_xy_yaw().await;
                                        if let Err(reason) =
                                            reverse_guard.try_reverse(Instant::now(), ox, oy, oyaw)
                                        {
                                            current_axes = ActiveAxes::default();
                                            core.clear_stream_lease(false).await;
                                            reverse_blocked_hint = true;
                                            if let Some(st) = req_states.get_mut(&ev.req_id) {
                                                st.wrote_motion_this_tick = true;
                                            }
                                            let mut g = inner.lock().await;
                                            g.telemetry.dropped_invalid += 1;
                                            g.telemetry.update_tick(ev.tick_id, |t| {
                                                if t.invalid_lines.len() < 4 {
                                                    t.invalid_lines.push(format!("{label} ({reason})"));
                                                }
                                            });
                                            continue;
                                        }
                                    } else if *forward > 0.05 || turn.abs() > 0.25 {
                                        reverse_guard.reset();
                                        reverse_blocked_hint = false;
                                    }
                                    let eff_forward = if is_reverse {
                                        forward.max(-MAX_REVERSE_SPEED)
                                    } else {
                                        *forward
                                    };
                                    current_axes.forward = eff_forward;
                                    current_axes.turn = *turn;
                                    let driving = eff_forward.abs() > 0.05 || turn.abs() > 0.05;
                                    // Chassis-first steering (`BENI-54`): never latch an older
                                    // `gimbal_yaw`, and ignore trailing `g` while actively driving
                                    // or turning so the head stays aligned with the body.
                                    current_axes.gimbal_yaw =
                                        if driving { 0.0 } else { gimbal_yaw.unwrap_or(0.0) };
                                    if let Some(p) = pitch {
                                        current_axes.pitch = *p;
                                    }
                                    if let Some(st) = req_states.get_mut(&ev.req_id) {
                                        st.wrote_motion_this_tick = true;
                                        if driving {
                                            st.drove_this_tick = true;
                                        }
                                    }
                                    let lease_ttl = if is_reverse {
                                        ttl.min(Duration::from_millis(MAX_REVERSE_PULSE_TTL_MS))
                                    } else if !driving && current_axes.gimbal_yaw.abs() > 0.05 {
                                        head_nudge_ttl
                                    } else {
                                        ttl
                                    };
                                    executed = core
                                        .apply_stream_lease(StreamMotionLease {
                                            task_id: task_id.clone(),
                                            body_epoch: ev.body_epoch,
                                            task_epoch,
                                            forward: current_axes.forward,
                                            turn: current_axes.turn,
                                            gimbal_yaw: current_axes.gimbal_yaw,
                                            pitch: current_axes.pitch,
                                            speed_scale: cfg.speed_scale,
                                            expires_at: Instant::now() + lease_ttl,
                                            ramp_down_ms: cfg.ramp_down_ms,
                                            target: None,
                                        })
                                        .await;
                                }
                                StreamCommand::Head { gimbal_yaw, pitch } => {
                                    last_motion_was_global = false;
                                    let driving = (current_axes.forward.abs() > 0.05
                                        || current_axes.turn.abs() > 0.05)
                                        && core.has_active_stream_motion();
                                    if !driving {
                                        current_axes.forward = 0.0;
                                        current_axes.turn = 0.0;
                                    }
                                    current_axes.gimbal_yaw = if driving { 0.0 } else { *gimbal_yaw };
                                    current_axes.pitch = *pitch;
                                    if let Some(st) = req_states.get_mut(&ev.req_id) {
                                        st.wrote_motion_this_tick = true;
                                    }
                                    let lease_ttl = if !driving && current_axes.gimbal_yaw.abs() > 0.05 {
                                        head_nudge_ttl
                                    } else {
                                        ttl
                                    };
                                    executed = core
                                        .apply_stream_lease(StreamMotionLease {
                                            task_id: task_id.clone(),
                                            body_epoch: ev.body_epoch,
                                            task_epoch,
                                            forward: current_axes.forward,
                                            turn: current_axes.turn,
                                            gimbal_yaw: current_axes.gimbal_yaw,
                                            pitch: current_axes.pitch,
                                            speed_scale: cfg.speed_scale,
                                            expires_at: Instant::now() + lease_ttl,
                                            ramp_down_ms: cfg.ramp_down_ms,
                                            target: None,
                                        })
                                        .await;
                                }
                                StreamCommand::Keep => {
                                    // `k` renews the active lease (preserving any global odom target);
                                    // never keeps spinning the head.
                                    current_axes.gimbal_yaw = 0.0;
                                    if phase == StreamingPhase::Running {
                                        let keeping_reverse = !last_motion_was_global
                                            && current_axes.forward < -0.05;
                                        let keep_ttl = if keeping_reverse {
                                            let (ox, oy, oyaw) = core.odom_xy_yaw().await;
                                            if let Err(reason) = reverse_guard
                                                .try_reverse(Instant::now(), ox, oy, oyaw)
                                            {
                                                current_axes = ActiveAxes::default();
                                                core.clear_stream_lease(false).await;
                                                reverse_blocked_hint = true;
                                                let mut g = inner.lock().await;
                                                g.telemetry.dropped_invalid += 1;
                                                g.telemetry.update_tick(ev.tick_id, |t| {
                                                    if t.invalid_lines.len() < 4 {
                                                        t.invalid_lines
                                                            .push(format!("{label} ({reason})"));
                                                    }
                                                });
                                                continue;
                                            }
                                            ttl.min(Duration::from_millis(MAX_REVERSE_PULSE_TTL_MS))
                                        } else {
                                            ttl
                                        };
                                        let renewed = core
                                            .renew_stream_lease_if_active(
                                                &task_id,
                                                ev.body_epoch,
                                                task_epoch,
                                                keep_ttl,
                                                Duration::from_millis(4000),
                                            )
                                            .await;
                                        if !renewed
                                            && (!last_motion_was_global
                                                || current_axes.forward.abs() > 0.02
                                                || current_axes.turn.abs() > 0.02)
                                        {
                                            executed = core
                                                .apply_stream_lease(StreamMotionLease {
                                                    task_id: task_id.clone(),
                                                    body_epoch: ev.body_epoch,
                                                    task_epoch,
                                                    forward: current_axes.forward,
                                                    turn: current_axes.turn,
                                                    gimbal_yaw: 0.0,
                                                    pitch: current_axes.pitch,
                                                    speed_scale: cfg.speed_scale,
                                                    expires_at: Instant::now() + keep_ttl,
                                                    ramp_down_ms: cfg.ramp_down_ms,
                                                    target: None,
                                                })
                                                .await;
                                        }
                                    }
                                }
                                StreamCommand::Stop => {
                                    current_axes = ActiveAxes::default();
                                    last_motion_was_global = false;
                                    reverse_guard.reset();
                                    reverse_blocked_hint = false;
                                    core.clear_stream_lease(false).await;
                                }
                                StreamCommand::Stand => {
                                    current_axes = ActiveAxes::default();
                                    last_motion_was_global = false;
                                    reverse_guard.reset();
                                    reverse_blocked_hint = false;
                                    core.clear_stream_lease(true).await;
                                    let _ = tokio::time::timeout(rpc_timeout, core.stand_or_sit(true)).await;
                                }
                                StreamCommand::Sit => {
                                    current_axes = ActiveAxes::default();
                                    last_motion_was_global = false;
                                    reverse_guard.reset();
                                    reverse_blocked_hint = false;
                                    core.clear_stream_lease(true).await;
                                    let _ = tokio::time::timeout(rpc_timeout, core.stand_or_sit(false)).await;
                                }
                                StreamCommand::Gesture { kind } => {
                                    let drove = req_states
                                        .get(&ev.req_id)
                                        .is_some_and(|st| st.drove_this_tick);
                                    if drove {
                                        debug!(gesture = %kind, "Skipping gesture paired with moving drive in same tick");
                                        inner.lock().await.telemetry.deduped_commands += 1;
                                        continue;
                                    }
                                    current_axes = ActiveAxes::default();
                                    last_motion_was_global = false;
                                    core.trigger_gesture_curve(kind, 1100).await;
                                }
                                StreamCommand::Led { preset } => {
                                    core.set_led_auto_preset(preset).await;
                                }
                                StreamCommand::Track { id, start } => {
                                    current_axes = ActiveAxes::default();
                                    last_motion_was_global = false;
                                    core.clear_stream_lease(true).await;
                                    let _ = tokio::time::timeout(
                                        rpc_timeout,
                                        core.set_tracking_ex(id.unwrap_or(255), *start, None, None, None),
                                    )
                                    .await;
                                }
                                StreamCommand::Wait { ms } => {
                                    wait_until =
                                        Some(Instant::now() + Duration::from_millis((*ms).min(MAX_WAIT_MS)));
                                }
                                StreamCommand::Say { text } => {
                                    let clean = text.trim();
                                    let st = req_states.get(&ev.req_id);
                                    // Answering the user cuts in; unprompted chatter only when quiet.
                                    let priority = match st {
                                        Some(st) if st.had_pending_user => st.reply_priority(),
                                        _ => SpeechPriority::Ambient,
                                    };
                                    let said = if st.is_some_and(|st| st.offline_rejected) {
                                        // Having just refused to move, don't also announce "on my way".
                                        note_speech_dropped(&inner, ev.tick_id, "offline", clean).await;
                                        false
                                    } else {
                                        submit_speech(&speech, &inner, ev.tick_id, clean, priority).await
                                    };
                                    if !said {
                                        // Never spoken, so it must not show up in DIALOG / PREV as said.
                                        continue;
                                    }
                                    if let Some(st) = req_states.get_mut(&ev.req_id) {
                                        st.spoke_this_tick = true;
                                    }
                                    let now_t = now_ms();
                                    let mut g = inner.lock().await;
                                    g.telemetry.push_dialog(
                                        now_t,
                                        "assistant",
                                        Some(robot_name.clone()),
                                        clean,
                                        "stream",
                                        false,
                                    );
                                    g.telemetry.push_message(now_t, "stream", "user", "say", clean);
                                    g.telemetry.update_tick(ev.tick_id, |t| {
                                        t.spoken = Some(clean.to_string());
                                    });
                                }
                                StreamCommand::Goal { text: next_goal } => {
                                    let now_t = now_ms();
                                    if let Some(gl) = next_goal.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                                        if goal.as_deref() != Some(gl) {
                                            goal_started_ms = Some(now_t);
                                        }
                                        goal = Some(gl.to_string());
                                        reverse_guard.reset();
                                        reverse_blocked_hint = false;
                                        mode = StreamingMode::Continuous;
                                        phase = StreamingPhase::Running;
                                        last_dispatch_at = None;
                                        core.set_stream_task_goal(Some(&task_id)).await;
                                        let mut g = inner.lock().await;
                                        g.goal = goal.clone();
                                        g.phase = phase;
                                        g.telemetry.push_memory(now_t, "goal", gl);
                                        g.telemetry.push_message(now_t, "stream", "user", "goal", gl);
                                    } else {
                                        goal = None;
                                        goal_started_ms = None;
                                        reverse_guard.reset();
                                        reverse_blocked_hint = false;
                                        current_axes = ActiveAxes::default();
                                        core.clear_stream_lease(false).await;
                                        core.set_stream_task_goal(None).await;
                                        if cfg.continuous_watch {
                                            phase = StreamingPhase::Watching;
                                            mode = StreamingMode::Continuous;
                                        } else {
                                            final_phase = StreamingPhase::Idle;
                                            should_break = true;
                                        }
                                        let mut g = inner.lock().await;
                                        g.goal = None;
                                        g.phase = phase;
                                    }
                                }
                                StreamCommand::Note { text } => {
                                    let clean = text.trim();
                                    if !clean.is_empty() {
                                        let now_t = now_ms();
                                        let kept = inner
                                            .lock()
                                            .await
                                            .telemetry
                                            .push_memory(now_t, "obs", clean);
                                        if kept {
                                            inner.lock().await.telemetry.push_message(
                                                now_t,
                                                "stream",
                                                "memory",
                                                "stream.note",
                                                clean,
                                            );
                                        }
                                    }
                                }
                                StreamCommand::Ask { text } => {
                                    let q = if text.is_empty() {
                                        "需要确认下一步怎么做".to_string()
                                    } else {
                                        text.clone()
                                    };
                                    current_axes = ActiveAxes::default();
                                    core.clear_stream_lease(false).await;
                                    phase = StreamingPhase::Asking;
                                    flush_others = true;
                                    flush_self = true;
                                    let (already_spoke, priority) = speech_turn(req_states.get(&ev.req_id));
                                    let said = !already_spoke
                                        && submit_speech(&speech, &inner, ev.tick_id, &q, priority).await;
                                    let now_t = now_ms();
                                    {
                                        let mut g = inner.lock().await;
                                        g.phase = phase;
                                        g.pending_question = Some(q.clone());
                                        if said {
                                            g.telemetry.push_dialog(
                                                now_t,
                                                "assistant",
                                                Some(robot_name.clone()),
                                                &q,
                                                "stream",
                                                false,
                                            );
                                        }
                                        g.telemetry.push_memory(now_t, "event", format!("提问: {q}"));
                                        g.telemetry.push_message(now_t, "stream", "user", "stream.ask", &q);
                                    }
                                    core.emit_event(
                                        "stream.ask",
                                        None,
                                        EventLevel::Wake,
                                        SupersededByRule::Never,
                                        Some("stream.ask".into()),
                                        Some("beni-streaming".into()),
                                        json!({ "task_id": task_id, "goal": goal.clone().unwrap_or_default(), "question": q }),
                                        None,
                                    )
                                    .await;
                                }
                                StreamCommand::Done { text } => {
                                    let summary = if text.is_empty() {
                                        "已完成".to_string()
                                    } else {
                                        text.clone()
                                    };
                                    let finished_goal = goal.take().unwrap_or_default();
                                    goal_started_ms = None;
                                    reverse_guard.reset();
                                    reverse_blocked_hint = false;
                                    current_axes = ActiveAxes::default();
                                    core.clear_stream_lease(false).await;
                                    core.set_stream_task_goal(None).await;
                                    flush_self = true;
                                    let (already_spoke, priority) = speech_turn(req_states.get(&ev.req_id));
                                    let said = !already_spoke
                                        && !text.trim().is_empty()
                                        && submit_speech(&speech, &inner, ev.tick_id, &summary, priority).await;
                                    let now_t = now_ms();
                                    {
                                        let mut g = inner.lock().await;
                                        g.goal = None;
                                        g.last_result = Some(summary.clone());
                                        if said {
                                            g.telemetry.push_dialog(
                                                now_t,
                                                "assistant",
                                                Some(robot_name.clone()),
                                                &summary,
                                                "stream",
                                                false,
                                            );
                                        }
                                        g.telemetry.push_memory(now_t, "done", &summary);
                                        g.telemetry.push_message(now_t, "stream", "user", "stream.done", &summary);
                                    }
                                    core.emit_event(
                                        "stream.done",
                                        None,
                                        EventLevel::Wake,
                                        SupersededByRule::Never,
                                        Some("stream.result".into()),
                                        Some("beni-streaming".into()),
                                        json!({ "task_id": task_id, "goal": finished_goal, "summary": summary }),
                                        None,
                                    )
                                    .await;
                                    if cfg.continuous_watch && cfg.enabled {
                                        phase = StreamingPhase::Watching;
                                        mode = StreamingMode::Continuous;
                                        flush_others = true;
                                    } else {
                                        final_phase = StreamingPhase::Idle;
                                        final_note = Some(summary);
                                        should_break = true;
                                    }
                                }
                                StreamCommand::Fail { text } => {
                                    let reason = if text.is_empty() {
                                        "无法继续执行".to_string()
                                    } else {
                                        text.clone()
                                    };
                                    let failed_goal = goal.take().unwrap_or_default();
                                    goal_started_ms = None;
                                    reverse_guard.reset();
                                    reverse_blocked_hint = false;
                                    current_axes = ActiveAxes::default();
                                    core.clear_stream_lease(false).await;
                                    core.set_stream_task_goal(None).await;
                                    flush_self = true;
                                    let (already_spoke, priority) = speech_turn(req_states.get(&ev.req_id));
                                    let said = !already_spoke
                                        && submit_speech(&speech, &inner, ev.tick_id, &reason, priority).await;
                                    let now_t = now_ms();
                                    {
                                        let mut g = inner.lock().await;
                                        g.goal = None;
                                        g.last_result = Some(reason.clone());
                                        if said {
                                            g.telemetry.push_dialog(
                                                now_t,
                                                "assistant",
                                                Some(robot_name.clone()),
                                                &reason,
                                                "stream",
                                                false,
                                            );
                                        }
                                        g.telemetry.push_memory(now_t, "error", &reason);
                                        g.telemetry.push_message(now_t, "stream", "user", "stream.fail", &reason);
                                    }
                                    core.emit_event(
                                        "stream.fail",
                                        None,
                                        EventLevel::Wake,
                                        SupersededByRule::Never,
                                        Some("stream.result".into()),
                                        Some("beni-streaming".into()),
                                        json!({ "task_id": task_id, "goal": failed_goal, "reason": reason }),
                                        None,
                                    )
                                    .await;
                                    if cfg.continuous_watch && cfg.enabled {
                                        phase = StreamingPhase::Watching;
                                        mode = StreamingMode::Continuous;
                                        flush_others = true;
                                    } else {
                                        final_phase = StreamingPhase::Idle;
                                        final_note = Some(reason);
                                        should_break = true;
                                    }
                                }
                            }

                            if !executed {
                                inner.lock().await.telemetry.dropped_stale_epoch += 1;
                                break;
                            }

                            let d_ms = dispatch_t0.elapsed().as_millis() as u64;
                            last_cmd_str = Some(label.clone());
                            history.push(label);
                            if history.len() > 40 {
                                history.drain(..20);
                            }

                            let sample_opt = if let Some(st) = req_states.get_mut(&ev.req_id) {
                                st.dispatch_ms = d_ms;
                                if !st.recorded_sample {
                                    st.recorded_sample = true;
                                    Some(StageTimingSample {
                                        observe_ms: ev.observe_ms,
                                        transport_ms: st.transport_ms,
                                        ttft_ms: st.ttft_ms,
                                        line_ms: st.first_line_ms,
                                        dispatch_ms: d_ms,
                                        tick_ms: ev.started_at.elapsed().as_millis() as u64,
                                    })
                                } else {
                                    None
                                }
                            } else {
                                None
                            };

                            let lease_snap = core.stream_lease_snapshot().await;
                            let now_t = now_ms();
                            {
                                let mut g = inner.lock().await;
                                g.telemetry.commands_executed += 1;
                                g.last_command = last_cmd_str.clone();
                                g.last_error = last_err_str.clone();
                                g.lease = lease_snap;
                                if let Some(ref lbl) = last_cmd_str {
                                    let lbl_c = lbl.clone();
                                    let samp_c = sample_opt.clone();
                                    g.telemetry.update_tick(ev.tick_id, |t| {
                                        t.status = StreamingTickStatus::Executed;
                                        t.commands.push(lbl_c);
                                        if let Some(s) = samp_c {
                                            t.timing = s;
                                        }
                                    });
                                }
                                if let Some(sample) = sample_opt {
                                    g.telemetry.record_sample(&task_id, ev.req_id, sample, now_t);
                                }
                            }

                            if is_mut {
                                flush_others = true;
                            }
                            if should_break || !matches!(phase, StreamingPhase::Running | StreamingPhase::Watching) {
                                break;
                            }
                        }
                    }
                }

                if flush_others {
                    // Every other in-flight request saw the pre-mutation state: abort them. This
                    // request keeps streaming its remaining lines (`goal …` then `up`, `d …`)
                    // unless it just ended the goal, and it is never recreated or counted twice.
                    let drop_self = flush_self || finished || should_break;
                    inflight.retain(|r| {
                        if r.req_id == ev.req_id && !drop_self {
                            return true;
                        }
                        r.handle.abort();
                        false
                    });
                    req_states.retain(|&id, _| id == ev.req_id && !drop_self);
                    flushed_newer = (ev.req_id, next_req_id);
                    if drop_self {
                        latest_executed_req_id =
                            latest_executed_req_id.max(ev.req_id.saturating_add(1));
                    }
                    last_dispatched_seq = None;
                    let now_t = now_ms();
                    let mut g = inner.lock().await;
                    if drop_self {
                        g.telemetry.update_tick(ev.tick_id, |t| {
                            if t.finished_ms.is_none() {
                                t.finished_ms = Some(now_t);
                                t.timing.tick_ms = ev.started_at.elapsed().as_millis() as u64;
                            }
                        });
                    }
                    g.telemetry.mark_all_inflight_superseded(&task_id, now_t);
                } else if finished {
                    inflight.retain(|r| r.req_id != ev.req_id);
                    let now_t = now_ms();
                    let total_ms = ev.started_at.elapsed().as_millis() as u64;
                    if let Some(done_st) = req_states.remove(&ev.req_id) {
                        if !done_st.saw_any_command && ev.req_id >= latest_executed_req_id {
                            consecutive_empty += 1;
                            let warn_msg = if done_st.finish_reason.as_deref() == Some("length") {
                                Some("模型返回空内容（思考耗尽 max_tokens），建议将思考深度设为 none".to_string())
                            } else if consecutive_empty >= 2 {
                                Some("模型连续返回空内容，请检查模型或将思考深度设为 none".to_string())
                            } else {
                                None
                            };
                            let mut g = inner.lock().await;
                            g.telemetry.update_tick(ev.tick_id, |t| {
                                t.status = StreamingTickStatus::Empty;
                                t.finished_ms = Some(now_t);
                                t.timing.tick_ms = total_ms;
                                if let Some(ref m) = warn_msg {
                                    t.error = Some(m.clone());
                                }
                            });
                            if let Some(msg) = warn_msg {
                                warn!(task_id = %task_id, req_id = ev.req_id, finish_reason = ?done_st.finish_reason, "{msg}");
                                last_err_str = Some(msg.clone());
                                g.last_error = Some(msg);
                            }
                        } else {
                            inner.lock().await.telemetry.update_tick(ev.tick_id, |t| {
                                t.finished_ms = Some(now_t);
                                if t.timing.tick_ms == 0 {
                                    t.timing.tick_ms = total_ms;
                                }
                                // Every line was deduped / skipped: nothing actually ran.
                                if t.status == StreamingTickStatus::Inflight {
                                    t.status = StreamingTickStatus::Empty;
                                }
                            });
                        }
                    }
                }

                if should_break {
                    break;
                }
                if mode == StreamingMode::Once
                    && finished
                    && matches!(phase, StreamingPhase::Running | StreamingPhase::Watching)
                {
                    if cfg.continuous_watch && cfg.enabled && goal.is_none() {
                        mode = StreamingMode::Continuous;
                        phase = StreamingPhase::Watching;
                    } else {
                        final_phase = StreamingPhase::Idle;
                        final_note = last_cmd_str.clone();
                        break;
                    }
                }

                if broadcast_due(
                    finished || flush_others || phase != StreamingPhase::Running,
                    &mut last_broadcast_at,
                ) {
                    let lease_snap = core.stream_lease_snapshot().await;
                    let snap = {
                        let mut g = inner.lock().await;
                        g.phase = phase;
                        g.goal = goal.clone();
                        g.mode = Some(mode);
                        g.last_command = last_cmd_str.clone();
                        g.last_error = last_err_str.clone();
                        g.inflight = inflight.len();
                        g.lease_active = core.has_active_stream_motion();
                        g.lease = lease_snap;
                        let now_t = now_ms();
                        let preview = build_user_prompt(
                            mode_label_for(phase, mode),
                            goal.as_deref(),
                            context.as_deref(),
                            &last_telem_line,
                            &history,
                            &g.telemetry.memory_entries(),
                            &g.telemetry.dialog_entries(),
                            &g.telemetry.pending_user_entries(),
                            &speech.snapshot(),
                            &[],
                            true,
                            1,
                            now_t,
                        );
                        g.telemetry.set_context_preview(
                            None,
                            preview,
                            goal.clone(),
                            fold_recent_history(&history, 12),
                        );
                        g.snapshot_locked(now_t)
                    };
                    last_broadcast_live_hz = snap.stats.live_hz;
                    core.broadcast_ws(json!({ "type": "streaming", "data": snap }));
                }
            }

            _ = ticker.tick() => {
                // Stop gracefully if a real hardware fault occurs.
                let body_mode = core.body_mode().await;
                if body_mode == BodyMode::Fault {
                    flush_inflight(&mut inflight, &mut req_states);
                    core.clear_stream_lease(true).await;
                    let reason = "检测到硬件故障 (FAULT)，已停止流式任务".to_string();
                    core.emit_event(
                        "stream.fail",
                        None,
                        EventLevel::Wake,
                        SupersededByRule::Never,
                        Some("stream.result".into()),
                        Some("beni-streaming".into()),
                        json!({ "task_id": task_id, "goal": goal, "reason": reason }),
                        None,
                    )
                    .await;
                    final_phase = StreamingPhase::Idle;
                    final_note = Some(reason);
                    silence_on_exit = true;
                    break;
                }

                // A goal cannot outlive the robot link: with no frames coming the loop would
                // otherwise sit in `running` forever, silently.
                let conn_ok = !require_connected || core.is_connected().await;
                if !conn_ok && phase == StreamingPhase::Running {
                    let cfg_now = inner.lock().await.config.clone();
                    let keep_watching = cfg_now.continuous_watch && cfg_now.enabled;
                    flush_inflight(&mut inflight, &mut req_states);
                    latest_executed_req_id = next_req_id;
                    task_epoch += 1;
                    goal = None;
                    context = None;
                    mode = StreamingMode::Continuous;
                    current_axes = ActiveAxes::default();
                    core.clear_stream_lease(false).await;
                    core.set_stream_task_goal(None).await;
                    last_err_str = Some(ERR_LINK_LOST.into());
                    phase = if keep_watching {
                        StreamingPhase::Watching
                    } else {
                        StreamingPhase::Idle
                    };
                    let snap = {
                        let now_t = now_ms();
                        let mut g = inner.lock().await;
                        g.phase = phase;
                        g.goal = None;
                        g.mode = Some(mode);
                        g.task_epoch = task_epoch;
                        g.inflight = 0;
                        g.lease = None;
                        g.lease_active = false;
                        g.last_error = last_err_str.clone();
                        g.telemetry.mark_all_inflight_superseded(&task_id, now_t);
                        g.telemetry.push_memory(now_t, "error", ERR_LINK_LOST);
                        g.telemetry.push_message(now_t, "system", "stream", "stop", ERR_LINK_LOST);
                        g.snapshot_locked(now_t)
                    };
                    core.broadcast_ws(json!({ "type": "streaming", "data": snap }));
                    if !keep_watching {
                        final_phase = StreamingPhase::Idle;
                        final_note = Some(ERR_LINK_LOST.into());
                        break;
                    }
                    continue;
                }
                if conn_ok && is_disconnect_error(last_err_str.as_deref()) {
                    last_err_str = None;
                    let snap = {
                        let mut g = inner.lock().await;
                        if is_disconnect_error(g.last_error.as_deref()) {
                            g.last_error = None;
                        }
                        g.snapshot_locked(now_ms())
                    };
                    core.broadcast_ws(json!({ "type": "streaming", "data": snap }));
                }

                let (voice_seq_now, user_speaking_now) = voice_state.snapshot();
                let voice_woke = voice_seq_now != last_seen_voice_seq || user_speaking_now;
                if change_gate.is_paused() && voice_woke {
                    last_dispatch_at = None;
                }

                // Heartbeat: push speech transitions as they happen, and keep refreshing while
                // anything is live so a stale `live_hz` decays to 0 instead of sticking.
                let speech_phase = speech.snapshot().phase;
                let speech_changed =
                    std::mem::replace(&mut last_speech_phase, speech_phase) != speech_phase;
                let heartbeat_due = last_broadcast_at.elapsed()
                    >= Duration::from_millis(HEARTBEAT_BROADCAST_MS)
                    && (phase == StreamingPhase::Running
                        || last_broadcast_live_hz > 0.0
                        || speech_phase != SpeechPhase::Idle
                        || change_gate.is_paused());
                if speech_changed || heartbeat_due {
                    let lease_snap = core.stream_lease_snapshot().await;
                    let snap = {
                        let mut g = inner.lock().await;
                        g.lease_active = core.has_active_stream_motion();
                        g.lease = lease_snap;
                        let gp = GateParams {
                            enabled: g.config.change_gate_enabled,
                            sensitivity: ChangeGateSensitivity::parse(&g.config.change_gate_sensitivity),
                            heartbeat_ms: g.config.change_gate_heartbeat_ms,
                        };
                        g.gate = change_gate.snapshot(
                            Instant::now(),
                            gp,
                            g.telemetry.frames_skipped_unchanged,
                        );
                        g.snapshot_locked(now_ms())
                    };
                    last_broadcast_at = Instant::now();
                    last_broadcast_live_hz = snap.stats.live_hz;
                    core.broadcast_ws(json!({ "type": "streaming", "data": snap }));
                }

                if !matches!(phase, StreamingPhase::Running | StreamingPhase::Watching) {
                    continue;
                }
                let pending_snapshot = inner.lock().await.telemetry.pending_user_entries();
                let has_pending = !pending_snapshot.is_empty();
                if !has_pending {
                    if let Some(until) = wait_until {
                        if Instant::now() < until {
                            continue;
                        }
                        wait_until = None;
                    }
                } else {
                    wait_until = None;
                }

                let cfg: StreamingConfig = inner.lock().await.config.clone();
                if !cfg.enabled {
                    flush_inflight(&mut inflight, &mut req_states);
                    core.clear_stream_lease(false).await;
                    final_phase = StreamingPhase::Idle;
                    final_note = Some("流式模式已关闭".into());
                    silence_on_exit = true;
                    break;
                }

                // Prune completed join handles
                inflight.retain(|r| !r.handle.is_finished());

                let max_depth = if mode == StreamingMode::Once || phase == StreamingPhase::Watching || has_pending {
                    1
                } else {
                    cfg.pipeline_depth.clamp(1, 3) as usize
                };
                if inflight.len() >= max_depth {
                    continue;
                }
                // Wait briefly when an in-flight request is already streaming commands (`s` before
                // `go`/`mv`) so the next tick does not snapshot half-applied `lease=none` state (`BENI-56`).
                if !has_pending
                    && inflight.iter().any(|r| {
                        req_states
                            .get(&r.req_id)
                            .is_some_and(|st| st.saw_any_command)
                    })
                {
                    continue;
                }
                if mode == StreamingMode::Once && once_dispatched {
                    continue;
                }
                if !has_pending {
                    let cadence = if phase == StreamingPhase::Watching {
                        Duration::from_millis(cfg.watch_tick_ms.clamp(1000, 15_000))
                    } else {
                        Duration::from_millis(cfg.target_tick_ms.clamp(120, 3000))
                    };
                    if let Some(prev_at) = last_dispatch_at {
                        if prev_at.elapsed() < cadence {
                            continue;
                        }
                    }
                }

                let observe_t0 = Instant::now();
                let now = now_ms();
                let maybe_frame = core.video_decoder.latest_frame(VideoTrackKind::Main).await;
                let fresh_frame = match maybe_frame {
                    Some(f) if now.saturating_sub(f.decoded_ms) <= cfg.max_frame_age_ms.max(500) => {
                        Some(f)
                    }
                    _ => {
                        if !preview_requested && core.is_connected().await {
                            preview_requested = true;
                            let _ = core.ensure_main_preview_v1().await;
                        }
                        None
                    }
                };
                if fresh_frame.is_none() && !has_pending {
                    continue;
                }
                if let Some(ref f) = fresh_frame {
                    if !has_pending
                        && !voice_woke
                        && last_dispatched_seq == Some(f.seq)
                        && (!inflight.is_empty() || phase == StreamingPhase::Watching)
                    {
                        continue;
                    }
                }
                let telem = core.streaming_telemetry_snapshot().await;
                let odom_dist = telem.get("odom_dist_m").and_then(Value::as_f64).unwrap_or(0.0);
                let odom_delta_cm = last_odom_dist_m
                    .map(|p| ((odom_dist - p).abs() * 100.0).round() as i64)
                    .unwrap_or(0);
                if last_odom_dist_m.is_none() {
                    last_odom_dist_m = Some(odom_dist);
                }

                let telem_connected = telem
                    .get("connected")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let live_pose_fallback = telem_connected.then(|| FramePose {
                    x_m: telem.get("odom_x").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                    y_m: telem.get("odom_y").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                    yaw_deg: telem.get("odom_yaw_deg").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                    gimbal_deg: telem
                        .get("gimbal_rel_deg")
                        .and_then(Value::as_f64)
                        .map(|v| v as f32)
                        .unwrap_or_else(|| {
                            telem.get("gimbal_01deg").and_then(Value::as_i64).unwrap_or(0) as f32 / 10.0
                        }),
                    pitch_deg: telem.get("pitch_01deg").and_then(Value::as_i64).unwrap_or(0) as f32 / 10.0,
                    velocity_cms: telem.get("velocity_cms").and_then(Value::as_i64).unwrap_or(0) as i32,
                });
                let latest_meta = fresh_frame.as_ref().map(|f| FrameMeta {
                    seq: f.seq,
                    wall_ms: f.decoded_ms,
                    pose: f.pose.or(live_pose_fallback),
                });

                // Perceptual visual + voice change gate (`BENI-52`): skip uploading unchanged scenes
                // when voice/user state is also quiet and no motion lease is actively steering.
                let gate_params = GateParams {
                    enabled: cfg.change_gate_enabled,
                    sensitivity: ChangeGateSensitivity::parse(&cfg.change_gate_sensitivity),
                    heartbeat_ms: cfg.change_gate_heartbeat_ms,
                };
                let (v_seq, v_speaking) = voice_state.snapshot();
                last_seen_voice_seq = v_seq;
                let signals = SceneSignals {
                    pose: latest_meta.and_then(|m| m.pose).or(live_pose_fallback),
                    obstacle_cm: telem.get("obstacle_cm").and_then(Value::as_u64),
                    is_locked: telem.get("is_locked").and_then(Value::as_u64).unwrap_or(1),
                    targets: extract_target_sigs(&telem),
                    voice_seq: v_seq,
                    user_speaking: v_speaking,
                };
                let was_paused = change_gate.is_paused();
                let motion_lease_active = core.has_active_stream_motion();
                let eval_now = Instant::now();
                let decision = change_gate.evaluate_and_record(
                    eval_now,
                    gate_params,
                    fresh_frame.as_ref().map(|f| f.bytes.as_slice()),
                    signals,
                    has_pending,
                    mode == StreamingMode::Once,
                    motion_lease_active,
                );
                if !decision.allow {
                    last_dispatch_at = Some(eval_now);
                    let snap_opt = {
                        let mut g = inner.lock().await;
                        g.telemetry.frames_skipped_unchanged += 1;
                        g.gate = change_gate.snapshot(
                            eval_now,
                            gate_params,
                            g.telemetry.frames_skipped_unchanged,
                        );
                        if !was_paused {
                            Some(g.snapshot_locked(now_ms()))
                        } else {
                            None
                        }
                    };
                    if let Some(snap) = snap_opt {
                        last_broadcast_at = eval_now;
                        last_broadcast_live_hz = snap.stats.live_hz;
                        core.broadcast_ws(json!({ "type": "streaming", "data": snap }));
                    }
                    continue;
                }

                let mut frames: Vec<Arc<Vec<u8>>> = Vec::with_capacity(2);
                let mut frame_metas: Vec<FrameMeta> = Vec::with_capacity(2);
                let mut used_dual = false;
                let (frame_seq, frame_age_opt, primary_frame_bytes) = if let Some(ref f) = fresh_frame {
                    let cur_meta = latest_meta.unwrap_or(FrameMeta {
                        seq: f.seq,
                        wall_ms: f.decoded_ms,
                        pose: f.pose.or(live_pose_fallback),
                    });
                    if cfg.dual_frame && phase == StreamingPhase::Running {
                        if let Some((pseq, ref pbytes, pmeta)) = prev_frame {
                            if pseq != f.seq {
                                frames.push(pbytes.clone());
                                frame_metas.push(pmeta);
                                used_dual = true;
                            }
                        }
                    }
                    frames.push(f.bytes.clone());
                    frame_metas.push(cur_meta);
                    prev_frame = Some((f.seq, f.bytes.clone(), cur_meta));
                    (f.seq, Some(now.saturating_sub(f.decoded_ms)), Some(f.bytes.clone()))
                } else {
                    (0, None, None)
                };
                let image_count = frames.len() as u8;

                let speech_snap = speech.snapshot();
                let telem_line = format_telemetry_line(
                    &telem,
                    frame_age_opt,
                    odom_delta_cm,
                    &speech_snap,
                    !require_connected,
                );
                last_telem_line = telem_line.clone();
                let effort = if escalate_next_tick {
                    if cfg.reasoning_effort == "none" {
                        "low".to_string()
                    } else {
                        "medium".to_string()
                    }
                } else {
                    cfg.reasoning_effort.clone()
                };
                let max_tokens = match effort.as_str() {
                    "none" if has_pending => 320,
                    "none" => 112,
                    "minimal" | "low" => 1536,
                    _ => 2048,
                };
                let was_escalated = escalate_next_tick;
                let include_history = !escalate_next_tick;
                escalate_next_tick = false;

                let (memory_snap, dialog_snap) = {
                    let g = inner.lock().await;
                    (g.telemetry.memory_entries(), g.telemetry.dialog_entries())
                };
                let goal_for_prompt = goal.as_ref().map(|g| {
                    let age_s = goal_started_ms.map(|ts| now.saturating_sub(ts) / 1000).unwrap_or(0);
                    if age_s >= 5 {
                        format!("{g} (started {age_s}s ago)")
                    } else {
                        g.clone()
                    }
                });
                let effective_ctx = if std::mem::take(&mut reverse_blocked_hint) {
                    match context.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        Some(base) => Some(format!("{base} | {REVERSE_BLOCKED_CTX}")),
                        None => Some(REVERSE_BLOCKED_CTX.to_string()),
                    }
                } else {
                    context.clone()
                };
                let user_text = build_user_prompt(
                    mode_label_for(phase, mode),
                    goal_for_prompt.as_deref(),
                    effective_ctx.as_deref(),
                    &telem_line,
                    &history,
                    &memory_snap,
                    &dialog_snap,
                    &pending_snapshot,
                    &speech_snap,
                    &frame_metas,
                    include_history,
                    image_count,
                    now,
                );
                let pending_max_id = pending_snapshot.iter().map(|d| d.id).max().unwrap_or(0);
                let observe_ms = observe_t0.elapsed().as_millis() as u64;

                let req_id = next_req_id;
                next_req_id += 1;
                let body_epoch = core.body_epoch();
                let cur_task_epoch = task_epoch;
                let started_at = Instant::now();
                last_dispatch_at = Some(started_at);
                if frame_seq > 0 {
                    last_dispatched_seq = Some(frame_seq);
                }
                if mode == StreamingMode::Once {
                    once_dispatched = true;
                }
                {
                    let st = req_states.entry(req_id).or_default();
                    st.pending_max_id = pending_max_id;
                    st.had_pending_user = pending_max_id > 0;
                    st.capture_pose = latest_meta.and_then(|m| m.pose);
                }

                let started_ms = now_ms();
                let tick_id = {
                    let mut g = inner.lock().await;
                    g.telemetry.ticks_dispatched += 1;
                    g.gate = change_gate.snapshot(
                        started_at,
                        gate_params,
                        g.telemetry.frames_skipped_unchanged,
                    );
                    g.telemetry.set_context_preview(
                        Some(system_prompt.clone()),
                        user_text.clone(),
                        goal.clone(),
                        fold_recent_history(&history, 12),
                    );
                    g.telemetry.start_tick(
                        StreamingTickRecord {
                            id: 0,
                            req_id,
                            task_id: task_id.clone(),
                            frame_seq,
                            started_ms,
                            finished_ms: None,
                            status: StreamingTickStatus::Inflight,
                            provider: cfg.provider.clone(),
                            model: cfg.model.clone(),
                            reasoning_effort: effort.clone(),
                            escalated: was_escalated,
                            dual_frame: used_dual,
                            telemetry_line: telem_line.clone(),
                            user_prompt: user_text.clone(),
                            image_count,
                            frame_metas: frame_metas.clone(),
                            spoken: None,
                            speech_dropped: None,
                            raw_output: String::new(),
                            commands: Vec::new(),
                            invalid_lines: Vec::new(),
                            finish_reason: None,
                            error: None,
                            timing: StageTimingSample {
                                observe_ms,
                                ..Default::default()
                            },
                            has_frame: primary_frame_bytes.is_some(),
                        },
                        primary_frame_bytes,
                    )
                };

                let req = VisionStreamRequest {
                    req_id,
                    provider: cfg.provider.clone(),
                    model: cfg.model.clone(),
                    reasoning_effort: effort,
                    system: system_prompt.clone(),
                    user_text,
                    frames,
                    max_tokens,
                };
                let brain_c = brain.clone();
                let ev_tx_c = ev_tx.clone();
                let handle = tokio::spawn(async move {
                    match brain_c.stream(req).await {
                        Ok(mut rx) => {
                            while let Some(item) = rx.recv().await {
                                match item {
                                    Ok(StreamDelta::Connected) => {
                                        let _ = ev_tx_c.send(RequestEvent {
                                            req_id,
                                            tick_id,
                                            body_epoch,
                                            task_epoch: cur_task_epoch,
                                            started_at,
                                            observe_ms,
                                            kind: RequestEventKind::Connected,
                                        });
                                    }
                                    Ok(StreamDelta::Text(chunk)) => {
                                        if ev_tx_c
                                            .send(RequestEvent {
                                                req_id,
                                                tick_id,
                                                body_epoch,
                                                task_epoch: cur_task_epoch,
                                                started_at,
                                                observe_ms,
                                                kind: RequestEventKind::Chunk(chunk),
                                            })
                                            .is_err()
                                        {
                                            return;
                                        }
                                    }
                                    Ok(StreamDelta::FinishReason(reason)) => {
                                        let _ = ev_tx_c.send(RequestEvent {
                                            req_id,
                                            tick_id,
                                            body_epoch,
                                            task_epoch: cur_task_epoch,
                                            started_at,
                                            observe_ms,
                                            kind: RequestEventKind::FinishReason(reason),
                                        });
                                    }
                                    Err(err) => {
                                        let _ = ev_tx_c.send(RequestEvent {
                                            req_id,
                                            tick_id,
                                            body_epoch,
                                            task_epoch: cur_task_epoch,
                                            started_at,
                                            observe_ms,
                                            kind: RequestEventKind::Error(err.to_string()),
                                        });
                                        return;
                                    }
                                }
                            }
                            let _ = ev_tx_c.send(RequestEvent {
                                req_id,
                                tick_id,
                                body_epoch,
                                task_epoch: cur_task_epoch,
                                started_at,
                                observe_ms,
                                kind: RequestEventKind::Finished,
                            });
                        }
                        Err(err) => {
                            let _ = ev_tx_c.send(RequestEvent {
                                req_id,
                                tick_id,
                                body_epoch,
                                task_epoch: cur_task_epoch,
                                started_at,
                                observe_ms,
                                kind: RequestEventKind::Error(err.to_string()),
                            });
                        }
                    }
                });
                inflight.push(InFlightReq { req_id, handle });

                let lease_snap = core.stream_lease_snapshot().await;
                let snap = {
                    let mut g = inner.lock().await;
                    g.phase = phase;
                    g.goal = goal.clone();
                    g.last_command = last_cmd_str.clone();
                    g.last_error = last_err_str.clone();
                    g.inflight = inflight.len();
                    g.lease_active = core.has_active_stream_motion();
                    g.lease = lease_snap;
                    g.snapshot_locked(now_ms())
                };
                last_broadcast_at = Instant::now();
                last_broadcast_live_hz = snap.stats.live_hz;
                core.broadcast_ws(json!({ "type": "streaming", "data": snap }));
            }
        }
    }

    // There is no per-task speech worker to leak: the coordinator holds at most one sentence.
    // A hard stop empties it; a natural finish lets Beni complete its last words.
    if silence_on_exit {
        speech.cancel_all();
        let _ = core.audio.cancel(None).await;
    }
    flush_inflight(&mut inflight, &mut req_states);
    core.set_stream_task_goal(None).await;
    let now_t = now_ms();
    let snap = {
        let mut g = inner.lock().await;
        g.telemetry.mark_all_inflight_superseded(&task_id, now_t);
        if g.active_task_id.as_deref() == Some(task_id.as_str()) {
            g.active_task_id = None;
            g.ctrl_tx = None;
            g.task_handle = None;
            g.phase = final_phase;
            g.inflight = 0;
            g.lease_active = core.has_active_stream_motion();
            g.lease = None;
            g.pending_question = None;
            g.yield_source = None;
            if let Some(note) = final_note {
                g.last_result = Some(note);
            }
        }
        g.snapshot_locked(now_t)
    };
    core.broadcast_ws(json!({ "type": "streaming", "data": snap }));
    info!(task_id = %task_id, "Streaming task ended");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reverse_guard_allows_brief_step_back_and_blocks_long_blind_reverse() {
        let mut g = ReverseGuard::default();
        let t0 = Instant::now();
        assert!(g.try_reverse(t0, 0.0, 0.0, 0.0).is_ok());
        assert!(g.try_reverse(t0 + Duration::from_millis(800), -0.35, 0.0, 0.0).is_ok());
        // Distance >= 0.55 m triggers block.
        assert!(g.try_reverse(t0 + Duration::from_millis(1400), -0.60, 0.0, 0.0).is_err());

        // Turning >= 45 deg resets the streak so a fresh brief step-back is allowed.
        assert!(g
            .try_reverse(t0 + Duration::from_millis(1500), -0.60, 0.0, 60f64.to_radians())
            .is_ok());
        // Time >= 2.2 s without much movement also triggers block.
        assert!(g
            .try_reverse(t0 + Duration::from_millis(3800), -0.62, 0.0, 60f64.to_radians())
            .is_err());
        // Idle gap >= 3.5 s resets the streak.
        assert!(g
            .try_reverse(t0 + Duration::from_millis(5200), -0.62, 0.0, 60f64.to_radians())
            .is_ok());
    }
}
