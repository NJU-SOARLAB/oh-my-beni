//! ADR-008 TxScheduler: single admission gate before all `zenoh.put` calls.
//!
//! Manages Head-of-Line blocking on Beni's single reliable, ordered `beni` DataChannel:
//! - Green  (< 60 ms):  all traffic allowed; LED capped at 20 Hz
//! - Yellow (60-150ms): LED throttled to 5 Hz; non-urgent RPC deferred; stunt pulses blocked
//! - Orange (150-300ms): LED frozen; motion forced to neutral heartbeat; stale audio (>100ms) dropped
//! - Red    (>=300ms or >=750ms session stale): ONLY neutral joystick heartbeat & E-Stop allowed!

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum CongestionLevel {
    Green,
    Yellow,
    Orange,
    Red,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrafficClass {
    EStopOrNeutralHeartbeat,
    MotionControl,
    ControlRpc,
    AudioFrame,
    NonUrgentRpc,
    LedFrame,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TxSchedulerStats {
    pub level: CongestionLevel,
    pub estimated_queue_ms: f64,
    pub buffered_bytes: usize,
    pub session_stale_ms: u64,
    pub last_ping_rtt_ms: Option<u64>,
    pub dropped_led: u64,
    pub dropped_audio: u64,
    pub dropped_rpc: u64,
    pub neutral_forced_count: u64,
}

pub struct TxScheduler {
    drain_bytes_per_sec: f64,
    last_led_tx: Option<Instant>,
    pub last_ping_rtt_ms: Option<u64>,
    pub dropped_led: AtomicU64,
    pub dropped_audio: AtomicU64,
    pub dropped_rpc: AtomicU64,
    pub neutral_forced_count: AtomicU64,
}

impl Default for TxScheduler {
    fn default() -> Self {
        Self {
            // Conservative initial Wi-Fi drain estimate (128 kB/s) refined from live throughput
            drain_bytes_per_sec: 128_000.0,
            last_led_tx: None,
            last_ping_rtt_ms: None,
            dropped_led: AtomicU64::new(0),
            dropped_audio: AtomicU64::new(0),
            dropped_rpc: AtomicU64::new(0),
            neutral_forced_count: AtomicU64::new(0),
        }
    }
}

impl TxScheduler {
    pub fn evaluate(&self, buffered_bytes: usize, session_stale_ms: u64) -> (CongestionLevel, f64) {
        let queue_ms = (buffered_bytes as f64 / self.drain_bytes_per_sec.max(8_000.0)) * 1000.0;
        let rtt_pressure = self.last_ping_rtt_ms.unwrap_or(0) as f64;
        let effective_ms = queue_ms.max(rtt_pressure * 0.5);

        let level = if session_stale_ms >= 750 || effective_ms >= 300.0 {
            CongestionLevel::Red
        } else if effective_ms >= 150.0 {
            CongestionLevel::Orange
        } else if effective_ms >= 60.0 {
            CongestionLevel::Yellow
        } else {
            CongestionLevel::Green
        };
        (level, effective_ms)
    }

    /// Decide whether a packet of `class` is admitted right now.
    /// `EStopOrNeutralHeartbeat` is NEVER dropped!
    pub fn admit(
        &mut self,
        class: TrafficClass,
        buffered_bytes: usize,
        session_stale_ms: u64,
        frame_age_ms: u64,
    ) -> bool {
        let (level, _) = self.evaluate(buffered_bytes, session_stale_ms);
        match class {
            TrafficClass::EStopOrNeutralHeartbeat => true,
            TrafficClass::MotionControl => match level {
                CongestionLevel::Green | CongestionLevel::Yellow => true,
                CongestionLevel::Orange | CongestionLevel::Red => {
                    self.neutral_forced_count.fetch_add(1, Ordering::Relaxed);
                    false
                }
            },
            TrafficClass::ControlRpc => !matches!(level, CongestionLevel::Red),
            TrafficClass::NonUrgentRpc => {
                let ok = matches!(level, CongestionLevel::Green);
                if !ok {
                    self.dropped_rpc.fetch_add(1, Ordering::Relaxed);
                }
                ok
            }
            TrafficClass::AudioFrame => {
                let ok = match level {
                    CongestionLevel::Green | CongestionLevel::Yellow => frame_age_ms <= 200,
                    CongestionLevel::Orange => frame_age_ms <= 100,
                    CongestionLevel::Red => false,
                };
                if !ok {
                    self.dropped_audio.fetch_add(1, Ordering::Relaxed);
                }
                ok
            }
            TrafficClass::LedFrame => {
                let min_interval_ms = match level {
                    CongestionLevel::Green => 50,   // 20 Hz cap
                    CongestionLevel::Yellow => 200, // 5 Hz cap
                    CongestionLevel::Orange | CongestionLevel::Red => {
                        self.dropped_led.fetch_add(1, Ordering::Relaxed);
                        return false;
                    }
                };
                let now = Instant::now();
                if let Some(prev) = self.last_led_tx {
                    if (now - prev).as_millis() < min_interval_ms {
                        self.dropped_led.fetch_add(1, Ordering::Relaxed);
                        return false;
                    }
                }
                self.last_led_tx = Some(now);
                true
            }
        }
    }

    pub fn stats(&self, buffered_bytes: usize, session_stale_ms: u64) -> TxSchedulerStats {
        let (level, estimated_queue_ms) = self.evaluate(buffered_bytes, session_stale_ms);
        TxSchedulerStats {
            level,
            estimated_queue_ms,
            buffered_bytes,
            session_stale_ms,
            last_ping_rtt_ms: self.last_ping_rtt_ms,
            dropped_led: self.dropped_led.load(Ordering::Relaxed),
            dropped_audio: self.dropped_audio.load(Ordering::Relaxed),
            dropped_rpc: self.dropped_rpc.load(Ordering::Relaxed),
            neutral_forced_count: self.neutral_forced_count.load(Ordering::Relaxed),
        }
    }
}
