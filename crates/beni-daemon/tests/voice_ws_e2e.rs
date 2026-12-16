use axum::{Json, Router, routing::{get, post}};
use beni_daemon::{
    core::{BeniCore, DaemonConfig},
    dsh::{DshInitialConfig, DshManager},
    gatekeeper::{DEFAULT_OPENROUTER_CHAT_URL, GatekeeperManager},
    http_api::{AppState, build_router},
    omni_realtime::OmniRealtimeManager,
    ros2::Ros2Manager,
    streaming::StreamingManager,
    voiceprint::VoiceprintManager,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::{net::TcpListener, sync::Mutex};
use tokio_tungstenite::{connect_async, tungstenite::Message};

async fn serve(router: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = listener.local_addr().unwrap().to_string();
    (
        url,
        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        }),
    )
}

// Voice dispatch checks the selected DSH worker before sending a transcript.
fn mock_console() -> Router {
    Router::new().route(
        "/model",
        post(|Json(body): Json<Value>| async move {
            assert_eq!(body["provider"], "deepseek-official");
            assert_eq!(body["model"], "deepseek-flash");
            Json(json!({ "model": body }))
        }),
    )
}

#[tokio::test]
async fn rejected_switch_preserves_saved_worker_and_next_voice_turn() {
    use axum::http::StatusCode;

    // Isolate the fallback ASR path from developer accounts and cloud ASR defaults.
    if std::env::var_os("BENI_WORKER_TEST_CHILD").is_none() {
        let home = std::env::temp_dir().join(format!("beni-worker-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "rejected_switch_preserves_saved_worker_and_next_voice_turn",
            ])
            .env("BENI_WORKER_TEST_CHILD", "1")
            .env("HOME", &home)
            .env("DSH_HOME", home.join("dsh"))
            .env_remove("DEEPSEEK_API_KEY")
            .env_remove("OHMYBENI_BAILIAN_API_KEY")
            .env_remove("OHMYBENI_ASR_PROVIDER")
            .status()
            .unwrap();
        let _ = std::fs::remove_dir_all(home);
        assert!(status.success());
        return;
    }
    let root = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join("secrets");
    let path = root.join("omni.json");
    let selected = Arc::new(Mutex::new(Value::Null));
    let requests = selected.clone();
    let (console, mock) = serve(
        Router::new()
            .route(
                "/model",
                post(move |Json(body): Json<Value>| {
                    let requests = requests.clone();
                    async move {
                        *requests.lock().await = body.clone();
                        match body["model"].as_str() {
                            Some("rejected") => (StatusCode::CONFLICT, Json(json!({}))),
                            Some("mismatched") => (
                                StatusCode::OK,
                                Json(json!({"model":{"provider":"other","model":"other"}})),
                            ),
                            _ => (StatusCode::OK, Json(json!({"model":body}))),
                        }
                    }
                }),
            )
            .route(
                "/prompt",
                post(|| async { Json(json!({"accepted": true})) }),
            )
            .route(
                "/asr",
                post(|| async { Json(json!({"text":"Beni, battery level?"})) }),
            ),
    )
    .await;
    let core = BeniCore::new(DaemonConfig {
        asr_url: Some(format!("http://{console}/asr")),
        ..Default::default()
    });
    core.audio
        .attach_system_asr(Some(Arc::new(OfflineTranscript("Beni, what time is it?"))))
        .await;
    let dsh = DshManager::new(DshInitialConfig {
        profile: "test".into(),
        port: 0,
        external_url: None,
        dsh_bin: None,
        uds_path: root.join("uds"),
        repo_root: root.clone(),
        daemon_http_url: String::new(),
        omni_bridge_token: String::new(),
    });
    dsh.register_embedded_console(format!("http://{console}"), None, None, Some("test".into()))
        .await
        .unwrap();
    let omni = OmniRealtimeManager::load(&path);
    let streaming = StreamingManager::load(root.join("streaming.json"), core.clone(), omni.clone(), dsh.clone());
    let state = Arc::new(AppState {
        core,
        credentials_path: root.join("unused"),
        mock_robot: Mutex::new(None),
        omni,
        ros2: Ros2Manager::load(root.join("ros2.json"), String::new(), None),
        voiceprint: VoiceprintManager::load(root.join("voiceprints.json")),
        dsh,
        streaming,
    });
    let (addr, server) = serve(build_router(state, None)).await;
    let client = reqwest::Client::new();
    let url = format!("http://{addr}/api/omni/config");
    let update = |patch: Value| {
        client
            .post(&url)
            .header("x-beni-role", "debug")
            .json(&patch)
            .send()
    };
    for (provider, model, other) in [
        ("deepseek-official", "deepseek-flash", "openai"),
        ("openai", "gpt-test", "deepseek-official"),
    ] {
        let ok = update(json!({
            "worker_provider":provider, "worker_model":model, "voice_architecture":"asr_worker_tts",
            "gatekeeper_backend":"deterministic_only", "speak_to_beni":false,
            "wake_mode":"wake_word", "awake_window_secs":0, "speaker_volume":70
        }))
        .await
        .unwrap();
        assert_eq!(ok.status(), StatusCode::OK);
        let saved = std::fs::read(&path).unwrap();
        for bad in ["rejected", "mismatched"] {
            let failed = update(json!({
                "worker_provider":other, "worker_model":bad, "voice_architecture":"layered",
                "gatekeeper_backend":"deepseek", "speaker_volume":99
            }))
            .await
            .unwrap();
            assert_eq!(failed.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(selected.lock().await["model"], bad);
            let live: Value = client.get(&url).send().await.unwrap().json().await.unwrap();
            assert_eq!(live["data"]["worker_provider"], provider);
            assert_eq!(live["data"]["worker_model"], model);
            assert_eq!(live["data"]["voice_architecture"], "asr_worker_tts");
            assert_eq!(live["data"]["gatekeeper_backend"], "deterministic_only");
            assert_eq!(live["data"]["speaker_volume"], 70);
            assert!(std::fs::read(&path).unwrap() == saved);
            let reloaded = OmniRealtimeManager::load(&path).snapshot_config().await;
            assert_eq!(reloaded.worker_provider, provider);
            assert_eq!(reloaded.worker_model, model);
            assert!(!reloaded.asr_provider_explicit);

            // The local transcript established wake. The configured URL supplies the actual question.
            let turn: Value = client
                .post(format!(
                    "http://{addr}/api/voice/audio?mode=wake_word&dispatch=dsh"
                ))
                .header("content-type", "audio/pcm")
                .body(vec![1u8; 64000])
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(turn["dsh_dispatched"], true, "{turn}");
            assert_eq!(turn["command"], "battery level?");
            assert_eq!(turn["reply_language"], "en");
            let worker = selected.lock().await;
            assert_eq!(worker["provider"], provider);
            assert_eq!(worker["model"], model);
        }
    }
    server.abort();
    mock.abort();
}

struct OfflineTranscript(&'static str);

impl beni_daemon::audio::SystemAsrProvider for OfflineTranscript {
    fn transcribe_pcm16k<'a>(
        &'a self,
        _pcm: &'a [u8],
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<String>> + Send + 'a>> {
        Box::pin(async move { Ok(self.0.to_string()) })
    }
}

async fn send_test_tone(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
) {
    for seq in 0u32..65 {
        let mut data = vec![0u8; 656];
        data[..2].copy_from_slice(&[0xb1, 1]);
        data[4..8].copy_from_slice(&seq.to_le_bytes());
        data[8..12].copy_from_slice(&(seq * 320).to_le_bytes());
        if (10..25).contains(&seq) {
            for i in 0..320 {
                let v = (6000. * (i as f32 * 0.15).sin()) as i16;
                data[16 + 2 * i..18 + 2 * i].copy_from_slice(&v.to_le_bytes());
            }
        }
        ws.send(Message::Binary(data.into())).await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn streaming_negotiation_vad_asr_and_result() {
    // Hermetic provider: force a fresh child environment even when a developer
    // has a real Bailian credential exported. Do not mutate process-global env.
    if std::env::var_os("BENI_WS_TEST_CHILD").is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "streaming_negotiation_vad_asr_and_result"])
            .env("BENI_WS_TEST_CHILD", "1")
            // This transport test feeds tones to a mock ASR and exercises the model-free fallback.
            .env("BENI_DISABLE_SHERPA_KWS", "1")
            .env_remove("OHMYBENI_BAILIAN_API_KEY")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let asr_reply = Arc::new(std::sync::Mutex::new("客厅里的灯光".to_string()));
    let asr_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let asr_calls_route = asr_calls.clone();
    let asr_reply_route = asr_reply.clone();
    let (asr, asr_task) = serve(Router::new().route(
        "/",
        post(move |body: axum::body::Bytes| {
            let reply = asr_reply_route.clone();
            asr_calls_route.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async move {
                assert!(body.windows(4).any(|s| s == b"RIFF"));
                let text = reply.lock().unwrap().clone();
                Json(json!({"text": text}))
            }
        }),
    ))
    .await;
    let root = std::env::temp_dir().join(format!("beni-ws-{}", uuid::Uuid::new_v4()));
    let cfg = DaemonConfig {
        asr_url: Some(format!("http://{asr}/")),
        ..Default::default()
    };
    let core = BeniCore::new(cfg);
    let omni = OmniRealtimeManager::load(root.join("omni.json"));
    let dsh = DshManager::new(DshInitialConfig {
        profile: "test".into(),
        port: 0,
        external_url: None,
        dsh_bin: None,
        uds_path: root.join("uds"),
        repo_root: root.clone(),
        daemon_http_url: String::new(),
        omni_bridge_token: String::new(),
    });
    let streaming = StreamingManager::load(root.join("streaming.json"), core.clone(), omni.clone(), dsh.clone());
    let state = Arc::new(AppState {
        core: core.clone(),
        credentials_path: root.join("unused"),
        mock_robot: Mutex::new(None),
        omni: omni.clone(),
        ros2: Ros2Manager::load(root.join("ros2.json"), String::new(), None),
        voiceprint: VoiceprintManager::load(root.join("voiceprints.json")),
        dsh,
        streaming,
    });
    let (addr, server) = serve(build_router(state, None)).await;
    for (policy, capture, mode) in [
        ("off", json!({}), "half_duplex"),
        ("shadow", json!({"noiseSuppression":false}), "shadow"),
        ("on", json!({"autoGainControl":true}), "half_duplex"),
        ("on", json!({"echoCancellation":null}), "full_duplex"),
    ] {
        omni.update_config(
            serde_json::from_value(json!({"barge_in_mode":policy,"vad_silence_ms":250,"gatekeeper_enabled":false})).unwrap(),
        )
        .await
        .unwrap();
        let (mut ws, _) = connect_async(format!("ws://{addr}/ws/voice"))
            .await
            .unwrap();
        ws.send(Message::Text(json!({"type":"hello","v":1,"sample_rate":16000,"frame_samples":320,"capture":capture,"mode":"wake_word","role":"debug"}).to_string().into())).await.unwrap();
        let ready: Value =
            serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(ready["aec"], mode);
        if mode == "full_duplex" {
            let mut vad = Vec::new();
            let mut telemetry = false;
            send_test_tone(&mut ws).await;
            tokio::time::timeout(Duration::from_secs(3), async {
                while let Some(Ok(m)) = ws.next().await {
                    let v: Value = serde_json::from_str(m.to_text().unwrap()).unwrap();
                    match v["type"].as_str() {
                        Some("telemetry") => telemetry = true,
                        Some("vad") => vad.push(v["event"].clone()),
                        Some("result") => {
                            assert_eq!(v["action"], "ignored_no_wake");
                            assert_eq!(v["transcript"], "客厅里的灯光");
                            break;
                        }
                        _ => {}
                    }
                }
            })
            .await
            .unwrap();
            assert!(telemetry);
            assert_eq!(vad, vec![json!("speech_start"), json!("speech_end")]);
        }
        ws.close(None).await.unwrap();
    }
    // Digital acoustic loopback through the real WS handler verifying semantic / Agent-gated barge-in:
    // - shadow: observational only, playback untouched
    // - on + echo / sigh ("哎。"): filtered after ASR, playback stays ALIVE (never cuts off a story!)
    // - on + explicit stop-speaking ("别讲了"): cancels playback immediately WITHOUT PAUSED lock
    // - on + ordinary speech: suppress dispatch and preserve the active reply
    // - templates: a stop check may silence playback, never grant a new command
    for (policy, mock_asr, beni_text, templates, expect_action, expect_alive) in [
        ("shadow", "客厅里的灯光", "客厅里的灯光", false, None, true),
        ("on", "客厅里的灯光", "客厅里的灯光", false, Some("ignored_while_speaking"), true),
        ("on", "哎。", "我正在讲故事", false, Some("ignored_while_speaking"), true),
        ("on", "别讲了", "我正在讲故事", false, Some("stopped_speaking"), false),
        ("on", "客厅里的灯光", "我正在讲故事", true, Some("ignored_while_speaking"), true),
        ("on", "Stop talking", "A story", true, Some("stopped_speaking"), false),
        ("on", "Beni, stop talking and tell me a joke", "A story", true, Some("stopped_speaking"), false),
    ] {
        *asr_reply.lock().unwrap() = mock_asr.to_string();
        omni.update_config(
            serde_json::from_value(json!({
                "barge_in_mode":policy, "vad_silence_ms":250, "gatekeeper_enabled":false,
                "wake_mode":"wake_word", "awake_window_secs":if templates {0} else {30}
            })).unwrap(),
        )
        .await
        .unwrap();
        let (mut ws, _) = tokio_tungstenite::connect_async_with_config(
            format!("ws://{addr}/ws/voice"), None, true,
        )
            .await
            .unwrap();
        ws.send(Message::Text(json!({"type":"hello","v":1,"sample_rate":16000,"frame_samples":320,"mode":"wake_word","local_templates":templates}).to_string().into())).await.unwrap();
        ws.next().await.unwrap().unwrap();
        let stream = core.audio.begin_stream(None, None).await;
        core.audio.note_stream_transcript(beni_text).await;
        let start = tokio::time::Instant::now();
        let wall = core.audio.sample_clock();
        let mut seed = 42u32;
        let mut far = Vec::new();
        let mut playback_noise = 0.0f32;
        for seq in 0u32..355 {
            let source: [f32; 320] = std::array::from_fn(|i| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let n = (seq as usize * 320 + i) as f32;
                // Give the microphone clock a quiet pre-roll, then feed a band-limited
                // playback reference. Broadband sample noise has no analogue in the speech path.
                if (50..295).contains(&seq) {
                    playback_noise += 0.45 * ((seed as f32 / 2147483648. - 1.) - playback_noise);
                    0.20 * playback_noise + 0.09 * (n * 0.071).sin()
                } else {
                    0.
                }
            });
            core.audio
                .aec_ref_ring()
                .lock()
                .unwrap()
                .write(wall + seq as i64 * 320, &source);
            far.extend(source);
            let mut data = vec![0u8; 656];
            data[..2].copy_from_slice(&[0xb1, 1]);
            data[4..8].copy_from_slice(&seq.to_le_bytes());
            data[8..12].copy_from_slice(&(seq * 320).to_le_bytes());
            for i in 0..320 {
                let n = seq as usize * 320 + i;
                let echo = n.checked_sub(4000).map_or(0., |j| far[j] * 0.6);
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let user = if (250..275).contains(&seq) {
                    0.17 * (n as f32 * 0.055).sin() + 0.09 * (seed as f32 / 2147483648. - 1.)
                } else {
                    0.
                };
                data[16 + i * 2..18 + i * 2]
                    .copy_from_slice(&(((echo + user) * 32768.) as i16).to_le_bytes());
            }
            tokio::time::sleep_until(start + Duration::from_millis(u64::from(seq + 1) * 20)).await;
            ws.send(Message::Binary(data.into())).await.unwrap();
        }
        let mut events = Vec::new();
        let mut locked = false;
        let mut actions = Vec::new();
        while let Ok(Some(Ok(msg))) =
            tokio::time::timeout(Duration::from_millis(350), ws.next()).await
        {
            let value: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
            match value["type"].as_str() {
                Some("barge_in") => events.push(value),
                Some("result") => actions.push(value["action"].clone()),
                Some("telemetry") => {
                    locked |=
                        value["delay_locked"] == true && value["erle_db"].as_f64().unwrap() > 10.
                }
                _ => {}
            }
        }
        assert!(locked, "{policy} never armed");
        assert_eq!(events.len(), 1, "{policy} events {events:?}");
        assert_eq!(events[0]["shadow"], policy == "shadow");
        assert_eq!(
            core.audio.push_stream_delta(&stream, "x").await.is_ok(),
            expect_alive,
            "stream alive mismatch for policy={policy}, mock_asr={mock_asr}"
        );
        if let Some(expected) = expect_action {
            assert_eq!(actions, vec![json!(expected)]);
            if expected == "stopped_speaking" {
                assert_ne!(core.body_state().await.mode, beni_protocol::BodyMode::Paused);
            }
            if expect_alive {
                let _ = core.audio.end_stream(&stream).await;
            }
        } else {
            assert!(actions.is_empty());
            core.audio.end_stream(&stream).await.unwrap();
        }
        ws.close(None).await.unwrap();
    }
    // A saved template must keep idle chatter local. With motion and no local
    // stop detector, check for urgent stops without accepting a normal request.
    omni.update_config(serde_json::from_value(json!({
        "wake_mode":"wake_word", "awake_window_secs":0, "vad_silence_ms":250,
        "gatekeeper_enabled":false, "barge_in_mode":"on"
    })).unwrap()).await.unwrap();
    core.config.write().await.suppress_onboard_ego = false;
    let mock = beni_daemon::mock_robot::RunningMockRobot::spawn(std::net::Ipv4Addr::LOCALHOST, 0)
        .await.unwrap();
    core.connect(mock.credentials.clone()).await.unwrap();
    for (speed, phrase, expected, calls) in [
        (0, "Background chatter", "ignored_no_wake", 0),
        (8, "Beni, tell me a joke", "ignored_no_wake", 1),
        (8, "Emergency stop", "fast_stop", 1),
    ] {
        mock.state.write().await.velocity_cms = speed;
        tokio::time::timeout(Duration::from_secs(4), async {
            while core.body_state().await.digest["velocity_cms"] != speed {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }).await.unwrap();
        *asr_reply.lock().unwrap() = phrase.into();
        let before = asr_calls.load(std::sync::atomic::Ordering::SeqCst);
        let (mut ws, _) = connect_async(format!("ws://{addr}/ws/voice")).await.unwrap();
        ws.send(Message::Text(json!({
            "type":"hello", "v":1, "sample_rate":16000, "frame_samples":320,
            "mode":"wake_word", "local_templates":true
        }).to_string().into())).await.unwrap();
        ws.next().await.unwrap().unwrap();
        send_test_tone(&mut ws).await;
        // Deliberately omit a template_result to exercise the 200 ms timeout.
        let result = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let m = ws.next().await.unwrap().unwrap();
                let v: Value = serde_json::from_str(m.to_text().unwrap()).unwrap();
                if v["type"] == "result" { break v; }
            }
        }).await.unwrap();
        assert_eq!(result["action"], expected, "{phrase}: {result}");
        assert_eq!(result["dsh_dispatched"], false);
        assert_eq!(asr_calls.load(std::sync::atomic::Ordering::SeqCst) - before, calls);
        ws.close(None).await.unwrap();
    }
    assert_eq!(core.body_state().await.mode, beni_protocol::BodyMode::Ready);
    core.disconnect().await;
    mock.stop();
    // A stale tab cannot grant wake using either its hello mode or its old
    // follow-up window. No background clip should reach the selected recognizer.
    let before = asr_calls.load(std::sync::atomic::Ordering::SeqCst);
    core.audio.attach_system_asr(Some(Arc::new(OfflineTranscript("What time is it?")))).await;
    *asr_reply.lock().unwrap() = "Beni, what time is it?".into();
    omni.update_config(serde_json::from_value(json!({
        "wake_mode":"wake_word", "awake_window_secs":0, "vad_silence_ms":2000,
        "gatekeeper_enabled":false, "barge_in_mode":"on"
    })).unwrap()).await.unwrap();
    let (mut socket, _) = connect_async(format!("ws://{addr}/ws/voice")).await.unwrap();
    for control in [
        json!({"type":"hello", "v":1, "sample_rate":16000, "frame_samples":320, "mode":"continuous"}),
        json!({"type":"awake_window", "remaining_ms":30000}),
    ] {
        socket.send(Message::Text(control.to_string().into())).await.unwrap();
    }
    let started = tokio::time::Instant::now();
    for seq in 0u32..175 {
        let mut frame = vec![0u8; 656];
        frame[..2].copy_from_slice(&[0xb1, 1]);
        frame[4..8].copy_from_slice(&seq.to_le_bytes());
        frame[8..12].copy_from_slice(&(seq * 320).to_le_bytes());
        // Two voiced bursts one half second apart must form a single recording.
        if (10..25).contains(&seq) || (50..65).contains(&seq) {
            for i in 0..320 {
                let v = (6000. * (i as f32 * 0.15).sin()) as i16;
                frame[16 + 2*i..18 + 2*i].copy_from_slice(&v.to_le_bytes());
            }
        }
        tokio::time::sleep_until(started + Duration::from_millis(u64::from(seq) * 20)).await;
        socket.send(Message::Binary(frame.into())).await.unwrap();
    }
    let mut endpoints = 0;
    let mut results = 0;
    while let Ok(Some(Ok(msg))) = tokio::time::timeout(Duration::from_millis(500), socket.next()).await {
        let event: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
        if event["event"] == "speech_end" { endpoints += 1; }
        if event["type"] == "result" {
            results += 1;
            assert_eq!(event["action"], "ignored_no_wake", "{event}");
            assert_eq!(event["offline_rejected"], true);
            assert_eq!(event["dsh_dispatched"], false);
        }
    }
    assert_eq!((endpoints, results), (1, 1));
    assert_eq!(before, asr_calls.load(std::sync::atomic::Ordering::SeqCst));
    socket.close(None).await.unwrap();
    assert_eq!(
        OmniRealtimeManager::load(root.join("omni.json"))
            .public_status()
            .await
            .barge_in_mode,
        "on"
    );
    server.abort();
    asr_task.abort();
    std::fs::remove_dir_all(root).unwrap();
}

