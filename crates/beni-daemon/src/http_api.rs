//! Axum HTTP + WebSocket API for the Voice-First Companion & SDK Debug Dashboard.
//!
//! Enforces principal separation:
//! - `debug` role: full access including raw `/api/topic/send` (still T2/T3 gated) & joystick.
//! - `guardian` role: voice, E-Stop, resume, LEDs, gestures, telemetry — CANNOT call raw `/api/topic/send`.

use crate::audio::transcode_bytes_to_pcm16k;
use crate::core::BeniCore;
use crate::dsh::{DshConfigPatch, DshManager, StartDshRequest};
use crate::mock_robot::RunningMockRobot;
use crate::omni_realtime::{match_wake_word, OmniConfigPatch, OmniRealtimeManager, WakeMatch};
use crate::ros2::{Ros2ConfigPatch, Ros2Manager};
use axum::{
    body::{Body, Bytes},
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        OriginalUri, Path as AxumPath, Query, State,
    },
    http::{header, HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use beni_protocol::{ClientRole, ExternalPoseInput, OdomConfig};
use beni_transport::BeniCredentials;
use serde::Deserialize;
use serde_json::{json, Value};
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Mutex;
use tower_http::cors::{Any, CorsLayer};
use tower_http::services::{ServeDir, ServeFile};

pub struct AppState {
    pub core: Arc<BeniCore>,
    pub mock_robot: Mutex<Option<RunningMockRobot>>,
    pub credentials_path: PathBuf,
    pub dsh: Arc<DshManager>,
    pub omni: Arc<OmniRealtimeManager>,
    pub ros2: Arc<Ros2Manager>,
}

pub fn build_router(state: Arc<AppState>, static_dir: Option<PathBuf>) -> Router {
    let api = Router::new()
        .route("/api/health", get(health))
        .route("/api/state", get(get_state))
        .route("/api/manifest", get(get_manifest))
        .route("/api/registry", get(get_registry))
        .route("/api/timeline", get(get_timeline))
        .route(
            "/api/settings/credentials",
            get(get_settings_credentials).post(post_settings_credentials),
        )
        .route("/api/connect", post(post_connect))
        .route("/api/disconnect", post(post_disconnect))
        .route("/api/safety", post(post_safety_unlock))
        .route("/api/safety/unlock", post(post_safety_unlock))
        .route("/api/estop", post(post_estop))
        .route("/api/resume", post(post_resume))
        .route("/api/voice/say", post(post_voice_say))
        .route("/api/voice/utterance", post(post_voice_utterance))
        .route("/api/voice/cancel", post(post_voice_cancel))
        .route("/ws/voice",get(crate::voice_ws::upgrade))
        .route("/api/voice/aec/status",get(crate::voice_ws::status))
        .route("/api/voice/aec/dump",post(crate::voice_ws::dump))
        .route("/api/voice/audio", post(post_voice_audio))
        .route("/api/voice/wake", post(post_voice_wake))
        .route("/api/voice/enroll", post(post_voice_enroll))
        .route("/api/sfx", post(post_sfx))
        .route("/api/led/preset", post(post_led_preset))
        .route("/api/led/pixels", post(post_led_pixels))
        .route("/api/gesture", post(post_gesture))
        .route("/api/stand", post(post_stand))
        .route("/api/mode", post(post_mode))
        .route("/api/tracking", post(post_tracking))
        .route("/api/vision/targets", get(get_vision_targets))
        .route("/api/camera/control", post(post_camera_control))
        .route("/api/preview", post(post_preview))
        .route("/api/joystick/intent", post(post_joystick_intent))
        .route("/api/topic/send", post(post_topic_send))
        .route("/api/g7/calibrate", post(post_g7_calibrate))
        .route("/api/g9/led-walk", post(post_g9_led_walk))
        .route("/api/capture/toggle", post(post_capture_toggle))
        .route("/api/odom", get(get_odom))
        .route("/api/odom/reset", post(post_odom_reset))
        .route("/api/odom/config", post(post_odom_config))
        .route("/api/odom/modules", get(get_odom_modules))
        .route("/api/odom/module", post(post_odom_module))
        .route("/api/odom/external", post(post_odom_external))
        .route("/api/video/snapshot", get(get_video_snapshot))
        .route("/api/video/stream", get(get_video_stream))
        .route("/api/dsh/status", get(get_dsh_status))
        .route("/api/dsh/start", post(post_dsh_start))
        .route("/api/dsh/stop", post(post_dsh_stop))
        .route("/api/dsh/config", post(post_dsh_config))
        .route(
            "/api/dsh/console/{*subpath}",
            get(proxy_dsh_console).post(proxy_dsh_console),
        )
        .route("/api/omni/config", get(get_omni_config).post(post_omni_config))
        .route("/api/omni/audition", post(post_omni_audition))
        .route("/api/omni/v1/chat/completions", post(post_omni_chat_completions))
        .route("/api/ros2/status", get(get_ros2_status))
        .route("/api/ros2/config", post(post_ros2_config))
        .route("/api/ros2/start", post(post_ros2_start))
        .route("/api/ros2/stop", post(post_ros2_stop))
        .route("/ws", get(ws_handler))
        .with_state(state);

    let router = if let Some(dir) = static_dir.filter(|d| d.exists()) {
        let index = dir.join("index.html");
        api.fallback_service(ServeDir::new(dir).fallback(ServeFile::new(index)))
    } else {
        api
    };

    router.layer(
        CorsLayer::new()
            .allow_origin(Any)
            .allow_methods(Any)
            .allow_headers(Any),
    )
}

pub(crate) async fn resolve_role(headers: &HeaderMap, core: &BeniCore) -> Result<ClientRole, (StatusCode, Json<Value>)> {
    let cfg = core.config.read().await;
    let bearer = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "));

    // If explicit tokens are configured, authenticate strictly by token!
    if cfg.debug_token.is_some() || cfg.guardian_token.is_some() {
        if let Some(tok) = bearer {
            if cfg.debug_token.as_deref() == Some(tok) {
                return Ok(ClientRole::Debug);
            }
            if cfg.guardian_token.as_deref() == Some(tok) {
                return Ok(ClientRole::Guardian);
            }
        }
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({ "ok": false, "error": "Missing or invalid Bearer token" })),
        ));
    }

    // Localhost dev mode: honor X-Beni-Role header (default: debug)
    let hdr = headers
        .get("x-beni-role")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("debug");
    Ok(match hdr {
        "guardian" => ClientRole::Guardian,
        "agent" => ClientRole::Agent,
        "child-surface" | "child" => ClientRole::ChildSurface,
        _ => ClientRole::Debug,
    })
}

fn api_err(code: StatusCode, msg: impl ToString) -> (StatusCode, Json<Value>) {
    (code, Json(json!({ "ok": false, "error": msg.to_string() })))
}

async fn health(State(st): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "instance_id": st.core.instance_id,
        "connected": st.core.current_session().await.is_some(),
    }))
}

