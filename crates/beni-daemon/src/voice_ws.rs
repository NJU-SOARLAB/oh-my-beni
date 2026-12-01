//! Browser PCM ingress. Each connection owns its clock, echo model, capture and ASR queue.
use crate::http_api::{
    AppState, TranscriptOptions, VoiceAudioQuery, local_wake, process_voice_transcript,
    resolve_role,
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
    sync::{Arc, Mutex},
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
    }
}
struct Utterance {
    samples: Vec<f32>,
    spoken: Option<[String; 2]>,
    via_aec: bool,
    id: u64,
}
async fn recognize(
    st: &AppState,
    u: Utterance,
    mode: &str,
    tz: Option<String>,
    awake: bool,
) -> Value {
    let bytes = pcm_bytes(&u.samples);
    let len = bytes.len();
    let text = if st.omni.is_configured().await {
        st.omni.transcribe_pcm16k(&bytes).await
    } else {
        st.core.transcribe_audio(wav(&u.samples), "audio/wav").await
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
                spoken: u.spoken.as_ref(),
                bytes: len,
            },
        )
        .await
        .map(|v| v.0)
        .unwrap_or_else(|(_, v)| v.0),
        Err(e) => json!({"ok":false,"error":e.to_string()}),
    };
    let mut msg = result;
    msg["type"] = json!("result");
    msg["utter_id"] = json!(u.id);
    msg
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
    let mut mode = name(&cfg.barge_in_mode, false);
    if ws
        .send(Message::Text(
            json!({"type":"ready","aec":mode}).to_string().into(),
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
    let (window, client_window) = tokio::sync::watch::channel(Instant::now());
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
                                window.send_replace(Instant::now() + Duration::from_millis(ms));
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
    let asr = async {
        let mut awake_until = Instant::now();
        while let Some(job) = utterances.recv().await {
            let m = match h.mode.as_deref() {
                Some("continuous") => "continuous",
                _ => "wake_word",
            };
            // A barge-in utterance that interrupted Beni mid-speech is an active
            // conversational turn even if a long DSH tool call exceeded the 15s window.
            let awake =
                job.spoken.is_some() || Instant::now() < awake_until.max(*client_window.borrow());
            let label = if h.local_templates == Some(true)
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
            } else {
                None
            };
            let msg = if let Some(label) = label {
                let mut msg = local_wake(&st).await.0;
                msg["type"] = json!("result");
                msg["transcript"] = json!(label);
                msg["utter_id"] = json!(job.id);
                msg
            } else {
                recognize(&st, job, m, h.tz.clone(), awake).await
            };
            match msg["action"].as_str() {
                Some("fast_stop") => awake_until = Instant::now(),
                Some("woke_up" | "dispatched") => {
                    awake_until = Instant::now()
                        + Duration::from_secs(msg["awake_secs"].as_u64().unwrap_or(15))
                }
                _ => {}
            }
            if out.send(msg).await.is_err() {
                break;
            }
        }
    };
    let dsp = async {
        let mut a = Aec::default();
        let mut clock = beni_aec::MicClock::default();
        let mut cap = Capture::default();
        let mut rec = (debug && h.role.as_deref() == Some("debug") && h.dump == Some(true))
            .then(Triplet::new);
        let mut k = 0u64;
        let mut motion = false;
        let mut cfg = cfg;
        let mut previous_far = i64::MIN / 2;
        loop {
            let frame = queue.pop().await;
            let (time, gap, jitter) = clock.map(frame.seq, frame.n0, frame.received, frame.gap);
            if gap {
                a.discontinuity();
                if cap.active() {
                    let _=out.send(json!({"type":"vad","event":"speech_end","discarded":true,"utter_id":cap.id})).await;
                }
                cap.clear();
            }
            if k % 10 == 0 {
                cfg = st.omni.snapshot_config().await;
                motion = st.core.body_state().await.active_goals.iter().any(|g| {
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
                            barge: None,
                        }
                    } else {
                        a.process(&ring, t, mic, motion, cap.active())
                    }
                };
                let new_mode = name(&cfg.barge_in_mode, a.lost);
                if new_mode != mode {
                    mode = new_mode;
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
                        let spoken = if shadow {
                            String::new()
                        } else {
                            st.core.audio.cancel(None).await
                        };
                        let _=out.send(json!({"type":"barge_in","utter_id":if cap.active(){cap.id}else{cap.id+1},"shadow":shadow,"latency_ms":latency_ms,"spoken_text":spoken})).await;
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
                    if cap.active() {
                        let _=out.send(json!({"type":"vad","event":"speech_end","discarded":true,"utter_id":cap.id})).await;
                    }
                    cap.clear();
                } else {
                    let clean = if l1 { mic } else { &b.clean };
                    let energy = beni_aec::power(clean).sqrt();
                    let voiced = energy >= cfg.vad_threshold as f32;
                    let can_start = matches!(b.state, Dtd::Idle | Dtd::EchoTail) && voiced;
                    if !cap.active() && (can_start || onset.is_some()) {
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
                            cap.pre.drain(..).chain(clean.iter().copied()).collect()
                        });
                        let _ = out
                            .send(json!({"type":"vad","event":"speech_start","utter_id":cap.id}))
                            .await;
                    } else if cap.active() {
                        cap.samples.extend(clean);
                    } else {
                        cap.pre.extend(clean);
                        while cap.pre.len() > 4000 {
                            cap.pre.drain(..B);
                        }
                    }
                    if cap.active() {
                        cap.blocks += 1;
                        cap.quiet = if voiced { 0 } else { cap.quiet + 1 };
                        if cap.quiet * 10 >= cfg.vad_silence_ms as usize || cap.blocks >= 1400 {
                            let _ = out
                                .send(json!({"type":"vad","event":"speech_end","utter_id":cap.id}))
                                .await;
                            if cap.blocks >= 20 {
                                let job = Utterance {
                                    samples: std::mem::take(&mut cap.samples),
                                    spoken: cap.spoken.take(),
                                    via_aec: cap.via_aec,
                                    id: cap.id,
                                };
                                if jobs.try_send(job).is_err() {
                                    let _=out.send(json!({"type":"result","ok":false,"error":"语音识别队列已满","utter_id":cap.id})).await;
                                }
                            }
                            cap.clear();
                        }
                    }
                }
                if k % 10 == 0 && j == 1 {
                    let tele = json!({"type":"telemetry","session":session_id,"aec_mode":mode,"delay_ms":a.delay_ms(),"delay_locked":a.locked(),"drift_ppm":a.drift_ppm(),"erle_db":a.erle_db,"suppression_db":a.nl_suppression_db,"env_corr":a.env_corr,"nl_ready":a.nl_ready(),"dtd_state":format!("{:?}",b.state),"barge_in_count":a.barge_in_count,"false_barge_suspects":st.core.audio.false_barge_suspects.load(std::sync::atomic::Ordering::Relaxed),"mic_jitter_ms":jitter,"far_db":10.*far.max(1e-12).log10(),"near_db":10.*beni_aec::power(mic).max(1e-12).log10()});
                    *st.core.audio.aec_status.lock().unwrap() = tele.clone();
                    let _ = out.send(tele).await;
                }
            }
            k += 1;
        }
    };
    tokio::select! {_=read=>{},_=write=>{},_=asr=>{},_=dsp=>{}}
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
}