fn synth_test_voice_pcm16k(f0_hz: f32, formants: [f32; 3], dur_secs: f32, seed: u64) -> Vec<u8> {
    let sr = 16_000usize;
    let n = (sr as f32 * dur_secs) as usize;
    let mut out = Vec::with_capacity(n * 2);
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

    for i in 0..n {
        let t = i as f32 / sr as f32;
        let f0 = f0_hz * (1.0 + 0.05 * (2.0 * std::f32::consts::PI * 1.6 * t + seed as f32 * 0.2).sin());
        phase += f0 / sr as f32;
        if phase >= 1.0 {
            phase -= 1.0;
        }
        let glottal = (2.0 * phase - 1.0) + 0.04 * next_u();
        let env = 0.35 + 0.65 * (0.5 + 0.5 * (2.0 * std::f32::consts::PI * 3.0 * t + seed as f32).sin());
        let vowel_shift = 1.0 + 0.07 * (2.0 * std::f32::consts::PI * 2.0 * t + seed as f32).sin();
        let mut sum = 0.0f32;
        for f_idx in 0..3 {
            let fc = (formants[f_idx] * if f_idx == 1 { vowel_shift } else { 1.0 }).clamp(180.0, 6800.0);
            let r = (-std::f32::consts::PI * bws[f_idx] / sr as f32).exp();
            let a1 = -2.0 * r * (2.0 * std::f32::consts::PI * fc / sr as f32).cos();
            let a2 = r * r;
            let y = (1.0 - r) * glottal - a1 * y1[f_idx] - a2 * y2[f_idx];
            y2[f_idx] = y1[f_idx];
            y1[f_idx] = y;
            sum += weights[f_idx] * y;
        }
        let s = (sum * env * 0.35).clamp(-0.98, 0.98);
        out.extend_from_slice(&((s * 32767.0) as i16).to_le_bytes());
    }
    out
}

