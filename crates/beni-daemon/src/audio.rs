//! First-class Voice Egress ("说人话"):
//! - Session-level `op_req(0)/(1)` lease (pre-warmed on speech start, idle auto-close after 25s)
//! - In-process libopus 48 kHz mono 20 ms encoder (960 samples/frame, exact data_size <= 960, -1 dBFS limiter)
//! - Offline macOS `say` TTS fallback + OpenAI-compatible HTTP TTS + 1 kHz calibration tone
//! - Streaming `SpeechChannel` sentence chunker + instant barge-in cancellation returning `spokenText`!

use crate::omni_realtime::{ConversationLanguage, OmniRealtimeManager, SynthesizedTts};
use crate::voice_receipts::VoiceReceipts;
#[cfg(any(feature = "desktop-tts", feature = "ffmpeg-video"))]
use anyhow::Context;
use anyhow::{anyhow, bail, Result};
use beni_transport::BeniClientSession;
use opus::{Application, Bitrate, Channels, Encoder};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::f32::consts::PI;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
#[cfg(any(feature = "desktop-tts", feature = "ffmpeg-video"))]
use tokio::process::Command;
use tokio::sync::{mpsc, Mutex, RwLock};
use tracing::{debug, info, warn};

/// Pluggable platform-native offline TTS synthesizer (e.g. iOS `AVSpeechSynthesizer` -> 48 kHz mono PCM16).
pub trait SystemTtsProvider: Send + Sync {
    fn label(&self) -> &str {
        "system-tts"
    }
    fn synthesize_pcm48k<'a>(
        &'a self,
        text: &'a str,
        voice: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<i16>>> + Send + 'a>>;

    /// Each spoken turn can override the dashboard language. Older providers
    /// may keep selecting the voice themselves.
    fn synthesize_pcm48k_in_language<'a>(
        &'a self,
        text: &'a str,
        voice: Option<&'a str>,
        _language: Option<ConversationLanguage>,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<i16>>> + Send + 'a>> {
        self.synthesize_pcm48k(text, voice)
    }
}

/// Pluggable platform-native offline ASR recognizer (e.g. iOS 26 `SpeechAnalyzer` / `SFSpeechRecognizer`).
pub trait SystemAsrProvider: Send + Sync {
    /// Native app callbacks can resolve models dynamically. A CLI helper only
    /// advertises the languages whose offline assets are installed.
    fn supports_language(&self, _language: ConversationLanguage) -> bool {
        true
    }
    fn label(&self) -> &str {
        "system-asr"
    }
    fn transcribe_pcm16k<'a>(
        &'a self,
        pcm16k_le: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<String>> + Send + 'a>>;
}

pub const OPUS_SAMPLE_RATE: u32 = 48_000;
pub const OPUS_FRAME_MS: u16 = 20;
pub const OPUS_FRAME_SAMPLES: usize = 960; // 48000 * 0.020
pub const OPUS_MAX_FRAME_BYTES: usize = 960;

/// Resolved platform-native system TTS voice metadata (reported by macOS/iOS Swift host).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SystemTtsVoiceInfo {
    pub name: String,
    pub identifier: String,
    pub quality: String,
    pub is_neural: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioLeaseStatus {
    pub call_open: bool,
    pub speaking: bool,
    pub frames_sent: u64,
    pub last_rms: f32,
    pub speaker_volume: u8,
    pub tts_provider: String,
    pub current_text: String,
    pub spoken_text: String,
}

/// Convert UI speaker volume percentage (`0..=150`) to perceptual PCM gain.
/// - `0%` -> mute (`0.0`)
/// - `1..=100%` -> smooth perceptual curve (`(pct/100)^1.35`)
/// - `101..=150%` -> gentle boost up to `1.6x` (+4 dB), protected by soft-knee limiter.
pub fn speaker_volume_gain(volume_pct: u8) -> f32 {
    let pct = volume_pct.min(150);
    if pct == 0 {
        return 0.0;
    }
    if pct <= 100 {
        (pct as f32 / 100.0).powf(1.35)
    } else {
        1.0 + ((pct as f32 - 100.0) / 50.0) * 0.6
    }
}

/// Apply live speaker gain with soft-knee limiting into `[-29_195, 29_195]` (-1 dBFS)
/// so boosting volume to 120%–150% NEVER produces harsh clipping or speaker crackle.
#[inline]
pub fn apply_volume_soft_limit(sample: i16, gain: f32) -> i16 {
    if gain <= 0.0 {
        return 0;
    }
    let scaled = (sample as f32) * gain;
    let abs = scaled.abs();
    const KNEE: f32 = 25_000.0;
    const CEIL: f32 = 29_195.0;
    let out = if abs <= KNEE {
        scaled
    } else {
        let excess = abs - KNEE;
        let head = CEIL - KNEE;
        let compressed = KNEE + head * (excess / (excess + head));
        compressed.copysign(scaled)
    };
    out.round().clamp(-CEIL, CEIL) as i16
}

#[derive(Debug, Clone)]
pub struct TtsConfig {
    /// "auto" (http if configured -> edge-tts -> macos_say -> tone), "macos_say", "edge_tts", "http", "tone"
    pub provider: String,
    pub macos_voice: String,
    pub language: ConversationLanguage,
    pub edge_voice: String,
    pub http_url: Option<String>,
    pub http_api_key: Option<String>,
    pub http_model: String,
    pub http_voice: String,
    pub bitrate_bps: i32,
    pub idle_close_secs: u64,
}

impl Default for TtsConfig {
    fn default() -> Self {
        Self {
            provider: std::env::var("BENI_TTS_PROVIDER").unwrap_or_else(|_| "auto".into()),
            language: ConversationLanguage::Zh,
            macos_voice: std::env::var("BENI_MACOS_VOICE").unwrap_or_else(|_| "Tingting".into()),
            edge_voice: std::env::var("BENI_EDGE_VOICE").unwrap_or_else(|_| "zh-CN-XiaoxiaoNeural".into()),
            http_url: std::env::var("BENI_TTS_URL").ok(),
            http_api_key: std::env::var("BENI_TTS_API_KEY")
                .or_else(|_| std::env::var("OPENAI_API_KEY"))
                .ok(),
            http_model: std::env::var("BENI_TTS_MODEL").unwrap_or_else(|_| "tts-1".into()),
            http_voice: std::env::var("BENI_TTS_VOICE").unwrap_or_else(|_| "alloy".into()),
            bitrate_bps: 32_000,
            idle_close_secs: 25,
        }
    }
}

/// Generate a pure 48 kHz mono 1 kHz sine wave PCM buffer (with -3 dBFS headroom) for G7 calibration.
pub fn generate_sine_tone_pcm(freq_hz: f32, duration_ms: u32, gain: f32) -> Vec<i16> {
    let total_samples = ((OPUS_SAMPLE_RATE as u64 * duration_ms as u64) / 1000) as usize;
    let peak = (i16::MAX as f32) * gain.clamp(0.01, 0.89); // <= -1 dBFS
    let mut pcm = Vec::with_capacity(total_samples);
    for i in 0..total_samples {
        let t = i as f32 / OPUS_SAMPLE_RATE as f32;
        let fade = if i < 240 {
            i as f32 / 240.0
        } else if total_samples - i < 240 {
            (total_samples - i) as f32 / 240.0
        } else {
            1.0
        };
        pcm.push(((2.0 * PI * freq_hz * t).sin() * peak * fade) as i16);
    }
    pcm
}

/// Encode 48 kHz mono i16 PCM into exact 20 ms Opus frames (each 1..=960 bytes, NO zero-padding!).
pub fn encode_pcm_to_opus_frames(pcm: &[i16], bitrate_bps: i32) -> Result<Vec<(Vec<u8>, f32)>> {
    let mut enc = Encoder::new(OPUS_SAMPLE_RATE, Channels::Mono, Application::Voip)
        .map_err(|e| anyhow!("Failed to create libopus encoder: {e}"))?;
    let _ = enc.set_bitrate(Bitrate::Bits(bitrate_bps));

    let mut frames = Vec::with_capacity(pcm.len() / OPUS_FRAME_SAMPLES + 1);
    let mut out_buf = vec![0u8; OPUS_MAX_FRAME_BYTES];
    let mut frame_pcm = [0i16; OPUS_FRAME_SAMPLES];

    for chunk in pcm.chunks(OPUS_FRAME_SAMPLES) {
        frame_pcm.fill(0);
        // Apply soft -1 dBFS limiter (0.891 * 32767 = 29195)
        let mut sum_sq = 0.0f64;
        for (i, &s) in chunk.iter().enumerate() {
            let limited = s.clamp(-29_195, 29_195);
            frame_pcm[i] = limited;
            let norm = limited as f64 / 32768.0;
            sum_sq += norm * norm;
        }
        let rms = (sum_sq / OPUS_FRAME_SAMPLES as f64).sqrt() as f32;
        let len = enc
            .encode(&frame_pcm, &mut out_buf)
            .map_err(|e| anyhow!("libopus encode error: {e}"))?;
        if len == 0 || len > OPUS_MAX_FRAME_BYTES {
            bail!("Opus frame length out of bounds: {len}");
        }
        frames.push((out_buf[..len].to_vec(), rms));
    }
    Ok(frames)
}

/// Synthesize Chinese/English text into 48 kHz mono s16le PCM using available TTS backend.
pub async fn synthesize_text_to_pcm(text: &str, cfg: &TtsConfig) -> Result<(Vec<i16>, String)> {
    let clean = text.trim();
    if clean.is_empty() {
        return Ok((Vec::new(), "empty".into()));
    }

    let provider = cfg.provider.as_str();
    // 1. OpenAI-compatible HTTP TTS (if explicitly chosen or auto + URL/key set)
    if provider == "http" || (provider == "auto" && cfg.http_url.is_some()) {
        if let Some(url) = &cfg.http_url {
            match synthesize_http_tts(clean, url, cfg).await {
                Ok(pcm) => return Ok((pcm, "http-tts".into())),
                Err(e) if provider == "auto" => warn!("HTTP TTS failed, falling back: {e}"),
                Err(e) => return Err(e),
            }
        }
    }

    // 2. macOS offline `say` -> ffmpeg 48kHz mono s16le (zero-network reliability!)
    #[cfg(all(target_os = "macos", feature = "desktop-tts"))]
    if provider == "macos_say" || provider == "system" || provider == "auto" {
        match synthesize_macos_say(clean, &cfg.macos_voice).await {
            Ok(pcm) => return Ok((pcm, format!("macos-say({})", cfg.macos_voice))),
            Err(e) if provider == "auto" || provider == "system" => {
                warn!("macOS say TTS failed, falling back: {e}")
            }
            Err(e) => return Err(e),
        }
    }

    // 3. Linux offline `espeak-ng` -> ffmpeg 48kHz mono s16le
    #[cfg(all(target_os = "linux", feature = "desktop-tts"))]
    if provider == "espeak" || provider == "system" || provider == "auto" {
        if let Ok(pcm) = synthesize_espeak(clean, cfg.language).await {
            return Ok((pcm, "espeak-ng".into()));
        }
    }

    // 3b. Windows offline SAPI (`System.Speech`) -> pure-Rust WAV 48kHz mono s16le
    #[cfg(all(target_os = "windows", feature = "desktop-tts"))]
    if provider == "windows_sapi" || provider == "system" || provider == "auto" {
        match synthesize_windows_sapi(clean, &cfg.macos_voice).await {
            Ok(pcm) => return Ok((pcm, "windows-sapi".into())),
            Err(e) if provider == "auto" || provider == "system" => {
                warn!("Windows SAPI TTS failed, falling back: {e}")
            }
            Err(e) => return Err(e),
        }
    }

    // 4. Last-resort deterministic chime tone proportional to text length (never crashes headless tests!)
    let dur = (clean.chars().count() as u32 * 90).clamp(300, 1800);
    Ok((generate_sine_tone_pcm(660.0, dur, 0.35), "tone-fallback".into()))
}

