//! Single-slot priority speech coordinator for the streaming sub-loop (`BENI-50`).
//!
//! Replaces the old unbounded `speak_tx` FIFO: at most ONE sentence is playing and at most ONE
//! is waiting behind it, so Beni can never fall minutes behind what the model said. Ambient
//! chatter is dropped while busy or cooling down, replies to the user preempt, and wrap-ups /
//! questions wait for the current sentence to finish. Every waiting sentence carries a TTL.

use crate::core::BeniCore;
use serde::Serialize;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tracing::debug;

/// Quiet gap after a finished sentence before another unprompted `s` is accepted.
pub const AMBIENT_SAY_COOLDOWN_MS: u64 = 4500;
const AMBIENT_REPEAT_WINDOW_MS: u64 = 8000;
const REPLY_REPEAT_WINDOW_MS: u64 = 6000;
const PREEMPT_TTL_MS: u64 = 4000;
/// Long enough to outwait a 6–8 s active sentence (plus TTS latency) in the single waiting slot.
const AFTER_CURRENT_TTL_MS: u64 = 12_000;
const WORKER_POLL_MS: u64 = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeechPhase {
    #[default]
    Idle,
    Synthesizing,
    Speaking,
    Cooldown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeechPriority {
    /// Direct reply to a fresh user turn: cuts off whatever is playing or waiting.
    Preempt,
    /// Wrap-up / question: waits in the single slot until the current sentence finishes.
    AfterCurrent,
    /// Unprompted chatter: dropped while busy, cooling down, or repeating itself.
    Ambient,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeechEnqueueOutcome {
    /// Nothing was playing; the worker picks it up right away.
    Started,
    /// Waiting in the single slot behind the current sentence.
    Queued,
    /// Cut off active/waiting speech; the worker cancels the old playback before speaking.
    Preempted,
    /// Not spoken. The reason is a stable code: `busy | queued | cooldown | duplicate | empty`.
    Dropped(&'static str),
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct SpeechStatusSnapshot {
    pub phase: SpeechPhase,
    pub current_text: Option<String>,
    pub queued_text: Option<String>,
    pub last_text: Option<String>,
    pub elapsed_ms: Option<u64>,
    pub since_last_ms: Option<u64>,
    pub cooldown_remaining_ms: u64,
    pub dropped_ambient: u64,
    pub dropped_stale: u64,
    pub preempted: u64,
}

struct Utterance {
    text: String,
    epoch: u64,
    created: Instant,
    expires_at: Instant,
    /// The worker has started synthesizing / playing it.
    claimed: bool,
    /// Something else is still audible: the worker cancels playback before speaking this.
    cut_in: bool,
    speaking_since: Option<Instant>,
}

struct Waiting {
    text: String,
    expires_at: Instant,
}

#[derive(Default)]
struct SpeechInner {
    /// Bumped by `Preempt` and `cancel_all`; the worker drops any sentence of an older generation.
    epoch: u64,
    active: Option<Utterance>,
    waiting: Option<Waiting>,
    last_text: Option<String>,
    last_finished: Option<Instant>,
    dropped_ambient: u64,
    dropped_stale: u64,
    preempted: u64,
}

type AudioProbe = Arc<dyn Fn() -> bool + Send + Sync>;

#[derive(Clone)]
pub struct SpeechCoordinator {
    inner: Arc<Mutex<SpeechInner>>,
    notify: Arc<Notify>,
    audio_speaking: AudioProbe,
}

fn millis(d: Duration) -> u64 {
    d.as_millis() as u64
}

impl SpeechCoordinator {
    /// `audio_speaking` reports whether the robot speaker is physically playing right now.
    pub fn new(audio_speaking: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        Self {
            inner: Arc::default(),
            notify: Arc::default(),
            audio_speaking: Arc::new(audio_speaking),
        }
    }

    fn lock(&self) -> MutexGuard<'_, SpeechInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn generation(&self) -> u64 {
        self.lock().epoch
    }

    pub fn enqueue(&self, text: &str, priority: SpeechPriority) -> SpeechEnqueueOutcome {
        self.enqueue_at(text, priority, Instant::now(), (self.audio_speaking)())
    }

    fn enqueue_at(
        &self,
        text: &str,
        priority: SpeechPriority,
        now: Instant,
        audio_speaking: bool,
    ) -> SpeechEnqueueOutcome {
        let clean = text.trim();
        if clean.is_empty() {
            return SpeechEnqueueOutcome::Dropped("empty");
        }
        let mut g = self.lock();
        let since_last = g.last_finished.map(|t| now.saturating_duration_since(t));
        let repeat_window = Duration::from_millis(if priority == SpeechPriority::Ambient {
            AMBIENT_REPEAT_WINDOW_MS
        } else {
            REPLY_REPEAT_WINDOW_MS
        });
        let is_repeat = g.active.as_ref().is_some_and(|a| a.text == clean)
            || g.waiting.as_ref().is_some_and(|w| w.text == clean)
            || (g.last_text.as_deref() == Some(clean)
                && since_last.is_some_and(|d| d < repeat_window));

        let outcome = match priority {
            SpeechPriority::Ambient => {
                let reason = if g.active.is_some() || audio_speaking {
                    Some("busy")
                } else if g.waiting.is_some() {
                    Some("queued")
                } else if since_last
                    .is_some_and(|d| d < Duration::from_millis(AMBIENT_SAY_COOLDOWN_MS))
                {
                    Some("cooldown")
                } else if is_repeat {
                    Some("duplicate")
                } else {
                    None
                };
                if let Some(reason) = reason {
                    g.dropped_ambient += 1;
                    return SpeechEnqueueOutcome::Dropped(reason);
                }
                g.start(clean, now, PREEMPT_TTL_MS, false);
                SpeechEnqueueOutcome::Started
            }
            SpeechPriority::AfterCurrent => {
                if is_repeat {
                    return SpeechEnqueueOutcome::Dropped("duplicate");
                }
                if g.active.is_some() || g.waiting.is_some() {
                    g.waiting = Some(Waiting {
                        text: clean.to_string(),
                        expires_at: now + Duration::from_millis(AFTER_CURRENT_TTL_MS),
                    });
                    SpeechEnqueueOutcome::Queued
                } else {
                    g.start(clean, now, AFTER_CURRENT_TTL_MS, false);
                    SpeechEnqueueOutcome::Started
                }
            }
            SpeechPriority::Preempt => {
                if is_repeat {
                    return SpeechEnqueueOutcome::Dropped("duplicate");
                }
                let replaced = g.active.is_some() || g.waiting.is_some();
                g.epoch += 1;
                if replaced {
                    g.preempted += 1;
                }
                g.waiting = None;
                let cut_in = replaced || audio_speaking;
                g.start(clean, now, PREEMPT_TTL_MS, cut_in);
                if cut_in {
                    SpeechEnqueueOutcome::Preempted
                } else {
                    SpeechEnqueueOutcome::Started
                }
            }
        };
        drop(g);
        self.notify.notify_one();
        outcome
    }

    /// Drop everything (playing + waiting). The caller also cancels audio playback.
    pub fn cancel_all(&self) {
        let mut g = self.lock();
        g.epoch += 1;
        g.active = None;
        g.waiting = None;
    }

    /// Drop only the waiting sentence; whatever is playing finishes naturally.
    pub fn clear_waiting(&self) {
        self.lock().waiting = None;
    }

    pub fn snapshot(&self) -> SpeechStatusSnapshot {
        self.snapshot_at(Instant::now(), (self.audio_speaking)())
    }

    fn snapshot_at(&self, now: Instant, audio_speaking: bool) -> SpeechStatusSnapshot {
        let mut g = self.lock();
        let since_last_ms = g
            .last_finished
            .map(|t| millis(now.saturating_duration_since(t)));
        let cooldown_left = since_last_ms
            .map(|d| AMBIENT_SAY_COOLDOWN_MS.saturating_sub(d))
            .unwrap_or(0);
        let (phase, elapsed_ms, current_text) = if let Some(a) = g.active.as_mut() {
            if a.claimed && a.speaking_since.is_none() && audio_speaking {
                a.speaking_since = Some(now);
            }
            match a.speaking_since {
                Some(t) => (
                    SpeechPhase::Speaking,
                    Some(millis(now.saturating_duration_since(t))),
                    Some(a.text.clone()),
                ),
                None => (
                    SpeechPhase::Synthesizing,
                    Some(millis(now.saturating_duration_since(a.created))),
                    Some(a.text.clone()),
                ),
            }
        } else if g.waiting.is_some() {
            // The worker is between two sentences: still busy, never a flash of `idle`.
            (SpeechPhase::Synthesizing, None, None)
        } else if audio_speaking {
            (SpeechPhase::Speaking, None, None)
        } else if cooldown_left > 0 {
            (SpeechPhase::Cooldown, None, None)
        } else {
            (SpeechPhase::Idle, None, None)
        };
        SpeechStatusSnapshot {
            phase,
            current_text,
            queued_text: g.waiting.as_ref().map(|w| w.text.clone()),
            last_text: g.last_text.clone(),
            elapsed_ms,
            since_last_ms,
            cooldown_remaining_ms: if phase == SpeechPhase::Cooldown {
                cooldown_left
            } else {
                0
            },
            dropped_ambient: g.dropped_ambient,
            dropped_stale: g.dropped_stale,
            preempted: g.preempted,
        }
    }

    /// Worker side: claim the next sentence to play, discarding any that waited past its TTL.
    /// Returns `(text, generation, cut_in)`.
    fn claim_next_at(&self, now: Instant) -> Option<(String, u64, bool)> {
        let mut g = self.lock();
        loop {
            if g.active.is_none() {
                let w = g.waiting.take()?;
                let epoch = g.epoch;
                g.active = Some(Utterance {
                    text: w.text,
                    epoch,
                    created: now,
                    expires_at: w.expires_at,
                    claimed: false,
                    cut_in: false,
                    speaking_since: None,
                });
            }
            let a = g.active.as_mut()?;
            if a.claimed {
                return None;
            }
            if now > a.expires_at {
                g.active = None;
                g.dropped_stale += 1;
                continue;
            }
            a.claimed = true;
            return Some((a.text.clone(), a.epoch, a.cut_in));
        }
    }

    fn mark_speaking_at(&self, epoch: u64, now: Instant) {
        if let Some(a) = self.lock().active.as_mut() {
            if a.epoch == epoch && a.claimed && a.speaking_since.is_none() {
                a.speaking_since = Some(now);
            }
        }
    }

    fn finish_at(&self, epoch: u64, now: Instant) {
        let mut g = self.lock();
        if g.active.as_ref().is_some_and(|a| a.epoch == epoch && a.claimed) {
            if let Some(a) = g.active.take() {
                g.last_text = Some(a.text);
                g.last_finished = Some(now);
            }
        }
    }

    /// The one long-lived playback worker. It holds at most one sentence at a time, so there is
    /// never a backlog to drain; `cancel_all` makes it drop the sentence it is playing.
    pub(crate) fn spawn_worker(&self, core: Arc<BeniCore>) -> JoinHandle<()> {
        let this = self.clone();
        tokio::spawn(async move {
            loop {
                let Some((text, epoch, cut_in)) = this.claim_next_at(Instant::now()) else {
                    this.notify.notified().await;
                    continue;
                };
                if cut_in {
                    // Silence the interrupted sentence here, on the worker, so the cancel can
                    // never land after the reply has started and cut the reply instead.
                    let _ = core.audio.cancel(None).await;
                    if this.generation() != epoch {
                        continue;
                    }
                }
                if core.is_connected().await {
                    let play = core.speak_now(&text, None);
                    tokio::pin!(play);
                    let mut poll = tokio::time::interval(Duration::from_millis(WORKER_POLL_MS));
                    let cancelled = loop {
                        tokio::select! {
                            res = &mut play => {
                                if let Err(err) = res {
                                    debug!(error = %err, "Streaming direct speech skipped/failed");
                                }
                                break false;
                            }
                            _ = poll.tick() => {
                                if this.generation() != epoch {
                                    break true;
                                }
                                if core.audio.is_speaking() {
                                    this.mark_speaking_at(epoch, Instant::now());
                                }
                            }
                        }
                    };
                    if cancelled {
                        // The playback future was dropped mid-flight; undo its LED override.
                        core.release_speaking_led().await;
                        continue;
                    }
                } else {
                    core.push_transcript("beni", &text, "streaming").await;
                }
                if this.generation() == epoch {
                    core.gatekeeper.note_main_turn("beni", None, &text).await;
                }
                this.finish_at(epoch, Instant::now());
            }
        })
    }
}

impl SpeechInner {
    fn start(&mut self, text: &str, now: Instant, ttl_ms: u64, cut_in: bool) {
        self.active = Some(Utterance {
            text: text.to_string(),
            epoch: self.epoch,
            created: now,
            expires_at: now + Duration::from_millis(ttl_ms),
            claimed: false,
            cut_in,
            speaking_since: None,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coord() -> SpeechCoordinator {
        SpeechCoordinator::new(|| false)
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn ambient_dropped_while_busy_and_cooling_then_accepted() {
        let c = coord();
        let t0 = Instant::now();
        assert_eq!(c.enqueue_at("你好呀", SpeechPriority::Ambient, t0, false), SpeechEnqueueOutcome::Started);
        // Synthesizing (claimed, speaker not yet playing).
        let (_, epoch, _) = c.claim_next_at(t0).unwrap();
        assert_eq!(c.snapshot_at(t0 + ms(300), false).phase, SpeechPhase::Synthesizing);
        assert_eq!(
            c.enqueue_at("我看到一只猫", SpeechPriority::Ambient, t0 + ms(300), false),
            SpeechEnqueueOutcome::Dropped("busy")
        );
        // Speaking.
        let snap = c.snapshot_at(t0 + ms(900), true);
        assert_eq!(snap.phase, SpeechPhase::Speaking);
        assert_eq!(snap.current_text.as_deref(), Some("你好呀"));
        assert_eq!(
            c.enqueue_at("我看到一只猫", SpeechPriority::Ambient, t0 + ms(1000), true),
            SpeechEnqueueOutcome::Dropped("busy")
        );
        // Speaking stays sticky between audio chunks until the sentence finishes.
        assert_eq!(c.snapshot_at(t0 + ms(1500), false).phase, SpeechPhase::Speaking);

        let done = t0 + ms(6000);
        c.finish_at(epoch, done);
        let snap = c.snapshot_at(done + ms(1000), false);
        assert_eq!(snap.phase, SpeechPhase::Cooldown);
        assert_eq!(snap.cooldown_remaining_ms, AMBIENT_SAY_COOLDOWN_MS - 1000);
        assert_eq!(snap.last_text.as_deref(), Some("你好呀"));
        assert_eq!(
            c.enqueue_at("我看到一只猫", SpeechPriority::Ambient, done + ms(1000), false),
            SpeechEnqueueOutcome::Dropped("cooldown")
        );
        // Never queued, only counted.
        let snap = c.snapshot_at(done + ms(1000), false);
        assert!(snap.queued_text.is_none());
        assert_eq!(snap.dropped_ambient, 3);

        let later = done + ms(AMBIENT_SAY_COOLDOWN_MS + 10);
        assert_eq!(c.snapshot_at(later, false).phase, SpeechPhase::Idle);
        // Repeating the sentence just spoken is still dropped inside the repeat window.
        assert_eq!(
            c.enqueue_at("你好呀", SpeechPriority::Ambient, later, false),
            SpeechEnqueueOutcome::Dropped("duplicate")
        );
        assert_eq!(
            c.enqueue_at("我看到一只猫", SpeechPriority::Ambient, later, false),
            SpeechEnqueueOutcome::Started
        );
    }

    #[test]
    fn after_current_waits_in_single_slot_and_never_grows() {
        let c = coord();
        let t0 = Instant::now();
        c.enqueue_at("第一句", SpeechPriority::Ambient, t0, false);
        let (text, epoch, cut_in) = c.claim_next_at(t0).unwrap();
        assert_eq!((text.as_str(), cut_in), ("第一句", false));

        assert_eq!(c.enqueue_at("找到啦", SpeechPriority::AfterCurrent, t0 + ms(500), true), SpeechEnqueueOutcome::Queued);
        assert_eq!(c.enqueue_at("要往左还是往右？", SpeechPriority::AfterCurrent, t0 + ms(800), true), SpeechEnqueueOutcome::Queued);
        let snap = c.snapshot_at(t0 + ms(900), true);
        assert_eq!(snap.current_text.as_deref(), Some("第一句"));
        assert_eq!(snap.queued_text.as_deref(), Some("要往左还是往右？"));
        // The previous sentence is still playing: nothing else can be claimed.
        assert!(c.claim_next_at(t0 + ms(900)).is_none());

        c.finish_at(epoch, t0 + ms(3000));
        // Between two sentences the coordinator stays busy (never flashes idle / cooldown).
        assert_eq!(c.snapshot_at(t0 + ms(3000), false).phase, SpeechPhase::Synthesizing);
        let (text, _, _) = c.claim_next_at(t0 + ms(3000)).unwrap();
        assert_eq!(text, "要往左还是往右？");
        assert!(c.snapshot_at(t0 + ms(3000), false).queued_text.is_none());
        assert!(c.claim_next_at(t0 + ms(3000)).is_none());
    }

    #[test]
    fn preempt_replaces_active_and_waiting_and_bumps_generation() {
        let c = coord();
        let t0 = Instant::now();
        c.enqueue_at("我在巡逻", SpeechPriority::Ambient, t0, false);
        let (_, old_epoch, _) = c.claim_next_at(t0).unwrap();
        c.enqueue_at("巡逻结束", SpeechPriority::AfterCurrent, t0 + ms(200), true);

        assert_eq!(c.enqueue_at("我在这儿呢", SpeechPriority::Preempt, t0 + ms(400), true), SpeechEnqueueOutcome::Preempted);
        assert_eq!(c.generation(), old_epoch + 1);
        let snap = c.snapshot_at(t0 + ms(400), false);
        assert_eq!(snap.preempted, 1);
        assert_eq!(snap.current_text.as_deref(), Some("我在这儿呢"));
        assert!(snap.queued_text.is_none());

        // The interrupted sentence finishing late must not disturb the reply.
        c.finish_at(old_epoch, t0 + ms(450));
        let (text, epoch, cut_in) = c.claim_next_at(t0 + ms(450)).unwrap();
        assert_eq!((text.as_str(), epoch, cut_in), ("我在这儿呢", old_epoch + 1, true));

        // A reply bypasses the ambient cooldown, and an idle preempt replaces nothing.
        c.finish_at(epoch, t0 + ms(2000));
        assert_eq!(c.enqueue_at("好的", SpeechPriority::Preempt, t0 + ms(2100), false), SpeechEnqueueOutcome::Started);
        assert_eq!(c.snapshot_at(t0 + ms(2100), false).preempted, 1);
    }

    #[test]
    fn cancel_all_clears_everything_so_nothing_stale_plays() {
        let c = coord();
        let t0 = Instant::now();
        c.enqueue_at("第一句", SpeechPriority::Ambient, t0, false);
        let (_, epoch, _) = c.claim_next_at(t0).unwrap();
        c.enqueue_at("第二句", SpeechPriority::AfterCurrent, t0 + ms(100), true);

        c.cancel_all();
        assert_eq!(c.generation(), epoch + 1);
        assert!(c.claim_next_at(t0 + ms(200)).is_none());
        c.finish_at(epoch, t0 + ms(300));
        let snap = c.snapshot_at(t0 + ms(300), false);
        assert_eq!(snap.phase, SpeechPhase::Idle);
        assert!(snap.current_text.is_none() && snap.queued_text.is_none() && snap.last_text.is_none());
    }

    #[test]
    fn expired_waiting_slot_is_dropped_as_stale() {
        let c = coord();
        let t0 = Instant::now();
        c.enqueue_at("一句很长很长的话", SpeechPriority::Ambient, t0, false);
        let (_, epoch, _) = c.claim_next_at(t0).unwrap();
        c.enqueue_at("找到啦", SpeechPriority::AfterCurrent, t0 + ms(100), true);

        let late = t0 + ms(100 + AFTER_CURRENT_TTL_MS + 1);
        c.finish_at(epoch, late);
        assert!(c.claim_next_at(late).is_none());
        let snap = c.snapshot_at(late, false);
        assert_eq!(snap.dropped_stale, 1);
        assert!(snap.queued_text.is_none());
        assert_eq!(snap.phase, SpeechPhase::Cooldown);
    }
}
