//! Full wire-level M2 Mock Beni Robot (real TLS 1.3 External PSK + Zenoh 1.10 + str0m WebRTC).
//!
//! Used for both automated E2E tests and `beni-daemon --mock` / `beni-mock` offline development
//! before real hardware arrives. Enforces real firmware rules (no header on RcJoystick, 16-byte
//! session_id attachment, op_req before playback_data, 500ms joystick watchdog).

use anyhow::Result;
use beni_protocol::{BeniCodec, JoystickFrame};
use beni_transport::{
    accept_mock_robot_offer, accept_psk_tls, build_mock_psk_tls_server_ctx, open_mock_zenoh_peer,
    BeniCredentials,
};
use serde_json::json;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::RwLock;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};
use zenoh::bytes::Encoding;

#[derive(Debug, Default)]
pub struct MockRobotState {
    pub mission_id: u8,
    pub sub_mode: u8,
    pub is_locked: u8,
    pub is_paused: u8,
    pub robot_state: u8,
    pub velocity_cms: i16,
    pub yaw_rate_rads: f32,
    pub wheel_l_pos: f32,
    pub wheel_r_pos: f32,
    pub pitch_01deg: i16,
    pub roll_01deg: i16,
    pub gimbal_01deg: i16,
    pub height_01cm: u8,
    pub obstacle_cm: u16,
    pub trip_odom_m: f32,
    pub soc: u8,
    pub preview_mask: u8,
    pub audio_call_open: bool,
    pub led_rgbw: [u32; 14],
    pub params: std::collections::HashMap<u8, f32>,
    pub tracking_id: u8,
    pub tracking_active: bool,
}

pub struct RunningMockRobot {
    pub credentials: BeniCredentials,
    pub tcp_addr: SocketAddr,
    pub opus_frames_received: Arc<AtomicU64>,
    pub opus_bytes_received: Arc<AtomicU64>,
    pub joystick_frames_received: Arc<AtomicU64>,
    pub joystick_header_rejects: Arc<AtomicU64>,
    pub sfx_played: Arc<AtomicU32>,
    pub state: Arc<RwLock<MockRobotState>>,
    task: JoinHandle<()>,
}

impl RunningMockRobot {
    pub async fn spawn(bind_ip: Ipv4Addr, port: u16) -> Result<Self> {
        let listener = TcpListener::bind(SocketAddr::new(IpAddr::V4(bind_ip), port)).await?;
        let tcp_addr = listener.local_addr()?;
        let (creds, psk) = BeniCredentials::generate_mock_pair(&bind_ip.to_string(), tcp_addr.port());
        let srv_ctx = Arc::new(build_mock_psk_tls_server_ctx(psk)?);

        let mut init_params = std::collections::HashMap::new();
        init_params.insert(1, 2.5);   // max speed m/s
        init_params.insert(2, 120.0); // max yaw deg/s
        init_params.insert(3, 1.0);   // power response gear
        init_params.insert(16, 0.5);
        init_params.insert(17, 0.2);
        init_params.insert(18, 0.0);

        let state = Arc::new(RwLock::new(MockRobotState {
            mission_id: 1,
            sub_mode: 0,
            is_locked: 1,
            is_paused: 0,
            robot_state: 0, // Released/folded initially!
            velocity_cms: 0,
            yaw_rate_rads: 0.0,
            wheel_l_pos: 0.0,
            wheel_r_pos: 0.0,
            pitch_01deg: -15, // Negative pitch to test signed decoding!
            roll_01deg: 5,
            gimbal_01deg: 0,
            height_01cm: 180,
            obstacle_cm: 145,
            trip_odom_m: 12.4,
            soc: 86,
            preview_mask: 0,
            audio_call_open: false,
            led_rgbw: [0; 14],
            params: init_params,
            tracking_id: 255,
            tracking_active: false,
        }));

        let opus_frames = Arc::new(AtomicU64::new(0));
        let opus_bytes = Arc::new(AtomicU64::new(0));
        let joy_frames = Arc::new(AtomicU64::new(0));
        let joy_rejects = Arc::new(AtomicU64::new(0));
        let sfx_played = Arc::new(AtomicU32::new(0));

        let st_bg = state.clone();
        let of_bg = opus_frames.clone();
        let ob_bg = opus_bytes.clone();
        let jf_bg = joy_frames.clone();
        let jr_bg = joy_rejects.clone();
        let sfx_bg = sfx_played.clone();

        let task = tokio::spawn(async move {
            info!("Mock Beni M2 robot listening on TCP {tcp_addr} (TLS 1.3 External PSK)");
            loop {
                let Ok((tcp, peer)) = listener.accept().await else {
                    break;
                };
                debug!("Mock Beni accepted TCP signaling connection from {peer}");
                let ctx = srv_ctx.clone();
                let st = st_bg.clone();
                let of = of_bg.clone();
                let ob = ob_bg.clone();
                let jf = jf_bg.clone();
                let jr = jr_bg.clone();
                let sfx = sfx_bg.clone();
                tokio::spawn(async move {
                    if let Err(e) = handle_mock_session(ctx, tcp, bind_ip, st, of, ob, jf, jr, sfx).await {
                        warn!("Mock Beni session ended: {e:#}");
                    }
                });
            }
        });

        Ok(Self {
            credentials: creds,
            tcp_addr,
            opus_frames_received: opus_frames,
            opus_bytes_received: opus_bytes,
            joystick_frames_received: joy_frames,
            joystick_header_rejects: joy_rejects,
            sfx_played,
            state,
            task,
        })
    }

