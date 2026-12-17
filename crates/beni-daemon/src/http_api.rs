//! Axum HTTP + WebSocket API for the Voice-First Companion & SDK Debug Dashboard.
//!
//! Enforces principal separation:
//! - `debug` role: full access including raw `/api/topic/send` (still T2/T3 gated) & joystick.
//! - `guardian` role: voice, E-Stop, resume, LEDs, gestures, telemetry — CANNOT call raw `/api/topic/send`.

use crate::audio::{
    encode_pcm16_wav, encode_pcm24k_le_wav, transcode_bytes_to_pcm16k, SystemTtsVoiceInfo,
};
use crate::core::BeniCore;
use crate::dsh::{DshConfigPatch, DshManager, StartDshRequest};
use crate::gatekeeper::{
    is_robot_directed, voice_reply_language, GatekeeperAction, GatekeeperDecision, GatekeeperDecisionRecord,
    GatekeeperEvalInput, GatekeeperMainTurn,
};
use crate::mock_robot::RunningMockRobot;
use crate::omni_realtime::{
    match_wake_word, OmniConfigPatch, OmniRealtimeManager, SynthesizedTts, WakeMatch,
};
use crate::ros2::{Ros2ConfigPatch, Ros2Manager};
use crate::streaming::{StreamingConfigPatch, StreamingManager, StreamingMode};
use crate::voiceprint::{
    SpeakerMatchInfo, VoiceprintConfigPatch, VoiceprintManager,
};
use base64::Engine as _;
use axum::{
    body::{Body, Bytes},
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        ConnectInfo, DefaultBodyLimit, OriginalUri, Path as AxumPath, Query, State,
    },
    http::{header, HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Extension, Json, Router,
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
    pub voiceprint: Arc<VoiceprintManager>,
    pub streaming: Arc<StreamingManager>,
}

/// Loopback LLM proxy routes carry multimodal chat histories (inline base64 `beni_look` JPEGs),
/// which quickly exceed Axum's default 2 MiB `DefaultBodyLimit`.
const BRAIN_PROXY_MAX_BODY_BYTES: usize = 64 * 1024 * 1024;
const CONSOLE_PROXY_MAX_BODY_BYTES: usize = 32 * 1024 * 1024;
const VOICE_UPLOAD_MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

pub fn build_router(state: Arc<AppState>, static_dir: Option<PathBuf>) -> Router {
    let api = Router::new()
        .route("/api/health", get(health))
        .route("/api/settings/language", get(get_language).post(set_language))
        .route("/api/server/network", get(get_server_network))
        .route("/api/state", get(get_state))
        .route("/api/manifest", get(get_manifest))
        .route("/api/registry", get(get_registry))
        .route("/api/timeline", get(get_timeline))
        .route(
            "/api/settings/credentials",
            get(get_settings_credentials).post(post_settings_credentials),
        )
        .route(
            "/api/settings/soul",
            get(get_settings_soul).post(post_settings_soul),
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
        .route(
            "/api/voice/audio",
            post(post_voice_audio).layer(DefaultBodyLimit::max(VOICE_UPLOAD_MAX_BODY_BYTES)),
        )
        .route("/api/voice/system", get(get_voice_system).post(post_voice_system))
        .route("/api/voice/wake", post(post_voice_wake))
        .route(
            "/api/voice/enroll",
            post(post_voice_enroll).layer(DefaultBodyLimit::max(VOICE_UPLOAD_MAX_BODY_BYTES)),
        )
        .route("/api/voice/speakers", get(get_voice_speakers))
        .route("/api/voice/speakers/config", post(post_voice_speakers_config))
        .route(
            "/api/voice/speakers/enroll",
            post(post_voice_speakers_enroll)
                .layer(DefaultBodyLimit::max(VOICE_UPLOAD_MAX_BODY_BYTES)),
        )
        .route(
            "/api/voice/speakers/verify",
            post(post_voice_speakers_verify)
                .layer(DefaultBodyLimit::max(VOICE_UPLOAD_MAX_BODY_BYTES)),
        )
        .route(
            "/api/voice/speakers/{id}",
            post(post_voice_speaker_update).delete(delete_voice_speaker),
        )
        .route("/api/voice/gatekeeper", get(get_voice_gatekeeper))
        .route(
            "/api/voice/gatekeeper/config",
            post(post_voice_gatekeeper_config),
        )
        .route(
            "/api/voice/gatekeeper/clear",
            post(post_voice_gatekeeper_clear),
        )
        .route("/api/voice/mailbox", get(get_voice_mailbox))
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
        .route("/api/imu/diagnostics", get(get_imu_diagnostics))
        .route("/api/imu/diagnostics/reset", post(post_imu_diagnostics_reset))
        .route("/api/video/snapshot", get(get_video_snapshot))
        .route("/api/video/stream", get(get_video_stream))
        .route("/api/video/keyframe", post(post_video_keyframe))
        .route("/api/video/settings", get(get_video_settings).post(post_video_settings))
        .route("/api/dsh/status", get(get_dsh_status))
        .route("/api/dsh/start", post(post_dsh_start))
        .route("/api/dsh/stop", post(post_dsh_stop))
        .route("/api/dsh/config", post(post_dsh_config))
        .route("/api/dsh/embedded/register", post(post_dsh_embedded_register))
        .route(
            "/api/dsh/console/{*subpath}",
            get(proxy_dsh_console)
                .post(proxy_dsh_console)
                .layer(DefaultBodyLimit::max(CONSOLE_PROXY_MAX_BODY_BYTES)),
        )
        .route("/api/omni/config", get(get_omni_config).post(post_omni_config))
        .route("/api/omni/audition", post(post_omni_audition))
        .route(
            "/api/omni/v1/chat/completions",
            post(post_omni_chat_completions)
                .layer(DefaultBodyLimit::max(BRAIN_PROXY_MAX_BODY_BYTES)),
        )
        .route(
            "/api/brain/{route}/v1/chat/completions",
            post(post_brain_chat_completions)
                .layer(DefaultBodyLimit::max(BRAIN_PROXY_MAX_BODY_BYTES)),
        )
        .route("/api/ros2/status", get(get_ros2_status))
        .route("/api/ros2/config", post(post_ros2_config))
        .route("/api/ros2/start", post(post_ros2_start))
        .route("/api/ros2/stop", post(post_ros2_stop))
        .route("/api/streaming/status", get(get_streaming_status))
        .route(
            "/api/streaming/config",
            get(get_streaming_config).post(post_streaming_config),
        )
        .route("/api/streaming/models", get(get_streaming_models))
        .route("/api/streaming/start", post(post_streaming_start))
        .route("/api/streaming/tell", post(post_streaming_tell))
        .route("/api/streaming/stop", post(post_streaming_stop))
        .route("/api/streaming/resume", post(post_streaming_resume))
        .route("/api/streaming/clear", post(post_streaming_clear))
        .route("/api/streaming/chat", post(post_streaming_chat))
        .route("/api/streaming/context", get(get_streaming_context))
        .route("/api/streaming/frame/{id}", get(get_streaming_frame))
        .route(
            "/api/streaming/mock-frame",
            post(post_streaming_mock_frame).layer(DefaultBodyLimit::max(VOICE_UPLOAD_MAX_BODY_BYTES)),
        )
        .route("/ws", get(ws_handler))
        .with_state(state);

    let router = if let Some(dir) = static_dir.filter(|d| d.exists()) {
        api.fallback_service(static_site_router(dir))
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

/// HTML shell (`/`, `index.html`, SPA fallback): never stored, so a rebuilt dashboard is picked up
/// on the very next load instead of being served from a heuristically cached copy.
const CACHE_CONTROL_HTML: &str = "no-store, no-cache, must-revalidate";
/// Content-hashed Vite bundles under `/assets/`: the file name changes whenever the content does.
const CACHE_CONTROL_HASHED_ASSET: &str = "public, max-age=31536000, immutable";
/// Other un-hashed static files (icons, models, fonts): cacheable, but revalidated on every use.
const CACHE_CONTROL_REVALIDATE: &str = "no-cache";

/// Dashboard static files + SPA fallback with explicit caching rules.
///
/// Without an explicit `Cache-Control`, browsers and `WKWebView` apply heuristic freshness to
/// `index.html` and keep serving the previous build (old JS/CSS bundle names) after an app upgrade.
fn static_site_router(dir: PathBuf) -> Router {
    let index = dir.join("index.html");
    Router::new()
        .fallback_service(ServeDir::new(dir).fallback(ServeFile::new(index)))
        .layer(axum::middleware::from_fn(static_cache_headers))
}

async fn static_cache_headers(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let path = req.uri().path().to_owned();
    let mut res = next.run(req).await;
    let content_type = res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    if let Some(value) = static_cache_control(&path, res.status(), content_type.as_deref()) {
        res.headers_mut()
            .insert(header::CACHE_CONTROL, axum::http::HeaderValue::from_static(value));
    }
    res
}

/// Pick the `Cache-Control` value for one static response (`None` leaves errors untouched).
fn static_cache_control(path: &str, status: StatusCode, content_type: Option<&str>) -> Option<&'static str> {
    if !(status.is_success() || status == StatusCode::NOT_MODIFIED) {
        return None;
    }
    // A `304` carries no `Content-Type`, so fall back to the request path: `/`, `*.html`, and
    // extension-less SPA routes all resolve to the HTML shell.
    let last_segment = path.rsplit('/').next().unwrap_or("");
    let is_html = match content_type {
        Some(ct) => ct.trim_start().to_ascii_lowercase().starts_with("text/html"),
        None => last_segment.is_empty() || last_segment.ends_with(".html") || !last_segment.contains('.'),
    };
    if is_html {
        // Also covers a stale `/assets/<old-hash>.js` request answered by the SPA fallback.
        Some(CACHE_CONTROL_HTML)
    } else if path.starts_with("/assets/") {
        Some(CACHE_CONTROL_HASHED_ASSET)
    } else {
        Some(CACHE_CONTROL_REVALIDATE)
    }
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
        "system_tts_available": st.core.audio.has_system_tts().await,
        "system_asr_available": st.core.audio.has_system_asr().await,
        "use_system_tts": st.core.audio.use_system_tts(),
        "use_system_asr": st.core.audio.use_system_asr(),
    }))
}

async fn get_server_network(State(st): State<Arc<AppState>>) -> Json<Value> {
    let (bind_host, bind_port) = {
        let cfg = st.core.config.read().await;
        (cfg.bind_host.clone(), cfg.bind_port)
    };
    let info = crate::network::build_server_network_info(&bind_host, bind_port);
    Json(json!({ "ok": true, "data": info }))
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
            "stereo_on_demand": cfg.stereo_on_demand,
            "video_bitrate_kbps": cfg.video_bitrate_kbps,
            "video_jpeg_quality": cfg.video_jpeg_quality,
            "video_target_fps": cfg.video_target_fps,
            "zigzag_robot_status": cfg.zigzag_robot_status,
            "suppress_onboard_ego": cfg.suppress_onboard_ego,
            "speech_body_sway": cfg.speech_body_sway,
            "silent_action_loop": cfg.silent_action_loop,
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
            "stereo_on_demand": cfg.stereo_on_demand,
            "video_bitrate_kbps": cfg.video_bitrate_kbps,
            "video_jpeg_quality": cfg.video_jpeg_quality,
            "video_target_fps": cfg.video_target_fps,
            "zigzag_robot_status": cfg.zigzag_robot_status,
            "suppress_onboard_ego": cfg.suppress_onboard_ego,
            "speech_body_sway": cfg.speech_body_sway,
            "silent_action_loop": cfg.silent_action_loop,
        }),
    }
}

async fn get_settings_credentials(State(st): State<Arc<AppState>>) -> Json<Value> {
    let data = build_sanitized_credentials_view(&st).await;
    Json(json!({ "ok": true, "data": data }))
}

async fn get_language(State(st): State<Arc<AppState>>) -> Json<Value> {
    let language = st.omni.conversation_language().await;
    Json(json!({ "ok": true, "data": { "language": language } }))
}

async fn set_language(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(setting): Json<crate::omni_realtime::LanguageSetting>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    resolve_role(&headers, &st.core).await?;
    st.omni.set_conversation_language(setting.language).await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    st.core.audio.warm_receipts(setting.language);
    Ok(Json(json!({ "ok": true, "data": setting })))
}

async fn get_settings_soul(State(st): State<Arc<AppState>>) -> Json<Value> {
    let data = st.core.read_soul_settings().await;
    Json(json!({ "ok": true, "data": data }))
}

#[derive(Deserialize)]
struct SaveSoulBody {
    content: Option<String>,
    silent_action_loop: Option<bool>,
    robot_name: Option<String>,
    reset_default: Option<bool>,
}