async fn get_state(State(st): State<Arc<AppState>>) -> Json<Value> {
    let snap = st.core.dashboard_snapshot().await;
    Json(json!({ "ok": true, "data": snap }))
}

async fn get_manifest(State(st): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({ "ok": true, "data": st.core.body_manifest() }))
}

async fn get_registry(State(st): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({ "ok": true, "data": st.core.registry.to_dashboard_json() }))
}

async fn get_timeline(State(st): State<Arc<AppState>>) -> Json<Value> {
    let snap = st.core.dashboard_snapshot().await;
    Json(json!({ "ok": true, "data": snap.connection }))
}

async fn build_sanitized_credentials_view(st: &AppState) -> Value {
    let cfg = st.core.config.read().await.clone();
    let existing = BeniCredentials::from_file(&st.credentials_path).ok();
    match existing {
        Some(c) => json!({
            "credentials_path": st.credentials_path.display().to_string(),
            "exists": true,
            "has_private_key": !c.private_key.trim().is_empty(),
            "private_key_len": c.private_key.trim().len(),
            "local_ip": c.local_ip,
            "port": c.port,
            "sn": c.sn,
            "pair_id": c.pair_id,
            "public_key": c.public_key,
            "device_public_key": c.device_public_key,
            "version": c.version,
            "credential_epoch": c.credential_epoch,
            "enable_stereo": cfg.enable_stereo,
            "zigzag_robot_status": cfg.zigzag_robot_status,
            "suppress_onboard_ego": cfg.suppress_onboard_ego,
        }),
        None => json!({
            "credentials_path": st.credentials_path.display().to_string(),
            "exists": false,
            "has_private_key": false,
            "private_key_len": 0,
            "local_ip": "",
            "port": 1024,
            "sn": "",
            "pair_id": "",
            "public_key": "",
            "device_public_key": "",
            "version": 1,
            "credential_epoch": "1",
            "enable_stereo": cfg.enable_stereo,
            "zigzag_robot_status": cfg.zigzag_robot_status,
            "suppress_onboard_ego": cfg.suppress_onboard_ego,
        }),
    }
}

async fn get_settings_credentials(State(st): State<Arc<AppState>>) -> Json<Value> {
    let data = build_sanitized_credentials_view(&st).await;
    Json(json!({ "ok": true, "data": data }))
}

#[derive(Deserialize)]
struct SaveCredentialsBody {
    raw_json: Option<String>,
    local_ip: Option<String>,
    port: Option<u16>,
    sn: Option<String>,
    pair_id: Option<String>,
    private_key: Option<String>,
    public_key: Option<String>,
    device_public_key: Option<String>,
    enable_stereo: Option<bool>,
    zigzag_robot_status: Option<bool>,
    suppress_onboard_ego: Option<bool>,
    connect_now: Option<bool>,
}

async fn post_settings_credentials(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<SaveCredentialsBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role != ClientRole::Debug {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "仅 debug 角色可修改配对凭据与机器人 IP 配置",
        ));
    }

    let existing = BeniCredentials::from_file(&st.credentials_path).ok();
    let mut creds = if let Some(raw) = body.raw_json.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        BeniCredentials::from_json_str(raw).map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("{e:#}")))?
    } else if let Some(prev) = existing.clone() {
        prev
    } else {
        BeniCredentials {
            version: Some(1),
            sn: String::new(),
            credential_epoch: Some("1".into()),
            pair_id: String::new(),
            private_key: String::new(),
            public_key: String::new(),
            device_public_key: String::new(),
            local_ip: String::new(),
            port: 1024,
        }
    };

    if let Some(ip) = body.local_ip.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        creds.local_ip = ip.to_string();
    }
    if let Some(p) = body.port.filter(|&p| p > 0) {
        creds.port = p;
    }
    if let Some(sn) = body.sn.as_deref().map(str::trim) {
        if !sn.is_empty() || body.raw_json.is_none() {
            creds.sn = sn.to_string();
        }
    }
    if let Some(pid) = body.pair_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        creds.pair_id = pid.to_string();
    }
    if let Some(pk) = body.private_key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        creds.private_key = pk.to_string();
    }
    if let Some(pubk) = body.public_key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        creds.public_key = pubk.to_string();
    }
    if let Some(dpk) = body.device_public_key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        creds.device_public_key = dpk.to_string();
    }

    // Validate & persist securely (0600 on Unix)
    creds
        .save_to_file_secure(&st.credentials_path)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;

    {
        let mut cfg = st.core.config.write().await;
        if let Some(stereo) = body.enable_stereo {
            cfg.enable_stereo = stereo;
        }
        if let Some(zz) = body.zigzag_robot_status {
            cfg.zigzag_robot_status = zz;
        }
    }

    if let Some(sup) = body.suppress_onboard_ego {
        st.core.set_suppress_onboard_ego(sup).await;
    }

    let sanitized = build_sanitized_credentials_view(&st).await;
    if !body.connect_now.unwrap_or(true) {
        return Ok(Json(json!({
            "ok": true,
            "saved": true,
            "connected": false,
            "data": sanitized,
        })));
    }

    if let Some(old) = st.mock_robot.lock().await.take() {
        old.stop();
    }
    match st.core.connect(creds).await {
        Ok(tl) => Ok(Json(json!({
            "ok": true,
            "saved": true,
            "connected": true,
            "timeline": tl,
            "data": sanitized,
        }))),
        Err(e) => Ok(Json(json!({
            "ok": true,
            "saved": true,
            "connected": false,
            "connect_error": format!("{e:#}"),
            "data": sanitized,
        }))),
    }
}

#[derive(Deserialize)]
struct ConnectBody {
    mock: Option<bool>,
    credentials_path: Option<String>,
    credentials: Option<BeniCredentials>,
}

async fn post_connect(
    State(st): State<Arc<AppState>>,
    Json(body): Json<ConnectBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let creds = if body.mock.unwrap_or(false) {
        let mut guard = st.mock_robot.lock().await;
        if let Some(old) = guard.take() {
            old.stop();
        }
        let mock = RunningMockRobot::spawn(Ipv4Addr::LOCALHOST, 0)
            .await
            .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        let c = mock.credentials.clone();
        *guard = Some(mock);
        c
    } else {
        if let Some(old) = st.mock_robot.lock().await.take() {
            old.stop();
        }
        if let Some(c) = body.credentials {
            c
        } else if let Some(path) = body.credentials_path.filter(|p| !p.trim().is_empty()) {
            BeniCredentials::from_file(&path).map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?
        } else {
            BeniCredentials::from_file(&st.credentials_path).map_err(|e| {
                api_err(
                    StatusCode::BAD_REQUEST,
                    format!("尚未配置有效配对凭据（{}）: {e}", st.credentials_path.display()),
                )
            })?
        }
    };

    let tl = st
        .core
        .connect(creds)
        .await
        .map_err(|e| api_err(StatusCode::BAD_GATEWAY, format!("{e:#}")))?;
    Ok(Json(json!({ "ok": true, "timeline": tl })))
}

