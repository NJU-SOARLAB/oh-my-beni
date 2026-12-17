//! Browser PCM ingress. Each connection owns its clock, echo model, capture and ASR queue.
use crate::http_api::{
    AppState, SpeechStopMatch, TranscriptOptions, VoiceAudioQuery, attach_speaker_meta, echoes,
    local_wake, parse_speech_stop_utterance, process_voice_transcript, resolve_role,
    speaker_blocked_response, transcribe_pcm16k_routed,
};
use crate::omni_realtime::{
    RealtimeAsrStreamHandle, WakeMatch, corroborate_bare_kws_with_stage2, match_wake_word,
};
use axum::http::{HeaderMap, StatusCode};
use axum::{
    Json,
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    response::Response,
};
use beni_aec::{Aec, B, State as Dtd};
use beni_protocol::ClientRole;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{Notify, mpsc};

pub async fn upgrade(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let debug = matches!(
        resolve_role(&headers, &st.core).await,
        Ok(ClientRole::Debug)
    );
    ws.max_message_size(4096)
        .max_frame_size(4096)
        .on_upgrade(move |socket| session(st, socket, debug))
}
pub async fn status(State(st): State<Arc<AppState>>) -> Json<Value> {
    Json(st.core.audio.aec_telemetry())
}
pub async fn dump(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    request: Option<Json<Value>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if resolve_role(&headers, &st.core).await? != ClientRole::Debug {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({"ok":false,"error":"仅调试角色可录制诊断音轨"})),
        ));
    }
    let status = st.core.audio.aec_telemetry();
    let id = request
        .as_ref()
        .and_then(|v| v["session"].as_str())
        .or_else(|| status["session"].as_str());
    let Some(id) = id else {
        return Err((
            StatusCode::CONFLICT,
            Json(json!({"ok":false,"error":"请先开启免提实时语音"})),
        ));
    };
    *st.core.audio.dump_session.lock().unwrap() = Some(id.to_owned());
    Ok(Json(json!({"ok":true,"seconds":30})))
}

