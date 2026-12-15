//! Offline Streaming Bilingual Keyword Spotting (Sherpa-ONNX Zipformer zh-en 3M)
//! and Silero Neural Voice Activity Detection (`silero_vad.onnx`) for OhMyBeni.
//!
//! Runs directly on AEC-cleaned 16 kHz mono `f32` audio inside `beni-daemon` (`voice_ws.rs`),
//! providing < 100 ms local wake-word detection for any custom `robot_name` (zero cloud ASR cost
//! during standby) and neural speech/non-speech segmentation for smooth continuous conversation.

#[cfg(has_sherpa_onnx)]
mod ffi;
pub mod phoneme;

use phoneme::PhonemeLexicon;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::{info, warn};

/// Discovered ONNX model paths for streaming KWS + Silero neural VAD.
#[derive(Debug, Clone)]
pub struct KwsModelPaths {
    pub dir: PathBuf,
    pub encoder: PathBuf,
    pub decoder: PathBuf,
    pub joiner: PathBuf,
    pub tokens: PathBuf,
    pub en_phone: Option<PathBuf>,
    pub silero_vad: Option<PathBuf>,
}

impl KwsModelPaths {
    /// Discover bundled KWS + Silero VAD model files across CLI, macOS `.app`, and iOS `.app`.
    pub fn discover(explicit_dir: Option<&Path>) -> Option<Self> {
        if std::env::var("BENI_DISABLE_SHERPA_KWS").as_deref() == Ok("1") {
            return None;
        }
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Some(d) = explicit_dir {
            candidates.push(d.to_path_buf());
        }
        if let Ok(env_dir) = std::env::var("BENI_KWS_MODEL_DIR") {
            let trimmed = env_dir.trim();
            if !trimmed.is_empty() {
                candidates.push(PathBuf::from(trimmed));
            }
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(exe_dir) = exe.parent() {
                // macOS `.app/Contents/MacOS/OhMyBeni` -> `../Resources/staged/models/kws`
                candidates.push(exe_dir.join("../Resources/staged/models/kws"));
                // iOS `.app/OhMyBeni` -> `staged/models/kws`
                candidates.push(exe_dir.join("staged/models/kws"));
                candidates.push(exe_dir.join("models/kws"));
            }
        }
        if let Ok(cwd) = std::env::current_dir() {
            candidates.push(cwd.join("target/sherpa-deps/models/kws"));
            candidates.push(cwd.join("../../target/sherpa-deps/models/kws"));
            candidates.push(cwd.join("models/kws"));
        }
        candidates.push(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/sherpa-deps/models/kws"),
        );

        for dir in candidates {
            if let Some(found) = Self::from_dir(&dir) {
                return Some(found);
            }
        }
        None
    }

    pub fn from_dir(dir: &Path) -> Option<Self> {
        if !dir.is_dir() {
            return None;
        }
        let encoder = [
            "encoder-epoch-13-avg-2-chunk-8-left-64.int8.onnx",
            "encoder-epoch-13-avg-2-chunk-16-left-64.int8.onnx",
            "encoder-epoch-13-avg-2-chunk-8-left-64.onnx",
        ]
        .iter()
        .map(|f| dir.join(f))
        .find(|p| p.is_file())?;

        let decoder = [
            "decoder-epoch-13-avg-2-chunk-8-left-64.onnx",
            "decoder-epoch-13-avg-2-chunk-16-left-64.onnx",
        ]
        .iter()
        .map(|f| dir.join(f))
        .find(|p| p.is_file())?;

        let joiner = [
            "joiner-epoch-13-avg-2-chunk-8-left-64.int8.onnx",
            "joiner-epoch-13-avg-2-chunk-16-left-64.int8.onnx",
            "joiner-epoch-13-avg-2-chunk-8-left-64.onnx",
        ]
        .iter()
        .map(|f| dir.join(f))
        .find(|p| p.is_file())?;

        let tokens = dir.join("tokens.txt");
        if !tokens.is_file() {
            return None;
        }
        let en_phone = Some(dir.join("en.phone")).filter(|p| p.is_file());
        let silero_vad = Some(dir.join("silero_vad.onnx")).filter(|p| p.is_file());

        Some(Self {
            dir: dir.to_path_buf(),
            encoder,
            decoder,
            joiner,
            tokens,
            en_phone,
            silero_vad,
        })
    }
}

/// Public runtime status snapshot exposed to Dashboard Settings & diagnostics.
#[derive(Debug, Clone, Serialize)]
pub struct KwsEngineStatus {
    pub compiled_with_sherpa: bool,
    pub kws_ready: bool,
    pub neural_vad_ready: bool,
    pub engine: String,
    pub model_dir: Option<String>,
    pub active_keywords: Vec<String>,
}

/// A real-time keyword spotting trigger emitted by `KwsStream`.
#[derive(Debug, Clone)]
pub struct KwsHit {
    pub keyword: String,
    /// True for high-confidence 3+ syllable greeting phrases (`Hey Beni`, `Hi Beni`, `嘿班尼`,
    /// `你好班尼`, `嘿团子`, etc.) safe for immediate <100 ms standby wake; false for short
    /// 2-syllable bare names (`Beni`, `班尼`, `团子`) that can be verified by Stage-2 offline ASR.
    pub high_confidence: bool,
}