async fn post_disconnect(State(st): State<Arc<AppState>>) -> Json<Value> {
    st.core.disconnect().await;
    if let Some(old) = st.mock_robot.lock().await.take() {
        old.stop();
    }
    Json(json!({ "ok": true }))
}

#[derive(Deserialize)]
struct UnlockBody {
    t2: Option<bool>,
    t3: Option<bool>,
    companion_mode: Option<bool>,
    suppress_onboard_ego: Option<bool>,
}

async fn post_safety_unlock(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<UnlockBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role != ClientRole::Debug {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "Only `debug` role may change T2/T3/companion locks",
        ));
    }
    st.core.set_unlock_tiers(body.t2, body.t3);
    if let Some(cm) = body.companion_mode {
        st.core.set_companion_mode(cm).await;
    }
    if let Some(sup) = body.suppress_onboard_ego {
        st.core.set_suppress_onboard_ego(sup).await;
    }
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct EstopBody {
    by: Option<String>,
    reason: Option<String>,
}

async fn post_estop(
    State(st): State<Arc<AppState>>,
    Json(body): Json<EstopBody>,
) -> Json<Value> {
    let state = st
        .core
        .emergency_stop(
            body.by.as_deref().unwrap_or("dashboard"),
            body.reason.as_deref().unwrap_or("Manual E-Stop"),
        )
        .await;
    Json(json!({ "ok": true, "state": state }))
}

#[derive(Deserialize)]
struct ResumeBody {
    by: Option<String>,
}

async fn post_resume(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<ResumeBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    let state = st
        .core
        .resume(role, body.by.as_deref().unwrap_or("dashboard-user"))
        .await
        .map_err(|e| api_err(StatusCode::FORBIDDEN, e))?;
    Ok(Json(json!({ "ok": true, "state": state })))
}

#[derive(Deserialize)]
struct SayBody {
    text: String,
    provider: Option<String>,
}

async fn post_voice_say(
    State(st): State<Arc<AppState>>,
    Json(body): Json<SayBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let res = st
        .core
        .speak_now(&body.text, body.provider.as_deref())
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "data": res })))
}

#[derive(Deserialize)]
struct UtteranceBody {
    text: String,
    speaker: Option<String>,
    role: Option<String>,
    tz: Option<String>,
}

async fn post_voice_utterance(
    State(st): State<Arc<AppState>>,
    Json(body): Json<UtteranceBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = match body.role.as_deref().unwrap_or("child-surface") {
        "guardian" => ClientRole::Guardian,
        "debug" => ClientRole::Debug,
        _ => ClientRole::ChildSurface,
    };
    let speaker = body.speaker.as_deref().unwrap_or("child");
    let use_dsh_console = st.dsh.status(vec![]).await.console_ready;

    // When managed DSH console is ready, route directly to the single active DSH session
    // instead of broadcasting a UDS wake event across cached background sessions.
    let mut res = st
        .core
        .handle_voice_utterance_ex(&body.text, speaker, role, !use_dsh_console)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;

    if use_dsh_console && res.get("action").and_then(Value::as_str) != Some("fast_stop") {
        let omni_cfg = st.omni.snapshot_config().await;
        let clean_text = body.text.trim().to_string();
        let tz_opt = body.tz.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);

        if omni_cfg.voice_architecture == "layered" && st.omni.is_configured().await {
            let dsh_bg = st.dsh.clone();
            let cfg_bg = omni_cfg.clone();
            let tz_bg = tz_opt.clone();
            match st
                .omni
                .run_layered_front_turn(st.core.clone(), &clean_text, None, move |worker_task| {
                    tokio::spawn(async move {
                        sync_dsh_model_for_cfg(&dsh_bg, &cfg_bg).await;
                        let mut prompt_obj = json!({ "text": worker_task });
                        if let Some(tz) = tz_bg {
                            prompt_obj["timeZone"] = json!(tz);
                        }
                        let _ = dsh_bg
                            .proxy_console(
                                Method::POST,
                                "prompt",
                                None,
                                serde_json::to_vec(&prompt_obj).unwrap_or_default(),
                            )
                            .await;
                    });
                })
                .await
            {
                Ok(turn) => {
                    if let Some(obj) = res.as_object_mut() {
                        obj.insert("dsh_dispatched".into(), Value::Bool(turn.delegated_task.is_some()));
                        obj.insert("layered_ack".into(), json!(turn.ack_text));
                        obj.insert("delegated_task".into(), json!(turn.delegated_task));
                    }
                    return Ok(Json(json!({ "ok": true, "data": res })));
                }
                Err(e) => {
                    tracing::warn!("Layered front-end failed in post_voice_utterance ({e:#}), falling back to direct DSH dispatch");
                }
            }
        }

        sync_dsh_model_for_cfg(&st.dsh, &omni_cfg).await;
        let mut prompt_obj = json!({ "text": clean_text });
        if let Some(tz) = tz_opt {
            prompt_obj["timeZone"] = json!(tz);
        }
        let prompt_body = serde_json::to_vec(&prompt_obj).unwrap_or_default();
        let dsh_dispatched = match st
            .dsh
            .proxy_console(Method::POST, "prompt", None, prompt_body)
            .await
        {
            Ok((code, _, _)) => code.is_success(),
            Err(_) => false,
        };
        if dsh_dispatched {
            if let Some(obj) = res.as_object_mut() {
                obj.insert("dsh_dispatched".into(), Value::Bool(true));
            }
        } else {
            let barge = res
                .get("barge_in_spoken")
                .and_then(Value::as_str)
                .map(str::to_string);
            st.core
                .emit_voice_wake_event(&clean_text, speaker, role, barge.as_deref())
                .await;
        }
    }

    Ok(Json(json!({ "ok": true, "data": res })))
}

async fn post_voice_cancel(State(st): State<Arc<AppState>>) -> Json<Value> {
    let spoken = st.core.audio.cancel(None).await;
    st.core.set_led_preset("idle_breath").await;
    Json(json!({ "ok": true, "spokenText": spoken }))
}

#[derive(Deserialize, Default)]
pub(crate) struct VoiceAudioQuery {
    pub dispatch: Option<String>,
    pub mode: Option<String>,
    pub awake: Option<bool>,
    pub tz: Option<String>,
}