#[tokio::test]
async fn voiceprint_whitelist_gating_fast_stop_exempt_and_speaker_tagging() {
    if std::env::var_os("BENI_VP_TEST_CHILD").is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "voiceprint_whitelist_gating_fast_stop_exempt_and_speaker_tagging",
            ])
            .env("BENI_VP_TEST_CHILD", "1")
            .env_remove("OHMYBENI_BAILIAN_API_KEY")
            .env_remove("DEEPSEEK_API_KEY")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let asr_reply = Arc::new(std::sync::Mutex::new("班尼，往前走一步".to_string()));
    let asr_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let asr_reply_r = asr_reply.clone();
    let asr_calls_r = asr_calls.clone();
    let (asr_addr, asr_task) = serve(Router::new().route(
        "/",
        post(move |_body: axum::body::Bytes| {
            let reply = asr_reply_r.clone();
            let calls = asr_calls_r.clone();
            async move {
                calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let text = reply.lock().unwrap().clone();
                Json(json!({ "text": text }))
            }
        }),
    ))
    .await;

    // Mock DSH console-bridge `/prompt` to verify speaker identity pass-through (BENI-27 -> BENI-28/29)
    let prompts: Arc<std::sync::Mutex<Vec<Value>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let prompts_r = prompts.clone();
    let (console_addr, console_task) = serve(mock_console().route(
        "/prompt",
        post(move |Json(body): Json<Value>| {
            let log = prompts_r.clone();
            async move {
                log.lock().unwrap().push(body);
                Json(json!({ "accepted": true }))
            }
        }),
    ))
    .await;

    let root = std::env::temp_dir().join(format!("beni-vp-e2e-{}", uuid::Uuid::new_v4()));
    let core = BeniCore::new(DaemonConfig {
        asr_url: Some(format!("http://{asr_addr}/")),
        ..Default::default()
    });
    let omni = OmniRealtimeManager::load(root.join("omni.json"));
    let dsh = DshManager::new(DshInitialConfig {
        profile: "test".into(),
        port: 0,
        external_url: None,
        dsh_bin: None,
        uds_path: root.join("uds"),
        repo_root: root.clone(),
        daemon_http_url: String::new(),
        omni_bridge_token: String::new(),
    });
    dsh.register_embedded_console(format!("http://{console_addr}"), None, None, Some("test".into()))
        .await
        .unwrap();

    let streaming = StreamingManager::load(root.join("streaming.json"), core.clone(), omni.clone(), dsh.clone());
    let state = Arc::new(AppState {
        core: core.clone(),
        credentials_path: root.join("unused"),
        mock_robot: Mutex::new(None),
        omni,
        ros2: Ros2Manager::load(root.join("ros2.json"), String::new(), None),
        voiceprint: VoiceprintManager::load(root.join("voiceprints.json")),
        dsh,
        streaming,
    });
    let (addr, server) = serve(build_router(state, None)).await;
    let client = reqwest::Client::new();

    // 1. Enroll Dad (3 clips) via REST
    let mut dad_id = String::new();
    for k in 0..3u64 {
        let pcm = synth_test_voice_pcm16k(118.0, [520.0, 1250.0, 2450.0], 2.0, 10 + k);
        let resp: Value = client
            .post(format!(
                "http://{addr}/api/voice/speakers/enroll?name=%E7%88%B8%E7%88%B8&role=%E5%AE%B6%E9%95%BF"
            ))
            .header("content-type", "audio/pcm")
            .body(pcm)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["sample_count"], (k + 1) as u64);
        dad_id = resp["member"]["id"].as_str().unwrap().to_string();
    }

    // 2. Enable strict whitelist + fast_stop_exempt = true
    let cfg_resp: Value = client
        .post(format!("http://{addr}/api/voice/speakers/config"))
        .json(&json!({ "mode": "whitelist", "threshold": 0.76, "fast_stop_exempt": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cfg_resp["data"]["mode"], "whitelist");
    assert_eq!(cfg_resp["data"]["member_count"], 1);

    // 3. Dad speaks -> dispatched with speaker_name="爸爸" & forwarded to console-bridge `/prompt`
    let dad_probe = synth_test_voice_pcm16k(118.0, [520.0, 1250.0, 2450.0], 2.0, 99);
    let ok_res: Value = client
        .post(format!(
            "http://{addr}/api/voice/audio?dispatch=dsh&mode=wake_word"
        ))
        .header("content-type", "audio/pcm")
        .body(dad_probe)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ok_res["action"], "dispatched", "Dad resp: {ok_res}");
    assert_eq!(ok_res["speaker_matched"], true);
    assert_eq!(ok_res["speaker_name"], "爸爸");
    assert_eq!(ok_res["speaker_id"], dad_id);
    assert_eq!(ok_res["dsh_dispatched"], true);
    {
        let log = prompts.lock().unwrap();
        assert_eq!(log.len(), 1);
        assert_eq!(log[0]["speaker"], "爸爸");
        assert_eq!(log[0]["speakerName"], "爸爸");
        assert_eq!(log[0]["speakerId"], dad_id);
    }

    // 4. Stranger speaks normal command -> rejected with ignored_non_whitelist, NEVER hits DSH!
    let stranger_probe = synth_test_voice_pcm16k(255.0, [780.0, 2350.0, 3550.0], 2.0, 200);
    let rej_res: Value = client
        .post(format!(
            "http://{addr}/api/voice/audio?dispatch=dsh&mode=wake_word"
        ))
        .header("content-type", "audio/pcm")
        .body(stranger_probe.clone())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rej_res["action"], "ignored_non_whitelist", "Stranger resp: {rej_res}");
    assert_eq!(rej_res["speaker_matched"], false);
    assert_eq!(rej_res["dsh_dispatched"], false);
    assert_eq!(prompts.lock().unwrap().len(), 1);

    // 5. Stranger yells "停下" while fast_stop_exempt=true -> fast_stop triggers!
    *asr_reply.lock().unwrap() = "停下".to_string();
    let stop_res: Value = client
        .post(format!(
            "http://{addr}/api/voice/audio?dispatch=dsh&mode=wake_word"
        ))
        .header("content-type", "audio/pcm")
        .body(stranger_probe.clone())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(stop_res["action"], "fast_stop", "Exempt fast-stop resp: {stop_res}");
    assert_eq!(stop_res["fast_stop_exempt"], true);

    // 6. Disable fast_stop_exempt -> stranger blocked BEFORE cloud ASR (asr_calls unchanged!)
    client
        .post(format!("http://{addr}/api/voice/speakers/config"))
        .json(&json!({ "fast_stop_exempt": false }))
        .send()
        .await
        .unwrap();
    let calls_before = asr_calls.load(std::sync::atomic::Ordering::SeqCst);
    let strict_rej: Value = client
        .post(format!(
            "http://{addr}/api/voice/audio?dispatch=dsh&mode=wake_word"
        ))
        .header("content-type", "audio/pcm")
        .body(stranger_probe)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(strict_rej["action"], "ignored_non_whitelist");
    assert_eq!(
        asr_calls.load(std::sync::atomic::Ordering::SeqCst),
        calls_before,
        "ASR must be skipped when fast_stop_exempt=false and stranger is rejected"
    );

    // 7. Live verify, rename, and delete member
    let dad_verify = synth_test_voice_pcm16k(118.0, [520.0, 1250.0, 2450.0], 1.8, 123);
    let ver_res: Value = client
        .post(format!("http://{addr}/api/voice/speakers/verify"))
        .header("content-type", "audio/pcm")
        .body(dad_verify)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ver_res["data"]["matched"], true);
    assert_eq!(ver_res["data"]["speaker_name"], "爸爸");

    let upd_res: Value = client
        .post(format!("http://{addr}/api/voice/speakers/{dad_id}"))
        .json(&json!({ "name": "老爸" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(upd_res["data"]["members"][0]["name"], "老爸");

    let del_res: Value = client
        .delete(format!("http://{addr}/api/voice/speakers/{dad_id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(del_res["data"]["member_count"], 0);

    server.abort();
    asr_task.abort();
    console_task.abort();
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn gatekeeper_and_mailbox_respect_mic_playback_protection() {
    let asr_reply = Arc::new(std::sync::Mutex::new(String::new()));
    let asr_reply_r = asr_reply.clone();
    let (asr_addr, asr_task) = serve(Router::new().route(
        "/",
        post(move |_body: axum::body::Bytes| {
            let reply = asr_reply_r.clone();
            async move { Json(json!({ "text": reply.lock().unwrap().clone() })) }
        }),
    ))
    .await;

    // Mock Gatekeeper LLM (DeepSeek chat/completions contract)
    let gk_reply = Arc::new(std::sync::Mutex::new(
        json!({"action":"IGNORE","tone":"平静","confidence":0.97,"reason":"家人闲聊"}),
    ));
    let gk_seen_prompts: Arc<std::sync::Mutex<Vec<String>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let gk_reply_r = gk_reply.clone();
    let gk_seen_r = gk_seen_prompts.clone();
    let (gk_addr, gk_task) = serve(Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let reply = gk_reply_r.clone();
            let seen = gk_seen_r.clone();
            async move {
                if let Some(u) = body.pointer("/messages/1/content").and_then(Value::as_str) {
                    seen.lock().unwrap().push(u.to_string());
                }
                let content = reply.lock().unwrap().to_string();
                Json(json!({
                    "choices": [{
                        "message": { "content": content }
                    }]
                }))
            }
        }),
    ))
    .await;

    // Mock DSH console-bridge (`/prompt`, `/state`, `/mailbox`, `/mailbox/config`, `/cancel`)
    let prompts: Arc<std::sync::Mutex<Vec<Value>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let cancels = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mailbox_cfg = Arc::new(std::sync::Mutex::new(json!({"ttlSecs":35,"idleCoalesceMs":400})));
    let prompts_r = prompts.clone();
    let cancels_r = cancels.clone();
    let mb_cfg_get = mailbox_cfg.clone();
    let mb_cfg_post = mailbox_cfg.clone();
    let (console_addr, console_task) = serve(
        mock_console()
            .route(
                "/prompt",
                post(move |Json(body): Json<Value>| {
                    let log = prompts_r.clone();
                    async move {
                        let preempted = body.get("priority").and_then(Value::as_str) == Some("preempt");
                        log.lock().unwrap().push(body);
                        Json(json!({
                            "accepted": true,
                            "queued": false,
                            "pendingCount": 0,
                            "coalesced": false,
                            "preempted": preempted,
                            "droppedExpired": 0
                        }))
                    }
                }),
            )
            .route(
                "/state",
                get(|| async {
                    Json(json!({
                        "running": false,
                        "recentTurns": [{
                            "role": "assistant",
                            "text": "你想听恐龙故事还是太空故事呀？",
                            "tsMs": chrono::Utc::now().timestamp_millis() - 3000
                        }]
                    }))
                }),
            )
            .route(
                "/mailbox",
                get(move || {
                    let cfg = mb_cfg_get.clone();
                    async move {
                        Json(json!({
                            "pendingCount": 0,
                            "pending": [],
                            "config": cfg.lock().unwrap().clone(),
                            "stats": {
                                "enqueued": 2,
                                "flushedTurns": 2,
                                "coalescedUtterances": 1,
                                "droppedExpired": 0,
                                "droppedOverflow": 0,
                                "preemptions": 1
                            }
                        }))
                    }
                }),
            )
            .route(
                "/mailbox/config",
                post(move |Json(body): Json<Value>| {
                    let cfg = mb_cfg_post.clone();
                    async move {
                        *cfg.lock().unwrap() = body.clone();
                        Json(json!({ "ok": true, "config": body }))
                    }
                }),
            )
            .route(
                "/cancel",
                post(move || {
                    let c = cancels_r.clone();
                    async move {
                        c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        Json(json!({ "cancelled": true }))
                    }
                }),
            ),
    )
    .await;

    let root = std::env::temp_dir().join(format!("beni-gk-e2e-{}", uuid::Uuid::new_v4()));
    let gk_mgr = GatekeeperManager::with_endpoints(
        format!("http://{gk_addr}/v1/chat/completions"),
        DEFAULT_OPENROUTER_CHAT_URL.into(),
    );
    let core = BeniCore::with_gatekeeper(
        DaemonConfig {
            asr_url: Some(format!("http://{asr_addr}/")),
            ..Default::default()
        },
        gk_mgr,
    );
    let omni = OmniRealtimeManager::load(root.join("omni.json"));
    omni.update_config(
        serde_json::from_value(json!({
            "deepseek_api_key": "sk-mock-local-gatekeeper",
            "wake_mode": "continuous",
            "mute_while_speaking": false,
            "gatekeeper_enabled": true,
            "gatekeeper_backend": "deepseek",
            "gatekeeper_model": "deepseek-chat",
            "gatekeeper_window_secs": 45,
            "mailbox_ttl_secs": 35,
            "mailbox_idle_coalesce_ms": 400
        }))
        .unwrap(),
    )
    .await
    .unwrap();
    let dsh = DshManager::new(DshInitialConfig {
        profile: "test".into(),
        port: 0,
        external_url: None,
        dsh_bin: None,
        uds_path: root.join("uds"),
        repo_root: root.clone(),
        daemon_http_url: String::new(),
        omni_bridge_token: String::new(),
    });
    dsh.register_embedded_console(format!("http://{console_addr}"), None, None, Some("test".into()))
        .await
        .unwrap();

    let streaming = StreamingManager::load(root.join("streaming.json"), core.clone(), omni.clone(), dsh.clone());
    let state = Arc::new(AppState {
        core: core.clone(),
        credentials_path: root.join("unused"),
        mock_robot: Mutex::new(None),
        omni,
        ros2: Ros2Manager::load(root.join("ros2.json"), String::new(), None),
        voiceprint: VoiceprintManager::load(root.join("voiceprints.json")),
        dsh,
        streaming,
    });
    let (addr, server) = serve(build_router(state, None)).await;
    let client = reqwest::Client::new();
    let dummy_pcm = vec![0u8; 3200];

    // 1. Third-person chatter is rejected locally, even before the optional model.
    // Main DSH `/prompt` MUST receive ZERO messages!
    *asr_reply.lock().unwrap() = "班尼刚才充了一会儿，应该够玩一晚上，你先别管它了。".into();
    *gk_reply.lock().unwrap() =
        json!({"action":"IGNORE","tone":"平静","confidence":0.98,"reason":"第三人称谈论班尼"});
    let res1: Value = client
        .post(format!("http://{addr}/api/voice/audio?dispatch=dsh&mode=continuous"))
        .header("content-type", "audio/pcm")
        .body(dummy_pcm.clone())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(res1["action"], "ignored_side_chat", "res1={res1}");
    assert_eq!(res1["dsh_dispatched"], false);
    assert_eq!(res1["gatekeeper"]["action"], "IGNORE");
    assert!(gk_seen_prompts.lock().unwrap().is_empty());
    assert_eq!(prompts.lock().unwrap().len(), 0, "IGNORE must never pollute main DSH");

    // 2. During streamed speech the mic guard runs before the gatekeeper.
    let stream_id = core.audio.begin_stream(None, None).await;
    core.audio.note_stream_transcript("从前有一只小恐龙").await;
    *asr_reply.lock().unwrap() = "讲得真好！".into();
    let res2: Value = client
        .post(format!("http://{addr}/api/voice/audio?dispatch=dsh&mode=continuous"))
        .header("content-type", "audio/pcm")
        .body(dummy_pcm.clone())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(res2["action"], "ignored_while_speaking", "res2={res2}");
    assert_eq!(res2["dsh_dispatched"], false);
    assert!(
        core.audio.push_stream_delta(&stream_id, "继续讲").await.is_ok(),
        "BACKCHANNEL must keep active TTS stream alive!"
    );
    assert_eq!(prompts.lock().unwrap().len(), 0, "BACKCHANNEL must never pollute main DSH");

    // Manual mode and a wake word cannot override a reply that is already in progress.
    for (mode, text) in [
        ("continuous", "换个话题，帮我看看前面有啥"),
        ("wake_word", "班尼，现在几点了"),
        ("manual", "start a stopwatch"),
    ] {
        *asr_reply.lock().unwrap() = text.into();
        let res: Value = client
            .post(format!("http://{addr}/api/voice/audio?dispatch=dsh&mode={mode}"))
            .header("content-type", "audio/pcm")
            .body(dummy_pcm.clone()).send().await.unwrap().json().await.unwrap();
        assert_eq!(res["action"], "ignored_while_speaking", "{res}");
        assert_eq!(res["dsh_dispatched"], false);
        assert_eq!(prompts.lock().unwrap().len(), 0);
    }
    assert!(core.audio.push_stream_delta(&stream_id, "故事").await.is_ok());

    // A deliberate speech-stop still clears playback and prevents a pending model reply.
    *asr_reply.lock().unwrap() = "stop talking".into();
    let stop: Value = client
        .post(format!("http://{addr}/api/voice/audio?dispatch=dsh&mode=manual"))
        .header("content-type", "audio/pcm")
        .body(dummy_pcm.clone()).send().await.unwrap().json().await.unwrap();
    assert_eq!(stop["action"], "stopped_speaking");
    assert_eq!(cancels.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(core.audio.push_stream_delta(&stream_id, "故事").await.is_err());
    assert_ne!(core.body_state().await.mode, beni_protocol::BodyMode::Paused);
    assert_eq!(prompts.lock().unwrap().len(), 0);

    // An upload that overlapped playback remains protected if the ASR result arrives later.
    *asr_reply.lock().unwrap() = "班尼，刚才说了什么".into();
    let late: Value = client
        .post(format!("http://{addr}/api/voice/audio?dispatch=dsh&mode=manual&overlapped_reply=true"))
        .header("content-type", "audio/pcm")
        .body(dummy_pcm.clone()).send().await.unwrap().json().await.unwrap();
    assert_eq!(late["action"], "ignored_while_speaking");
    assert_eq!(late["dsh_dispatched"], false);

    // 4. The model gets the recent main conversation, without locally rejected speech.
    *asr_reply.lock().unwrap() = "我要听霸王龙的".into();
    *gk_reply.lock().unwrap() = json!({
        "action": "DISPATCH",
        "tone": "开心",
        "confidence": 0.95,
        "reason": "顺承班尼刚才的提问"
    });
    let res4: Value = client
        .post(format!("http://{addr}/api/voice/audio?dispatch=dsh&mode=continuous"))
        .header("content-type", "audio/pcm")
        .body(dummy_pcm.clone())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(res4["action"], "dispatched");
    assert_eq!(res4["gatekeeper"]["action"], "DISPATCH");
    {
        let seen = gk_seen_prompts.lock().unwrap();
        let last_prompt = seen.last().unwrap();
        assert!(last_prompt.contains("你想听恐龙故事还是太空故事呀？"), "missing main turn context: {last_prompt}");
        assert!(!last_prompt.contains("班尼刚才充了一会儿"));
    }

    // 5. GET /api/voice/gatekeeper + POST /api/voice/gatekeeper/config syncs mailbox TTL to console-bridge
    let gk_snap: Value = client
        .get(format!("http://{addr}/api/voice/gatekeeper"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(gk_snap["ok"], true);
    assert_eq!(gk_snap["data"]["counters"]["ignored"], 1);
    assert_eq!(gk_snap["data"]["counters"]["backchannel"], 0);
    assert_eq!(gk_snap["data"]["counters"]["interrupted"], 0);
    assert_eq!(gk_snap["data"]["counters"]["dispatched"], 1);
    assert_eq!(gk_snap["data"]["mailbox"]["online"], true);

    let cfg_upd: Value = client
        .post(format!("http://{addr}/api/voice/gatekeeper/config"))
        .json(&json!({ "mailbox_ttl_secs": 42, "mailbox_idle_coalesce_ms": 350 }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cfg_upd["data"]["mailbox_ttl_secs"], 42);
    assert_eq!(mailbox_cfg.lock().unwrap()["ttlSecs"], 42);
    assert_eq!(mailbox_cfg.lock().unwrap()["idleCoalesceMs"], 350);

    // 6. A single-command wake cannot be extended by a browser's stale awake
    // flag, the previous response, a bare wake, or a rejected microphone turn.
    let single: Value = client.post(format!("http://{addr}/api/omni/config"))
        .header("x-beni-role", "debug")
        .json(&json!({
            "wake_mode": "wake_word", "awake_window_secs": 0, "vad_silence_ms": 2000,
            "speak_to_beni": false
        }))
        .send().await.unwrap().json().await.unwrap();
    assert_eq!(single["data"]["awake_window_secs"], 0, "{single}");
    let post_clip = |mode: &'static str, text: &'static str| {
        *asr_reply.lock().unwrap() = text.into();
        let request = client
            .post(format!("http://{addr}/api/voice/audio?dispatch=dsh&mode={mode}&awake=true"))
            .header("content-type", "audio/pcm")
            .body(dummy_pcm.clone());
        async move { request.send().await.unwrap().json::<Value>().await.unwrap() }
    };
    let before = prompts.lock().unwrap().len();
    for (mode, text, action) in [
        ("wake_word", "Beni", "ignored_no_wake"),
        ("wake_word", "Tell me a story", "ignored_no_wake"),
        ("continuous", "What time is it?", "ignored_no_wake"),
        ("wake_word", "I told Beni to sit", "ignored_side_chat"),
        ("wake_word", "Beni, Mom, can you pass the salt?", "ignored_side_chat"),
        ("manual", "Dad, can you help me?", "ignored_side_chat"),
    ] {
        let res = post_clip(mode, text).await;
        assert_eq!(res["action"], action, "{res}");
        assert_eq!(res["dsh_dispatched"], false);
        assert!(res["voice_receipt"].is_null());
        assert!(res["reply_language"].is_null());
    }
    let browser: Value = client.post(format!("http://{addr}/api/voice/utterance"))
        .json(&json!({"text":"Mom, please come here", "from_microphone":true}))
        .send().await.unwrap().json().await.unwrap();
    assert_eq!(browser["data"]["action"], "ignored_side_chat");
    assert_eq!(gk_seen_prompts.lock().unwrap().len(), 1);
    assert_eq!(prompts.lock().unwrap().len(), before);

    // An explicitly selected semantic gate can veto even a plausible wake.
    *gk_reply.lock().unwrap() = json!({
        "action": "IGNORE", "tone": "平静", "confidence": 0.85, "reason": "旁人对话"
    });
    let vetoed = post_clip("wake_word", "Beni, what time is it?").await;
    assert_eq!(vetoed["action"], "ignored_side_chat", "{vetoed}");
    assert_eq!(gk_seen_prompts.lock().unwrap().len(), 2);
    assert_eq!(prompts.lock().unwrap().len(), before);

    let local: Value = client.post(format!("http://{addr}/api/omni/config"))
        .header("x-beni-role", "debug")
        .json(&json!({"gatekeeper_backend":"deterministic_only"}))
        .send().await.unwrap().json().await.unwrap();
    assert_eq!(local["data"]["gatekeeper_backend"], "deterministic_only");
    let accepted = post_clip("wake_word", "Beni, what is 2+2?").await;
    assert_eq!(accepted["action"], "dispatched", "{accepted}");
    assert_eq!(accepted["command"], "what is 2+2?");
    assert_eq!(accepted["reply_language"], "en");
    assert_eq!(accepted["awake_secs"], 0);
    let follow_up = post_clip("wake_word", "Tell me more").await;
    assert_eq!(follow_up["action"], "ignored_no_wake");
    assert_eq!(prompts.lock().unwrap().len(), before + 1);
    assert_eq!(gk_seen_prompts.lock().unwrap().len(), 2);

    // Choose the language after stripping the wake word. A prior voice turn
    // (or a Mandarin wake word) must not set a default for the next command.
    let locale_url = format!("http://{addr}/api/settings/language");
    let original: Value = client.get(&locale_url).send().await.unwrap().json().await.unwrap();
    for (recording, command, language) in [
        ("Beni, 现在几点了？", "现在几点了？", "zh"),
        ("班尼，tell me a story", "tell me a story", "en"),
        ("Beni, 42", "42", "zh"),
        ("Beni, what time is it?", "what time is it?", "en"),
    ] {
        let response = post_clip("wake_word", recording).await;
        assert_eq!(response["reply_language"], language, "{response}");
        let sent = prompts.lock().unwrap();
        let latest = sent.last().unwrap();
        assert_eq!(latest["source"], "voice");
        assert_eq!(latest["text"], command);
        assert_eq!(latest["replyLanguage"], language);
    }
    let after: Value = client.get(&locale_url).send().await.unwrap().json().await.unwrap();
    assert_eq!(after["data"]["language"], original["data"]["language"]);

    // 7. An emergency stop needs no wake and flushes the console mailbox.
    *asr_reply.lock().unwrap() = "急停".into();
    let res5: Value = client
        .post(format!("http://{addr}/api/voice/audio?dispatch=dsh&mode=continuous"))
        .header("content-type", "audio/pcm")
        .body(dummy_pcm)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(res5["action"], "fast_stop");
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(cancels.load(std::sync::atomic::Ordering::SeqCst), 2);

    server.abort();
    asr_task.abort();
    gk_task.abort();
    console_task.abort();
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn brain_and_omni_proxy_accept_multimodal_payloads_above_axum_default_2mib() {
    let root = std::env::temp_dir().join(format!("beni-413-{}", uuid::Uuid::new_v4()));
    let core = BeniCore::new(DaemonConfig::default());
    let omni = OmniRealtimeManager::load(root.join("omni.json"));
    let dsh = DshManager::new(DshInitialConfig {
        profile: "test".into(),
        port: 0,
        external_url: None,
        dsh_bin: None,
        uds_path: root.join("uds"),
        repo_root: root.clone(),
        daemon_http_url: String::new(),
        omni_bridge_token: String::new(),
    });
    let streaming = StreamingManager::load(root.join("streaming.json"), core.clone(), omni.clone(), dsh.clone());
    let state = Arc::new(AppState {
        core,
        credentials_path: root.join("unused"),
        mock_robot: Mutex::new(None),
        omni,
        ros2: Ros2Manager::load(root.join("ros2.json"), String::new(), None),
        voiceprint: VoiceprintManager::load(root.join("voiceprints.json")),
        dsh,
        streaming,
    });
    let (addr, server) = serve(build_router(state, None)).await;

    // 3.5 MiB JSON body (strictly above Axum's default 2 MiB DefaultBodyLimit) simulating
    // several inline base64 `beni_look` camera frames in conversation history.
    let big_b64 = "A".repeat(3_500_000);
    let body = json!({
        "model": "deepseek-v4.1-flash",
        "messages": [
            {
                "role": "user",
                "content": [
                    { "type": "image_url", "image_url": { "url": format!("data:image/jpeg;base64,{big_b64}") } }
                ]
            }
        ]
    });
    let payload = serde_json::to_vec(&body).unwrap();
    assert!(payload.len() > 3_500_000);

    let client = reqwest::Client::new();
    for path in [
        "/api/brain/bailian/v1/chat/completions",
        "/api/omni/v1/chat/completions",
    ] {
        let resp = client
            .post(format!("http://{addr}{path}"))
            .header("content-type", "application/json")
            .body(payload.clone())
            .send()
            .await
            .unwrap();
        assert_ne!(
            resp.status(),
            reqwest::StatusCode::PAYLOAD_TOO_LARGE,
            "{path} must not reject >2 MiB multimodal payloads with HTTP 413"
        );
        // Without the per-boot bridge bearer token, the handler itself rejects with 401
        // AFTER buffering the full 3.5 MiB body.
        assert_eq!(resp.status(), reqwest::StatusCode::UNAUTHORIZED);
    }

    server.abort();
    let _ = std::fs::remove_dir_all(root);
}