/// Locate the first voiced frame in the opening three seconds; retain 20 ms of
/// onset and report its offset in the original recording.
#[cfg(has_sherpa_onnx)]
fn wake_opening(samples: &[f32]) -> (&[f32], usize) {
    let opening = &samples[..samples.len().min(48_000)];
    if opening.is_empty() { return (opening, 0); }
    let frames: Vec<f32> = opening.chunks(160).map(|frame| {
        frame.iter().map(|x| x * x).sum::<f32>() / frame.len() as f32
    }).collect();
    let max_power = frames.iter().copied().fold(0.0, f32::max);
    let mut sorted = frames.clone();
    let floor_index = sorted.len() / 5;
    let (_, floor, _) = sorted.select_nth_unstable_by(floor_index, f32::total_cmp);
    let threshold = (2.8 * *floor).max(0.027 * max_power);
    let onset = frames.iter().position(|&power| power >= threshold).unwrap_or(0);
    let offset = onset.saturating_sub(2) * 160;
    (&opening[offset..], offset)
}

/// sherpa-onnx keeps the per-token timestamps alive until its keyword result is destroyed.
#[cfg(has_sherpa_onnx)]
unsafe fn keyword_timing(result: &ffi::SherpaOnnxKeywordResult) -> Option<(usize, usize)> {
    if !(1..=256).contains(&result.count) || result.timestamps.is_null() { return None; }
    let first = result.start_time + unsafe { *result.timestamps };
    let last = result.start_time + unsafe { *result.timestamps.add(result.count as usize - 1) };
    if !first.is_finite() || !last.is_finite() || first < 0.0 || last < first || last > 3600.0 { return None; }
    Some(((first * 16_000.0) as usize, (last * 16_000.0) as usize))
}

/// Shared read-only Sherpa-ONNX KWS + Silero VAD engine handle.
pub struct KwsEngine {
    paths: Option<KwsModelPaths>,
    lexicon: Option<PhonemeLexicon>,
    #[cfg(has_sherpa_onnx)]
    spotter: Option<*const ffi::SherpaOnnxKeywordSpotter>,
    #[cfg(has_sherpa_onnx)]
    english_verifier: Option<*const ffi::SherpaOnnxKeywordSpotter>,
}

unsafe impl Send for KwsEngine {}
unsafe impl Sync for KwsEngine {}

#[cfg(has_sherpa_onnx)]
impl Drop for KwsEngine {
    fn drop(&mut self) {
        for ptr in [self.spotter.take(), self.english_verifier.take()].into_iter().flatten() {
            if !ptr.is_null() {
                unsafe { ffi::SherpaOnnxDestroyKeywordSpotter(ptr) };
            }
        }
    }
}

impl KwsEngine {
    /// Load Sherpa-ONNX KWS + Silero VAD if compiled with native static libs and models exist;
    /// otherwise returns an inactive stub engine so callers fall back cleanly without failing boot.
    pub fn load_auto(explicit_dir: Option<&Path>) -> Arc<Self> {
        let Some(paths) = KwsModelPaths::discover(explicit_dir) else {
            info!("beni-kws: model files not found; running in ASR-fallback mode");
            return Arc::new(Self {
                paths: None,
                lexicon: None,
                #[cfg(has_sherpa_onnx)]
                spotter: None,
                #[cfg(has_sherpa_onnx)]
                english_verifier: None,
            });
        };

        let lexicon = match PhonemeLexicon::load(&paths.tokens, paths.en_phone.as_deref()) {
            Ok(lex) => Some(lex),
            Err(e) => {
                warn!("beni-kws: failed to load tokens.txt ({e:#})");
                None
            }
        };

        #[cfg(has_sherpa_onnx)]
        let spotter = lexicon.as_ref().and_then(|lex| Self::create_native_spotter(
            [&paths.encoder, &paths.decoder, &paths.joiner], &paths.tokens,
            &lex.compile_keywords("Beni", &[]).0, 10,
        ));
        #[cfg(has_sherpa_onnx)]
        let english_verifier = {
            let dir = paths.dir.join("english");
            let encoder = dir.join("encoder-epoch-12-avg-2-chunk-16-left-64.int8.onnx");
            let decoder = dir.join("decoder-epoch-12-avg-2-chunk-16-left-64.onnx");
            let joiner = dir.join("joiner-epoch-12-avg-2-chunk-16-left-64.int8.onnx");
            let tokens = dir.join("tokens.txt");
            let keywords = "▁BE N N Y :0.8 #0.2 @Beni\n▁B EN N Y :0.8 #0.2 @Beni\n▁HI ▁BE N N Y :0.8 #0.2 @Hi_Beni";
            if [&encoder, &decoder, &joiner, &tokens].iter().all(|p| p.is_file()) {
                Self::create_native_spotter([&encoder, &decoder, &joiner], &tokens, keywords, 8)
            } else {
                None
            }
        };

        #[cfg(has_sherpa_onnx)]
        if spotter.is_some() {
            info!(
                dir = %paths.dir.display(),
                vad = paths.silero_vad.is_some(),
                "beni-kws: loaded native Sherpa-ONNX zh-en streaming KWS + Silero VAD"
            );
        }

        Arc::new(Self {
            paths: Some(paths),
            lexicon,
            #[cfg(has_sherpa_onnx)]
            spotter,
            #[cfg(has_sherpa_onnx)]
            english_verifier,
        })
    }