async fn post_voice_audio(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<VoiceAudioQuery>,
    body: Bytes,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let mime = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("audio/webm");

    let mut pcm16k_opt: Option<Vec<u8>> = None;
    let text = if st.omni.is_configured().await {
        let pcm16k = if mime.contains("audio/pcm") || mime.contains("audio/l16") {
            body.to_vec()
        } else {
            transcode_bytes_to_pcm16k(&body)
                .await
                .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("音频转码 16kHz PCM 失败: {e:#}")))?
        };
        let transcript = st
            .omni
            .transcribe_pcm16k(&pcm16k)
            .await
            .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("Qwen 语音转写失败: {e:#}")))?;
        pcm16k_opt = Some(pcm16k);
        transcript
    } else {
        st.core
            .transcribe_audio(body.to_vec(), mime)
            .await
            .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?
    };

    process_voice_transcript(
        &st,
        text,
        pcm16k_opt,
        TranscriptOptions {
            query: q,
            via_aec: false,
            spoken: None,
            bytes: body.len(),
        },
    )
    .await
}

fn echoes(text: &str, spoken: &str) -> bool {
    let normalize = |s: &str| {
        s.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .take(1024)
            .collect::<String>()
    };
    let a = normalize(text);
    let b = normalize(spoken);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if b.contains(&a) {
        return true;
    }
    let a: Vec<_> = a.chars().collect();
    let b: Vec<_> = b.chars().collect();
    // Minimum edit distance to a contiguous span of the spoken utterance.
    let mut row = vec![0usize; b.len() + 1];
    for (i, x) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let prev = row[j + 1];
            row[j + 1] = (row[j] + 1).min(prev + 1).min(diagonal + usize::from(x != y));
            diagonal = prev;
        }
    }
    row.iter().min().unwrap() * 5 <= a.len() * 2
}

pub(crate) struct TranscriptOptions<'a> {
    pub query: VoiceAudioQuery,
    pub via_aec: bool,
    pub spoken: Option<&'a [String; 2]>,
    pub bytes: usize,
}