async fn post_settings_soul(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<SaveSoulBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role != ClientRole::Debug {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "仅 debug 角色可修改人设 SOUL.md 与称呼配置",
        ));
    }
    let data = st
        .core
        .save_soul_settings(
            body.content,
            body.silent_action_loop,
            body.robot_name,
            body.reset_default.unwrap_or(false),
        )
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    st.omni.set_robot_name(&data.robot_name).await;
    Ok(Json(json!({ "ok": true, "data": data })))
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
    speech_body_sway: Option<bool>,
    silent_action_loop: Option<bool>,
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
        if let Some(zz) = body.zigzag_robot_status {
            cfg.zigzag_robot_status = zz;
        }
    }

    if let Some(stereo) = body.enable_stereo {
        st.core.set_enable_stereo(stereo).await;
    }
    if let Some(sup) = body.suppress_onboard_ego {
        st.core.set_suppress_onboard_ego(sup).await;
    }
    if let Some(sway) = body.speech_body_sway {
        st.core.set_speech_body_sway(sway).await;
    }
    if let Some(silent) = body.silent_action_loop {
        st.core.set_silent_action_loop(silent).await;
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
    speech_body_sway: Option<bool>,
    silent_action_loop: Option<bool>,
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
    if let Some(sway) = body.speech_body_sway {
        st.core.set_speech_body_sway(sway).await;
    }
    if let Some(silent) = body.silent_action_loop {
        st.core.set_silent_action_loop(silent).await;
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
    #[serde(default)]
    from_microphone: bool,
    speaker: Option<String>,
    role: Option<String>,
    tz: Option<String>,
}

async fn post_voice_utterance(
    State(st): State<Arc<AppState>>,
    Json(body): Json<UtteranceBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    // The debug drawer also has a push-to-talk Web Speech input. Only typed
    // commands should take the direct text path, bypassing microphone guards.
    if body.from_microphone {
        let result = process_voice_transcript(
            &st,
            body.text,
            None,
            TranscriptOptions {
                query: VoiceAudioQuery {
                    dispatch: Some("dsh".into()),
                    mode: Some("manual".into()),
                    tz: body.tz,
                    ..Default::default()
                },
                local_wake: false,
                stop_only: false,
                via_aec: false,
                overlapped_reply: false,
                spoken: None,
                bytes: 0,
                speaker: None,
            },
        ).await?;
        return Ok(Json(json!({ "ok": true, "data": result.0 })));
    }
    let role = match body.role.as_deref().unwrap_or("child-surface") {
        "guardian" => ClientRole::Guardian,
        "debug" => ClientRole::Debug,
        _ => ClientRole::ChildSurface,
    };
    let speaker = body.speaker.as_deref().unwrap_or("child");
    if st.streaming.is_enabled().await
        && !crate::core::BeniCore::is_real_fast_stop_utterance(&body.text)
    {
        st.streaming.cancel_speech();
        let _ = st.core.audio.cancel(None).await;
        let snap = st
            .streaming
            .handle_user_message(body.text.clone(), Some(speaker.to_string()), "voice", false)
            .await
            .map_err(|e| api_err(StatusCode::CONFLICT, e))?;
        return Ok(Json(json!({
            "ok": true,
            "data": {
                "action": "stream_direct",
                "transcript": body.text,
                "dsh_dispatched": false,
                "streaming": snap,
            }
        })));
    }
    let use_dsh_console = st.dsh.status(vec![]).await.console_ready;
    let omni_cfg = st.omni.snapshot_config().await;

    // When managed DSH console is ready, route directly to the single active DSH session
    // instead of broadcasting a UDS wake event across cached background sessions.
    let mut res = st
        .core
        .handle_voice_utterance_ex(&body.text, speaker, role, !use_dsh_console && !uses_chatgpt_worker(&omni_cfg))
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;

    if (use_dsh_console || uses_chatgpt_worker(&omni_cfg))
        && res.get("action").and_then(Value::as_str) != Some("fast_stop")
    {
        let clean_text = body.text.trim().to_string();
        let tz_opt = body.tz.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);

        if omni_cfg.voice_architecture == "layered" && st.omni.is_configured().await {
            let dsh_bg = st.dsh.clone();
            let cfg_bg = omni_cfg.clone();
            let tz_bg = tz_opt.clone();
            match st
                .omni
                .run_layered_front_turn(st.core.clone(), &clean_text, None, None, move |worker_task| {
                    tokio::spawn(async move {
                        if sync_dsh_model_for_cfg(&dsh_bg, &cfg_bg).await.is_err() {
                            return;
                        }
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

        sync_dsh_model_for_cfg(&st.dsh, &omni_cfg).await?;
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
        } else if uses_chatgpt_worker(&omni_cfg) {
            return Err(api_err(StatusCode::SERVICE_UNAVAILABLE, "ChatGPT session unavailable."));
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
    let was_speaking = st.core.audio.is_speaking();
    let spoken = st.core.audio.cancel(None).await;
    if was_speaking || !spoken.trim().is_empty() {
        st.core.trigger_led_cue(crate::core::LedCueKind::BargeIn).await;
    }
    st.core.set_led_auto_preset("idle_breath").await;
    Json(json!({ "ok": true, "spokenText": spoken }))
}

#[derive(Deserialize, Default)]
pub(crate) struct VoiceAudioQuery {
    pub dispatch: Option<String>,
    pub mode: Option<String>,
    pub awake: Option<bool>,
    #[serde(default)]
    pub overlapped_reply: bool,
    pub tz: Option<String>,
}

pub(crate) async fn transcribe_pcm16k_routed(st: &AppState, pcm16k: &[u8]) -> anyhow::Result<String> {
    let cfg = st.omni.snapshot_config().await;
    let has_sys_asr = st.core.audio.has_system_asr().await;
    let want_system = cfg.asr_provider == "system" || st.core.audio.use_system_asr();

    if want_system {
        if has_sys_asr {
            return st.core.audio.transcribe_system_asr(pcm16k).await;
        }
        if st.omni.has_cloud_asr_configured().await {
            return st.omni.transcribe_pcm16k(pcm16k).await;
        }
        anyhow::bail!("当前未检测到本机系统离线语音识别引擎（需在 macOS/iOS 原生 App 中运行），请切换到 DeepSeek 或其他云端 ASR");
    }

    // Honor explicit BENI_ASR_URL override when user has not explicitly picked an ASR provider.
    if !cfg.asr_provider_explicit && st.core.config.read().await.asr_url.is_some() {
        return st
            .core
            .transcribe_audio(pcm16k_wav_bytes(pcm16k), "audio/wav")
            .await;
    }

    if st.omni.has_cloud_asr_configured().await {
        return st.omni.transcribe_pcm16k(pcm16k).await;
    }
    if has_sys_asr {
        return st.core.audio.transcribe_system_asr(pcm16k).await;
    }
    // Fall back to legacy BENI_ASR_URL if configured; otherwise return provider-specific error.
    let wav = pcm16k_wav_bytes(pcm16k);
    match st.core.transcribe_audio(wav, "audio/wav").await {
        Ok(t) => Ok(t),
        Err(_) => st.omni.transcribe_pcm16k(pcm16k).await,
    }
}

fn pcm16k_wav_bytes(pcm16k: &[u8]) -> Vec<u8> {
    let len = pcm16k.len() as u32;
    let mut w = Vec::with_capacity(44 + pcm16k.len());
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&36u32.saturating_add(len).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&16_000u32.to_le_bytes());
    w.extend_from_slice(&32_000u32.to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&len.to_le_bytes());
    w.extend_from_slice(pcm16k);
    w
}

pub(crate) fn attach_speaker_meta(val: &mut Value, speaker: Option<&SpeakerMatchInfo>) {
    let Some(sp) = speaker else {
        return;
    };
    let Some(obj) = val.as_object_mut() else {
        return;
    };
    obj.insert("voiceprint_mode".into(), json!(sp.mode.as_str()));
    obj.insert("speaker_matched".into(), json!(sp.matched));
    obj.insert("speaker_id".into(), json!(sp.speaker_id));
    obj.insert("speaker_name".into(), json!(sp.speaker_name));
    obj.insert("speaker_role".into(), json!(sp.speaker_role));
    obj.insert("speaker_score".into(), json!(sp.score));
    obj.insert("voiceprint_threshold".into(), json!(sp.threshold));
    if sp.empty_whitelist_bypass {
        obj.insert("empty_whitelist_bypass".into(), json!(true));
    }
}

pub(crate) fn speaker_blocked_response(transcript: &str, vp: &SpeakerMatchInfo) -> Value {
    let mut v = json!({
        "ok": true,
        "action": "ignored_non_whitelist",
        "transcript": transcript,
        "dsh_dispatched": false,
    });
    attach_speaker_meta(&mut v, Some(vp));
    v
}

async fn decode_request_pcm16k(mime: &str, body: &[u8]) -> Result<Vec<u8>, (StatusCode, Json<Value>)> {
    if mime.contains("audio/pcm") || mime.contains("audio/l16") {
        Ok(body.to_vec())
    } else {
        transcode_bytes_to_pcm16k(body)
            .await
            .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("音频转码 16kHz PCM 失败: {e:#}")))
    }
}

/// Only send a locally verified command to a second speech recognizer. All
/// other cases (including stops) can be resolved from the local transcript.
pub(crate) fn locally_directed_wake(cfg: &crate::omni_realtime::OmniConfig, text: &str) -> bool {
    let wakes = cfg.effective_wake_words();
    let WakeMatch::WakeWithCommand(command) = match_wake_word(text, &wakes) else {
        return false;
    };
    motion_stop_command(text, &wakes).is_none()
        && parse_speech_stop_utterance(text, &wakes, true) == SpeechStopMatch::None
        && is_robot_directed(text, &command, &cfg.robot_name, &wakes, true)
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

    let overlapped_reply = q.overlapped_reply || st.core.audio.reply_in_progress();
    let mut pcm16k_opt: Option<Vec<u8>> = None;
    let omni_cfg = st.omni.snapshot_config().await;
    let force_legacy_asr_url = !omni_cfg.asr_provider_explicit
        && omni_cfg.asr_provider != "system"
        && !st.core.audio.use_system_asr()
        && st.core.config.read().await.asr_url.is_some();
    let has_local_asr = st.core.audio.has_system_asr().await;
    let can_route_pcm = !force_legacy_asr_url
        && (has_local_asr || st.omni.has_cloud_asr_configured().await);
    let verify_locally = omni_cfg.single_command_wake()
        && q.mode.as_deref() != Some("manual") && has_local_asr;

    let vp_active = st.voiceprint.is_active();
    if can_route_pcm || vp_active || verify_locally {
        let pcm16k = decode_request_pcm16k(mime, &body).await?;
        pcm16k_opt = Some(pcm16k);
    }

    let speaker = if vp_active {
        if let Some(ref pcm16k) = pcm16k_opt {
            let vp = st.voiceprint.verify_pcm16k(pcm16k, true, "live");
            if !vp.allowed && !vp.fast_stop_exempt {
                tracing::info!(
                    bytes = body.len(),
                    score = vp.score,
                    threshold = vp.threshold,
                    latency_ms = vp.latency_ms,
                    action = "ignored_non_whitelist",
                    "Blocked non-whitelisted voice before ASR"
                );
                return Ok(Json(speaker_blocked_response("", &vp)));
            }
            Some(vp)
        } else {
            None
        }
    } else {
        None
    };

    let mut local_wake = false;
    let text_res = if verify_locally {
        // A browser without a WebSocket uploads the complete capture. Do the
        // same standby check locally before opening any cloud transcription.
        let pcm = pcm16k_opt.as_deref().unwrap_or_default();
        let samples: Vec<_> = pcm.chunks_exact(2)
            .map(|p| i16::from_le_bytes([p[0], p[1]]) as f32 / 32768.0)
            .collect();
        let raw = match st.core.audio.transcribe_system_asr(pcm).await {
            Ok(raw) => raw,
            Err(_) if omni_cfg.asr_provider == "deepseek" => String::new(),
            Err(e) => return Err(api_err(StatusCode::BAD_REQUEST, e)),
        };
        let (local, verified_name) = crate::voice_ws::correct_local_wake(&st, &omni_cfg, raw, &samples);
        let directed = locally_directed_wake(&omni_cfg, &local);
        let bilingual_retry = !directed && !overlapped_reply
            && crate::voice_ws::deepseek_wake_command(&st, &omni_cfg, &local, &samples).await;
        local_wake = verified_name || directed || bilingual_retry;
        if bilingual_retry || (directed && !overlapped_reply
            && omni_cfg.asr_provider == "deepseek" && omni_cfg.asr_provider_explicit
            && !st.core.audio.use_system_asr())
        {
            // The local recognizer may know only the wake word's language.
            // Never dispatch its guess when the selected transcription fails.
            st.omni.transcribe_pcm16k(pcm).await
        } else if directed && !overlapped_reply && omni_cfg.asr_provider != "system"
            && !st.core.audio.use_system_asr()
            && (force_legacy_asr_url || st.omni.has_cloud_asr_configured().await)
        {
            Ok(transcribe_pcm16k_routed(&st, pcm).await.ok()
                .filter(|s| !s.trim().is_empty()).unwrap_or(local))
        } else {
            Ok(local)
        }
    } else if can_route_pcm {
        let pcm16k = pcm16k_opt.as_deref().unwrap_or(&[]);
        transcribe_pcm16k_routed(&st, pcm16k).await
    } else {
        st.core.transcribe_audio(body.to_vec(), mime).await
    };
    let text = match text_res {
        Ok(t) => t,
        Err(e) => {
            let err_s = format!("{e:#}");
            let req_mode = q.mode.as_deref().unwrap_or(&omni_cfg.wake_mode);
            if req_mode != "manual"
                && (err_s.contains("未识别到有效语音内容") || err_s.contains("录音太短"))
            {
                return Ok(Json(json!({
                    "ok": true,
                    "action": "ignored_noise",
                    "transcript": "",
                    "dsh_dispatched": false
                })));
            }
            return Err(api_err(StatusCode::BAD_REQUEST, format!("语音识别失败: {err_s}")));
        }
    };

    process_voice_transcript(
        &st,
        text,
        pcm16k_opt,
        TranscriptOptions {
            query: q,
            local_wake,
            stop_only: false,
            via_aec: false,
            overlapped_reply,
            spoken: None,
            bytes: body.len(),
            speaker,
        },
    )
    .await
}

pub(crate) fn echoes(text: &str, spoken: &str) -> bool {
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
    let a: Vec<_> = a.chars().collect();
    let b: Vec<_> = b.chars().collect();
    // For very short utterances (<=3 chars like "停下", "等一下", "不是", "为什么"), only treat as
    // echo if it matches the entire spoken sentence — never drop a short barge-in command simply
    // because those 2–3 characters happen to appear somewhere inside a long Beni paragraph!
    if a.len() <= 3 {
        return a == b;
    }
    let a_str: String = a.iter().collect();
    let b_str: String = b.iter().collect();
    if b_str.contains(&a_str) {
        return true;
    }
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
    /// Verified by the daemon for this capture. Never populated from a client awake flag.
    pub local_wake: bool,
    /// A server-initiated stop check may never grant a wake or dispatch a command.
    pub stop_only: bool,
    pub via_aec: bool,
    pub overlapped_reply: bool,
    pub spoken: Option<&'a [String; 2]>,
    pub bytes: usize,
    pub speaker: Option<SpeakerMatchInfo>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SpeechStopMatch {
    None,
    StopOnly,
    StopAndCommand(String),
}

/// A stop may be addressed by name, but a reference to Beni in the middle of a
/// sentence ("why did Beni stop?") does not turn the sentence into an imperative.
fn stop_command_after_wake<'a>(text: &'a str, wake_words: &[String]) -> &'a str {
    let delimiter = |c: char| c.is_whitespace() || "，,。.!！?？、；;".contains(c);
    let text = text.trim_matches(delimiter);
    let mut addressed = text;
    for greeting in ["hello ", "hey ", "hi ", "你好", "嘿", "嗨"] {
        if addressed.get(..greeting.len()).is_some_and(|head| head.eq_ignore_ascii_case(greeting)) {
            addressed = addressed[greeting.len()..].trim_start_matches(delimiter);
            break;
        }
    }
    let names = wake_words.iter().map(String::as_str);
    let default_aliases = ["Beni", "Benny", "Bennie", "班尼", "本尼", "贝尼", "班妮", "奔尼"];
    let tail = names.chain(default_aliases).filter_map(|name| {
        let name = name.trim();
        if name.is_empty() || !addressed.get(..name.len())?.eq_ignore_ascii_case(name) {
            return None;
        }
        let rest = &addressed[name.len()..];
        if name.is_ascii() && rest.starts_with(|c: char| c.is_ascii_alphanumeric()) {
            return None;
        }
        Some(rest.trim_start_matches(delimiter))
    }).min_by_key(|rest| rest.len());
    tail.unwrap_or(text)
}

pub(crate) fn parse_speech_stop_utterance(
    text: &str,
    wake_words: &[String],
    speaking_and_stationary: bool,
) -> SpeechStopMatch {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 40 {
        return SpeechStopMatch::None;
    }
    let body = stop_command_after_wake(trimmed, wake_words);
    let clean = body
        .trim_matches(|c: char| c.is_whitespace() || matches!(c, '，' | ',' | '。' | '.' | '！' | '!' | '？' | '?' | '、' | '；' | ';'))
        .trim();
    if clean.is_empty() {
        return SpeechStopMatch::None;
    }
    let lower = clean.to_lowercase();

    // Always-unambiguous speech-only stop phrases (never lock robot into PAUSED)
    const ALWAYS_SPEECH_STOP: &[&str] = &[
        "好了别说了", "好了别讲了", "算了别说了", "算了别讲了", "行了别说了", "行了别讲了",
        "不要再说了", "不要再讲了", "别再说了", "别再讲了", "别说了", "别讲了", "不要说了",
        "不要讲了", "不用说了", "不用讲了", "先别说", "先别讲", "别念了", "不要念了",
        "安静点", "安静一下", "安静", "闭嘴", "stop talking", "stop speaking", "stop reading", "shut up", "be quiet",
    ];
    // Contextual speech-stop phrases ONLY while Beni is actively speaking and NOT moving
    // (explicit emergency stops like "急停", "别动", "别走", "住手", "freeze", "halt", "estop"
    // are intentionally excluded so they ALWAYS trigger immediate emergency_stop / PAUSED!).
    const SPEAKING_ONLY_STOP: &[&str] = &[
        "先停一下", "停一下", "暂停一下", "停下来", "停下", "停止", "暂停", "先停",
        "别讲", "别说", "stop", "pause", "停",
    ];

    let lower = lower.strip_prefix("please ").unwrap_or(&lower);
    for kw in ALWAYS_SPEECH_STOP
        .iter()
        .chain(if speaking_and_stationary { SPEAKING_ONLY_STOP } else { &[] }.iter())
    {
        if lower == *kw || lower.strip_suffix(" please") == Some(*kw) {
            return SpeechStopMatch::StopOnly;
        }
        if let Some(rest) = lower.strip_prefix(kw) {
            let punctuation = |c: char| "，,。.!！?？、；;".contains(c);
            // Require a clause boundary. In particular "stopwatch", "stop by the store",
            // "stop talking about clocks" and "停车场" are not requests to silence a reply.
            let command = if rest.trim_start().starts_with(punctuation) {
                rest.trim_start_matches(|c: char| c.is_whitespace() || punctuation(c))
            } else if ALWAYS_SPEECH_STOP.contains(kw) && rest.starts_with(" and ") {
                rest[" and ".len()..].trim_start()
            } else {
                continue;
            };
            if !command.is_empty() {
                let offset = lower.len() - command.len();
                let original = if clean.to_ascii_lowercase().starts_with("please ") { &clean[7..] } else { clean };
                return SpeechStopMatch::StopAndCommand(original.get(offset..).unwrap_or(command).to_string());
            }
        }
    }
    SpeechStopMatch::None
}

/// Return the command the core can execute even when a custom wake name precedes it.
pub(crate) fn motion_stop_command<'a>(text: &'a str, wake_words: &[String]) -> Option<&'a str> {
    let command = stop_command_after_wake(text, wake_words);
    crate::core::BeniCore::is_real_fast_stop_utterance(command).then_some(command)
}