    #[cfg(has_sherpa_onnx)]
    fn create_native_spotter(
        [encoder, decoder, joiner]: [&Path; 3],
        tokens: &Path,
        default_kw: &str,
        max_active_paths: i32,
    ) -> Option<*const ffi::SherpaOnnxKeywordSpotter> {
        use std::ffi::CString;

        let c_enc = CString::new(encoder.to_string_lossy().as_bytes()).ok()?;
        let c_dec = CString::new(decoder.to_string_lossy().as_bytes()).ok()?;
        let c_join = CString::new(joiner.to_string_lossy().as_bytes()).ok()?;
        let c_tok = CString::new(tokens.to_string_lossy().as_bytes()).ok()?;
        let c_prov = CString::new("cpu").ok()?;
        let c_empty = CString::new("").ok()?;

        let c_kw = CString::new(default_kw.as_bytes()).ok()?;

        let mut cfg: ffi::SherpaOnnxKeywordSpotterConfig = unsafe { std::mem::zeroed() };
        cfg.feat_config.sample_rate = 16_000;
        cfg.feat_config.feature_dim = 80;
        cfg.model_config.transducer.encoder = c_enc.as_ptr();
        cfg.model_config.transducer.decoder = c_dec.as_ptr();
        cfg.model_config.transducer.joiner = c_join.as_ptr();
        cfg.model_config.tokens = c_tok.as_ptr();
        cfg.model_config.num_threads = 1;
        cfg.model_config.provider = c_prov.as_ptr();
        cfg.model_config.debug = 0;
        cfg.model_config.model_type = c_empty.as_ptr();
        cfg.model_config.modeling_unit = c_empty.as_ptr();
        cfg.model_config.bpe_vocab = c_empty.as_ptr();
        cfg.max_active_paths = max_active_paths;
        cfg.num_trailing_blanks = 1;
        cfg.keywords_score = 2.0;
        cfg.keywords_threshold = 0.24;
        cfg.keywords_file = c_empty.as_ptr();
        cfg.keywords_buf = c_kw.as_ptr();
        cfg.keywords_buf_size = default_kw.len() as i32;

        let ptr = unsafe { ffi::SherpaOnnxCreateKeywordSpotter(&cfg) };
        if ptr.is_null() {
            warn!("beni-kws: SherpaOnnxCreateKeywordSpotter returned NULL");
            None
        } else {
            Some(ptr)
        }
    }

    /// Replay one endpointed, short call with the independent English subword model.
    /// A fresh stream prevents evidence from leaking across separate utterances.
    pub fn verify_short_beni_call(&self, samples: &[f32]) -> bool {
        samples.len() <= 32_000 && self.verify_leading_beni(samples)
    }

    /// Verify a name at the start of a full spoken command.
    pub fn verify_leading_beni(&self, samples: &[f32]) -> bool {
        #[cfg(has_sherpa_onnx)]
        {
            let (speech, _) = wake_opening(samples);
            self.leading_english_name_end(speech).is_some()
        }
        #[cfg(not(has_sherpa_onnx))]
        { let _ = samples; false }
    }

    /// A completed recording can be sent to a multilingual command recognizer only
    /// after an opening name and additional speech. Neither evidence carries across recordings.
    pub fn spoken_command_after_wake(
        self: &Arc<Self>, robot_name: &str, wake_words: &[String], samples: &[f32],
    ) -> bool {
        #[cfg(has_sherpa_onnx)]
        {
            let (opening, offset) = wake_opening(samples);
            if opening.is_empty() { return false; }
            let accepts_beni = robot_name.eq_ignore_ascii_case("Beni")
                || wake_words.iter().any(|w| w.eq_ignore_ascii_case("Beni"));
            let english = accepts_beni.then(|| self.leading_english_name_end(opening)).flatten();
            let last_token = english.or_else(|| {
                let mut stream = self.create_kws_stream(robot_name, wake_words)?;
                // Keep timing relative to the same onset as the English verifier.
                stream.accept_pcm(&[0.0; 10_240]);
                opening.chunks(320).chain(std::iter::repeat_n(&[0.0; 320][..], 20))
                    .filter_map(|frame| stream.accept_pcm_timed(frame))
                    // A bare primary-model match needs independent confirmation:
                    // short names can sound like other names or common words.
                    .find_map(|(hit, timing)| timing.filter(|(start, _)| hit.high_confidence && *start <= 16_640))
                    .map(|(_, end)| end.saturating_sub(10_240))
            });
            // Sherpa timestamps mark token starts. Skip the last name token's
            // articulation before looking for another voiced segment with Silero.
            let Some(end) = last_token else { return false };
            let Some(tail) = samples.get(offset + end + 3_200..) else { return false };
            let Some(mut vad) = self.create_neural_vad(0.5, 0.25) else { return false };
            tail.chunks(512).any(|frame| vad.process(frame))
        }
        #[cfg(not(has_sherpa_onnx))]
        { let _ = (robot_name, wake_words, samples); false }
    }