pub(crate) async fn process_voice_transcript(
    st: &AppState,
    text: String,
    pcm16k_opt: Option<Vec<u8>>,
    opts: TranscriptOptions<'_>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let TranscriptOptions {
        query: q,
        via_aec,
        spoken,
        bytes,
    } = opts;
    if via_aec && spoken.is_some_and(|texts| texts.iter().any(|s| echoes(&text, s))) {
        st.core
            .audio
            .false_barge_suspects
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return Ok(Json(
            json!({"ok":true,"action":"ignored_echo","transcript":text,"dsh_dispatched":false}),
        ));
    }
    let omni_cfg = st.omni.snapshot_config().await;
    let mode = q.mode.as_deref().unwrap_or(&omni_cfg.wake_mode);
    let already_awake = q.awake.unwrap_or(false);

    // Check fast-stop keywords unconditionally before wake-word gating (using hardened matcher
    // that rejects multi-comma ASR hotword dumps).
    let looks_like_stop = crate::core::BeniCore::is_real_fast_stop_utterance(&text);

    if looks_like_stop {
        let res = st
            .core
            .handle_voice_utterance(&text, "child-mic", ClientRole::ChildSurface)
            .await
            .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
        return Ok(Json(json!({
            "ok": true,
            "action": "fast_stop",
            "transcript": text,
            "dsh_dispatched": false,
            "data": res
        })));
    }

    // Server-side echo & ambient noise guard for hands-free mode:
    // 1) Ignore Beni's own speaker echo while playing + 850ms tail (covers speaker buffer & room reverb)
    if !via_aec && mode != "manual"
        && omni_cfg.mute_while_speaking
        && st.core.audio.speaking_or_recently_spoke(850)
    {
        tracing::info!(bytes, mode, awake = already_awake, transcript = %text, action = "ignored_echo", "Voice audio filtered");
        return Ok(Json(json!({
            "ok": true,
            "action": "ignored_echo",
            "transcript": text,
            "dsh_dispatched": false
        })));
    }

    // 2) Drop single-syllable ambient noise / breathing blips OR exact self-echo of short wake_reply_text
    if mode != "manual" {
        let meaningful: String = text
            .chars()
            .filter(|c| c.is_alphanumeric() || ('\u{4e00}'..='\u{9fff}').contains(c))
            .collect();
        let lower_m = meaningful.to_lowercase();
        let wake_reply_clean: String = omni_cfg
            .wake_reply_text
            .chars()
            .filter(|c| c.is_alphanumeric() || ('\u{4e00}'..='\u{9fff}').contains(c))
            .collect::<String>()
            .to_lowercase();
        let is_wake_reply_echo = !wake_reply_clean.is_empty() && lower_m == wake_reply_clean;
        let is_filler_blip = meaningful.chars().count() <= 1
            || is_wake_reply_echo
            || matches!(
                lower_m.as_str(),
                "嗯" | "嗯嗯" | "啊" | "啊啊" | "哦" | "呃" | "哼" | "哈" | "喂"
                    | "uh" | "um" | "hm" | "hmm" | "un" | "en" | "er" | "ah" | "eh" | "oh" | "mm" | "mhm" | "ha"
            );
        if is_filler_blip {
            tracing::info!(bytes, mode, awake = already_awake, transcript = %text, action = if is_wake_reply_echo { "ignored_echo" } else { "ignored_noise" }, "Voice audio filtered");
            return Ok(Json(json!({
                "ok": true,
                "action": if is_wake_reply_echo { "ignored_echo" } else { "ignored_noise" },
                "transcript": text,
                "dsh_dispatched": false
            })));
        }
    }

    // Allow natural follow-up without re-saying "Hi Beni" while Beni is speaking OR within
    // `awake_window_secs` right after Beni finishes speaking (unless robot was paused by stop).
    let body_paused = st.core.body_state().await.mode == beni_protocol::BodyMode::Paused;
    let recently_spoke = !body_paused
        && st
            .core
            .audio
            .speaking_or_recently_spoke(omni_cfg.awake_window_secs.saturating_mul(1000));
    let effective_awake = already_awake || recently_spoke;

    // Wake-word gate when in hands-free `wake_word` mode
    let dispatch_text = if mode == "wake_word" {
        match match_wake_word(&text, &omni_cfg.wake_words) {
            WakeMatch::NoMatch if !effective_awake => {
                tracing::info!(
                    bytes,
                    mode,
                    awake = effective_awake,
                    transcript = %text,
                    wake_words = ?omni_cfg.wake_words,
                    action = "ignored_no_wake",
                    "Voice audio did not match wake word"
                );
                return Ok(Json(json!({
                    "ok": true,
                    "action": "ignored_no_wake",
                    "transcript": text,
                    "dsh_dispatched": false
                })));
            }
            WakeMatch::NoMatch => text.clone(),
            WakeMatch::WakeOnly => {
                tracing::info!(bytes, mode, awake = already_awake, transcript = %text, action = "woke_up", "Hands-free wake word matched");
                // Instant non-blocking physical wake cue: cyan ring + gentle nod + 15ms happy chime (or optional short reply)
                st.core.set_led_preset("listening_cyan").await;
                let _ = st
                    .core
                    .start_goal(
                        "voice-wake",
                        ClientRole::Agent,
                        "gesture",
                        json!({ "kind": "nod", "duration_ms": 650 }),
                    )
                    .await;
                let core_ack = st.core.clone();
                let omni_ack = st.omni.clone();
                let ack_text = omni_cfg.wake_reply_text.clone();
                tokio::spawn(async move {
                    if ack_text.trim().is_empty() {
                        let _ = core_ack.play_sfx(1).await;
                    } else if let (Some(sess), Ok(pcm)) = (
                        core_ack.current_session().await,
                        omni_ack.cached_wake_ack_pcm24k(&ack_text).await,
                    ) {
                        if core_ack.audio.play_pcm24k_wake_ack(&sess, &pcm, &ack_text).await.is_err() {
                            let _ = core_ack.play_sfx(1).await;
                        }
                    } else {
                        let _ = core_ack.play_sfx(1).await;
                    }
                });
                return Ok(Json(json!({
                    "ok": true,
                    "action": "woke_up",
                    "transcript": text,
                    "awake_secs": omni_cfg.awake_window_secs,
                    "dsh_dispatched": false
                })));
            }
            WakeMatch::WakeWithCommand(cmd) => cmd,
        }
    } else {
        text.clone()
    };

    let want_dsh_prompt = q.dispatch.as_deref() == Some("dsh");
    // IMPORTANT: When dispatching via DSH Console `/prompt`, suppress the redundant UDS `utterance`
    // Wake event so the agent NEVER receives the same voice instruction twice!
    let res = st
        .core
        .handle_voice_utterance_ex(
            &dispatch_text,
            "child-mic",
            ClientRole::ChildSurface,
            !want_dsh_prompt,
        )
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;

    let is_fast_stop = res.get("action").and_then(Value::as_str) == Some("fast_stop");
    let mut dsh_dispatched = false;
    let mut layered_ack: Option<String> = None;
    let mut delegated_task: Option<String> = None;

    if !is_fast_stop {
        let tz_opt = q
            .tz
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        // Mode 1: Layered Dual-Brain (Realtime Voice Front-End speaks immediately + delegates real tasks to DeepSeek-V4.1-Flash!)
        if want_dsh_prompt
            && omni_cfg.voice_architecture == "layered"
            && st.omni.is_configured().await
        {
            let dsh_bg = st.dsh.clone();
            let cfg_bg = omni_cfg.clone();
            let tz_bg = tz_opt.clone();
            let pcm_for_front = pcm16k_opt.clone();
            match st
                .omni
                .run_layered_front_turn(
                    st.core.clone(),
                    &dispatch_text,
                    pcm_for_front,
                    move |worker_task| {
                        tokio::spawn(async move {
                            sync_dsh_model_for_cfg(&dsh_bg, &cfg_bg).await;
                            let mut prompt_obj = json!({ "text": worker_task });
                            if let Some(tz) = tz_bg {
                                prompt_obj["timeZone"] = json!(tz);
                            }
                            let _ = dsh_bg
                                .proxy_console(
                                    Method::POST,
                                    "prompt",
                                    None,
                                    serde_json::to_vec(&prompt_obj).unwrap_or_default(),
                                )
                                .await;
                        });
                    },
                )
                .await
            {
                Ok(turn) => {
                    dsh_dispatched = turn.delegated_task.is_some();
                    layered_ack = if turn.ack_text.is_empty() {
                        None
                    } else {
                        Some(turn.ack_text)
                    };
                    delegated_task = turn.delegated_task;
                }
                Err(e) => {
                    tracing::warn!("Layered front-end turn failed ({e:#}), falling back to direct DSH dispatch");
                }
            }
        }

        // Mode 2 (`asr_worker_tts`), Mode 3 (`omni_direct`), or fallback if layered front-end errored
        let handled_by_layered = omni_cfg.voice_architecture == "layered"
            && (layered_ack.is_some() || delegated_task.is_some());
        if !handled_by_layered {
            if omni_cfg.voice_architecture == "omni_direct" {
                if let Some(pcm16k) = pcm16k_opt {
                    st.omni.set_heard_audio(dispatch_text.clone(), pcm16k).await;
                }
            }
            if want_dsh_prompt {
                sync_dsh_model_for_cfg(&st.dsh, &omni_cfg).await;
                let mut prompt_obj = json!({ "text": dispatch_text });
                if let Some(tz) = tz_opt {
                    prompt_obj["timeZone"] = json!(tz);
                }
                let prompt_body = serde_json::to_vec(&prompt_obj).unwrap_or_default();
                if let Ok((code, _, _)) = st
                    .dsh
                    .proxy_console(Method::POST, "prompt", None, prompt_body)
                    .await
                {
                    dsh_dispatched = code.is_success();
                }
                // Fallback to UDS Wake event ONCE only if the console bridge wasn't reachable
                if !dsh_dispatched {
                    let barge = res.get("barge_in_spoken").and_then(Value::as_str);
                    st.core
                        .emit_voice_wake_event(&dispatch_text, "child-mic", ClientRole::ChildSurface, barge)
                        .await;
                }
            }
        }
    }

    tracing::info!(
        bytes,
        mode,
        arch = %omni_cfg.voice_architecture,
        awake = already_awake,
        transcript = %text,
        command = %dispatch_text,
        dsh_dispatched,
        delegated = ?delegated_task,
        action = if is_fast_stop { "fast_stop" } else { "dispatched" },
        "Voice audio processed"
    );

    Ok(Json(json!({
        "ok": true,
        "action": if is_fast_stop { "fast_stop" } else { "dispatched" },
        "voice_architecture": omni_cfg.voice_architecture,
        "transcript": text,
        "command": dispatch_text,
        "layered_ack": layered_ack,
        "delegated_task": delegated_task,
        "awake_secs": omni_cfg.awake_window_secs,
        "dsh_dispatched": dsh_dispatched,
        "data": res
    })))
}

#[derive(Deserialize, Default)]
struct VoiceWakeBody {
    source: Option<String>,
    label: Option<String>,
    score: Option<f32>,
}

/// Trigger immediate physical wake acknowledgment (used by browser local acoustic wake-word matcher).
async fn post_voice_wake(State(st): State<Arc<AppState>>, body: Option<Json<VoiceWakeBody>>) -> Json<Value> {
    let b = body.map(|j| j.0).unwrap_or_default();
    tracing::info!(source=?b.source,label=?b.label,score=?b.score,"Direct hands-free wake triggered");
    local_wake(&st).await
}
pub(crate) async fn local_wake(st: &AppState) -> Json<Value> {
    let omni_cfg = st.omni.snapshot_config().await;
    st.core.set_led_preset("listening_cyan").await;
    let _ = st
        .core
        .start_goal(
            "voice-wake",
            ClientRole::Agent,
            "gesture",
            json!({ "kind": "nod", "duration_ms": 800 }),
        )
        .await;
    let core_ack = st.core.clone();
    let omni_ack = st.omni.clone();
    let ack_text = omni_cfg.wake_reply_text.clone();
    tokio::spawn(async move {
        if ack_text.trim().is_empty() {
            let _ = core_ack.play_sfx(1).await;
        } else if let (Some(sess), Ok(pcm)) = (
            core_ack.current_session().await,
            omni_ack.cached_wake_ack_pcm24k(&ack_text).await,
        ) {
            if core_ack.audio.play_pcm24k_wake_ack(&sess, &pcm, &ack_text).await.is_err() {
                let _ = core_ack.play_sfx(1).await;
            }
        } else {
            let _ = core_ack.play_sfx(1).await;
        }
    });
    Json(json!({
        "ok": true,
        "action": "woke_up",
        "awake_secs": omni_cfg.awake_window_secs
    }))
}

