//! Lightweight 6-stage latency telemetry, bounded per-tick timeline, cached frame store,
//! and agent-to-agent message ring buffer for the streaming visual-motor sub-loop.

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
    next_tick_id: u64,
    samples: VecDeque<StageTimingSample>,
    completed_stamps_ms: VecDeque<u64>,
    latency_points: VecDeque<LatencyPoint>,
    messages: VecDeque<AgentCommEntry>,
    ticks: VecDeque<StreamingTickRecord>,
    frames: HashMap<u64, Arc<Vec<u8>>>,
    frame_order: VecDeque<u64>,
}

impl StreamingTelemetry {
    pub fn reset_task_counters(&mut self) {
        self.samples.clear();
        self.completed_stamps_ms.clear();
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
        self.samples.clear();
        self.completed_stamps_ms.clear();
        self.latency_points.clear();
        self.messages.clear();
        self.ticks.clear();
        self.frames.clear();
        self.frame_order.clear();
    }

    pub fn start_tick(
        &mut self,
        mut record: StreamingTickRecord,
        frame: Option<Arc<Vec<u8>>>,
    ) -> u64 {
        self.next_tick_id += 1;
        let id = self.next_tick_id;
        record.id = id;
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

    pub fn record_sample(&mut self, req_id: u64, sample: StageTimingSample, now_ms: u64) {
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