    #[cfg(has_sherpa_onnx)]
    fn leading_english_name_end(&self, speech: &[f32]) -> Option<usize> {
        if speech.is_empty() { return None; }
        let spotter = self.english_verifier?;
        unsafe {
            let stream = ffi::SherpaOnnxCreateKeywordStream(spotter);
            if stream.is_null() { return None; }
            let peak = speech.iter().fold(0.0f32, |m, x| m.max(x.abs()));
            let gain = 0.28 / peak.max(0.006);
            let mut input = vec![0.0; 10_240];
            input.extend(speech.iter().map(|x| x * gain));
            input.resize(input.len() + 6_400, 0.0);
            ffi::SherpaOnnxOnlineStreamAcceptWaveform(stream, 16000, input.as_ptr(), input.len() as i32);
            let mut end = None;
            while end.is_none() && ffi::SherpaOnnxIsKeywordStreamReady(spotter, stream) != 0 {
                ffi::SherpaOnnxDecodeKeywordStream(spotter, stream);
                let result = ffi::SherpaOnnxGetKeywordResult(spotter, stream);
                if !result.is_null() {
                    if !(*result).keyword.is_null() && *(*result).keyword != 0 {
                        end = keyword_timing(&*result)
                            .filter(|(start, _)| *start <= 20_000)
                            .map(|(_, last)| last.saturating_sub(10_240));
                    }
                    ffi::SherpaOnnxDestroyKeywordResult(result);
                }
            }
            ffi::SherpaOnnxDestroyOnlineStream(stream);
            end
        }
    }

    pub fn has_english_verifier(&self) -> bool {
        #[cfg(has_sherpa_onnx)]
        { self.english_verifier.is_some() }
        #[cfg(not(has_sherpa_onnx))]
        { false }
    }

    pub fn is_kws_ready(&self) -> bool {
        #[cfg(has_sherpa_onnx)]
        {
            self.spotter.is_some() && self.lexicon.is_some()
        }
        #[cfg(not(has_sherpa_onnx))]
        {
            false
        }
    }

    pub fn is_vad_ready(&self) -> bool {
        #[cfg(has_sherpa_onnx)]
        {
            self.paths
                .as_ref()
                .and_then(|p| p.silero_vad.as_ref())
                .is_some()
        }
        #[cfg(not(has_sherpa_onnx))]
        {
            false
        }
    }

    pub fn status(&self, robot_name: &str, wake_words: &[String]) -> KwsEngineStatus {
        let active_keywords = self
            .lexicon
            .as_ref()
            .map(|l| l.compile_keywords(robot_name, wake_words).1)
            .unwrap_or_default();
        KwsEngineStatus {
            compiled_with_sherpa: cfg!(has_sherpa_onnx),
            kws_ready: self.is_kws_ready(),
            neural_vad_ready: self.is_vad_ready(),
            engine: if self.is_kws_ready() {
                "sherpa-onnx-zipformer-zh-en-3M".into()
            } else {
                "asr-text-fallback".into()
            },
            model_dir: self
                .paths
                .as_ref()
                .map(|p| p.dir.display().to_string()),
            active_keywords,
        }
    }

    pub fn create_kws_stream(
        self: &Arc<Self>,
        robot_name: &str,
        wake_words: &[String],
    ) -> Option<KwsStream> {
        #[cfg(has_sherpa_onnx)]
        {
            let lexicon = self.lexicon.as_ref()?;
            let (kw_lines, _) = lexicon.compile_keywords(robot_name, wake_words);
            self.stream_for_keywords(&kw_lines, format!("{robot_name}|{}", wake_words.join(",")))
        }
        #[cfg(not(has_sherpa_onnx))]
        {
            let _ = (robot_name, wake_words);
            None
        }
    }

    /// A local safety candidate permits transcription of this recording only. The daemon
    /// still validates the complete command and its speaker before acting.
    pub fn create_stop_stream(self: &Arc<Self>) -> Option<KwsStream> {
        #[cfg(has_sherpa_onnx)]
        {
            let lexicon = self.lexicon.as_ref()?;
            let phrases = ["急停", "紧急停止", "停下", "别动", "别说了", "别讲了", "安静",
                "stop", "halt", "freeze", "emergency stop", "stop talking", "stop speaking", "be quiet"];
            let lines = phrases.iter().filter_map(|phrase| {
                let tokens = lexicon.phrase_to_tokens(phrase);
                (tokens.len() >= 2).then(|| format!("{} :1.5 #0.30 @{}", tokens.join(" "), phrase.replace(' ', "_")))
            }).collect::<Vec<_>>().join("\n");
            self.stream_for_keywords(&lines, "safety".into())
        }
        #[cfg(not(has_sherpa_onnx))]
        None
    }

