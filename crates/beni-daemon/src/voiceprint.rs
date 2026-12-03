//! Pure-Rust zero-dependency multi-speaker voiceprint (声纹/音色) enrollment & verification engine.
//!
//! Designed for cross-platform deployment across macOS, Linux, and iOS (`BeniMobile.xcframework`)
//! with zero model downloads and zero C++/ONNX linker dependencies:
//! - 16 kHz mono DC high-pass + pre-emphasis (`0.97`)
//! - Adaptive SNR-weighted voiced-frame VAD
//! - 512-pt radix-2 FFT -> 40-band Log-Mel -> 20 MFCC (`c1..c20`, energy-invariant)
//! - Order-16 Levinson-Durbin all-pole LPC -> 16 LPCC (`lpcc1..lpcc16`)
//! - Stride-2 8 kHz decimated YIN F0 pitch estimator (semitone median / IQR) + spectral descriptors
//! - 31-D voiced-frame deterministic K-Means++ VQ-Codebook (`K=24`) + fixed-scale utterance supervector
//! - Bayesian-shrunk Leave-One-Out per-member self-calibration (default threshold `0.76`, ~3.5 ms CPU)
//!
//! Persists enrolled household member profiles atomically with `0600` permissions at
//! `secrets/voiceprints.json` (gitignored, never committed).

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::f32::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const SR: usize = 16_000;
const FRAME_LEN: usize = 400; // 25 ms @ 16 kHz
const HOP_LEN: usize = 160; // 10 ms @ 16 kHz
const FFT_LEN: usize = 512;
const N_BINS: usize = FFT_LEN / 2 + 1;
const N_MELS: usize = 40;
const N_MFCC: usize = 20; // c1..c20 (drop gain-dependent c0)
const LPC_ORDER: usize = 16;
const N_LPCC: usize = 16; // lpcc1..lpcc16
const FRAME_FEAT_DIM: usize = 31; // 18 liftered MFCC + 12 liftered LPCC + 1 frame F0 (semitones)
const CODEBOOK_K: usize = 24;
const MAX_SAMPLES_PER_MEMBER: usize = 8;
const MAX_STORED_VOICED_FRAMES_PER_SAMPLE: usize = 64;

pub const DEFAULT_VOICEPRINT_THRESHOLD: f32 = 0.76;
pub const MIN_VOICEPRINT_THRESHOLD: f32 = 0.45;
pub const MAX_VOICEPRINT_THRESHOLD: f32 = 0.95;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum VoiceprintMode {
    /// Voiceprint extraction and gating completely bypassed (zero overhead).
    #[default]
    Off,
    /// Identify matching household speakers and tag transcripts/events without blocking strangers.
    TagOnly,
    /// Strict household whitelist: block unrecognized speakers (`ignored_non_whitelist`).
    Whitelist,
}

impl VoiceprintMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::TagOnly => "tag_only",
            Self::Whitelist => "whitelist",
        }
    }
}

/// Pluggable backend abstraction so an opt-in neural (ONNX/CoreML) verifier can be added later
/// while shipping the zero-download pure-Rust V3 acoustic engine out of the box everywhere.
pub trait VoiceprintBackend: Send + Sync {
    fn name(&self) -> &'static str;
    fn extract_features(&self, samples_16k: &[f32]) -> Option<UtteranceFeatures>;
    fn score(&self, probe: &UtteranceFeatures, member: &VoiceprintMember) -> (f32, f32);
}

// ---------------- Pure-Rust DSP Tables & Primitives ----------------

struct DspTables {
    hann: [f32; FRAME_LEN],
    mel_fb: Vec<Vec<(usize, f32)>>,
    dct: [[f32; N_MELS]; N_MFCC],
    bin_freqs: [f32; N_BINS],
}

static DSP_TABLES: OnceLock<DspTables> = OnceLock::new();

fn dsp_tables() -> &'static DspTables {
    DSP_TABLES.get_or_init(DspTables::new)
}

impl DspTables {
    fn new() -> Self {
        let mut hann = [0.0f32; FRAME_LEN];
        for (i, slot) in hann.iter_mut().enumerate() {
            *slot = 0.5 * (1.0 - (2.0 * PI * i as f32 / (FRAME_LEN - 1) as f32).cos());
        }
        let hz_to_mel = |hz: f32| 2595.0 * (1.0 + hz / 700.0).log10();
        let mel_to_hz = |mel: f32| 700.0 * (10f32.powf(mel / 2595.0) - 1.0);
        let mel_min = hz_to_mel(80.0);
        let mel_max = hz_to_mel(7600.0);
        let mut edges = Vec::with_capacity(N_MELS + 2);
        for m in 0..(N_MELS + 2) {
            let mel = mel_min + (mel_max - mel_min) * (m as f32) / ((N_MELS + 1) as f32);
            edges.push(mel_to_hz(mel));
        }
        let mut bin_freqs = [0.0f32; N_BINS];
        for (k, slot) in bin_freqs.iter_mut().enumerate() {
            *slot = (k as f32) * (SR as f32) / (FFT_LEN as f32);
        }
        let mut mel_fb = Vec::with_capacity(N_MELS);
        for m in 0..N_MELS {
            let (f_lo, f_mid, f_hi) = (edges[m], edges[m + 1], edges[m + 2]);
            let mut weights = Vec::new();
            let mut wsum = 0.0f32;
            for (k, &f) in bin_freqs.iter().enumerate() {
                let w = if f >= f_lo && f <= f_mid && f_mid > f_lo {
                    (f - f_lo) / (f_mid - f_lo)
                } else if f > f_mid && f <= f_hi && f_hi > f_mid {
                    (f_hi - f) / (f_hi - f_mid)
                } else {
                    0.0
                };
                if w > 0.0 {
                    weights.push((k, w));
                    wsum += w;
                }
            }
            if wsum > 0.0 {
                for (_, w) in &mut weights {
                    *w /= wsum;
                }
            }
            mel_fb.push(weights);
        }
        let mut dct = [[0.0f32; N_MELS]; N_MFCC];
        let scale = (2.0 / N_MELS as f32).sqrt();
        for (c, row) in dct.iter_mut().enumerate() {
            let k = (c + 1) as f32;
            for (m, cell) in row.iter_mut().enumerate() {
                *cell = scale * (PI * k * (m as f32 + 0.5) / (N_MELS as f32)).cos();
            }
        }
        Self {
            hann,
            mel_fb,
            dct,
            bin_freqs,
        }
    }
}

fn fft_radix2(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while (j & bit) != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2usize;
    while len <= n {
        let ang = -2.0 * PI / (len as f32);
        let wlen_re = ang.cos();
        let wlen_im = ang.sin();
        let half = len >> 1;
        let mut i = 0;
        while i < n {
            let mut w_re = 1.0f32;
            let mut w_im = 0.0f32;
            for k in 0..half {
                let u_re = re[i + k];
                let u_im = im[i + k];
                let v_re = re[i + k + half] * w_re - im[i + k + half] * w_im;
                let v_im = re[i + k + half] * w_im + im[i + k + half] * w_re;
                re[i + k] = u_re + v_re;
                im[i + k] = u_im + v_im;
                re[i + k + half] = u_re - v_re;
                im[i + k + half] = u_im - v_im;
                let next_re = w_re * wlen_re - w_im * wlen_im;
                let next_im = w_re * wlen_im + w_im * wlen_re;
                w_re = next_re;
                w_im = next_im;
            }
            i += len;
        }
        len <<= 1;
    }
}

/// Fast 8 kHz decimated YIN pitch estimator (72..480 Hz).
fn fast_yin_pitch(frame16k: &[f32]) -> (f32, f32) {
    let mut x = [0.0f32; FRAME_LEN / 2];
    for (i, slot) in x.iter_mut().enumerate() {
        *slot = 0.5 * (frame16k[2 * i] + frame16k[2 * i + 1]);
    }
    let min_tau = 16usize; // 8000 / 16 = 500 Hz
    let max_tau = 100usize; // 8000 / 100 = 80 Hz
    let w = 100usize;
    let mut diff = [0.0f32; 101];
    for tau in 1..=max_tau {
        let mut sum = 0.0f32;
        for j in 0..w {
            let d = x[j] - x[j + tau];
            sum += d * d;
        }
        diff[tau] = sum;
    }
    let mut cmndf = [1.0f32; 101];
    let mut running = 0.0f32;
    for tau in 1..=max_tau {
        running += diff[tau];
        cmndf[tau] = if running > 1e-12 {
            diff[tau] * (tau as f32) / running
        } else {
            1.0
        };
    }
    let mut best_tau = 0usize;
    let mut best_val = 1.0f32;
    let mut tau = min_tau;
    while tau < max_tau {
        if cmndf[tau] < 0.25 {
            while tau + 1 < max_tau && cmndf[tau + 1] < cmndf[tau] {
                tau += 1;
            }
            best_tau = tau;
            best_val = cmndf[tau];
            break;
        }
        tau += 1;
    }
    if best_tau == 0 {
        for (t, &v) in cmndf.iter().enumerate().take(max_tau + 1).skip(min_tau) {
            if v < best_val {
                best_val = v;
                best_tau = t;
            }
        }
    }
    if best_tau == 0 {
        return (0.0, 1.0);
    }
    let refined = if best_tau > min_tau && best_tau < max_tau {
        let (s0, s1, s2) = (cmndf[best_tau - 1], cmndf[best_tau], cmndf[best_tau + 1]);
        let denom = 2.0 * (2.0 * s1 - s2 - s0);
        if denom.abs() > 1e-9 {
            best_tau as f32 + (s0 - s2) / denom
        } else {
            best_tau as f32
        }
    } else {
        best_tau as f32
    };
    (8000.0 / refined.max(1.0), best_val)
}

