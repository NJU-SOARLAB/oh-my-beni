use beni_daemon::core::{BeniCore, DaemonConfig};
use beni_daemon::dsh::{DshInitialConfig, DshManager};
use beni_daemon::http_api::{build_router, AppState};
use beni_daemon::mock_robot::RunningMockRobot;
use beni_daemon::omni_realtime::OmniRealtimeManager;
use beni_daemon::ros2::{Ros2ConfigPatch, Ros2Manager};
use beni_daemon::streaming::StreamingManager;
use beni_daemon::voiceprint::VoiceprintManager;
use beni_protocol::BodyMode;
use beni_ros2_bridge::bridge::{reliable_qos, sensor_qos, BENI_JOINT_NAMES};
use beni_ros2_bridge::msgs::{
    BatteryState, DiagnosticArray, Imu, JointState, Odometry, Path, Point, Pose, PoseStamped,
    Quaternion, RosBool, RosFloat32, RosInt32, RosString, TFMessage, UInt32MultiArray, Vector3,
};
use futures_util::StreamExt;
use ros2_client::{Context, ContextOptions, MessageTypeName, Name, NodeName, NodeOptions};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pure_rust_ros2_dds_full_bidirectional_bridge_and_monitor_e2e() {
    // 1. Start wire-level M2 Mock Beni Robot + real beni-daemon HTTP/WS server with embedded Ros2Manager
    let mock = RunningMockRobot::spawn(Ipv4Addr::LOCALHOST, 0)
        .await
        .expect("spawn M2 mock robot");
    let creds = mock.credentials.clone();

    let mut dcfg = DaemonConfig::default();
    dcfg.tts.provider = "tone".into();
    let core = BeniCore::new(dcfg);
    core.connect(creds).await.expect("connect mock robot");
    tokio::time::sleep(Duration::from_millis(350)).await;

    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let http_addr = listener.local_addr().unwrap();
    let daemon_http_url = format!("http://{http_addr}");

    let tmp_cfg = std::env::temp_dir().join(format!("ohmybeni-ros2-cfg-{}.json", uuid::Uuid::new_v4().simple()));
    let tmp_vp = std::env::temp_dir().join(format!("ohmybeni-ros2-vp-{}.json", uuid::Uuid::new_v4().simple()));
    let omni = OmniRealtimeManager::load("/tmp/nonexistent-omni-test.json");
    let ros2 = Ros2Manager::load(&tmp_cfg, daemon_http_url.clone(), None);
    let voiceprint = VoiceprintManager::load(&tmp_vp);
    let dsh = DshManager::new(DshInitialConfig {
        dsh_bin: None,
        profile: "ohmybeni".into(),
        port: 8890,
        external_url: None,
        uds_path: std::path::PathBuf::from("/tmp/ohmybeni-ros2-test.sock"),
        daemon_http_url: daemon_http_url.clone(),
        repo_root: std::path::PathBuf::from("."),
        omni_bridge_token: omni.bridge_token().to_string(),
    });
    let streaming = StreamingManager::load(
        std::env::temp_dir().join(format!("ohmybeni-ros2-stream-{}.json", uuid::Uuid::new_v4().simple())),
        core.clone(),
        omni.clone(),
        dsh.clone(),
    );
    let app_state = Arc::new(AppState {
        core: core.clone(),
        mock_robot: Mutex::new(None),
        credentials_path: std::path::PathBuf::from("secrets/beni_pairing.json"),
        dsh,
        omni,
        ros2: ros2.clone(),
        voiceprint,
        streaming,
    });
    let router = build_router(app_state, None);
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    // 2. Start embedded ROS 2 DDS bridge via Ros2Manager on isolated test ROS_DOMAIN_ID = 73
    let domain_id = 73u16;
    let boot = ros2
        .start(Some(Ros2ConfigPatch {
            domain_id: Some(domain_id),
            namespace: Some("/beni".into()),
            node_name: Some("beni_bridge_test".into()),
            publish_camera: Some(false),
            ..Default::default()
        }))
        .await
        .expect("start managed ROS 2 bridge");
    assert_eq!(boot.state, "running");

    // 3. Spawn a second independent ROS 2 DDS participant simulating `ros2 topic echo` & `ros2 topic pub`!
    let peer_ctx = Context::with_options(ContextOptions::new().domain_id(domain_id)).unwrap();
    let mut peer_node = peer_ctx
        .new_node(
            NodeName::new("/test_peer", "ros2_cli_sim").unwrap(),
            NodeOptions::new().enable_rosout(false),
        )
        .unwrap();
    let peer_spin = tokio::spawn(peer_node.spinner().unwrap().spin());

    let qos = sensor_qos();
    let cmd_qos = reliable_qos();

    let sub_js = peer_node
        .create_subscription::<JointState>(
            &peer_node.create_topic(&Name::new("/beni", "joint_states").unwrap(), MessageTypeName::new("sensor_msgs", "JointState"), &qos).unwrap(),
            Some(qos.clone()),
        )
        .unwrap();
    let sub_imu = peer_node
        .create_subscription::<Imu>(
            &peer_node.create_topic(&Name::new("/beni/imu", "body").unwrap(), MessageTypeName::new("sensor_msgs", "Imu"), &qos).unwrap(),
            Some(qos.clone()),
        )
        .unwrap();
    let sub_bat = peer_node
        .create_subscription::<BatteryState>(
            &peer_node.create_topic(&Name::new("/beni", "battery_state").unwrap(), MessageTypeName::new("sensor_msgs", "BatteryState"), &qos).unwrap(),
            Some(qos.clone()),
        )
        .unwrap();
    let sub_obs = peer_node
        .create_subscription::<RosFloat32>(
            &peer_node.create_topic(&Name::new("/beni", "obstacle_distance").unwrap(), MessageTypeName::new("std_msgs", "Float32"), &qos).unwrap(),
            Some(qos.clone()),
        )
        .unwrap();
    let sub_odom = peer_node
        .create_subscription::<Odometry>(
            &peer_node.create_topic(&Name::new("/beni", "odom").unwrap(), MessageTypeName::new("nav_msgs", "Odometry"), &qos).unwrap(),
            Some(qos.clone()),
        )
        .unwrap();
    let sub_path = peer_node
        .create_subscription::<Path>(
            &peer_node.create_topic(&Name::new("/beni/odom", "path").unwrap(), MessageTypeName::new("nav_msgs", "Path"), &qos).unwrap(),
            Some(qos.clone()),
        )
        .unwrap();
    let sub_tf = peer_node
        .create_subscription::<TFMessage>(
            &peer_node.create_topic(&Name::new("/", "tf").unwrap(), MessageTypeName::new("tf2_msgs", "TFMessage"), &qos).unwrap(),
            Some(qos.clone()),
        )
        .unwrap();
    let sub_diag = peer_node
        .create_subscription::<DiagnosticArray>(
            &peer_node.create_topic(&Name::new("/beni", "diagnostics").unwrap(), MessageTypeName::new("diagnostic_msgs", "DiagnosticArray"), &qos).unwrap(),
            Some(qos.clone()),
        )
        .unwrap();
    let sub_led_px = peer_node
        .create_subscription::<UInt32MultiArray>(
            &peer_node.create_topic(&Name::new("/beni/led", "pixels").unwrap(), MessageTypeName::new("std_msgs", "UInt32MultiArray"), &qos).unwrap(),
            Some(qos.clone()),
        )
        .unwrap();
    let sub_posture = peer_node
        .create_subscription::<RosString>(
            &peer_node.create_topic(&Name::new("/beni", "posture").unwrap(), MessageTypeName::new("std_msgs", "String"), &qos).unwrap(),
            Some(qos.clone()),
        )
        .unwrap();

    // Command publishers
    let pub_led = peer_node
        .create_publisher::<RosString>(
            &peer_node.create_topic(&Name::new("/beni", "led_preset").unwrap(), MessageTypeName::new("std_msgs", "String"), &cmd_qos).unwrap(),
            Some(cmd_qos.clone()),
        )
        .unwrap();
    let pub_say = peer_node
        .create_publisher::<RosString>(
            &peer_node.create_topic(&Name::new("/beni", "say").unwrap(), MessageTypeName::new("std_msgs", "String"), &cmd_qos).unwrap(),
            Some(cmd_qos.clone()),
        )
        .unwrap();
    let pub_posture = peer_node
        .create_publisher::<RosString>(
            &peer_node.create_topic(&Name::new("/beni", "cmd_posture").unwrap(), MessageTypeName::new("std_msgs", "String"), &cmd_qos).unwrap(),
            Some(cmd_qos.clone()),
        )
        .unwrap();
    let pub_safety = peer_node
        .create_publisher::<RosBool>(
            &peer_node.create_topic(&Name::new("/beni", "safety_lock").unwrap(), MessageTypeName::new("std_msgs", "Bool"), &cmd_qos).unwrap(),
            Some(cmd_qos.clone()),
        )
        .unwrap();
    let pub_gimbal = peer_node
        .create_publisher::<Vector3>(
            &peer_node.create_topic(&Name::new("/beni", "cmd_gimbal").unwrap(), MessageTypeName::new("geometry_msgs", "Vector3"), &cmd_qos).unwrap(),
            Some(cmd_qos.clone()),
        )
        .unwrap();
    let pub_sfx = peer_node
        .create_publisher::<RosInt32>(
            &peer_node.create_topic(&Name::new("/beni", "sfx").unwrap(), MessageTypeName::new("std_msgs", "Int32"), &cmd_qos).unwrap(),
            Some(cmd_qos.clone()),
        )
        .unwrap();
    let pub_ext_pose = peer_node
        .create_publisher::<PoseStamped>(
            &peer_node.create_topic(&Name::new("/beni/odom", "external_pose").unwrap(), MessageTypeName::new("geometry_msgs", "PoseStamped"), &cmd_qos).unwrap(),
            Some(cmd_qos.clone()),
        )
        .unwrap();
    let pub_estop = peer_node
        .create_publisher::<RosBool>(
            &peer_node.create_topic(&Name::new("/beni", "estop").unwrap(), MessageTypeName::new("std_msgs", "Bool"), &cmd_qos).unwrap(),
            Some(cmd_qos.clone()),
        )
        .unwrap();

    // 4. Verify all standard ROS 2 published telemetry arrives!
    let js_stream = sub_js.async_stream();
    tokio::pin!(js_stream);
    let (js, _) = tokio::time::timeout(Duration::from_secs(10), js_stream.next()).await.expect("joint_states").unwrap().unwrap();
    assert_eq!(js.name.len(), 7);
    assert_eq!(js.name[0], BENI_JOINT_NAMES[0]);

    let imu_stream = sub_imu.async_stream();
    tokio::pin!(imu_stream);
    let (imu, _) = tokio::time::timeout(Duration::from_secs(6), imu_stream.next()).await.expect("imu/body").unwrap().unwrap();
    assert_eq!(imu.header.frame_id, "base_link");

    let bat_stream = sub_bat.async_stream();
    tokio::pin!(bat_stream);
    let (bat, _) = tokio::time::timeout(Duration::from_secs(6), bat_stream.next()).await.expect("battery_state").unwrap().unwrap();
    assert!((bat.percentage - 0.86).abs() < 0.05);

    let obs_stream = sub_obs.async_stream();
    tokio::pin!(obs_stream);
    let (obs, _) = tokio::time::timeout(Duration::from_secs(6), obs_stream.next()).await.expect("obstacle_distance").unwrap().unwrap();
    assert!((obs.data - 1.45).abs() < 0.05);

    let odom_stream = sub_odom.async_stream();
    tokio::pin!(odom_stream);
    let (odom_msg, _) = tokio::time::timeout(Duration::from_secs(6), odom_stream.next()).await.expect("odom").unwrap().unwrap();
    assert_eq!(odom_msg.header.frame_id, "odom");
    assert_eq!(odom_msg.child_frame_id, "base_link");

    let path_stream = sub_path.async_stream();
    tokio::pin!(path_stream);
    let (path_msg, _) = tokio::time::timeout(Duration::from_secs(6), path_stream.next()).await.expect("odom/path").unwrap().unwrap();
    assert_eq!(path_msg.header.frame_id, "odom");

    let tf_stream = sub_tf.async_stream();
    tokio::pin!(tf_stream);
    let (tf, _) = tokio::time::timeout(Duration::from_secs(6), tf_stream.next()).await.expect("tf").unwrap().unwrap();
    assert_eq!(tf.transforms.len(), 3);
    assert_eq!(tf.transforms[2].child_frame_id, "camera_main_link");

    let diag_stream = sub_diag.async_stream();
    tokio::pin!(diag_stream);
    let (diag, _) = tokio::time::timeout(Duration::from_secs(6), diag_stream.next()).await.expect("diagnostics").unwrap().unwrap();
    assert!(!diag.status.is_empty());
    assert_eq!(diag.status[0].name, "beni_chassis");

    let led_px_stream = sub_led_px.async_stream();
    tokio::pin!(led_px_stream);
    let (led_px, _) = tokio::time::timeout(Duration::from_secs(6), led_px_stream.next()).await.expect("led/pixels").unwrap().unwrap();
    assert_eq!(led_px.data.len(), 14);

    let posture_stream = sub_posture.async_stream();
    tokio::pin!(posture_stream);
    let (posture_msg, _) = tokio::time::timeout(Duration::from_secs(6), posture_stream.next()).await.expect("posture").unwrap().unwrap();
    assert!(posture_msg.data.contains("companion_mode"));

    // 5. Verify bidirectional ROS 2 -> Beni commands (LED, TTS, posture, safety_lock, gimbal, sfx, external_pose, estop)
    pub_led.async_publish(RosString { data: "happy_rainbow".into() }).await.unwrap();
    pub_say.async_publish(RosString { data: "你好，ROS2 全量桥接成功".into() }).await.unwrap();
    pub_posture.async_publish(RosString { data: "crouch".into() }).await.unwrap();
    pub_safety.async_publish(RosBool { data: false }).await.unwrap();
    pub_gimbal.async_publish(Vector3 { x: 0.4, y: 0.2, z: 0.0 }).await.unwrap();
    pub_sfx.async_publish(RosInt32 { data: 1 }).await.unwrap();
    pub_ext_pose
        .async_publish(PoseStamped {
            header: Default::default(),
            pose: Pose {
                position: Point { x: 1.0, y: 0.5, z: 0.11 },
                orientation: Quaternion::default(),
            },
        })
        .await
        .unwrap();

    let mut all_ok = false;
    for _ in 0..35 {
        let snap = core.dashboard_snapshot().await;
        let led_ok = snap.led["preset"] == "happy_rainbow";
        let voice_ok = mock.opus_frames_received.load(Ordering::Relaxed) >= 5;
        let crouch_ok = snap.joystick["islock"] == 0 && snap.joystick["fields"]["height"] == 3;
        let unlocked_ok = !snap.companion_mode;
        if led_ok && voice_ok && crouch_ok && unlocked_ok {
            all_ok = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    assert!(all_ok, "Expected LED, TTS, crouch posture & safety_lock commands over ROS 2 DDS to take effect");

    // 6. Verify /beni/estop=true pauses, and /beni/estop=false NEVER resumes!
    pub_estop.async_publish(RosBool { data: true }).await.unwrap();
    let mut paused_ok = false;
    for _ in 0..25 {
        if core.body_state().await.mode == BodyMode::Paused {
            paused_ok = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(paused_ok, "Expected /beni/estop=true to pause Beni");
    pub_estop.async_publish(RosBool { data: false }).await.unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(core.body_state().await.mode, BodyMode::Paused);

    // 7. Verify Ros2Manager live monitor snapshot reports topics, messages, commands & peer discovery!
    let status = ros2.status().await;
    assert_eq!(status.state, "running");
    assert!(status.monitor.ws_connected);
    assert!(status.monitor.published_snapshots >= 1);
    assert!(status.monitor.published_messages >= 10);
    assert!(status.monitor.received_commands >= 7);
    assert!(status.monitor.topics.len() >= 30);
    assert!(!status.monitor.recent_commands.is_empty());

    let _ = std::fs::remove_file(&tmp_cfg);
    peer_spin.abort();
    ros2.stop().await;
    server_task.abort();
    core.disconnect().await;
    mock.stop();
}
