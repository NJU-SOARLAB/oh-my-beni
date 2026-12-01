use axum::{Json, Router, routing::post};
use beni_daemon::{
    core::{BeniCore, DaemonConfig},
    dsh::{DshInitialConfig, DshManager},
    http_api::{AppState, build_router},
    omni_realtime::OmniRealtimeManager,
    ros2::Ros2Manager,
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
#[tokio::test]
async fn streaming_negotiation_vad_asr_and_result() {
    // Hermetic provider: force a fresh child environment even when a developer
    // has a real Bailian credential exported. Do not mutate process-global env.
    if std::env::var_os("BENI_WS_TEST_CHILD").is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "streaming_negotiation_vad_asr_and_result"])
            .env("BENI_WS_TEST_CHILD", "1")
            .env_remove("OHMYBENI_BAILIAN_API_KEY")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let (asr, asr_task) = serve(Router::new().route(
        "/",
        post(|body: axum::body::Bytes| async move {
            assert!(body.windows(4).any(|s| s == b"RIFF"));
            Json(json!({"text":"客厅里的灯光"}))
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
    let state = Arc::new(AppState {
        core: core.clone(),
        credentials_path: root.join("unused"),
        mock_robot: Mutex::new(None),
        omni: omni.clone(),
        ros2: Ros2Manager::load(root.join("ros2.json"), String::new(), None),
        dsh: DshManager::new(DshInitialConfig {
            profile: "test".into(),
            port: 0,
            external_url: None,
            dsh_bin: None,
            uds_path: root.join("uds"),
            repo_root: root.clone(),
            daemon_http_url: String::new(),
            omni_bridge_token: String::new(),
        }),
    });
    let (addr, server) = serve(build_router(state, None)).await;
    for (policy, capture, mode) in [
        ("off", json!({}), "half_duplex"),
        ("shadow", json!({"noiseSuppression":false}), "shadow"),
        ("on", json!({"autoGainControl":true}), "half_duplex"),
        ("on", json!({"echoCancellation":null}), "full_duplex"),
    ] {
        omni.update_config(
            serde_json::from_value(json!({"barge_in_mode":policy,"vad_silence_ms":250})).unwrap(),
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
    // Digital acoustic loopback through the real WS handler. The registered speech
    // stream is a cancellation witness, including for the observational policy.
    for (policy, echo_text) in [("shadow", true), ("on", true), ("on", false)] {
        omni.update_config(
            serde_json::from_value(json!({"barge_in_mode":policy,"vad_silence_ms":250})).unwrap(),
        )
        .await
        .unwrap();
        let (mut ws, _) = connect_async(format!("ws://{addr}/ws/voice"))
            .await
            .unwrap();
        ws.send(Message::Text(json!({"type":"hello","v":1,"sample_rate":16000,"frame_samples":320,"mode":"wake_word"}).to_string().into())).await.unwrap();
        ws.next().await.unwrap().unwrap();
        let stream = core.audio.begin_stream(None, None).await;
        core.audio
            .note_stream_transcript(if echo_text {
                "客厅里的灯光"
            } else {
                "我正在讲故事"
            })
            .await;
        let start = tokio::time::Instant::now();
        let wall = core.audio.sample_clock();
        let mut seed = 42u32;
        let mut far = Vec::new();
        for seq in 0u32..305 {
            let source: [f32; 320] = std::array::from_fn(|i| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let n = (seq as usize * 320 + i) as f32;
                if seq < 245 {
                    0.13 * (seed as f32 / 2147483648. - 1.) + 0.09 * (n * 0.071).sin()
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
                let user = if (200..225).contains(&seq) {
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
            policy == "shadow"
        );
        if policy == "on" {
            assert_eq!(
                actions,
                vec![json!(if echo_text {
                    "ignored_echo"
                } else {
                    "dispatched"
                })]
            );
            assert!(
                core.audio.aec_telemetry()["false_barge_suspects"]
                    .as_u64()
                    .unwrap()
                    > 0
            );
        } else {
            assert!(actions.is_empty());
            core.audio.end_stream(&stream).await.unwrap();
        }
        ws.close(None).await.unwrap();
    }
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