    pub fn stop(self) {
        self.task.abort();
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_mock_session(
    srv_ctx: Arc<openssl::ssl::SslContext>,
    tcp: TcpStream,
    bind_ip: Ipv4Addr,
    state: Arc<RwLock<MockRobotState>>,
    opus_frames: Arc<AtomicU64>,
    opus_bytes: Arc<AtomicU64>,
    joy_frames: Arc<AtomicU64>,
    joy_rejects: Arc<AtomicU64>,
    sfx_played: Arc<AtomicU32>,
) -> Result<()> {
    // 1. TLS 1.3 External PSK accept
    let tls = accept_psk_tls(&srv_ctx, tcp).await?;

    // 2. Signaling Zenoh peer
    let (sig_peer, sig_port) = open_mock_zenoh_peer().await?;
    let offer_sub = sig_peer
        .declare_subscriber("app/sdk/webrtc/offer")
        .await
        .map_err(|e| anyhow::anyhow!("mock offer sub: {e}"))?;

    let sig_pipe = tokio::spawn(async move {
        let Ok(ztcp) = TcpStream::connect(("127.0.0.1", sig_port)).await else {
            return;
        };
        let _ = ztcp.set_nodelay(true);
        let (mut zr, mut zw) = tokio::io::split(ztcp);
        let (mut tr, mut tw) = tokio::io::split(tls);
        tokio::select! {
            _ = tokio::io::copy(&mut tr, &mut zw) => {},
            _ = tokio::io::copy(&mut zr, &mut tw) => {},
        }
    });

    let offer_sample = tokio::time::timeout(Duration::from_secs(15), offer_sub.recv_async())
        .await?
        .map_err(|e| anyhow::anyhow!("mock offer recv: {e}"))?;
    let offer_sdp = String::from_utf8(offer_sample.payload().to_bytes().to_vec())?;

    // 3. Accept WebRTC offer
    let (answer_sdp, rtc_srv, dc_tx, mut dc_rx) =
        accept_mock_robot_offer(&offer_sdp, SocketAddr::new(IpAddr::V4(bind_ip), 0)).await?;
    sig_peer
        .put("device/sdk/webrtc/answer", answer_sdp.into_bytes())
        .encoding(Encoding::APPLICATION_OCTET_STREAM)
        .await
        .map_err(|e| anyhow::anyhow!("mock answer put: {e}"))?;
    tokio::time::sleep(Duration::from_millis(120)).await;
    drop(offer_sub);
    let _ = sig_peer.close().await;
    sig_pipe.abort();

    // 4. Business Zenoh peer over WebRTC DataChannel
    let (biz_peer, biz_port) = open_mock_zenoh_peer().await?;
    let app_sub = biz_peer
        .declare_subscriber("app/**")
        .await
        .map_err(|e| anyhow::anyhow!("mock app/** sub: {e}"))?;

    let alive = Arc::new(AtomicBool::new(true));
    let alive_dc = alive.clone();
    let dc_bridge = tokio::spawn(async move {
        let Some(first) = dc_rx.recv().await else {
            alive_dc.store(false, Ordering::Relaxed);
            return;
        };
        let Ok(ztcp) = TcpStream::connect(("127.0.0.1", biz_port)).await else {
            alive_dc.store(false, Ordering::Relaxed);
            return;
        };
        let _ = ztcp.set_nodelay(true);
        let (mut zr, mut zw) = tokio::io::split(ztcp);
        if zw.write_all(&first).await.is_err() {
            alive_dc.store(false, Ordering::Relaxed);
            return;
        }
        let c2z = async move {
            while let Some(chunk) = dc_rx.recv().await {
                if zw.write_all(&chunk).await.is_err() {
                    break;
                }
            }
        };
        let z2c = async move {
            let mut buf = [0u8; 16384];
            loop {
                match zr.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if dc_tx.send(buf[..n].to_vec()).await.is_err() {
                            break;
                        }
                    }
                }
            }
        };
        tokio::select! { _ = c2z => {}, _ = z2c => {} }
        alive_dc.store(false, Ordering::Relaxed);
    });

