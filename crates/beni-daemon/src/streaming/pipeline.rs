//! Overlapped multi-frame streaming visual-motor pipeline.
//!
//! Keeps up to `pipeline_depth` (`1..=3`) vision requests in flight, executes parsed lines
//! strictly in-order on a single consumer with newer-wins preemption (`req_id` + `(body_epoch,
//! task_epoch)`), renews velocity leases ONLY on fresh valid model output lines, and emits
//! bidirectional `BodyEvent` updates to DSH (`stream.done`, `stream.ask`, `stream.fail`,
//! `stream.note`, `stream.yielded`).

use super::commands::{ParseOutcome, StreamCommand, StreamCommandParser};
use super::prompt::{build_user_prompt, fold_recent_history, format_telemetry_line};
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
const GESTURE_DEDUPE_MS: u64 = 4000;
const SAY_DEDUPE_MS: u64 = 6000;
const STUCK_REPEAT_THRESHOLD: usize = 5;
const STUCK_ODOM_EPS_CM: i64 = 3;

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
    drove_this_tick: bool,
    spoke_this_tick: bool,
    pending_max_id: u64,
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
    initial_goal: Option<String>,
    mut mode: StreamingMode,
    mut context: Option<String>,
    robot_name: String,
    system_prompt: String,
    mut ctrl_rx: mpsc::UnboundedReceiver<TaskControl>,
) {
    let mut goal: Option<String> = initial_goal.filter(|s| !s.trim().is_empty());
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<RequestEvent>();
    let (speak_tx, mut speak_rx) = mpsc::unbounded_channel::<String>();
    let core_speak = core.clone();
    let speak_worker = tokio::spawn(async move {
        while let Some(text) = speak_rx.recv().await {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            if core_speak.is_connected().await {
                if let Err(err) = core_speak.speak_now(trimmed, None).await {
                    debug!(error = %err, "Streaming direct speech skipped/failed");
                }
            } else {
                core_speak.push_transcript("beni", trimmed, "streaming").await;
            }
            core_speak.gatekeeper.note_main_turn("beni", None, trimmed).await;
        }
    });

    let mut inflight: Vec<InFlightReq> = Vec::new();
    let mut req_states: HashMap<u64, PerReqState> = HashMap::new();
    let mut next_req_id: u64 = 1;
    let mut latest_executed_req_id: u64 = 0;
    let mut task_epoch: u64 = 1;
    let mut current_axes = ActiveAxes::default();
    let mut last_dedupe: HashMap<String, Instant> = HashMap::new();
    let mut last_spoken: Option<(String, Instant)> = None;
    let mut history: Vec<String> = Vec::new();
    let mut prev_frame: Option<(u64, Arc<Vec<u8>>)> = None;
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
    let mut once_dispatched = false;
    let mut preview_requested = false;
    let mut consecutive_errors: u32 = 0;
    let mut consecutive_empty: u32 = 0;
    let mut last_telem_line = String::from("pos=sit v=0cm/s spk=no lease=none age=no_frame");

    core.set_stream_gate(StreamingGateState::Open, true).await;
    if goal.is_some() {
        core.set_stream_task_goal(Some(&task_id)).await;
    }

    let mut broadcast_status = |force: bool,
                                phase_now: StreamingPhase,
                                goal_now: &Option<String>,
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
            goal_now.clone(),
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
                            if replace_goal {
                                goal = Some(msg.clone());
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
                        let had_goal = goal.take().is_some();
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
                            last_err_str = None;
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
                                    if forward.abs() > 0.05 || turn.abs() > 0.05 {
                                        if let Some(st) = req_states.get_mut(&ev.req_id) {
                                            st.drove_this_tick = true;
                                        }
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
                                    if phase == StreamingPhase::Running {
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
                                    let drove = req_states
                                        .get(&ev.req_id)
                                        .is_some_and(|st| st.drove_this_tick);
                                    if drove {
                                        debug!(gesture = %kind, "Skipping gesture paired with moving drive in same tick");
                                        inner.lock().await.telemetry.deduped_commands += 1;
                                        continue;
                                    }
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
                                StreamCommand::Say { text } => {
                                    let clean = text.trim();
                                    if !clean.is_empty() {
                                        let is_dup = last_spoken.as_ref().is_some_and(|(prev, at)| {
                                            prev == clean && at.elapsed() < Duration::from_millis(SAY_DEDUPE_MS)
                                        });
                                        if !is_dup {
                                            last_spoken = Some((clean.to_string(), Instant::now()));
                                            if let Some(st) = req_states.get_mut(&ev.req_id) {
                                                st.spoke_this_tick = true;
                                            }
                                            let _ = speak_tx.send(clean.to_string());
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
                                            g.telemetry.push_message(
                                                now_t,
                                                "stream",
                                                "user",
                                                "say",
                                                clean,
                                            );
                                            g.telemetry.update_tick(ev.tick_id, |t| {
                                                t.spoken = Some(clean.to_string());
                                            });
                                        } else {
                                            inner.lock().await.telemetry.deduped_commands += 1;
                                        }
                                    }
                                }
                                StreamCommand::Goal { text: next_goal } => {
                                    let now_t = now_ms();
                                    if let Some(gl) = next_goal.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                                        goal = Some(gl.to_string());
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
                                    let already_spoke = req_states
                                        .get(&ev.req_id)
                                        .is_some_and(|st| st.spoke_this_tick);
                                    if !already_spoke {
                                        let _ = speak_tx.send(q.clone());
                                        last_spoken = Some((q.clone(), Instant::now()));
                                    }
                                    let now_t = now_ms();
                                    {
                                        let mut g = inner.lock().await;
                                        g.phase = phase;
                                        g.pending_question = Some(q.clone());
                                        if !already_spoke {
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
                                    current_axes = ActiveAxes::default();
                                    core.clear_stream_lease(false).await;
                                    core.set_stream_task_goal(None).await;
                                    let already_spoke = req_states
                                        .get(&ev.req_id)
                                        .is_some_and(|st| st.spoke_this_tick);
                                    if !already_spoke && !text.trim().is_empty() {
                                        let _ = speak_tx.send(summary.clone());
                                        last_spoken = Some((summary.clone(), Instant::now()));
                                    }
                                    let now_t = now_ms();
                                    {
                                        let mut g = inner.lock().await;
                                        g.goal = None;
                                        g.last_result = Some(summary.clone());
                                        if !already_spoke && !text.trim().is_empty() {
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
                                    current_axes = ActiveAxes::default();
                                    core.clear_stream_lease(false).await;
                                    core.set_stream_task_goal(None).await;
                                    let already_spoke = req_states
                                        .get(&ev.req_id)
                                        .is_some_and(|st| st.spoke_this_tick);
                                    if !already_spoke {
                                        let _ = speak_tx.send(reason.clone());
                                        last_spoken = Some((reason.clone(), Instant::now()));
                                    }
                                    let now_t = now_ms();
                                    {
                                        let mut g = inner.lock().await;
                                        g.goal = None;
                                        g.last_result = Some(reason.clone());
                                        if !already_spoke {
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
                            if should_break || !matches!(phase, StreamingPhase::Running | StreamingPhase::Watching) {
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
                        g.goal = gl;
                        g.mode = Some(mode);
                        g.last_command = lc;
                        g.last_error = le;
                        g.inflight = inf;
                        g.lease_active = la;
                        g.lease = lease_snap;
                        let now_t = now_ms();
                        let preview = build_user_prompt(
                            mode_label_for(ph, mode),
                            goal.as_deref(),
                            context.as_deref(),
                            &last_telem_line,
                            &history,
                            &g.telemetry.memory_entries(),
                            &g.telemetry.dialog_entries(),
                            &g.telemetry.pending_user_entries(),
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

                let mut frames: Vec<Arc<Vec<u8>>> = Vec::with_capacity(2);
                let mut used_dual = false;
                let (frame_seq, frame_age_opt, primary_frame_bytes) = if let Some(ref f) = fresh_frame {
                    if cfg.dual_frame && phase == StreamingPhase::Running {
                        if let Some((pseq, ref pbytes)) = prev_frame {
                            if pseq != f.seq {
                                frames.push(pbytes.clone());
                                used_dual = true;
                            }
                        }
                    }
                    frames.push(f.bytes.clone());
                    prev_frame = Some((f.seq, f.bytes.clone()));
                    (f.seq, Some(now.saturating_sub(f.decoded_ms)), Some(f.bytes.clone()))
                } else {
                    (0, None, None)
                };
                let image_count = frames.len() as u8;

                let telem_line = format_telemetry_line(&telem, frame_age_opt, odom_delta_cm);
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
                let user_text = build_user_prompt(
                    mode_label_for(phase, mode),
                    goal.as_deref(),
                    context.as_deref(),
                    &telem_line,
                    &history,
                    &memory_snap,
                    &dialog_snap,
                    &pending_snapshot,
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
                req_states.entry(req_id).or_default().pending_max_id = pending_max_id;

                let started_ms = now_ms();
                let tick_id = {
                    let mut g = inner.lock().await;
                    g.telemetry.ticks_dispatched += 1;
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
                            spoken: None,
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
                        g.goal = gl;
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

    drop(speak_tx);
    let _ = tokio::time::timeout(Duration::from_millis(120), speak_worker).await;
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
