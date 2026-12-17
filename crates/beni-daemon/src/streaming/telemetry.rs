//! Lightweight 6-stage latency telemetry, bounded per-tick timeline, cached frame store,
//! and agent-to-agent message ring buffer for the streaming visual-motor sub-loop.

use crate::video::FrameMeta;
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

const MAX_SAMPLES: usize = 60;
const MAX_HZ_STAMPS: usize = 12;
const MAX_MESSAGES: usize = 40;
const MAX_TICKS: usize = 40;
const MAX_FRAMES: usize = 24;
const MAX_LATENCY_POINTS: usize = 40;
const MAX_RAW_OUTPUT_CHARS: usize = 420;
const MAX_PROMPT_CHARS: usize = 3200;
const MAX_DIALOG: usize = 24;
const MAX_MEMORY: usize = 18;
const MEMORY_OBS_DEDUPE_MS: u64 = 8000;

fn truncate_chars(s: String, max: usize) -> String {
    if s.chars().count() <= max {
        s
    } else {
        format!("{}…", s.chars().take(max).collect::<String>())
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct StageTimingSample {
    pub observe_ms: u64,
    pub transport_ms: u64,
    pub ttft_ms: u64,
    pub line_ms: u64,
    pub dispatch_ms: u64,
    pub tick_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct LatencyPoint {
    pub ts_ms: u64,
    pub req_id: u64,
    pub ttft_ms: u64,
    pub tick_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamingTickStatus {
    Inflight,
    Executed,
    Superseded,
    Empty,
    Error,
}

#[derive(Debug, Clone, Serialize)]
pub struct StreamingTickRecord {
    pub id: u64,
    pub req_id: u64,
    pub task_id: String,
    pub frame_seq: u64,
    pub started_ms: u64,
    pub finished_ms: Option<u64>,
    pub status: StreamingTickStatus,
    pub provider: String,
    pub model: String,
    pub reasoning_effort: String,
    pub escalated: bool,
    pub dual_frame: bool,
    pub telemetry_line: String,
    pub user_prompt: String,
    pub image_count: u8,
    /// Per-image capture metadata (wall time & pose at decode time), oldest -> newest.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub frame_metas: Vec<FrameMeta>,
    pub spoken: Option<String>,
    /// `"<reason>: <text>"` when an `s` line was deliberately not spoken (busy / cooldown / ...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speech_dropped: Option<String>,
    pub raw_output: String,
    pub commands: Vec<String>,
    pub invalid_lines: Vec<String>,
    pub finish_reason: Option<String>,
    pub error: Option<String>,
    pub timing: StageTimingSample,
    pub has_frame: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct StreamingStatsSnapshot {
    pub ticks_dispatched: u64,
    pub ticks_completed: u64,
    pub commands_executed: u64,
    pub dropped_stale_req: u64,
    pub dropped_stale_epoch: u64,
    pub dropped_invalid: u64,
    pub deduped_commands: u64,
    pub provider_errors: u64,
    pub stuck_escalations: u64,
    pub frames_skipped_unchanged: u64,
    pub live_hz: f32,
    pub last: StageTimingSample,
    pub p50_ttft_ms: u64,
    pub p95_ttft_ms: u64,
    pub p50_tick_ms: u64,
    pub p95_tick_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct AgentCommEntry {
    pub ts_ms: u64,
    pub from: String,
    pub to: String,
    pub kind: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DialogEntry {
    pub id: u64,
    pub ts_ms: u64,
    pub role: String,
    pub speaker: Option<String>,
    pub text: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct MemoryEntry {
    pub ts_ms: u64,
    pub kind: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct StreamingContextSnapshot {
    pub system_prompt: String,
    pub next_user_prompt: String,
    pub goal: Option<String>,
    pub pending_user: Vec<DialogEntry>,
    pub dialog: Vec<DialogEntry>,
    pub memory: Vec<MemoryEntry>,
    pub recent_actions: Vec<String>,
    pub estimated_chars: usize,
    pub estimated_tokens: usize,
}

#[derive(Debug, Default)]
pub struct StreamingTelemetry {
    pub ticks_dispatched: u64,
    pub ticks_completed: u64,
    pub commands_executed: u64,
    pub dropped_stale_req: u64,
    pub dropped_stale_epoch: u64,
    pub dropped_invalid: u64,
    pub deduped_commands: u64,
    pub provider_errors: u64,
    pub stuck_escalations: u64,
    pub frames_skipped_unchanged: u64,
    next_tick_id: u64,
    next_dialog_id: u64,
    /// `(task_id, req_id)` of the newest request already counted by `record_sample`.
    last_recorded_req: Option<(String, u64)>,
    samples: VecDeque<StageTimingSample>,
    completed_stamps_ms: VecDeque<u64>,
    latency_points: VecDeque<LatencyPoint>,
    messages: VecDeque<AgentCommEntry>,
    ticks: VecDeque<StreamingTickRecord>,
    frames: HashMap<u64, Arc<Vec<u8>>>,
    frame_order: VecDeque<u64>,
    dialog: VecDeque<DialogEntry>,
    pending_user: VecDeque<DialogEntry>,
    memory: VecDeque<MemoryEntry>,
    system_prompt: String,
    next_user_prompt: String,
    context_goal: Option<String>,
    recent_actions: Vec<String>,
}

impl StreamingTelemetry {
    pub fn reset_task_counters(&mut self) {
        self.samples.clear();
        self.completed_stamps_ms.clear();
        self.last_recorded_req = None;
    }

    pub fn clear_history(&mut self) {
        self.ticks_dispatched = 0;
        self.ticks_completed = 0;
        self.commands_executed = 0;
        self.dropped_stale_req = 0;
        self.dropped_stale_epoch = 0;
        self.dropped_invalid = 0;
        self.deduped_commands = 0;
        self.provider_errors = 0;
        self.stuck_escalations = 0;
        self.frames_skipped_unchanged = 0;
        self.last_recorded_req = None;
        self.samples.clear();
        self.completed_stamps_ms.clear();
        self.latency_points.clear();
        self.messages.clear();
        self.ticks.clear();
        self.frames.clear();
        self.frame_order.clear();
        self.dialog.clear();
        self.pending_user.clear();
        self.memory.clear();
        self.recent_actions.clear();
        self.next_user_prompt.clear();
    }

    pub fn push_dialog(
        &mut self,
        ts_ms: u64,
        role: impl Into<String>,
        speaker: Option<String>,
        text: impl Into<String>,
        source: impl Into<String>,
        mark_pending: bool,
    ) -> DialogEntry {
        self.next_dialog_id += 1;
        let clean = truncate_chars(text.into().trim().to_string(), 400);
        let entry = DialogEntry {
            id: self.next_dialog_id,
            ts_ms,
            role: role.into(),
            speaker,
            text: clean,
            source: source.into(),
        };
        if self.dialog.len() >= MAX_DIALOG {
            self.dialog.pop_front();
        }
        self.dialog.push_back(entry.clone());
        if mark_pending {
            if self.pending_user.len() >= 6 {
                self.pending_user.pop_front();
            }
            self.pending_user.push_back(entry.clone());
        }
        entry
    }

    pub fn pending_user_entries(&self) -> Vec<DialogEntry> {
        self.pending_user.iter().cloned().collect()
    }

    pub fn ack_pending_up_to(&mut self, max_id: u64) {
        self.pending_user.retain(|d| d.id > max_id);
    }

    pub fn push_memory(
        &mut self,
        ts_ms: u64,
        kind: impl Into<String>,
        text: impl Into<String>,
    ) -> bool {
        let kind_s = kind.into();
        let clean = truncate_chars(text.into().trim().to_string(), 160);
        if clean.is_empty() {
            return false;
        }
        if kind_s == "obs" {
            if let Some(last) = self.memory.iter().rev().find(|m| m.kind == "obs") {
                if ts_ms.saturating_sub(last.ts_ms) < MEMORY_OBS_DEDUPE_MS {
                    let a: String = last.text.chars().take(6).collect();
                    let b: String = clean.chars().take(6).collect();
                    if last.text == clean || (a.chars().count() >= 5 && a == b) {
                        return false;
                    }
                }
            }
        }
        if self.memory.len() >= MAX_MEMORY {
            self.memory.pop_front();
        }
        self.memory.push_back(MemoryEntry {
            ts_ms,
            kind: kind_s,
            text: clean,
        });
        true
    }

    pub fn dialog_entries(&self) -> Vec<DialogEntry> {
        self.dialog.iter().cloned().collect()
    }

    pub fn memory_entries(&self) -> Vec<MemoryEntry> {
        self.memory.iter().cloned().collect()
    }

    pub fn set_system_prompt(&mut self, prompt: String) {
        self.system_prompt = prompt;
    }

    pub fn set_context_preview(
        &mut self,
        system_prompt: Option<String>,
        next_user_prompt: String,
        goal: Option<String>,
        recent_actions: Vec<String>,
    ) {
        if let Some(sp) = system_prompt {
            self.system_prompt = sp;
        }
        self.next_user_prompt = truncate_chars(next_user_prompt, MAX_PROMPT_CHARS);
        self.context_goal = goal;
        self.recent_actions = recent_actions;
    }

    pub fn context_snapshot(&self) -> StreamingContextSnapshot {
        let (estimated_chars, estimated_tokens) =
            super::prompt::estimate_prompt_size(&self.system_prompt, &self.next_user_prompt);
        StreamingContextSnapshot {
            system_prompt: self.system_prompt.clone(),
            next_user_prompt: self.next_user_prompt.clone(),
            goal: self.context_goal.clone(),
            pending_user: self.pending_user.iter().cloned().collect(),
            dialog: self.dialog.iter().cloned().collect(),
            memory: self.memory.iter().cloned().collect(),
            recent_actions: self.recent_actions.clone(),
            estimated_chars,
            estimated_tokens,
        }
    }

    pub fn start_tick(
        &mut self,
        mut record: StreamingTickRecord,
        frame: Option<Arc<Vec<u8>>>,
    ) -> u64 {
        self.next_tick_id += 1;
        let id = self.next_tick_id;
        record.id = id;
        record.user_prompt = truncate_chars(record.user_prompt, MAX_PROMPT_CHARS);
        record.has_frame = frame.is_some();
        if let Some(bytes) = frame {
            self.frames.insert(id, bytes);
            self.frame_order.push_back(id);
            while self.frame_order.len() > MAX_FRAMES {
                if let Some(evicted) = self.frame_order.pop_front() {
                    self.frames.remove(&evicted);
                    if let Some(t) = self.ticks.iter_mut().find(|t| t.id == evicted) {
                        t.has_frame = false;
                    }
                }
            }
        }
        if self.ticks.len() >= MAX_TICKS {
            if let Some(old) = self.ticks.pop_front() {
                self.frames.remove(&old.id);
            }
        }
        self.ticks.push_back(record);
        id
    }

    pub fn update_tick(&mut self, id: u64, f: impl FnOnce(&mut StreamingTickRecord)) {
        if let Some(t) = self.ticks.iter_mut().rev().find(|t| t.id == id) {
            f(t);
        }
    }

    pub fn append_tick_raw(&mut self, id: u64, chunk: &str) {
        self.update_tick(id, |t| {
            if t.raw_output.chars().count() < MAX_RAW_OUTPUT_CHARS {
                t.raw_output.push_str(chunk);
                if t.raw_output.chars().count() > MAX_RAW_OUTPUT_CHARS {
                    t.raw_output = format!(
                        "{}…",
                        t.raw_output
                            .chars()
                            .take(MAX_RAW_OUTPUT_CHARS)
                            .collect::<String>()
                    );
                }
            }
        });
    }

    pub fn mark_inflight_superseded_before(&mut self, task_id: &str, req_id: u64, now_ms: u64) {
        for t in self.ticks.iter_mut().rev() {
            if t.task_id == task_id && t.req_id < req_id && t.status == StreamingTickStatus::Inflight
            {
                t.status = StreamingTickStatus::Superseded;
                t.finished_ms = Some(now_ms);
                t.timing.tick_ms = now_ms.saturating_sub(t.started_ms);
            }
        }
    }

    pub fn mark_all_inflight_superseded(&mut self, task_id: &str, now_ms: u64) {
        for t in self.ticks.iter_mut().rev() {
            if t.task_id == task_id && t.status == StreamingTickStatus::Inflight {
                t.status = StreamingTickStatus::Superseded;
                t.finished_ms = Some(now_ms);
                t.timing.tick_ms = now_ms.saturating_sub(t.started_ms);
            }
        }
    }

    pub fn get_frame(&self, id: u64) -> Option<Arc<Vec<u8>>> {
        self.frames.get(&id).cloned()
    }

    pub fn recent_ticks(&self) -> Vec<StreamingTickRecord> {
        self.ticks.iter().cloned().collect()
    }

    pub fn recent_latency(&self) -> Vec<LatencyPoint> {
        self.latency_points.iter().cloned().collect()
    }

    /// Count one completed tick. A request is counted at most once per task, however many of its
    /// lines execute (a double count used to fake a ~10 Hz `live_hz` from a single tick).
    pub fn record_sample(
        &mut self,
        task_id: &str,
        req_id: u64,
        sample: StageTimingSample,
        now_ms: u64,
    ) -> bool {
        if let Some((last_task, last_req)) = &self.last_recorded_req {
            if last_task == task_id && req_id <= *last_req {
                return false;
            }
        }
        self.last_recorded_req = Some((task_id.to_string(), req_id));
        self.ticks_completed += 1;
        if self.latency_points.len() >= MAX_LATENCY_POINTS {
            self.latency_points.pop_front();
        }
        self.latency_points.push_back(LatencyPoint {
            ts_ms: now_ms,
            req_id,
            ttft_ms: sample.ttft_ms,
            tick_ms: sample.tick_ms,
        });
        if self.samples.len() >= MAX_SAMPLES {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
        if self.completed_stamps_ms.len() >= MAX_HZ_STAMPS {
            self.completed_stamps_ms.pop_front();
        }
        self.completed_stamps_ms.push_back(now_ms);
        true
    }

    pub fn push_message(
        &mut self,
        ts_ms: u64,
        from: impl Into<String>,
        to: impl Into<String>,
        kind: impl Into<String>,
        text: impl Into<String>,
    ) {
        let mut t = text.into();
        if t.chars().count() > 240 {
            t = format!("{}…", t.chars().take(240).collect::<String>());
        }
        if self.messages.len() >= MAX_MESSAGES {
            self.messages.pop_front();
        }
        self.messages.push_back(AgentCommEntry {
            ts_ms,
            from: from.into(),
            to: to.into(),
            kind: kind.into(),
            text: t,
        });
    }

    pub fn recent_messages(&self) -> Vec<AgentCommEntry> {
        self.messages.iter().cloned().collect()
    }

    pub fn snapshot(&self, now_ms: u64) -> StreamingStatsSnapshot {
        let live_hz = if self.completed_stamps_ms.len() >= 2 {
            let oldest = *self.completed_stamps_ms.front().unwrap();
            let newest = *self.completed_stamps_ms.back().unwrap();
            if now_ms.saturating_sub(newest) > 4000 {
                0.0
            } else {
                let span_ms = newest.saturating_sub(oldest).max(1) as f32;
                let intervals = (self.completed_stamps_ms.len() - 1) as f32;
                ((intervals * 1000.0) / span_ms * 10.0).round() / 10.0
            }
        } else {
            0.0
        };

        let mut ttfts: Vec<u64> = self
            .samples
            .iter()
            .filter(|s| s.ttft_ms > 0)
            .map(|s| s.ttft_ms)
            .collect();
        let mut ticks: Vec<u64> = self.samples.iter().map(|s| s.tick_ms).collect();
        ttfts.sort_unstable();
        ticks.sort_unstable();

        StreamingStatsSnapshot {
            ticks_dispatched: self.ticks_dispatched,
            ticks_completed: self.ticks_completed,
            commands_executed: self.commands_executed,
            dropped_stale_req: self.dropped_stale_req,
            dropped_stale_epoch: self.dropped_stale_epoch,
            dropped_invalid: self.dropped_invalid,
            deduped_commands: self.deduped_commands,
            provider_errors: self.provider_errors,
            stuck_escalations: self.stuck_escalations,
            frames_skipped_unchanged: self.frames_skipped_unchanged,
            live_hz,
            last: self.samples.back().cloned().unwrap_or_default(),
            p50_ttft_ms: percentile(&ttfts, 50),
            p95_ttft_ms: percentile(&ttfts, 95),
            p50_tick_ms: percentile(&ticks, 50),
            p95_tick_ms: percentile(&ticks, 95),
        }
    }
}

fn percentile(sorted: &[u64], pct: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = ((sorted.len() - 1) * pct) / 100;
    sorted[idx]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_sample_counts_each_request_once_per_task() {
        let mut t = StreamingTelemetry::default();
        assert!(t.record_sample("st-a", 1, StageTimingSample::default(), 1_000));
        // The same request recorded again 102 ms later used to read as 9.8 Hz.
        assert!(!t.record_sample("st-a", 1, StageTimingSample::default(), 1_102));
        let snap = t.snapshot(1_200);
        assert_eq!(snap.ticks_completed, 1);
        assert_eq!(snap.live_hz, 0.0);

        assert!(t.record_sample("st-a", 2, StageTimingSample::default(), 2_000));
        assert_eq!(t.snapshot(2_100).live_hz, 1.0);
        // Request ids restart with every task.
        assert!(t.record_sample("st-b", 1, StageTimingSample::default(), 3_000));
        assert_eq!(t.snapshot(3_100).ticks_completed, 3);
        // Stale rate decays to zero once ticks stop arriving.
        assert_eq!(t.snapshot(3_000 + 4_001).live_hz, 0.0);
    }
}
