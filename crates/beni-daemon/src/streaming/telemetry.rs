//! Lightweight 6-stage latency telemetry and agent-to-agent message ring buffer
//! for the streaming visual-motor sub-loop (no raw frames or secrets stored).

use serde::Serialize;
use std::collections::VecDeque;

const MAX_SAMPLES: usize = 60;
const MAX_HZ_STAMPS: usize = 12;
const MAX_MESSAGES: usize = 40;

#[derive(Debug, Clone, Default, Serialize)]
pub struct StageTimingSample {
    pub observe_ms: u64,
    pub transport_ms: u64,
    pub ttft_ms: u64,
    pub line_ms: u64,
    pub dispatch_ms: u64,
    pub tick_ms: u64,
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
    samples: VecDeque<StageTimingSample>,
    completed_stamps_ms: VecDeque<u64>,
    messages: VecDeque<AgentCommEntry>,
}

impl StreamingTelemetry {
    pub fn reset_task_counters(&mut self) {
        self.samples.clear();
        self.completed_stamps_ms.clear();
    }

    pub fn record_sample(&mut self, sample: StageTimingSample, now_ms: u64) {
        self.ticks_completed += 1;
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
