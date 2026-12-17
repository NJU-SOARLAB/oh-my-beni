//! Overlapped multi-frame streaming visual-motor pipeline.
//!
//! Keeps up to `pipeline_depth` (`1..=3`) vision requests in flight, executes parsed lines
//! strictly in-order on a single consumer with newer-wins preemption (`req_id` + `(body_epoch,
//! task_epoch)`), renews velocity leases ONLY on fresh valid model output lines, and emits
//! bidirectional `BodyEvent` updates to DSH (`stream.done`, `stream.ask`, `stream.fail`,
//! `stream.note`, `stream.yielded`).

use super::commands::{ParseOutcome, StreamCommand, StreamCommandParser};
use super::prompt::{build_user_prompt, format_telemetry_line, load_system_prompt};
use super::providers::{StreamDelta, VisionStreamBrain, VisionStreamRequest};
use super::telemetry::{StageTimingSample, StreamingTickRecord, StreamingTickStatus};
use super::{now_ms, StreamingConfig, StreamingInner, StreamingMode, StreamingPhase};
use crate::core::{BeniCore, StreamMotionLease, StreamingGateState};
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
const STUCK_REPEAT_THRESHOLD: usize = 5;
const STUCK_ODOM_EPS_CM: i64 = 3;

#[derive(Debug)]
pub(crate) enum TaskControl {
    Tell {
        message: String,
        replace_goal: bool,
    },
    SoftPause,
    SoftResume,
    Yield {
        source: String,
    },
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
struct PerReqState {
    parser: StreamCommandParser,
    transport_ms: u64,
    ttft_ms: u64,
    first_line_ms: u64,
    dispatch_ms: u64,
    recorded_sample: bool,
    saw_any_command: bool,
    finish_reason: Option<String>,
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
    task_id: String,
    mut goal: String,
    mode: StreamingMode,
    mut context: Option<String>,
    mut ctrl_rx: mpsc::UnboundedReceiver<TaskControl>,
) {
    let system_prompt = load_system_prompt();
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<RequestEvent>();
    let mut inflight: Vec<InFlightReq> = Vec::new();
    let mut req_states: HashMap<u64, PerReqState> = HashMap::new();
    let mut next_req_id: u64 = 1;
    let mut latest_executed_req_id: u64 = 0;
    let mut task_epoch: u64 = 1;
    let mut current_axes = ActiveAxes::default();
    let mut last_dedupe: HashMap<String, Instant> = HashMap::new();
    let mut history: Vec<String> = Vec::new();
    let mut recent_tells: Vec<String> = Vec::new();
    let mut prev_frame: Option<(u64, Arc<Vec<u8>>)> = None;
    let mut last_dispatched_seq: Option<u64> = None;
    let mut last_dispatch_at: Option<Instant> = None;
    let mut last_odom_dist_m: Option<f64> = None;
    let mut last_stuck_sig: Option<String> = None;
    let mut stuck_count: usize = 0;
    let mut escalate_next_tick = false;
    let mut wait_until: Option<Instant> = None;
    let mut phase = StreamingPhase::Running;
    let mut last_broadcast_at = Instant::now() - Duration::from_secs(1);
    let mut once_dispatched = false;
    let mut preview_requested = false;
    let mut consecutive_errors: u32 = 0;
    let mut consecutive_empty: u32 = 0;

    core.set_stream_gate(StreamingGateState::Open, true).await;
    core.set_stream_task_goal(Some(&task_id)).await;

    let mut broadcast_status = |force: bool,
                                phase_now: StreamingPhase,
                                goal_now: &str,
                                last_cmd: Option<String>,
                                last_err: Option<String>,
                                active_inflight: usize,
                                lease_active: bool| {
        let now = Instant::now();
        if !force && now.duration_since(last_broadcast_at) < Duration::from_millis(180) {
            return None;
        }
        last_broadcast_at = now;
        Some((
            phase_now,
            goal_now.to_string(),
            last_cmd,
            last_err,
            active_inflight,
            lease_active,
        ))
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

    info!(task_id = %task_id, goal = %goal, mode = ?mode, "Streaming task started");
    let mut ticker = tokio::time::interval(Duration::from_millis(25));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut last_cmd_str: Option<String> = None;
    let mut last_err_str: Option<String> = None;
    let mut final_phase = StreamingPhase::Idle;
    let mut final_note: Option<String> = None;

    loop {
        tokio::select! {
            biased;

            Some(ctrl) = ctrl_rx.recv() => {
                match ctrl {
                    TaskControl::Tell { message, replace_goal } => {
                        let msg = message.trim().to_string();
                        if !msg.is_empty() {
                            if replace_goal {
                                goal = msg.clone();
                                context = None;
                            } else {
                                recent_tells.push(msg.clone());
                                if recent_tells.len() > 6 {
                                    recent_tells.remove(0);
                                }
                            }
                            task_epoch += 1;
                            latest_executed_req_id = next_req_id;
                            flush_inflight(&mut inflight, &mut req_states);
                            stuck_count = 0;
                            last_stuck_sig = None;
                            wait_until = None;
                            last_dispatch_at = None;
                            last_dispatched_seq = None;
                            if matches!(phase, StreamingPhase::Asking | StreamingPhase::SoftPaused | StreamingPhase::Yielded) {
                                phase = StreamingPhase::Running;
                                core.set_stream_gate(StreamingGateState::Open, true).await;
                            }
                            if mode == StreamingMode::Once {
                                once_dispatched = false;
                            }
                            let snap = {
                                let now_t = now_ms();
                                let mut g = inner.lock().await;
                                g.phase = phase;
                                g.goal = Some(goal.clone());
                                g.task_epoch = task_epoch;
                                g.inflight = 0;
                                g.pending_question = None;
                                g.telemetry.mark_all_inflight_superseded(&task_id, now_t);
                                g.telemetry.push_message(
                                    now_t,
                                    "dsh",
                                    "stream",
                                    if replace_goal { "replace_goal" } else { "tell" },
                                    msg,
                                );
                                g.snapshot_locked(now_t)
                            };
                            core.broadcast_ws(json!({ "type": "streaming", "data": snap }));
                        }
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
                            phase = StreamingPhase::Running;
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
                                    "dsh",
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
                    TaskControl::Stop { reason, emit_event } => {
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
                if ev.task_epoch != task_epoch || ev.body_epoch != current_body_epoch || phase != StreamingPhase::Running {
                    if !matches!(ev.kind, RequestEventKind::Finished) {
                        inner.lock().await.telemetry.dropped_stale_epoch += 1;
                    }
                    if matches!(ev.kind, RequestEventKind::Finished) {
                        inflight.retain(|r| r.req_id != ev.req_id);
                        req_states.remove(&ev.req_id);
                    }
                    continue;
                }
                if ev.req_id < latest_executed_req_id {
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
                        core.emit_event(
                            "stream.fail",
                            None,
                            EventLevel::Wake,
                            SupersededByRule::Never,
                            Some("stream.result".into()),
                            Some("beni-streaming".into()),
                            json!({ "task_id": task_id, "goal": goal, "reason": err }),
                            None,
                        )
                        .await;
                        inner.lock().await.telemetry.push_message(
                            now_ms(),
                            "stream",
                            "dsh",
                            "stream.fail",
                            &err,
                        );
                        final_phase = StreamingPhase::Idle;
                        final_note = Some(err);
                        break;
                    }
                    continue;
                }

                let mut should_break = false;
                let mut flush_others = false;
                let cfg = inner.lock().await.config.clone();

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

                            // Discrete command deduplication window
                            if let Some(key) = cmd.dedupe_key() {
                                if let Some(&prev) = last_dedupe.get(&key) {
                                    if prev.elapsed() < Duration::from_millis(DISCRETE_DEDUPE_MS) {
                                        inner.lock().await.telemetry.deduped_commands += 1;
                                        continue;
                                    }
                                }
                                last_dedupe.insert(key, Instant::now());
                            }

                            consecutive_errors = 0;
                            consecutive_empty = 0;
                            last_err_str = None;
                            if let Some(st) = req_states.get_mut(&ev.req_id) {
                                st.saw_any_command = true;
                            }
                            let dispatch_t0 = Instant::now();
                            let label = cmd.short_label();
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
                            let mut executed = true;
                            match &cmd {
                                StreamCommand::Drive {
                                    forward,
                                    turn,
                                    gimbal_yaw,
                                    pitch,
                                } => {
                                    current_axes.forward = *forward;
                                    current_axes.turn = *turn;
                                    if let Some(g) = gimbal_yaw {
                                        current_axes.gimbal_yaw = *g;
                                    }
                                    if let Some(p) = pitch {
                                        current_axes.pitch = *p;
                                    }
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
                                            expires_at: Instant::now() + ttl,
                                            ramp_down_ms: cfg.ramp_down_ms,
                                        })
                                        .await;
                                }
                                StreamCommand::Head { gimbal_yaw, pitch } => {
                                    current_axes.gimbal_yaw = *gimbal_yaw;
                                    current_axes.pitch = *pitch;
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
                                            expires_at: Instant::now() + ttl,
                                            ramp_down_ms: cfg.ramp_down_ms,
                                        })
                                        .await;
                                }
                                StreamCommand::Keep => {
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
                                            expires_at: Instant::now() + ttl,
                                            ramp_down_ms: cfg.ramp_down_ms,
                                        })
                                        .await;
                                }
                                StreamCommand::Stop => {
                                    current_axes = ActiveAxes::default();
                                    core.clear_stream_lease(false).await;
                                }
                                StreamCommand::Stand => {
                                    current_axes = ActiveAxes::default();
                                    core.clear_stream_lease(true).await;
                                    let _ = core.stand_or_sit(true).await;
                                }
                                StreamCommand::Sit => {
                                    current_axes = ActiveAxes::default();
                                    core.clear_stream_lease(true).await;
                                    let _ = core.stand_or_sit(false).await;
                                }
                                StreamCommand::Gesture { kind } => {
                                    current_axes = ActiveAxes::default();
                                    core.trigger_gesture_curve(kind, 1100).await;
                                }
                                StreamCommand::Led { preset } => {
                                    core.set_led_auto_preset(preset).await;
                                }
                                StreamCommand::Track { id, start } => {
                                    current_axes = ActiveAxes::default();
                                    core.clear_stream_lease(true).await;
                                    let _ = core
                                        .set_tracking_ex(id.unwrap_or(255), *start, None, None, None)
                                        .await;
                                }
                                StreamCommand::Wait { ms } => {
                                    wait_until = Some(Instant::now() + Duration::from_millis(*ms));
                                }
                                StreamCommand::Note { text } => {
                                    if !text.is_empty() {
                                        inner.lock().await.telemetry.push_message(
                                            now_ms(),
                                            "stream",
                                            "dsh",
                                            "stream.note",
                                            text,
                                        );
                                        core.emit_event(
                                            "stream.note",
                                            None,
                                            EventLevel::Ambient,
                                            SupersededByRule::NewerSameKey,
                                            Some("stream.note".into()),
                                            Some("beni-streaming".into()),
                                            json!({ "task_id": task_id, "text": text }),
                                            None,
                                        )
                                        .await;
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
                                    {
                                        let mut g = inner.lock().await;
                                        g.phase = phase;
                                        g.pending_question = Some(q.clone());
                                        g.telemetry.push_message(
                                            now_ms(),
                                            "stream",
                                            "dsh",
                                            "stream.ask",
                                            &q,
                                        );
                                    }
                                    core.emit_event(
                                        "stream.ask",
                                        None,
                                        EventLevel::Wake,
                                        SupersededByRule::Never,
                                        Some("stream.ask".into()),
                                        Some("beni-streaming".into()),
                                        json!({ "task_id": task_id, "goal": goal, "question": q }),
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
                                    current_axes = ActiveAxes::default();
                                    core.clear_stream_lease(false).await;
                                    inner.lock().await.telemetry.push_message(
                                        now_ms(),
                                        "stream",
                                        "dsh",
                                        "stream.done",
                                        &summary,
                                    );
                                    core.emit_event(
                                        "stream.done",
                                        None,
                                        EventLevel::Wake,
                                        SupersededByRule::Never,
                                        Some("stream.result".into()),
                                        Some("beni-streaming".into()),
                                        json!({ "task_id": task_id, "goal": goal, "summary": summary }),
                                        None,
                                    )
                                    .await;
                                    final_phase = StreamingPhase::Idle;
                                    final_note = Some(summary);
                                    should_break = true;
                                }
                                StreamCommand::Fail { text } => {
                                    let reason = if text.is_empty() {
                                        "无法继续执行".to_string()
                                    } else {
                                        text.clone()
                                    };
                                    current_axes = ActiveAxes::default();
                                    core.clear_stream_lease(false).await;
                                    inner.lock().await.telemetry.push_message(
                                        now_ms(),
                                        "stream",
                                        "dsh",
                                        "stream.fail",
                                        &reason,
                                    );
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
                                    should_break = true;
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
                                g.last_error = None;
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
                                    g.telemetry.record_sample(ev.req_id, sample, now_t);
                                }
                            }

                            if is_mut {
                                flush_others = true;
                            }
                            if should_break || phase != StreamingPhase::Running {
                                break;
                            }
                        }
                    }
                }