/// Enroll a user-recorded wake-word audio sample:
/// 1) Transcribes exactly what Qwen ASR hears for this speaker's voice,
/// 2) Automatically adds that transcription to persisted `wake_words`,
/// 3) Computes RMS energy so the client can calibrate `vad_threshold` effortlessly.
async fn post_voice_enroll(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role != ClientRole::Debug {
        return Err(api_err(StatusCode::FORBIDDEN, "仅调试角色可录制并保存唤醒词校准样本"));
    }
    let mime = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("audio/pcm");
    let pcm16k = if mime.contains("audio/pcm") || mime.contains("audio/l16") {
        body.to_vec()
    } else {
        transcode_bytes_to_pcm16k(&body)
            .await
            .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("音频转码 16kHz PCM 失败: {e:#}")))?
    };
    if pcm16k.len() < 3200 {
        return Err(api_err(StatusCode::BAD_REQUEST, "唤醒词录音过短，请清晰说一遍唤醒词"));
    }

    // Measure peak 50ms-window RMS to suggest a calibrated VAD threshold for this mic + speaker distance
    let mut max_rms = 0.0f32;
    for chunk in pcm16k.chunks(1600) {
        let mut sum_sq = 0.0f64;
        let mut n = 0usize;
        for pair in chunk.chunks_exact(2) {
            let s = i16::from_le_bytes([pair[0], pair[1]]) as f64 / 32768.0;
            sum_sq += s * s;
            n += 1;
        }
        if n > 0 {
            let r = (sum_sq / n as f64).sqrt() as f32;
            if r > max_rms {
                max_rms = r;
            }
        }
    }
    let recommended_vad = (max_rms * 0.25).clamp(0.006, 0.032);

    let transcript = if st.omni.is_configured().await {
        st.omni
            .transcribe_pcm16k(&pcm16k)
            .await
            .unwrap_or_default()
    } else {
        String::new()
    };

    let clean_word = transcript
        .trim()
        .trim_matches(|c: char| {
            c.is_whitespace() || matches!(c, ',' | '.' | '!' | '?' | '，' | '。' | '！' | '？')
        })
        .to_string();

    let mut cur = st.omni.snapshot_config().await;
    if !clean_word.is_empty()
        && clean_word.chars().count() <= 20
        && !cur
            .wake_words
            .iter()
            .any(|w| w.eq_ignore_ascii_case(&clean_word))
    {
        cur.wake_words.push(clean_word.clone());
    }
    let updated = st
        .omni
        .update_config(OmniConfigPatch {
            wake_words: Some(cur.wake_words),
            vad_threshold: Some(recommended_vad),
            ..Default::default()
        })
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    tracing::info!(
        transcript = %transcript,
        added_word = %clean_word,
        max_rms,
        recommended_vad,
        "Enrolled personal wake-word sample"
    );

    Ok(Json(json!({
        "ok": true,
        "transcript": transcript,
        "added_word": clean_word,
        "peak_rms": max_rms,
        "recommended_vad": recommended_vad,
        "data": updated
    })))
}

#[derive(Deserialize)]
struct SfxBody {
    sound_effect_id: u32,
}

async fn post_sfx(
    State(st): State<Arc<AppState>>,
    Json(body): Json<SfxBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let res = st
        .core
        .play_sfx(body.sound_effect_id)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "data": res })))
}

#[derive(Deserialize)]
struct LedPresetBody {
    preset: String,
}

async fn post_led_preset(
    State(st): State<Arc<AppState>>,
    Json(body): Json<LedPresetBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if st.core.current_session().await.is_none() {
        return Err(api_err(StatusCode::BAD_REQUEST, "尚未连接机器人，无法切换灯效"));
    }
    st.core.set_led_preset(&body.preset).await;
    Ok(Json(json!({ "ok": true, "preset": body.preset })))
}

#[derive(Deserialize)]
struct LedPixelsBody {
    pixels: Vec<u32>,
}

async fn post_led_pixels(
    State(st): State<Arc<AppState>>,
    Json(body): Json<LedPixelsBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let mut arr = [0u32; 14];
    for (i, &p) in body.pixels.iter().take(14).enumerate() {
        arr[i] = p;
    }
    st.core
        .set_led_pixels(arr)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct GestureBody {
    kind: String,
    duration_ms: Option<u64>,
}

async fn post_gesture(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<GestureBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    let goal = st
        .core
        .start_goal(
            "dashboard",
            role,
            "gesture",
            json!({ "kind": body.kind, "duration_ms": body.duration_ms.unwrap_or(1200) }),
        )
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "goal": goal })))
}

#[derive(Deserialize)]
struct StandBody {
    stand: bool,
    #[serde(default)]
    height: Option<u8>,
}

async fn post_stand(
    State(st): State<Arc<AppState>>,
    Json(body): Json<StandBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    st.core
        .stand_or_sit_with_height(body.stand, body.height)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "stand": body.stand, "height": body.height })))
}

#[derive(Deserialize)]
struct ModeBody {
    mission_id: u8,
    sub_mode: u8,
    drive_mode: Option<u8>,
    control_orientation: Option<u8>,
    follow_distance_m: Option<f32>,
    parallel_follow: Option<bool>,
}

async fn post_mode(
    State(st): State<Arc<AppState>>,
    Json(body): Json<ModeBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let res = st
        .core
        .set_mission_mode_ex(
            body.mission_id,
            body.sub_mode,
            body.drive_mode,
            body.control_orientation,
            body.follow_distance_m,
            body.parallel_follow,
        )
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "data": res })))
}

#[derive(Deserialize)]
struct TrackingBody {
    selected_id: u8,
    start: bool,
    selected_pos_x: Option<f32>,
    selected_pos_y: Option<f32>,
    request_mode: Option<u8>,
}

async fn post_tracking(
    State(st): State<Arc<AppState>>,
    Json(body): Json<TrackingBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let res = st
        .core
        .set_tracking_ex(
            body.selected_id,
            body.start,
            body.selected_pos_x,
            body.selected_pos_y,
            body.request_mode,
        )
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "data": res })))
}

#[derive(Deserialize, Default)]
struct VisionTargetsQuery {
    ensure_preview: Option<bool>,
}