/// Order-16 Levinson-Durbin LPC -> LPCC (`c1..c16`) capturing all-pole vocal tract formants.
fn compute_lpcc(win_frame: &[f32]) -> [f32; N_LPCC] {
    let mut r = [0.0f32; LPC_ORDER + 1];
    let n = win_frame.len();
    for (lag, slot) in r.iter_mut().enumerate() {
        let mut s = 0.0f32;
        for i in 0..(n - lag) {
            s += win_frame[i] * win_frame[i + lag];
        }
        *slot = s;
    }
    if r[0] < 1e-10 {
        return [0.0; N_LPCC];
    }
    r[0] *= 1.0001;
    let mut a = [0.0f32; LPC_ORDER + 1];
    let mut a_prev = [0.0f32; LPC_ORDER + 1];
    a[0] = 1.0;
    let mut err = r[0];
    for m in 1..=LPC_ORDER {
        let mut acc = r[m];
        for j in 1..m {
            acc += a[j] * r[m - j];
        }
        let k = (-acc / err.max(1e-12)).clamp(-0.99, 0.99);
        a_prev[..=m].copy_from_slice(&a[..=m]);
        for j in 1..m {
            a[j] = a_prev[j] + k * a_prev[m - j];
        }
        a[m] = k;
        err *= 1.0 - k * k;
        if err < 1e-12 {
            break;
        }
    }
    let mut c = [0.0f32; N_LPCC + 1];
    for m in 1..=N_LPCC {
        let mut sum = if m <= LPC_ORDER { -a[m] } else { 0.0 };
        for k in 1..m {
            if m - k <= LPC_ORDER {
                sum -= (k as f32 / m as f32) * c[k] * a[m - k];
            }
        }
        c[m] = sum;
    }
    let mut out = [0.0f32; N_LPCC];
    out.copy_from_slice(&c[1..=N_LPCC]);
    out
}

fn percentile(sorted: &[f32], p: f32) -> f32 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f32 * p).clamp(0.0, (sorted.len() - 1) as f32);
    let lo = idx.floor() as usize;
    let hi = idx.ceil() as usize;
    let frac = idx - lo as f32;
    sorted[lo] * (1.0 - frac) + sorted[hi] * frac
}

fn l2_normalize(v: &mut [f32]) {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 1e-9 {
        for x in v.iter_mut() {
            *x /= norm;
        }
    }
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum::<f32>()
}

fn sq_dist(a: &[f32; FRAME_FEAT_DIM], b: &[f32; FRAME_FEAT_DIM]) -> f32 {
    let mut s = 0.0f32;
    for i in 0..FRAME_FEAT_DIM {
        let d = a[i] - b[i];
        s += d * d;
    }
    s
}

fn make_frame_vec(mfcc: &[f32; N_MFCC], lpcc: &[f32; N_LPCC], f0_st: f32) -> [f32; FRAME_FEAT_DIM] {
    let mut v = [0.0f32; FRAME_FEAT_DIM];
    for c in 0..18 {
        let scale = match c {
            0 => 0.12,
            1 => 0.22,
            2..=13 => 0.30 * ((c + 1) as f32 / 3.0).powf(0.38),
            _ => 0.50,
        };
        v[c] = mfcc[c] * scale;
    }
    for c in 0..12 {
        let scale = 1.45 * ((c + 1) as f32).powf(0.38);
        v[18 + c] = lpcc[c] * scale;
    }
    v[30] = f0_st / 3.2;
    v
}

#[derive(Debug, Clone)]
pub struct UtteranceFeatures {
    pub mfcc_mean: [f32; N_MFCC],
    pub lpcc_mean: [f32; N_LPCC],
    pub f0_median: f32,
    pub f0_p25: f32,
    pub f0_p75: f32,
    pub voiced_frames: Vec<([f32; FRAME_FEAT_DIM], f32)>,
    pub supervec: Vec<f32>,
    pub duration_ms: u32,
    pub voiced_ms: u32,
    pub active_ms: u32,
    pub peak_rms: f32,
    pub snr_db: f32,
}

impl UtteranceFeatures {
    pub fn estimated_f0_hz(&self) -> f32 {
        (150.0 * 2f32.powf(self.f0_median / 12.0)).clamp(65.0, 500.0)
    }

    /// Quality score `0..=100` for enrollment feedback (based on voiced speech duration, SNR, level).
    pub fn enrollment_quality_score(&self) -> u8 {
        let dur_score = ((self.voiced_ms as f32 / 1800.0).min(1.0)) * 45.0;
        let snr_score = ((self.snr_db / 22.0).clamp(0.0, 1.0)) * 35.0;
        let rms_score = if self.peak_rms >= 0.04 && self.peak_rms <= 0.95 {
            20.0
        } else if self.peak_rms >= 0.015 {
            14.0
        } else {
            6.0
        };
        (dur_score + snr_score + rms_score).round().clamp(10.0, 100.0) as u8
    }
}

pub fn pcm16k_le_to_f32(pcm16k_le: &[u8]) -> Vec<f32> {
    let n = pcm16k_le.len() / 2;
    let mut out = Vec::with_capacity(n);
    for pair in pcm16k_le.chunks_exact(2) {
        out.push(i16::from_le_bytes([pair[0], pair[1]]) as f32 / 32768.0);
    }
    out
}

/// Pure-Rust V3 acoustic backend (31-D VQ-Codebook + Fixed-Scale MFCC/LPCC/F0 + LOO Self-Calibration).
pub struct PureRustAcousticBackend;