pub(crate) fn robot_is_moving(body: &beni_protocol::BodyState) -> bool {
    body.digest.get("velocity_cms").and_then(Value::as_i64).unwrap_or(0).unsigned_abs() > 2
        || body.active_goals.iter().any(|goal| goal.resources.iter().any(|r| {
            matches!(r.as_str(), "drive" | "motion" | "gimbal" | "legs" | "base")
        }))
}

pub(crate) fn ignored_while_speaking(transcript: &str) -> Value {
    json!({"ok": true, "action": "ignored_while_speaking", "transcript": transcript, "dsh_dispatched": false})
}

async fn cancel_dsh_mailbox(dsh: &DshManager) {
    let _ = tokio::time::timeout(
        std::time::Duration::from_millis(600),
        dsh.proxy_console(Method::POST, "cancel", None, b"{}".to_vec()),
    )
    .await;
}

pub(crate) fn spawn_cancel_dsh_mailbox(dsh: Arc<DshManager>) {
    tokio::spawn(async move { cancel_dsh_mailbox(&dsh).await });
}

async fn sync_dsh_mailbox_for_cfg(dsh: &Arc<DshManager>, cfg: &crate::omni_realtime::OmniConfig) {
    if !dsh.status(vec![]).await.console_ready {
        return;
    }
    let body = json!({
        "ttlSecs": cfg.mailbox_ttl_secs,
        "idleCoalesceMs": cfg.mailbox_idle_coalesce_ms,
    });
    let bytes = serde_json::to_vec(&body).unwrap_or_default();
    let _ = tokio::time::timeout(
        std::time::Duration::from_millis(800),
        dsh.proxy_console(Method::POST, "mailbox/config", None, bytes),
    )
    .await;
}

async fn peek_dsh_context_for_gatekeeper(dsh: &Arc<DshManager>) -> (bool, Vec<GatekeeperMainTurn>) {
    if !dsh.status(vec![]).await.console_ready {
        return (false, Vec::new());
    }
    let Ok(Ok((status, _, bytes))) = tokio::time::timeout(
        std::time::Duration::from_millis(250),
        dsh.proxy_console(Method::GET, "state", None, Vec::new()),
    )
    .await
    else {
        return (false, Vec::new());
    };
    if !status.is_success() {
        return (false, Vec::new());
    }
    let Ok(val) = serde_json::from_slice::<Value>(&bytes) else {
        return (false, Vec::new());
    };
    let running = val.get("running").and_then(Value::as_bool).unwrap_or(false);
    let mut turns = Vec::new();
    if let Some(arr) = val.get("recentTurns").and_then(Value::as_array) {
        for item in arr {
            let role = item
                .get("role")
                .and_then(Value::as_str)
                .map(|r| if r == "assistant" { "beni" } else { r })
                .unwrap_or("user");
            let text = item
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if text.is_empty() {
                continue;
            }
            let ts_ms = item
                .get("tsMs")
                .and_then(Value::as_u64)
                .unwrap_or_else(|| chrono::Utc::now().timestamp_millis().max(0) as u64);
            let speaker = item
                .get("speaker")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            turns.push(GatekeeperMainTurn {
                ts_ms,
                role: role.to_string(),
                speaker,
                text: text.chars().take(240).collect(),
            });
        }
    }
    (running, turns)
}

async fn fetch_dsh_mailbox_status(
    dsh: &Arc<DshManager>,
    cfg: &crate::omni_realtime::OmniConfig,
) -> Value {
    if dsh.status(vec![]).await.console_ready {
        if let Ok(Ok((status, _, bytes))) = tokio::time::timeout(
            std::time::Duration::from_millis(800),
            dsh.proxy_console(Method::GET, "mailbox", None, Vec::new()),
        )
        .await
        {
            if status.is_success() {
                if let Ok(mut val) = serde_json::from_slice::<Value>(&bytes) {
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert("online".into(), json!(true));
                    }
                    return val;
                }
            }
        }
    }
    json!({
        "online": false,
        "pendingCount": 0,
        "pending": [],
        "config": {
            "ttlSecs": cfg.mailbox_ttl_secs,
            "idleCoalesceMs": cfg.mailbox_idle_coalesce_ms,
            "maxBuffered": 12
        },
        "stats": {
            "enqueued": 0,
            "flushedTurns": 0,
            "coalescedUtterances": 0,
            "droppedExpired": 0,
            "droppedOverflow": 0,
            "preemptions": 0
        }
    })
}

