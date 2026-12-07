//! Real-time IMU Vibration & FFT Spectral Diagnostics for MONDO Beni.
//!
//! Operates directly on the lossless daemon-side `sdk_sensor_batch` stream:
//! - `body_imu`: 100 Hz (256-sample Hann-windowed FFT -> 2.56 s window, 0.39 Hz bin, 0–50 Hz Nyquist)
//! - `gimbal_imu`: 50 Hz (128-sample Hann-windowed FFT -> 2.56 s window, 0.39 Hz bin, 0–25 Hz Nyquist)
//!
//! Computes DC-removed single-sided amplitude spectra (m/s² for accel, rad/s for gyro),
//! parabolic sub-bin peak frequencies, 3-band vibration RMS (low sway / mid resonance / high motor),
//! crest factor (shock/impact detection), and measured sample rate / jitter / drop counters.

use beni_protocol::ImuSampleInput;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::f64::consts::PI;

pub const BODY_FFT_LEN: usize = 256;
pub const GIMBAL_FFT_LEN: usize = 128;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VibrationPeak {
    pub freq_hz: f64,
    pub amplitude: f64,
    pub axis: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BandEnergy {
    pub label: String,
    pub min_hz: f64,
    pub max_hz: f64,
    pub rms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignalSpectrum {
    /// Unit string (`"m/s²"` or `"rad/s"`).
    pub unit: String,
    /// Per-axis AC RMS `[x, y, z]` after mean/gravity removal.
    pub rms: [f64; 3],
    /// Combined 3-axis AC RMS `sqrt(rx² + ry² + rz²)`.
    pub rms_total: f64,
    /// Combined 3-axis peak-to-peak excursion over current window.
    pub peak_to_peak: f64,
    /// Crest factor (`max|ac| / rms_total`) — elevated (> 4.0) indicates mechanical shocks/impacts.
    pub crest_factor: f64,
    /// Single-sided amplitude spectrum (`N/2 + 1` bins) for X, Y, Z, and RSS magnitude.
    pub amp_x: Vec<f32>,
    pub amp_y: Vec<f32>,
    pub amp_z: Vec<f32>,
    pub amp_total: Vec<f32>,
    /// Top dominant vibration peaks (> 0.5 Hz) with parabolic sub-bin frequency refinement.
    pub peaks: Vec<VibrationPeak>,
    /// Frequency-band RMS breakdown (low sway / mid resonance / high motor).
    pub bands: Vec<BandEnergy>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImuChannelReport {
    pub id: String,
    pub label: String,
    pub ready: bool,
    pub fft_len: usize,
    pub buffered_samples: usize,
    pub total_samples: u64,
    pub nominal_hz: f64,
    pub sample_rate_hz: f64,
    pub nyquist_hz: f64,
    pub freq_step_hz: f64,
    pub dt_median_ms: f64,
    pub dt_max_ms: f64,
    /// `"smooth"` | `"moderate"` | `"high"` | `"warming_up"`
    pub health: String,
    pub diagnosis: String,
    pub freqs_hz: Vec<f32>,
    pub accel: Option<SignalSpectrum>,
    pub gyro: Option<SignalSpectrum>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImuDiagnosticsReport {
    pub batch_count: u64,
    pub batch_drop_count: u64,
    pub last_batch_seq: Option<u32>,
    pub body: ImuChannelReport,
    pub gimbal: ImuChannelReport,
}

#[derive(Debug)]
struct ImuChannelBuffer {
    id: &'static str,
    label: &'static str,
    fft_len: usize,
    nominal_hz: f64,
    ring: VecDeque<ImuSampleInput>,
    total_samples: u64,
}

impl ImuChannelBuffer {
    fn new(id: &'static str, label: &'static str, fft_len: usize, nominal_hz: f64) -> Self {
        Self {
            id,
            label,
            fft_len,
            nominal_hz,
            ring: VecDeque::with_capacity(fft_len + 4),
            total_samples: 0,
        }
    }

    fn reset(&mut self) {
        self.ring.clear();
        self.total_samples = 0;
    }

    fn push(&mut self, s: ImuSampleInput) {
        if !s.online {
            return;
        }
        // Guard against duplicate timestamps inside a batch; auto-reset on robot reboot (large backwards jump)
        if let Some(last) = self.ring.back() {
            if s.sample_ts_ns <= last.sample_ts_ns {
                if last.sample_ts_ns - s.sample_ts_ns > 5_000_000_000 {
                    self.ring.clear();
                } else {
                    return;
                }
            }
        }
        self.total_samples += 1;
        if self.ring.len() >= self.fft_len {
            self.ring.pop_front();
        }
        self.ring.push_back(s);
    }

    fn report(&self) -> ImuChannelReport {
        let n_buf = self.ring.len();
        let (sample_rate_hz, dt_median_ms, dt_max_ms) = measure_timing(&self.ring, self.nominal_hz);
        let nyquist_hz = sample_rate_hz * 0.5;
        let freq_step_hz = sample_rate_hz / self.fft_len as f64;
        let bins = self.fft_len / 2 + 1;
        let freqs_hz: Vec<f32> = (0..bins).map(|k| (k as f64 * freq_step_hz) as f32).collect();

        if n_buf < self.fft_len {
            return ImuChannelReport {
                id: self.id.to_string(),
                label: self.label.to_string(),
                ready: false,
                fft_len: self.fft_len,
                buffered_samples: n_buf,
                total_samples: self.total_samples,
                nominal_hz: self.nominal_hz,
                sample_rate_hz,
                nyquist_hz,
                freq_step_hz,
                dt_median_ms,
                dt_max_ms,
                health: "warming_up".to_string(),
                diagnosis: format!("采样缓冲中 ({n_buf}/{})…", self.fft_len),
                freqs_hz,
                accel: None,
                gyro: None,
            };
        }

        let mut ax = vec![0.0; self.fft_len];
        let mut ay = vec![0.0; self.fft_len];
        let mut az = vec![0.0; self.fft_len];
        let mut gx = vec![0.0; self.fft_len];
        let mut gy = vec![0.0; self.fft_len];
        let mut gz = vec![0.0; self.fft_len];

        for (i, s) in self.ring.iter().enumerate() {
            ax[i] = s.accel[0];
            ay[i] = s.accel[1];
            az[i] = s.accel[2];
            gx[i] = s.gyro[0];
            gy[i] = s.gyro[1];
            gz[i] = s.gyro[2];
        }

        let accel = analyze_3axis([&ax, &ay, &az], sample_rate_hz, "m/s²");
        let gyro = analyze_3axis([&gx, &gy, &gz], sample_rate_hz, "rad/s");
        let (health, diagnosis) = classify_vibration(&accel, &gyro, nyquist_hz);

        ImuChannelReport {
            id: self.id.to_string(),
            label: self.label.to_string(),
            ready: true,
            fft_len: self.fft_len,
            buffered_samples: n_buf,
            total_samples: self.total_samples,
            nominal_hz: self.nominal_hz,
            sample_rate_hz,
            nyquist_hz,
            freq_step_hz,
            dt_median_ms,
            dt_max_ms,
            health,
            diagnosis,
            freqs_hz,
            accel: Some(accel),
            gyro: Some(gyro),
        }
    }
}

/// Top-level IMU FFT diagnostic aggregator stored inside `BeniCore`.
#[derive(Debug)]
pub struct ImuDiagnostics {
    body: ImuChannelBuffer,
    gimbal: ImuChannelBuffer,
    batch_count: u64,
    batch_drop_count: u64,
    last_batch_seq: Option<u32>,
}

impl Default for ImuDiagnostics {
    fn default() -> Self {
        Self::new()
    }
}

impl ImuDiagnostics {
    pub fn new() -> Self {
        Self {
            body: ImuChannelBuffer::new("body", "机身 IMU (100 Hz)", BODY_FFT_LEN, 100.0),
            gimbal: ImuChannelBuffer::new("gimbal", "云台 IMU (50 Hz)", GIMBAL_FFT_LEN, 50.0),
            batch_count: 0,
            batch_drop_count: 0,
            last_batch_seq: None,
        }
    }

    pub fn reset(&mut self) {
        self.body.reset();
        self.gimbal.reset();
        self.batch_count = 0;
        self.batch_drop_count = 0;
        self.last_batch_seq = None;
    }

    pub fn record_batch_seq(&mut self, seq: u32) {
        self.batch_count += 1;
        if let Some(prev) = self.last_batch_seq {
            if seq > prev + 1 {
                let gap = (seq - prev - 1) as u64;
                // Ignore huge jumps across robot reboot/reconnect
                if gap < 1000 {
                    self.batch_drop_count += gap;
                }
            }
        }
        self.last_batch_seq = Some(seq);
    }

    pub fn push_body(&mut self, s: ImuSampleInput) {
        self.body.push(s);
    }

    pub fn push_gimbal(&mut self, s: ImuSampleInput) {
        self.gimbal.push(s);
    }

    pub fn report(&self) -> ImuDiagnosticsReport {
        ImuDiagnosticsReport {
            batch_count: self.batch_count,
            batch_drop_count: self.batch_drop_count,
            last_batch_seq: self.last_batch_seq,
            body: self.body.report(),
            gimbal: self.gimbal.report(),
        }
    }
}

fn measure_timing(ring: &VecDeque<ImuSampleInput>, fallback_hz: f64) -> (f64, f64, f64) {
    if ring.len() < 2 {
        return (fallback_hz, 1000.0 / fallback_hz, 1000.0 / fallback_hz);
    }
    let mut dts_ms = Vec::with_capacity(ring.len() - 1);
    let mut prev = ring[0].sample_ts_ns;
    for s in ring.iter().skip(1) {
        if s.sample_ts_ns > prev {
            let dt = (s.sample_ts_ns - prev) as f64 * 1e-6;
            if dt < 500.0 {
                dts_ms.push(dt);
            }
        }
        prev = s.sample_ts_ns;
    }
    if dts_ms.is_empty() {
        return (fallback_hz, 1000.0 / fallback_hz, 1000.0 / fallback_hz);
    }
    dts_ms.sort_by(|a, b| a.total_cmp(b));
    let dt_median_ms = dts_ms[dts_ms.len() / 2];
    let dt_max_ms = *dts_ms.last().unwrap_or(&dt_median_ms);
    let span_s = (ring.back().unwrap().sample_ts_ns - ring.front().unwrap().sample_ts_ns) as f64 * 1e-9;
    let measured_hz = if span_s > 0.05 {
        (ring.len() - 1) as f64 / span_s
    } else if dt_median_ms > 0.1 {
        1000.0 / dt_median_ms
    } else {
        fallback_hz
    };
    let clamped_hz = if measured_hz.is_finite() && measured_hz > 5.0 && measured_hz < 2000.0 {
        measured_hz
    } else {
        fallback_hz
    };
    (clamped_hz, dt_median_ms, dt_max_ms)
}

fn analyze_3axis(channels: [&[f64]; 3], fs: f64, unit: &str) -> SignalSpectrum {
    let n = channels[0].len();
    debug_assert!(n.is_power_of_two() && n >= 16);
    let bins = n / 2 + 1;
    let df = fs / n as f64;
    let nyquist = fs * 0.5;

    // Precompute Hann window & coherent gain (CG = sum(w) / N ~= 0.5)
    let mut win = vec![0.0; n];
    let mut win_sum = 0.0;
    let mut win_sq_sum = 0.0;
    for (k, w) in win.iter_mut().enumerate() {
        let v = 0.5 * (1.0 - (2.0 * PI * k as f64 / n as f64).cos());
        *w = v;
        win_sum += v;
        win_sq_sum += v * v;
    }
    let amp_scale = 2.0 / win_sum; // single-sided amplitude scale so A*sin(wt) -> peak A

    let mut ac = [vec![0.0; n], vec![0.0; n], vec![0.0; n]];
    let mut rms = [0.0; 3];
    let mut amps = [vec![0.0f64; bins], vec![0.0f64; bins], vec![0.0f64; bins]];

    for axis in 0..3 {
        let x = channels[axis];
        let mean = x.iter().sum::<f64>() / n as f64;
        let mut sq_sum = 0.0;
        let mut re = vec![0.0; n];
        let mut im = vec![0.0; n];
        for i in 0..n {
            let v = x[i] - mean;
            ac[axis][i] = v;
            sq_sum += v * v;
            re[i] = v * win[i];
        }
        rms[axis] = (sq_sum / n as f64).sqrt();

        fft_in_place(&mut re, &mut im);
        for k in 0..bins {
            let mag = (re[k] * re[k] + im[k] * im[k]).sqrt();
            let scale = if k == 0 || k == bins - 1 {
                amp_scale * 0.5
            } else {
                amp_scale
            };
            amps[axis][k] = mag * scale;
        }
    }

    let rms_total = (rms[0] * rms[0] + rms[1] * rms[1] + rms[2] * rms[2]).sqrt();
    let mut max_vec = 0.0f64;
    let mut min_axis_excursion = [f64::INFINITY; 3];
    let mut max_axis_excursion = [f64::NEG_INFINITY; 3];
    for i in 0..n {
        let v_mag = (ac[0][i] * ac[0][i] + ac[1][i] * ac[1][i] + ac[2][i] * ac[2][i]).sqrt();
        if v_mag > max_vec {
            max_vec = v_mag;
        }
        for axis in 0..3 {
            let v = ac[axis][i];
            if v < min_axis_excursion[axis] {
                min_axis_excursion[axis] = v;
            }
            if v > max_axis_excursion[axis] {
                max_axis_excursion[axis] = v;
            }
        }
    }
    let p2p_vec = (0..3)
        .map(|a| (max_axis_excursion[a] - min_axis_excursion[a]).powi(2))
        .sum::<f64>()
        .sqrt();
    let crest_factor = if rms_total > 1e-6 {
        max_vec / rms_total
    } else {
        0.0
    };

    let mut amp_total_f64 = vec![0.0; bins];
    for k in 0..bins {
        amp_total_f64[k] =
            (amps[0][k].powi(2) + amps[1][k].powi(2) + amps[2][k].powi(2)).sqrt();
    }

    // Parseval-consistent band RMS: for a Hann-windowed single-sided amplitude A_k,
    // note E[x^2] = sum_k (|X_k|^2 * (2 if interior else 1)) / (N * sum(w^2)).
    // Since A_k = |X_k| * (2/win_sum) for interior bins, |X_k|^2 = (A_k * win_sum / 2)^2.
    let bin_power_factor = (win_sum * win_sum) / (2.0 * n as f64 * win_sq_sum);
    let band_specs: Vec<(&str, f64, f64)> = if nyquist >= 30.0 {
        vec![
            ("低频摆动", 0.5, 5.0),
            ("中频共振", 5.0, 20.0),
            ("高频电机", 20.0, nyquist),
        ]
    } else {
        vec![
            ("低频摆动", 0.5, 5.0),
            ("中频共振", 5.0, 15.0),
            ("高频抖动", 15.0, nyquist),
        ]
    };

    let bands = band_specs
        .into_iter()
        .map(|(label, min_hz, max_hz)| {
            let mut p_sum = 0.0;
            for k in 1..bins {
                let f = k as f64 * df;
                if f >= min_hz && f <= max_hz {
                    let w = if k == bins - 1 { 2.0 } else { 1.0 };
                    p_sum += amp_total_f64[k] * amp_total_f64[k] * bin_power_factor * w;
                }
            }
            BandEnergy {
                label: label.to_string(),
                min_hz,
                max_hz: (max_hz * 10.0).round() / 10.0,
                rms: p_sum.sqrt(),
            }
        })
        .collect();

    // Find top-5 local maxima above 0.5 Hz with parabolic sub-bin interpolation
    let mut peaks = Vec::new();
    let min_bin = ((0.5 / df).ceil() as usize).clamp(1, bins.saturating_sub(2));
    for k in min_bin..bins.saturating_sub(1) {
        let y0 = amp_total_f64[k - 1];
        let y1 = amp_total_f64[k];
        let y2 = amp_total_f64[k + 1];
        if y1 > y0 && y1 >= y2 && y1 > 1e-4 {
            let denom = y0 - 2.0 * y1 + y2;
            let delta = if denom.abs() > 1e-12 {
                (0.5 * (y0 - y2) / denom).clamp(-0.5, 0.5)
            } else {
                0.0
            };
            let peak_freq = (k as f64 + delta) * df;
            // Exact Hann window main-lobe scalloping compensation: W(d) = sinc(d) / (1 - d^2)
            let peak_amp = if delta.abs() > 1e-4 {
                let pi_d = PI * delta;
                let hann_gain = (pi_d.sin() / pi_d) / (1.0 - delta * delta);
                y1 / hann_gain.max(0.5)
            } else {
                y1
            };
            let ax_idx = if amps[0][k] >= amps[1][k] && amps[0][k] >= amps[2][k] {
                "X"
            } else if amps[1][k] >= amps[2][k] {
                "Y"
            } else {
                "Z"
            };
            peaks.push(VibrationPeak {
                freq_hz: peak_freq,
                amplitude: peak_amp,
                axis: ax_idx.to_string(),
            });
        }
    }
    peaks.sort_by(|a, b| b.amplitude.total_cmp(&a.amplitude));
    peaks.truncate(5);

    SignalSpectrum {
        unit: unit.to_string(),
        rms,
        rms_total,
        peak_to_peak: p2p_vec,
        crest_factor,
        amp_x: amps[0].iter().map(|&v| v as f32).collect(),
        amp_y: amps[1].iter().map(|&v| v as f32).collect(),
        amp_z: amps[2].iter().map(|&v| v as f32).collect(),
        amp_total: amp_total_f64.iter().map(|&v| v as f32).collect(),
        peaks,
        bands,
    }
}

fn classify_vibration(accel: &SignalSpectrum, gyro: &SignalSpectrum, nyquist: f64) -> (String, String) {
    let rms = accel.rms_total;
    let top_peak = accel.peaks.first();
    let health = if rms < 0.65 && gyro.rms_total < 0.25 {
        "smooth"
    } else if rms < 1.8 && gyro.rms_total < 0.75 {
        "moderate"
    } else {
        "high"
    };

    let mut diag = match health {
        "smooth" => format!("平稳（加速度 RMS {:.2} m/s²，角速度 RMS {:.2} rad/s）", rms, gyro.rms_total),
        "moderate" => format!("轻微震动（加速度 RMS {:.2} m/s²）", rms),
        _ => format!("震动偏高（加速度 RMS {:.2} m/s²）", rms),
    };

    if let Some(pk) = top_peak {
        if pk.amplitude >= 0.08 {
            let hint = if pk.freq_hz < 5.0 {
                "低频机身摆动"
            } else if pk.freq_hz < 20.0 {
                "中频腿部/底盘共振"
            } else {
                "高频电机/齿轮抖动"
            };
            diag.push_str(&format!(
                " · 主峰 {:.1} Hz（{}轴 {:.2} m/s²，{}）",
                pk.freq_hz, pk.axis, pk.amplitude, hint
            ));
        }
    }
    if accel.crest_factor > 4.5 && rms > 0.3 {
        diag.push_str(&format!(" · 检测到瞬态冲击（波峰因数 {:.1}）", accel.crest_factor));
    }
    if nyquist < 45.0 && nyquist > 26.0 {
        diag.push_str(" · 采样率低于标称 100 Hz");
    }

    (health.to_string(), diag)
}

/// Standard iterative radix-2 Cooley-Tukey complex FFT (in-place, `n` must be a power of 2).
fn fft_in_place(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    debug_assert_eq!(n, im.len());
    debug_assert!(n.is_power_of_two());

    // Bit-reversal permutation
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

    // Butterfly stages
    let mut len = 2;
    while len <= n {
        let half = len / 2;
        let ang = -2.0 * PI / len as f64;
        let wlen_re = ang.cos();
        let wlen_im = ang.sin();
        let mut i = 0;
        while i < n {
            let mut w_re = 1.0;
            let mut w_im = 0.0;
            for k in 0..half {
                let u_re = re[i + k];
                let u_im = im[i + k];
                let v_re = re[i + k + half] * w_re - im[i + k + half] * w_im;
                let v_im = re[i + k + half] * w_im + im[i + k + half] * w_re;
                re[i + k] = u_re + v_re;
                im[i + k] = u_im + v_im;
                re[i + k + half] = u_re - v_re;
                im[i + k + half] = u_im - v_im;
                let next_w_re = w_re * wlen_re - w_im * wlen_im;
                w_im = w_re * wlen_im + w_im * wlen_re;
                w_re = next_w_re;
            }
            i += len;
        }
        len <<= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_recovers_pure_vibration_tone_and_removes_gravity_dc() {
        let mut diag = ImuDiagnostics::new();
        let fs = 100.0;
        let f_tone = 15.0;
        let amp_tone = 1.2;
        for i in 0..BODY_FFT_LEN {
            let t = i as f64 / fs;
            diag.push_body(ImuSampleInput {
                sample_ts_ns: (i as u64 + 1) * 10_000_000,
                gyro: [0.0, 0.0, 0.0],
                accel: [0.0, 0.0, 9.81 + amp_tone * (2.0 * PI * f_tone * t).sin()],
                euler: [0.0, 0.0, 0.0],
                online: true,
            });
        }
        let rep = diag.report();
        assert!(rep.body.ready);
        assert!((rep.body.sample_rate_hz - 100.0).abs() < 0.1);
        let acc = rep.body.accel.expect("accel spectrum");
        let top = acc.peaks.first().expect("dominant peak");
        assert!(
            (top.freq_hz - f_tone).abs() < 0.08,
            "expected ~{f_tone} Hz, got {}",
            top.freq_hz
        );
        assert!(
            (top.amplitude - amp_tone).abs() < 0.08,
            "expected ~{amp_tone}, got {}",
            top.amplitude
        );
        assert_eq!(top.axis, "Z");
        let expected_rms = amp_tone / 2.0f64.sqrt();
        assert!(
            (acc.rms_total - expected_rms).abs() < 0.04,
            "expected rms ~{expected_rms}, got {}",
            acc.rms_total
        );
        // Mid band (5-20 Hz) should hold nearly all vibration energy
        assert!(acc.bands[1].rms > 0.75);
        assert!(acc.bands[0].rms < 0.10);
        assert!(acc.bands[2].rms < 0.10);
    }

    #[test]
    fn batch_drop_counter_tracks_gaps_without_counting_reboots() {
        let mut diag = ImuDiagnostics::new();
        diag.record_batch_seq(10);
        diag.record_batch_seq(11);
        diag.record_batch_seq(14); // 2 dropped (12, 13)
        diag.record_batch_seq(5000); // reboot jump ignored
        let rep = diag.report();
        assert_eq!(rep.batch_count, 4);
        assert_eq!(rep.batch_drop_count, 2);
    }
}
