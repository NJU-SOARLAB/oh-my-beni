use crate::B;
use std::f64::consts::PI;

fn i0(x: f64) -> f64 {
    let mut sum = 1.;
    let mut term = 1.;
    for k in 1..24 {
        term *= (x / (2 * k) as f64).powi(2);
        sum += term;
    }
    sum
}

fn kernel<const N: usize>(cutoff: f64, beta: f64, center: f64) -> [f32; N] {
    let mut taps = std::array::from_fn(|i| {
        let u = 2. * i as f64 / (N - 1) as f64 - 1.;
        let t = PI * cutoff * (i as f64 - center);
        let sinc = if t.abs() < 1e-12 { 1. } else { t.sin() / t };
        (cutoff * sinc * i0(beta * (1. - u * u).sqrt()) / i0(beta)) as f32
    });
    let sum: f32 = taps.iter().sum();
    taps.iter_mut().for_each(|v| *v /= sum);
    taps
}

/// FIR decimator. Only evaluate the polyphase sum on an output sample.
pub struct Decimator<const N: usize = 96, const FACTOR: usize = 3> {
    taps: [f32; N],
    history: [f32; N],
    pos: usize,
    phase: usize,
}
impl<const N: usize, const FACTOR: usize> Decimator<N, FACTOR> {
    pub(crate) fn new(cutoff: f64, beta: f64) -> Self {
        Self {
            taps: kernel(cutoff, beta, (N - 1) as f64 / 2.),
            history: [0.; N],
            pos: 0,
            phase: 0,
        }
    }
    pub fn push(&mut self, x: f32) -> Option<f32> {
        self.pos = (self.pos + N - 1) % N;
        self.history[self.pos] = x;
        self.phase = (self.phase + 1) % FACTOR;
        if self.phase != 0 {
            return None;
        }
        Some(
            (0..N)
                .map(|i| self.taps[i] * self.history[(self.pos + i) % N])
                .sum(),
        )
    }
}
impl Default for Decimator {
    fn default() -> Self {
        Self::new(1. / 3., 6.2)
    }
}

const CAP: usize = 65_536;
pub struct RefRing {
    samples: Box<[f32]>,
    pub r_w: i64,
    pub segment_start: i64,
    pub blank_until: i64,
}
impl Default for RefRing {
    fn default() -> Self {
        Self {
            samples: vec![0.; CAP].into_boxed_slice(),
            r_w: 0,
            segment_start: 0,
            blank_until: 0,
        }
    }
}
impl RefRing {
    pub fn write(&mut self, wall: i64, data: &[f32]) {
        if wall - self.r_w >= 640 {
            for i in self.r_w.max(wall - CAP as i64)..wall {
                self.samples[i as usize & (CAP - 1)] = 0.;
            }
            self.r_w = wall;
            self.segment_start = wall;
        }
        for &v in data {
            self.samples[self.r_w as usize & (CAP - 1)] = v;
            self.r_w += 1;
        }
    }
    #[inline]
    pub fn get(&self, i: i64) -> f32 {
        if i < 0 || i >= self.r_w || self.r_w - i > CAP as i64 {
            0.
        } else {
            self.samples[i as usize & (CAP - 1)]
        }
    }
}

pub struct FracReader {
    table: Vec<[f32; 16]>,
    pub position: f64,
    pub rate: f64,
    pub drift: f64,
}
impl Default for FracReader {
    fn default() -> Self {
        Self {
            table: (0..=256)
                .map(|p| kernel(1., 8., 7. + p as f64 / 256.))
                .collect(),
            position: 0.,
            rate: 1.,
            drift: 0.,
        }
    }
}
impl FracReader {
    pub fn read(&mut self, ring: &RefRing) -> [f32; B] {
        std::array::from_fn(|_| {
            let base = self.position.floor() as i64;
            let phase = (self.position - base as f64) * 256.;
            let p = (phase as usize).min(255);
            let t = (phase - p as f64) as f32;
            self.position += self.rate;
            (0..16)
                .map(|j| {
                    let a = self.table[p][j];
                    let b = self.table[p + 1][j];
                    ring.get(base + j as i64 - 7) * (a + t * (b - a))
                })
                .sum()
        })
    }
    pub fn steer(&mut self, peak: f32) {
        let e = peak as f64 - B as f64;
        self.drift = (self.drift - 6.2e-6 * e * 0.2).clamp(-800e-6, 800e-6);
        self.rate = 1. + self.drift - 39e-6 * e;
    }
}

#[derive(Default)]
pub(crate) struct HighPass {
    z1: f32,
    z2: f32,
}
impl HighPass {
    pub fn apply(&mut self, x: f32) -> f32 {
        // Bilinear transform, Butterworth Q = 1/sqrt(2), fs=16000, fc=100.
        let y = 0.9726139 * x + self.z1;
        self.z1 = -1.9452278 * x + 1.9444777 * y + self.z2;
        self.z2 = 0.9726139 * x - 0.9459779 * y;
        y
    }
}