pub(crate) async fn process_voice_transcript(
    st: &AppState,
    text: String,
    pcm16k_opt: Option<Vec<u8>>,
    opts: TranscriptOptions<'_>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let TranscriptOptions {
        query: q,
        local_wake: capture_wake,
        stop_only,
        via_aec,
        overlapped_reply,
        spoken,
        bytes,
        speaker: precomputed_speaker,
    } = opts;
    let speaker = match precomputed_speaker {
        Some(sp) => Some(sp),
        None if st.voiceprint.is_active() => pcm16k_opt
            .as_deref()
            .map(|pcm| st.voiceprint.verify_pcm16k(pcm, true, "live")),
        None => None,
    };
    let with_speaker = |mut v: Value| -> Json<Value> {
        attach_speaker_meta(&mut v, speaker.as_ref());
        Json(v)
    };

    let omni_cfg = st.omni.snapshot_config().await;
    let eff_wakes = omni_cfg.effective_wake_words();
    let motion_stop = motion_stop_command(&text, &eff_wakes);
    // Browser speech recognition provides text alone, so we cannot verify
    // the speaker. Keep the same explicit emergency exemption as PCM input.
    if speaker.is_none() && st.voiceprint.is_active() {
        let vp = st.voiceprint.public_status();
        if vp.mode == crate::voiceprint::VoiceprintMode::Whitelist
            && !(motion_stop.is_some() && vp.fast_stop_exempt)
        {
            return Ok(with_speaker(json!({
                "ok": true, "action": "ignored_non_whitelist", "dsh_dispatched": false
            })));
        }
    }
    let is_urgent_stop_cmd = motion_stop.is_some()
        || parse_speech_stop_utterance(&text, &eff_wakes, true) != SpeechStopMatch::None;
    // Strict household speaker whitelist gate (BENI-27):
    // Runs BEFORE speech-stop, wake-word, and main-brain DSH dispatch so strangers cannot control
    // Beni. When `fast_stop_exempt` is enabled, emergency stop phrases ("停下"/"别动") still pass!
    if let Some(ref vp) = speaker {
        if !vp.allowed {
            if let Some(stop) = motion_stop.filter(|_| vp.fast_stop_exempt) {
                tracing::warn!(
                    bytes,
                    transcript = %text,
                    score = vp.score,
                    threshold = vp.threshold,
                    "Emergency fast-stop exempted from speaker whitelist"
                );
                let res = st
                    .core
                    .handle_voice_utterance(stop, "fast-stop-exempt", ClientRole::ChildSurface)
                    .await
                    .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
                spawn_cancel_dsh_mailbox(st.dsh.clone());
                return Ok(with_speaker(json!({
                    "ok": true,
                    "action": "fast_stop",
                    "fast_stop_exempt": true,
                    "transcript": text,
                    "dsh_dispatched": false,
                    "data": res
                })));
            }
            tracing::info!(
                bytes,
                transcript = %text,
                score = vp.score,
                threshold = vp.threshold,
                latency_ms = vp.latency_ms,
                action = "ignored_non_whitelist",
                "Voice utterance rejected by speaker whitelist"
            );
            return Ok(Json(speaker_blocked_response(&text, vp)));
        }
    }

    let speaker_name_opt = speaker.as_ref().and_then(|s| s.speaker_name.as_deref());
    let speaker_label: &str = speaker_name_opt.unwrap_or("child-mic");
    let speaker_id_opt = speaker.as_ref().and_then(|s| s.speaker_id.as_deref());
    let speaker_role_opt = speaker.as_ref().and_then(|s| s.speaker_role.as_deref());
    let speaker_score_opt = speaker.as_ref().filter(|s| s.matched).map(|s| s.score);

    let single_command = omni_cfg.single_command_wake();
    let mode = match q.mode.as_deref() {
        Some("manual") => "manual",
        _ if single_command => "wake_word",
        other => other.unwrap_or(&omni_cfg.wake_mode),
    };
    let already_awake = !single_command && q.awake.unwrap_or(false);
    let beni_speaking_now = overlapped_reply || st.core.audio.reply_in_progress();
    if via_aec
        && !is_urgent_stop_cmd
        && spoken.is_some_and(|texts| texts.iter().any(|s| echoes(&text, s)))
    {
        st.core
            .audio
            .false_barge_suspects
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return Ok(with_speaker(if beni_speaking_now {
            ignored_while_speaking(&text)
        } else {
            json!({"ok":true,"action":"ignored_echo","transcript":text,"dsh_dispatched":false})
        }));
    }

    let streaming_enabled = st.streaming.is_enabled().await;
    let streaming_active = st.streaming.is_running_or_paused().await;
    if beni_speaking_now && !is_urgent_stop_cmd && !streaming_active && !streaming_enabled {
        return Ok(with_speaker(ignored_while_speaking(&text)));
    }
    let body_snapshot = st.core.body_state().await;
    let active_goal_names: Vec<String> = body_snapshot
        .active_goals
        .iter()
        .map(|g| g.skill.clone())
        .collect();
    let robot_moving_now =
        robot_is_moving(&body_snapshot) || st.core.has_active_stream_motion() || streaming_active;

    // Check explicit speech-only stop ("别讲了", "别说了", "安静", or "停下"/"停一下" while speaking & stationary)
    // BEFORE motion fast-stop so telling Beni to stop a story never locks the robot into PAUSED!
    let speech_stop = parse_speech_stop_utterance(&text, &eff_wakes, beni_speaking_now && !robot_moving_now);
    let speech_stop = match speech_stop {
        // A stop-only check still uses the regular speaker and stop checks above.
        // "Stop talking, do X" may cancel playback but cannot authorize X.
        SpeechStopMatch::StopAndCommand(_) if stop_only => SpeechStopMatch::StopOnly,
        SpeechStopMatch::None if stop_only && motion_stop.is_none() => {
            return Ok(with_speaker(json!({"ok": true, "action": "ignored_no_wake", "dsh_dispatched": false})));
        }
        matched => matched,
    };
    let mut text = text;
    let mut speech_was_stopped = false;
    let mut addressed_stop = false;
    match speech_stop {
        SpeechStopMatch::StopOnly => {
            st.streaming.cancel_speech();
            let prev_spoken = st.core.audio.cancel(None).await;
            cancel_dsh_mailbox(&st.dsh).await;
            st.core.trigger_led_cue(crate::core::LedCueKind::BargeIn).await;
            st.core.set_led_auto_preset("listening_cyan").await;
            tracing::info!(
                bytes,
                mode,
                speaker = speaker_label,
                transcript = %text,
                action = "stopped_speaking",
                "User asked Beni to stop speaking (audio cancelled without PAUSED lock)"
            );
            return Ok(with_speaker(json!({
                "ok": true,
                "action": "stopped_speaking",
                "transcript": text,
                "spoken_text": prev_spoken,
                "awake_secs": omni_cfg.awake_window_secs,
                "dsh_dispatched": false
            })));
        }
        SpeechStopMatch::StopAndCommand(cmd) => {
            addressed_stop = matches!(match_wake_word(&text, &eff_wakes), WakeMatch::WakeWithCommand(_));
            st.streaming.cancel_speech();
            let _ = st.core.audio.cancel(None).await;
            cancel_dsh_mailbox(&st.dsh).await;
            st.core.trigger_led_cue(crate::core::LedCueKind::BargeIn).await;
            speech_was_stopped = true;
            text = cmd;
        }
        SpeechStopMatch::None => {}
    }

    // Check motion fast-stop keywords unconditionally before wake-word gating (using hardened matcher
    // that rejects multi-comma ASR hotword dumps).
    if let Some(stop) = motion_stop_command(&text, &eff_wakes) {
        st.streaming.cancel_speech();
        let res = st
            .core
            .handle_voice_utterance(stop, speaker_label, ClientRole::ChildSurface)
            .await
            .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
        if streaming_active {
            st.streaming.on_user_yield("voice_fast_stop").await;
        }
        spawn_cancel_dsh_mailbox(st.dsh.clone());
        return Ok(with_speaker(json!({
            "ok": true,
            "action": "fast_stop",
            "transcript": text,
            "dsh_dispatched": false,
            "data": res
        })));
    }

    if !speech_was_stopped
        && !streaming_active
        && !streaming_enabled
        && (beni_speaking_now || st.core.audio.reply_in_progress())
    {
        return Ok(with_speaker(ignored_while_speaking(&text)));
    }

    // Within the acoustic tail, reject a match to Beni's recent output while
    // accepting a distinct follow-up as soon as the reply has ended.
    if !via_aec && mode != "manual" && !speech_was_stopped
        && omni_cfg.mute_while_speaking && st.core.audio.speaking_or_recently_spoke(850)
    {
        let audio = st.core.audio.status().await;
        if echoes(&text, &audio.current_text) || echoes(&text, &audio.spoken_text) {
            return Ok(with_speaker(json!({
                "ok": true, "action": "ignored_echo", "transcript": text, "dsh_dispatched": false
            })));
        }
    }

    // 2) Drop single-syllable ambient noise / sighs / breathing blips, exact self-echo of short wake_reply_text,
    //    and passive backchannel reactions while Beni is speaking (never interrupt a story on a sigh or "嗯嗯"!)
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
        let is_speaking_backchannel = beni_speaking_now
            && matches!(
                lower_m.as_str(),
                "好" | "好的" | "好吧" | "行" | "行吧" | "对" | "对的" | "是的"
                    | "是吗" | "真的吗" | "这样啊" | "原来如此" | "哦哦" | "嗯嗯嗯"
                    | "哎呀" | "哎哟" | "哈哈" | "哈哈哈" | "呵呵" | "嘻嘻"
                    | "ok" | "okay" | "yeah" | "yep" | "uhhuh" | "haha"
            );
        let is_filler_blip = meaningful.chars().count() <= 1
            || is_wake_reply_echo
            || is_speaking_backchannel
            || matches!(
                lower_m.as_str(),
                "嗯" | "嗯嗯" | "啊" | "啊啊" | "哦" | "哦哦" | "呃" | "呃呃" | "哼" | "哈" | "喂" | "哎" | "唉"
                    | "uh" | "um" | "hm" | "hmm" | "un" | "en" | "er" | "ah" | "eh" | "oh" | "mm" | "mhm" | "ha"
            );
        if is_filler_blip {
            let action = if is_wake_reply_echo {
                "ignored_echo"
            } else if is_speaking_backchannel {
                "ignored_backchannel"
            } else {
                "ignored_noise"
            };
            let gk_rec = if is_speaking_backchannel {
                let dec = GatekeeperDecision {
                    action: GatekeeperAction::Backchannel,
                    tone: "开心".into(),
                    confidence: 0.96,
                    reason: "播报中简短附和".into(),
                    backend: "fast_track".into(),
                    model: "deterministic".into(),
                    latency_ms: 0,
                    fast_track: true,
                    fallback: false,
                    transcript_override: None,
                };
                let rec = st
                    .core
                    .gatekeeper
                    .record_decision(
                        &text,
                        speaker_name_opt,
                        speaker_role_opt,
                        &dec,
                        omni_cfg.gatekeeper_window_secs,
                    )
                    .await;
                st.core
                    .broadcast_ws(json!({ "type": "gatekeeper_decision", "data": &rec }));
                Some(rec)
            } else {
                None
            };
            tracing::info!(bytes, mode, awake = already_awake, speaker = speaker_label, transcript = %text, action, "Voice audio filtered");
            let mut resp = json!({
                "ok": true,
                "action": action,
                "transcript": text,
                "dsh_dispatched": false
            });
            if let Some(rec) = gk_rec {
                resp["gatekeeper"] = json!(rec);
            }
            return Ok(with_speaker(resp));
        }
    }

    // A wake in single-command mode belongs only to the current audio.
    // Stale dashboards, a previous reply, and a bare name cannot arm the next turn.
    let recently_spoke = !single_command
        && body_snapshot.mode != beni_protocol::BodyMode::Paused
        && (speech_was_stopped
            || st.core.audio.speaking_or_recently_spoke(omni_cfg.awake_window_secs.saturating_mul(1000)));
    let effective_awake = capture_wake || addressed_stop || already_awake || recently_spoke;
    let mut explicit_wake_matched = capture_wake || addressed_stop;
    let mut dispatch_text = match match_wake_word(&text, &eff_wakes) {
        WakeMatch::NoMatch if mode == "wake_word" && !effective_awake => {
            if !single_command {
                st.core.gatekeeper.note_ambient_utterance(
                    speaker_name_opt,
                    speaker_role_opt,
                    &text,
                    omni_cfg.gatekeeper_window_secs,
                ).await;
            }
            return Ok(with_speaker(json!({
                "ok": true,
                "action": "ignored_no_wake",
                "transcript": if single_command { "" } else { &text },
                "dsh_dispatched": false
            })));
        }
        WakeMatch::NoMatch => text.clone(),
        WakeMatch::WakeOnly => {
            // At the endpoint the silence period has already elapsed. No
            // physical cue, spoken receipt, or extra listening window is due.
            let mut reply = local_wake(st).await.0;
            reply["transcript"] = json!(text);
            reply["dsh_dispatched"] = json!(false);
            return Ok(with_speaker(reply));
        }
        WakeMatch::WakeWithCommand(cmd) => {
            explicit_wake_matched = true;
            cmd
        }
    };

    // Use the full transcript to catch mentions and redirected requests before
    // any optional remote evaluation, physical cue, acknowledgment, or Agent handoff.
    let directed = is_robot_directed(
        &text,
        &dispatch_text,
        &omni_cfg.robot_name,
        &eff_wakes,
        explicit_wake_matched,
    );

    // BENI-28 Independent Addressed-To-Beni Gatekeeper (fast-slow dual track):
    // Keeps non-addressed family chatter completely isolated from the main DSH brain context!
    let mut gatekeeper_record: Option<GatekeeperDecisionRecord> = None;
    let mut cancel_speaking = speech_was_stopped;
    let mut mailbox_priority: &'static str = if speech_was_stopped { "preempt" } else { "normal" };
    let mut gatekeeper_tone: Option<String> = None;

    // In streaming mode, once the user explicitly woke Beni (or pressed the manual mic button),
    // route speech directly into the streaming brain instead of blocking on the deterministic
    // phrase-prefix check or adding an extra LLM gatekeeper round-trip (standby still requires wake).
    let skip_gatekeeper_for_streaming =
        streaming_enabled && (mode == "manual" || explicit_wake_matched || already_awake);
    if !skip_gatekeeper_for_streaming
        && (!directed || (mode != "manual" && omni_cfg.gatekeeper_enabled))
    {
        let english = omni_cfg.language == crate::omni_realtime::ConversationLanguage::En;
        let decision = if !directed {
            GatekeeperDecision {
                action: GatekeeperAction::Ignore,
                tone: "平静".into(),
                confidence: 1.0,
                reason: if english { "Unclear who was being addressed" } else { "未确认是在对机器人说话" }.into(),
                backend: "local".into(),
                model: "deterministic".into(),
                latency_ms: 0,
                fast_track: true,
                fallback: false,
                transcript_override: None,
            }
        } else if (explicit_wake_matched || speech_was_stopped)
            && omni_cfg.gatekeeper_backend == "deterministic_only"
        {
            let action = if speech_was_stopped || robot_moving_now {
                GatekeeperAction::InterruptAndDispatch
            } else {
                GatekeeperAction::Dispatch
            };
            GatekeeperDecision {
                action,
                tone: if speech_was_stopped { "严肃".into() } else { "平静".into() },
                confidence: 0.99,
                reason: match (english, speech_was_stopped) {
                    (true, true) => "Stopped speaking and accepted a new request",
                    (true, false) => "Addressed to the robot",
                    (false, true) => "显式停止播报并转新指令",
                    (false, false) => "本地确认正在对机器人说话",
                }.into(),
                backend: "fast_track".into(),
                model: "deterministic".into(),
                latency_ms: 0,
                fast_track: true,
                fallback: false,
                transcript_override: None,
            }
        } else {
            let (dsh_running, extra_main_turns) = peek_dsh_context_for_gatekeeper(&st.dsh).await;
            let speaking_snip = if beni_speaking_now {
                let st_audio = st.core.audio.status().await;
                let snip: String = st_audio.current_text.trim().chars().take(80).collect();
                if snip.is_empty() { None } else { Some(snip) }
            } else {
                None
            };
            st.core
                .gatekeeper
                .evaluate(
                    &omni_cfg,
                    GatekeeperEvalInput {
                        utterance: &dispatch_text,
                        speaker_name: speaker_name_opt,
                        speaker_role: speaker_role_opt,
                        wake_mode: mode,
                        effective_awake: effective_awake || explicit_wake_matched,
                        beni_speaking: beni_speaking_now,
                        speaking_snippet: speaking_snip.as_deref(),
                        active_goals: active_goal_names,
                        dsh_running,
                        extra_main_turns,
                        pcm16k: pcm16k_opt.as_deref(),
                    },
                )
                .await
        };

        let rec = st
            .core
            .gatekeeper
            .record_decision(
                // Rejected private speech must not become context for a later model call.
                if directed && decision.action != GatekeeperAction::Ignore { &text } else { "" },
                speaker_name_opt,
                speaker_role_opt,
                &decision,
                omni_cfg.gatekeeper_window_secs,
            )
            .await;
        st.core
            .broadcast_ws(json!({ "type": "gatekeeper_decision", "data": &rec }));

        match decision.action {
            GatekeeperAction::Ignore => {
                tracing::info!(
                    bytes,
                    mode,
                    speaker = speaker_label,
                    latency_ms = decision.latency_ms,
                    backend = %decision.backend,
                    action = "ignored_side_chat",
                    "Gatekeeper filtered non-addressed side conversation (isolated from main DSH)"
                );
                return Ok(with_speaker(json!({
                    "ok": true,
                    "action": "ignored_side_chat",
                    "transcript": "",
                    "dsh_dispatched": false,
                    "gatekeeper": rec
                })));
            }
            GatekeeperAction::Backchannel => {
                tracing::info!(
                    bytes,
                    mode,
                    speaker = speaker_label,
                    transcript = %text,
                    reason = %decision.reason,
                    latency_ms = decision.latency_ms,
                    backend = %decision.backend,
                    action = "ignored_backchannel",
                    "Gatekeeper kept playback alive on appreciative backchannel"
                );
                return Ok(with_speaker(json!({
                    "ok": true,
                    "action": "ignored_backchannel",
                    "transcript": text,
                    "dsh_dispatched": false,
                    "gatekeeper": rec
                })));
            }
            GatekeeperAction::InterruptAndDispatch => {
                cancel_speaking = speech_was_stopped;
                mailbox_priority = "preempt";
                gatekeeper_tone = Some(decision.tone.clone());
                if dispatch_text.trim().is_empty() {
                    if let Some(ref ov) = decision.transcript_override {
                        dispatch_text = ov.clone();
                    }
                }
                gatekeeper_record = Some(rec);
            }
            GatekeeperAction::Dispatch => {
                cancel_speaking = false;
                mailbox_priority = "normal";
                gatekeeper_tone = Some(decision.tone.clone());
                if dispatch_text.trim().is_empty() {
                    if let Some(ref ov) = decision.transcript_override {
                        dispatch_text = ov.clone();
                    }
                }
                gatekeeper_record = Some(rec);
            }
        }
    }

    // Gatekeeper inference can outlast the gap between model output and playback.
    if !speech_was_stopped && !streaming_active && !streaming_enabled && st.core.audio.reply_in_progress() {
        return Ok(with_speaker(ignored_while_speaking(&text)));
    }

    if explicit_wake_matched && !speech_was_stopped {
        st.core.trigger_led_cue(crate::core::LedCueKind::Wake).await;
    }

    // Exclusive streaming mode: route every non-fast-stop voice utterance directly into the
    // streaming brain (skipping local system voice receipts and DSH Agent dispatch completely).
    if (streaming_enabled || streaming_active)
        && !crate::core::BeniCore::is_real_fast_stop_utterance(&dispatch_text)
    {
        if cancel_speaking || speech_was_stopped || beni_speaking_now {
            st.streaming.cancel_speech();
            let _ = st.core.audio.cancel(None).await;
        }
        st.core.audio.set_ducked(false);
        st.core
            .gatekeeper
            .note_main_turn("user", speaker_name_opt, &dispatch_text)
            .await;
        let speaker_display = speaker_name_opt
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("主人")
            .to_string();
        match st
            .streaming
            .handle_user_message(dispatch_text.clone(), Some(speaker_display), "voice", false)
            .await
        {
            Ok(snap) => {
                return Ok(with_speaker(json!({
                    "ok": true,
                    "action": "stream_direct",
                    "transcript": text,
                    "dispatch_text": dispatch_text,
                    "dsh_dispatched": false,
                    "awake_secs": omni_cfg.awake_window_secs,
                    "data": snap,
                })));
            }
            Err(err) if streaming_enabled => {
                return Err(api_err(StatusCode::CONFLICT, err));
            }
            Err(_) => {}
        }
    }

    // Decide from the accepted, wake-stripped command before any mailbox
    // labels or delegation translations are added. Never change the UI locale.
    let reply_language = voice_reply_language(&dispatch_text);

    // The layered and native voice providers already own their first spoken
    // response. Reserve before any asynchronous handoff can start a reply.
    let receipt_turn = if omni_cfg.voice_architecture == "asr_worker_tts"
        && omni_cfg.speak_to_beni
        && body_snapshot.mode == beni_protocol::BodyMode::Ready
        && !speech_was_stopped
    {
        let Some(turn) = st.core.audio.reserve_voice_turn() else {
            return Ok(with_speaker(ignored_while_speaking(&text)));
        };
        Some(turn)
    } else {
        None
    };
    let want_dsh_prompt = q.dispatch.as_deref() == Some("dsh");
    // IMPORTANT: When dispatching via DSH Console `/prompt`, suppress the redundant UDS `utterance`
    // Wake event so the agent NEVER receives the same voice instruction twice!
    let mut res = st
        .core
        .handle_voice_utterance_full(
            &dispatch_text,
            speaker_label,
            ClientRole::ChildSurface,
            false,
            cancel_speaking,
        )
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;

    let is_fast_stop = res.get("action").and_then(Value::as_str) == Some("fast_stop");
    let mut voice_receipt = None;
    if is_fast_stop {
        spawn_cancel_dsh_mailbox(st.dsh.clone());
    } else {
        if let Some(turn) = receipt_turn {
            if let Some(session) = st.core.current_session().await {
                voice_receipt = st.core.audio.acknowledge_command(turn, session, reply_language);
            }
        }
        st.core
            .gatekeeper
            .note_main_turn("user", speaker_name_opt, &dispatch_text)
            .await;
    }
    let mut dsh_dispatched = false;
    let mut layered_ack: Option<String> = None;
    let mut delegated_task: Option<String> = None;
    let mut mailbox_ack: Option<Value> = None;
    let received_at_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;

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
            let sp_bg = speaker.clone();
            let tone_bg = gatekeeper_tone.clone();
            let prio_bg = mailbox_priority;
            let pcm_for_front = pcm16k_opt.clone();
            match st
                .omni
                .run_layered_front_turn(
                    st.core.clone(),
                    &dispatch_text,
                    pcm_for_front,
                    Some(reply_language),
                    move |worker_task| {
                        tokio::spawn(async move {
                            if sync_dsh_model_for_cfg(&dsh_bg, &cfg_bg).await.is_err() {
                                return;
                            }
                            let mut prompt_obj = json!({
                                "text": worker_task,
                                "source": "voice",
                                "replyLanguage": reply_language,
                                "priority": prio_bg,
                                "receivedAtMs": received_at_ms,
                            });
                            if let Some(ref tone) = tone_bg {
                                prompt_obj["tone"] = json!(tone);
                            }
                            if let Some(ref sp) = sp_bg {
                                if let Some(ref name) = sp.speaker_name {
                                    prompt_obj["speaker"] = json!(name);
                                    prompt_obj["speakerName"] = json!(name);
                                }
                                if let Some(ref id) = sp.speaker_id {
                                    prompt_obj["speakerId"] = json!(id);
                                }
                                if let Some(ref role) = sp.speaker_role {
                                    prompt_obj["speakerRole"] = json!(role);
                                }
                                if sp.matched {
                                    prompt_obj["speakerScore"] = json!(sp.score);
                                }
                            }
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
                    st.omni.set_heard_audio(dispatch_text.clone(), pcm16k, reply_language).await;
                }
            }
            if want_dsh_prompt {
                sync_dsh_model_for_cfg(&st.dsh, &omni_cfg).await?;
                let mut prompt_obj = json!({
                    "text": dispatch_text,
                    "source": "voice",
                    "replyLanguage": reply_language,
                    "priority": mailbox_priority,
                    "receivedAtMs": received_at_ms,
                });
                if let Some(ref tone) = gatekeeper_tone {
                    prompt_obj["tone"] = json!(tone);
                }
                if let Some(ref sp) = speaker {
                    if let Some(ref name) = sp.speaker_name {
                        prompt_obj["speaker"] = json!(name);
                        prompt_obj["speakerName"] = json!(name);
                    }
                    if let Some(ref id) = sp.speaker_id {
                        prompt_obj["speakerId"] = json!(id);
                    }
                    if let Some(ref role) = sp.speaker_role {
                        prompt_obj["speakerRole"] = json!(role);
                    }
                    if sp.matched {
                        prompt_obj["speakerScore"] = json!(sp.score);
                    }
                }
                if let Some(tz) = tz_opt {
                    prompt_obj["timeZone"] = json!(tz);
                }
                let prompt_body = serde_json::to_vec(&prompt_obj).unwrap_or_default();
                if let Ok((code, _, resp_bytes)) = st
                    .dsh
                    .proxy_console(Method::POST, "prompt", None, prompt_body)
                    .await
                {
                    dsh_dispatched = code.is_success();
                    if let Ok(parsed) = serde_json::from_slice::<Value>(&resp_bytes) {
                        mailbox_ack = Some(parsed);
                    }
                }
                // Fallback to UDS Wake event ONCE only if the console bridge wasn't reachable
                if !dsh_dispatched && uses_chatgpt_worker(&omni_cfg) {
                    return Err(api_err(StatusCode::SERVICE_UNAVAILABLE, "ChatGPT session unavailable."));
                }
            }
            if !dsh_dispatched {
                let barge = res.get("barge_in_spoken").and_then(Value::as_str);
                st.core
                    .emit_voice_wake_event_with_speaker(
                        &dispatch_text,
                        speaker_label,
                        ClientRole::ChildSurface,
                        barge,
                        speaker_id_opt,
                        speaker_role_opt,
                        speaker_score_opt,
                        Some(reply_language),
                    )
                    .await;
                res["action"] = json!("wake_emitted");
            }
        }
    }

    tracing::info!(
        bytes,
        mode,
        arch = %omni_cfg.voice_architecture,
        awake = already_awake,
        speaker = speaker_label,
        speaker_score = ?speaker_score_opt,
        transcript = %text,
        command = %dispatch_text,
        priority = mailbox_priority,
        dsh_dispatched,
        delegated = ?delegated_task,
        action = if is_fast_stop { "fast_stop" } else { "dispatched" },
        "Voice audio processed"
    );

    let mut response = json!({
        "ok": true,
        "action": if is_fast_stop { "fast_stop" } else { "dispatched" },
        "voice_architecture": omni_cfg.voice_architecture,
        "transcript": text,
        "command": dispatch_text,
        "reply_language": reply_language,
        "voice_receipt": voice_receipt,
        "layered_ack": layered_ack,
        "delegated_task": delegated_task,
        "awake_secs": omni_cfg.awake_window_secs,
        "dsh_dispatched": dsh_dispatched,
        "data": res
    });
    if let Some(rec) = gatekeeper_record {
        response["gatekeeper"] = json!(rec);
    }
    if let Some(mb) = mailbox_ack {
        response["mailbox"] = mb;
    }
    Ok(with_speaker(response))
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
    if st.core.audio.reply_in_progress() {
        return Json(ignored_while_speaking(""));
    }
    let omni_cfg = st.omni.snapshot_config().await;
    if omni_cfg.single_command_wake() {
        return Json(json!({
            "ok": true, "action": "ignored_no_wake", "awake_secs": 0, "dsh_dispatched": false
        }));
    }
    st.core.trigger_led_cue(crate::core::LedCueKind::Wake).await;
    st.core.set_led_auto_preset("listening_cyan").await;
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

    let transcript = transcribe_pcm16k_routed(&st, &pcm16k)
        .await
        .unwrap_or_default();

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