    #[cfg(has_sherpa_onnx)]
    fn stream_for_keywords(self: &Arc<Self>, lines: &str, signature: String) -> Option<KwsStream> {
        if lines.is_empty() {
            return None;
        }
        let spotter = self.spotter?;
        let inline = std::ffi::CString::new(lines.replace('\n', "/")).ok()?;
        let stream = unsafe { ffi::SherpaOnnxCreateKeywordStreamWithKeywords(spotter, inline.as_ptr()) };
        if stream.is_null() {
            warn!("beni-kws: failed to create dynamic KWS stream");
            return None;
        }
        Some(KwsStream {
            engine: self.clone(), stream, signature, agc_gain: 1.0, agc_buf: Vec::with_capacity(512),
        })
    }

    pub fn create_neural_vad(&self, threshold: f32, min_silence_sec: f32) -> Option<NeuralVad> {
        #[cfg(has_sherpa_onnx)]
        {
            use std::ffi::CString;
            let model_path = self.paths.as_ref()?.silero_vad.as_ref()?;
            let c_model = CString::new(model_path.to_string_lossy().as_bytes()).ok()?;
            let c_prov = CString::new("cpu").ok()?;
            let c_empty = CString::new("").ok()?;

            let mut cfg: ffi::SherpaOnnxVadModelConfig = unsafe { std::mem::zeroed() };
            cfg.silero_vad.model = c_model.as_ptr();
            cfg.silero_vad.threshold = threshold.clamp(0.15, 0.90);
            cfg.silero_vad.min_silence_duration = min_silence_sec.clamp(0.20, 2.0);
            cfg.silero_vad.min_speech_duration = 0.16;
            cfg.silero_vad.window_size = 512;
            cfg.silero_vad.max_speech_duration = 14.0;
            cfg.ten_vad.model = c_empty.as_ptr();
            cfg.sample_rate = 16_000;
            cfg.num_threads = 1;
            cfg.provider = c_prov.as_ptr();
            cfg.debug = 0;

            let ptr = unsafe { ffi::SherpaOnnxCreateVoiceActivityDetector(&cfg, 30.0) };
            if ptr.is_null() {
                warn!("beni-kws: SherpaOnnxCreateVoiceActivityDetector returned NULL");
                None
            } else {
                Some(NeuralVad {
                    vad: ptr,
                    pending: Vec::with_capacity(1024),
                    speech_active: false,
                })
            }
        }
        #[cfg(not(has_sherpa_onnx))]
        {
            let _ = (threshold, min_silence_sec);
            None
        }
    }
}

/// Per-session streaming KWS decoder (feeds 10 ms 16 kHz PCM frames continuously).
pub struct KwsStream {
    engine: Arc<KwsEngine>,
    #[cfg(has_sherpa_onnx)]
    stream: *const ffi::SherpaOnnxOnlineStream,
    signature: String,
    agc_gain: f32,
    agc_buf: Vec<f32>,
}

unsafe impl Send for KwsStream {}

#[cfg(has_sherpa_onnx)]
impl Drop for KwsStream {
    fn drop(&mut self) {
        if !self.stream.is_null() {
            unsafe { ffi::SherpaOnnxDestroyOnlineStream(self.stream) };
            self.stream = std::ptr::null();
        }
    }
}

impl KwsStream {
    pub fn matches_config(&self, robot_name: &str, wake_words: &[String]) -> bool {
        self.signature == format!("{robot_name}|{}", wake_words.join(","))
    }

    pub fn reset(&mut self) {
        self.agc_gain = 1.0;
        #[cfg(has_sherpa_onnx)]
        if let Some(spotter) = self.engine.spotter {
            if !self.stream.is_null() {
                unsafe { ffi::SherpaOnnxResetKeywordStream(spotter, self.stream) };
            }
        }
    }

    /// Feed 16 kHz mono `f32` audio samples (`[-1, 1]`) and immediately return any spotted keyword.
    ///
    /// Applies gentle speech-only soft-AGC (max 3.0x boost toward 0.35 peak, bypassed below 0.008
    /// noise floor) so far-field `-35 dB` room speech reaches the model's trained dynamic range
    /// without amplifying background silence.
    pub fn accept_pcm(&mut self, samples_16k: &[f32]) -> Option<KwsHit> {
        self.accept_pcm_timed(samples_16k).map(|(hit, _)| hit)
    }