impl PureRustAcousticBackend {
    pub fn extract(samples: &[f32]) -> Option<UtteranceFeatures> {
        if samples.len() < FRAME_LEN * 4 {
            return None;
        }
        let dsp = dsp_tables();
        let duration_ms = ((samples.len() as u64 * 1000) / SR as u64) as u32;

        // 1. DC removal high-pass filter
        let mut hp = vec![0.0f32; samples.len()];
        let (mut px, mut py) = (0.0f32, 0.0f32);
        for i in 0..samples.len() {
            let y = samples[i] - px + 0.995 * py;
            hp[i] = y;
            px = samples[i];
            py = y;
        }
        let n_frames = (hp.len() - FRAME_LEN) / HOP_LEN + 1;
        if n_frames < 5 {
            return None;
        }

        let mut pre = vec![0.0f32; hp.len()];
        pre[0] = hp[0];
        for i in 1..hp.len() {
            pre[i] = hp[i] - 0.97 * hp[i - 1];
        }

        // 2. Pass 1: frame energy & ZCR for adaptive VAD
        let mut energies_db = Vec::with_capacity(n_frames);
        let mut zcrs = Vec::with_capacity(n_frames);
        let mut peak_rms = 0.0f32;
        for fi in 0..n_frames {
            let raw = &hp[fi * HOP_LEN..fi * HOP_LEN + FRAME_LEN];
            let mut sum_sq = 0.0f32;
            let mut zc = 0usize;
            for i in 0..FRAME_LEN {
                sum_sq += raw[i] * raw[i];
                if i > 0 && ((raw[i] >= 0.0) != (raw[i - 1] >= 0.0)) {
                    zc += 1;
                }
            }
            let rms = (sum_sq / FRAME_LEN as f32).sqrt();
            if rms > peak_rms {
                peak_rms = rms;
            }
            energies_db.push(20.0 * (rms + 1e-8).log10());
            zcrs.push(zc as f32 / FRAME_LEN as f32);
        }
        if peak_rms < 0.002 {
            return None;
        }

        let mut sorted_db = energies_db.clone();
        sorted_db.sort_by(|a, b| a.total_cmp(b));
        let noise_db = percentile(&sorted_db, 0.15);
        let peak_db = percentile(&sorted_db, 0.95);
        let dyn_range = (peak_db - noise_db).max(0.0);
        let active_thresh = if dyn_range > 10.0 {
            (peak_db - 20.0).max(noise_db + 5.0).max(-52.0)
        } else {
            percentile(&sorted_db, 0.35).max(-52.0)
        };

        // 3. Pass 2: FFT + 40-Mel + 20-MFCC + 16-LPCC + stride-2 8kHz YIN only on active frames
        let mut re = [0.0f32; FFT_LEN];
        let mut im = [0.0f32; FFT_LEN];
        let mut win_buf = [0.0f32; FRAME_LEN];

        let mut active_mfcc: Vec<[f32; N_MFCC]> = Vec::new();
        let mut active_lpcc: Vec<[f32; N_LPCC]> = Vec::new();
        let mut active_rel_mel: Vec<[f32; N_MELS]> = Vec::new();
        let mut active_spec: Vec<[f32; 6]> = Vec::new();
        let mut active_w: Vec<f32> = Vec::new();
        let mut active_voiced: Vec<bool> = Vec::new();
        let mut voiced_f0_st: Vec<f32> = Vec::new();
        let mut voiced_frame_vecs: Vec<([f32; FRAME_FEAT_DIM], f32)> = Vec::new();

        let mut last_yin = (0.0f32, 1.0f32);
        let mut active_idx = 0usize;

        for fi in 0..n_frames {
            let db = energies_db[fi];
            if db < active_thresh {
                continue;
            }
            let start = fi * HOP_LEN;
            let raw = &hp[start..start + FRAME_LEN];
            if active_idx % 2 == 0 {
                last_yin = fast_yin_pitch(raw);
            }
            active_idx += 1;
            let (f0_hz, aper) = last_yin;
            let is_voiced = aper < 0.36 && zcrs[fi] < 0.28 && (72.0..=480.0).contains(&f0_hz);
            let f0_st = if is_voiced {
                let st = 12.0 * (f0_hz / 150.0).log2();
                voiced_f0_st.push(st);
                st
            } else {
                0.0
            };

            let pf = &pre[start..start + FRAME_LEN];
            for i in 0..FRAME_LEN {
                win_buf[i] = pf[i] * dsp.hann[i];
            }
            let lpcc = compute_lpcc(&win_buf);

            re.fill(0.0);
            im.fill(0.0);
            re[..FRAME_LEN].copy_from_slice(&win_buf);
            fft_radix2(&mut re, &mut im);
            let mut pow = [0.0f32; N_BINS];
            for k in 0..N_BINS {
                pow[k] = re[k] * re[k] + im[k] * im[k];
            }

            let mut log_mel = [0.0f32; N_MELS];
            let mut lm_mean = 0.0f32;
            for m in 0..N_MELS {
                let mut e = 1e-10f32;
                for &(k, w) in &dsp.mel_fb[m] {
                    e += pow[k] * w;
                }
                let le = e.ln();
                log_mel[m] = le;
                lm_mean += le;
            }
            lm_mean /= N_MELS as f32;
            let mut rel_mel = [0.0f32; N_MELS];
            for m in 0..N_MELS {
                rel_mel[m] = log_mel[m] - lm_mean;
            }

            let mut mfcc = [0.0f32; N_MFCC];
            for c in 0..N_MFCC {
                let mut s = 0.0f32;
                for m in 0..N_MELS {
                    s += dsp.dct[c][m] * log_mel[m];
                }
                mfcc[c] = s;
            }

            let mut total_p = 1e-12f32;
            let mut f_sum = 0.0f32;
            let mut log_p_sum = 0.0f32;
            for k in 3..244 {
                let p = pow[k].max(1e-12);
                total_p += p;
                f_sum += p * dsp.bin_freqs[k];
                log_p_sum += p.ln();
            }
            let centroid_hz = (f_sum / total_p).clamp(80.0, 7600.0);
            let centroid_mel = 2595.0 * (1.0 + centroid_hz / 700.0).log10() / 1000.0;
            let mut bw_sum = 0.0f32;
            let mut cum = 0.0f32;
            let mut rolloff_hz = 7600.0f32;
            let target85 = total_p * 0.85;
            let mut found_roll = false;
            for k in 3..244 {
                let p = pow[k].max(1e-12);
                let df = dsp.bin_freqs[k] - centroid_hz;
                bw_sum += p * df * df;
                cum += p;
                if !found_roll && cum >= target85 {
                    rolloff_hz = dsp.bin_freqs[k];
                    found_roll = true;
                }
            }
            let bw_norm = bw_sum.sqrt() / 1000.0;
            let rolloff_norm = rolloff_hz / 4000.0;
            let mut num = 0.0f32;
            let mut den = 0.0f32;
            let mid_m = (N_MELS - 1) as f32 / 2.0;
            for (m, &rm) in rel_mel.iter().enumerate() {
                let xm = m as f32 - mid_m;
                num += xm * rm;
                den += xm * xm;
            }
            let tilt = (num / den) * 10.0;
            let flatness = ((log_p_sum / 241.0).exp() / (total_p / 241.0)).clamp(0.0, 1.0);
            let hnr = (1.0 - aper).clamp(0.0, 1.0);

            let snr_w = ((db - noise_db) / 20.0).clamp(0.25, 1.25);
            let w = snr_w * snr_w * if is_voiced { 1.5 } else { 0.35 };

            if is_voiced {
                voiced_frame_vecs.push((make_frame_vec(&mfcc, &lpcc, f0_st), w));
            }

            active_mfcc.push(mfcc);
            active_lpcc.push(lpcc);
            active_rel_mel.push(rel_mel);
            active_spec.push([centroid_mel, bw_norm, rolloff_norm, tilt, flatness, hnr]);
            active_w.push(w);
            active_voiced.push(is_voiced);
        }

        let n_act = active_mfcc.len();
        if n_act < 8 {
            return None;
        }
        let strictly_voiced_count = voiced_frame_vecs.len();
        let use_voiced = strictly_voiced_count >= 12;

        voiced_f0_st.sort_by(|a, b| a.total_cmp(b));
        let (f0_median, f0_p25, f0_p75) = if voiced_f0_st.len() >= 5 {
            let lo = voiced_f0_st.len() / 10;
            let hi = (voiced_f0_st.len() * 9 / 10).max(lo + 1);
            let core = &voiced_f0_st[lo..hi];
            (
                percentile(core, 0.50),
                percentile(core, 0.25),
                percentile(core, 0.75),
            )
        } else {
            (0.0, 0.0, 0.0)
        };

        if !use_voiced {
            for t in 0..n_act {
                voiced_frame_vecs.push((
                    make_frame_vec(&active_mfcc[t], &active_lpcc[t], f0_median),
                    active_w[t],
                ));
            }
        }

        let mut wsum = 0.0f32;
        let mut mfcc_mean = [0.0f32; N_MFCC];
        let mut lpcc_mean = [0.0f32; N_LPCC];
        let mut rel_mel_mean = [0.0f32; N_MELS];
        let mut spec_mean = [0.0f32; 6];
        for t in 0..n_act {
            if use_voiced && !active_voiced[t] {
                continue;
            }
            let w = active_w[t];
            wsum += w;
            for c in 0..N_MFCC {
                mfcc_mean[c] += w * active_mfcc[t][c];
            }
            for c in 0..N_LPCC {
                lpcc_mean[c] += w * active_lpcc[t][c];
            }
            for m in 0..N_MELS {
                rel_mel_mean[m] += w * active_rel_mel[t][m];
            }
            for s in 0..6 {
                spec_mean[s] += w * active_spec[t][s];
            }
        }
        if wsum <= 1e-9 {
            return None;
        }
        for c in &mut mfcc_mean {
            *c /= wsum;
        }
        for c in &mut lpcc_mean {
            *c /= wsum;
        }
        for m in &mut rel_mel_mean {
            *m /= wsum;
        }
        for s in &mut spec_mean {
            *s /= wsum;
        }

        let mut mfcc_var = [0.0f32; N_MFCC];
        let mut lpcc_var = [0.0f32; N_LPCC];
        for t in 0..n_act {
            if use_voiced && !active_voiced[t] {
                continue;
            }
            let w = active_w[t];
            for c in 0..N_MFCC {
                let d = active_mfcc[t][c] - mfcc_mean[c];
                mfcc_var[c] += w * d * d;
            }
            for c in 0..N_LPCC {
                let d = active_lpcc[t][c] - lpcc_mean[c];
                lpcc_var[c] += w * d * d;
            }
        }
        let mut mfcc_std = [0.0f32; N_MFCC];
        let mut lpcc_std = [0.0f32; N_LPCC];
        for c in 0..N_MFCC {
            mfcc_std[c] = (mfcc_var[c] / wsum).sqrt().max(0.05);
        }
        for c in 0..N_LPCC {
            lpcc_std[c] = (lpcc_var[c] / wsum).sqrt().max(0.02);
        }

        let mut supervec = Vec::with_capacity(92);
        let mut b_mfcc = [0.0f32; N_MFCC];
        for c in 0..N_MFCC {
            let w = if c < 2 {
                0.45
            } else {
                ((c + 1) as f32).powf(0.45)
            };
            b_mfcc[c] = mfcc_mean[c] * w;
        }
        l2_normalize(&mut b_mfcc);
        for x in b_mfcc {
            supervec.push(x * 1.0);
        }

        let mut b_lpcc = [0.0f32; N_LPCC];
        for c in 0..N_LPCC {
            b_lpcc[c] = lpcc_mean[c] * ((c + 1) as f32).powf(0.45);
        }
        l2_normalize(&mut b_lpcc);
        for x in b_lpcc {
            supervec.push(x * 0.95);
        }

        let mut b_std = [0.0f32; 20];
        for c in 0..12 {
            b_std[c] = mfcc_std[c] * ((c + 1) as f32).powf(0.4);
        }
        for c in 0..8 {
            b_std[12 + c] = lpcc_std[c] * ((c + 1) as f32).powf(0.4);
        }
        l2_normalize(&mut b_std);
        for x in b_std {
            supervec.push(x * 0.40);
        }

        let mut b_mel = [0.0f32; 30];
        b_mel.copy_from_slice(&rel_mel_mean[4..34]);
        l2_normalize(&mut b_mel);
        for x in b_mel {
            supervec.push(x * 0.65);
        }

        let mut b_f0 = [
            f0_median / 6.0,
            f0_p25 / 6.0,
            f0_p75 / 6.0,
            spec_mean[0] - 1.2,
            spec_mean[2] - 0.8,
            spec_mean[5] * 2.0,
        ];
        l2_normalize(&mut b_f0);
        for x in b_f0 {
            supervec.push(x * 0.55);
        }
        l2_normalize(&mut supervec);

        let voiced_ms = (strictly_voiced_count.max(if use_voiced { 0 } else { n_act / 2 }) * 10) as u32;
        let active_ms = (n_act * 10) as u32;

        Some(UtteranceFeatures {
            mfcc_mean,
            lpcc_mean,
            f0_median,
            f0_p25,
            f0_p75,
            voiced_frames: voiced_frame_vecs,
            supervec,
            duration_ms,
            voiced_ms,
            active_ms,
            peak_rms,
            snr_db: dyn_range,
        })
    }
}