async fn get_voice_speakers(State(st): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "data": st.voiceprint.public_status()
    }))
}

async fn post_voice_speakers_config(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(patch): Json<VoiceprintConfigPatch>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role != ClientRole::Debug {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "仅调试角色可修改家庭成员声纹与白名单配置",
        ));
    }
    let data = st
        .voiceprint
        .update_config(patch)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    Ok(Json(json!({ "ok": true, "data": data })))
}

#[derive(Deserialize, Default)]
struct EnrollSpeakerQuery {
    id: Option<String>,
    name: Option<String>,
    role: Option<String>,
    replace: Option<bool>,
}

async fn post_voice_speakers_enroll(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<EnrollSpeakerQuery>,
    body: Bytes,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role != ClientRole::Debug {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "仅调试角色可录入家庭成员声纹样本",
        ));
    }
    let mime = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("audio/pcm");
    let pcm16k = decode_request_pcm16k(mime, &body).await?;
    let name = q.name.as_deref().unwrap_or("");
    let outcome = st
        .voiceprint
        .enroll_pcm16k(
            q.id.as_deref(),
            name,
            q.role.as_deref(),
            q.replace.unwrap_or(false),
            &pcm16k,
        )
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    tracing::info!(
        member_id = %outcome.member.id,
        member_name = %outcome.member.name,
        sample_count = outcome.sample_count,
        quality = outcome.quality_score,
        voiced_ms = outcome.voiced_ms,
        f0_hz = outcome.estimated_f0_hz,
        "Enrolled household member voiceprint sample"
    );
    Ok(Json(json!({
        "ok": true,
        "member": outcome.member,
        "sample_count": outcome.sample_count,
        "quality_score": outcome.quality_score,
        "voiced_ms": outcome.voiced_ms,
        "duration_ms": outcome.duration_ms,
        "estimated_f0_hz": outcome.estimated_f0_hz,
        "peak_rms": outcome.peak_rms,
        "recommended_more_samples": outcome.recommended_more_samples,
        "data": outcome.status
    })))
}