    fn accept_pcm_timed(&mut self, samples_16k: &[f32]) -> Option<(KwsHit, Option<(usize, usize)>)> {
        #[cfg(has_sherpa_onnx)]
        {
            if samples_16k.is_empty() || self.stream.is_null() {
                return None;
            }
            let spotter = self.engine.spotter?;

            let peak = samples_16k.iter().fold(0.0f32, |m, &v| m.max(v.abs()));
            let feed_slice: &[f32] = if peak < 0.008 {
                // Relax gain smoothly toward unity during silence — never amplify room noise floor
                self.agc_gain = self.agc_gain * 0.96 + 0.04;
                samples_16k
            } else {
                let target = (0.35 / peak).clamp(1.0, 3.0);
                if target < self.agc_gain {
                    self.agc_gain = target;
                } else {
                    self.agc_gain = self.agc_gain * 0.82 + target * 0.18;
                }
                if (self.agc_gain - 1.0).abs() < 0.05 {
                    samples_16k
                } else {
                    self.agc_buf.clear();
                    self.agc_buf.reserve(samples_16k.len());
                    let g = self.agc_gain;
                    for &s in samples_16k {
                        self.agc_buf.push((s * g).clamp(-1.0, 1.0));
                    }
                    &self.agc_buf
                }
            };

            unsafe {
                ffi::SherpaOnnxOnlineStreamAcceptWaveform(
                    self.stream,
                    16_000,
                    feed_slice.as_ptr(),
                    feed_slice.len() as i32,
                );
                while ffi::SherpaOnnxIsKeywordStreamReady(spotter, self.stream) != 0 {
                    ffi::SherpaOnnxDecodeKeywordStream(spotter, self.stream);
                }
                let res = ffi::SherpaOnnxGetKeywordResult(spotter, self.stream);
                if res.is_null() {
                    return None;
                }
                let hit = if !(*res).keyword.is_null() {
                    let raw = std::ffi::CStr::from_ptr((*res).keyword).to_string_lossy();
                    let trimmed = raw.trim();
                    let (high_confidence, kw_part) = if let Some(rest) = trimmed.strip_prefix("G__") {
                        (true, rest)
                    } else if let Some(rest) = trimmed.strip_prefix("B__") {
                        (false, rest)
                    } else {
                        (true, trimmed)
                    };
                    let s = kw_part.replace('_', " ");
                    if s.is_empty() {
                        None
                    } else {
                        Some((KwsHit { keyword: s, high_confidence }, keyword_timing(&*res)))
                    }
                } else {
                    None
                };
                ffi::SherpaOnnxDestroyKeywordResult(res);
                if hit.is_some() {
                    ffi::SherpaOnnxResetKeywordStream(spotter, self.stream);
                }
                hit
            }
        }
        #[cfg(not(has_sherpa_onnx))]
        {
            let _ = samples_16k;
            None
        }
    }
}

/// Per-session Silero neural VAD (512-sample = 32 ms frames at 16 kHz).
pub struct NeuralVad {
    #[cfg(has_sherpa_onnx)]
    vad: *const ffi::SherpaOnnxVoiceActivityDetector,
    pending: Vec<f32>,
    speech_active: bool,
}

unsafe impl Send for NeuralVad {}

#[cfg(has_sherpa_onnx)]
impl Drop for NeuralVad {
    fn drop(&mut self) {
        if !self.vad.is_null() {
            unsafe { ffi::SherpaOnnxDestroyVoiceActivityDetector(self.vad) };
            self.vad = std::ptr::null();
        }
    }
}

impl NeuralVad {
    /// Feed arbitrary 16 kHz mono `f32` chunks (e.g. 160-sample 10 ms AEC blocks) into Silero VAD
    /// and return whether human speech is currently active.
    pub fn process(&mut self, samples_16k: &[f32]) -> bool {
        #[cfg(has_sherpa_onnx)]
        {
            if self.vad.is_null() {
                return false;
            }
            self.pending.extend_from_slice(samples_16k);
            while self.pending.len() >= 512 {
                let chunk: Vec<f32> = self.pending.drain(..512).collect();
                unsafe {
                    ffi::SherpaOnnxVoiceActivityDetectorAcceptWaveform(
                        self.vad,
                        chunk.as_ptr(),
                        512,
                    );
                    // Drain finished segments so the internal ring buffer never grows unbounded
                    while ffi::SherpaOnnxVoiceActivityDetectorEmpty(self.vad) == 0 {
                        ffi::SherpaOnnxVoiceActivityDetectorPop(self.vad);
                    }
                    self.speech_active =
                        ffi::SherpaOnnxVoiceActivityDetectorDetected(self.vad) != 0;
                }
            }
            self.speech_active
        }
        #[cfg(not(has_sherpa_onnx))]
        {
            let _ = samples_16k;
            false
        }
    }

    pub fn is_speech(&self) -> bool {
        self.speech_active
    }