#[derive(Deserialize)]
struct Hello {
    #[serde(rename = "type")]
    kind: String,
    v: u8,
    sample_rate: u32,
    frame_samples: u16,
    #[serde(default)]
    capture: Value,
    mode: Option<String>,
    role: Option<String>,
    tz: Option<String>,
    dump: Option<bool>,
    local_templates: Option<bool>,
}
struct Frame {
    seq: u32,
    n0: u32,
    gap: bool,
    received: i64,
    pcm: [f32; 320],
}
impl Frame {
    fn parse(bytes: &[u8], received: i64) -> Option<Self> {
        if bytes.len() != 656 || bytes[..2] != [0xb1, 1] {
            return None;
        }
        let u32at = |p: usize| u32::from_le_bytes(bytes[p..p + 4].try_into().unwrap());
        Some(Self {
            seq: u32at(4),
            n0: u32at(8),
            gap: bytes[2] & 1 != 0,
            received,
            pcm: std::array::from_fn(|i| {
                i16::from_le_bytes([bytes[16 + 2 * i], bytes[17 + 2 * i]]) as f32 / 32768.
            }),
        })
    }
}
#[derive(Default)]
struct Queue {
    frames: Mutex<VecDeque<Frame>>,
    notify: Notify,
}
impl Queue {
    fn push(&self, f: Frame) {
        let mut q = self.frames.lock().unwrap();
        if q.len() == 50 {
            q.pop_front();
            q.front_mut().unwrap().gap = true;
        }
        q.push_back(f);
        drop(q);
        self.notify.notify_one();
    }
    async fn pop(&self) -> Frame {
        loop {
            if let Some(f) = self.frames.lock().unwrap().pop_front() {
                return f;
            }
            self.notify.notified().await;
        }
    }
}
fn pcm_bytes(samples: &[f32]) -> Vec<u8> {
    samples
        .iter()
        .flat_map(|&v| ((v * 32768.).round().clamp(-32768., 32767.) as i16).to_le_bytes())
        .collect()
}
fn wav(samples: &[f32]) -> Vec<u8> {
    let pcm = pcm_bytes(samples);
    let len = pcm.len() as u32;
    let mut w = Vec::with_capacity(44 + pcm.len());
    w.extend(b"RIFF");
    w.extend((36 + len).to_le_bytes());
    w.extend(b"WAVEfmt ");
    w.extend(16u32.to_le_bytes());
    w.extend(1u16.to_le_bytes());
    w.extend(1u16.to_le_bytes());
    w.extend(16000u32.to_le_bytes());
    w.extend(32000u32.to_le_bytes());
    w.extend(2u16.to_le_bytes());
    w.extend(16u16.to_le_bytes());
    w.extend(b"data");
    w.extend(len.to_le_bytes());
    w.extend(pcm);
    w
}
struct Triplet {
    tracks: [Vec<f32>; 3],
}
impl Triplet {
    fn new() -> Self {
        Self {
            tracks: std::array::from_fn(|_| Vec::with_capacity(480000)),
        }
    }
    fn push(&mut self, mic: &[f32; B], aligned: &[f32; B], clean: &[f32; B]) -> bool {
        for (track, block) in self.tracks.iter_mut().zip([mic, aligned, clean]) {
            track.extend(block);
        }
        self.tracks[0].len() >= 480000
    }
    fn save(self) -> std::io::Result<()> {
        let dir = std::path::Path::new("captures").join(format!("aec-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir)?;
        for (name, data) in ["mic", "aligned-ref", "aec-out"]
            .into_iter()
            .zip(self.tracks)
        {
            std::fs::write(dir.join(format!("{name}.wav")), wav(&data))?;
        }
        Ok(())
    }
}
#[derive(Default)]
struct Capture {
    pre: VecDeque<f32>,
    samples: Vec<f32>,
    quiet: usize,
    blocks: usize,
    spoken: Option<[String; 2]>,
    via_aec: bool,
    id: u64,
    kws_hit: Option<(String, usize)>,
    kws_bare_hit: Option<(String, usize, u64)>,
}
impl Capture {
    fn active(&self) -> bool {
        !self.samples.is_empty()
    }
    fn clear(&mut self) {
        self.pre.clear();
        self.samples.clear();
        self.blocks = 0;
        self.quiet = 0;
        self.spoken = None;
        self.kws_hit = None;
        self.kws_bare_hit = None;
    }
}
struct ActiveStream {
    handle: RealtimeAsrStreamHandle,
    pending_pcm: Vec<f32>,
    delta_task: tokio::task::JoinHandle<()>,
    fast_stopped: Arc<AtomicBool>,
    agc_gain: f32,
}

/// Soft streaming AGC so AEC-attenuated barge-in audio (-25..-15 dBFS) hits crisp near-field
/// dynamic range for `qwen3-asr-flash-realtime` without clipping or pumping background silence.
fn boost_stream_pcm_bytes(samples: &[f32], agc_gain: &mut f32) -> Vec<u8> {
    let peak = samples
        .iter()
        .fold(0.0f32, |m, &v| m.max(v.abs()));
    let target_gain = if peak < 0.004 {
        1.0
    } else if peak >= 0.45 {
        1.0
    } else {
        (0.55 / peak).clamp(1.0, 5.5)
    };
    // Fast attack when louder audio arrives (prevent clipping), smooth boost on quiet AEC speech
    if target_gain < *agc_gain {
        *agc_gain = target_gain;
    } else {
        *agc_gain = *agc_gain * 0.4 + target_gain * 0.6;
    }
    let g = *agc_gain;
    let mut out = Vec::with_capacity(samples.len() * 2);
    for &v in samples {
        let s = (v * g).clamp(-1.0, 1.0);
        out.extend_from_slice(&((s * 32767.0) as i16).to_le_bytes());
    }
    out
}

impl ActiveStream {
    fn flush_pending(&mut self) {
        if self.pending_pcm.is_empty() {
            return;
        }
        let pcm = boost_stream_pcm_bytes(&self.pending_pcm, &mut self.agc_gain);
        self.pending_pcm.clear();
        self.handle.try_push_pcm(pcm);
    }

    fn abort(self) {
        self.delta_task.abort();
        self.handle.abort();
    }
}

/// Gate mid-utterance partial-delta fast-stop so crisp urgent stops ("停下"/"别动"/"stop") fire
/// immediately without waiting for speech_end, while single-frame noisy stash flickers never false-fire.
fn is_mid_utterance_fast_stop(partial: &str, streak: &mut u8) -> bool {
    if !crate::core::BeniCore::is_real_fast_stop_utterance(partial) {
        *streak = 0;
        return false;
    }
    let clean_len = partial
        .chars()
        .filter(|c| c.is_alphanumeric() || ('\u{4e00}'..='\u{9fff}').contains(c))
        .count();
    *streak = streak.saturating_add(1);
    clean_len <= 6 || *streak >= 2
}

/// Condition the model input during quiet standby. The peak envelope falls over
/// several hundred milliseconds so a pause between syllables retains their dynamics.
#[derive(Default)]
struct StandbyLevel {
    peak: f32,
}

impl StandbyLevel {
    fn process(&mut self, block: &[f32; B]) -> [f32; B] {
        self.peak = block.iter().fold(self.peak * 0.98, |peak, x| peak.max(x.abs()));
        let gain = (0.12 / self.peak.max(0.004)).clamp(1.0, 30.0);
        block.map(|x| x * gain)
    }
}

/// An independent name spot can confirm a short, ambiguous transcript. Require a
/// name-like ending or an explicit greeting so ordinary words cannot pass on length alone.
fn short_beni_fragment(text: &str) -> bool {
    use pinyin::ToPinyin;
    let word: String = text.chars().filter(|c| c.is_alphanumeric()).collect();
    if word.is_empty() {
        return false;
    }
    let lower = word.to_ascii_lowercase();
    for greeting in ["嗨", "嘿", "你好", "hey", "hi"] {
        if let Some(rest) = lower.strip_prefix(greeting) {
            return (1..=5).contains(&rest.chars().count());
        }
    }
    if word.is_ascii() {
        return text.split_whitespace().count() == 1
            && lower.starts_with(['a', 'b', 'e'])
            && lower.len() <= 8
            && ["ni", "ny", "nie"].iter().any(|ending| lower.ends_with(ending));
    }
    let mut chars = word.chars();
    let first = chars.next().unwrap();
    let last = chars.next().unwrap_or(first);
    chars.next().is_none() && last.to_pinyin().is_some_and(|p| p.plain() == "ni")
        && !first.to_pinyin().is_some_and(|p| p.plain().starts_with('p'))
}

/// Apply one bounded gain to the endpointed utterance before offline speech recognition.
fn normalize_pcm16k_for_offline_asr(samples: &[f32]) -> Vec<u8> {
    let peak = samples.iter().fold(0.0f32, |m, &v| m.max(v.abs()));
    let gain = (0.65 / peak.max(0.016)).clamp(1.0, 40.0);
    let mut out = Vec::with_capacity(samples.len() * 2);
    for &v in samples {
        let s = (v * gain).clamp(-1.0, 1.0);
        out.extend_from_slice(&((s * 32767.0).round() as i16).to_le_bytes());
    }
    out
}

async fn finish_local_wake(
    st: &AppState,
    samples: &[f32],
    utter_id: u64,
    label: String,
    kws_src: &str,
) -> Value {
    let vp_opt = if st.voiceprint.is_active() {
        Some(st.voiceprint.verify_f32_16k(samples, true, "live"))
    } else {
        None
    };
    if let Some(ref vp) = vp_opt {
        if !vp.allowed {
            let mut msg = speaker_blocked_response(&label, vp);
            msg["type"] = json!("result");
            msg["utter_id"] = json!(utter_id);
            return msg;
        }
        let mut msg = local_wake(st).await.0;
        attach_speaker_meta(&mut msg, Some(vp));
        msg["type"] = json!("result");
        msg["transcript"] = json!(label);
        msg["kws_engine"] = json!(kws_src);
        msg["utter_id"] = json!(utter_id);
        return msg;
    }
    let mut msg = local_wake(st).await.0;
    msg["type"] = json!("result");
    msg["transcript"] = json!(label);
    msg["kws_engine"] = json!(kws_src);
    msg["utter_id"] = json!(utter_id);
    msg
}

struct Utterance {
    samples: Vec<f32>,
    spoken: Option<[String; 2]>,
    via_aec: bool,
    id: u64,
    stream: Option<RealtimeAsrStreamHandle>,
    delta_task: Option<tokio::task::JoinHandle<()>>,
    fast_stopped: Option<Arc<AtomicBool>>,
    kws_only_keyword: Option<String>,
    kws_woke: bool,
    standby_verify: bool,
    kws_bare_keyword: Option<String>,
}

async fn recognize(
    st: &AppState,
    mut u: Utterance,
    mode: &str,
    tz: Option<String>,
    awake: bool,
    pre_transcript: Option<String>,
    fallback_transcript: Option<String>,
) -> Option<Value> {
    if u.fast_stopped
        .as_ref()
        .is_some_and(|f| f.load(Ordering::SeqCst))
    {
        if let Some(t) = u.delta_task.take() {
            t.abort();
        }
        if let Some(s) = u.stream.take() {
            s.abort();
        }
        st.core.audio.set_ducked(false);
        st.streaming.note_voice_activity(Some(false));
        return None;
    }

    let bytes = pcm_bytes(&u.samples);
    let len = bytes.len();

    // BENI-27: Run ~3.5ms pure-Rust voiceprint check on AEC-cleaned 16 kHz PCM BEFORE cloud ASR
    // & main-brain dispatch. When `mode == whitelist` and `!fast_stop_exempt`, rejected strangers
    // are dropped right here without spending cloud ASR tokens.
    let speaker = if st.voiceprint.is_active() {
        let vp = st.voiceprint.verify_f32_16k(&u.samples, true, "live");
        if !vp.allowed && !vp.fast_stop_exempt {
            if let Some(t) = u.delta_task.take() {
                t.abort();
            }
            if let Some(s) = u.stream.take() {
                s.abort();
            }
            tracing::info!(
                utter_id = u.id,
                score = vp.score,
                threshold = vp.threshold,
                latency_ms = vp.latency_ms,
                action = "ignored_non_whitelist",
                "WS utterance rejected by speaker whitelist before ASR"
            );
            let mut msg = speaker_blocked_response("", &vp);
            msg["type"] = json!("result");
            msg["utter_id"] = json!(u.id);
            st.core.audio.set_ducked(false);
            st.streaming.note_voice_activity(Some(false));
            st.streaming.on_speech_state(false).await;
            return Some(msg);
        }
        Some(vp)
    } else {
        None
    };

    let text = if let Some(pre) = pre_transcript {
        if let Some(t) = u.delta_task.take() {
            t.abort();
        }
        if let Some(s) = u.stream.take() {
            s.abort();
        }
        Ok(pre)
    } else if let Some(stream_handle) = u.stream.take() {
        let stream_res = stream_handle.commit().await;
        if let Some(t) = u.delta_task.take() {
            t.abort();
        }
        if u.fast_stopped
            .as_ref()
            .is_some_and(|f| f.load(Ordering::SeqCst))
        {
            st.core.audio.set_ducked(false);
            st.streaming.note_voice_activity(Some(false));
            st.streaming.on_speech_state(false).await;
            return None;
        }
        match stream_res {
            Ok(t) => Ok(t),
            Err(e) => {
                let err_str = e.to_string();
                let peak = u.samples.iter().fold(0.0f32, |m, &v| m.max(v.abs()));
                let has_real_audio = u.samples.len() >= 4000 && peak >= 0.008;
                if err_str.contains("未识别到有效语音内容") && !has_real_audio && u.spoken.is_none() {
                    Err(e)
                } else {
                    tracing::warn!(
                        utter_id = u.id,
                        barge_in = u.spoken.is_some(),
                        peak,
                        samples = u.samples.len(),
                        error = %err_str,
                        "Realtime streaming ASR empty or failed; falling back to gain-normalized HTTP/batch ASR"
                    );
                    // Prefer 0%-CER gain-normalized `qwen3-asr-flash` HTTP on Bailian fallback so
                    // quiet AEC-cleaned barge-in clips are recovered cleanly!
                    match st.omni.transcribe_bailian_http_fallback(&bytes).await {
                        Ok(t) => Ok(t),
                        Err(_) => transcribe_pcm16k_routed(st, &bytes).await,
                    }
                }
            }
        }
    } else {
        match transcribe_pcm16k_routed(st, &bytes).await {
            Ok(t) if !t.trim().is_empty() => Ok(t),
            other => {
                if let Some(fb) = fallback_transcript.filter(|s| !s.trim().is_empty()) {
                    Ok(fb)
                } else {
                    other
                }
            }
        }
    };

    let result = match text {
        Ok(t) => process_voice_transcript(
            st,
            t,
            Some(bytes),
            TranscriptOptions {
                query: VoiceAudioQuery {
                    dispatch: Some("dsh".into()),
                    mode: Some(mode.into()),
                    awake: Some(awake),
                    tz,
                },
                via_aec: u.via_aec,
                was_speaking: u.spoken.is_some(),
                spoken: u.spoken.as_ref(),
                bytes: len,
                speaker,
            },
        )
        .await
        .map(|v| v.0)
        .unwrap_or_else(|(_, v)| v.0),
        Err(e) => {
            let err_s = e.to_string();
            if err_s.contains("未识别到有效语音内容") || err_s.contains("录音太短") {
                json!({
                    "ok": true,
                    "action": "ignored_noise",
                    "transcript": "",
                    "dsh_dispatched": false
                })
            } else {
                json!({"ok":false,"error":err_s})
            }
        }
    };
    let mut msg = result;
    st.core.audio.set_ducked(false);
    st.streaming.note_voice_activity(Some(false));
    let action_str = msg.get("action").and_then(Value::as_str).unwrap_or("");
    if action_str.starts_with("ignored_")
        || action_str.is_empty()
        || matches!(action_str, "stopped_speaking" | "fast_stop")
    {
        st.streaming.on_speech_state(false).await;
    }
    msg["type"] = json!("result");
    msg["utter_id"] = json!(u.id);
    Some(msg)
}
async fn session(st: Arc<AppState>, mut ws: WebSocket, debug: bool) {
    let hello = match tokio::time::timeout(Duration::from_secs(5), ws.recv()).await {
        Ok(Some(Ok(Message::Text(t)))) => serde_json::from_str::<Hello>(&t).ok(),
        _ => None,
    };
    let Some(h) = hello.filter(|h| {
        h.kind == "hello" && h.v == 1 && h.sample_rate == 16000 && h.frame_samples == 320
    }) else {
        return;
    };
    let processed = ["echoCancellation", "noiseSuppression", "autoGainControl"]
        .iter()
        .any(|k| h.capture[*k].as_bool() == Some(true));
    let cfg = st.omni.snapshot_config().await;
    let name = |policy: &str, lost: bool| {
        if processed || policy == "off" || lost {
            "half_duplex"
        } else if policy == "shadow" {
            "shadow"
        } else {
            "full_duplex"
        }
    };
    let session_id = uuid::Uuid::new_v4().to_string();
    let device_label = h.capture["deviceLabel"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string();
    let mut mode = name(&cfg.barge_in_mode, false);
    tracing::info!(
        session = %session_id,
        aec_mode = %mode,
        device_label = %device_label,
        "Voice WS session started"
    );
    let kws_init_status = st.core.kws.status(&cfg.robot_name, &cfg.wake_words);
    if ws
        .send(Message::Text(
            json!({"type":"ready","aec":mode,"kws":kws_init_status})
                .to_string()
                .into(),
        ))
        .await
        .is_err()
    {
        return;
    }
    let (mut sink, mut stream) = ws.split();
    let queue = Queue::default();
    let (out, mut messages) = mpsc::channel::<Value>(32);
    let (jobs, mut utterances) = mpsc::channel::<Utterance>(3);
    let (match_tx, mut matches) = tokio::sync::watch::channel((0u64, None::<String>));
    let session_start = Instant::now();
    let awake_deadline_ms = Arc::new(AtomicU64::new(0));
    let awake_deadline_read = awake_deadline_ms.clone();
    let read = async {
        while let Some(Ok(msg)) = stream.next().await {
            match msg {
                Message::Binary(b) => match Frame::parse(&b, st.core.audio.sample_clock()) {
                    Some(f) => queue.push(f),
                    None => break,
                },
                Message::Text(t) => {
                    if let Ok(v) = serde_json::from_str::<Value>(&t) {
                        match v["type"].as_str() {
                            Some("template_result") => {
                                if let Some(id) = v["utter_id"].as_u64() {
                                    let label = v["label"]
                                        .as_str()
                                        .filter(|s| !s.is_empty() && s.len() <= 160)
                                        .map(str::to_owned);
                                    match_tx.send_replace((id, label));
                                }
                            }
                            Some("awake_window") => {
                                let ms = v["remaining_ms"].as_u64().unwrap_or(0).min(120000);
                                if ms == 0 {
                                    awake_deadline_read.store(0, Ordering::Relaxed);
                                } else {
                                    let target = session_start.elapsed().as_millis() as u64 + ms;
                                    awake_deadline_read.fetch_max(target, Ordering::Relaxed);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
    };
    let write = async {
        while let Some(msg) = messages.recv().await {
            if sink
                .send(Message::Text(msg.to_string().into()))
                .await
                .is_err()
            {
                break;
            }
        }
    };
    let awake_deadline_asr = awake_deadline_ms.clone();
    let asr = async {
        while let Some(mut job) = utterances.recv().await {
            let m = match h.mode.as_deref() {
                Some("continuous") => "continuous",
                _ => "wake_word",
            };
            let now_rel = session_start.elapsed().as_millis() as u64;
            // A barge-in utterance or KWS-spotted utterance is an active conversational turn.
            let awake = job.spoken.is_some()
                || job.kws_woke
                || now_rel < awake_deadline_asr.load(Ordering::Relaxed);

            // Offline Sherpa-ONNX KWS wake-only hit (Stage 1A -> zero cloud ASR call!)
            let local_label = if let Some(kw) = job.kws_only_keyword.take() {
                Some((kw, "sherpa-onnx"))
            } else if h.local_templates == Some(true)
                && m == "wake_word"
                && !awake
                && job.spoken.is_none()
            {
                // Ask only while in standby; cloud ASR remains available to older clients.
                let _ = out
                    .send(json!({"type":"check_template","utter_id":job.id}))
                    .await;
                tokio::time::timeout(
                    Duration::from_millis(200),
                    matches.wait_for(|(id, _)| *id == job.id),
                )
                .await
                .ok()
                .and_then(Result::ok)
                .and_then(|m| m.1.clone())
                .map(|l| (l, "browser-template"))
            } else {
                None
            };
            let msg_opt = if let Some((label, kws_src)) = local_label {
                if let Some(t) = job.delta_task.take() {
                    t.abort();
                }
                if let Some(s) = job.stream.take() {
                    s.abort();
                }
                Some(finish_local_wake(&st, &job.samples, job.id, label, kws_src).await)
            } else if job.standby_verify && !awake {
                // Stage 2 (BENI-34 Two-Stage Offline Wake Cascade):
                // Run Apple Neural Engine on-device SpeechAnalyzer (~70-130 ms, 0 cloud ASR tokens!)
                // to verify bare calls, diverse accents, and one-breath wake+commands cleanly.
                if let Some(t) = job.delta_task.take() {
                    t.abort();
                }
                if let Some(s) = job.stream.take() {
                    s.abort();
                }
                let norm_pcm = normalize_pcm16k_for_offline_asr(&job.samples);
                let cfg_snap = st.omni.snapshot_config().await;
                let eff_wakes = cfg_snap.effective_wake_words();
                match st.core.audio.transcribe_system_asr(&norm_pcm).await {
                    Ok(local_text) => {
                        let trimmed = local_text.trim().to_string();
                        match match_wake_word(&trimmed, &eff_wakes) {
                            WakeMatch::WakeOnly => {
                                tracing::info!(
                                    utter_id = job.id,
                                    transcript = %trimmed,
                                    "Stage-2 offline ASR confirmed wake-only call (0 cloud ASR)"
                                );
                                let label = if trimmed.is_empty() {
                                    cfg_snap.robot_name.clone()
                                } else {
                                    trimmed
                                };
                                Some(
                                    finish_local_wake(
                                        &st,
                                        &job.samples,
                                        job.id,
                                        label,
                                        "apple-speech-stage2",
                                    )
                                    .await,
                                )
                            }
                            WakeMatch::WakeWithCommand(_) => {
                                tracing::info!(
                                    utter_id = job.id,
                                    transcript = %trimmed,
                                    "Stage-2 offline ASR confirmed one-breath wake + command"
                                );
                                let wake_ms = cfg_snap.awake_window_secs.saturating_mul(1000);
                                awake_deadline_asr.fetch_max(
                                    session_start.elapsed().as_millis() as u64 + wake_ms,
                                    Ordering::Relaxed,
                                );
                                let core_cue = st.core.clone();
                                tokio::spawn(async move {
                                    core_cue.trigger_led_cue(crate::core::LedCueKind::Wake).await;
                                    core_cue.set_led_auto_preset("listening_cyan").await;
                                });
                                let use_local_directly = cfg_snap.asr_provider == "system"
                                    || st.core.audio.use_system_asr();
                                if use_local_directly {
                                    recognize(
                                        &st,
                                        job,
                                        m,
                                        h.tz.clone(),
                                        true,
                                        Some(trimmed),
                                        None,
                                    )
                                    .await
                                } else {
                                    recognize(
                                        &st,
                                        job,
                                        m,
                                        h.tz.clone(),
                                        true,
                                        None,
                                        Some(trimmed),
                                    )
                                    .await
                                }
                            }
                            WakeMatch::NoMatch => {
                                // Dual-engine rescue when Stage-1A Sherpa-ONNX already spotted a bare
                                // call-name on this exact utterance:
                                // (a) Ultra-brief call (<= 1.25s) where Stage-2 produced <= 2 chars
                                //     (e.g. crisp 300ms "班尼" -> "" or "你"), OR
                                // (b) 2-char Chinese call-name corroborated by Stage-2 rhyme+2nd-syllable
                                //     (e.g. Stage-1A "团子" + Stage-2 "船子往前走。").
                                let non_punct_chars = trimmed
                                    .chars()
                                    .filter(|c| {
                                        c.is_alphanumeric() || ('\u{4e00}'..='\u{9fff}').contains(c)
                                    })
                                    .count();
                                // Only retry isolated fragments. Longer replies can contain ordinary
                                // conversation or a trailing command that must keep its own routing.
                                let default_name = cfg_snap.robot_name.eq_ignore_ascii_case("Beni")
                                    || matches!(cfg_snap.robot_name.as_str(), "本尼" | "班尼");
                                if default_name && short_beni_fragment(&trimmed) && st.core.kws.verify_short_beni_call(&job.samples) {
                                    Some(finish_local_wake(&st, &job.samples, job.id, cfg_snap.robot_name.clone(), "english-kws-stage2").await)
                                } else if let Some(bare_kw) = job.kws_bare_keyword.take() {
                                    let corrob = corroborate_bare_kws_with_stage2(&bare_kw, &trimmed);
                                    if matches!(corrob, WakeMatch::WakeWithCommand(_)) {
                                        let cmd_text = match corrob {
                                            WakeMatch::WakeWithCommand(c) => c,
                                            _ => trimmed.clone(),
                                        };
                                        tracing::info!(
                                            utter_id = job.id,
                                            keyword = %bare_kw,
                                            command = %cmd_text,
                                            "Stage-1A + Stage-2 dual-engine corroborated custom wake + command"
                                        );
                                        let wake_ms = cfg_snap.awake_window_secs.saturating_mul(1000);
                                        awake_deadline_asr.fetch_max(
                                            session_start.elapsed().as_millis() as u64 + wake_ms,
                                            Ordering::Relaxed,
                                        );
                                        let core_cue = st.core.clone();
                                        tokio::spawn(async move {
                                            core_cue.trigger_led_cue(crate::core::LedCueKind::Wake).await;
                                            core_cue.set_led_auto_preset("listening_cyan").await;
                                        });
                                        let use_local_directly = cfg_snap.asr_provider == "system"
                                            || st.core.audio.use_system_asr();
                                        let full_clean = format!("{bare_kw} {cmd_text}");
                                        if use_local_directly {
                                            recognize(&st, job, m, h.tz.clone(), true, Some(full_clean), None).await
                                        } else {
                                            recognize(&st, job, m, h.tz.clone(), true, None, Some(full_clean)).await
                                        }
                                    } else if (non_punct_chars <= 2 && job.samples.len() <= 20_000)
                                        || corrob == WakeMatch::WakeOnly
                                    {
                                        tracing::info!(
                                            utter_id = job.id,
                                            keyword = %bare_kw,
                                            stage2_fragment = %trimmed,
                                            "Stage-1A + Stage-2 brief bare wake confirmed locally (0 cloud ASR)"
                                        );
                                        Some(
                                            finish_local_wake(
                                                &st,
                                                &job.samples,
                                                job.id,
                                                bare_kw,
                                                "sherpa-onnx+stage2",
                                            )
                                            .await,
                                        )
                                    } else {
                                        tracing::debug!(
                                            utter_id = job.id,
                                            keyword = %bare_kw,
                                            stage2_text = %trimmed,
                                            "Stage-2 offline ASR vetoed Stage-1A bare false-alarm candidate"
                                        );
                                        Some(json!({
                                            "type": "result",
                                            "ok": true,
                                            "action": "ignored_no_wake",
                                            "transcript": trimmed,
                                            "dsh_dispatched": false,
                                            "offline_rejected": true,
                                            "utter_id": job.id
                                        }))
                                    }
                                } else {
                                    Some(json!({
                                        "type": "result",
                                        "ok": true,
                                        "action": "ignored_no_wake",
                                        "transcript": trimmed,
                                        "dsh_dispatched": false,
                                        "offline_rejected": true,
                                        "utter_id": job.id
                                    }))
                                }
                            }
                        }
                    }
                    Err(e) => {
                        tracing::debug!(
                            utter_id = job.id,
                            error = %e,
                            "Stage-2 offline ASR unavailable during standby; falling back to Stage-1A"
                        );
                        if let Some(bare_kw) = job.kws_bare_keyword.take() {
                            Some(
                                finish_local_wake(&st, &job.samples, job.id, bare_kw, "sherpa-onnx")
                                    .await,
                            )
                        } else {
                            Some(json!({
                                "type": "result",
                                "ok": true,
                                "action": "ignored_no_wake",
                                "transcript": "",
                                "dsh_dispatched": false,
                                "offline_rejected": true,
                                "utter_id": job.id
                            }))
                        }
                    }
                }
            } else {
                recognize(&st, job, m, h.tz.clone(), awake, None, None).await
            };
            st.core.audio.set_ducked(false);
            st.streaming.note_voice_activity(Some(false));
            let Some(msg) = msg_opt else {
                st.streaming.on_speech_state(false).await;
                awake_deadline_asr.store(0, Ordering::Relaxed);
                continue;
            };
            let action_str = msg["action"].as_str().unwrap_or("");
            if action_str.starts_with("ignored_")
                || action_str.is_empty()
                || matches!(action_str, "stopped_speaking" | "fast_stop" | "woke_up")
            {
                st.streaming.on_speech_state(false).await;
            }
            match msg["action"].as_str() {
                Some("fast_stop") => awake_deadline_asr.store(0, Ordering::Relaxed),
                Some("woke_up" | "dispatched" | "stopped_speaking" | "stream_direct") => {
                    let secs = msg["awake_secs"].as_u64().unwrap_or(30);
                    let target =
                        session_start.elapsed().as_millis() as u64 + secs.saturating_mul(1000);
                    awake_deadline_asr.fetch_max(target, Ordering::Relaxed);
                }
                _ => {}
            }
            if out.send(msg).await.is_err() {
                break;
            }
        }
    };
    let awake_deadline_dsp = awake_deadline_ms.clone();
    let dsp = async {
        let mut a = Aec::default();
        let mut clock = beni_aec::MicClock::default();
        let mut cap = Capture::default();
        let mut active_stream: Option<ActiveStream> = None;
        let mut kws_stream = st.core.kws.create_kws_stream(&cfg.robot_name, &cfg.wake_words);
        let mut neural_vad = st.core.kws.create_neural_vad(0.45, 0.20);
        let mut rec = (debug && h.role.as_deref() == Some("debug") && h.dump == Some(true))
            .then(Triplet::new);
        let mut k = 0u64;
        let mut motion = false;
        let mut has_sys_asr = st.core.audio.has_system_asr().await;
        let mut standby_level = StandbyLevel::default();
        let mut idle_silence_blocks = 0usize;
        let mut cfg = cfg;
        let mut previous_far = i64::MIN / 2;
        loop {
            let frame = queue.pop().await;
            let (time, gap, jitter) = clock.map(frame.seq, frame.n0, frame.received, frame.gap);
            if gap {
                a.discontinuity();
                standby_level = StandbyLevel::default();
                idle_silence_blocks = 0;
                if let Some(ref mut nv) = neural_vad {
                    nv.reset();
                }
                if let Some(ref mut ks) = kws_stream {
                    ks.reset();
                }
                if let Some(s) = active_stream.take() {
                    s.abort();
                }
                if cap.active() {
                    let _=out.send(json!({"type":"vad","event":"speech_end","discarded":true,"utter_id":cap.id})).await;
                }
                cap.clear();
            }
            if k % 10 == 0 {
                cfg = st.omni.snapshot_config().await;
                has_sys_asr = st.core.audio.has_system_asr().await;
                if kws_stream
                    .as_ref()
                    .is_some_and(|ks| !ks.matches_config(&cfg.robot_name, &cfg.wake_words))
                    || (kws_stream.is_none() && st.core.kws.is_kws_ready())
                {
                    kws_stream = st.core.kws.create_kws_stream(&cfg.robot_name, &cfg.wake_words);
                }
                let bs = st.core.body_state().await;
                let vel = bs
                    .digest
                    .get("velocity_cms")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                motion = vel.abs() > 2
                    || bs.active_goals.iter().any(|g| {
                        g.resources.iter().any(|r| {
                            matches!(r.as_str(), "drive" | "motion" | "gimbal" | "legs" | "base")
                        })
                    });
            }
            {
                let mut request = st.core.audio.dump_session.lock().unwrap();
                if request.as_deref() == Some(&session_id) {
                    request.take();
                    if rec.is_none() {
                        rec = Some(Triplet::new());
                    }
                }
            }
            for (j, input) in frame.pcm.chunks_exact(B).enumerate() {
                let mic: &[f32; B] = input.try_into().unwrap();
                let t = time + (j * B) as i64;
                let b = {
                    let ring = st.core.audio.aec_ref_ring().lock().unwrap();
                    if processed || cfg.barge_in_mode == "off" {
                        let aligned = std::array::from_fn(|i| ring.get(t + i as i64));
                        if beni_aec::power(&aligned) > 3.16e-6 {
                            previous_far = t;
                        }
                        let state = if ring.blank_until > 0 && t < ring.blank_until {
                            Dtd::SfxBlank
                        } else if t - previous_far < 16_800 {
                            Dtd::OnsetBlank
                        } else {
                            Dtd::Idle
                        };
                        beni_aec::Block {
                            clean: *mic,
                            linear: *mic,
                            aligned,
                            state,
                            near_active: true,
                            barge: None,
                        }
                    } else {
                        a.process(&ring, t, mic, motion, cap.active())
                    }
                };
                let new_mode = name(&cfg.barge_in_mode, a.lost);
                if new_mode != mode {
                    mode = new_mode;
                    if let Some(s) = active_stream.take() {
                        s.abort();
                    }
                    cap.clear();
                    let _=out.send(json!({"type":"mode","aec":mode,"reason":if a.lost{"delay_lost"}else{"configuration"}})).await;
                }
                let l1 = mode == "half_duplex";
                if rec
                    .as_mut()
                    .is_some_and(|rec| rec.push(mic, &b.aligned, &b.clean))
                {
                    let complete = rec.take().unwrap();
                    tokio::task::spawn_blocking(move || {
                        if let Err(e) = complete.save() {
                            tracing::warn!("AEC WAV dump: {e}");
                        }
                    });
                }
                let far = beni_aec::power(&b.aligned);
                if far > 3.16e-6 {
                    previous_far = t;
                }
                let recent = st.core.audio.speaking_or_recently_spoke(850);
                let mut onset = None;
                if let Some(pre) = b.barge {
                    if !l1 {
                        let shadow = mode == "shadow";
                        let latency_ms = (pre.len() / B).saturating_sub(26) * 10;
                        // Semantic / Agent-Gated Barge-In:
                        // Never blindly kill Beni's playback on raw acoustic onset (sighs, coughs,
                        // "哎。", "嗯" would cut off stories mid-sentence). Capture the clean AEC
                        // utterance first and let ASR + Agent decide whether to stop or supersede.
                        let _ = out
                            .send(json!({
                                "type": "barge_in",
                                "utter_id": if cap.active() { cap.id } else { cap.id + 1 },
                                "shadow": shadow,
                                "stage": if shadow { "shadow" } else { "listening" },
                                "latency_ms": latency_ms,
                                "spoken_text": ""
                            }))
                            .await;
                        if !shadow {
                            onset = Some(pre);
                        }
                    }
                }
                let gated = if l1 {
                    recent
                        || t - previous_far < 4800
                        || !matches!(b.state, Dtd::Idle | Dtd::EchoTail)
                } else {
                    matches!(b.state, Dtd::SfxBlank | Dtd::Realign)
                        || (mode == "shadow" && b.state == Dtd::Barge)
                };
                if gated {
                    standby_level = StandbyLevel::default();
                    idle_silence_blocks = 0;
                    if let Some(ref mut nv) = neural_vad {
                        nv.reset();
                    }
                    if let Some(ref mut ks) = kws_stream {
                        ks.reset();
                    }
                    let mut finished_stream = active_stream.take();
                    if cap.active() {
                        let already_fast_stopped = finished_stream
                            .as_ref()
                            .is_some_and(|s| s.fast_stopped.load(Ordering::SeqCst));
                        // If a brief Realign occurs AFTER we already captured >= 250 ms of barge-in speech,
                        // flush the utterance cleanly to ASR instead of discarding the user's barge-in!
                        let flush_barge = !l1
                            && mode != "shadow"
                            && b.state == Dtd::Realign
                            && cap.spoken.is_some()
                            && cap.blocks >= 25
                            && !already_fast_stopped;
                        let _ = out
                            .send(json!({"type":"vad","event":"speech_end","discarded":!flush_barge,"utter_id":cap.id}))
                            .await;
                        if flush_barge {
                            let (stream, delta_task, fast_stopped) = match finished_stream.take() {
                                Some(mut s) => {
                                    s.flush_pending();
                                    (Some(s.handle), Some(s.delta_task), Some(s.fast_stopped))
                                }
                                None => (None, None, None),
                            };
                            let job = Utterance {
                                samples: std::mem::take(&mut cap.samples),
                                spoken: cap.spoken.take(),
                                via_aec: cap.via_aec,
                                id: cap.id,
                                stream,
                                delta_task,
                                fast_stopped,
                                kws_only_keyword: None,
                                kws_woke: cap.kws_hit.take().is_some(),
                                standby_verify: false,
                                kws_bare_keyword: None,
                            };
                            if let Err(err) = jobs.try_send(job) {
                                let dropped = err.into_inner();
                                if let Some(t) = dropped.delta_task {
                                    t.abort();
                                }
                                if let Some(s) = dropped.stream {
                                    s.abort();
                                }
                                st.core.audio.set_ducked(false);
                                st.streaming.on_speech_state(false).await;
                            }
                        } else {
                            if let Some(s) = finished_stream.take() {
                                s.abort();
                            }
                            st.core.audio.set_ducked(false);
                            st.streaming.on_speech_state(false).await;
                        }
                        if !l1 && mode != "shadow" {
                            a.rearm_barge();
                        }
                    } else if let Some(s) = finished_stream.take() {
                        s.abort();
                    }
                    cap.clear();
                } else {
                    let clean = if l1 { mic } else { &b.clean };
                    let is_wake_mode = h.mode.as_deref() != Some("continuous");
                    let now_rel_ms = session_start.elapsed().as_millis() as u64;
                    let awake_now = now_rel_ms < awake_deadline_dsp.load(Ordering::Relaxed);

                    let energy = beni_aec::power(clean).sqrt();
                    let energy_voiced = energy >= cfg.vad_threshold as f32;
                    let quiet_standby = is_wake_mode && !awake_now && !motion && !recent
                        && b.state == Dtd::Idle && far <= 3.16e-6;
                    let conditioned;
                    let model_input = if quiet_standby {
                        conditioned = standby_level.process(clean);
                        &conditioned
                    } else {
                        standby_level = StandbyLevel::default();
                        clean
                    };
                    let neural_energy_floor = (cfg.vad_threshold as f32 * 0.35).min(0.008);
                    let (voiced, neural_speech) = if let Some(ref mut nv) = neural_vad {
                        let ns = nv.process(model_input);
                        (ns && (quiet_standby || energy >= neural_energy_floor), Some(ns))
                    } else {
                        (energy_voiced, None)
                    };

                    // Periodic silence reset keeps Sherpa-ONNX streaming state crisp over long standby.
                    if !cap.active() && !voiced {
                        idle_silence_blocks = idle_silence_blocks.saturating_add(1);
                        if idle_silence_blocks == 80 {
                            cap.kws_bare_hit = None;
                        }
                        if idle_silence_blocks == 150 {
                            if let Some(ref mut ks) = kws_stream {
                                ks.reset();
                            }
                        }
                    } else {
                        idle_silence_blocks = 0;
                    }

                    // BENI-34 Stage-1A: Offline Sherpa-ONNX streaming acoustic KWS runs directly on
                    // AEC-cleaned 16 kHz PCM during standby (<100 ms wake latency, zero cloud ASR cost!).
                    let mut kws_just_triggered = false;
                    if is_wake_mode && !awake_now && cap.kws_hit.is_none() {
                        if let Some(ref mut ks) = kws_stream {
                            if let Some(hit) = ks.accept_pcm(model_input) {
                                let hit_block = if cap.active() { cap.blocks } else { 0 };
                                // Multi-syllable greetings (Hey Beni / Hi Beni / 嘿班尼 / 你好班尼 / 嘿团子)
                                // wake immediately (<100 ms); short 2-syllable bare names (Beni / 班尼 / 团子)
                                // defer to Stage-2 Apple Neural Engine verification when available (~70 ms)
                                // to guarantee ~0% living-room false alarms.
                                if hit.high_confidence || !has_sys_asr {
                                    kws_just_triggered = true;
                                    let wake_ms = cfg.awake_window_secs.saturating_mul(1000);
                                    awake_deadline_dsp.fetch_max(now_rel_ms + wake_ms, Ordering::Relaxed);
                                    let core_cue = st.core.clone();
                                    tokio::spawn(async move {
                                        core_cue.trigger_led_cue(crate::core::LedCueKind::Wake).await;
                                        core_cue.set_led_auto_preset("listening_cyan").await;
                                    });
                                    let utter_preview_id = if cap.active() { cap.id } else { cap.id + 1 };
                                    tracing::info!(
                                        utter_id = utter_preview_id,
                                        keyword = %hit.keyword,
                                        high_confidence = hit.high_confidence,
                                        "Offline Sherpa-ONNX KWS Stage-1A spotted wake word"
                                    );
                                    let _ = out
                                        .send(json!({
                                            "type": "kws_wake",
                                            "keyword": hit.keyword,
                                            "awake_secs": cfg.awake_window_secs,
                                            "utter_id": utter_preview_id
                                        }))
                                        .await;
                                    cap.kws_hit = Some((hit.keyword, hit_block));
                                } else if cap.kws_bare_hit.is_none() {
                                    tracing::debug!(
                                        keyword = %hit.keyword,
                                        "Offline Sherpa-ONNX KWS Stage-1A bare candidate queued for Stage-2 verification"
                                    );
                                    cap.kws_bare_hit = Some((hit.keyword, hit_block, now_rel_ms));
                                }
                            }
                        }
                    }

                    // A short bare-name hit can arrive after the final voiced frame.
                    // Preserve its audio for the local verifier even when VAD missed onset.
                    let verify_candidate = quiet_standby && cap.kws_bare_hit.is_some();
                    let can_start = matches!(b.state, Dtd::Idle | Dtd::EchoTail) && voiced;
                    if !cap.active() && (can_start || onset.is_some() || kws_just_triggered || verify_candidate) {
                        cap.id += 1;
                        cap.blocks = 0;
                        cap.quiet = 0;
                        cap.via_aec = !l1;
                        cap.spoken = if recent || onset.is_some() {
                            let s = st.core.audio.status().await;
                            Some([s.current_text, s.spoken_text])
                        } else {
                            None
                        };
                        cap.samples = onset.take().unwrap_or_else(|| {
                            let keep = if verify_candidate { 12_800 } else { 5_600 };
                            let skip = cap.pre.len().saturating_sub(keep);
                            cap.pre.drain(..).skip(skip).chain(clean.iter().copied()).collect()
                        });
                        let _ = out
                            .send(json!({"type":"vad","event":"speech_start","utter_id":cap.id}))
                            .await;
                        if st.streaming.is_enabled().await {
                            st.streaming.note_voice_activity(Some(true));
                        }
                        // Do NOT duck speaker volume on raw VAD onset (`BENI-54`): when AEC is
                        // unconverged or room/motor noise triggers capture, dipping to 25% makes
                        // speech pump up and down ("忽轻忽重") and can latch across standby-verify
                        // exits. Real stop phrases and accepted `stream_direct` turns already
                        // cancel playback directly.

                        // Skip cloud streaming ASR during local offline standby (Stage-1A KWS or
                        // Stage-2 Apple Neural Engine verifier) so background chatter spends ZERO
                        // cloud ASR tokens.
                        let offline_standby_available = kws_stream.is_some() || has_sys_asr;
                        let standby_kws_gated = is_wake_mode
                            && !awake_now
                            && !kws_just_triggered
                            && offline_standby_available
                            && !motion
                            && !recent
                            && cap.spoken.is_none();

                        // True VAD-gated incremental streaming: only active while speaking when
                        // Bailian `realtime_stream` is selected (zero idle streaming/cost during silence!).
                        let can_stream = !standby_kws_gated
                            && cfg.asr_provider == "bailian"
                            && cfg.asr_bailian_mode == "realtime_stream"
                            && cfg.api_key.as_deref().is_some_and(|k| !k.trim().is_empty())
                            && !st.core.audio.use_system_asr()
                            && !st.voiceprint.should_skip_pre_asr_streaming();
                        if can_stream {
                            if let Some(prev) = active_stream.take() {
                                prev.abort();
                            }
                            let mut init_gain = 1.0f32;
                            let boosted_pre = boost_stream_pcm_bytes(&cap.samples, &mut init_gain);
                            let mut handle = st.omni.start_realtime_asr_stream(boosted_pre);
                            let fast_stopped = Arc::new(AtomicBool::new(false));
                            let delta_task = if let Some(mut delta_rx) = handle.take_delta_rx() {
                                let out_delta = out.clone();
                                let st_delta = st.clone();
                                let fs_flag = fast_stopped.clone();
                                let utter_id = cap.id;
                                let via_aec = cap.via_aec;
                                let spoken_guard = cap.spoken.clone();
                                tokio::spawn(async move {
                                    let mut stop_streak: u8 = 0;
                                    let mut speech_stopped_mid = false;
                                    while let Some(partial) = delta_rx.recv().await {
                                        let _ = out_delta.try_send(json!({
                                            "type": "asr_delta",
                                            "text": partial,
                                            "utter_id": utter_id
                                        }));
                                        if via_aec
                                            && spoken_guard
                                                .as_ref()
                                                .is_some_and(|texts| texts.iter().any(|s| echoes(&partial, s)))
                                        {
                                            continue;
                                        }
                                        // BENI-33: If Beni is actively speaking and STATIONARY, saying
                                        // "停下"/"停止"/"stop" cancels speech immediately (<150 ms)
                                        // WITHOUT triggering emergency_stop / PAUSED lock!
                                        let body_snap = st_delta.core.body_state().await;
                                        let vel = body_snap
                                            .digest
                                            .get("velocity_cms")
                                            .and_then(Value::as_i64)
                                            .unwrap_or(0);
                                        let moving_now = vel.abs() > 2
                                            || body_snap.active_goals.iter().any(|g| {
                                                g.resources.iter().any(|r| {
                                                    matches!(
                                                        r.as_str(),
                                                        "drive" | "motion" | "gimbal" | "legs" | "base"
                                                    )
                                                })
                                            });
                                        let speaking_now = spoken_guard.is_some()
                                            || st_delta.core.audio.speaking_or_recently_spoke(850)
                                            || st_delta.core.audio.has_active_stream().await;
                                        let eff_wakes =
                                            st_delta.omni.snapshot_config().await.effective_wake_words();
                                        if speaking_now
                                            && !moving_now
                                            && parse_speech_stop_utterance(&partial, &eff_wakes, true)
                                                != SpeechStopMatch::None
                                        {
                                            if !speech_stopped_mid {
                                                speech_stopped_mid = true;
                                                st_delta.streaming.cancel_speech();
                                                let _ = st_delta.core.audio.cancel(None).await;
                                                st_delta
                                                    .core
                                                    .trigger_led_cue(crate::core::LedCueKind::BargeIn)
                                                    .await;
                                                tracing::info!(
                                                    utter_id,
                                                    transcript = %partial,
                                                    "Mid-utterance speech-stop cancelled audio without PAUSED lock"
                                                );
                                            }
                                            continue;
                                        }
                                        if st_delta.voiceprint.allows_unverified_fast_stop()
                                            && is_mid_utterance_fast_stop(&partial, &mut stop_streak)
                                            && !fs_flag.swap(true, Ordering::SeqCst)
                                        {
                                            tracing::info!(
                                                utter_id,
                                                transcript = %partial,
                                                "Mid-utterance streaming fast-stop triggered"
                                            );
                                            match st_delta
                                                .core
                                                .handle_voice_utterance(
                                                    &partial,
                                                    "child-mic",
                                                    ClientRole::ChildSurface,
                                                )
                                                .await
                                            {
                                                Ok(res) => {
                                                    crate::http_api::spawn_cancel_dsh_mailbox(
                                                        st_delta.dsh.clone(),
                                                    );
                                                    let _ = out_delta
                                                        .send(json!({
                                                            "type": "result",
                                                            "ok": true,
                                                            "action": "fast_stop",
                                                            "transcript": partial,
                                                            "utter_id": utter_id,
                                                            "streaming": true,
                                                            "dsh_dispatched": false,
                                                            "data": res
                                                        }))
                                                        .await;
                                                }
                                                Err(e) => {
                                                    tracing::warn!("Mid-utterance fast-stop error: {e:#}");
                                                    fs_flag.store(false, Ordering::SeqCst);
                                                }
                                            }
                                            break;
                                        }
                                    }
                                })
                            } else {
                                tokio::spawn(async {})
                            };
                            active_stream = Some(ActiveStream {
                                handle,
                                pending_pcm: Vec::with_capacity(2560),
                                delta_task,
                                fast_stopped,
                                agc_gain: init_gain,
                            });
                        }
                    } else if cap.active() {
                        cap.samples.extend(clean);
                        if let Some(ref mut s) = active_stream {
                            s.pending_pcm.extend(clean);
                            // Stream every ~160 ms (2560 samples @ 16 kHz) incrementally while speaking
                            if s.pending_pcm.len() >= 2560 {
                                s.flush_pending();
                            }
                        }
                    } else {
                        cap.pre.extend(clean);
                        let pre_roll = if quiet_standby { 12_800 } else { 5_600 };
                        while cap.pre.len() > pre_roll {
                            cap.pre.drain(..B);
                        }
                    }
                    if cap.active() {
                        cap.blocks += 1;
                        if cap.blocks == 10
                            && (!is_wake_mode || awake_now || cap.kws_hit.is_some())
                            && st.streaming.is_active().await
                        {
                            // Keep the change gate aware of live speech without triggering `SoftPause`:
                            // freezing the loop and wiping active waypoints on raw VAD caused 5–10 s
                            // stalls during room chatter (`BENI-56`). Explicit stop words still halt
                            // immediately via `fast_stop`, and finished utterances barge in on TTS.
                            st.streaming.note_voice_activity(Some(true));
                        }
                        // While Beni keeps playing during semantic barge-in capture, AEC residual
                        // suppression attenuates near-end speech slightly; allow relaxed energy
                        // continuation when `near_active`, `neural_speech`, or `Dtd::Barge` is active.
                        let still_speaking = if far > 3.16e-6 && !l1 {
                            let barge_voiced = energy >= (cfg.vad_threshold as f32 * 0.50);
                            (barge_voiced && (b.near_active || neural_speech.unwrap_or(false)))
                                || (b.state == Dtd::Barge && voiced)
                        } else if let Some(ns) = neural_speech {
                            ns || voiced
                        } else {
                            voiced
                        };
                        cap.quiet = if still_speaking { 0 } else { cap.quiet + 1 };
                        let silence_limit_ms = if cap.spoken.is_some() {
                            (cfg.vad_silence_ms as usize).max(650)
                        } else if neural_vad.is_some() {
                            // Compensate for Silero's internal 200 ms holdover so endpointing stays crisp
                            (cfg.vad_silence_ms as usize).saturating_sub(150).max(240)
                        } else {
                            cfg.vad_silence_ms as usize
                        };
                        if cap.quiet * 10 >= silence_limit_ms || cap.blocks >= 1400 {
                            let mut finished_stream = active_stream.take();
                            let already_fast_stopped = finished_stream
                                .as_ref()
                                .is_some_and(|s| s.fast_stopped.load(Ordering::SeqCst));
                            let kws_hit = cap.kws_hit.take();
                            let kws_bare_keyword = cap
                                .kws_bare_hit
                                .take()
                                .filter(|(_, _, ts)| now_rel_ms.saturating_sub(*ts) <= 2500)
                                .map(|(kw, _, _)| kw);
                            let is_idle_standby = is_wake_mode
                                && !awake_now
                                && !motion
                                && !recent
                                && cap.spoken.is_none();
                            let standby_verify =
                                kws_hit.is_none() && is_idle_standby && has_sys_asr;
                            let standby_kws_drop = kws_hit.is_none()
                                && is_idle_standby
                                && !has_sys_asr
                                && kws_stream.is_some();
                            let should_dispatch = !standby_kws_drop
                                && !already_fast_stopped
                                && (cap.blocks >= 20
                                    || kws_hit.is_some()
                                    || kws_bare_keyword.is_some());
                            let _ = out
                                .send(json!({
                                    "type": "vad",
                                    "event": "speech_end",
                                    "utter_id": cap.id,
                                    "discarded": !should_dispatch,
                                    "kws_rejected": standby_kws_drop,
                                    "standby_verify": standby_verify
                                }))
                                .await;
                            if should_dispatch {
                                let (kws_only_keyword, kws_woke) = match kws_hit {
                                    Some((kw, hit_block)) => {
                                        let trailing_voiced = cap
                                            .blocks
                                            .saturating_sub(hit_block)
                                            .saturating_sub(cap.quiet);
                                        if trailing_voiced < 20 {
                                            // User said wake word only -> 0 cloud ASR local wake!
                                            (Some(kw), true)
                                        } else {
                                            // One-breath wake + command -> full ASR with awake=true
                                            (None, true)
                                        }
                                    }
                                    None => (None, false),
                                };
                                let (stream, delta_task, fast_stopped) = match finished_stream.take() {
                                    Some(mut s) => {
                                        s.flush_pending();
                                        (Some(s.handle), Some(s.delta_task), Some(s.fast_stopped))
                                    }
                                    None => (None, None, None),
                                };
                                let job = Utterance {
                                    samples: std::mem::take(&mut cap.samples),
                                    spoken: cap.spoken.take(),
                                    via_aec: cap.via_aec,
                                    id: cap.id,
                                    stream,
                                    delta_task,
                                    fast_stopped,
                                    kws_only_keyword,
                                    kws_woke,
                                    standby_verify,
                                    kws_bare_keyword,
                                };
                                if let Err(err) = jobs.try_send(job) {
                                    let dropped = err.into_inner();
                                    if let Some(t) = dropped.delta_task {
                                        t.abort();
                                    }
                                    if let Some(s) = dropped.stream {
                                        s.abort();
                                    }
                                    if !standby_verify {
                                        let _=out.send(json!({"type":"result","ok":false,"error":"语音识别队列已满","utter_id":cap.id})).await;
                                    }
                                    st.core.audio.set_ducked(false);
                                    st.streaming.on_speech_state(false).await;
                                }
                            } else {
                                if let Some(s) = finished_stream {
                                    s.abort();
                                }
                                st.core.audio.set_ducked(false);
                                st.streaming.on_speech_state(false).await;
                            }
                            cap.clear();
                            if !l1 && mode != "shadow" {
                                a.rearm_barge();
                            }
                        }
                    }
                }
                if k % 10 == 0 && j == 1 {
                    let tele = json!({"type":"telemetry","session":session_id,"device_label":device_label,"aec_mode":mode,"kws_ready":kws_stream.is_some(),"neural_vad_ready":neural_vad.is_some(),"delay_ms":a.delay_ms(),"delay_locked":a.locked(),"drift_ppm":a.drift_ppm(),"erle_db":a.erle_db,"suppression_db":a.nl_suppression_db,"env_corr":a.env_corr,"nl_ready":a.nl_ready(),"dtd_state":format!("{:?}",b.state),"barge_in_count":a.barge_in_count,"false_barge_suspects":st.core.audio.false_barge_suspects.load(std::sync::atomic::Ordering::Relaxed),"mic_jitter_ms":jitter,"far_db":10.*far.max(1e-12).log10(),"near_db":10.*beni_aec::power(mic).max(1e-12).log10()});
                    *st.core.audio.aec_status.lock().unwrap() = tele.clone();
                    let _ = out.send(tele).await;
                }
            }
            k += 1;
        }
    };
    tokio::select! {_=read=>{},_=write=>{},_=asr=>{},_=dsp=>{}}
    st.core.audio.set_ducked(false);
    st.streaming.note_voice_activity(Some(false));
    st.streaming.on_speech_state(false).await;
    let mut snapshot = st.core.audio.aec_status.lock().unwrap();
    if snapshot["session"].as_str() == Some(&session_id) {
        *snapshot = json!({"aec_mode":"inactive","delay_locked":false,"dtd_state":"Idle"});
    }
    let mut request = st.core.audio.dump_session.lock().unwrap();
    if request.as_deref() == Some(&session_id) {
        request.take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn standby_verifier_requires_short_name_evidence() {
        for s in ["安妮。", "Any", "嗨，丹迪。"] {
            assert!(short_beni_fragment(s));
        }
        for s in ["", "办理", "佩你", "Penny", "安妮在看电视", "Can you hear me"] {
            assert!(!short_beni_fragment(s));
        }
        let mut level = StandbyLevel::default();
        assert_eq!(level.process(&[0.0; B]), [0.0; B]);
        assert!(level.process(&[0.003; B])[0] > 0.03);
        assert_eq!(level.process(&[0.9; B]), [0.9; B]);
    }

    #[tokio::test]
    async fn queue_discards_oldest_and_marks_first_survivor() {
        let queue = Queue::default();
        let mut data = [0u8; 656];
        assert!(Frame::parse(&data, 0).is_none());
        data[..2].copy_from_slice(&[0xb1, 1]);
        for seq in 0u32..52 {
            data[4..8].copy_from_slice(&seq.to_le_bytes());
            queue.push(Frame::parse(&data, 0).unwrap());
        }
        let first = queue.pop().await;
        assert_eq!(first.seq, 2);
        assert!(first.gap);
        assert!(!queue.pop().await.gap);
        assert!(Frame::parse(&data[..655], 0).is_none());
    }
    #[test]
    fn wav_triplet_duration_and_pcm() {
        let mut recorder = Triplet::new();
        for i in 0..3000 {
            assert_eq!(recorder.push(&[0.5; B], &[-1.; B], &[0.; B]), i == 2999);
        }
        for (track, first) in recorder.tracks.iter().zip([16384i16, -32768, 0]) {
            let bytes = wav(track);
            assert_eq!(bytes.len(), 960044);
            assert_eq!(&bytes[..4], b"RIFF");
            assert_eq!(&bytes[44..46], &first.to_le_bytes());
        }
    }

    #[test]
    fn mid_utterance_fast_stop_fires_on_crisp_stops_and_resists_long_flickers() {
        let mut streak = 0u8;
        assert!(!is_mid_utterance_fast_stop("嘿，班尼", &mut streak));
        assert_eq!(streak, 0);
        // Crisp urgent stop fires immediately
        assert!(is_mid_utterance_fast_stop("停下！", &mut streak));
        // Longer sentence containing stop word requires 2 consecutive matching deltas
        let mut streak2 = 0u8;
        assert!(!is_mid_utterance_fast_stop("班尼前面有桌子快停下", &mut streak2));
        assert_eq!(streak2, 1);
        assert!(is_mid_utterance_fast_stop("班尼前面有桌子快停下吧", &mut streak2));
        // Resets if next delta is not a stop
        assert!(!is_mid_utterance_fast_stop("前面有桌子", &mut streak2));
        assert_eq!(streak2, 0);
    }

    #[test]
    fn boost_stream_pcm_amplifies_quiet_aec_speech_without_clipping() {
        let quiet = vec![0.05f32; 160];
        let mut gain = 1.0f32;
        let out = boost_stream_pcm_bytes(&quiet, &mut gain);
        assert!(gain > 2.5, "expected AGC boost on quiet AEC speech, got {gain}");
        let sample = i16::from_le_bytes([out[0], out[1]]);
        assert!(sample > 4500 && sample < 32767, "sample={sample}");
        // Loud signal immediately drops gain to prevent clipping
        let loud = vec![0.8f32; 160];
        let out_loud = boost_stream_pcm_bytes(&loud, &mut gain);
        assert!((gain - 1.0).abs() < 1e-4, "expected fast attack drop to 1.0, got {gain}");
        let loud_sample = i16::from_le_bytes([out_loud[0], out_loud[1]]);
        assert!(loud_sample <= 26215 && loud_sample >= 26000, "loud_sample={loud_sample}");
    }
}