#[derive(Deserialize, Default)]
struct UpdateSpeakerBody {
    name: Option<String>,
    role: Option<String>,
}

async fn post_voice_speaker_update(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<UpdateSpeakerBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role != ClientRole::Debug {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "仅调试角色可修改家庭成员声纹名称或角色",
        ));
    }
    let data = st
        .voiceprint
        .update_member(&id, body.name.as_deref(), body.role.as_deref())
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    Ok(Json(json!({ "ok": true, "data": data })))
}

async fn delete_voice_speaker(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role != ClientRole::Debug {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "仅调试角色可删除家庭成员声纹档案",
        ));
    }
    let data = st
        .voiceprint
        .delete_member(&id)
        .map_err(|e| api_err(StatusCode::NOT_FOUND, format!("{e:#}")))?;
    Ok(Json(json!({ "ok": true, "data": data })))
}

async fn post_voice_speakers_verify(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _role = resolve_role(&headers, &st.core).await?;
    let mime = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("audio/pcm");
    let pcm16k = decode_request_pcm16k(mime, &body).await?;
    let res = st.voiceprint.verify_pcm16k(&pcm16k, true, "verify");
    Ok(Json(json!({
        "ok": true,
        "data": res,
        "status": st.voiceprint.public_status()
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
    #[serde(default)]
    source: Option<String>,
}

async fn post_joystick_intent(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<JoystickIntentBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    st.core
        .set_manual_intent_from(
            body.source.as_deref().unwrap_or("manual"),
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
    format: Option<String>,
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
    let now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
    if initial
        .as_ref()
        .is_none_or(|f| now_ms.saturating_sub(f.decoded_ms) > 1_500)
    {
        let core = st.core.clone();
        let cam = camera.clone();
        tokio::spawn(async move {
            let _ = core.request_video_keyframe(Some(&cam)).await;
        });
    }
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

    // Apple WebKit's fetch() SubresourceLoader explicitly cancels `multipart/x-mixed-replace`
    // responses with code -999; `?format=raw` serves identical length-delimited JPEG frames
    // over `application/octet-stream` so WKWebView fetch ReadableStream works at full frame rate.
    let content_type = if q.format.as_deref() == Some("raw") {
        "application/octet-stream"
    } else {
        "multipart/x-mixed-replace; boundary=frame"
    };

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CACHE_CONTROL, "no-store, no-cache, must-revalidate")
        .header(header::PRAGMA, "no-cache")
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

#[derive(Deserialize, Default)]
struct KeyframeBody {
    camera: Option<String>,
}

async fn post_video_keyframe(
    State(st): State<Arc<AppState>>,
    body: Option<Json<KeyframeBody>>,
) -> Json<Value> {
    let cam = body.and_then(|b| b.0.camera);
    let requested = st.core.request_video_keyframe(cam.as_deref()).await;
    Json(json!({ "ok": true, "requested": requested, "camera": cam.unwrap_or_else(|| "active".into()) }))
}

#[derive(Deserialize, Default)]
struct VideoSettingsBody {
    enable_stereo: Option<bool>,
    stereo_on_demand: Option<bool>,
    video_bitrate_kbps: Option<u32>,
    video_jpeg_quality: Option<u8>,
    video_target_fps: Option<u8>,
    stereo_stream_enabled: Option<bool>,
    reconnect: Option<bool>,
}

async fn get_video_settings(State(st): State<Arc<AppState>>) -> Json<Value> {
    let data = st.core.video_settings_snapshot().await;
    Json(json!({ "ok": true, "data": data }))
}

async fn post_video_settings(
    State(st): State<Arc<AppState>>,
    Json(body): Json<VideoSettingsBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let prev_mask = st.core.video_settings_snapshot().await
        .get("active_stream_mask")
        .and_then(Value::as_u64)
        .unwrap_or(1) as u8;
    let mut data = st
        .core
        .update_video_settings(
            body.enable_stereo,
            body.stereo_on_demand,
            body.video_bitrate_kbps,
            body.video_jpeg_quality,
            body.video_target_fps,
            body.stereo_stream_enabled,
        )
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;

    if body.reconnect.unwrap_or(false) && st.core.current_session().await.is_some() {
        let is_mock = st.mock_robot.lock().await.is_some();
        if !is_mock {
            if let Ok(creds) = BeniCredentials::from_file(&st.credentials_path) {
                match st.core.connect(creds).await {
                    Ok(_) => {
                        let want_stereo = body.stereo_stream_enabled.unwrap_or(prev_mask & 2 != 0)
                            && st.core.config.read().await.enable_stereo
                            && !st.core.config.read().await.stereo_on_demand;
                        let target_mask = if want_stereo { 3 } else { 1 };
                        let ver = if target_mask & 2 != 0 { 2 } else { 1 };
                        let _ = st.core.set_preview(ver, true, target_mask).await;
                        data = st.core.video_settings_snapshot().await;
                        if let Some(obj) = data.as_object_mut() {
                            obj.insert("reconnected".into(), json!(true));
                        }
                    }
                    Err(e) => {
                        return Err(api_err(
                            StatusCode::BAD_GATEWAY,
                            format!("参数已保存，但重新连接机器人失败: {e:#}"),
                        ));
                    }
                }
            }
        }
    }

    Ok(Json(json!({ "ok": true, "data": data })))
}

async fn get_odom(State(st): State<Arc<AppState>>) -> Json<Value> {
    let odom = st.core.odometry_estimate().await;
    Json(json!({ "ok": true, "data": odom }))
}

async fn get_imu_diagnostics(State(st): State<Arc<AppState>>) -> Json<Value> {
    let rep = st.core.imu_diagnostics_report().await;
    Json(json!({ "ok": true, "data": rep }))
}

async fn post_imu_diagnostics_reset(State(st): State<Arc<AppState>>) -> Json<Value> {
    let rep = st.core.reset_imu_diagnostics().await;
    Json(json!({ "ok": true, "data": rep }))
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

#[derive(Deserialize, Default)]
struct VoiceSystemPatch {
    use_system_tts: Option<bool>,
    use_system_asr: Option<bool>,
    system_tts_voice_name: Option<String>,
    system_tts_voice_id: Option<String>,
    system_tts_voice_quality: Option<String>,
    system_tts_is_neural: Option<bool>,
}

async fn get_voice_system(State(st): State<Arc<AppState>>) -> Json<Value> {
    let voice_info = st.core.audio.system_tts_voice_info().await;
    Json(json!({
        "ok": true,
        "data": {
            "system_tts_available": st.core.audio.has_system_tts().await,
            "system_asr_available": st.core.audio.has_system_asr().await,
            "use_system_tts": st.core.audio.use_system_tts(),
            "use_system_asr": st.core.audio.use_system_asr(),
            "system_tts_voice": voice_info,
        }
    }))
}

async fn post_voice_system(
    State(st): State<Arc<AppState>>,
    Json(patch): Json<VoiceSystemPatch>,
) -> Json<Value> {
    if let Some(v) = patch.use_system_tts {
        st.core.audio.set_use_system_tts(v);
        let cur = st.omni.snapshot_config().await;
        if v && cur.tts_provider != "system" {
            let _ = st
                .omni
                .update_config(OmniConfigPatch {
                    tts_provider: Some("system".into()),
                    ..Default::default()
                })
                .await;
        } else if !v && cur.tts_provider == "system" {
            let _ = st
                .omni
                .update_config(OmniConfigPatch {
                    tts_provider: Some("deepseek".into()),
                    ..Default::default()
                })
                .await;
        }
    }
    if let Some(v) = patch.use_system_asr {
        st.core.audio.set_use_system_asr(v);
        let cur = st.omni.snapshot_config().await;
        if v && cur.asr_provider != "system" {
            let _ = st
                .omni
                .update_config(OmniConfigPatch {
                    asr_provider: Some("system".into()),
                    ..Default::default()
                })
                .await;
        } else if !v && cur.asr_provider == "system" {
            let _ = st
                .omni
                .update_config(OmniConfigPatch {
                    asr_provider: Some("deepseek".into()),
                    ..Default::default()
                })
                .await;
        }
    }
    if let Some(name) = patch
        .system_tts_voice_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        st.core
            .audio
            .set_system_tts_voice_info(Some(SystemTtsVoiceInfo {
                name: name.to_string(),
                identifier: patch
                    .system_tts_voice_id
                    .unwrap_or_default()
                    .trim()
                    .to_string(),
                quality: patch
                    .system_tts_voice_quality
                    .unwrap_or_else(|| "default".into())
                    .trim()
                    .to_string(),
                is_neural: patch.system_tts_is_neural.unwrap_or(false),
            }))
            .await;
    }
    get_voice_system(State(st)).await
}

#[derive(Deserialize)]
struct EmbeddedDshRegisterBody {
    console_url: String,
    console_token: Option<String>,
    web_url: Option<String>,
    version: Option<String>,
}

async fn post_dsh_embedded_register(
    State(st): State<Arc<AppState>>,
    Json(body): Json<EmbeddedDshRegisterBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    st.dsh
        .register_embedded_console(body.console_url, body.console_token, body.web_url, body.version)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    let cfg_mb = st.omni.snapshot_config().await;
    let dsh_mb = st.dsh.clone();
    tokio::spawn(async move {
        sync_dsh_mailbox_for_cfg(&dsh_mb, &cfg_mb).await;
        let _ = sync_dsh_model_for_cfg(&dsh_mb, &cfg_mb).await;
    });
    let clients = st.core.list_uds_clients().await;
    let status = st.dsh.status(clients).await;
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

// The dashboard can also be served over LAN and accepts cross-origin requests.
// Account management is intentionally local to the machine receiving the OAuth callback.
fn local_account_request(peer: Option<std::net::SocketAddr>, headers: &HeaderMap) -> bool {
    if !peer.is_some_and(|addr| addr.ip().to_canonical().is_loopback()) {
        return false;
    }
    let Some(host) = headers.get(header::HOST).and_then(|value| value.to_str().ok()) else {
        return false;
    };
    let Ok(authority) = host.parse::<axum::http::uri::Authority>() else {
        return false;
    };
    if !matches!(authority.host(), "localhost" | "127.0.0.1" | "[::1]") || host.contains('@') {
        return false;
    }
    if let Some(origin) = headers.get(header::ORIGIN) {
        return origin == format!("http://{host}").as_str() || origin == format!("https://{host}").as_str();
    }
    // Same-origin fetch may omit Origin. Require the explicit dashboard header
    // in this case so a plain form POST cannot start an authorization flow.
    headers.get("x-beni-role").is_some_and(|value| value == "debug")
}

async fn proxy_dsh_console(
    State(st): State<Arc<AppState>>,
    method: Method,
    AxumPath(subpath): AxumPath<String>,
    OriginalUri(uri): OriginalUri,
    peer: Option<Extension<ConnectInfo<std::net::SocketAddr>>>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    // Reject paths that URL normalization at either proxy hop could reinterpret.
    if !subpath.split('/').all(|part| {
        !part.is_empty() && part.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    }) {
        return api_err(StatusCode::BAD_REQUEST, "Invalid console path").into_response();
    }
    if subpath == "prompt" && st.streaming.is_enabled().await {
        return (
            StatusCode::CONFLICT,
            Json(json!({
                "ok": false,
                "error": "流式模式已开启，原 Agent 模式已禁用；请直接与机器人对话，或在已切换为流式模式的 Agent 页面发送消息。"
            })),
        )
            .into_response();
    }
    if subpath == "chatgpt" {
        if method != Method::POST || !local_account_request(peer.map(|Extension(ConnectInfo(addr))| addr), &headers) {
            return api_err(StatusCode::FORBIDDEN, "Open the local dashboard to manage ChatGPT.").into_response();
        }
        match resolve_role(&headers, &st.core).await {
            Ok(ClientRole::Debug) => {}
            Ok(_) => return api_err(StatusCode::FORBIDDEN, "Debug role required").into_response(),
            Err(error) => return error.into_response(),
        }
    }
    match st
        .dsh
        .proxy_console(method, &subpath, uri.query(), body.to_vec())
        .await
    {
        Ok((status, content_type, bytes)) => (
            status,
            [(header::CONTENT_TYPE, content_type), (header::CACHE_CONTROL, "no-store".into())],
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
    let mut status = st.omni.public_status().await;
    status.kws = Some(st.core.kws.status(&status.robot_name, &status.wake_words));
    Json(json!({ "ok": true, "data": status }))
}

fn uses_chatgpt_worker(cfg: &crate::omni_realtime::OmniConfig) -> bool {
    cfg.worker_provider == "openai" && matches!(cfg.voice_architecture.as_str(), "layered" | "asr_worker_tts")
}

fn confirms_worker_model(status: StatusCode, raw: &[u8], provider: &str, model: &str) -> bool {
    status.is_success()
        && serde_json::from_slice::<Value>(raw).is_ok_and(|reply| {
            reply["model"]["provider"] == provider && reply["model"]["model"] == model
        })
}

// Never forward a transcript to the previous provider after a rejected
// ChatGPT or DeepSeek switch. Other embedded adapters remain best effort.
async fn sync_dsh_model_for_cfg(
    dsh: &Arc<DshManager>,
    cfg: &crate::omni_realtime::OmniConfig,
) -> Result<(), (StatusCode, Json<Value>)> {
    let require_gpt = uses_chatgpt_worker(cfg);
    let require_deepseek = matches!(cfg.worker_provider.as_str(), "deepseek-official" | "deepseek-account")
        && matches!(cfg.voice_architecture.as_str(), "layered" | "asr_worker_tts");
    let unavailable = || {
        let message = if require_gpt {
            "Check ChatGPT sign-in and model selection."
        } else {
            "DSH did not confirm the DeepSeek model. Check the provider and credentials."
        };
        api_err(StatusCode::SERVICE_UNAVAILABLE, message)
    };
    if !dsh.status(vec![]).await.console_ready {
        return if require_gpt { Err(unavailable()) } else { Ok(()) };
    }
    let body = if cfg.voice_architecture == "layered" || cfg.voice_architecture == "asr_worker_tts" {
        // The loopback base-provider routes only declare off/low/high; an undeclared level would
        // make DSH reject the whole model switch and silently keep the previous provider.
        let effort = if cfg.worker_reasoning_effort == "max"
            && crate::omni_realtime::brain_upstream(cfg, &cfg.worker_provider).is_some()
        {
            "high"
        } else {
            cfg.worker_reasoning_effort.as_str()
        };
        json!({
            "provider": cfg.worker_provider,
            "model": cfg.worker_model,
            "reasoningEffort": effort
        })
    } else {
        json!({
            "provider": "ohmybeni-omni",
            "model": cfg.model
        })
    };
    let bytes = serde_json::to_vec(&body).unwrap_or_default();
    let reply = dsh.proxy_console(Method::POST, "model", None, bytes).await;
    if require_gpt || require_deepseek {
        let (status, _, raw) = reply.map_err(|_| unavailable())?;
        if !confirms_worker_model(status, &raw, &cfg.worker_provider, &cfg.worker_model) {
            return Err(unavailable());
        }
    }
    Ok(())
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
            "仅 debug 角色可修改语音合成与实时语音配置",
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
    let mailbox_cfg_changed =
        patch.mailbox_ttl_secs.is_some() || patch.mailbox_idle_coalesce_ms.is_some();
    let pending = st
        .omni
        .prepare_config_update(patch)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    if arch_or_model_changed {
        sync_dsh_model_for_cfg(&st.dsh, pending.candidate()).await?;
    }
    let mut updated = match pending.commit().await {
        Ok(updated) => updated,
        Err(err) => {
            // The console may have switched before local publication failed.
            if arch_or_model_changed {
                let _ = sync_dsh_model_for_cfg(&st.dsh, &st.omni.snapshot_config().await).await;
            }
            return Err(api_err(StatusCode::INTERNAL_SERVER_ERROR, err));
        }
    };
    updated.kws = Some(st.core.kws.status(&updated.robot_name, &updated.wake_words));
    st.core.audio.set_volume_pct(updated.speaker_volume);
    st.core
        .audio
        .set_use_system_tts(updated.tts_provider == "system");
    st.core
        .audio
        .set_use_system_asr(updated.asr_provider == "system");
    if needs_prewarm {
        st.omni.spawn_prewarm();
    }
    if mailbox_cfg_changed {
        sync_dsh_mailbox_for_cfg(&st.dsh, &st.omni.snapshot_config().await).await;
    }
    Ok(Json(json!({ "ok": true, "data": updated })))
}

#[derive(Deserialize, Default)]
struct GatekeeperConfigPatch {
    gatekeeper_enabled: Option<bool>,
    gatekeeper_backend: Option<String>,
    gatekeeper_model: Option<String>,
    gatekeeper_timeout_ms: Option<u64>,
    gatekeeper_window_secs: Option<u64>,
    gemini_api_key: Option<String>,
    mailbox_ttl_secs: Option<u64>,
    mailbox_idle_coalesce_ms: Option<u64>,
}

async fn get_voice_gatekeeper(State(st): State<Arc<AppState>>) -> Json<Value> {
    let cfg = st.omni.snapshot_config().await;
    let snap = st.core.gatekeeper.snapshot(&cfg).await;
    let mailbox = fetch_dsh_mailbox_status(&st.dsh, &cfg).await;
    let mut data = serde_json::to_value(snap).unwrap_or_else(|_| json!({}));
    if let Some(obj) = data.as_object_mut() {
        obj.insert("mailbox".into(), mailbox);
    }
    Json(json!({ "ok": true, "data": data }))
}

async fn post_voice_gatekeeper_config(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(patch): Json<GatekeeperConfigPatch>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role != ClientRole::Debug {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "仅 debug 角色可修改听觉守门员与信箱配置",
        ));
    }
    let sync_mailbox =
        patch.mailbox_ttl_secs.is_some() || patch.mailbox_idle_coalesce_ms.is_some();
    st.omni
        .update_config(OmniConfigPatch {
            gatekeeper_enabled: patch.gatekeeper_enabled,
            gatekeeper_backend: patch.gatekeeper_backend,
            gatekeeper_model: patch.gatekeeper_model,
            gatekeeper_timeout_ms: patch.gatekeeper_timeout_ms,
            gatekeeper_window_secs: patch.gatekeeper_window_secs,
            gemini_api_key: patch.gemini_api_key,
            mailbox_ttl_secs: patch.mailbox_ttl_secs,
            mailbox_idle_coalesce_ms: patch.mailbox_idle_coalesce_ms,
            ..Default::default()
        })
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    if sync_mailbox {
        let cfg = st.omni.snapshot_config().await;
        sync_dsh_mailbox_for_cfg(&st.dsh, &cfg).await;
    }
    Ok(get_voice_gatekeeper(State(st)).await)
}

async fn post_voice_gatekeeper_clear(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role != ClientRole::Debug {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "仅 debug 角色可清空听觉守门员记录",
        ));
    }
    st.core.gatekeeper.clear_history().await;
    Ok(get_voice_gatekeeper(State(st)).await)
}

async fn get_voice_mailbox(State(st): State<Arc<AppState>>) -> Json<Value> {
    let cfg = st.omni.snapshot_config().await;
    let mailbox = fetch_dsh_mailbox_status(&st.dsh, &cfg).await;
    Json(json!({ "ok": true, "data": mailbox }))
}

#[derive(Deserialize, Default)]
struct AuditionBody {
    provider: Option<String>,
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
        .unwrap_or("你好呀，我是班尼，以后就用这个声音跟你聊天。");

    let provider_opt = req
        .provider
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let voice_opt = req
        .voice
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let synthesized = st
        .omni
        .synthesize_provider_tts(sample_text, provider_opt, voice_opt)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;

    let sess_opt = st.core.current_session().await;
    match synthesized {
        SynthesizedTts::Pcm24k { bytes, label } => {
            if let Some(sess) = sess_opt {
                let ok = st
                    .core
                    .audio
                    .play_pcm24k_bytes(&sess, &bytes, sample_text, &label)
                    .await
                    .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
                return Ok(Json(json!({
                    "ok": true,
                    "data": {
                        "completed": ok,
                        "voice": voice_opt.unwrap_or(""),
                        "provider": label,
                        "offline": false
                    }
                })));
            }
            let wav_b64 = base64::engine::general_purpose::STANDARD.encode(encode_pcm24k_le_wav(&bytes));
            Ok(Json(json!({
                "ok": true,
                "data": {
                    "completed": true,
                    "voice": voice_opt.unwrap_or(""),
                    "provider": label,
                    "offline": true,
                    "audio_wav_base64": wav_b64
                }
            })))
        }
        SynthesizedTts::Pcm48k { samples, label } => {
            if let Some(sess) = sess_opt {
                let epoch = st.core.audio.epoch();
                let ok = st
                    .core
                    .audio
                    .play_pcm48k_at(&sess, &samples, sample_text, &label, None, epoch)
                    .await
                    .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
                return Ok(Json(json!({
                    "ok": true,
                    "data": {
                        "completed": ok,
                        "voice": voice_opt.unwrap_or(""),
                        "provider": label,
                        "offline": false
                    }
                })));
            }
            let wav_b64 = base64::engine::general_purpose::STANDARD.encode(encode_pcm16_wav(&samples, 48_000));
            Ok(Json(json!({
                "ok": true,
                "data": {
                    "completed": true,
                    "voice": voice_opt.unwrap_or(""),
                    "provider": label,
                    "offline": true,
                    "audio_wav_base64": wav_b64
                }
            })))
        }
        SynthesizedTts::UseSystem { voice_hint } => {
            let (samples, label) = st
                .core
                .audio
                .synthesize_system_only(sample_text, voice_hint.as_deref())
                .await
                .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
            if let Some(sess) = sess_opt {
                let epoch = st.core.audio.epoch();
                let ok = st
                    .core
                    .audio
                    .play_pcm48k_at(&sess, &samples, sample_text, &label, None, epoch)
                    .await
                    .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
                return Ok(Json(json!({
                    "ok": true,
                    "data": {
                        "completed": ok,
                        "voice": voice_hint.unwrap_or_default(),
                        "provider": label,
                        "offline": false
                    }
                })));
            }
            let wav_b64 = base64::engine::general_purpose::STANDARD.encode(encode_pcm16_wav(&samples, 48_000));
            Ok(Json(json!({
                "ok": true,
                "data": {
                    "completed": true,
                    "voice": voice_hint.unwrap_or_default(),
                    "provider": label,
                    "offline": true,
                    "audio_wav_base64": wav_b64
                }
            })))
        }
    }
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

async fn post_brain_chat_completions(
    State(st): State<Arc<AppState>>,
    AxumPath(route): AxumPath<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    st.omni.clone().handle_brain_proxy(route, headers, body).await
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

async fn get_streaming_status(State(st): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({ "ok": true, "data": st.streaming.status().await }))
}

async fn get_streaming_config(State(st): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({ "ok": true, "data": st.streaming.config().await }))
}

async fn post_streaming_config(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(patch): Json<StreamingConfigPatch>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role == ClientRole::ChildSurface {
        return Err(api_err(StatusCode::FORBIDDEN, "ChildSurface cannot modify streaming config"));
    }
    let snap = st
        .streaming
        .update_config(patch)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "data": snap })))
}

