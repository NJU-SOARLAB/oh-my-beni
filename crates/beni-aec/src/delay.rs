use crate::{
    B,
    fft::{C, Fft},
    reference::Decimator,
};
const N: usize = 4096;
pub(crate) struct Delay {
    x: [f32; N],
    d: [f32; 1024],
    samples: usize,
    hop: usize,
    xlp: Decimator<32, 4>,
    dlp: Decimator<32, 4>,
    fft: Fft,
    cross: Vec<C>,
    freq: Vec<C>,
    ref_freq: Vec<C>,
    time: Vec<f32>,
    candidate: f32,
    reacquiring: bool,
    streak: u8,
    pub locked: bool,
    pub lag: f32,
    active: [bool; 40],
    blocks: usize,
}
impl Default for Delay {
    fn default() -> Self {
        Self {
            x: [0.; N],
            d: [0.; 1024],
            samples: 0,
            hop: 0,
            xlp: Decimator::new(0.225, 6.2),
            dlp: Decimator::new(0.225, 6.2),
            fft: Fft::new(N),
            cross: vec![C::default(); N / 2 + 1],
            freq: vec![C::default(); N / 2 + 1],
            ref_freq: vec![C::default(); N / 2 + 1],
            time: vec![0.; N],
            candidate: -1000.,
            reacquiring: false,
            streak: 0,
            locked: false,
            lag: 0.,
            active: [false; 40],
            blocks: 0,
        }
    }
}
impl Delay {
    pub fn reset(&mut self) {
        self.locked = false;
        self.streak = 0;
        self.cross.fill(C::default());
    }
    pub fn push(&mut self, x: &[f32; B], d: &[f32; B], poor: bool) -> bool {
        self.active[self.blocks % 40] = crate::power(x) > 3.1623e-5;
        self.blocks += 1;
        for (&x, &d) in x.iter().zip(d) {
            if let (Some(x), Some(d)) = (self.xlp.push(x), self.dlp.push(d)) {
                self.x[self.samples % N] = x;
                self.d[self.samples % 1024] = d;
                self.samples += 1;
                self.hop += 1;
            }
        }
        let hop = if self.locked && !poor { 512 } else { 256 };
        if self.hop < hop {
            return false;
        }
        self.hop -= hop;
        if self.active.iter().filter(|a| **a).count() < 15 {
            self.streak = 0;
            return false;
        }
        for (i, v) in self.time.iter_mut().enumerate() {
            *v = self.x[(self.samples + i) % N];
        }
        self.fft.forward(&mut self.time, &mut self.ref_freq);
        self.time[..N - 1024].fill(0.);
        for (i, v) in self.time[N - 1024..].iter_mut().enumerate() {
            *v = self.d[(self.samples + i) % 1024];
        }
        self.fft.forward(&mut self.time, &mut self.freq);
        if poor && !self.reacquiring {
            // Start a new cross-spectrum average when the old path fails validation.
            self.cross.fill(C::default());
            self.streak = 0;
        }
        self.reacquiring = poor;
        let alpha = if self.locked && !poor { 0.85 } else { 0.7 };
        for (i, v) in self.freq.iter_mut().enumerate() {
            let c = &mut self.cross[i];
            *c = *c * alpha + *v * self.ref_freq[i].conj() * (1. - alpha);
            *v = if (308..=1843).contains(&i) {
                *c / (c.norm() + 1e-10)
            } else {
                C::default()
            };
        }
        self.fft.inverse(&mut self.freq, &mut self.time);
        let r = &self.time[..=3072];
        let max = (0..r.len())
            .max_by(|&a, &b| r[a].abs().total_cmp(&r[b].abs()))
            .unwrap();
        let peak = r[max].abs();
        let idx = (max.saturating_sub(160).max(1)..max)
            .find(|&i| {
                r[i].abs() >= peak * 0.5012
                    && r[i].abs() > r[i - 1].abs()
                    && r[i].abs() >= r[i + 1].abs()
            })
            .unwrap_or(max);
        let (mut sum, mut sq, mut count, mut second) = (0., 0., 0., 0f32);
        for (i, &v) in r.iter().enumerate() {
            if i.abs_diff(max) > 20 {
                sum += v;
                sq += v * v;
                count += 1.;
            }
            if i + 8 < idx || i > idx + 160 {
                second = second.max(v.abs());
            }
        }
        let mean = sum / count;
        let psr = (peak - mean) / (sq / count - mean * mean).max(1e-12).sqrt();
        let threshold = if self.locked && !poor { 10. } else { 8. };
        if psr < threshold || peak < 1.4 * second {
            self.streak = 0;
            return false;
        }
        let (a, b, c) = (
            r[idx.saturating_sub(1)].abs(),
            r[idx].abs(),
            r[(idx + 1).min(3072)].abs(),
        );
        let offset = if 2. * b > a + c {
            (0.5 * (c - a) / (2. * b - a - c)).clamp(-0.5, 0.5)
        } else {
            0.
        };
        let lag = (idx as f32 + offset) * 4.;
        if self.locked && (lag - self.lag).abs() <= 96. {
            self.streak = 0;
            return false;
        }
        if (lag - self.candidate).abs() > 16. {
            self.streak = 0
        }
        self.candidate = lag;
        self.streak += 1;
        let needed = if !self.locked {
            3
        } else if poor {
            2
        } else {
            4
        };
        if self.streak < needed {
            return false;
        }
        self.lag = lag;
        self.locked = true;
        self.streak = 0;
        true
    }
}
