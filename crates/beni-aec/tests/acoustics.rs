use beni_aec::{Aec, B, Decimator, RefRing, State, power};
use opus::{Application, Bitrate, Channels, Decoder, Encoder};
use std::{f32::consts::TAU, time::Instant};

// The soak records wall-clock DSP throughput. Running the 200 Monte Carlo
// trials on a sibling core at the same time measures test-runner contention.
static ACOUSTIC_RUN: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct Noise(u32);
impl Noise {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
        self.0 as f32 / 2147483648. - 1.
    }
}
// A quasi-periodic glottal source, three formants, aspiration and syllabic modulation.
fn speech(seed: u32, n: usize) -> Vec<f32> {
    let mut noise = Noise(seed);
    let mut phase = 0.;
    let mut filters = [[0f32; 2]; 3];
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let t = i as f32 / 16000.;
        let phase0 = seed as f32 * 0.17;
        let pitch = 114. + (seed % 91) as f32 + 29. * (TAU * 0.83 * t + phase0).sin();
        phase += pitch / 16000.;
        let pulse = if phase >= 1. {
            phase -= 1.;
            1.
        } else {
            0.
        };
        let envelope = 0.35 + 0.65 * (2.9 * t + phase0).sin().powi(2);
        let excitation = pulse + 0.055 * noise.next();
        let mut v = 0.;
        for (k, s) in filters.iter_mut().enumerate() {
            let f = [560., 1360., 2480.][k] + 120. * (2.1 * t + phase0 + k as f32).sin();
            let r = [0.972, 0.961, 0.948][k];
            let y = excitation + 2. * r * (TAU * f / 16000.).cos() * s[0] - r * r * s[1];
            *s = [y, s[0]];
            v += y * [0.045, 0.075, 0.085][k];
        }
        out.push(envelope * (v + 0.12 * noise.next()));
    }
    out
}
fn codec(signal: &[f32]) -> Vec<f32> {
    let mut enc = Encoder::new(48000, Channels::Mono, Application::Voip).unwrap();
    enc.set_bitrate(Bitrate::Bits(32000)).unwrap();
    let mut dec = Decoder::new(48000, Channels::Mono).unwrap();
    let mut fir = Decimator::default();
    let mut out = Vec::new();
    for chunk in signal.chunks_exact(320) {
        let pcm: [i16; 960] =
            std::array::from_fn(|i| (chunk[i / 3].clamp(-0.891, 0.891) * 32767.) as i16);
        let mut bytes = [0; 960];
        let size = enc.encode(&pcm, &mut bytes).unwrap();
        let mut decoded = [0.; 960];
        let n = dec
            .decode_float(&bytes[..size], &mut decoded, false)
            .unwrap();
        out.extend(decoded[..n].iter().filter_map(|&v| fir.push(v)));
    }
    out
}
fn room(x: &[f32], rt: f32, nonlinear: bool, seed: u32) -> Vec<f32> {
    let mut noise = Noise(seed);
    let mut out = vec![0f32; x.len()];
    let source: Vec<_> = x
        .iter()
        .map(|&v| {
            if nonlinear {
                (2.5 * v).tanh() / 2.5 + 0.05 * v * v
            } else {
                v
            }
        })
        .collect();
    // Random early reflections and a diffuse tail sampled at sub-ms intervals.
    let mut taps = vec![(0, 0.7)];
    let mut i = 13;
    while i < 3200 {
        taps.push((
            i,
            0.065 * noise.next() * 10f32.powf(-3. * i as f32 / (16000. * rt)),
        ));
        i += 7 + (noise.next().abs() * 35.) as usize;
    }
    for (delay, g) in taps {
        if delay < x.len() {
            for (dst, v) in out[delay..].iter_mut().zip(&source) {
                *dst += g * v;
            }
        }
    }
    out
}
struct Scene {
    seed: u32,
    seconds: usize,
    delay: usize,
    drift: f64,
    nonlinear: bool,
    jumps: bool,
    near: Option<f32>,
    disable_drift: bool,
    blank_near: bool,
}
impl Default for Scene {
    fn default() -> Self {
        Self {
            seed: 13,
            seconds: 8,
            delay: 250,
            drift: 0.,
            nonlinear: false,
            jumps: false,
            near: None,
            disable_drift: false,
            blank_near: false,
        }
    }
}
#[derive(Default, Debug)]
struct Metrics {
    lock: usize,
    lag: f32,
    linear: f32,
    res: f32,
    ppm: f32,
    ppm15: f32,
    at_one: f32,
    barges: u64,
    latencies: Vec<usize>,
    sdr: Vec<f32>,
    runtime: f32,
    jumps: Vec<usize>,
    recovery: Vec<f32>,
}
fn db(a: f64, b: f64) -> f32 {
    (10. * (a.max(1e-15) / b.max(1e-15)).log10()) as f32
}
fn simulate(s: Scene) -> Metrics {
    let n = s.seconds * 16000;
    let mut far = speech(s.seed, n);
    if s.nonlinear {
        let volume = if s.seed % 3 == 0 { 1.5 } else { 1. };
        far.iter_mut()
            .for_each(|v| *v = (*v * volume).clamp(-0.891, 0.891));
        far = codec(&far);
    }
    let echoed = room(
        &far,
        if s.seed % 2 == 0 { 0.15 } else { 0.30 },
        s.nonlinear,
        s.seed,
    );
    // Independently generated 32-tap Blackman-windowed sinc oracle for the DAC clock.
    let sinc: Vec<[f32; 32]> = (0..1024)
        .map(|p| {
            let mut h = std::array::from_fn(|i| {
                let t = i as f64 - 15. - p as f64 / 1024.;
                let z = t * std::f64::consts::PI;
                let w = 0.42 - 0.5 * (std::f64::consts::TAU * i as f64 / 31.).cos()
                    + 0.08 * (2. * std::f64::consts::TAU * i as f64 / 31.).cos();
                (w * if z.abs() < 1e-8 { 1. } else { z.sin() / z }) as f32
            });
            let sum = h.iter().sum::<f32>();
            h.iter_mut().for_each(|x| *x /= sum);
            h
        })
        .collect();
    let near = s.near.map(|_| speech(s.seed + 37, n));
    let near_gain = near.as_ref().map_or(0., |v| {
        let delay = s.delay * 16;
        let er = power(&echoed[80000 - delay..92800 - delay]);
        (er / power(&v[80000..92800])).sqrt() * 10f32.powf(s.near.unwrap() / 20.)
    });
    let mut noise = Noise(567 + s.seed);
    let mut ring = RefRing::default();
    let mut a = Aec::default();
    a.disable_drift = s.disable_drift;
    let (mut dp, mut ep, mut cp) = (0f64, 0., 0.);
    let mut m = Metrics::default();
    let mut capture = Vec::new();
    let mut capture_start = 0;
    let mut truth = Vec::with_capacity(n);
    let mut runtime = std::time::Duration::ZERO;
    let mut clock = beni_aec::MicClock::default();
    let mut arrival = 0;
    let mut wall = 0;
    let mut network = Noise(112 + s.seed);
    for k in 0..n / B {
        let pos = k * B;
        if k % 2 == 0 {
            let tx = pos as i64 + (noise.next() * 100.) as i64;
            ring.write(tx, &far[pos..pos + 320]);
            // Ordered delivery may bunch multiple frames after a 0..60 ms delay.
            let jitter = if k == 0 {
                0
            } else {
                (network.next().abs() * 61.) as i64 * 16
            };
            arrival = arrival.max(pos as i64 + 320 + jitter);
            (wall, _, _) = clock.map((k / 2) as u32, pos as u32, arrival, false);
        } else {
            wall += B as i64;
        }
        let delta = if s.jumps && k >= 800 {
            20
        } else if s.jumps && k >= 500 {
            60
        } else {
            0
        };
        let actual = s.delay + delta;
        let mic = std::array::from_fn(|i| {
            let j = pos + i;
            let at = j as f64 * (1. + s.drift * 1e-6) - (actual * 16) as f64;
            let echo = if at >= 0. {
                let p = at as usize;
                if s.drift == 0. {
                    echoed[p]
                } else {
                    let row = &sinc[((at.fract() * 1024.) as usize).min(1023)];
                    row.iter()
                        .enumerate()
                        .map(|(q, h)| h * echoed.get((p + q).wrapping_sub(15)).unwrap_or(&0.))
                        .sum()
                }
            } else {
                0.
            };
            let speech = if (500..580).contains(&k) {
                near.as_ref().map_or(0., |v| v[j] * near_gain)
            } else {
                0.
            };
            truth.push(speech);
            echo + speech + noise.next() * 0.001732
        });
        if s.blank_near && k == 500 {
            assert!(a.locked() && a.erle_db >= 10.);
            ring.blank_until = wall + 180 * B as i64;
        }
        let start = Instant::now();
        let b = a.process(&ring, wall, &mic, false, false);
        runtime += start.elapsed();
        if k == 1499 {
            m.ppm15 = a.drift_ppm();
        }
        if k == s.delay / 10 + 100 {
            m.at_one = a.erle_db;
        }
        if a.locked() && m.lock == 0 {
            m.lock = (k + 1) * 10 - s.delay;
            m.lag = a.delay_ms();
        }
        if k >= if s.drift == 0. { 300 } else { 1500 }
            && !(s.near.is_some() && (500..630).contains(&k))
        {
            dp += power(&mic) as f64;
            ep += power(&b.linear) as f64;
            cp += power(&b.clean) as f64;
        }
        if s.jumps {
            for (idx, onset) in [500, 800].into_iter().enumerate() {
                if k >= onset && m.jumps.len() == idx && (a.delay_ms() - actual as f32).abs() < 2. {
                    m.jumps.push((k - onset) * 10);
                }
                if k == onset + 100 {
                    m.recovery.push(a.erle_db);
                }
            }
        }
        if let Some(pre) = b.barge {
            if k >= 500 && s.near.is_some() {
                m.latencies.push((arrival as usize - 500 * B).div_ceil(16));
                capture_start = (pos + B).saturating_sub(pre.len() + B);
                capture = pre;
            }
        } else if !capture.is_empty() {
            capture.extend(b.clean);
        }
    }
    if !capture.is_empty() && capture_start <= 500 * B {
        let i = 500 * B;
        let target = &truth[i..i + 4800];
        let clean = &capture[i - capture_start..i - capture_start + 4800];
        let dot = target.iter().zip(clean).map(|(a, b)| a * b).sum::<f32>();
        let gain = dot / (power(target) * 4800.);
        let err = target
            .iter()
            .zip(clean)
            .map(|(a, b)| (gain * a - b).powi(2))
            .sum::<f32>();
        m.sdr.push(db((gain * dot) as f64, err as f64));
    }
    m.linear = db(dp, ep);
    m.res = db(dp, cp);
    m.ppm = a.drift_ppm();
    m.barges = a.barge_in_count;
    m.runtime = runtime.as_secs_f32();
    m
}
#[test]
fn response_and_ring() {
    for (freq, min, max) in [
        (1000., -0.1, 0.1),
        (6500., -0.1, 0.1),
        (9500., -120., -60.),
        (14000., -140., -60.),
    ] {
        let mut f = Decimator::default();
        let output: Vec<_> = (0..24000)
            .filter_map(|i| f.push((TAU * freq * i as f32 / 48000.).sin()))
            .collect();
        let gain = 10. * (power(&output[200..]) * 2.).log10();
        println!("FIR {freq} Hz {gain:.3} dB");
        assert!((min..max).contains(&gain));
    }
    let mut r = RefRing::default();
    r.write(0, &[1.; 320]);
    r.write(959, &[2.; 320]);
    assert_eq!(r.r_w, 640);
    r.write(1280, &[3.; 320]);
    assert_eq!(r.segment_start, 1280);
    assert_eq!(r.get(1000), 0.);
    r.write(100000, &[4.; 320]);
    assert_eq!(r.get(20), 0.);
    let mut a = Aec::default();
    r.blank_until = 200000;
    for k in 0..100 {
        assert_eq!(
            a.process(&r, 100000 + k * 160, &[0.2; B], false, false)
                .state,
            State::SfxBlank
        );
    }
    assert_eq!(a.barge_in_count, 0);
}
#[test]
fn alignment_and_erle() {
    let _exclusive = ACOUSTIC_RUN.lock().unwrap_or_else(|e| e.into_inner());
    for (i, delay) in [180, 250, 320, 400].into_iter().enumerate() {
        let m = simulate(Scene {
            seed: 12 + i as u32,
            delay,
            ..Scene::default()
        });
        println!("linear delay={delay}: {m:?}");
        assert!(m.lock > 0 && m.lock <= 400 && (m.lag - delay as f32).abs() <= 2.);
        assert!(m.linear >= 25. && m.at_one >= 12.);
        assert_eq!(m.barges, 0);
    }
}
#[test]
fn unreferenced_sound_during_locked_playback() {
    let _exclusive = ACOUSTIC_RUN.lock().unwrap_or_else(|e| e.into_inner());
    let m = simulate(Scene {
        near: Some(6.),
        blank_near: true,
        nonlinear: true,
        ..Default::default()
    });
    assert_eq!(m.barges, 0);
}
#[test]
fn nonlinear_codec() {
    let _exclusive = ACOUSTIC_RUN.lock().unwrap_or_else(|e| e.into_inner());
    let m = simulate(Scene {
        nonlinear: true,
        ..Scene::default()
    });
    println!("Opus nonlinear {m:?}");
    assert!(m.linear >= 15. && m.res >= 30.);
}
#[test]
fn drift() {
    let _exclusive = ACOUSTIC_RUN.lock().unwrap_or_else(|e| e.into_inner());
    for drift in [-80., 80.] {
        let run = |disable_drift| {
            simulate(Scene {
                drift,
                seconds: 30,
                disable_drift,
                ..Scene::default()
            })
        };
        let off = run(true);
        let on = run(false);
        println!("drift {drift} on {on:?}, off {off:?}");
        assert!(
            (on.ppm15 - drift as f32).abs() <= 10.
                && (on.ppm - drift as f32).abs() <= 10.
                && on.linear >= 18.
                && on.linear - off.linear >= 5.
        );
    }
}
#[test]
fn jumps() {
    let _exclusive = ACOUSTIC_RUN.lock().unwrap_or_else(|e| e.into_inner());
    let m = simulate(Scene {
        seconds: 12,
        jumps: true,
        ..Scene::default()
    });
    println!("jumps {m:?}");
    assert_eq!(m.jumps.len(), 2);
    assert!(m.jumps.iter().all(|&v| v <= 600));
    assert!(m.recovery.iter().all(|&v| v >= 15.));
    assert_eq!(m.barges, 0);
}
#[test]
fn double_talk() {
    let _exclusive = ACOUSTIC_RUN.lock().unwrap_or_else(|e| e.into_inner());
    for ser in [0., -6.] {
        let mut latency = Vec::new();
        let mut sdr = Vec::new();
        for seed in 1..=100 {
            let m = simulate(Scene {
                seed,
                nonlinear: true,
                near: Some(ser),
                ..Scene::default()
            });
            latency.extend(m.latencies);
            sdr.extend(m.sdr);
        }
        latency.sort();
        sdr.sort_by(f32::total_cmp);
        let p95 = latency[(latency.len() * 95).div_ceil(100) - 1];
        println!(
            "SER {ser} dB: {}/100 detected, p50 {} ms, p95 {p95} ms, first 300 ms SI-SDR min {:.2}, median {:.2} dB",
            latency.len(),
            latency[latency.len() / 2],
            sdr[0],
            sdr[sdr.len() / 2]
        );
        assert!(latency.len() >= if ser == 0. { 99 } else { 95 });
        assert!(p95 <= 200);
        if ser == 0. {
            assert_eq!(sdr.len(), latency.len());
            assert!(sdr[0] >= 8.);
        }
    }
}
#[test]
fn far_soak() {
    let _exclusive = ACOUSTIC_RUN.lock().unwrap_or_else(|e| e.into_inner());
    let mut worst = 0f32;
    let mut fires = 0;
    for seed in 1..=20 {
        let m = simulate(Scene {
            seed,
            seconds: 60,
            nonlinear: true,
            drift: if seed % 2 == 0 { -80. } else { 80. },
            ..Scene::default()
        });
        worst = worst.max(m.runtime);
        fires += m.barges;
    }
    println!("20 x 60s far only: {fires} fires, worst DSP {worst:.3}s");
    assert_eq!(fires, 0);
    assert!(worst < 1.5);
}
