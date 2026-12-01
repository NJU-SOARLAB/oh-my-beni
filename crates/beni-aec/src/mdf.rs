use crate::{
    B, K, N,
    fft::{C, Fft},
    power,
};
const M: usize = 20;
type Bank = Vec<[C; K]>;
#[derive(Default)]
struct Guard {
    better: u16,
    persistent: u16,
    worse: u16,
    diverged: u16,
}
#[derive(Debug, PartialEq)]
enum Update {
    Keep,
    Copy,
    Restore,
    Reset,
}
fn streak(value: &mut u16, test: bool) {
    *value = if test { value.saturating_add(1) } else { 0 };
}
impl Guard {
    fn decide(&mut self, short: [f32; 3], long: [f32; 3], instant: [f32; 3], copy: bool) -> Update {
        let [d, f, b] = short;
        let [dl, fl, bl] = long;
        streak(&mut self.better, b < 0.5 * f);
        streak(&mut self.persistent, bl < 0.79 * fl);
        streak(&mut self.worse, b > 2. * f);
        streak(&mut self.diverged, fl > 1.12 * dl);
        if self.diverged >= 20 || !long.iter().all(|x| x.is_finite()) {
            Update::Reset
        } else if self.worse >= 5 {
            Update::Restore
        } else if copy
            && b < 0.9 * d
            && (instant[2] < 0.25 * instant[1] || self.better >= 3 || self.persistent >= 15)
        {
            Update::Copy
        } else {
            Update::Keep
        }
    }
}
pub(crate) struct Mdf {
    fft: Fft,
    fg: Bank,
    stable: Option<Bank>,
    bg: Bank,
    x: Bank,
    prev: [f32; B],
    s: [f32; K],
    k: usize,
    direct_history: [f32; 3 * B],
    xpower: [f32; M],
    pub short: [f32; 3],
    pub long: [f32; 3],
    guard: Guard,
    slow: usize,
}
impl Default for Mdf {
    fn default() -> Self {
        let bank = || vec![[C::default(); K]; M];
        Self {
            fft: Fft::new(N),
            fg: bank(),
            stable: None,
            bg: bank(),
            x: bank(),
            prev: [0.; B],
            s: [0.; K],
            k: 0,
            direct_history: [0.; 3 * B],
            xpower: [0.; M],
            short: [0.; 3],
            long: [0.; 3],
            guard: Guard::default(),
            slow: 0,
        }
    }
}
pub(crate) struct Linear {
    pub error: [f32; B],
    pub echo: [f32; B],
    pub reset: bool,
}
impl Mdf {
    pub fn peak(&mut self) -> f32 {
        let mut h = [0.; 4 * B];
        for (dst, w) in h.chunks_exact_mut(B).zip(&self.fg) {
            let mut t = [0.; N];
            self.fft.inverse(&mut w.clone(), &mut t);
            dst.copy_from_slice(&t[..B]);
        }
        let p = (0..h.len())
            .max_by(|&a, &b| h[a].abs().total_cmp(&h[b].abs()))
            .unwrap();
        let (mut sum, mut pos) = (0., 0.);
        for i in p.saturating_sub(6)..=(p + 6).min(h.len() - 1) {
            let v = h[i] * h[i];
            sum += v;
            pos += i as f32 * v;
        }
        if sum < 1e-12 { B as f32 } else { pos / sum }
    }
    pub fn response_power(&self) -> [f32; K] {
        std::array::from_fn(|i| self.fg.iter().map(|w| w[i].norm_sqr()).sum())
    }
    pub fn save_stable_path(&mut self) {
        self.stable
            .get_or_insert_with(|| self.fg.clone())
            .clone_from_slice(&self.fg);
    }
    pub fn realign(&mut self) {
        if let Some(stable) = &self.stable {
            self.fg.clone_from_slice(stable);
        }

        self.bg.clone_from_slice(&self.fg);
        self.x.fill([C::default(); K]);
        self.s.fill(0.);
        self.prev.fill(0.);
        self.direct_history.fill(0.);
        self.guard = Guard::default();
        self.long = [0.; 3];
        self.short = [0.; 3];
    }
    // The direct path straddles the first partition boundary. Precondition the
    // shadow update there: a short least-squares projection on the two adjacent
    // partitions tracks a moving fractional impulse faster than a 3200-tap NLMS.
    fn direct_update(&mut self, error: &[f32; B]) {
        const WIDTH: usize = 13;
        let history = &self.direct_history;
        let mut residual = *error;
        let mut change = [0.; WIDTH];
        for _ in 0..3 {
            let (mut best, mut gain, mut reduction) = (0, 0., 0.);
            for j in 0..WIDTH {
                let start = B + 6 - j;
                let (mut xy, mut xx) = (0., 0.0001);
                for i in (0..B).step_by(2) {
                    let x = history[start + i];
                    xy += x * residual[i];
                    xx += x * x;
                }
                let decrease = xy * xy / xx;
                if decrease > reduction {
                    reduction = decrease;
                    best = j;
                    gain = xy / xx;
                }
            }
            let start = B + 6 - best;
            for i in 0..B {
                residual[i] -= gain * history[start + i];
            }
            change[best] += gain;
        }
        // Use alternate samples as validation so near speech cannot train the direct tap.
        let improvement = (1..B)
            .step_by(2)
            .map(|i| error[i] * error[i] - residual[i] * residual[i])
            .sum::<f32>();
        if improvement < 0.05 * B as f32 * power(error) {
            return;
        }
        for m in 0..2 {
            let mut t = [0.; N];
            let mut freq = [C::default(); K];
            for (j, &v) in change.iter().enumerate() {
                let p = B + j - 6;
                if p / B == m {
                    t[p % B] = 0.7 * v;
                }
            }
            self.fft.forward(&mut t, &mut freq);
            for (w, dw) in self.bg[m].iter_mut().zip(freq) {
                *w += dw;
            }
        }
    }
    pub fn process(&mut self, x: &[f32; B], d: &[f32; B], adapt: bool, copy: bool) -> Linear {
        self.direct_history.copy_within(B.., 0);
        self.direct_history[2 * B..].copy_from_slice(x);
        let head = self.k % M;
        let mut t = [0.; N];
        t[..B].copy_from_slice(&self.prev);
        t[B..].copy_from_slice(x);
        self.prev = *x;
        for (s, v) in self.s.iter_mut().zip(self.x[head]) {
            *s -= v.norm_sqr();
        }
        self.fft.forward(&mut t, &mut self.x[head]);
        for (s, v) in self.s.iter_mut().zip(self.x[head]) {
            *s += v.norm_sqr();
        }
        if self.k % 100 == 0 {
            self.s = std::array::from_fn(|i| self.x.iter().map(|v| v[i].norm_sqr()).sum());
        }
        self.k += 1;
        self.xpower[head] = power(x);
        let mut yf = [C::default(); K];
        let mut yb = yf;
        for m in 0..M {
            let xs = &self.x[(head + M - m) % M];
            for i in 0..K {
                yf[i] += self.fg[m][i] * xs[i];
                yb[i] += self.bg[m][i] * xs[i];
            }
        }
        self.fft.inverse(&mut yf, &mut t);
        let echo = std::array::from_fn(|i| t[B + i]);
        let mut error = std::array::from_fn(|i| d[i] - echo[i]);
        self.fft.inverse(&mut yb, &mut t);
        let eb: [f32; B] = std::array::from_fn(|i| d[i] - t[B + i]);
        let energies = [power(d), power(&error), power(&eb)];
        for i in 0..3 {
            self.short[i] = 0.7 * self.short[i] + 0.3 * energies[i];
            self.long[i] = 0.95 * self.long[i] + 0.05 * energies[i];
        }
        if self.short[1] > self.short[0] || energies[1] > energies[0] {
            error = *d
        }
        let mut reset = false;
        if adapt && self.xpower.iter().sum::<f32>() > M as f32 * 3.1623e-6 {
            let mut update = self.guard.decide(self.short, self.long, energies, copy);
            // Average transfer energy (Parseval), independent of FFT normalization.
            if self.k % 20 == 0
                && self.fg.iter().flatten().map(|c| c.norm_sqr()).sum::<f32>() > 100. * K as f32
            {
                update = Update::Reset
            }
            match update {
                Update::Copy => {
                    self.fg.clone_from_slice(&self.bg);
                    self.guard = Guard::default();
                }
                Update::Restore => {
                    self.bg.clone_from_slice(&self.fg);
                    self.slow = 20;
                    self.guard = Guard::default();
                }
                Update::Reset => {
                    self.fg.fill([C::default(); K]);
                    self.bg.fill([C::default(); K]);
                    self.guard = Guard::default();
                    self.long = [0.; 3];
                    self.short = [0.; 3];
                    reset = true;
                }
                Update::Keep => {}
            }
            if copy && !reset && update != Update::Restore {
                self.direct_update(&eb);
            }
            let mu = if self.slow > 0 {
                self.slow -= 1;
                0.3
            } else {
                0.6
            };
            t[..B].fill(0.);
            t[B..].copy_from_slice(&eb);
            let mut g = [C::default(); K];
            self.fft.forward(&mut t, &mut g);
            for i in 0..K {
                g[i] *= mu / (self.s[i].max(0.) + 0.0064);
            }
            for m in 0..M {
                let xs = &self.x[(head + M - m) % M];
                let w = &mut self.bg[m];
                for i in 0..K {
                    w[i] += xs[i].conj() * g[i];
                }
                self.fft.inverse(w, &mut t);
                t[B..].fill(0.);
                self.fft.forward(&mut t, w);
            }
        }
        Linear { error, echo, reset }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn two_path_guards() {
        let mut g = Guard::default();
        assert_eq!(
            g.decide([1., 1., 0.1], [1., 1., 0.1], [1., 1., 0.1], false),
            Update::Keep
        );
        assert_eq!(
            g.decide([1., 1., 0.1], [1., 1., 0.1], [1., 1., 0.1], true),
            Update::Copy
        );
        for _ in 0..4 {
            assert_eq!(
                g.decide([1., 0.1, 1.], [1., 0.1, 1.], [1.; 3], true),
                Update::Keep
            );
        }
        assert_eq!(
            g.decide([1., 0.1, 1.], [1., 0.1, 1.], [1.; 3], true),
            Update::Restore
        );
        for _ in 0..19 {
            g.decide([1.; 3], [1., 2., 2.], [1.; 3], true);
        }
        assert_eq!(
            g.decide([1.; 3], [1., 2., 2.], [1.; 3], true),
            Update::Reset
        );
    }
}

#[cfg(test)]
mod convergence {
    use super::*;
    #[test]
    fn identity_and_exact_time_constraint() {
        let mut a = Mdf::default();
        let mut seed = 912u32;
        let mut ratio = 0.;
        for _ in 0..1800 {
            let x = std::array::from_fn(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed as f32 / 2147483648. - 1.) * 0.2
            });
            a.process(&x, &x, true, true);
            ratio = 10. * (a.long[0] / a.long[1].max(1e-18)).log10();
        }
        println!("MDF identity {ratio:.2} dB");
        assert!(ratio > 40.);
        for w in &a.bg {
            let mut time = [0.; N];
            a.fft.inverse(&mut w.clone(), &mut time);
            assert!(time[B..].iter().all(|x| x.abs() < 1e-6));
        }
    }
}