fn train_codebook(frames: &[([f32; FRAME_FEAT_DIM], f32)], k: usize) -> Vec<[f32; FRAME_FEAT_DIM]> {
    if frames.is_empty() {
        return Vec::new();
    }
    let k = k.min(frames.len());
    let mut centers = Vec::with_capacity(k);
    let mut first = 0usize;
    let mut best_w = -1.0f32;
    for (i, &(_, w)) in frames.iter().enumerate() {
        if w > best_w {
            best_w = w;
            first = i;
        }
    }
    centers.push(frames[first].0);
    let mut min_d = vec![f32::INFINITY; frames.len()];
    for _ in 1..k {
        let last = centers.last().unwrap();
        let mut far_idx = 0usize;
        let mut far_val = -1.0f32;
        for (i, (v, _)) in frames.iter().enumerate() {
            let d = sq_dist(v, last);
            if d < min_d[i] {
                min_d[i] = d;
            }
            if min_d[i] > far_val {
                far_val = min_d[i];
                far_idx = i;
            }
        }
        centers.push(frames[far_idx].0);
    }
    let mut sums = vec![[0.0f32; FRAME_FEAT_DIM]; k];
    let mut wsums = vec![0.0f32; k];
    for _ in 0..10 {
        for s in &mut sums {
            *s = [0.0; FRAME_FEAT_DIM];
        }
        wsums.fill(0.0);
        for (v, w) in frames {
            let mut best_c = 0usize;
            let mut best_d = f32::INFINITY;
            for (ci, c) in centers.iter().enumerate() {
                let d = sq_dist(v, c);
                if d < best_d {
                    best_d = d;
                    best_c = ci;
                }
            }
            wsums[best_c] += *w;
            for d in 0..FRAME_FEAT_DIM {
                sums[best_c][d] += v[d] * *w;
            }
        }
        for ci in 0..k {
            if wsums[ci] > 1e-6 {
                for d in 0..FRAME_FEAT_DIM {
                    centers[ci][d] = sums[ci][d] / wsums[ci];
                }
            }
        }
    }
    centers
}

fn score_uttr_against_model(probe: &UtteranceFeatures, model: &MemberModelCache, protos: &[EnrolledSample]) -> f32 {
    let mut d_mfcc = 0.0f32;
    let mut w_sum = 0.0f32;
    for c in 0..N_MFCC {
        let w = match c {
            0..=1 => 0.40,
            2..=14 => 1.25,
            _ => 0.95,
        };
        let prior_std = 4.2 / ((c + 1) as f32).powf(0.45);
        let diff = (probe.mfcc_mean[c] - model.centroid_mfcc[c]) / prior_std;
        d_mfcc += w * diff * diff;
        w_sum += w;
    }
    d_mfcc /= w_sum;

    let mut d_lpcc = 0.0f32;
    let mut wl_sum = 0.0f32;
    for c in 0..N_LPCC {
        let w = match c {
            0 => 0.55,
            1..=11 => 1.25,
            _ => 0.85,
        };
        let prior_std = 0.55 / ((c + 1) as f32).powf(0.45);
        let diff = (probe.lpcc_mean[c] - model.centroid_lpcc[c]) / prior_std;
        d_lpcc += w * diff * diff;
        wl_sum += w;
    }
    d_lpcc /= wl_sum;

    let df0_med = (probe.f0_median - model.f0_median) / 3.5;
    let df0_q = 0.5
        * (((probe.f0_p25 - model.f0_p25) / 3.5).powi(2)
            + ((probe.f0_p75 - model.f0_p75) / 3.5).powi(2));
    let d_f0 = (0.65 * df0_med * df0_med + 0.35 * df0_q).min(3.5);

    let d_total = 0.42 * d_mfcc + 0.38 * d_lpcc + 0.20 * d_f0;
    let dist_sim = (-d_total * 1.15).exp();

    let c_cos = cosine(&probe.supervec, &model.centroid_supervec).max(0.0);
    let max_p_cos = protos
        .iter()
        .map(|p| cosine(&probe.supervec, &p.supervec))
        .fold(0.0f32, f32::max);
    let cos_sim = 0.6 * c_cos + 0.4 * max_p_cos;

    0.65 * dist_sim + 0.35 * cos_sim
}

fn score_vq_against_model(probe: &UtteranceFeatures, model: &MemberModelCache) -> f32 {
    if probe.voiced_frames.is_empty() || model.codebook.is_empty() {
        return 0.0;
    }
    let mut frame_dists: Vec<(f32, f32)> = Vec::with_capacity(probe.voiced_frames.len());
    for (fv, w) in &probe.voiced_frames {
        let mut best_d = f32::INFINITY;
        for c in &model.codebook {
            let d = sq_dist(fv, c);
            if d < best_d {
                best_d = d;
            }
        }
        frame_dists.push((best_d / (FRAME_FEAT_DIM as f32), *w));
    }
    frame_dists.sort_by(|a, b| a.0.total_cmp(&b.0));
    let keep = ((frame_dists.len() as f32 * 0.80).ceil() as usize).max(1);
    let (mut dsum, mut wsum) = (0.0f32, 0.0f32);
    for &(d, w) in &frame_dists[..keep] {
        dsum += d * w;
        wsum += w;
    }
    let avg_d = dsum / wsum.max(1e-6);
    let df0 = ((probe.f0_median - model.f0_median) / 4.0).powi(2).min(3.5);
    (-(avg_d * 1.05 + 0.14 * df0)).exp()
}

fn score_raw_against_model(probe: &UtteranceFeatures, model: &MemberModelCache, protos: &[EnrolledSample]) -> f32 {
    let s_uttr = score_uttr_against_model(probe, model, protos);
    let s_vq = score_vq_against_model(probe, model);
    let n_vf = probe.voiced_frames.len() as f32;
    let vq_w = if n_vf < 80.0 { 0.62 } else { 0.50 };
    vq_w * s_vq + (1.0 - vq_w) * s_uttr
}

impl VoiceprintBackend for PureRustAcousticBackend {
    fn name(&self) -> &'static str {
        "pure-rust-acoustic-v3"
    }

    fn extract_features(&self, samples_16k: &[f32]) -> Option<UtteranceFeatures> {
        Self::extract(samples_16k)
    }

    fn score(&self, probe: &UtteranceFeatures, member: &VoiceprintMember) -> (f32, f32) {
        let raw = score_raw_against_model(probe, &member.model, &member.samples);
        let calibrated = (0.85 * (raw / member.model.self_baseline.max(0.5))).clamp(0.0, 1.0);
        (calibrated, raw)
    }
}

// ---------------- Persisted Household Voiceprint Store ----------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredVoicedFrame {
    pub vec: Vec<f32>,
    pub w: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnrolledSample {
    pub created_at_ms: u64,
    pub duration_ms: u32,
    pub voiced_ms: u32,
    pub quality_score: u8,
    pub mfcc_mean: Vec<f32>,
    pub lpcc_mean: Vec<f32>,
    pub f0_median: f32,
    pub f0_p25: f32,
    pub f0_p75: f32,
    pub supervec: Vec<f32>,
    #[serde(default)]
    pub frames: Vec<StoredVoicedFrame>,
}