async fn synthesize_http_tts(text: &str, url: &str, cfg: &TtsConfig) -> Result<Vec<i16>> {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(15)).build()?;
    let mut req = client.post(url).json(&json!({
        "model": cfg.http_model,
        "voice": cfg.http_voice,
        "input": text,
        "response_format": "wav"
    }));
    if let Some(key) = &cfg.http_api_key {
        req = req.bearer_auth(key);
    }
    let resp = req.send().await?.error_for_status()?;
    let audio_bytes = resp.bytes().await?;
    transcode_bytes_to_pcm48k(&audio_bytes).await
}

#[cfg(all(target_os = "macos", feature = "desktop-tts"))]
async fn synthesize_macos_say(text: &str, voice: &str) -> Result<Vec<i16>> {
    let tmp = std::env::temp_dir().join(format!("ohmybeni-say-{}.aiff", uuid::Uuid::new_v4()));
    let status = Command::new("say")
        .arg("-v")
        .arg(voice)
        .arg("-o")
        .arg(&tmp)
        .arg(text)
        .status()
        .await
        .context("Failed to execute macOS `say`")?;
    if !status.success() {
        // Retry with default system voice if named voice is unavailable
        let status2 = Command::new("say")
            .arg("-o")
            .arg(&tmp)
            .arg(text)
            .status()
            .await?;
        if !status2.success() {
            let _ = tokio::fs::remove_file(&tmp).await;
            bail!("macOS `say` exited with failure");
        }
    }
    let bytes = tokio::fs::read(&tmp).await?;
    let _ = tokio::fs::remove_file(&tmp).await;
    transcode_bytes_to_pcm48k(&bytes).await
}

#[cfg(all(target_os = "linux", feature = "desktop-tts"))]
async fn synthesize_espeak(text: &str, language: ConversationLanguage) -> Result<Vec<i16>> {
    let output = Command::new("espeak-ng")
        .args(["-v", language.code(), "--stdout", text])
        .output()
        .await?;
    if !output.status.success() {
        bail!("espeak-ng failed");
    }
    transcode_bytes_to_pcm48k(&output.stdout).await
}

#[cfg(all(target_os = "windows", feature = "desktop-tts"))]
async fn synthesize_windows_sapi(text: &str, voice: &str) -> Result<Vec<i16>> {
    let tmp = std::env::temp_dir().join(format!("ohmybeni-sapi-{}.wav", uuid::Uuid::new_v4()));
    let script = concat!(
        "Add-Type -AssemblyName System.Speech; ",
        "$s = New-Object System.Speech.Synthesis.SpeechSynthesizer; ",
        "$v = $env:OHMYBENI_TTS_VOICE; ",
        "if ($v) { try { $s.SelectVoice($v) } catch {} } ",
        "$s.SetOutputToWaveFile($env:OHMYBENI_TTS_OUT); ",
        "$s.Speak($env:OHMYBENI_TTS_TEXT); ",
        "$s.Dispose()"
    );
    let mut cmd = Command::new("powershell.exe");
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: never flash a PowerShell console from GUI app
    let status = cmd
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", script])
        .env("OHMYBENI_TTS_TEXT", text)
        .env("OHMYBENI_TTS_VOICE", voice)
        .env("OHMYBENI_TTS_OUT", &tmp)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await
        .context("Failed to execute Windows SAPI TTS via powershell.exe")?;
    if !status.success() {
        let _ = tokio::fs::remove_file(&tmp).await;
        bail!("Windows SAPI TTS exited with failure");
    }
    let bytes = tokio::fs::read(&tmp).await?;
    let _ = tokio::fs::remove_file(&tmp).await;
    transcode_bytes_to_pcm48k(&bytes).await
}

