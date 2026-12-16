use beni_daemon::core::{BeniCore, DaemonConfig};
use beni_daemon::mock_robot::RunningMockRobot;
use beni_daemon::uds_server::RunningUdsServer;
use beni_protocol::{BodyMode, ClientRole, GoalStatus};
use serde_json::{json, Value};
use std::net::Ipv4Addr;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

async fn uds_rpc(
    reader: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
    writer: &mut tokio::net::unix::OwnedWriteHalf,
    id: u64,
    method: &str,
    params: Value,
) -> Value {
    let req = json!({ "id": id, "method": method, "params": params }).to_string() + "\n";
    writer.write_all(req.as_bytes()).await.unwrap();

    loop {
        let mut line = String::new();
        let n = tokio::time::timeout(Duration::from_secs(8), reader.read_line(&mut line))
            .await
            .expect("UDS RPC timed out")
            .unwrap();
        assert!(n > 0, "UDS closed unexpectedly");
        let val: Value = serde_json::from_str(line.trim()).unwrap();
        if val.get("id").and_then(Value::as_u64) == Some(id) {
            return val;
        }
        // Skip interleaved {"event": ...} push lines while awaiting RPC id
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_daemon_m2_voice_and_safety_e2e() {
    let mock = RunningMockRobot::spawn(Ipv4Addr::LOCALHOST, 0)
        .await
        .expect("spawn M2 mock robot");
    let creds = mock.credentials.clone();

    let mut cfg = DaemonConfig::default();
    cfg.tts.provider = "tone".into(); // Deterministic fast tone for CI/headless E2E
    let core = BeniCore::new(cfg);

    let tl = core.connect(creds).await.expect("connect to M2 mock robot");
    assert!(tl.session_id_hex.is_some());

    // Wait briefly for telemetry & scheduler/status initial islock sync
    tokio::time::sleep(Duration::from_millis(400)).await;
    let snap = core.dashboard_snapshot().await;
    assert!(snap.topics.contains_key("device/status/robot/status"));
    assert!(snap.topics.contains_key("device/status/scheduler/status"));
    assert!(snap.topics.contains_key("device/status/pmu/osd_status"));

    // 1. Voice Egress ("说人话"): sends op_req(0) + real libopus 48kHz 20ms frames over WebRTC Zenoh!
    let res = core.speak_now("你好，我是班尼", None).await.expect("speak_now");
    assert_eq!(res["completed"], json!(true));
    tokio::time::sleep(Duration::from_millis(120)).await;
    let opus_frames = mock.opus_frames_received.load(Ordering::Relaxed);
    let opus_bytes = mock.opus_bytes_received.load(Ordering::Relaxed);
    assert!(
        opus_frames >= 10 && opus_bytes > 200,
        "Expected real Opus frames at mock robot, got frames={opus_frames}, bytes={opus_bytes}"
    );

    {
        let ring=core.audio.aec_ref_ring().lock().unwrap();
        assert!(ring.r_w>=320*10);
        assert!((ring.segment_start..ring.r_w).any(|i|ring.get(i).abs()>0.02));
    }

    // A queued request retains its original epoch even if it first takes the
    // playback lock after cancellation. An idle producer must also release it.
    let session=core.current_session().await.unwrap();
    let waiting=core.audio.start_realtime_pcm24k_playback(session.clone(),"waiting".into());
    tokio::task::yield_now().await;
    let queued=core.audio.start_realtime_pcm24k_playback(session,"queued".into());
    let sent=core.audio.status().await.frames_sent;
    core.audio.cancel(None).await;
    let _=queued.tx.send(vec![0;9600]);
    for handle in [waiting,queued]{
        tokio::time::timeout(Duration::from_secs(1),handle.done).await.unwrap().unwrap();
    }
    assert_eq!(core.audio.status().await.frames_sent,sent);
    assert!(core.audio.status().await.call_open);

    // 2. SFX built-in playback
    let sfx = core.play_sfx(1).await.expect("play_sfx(1)");
    assert_eq!(sfx["ret_code"], json!(0));
    assert_eq!(mock.sfx_played.load(Ordering::Relaxed), 1);

    // 3. Stand up & verify 50Hz joystick omits header (zero firmware rejections!)
    core.stand_or_sit(true).await.expect("stand_up");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(mock.joystick_frames_received.load(Ordering::Relaxed) >= 3);
    assert_eq!(mock.joystick_header_rejects.load(Ordering::Relaxed), 0);

    // 4. Child fast-stop voice utterance stops in place WITHOUT locking into PAUSED (BENI-46).
    let stop_res = core
        .handle_voice_utterance("班尼快停下！", "child", ClientRole::ChildSurface)
        .await
        .expect("fast stop");
    assert_eq!(stop_res["action"], json!("fast_stop"));
    assert_eq!(stop_res["paused"], json!(false));
    assert_eq!(core.body_state().await.mode, BodyMode::Ready);

    // 5. Explicit hard emergency_stop still pauses; Asymmetric Resume Gate still enforced!
    core.emergency_stop("guardian", "explicit estop").await;
    assert_eq!(core.body_state().await.mode, BodyMode::Paused);
    assert!(core.resume(ClientRole::Agent, "agent-1").await.is_err());
    assert!(core.resume(ClientRole::ChildSurface, "child-1").await.is_err());
    let resumed = core
        .resume(ClientRole::Guardian, "mom")
        .await
        .expect("guardian resume must succeed");
    assert_eq!(resumed.mode, BodyMode::Ready);

    // 6. Role isolation: Guardian CANNOT send raw SDK topics!
    assert!(core
        .send_raw_topic(ClientRole::Guardian, "/cmd/common/ping_req", json!({}), true)
        .await
        .is_err());
    let ping = core
        .send_raw_topic(
            ClientRole::Debug,
            "/cmd/common/ping_req",
            json!({ "ping_data": "hex:ABCD" }),
            true,
        )
        .await
        .expect("debug ping RPC");
    assert_eq!(ping["data"]["ret_code"], json!(0));

    core.disconnect().await;
    mock.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uds_body_protocol_v21_concurrent_goals_speech_and_disconnect_hold() {
    let mut cfg = DaemonConfig::default();
    cfg.tts.provider = "tone".into();
    let core = BeniCore::new(cfg);

    let sock_path = std::env::temp_dir().join(format!("ohmybeni-test-{}.sock", uuid::Uuid::new_v4().simple()));
    let uds_srv = RunningUdsServer::start(core.clone(), &sock_path)
        .await
        .expect("start UDS server");

    // Client 1: Agent role
    let stream1 = UnixStream::connect(&sock_path).await.unwrap();
    let (rd1, wr1) = stream1.into_split();
    let mut r1 = BufReader::new(rd1);
    let mut w1 = wr1;

    let hello = uds_rpc(
        &mut r1,
        &mut w1,
        1,
        "hello",
        json!({ "protocolVersion": "2.1", "clientId": "agent-session-1", "role": "agent" }),
    )
    .await;
    assert_eq!(hello["ok"], json!(true));
    assert_eq!(hello["result"]["protocolVersion"], json!("2.1"));
    assert_eq!(hello["result"]["instanceId"], json!(core.instance_id));

    let manifest = uds_rpc(&mut r1, &mut w1, 2, "manifest", json!({})).await;
    assert_eq!(manifest["result"]["localization"], json!("relative"));
    assert_eq!(manifest["result"]["embodiment"], json!("wheeled_biped"));

    // Disjoint resource concurrency: `gesture` (gimbal+base) + `set_led` (led) run without preempting each other!
    let g_gesture = uds_rpc(
        &mut r1,
        &mut w1,
        3,
        "startGoal",
        json!({ "skill": "gesture", "params": { "kind": "nod", "duration_ms": 1500 } }),
    )
    .await;
    assert_eq!(g_gesture["ok"], json!(true));
    let gesture_id = g_gesture["result"]["id"].as_str().unwrap().to_string();

    let g_led = uds_rpc(
        &mut r1,
        &mut w1,
        4,
        "startGoal",
        json!({ "skill": "set_led", "params": { "preset": "happy_rainbow" } }),
    )
    .await;
    assert_eq!(g_led["ok"], json!(true));

    // Streaming speech channel: begin -> push -> end
    let sb = uds_rpc(&mut r1, &mut w1, 5, "speech.begin", json!({})).await;
    let stream_id = sb["result"]["streamId"].as_str().unwrap().to_string();
    let sp = uds_rpc(
        &mut r1,
        &mut w1,
        6,
        "speech.push",
        json!({ "streamId": stream_id, "textDelta": "你好呀！我们一起玩吧。" }),
    )
    .await;
    assert_eq!(sp["ok"], json!(true));
    tokio::time::sleep(Duration::from_millis(180)).await;
    let se = uds_rpc(
        &mut r1,
        &mut w1,
        7,
        "speech.end",
        json!({ "streamId": stream_id }),
    )
    .await;
    assert_eq!(se["ok"], json!(true));
    assert!(
        se["result"]["spokenText"].as_str().unwrap_or("").contains("你好呀"),
        "Expected spokenText to contain spoken sentence, got {:?}",
        se
    );

    // Owner disconnect -> active `gesture` goal (`onOwnerDisconnect: "hold"`) MUST transition to Held!
    drop(r1);
    drop(w1);
    tokio::time::sleep(Duration::from_millis(120)).await;
    let final_gesture = core.await_goal(&gesture_id, 500).await.unwrap();
    assert_eq!(
        final_gesture.status,
        GoalStatus::Held,
        "Expected gesture goal to soft-hold on owner disconnect"
    );

    // Client 2: Agent CANNOT resume when paused; Client 3 (Guardian) CAN!
    core.emergency_stop("child", "停下").await;
    let stream2 = UnixStream::connect(&sock_path).await.unwrap();
    let (rd2, wr2) = stream2.into_split();
    let mut r2 = BufReader::new(rd2);
    let mut w2 = wr2;
    let _ = uds_rpc(&mut r2, &mut w2, 1, "hello", json!({ "role": "agent" })).await;
    let agent_resume = uds_rpc(&mut r2, &mut w2, 2, "resume", json!({})).await;
    assert_eq!(agent_resume["ok"], json!(false));

    let stream3 = UnixStream::connect(&sock_path).await.unwrap();
    let (rd3, wr3) = stream3.into_split();
    let mut r3 = BufReader::new(rd3);
    let mut w3 = wr3;
    let _ = uds_rpc(&mut r3, &mut w3, 1, "hello", json!({ "role": "guardian" })).await;
    let guard_resume = uds_rpc(&mut r3, &mut w3, 2, "resume", json!({ "by": "dad" })).await;
    assert_eq!(guard_resume["ok"], json!(true));
    assert_eq!(guard_resume["result"]["mode"], json!("READY"));

    uds_srv.stop();
}

#[tokio::test]
async fn pluggable_localization_module_hot_swap_and_external_fusion() {
    let core = BeniCore::new(DaemonConfig::default());
    // Default builtin module is 15-state ESKF (`relative`)
    let (active, available) = core.odom_modules().await;
    assert_eq!(active.id, "wheel_eskf");
    assert!(active.uses_covariance_filter);
    assert!(available.len() >= 4);
    assert_eq!(core.body_manifest().localization, "relative");

    // Hot-swap to lightweight kinematic module
    let kin = core.load_odom_module("wheel_kinematic").await.unwrap();
    assert_eq!(kin.id, "wheel_kinematic");
    assert!(!kin.uses_covariance_filter);
    assert_eq!(core.body_manifest().localization, "relative");

    // Unload localization completely (`none`) -> BodyManifest automatically drops back to `none`
    let none = core.load_odom_module("none").await.unwrap();
    assert_eq!(none.id, "none");
    assert_eq!(core.body_manifest().localization, "none");
    assert!(!core.body_manifest().frames.contains(&"odom".to_string()));

    // Hot-load `wheel_eskf` and fuse a global external VIO/MoCap pose -> manifest upgrades to `global`
    core.load_odom_module("wheel_eskf").await.unwrap();
    let fused = core
        .inject_external_pose(beni_protocol::ExternalPoseInput {
            stamp_ns: 1_000_000_000,
            x: 1.2,
            y: -0.4,
            z: 0.11,
            quat: None,
            yaw: Some(0.25),
            pos_std_m: 0.01,
            yaw_std_rad: 0.01,
            frame_kind: beni_protocol::LocalizationKind::Global,
        })
        .await
        .unwrap();
    assert_eq!(fused.module_id, "wheel_eskf");
    assert_eq!(fused.localization_kind, "global");
    assert_eq!(core.body_manifest().localization, "global");
}
