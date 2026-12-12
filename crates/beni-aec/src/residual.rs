use crate::{
    B, K, N,
    fft::{C, Fft},
};
use std::collections::VecDeque;

#[derive(Clone)]
struct Spectrum {
    error: [C; K],
    residual: [f32; K],
    double_residual: [f32; K],
}
pub(crate) struct Evidence {
    pub strong: bool,
    pub nl_strong: bool,
    pub nl_excess: bool,
    pub nl_loud: bool,
    pub neutral: bool,
    pub loud: bool,
    pub env_corr: f32,
}
struct Synth {
    gain: [f32; K],
    tail: [f32; B],
}
impl Default for Synth {
    fn default() -> Self {
        Self {
            gain: [1.; K],
            tail: [0.; B],
        }
    }
}
impl Synth {
    fn render(
        &mut self,
        s: &Spectrum,
        double: bool,
        fft: &mut Fft,
        window: &[f32; N],
        phase: &[C; K],
    ) -> [f32; B] {
        let (beta, floor) = if double {
            (1., 0.25119)
        } else {
            (2., 0.0031623)
        };
        let raw: [f32; K] = std::array::from_fn(|i| {
            (1. - beta
                * (if double {
                    s.double_residual[i]
                } else {
                    s.residual[i]
                })
                / (s.error[i].norm_sqr() + 1e-12))
                .max(floor)
                .sqrt()
        });
        let mut freq = std::array::from_fn::<_, K, _>(|i| {
            let g = (raw[i.saturating_sub(1)] + 2. * raw[i] + raw[(i + 1).min(K - 1)]) * 0.25;
            self.gain[i] = if g < self.gain[i] {
                g
            } else {
                0.6 * self.gain[i] + 0.4 * g
            };
            self.gain[i] * s.error[i] * phase[i]
        });
        let mut t = [0.; N];
        fft.inverse(&mut freq, &mut t);
        std::array::from_fn(|i| {
            let y = self.tail[i] + t[i] * window[i];
            self.tail[i] = t[B + i] * window[B + i];
            y
        })
    }
}
pub(crate) struct Residual {
    fft: Fft,
    phase: [C; K],
    window: [f32; N],
    previous: [[f32; B]; 4],
    held: [f32; K],
    x_held: [f32; K],
    s_dd_nl: [f32; K],
    s_xx_nl: [f32; K],
    prev_x_env: f32,
    env_stats: [f32; 5], // [mean_d, mean_x, var_d, var_x, cov_dx]
    eta: [f32; K],
    noise: [f32; K],
    auto_e: [f32; K],
    auto_y: [f32; K],
    cross: [C; K],
    far_max: VecDeque<[f32; K]>,
    frames: VecDeque<Spectrum>,
    synth: Synth,
    last_power: [f32; 3],
    block: usize,
    voiced_buf: [f32; 480],
}
impl Default for Residual {
    fn default() -> Self {
        Self {
            fft: Fft::new(N),
            phase: std::array::from_fn(|i| {
                // Preserve the HPF magnitude but compensate its phase in the ASR WOLA.
                if i == 0 {
                    return C::default();
                }
                let z = C::from_polar(1., -std::f32::consts::TAU * i as f32 / N as f32);
                let h = (1. - z) * (1. - z) / (1. - 1.9444777 * z + 0.9459779 * z * z);
                h.conj() / h.norm().max(1e-12)
            }),
            window: std::array::from_fn(|i| (std::f32::consts::PI * i as f32 / N as f32).sin()),
            previous: [[0.; B]; 4],
            held: [0.; K],
            x_held: [0.; K],
            s_dd_nl: [0.; K],
            s_xx_nl: [0.; K],
            prev_x_env: 0.,
            env_stats: [0.; 5],
            eta: [0.25119; K],
            noise: [1e-7; K],
            auto_e: [0.; K],
            auto_y: [0.; K],
            cross: [C::default(); K],
            far_max: VecDeque::new(),
            frames: VecDeque::with_capacity(60),
            synth: Synth::default(),
            last_power: [0.; 3],
            block: 0,
            voiced_buf: [0.; 480],
        }
    }
}
impl Residual {
    /// Reset delay-dependent tracking on relock while keeping the learned room
    /// acoustic power gain (s_dd_nl / s_xx_nl) for delay-agnostic loud barge-in.
    pub fn reset_nl_tracking(&mut self) {
        self.x_held.fill(0.);
        self.prev_x_env = 0.;
        self.env_stats = [0.; 5];
    }
    #[allow(clippy::too_many_arguments)]
    pub fn analyze(
        &mut self,
        error: &[f32; B],
        echo: &[f32; B],
        far: &[f32; B],
        aligned: &[f32; B],
        learn: bool,
        learn_nl: bool,
        use_nl_mask: bool,
        has_nl_model: bool,
        idle: bool,
        motion: bool,
        ratio: f32,
        erle_db: f32,
        check_override: bool,
        aligned_power: f32,
        path: &[f32; K],
    ) -> Evidence {
        let mut spectra = [[C::default(); K]; 4];
        for (k, src) in [error, echo, far, aligned].iter().enumerate() {
            let mut t = std::array::from_fn::<_, N, _>(|i| {
                self.window[i]
                    * if i < B {
                        self.previous[k][i]
                    } else {
                        src[i - B]
                    }
            });
            self.fft.forward(&mut t, &mut spectra[k]);
            self.previous[k] = **src;
        }
        let [e, y, x, xa] = spectra;
        let xp = x.map(|v| v.norm_sqr());
        if self.far_max.len() == 80 {
            self.far_max.pop_front();
        }
        self.far_max.push_back(xp);
        for i in 0..K {
            self.held[i] = y[i].norm_sqr().max(0.71 * self.held[i]);
            // 100 ms reverb + cross-device jitter-buffer hold on aligned reference power.
            self.x_held[i] = xa[i].norm_sqr().max(0.90 * self.x_held[i]);
        }
        let floor = 0.001 * self.held.iter().sum::<f32>() / K as f32;
        let nl_floor = 0.002 * self.x_held.iter().sum::<f32>() / K as f32;
        let mut res = [0.; K];
        let mut double_residual = [0.; K];
        let calibrated = 0.7 * 10f32.powf(-erle_db / 10.);
        let (mut es, mut rs, mut ns, mut coh, mut count, mut loud) = (0., 0., 0., 0., 0, 0);
        let (mut ds_band, mut x_band, mut nl_rs, mut nl_count) = (0., 0., 0., 0);
        let (mut nl_loud_rs, mut nl_loud_bins) = (0., 0);
        for i in 0..K {
            let ep = e[i].norm_sqr();
            let yp = y[i].norm_sqr();
            let dp = (e[i] + y[i]).norm_sqr();
            let xap = xa[i].norm_sqr();
            let h2 = if self.s_xx_nl[i] > 1e-8 {
                (self.s_dd_nl[i] / self.s_xx_nl[i]).clamp(0., 8.)
            } else {
                0.
            };
            let nl_pred = 1.6 * h2 * self.x_held[i] + nl_floor;
            if use_nl_mask {
                res[i] = 2.0 * h2 * self.x_held[i] + nl_floor;
                double_residual[i] = 0.55 * nl_pred;
            } else {
                res[i] = self.eta[i] * self.held[i] + floor;
                double_residual[i] = self.eta[i].min(calibrated) * self.held[i] + floor;
            }
            if idle {
                self.noise[i] = 0.98 * self.noise[i] + 0.02 * ep;
            }
            self.auto_e[i] = 0.75 * self.auto_e[i] + 0.25 * ep;
            self.auto_y[i] = 0.75 * self.auto_y[i] + 0.25 * yp;
            self.cross[i] = 0.75 * self.cross[i] + 0.25 * e[i] * y[i].conj();
            if (6..=76).contains(&i) {
                // During convergence eta's slow downward release still describes the previous FG.
                // Bound the decision estimate by the independently measured far-only ERLE
                // on the reverb-held echo power; leave the conservative ASR mask untouched.
                let expected = double_residual[i] + self.noise[i];
                es += ep;
                rs += expected;
                ns += self.noise[i];
                count += usize::from(ep > 4. * expected);
                coh += self.cross[i].norm_sqr() / (self.auto_e[i] * self.auto_y[i] + 1e-14);
                ds_band += dp;
                x_band += xap;
                let nl_exp = nl_pred + self.noise[i];
                nl_rs += nl_exp;
                nl_count += usize::from(dp > 2.8 * nl_exp);
                if (check_override && path[i] > 0.) || has_nl_model {
                    let tx_max = self.far_max.iter().map(|v| v[i]).fold(0f32, f32::max);
                    if check_override && path[i] > 0. {
                        loud += usize::from(dp > 8. * tx_max * path[i] + 8. * self.noise[i]);
                    }
                    if has_nl_model {
                        let bound = 2.0 * h2 * tx_max + nl_floor + self.noise[i];
                        nl_loud_rs += bound;
                        nl_loud_bins += usize::from(dp > 4.5 * bound && dp > 8. * self.noise[i]);
                    }
                }
            }
        }
        // Track phase-free envelope correlation between d(t) and aligned x(t - 10 ms)
        // so non-phase-coherent speakers (e.g., robot Opus jitter buffers) can validate lock.
        let d_env = ds_band.sqrt();
        let x_env = self.prev_x_env;
        self.prev_x_env = x_band.sqrt();
        if !idle && aligned_power > 3.16e-6 {
            let a = 0.985;
            let b = 1. - a;
            let dm = d_env - self.env_stats[0];
            let xm = x_env - self.env_stats[1];
            self.env_stats[0] += b * dm;
            self.env_stats[1] += b * xm;
            self.env_stats[2] = a * self.env_stats[2] + b * dm * dm;
            self.env_stats[3] = a * self.env_stats[3] + b * xm * xm;
            self.env_stats[4] = a * self.env_stats[4] + b * dm * xm;
        }
        let env_corr = (self.env_stats[4]
            / (self.env_stats[2] * self.env_stats[3] + 1e-14).sqrt())
        .clamp(-1., 1.);
        let p = aligned_power;
        let onset = p > 10.
            * self
                .last_power
                .iter()
                .copied()
                .fold(f32::INFINITY, f32::min)
                .max(3.16e-6);
        self.last_power[self.block % 3] = p;
        self.block += 1;
        // Weak near-end speech can be spread across many bins while a few
        // held echo peaks dominate total power. With a converged linear path
        // and low echo coherence, require 3 dB of broadband excess instead of
        // 6 dB. Keep the per-bin, voicing, motion and onset guards unchanged.
        let excess = if motion {
            15.85
        } else if erle_db >= 15. && coh / 71. < 0.25 && !use_nl_mask {
            2.
        } else {
            3.981
        };
        let strong = !onset
            && es > rs * excess
            && count >= 22
            && es > 7.943 * ns
            && crate::power(error) > 1e-6
            && ratio >= 0.7
            && coh / 71. < 0.4;
        let nl_excess = ds_band > nl_rs * 2.2 && ds_band > 5. * ns;
        let nl_strong = !onset
            && env_corr < 0.72
            && ds_band > nl_rs * if motion { 12.6 } else { 2.8 }
            && nl_count >= 18
            && ds_band > 6.31 * ns
            && crate::power(error) > 2e-6;
        let nl_loud = has_nl_model
            && !onset
            && ds_band > nl_loud_rs * if motion { 15.85 } else { 4.5 }
            && nl_loud_bins >= 22
            && ds_band > 10. * ns
            && crate::power(error) > 4e-6;
        if learn && !strong {
            for i in 0..K {
                let q = (e[i].norm_sqr() / (self.held[i] + 1e-12)).clamp(0.001, 0.5012);
                let a = if q > self.eta[i] { 0.9 } else { 0.999 };
                self.eta[i] = a * self.eta[i] + (1. - a) * q;
            }
        }
        // Estimate Wiener power transfer H^2[k] = EMA((|D|^2 - N)+) / EMA(X_held)
        // (ratio of EMAs never explodes during reference pauses, unlike EMA of a ratio).
        if learn_nl && !nl_strong && (!use_nl_mask || (!nl_excess && env_corr >= 0.35)) {
            let a = if !use_nl_mask { 0.96 } else { 0.994 };
            let b = 1. - a;
            for i in 0..K {
                let dp = (e[i] + y[i]).norm_sqr();
                let excess_d = (dp - self.noise[i]).max(0.);
                self.s_dd_nl[i] = a * self.s_dd_nl[i] + b * excess_d;
                self.s_xx_nl[i] = a * self.s_xx_nl[i] + b * self.x_held[i];
            }
        }
        self.voiced_buf.copy_within(B.., 0);
        self.voiced_buf[2 * B..].copy_from_slice(error);
        if self.frames.len() == 60 {
            self.frames.pop_front();
        }
        self.frames.push_back(Spectrum {
            error: e,
            residual: res,
            double_residual,
        });
        Evidence {
            strong,
            nl_strong,
            nl_excess,
            nl_loud,
            loud: loud >= 29,
            neutral: onset,
            env_corr,
        }
    }
    pub fn voiced(&self) -> bool {
        // At 4 kHz the 10..50-sample lags cover 2.5..12.5 ms.
        let v: [f32; 120] =
            std::array::from_fn(|i| self.voiced_buf[4 * i..4 * i + 4].iter().sum::<f32>());
        (10..=50).any(|lag| {
            let (mut ab, mut aa, mut bb) = (0., 0., 0.);
            for i in lag..120 {
                ab += v[i] * v[i - lag];
                aa += v[i] * v[i];
                bb += v[i - lag] * v[i - lag];
            }
            ab > 0.35 * (aa * bb + 1e-16).sqrt()
        })
    }
    pub fn render(&mut self, double: bool) -> [f32; B] {
        self.synth.render(
            self.frames.back().unwrap(),
            double,
            &mut self.fft,
            &self.window,
            &self.phase,
        )
    }
    pub fn preroll(&mut self, evidence_blocks: usize) -> Vec<f32> {
        let mut synth = Synth::default();
        let mut pcm = Vec::new();
        for s in self
            .frames
            .iter()
            .skip(self.frames.len().saturating_sub(26 + evidence_blocks))
        {
            pcm.extend(synth.render(s, true, &mut self.fft, &self.window, &self.phase));
        }
        self.synth = synth;
        pcm
    }
}