/// Pure-Rust zero-dependency RIFF/WAVE PCM16 decoder with linear resampling (used on iOS/Android
/// where `ffmpeg` subprocesses are unavailable, and as a zero-overhead fast path on desktop).
fn decode_wav_pcm16_mono(input: &[u8], target_rate: u32) -> Option<Vec<u8>> {
    if input.len() < 44 || &input[0..4] != b"RIFF" || &input[8..12] != b"WAVE" {
        return None;
    }
    let mut pos = 12usize;
    let mut channels: u16 = 0;
    let mut src_rate: u32 = 0;
    let mut bits_per_sample: u16 = 0;
    let mut audio_format: u16 = 0;
    let mut data_slice: Option<&[u8]> = None;

    while pos + 8 <= input.len() {
        let id = &input[pos..pos + 4];
        let len = u32::from_le_bytes([input[pos + 4], input[pos + 5], input[pos + 6], input[pos + 7]]) as usize;
        let body_start = pos + 8;
        let body_end = body_start.saturating_add(len).min(input.len());
        if id == b"fmt " && body_end - body_start >= 16 {
            audio_format = u16::from_le_bytes([input[body_start], input[body_start + 1]]);
            channels = u16::from_le_bytes([input[body_start + 2], input[body_start + 3]]);
            src_rate = u32::from_le_bytes([
                input[body_start + 4],
                input[body_start + 5],
                input[body_start + 6],
                input[body_start + 7],
            ]);
            bits_per_sample = u16::from_le_bytes([input[body_start + 14], input[body_start + 15]]);
        } else if id == b"data" {
            data_slice = Some(&input[body_start..body_end]);
            if len == u32::MAX as usize {
                break;
            }
        }
        let step = len.saturating_add(len & 1);
        pos = body_start.saturating_add(step);
    }

    if audio_format != 1 || bits_per_sample != 16 || channels == 0 || src_rate == 0 {
        return None;
    }
    let raw = data_slice?;
    let frame_bytes = (channels as usize) * 2;
    let frame_count = raw.len() / frame_bytes;
    if frame_count == 0 {
        return Some(Vec::new());
    }
    let mut mono = Vec::with_capacity(frame_count);
    for frame in raw.chunks_exact(frame_bytes) {
        let mut sum: i32 = 0;
        for ch in 0..channels as usize {
            sum += i32::from(i16::from_le_bytes([frame[ch * 2], frame[ch * 2 + 1]]));
        }
        mono.push((sum / i32::from(channels)) as i16);
    }
    if src_rate == target_rate {
        let mut bytes = Vec::with_capacity(mono.len() * 2);
        for s in mono {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        return Some(bytes);
    }
    let out_len = ((mono.len() as u64 * target_rate as u64) / src_rate as u64).max(1) as usize;
    let mut bytes = Vec::with_capacity(out_len * 2);
    let step = (src_rate as f64) / (target_rate as f64);
    for i in 0..out_len {
        let src_pos = (i as f64) * step;
        let idx = (src_pos.floor() as usize).min(mono.len() - 1);
        let frac = (src_pos - idx as f64) as f32;
        let s0 = mono[idx] as f32;
        let s1 = mono[(idx + 1).min(mono.len() - 1)] as f32;
        let sample = (s0 + (s1 - s0) * frac).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    Some(bytes)
}

async fn transcode_bytes_to_pcm(input: &[u8], sample_rate: u32) -> Result<Vec<u8>> {
    if let Some(wav_pcm) = decode_wav_pcm16_mono(input, sample_rate) {
        return Ok(wav_pcm);
    }
    #[cfg(feature = "ffmpeg-video")]
    {
        use tokio::io::AsyncWriteExt;
        let mut cmd = Command::new("ffmpeg");
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let mut child = cmd
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-i",
                "pipe:0",
                "-f",
                "s16le",
                "-acodec",
                "pcm_s16le",
                "-ac",
                "1",
                "-ar",
                &sample_rate.to_string(),
                "pipe:1",
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .with_context(|| format!("Failed to spawn ffmpeg for {sample_rate}Hz mono PCM conversion"))?;

        // Write stdin concurrently while wait_with_output() drains stdout/stderr so large (>64KB) inputs never deadlock!
        let input_owned = input.to_vec();
        let writer = child.stdin.take().map(|mut stdin| {
            tokio::spawn(async move {
                let _ = stdin.write_all(&input_owned).await;
                let _ = stdin.shutdown().await;
            })
        });
        let out = child.wait_with_output().await?;
        if let Some(w) = writer {
            let _ = w.await;
        }
        if !out.status.success() {
            bail!(
                "ffmpeg PCM transcode failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        return Ok(out.stdout);
    }
    #[cfg(not(feature = "ffmpeg-video"))]
    {
        bail!(
            "移动端精简构建仅支持 16kHz/48kHz PCM 或 WAV 音频输入（当前非 WAV 格式，{} 字节）",
            input.len()
        );
    }
}

pub(crate) async fn transcode_bytes_to_pcm48k(input: &[u8]) -> Result<Vec<i16>> {
    let raw = transcode_bytes_to_pcm(input, OPUS_SAMPLE_RATE).await?;
    let mut pcm = Vec::with_capacity(raw.len() / 2);
    for pair in raw.chunks_exact(2) {
        pcm.push(i16::from_le_bytes([pair[0], pair[1]]));
    }
    Ok(pcm)
}

/// Encode mono 16-bit PCM samples into a standard RIFF/WAVE byte buffer (with exact lengths).
pub fn encode_pcm16_wav(samples: &[i16], sample_rate: u32) -> Vec<u8> {
    let data_len = (samples.len().saturating_mul(2)) as u32;
    let riff_len = 36u32.saturating_add(data_len);
    let byte_rate = sample_rate.saturating_mul(2);
    let mut wav = Vec::with_capacity(44 + data_len as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_len.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits/sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    for &s in samples {
        wav.extend_from_slice(&s.to_le_bytes());
    }
    wav
}

/// Wrap raw 24 kHz mono s16le PCM bytes in a standard RIFF/WAVE container.
pub fn encode_pcm24k_le_wav(pcm_24k_le: &[u8]) -> Vec<u8> {
    let aligned_len = pcm_24k_le.len() & !1;
    let data_len = aligned_len as u32;
    let riff_len = 36u32.saturating_add(data_len);
    let sample_rate: u32 = 24_000;
    let byte_rate = sample_rate * 2;
    let mut wav = Vec::with_capacity(44 + aligned_len);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_len.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(&pcm_24k_le[..aligned_len]);
    wav
}

/// Convert arbitrary browser audio (WAV/WebM/MP4/Ogg) into 16 kHz mono s16le PCM bytes for Qwen Realtime.
pub async fn transcode_bytes_to_pcm16k(input: &[u8]) -> Result<Vec<u8>> {
    transcode_bytes_to_pcm(input, 16_000).await
}

/// Gentle headroom + soft-knee limiter (zero harsh hard-clipping harmonics on Beni's speaker).
#[inline]
fn soft_limit_i16(sample: i16) -> i16 {
    let x = (sample as f32) * 0.86;
    let abs = x.abs();
    if abs <= 25_000.0 {
        return x.round() as i16;
    }
    let excess = (abs - 25_000.0) / 7_000.0;
    let limited = 25_000.0 + 4_500.0 * excess.tanh();
    (limited.copysign(x)).round() as i16
}

/// Stateful 4-point Catmull-Rom / cubic Hermite 24 kHz -> 48 kHz upsampler (clean anti-aliasing, zero chunk seam clicks).
pub struct Resampler24To48 {
    hist: [i16; 3],
    count: usize,
}

impl Default for Resampler24To48 {
    fn default() -> Self {
        Self {
            hist: [0; 3],
            count: 0,
        }
    }
}

impl Resampler24To48 {
    pub fn push_bytes(&mut self, pcm_24k_le: &[u8]) -> Vec<i16> {
        let sample_count = pcm_24k_le.len() / 2;
        let mut out = Vec::with_capacity(sample_count * 2);
        for pair in pcm_24k_le.chunks_exact(2) {
            let s = i16::from_le_bytes([pair[0], pair[1]]);
            if self.count == 0 {
                self.hist = [s, s, s];
                self.count = 1;
            } else if self.count == 1 {
                self.hist[2] = s;
                self.count = 2;
            } else {
                let x0 = i32::from(self.hist[0]);
                let x1 = i32::from(self.hist[1]);
                let x2 = i32::from(self.hist[2]);
                let x3 = i32::from(s);
                let mid = ((-x0 + 9 * x1 + 9 * x2 - x3) / 16).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
                out.push(self.hist[1]);
                out.push(mid);
                self.hist[0] = self.hist[1];
                self.hist[1] = self.hist[2];
                self.hist[2] = s;
                self.count += 1;
            }
        }
        out
    }

    pub fn flush(&mut self) -> Vec<i16> {
        if self.count == 0 {
            return Vec::new();
        }
        let s = self.hist[2];
        let mut tail = [0u8; 4];
        tail[0..2].copy_from_slice(&s.to_le_bytes());
        tail[2..4].copy_from_slice(&s.to_le_bytes());
        let out = self.push_bytes(&tail);
        self.count = 0;
        out
    }
}

/// Click-free 2x cubic upsampling from 24 kHz mono s16le PCM bytes (Qwen Realtime audio output)
/// to 48 kHz mono `i16` samples (Beni libopus downlink).
pub fn upsample_24k_to_48k_i16(pcm_24k_le: &[u8], _prev_sample: &mut Option<i16>) -> Vec<i16> {
    let mut r = Resampler24To48::default();
    let mut out = r.push_bytes(pcm_24k_le);
    out.extend_from_slice(&r.flush());
    out
}

/// Streaming handle returned by `AudioEngine::start_realtime_pcm24k_playback`.
pub struct RealtimePcmStreamHandle {
    pub tx: mpsc::UnboundedSender<Vec<u8>>,
    pub done: tokio::task::JoinHandle<()>,
}

/// Extract completed sentences from a streaming LLM text buffer (Chinese & English punctuation).
pub fn drain_complete_sentences(buf: &mut String, min_chars: usize) -> Vec<String> {
    let mut out = Vec::new();
    let delims = ['。', '！', '？', '!', '?', '；', ';', '\n'];
    loop {
        let mut split_idx = None;
        for (idx, ch) in buf.char_indices() {
            if delims.contains(&ch) {
                let end = idx + ch.len_utf8();
                if buf[..end].chars().count() >= min_chars || ch == '\n' {
                    split_idx = Some(end);
                    break;
                }
            }
        }
        if let Some(end) = split_idx {
            let sentence = buf[..end].trim().to_string();
            buf.drain(..end);
            if !sentence.is_empty() {
                out.push(sentence);
            }
        } else {
            break;
        }
    }
    out
}

struct SpeechStream {
    id: String,
    pending: String,
    tx: mpsc::Sender<String>,
    epoch: u64,
}

pub(crate) struct VoiceTurn {
    _guard: tokio::sync::OwnedMutexGuard<()>,
    epoch: u64,
}

/// Session-managed Beni Speaker Audio Engine with streaming sentence queue & instant barge-in cancel.
pub struct AudioEngine {
    pub config: RwLock<TtsConfig>,
    call_open: AtomicBool,
    speaking: AtomicBool,
    cancel_epoch: AtomicU64,
    cancel_signal: tokio::sync::watch::Sender<u64>,
    reference: std::sync::Mutex<beni_aec::RefRing>,
    tap: std::sync::Mutex<Option<(opus::Decoder, beni_aec::Decimator)>>,
    reference_epoch: Instant,
    pub(crate) aec_status: std::sync::Mutex<serde_json::Value>,
    pub(crate) dump_session: std::sync::Mutex<Option<String>>,
    pub(crate) false_barge_suspects: AtomicU64,
    seq_audio: AtomicU32,
    audio_ts_ms: AtomicU32,
    frames_sent: AtomicU64,
    volume_pct: AtomicU8,
    last_speaking_end_ms: AtomicU64,
    last_activity: Mutex<Instant>,
    // Unlike playback_lock (one PCM buffer), this spans a whole spoken turn,
    // including synthesis and gaps between sentences after speech.end.
    reply_lock: Arc<Mutex<()>>,
    receipts: Arc<VoiceReceipts>,
    playback_lock: Mutex<()>,
    last_rms: RwLock<f32>,
    last_provider: RwLock<String>,
    current_text: RwLock<String>,
    spoken_text: RwLock<String>,
    stream: Mutex<Option<SpeechStream>>,
    lease_lock: Mutex<()>,
    omni: RwLock<Option<Arc<OmniRealtimeManager>>>,
    system_tts: RwLock<Option<Arc<dyn SystemTtsProvider>>>,
    system_asr: RwLock<Option<Arc<dyn SystemAsrProvider>>>,
    system_tts_voice_info: RwLock<Option<SystemTtsVoiceInfo>>,
    use_system_tts: AtomicBool,
    use_system_asr: AtomicBool,
}

impl AudioEngine {
    pub fn new(config: TtsConfig) -> Arc<Self> {
        Arc::new(Self {
            config: RwLock::new(config),
            call_open: AtomicBool::new(false),
            speaking: AtomicBool::new(false),
            cancel_epoch: AtomicU64::new(0),
            cancel_signal: tokio::sync::watch::channel(0).0,
            reference: Default::default(),
            tap: Default::default(),
            reference_epoch: Instant::now(),
            aec_status: std::sync::Mutex::new(
                json!({"aec_mode":"inactive","dtd_state":"Idle","delay_ms":0,"drift_ppm":0,"erle_db":0,"delay_locked":false,"barge_in_count":0}),
            ),
            dump_session: Default::default(),
            false_barge_suspects: AtomicU64::new(0),
            seq_audio: AtomicU32::new(1),
            audio_ts_ms: AtomicU32::new(0),
            frames_sent: AtomicU64::new(0),
            volume_pct: AtomicU8::new(100),
            last_speaking_end_ms: AtomicU64::new(0),
            last_activity: Mutex::new(Instant::now()),
            reply_lock: Arc::default(),
            receipts: Arc::default(),
            playback_lock: Mutex::new(()),
            last_rms: RwLock::new(0.0),
            last_provider: RwLock::new("idle".into()),
            current_text: RwLock::new(String::new()),
            spoken_text: RwLock::new(String::new()),
            stream: Mutex::new(None),
            lease_lock: Mutex::new(()),
            omni: RwLock::new(None),
            system_tts: RwLock::new(None),
            system_asr: RwLock::new(None),
            system_tts_voice_info: RwLock::new(None),
            use_system_tts: AtomicBool::new(false),
            use_system_asr: AtomicBool::new(false),
        })
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.cancel_epoch.load(Ordering::Acquire)
    }
    fn invalidate_playback(&self) {
        let epoch = self.cancel_epoch.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        self.cancel_signal.send_replace(epoch);
    }
    pub fn aec_ref_ring(&self) -> &std::sync::Mutex<beni_aec::RefRing> {
        &self.reference
    }
    pub fn aec_telemetry(&self) -> serde_json::Value {
        let mut status = self.aec_status.lock().unwrap().clone();
        status["false_barge_suspects"] = json!(self.false_barge_suspects.load(Ordering::Relaxed));
        status
    }
    pub fn sample_clock(&self) -> i64 {
        (self.reference_epoch.elapsed().as_secs_f64() * 16000.) as i64
    }
    pub fn note_unreferenced_playback(&self, _sfx_id: u32, duration_ms: u32) {
        let mut ring = self.reference.lock().unwrap();
        ring.blank_until = ring
            .blank_until
            .max(self.sample_clock() + 16 * (i64::from(duration_ms) + 1000));
    }
    async fn publish_opus_frame(&self, session: &BeniClientSession, packet: &[u8]) -> Result<()> {
        let (seq, ts) = self.next_audio_seq_and_ts();
        let payload = json!({"encoding_type":0,"sample_rate":OPUS_SAMPLE_RATE,"channels":1,
            "frame_duration_ms":OPUS_FRAME_MS,"timestamp":ts,"seq_num_audio":seq,
            "data_size":packet.len(),"data":format!("hex:{}",hex::encode(packet))});
        session
            .publish_topic("/data/audio/playback_data", &payload, None)
            .await?;
        let wall = self.sample_clock();
        if let Some((decoder, fir)) = self.tap.lock().unwrap().as_mut() {
            let mut pcm = [0.; OPUS_FRAME_SAMPLES];
            let count = decoder.decode_float(packet, &mut pcm, false)?;
            let mut frame = [0.; 320];
            let mut n = 0;
            for &v in &pcm[..count] {
                if let Some(sample) = fir.push(v) {
                    frame[n] = sample;
                    n += 1;
                }
            }
            self.reference.lock().unwrap().write(wall, &frame[..n]);
        }
        Ok(())
    }
    pub async fn attach_omni(&self, omni: Arc<OmniRealtimeManager>) {
        *self.omni.write().await = Some(omni);
    }

    pub async fn attach_system_tts(&self, provider: Option<Arc<dyn SystemTtsProvider>>) {
        *self.system_tts.write().await = provider;
    }

    pub async fn attach_system_asr(&self, provider: Option<Arc<dyn SystemAsrProvider>>) {
        *self.system_asr.write().await = provider;
    }

    pub async fn has_system_tts(&self) -> bool {
        if self.system_tts.read().await.is_some() {
            return true;
        }
        // The standalone daemon synthesizes AIFF with macOS say and converts it to
        // the robot's PCM format with ffmpeg, without an embedded app callback.
        #[cfg(all(target_os = "macos", feature = "desktop-tts", feature = "ffmpeg-video"))]
        {
            use std::os::unix::fs::PermissionsExt;
            static CLI_AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            return *CLI_AVAILABLE.get_or_init(|| {
                std::env::var_os("PATH").is_some_and(|path| {
                    ["say", "ffmpeg"].iter().all(|name| {
                        std::env::split_paths(&path).any(|dir| {
                            dir.join(name).metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
                        })
                    })
                })
            });
        }
        #[cfg(not(all(target_os = "macos", feature = "desktop-tts", feature = "ffmpeg-video")))]
        false
    }

    pub async fn has_system_asr(&self) -> bool {
        let Some(provider) = self.system_asr.read().await.clone() else { return false };
        let language = match self.omni.read().await.clone() {
            Some(omni) => omni.conversation_language().await,
            None => ConversationLanguage::default(),
        };
        provider.supports_language(language)
    }

    pub async fn set_system_tts_voice_info(&self, info: Option<SystemTtsVoiceInfo>) {
        *self.system_tts_voice_info.write().await = info;
    }

    pub async fn system_tts_voice_info(&self) -> Option<SystemTtsVoiceInfo> {
        self.system_tts_voice_info.read().await.clone()
    }

    pub fn set_use_system_tts(&self, enabled: bool) {
        self.use_system_tts.store(enabled, Ordering::Relaxed);
    }

    pub fn use_system_tts(&self) -> bool {
        self.use_system_tts.load(Ordering::Relaxed)
    }

    pub fn set_use_system_asr(&self, enabled: bool) {
        self.use_system_asr.store(enabled, Ordering::Relaxed);
    }

    pub fn use_system_asr(&self) -> bool {
        self.use_system_asr.load(Ordering::Relaxed)
    }

    pub async fn transcribe_system_asr(&self, pcm16k_le: &[u8]) -> Result<String> {
        let prov = self
            .system_asr
            .read()
            .await
            .clone()
            .ok_or_else(|| anyhow!("当前宿主未注册系统离线语音识别 (SystemAsrProvider)"))?;
        prov.transcribe_pcm16k(pcm16k_le).await
    }

    pub fn set_volume_pct(&self, pct: u8) {
        self.volume_pct.store(pct.min(150), Ordering::Relaxed);
    }

    pub fn volume_pct(&self) -> u8 {
        self.volume_pct.load(Ordering::Relaxed)
    }

    pub fn volume_gain(&self) -> f32 {
        speaker_volume_gain(self.volume_pct())
    }

    /// True if Beni's speaker is actively playing OR finished playing within `tail_ms` (covers physical speaker buffer + room echo).
    pub fn is_speaking(&self) -> bool {
        self.speaking.load(Ordering::Relaxed)
    }

    pub fn reply_in_progress(&self) -> bool {
        self.is_speaking() || self.reply_lock.try_lock().is_err()
    }

    pub(crate) fn warm_receipts(self: &Arc<Self>, language: ConversationLanguage) {
        self.receipts.warm(self, language);
    }

    /// Admit one mic command at a time, even if a WebSocket and an upload
    /// finish recognition together. A stop invalidates outstanding reservations.
    pub(crate) fn reserve_voice_turn(&self) -> Option<VoiceTurn> {
        let epoch = self.epoch();
        let guard = self.reply_lock.clone().try_lock_owned().ok()?;
        (!self.is_speaking()).then_some(VoiceTurn { _guard: guard, epoch })
    }

    /// No synthesis or playback waits on the microphone path.
    pub(crate) fn acknowledge_command(
        self: &Arc<Self>,
        turn: VoiceTurn,
        session: Arc<BeniClientSession>,
        language: ConversationLanguage,
    ) -> Option<&'static str> {
        let mut cancellation = self.cancel_signal.subscribe();
        let epoch = turn.epoch;
        if self.epoch() != epoch || self.is_speaking() || self.volume_pct() == 0 {
            return None;
        }
        self.warm_receipts(language);
        let (label, pcm) = self.receipts.next(language)?;
        let audio = self.clone();
        tokio::spawn(async move {
            let _turn = turn;
            // Use the regular volume, echo reference and stop checks, without
            // recording the preset as part of the model's spoken answer.
            tokio::select! {
                biased;
                _ = cancellation.changed() => {}
                result = audio.play_pcm_ex(&session, &pcm, label, None, true, epoch) => {
                    if let Err(err) = result {
                        warn!("Voice acknowledgment skipped: {err:#}");
                    }
                }
            }
        });
        Some(label)
    }

    /// Volume-compensated speech energy envelope in `0.0..=1.0` so speaking light cues and
    /// gentle head sway stay lively and smooth even at low speaker volume (e.g. 15–25%).
    pub async fn voice_envelope(&self) -> f32 {
        if !self.speaking.load(Ordering::Relaxed) {
            return 0.0;
        }
        let rms = *self.last_rms.read().await;
        let gain = self.volume_gain().max(0.03);
        let pre_gain_rms = rms / gain;
        (pre_gain_rms * 4.2).clamp(0.0, 1.0)
    }

    pub fn speaking_or_recently_spoke(&self, tail_ms: u64) -> bool {
        if self.speaking.load(Ordering::Relaxed) {
            return true;
        }
        let ended = self.last_speaking_end_ms.load(Ordering::Relaxed);
        if ended == 0 {
            return false;
        }
        let now = chrono::Utc::now().timestamp_millis() as u64;
        now.saturating_sub(ended) <= tail_ms
    }

    pub fn clear_recent_speaking(&self) {
        self.last_speaking_end_ms.store(0, Ordering::Relaxed);
    }

    pub async fn has_active_stream(&self) -> bool {
        self.stream.lock().await.is_some()
    }

    fn mark_speaking_ended(&self) {
        self.speaking.store(false, Ordering::Relaxed);
        self.last_speaking_end_ms
            .store(chrono::Utc::now().timestamp_millis() as u64, Ordering::Relaxed);
    }

    fn next_audio_seq_and_ts(&self) -> (u32, u32) {
        let seq = self.seq_audio.fetch_add(1, Ordering::Relaxed);
        let ts = self
            .audio_ts_ms
            .fetch_add(u32::from(OPUS_FRAME_MS), Ordering::Relaxed);
        (seq, ts)
    }

    pub async fn status(&self) -> AudioLeaseStatus {
        AudioLeaseStatus {
            call_open: self.call_open.load(Ordering::Relaxed),
            speaking: self.speaking.load(Ordering::Relaxed),
            frames_sent: self.frames_sent.load(Ordering::Relaxed),
            last_rms: *self.last_rms.read().await,
            speaker_volume: self.volume_pct(),
            tts_provider: self.last_provider.read().await.clone(),
            current_text: self.current_text.read().await.clone(),
            spoken_text: self.spoken_text.read().await.clone(),
        }
    }

    /// Pre-warm or open the Beni real-time audio session (`op_req(0)`).
    pub async fn ensure_call_open(&self, session: &BeniClientSession) -> Result<u64> {
        let _lease = self.lease_lock.lock().await;
        *self.last_activity.lock().await = Instant::now();
        if self.call_open.load(Ordering::Relaxed) {
            return Ok(0);
        }
        let t0 = Instant::now();
        let rsp = session
            .call_rpc("/cmd/audio/op_req", &json!({ "operation_type": 0 }), None)
            .await?;
        let ret = rsp.data.get("ret_code").and_then(|v| v.as_u64()).unwrap_or(1);
        if ret != 0 {
            bail!("Beni audio op_req(0) failed with ret_code={ret}");
        }
        *self.tap.lock().unwrap() = Some((opus::Decoder::new(48000, Channels::Mono)?, Default::default()));
        self.audio_ts_ms.store(0, Ordering::Relaxed);
        self.call_open.store(true, Ordering::Relaxed);
        let ms = t0.elapsed().as_millis() as u64;
        info!("Beni audio call opened (`op_req(0)`) in {ms}ms");
        Ok(ms)
    }

    pub async fn close_call(&self, session: Option<&BeniClientSession>) {
        let _lease = self.lease_lock.lock().await;
        if !self.call_open.swap(false, Ordering::Relaxed) {
            return;
        }
        *self.tap.lock().unwrap() = None;
        self.audio_ts_ms.store(0, Ordering::Relaxed);
        if let Some(sess) = session {
            let _ = sess
                .call_rpc(
                    "/cmd/audio/op_req",
                    &json!({ "operation_type": 1 }),
                    Some(Duration::from_secs(2)),
                )
                .await;
            debug!("Beni audio call closed (`op_req(1)`)");
        }
    }

    pub async fn check_idle_timeout(&self, session: Option<&BeniClientSession>) {
        if !self.call_open.load(Ordering::Relaxed) || self.speaking.load(Ordering::Relaxed) {
            return;
        }
        let idle_secs = self.config.read().await.idle_close_secs;
        let elapsed = self.last_activity.lock().await.elapsed().as_secs();
        if elapsed >= idle_secs {
            self.close_call(session).await;
        }
    }

    pub fn reset_for_disconnect(&self) {
        self.invalidate_playback();
        self.call_open.store(false, Ordering::Relaxed);
        self.speaking.store(false, Ordering::Relaxed);
    }

    /// Play a complete PCM buffer paced strictly at 20 ms/frame. Returns true if completed without cancel.
    pub async fn play_pcm(
        &self,
        session: &BeniClientSession,
        pcm: &[i16],
        label: &str,
        on_rms: Option<Arc<dyn Fn(f32) + Send + Sync>>,
    ) -> Result<bool> {
        self.play_pcm_ex(session, pcm, label, on_rms, true, self.epoch())
            .await
    }

    /// Play a short cached 24 kHz wake acknowledgment (e.g. "在") WITHOUT toggling `speaking` or
    /// the post-speech echo-guard mute window so the user can speak their command immediately!
    pub async fn play_pcm24k_wake_ack(
        &self,
        session: &BeniClientSession,
        pcm_24k_le: &[u8],
        label: &str,
    ) -> Result<bool> {
        let epoch = self.epoch();
        if pcm_24k_le.len() < 2 {
            return Ok(true);
        }
        let mut prev = None;
        let pcm48 = upsample_24k_to_48k_i16(pcm_24k_le, &mut prev);
        self.play_pcm_ex(session, &pcm48, label, None, false, epoch).await
    }

    async fn play_pcm_ex(
        &self,
        session: &BeniClientSession,
        pcm: &[i16],
        label: &str,
        on_rms: Option<Arc<dyn Fn(f32) + Send + Sync>>,
        mark_speaking: bool,
        epoch: u64,
    ) -> Result<bool> {
        let _guard = self.playback_lock.lock().await;
        if self.epoch() != epoch {
            return Ok(false);
        }
        let bitrate = self.config.read().await.bitrate_bps;
        let mut enc = Encoder::new(OPUS_SAMPLE_RATE, Channels::Mono, Application::Voip)
            .map_err(|e| anyhow!("Failed to create libopus encoder: {e}"))?;
        let _ = enc.set_bitrate(Bitrate::Bits(bitrate));
        self.ensure_call_open(session).await?;
        if self.epoch() != epoch {
            return Ok(false);
        }

        // Release the mic on transport/encoder errors as well as natural completion.
        struct Speaking<'a>(&'a AudioEngine);
        impl Drop for Speaking<'_> {
            fn drop(&mut self) {
                self.0.mark_speaking_ended();
            }
        }
        let _speaking = mark_speaking.then(|| {
            self.speaking.store(true, Ordering::Relaxed);
            Speaking(self)
        });
        *self.current_text.write().await = label.to_string();

        let t0 = Instant::now();
        let mut completed = true;
        let mut frame_pcm = [0i16; OPUS_FRAME_SAMPLES];
        let mut out_buf = vec![0u8; OPUS_MAX_FRAME_BYTES];
        for (idx, chunk) in pcm.chunks(OPUS_FRAME_SAMPLES).enumerate() {
            if self.epoch() != epoch {
                completed = false;
                break;
            }
            let target = t0 + Duration::from_millis((idx as u64) * (OPUS_FRAME_MS as u64));
            let now = Instant::now();
            if target > now {
                tokio::time::sleep(target - now).await;
            }
            if self.epoch() != epoch {
                completed = false;
                break;
            }
            // Apply live speaker volume per 20 ms frame so slider edits take effect instantaneously mid-sentence!
            let gain = self.volume_gain();
            frame_pcm.fill(0);
            let mut sum_sq = 0.0f64;
            for (i, &s) in chunk.iter().enumerate() {
                let limited = apply_volume_soft_limit(s, gain);
                frame_pcm[i] = limited;
                let norm = limited as f64 / 32768.0;
                sum_sq += norm * norm;
            }
            let rms = (sum_sq / OPUS_FRAME_SAMPLES as f64).sqrt() as f32;
            let len = enc
                .encode(&frame_pcm, &mut out_buf)
                .map_err(|e| anyhow!("libopus encode error: {e}"))?;
            if len == 0 || len > OPUS_MAX_FRAME_BYTES {
                bail!("Opus frame length out of bounds: {len}");
            }
            let opus_bytes = &out_buf[..len];
            self.publish_opus_frame(session, opus_bytes).await?;
            self.frames_sent.fetch_add(1, Ordering::Relaxed);
            *self.last_rms.write().await = rms;
            *self.last_activity.lock().await = Instant::now();
            if let Some(cb) = &on_rms {
                cb(rms);
            }
        }

        // Send 2 silent Opus frames (40ms) so Beni's decoder exits cleanly with zero pop/buzz
        if let Ok(mut silent_enc) = Encoder::new(OPUS_SAMPLE_RATE, Channels::Mono, Application::Voip) {
            let _ = silent_enc.set_bitrate(Bitrate::Bits(bitrate));
            let zeros = [0i16; OPUS_FRAME_SAMPLES];
            let mut out_buf = vec![0u8; OPUS_MAX_FRAME_BYTES];
            if let Ok(len) = silent_enc.encode(&zeros, &mut out_buf) {
                for _ in 0..2 {
                    tokio::time::sleep(Duration::from_millis(OPUS_FRAME_MS as u64)).await;
                    let _ = self.publish_opus_frame(session, &out_buf[..len]).await;
                    self.frames_sent.fetch_add(1, Ordering::Relaxed);
                }
            }
        }

        *self.last_rms.write().await = 0.0;
        Ok(completed)
    }

    /// Play a complete 24 kHz mono s16le PCM byte buffer (e.g., from Qwen Realtime Omni) on Beni's speaker.
    pub async fn play_pcm24k_bytes(
        &self,
        session: &BeniClientSession,
        pcm_24k_le: &[u8],
        label: &str,
        provider_label: &str,
    ) -> Result<bool> {
        self.play_pcm24k_at(session, pcm_24k_le, label, provider_label, self.epoch())
            .await
    }

    pub(crate) async fn play_pcm24k_at(
        &self,
        session: &BeniClientSession,
        pcm_24k_le: &[u8],
        label: &str,
        provider_label: &str,
        epoch: u64,
    ) -> Result<bool> {
        *self.last_provider.write().await = provider_label.to_string();
        if pcm_24k_le.len() < 2 {
            return Ok(true);
        }
        let mut prev = None;
        let pcm48 = upsample_24k_to_48k_i16(pcm_24k_le, &mut prev);
        let ok = self
            .play_pcm_ex(session, &pcm48, label, None, true, epoch)
            .await?;
        if ok {
            *self.spoken_text.write().await = label.to_string();
        }
        Ok(ok)
    }

    pub(crate) async fn play_pcm48k_at(
        &self,
        session: &BeniClientSession,
        pcm: &[i16],
        label: &str,
        provider_label: &str,
        on_rms: Option<Arc<dyn Fn(f32) + Send + Sync>>,
        epoch: u64,
    ) -> Result<bool> {
        *self.last_provider.write().await = provider_label.to_string();
        if pcm.is_empty() {
            return Ok(true);
        }
        let ok = self
            .play_pcm_ex(session, pcm, label, on_rms, true, epoch)
            .await?;
        if ok {
            *self.spoken_text.write().await = label.to_string();
        }
        Ok(ok)
    }

    /// Stream live 24 kHz mono s16le PCM chunks (e.g., `response.audio.delta` from `qwen3.8-omni-flash-realtime`
    /// or binary frames from DeepSeek `/v1/tools/tts` WebSocket) directly into Beni's onboard speaker in real time
    /// (zero ffmpeg subprocess, cubic 2x upsampling, 80 ms jitter pre-buffer, monotonic Opus timestamps,
    /// and click-free fade-out silence tail).
    pub fn start_realtime_pcm24k_playback(
        self: &Arc<Self>,
        session: Arc<BeniClientSession>,
        provider_label: String,
    ) -> RealtimePcmStreamHandle {
        // Preempt any older still-playing speech cleanly so the Agent's new reply takes over immediately
        self.invalidate_playback();
        let epoch = self.epoch();
        self.start_realtime_pcm24k_playback_at(session, provider_label, epoch)
    }

    /// Epoch-preserving variant of `start_realtime_pcm24k_playback` for multi-sentence streaming turns
    /// (e.g. DeepSeek WS TTS inside `begin_stream_with_completion`) so starting sentence N does NOT
    /// invalidate the outer turn's `epoch` while barge-in cancellation still aborts immediately.
    pub(crate) fn start_realtime_pcm24k_playback_at(
        self: &Arc<Self>,
        session: Arc<BeniClientSession>,
        provider_label: String,
        epoch: u64,
    ) -> RealtimePcmStreamHandle {
        const PREBUFFER_SAMPLES: usize = OPUS_FRAME_SAMPLES * 4; // 80 ms low-latency anti-jitter cushion

        let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let engine = self.clone();

        let mut cancellation = self.cancel_signal.subscribe();
        let done = tokio::spawn(async move {
            let _guard = engine.playback_lock.lock().await;
            if engine.epoch() != epoch {
                return;
            }
            let bitrate = engine.config.read().await.bitrate_bps;
            let mut enc = match Encoder::new(OPUS_SAMPLE_RATE, Channels::Mono, Application::Voip) {
                Ok(mut e) => {
                    let _ = e.set_bitrate(Bitrate::Bits(bitrate));
                    e
                }
                Err(e) => {
                    warn!("Failed to create streaming libopus encoder: {e}");
                    return;
                }
            };

            let mut call_opened = false;
            let mut started_tx = false;
            let mut resampler = Resampler24To48::default();
            let mut pending_byte: Option<u8> = None;
            let mut pcm48_buf: Vec<i16> = Vec::with_capacity(OPUS_FRAME_SAMPLES * 12);
            let mut out_buf = vec![0u8; OPUS_MAX_FRAME_BYTES];
            let mut frame_pcm = [0i16; OPUS_FRAME_SAMPLES];
            let mut frame_idx: u64 = 0;
            let mut stream_t0: Option<Instant> = None;


            *engine.last_provider.write().await = provider_label;

            // Helper closure-style macro/block to send one encoded 20ms Opus frame at strict pacing
            let send_opus_frame = |engine: &Arc<AudioEngine>,
                                   session: &Arc<BeniClientSession>,
                                   enc: &mut Encoder,
                                   pcm: &[i16; OPUS_FRAME_SAMPLES],
                                   out_buf: &mut [u8],
                                   stream_t0: &mut Option<Instant>,
                                   frame_idx: &mut u64| {
                let gain = engine.volume_gain();
                let mut scaled_pcm = [0i16; OPUS_FRAME_SAMPLES];
                let mut sum_sq = 0.0f64;
                for (i, &s) in pcm.iter().enumerate() {
                    let limited = apply_volume_soft_limit(s, gain);
                    scaled_pcm[i] = limited;
                    let norm = limited as f64 / 32768.0;
                    sum_sq += norm * norm;
                }
                let rms = (sum_sq / OPUS_FRAME_SAMPLES as f64).sqrt() as f32;
                let encoded_len = match enc.encode(&scaled_pcm, out_buf) {
                    Ok(n) if n > 0 && n <= OPUS_MAX_FRAME_BYTES => n,
                    Ok(_) => return None,
                    Err(e) => {
                        warn!("Streaming libopus encode error: {e}");
                        return None;
                    }
                };
                let opus_slice = out_buf[..encoded_len].to_vec();
                let target_sleep = if let Some(t0) = *stream_t0 {
                    let target = t0 + Duration::from_millis((*frame_idx) * (OPUS_FRAME_MS as u64));
                    let now = Instant::now();
                    if target > now {
                        Some(target - now)
                    } else {
                        if now.duration_since(target) > Duration::from_millis(120) {
                            *stream_t0 = Some(now - Duration::from_millis((*frame_idx) * (OPUS_FRAME_MS as u64)));
                        }
                        None
                    }
                } else {
                    *stream_t0 = Some(Instant::now());
                    None
                };
                *frame_idx += 1;
                Some((target_sleep, opus_slice, rms, session.clone()))
            };

            let mut cancelled = false;
            loop {
                let chunk=tokio::select!{ biased;
                    _=cancellation.changed()=>{cancelled=true;break;},
                    item=rx.recv()=>match item{Some(chunk)=>chunk,None=>break},
                };
                if engine.epoch() != epoch {
                    cancelled = true;
                    break;
                }
                if chunk.is_empty() {
                    continue;
                }

                // Stitch any odd trailing byte from previous WebSocket audio delta
                let mut aligned = Vec::with_capacity(chunk.len() + 1);
                if let Some(b) = pending_byte.take() {
                    aligned.push(b);
                }
                aligned.extend_from_slice(&chunk);
                if aligned.len() % 2 == 1 {
                    pending_byte = aligned.pop();
                }

                let upsampled = resampler.push_bytes(&aligned);
                pcm48_buf.extend_from_slice(&upsampled);

                // Wait for 120ms pre-buffer before starting real-time playback so jitter never causes crackle!
                if !started_tx {
                    if pcm48_buf.len() < PREBUFFER_SAMPLES {
                        continue;
                    }
                    if let Err(e) = engine.ensure_call_open(&session).await {
                        warn!("Realtime Omni playback failed to open Beni audio call: {e}");
                        break;
                    }
                    call_opened = true;
                    started_tx = true;
                    engine.speaking.store(true, Ordering::Relaxed);
                    stream_t0 = Some(Instant::now());
                }

                while pcm48_buf.len() >= OPUS_FRAME_SAMPLES {
                    if engine.epoch() != epoch {
                        cancelled = true;
                        break;
                    }
                    for (i, dst) in frame_pcm.iter_mut().enumerate() {
                        *dst = soft_limit_i16(pcm48_buf[i]);
                    }
                    pcm48_buf.drain(..OPUS_FRAME_SAMPLES);
                    if let Some((sleep_dur, payload, rms, sess_c)) = send_opus_frame(
                        &engine,
                        &session,
                        &mut enc,
                        &frame_pcm,
                        &mut out_buf,
                        &mut stream_t0,
                        &mut frame_idx,
                    ) {
                        if let Some(d) = sleep_dur {
                            tokio::time::sleep(d).await;
                        }
                        if engine.epoch() != epoch {
                            cancelled = true;
                            break;
                        }
                        if let Err(e) = engine.publish_opus_frame(&sess_c, &payload).await {
                            warn!("Streaming playback_data publish error: {e}");
                            cancelled = true;
                            break;
                        }
                        engine.frames_sent.fetch_add(1, Ordering::Relaxed);
                        *engine.last_rms.write().await = rms;
                        *engine.last_activity.lock().await = Instant::now();
                    }
                }
                if cancelled {
                    break;
                }
            }

            // Flush resampler tail & any pre-buffered short utterance if not cancelled
            if !cancelled && engine.epoch() == epoch {
                pcm48_buf.extend_from_slice(&resampler.flush());
                if !pcm48_buf.is_empty() && !call_opened {
                    if engine.ensure_call_open(&session).await.is_ok() {
                        call_opened = true;
                        engine.speaking.store(true, Ordering::Relaxed);
                        stream_t0 = Some(Instant::now());
                    }
                }
                if call_opened {
                    // Apply gentle 10 ms fade-out on the very last samples so stop is 100% click-free
                    let fade_len = pcm48_buf.len().min(480);
                    let fade_start = pcm48_buf.len().saturating_sub(fade_len);
                    for i in 0..fade_len {
                        let gain = (fade_len - i) as f32 / (fade_len as f32);
                        pcm48_buf[fade_start + i] = ((pcm48_buf[fade_start + i] as f32) * gain).round() as i16;
                    }
                    while !pcm48_buf.is_empty() && engine.epoch() == epoch {
                        frame_pcm.fill(0);
                        let take = pcm48_buf.len().min(OPUS_FRAME_SAMPLES);
                        for i in 0..take {
                            frame_pcm[i] = soft_limit_i16(pcm48_buf[i]);
                        }
                        pcm48_buf.drain(..take);
                        if let Some((sleep_dur, payload, rms, sess_c)) = send_opus_frame(
                            &engine,
                            &session,
                            &mut enc,
                            &frame_pcm,
                            &mut out_buf,
                            &mut stream_t0,
                            &mut frame_idx,
                        ) {
                            if let Some(d) = sleep_dur {
                                tokio::time::sleep(d).await;
                            }
                            if engine.epoch() != epoch {
                                break;
                            }
                            if engine.publish_opus_frame(&sess_c, &payload).await.is_err() {
                                break;
                            }
                            engine.frames_sent.fetch_add(1, Ordering::Relaxed);
                            *engine.last_rms.write().await = rms;
                            *engine.last_activity.lock().await = Instant::now();
                        }
                    }
                }
            }

            // Always send 3 trailing silent Opus frames (60 ms) on normal end OR cancel so Beni's speaker
            // decoder flushes cleanly to silence with zero static/PLC crackle ("滋滋声")!
            if call_opened {
                frame_pcm.fill(0);
                for _ in 0..3 {
                    if let Some((sleep_dur, payload, _, sess_c)) = send_opus_frame(
                        &engine,
                        &session,
                        &mut enc,
                        &frame_pcm,
                        &mut out_buf,
                        &mut stream_t0,
                        &mut frame_idx,
                    ) {
                        if let Some(d) = sleep_dur {
                            tokio::time::sleep(d).await;
                        }
                        let _ = engine.publish_opus_frame(&sess_c, &payload).await;
                        engine.frames_sent.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }

            engine.mark_speaking_ended();
            *engine.last_rms.write().await = 0.0;
        });

        RealtimePcmStreamHandle { tx, done }
    }

    /// Update spoken/current text telemetry from streaming Omni transcripts.
    pub async fn note_stream_transcript(&self, text: &str) {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            *self.current_text.write().await = trimmed.to_string();
            *self.spoken_text.write().await = trimmed.to_string();
        }
    }

    async fn local_speech_config(
        &self,
        voice_hint: Option<&str>,
        reply_language: Option<ConversationLanguage>,
    ) -> TtsConfig {
        let mut config = self.config.read().await.clone();
        if let Some(language) = reply_language {
            config.language = language;
        } else if let Some(omni) = self.omni.read().await.as_ref() {
            config.language = omni.conversation_language().await;
        }
        if config.language == ConversationLanguage::En {
            config.macos_voice = std::env::var("BENI_MACOS_ENGLISH_VOICE").unwrap_or_else(|_| "Samantha".into());
        } else if let Some(voice) = voice_hint {
            config.macos_voice = voice.to_string();
        }
        config
    }

    /// Synthesize text strictly via platform-native offline TTS (Apple Gryphon Neural on macOS/iOS App,
    /// macOS `say` / Linux `espeak-ng` on CLI, or deterministic tone in headless test environments).
    pub async fn synthesize_system_only(
        &self,
        text: &str,
        voice_hint: Option<&str>,
    ) -> Result<(Vec<i16>, String)> {
        self.synthesize_system_in_language(text, voice_hint, None).await
    }

    pub(crate) async fn synthesize_system_in_language(
        &self,
        text: &str,
        voice_hint: Option<&str>,
        reply_language: Option<ConversationLanguage>,
    ) -> Result<(Vec<i16>, String)> {
        let clean = text.trim();
        if clean.is_empty() {
            return Ok((Vec::new(), "empty".into()));
        }
        let hint = voice_hint.map(str::trim).filter(|s| !s.is_empty());
        let sys_tts = self.system_tts.read().await.clone();
        if let Some(sys) = sys_tts {
            let pcm = sys.synthesize_pcm48k_in_language(clean, hint, reply_language).await?;
            let voice_label = if let Some(h) = hint {
                format!("{}({h})", sys.label())
            } else if let Some(info) = self.system_tts_voice_info.read().await.as_ref() {
                format!("{}({})", sys.label(), info.name)
            } else {
                sys.label().to_string()
            };
            return Ok((pcm, voice_label));
        }
        let mut cfg = self.local_speech_config(hint, reply_language).await;
        #[cfg(all(target_os = "macos", feature = "desktop-tts"))]
        {
            cfg.provider = "macos_say".into();
        }
        #[cfg(all(target_os = "linux", feature = "desktop-tts"))]
        {
            cfg.provider = "espeak".into();
        }
        #[cfg(all(target_os = "windows", feature = "desktop-tts"))]
        {
            cfg.provider = "windows_sapi".into();
        }
        #[cfg(not(all(feature = "desktop-tts", any(target_os = "macos", target_os = "linux", target_os = "windows"))))]
        {
            cfg.provider = "tone".into();
        }
        synthesize_text_to_pcm(clean, &cfg).await
    }

    /// Synthesize and speak a full text utterance immediately ("说人话").
    pub async fn speak_text(
        &self,
        session: &BeniClientSession,
        text: &str,
        on_rms: Option<Arc<dyn Fn(f32) + Send + Sync>>,
    ) -> Result<(String, bool)> {
        self.speak_at(session, text, on_rms, self.epoch()).await
    }

    pub(crate) async fn speak_at(
        &self,
        session: &BeniClientSession,
        text: &str,
        on_rms: Option<Arc<dyn Fn(f32) + Send + Sync>>,
        epoch: u64,
    ) -> Result<(String, bool)> {
        self.speak_at_with_options(session, text, None, None, None, on_rms, epoch)
            .await
    }

    pub(crate) async fn speak_at_with_options(
        &self,
        session: &BeniClientSession,
        text: &str,
        voice_hint: Option<&str>,
        provider_override: Option<&str>,
        reply_language: Option<ConversationLanguage>,
        on_rms: Option<Arc<dyn Fn(f32) + Send + Sync>>,
        epoch: u64,
    ) -> Result<(String, bool)> {
        let hint = voice_hint.map(str::trim).filter(|s| !s.is_empty());
        let mut cfg = self.local_speech_config(hint, reply_language).await;
        if let Some(p) = provider_override.map(str::trim).filter(|s| !s.is_empty()) {
            cfg.provider = p.to_string();
        }
        let sys_tts = self.system_tts.read().await.clone();
        let prefer_sys = self.use_system_tts() || cfg.provider == "system";
        let (pcm, provider) = if let Some(ref sys) = sys_tts {
            if prefer_sys || cfg.provider == "auto" {
                match sys.synthesize_pcm48k_in_language(text, hint, Some(cfg.language)).await {
                    Ok(pcm) if !pcm.is_empty() => {
                        let label = if let Some(h) = hint {
                            format!("{}({h})", sys.label())
                        } else if let Some(info) = self.system_tts_voice_info.read().await.as_ref() {
                            format!("{}({})", sys.label(), info.name)
                        } else {
                            sys.label().to_string()
                        };
                        (pcm, label)
                    }
                    Ok(_) => synthesize_text_to_pcm(text, &cfg).await?,
                    Err(e) if !prefer_sys => {
                        warn!("System offline TTS failed, falling back: {e:#}");
                        synthesize_text_to_pcm(text, &cfg).await?
                    }
                    Err(e) => return Err(e),
                }
            } else {
                synthesize_text_to_pcm(text, &cfg).await?
            }
        } else {
            synthesize_text_to_pcm(text, &cfg).await?
        };
        *self.last_provider.write().await = provider;
        if pcm.is_empty() {
            return Ok((String::new(), true));
        }
        let completed = self.play_pcm_ex(session, &pcm, text, on_rms, true, epoch).await?;
        if completed {
            *self.spoken_text.write().await = text.to_string();
        }
        Ok((self.spoken_text.read().await.clone(), completed))
    }

    /// Begin a streaming speech turn (`BodyClient.speech.begin`) receiving incremental text deltas from DSH.
    pub async fn begin_stream(
        self: &Arc<Self>,
        session: Option<Arc<BeniClientSession>>,
        on_rms: Option<Arc<dyn Fn(f32) + Send + Sync>>,
    ) -> String {
        self.begin_stream_with_completion(session, on_rms, None).await
    }

    pub async fn begin_stream_with_completion(
        self: &Arc<Self>,
        session: Option<Arc<BeniClientSession>>,
        on_rms: Option<Arc<dyn Fn(f32) + Send + Sync>>,
        on_complete: Option<Arc<dyn Fn(String) + Send + Sync>>,
    ) -> String {
        self.begin_reply_stream(session, on_rms, on_complete, None).await
    }

    pub(crate) async fn begin_reply_stream(
        self: &Arc<Self>,
        session: Option<Arc<BeniClientSession>>,
        on_rms: Option<Arc<dyn Fn(f32) + Send + Sync>>,
        on_complete: Option<Arc<dyn Fn(String) + Send + Sync>>,
        reply_language: Option<ConversationLanguage>,
    ) -> String {
        // A fast first token is not an interruption. Buffer the model's text
        // immediately, but let a confirmation or previous answer finish first.
        let mut cancellation = self.cancel_signal.subscribe();
        let epoch = self.epoch();
        let reserved = self.reply_lock.clone().try_lock_owned().ok();
        let stream_id = format!("sp-{}", uuid::Uuid::new_v4().simple());
        let (tx, mut rx) = mpsc::channel::<String>(64);
        {
            let mut stream = self.stream.lock().await;
            if self.epoch() != epoch {
                return stream_id;
            }
            *stream = Some(SpeechStream {
                id: stream_id.clone(),
                pending: String::new(),
                tx,
                epoch,
            });
        }

        let engine = self.clone();
        tokio::spawn(async move {
            let _turn = match reserved {
                Some(guard) => guard,
                None => engine.reply_lock.clone().lock_owned().await,
            };
            if engine.epoch() != epoch {
                return;
            }
            engine.spoken_text.write().await.clear();
            engine.current_text.write().await.clear();
            let mut spoke_any = false;
            let mut spoken_accum = String::new();
            let mut in_reference_footer = false;
            while let Some(raw_sentence) = tokio::select! {
                sentence = rx.recv() => sentence,
                _ = cancellation.changed() => None,
            } {
                if engine.epoch() != epoch {
                    break;
                }
                if in_reference_footer {
                    continue;
                }
                let (sentence, hit_footer) = sanitize_sentence_for_tts(&raw_sentence);
                if hit_footer {
                    in_reference_footer = true;
                }
                if sentence.is_empty() {
                    continue;
                }
                let omni_opt = engine.omni.read().await.clone();
                // Deduplicate: if `omni_direct` ALREADY streamed native voice for this turn, skip redundant TTS!
                if let Some(ref omni) = omni_opt {
                    if omni.native_audio_active_within(8_000) {
                        continue;
                    }
                    let cfg = omni.snapshot_config().await;
                    if !cfg.speak_to_beni {
                        continue;
                    }
                }

                let ok = if let Some(ref s) = session {
                    // Stop must also release the microphone if a speech provider
                    // is still synthesizing and has not sent a single frame.
                    let playback = async {
                        let mut handled = None;
                        let mut system_voice_hint: Option<String> = None;
                        if let Some(ref omni) = omni_opt {
                            let cfg = omni.snapshot_config().await;
                            if !cfg.system_tts_voice.trim().is_empty() {
                                system_voice_hint = Some(cfg.system_tts_voice.clone());
                            }
                            let provider = cfg.tts_provider.as_str();
                            if provider == "deepseek" {
                                // DeepSeek speaks the text in the requested language using
                                // the selected voice. Keep the same locale for local fallback.
                                match omni
                                    .stream_deepseek_tts_to_audio(&engine, s, &sentence, None, epoch)
                                    .await
                                {
                                    Ok(done) => handled = Some(done),
                                    Err(e) => {
                                        warn!("DeepSeek TTS failed, falling back to system offline TTS: {e:#}");
                                    }
                                }
                            } else if provider != "system" {
                                match omni.synthesize_provider_tts(&sentence, Some(provider), None).await {
                                    Ok(SynthesizedTts::Pcm24k { bytes, label }) if bytes.len() >= 2 => {
                                        match engine.play_pcm24k_at(s, &bytes, &sentence, &label, epoch).await {
                                            Ok(done) => handled = Some(done),
                                            Err(e) => {
                                                warn!("Cloud TTS ({provider}) playback failed: {e}");
                                                handled = Some(false);
                                            }
                                        }
                                    }
                                    Ok(SynthesizedTts::Pcm48k { samples, label }) if !samples.is_empty() => {
                                        match engine
                                            .play_pcm48k_at(s, &samples, &sentence, &label, on_rms.clone(), epoch)
                                            .await
                                        {
                                            Ok(done) => handled = Some(done),
                                            Err(e) => {
                                                warn!("Cloud TTS ({provider}) PCM48k playback failed: {e}");
                                                handled = Some(false);
                                            }
                                        }
                                    }
                                    Ok(SynthesizedTts::UseSystem { voice_hint }) => {
                                        if voice_hint.is_some() {
                                            system_voice_hint = voice_hint;
                                        }
                                    }
                                    Ok(_) => {}
                                    Err(e) => {
                                        warn!(
                                            "Cloud TTS ({provider}) synthesis failed, falling back to system offline TTS: {e:#}"
                                        );
                                    }
                                }
                            }
                        }
                        match handled {
                            Some(done) => done,
                            None => match engine
                                .speak_at_with_options(
                                    s,
                                    &sentence,
                                    system_voice_hint.as_deref(),
                                    Some("system"),
                                    reply_language,
                                    on_rms.clone(),
                                    epoch,
                                )
                                .await
                            {
                                Ok((_, done)) => done,
                                Err(e) => {
                                    warn!("Streaming TTS playback error: {e}");
                                    false
                                }
                            },
                        }
                    };
                    tokio::select! {
                        biased;
                        _ = cancellation.changed() => break,
                        completed = playback => completed,
                    }
                } else {
                    // Offline/no-robot simulation pacing
                    engine.speaking.store(true, Ordering::Relaxed);
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    engine.speaking.store(false, Ordering::Relaxed);
                    engine.epoch() == epoch
                };
                if ok {
                    spoke_any = true;
                    if !spoken_accum.is_empty() {
                        spoken_accum.push(' ');
                    }
                    spoken_accum.push_str(&sentence);
                    *engine.spoken_text.write().await = spoken_accum.clone();
                } else {
                    // Record partial sentence marker on barge-in interruption
                    if !spoken_accum.is_empty() {
                        spoken_accum.push(' ');
                    }
                    let partial: String = sentence.chars().take(sentence.chars().count() / 2 + 1).collect();
                    spoken_accum.push_str(&partial);
                    *engine.spoken_text.write().await = spoken_accum.clone();
                    break;
                }
            }
            if let Some(cb) = on_complete {
                let final_spoken = if spoke_any { spoken_accum } else { String::new() };
                cb(final_spoken);
            }
        });
        stream_id
    }

    pub async fn push_stream_delta(&self, stream_id: &str, text_delta: &str) -> Result<()> {
        let (sentences, tx) = {
            let mut stream = self.stream.lock().await;
            let active = stream
                .as_mut()
                .ok_or_else(|| anyhow!("No active speech stream"))?;
            if active.id != stream_id || active.epoch != self.epoch() {
                bail!("Speech stream mismatch");
            }
            active.pending.push_str(text_delta);
            (
                drain_complete_sentences(&mut active.pending, 6),
                active.tx.clone(),
            )
        };
        for sentence in sentences {
            let _ = tx.send(sentence).await;
        }
        Ok(())
    }

    pub async fn end_stream(&self, stream_id: &str) -> Result<String> {
        let active = {
            let mut stream = self.stream.lock().await;
            if stream.as_ref().is_some_and(|s| s.id == stream_id) {
                stream.take()
            } else {
                None
            }
        };
        if let Some(s) = active {
            let remainder = s.pending.trim();
            if !remainder.is_empty() {
                let _ = s.tx.send(remainder.to_owned()).await;
            }
        }
        Ok(self.spoken_text.read().await.clone())
    }

    /// Instant barge-in cancellation returning exact `spokenText` for DSH session truncation writeback!
    pub async fn cancel(&self, close_call_session: Option<&BeniClientSession>) -> String {
        {
            let mut stream = self.stream.lock().await;
            self.invalidate_playback();
            stream.take();
        }
        self.mark_speaking_ended();
        if let Some(s) = close_call_session {
            self.close_call(Some(s)).await;
        }
        self.spoken_text.read().await.clone()
    }
}

/// Strip trailing web-search reference footers (`参考：...`, `来源：...`, `Sources:...`),
/// Markdown links (`[title](https://...)` -> `title`), raw URLs, and formatting symbols
/// so Beni's speaker only reads natural spoken words.
pub fn sanitize_sentence_for_tts(raw: &str) -> (String, bool) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (String::new(), false);
    }
    let upper = trimmed.to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "[CONTINUE]" | "[[CONTINUE]]" | "[SILENT]" | "[[SILENT]]"
    ) {
        return (String::new(), false);
    }
    let lower = trimmed.to_lowercase();
    const FOOTER_PREFIXES: &[&str] = &[
        "参考：", "参考:", "参考来源：", "参考来源:", "参考资料：", "参考资料:",
        "来源：", "来源:", "信息来源：", "信息来源:", "sources:", "references:", "reference:",
    ];
    let stripped_lead = lower.trim_start_matches(|c: char| matches!(c, '*' | '#' | '-' | '>' | ' ' | '\t'));
    if FOOTER_PREFIXES.iter().any(|p| stripped_lead.starts_with(p)) {
        return (String::new(), true);
    }
    // Truncate inline reference footers if attached on the same line (e.g. "...。 参考：[...](...)")
    let mut hit_footer = false;
    let mut work = trimmed.to_string();
    for marker in ["参考：", "参考:", "参考来源：", "参考资料：", "Sources:", "References:"] {
        if let Some(pos) = work.find(marker) {
            work.truncate(pos);
            hit_footer = true;
            break;
        }
    }
    // Convert Markdown links `[label](http...)` -> `label`
    let mut out = String::with_capacity(work.len());
    let mut rest = work.as_str();
    while let Some(open_b) = rest.find('[') {
        out.push_str(&rest[..open_b]);
        let after_open = &rest[open_b + 1..];
        if let Some(close_b) = after_open.find("](") {
            let label = &after_open[..close_b];
            let after_mid = &after_open[close_b + 2..];
            if let Some(close_p) = after_mid.find(')') {
                let url = after_mid[..close_p].trim();
                if url.starts_with("http://") || url.starts_with("https://") {
                    out.push_str(label.trim());
                    rest = &after_mid[close_p + 1..];
                    continue;
                }
            }
        }
        out.push('[');
        rest = after_open;
    }
    out.push_str(rest);

    // Strip any bare `http://...` or `https://...` URLs and markdown emphasis markers
    let mut cleaned = String::with_capacity(out.len());
    let mut i = 0;
    let bytes = out.as_bytes();
    while i < bytes.len() {
        if out[i..].starts_with("http://") || out[i..].starts_with("https://") {
            while i < bytes.len() {
                let ch = out[i..].chars().next().unwrap();
                if ch.is_whitespace() || matches!(ch, ')' | '）' | ']' | '】' | '，' | '。' | '、' | ',' | ';') {
                    break;
                }
                i += ch.len_utf8();
            }
            continue;
        }
        let ch = out[i..].chars().next().unwrap();
        if !matches!(ch, '*' | '`' | '#') {
            cleaned.push(ch);
        }
        i += ch.len_utf8();
    }
    let final_text = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    // Skip punctuation-only leftovers
    let has_word = final_text
        .chars()
        .any(|c| c.is_alphanumeric() || ('\u{4e00}'..='\u{9fff}').contains(&c));
    (if has_word { final_text } else { String::new() }, hit_footer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_voice_turn_can_override_the_local_speech_locale_without_changing_the_default() {
        let audio = AudioEngine::new(TtsConfig {
            language: ConversationLanguage::En,
            macos_voice: "Mandarin".into(),
            ..Default::default()
        });
        let mandarin = audio.local_speech_config(None, Some(ConversationLanguage::Zh)).await;
        assert_eq!(mandarin.language, ConversationLanguage::Zh);
        assert_eq!(mandarin.macos_voice, "Mandarin");
        assert_eq!(audio.local_speech_config(None, None).await.language, ConversationLanguage::En);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn native_reply_voice_uses_each_turns_language_and_preserves_the_default() {
        use ConversationLanguage::{En, Zh};
        struct Voice(mpsc::UnboundedSender<Option<ConversationLanguage>>);
        impl SystemTtsProvider for Voice {
            fn synthesize_pcm48k<'a>(
                &'a self,
                _: &'a str,
                _: Option<&'a str>,
            ) -> Pin<Box<dyn Future<Output = Result<Vec<i16>>> + Send + 'a>> {
                panic!("missing per-turn locale");
            }
            fn synthesize_pcm48k_in_language<'a>(
                &'a self,
                _: &'a str,
                _: Option<&'a str>,
                language: Option<ConversationLanguage>,
            ) -> Pin<Box<dyn Future<Output = Result<Vec<i16>>> + Send + 'a>> {
                self.0.send(language).unwrap();
                Box::pin(async { Ok(vec![400; 960]) })
            }
        }
        let robot = crate::mock_robot::RunningMockRobot::spawn(std::net::Ipv4Addr::LOCALHOST, 0)
            .await.unwrap();
        let core = crate::core::BeniCore::new(Default::default());
        core.connect(robot.credentials.clone()).await.unwrap();
        let session = core.current_session().await.unwrap();
        let audio = &core.audio;
        let (tx, mut rx) = mpsc::unbounded_channel();
        audio.attach_system_tts(Some(Arc::new(Voice(tx)))).await;
        for (text, language, expected) in [
            ("你好", Some(Zh), Zh), ("Hello", Some(En), En), ("你好", None, Zh),
        ] {
            audio.speak_at_with_options(
                &session, text, None, Some("system"), language, None, audio.epoch(),
            ).await.unwrap();
            assert_eq!(rx.try_recv().unwrap(), Some(expected));
        }
        core.disconnect().await;
        robot.stop();
    }

    #[tokio::test]
    async fn a_fast_reply_waits_for_the_receipt_and_keeps_the_mic_guard_until_drained() {
        let audio = AudioEngine::new(TtsConfig::default());
        let receipt = audio.reserve_voice_turn().unwrap();
        assert!(audio.reply_in_progress());
        assert!(audio.reserve_voice_turn().is_none());
        let (tx, mut done) = mpsc::unbounded_channel();
        let id = audio.begin_stream_with_completion(
            None, None, Some(Arc::new(move |text| { let _ = tx.send(text); })),
        ).await;
        audio.push_stream_delta(&id, "Here is the answer.").await.unwrap();
        audio.end_stream(&id).await.unwrap();
        assert!(!audio.has_active_stream().await);
        assert_eq!(audio.epoch(), receipt.epoch);
        assert!(done.try_recv().is_err());
        drop(receipt);
        tokio::time::timeout(Duration::from_secs(2), async {
            while !audio.is_speaking() {
                tokio::task::yield_now().await;
            }
            assert!(audio.reserve_voice_turn().is_none());
            assert_eq!(done.recv().await.as_deref(), Some("Here is the answer."));
            while audio.reply_in_progress() {
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        assert!(audio.reserve_voice_turn().is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stop_before_the_speaker_is_available_drops_the_confirmation() {
        struct LocalVoice;
        impl SystemTtsProvider for LocalVoice {
            fn synthesize_pcm48k<'a>(
                &'a self,
                _: &'a str,
                _: Option<&'a str>,
            ) -> Pin<Box<dyn Future<Output = Result<Vec<i16>>> + Send + 'a>> {
                Box::pin(async { Ok(vec![400; 8_000]) })
            }
        }
        let robot = crate::mock_robot::RunningMockRobot::spawn(std::net::Ipv4Addr::LOCALHOST, 0)
            .await.unwrap();
        let core = crate::core::BeniCore::new(Default::default());
        core.connect(robot.credentials.clone()).await.unwrap();
        let session = core.current_session().await.unwrap();
        let audio = &core.audio;
        audio.attach_system_tts(Some(Arc::new(LocalVoice))).await;
        let blocked = audio.playback_lock.lock().await;
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let turn = audio.reserve_voice_turn().unwrap();
                if audio.acknowledge_command(turn, session.clone(), ConversationLanguage::En).is_some() {
                    break;
                }
                tokio::task::yield_now().await;
            }
            assert!(audio.reply_in_progress());
            audio.cancel(None).await;
            while audio.reply_in_progress() {
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        drop(blocked);
        assert_eq!(audio.status().await.frames_sent, 0);
        core.disconnect().await;
        robot.stop();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stop_releases_mic_even_if_the_voice_provider_stalls() {
        struct StalledVoice(Arc<tokio::sync::Notify>);
        impl SystemTtsProvider for StalledVoice {
            fn synthesize_pcm48k<'a>(
                &'a self,
                _: &'a str,
                _: Option<&'a str>,
            ) -> Pin<Box<dyn Future<Output = Result<Vec<i16>>> + Send + 'a>> {
                Box::pin(async move {
                    self.0.notify_one();
                    std::future::pending().await
                })
            }
        }

        let robot = crate::mock_robot::RunningMockRobot::spawn(std::net::Ipv4Addr::LOCALHOST, 0)
            .await.unwrap();
        let core = crate::core::BeniCore::new(Default::default());
        core.connect(robot.credentials.clone()).await.unwrap();
        let audio = &core.audio;
        let started = Arc::new(tokio::sync::Notify::new());
        audio.attach_system_tts(Some(Arc::new(StalledVoice(started.clone())))).await;
        let id = audio.begin_stream(core.current_session().await, None).await;
        audio.push_stream_delta(&id, "This is a test.").await.unwrap();
        audio.end_stream(&id).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), started.notified()).await.unwrap();
        assert!(audio.reply_in_progress());
        audio.cancel(None).await;
        tokio::time::timeout(Duration::from_millis(500), async {
            while audio.reply_in_progress() {
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        assert!(audio.reserve_voice_turn().is_some());
        core.disconnect().await;
        robot.stop();
    }

    #[tokio::test]
    async fn explicit_stop_invalidates_the_receipt_and_a_buffered_answer() {
        let audio = AudioEngine::new(TtsConfig::default());
        let receipt = audio.reserve_voice_turn().unwrap();
        let (tx, mut done) = mpsc::unbounded_channel();
        let id = audio.begin_stream_with_completion(
            None, None, Some(Arc::new(move |text| { let _ = tx.send(text); })),
        ).await;
        audio.push_stream_delta(&id, "This must be cancelled.").await.unwrap();
        audio.end_stream(&id).await.unwrap();
        audio.cancel(None).await;
        assert_ne!(audio.epoch(), receipt.epoch);
        drop(receipt);
        assert_eq!(tokio::time::timeout(Duration::from_secs(2), done.recv()).await.unwrap(), None);
        assert!(audio.status().await.spoken_text.is_empty());
        assert!(!audio.reply_in_progress());
    }

    #[test]
    fn speaker_volume_curve_and_soft_limiter_prevent_clipping() {
        assert_eq!(speaker_volume_gain(0), 0.0);
        assert!((speaker_volume_gain(100) - 1.0).abs() < 1e-5);
        assert!(speaker_volume_gain(50) < 0.5 && speaker_volume_gain(50) > 0.3);
        assert!(speaker_volume_gain(150) > 1.5);
        assert_eq!(apply_volume_soft_limit(12_000, 0.0), 0);
        assert_eq!(apply_volume_soft_limit(10_000, 1.0), 10_000);
        // Boosting full-scale signal stays strictly under -1 dBFS ceiling (29_195)
        let boosted = apply_volume_soft_limit(30_000, speaker_volume_gain(150));
        assert!(boosted > 25_000 && boosted <= 29_195);
        let neg_boosted = apply_volume_soft_limit(-30_000, speaker_volume_gain(150));
        assert!(neg_boosted < -25_000 && neg_boosted >= -29_195);
    }

    #[test]
    fn sanitizes_reference_footers_and_markdown_links_for_tts() {
        assert_eq!(
            sanitize_sentence_for_tts("参考：[光明网报道](https://m.gmw.cn/a.htm)、[腾讯新闻](https://news.qq.com/b)"),
            (String::new(), true)
        );
        assert_eq!(
            sanitize_sentence_for_tts("据[光明网报道](https://m.gmw.cn/a.htm)称，还在核验中。"),
            ("据光明网报道称，还在核验中。".to_string(), false)
        );
        assert_eq!(
            sanitize_sentence_for_tts("详情见 https://example.com/test 没问题。"),
            ("详情见 没问题。".to_string(), false)
        );
        assert_eq!(sanitize_sentence_for_tts("[CONTINUE]"), (String::new(), false));
        assert_eq!(sanitize_sentence_for_tts("[[CONTINUE]]"), (String::new(), false));
        assert_eq!(sanitize_sentence_for_tts("[[SILENT]]"), (String::new(), false));
    }

    #[test]
    fn encodes_and_decodes_wav_including_streaming_unknown_length() {
        let samples = vec![0i16, 1000, -1000, 2000, -2000, 500];
        let mut wav = encode_pcm16_wav(&samples, 24_000);
        let decoded = decode_wav_pcm16_mono(&wav, 24_000).expect("standard wav decode");
        assert_eq!(decoded.len(), samples.len() * 2);

        // Simulate streaming WAV header length quirk (`0xFFFFFFFF` for RIFF & data sizes)
        wav[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        wav[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
        let decoded_stream = decode_wav_pcm16_mono(&wav, 24_000).expect("streaming wav decode");
        assert_eq!(decoded_stream, decoded);
    }
}