async fn get_vision_targets(
    State(st): State<Arc<AppState>>,
    Query(q): Query<VisionTargetsQuery>,
) -> Json<Value> {
    let data = st
        .core
        .vision_targets(q.ensure_preview.unwrap_or(true))
        .await;
    Json(json!({ "ok": true, "data": data }))
}

#[derive(Deserialize)]
struct CameraControlBody {
    action: String,
    zoom: Option<f32>,
}

async fn post_camera_control(
    State(st): State<Arc<AppState>>,
    Json(body): Json<CameraControlBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let res = st
        .core
        .camera_control(&body.action, body.zoom)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "data": res })))
}

#[derive(Deserialize)]
struct PreviewBody {
    version: Option<u8>,
    enabled: bool,
    stream_mask: Option<u8>,
}

async fn post_preview(
    State(st): State<Arc<AppState>>,
    Json(body): Json<PreviewBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let res = st
        .core
        .set_preview(
            body.version.unwrap_or(2),
            body.enabled,
            body.stream_mask.unwrap_or(1),
        )
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "data": res })))
}

#[derive(Deserialize)]
struct JoystickIntentBody {
    forward: f32,
    turn: f32,
    gimbal_yaw: f32,
    pitch: f32,
    #[serde(default)]
    jump: bool,
    #[serde(default)]
    boost: bool,
    #[serde(default)]
    height: Option<u8>,
}

async fn post_joystick_intent(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<JoystickIntentBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    st.core
        .set_manual_intent_fps(
            role,
            body.forward,
            body.turn,
            body.gimbal_yaw,
            body.pitch,
            body.jump,
            body.boost,
            body.height,
        )
        .await
        .map_err(|e| api_err(StatusCode::FORBIDDEN, e))?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct RawTopicBody {
    topic: String,
    data: Value,
    rpc: Option<bool>,
}

async fn post_topic_send(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<RawTopicBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    let res = st
        .core
        .send_raw_topic(role, &body.topic, body.data, body.rpc.unwrap_or(true))
        .await
        .map_err(|e| api_err(StatusCode::FORBIDDEN, e))?;
    Ok(Json(json!({ "ok": true, "data": res })))
}

async fn post_g7_calibrate(
    State(st): State<Arc<AppState>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let res = st
        .core
        .run_g7_calibration()
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "data": res })))
}

#[derive(Deserialize)]
struct G9Body {
    step_ms: Option<u64>,
}

async fn post_g9_led_walk(
    State(st): State<Arc<AppState>>,
    Json(body): Json<G9Body>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    st.core
        .run_g9_led_walk(body.step_ms.unwrap_or(250))
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct CaptureBody {
    enable: bool,
}

async fn post_capture_toggle(
    State(st): State<Arc<AppState>>,
    Json(body): Json<CaptureBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = st
        .core
        .toggle_capture(body.enable)
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true, "path": path })))
}

#[derive(Deserialize)]
struct SnapshotQuery {
    camera: Option<String>,
}

async fn get_video_snapshot(
    State(st): State<Arc<AppState>>,
    Query(q): Query<SnapshotQuery>,
) -> Json<Value> {
    let frame = st.core.look(q.camera.as_deref().unwrap_or("main")).await;
    Json(json!({ "ok": true, "data": frame }))
}

fn format_mjpeg_part(jpeg: &[u8]) -> Bytes {
    let header = format!(
        "--frame\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n",
        jpeg.len()
    );
    let mut out = Vec::with_capacity(header.len() + jpeg.len() + 2);
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(jpeg);
    out.extend_from_slice(b"\r\n");
    Bytes::from(out)
}

async fn get_video_stream(
    State(st): State<Arc<AppState>>,
    Query(q): Query<SnapshotQuery>,
) -> Response {
    let camera = q.camera.unwrap_or_else(|| "main".into());
    let (initial, rx) = st.core.subscribe_decoded_video(&camera).await;
    let stream = futures_util::stream::unfold(
        (initial, Some(rx)),
        |(mut initial, mut rx_opt)| async move {
            if let Some(frame) = initial.take() {
                return Some((Ok::<Bytes, std::io::Error>(format_mjpeg_part(&frame.bytes)), (None, rx_opt)));
            }
            let rx = rx_opt.as_mut()?;
            loop {
                match rx.recv().await {
                    Ok(frame) => {
                        return Some((
                            Ok::<Bytes, std::io::Error>(format_mjpeg_part(&frame.bytes)),
                            (None, rx_opt),
                        ));
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                }
            }
        },
    );

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "multipart/x-mixed-replace; boundary=frame")
        .header(header::CACHE_CONTROL, "no-store, no-cache, must-revalidate")
        .header(header::PRAGMA, "no-cache")
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn get_odom(State(st): State<Arc<AppState>>) -> Json<Value> {
    let odom = st.core.odometry_estimate().await;
    Json(json!({ "ok": true, "data": odom }))
}

async fn post_odom_reset(State(st): State<Arc<AppState>>) -> Json<Value> {
    let odom = st.core.reset_odometry().await;
    Json(json!({ "ok": true, "data": odom }))
}

async fn post_odom_config(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(cfg): Json<OdomConfig>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role != ClientRole::Debug {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "Only `debug` role may modify odometry calibration parameters",
        ));
    }
    let updated = st.core.update_odom_config(cfg).await;
    Ok(Json(json!({ "ok": true, "data": updated })))
}

async fn get_odom_modules(State(st): State<Arc<AppState>>) -> Json<Value> {
    let (active, available) = st.core.odom_modules().await;
    Json(json!({ "ok": true, "data": { "active": active, "available": available } }))
}

#[derive(Deserialize)]
struct LoadOdomModuleBody {
    module: String,
}

async fn post_odom_module(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<LoadOdomModuleBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role != ClientRole::Debug {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "Only `debug` role may load, switch, or unload localization modules",
        ));
    }
    let info = st
        .core
        .load_odom_module(&body.module)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "data": info })))
}

async fn post_odom_external(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(pose): Json<ExternalPoseInput>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role != ClientRole::Debug {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "Only `debug` role may inject external localization poses",
        ));
    }
    let est = st
        .core
        .inject_external_pose(pose)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "data": est })))
}

async fn get_dsh_status(State(st): State<Arc<AppState>>) -> Json<Value> {
    let clients = st.core.list_uds_clients().await;
    let status = st.dsh.status(clients).await;
    Json(json!({ "ok": true, "data": status }))
}

async fn post_dsh_start(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Option<Json<StartDshRequest>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role != ClientRole::Debug {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "仅 debug 角色可启动或重启 DeepSeek Harness",
        ));
    }
    let clients = st.core.list_uds_clients().await;
    let status = st
        .dsh
        .start(body.map(|b| b.0), clients)
        .await
        .map_err(|e| api_err(StatusCode::BAD_GATEWAY, format!("{e:#}")))?;
    Ok(Json(json!({ "ok": true, "data": status })))
}