impl EnrolledSample {
    fn from_features(f: &UtteranceFeatures) -> Self {
        // Uniformly subsample up to MAX_STORED_VOICED_FRAMES_PER_SAMPLE frames to keep JSON compact
        let mut stored_frames = Vec::new();
        let total = f.voiced_frames.len();
        if total > 0 {
            let take = total.min(MAX_STORED_VOICED_FRAMES_PER_SAMPLE);
            stored_frames.reserve(take);
            for i in 0..take {
                let idx = (i * total) / take;
                let (fv, w) = &f.voiced_frames[idx];
                // Round to 4 decimals for compact JSON readability without precision loss
                let rounded: Vec<f32> = fv.iter().map(|&x| (x * 10_000.0).round() / 10_000.0).collect();
                stored_frames.push(StoredVoicedFrame {
                    vec: rounded,
                    w: (*w * 1000.0).round() / 1000.0,
                });
            }
        }
        Self {
            created_at_ms: now_ms(),
            duration_ms: f.duration_ms,
            voiced_ms: f.voiced_ms,
            quality_score: f.enrollment_quality_score(),
            mfcc_mean: f.mfcc_mean.to_vec(),
            lpcc_mean: f.lpcc_mean.to_vec(),
            f0_median: f.f0_median,
            f0_p25: f.f0_p25,
            f0_p75: f.f0_p75,
            supervec: f.supervec.clone(),
            frames: stored_frames,
        }
    }

