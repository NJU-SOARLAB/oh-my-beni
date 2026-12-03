//! Streaming 16 kHz acoustic echo cancellation. All timestamps are sample indices.
mod clock;
pub use clock::MicClock;
mod delay;
mod fft;
mod mdf;
mod reference;
mod residual;
use reference::HighPass;
pub use reference::{Decimator, FracReader, RefRing};
pub const B: usize = 160;
const N: usize = 2 * B;
const K: usize = B + 1;
pub fn power(x: &[f32]) -> f32 {
    x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32
}
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum State {
    #[default]
    Idle,
    OnsetBlank,
    FarSingle,
    NearCand,
    Barge,
    EchoTail,
    SfxBlank,
    Realign,
}
pub struct Block {
    pub clean: [f32; B],
    pub aligned: [f32; B],
    pub linear: [f32; B],
    pub state: State,
    /// True when near-end speech energy exceeds the echo model (or when far-end is idle).
    pub near_active: bool,
    /// Contains the current output block as well as the resynthesized pre-roll.
    pub barge: Option<Vec<f32>>,
}
#[derive(Default)]
pub struct Aec {
    delay: delay::Delay,
    reader: FracReader,
    mdf: mdf::Mdf,
    res: residual::Residual,
    xhp: HighPass,
    dhp: HighPass,
    block: usize,
    score: u16,
    voiced: u16,
    evidence_blocks: usize,
    loud: u8,
    warm: bool,
    poor: usize,
    validation: usize,
    far_age: usize,
    tail: usize,
    fired: bool,
    state: State,
    segment: Option<i64>,
    last_tx: Option<i64>,
    path: Vec<f32>,
    path_mismatch: usize,
    noise_power: f32,
    quality_erle_db: f32,
    nl_blocks: usize,
    nl_model_blocks: usize,
    nl_warm: bool,
    pub erle_db: f32,
    pub nl_suppression_db: f32,
    pub env_corr: f32,
    pub barge_in_count: u64,
    pub lost: bool,
    pub disable_drift: bool,
}
impl Aec {
    pub fn delay_ms(&self) -> f32 {
        self.delay.lag / 16.
    }
    pub fn locked(&self) -> bool {
        self.delay.locked
    }
    pub fn drift_ppm(&self) -> f32 {
        (self.reader.drift * 1e6) as f32
    }
    pub fn nl_ready(&self) -> bool {
        self.nl_warm || self.nl_model_blocks >= 80
    }
    /// Re-arm barge-in detection after a candidate utterance finishes capturing while
    /// far-end playback continues (semantic / Agent-gated barge-in).
    pub fn rearm_barge(&mut self) {
        self.fired = false;
        self.reset_score();
        if self.state == State::Barge {
            self.state = State::FarSingle;
        }
    }
    pub fn discontinuity(&mut self) {
        self.delay = delay::Delay::default();
        self.mdf.realign();
        self.xhp = HighPass::default();
        self.dhp = HighPass::default();
        self.erle_db = 0.;
        self.quality_erle_db = 0.;
        self.nl_suppression_db = 0.;
        self.env_corr = 0.;
        self.nl_blocks = 0;
        self.nl_model_blocks = 0;
        self.nl_warm = false;
        self.res = residual::Residual::default();
        self.reset_score();
        self.state = State::Realign;
        self.fired = false;
        self.tail = 0;
        self.last_tx = None;
        self.segment = None;
        self.validation = 0;
        self.poor = 0;
    }
    fn reset_score(&mut self) {
        self.score = 0;
        self.voiced = 0;
        self.evidence_blocks = 0;
        self.loud = 0;
    }
    pub fn process(
        &mut self,
        ring: &RefRing,
        time: i64,
        mic: &[f32; B],
        motion: bool,
        speech_open: bool,
    ) -> Block {
        let tx = std::array::from_fn(|i| ring.get(time + i as i64));
        if power(&tx) > 3.16e-6 {
            self.last_tx = Some(time);
        }
        let d = mic.map(|v| self.dhp.apply(v));
        let blank = ring.blank_until > 0 && time < ring.blank_until;
        let prev = self.delay.lag.round();
        let was_locked = self.locked();
        let changed = self.delay.push(&tx, &d, self.poor >= 20);
        let desired = time as f64 - self.delay.lag.round() as f64 + B as f64;
        if changed {
            if was_locked {
                self.mdf.realign();
                self.reader.position += (prev - self.delay.lag.round()) as f64;
            } else {
                self.reader.position = desired;
            }
            self.res.reset_nl_tracking();
            self.nl_blocks = 0;
            self.nl_warm = false;
            self.validation = 60;
            self.path_mismatch = 0;
            self.poor = 0;
            self.lost = false;
            self.reset_score();
        }
        if !self.locked() {
            self.reader.position = desired;
        } else if (self.reader.position - desired).abs() > 2400. {
            self.delay.reset();
            self.mdf.realign();
            self.res.reset_nl_tracking();
            self.nl_blocks = 0;
            self.nl_warm = false;
            self.reader.position = desired;
            self.reset_score();
        }
        let aligned = self.reader.read(ring).map(|v| self.xhp.apply(v));
        let active = power(&aligned) > 3.16e-6;
        let segment = ring.segment_start;
        let new_segment =
            self.segment != Some(segment) && ring.r_w > segment && time + B as i64 >= segment;
        if new_segment {
            self.segment = Some(segment);
            self.fired = false;
            self.far_age = 0;
            self.reset_score();
            if self.locked() {
                self.validation = 60;
            }
        }
        let in_flight = self.last_tx.is_some_and(|last| {
            time - last
                < if self.locked() {
                    self.delay.lag as i64 + 4800
                } else {
                    16_800
                }
        });
        if active {
            self.tail = 30;
            self.far_age += 1;
        } else {
            self.tail = self.tail.saturating_sub(1);
        }
        let idle = !in_flight && self.tail == 0;
        if idle && !blank && !speech_open {
            let p_d = power(&d);
            self.noise_power = if self.noise_power == 0. {
                p_d
            } else {
                0.98 * self.noise_power + 0.02 * p_d
            };
        }
        let candidate = matches!(self.state, State::NearCand | State::Barge);
        let linear = self.mdf.process(
            &aligned,
            &d,
            self.locked() && !blank && self.path_mismatch < 2,
            !candidate,
        );
        if linear.reset && !self.nl_warm {
            self.delay.reset();
            self.reset_score();
        }
        let echo_power = power(&linear.echo);
        let dot = d.iter().zip(linear.echo).map(|(d, y)| d * y).sum::<f32>() / B as f32;
        let coherent = dot / (echo_power * power(&d) + 1e-16).sqrt();
        // A missing direct arrival changes the path. Hold the trained filters
        // until GCC decides whether a pointer jump is needed.
        if self.warm && active && echo_power > 1e-6 && coherent.abs() < 0.28 && !candidate {
            self.path_mismatch += 1;
        } else {
            self.path_mismatch = 0;
        }
        let measured = (10. * ((self.mdf.long[0] + 1e-12) / (self.mdf.long[1] + 1e-12)).log10())
            .clamp(0., 40.);
        // Noise-floor-compensated ERLE: when playback is gentle (e.g. 20-30% volume),
        // even perfect cancellation floors at ambient room noise. Require genuine raw
        // reduction (>= 2 dB) before crediting noise-compensated cancellation.
        let quality_measured = if measured >= 2.0 && self.noise_power > 0. {
            let excess_d = (self.mdf.long[0] - self.noise_power).max(0.);
            let excess_e = (self.mdf.long[1] - self.noise_power).max(0.);
            if excess_d > 0.5 * self.noise_power {
                let eff = (10. * ((excess_d + 1e-12) / (excess_e + 1e-12)).log10()).clamp(0., 40.);
                measured.max(eff)
            } else {
                measured
            }
        } else {
            measured
        };
        if self.block % 20 == 0 || self.path.is_empty() {
            self.path = self.mdf.response_power().to_vec();
            if !self.disable_drift
                && self.locked()
                && self.quality_erle_db >= 6.
                && active
                && !blank
                && self.score == 0
                && !candidate
            {
                let peak = self.mdf.peak();
                self.reader.steer(peak);
            }
        }
        let learn = self.state == State::FarSingle && self.score == 0 && active && !blank;
        let path: &[f32; K] = self.path.as_slice().try_into().unwrap();
        let armed = self.locked() && self.quality_erle_db >= 8.5 && self.far_age >= 15 && !self.lost;
        let use_nl_mask = self.locked() && !armed && !self.warm && self.nl_warm && !self.lost;
        let has_nl_model = !self.warm && self.nl_model_blocks >= 80;
        let nl_armed = use_nl_mask && self.far_age >= 15;
        let learn_nl = self.locked()
            && !self.warm
            && matches!(self.state, State::FarSingle | State::OnsetBlank)
            && self.score == 0
            && active
            && !blank;
        let ev = self.res.analyze(
            &linear.error,
            &linear.echo,
            &tx,
            &aligned,
            learn,
            learn_nl,
            use_nl_mask,
            has_nl_model,
            idle && !blank && !speech_open,
            motion,
            self.mdf.short[2] / (self.mdf.short[1] + 1e-12),
            self.erle_db,
            self.warm && !armed && !blank && !idle && !self.lost,
            power(&aligned),
            path,
        );
        self.env_corr = ev.env_corr;
        let mut fire = false;
        self.state = if blank {
            self.reset_score();
            State::SfxBlank
        } else if idle {
            self.reset_score();
            self.fired = false;
            self.far_age = 0;
            self.poor = 0;
            self.lost = false;
            State::Idle
        } else if self.fired {
            State::Barge
        } else if new_segment && speech_open && time <= segment + 960 {
            fire = true;
            State::Barge
        } else if (changed && was_locked) || self.path_mismatch >= 2 {
            State::Realign
        } else if (armed || nl_armed) && (active || self.tail > 0) {
            let hit = if armed { ev.strong } else { ev.nl_strong };
            if hit {
                self.evidence_blocks += 1;
                let voiced = self.res.voiced();
                self.voiced += u16::from(voiced);
                self.score = self.score.saturating_add(if voiced { 2 } else { 1 });
            } else if !ev.neutral {
                self.score = self.score.saturating_sub(2);
                if self.score == 0 {
                    self.reset_score();
                } else {
                    self.evidence_blocks += 1;
                }
            }
            if self.score >= 10 && self.voiced >= if motion { 4 } else { 2 } {
                fire = true;
                State::Barge
            } else if self.score >= 3 {
                State::NearCand
            } else if !active && !in_flight {
                State::EchoTail
            } else {
                State::FarSingle
            }
        } else {
            let nl_loud_hit = has_nl_model && !self.lost && ev.nl_loud && self.res.voiced();
            if (self.warm && !self.lost && ev.loud) || nl_loud_hit {
                self.loud = self.loud.saturating_add(1)
            } else {
                self.loud = 0
            }
            let loud_needed = if self.warm { 12 } else { 8 };
            if self.loud >= loud_needed {
                fire = true;
                State::Barge
            } else if self.lost {
                State::Realign
            } else if !active && !in_flight {
                State::EchoTail
            } else if self.locked() && self.far_age >= 15 {
                State::FarSingle
            } else {
                State::OnsetBlank
            }
        };
        if self.state == State::FarSingle && self.score == 0 && active {
            if self.locked() && !self.warm {
                self.nl_blocks = self.nl_blocks.saturating_add(1);
                if measured < 3. && ev.env_corr >= 0.30 {
                    self.nl_model_blocks = self.nl_model_blocks.saturating_add(1);
                }
                // First calibration waits 80 blocks so phase-coherent linear MDF wins;
                // subsequent turns re-arm in 25 blocks once room gain is known.
                let needed = if self.nl_model_blocks >= 80 { 25 } else { 80 };
                if self.nl_blocks >= needed && measured < 3. && ev.env_corr >= 0.30 {
                    self.nl_warm = true;
                }
            }
            // An additive foreground voice raises the microphone energy before
            // the score has accumulated. ERLE is only observable on far-single blocks.
            let excess_err = (power(&linear.error) - self.noise_power).max(0.);
            let residual_ratio = excess_err / (echo_power + 1e-10);
            if !self.warm || residual_ratio < 0.075 || coherent.abs() < 0.28 {
                self.erle_db = measured;
                self.quality_erle_db = quality_measured;
            }
            if quality_measured >= 8.5 {
                self.warm = true;
            }
            if self.block % 20 == 0
                && quality_measured >= 10.
                && residual_ratio < 0.05
                && self.path_mismatch == 0
            {
                self.mdf.save_stable_path();
            }
            let nl_valid = !self.warm
                && self.nl_blocks >= 40
                && (ev.env_corr >= 0.30 || (self.nl_warm && ev.nl_excess));
            self.poor = if self.validation == 0 && quality_measured < 3. && !nl_valid {
                self.poor + 1
            } else {
                0
            };
            if self.validation > 0 {
                self.validation -= 1;
                if self.validation == 0 && quality_measured < 5. && !nl_valid {
                    self.delay.reset();
                    self.mdf.realign();
                    self.res.reset_nl_tracking();
                    self.nl_blocks = 0;
                    self.nl_warm = false;
                }
            }
        } else if !blank && ((!self.locked() && in_flight) || self.path_mismatch >= 2) {
            self.poor += 1;
        }
        let lost_limit = if has_nl_model { 300 } else { 150 };
        if self.poor >= lost_limit {
            self.lost = true;
        }
        let double = matches!(self.state, State::Barge | State::NearCand | State::EchoTail);
        let barge = fire.then(|| {
            self.fired = true;
            self.barge_in_count += 1;
            self.res.preroll(self.evidence_blocks)
        });
        let clean = if let Some(ref pre) = barge {
            pre[pre.len() - B..].try_into().unwrap()
        } else {
            let filtered = self.res.render(double);
            if idle { *mic } else { filtered }
        };
        if self.state == State::FarSingle && active && self.score == 0 {
            let p_d = power(&d);
            let p_c = power(&clean);
            if p_d > 1e-6 {
                let s_db = (10. * ((p_d + 1e-12) / (p_c + 1e-12)).log10()).clamp(0., 40.);
                self.nl_suppression_db = 0.92 * self.nl_suppression_db + 0.08 * s_db;
            }
        }
        let near_active = idle
            || ev.strong
            || ev.nl_strong
            || ev.nl_excess
            || ev.nl_loud
            || ev.loud;
        self.block += 1;
        Block {
            clean,
            aligned,
            linear: linear.error,
            state: self.state,
            near_active,
            barge,
        }
    }
}