async fn post_dsh_stop(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role != ClientRole::Debug {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "仅 debug 角色可停止托管的 DeepSeek Harness",
        ));
    }
    let clients = st.core.list_uds_clients().await;
    let status = st.dsh.stop(clients).await;
    Ok(Json(json!({ "ok": true, "data": status })))
}

async fn post_dsh_config(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(patch): Json<DshConfigPatch>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role != ClientRole::Debug {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "仅 debug 角色可修改 DeepSeek Harness 配置",
        ));
    }
    let clients = st.core.list_uds_clients().await;
    let status = st
        .dsh
        .set_config(patch, clients)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    Ok(Json(json!({ "ok": true, "data": status })))
}

async fn proxy_dsh_console(
    State(st): State<Arc<AppState>>,
    method: Method,
    AxumPath(subpath): AxumPath<String>,
    OriginalUri(uri): OriginalUri,
    body: Bytes,
) -> impl IntoResponse {
    match st
        .dsh
        .proxy_console(method, &subpath, uri.query(), body.to_vec())
        .await
    {
        Ok((status, content_type, bytes)) => (
            status,
            [(header::CONTENT_TYPE, content_type)],
            bytes,
        )
            .into_response(),
        Err((status, msg)) => (
            status,
            Json(json!({ "ok": false, "error": msg })),
        )
            .into_response(),
    }
}

async fn get_omni_config(State(st): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({ "ok": true, "data": st.omni.public_status().await }))
}

async fn sync_dsh_model_for_cfg(dsh: &Arc<DshManager>, cfg: &crate::omni_realtime::OmniConfig) {
    if !dsh.status(vec![]).await.console_ready {
        return;
    }
    let body = if cfg.voice_architecture == "layered" || cfg.voice_architecture == "asr_worker_tts" {
        json!({
            "provider": cfg.worker_provider,
            "model": cfg.worker_model,
            "reasoningEffort": cfg.worker_reasoning_effort
        })
    } else {
        json!({
            "provider": "ohmybeni-omni",
            "model": cfg.model
        })
    };
    let bytes = serde_json::to_vec(&body).unwrap_or_default();
    let _ = dsh.proxy_console(Method::POST, "model", None, bytes).await;
}

async fn post_omni_config(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(patch): Json<OmniConfigPatch>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role != ClientRole::Debug {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "仅 debug 角色可修改百炼 Realtime 语音配置",
        ));
    }
    let arch_or_model_changed = patch.voice_architecture.is_some()
        || patch.model.is_some()
        || patch.worker_provider.is_some()
        || patch.worker_model.is_some()
        || patch.worker_reasoning_effort.is_some();
    let needs_prewarm = patch.voice_architecture.is_some()
        || patch.model.is_some()
        || patch.api_key.is_some()
        || patch.ws_base_url.is_some()
        || patch.voice.is_some()
        || patch.tts_voice.is_some();
    let updated = st
        .omni
        .update_config(patch)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    st.core.audio.set_volume_pct(updated.speaker_volume);
    if needs_prewarm {
        st.omni.spawn_prewarm();
    }
    if arch_or_model_changed {
        let cfg = st.omni.snapshot_config().await;
        sync_dsh_model_for_cfg(&st.dsh, &cfg).await;
    }
    Ok(Json(json!({ "ok": true, "data": updated })))
}

#[derive(Deserialize, Default)]
struct AuditionBody {
    voice: Option<String>,
    text: Option<String>,
}

async fn post_omni_audition(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Option<Json<AuditionBody>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _role = resolve_role(&headers, &st.core).await?;
    let req = body.map(|b| b.0).unwrap_or_default();
    let sample_text = req
        .text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("你好，我是班尼，以后就用这个声音跟你对话。");

    if let Some(voice) = req.voice.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let (pcm24, label) = st
            .omni
            .synthesize_best_pcm24k(sample_text, Some(voice))
            .await
            .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
        if let Some(sess) = st.core.current_session().await {
            let ok = st
                .core
                .audio
                .play_pcm24k_bytes(&sess, &pcm24, sample_text, &label)
                .await
                .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
            return Ok(Json(json!({ "ok": true, "data": { "completed": ok, "voice": voice, "provider": label } })));
        }
        return Ok(Json(json!({ "ok": true, "data": { "completed": true, "voice": voice, "provider": label, "offline": true } })));
    }

    let res = st
        .core
        .speak_now(sample_text, Some("auto"))
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    Ok(Json(json!({ "ok": true, "data": res })))
}

async fn post_omni_chat_completions(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    st.omni
        .clone()
        .handle_chat_completions(st.core.clone(), headers, body)
        .await
}

async fn get_ros2_status(State(st): State<Arc<AppState>>) -> Json<Value> {
    let status = st.ros2.status().await;
    Json(json!({ "ok": true, "data": status }))
}

async fn post_ros2_config(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(patch): Json<Ros2ConfigPatch>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role != ClientRole::Debug {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "仅 debug 角色可修改 ROS 2 桥接配置",
        ));
    }
    let status = st
        .ros2
        .update_config(patch)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    Ok(Json(json!({ "ok": true, "data": status })))
}

async fn post_ros2_start(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Option<Json<Ros2ConfigPatch>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role != ClientRole::Debug {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "仅 debug 角色可启动或重启 ROS 2 桥接",
        ));
    }
    let status = st
        .ros2
        .start(body.map(|b| b.0))
        .await
        .map_err(|e| api_err(StatusCode::BAD_GATEWAY, format!("{e:#}")))?;
    Ok(Json(json!({ "ok": true, "data": status })))
}

async fn post_ros2_stop(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role != ClientRole::Debug {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "仅 debug 角色可停止 ROS 2 桥接",
        ));
    }
    let status = st.ros2.stop().await;
    Ok(Json(json!({ "ok": true, "data": status })))
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    State(st): State<Arc<AppState>>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_ws(socket, st))
}

async fn handle_ws(mut socket: WebSocket, st: Arc<AppState>) {
    // Immediately send initial snapshot on connect
    let snap = st.core.dashboard_snapshot().await;
    let init = json!({ "type": "snapshot", "data": snap }).to_string();
    if socket.send(Message::Text(init.into())).await.is_err() {
        return;
    }

    let mut rx = st.core.subscribe_ws();
    loop {
        tokio::select! {
            msg = rx.recv() => {
                match msg {
                    Ok(v) => {
                        if socket.send(Message::Text(v.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(Message::Ping(p))) => {
                        let _ = socket.send(Message::Pong(p)).await;
                    }
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod aec_transcript_tests {
    use super::echoes;
    #[test]
    fn normalized_span_similarity() {
        assert!(echoes("Beni，灯打开了！", "刚刚 BENI 灯打开了。"));
        assert!(echoes("故事里的小兔子", "今天的故事里有小兔子和大黄狗"));
        assert!(!echoes("请等一下", "接下来我给你讲个故事"));
        assert!(!echoes("", "hello"));
    }
}