async fn get_streaming_models(State(st): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({ "ok": true, "data": st.streaming.list_models().await }))
}

#[derive(Deserialize)]
struct StreamingStartBody {
    goal: String,
    #[serde(default)]
    mode: Option<StreamingMode>,
    #[serde(default)]
    context: Option<String>,
    #[serde(default)]
    source: Option<String>,
}

async fn post_streaming_start(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<StreamingStartBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role == ClientRole::ChildSurface {
        return Err(api_err(StatusCode::FORBIDDEN, "ChildSurface cannot start streaming task"));
    }
    let snap = st
        .streaming
        .start_task(
            body.goal,
            body.mode.unwrap_or_default(),
            body.context,
            body.source.as_deref().unwrap_or("ui"),
        )
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "data": snap })))
}

#[derive(Deserialize)]
struct StreamingTellBody {
    message: String,
    #[serde(default)]
    replace_goal: bool,
}

async fn post_streaming_tell(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<StreamingTellBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role == ClientRole::ChildSurface {
        return Err(api_err(StatusCode::FORBIDDEN, "ChildSurface cannot send streaming guidance"));
    }
    let snap = st
        .streaming
        .tell_task(body.message, body.replace_goal)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "data": snap })))
}

#[derive(Deserialize, Default)]
struct StreamingStopBody {
    #[serde(default)]
    reason: Option<String>,
}

async fn post_streaming_stop(
    State(st): State<Arc<AppState>>,
    body: Option<Json<StreamingStopBody>>,
) -> Json<Value> {
    let reason = body
        .and_then(|b| b.0.reason)
        .unwrap_or_else(|| "用户停止流式任务".into());
    let snap = st.streaming.stop_task(&reason, true).await;
    Json(json!({ "ok": true, "data": snap }))
}