    // Session ID 17B broadcaster (every 250ms)
    let mut sid17 = [0u8; 17];
    sid17[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    sid17[16] = 0;
    let sid16: [u8; 16] = sid17[..16].try_into().unwrap();
    let sid_peer = biz_peer.clone();
    let alive_sid = alive.clone();
    let sid_task = tokio::spawn(async move {
        let mut iv = tokio::time::interval(Duration::from_millis(250));
        while alive_sid.load(Ordering::Relaxed) {
            iv.tick().await;
            let _ = sid_peer.put("beni/session", sid17.to_vec()).await;
        }
    });

    // Telemetry publisher (5Hz status + 25Hz sensor batch)
    let tel_peer = biz_peer.clone();
    let tel_state = state.clone();
    let alive_tel = alive.clone();
    let tel_task = tokio::spawn(async move {
        let codec = BeniCodec::default();
        let mut tick = 0u64;
        let mut iv = tokio::time::interval(Duration::from_millis(40)); // 25 Hz
        while alive_tel.load(Ordering::Relaxed) {
            iv.tick().await;
            tick += 1;
            let mono_ns = tick * 40_000_000;
            let st = tel_state.read().await.clone_summary();

            // 25 Hz sdk_sensor_batch (physically consistent with Open-Beni URDF: L1=0.3, L2=0.5, R=0.038, W=0.186, axis=-Y)
            let v_ms = (st.velocity_cms as f32) / 100.0;
            let wz = st.yaw_rate_rads;
            let v_l = v_ms - wz * 0.093;
            let v_r = v_ms + wz * 0.093;
            let dq_lw = -v_l / 0.038;
            let dq_rw = -v_r / 0.038;
            let (wl_pos, wr_pos) = {
                let mut w = tel_state.write().await;
                w.wheel_l_pos += dq_lw * 0.04;
                w.wheel_r_pos += dq_rw * 0.04;
                (w.wheel_l_pos, w.wheel_r_pos)
            };
            let q1 = if st.is_locked == 0 { 0.3f32 } else { 0.85f32 };
            let q2 = if st.is_locked == 0 { 0.5f32 } else { -0.55f32 };

            let batch = json!({
                "version": 1,
                "batch_seq": tick,
                "body_imu": [{
                    "sample_ts_ns": mono_ns,
                    "gyro": [0.0, 0.0, wz],
                    "accel": [0.0, 0.0, 9.81],
                    "euler": [(st.roll_01deg as f32) * 0.0017453, (st.pitch_01deg as f32) * 0.0017453, 0.0],
                    "online": 1
                }],
                "gimbal_imu": [{
                    "sample_ts_ns": mono_ns,
                    "gyro": [0.0, 0.0, wz],
                    "accel": [0.0, 0.0, 9.81],
                    "euler": [0.0, 0.0, (st.gimbal_01deg as f32) * 0.0017453],
                    "online": 1
                }],
                "joints": [{
                    "sample_ts_ns": mono_ns,
                    "position": [q1, q2, wl_pos, q1, q2, wr_pos, (st.gimbal_01deg as f32)*0.0017453],
                    "velocity": [0.0, 0.0, dq_lw, 0.0, 0.0, dq_rw, 0.0],
                    "online_mask": 0x7F
                }]
            });
            if let Ok(b) = codec.encode_envelope("/data/robot/sdk_sensor_batch", &batch, None) {
                let _ = tel_peer
                    .put("device/data/robot/sdk_sensor_batch", b)
                    .encoding(Encoding::APPLICATION_PROTOBUF)
                    .await;
            }

            // 5 Hz status topics
            if tick % 5 == 0 {
                let rstat = json!({
                    "robot_state": st.robot_state,
                    "velocity": st.velocity_cms,
                    "trip_odom_dis": st.trip_odom_m,
                    "obstacle_dis": st.obstacle_cm,
                    "pitch_angle": st.pitch_01deg,
                    "gimbal_angle": st.gimbal_01deg,
                    "roll_angle": st.roll_01deg,
                    "height": st.height_01cm,
                    "sport_mode": 0,
                    "abnormal_flags": 0,
                    "session_odom_dis": st.trip_odom_m * 0.25
                });
                if let Ok(b) = codec.encode_envelope("/status/robot/status", &rstat, None) {
                    let _ = tel_peer
                        .put("device/status/robot/status", b)
                        .encoding(Encoding::APPLICATION_PROTOBUF)
                        .await;
                }

                let sched = json!({
                    "current_mode": st.mission_id,
                    "sub_mode": st.sub_mode,
                    "request_source": 0,
                    "is_locked": st.is_locked,
                    "is_paused": st.is_paused,
                    "timestamp_ns": mono_ns,
                    "sub_mode_state": "hex:0100000080000000000000000000",
                    "ego_active": 0,
                    "obstacle_avoidance_flags": 0x0B
                });
                if let Ok(b) = codec.encode_envelope("/status/scheduler/status", &sched, None) {
                    let _ = tel_peer
                        .put("device/status/scheduler/status", b)
                        .encoding(Encoding::APPLICATION_PROTOBUF)
                        .await;
                }

                let pmu = json!({ "soc": st.soc, "power_bits": 0, "abnormal_flags": 0 });
                if let Ok(b) = codec.encode_envelope("/status/pmu/osd_status", &pmu, None) {
                    let _ = tel_peer
                        .put("device/status/pmu/osd_status", b)
                        .encoding(Encoding::APPLICATION_PROTOBUF)
                        .await;
                }

                let mic_level = if st.audio_call_open { 42 } else { 12 };
                let mic = json!({
                    "active_kind": 1,
                    "active_mac": "hex:000000000000",
                    "switching": 0,
                    "target_mac": "hex:000000000000",
                    "last_event_kind": 0,
                    "last_event_reason": 0,
                    "result_seq": 1,
                    "input_valid": 1,
                    "input_level": mic_level,
                    "record_audio_enabled": 1
                });
                if let Ok(b) = codec.encode_envelope("/status/mic/status", &mic, None) {
                    let _ = tel_peer
                        .put("device/status/mic/status", b)
                        .encoding(Encoding::APPLICATION_PROTOBUF)
                        .await;
                }

                let targets = json!({
                    "target_count": 1,
                    "targets": [{
                        "id": 1,
                        "center_pos_x": 0.48 + 0.05 * ((tick as f32) * 0.05).sin(),
                        "center_pos_y": 0.52,
                        "width": 160,
                        "height": 280,
                        "target_state": if st.tracking_active { 1 } else { 0 }
                    }]
                });
                if let Ok(b) = codec.encode_envelope("/data/tracking/target_data", &targets, None) {
                    let _ = tel_peer
                        .put("device/data/tracking/target_data", b)
                        .encoding(Encoding::APPLICATION_PROTOBUF)
                        .await;
                }

                let tstat = json!({
                    "status": if st.tracking_active { 1 } else { 0 },
                    "tracking_id": st.tracking_id,
                    "target_type": 0,
                    "horizontal_dis": 135,
                    "horizontal_speed": 15,
                    "uwb_follow_enabled": 0
                });
                if let Ok(b) = codec.encode_envelope("/status/tracking/status", &tstat, None) {
                    let _ = tel_peer
                        .put("device/status/tracking/status", b)
                        .encoding(Encoding::APPLICATION_PROTOBUF)
                        .await;
                }
            }
        }
    });

    // Main command handler loop
    let codec = BeniCodec::default();
    while alive.load(Ordering::Relaxed) {
        let Ok(sample) = tokio::time::timeout(Duration::from_millis(500), app_sub.recv_async()).await else {
            continue;
        };
        let Ok(sample) = sample else { break; };
        let key = sample.key_expr().as_str();
        // Verify 16-byte session attachment
        let att_ok = sample
            .attachment()
            .map(|a| a.to_bytes().as_ref() == sid16.as_slice())
            .unwrap_or(false);
        if !att_ok {
            warn!("Mock Beni rejected {key}: missing or mismatched 16B session attachment");
            continue;
        }
        let raw = sample.payload().to_bytes();
        let Ok(dec) = codec.decode_envelope(key, &raw) else {
            continue;
        };
        let seq = dec.header_seq_num;

        match key {
            "app/cmd/common/ping_req" => {
                let rsp = codec.encode_envelope(
                    "device/cmd/common/ping_rsp",
                    &json!({ "ret_code": 0, "ping_data": dec.data.get("ping_data").cloned().unwrap_or(json!("hex:")) }),
                    seq,
                )?;
                let _ = biz_peer.put("device/cmd/common/ping_rsp", rsp).encoding(Encoding::APPLICATION_PROTOBUF).await;
            }
            "app/cmd/common/get_version_req" => {
                let rsp = codec.encode_envelope(
                    "device/cmd/common/get_version_rsp",
                    &json!({
                        "ret_code": 0,
                        "major_version": 0x10,
                        "minor_version": 4,
                        "hardware_version": "BENI-MOCK-REV1",
                        "loader_version": "hex:01000001",
                        "firmware_version": "hex:01040026",
                        "is_mass_product": 1
                    }),
                    seq,
                )?;
                let _ = biz_peer.put("device/cmd/common/get_version_rsp", rsp).encoding(Encoding::APPLICATION_PROTOBUF).await;
            }
            "app/cmd/robot/sn_req" => {
                let sn = "BENI-MOCK-0001";
                let rsp = codec.encode_envelope(
                    "device/cmd/robot/sn_rsp",
                    &json!({ "sn_type": 0, "lens": sn.len(), "sn": sn }),
                    seq,
                )?;
                let _ = biz_peer.put("device/cmd/robot/sn_rsp", rsp).encoding(Encoding::APPLICATION_PROTOBUF).await;
            }
            "app/status/hms/query_active" => {
                let req_id = dec.data.get("request_id").and_then(|v| v.as_u64()).unwrap_or(1);
                let rsp = codec.encode_envelope(
                    "device/status/hms/active_snapshot",
                    &json!({
                        "at_offset": 1,
                        "count": 0,
                        "module_ids": [],
                        "fault_codes": [],
                        "instance_ids": [],
                        "severities": [],
                        "first_assert_ts": [],
                        "last_update_ts": [],
                        "daemon_instance_id": 1001,
                        "state_revision": 1,
                        "recovery_state": 2,
                        "ret_code": 0,
                        "request_id": req_id
                    }),
                    None,
                )?;
                let _ = biz_peer.put("device/status/hms/active_snapshot", rsp).encoding(Encoding::APPLICATION_PROTOBUF).await;
            }
            "app/cmd/mission/request" => {
                let mid = dec.data.get("mission_id").and_then(|v| v.as_u64()).unwrap_or(1) as u8;
                let sm = dec.data.get("sub_mode").and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                {
                    let mut st = state.write().await;
                    st.mission_id = mid;
                    st.sub_mode = sm;
                }
                let rsp = codec.encode_envelope(
                    "device/cmd/mission/request_ack",
                    &json!({
                        "result_code": 0,
                        "current_mission_id": mid,
                        "current_sub_mode": sm,
                        "error_code_lo": 0,
                        "error_code_hi": 0
                    }),
                    seq,
                )?;
                let _ = biz_peer.put("device/cmd/mission/request_ack", rsp).encoding(Encoding::APPLICATION_PROTOBUF).await;
            }
            "app/cmd/audio/op_req" => {
                let op = dec.data.get("operation_type").and_then(|v| v.as_u64()).unwrap_or(1);
                state.write().await.audio_call_open = op == 0;
                let rsp = codec.encode_envelope("device/cmd/audio/op_rsp", &json!({ "ret_code": 0 }), seq)?;
                let _ = biz_peer.put("device/cmd/audio/op_rsp", rsp).encoding(Encoding::APPLICATION_PROTOBUF).await;
            }
            "app/data/audio/playback_data" => {
                if state.read().await.audio_call_open {
                    let size = dec.data.get("data_size").and_then(|v| v.as_u64()).unwrap_or(0);
                    opus_frames.fetch_add(1, Ordering::Relaxed);
                    opus_bytes.fetch_add(size, Ordering::Relaxed);
                }
            }
            "app/cmd/speaker/play_cmd" => {
                let sid_eff = dec.data.get("sound_effect_id").and_then(|v| v.as_u64()).unwrap_or(99);
                let ret = if sid_eff <= 1 {
                    sfx_played.fetch_add(1, Ordering::Relaxed);
                    0
                } else {
                    1
                };
                let rsp = codec.encode_envelope("device/cmd/speaker/play_rsp", &json!({ "ret_code": ret }), seq)?;
                let _ = biz_peer.put("device/cmd/speaker/play_rsp", rsp).encoding(Encoding::APPLICATION_PROTOBUF).await;
            }
            "app/cmd/led/ctrl_oneway" => {
                if let Some(arr) = dec.data.get("rgbw_data").and_then(|v| v.as_array()) {
                    let mut st = state.write().await;
                    for (i, v) in arr.iter().take(14).enumerate() {
                        st.led_rgbw[i] = v.as_u64().unwrap_or(0) as u32;
                    }
                }
            }
            "app/cmd/rc/joystick" => {
                // Enforce Beni firmware rule: header MUST be omitted!
                if dec.header_seq_num.is_some() {
                    joy_rejects.fetch_add(1, Ordering::Relaxed);
                    warn!("Mock Beni rejected RcJoystick containing header!");
                    continue;
                }
                if let Some(u) = dec.data.get("joystick").and_then(|v| v.as_u64()) {
                    joy_frames.fetch_add(1, Ordering::Relaxed);
                    let jf = JoystickFrame::unpack(u);
                    let mut st = state.write().await;
                    st.is_locked = jf.islock;
                    st.is_paused = jf.ispause;
                    st.robot_state = if jf.islock == 0 { 3 } else { 0 };
                    if jf.islock == 0 && jf.ispause == 0 {
                        let fwd = ((jf.channel0 as i32) - 1000) as f32 / 1000.0;
                        let turn = ((jf.channel1 as i32) - 1000) as f32 / 1000.0;
                        st.velocity_cms = (fwd * 80.0) as i16;
                        st.yaw_rate_rads = -turn * 1.4; // Right stick -> CW (-Z)
                        let gim = ((jf.channel2 as i32) - 1000) as f32 / 1000.0;
                        st.gimbal_01deg = (st.gimbal_01deg as f32 + gim * 15.0).clamp(-900.0, 900.0) as i16;
                        st.trip_odom_m += (st.velocity_cms.abs() as f32 / 100.0) * 0.02;
                    } else {
                        st.velocity_cms = 0;
                        st.yaw_rate_rads = 0.0;
                    }
                }
            }
            "app/cmd/vt/sdk_preview_req" => {
                let ver = dec.data.get("version").and_then(|v| v.as_u64()).unwrap_or(1);
                let op = dec.data.get("operation").and_then(|v| v.as_u64()).unwrap_or(0);
                let en = dec.data.get("enabled").and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                let mask = dec.data.get("stream_mask").and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                let cur_mask = {
                    let mut st = state.write().await;
                    if op == 1 {
                        st.preview_mask = if ver >= 2 { mask } else { en };
                    }
                    st.preview_mask
                };
                let rsp = codec.encode_envelope(
                    "device/cmd/vt/sdk_preview_rsp",
                    &json!({ "ret_code": 0, "enabled": u8::from(cur_mask != 0), "stream_mask": cur_mask }),
                    seq,
                )?;
                let _ = biz_peer.put("device/cmd/vt/sdk_preview_rsp", rsp).encoding(Encoding::APPLICATION_PROTOBUF).await;
            }
            "app/cmd/tracking/ctrl_cmd" => {
                let tid = dec.data.get("selected_id").and_then(|v| v.as_u64()).unwrap_or(1) as u8;
                let start = dec.data.get("start_tracking").and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                {
                    let mut st = state.write().await;
                    st.tracking_active = start == 1;
                    st.tracking_id = if start == 1 { tid } else { 255 };
                }
                let rsp = codec.encode_envelope(
                    "device/cmd/tracking/ctrl_cmd_ack",
                    &json!({ "result": 0, "selected_id": tid, "start_tracking": start, "reserved": 0 }),
                    seq,
                )?;
                let _ = biz_peer.put("device/cmd/tracking/ctrl_cmd_ack", rsp).encoding(Encoding::APPLICATION_PROTOBUF).await;
            }
            "app/cmd/parameter/query_req" => {
                let pid = dec.data.get("param_id").and_then(|v| v.as_u64()).unwrap_or(1) as u8;
                let val = state.read().await.params.get(&pid).copied();
                let (ret, fval) = match val {
                    Some(v) => (0, v),
                    None => (1, 0.0),
                };
                let rsp = codec.encode_envelope(
                    "device/cmd/parameter/query_rsp",
                    &json!({ "mode_type": 1, "param_id": pid, "ret_code": ret, "reserved": 0, "param_value": fval }),
                    seq,
                )?;
                let _ = biz_peer.put("device/cmd/parameter/query_rsp", rsp).encoding(Encoding::APPLICATION_PROTOBUF).await;
            }
            "app/cmd/parameter/update_req" => {
                let pid = dec.data.get("param_id").and_then(|v| v.as_u64()).unwrap_or(1) as u8;
                let fval = dec.data.get("param_value").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                let ret = if state.read().await.params.contains_key(&pid) {
                    state.write().await.params.insert(pid, fval);
                    0
                } else {
                    2
                };
                let rsp = codec.encode_envelope(
                    "device/cmd/parameter/update_rsp",
                    &json!({ "ret_code": ret, "reserved": "hex:000000" }),
                    seq,
                )?;
                let _ = biz_peer.put("device/cmd/parameter/update_rsp", rsp).encoding(Encoding::APPLICATION_PROTOBUF).await;
            }
            "app/cmd/time/correction_req" => {
                let rsp = codec.encode_envelope("device/cmd/time/correction_rsp", &json!({ "ret_code": 0 }), seq)?;
                let _ = biz_peer.put("device/cmd/time/correction_rsp", rsp).encoding(Encoding::APPLICATION_PROTOBUF).await;
            }
            _ => {}
        }
    }

    sid_task.abort();
    tel_task.abort();
    dc_bridge.abort();
    rtc_srv.close();
    let _ = biz_peer.close().await;
    Ok(())
}

#[derive(Clone)]
struct Summary {
    mission_id: u8,
    sub_mode: u8,
    is_locked: u8,
    is_paused: u8,
    robot_state: u8,
    velocity_cms: i16,
    yaw_rate_rads: f32,
    pitch_01deg: i16,
    roll_01deg: i16,
    gimbal_01deg: i16,
    height_01cm: u8,
    obstacle_cm: u16,
    trip_odom_m: f32,
    soc: u8,
    audio_call_open: bool,
    tracking_id: u8,
    tracking_active: bool,
}

impl MockRobotState {
    fn clone_summary(&self) -> Summary {
        Summary {
            mission_id: self.mission_id,
            sub_mode: self.sub_mode,
            is_locked: self.is_locked,
            is_paused: self.is_paused,
            robot_state: self.robot_state,
            velocity_cms: self.velocity_cms,
            yaw_rate_rads: self.yaw_rate_rads,
            pitch_01deg: self.pitch_01deg,
            roll_01deg: self.roll_01deg,
            gimbal_01deg: self.gimbal_01deg,
            height_01cm: self.height_01cm,
            obstacle_cm: self.obstacle_cm,
            trip_odom_m: self.trip_odom_m,
            soc: self.soc,
            audio_call_open: self.audio_call_open,
            tracking_id: self.tracking_id,
            tracking_active: self.tracking_active,
        }
    }
}