    pub fn reset(&mut self) {
        self.pending.clear();
        self.speech_active = false;
        #[cfg(has_sherpa_onnx)]
        if !self.vad.is_null() {
            unsafe {
                ffi::SherpaOnnxVoiceActivityDetectorClear(self.vad);
                ffi::SherpaOnnxVoiceActivityDetectorReset(self.vad);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(has_sherpa_onnx, target_os = "macos"))]
    #[test]
    fn bilingual_wake_requires_an_opening_call_and_subsequent_speech() {
        use std::process::Command;
        let engine = KwsEngine::load_auto(None);
        if !engine.has_english_verifier() || !engine.is_vad_ready() { return; }
        let voices = Command::new("say").args(["-v", "?"]).output().unwrap();
        let voices = String::from_utf8_lossy(&voices.stdout);
        if !["Samantha", "Tingting"].iter().all(|v| voices.lines().any(|l| l.starts_with(v)))
            || Command::new("ffmpeg").arg("-version").output().is_err() { return; }

        // Synthesize into a private scratch file. No microphone, speaker, network
        // or speech-recognition assets are needed to run this regression.
        let dir = std::env::temp_dir().join(format!("beni-bilingual-kws-{}-{}",
            std::process::id(), std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("utterance.aiff");
        let synth = |voice: &str, text: &str| -> Vec<f32> {
            assert!(Command::new("say").args(["-v", voice, "-o"]).arg(&file)
                .arg(text).status().unwrap().success());
            let result = Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(&file)
                .args(["-ac", "1", "-ar", "16000", "-f", "s16le", "-"]).output().unwrap();
            assert!(result.status.success());
            result.stdout.chunks_exact(2)
                .map(|p| i16::from_le_bytes([p[0], p[1]]) as f32 / 32768.0).collect()
        };
        let english_name = synth("Samantha", "Beni");
        let mandarin = synth("Tingting", "给我讲一个笑话");
        let complete = synth("Tingting", "班尼，给我讲一个笑话");
        let bare = synth("Tingting", "班尼");
        let personal = synth("Tingting", "嘿团子，给我讲一个笑话");
        let other = synth("Samantha", "Benji, what color is a bluebird?");
        std::fs::remove_dir_all(dir).unwrap();

        let wakes = vec!["Beni".to_owned(), "班尼".to_owned()];
        let command = |samples: &[f32]| engine.spoken_command_after_wake("Beni", &wakes, samples);
        for pause_ms in [30, 300, 1200] {
            let mut samples = english_name.clone();
            samples.resize(samples.len() + 16 * pause_ms, 0.0);
            samples.extend_from_slice(&mandarin);
            assert!(command(&samples), "missed English call + Mandarin command, pause {pause_ms} ms");
        }
        assert!(command(&complete), "missed Mandarin call + Mandarin command");
        assert!(engine.spoken_command_after_wake("团子", &[], &personal));
        assert!(!engine.spoken_command_after_wake("团子", &[], &complete));
        for samples in [&english_name, &bare, &mandarin, &other, &personal] {
            assert!(!command(samples), "expected a standalone name or unrelated speech to stay local");
        }
    }

    #[test]
    fn compiles_bilingual_keywords_for_default_and_custom_names() {
        let Some(paths) = KwsModelPaths::discover(None) else {
            return;
        };
        let lex = PhonemeLexicon::load(&paths.tokens, paths.en_phone.as_deref()).unwrap();
        assert!(lex.token_count() > 200);

        let (beni_kw, beni_labels) = lex.compile_keywords("Beni", &[]);
        println!("BENI KEYWORDS:\n{beni_kw}");
        assert!(beni_kw.contains("B EH1 N IY0"));
        assert!(beni_kw.contains("b ān n í"));
        assert!(beni_labels.iter().any(|l| l == "Hey Beni"));

        let (custom_kw, custom_labels) = lex.compile_keywords("团子", &[]);
        println!("CUSTOM KEYWORDS:\n{custom_kw}");
        assert!(custom_kw.contains("t uán z"));
        assert!(custom_labels.iter().any(|l| l == "团子"));

        let (wst_kw, _) = lex.compile_keywords("文森特卡索", &[]);
        println!("WST KEYWORDS:\n{wst_kw}");
    }

    #[cfg(has_sherpa_onnx)]
    #[test]
    fn spots_keywords_in_real_audio_and_silero_vad_distinguishes_speech_from_silence() {
        let Some(paths) = KwsModelPaths::discover(None) else {
            return;
        };
        let engine = KwsEngine::load_auto(Some(&paths.dir));
        assert!(engine.is_kws_ready(), "KWS should initialize cleanly");
        assert!(engine.is_vad_ready(), "Silero VAD should initialize cleanly");

        // 1. Silero VAD: 1.5s of pure silence must report speech=false
        let mut vad = engine.create_neural_vad(0.45, 0.5).expect("create vad");
        let silence = vec![0.0f32; 160];
        for _ in 0..150 {
            assert!(!vad.process(&silence));
        }

        // 2. Test bundled real WAVs (`zh_0..zh_6.wav` + `en_0.wav`) using compiled keywords
        let test_dir = paths
            .dir
            .parent()
            .and_then(|p| p.parent())
            .map(|p| p.join("sherpa-onnx-kws-zipformer-zh-en-3M-2025-12-20/test_wavs"));
        if let Some(td) = test_dir.filter(|p| p.is_dir()) {
            let load_wav = |name: &str| -> Vec<f32> {
                let bytes = std::fs::read(td.join(name)).unwrap();
                // Find "data" chunk cleanly (some WAVs have >44B header!)
                let mut pos = 12usize;
                while pos + 8 <= bytes.len() {
                    let id = &bytes[pos..pos + 4];
                    let len = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
                    if id == b"data" {
                        let body = &bytes[pos + 8..(pos + 8 + len).min(bytes.len())];
                        return body
                            .chunks_exact(2)
                            .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0)
                            .collect();
                    }
                    pos += 8 + len + (len & 1);
                }
                bytes[44..]
                    .chunks_exact(2)
                    .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0)
                    .collect()
            };

            let pcm_zh0 = load_wav("zh_0.wav");
            let mut saw_speech = false;
            for chunk in pcm_zh0.chunks(160) {
                if vad.process(chunk) {
                    saw_speech = true;
                }
            }
            assert!(saw_speech, "Silero VAD must detect speech on zh_0.wav");

            let all_zh_kws: Vec<String> = vec![
                "文森特卡索".into(), "周望军".into(), "朱丽楠".into(), "蒋友伯".into(),
                "女儿".into(), "法国".into(), "见面会".into(), "落实".into(),
            ];
            let mut kws_all = engine.create_kws_stream("文森特卡索", &all_zh_kws).expect("kws");
            let mut kws_neg = engine.create_kws_stream("团子", &[]).expect("neg");
            let mut zh_hits = Vec::new();
            let mut neg_hits = Vec::new();
            let t0 = std::time::Instant::now();
            for wf in ["zh_0.wav", "zh_1.wav", "zh_2.wav", "zh_3.wav"] {
                let pcm = load_wav(wf);
                for chunk in pcm.chunks(160) {
                    if let Some(h) = kws_all.accept_pcm(chunk) { zh_hits.push((wf, h.keyword)); }
                    if let Some(h) = kws_neg.accept_pcm(chunk) { neg_hits.push((wf, h.keyword)); }
                }
                for _ in 0..40 {
                    if let Some(h) = kws_all.accept_pcm(&[0.0f32; 160]) { zh_hits.push((wf, h.keyword)); }
                    if let Some(h) = kws_neg.accept_pcm(&[0.0f32; 160]) { neg_hits.push((wf, h.keyword)); }
                }
                kws_all.reset();
                kws_neg.reset();
            }
            println!(
                "REAL SHERPA-ONNX KWS zh_0..3 ({:.1}ms): hits={:?}, neg_hits={:?}",
                t0.elapsed().as_secs_f32() * 1000.0,
                zh_hits,
                neg_hits
            );
            assert!(!zh_hits.is_empty(), "KWS must spot Chinese keywords on real zh test WAVs");
            assert!(neg_hits.is_empty(), "KWS must NOT false-trigger on unrelated keyword");

            // 3. Test bundled real English WAV ("LIGHT UP" in en_0.wav)
            let pcm_en0 = load_wav("en_0.wav");
            let mut kws_en = engine.create_kws_stream("LIGHT UP", &[]).expect("en kws");
            let mut hit_en = None;
            for chunk in pcm_en0.chunks(160) {
                if hit_en.is_none() { hit_en = kws_en.accept_pcm(chunk); }
            }
            for _ in 0..40 {
                if hit_en.is_none() { hit_en = kws_en.accept_pcm(&[0.0f32; 160]); }
            }
            println!("REAL SHERPA-ONNX KWS en_0.wav -> hit_en={:?}", hit_en);
            assert!(hit_en.is_some(), "KWS must spot English keyword LIGHT UP on en_0.wav");
        }

        // 4. Optional local bench with macOS synthesized Beni / 班尼 / 团子 clips
        let bench = Path::new("/tmp/kws-bench");
        if bench.is_dir() {
            let run_pcm = |name: &str, robot: &str| -> Option<String> {
                let bytes = std::fs::read(bench.join(name)).ok()?;
                let pcm: Vec<f32> = bytes
                    .chunks_exact(2)
                    .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0)
                    .collect();
                let mut stream = engine.create_kws_stream(robot, &[])?;
                // Live mic streams always have continuous ambient audio before speech starts
                for _ in 0..25 {
                    let _ = stream.accept_pcm(&[0.0f32; 160]);
                }
                for chunk in pcm.chunks(160) {
                    if let Some(h) = stream.accept_pcm(chunk) {
                        return Some(h.keyword);
                    }
                }
                for _ in 0..45 {
                    if let Some(h) = stream.accept_pcm(&[0.0f32; 160]) {
                        return Some(h.keyword);
                    }
                }
                None
            };
            let mut results = Vec::new();
            for (file, robot, expect_hit) in [
                ("hey_beni.pcm", "Beni", true),
                ("hi_beni.pcm", "Beni", true),
                ("beni.pcm", "Beni", true),
                ("hei_banni.pcm", "Beni", true),
                ("banni_cmd.pcm", "Beni", true),
                ("tuanzi.pcm", "团子", true),
                ("neg_zh.pcm", "Beni", false),
                ("neg_en.pcm", "Beni", false),
            ] {
                let got = run_pcm(file, robot);
                println!("BENCH {file:15} (robot={robot:4}) -> {got:?} (expect_hit={expect_hit})");
                results.push((file, got, expect_hit));
            }
            for (file, got, expect_hit) in results {
                assert_eq!(got.is_some(), expect_hit, "bench mismatch for {file}");
            }
        }
    }
}