async fn post_streaming_resume(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role == ClientRole::ChildSurface {
        return Err(api_err(StatusCode::FORBIDDEN, "ChildSurface cannot resume streaming task"));
    }
    let snap = st
        .streaming
        .resume_task()
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "data": snap })))
}

async fn post_streaming_clear(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role == ClientRole::ChildSurface {
        return Err(api_err(StatusCode::FORBIDDEN, "ChildSurface cannot clear streaming history"));
    }
    let snap = st.streaming.clear_history().await;
    Ok(Json(json!({ "ok": true, "data": snap })))
}

#[derive(Deserialize)]
struct StreamingChatBody {
    message: String,
    #[serde(default)]
    speaker: Option<String>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    replace_goal: bool,
}

async fn post_streaming_chat(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<StreamingChatBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role == ClientRole::ChildSurface {
        return Err(api_err(StatusCode::FORBIDDEN, "ChildSurface cannot send streaming chat"));
    }
    let snap = st
        .streaming
        .handle_user_message(
            body.message,
            body.speaker,
            body.source.as_deref().unwrap_or("ui"),
            body.replace_goal,
        )
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "data": snap })))
}

async fn get_streaming_context(State(st): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({ "ok": true, "data": st.streaming.context_snapshot().await }))
}

async fn get_streaming_frame(
    State(st): State<Arc<AppState>>,
    AxumPath(id): AxumPath<u64>,
) -> Response {
    match st.streaming.get_frame(id).await {
        Some(bytes) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "image/jpeg")
            .header(header::CACHE_CONTROL, "private, max-age=300")
            .body(Body::from(bytes.as_ref().clone()))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(Deserialize)]
struct MockFrameBody {
    jpeg_base64: String,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
}

async fn post_streaming_mock_frame(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<MockFrameBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let role = resolve_role(&headers, &st.core).await?;
    if role != ClientRole::Debug {
        return Err(api_err(StatusCode::FORBIDDEN, "Debug role required"));
    }
    let allow = st.mock_robot.lock().await.is_some()
        || std::env::var("BENI_ALLOW_MOCK_FRAME").is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    if !allow {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "仅在 mock 模式或 BENI_ALLOW_MOCK_FRAME=1 下允许注入测试帧",
        ));
    }
    let cleaned = body
        .jpeg_base64
        .trim()
        .strip_prefix("data:image/jpeg;base64,")
        .unwrap_or(body.jpeg_base64.trim());
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(cleaned)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("Invalid base64 JPEG: {e}")))?;
    st.core
        .video_decoder
        .inject_decoded_jpeg(beni_transport::VideoTrackKind::Main, bytes, body.width, body.height)
        .await;
    Ok(Json(json!({ "ok": true })))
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
    let stream_init = json!({ "type": "streaming", "data": st.streaming.status().await }).to_string();
    if socket.send(Message::Text(stream_init.into())).await.is_err() {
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
mod static_cache_tests {
    use super::*;

    #[test]
    fn html_shell_is_never_cached_and_hashed_assets_are_immutable() {
        let ok = StatusCode::OK;
        let html = Some("text/html");
        for path in ["/", "/index.html", "/some/spa/route", "/assets/index-0ld.js"] {
            assert_eq!(static_cache_control(path, ok, html), Some(CACHE_CONTROL_HTML), "{path}");
        }
        assert_eq!(static_cache_control("/", ok, Some("Text/HTML; charset=utf-8")), Some(CACHE_CONTROL_HTML));
        assert_eq!(
            static_cache_control("/assets/index-a1b2c3.js", ok, Some("text/javascript")),
            Some(CACHE_CONTROL_HASHED_ASSET)
        );
        assert_eq!(
            static_cache_control("/assets/index-a1b2c3.css", ok, Some("text/css")),
            Some(CACHE_CONTROL_HASHED_ASSET)
        );
        assert_eq!(static_cache_control("/favicon.svg", ok, Some("image/svg+xml")), Some(CACHE_CONTROL_REVALIDATE));
        // Conditional revalidation of a pre-upgrade cache entry must rewrite its freshness too.
        let not_modified = StatusCode::NOT_MODIFIED;
        assert_eq!(static_cache_control("/", not_modified, None), Some(CACHE_CONTROL_HTML));
        assert_eq!(static_cache_control("/index.html", not_modified, None), Some(CACHE_CONTROL_HTML));
        assert_eq!(static_cache_control("/assets/a-1.js", not_modified, None), Some(CACHE_CONTROL_HASHED_ASSET));
        assert_eq!(static_cache_control("/models/beni.glb", not_modified, None), Some(CACHE_CONTROL_REVALIDATE));
        assert_eq!(static_cache_control("/", StatusCode::INTERNAL_SERVER_ERROR, html), None);
    }

    #[tokio::test]
    async fn static_site_serves_cache_control_headers() {
        let root = std::env::temp_dir().join(format!("beni-static-cache-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("assets")).unwrap();
        std::fs::write(root.join("index.html"), "<!doctype html><title>beni</title>").unwrap();
        std::fs::write(root.join("assets/index-a1b2c3.js"), "console.log(1)").unwrap();
        std::fs::write(root.join("favicon.svg"), "<svg xmlns=\"http://www.w3.org/2000/svg\"/>").unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, static_site_router(root.clone())).await.unwrap();
        });

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let cache_control = |path: &'static str| {
            let (client, base) = (client.clone(), base.clone());
            async move {
                let res = client.get(format!("{base}{path}")).send().await.unwrap();
                assert!(res.status().is_success(), "{path}: {}", res.status());
                res.headers()
                    .get(header::CACHE_CONTROL)
                    .map(|v| v.to_str().unwrap().to_owned())
            }
        };
        for path in ["/", "/index.html", "/deep/spa/route", "/assets/index-0ld-hash.js"] {
            assert_eq!(cache_control(path).await.as_deref(), Some(CACHE_CONTROL_HTML), "{path}");
        }
        assert_eq!(
            cache_control("/assets/index-a1b2c3.js").await.as_deref(),
            Some(CACHE_CONTROL_HASHED_ASSET)
        );
        assert_eq!(cache_control("/favicon.svg").await.as_deref(), Some(CACHE_CONTROL_REVALIDATE));
        server.abort();
    }
}

#[cfg(test)]
mod account_tests {
    use super::*;

    #[test]
    fn switching_workers_requires_the_requested_provider_and_model() {
        let exact = br#"{"model":{"provider":"deepseek-official","model":"deepseek-flash"}}"#;
        let stale = br#"{"model":{"provider":"openai","model":"gpt-6.3-astra"}}"#;
        let accepted = |status, body: &[u8]| {
            confirms_worker_model(status, body, "deepseek-official", "deepseek-flash")
        };
        assert!(accepted(StatusCode::OK, exact));
        assert!(!accepted(StatusCode::CONFLICT, exact));
        assert!(!accepted(StatusCode::OK, stale));
        assert!(!accepted(StatusCode::OK, b"{}"));
        assert!(!accepted(StatusCode::OK, b"invalid"));
        assert!(!confirms_worker_model(StatusCode::OK, exact, "deepseek-account", "deepseek-flash"));
        assert!(!confirms_worker_model(StatusCode::OK, exact, "deepseek-official", "deepseek-v4-pro"));
    }

    #[test]
    fn account_linking_requires_the_local_dashboard() {
        let here = Some("127.0.0.1:12345".parse().unwrap());
        let lan = Some("192.168.1.2:12345".parse().unwrap());
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, "localhost:8765".parse().unwrap());
        assert!(!local_account_request(here, &headers));
        headers.insert("x-beni-role", "debug".parse().unwrap());
        assert!(local_account_request(here, &headers));
        headers.insert(header::ORIGIN, "http://localhost:8765".parse().unwrap());
        assert!(local_account_request(here, &headers));
        assert!(!local_account_request(None, &headers));
        assert!(!local_account_request(lan, &headers));
        headers.insert(header::ORIGIN, "https://other.example".parse().unwrap());
        assert!(!local_account_request(here, &headers));
        headers.insert(header::HOST, "other.example".parse().unwrap());
        assert!(!local_account_request(here, &headers));
    }
}

#[cfg(test)]
mod aec_transcript_tests {
    use super::{echoes, parse_speech_stop_utterance, SpeechStopMatch};
    #[test]
    fn normalized_span_similarity() {
        assert!(echoes("Beni，灯打开了！", "刚刚 BENI 灯打开了。"));
        assert!(echoes("故事里的小兔子", "今天的故事里有小兔子和大黄狗"));
        assert!(!echoes("请等一下", "接下来我给你讲个故事"));
        // Short barge-in commands (<=3 chars) must NOT be swallowed as echo inside a long Beni reply!
        assert!(!echoes("等一下", "好的，等一下我给你讲个恐龙故事。"));
        assert!(!echoes("停下", "你可以让我停下来休息一会儿。"));
        assert!(echoes("好了", "好了。"));
        assert!(!echoes("", "hello"));
    }

    #[test]
    fn ordinary_words_and_quotations_do_not_cancel_audio_or_motion() {
        for text in [
            "stopwatch", "stop and smell the roses", "stop by the store", "what does stop mean?", "don't stop",
            "the bus stop", "stop talking about clocks", "停车场在哪里", "别讲了这个词是什么意思",
            "可以了", "行了", "前面是急停按钮", "Why did Beni stop?", "她说班尼别说了",
        ] {
            assert_eq!(parse_speech_stop_utterance(text, &[], true), SpeechStopMatch::None, "{text}");
            assert!(super::motion_stop_command(text, &["Beni".into()]).is_none(), "{text}");
        }
        assert_eq!(parse_speech_stop_utterance("Please stop talking, Tell me a joke", &[], true),
            SpeechStopMatch::StopAndCommand("Tell me a joke".into()));
        assert!(crate::core::BeniCore::is_real_fast_stop_utterance("Beni, please stop!"));
        assert!(crate::core::BeniCore::is_real_fast_stop_utterance("班尼快停下！"));
        assert_eq!(super::motion_stop_command("Hey Milo, stop right now!", &["Milo".into()]), Some("stop right now"));
        assert!(crate::core::BeniCore::is_real_fast_stop_utterance("stop, stop!"));
        assert!(crate::core::BeniCore::is_real_fast_stop_utterance("前面有墙，停下！"));
    }

    #[test]
    fn parses_speech_stop_without_breaking_motion_fast_stop() {
        let wakes = vec!["Beni".into(), "班尼".into()];
        assert_eq!(
            parse_speech_stop_utterance("别讲了。", &wakes, true),
            SpeechStopMatch::StopOnly
        );
        assert_eq!(
            parse_speech_stop_utterance("班尼，别说了", &wakes, false),
            SpeechStopMatch::StopOnly
        );
        assert_eq!(
            parse_speech_stop_utterance("别讲了，帮我站起来看看前面", &wakes, true),
            SpeechStopMatch::StopAndCommand("帮我站起来看看前面".into())
        );
        // "停一下" is speech-stop ONLY while speaking & stationary
        assert_eq!(
            parse_speech_stop_utterance("停一下", &wakes, true),
            SpeechStopMatch::StopOnly
        );
        assert_eq!(
            parse_speech_stop_utterance("停一下", &wakes, false),
            SpeechStopMatch::None
        );
        // "停下" / "停止" / "停" / "stop" while speaking & stationary -> stops speech ONLY (never PAUSED lock!)
        assert_eq!(
            parse_speech_stop_utterance("停下", &wakes, true),
            SpeechStopMatch::StopOnly
        );
        assert_eq!(
            parse_speech_stop_utterance("停止", &wakes, true),
            SpeechStopMatch::StopOnly
        );
        assert_eq!(
            parse_speech_stop_utterance("停", &wakes, true),
            SpeechStopMatch::StopOnly
        );
        assert_eq!(
            parse_speech_stop_utterance("stop", &wakes, true),
            SpeechStopMatch::StopOnly
        );
        assert_eq!(
            parse_speech_stop_utterance("Beni，停下，站起来看看", &wakes, true),
            SpeechStopMatch::StopAndCommand("站起来看看".into())
        );
        // When moving or NOT speaking, "停下" / "stop" MUST fall through to motion fast-stop (PAUSED)
        assert_eq!(
            parse_speech_stop_utterance("停下", &wakes, false),
            SpeechStopMatch::None
        );
        assert_eq!(
            parse_speech_stop_utterance("stop", &wakes, false),
            SpeechStopMatch::None
        );
        // Explicit emergency/motion stops ("别动" / "急停" / "别走" / "住手" / "freeze" / "halt")
        // MUST NEVER be intercepted as speech-only stop, even while speaking & stationary!
        assert_eq!(
            parse_speech_stop_utterance("别动", &wakes, true),
            SpeechStopMatch::None
        );
        assert_eq!(
            parse_speech_stop_utterance("急停", &wakes, true),
            SpeechStopMatch::None
        );
        assert_eq!(
            parse_speech_stop_utterance("别走", &wakes, true),
            SpeechStopMatch::None
        );
        assert_eq!(
            parse_speech_stop_utterance("freeze", &wakes, true),
            SpeechStopMatch::None
        );
    }
}