    fn to_probe_features(&self) -> UtteranceFeatures {
        let mut mfcc_mean = [0.0f32; N_MFCC];
        for (dst, &src) in mfcc_mean.iter_mut().zip(self.mfcc_mean.iter()) {
            *dst = src;
        }
        let mut lpcc_mean = [0.0f32; N_LPCC];
        for (dst, &src) in lpcc_mean.iter_mut().zip(self.lpcc_mean.iter()) {
            *dst = src;
        }
        let mut voiced_frames = Vec::with_capacity(self.frames.len());
        for sf in &self.frames {
            if sf.vec.len() == FRAME_FEAT_DIM {
                let mut arr = [0.0f32; FRAME_FEAT_DIM];
                arr.copy_from_slice(&sf.vec);
                voiced_frames.push((arr, sf.w));
            }
        }
        UtteranceFeatures {
            mfcc_mean,
            lpcc_mean,
            f0_median: self.f0_median,
            f0_p25: self.f0_p25,
            f0_p75: self.f0_p75,
            voiced_frames,
            supervec: self.supervec.clone(),
            duration_ms: self.duration_ms,
            voiced_ms: self.voiced_ms,
            active_ms: self.voiced_ms,
            peak_rms: 0.1,
            snr_db: 20.0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MemberModelCache {
    pub centroid_mfcc: [f32; N_MFCC],
    pub centroid_lpcc: [f32; N_LPCC],
    pub centroid_supervec: Vec<f32>,
    pub f0_median: f32,
    pub f0_p25: f32,
    pub f0_p75: f32,
    pub median_f0_hz: f32,
    pub codebook: Vec<[f32; FRAME_FEAT_DIM]>,
    pub self_baseline: f32,
}

impl Default for MemberModelCache {
    fn default() -> Self {
        Self {
            centroid_mfcc: [0.0; N_MFCC],
            centroid_lpcc: [0.0; N_LPCC],
            centroid_supervec: Vec::new(),
            f0_median: 0.0,
            f0_p25: 0.0,
            f0_p75: 0.0,
            median_f0_hz: 150.0,
            codebook: Vec::new(),
            self_baseline: 0.785,
        }
    }
}

impl MemberModelCache {
    fn build_raw(samples: &[EnrolledSample]) -> Self {
        if samples.is_empty() {
            return Self::default();
        }
        let n = samples.len() as f32;
        let mut centroid_mfcc = [0.0f32; N_MFCC];
        let mut centroid_lpcc = [0.0f32; N_LPCC];
        let sv_len = samples[0].supervec.len();
        let mut centroid_supervec = vec![0.0f32; sv_len];
        let (mut f0_meds, mut f0_p25s, mut f0_p75s) = (Vec::new(), Vec::new(), Vec::new());
        let mut all_frames: Vec<([f32; FRAME_FEAT_DIM], f32)> = Vec::new();

        for s in samples {
            for (c, &v) in s.mfcc_mean.iter().take(N_MFCC).enumerate() {
                centroid_mfcc[c] += v / n;
            }
            for (c, &v) in s.lpcc_mean.iter().take(N_LPCC).enumerate() {
                centroid_lpcc[c] += v / n;
            }
            for (i, &v) in s.supervec.iter().take(sv_len).enumerate() {
                centroid_supervec[i] += v;
            }
            f0_meds.push(s.f0_median);
            f0_p25s.push(s.f0_p25);
            f0_p75s.push(s.f0_p75);
            for sf in &s.frames {
                if sf.vec.len() == FRAME_FEAT_DIM {
                    let mut arr = [0.0f32; FRAME_FEAT_DIM];
                    arr.copy_from_slice(&sf.vec);
                    all_frames.push((arr, sf.w));
                }
            }
        }
        l2_normalize(&mut centroid_supervec);
        f0_meds.sort_by(|a, b| a.total_cmp(b));
        f0_p25s.sort_by(|a, b| a.total_cmp(b));
        f0_p75s.sort_by(|a, b| a.total_cmp(b));
        let f0_median = percentile(&f0_meds, 0.5);
        let f0_p25 = percentile(&f0_p25s, 0.5);
        let f0_p75 = percentile(&f0_p75s, 0.5);
        let median_f0_hz = (150.0 * 2f32.powf(f0_median / 12.0)).clamp(65.0, 500.0);
        let codebook = train_codebook(&all_frames, CODEBOOK_K);
        Self {
            centroid_mfcc,
            centroid_lpcc,
            centroid_supervec,
            f0_median,
            f0_p25,
            f0_p75,
            median_f0_hz,
            codebook,
            self_baseline: 0.785,
        }
    }

    fn build_calibrated(samples: &[EnrolledSample]) -> Self {
        let mut full = Self::build_raw(samples);
        if samples.len() >= 2 {
            let mut loo_scores = Vec::with_capacity(samples.len());
            for i in 0..samples.len() {
                let others: Vec<EnrolledSample> = samples
                    .iter()
                    .enumerate()
                    .filter(|&(j, _)| j != i)
                    .map(|(_, s)| s.clone())
                    .collect();
                let sub_model = Self::build_raw(&others);
                let probe = samples[i].to_probe_features();
                loo_scores.push(score_raw_against_model(&probe, &sub_model, &others));
            }
            let mean_loo = loo_scores.iter().sum::<f32>() / loo_scores.len() as f32;
            // Bayesian shrinkage toward universal acoustic prior (0.785)
            let shrunk = 0.55 * (mean_loo + 0.015) + 0.45 * 0.785;
            full.self_baseline = shrunk.clamp(0.71, 0.84);
        }
        full
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceprintMember {
    pub id: String,
    pub name: String,
    #[serde(default = "default_role")]
    pub role: String,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    #[serde(default)]
    pub samples: Vec<EnrolledSample>,
    #[serde(skip)]
    pub model: MemberModelCache,
}

fn default_role() -> String {
    "家人".to_string()
}

impl VoiceprintMember {
    fn rebuild_model(&mut self) {
        self.model = MemberModelCache::build_calibrated(&self.samples);
    }

    pub fn summary(&self) -> VoiceprintMemberSummary {
        let avg_quality = if self.samples.is_empty() {
            0
        } else {
            let sum: u32 = self.samples.iter().map(|s| s.quality_score as u32).sum();
            (sum / self.samples.len() as u32) as u8
        };
        VoiceprintMemberSummary {
            id: self.id.clone(),
            name: self.name.clone(),
            role: self.role.clone(),
            sample_count: self.samples.len(),
            median_f0_hz: (self.model.median_f0_hz * 10.0).round() / 10.0,
            self_baseline: (self.model.self_baseline * 1000.0).round() / 1000.0,
            avg_quality,
            created_at_ms: self.created_at_ms,
            updated_at_ms: self.updated_at_ms,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceprintMemberSummary {
    pub id: String,
    pub name: String,
    pub role: String,
    pub sample_count: usize,
    pub median_f0_hz: f32,
    pub self_baseline: f32,
    pub avg_quality: u8,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpeakerScore {
    pub member_id: String,
    pub name: String,
    pub role: String,
    pub score: f32,
    pub raw_score: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpeakerMatchInfo {
    pub mode: VoiceprintMode,
    pub allowed: bool,
    pub matched: bool,
    pub speaker_id: Option<String>,
    pub speaker_name: Option<String>,
    pub speaker_role: Option<String>,
    pub score: f32,
    pub second_score: Option<f32>,
    pub threshold: f32,
    pub latency_ms: f32,
    pub duration_ms: u32,
    pub voiced_ms: u32,
    pub fast_stop_exempt: bool,
    pub empty_whitelist_bypass: bool,
    pub candidates: Vec<SpeakerScore>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceprintMatchTelemetry {
    pub ts_ms: u64,
    pub source: String,
    pub mode: VoiceprintMode,
    pub allowed: bool,
    pub matched: bool,
    pub blocked: bool,
    pub speaker_id: Option<String>,
    pub speaker_name: Option<String>,
    pub speaker_role: Option<String>,
    pub score: f32,
    pub threshold: f32,
    pub latency_ms: f32,
    pub voiced_ms: u32,
    pub candidates: Vec<SpeakerScore>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceprintPublicStatus {
    pub engine: String,
    pub mode: VoiceprintMode,
    pub threshold: f32,
    pub fast_stop_exempt: bool,
    pub secret_path: String,
    pub member_count: usize,
    pub members: Vec<VoiceprintMemberSummary>,
    pub last_match: Option<VoiceprintMatchTelemetry>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct VoiceprintConfigPatch {
    pub mode: Option<VoiceprintMode>,
    pub threshold: Option<f32>,
    pub fast_stop_exempt: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EnrollOutcome {
    pub member: VoiceprintMemberSummary,
    pub sample_count: usize,
    pub quality_score: u8,
    pub voiced_ms: u32,
    pub duration_ms: u32,
    pub estimated_f0_hz: f32,
    pub peak_rms: f32,
    pub recommended_more_samples: usize,
    pub status: VoiceprintPublicStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedVoiceprintStore {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    mode: VoiceprintMode,
    #[serde(default = "default_threshold")]
    threshold: f32,
    #[serde(default = "default_true")]
    fast_stop_exempt: bool,
    #[serde(default)]
    members: Vec<VoiceprintMember>,
}

fn default_version() -> u32 {
    1
}
fn default_threshold() -> f32 {
    DEFAULT_VOICEPRINT_THRESHOLD
}
fn default_true() -> bool {
    true
}

impl Default for PersistedVoiceprintStore {
    fn default() -> Self {
        Self {
            version: 1,
            mode: VoiceprintMode::Off,
            threshold: DEFAULT_VOICEPRINT_THRESHOLD,
            fast_stop_exempt: true,
            members: Vec::new(),
        }
    }
}

struct InnerState {
    store: PersistedVoiceprintStore,
    last_match: Option<VoiceprintMatchTelemetry>,
}

pub struct VoiceprintManager {
    path: PathBuf,
    backend: Arc<dyn VoiceprintBackend>,
    state: RwLock<InnerState>,
}

impl VoiceprintManager {
    pub fn load(path: impl Into<PathBuf>) -> Arc<Self> {
        Self::load_with_backend(path, Arc::new(PureRustAcousticBackend))
    }

    pub fn load_with_backend(path: impl Into<PathBuf>, backend: Arc<dyn VoiceprintBackend>) -> Arc<Self> {
        let path = path.into();
        let mut store = if path.exists() {
            match std::fs::read_to_string(&path)
                .ok()
                .and_then(|raw| serde_json::from_str::<PersistedVoiceprintStore>(&raw).ok())
            {
                Some(s) => s,
                None => {
                    tracing::warn!(path = %path.display(), "Failed to parse voiceprints store; using defaults");
                    PersistedVoiceprintStore::default()
                }
            }
        } else {
            PersistedVoiceprintStore::default()
        };
        store.threshold = store
            .threshold
            .clamp(MIN_VOICEPRINT_THRESHOLD, MAX_VOICEPRINT_THRESHOLD);
        for m in &mut store.members {
            m.rebuild_model();
        }
        Arc::new(Self {
            path,
            backend,
            state: RwLock::new(InnerState {
                store,
                last_match: None,
            }),
        })
    }

    pub fn secret_path(&self) -> &Path {
        &self.path
    }

    fn save_locked(&self, store: &PersistedVoiceprintStore) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("create voiceprint dir {}", parent.display()))?;
            }
        }
        let json = serde_json::to_string_pretty(store)?;
        let tmp_name = format!(
            ".{}.tmp.{}",
            self.path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("voiceprints.json"),
            uuid::Uuid::new_v4().simple()
        );
        let tmp_path = self.path.with_file_name(tmp_name);
        std::fs::write(&tmp_path, json.as_bytes())
            .with_context(|| format!("write temp voiceprints {}", tmp_path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp_path, &self.path).with_context(|| {
            let _ = std::fs::remove_file(&tmp_path);
            format!("rename voiceprints to {}", self.path.display())
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    fn build_public_status_locked(&self, inner: &InnerState) -> VoiceprintPublicStatus {
        VoiceprintPublicStatus {
            engine: self.backend.name().to_string(),
            mode: inner.store.mode,
            threshold: (inner.store.threshold * 1000.0).round() / 1000.0,
            fast_stop_exempt: inner.store.fast_stop_exempt,
            secret_path: self.path.display().to_string(),
            member_count: inner.store.members.len(),
            members: inner.store.members.iter().map(VoiceprintMember::summary).collect(),
            last_match: inner.last_match.clone(),
        }
    }

    pub fn public_status(&self) -> VoiceprintPublicStatus {
        let inner = self.state.read().unwrap();
        self.build_public_status_locked(&inner)
    }

    /// True if mode is `Whitelist`, members are enrolled, and `fast_stop_exempt` is OFF
    /// (meaning strangers should be blocked BEFORE opening cloud streaming ASR).
    pub fn should_skip_pre_asr_streaming(&self) -> bool {
        let inner = self.state.read().unwrap();
        inner.store.mode == VoiceprintMode::Whitelist
            && !inner.store.fast_stop_exempt
            && !inner.store.members.is_empty()
    }

    /// True if mid-utterance unverified emergency fast-stop is allowed.
    pub fn allows_unverified_fast_stop(&self) -> bool {
        let inner = self.state.read().unwrap();
        inner.store.mode != VoiceprintMode::Whitelist
            || inner.store.fast_stop_exempt
            || inner.store.members.is_empty()
    }

    pub fn is_active(&self) -> bool {
        let inner = self.state.read().unwrap();
        inner.store.mode != VoiceprintMode::Off && !inner.store.members.is_empty()
    }

    pub fn update_config(&self, patch: VoiceprintConfigPatch) -> Result<VoiceprintPublicStatus> {
        let mut inner = self.state.write().unwrap();
        if let Some(m) = patch.mode {
            inner.store.mode = m;
        }
        if let Some(th) = patch.threshold {
            if !th.is_finite() {
                bail!("Invalid voiceprint threshold");
            }
            inner.store.threshold = th.clamp(MIN_VOICEPRINT_THRESHOLD, MAX_VOICEPRINT_THRESHOLD);
        }
        if let Some(ex) = patch.fast_stop_exempt {
            inner.store.fast_stop_exempt = ex;
        }
        self.save_locked(&inner.store)?;
        Ok(self.build_public_status_locked(&inner))
    }

    pub fn enroll_pcm16k(
        &self,
        id: Option<&str>,
        name: &str,
        role: Option<&str>,
        replace: bool,
        pcm16k_le: &[u8],
    ) -> Result<EnrollOutcome> {
        let samples = pcm16k_le_to_f32(pcm16k_le);
        self.enroll_f32_16k(id, name, role, replace, &samples)
    }

    pub fn enroll_f32_16k(
        &self,
        id: Option<&str>,
        name: &str,
        role: Option<&str>,
        replace: bool,
        samples_16k: &[f32],
    ) -> Result<EnrollOutcome> {
        let clean_name = name.trim();
        let id_clean = id.map(str::trim).filter(|s| !s.is_empty());
        if id_clean.is_none() && clean_name.is_empty() {
            bail!("请填写家庭成员昵称（如 爸爸 / 妈妈 / 宝宝）");
        }
        if clean_name.chars().count() > 24 {
            bail!("成员昵称不能超过 24 个字符");
        }

        let feat = self
            .backend
            .extract_features(samples_16k)
            .ok_or_else(|| anyhow!("未检测到足够清晰的人声，请靠近麦克风清晰朗读 2～3 秒"))?;
        if feat.voiced_ms < 500 || feat.peak_rms < 0.005 {
            bail!(
                "有效人声过短（{}ms），请放慢语速清晰读完一整句再试",
                feat.voiced_ms
            );
        }

        let sample = EnrolledSample::from_features(&feat);
        let quality_score = sample.quality_score;
        let est_f0 = (feat.estimated_f0_hz() * 10.0).round() / 10.0;
        let now = now_ms();

        let mut inner = self.state.write().unwrap();
        let existing_idx = if let Some(target_id) = id_clean {
            inner.store.members.iter().position(|m| m.id == target_id)
        } else {
            inner
                .store
                .members
                .iter()
                .position(|m| m.name.eq_ignore_ascii_case(clean_name))
        };

        let member_idx = if let Some(idx) = existing_idx {
            let m = &mut inner.store.members[idx];
            if !clean_name.is_empty() {
                m.name = clean_name.to_string();
            }
            if let Some(r) = role.map(str::trim).filter(|s| !s.is_empty()) {
                m.role = r.chars().take(16).collect();
            }
            if replace {
                m.samples.clear();
            }
            m.samples.push(sample);
            if m.samples.len() > MAX_SAMPLES_PER_MEMBER {
                let excess = m.samples.len() - MAX_SAMPLES_PER_MEMBER;
                m.samples.drain(0..excess);
            }
            m.updated_at_ms = now;
            m.rebuild_model();
            idx
        } else {
            if inner.store.members.len() >= 16 {
                bail!("最多支持录入 16 位家庭成员声纹");
            }
            let new_role = role
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.chars().take(16).collect())
                .unwrap_or_else(default_role);
            let mut member = VoiceprintMember {
                id: format!("spk-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
                name: clean_name.to_string(),
                role: new_role,
                created_at_ms: now,
                updated_at_ms: now,
                samples: vec![sample],
                model: MemberModelCache::default(),
            };
            member.rebuild_model();
            inner.store.members.push(member);
            inner.store.members.len() - 1
        };

        self.save_locked(&inner.store)?;
        let summary = inner.store.members[member_idx].summary();
        let sample_count = summary.sample_count;
        let status = self.build_public_status_locked(&inner);

        Ok(EnrollOutcome {
            member: summary,
            sample_count,
            quality_score,
            voiced_ms: feat.voiced_ms,
            duration_ms: feat.duration_ms,
            estimated_f0_hz: est_f0,
            peak_rms: feat.peak_rms,
            recommended_more_samples: 3usize.saturating_sub(sample_count),
            status,
        })
    }

    pub fn update_member(
        &self,
        id: &str,
        name: Option<&str>,
        role: Option<&str>,
    ) -> Result<VoiceprintPublicStatus> {
        let mut inner = self.state.write().unwrap();
        let idx = inner
            .store
            .members
            .iter()
            .position(|m| m.id == id)
            .ok_or_else(|| anyhow!("未找到指定家庭成员声纹档案"))?;
        if let Some(n) = name.map(str::trim).filter(|s| !s.is_empty()) {
            if n.chars().count() > 24 {
                bail!("成员昵称不能超过 24 个字符");
            }
            inner.store.members[idx].name = n.to_string();
        }
        if let Some(r) = role.map(str::trim).filter(|s| !s.is_empty()) {
            inner.store.members[idx].role = r.chars().take(16).collect();
        }
        inner.store.members[idx].updated_at_ms = now_ms();
        self.save_locked(&inner.store)?;
        Ok(self.build_public_status_locked(&inner))
    }

    pub fn delete_member(&self, id: &str) -> Result<VoiceprintPublicStatus> {
        let mut inner = self.state.write().unwrap();
        let before = inner.store.members.len();
        inner.store.members.retain(|m| m.id != id);
        if inner.store.members.len() == before {
            bail!("未找到指定家庭成员声纹档案");
        }
        self.save_locked(&inner.store)?;
        Ok(self.build_public_status_locked(&inner))
    }

    pub fn verify_pcm16k(
        &self,
        pcm16k_le: &[u8],
        record_telemetry: bool,
        source: &str,
    ) -> SpeakerMatchInfo {
        let samples = pcm16k_le_to_f32(pcm16k_le);
        self.verify_f32_16k(&samples, record_telemetry, source)
    }

    pub fn verify_f32_16k(
        &self,
        samples_16k: &[f32],
        record_telemetry: bool,
        source: &str,
    ) -> SpeakerMatchInfo {
        let t0 = Instant::now();
        let (mode, threshold, fast_stop_exempt, members_snapshot) = {
            let inner = self.state.read().unwrap();
            (
                inner.store.mode,
                inner.store.threshold,
                inner.store.fast_stop_exempt,
                inner.store.members.clone(),
            )
        };

        let is_live_off = mode == VoiceprintMode::Off && source != "verify";
        if is_live_off {
            return SpeakerMatchInfo {
                mode,
                allowed: true,
                matched: false,
                speaker_id: None,
                speaker_name: None,
                speaker_role: None,
                score: 0.0,
                second_score: None,
                threshold,
                latency_ms: 0.0,
                duration_ms: ((samples_16k.len() as u64 * 1000) / SR as u64) as u32,
                voiced_ms: 0,
                fast_stop_exempt,
                empty_whitelist_bypass: false,
                candidates: Vec::new(),
            };
        }

        if members_snapshot.is_empty() {
            let bypass = mode == VoiceprintMode::Whitelist;
            return SpeakerMatchInfo {
                mode,
                allowed: true,
                matched: false,
                speaker_id: None,
                speaker_name: None,
                speaker_role: None,
                score: 0.0,
                second_score: None,
                threshold,
                latency_ms: t0.elapsed().as_secs_f32() * 1000.0,
                duration_ms: ((samples_16k.len() as u64 * 1000) / SR as u64) as u32,
                voiced_ms: 0,
                fast_stop_exempt,
                empty_whitelist_bypass: bypass,
                candidates: Vec::new(),
            };
        }

        let Some(probe) = self.backend.extract_features(samples_16k) else {
            let latency_ms = (t0.elapsed().as_secs_f32() * 10000.0).round() / 10.0;
            let allowed = mode != VoiceprintMode::Whitelist;
            let info = SpeakerMatchInfo {
                mode,
                allowed,
                matched: false,
                speaker_id: None,
                speaker_name: None,
                speaker_role: None,
                score: 0.0,
                second_score: None,
                threshold,
                latency_ms,
                duration_ms: ((samples_16k.len() as u64 * 1000) / SR as u64) as u32,
                voiced_ms: 0,
                fast_stop_exempt,
                empty_whitelist_bypass: false,
                candidates: Vec::new(),
            };
            if record_telemetry {
                self.store_telemetry(&info, source);
            }
            return info;
        };

        let mut candidates: Vec<SpeakerScore> = members_snapshot
            .iter()
            .map(|m| {
                let (score, raw_score) = self.backend.score(&probe, m);
                SpeakerScore {
                    member_id: m.id.clone(),
                    name: m.name.clone(),
                    role: m.role.clone(),
                    score: (score * 1000.0).round() / 1000.0,
                    raw_score: (raw_score * 1000.0).round() / 1000.0,
                }
            })
            .collect();
        candidates.sort_by(|a, b| b.score.total_cmp(&a.score));

        let top1 = candidates.first().cloned();
        let second_score = candidates.get(1).map(|c| c.score);
        let top_score = top1.as_ref().map(|c| c.score).unwrap_or(0.0);
        let matched = top_score >= threshold && top1.is_some();
        let allowed = match mode {
            VoiceprintMode::Whitelist => matched,
            VoiceprintMode::TagOnly | VoiceprintMode::Off => true,
        };
        let latency_ms = (t0.elapsed().as_secs_f32() * 10000.0).round() / 10.0;

        let info = SpeakerMatchInfo {
            mode,
            allowed,
            matched,
            speaker_id: if matched {
                top1.as_ref().map(|c| c.member_id.clone())
            } else {
                None
            },
            speaker_name: if matched {
                top1.as_ref().map(|c| c.name.clone())
            } else {
                None
            },
            speaker_role: if matched {
                top1.as_ref().map(|c| c.role.clone())
            } else {
                None
            },
            score: top_score,
            second_score,
            threshold,
            latency_ms,
            duration_ms: probe.duration_ms,
            voiced_ms: probe.voiced_ms,
            fast_stop_exempt,
            empty_whitelist_bypass: false,
            candidates,
        };
        if record_telemetry {
            self.store_telemetry(&info, source);
        }
        info
    }

    fn store_telemetry(&self, info: &SpeakerMatchInfo, source: &str) {
        let tele = VoiceprintMatchTelemetry {
            ts_ms: now_ms(),
            source: source.to_string(),
            mode: info.mode,
            allowed: info.allowed,
            matched: info.matched,
            blocked: !info.allowed,
            speaker_id: info.speaker_id.clone(),
            speaker_name: info.speaker_name.clone(),
            speaker_role: info.speaker_role.clone(),
            score: info.score,
            threshold: info.threshold,
            latency_ms: info.latency_ms,
            voiced_ms: info.voiced_ms,
            candidates: info.candidates.clone(),
        };
        if let Ok(mut inner) = self.state.write() {
            inner.last_match = Some(tele);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Synthesize a realistic multi-formant harmonic voice signal at 16 kHz with distinct F0,
    /// vocal-tract formant resonances (F1, F2, F3), and natural syllable envelope modulation.
    fn synth_speaker_voice(
        f0_hz: f32,
        formants: [f32; 3],
        dur_secs: f32,
        gain: f32,
        seed: u64,
    ) -> Vec<f32> {
        let n = (SR as f32 * dur_secs) as usize;
        let mut out = vec![0.0f32; n];
        // Build 3 second-order IIR formant resonators fed by a band-limited glottal pulse train
        let mut phase = 0.0f32;
        let mut st = seed.wrapping_add(0x9e3779b97f4a7c15);
        let mut next_u = || -> f32 {
            st = st
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (((st >> 33) as u32) as f32 / (u32::MAX as f32)) * 2.0 - 1.0
        };
        let mut y1 = [0.0f32; 3];
        let mut y2 = [0.0f32; 3];
        let bws = [90.0f32, 130.0, 180.0];
        let weights = [1.0f32, 0.72, 0.45];

        for (i, slot) in out.iter_mut().enumerate() {
            let t = i as f32 / SR as f32;
            // Gentle prosody contour + syllable amplitude envelope
            let f0 = f0_hz * (1.0 + 0.06 * (2.0 * PI * 1.7 * t + (seed as f32 * 0.3)).sin());
            phase += f0 / SR as f32;
            if phase >= 1.0 {
                phase -= 1.0;
            }
            // Rich harmonic glottal sawtooth + tiny breathiness
            let glottal = (2.0 * phase - 1.0) + 0.04 * next_u();
            let env = 0.35 + 0.65 * (0.5 + 0.5 * (2.0 * PI * 3.2 * t + (seed as f32)).sin());
            // Slightly modulate formant center frequencies to emulate different vowels across time
            let vowel_shift = 1.0 + 0.08 * (2.0 * PI * 2.1 * t + (seed as f32 * 1.1)).sin();
            let mut sum = 0.0f32;
            for f_idx in 0..3 {
                let fc = (formants[f_idx] * if f_idx == 1 { vowel_shift } else { 1.0 }).clamp(180.0, 6800.0);
                let r = (-PI * bws[f_idx] / SR as f32).exp();
                let a1 = -2.0 * r * (2.0 * PI * fc / SR as f32).cos();
                let a2 = r * r;
                let y = (1.0 - r) * glottal - a1 * y1[f_idx] - a2 * y2[f_idx];
                y2[f_idx] = y1[f_idx];
                y1[f_idx] = y;
                sum += weights[f_idx] * y;
            }
            *slot = (sum * env * gain * 0.5).clamp(-0.98, 0.98);
        }
        out
    }

    fn f32_to_pcm16le(samples: &[f32]) -> Vec<u8> {
        let mut out = Vec::with_capacity(samples.len() * 2);
        for &s in samples {
            out.extend_from_slice(&((s * 32767.0).clamp(-32768.0, 32767.0) as i16).to_le_bytes());
        }
        out
    }

    #[test]
    fn same_speaker_accept_cross_speaker_reject_and_gain_invariance() {
        let tmp = std::env::temp_dir().join(format!("beni-vp-test-{}.json", uuid::Uuid::new_v4()));
        let mgr = VoiceprintManager::load(&tmp);

        // Enroll Dad (118 Hz, deep formants) and Mom (235 Hz, brighter formants) with 3 clips each
        for k in 0..3u64 {
            let dad = synth_speaker_voice(118.0, [520.0, 1250.0, 2450.0], 2.2, 0.65, 10 + k);
            let out = mgr
                .enroll_f32_16k(None, "爸爸", Some("家长"), false, &dad)
                .expect("enroll dad");
            assert_eq!(out.sample_count, (k + 1) as usize);
            assert!(out.quality_score >= 40);

            let mom = synth_speaker_voice(235.0, [740.0, 1950.0, 3150.0], 2.2, 0.65, 30 + k);
            mgr.enroll_f32_16k(None, "妈妈", Some("家长"), false, &mom)
                .expect("enroll mom");
        }

        mgr.update_config(VoiceprintConfigPatch {
            mode: Some(VoiceprintMode::Whitelist),
            threshold: Some(0.76),
            fast_stop_exempt: Some(true),
        })
        .unwrap();

        // Same-speaker (Dad) with 0.3x quiet volume -> accepted & tagged as 爸爸!
        let dad_quiet = synth_speaker_voice(118.0, [520.0, 1250.0, 2450.0], 2.0, 0.20, 99);
        let d_res = mgr.verify_f32_16k(&dad_quiet, true, "live");
        assert!(d_res.allowed, "Dad should be allowed, score={}", d_res.score);
        assert!(d_res.matched);
        assert_eq!(d_res.speaker_name.as_deref(), Some("爸爸"));
        assert!(d_res.score >= 0.76, "Dad score={} < 0.76", d_res.score);

        // Same-speaker (Mom) with 1.4x louder volume -> accepted & tagged as 妈妈!
        let mom_loud = synth_speaker_voice(235.0, [740.0, 1950.0, 3150.0], 2.0, 0.90, 105);
        let m_res = mgr.verify_f32_16k(&mom_loud, true, "live");
        assert!(m_res.allowed, "Mom should be allowed, score={}", m_res.score);
        assert_eq!(m_res.speaker_name.as_deref(), Some("妈妈"));

        // Unenrolled stranger (distinct pitch 172 Hz + nasal/high formants) -> REJECTED!
        let stranger = synth_speaker_voice(172.0, [360.0, 2550.0, 3800.0], 2.0, 0.65, 200);
        let s_res = mgr.verify_f32_16k(&stranger, true, "live");
        assert!(
            !s_res.allowed,
            "Stranger should be rejected in whitelist mode, got score={} matched={:?}",
            s_res.score,
            s_res.speaker_name
        );
        assert!(!s_res.matched);
        assert!(s_res.speaker_name.is_none());

        // TagOnly mode: stranger is allowed (not blocked) but unmatched!
        mgr.update_config(VoiceprintConfigPatch {
            mode: Some(VoiceprintMode::TagOnly),
            ..Default::default()
        })
        .unwrap();
        let s_tag = mgr.verify_f32_16k(&stranger, false, "live");
        assert!(s_tag.allowed);
        assert!(!s_tag.matched);

        // Off mode: fast zero-work bypass
        mgr.update_config(VoiceprintConfigPatch {
            mode: Some(VoiceprintMode::Off),
            ..Default::default()
        })
        .unwrap();
        let s_off = mgr.verify_f32_16k(&stranger, false, "live");
        assert!(s_off.allowed);
        assert!(!s_off.matched);
        assert_eq!(s_off.latency_ms, 0.0);

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn persistence_roundtrip_permissions_crud_and_empty_whitelist_safeguard() {
        let tmp = std::env::temp_dir().join(format!("beni-vp-persist-{}.json", uuid::Uuid::new_v4()));
        {
            let mgr = VoiceprintManager::load(&tmp);
            // Empty whitelist safeguard: does not lock out user when 0 members enrolled
            mgr.update_config(VoiceprintConfigPatch {
                mode: Some(VoiceprintMode::Whitelist),
                threshold: Some(0.78),
                fast_stop_exempt: Some(false),
            })
            .unwrap();
            let probe = synth_speaker_voice(140.0, [550.0, 1400.0, 2600.0], 1.5, 0.6, 1);
            let empty_res = mgr.verify_f32_16k(&probe, false, "live");
            assert!(empty_res.allowed);
            assert!(empty_res.empty_whitelist_bypass);
            assert!(mgr.allows_unverified_fast_stop());

            let pcm = f32_to_pcm16le(&probe);
            let enrolled = mgr
                .enroll_pcm16k(None, "宝宝", Some("孩子"), false, &pcm)
                .unwrap();
            assert_eq!(enrolled.member.name, "宝宝");
            assert_eq!(enrolled.member.role, "孩子");
            assert!(!mgr.allows_unverified_fast_stop());
            assert!(mgr.should_skip_pre_asr_streaming());

            // Rename member
            let renamed = mgr
                .update_member(&enrolled.member.id, Some("小宝"), Some("小朋友"))
                .unwrap();
            assert_eq!(renamed.members[0].name, "小宝");
            assert_eq!(renamed.members[0].role, "小朋友");
        }

        // Verify 0600 file permissions on Unix
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&tmp).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "voiceprints.json must be 0600");
        }

        // Reload fresh from disk and verify intact config + model + delete
        let reloaded = VoiceprintManager::load(&tmp);
        let st = reloaded.public_status();
        assert_eq!(st.mode, VoiceprintMode::Whitelist);
        assert!((st.threshold - 0.78).abs() < 1e-3);
        assert!(!st.fast_stop_exempt);
        assert_eq!(st.member_count, 1);
        assert_eq!(st.members[0].name, "小宝");

        let same = synth_speaker_voice(140.0, [550.0, 1400.0, 2600.0], 1.8, 0.6, 7);
        let ver = reloaded.verify_f32_16k(&same, true, "verify");
        assert!(ver.matched, "reloaded voiceprint must match same voice, score={}", ver.score);
        assert_eq!(ver.speaker_name.as_deref(), Some("小宝"));

        let after_del = reloaded.delete_member(&st.members[0].id).unwrap();
        assert_eq!(after_del.member_count, 0);

        let _ = std::fs::remove_file(&tmp);
    }
}