                if flush_others {
                    flush_inflight(&mut inflight, &mut req_states);
                    last_dispatched_seq = None;
                    let now_t = now_ms();
                    let mut g = inner.lock().await;
                    g.telemetry.update_tick(ev.tick_id, |t| {
                        if t.finished_ms.is_none() {
                            t.finished_ms = Some(now_t);
                            t.timing.tick_ms = ev.started_at.elapsed().as_millis() as u64;
                        }
                    });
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
                            });
                        }
                    }
                }

                if should_break {
                    break;
                }
                if mode == StreamingMode::Once && finished && phase == StreamingPhase::Running {
                    // Single-shot mode completes cleanly after executing the first response.
                    final_phase = StreamingPhase::Idle;
                    final_note = last_cmd_str.clone();
                    break;
                }

                if let Some((ph, gl, lc, le, inf, la)) = broadcast_status(
                    finished || flush_others || phase != StreamingPhase::Running,
                    phase,
                    &goal,
                    last_cmd_str.clone(),
                    last_err_str.clone(),
                    inflight.len(),
                    core.has_active_stream_motion(),
                ) {
                    let lease_snap = core.stream_lease_snapshot().await;
                    let snap = {
                        let mut g = inner.lock().await;
                        g.phase = ph;
                        g.goal = Some(gl);
                        g.last_command = lc;
                        g.last_error = le;
                        g.inflight = inf;
                        g.lease_active = la;
                        g.lease = lease_snap;
                        g.snapshot_locked(now_ms())
                    };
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
                    break;
                }

                if phase != StreamingPhase::Running {
                    continue;
                }
                if let Some(until) = wait_until {
                    if Instant::now() < until {
                        continue;
                    }
                    wait_until = None;
                }

                let cfg: StreamingConfig = inner.lock().await.config.clone();
                if !cfg.enabled {
                    flush_inflight(&mut inflight, &mut req_states);
                    core.clear_stream_lease(false).await;
                    final_phase = StreamingPhase::Idle;
                    final_note = Some("流式模式已关闭".into());
                    break;
                }

                // Prune completed join handles
                inflight.retain(|r| !r.handle.is_finished());

                let max_depth = match mode {
                    StreamingMode::Once => 1,
                    StreamingMode::Continuous => cfg.pipeline_depth.clamp(1, 3) as usize,
                };
                if inflight.len() >= max_depth {
                    continue;
                }
                if mode == StreamingMode::Once && once_dispatched {
                    continue;
                }
                let cadence = Duration::from_millis(cfg.target_tick_ms.clamp(120, 3000));
                if let Some(prev_at) = last_dispatch_at {
                    if prev_at.elapsed() < cadence {
                        continue;
                    }
                }

                let observe_t0 = Instant::now();
                let Some(frame) = core.video_decoder.latest_frame(VideoTrackKind::Main).await else {
                    if !preview_requested && core.is_connected().await {
                        preview_requested = true;
                        let _ = core.ensure_main_preview_v1().await;
                    }
                    continue;
                };
                let now = now_ms();
                let frame_age_ms = now.saturating_sub(frame.decoded_ms);
                if frame_age_ms > cfg.max_frame_age_ms.max(500) {
                    if !preview_requested && core.is_connected().await {
                        preview_requested = true;
                        let _ = core.ensure_main_preview_v1().await;
                    }
                    // Allow dispatching once even if the only cached frame is slightly older only in `once`? No, wait for fresh frame unless already dispatched.
                    continue;
                }
                if last_dispatched_seq == Some(frame.seq) && !inflight.is_empty() {
                    // Wait for a newer decoded frame while another request is already in flight.
                    continue;
                }
                let telem = core.streaming_telemetry_snapshot().await;
                let odom_dist = telem.get("odom_dist_m").and_then(Value::as_f64).unwrap_or(0.0);
                let odom_delta_cm = last_odom_dist_m
                    .map(|p| ((odom_dist - p).abs() * 100.0).round() as i64)
                    .unwrap_or(0);
                if last_odom_dist_m.is_none() {
                    last_odom_dist_m = Some(odom_dist);
                }

                let mut frames: Vec<Arc<Vec<u8>>> = Vec::with_capacity(2);
                let mut used_dual = false;
                if cfg.dual_frame {
                    if let Some((pseq, ref pbytes)) = prev_frame {
                        if pseq != frame.seq {
                            frames.push(pbytes.clone());
                            used_dual = true;
                        }
                    }
                }
                frames.push(frame.bytes.clone());
                prev_frame = Some((frame.seq, frame.bytes.clone()));

                let telem_line = format_telemetry_line(&telem, frame_age_ms, odom_delta_cm);
                let effort = if escalate_next_tick {
                    if cfg.reasoning_effort == "none" {
                        "low".to_string()
                    } else {
                        "medium".to_string()
                    }
                } else {
                    cfg.reasoning_effort.clone()
                };
                // Reasoning models (e.g. deepseek-flash) count `reasoning_content` inside `max_tokens`;
                // keep `none` tight at 96 tokens and allocate generous headroom when thinking is enabled.
                let max_tokens = match effort.as_str() {
                    "none" => 96,
                    "minimal" | "low" => 1536,
                    _ => 2048,
                };
                let was_escalated = escalate_next_tick;
                let include_history = !escalate_next_tick;
                escalate_next_tick = false;

                let user_text = build_user_prompt(
                    &goal,
                    match mode {
                        StreamingMode::Once => "once",
                        StreamingMode::Continuous => "continuous",
                    },
                    context.as_deref(),
                    &telem_line,
                    &history,
                    &recent_tells,
                    include_history,
                    used_dual,
                );
                let observe_ms = observe_t0.elapsed().as_millis() as u64;

                let req_id = next_req_id;
                next_req_id += 1;
                let body_epoch = core.body_epoch();
                let cur_task_epoch = task_epoch;
                let started_at = Instant::now();
                last_dispatch_at = Some(started_at);
                last_dispatched_seq = Some(frame.seq);
                if mode == StreamingMode::Once {
                    once_dispatched = true;
                }

                let started_ms = now_ms();
                let tick_id = {
                    let mut g = inner.lock().await;
                    g.telemetry.ticks_dispatched += 1;
                    g.telemetry.start_tick(
                        StreamingTickRecord {
                            id: 0,
                            req_id,
                            task_id: task_id.clone(),
                            frame_seq: frame.seq,
                            started_ms,
                            finished_ms: None,
                            status: StreamingTickStatus::Inflight,
                            provider: cfg.provider.clone(),
                            model: cfg.model.clone(),
                            reasoning_effort: effort.clone(),
                            escalated: was_escalated,
                            dual_frame: used_dual,
                            telemetry_line: telem_line.clone(),
                            raw_output: String::new(),
                            commands: Vec::new(),
                            invalid_lines: Vec::new(),
                            finish_reason: None,
                            error: None,
                            timing: StageTimingSample {
                                observe_ms,
                                ..Default::default()
                            },
                            has_frame: true,
                        },
                        Some(frame.bytes.clone()),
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
                if let Some((ph, gl, lc, le, inf, la)) = broadcast_status(
                    true,
                    phase,
                    &goal,
                    last_cmd_str.clone(),
                    last_err_str.clone(),
                    inflight.len(),
                    core.has_active_stream_motion(),
                ) {
                    let snap = {
                        let mut g = inner.lock().await;
                        g.phase = ph;
                        g.goal = Some(gl);
                        g.last_command = lc;
                        g.last_error = le;
                        g.inflight = inf;
                        g.lease_active = la;
                        g.lease = lease_snap;
                        g.snapshot_locked(now_ms())
                    };
                    core.broadcast_ws(json!({ "type": "streaming", "data": snap }));
                }
            }
        }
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
