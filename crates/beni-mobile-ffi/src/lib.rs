//! C ABI Dynamic Framework Bridge (`BeniMobile.xcframework`) embedding the slim
//! `beni-daemon` runtime directly inside the native iOS (iPhone & iPad) App.
//!
//! Built as a dynamic library (`cdylib`) so Rust's OpenSSL 3 (TLS 1.3 External PSK for Beni)
//! is completely symbol-isolated from `NodeMobile.framework`'s embedded OpenSSL via Mach-O
//! two-level namespaces.

#![allow(clippy::missing_safety_doc)]

use anyhow::{anyhow, Result};
use beni_daemon::{
    audio::{SystemAsrProvider, SystemTtsProvider},
    core::{BeniCore, DaemonConfig},
    dsh::{DshInitialConfig, DshManager},
    http_api::{build_router, AppState},
    omni_realtime::{ConversationLanguage, OmniRealtimeManager},
    ros2::Ros2Manager,
    streaming::StreamingManager,
    uds_server::RunningUdsServer,
    video::ExternalH265Sink,
    voiceprint::VoiceprintManager,
};
use beni_protocol::ClientRole;
use beni_transport::VideoTrackKind;
use serde_json::json;
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, Once};
use std::time::Duration;
use tokio::sync::{oneshot, Mutex as AsyncMutex};
use tracing::{info, warn};

static TRACING_INIT: Once = Once::new();

pub type BeniH265Callback = Option<
    unsafe extern "C" fn(
        ctx: *mut c_void,
        camera: *const c_char,
        data: *const u8,
        len: usize,
        ts_ms: u64,
    ),
>;

pub type BeniSystemTtsCallback = Option<
    unsafe extern "C" fn(
        ctx: *mut c_void,
        req_id: u64,
        text: *const c_char,
        voice: *const c_char,
    ),
>;

pub type BeniLocalizedTtsCallback = unsafe extern "C" fn(
    ctx: *mut c_void,
    req_id: u64,
    text: *const c_char,
    voice: *const c_char,
    locale: *const c_char,
);

pub type BeniSystemAsrCallback = Option<
    unsafe extern "C" fn(
        ctx: *mut c_void,
        req_id: u64,
        pcm16k_le: *const u8,
        len: usize,
    ),
>;

pub type BeniLogCallback = Option<unsafe extern "C" fn(ctx: *mut c_void, line: *const c_char)>;

#[repr(C)]
pub struct BeniMobileConfig {
    pub data_dir: *const c_char,
    pub static_dir: *const c_char,
    pub uds_path: *const c_char,
    pub listen_port: u16,
    pub companion_mode: bool,
    pub enable_system_tts: bool,
    pub enable_system_asr: bool,
    pub callback_ctx: *mut c_void,
    pub on_h265: BeniH265Callback,
    pub on_tts: BeniSystemTtsCallback,
    pub on_asr: BeniSystemAsrCallback,
    pub on_log: BeniLogCallback,
}

type PendingTtsMap = Arc<StdMutex<HashMap<u64, oneshot::Sender<Result<Vec<i16>>>>>>;
type PendingAsrMap = Arc<StdMutex<HashMap<u64, oneshot::Sender<Result<String>>>>>;

struct FfiH265Sink {
    ctx_addr: usize,
    cb: unsafe extern "C" fn(*mut c_void, *const c_char, *const u8, usize, u64),
}

impl ExternalH265Sink for FfiH265Sink {
    fn on_h265_access_unit(&self, kind: VideoTrackKind, annex_b: &[u8]) {
        let cam_ptr: *const c_char = match kind {
            VideoTrackKind::Main => c"main".as_ptr(),
            VideoTrackKind::Stereo => c"stereo".as_ptr(),
        };
        let ts_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        unsafe {
            (self.cb)(
                self.ctx_addr as *mut c_void,
                cam_ptr,
                annex_b.as_ptr(),
                annex_b.len(),
                ts_ms,
            );
        }
    }
}

#[derive(Clone, Copy)]
enum TtsCallback {
    Legacy(unsafe extern "C" fn(*mut c_void, u64, *const c_char, *const c_char)),
    Localized(BeniLocalizedTtsCallback),
}

struct FfiSystemTts {
    ctx_addr: usize,
    cb: TtsCallback,
    next_id: AtomicU64,
    pending: PendingTtsMap,
}

impl SystemTtsProvider for FfiSystemTts {
    fn label(&self) -> &str {
        #[cfg(target_os = "macos")]
        {
            "macos-avspeech"
        }
        #[cfg(not(target_os = "macos"))]
        {
            "ios-avspeech"
        }
    }

    fn synthesize_pcm48k<'a>(
        &'a self,
        text: &'a str,
        voice: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<i16>>> + Send + 'a>> {
        self.synthesize_pcm48k_in_language(text, voice, None)
    }

    fn synthesize_pcm48k_in_language<'a>(
        &'a self,
        text: &'a str,
        voice: Option<&'a str>,
        language: Option<ConversationLanguage>,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<i16>>> + Send + 'a>> {
        Box::pin(async move {
            let req_id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let (tx, rx) = oneshot::channel();
            if let Ok(mut map) = self.pending.lock() {
                map.insert(req_id, tx);
            }
            let c_text = CString::new(text.replace('\0', " "))
                .unwrap_or_else(|_| CString::new("").unwrap());
            let c_voice = voice
                .map(|v| CString::new(v.replace('\0', "")).ok())
                .flatten();
            let voice_ptr = c_voice
                .as_ref()
                .map(|v| v.as_ptr())
                .unwrap_or(std::ptr::null());
            let ctx = self.ctx_addr as *mut c_void;
            unsafe {
                match self.cb {
                    TtsCallback::Legacy(cb) => cb(ctx, req_id, c_text.as_ptr(), voice_ptr),
                    TtsCallback::Localized(cb) => {
                        let locale = language.map_or(std::ptr::null(), speech_locale);
                        cb(ctx, req_id, c_text.as_ptr(), voice_ptr, locale);
                    }
                }
            }
            match tokio::time::timeout(Duration::from_secs(25), rx).await {
                Ok(Ok(res)) => res,
                Ok(Err(_)) => Err(anyhow!("iOS AVSpeechSynthesizer request cancelled")),
                Err(_) => {
                    if let Ok(mut map) = self.pending.lock() {
                        map.remove(&req_id);
                    }
                    Err(anyhow!("iOS AVSpeechSynthesizer synthesis timed out after 25s"))
                }
            }
        })
    }
}

struct FfiSystemAsr {
    ctx_addr: usize,
    cb: unsafe extern "C" fn(*mut c_void, u64, *const u8, usize),
    next_id: AtomicU64,
    pending: PendingAsrMap,
}

impl SystemAsrProvider for FfiSystemAsr {
    fn label(&self) -> &str {
        #[cfg(target_os = "macos")]
        {
            "macos-speech"
        }
        #[cfg(not(target_os = "macos"))]
        {
            "ios-speech"
        }
    }

    fn transcribe_pcm16k<'a>(
        &'a self,
        pcm16k_le: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<String>> + Send + 'a>> {
        Box::pin(async move {
            let req_id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let (tx, rx) = oneshot::channel();
            if let Ok(mut map) = self.pending.lock() {
                map.insert(req_id, tx);
            }
            unsafe {
                (self.cb)(
                    self.ctx_addr as *mut c_void,
                    req_id,
                    pcm16k_le.as_ptr(),
                    pcm16k_le.len(),
                );
            }
            match tokio::time::timeout(Duration::from_secs(25), rx).await {
                Ok(Ok(res)) => res,
                Ok(Err(_)) => Err(anyhow!("iOS system ASR request cancelled")),
                Err(_) => {
                    if let Ok(mut map) = self.pending.lock() {
                        map.remove(&req_id);
                    }
                    Err(anyhow!("iOS system ASR timed out after 25s"))
                }
            }
        })
    }
}

pub struct BeniMobileHandle {
    runtime: tokio::runtime::Runtime,
    http_port: u16,
    uds_path: PathBuf,
    core: Arc<BeniCore>,
    dsh: Arc<DshManager>,
    omni: Arc<OmniRealtimeManager>,
    ros2: Arc<Ros2Manager>,
    streaming: Arc<StreamingManager>,
    pending_tts: PendingTtsMap,
    pending_asr: PendingAsrMap,
    shutdown_tx: StdMutex<Option<oneshot::Sender<()>>>,
    _uds_server: Option<RunningUdsServer>,
}

fn c_str_opt(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(ptr) }
        .to_str()
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn write_error(error_out: *mut *mut c_char, msg: &str) {
    if error_out.is_null() {
        return;
    }
    let clean = msg.replace('\0', " ");
    if let Ok(cs) = CString::new(clean) {
        unsafe {
            *error_out = cs.into_raw();
        }
    }
}

fn emit_log(cb: BeniLogCallback, ctx: *mut c_void, msg: &str) {
    if let Some(f) = cb {
        if let Ok(cs) = CString::new(msg.replace('\0', " ")) {
            unsafe { f(ctx, cs.as_ptr()) };
        }
    }
}

fn init_tracing() {
    TRACING_INIT.call_once(|| {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| "info,beni_daemon=info,beni_transport=info,str0m=warn,zenoh=warn".into()),
            )
            .with_ansi(false)
            .try_init();
    });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn beni_mobile_start(
    cfg: *const BeniMobileConfig,
    error_out: *mut *mut c_char,
) -> *mut BeniMobileHandle {
    unsafe { beni_mobile_start_ex(cfg, false, false, error_out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn beni_mobile_start_ex(
    cfg: *const BeniMobileConfig,
    bind_lan: bool,
    auto_start_ros2: bool,
    error_out: *mut *mut c_char,
) -> *mut BeniMobileHandle {
    unsafe { beni_mobile_start_with_tts_locale(cfg, bind_lan, auto_start_ros2, None, error_out) }
}

// Keep the original config layout and callbacks usable by existing hosts.
// Warmup can synthesize both languages before the caller has a daemon handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beni_mobile_start_with_tts_locale(
    cfg: *const BeniMobileConfig,
    bind_lan: bool,
    auto_start_ros2: bool,
    localized_tts: Option<BeniLocalizedTtsCallback>,
    error_out: *mut *mut c_char,
) -> *mut BeniMobileHandle {
    init_tracing();

    if cfg.is_null() {
        write_error(error_out, "BeniMobileConfig pointer is NULL");
        return std::ptr::null_mut();
    }
    let cfg = unsafe { &*cfg };

    let Some(data_dir_str) = c_str_opt(cfg.data_dir) else {
        write_error(error_out, "BeniMobileConfig.data_dir is required");
        return std::ptr::null_mut();
    };
    let data_dir = PathBuf::from(&data_dir_str);
    if let Err(e) = std::fs::create_dir_all(data_dir.join("secrets")) {
        write_error(
            error_out,
            &format!("Failed to create sandbox secrets directory: {e}"),
        );
        return std::ptr::null_mut();
    }

    let static_dir = c_str_opt(cfg.static_dir).map(PathBuf::from);
    let uds_path = c_str_opt(cfg.uds_path)
        .map(PathBuf::from)
        .unwrap_or_else(|| data_dir.join("beni.sock"));

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .thread_name("beni-mobile")
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            write_error(error_out, &format!("Failed to create Tokio runtime: {e}"));
            return std::ptr::null_mut();
        }
    };

    let ctx_addr = cfg.callback_ctx as usize;
    let on_h265 = cfg.on_h265;
    let on_tts = localized_tts
        .map(TtsCallback::Localized)
        .or_else(|| cfg.on_tts.map(TtsCallback::Legacy));
    let on_asr = cfg.on_asr;
    let on_log = cfg.on_log;
    let listen_port = cfg.listen_port;
    let bind_host = if bind_lan { "0.0.0.0" } else { "127.0.0.1" };
    let companion_mode = cfg.companion_mode;
    let enable_system_tts = cfg.enable_system_tts;
    let enable_system_asr = cfg.enable_system_asr;

    let pending_tts: PendingTtsMap = Arc::new(StdMutex::new(HashMap::new()));
    let pending_asr: PendingAsrMap = Arc::new(StdMutex::new(HashMap::new()));
    let pending_tts_boot = pending_tts.clone();
    let pending_asr_boot = pending_asr.clone();

    let boot_res = runtime.block_on(async move {
        let mut daemon_cfg = DaemonConfig::for_data_dir(&data_dir);
        daemon_cfg.companion_mode = companion_mode;
        daemon_cfg.bind_host = bind_host.into();
        daemon_cfg.bind_port = listen_port;

        // Bind TCP first so ephemeral port (0) resolves immediately.
        let addr: SocketAddr = format!("{bind_host}:{listen_port}").parse()?;
        let listener = tokio::net::TcpListener::bind(addr).await?;
        let actual_port = listener.local_addr()?.port();
        daemon_cfg.bind_port = actual_port;

        let core = BeniCore::new(daemon_cfg);

        if let Some(h265_cb) = on_h265 {
            core.video_decoder
                .set_external_sink(Some(Arc::new(FfiH265Sink {
                    ctx_addr,
                    cb: h265_cb,
                })))
                .await;
        }
        if let Some(tts_cb) = on_tts {
            core.audio
                .attach_system_tts(Some(Arc::new(FfiSystemTts {
                    ctx_addr,
                    cb: tts_cb,
                    next_id: AtomicU64::new(1),
                    pending: pending_tts_boot,
                })))
                .await;
            core.audio.set_use_system_tts(enable_system_tts);
        }
        if let Some(asr_cb) = on_asr {
            core.audio
                .attach_system_asr(Some(Arc::new(FfiSystemAsr {
                    ctx_addr,
                    cb: asr_cb,
                    next_id: AtomicU64::new(1),
                    pending: pending_asr_boot,
                })))
                .await;
            core.audio.set_use_system_asr(enable_system_asr);
        }

        let uds_server = RunningUdsServer::start(core.clone(), &uds_path).await?;
        let daemon_http_url = format!("http://127.0.0.1:{actual_port}");

        let omni_path = data_dir.join("secrets/bailian_realtime.json");
        let omni_persisted = omni_path.exists();
        let omni = OmniRealtimeManager::load(&omni_path);
        core.attach_omni(omni.clone()).await;
        if !omni_persisted && on_tts.is_some() && enable_system_tts {
            let _ = omni
                .update_config(beni_daemon::omni_realtime::OmniConfigPatch {
                    tts_provider: Some("system".into()),
                    ..Default::default()
                })
                .await;
            core.audio.set_use_system_tts(true);
        }
        if !omni_persisted && on_asr.is_some() && enable_system_asr {
            let _ = omni
                .update_config(beni_daemon::omni_realtime::OmniConfigPatch {
                    asr_provider: Some("system".into()),
                    ..Default::default()
                })
                .await;
            core.audio.set_use_system_asr(true);
        }

        let ros2_cfg_path = data_dir.join("secrets/ros2_config.json");
        let ros2_cfg_exists = ros2_cfg_path.exists();
        let ros2 = Ros2Manager::load(ros2_cfg_path, daemon_http_url.clone(), None);

        let dsh_profile = if cfg!(target_os = "macos") {
            "ohmybeni-macos"
        } else {
            "ohmybeni-ios"
        };
        let dsh = DshManager::new(DshInitialConfig {
            dsh_bin: None,
            profile: dsh_profile.into(),
            port: 0,
            external_url: None,
            uds_path: uds_path.clone(),
            daemon_http_url: daemon_http_url.clone(),
            repo_root: data_dir.clone(),
            omni_bridge_token: omni.bridge_token().to_string(),
        });

        let credentials_path = data_dir.join("secrets/beni_pairing.json");
        let auto_connect_creds_path = credentials_path.clone();
        let voiceprint = VoiceprintManager::load(data_dir.join("secrets/voiceprints.json"));
        let streaming = StreamingManager::load(
            data_dir.join("secrets/streaming_config.json"),
            core.clone(),
            omni.clone(),
            dsh.clone(),
        );
        let app_state = Arc::new(AppState {
            core: core.clone(),
            mock_robot: AsyncMutex::new(None),
            credentials_path,
            dsh: dsh.clone(),
            omni: omni.clone(),
            ros2: ros2.clone(),
            voiceprint,
            streaming: streaming.clone(),
        });

        let router = build_router(app_state, static_dir);
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

        tokio::spawn(async move {
            let serve_res = axum::serve(listener, router)
                .with_graceful_shutdown(async move {
                    let _ = shutdown_rx.await;
                })
                .await;
            if let Err(e) = serve_res {
                warn!("Embedded Axum server exited with error: {e:#}");
            }
        });

        if auto_connect_creds_path.exists() {
            let auto_core = core.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(250)).await;
                if auto_core.current_session().await.is_some() {
                    return;
                }
                match beni_transport::BeniCredentials::from_file(&auto_connect_creds_path) {
                    Ok(creds) => {
                        let target = format!("{}:{}", creds.local_ip, creds.port);
                        info!(target = %target, "Auto-connecting to saved Beni credentials on startup");
                        match auto_core.connect(creds).await {
                            Ok(_) => {
                                info!(target = %target, "Startup auto-connect succeeded; enabling main preview");
                                tokio::time::sleep(Duration::from_millis(200)).await;
                                if let Err(e) = auto_core.set_preview(1, true, 1).await {
                                    warn!("Startup auto-preview request failed ({e:#}); user can enable preview manually");
                                }
                            }
                            Err(e) => {
                                warn!(
                                    target = %target,
                                    "Startup auto-connect failed ({e:#}); Dashboard remains available for manual connect"
                                );
                            }
                        }
                    }
                    Err(e) => {
                        warn!(
                            path = %auto_connect_creds_path.display(),
                            "Could not load saved credentials for startup auto-connect ({e:#})"
                        );
                    }
                }
            });
        }

        #[cfg(feature = "ros2")]
        {
            if auto_start_ros2 && !ros2_cfg_exists {
                ros2.set_default_auto_start(true).await;
            }
            let should_boot_ros2 = if auto_start_ros2 {
                // On macOS default-on: start automatically on first launch unless user explicitly saved auto_start=false.
                !ros2_cfg_exists || ros2.should_auto_start().await
            } else {
                ros2.should_auto_start().await
            };
            if should_boot_ros2 {
                let ros2_boot = ros2.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(180)).await;
                    if let Err(e) = ros2_boot.start(None).await {
                        warn!("Auto-starting ROS 2 DDS bridge failed ({e:#}); Dashboard remains available");
                    }
                });
            }
        }
        #[cfg(not(feature = "ros2"))]
        {
            let _ = (auto_start_ros2, ros2_cfg_exists);
        }

        info!(
            bind = bind_host,
            port = actual_port,
            uds = %uds_path.display(),
            ros2_compiled = cfg!(feature = "ros2"),
            "BeniMobile embedded daemon started"
        );

        Ok::<_, anyhow::Error>((
            actual_port,
            uds_path,
            core,
            dsh,
            omni,
            ros2,
            streaming,
            shutdown_tx,
            uds_server,
        ))
    });

    match boot_res {
        Ok((http_port, uds_path, core, dsh, omni, ros2, streaming, shutdown_tx, uds_server)) => {
            emit_log(
                on_log,
                cfg.callback_ctx,
                &format!(
                    "[BeniMobile] Started HTTP on {bind_host}:{http_port}, UDS at {}",
                    uds_path.display()
                ),
            );
            Box::into_raw(Box::new(BeniMobileHandle {
                runtime,
                http_port,
                uds_path,
                core,
                dsh,
                omni,
                ros2,
                streaming,
                pending_tts,
                pending_asr,
                shutdown_tx: StdMutex::new(Some(shutdown_tx)),
                _uds_server: Some(uds_server),
            }))
        }
        Err(e) => {
            let msg = format!("{e:#}");
            emit_log(on_log, cfg.callback_ctx, &format!("[BeniMobile] Boot error: {msg}"));
            write_error(error_out, &msg);
            std::ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn beni_mobile_http_port(handle: *const BeniMobileHandle) -> u16 {
    if handle.is_null() {
        return 0;
    }
    unsafe { (*handle).http_port }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn beni_mobile_dsh_env_json(handle: *const BeniMobileHandle) -> *mut c_char {
    if handle.is_null() {
        return std::ptr::null_mut();
    }
    let h = unsafe { &*handle };
    let console_token = h.runtime.block_on(h.dsh.console_token());
    let payload = json!({
        "http_url": format!("http://127.0.0.1:{}", h.http_port),
        "uds_path": h.uds_path.display().to_string(),
        "console_token": console_token,
        "omni_bridge_token": h.omni.bridge_token(),
    });
    match CString::new(payload.to_string()) {
        Ok(cs) => cs.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn beni_mobile_speech_locale(handle: *const BeniMobileHandle) -> *const c_char {
    let Some(h) = (unsafe { handle.as_ref() }) else { return c"zh-CN".as_ptr() };
    // Native speech callbacks can run on a worker of this multi-threaded runtime.
    let language = tokio::task::block_in_place(|| h.runtime.block_on(h.omni.conversation_language()));
    speech_locale(language)
}

fn speech_locale(language: ConversationLanguage) -> *const c_char {
    match language {
        ConversationLanguage::En => c"en-US".as_ptr(),
        ConversationLanguage::Zh => c"zh-CN".as_ptr(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn beni_mobile_asr_hints_json(handle: *const BeniMobileHandle) -> *mut c_char {
    if handle.is_null() {
        return std::ptr::null_mut();
    }
    let h = unsafe { &*handle };
    let hints = h.core.try_asr_hotwords();
    let payload = serde_json::to_string(&hints).unwrap_or_else(|_| "[]".into());
    match CString::new(payload) {
        Ok(cs) => cs.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn beni_mobile_push_decoded_jpeg(
    handle: *const BeniMobileHandle,
    camera: *const c_char,
    jpeg_data: *const u8,
    jpeg_len: usize,
    width: u32,
    height: u32,
    _ts_ms: u64,
) {
    if handle.is_null() || jpeg_data.is_null() || jpeg_len == 0 {
        return;
    }
    let h = unsafe { &*handle };
    let cam = c_str_opt(camera).unwrap_or_else(|| "main".into());
    let kind = if cam == "stereo" {
        VideoTrackKind::Stereo
    } else {
        VideoTrackKind::Main
    };
    let bytes = unsafe { std::slice::from_raw_parts(jpeg_data, jpeg_len) }.to_vec();
    let video = h.core.video_decoder.clone();
    let w = (width > 0).then_some(width);
    let h_px = (height > 0).then_some(height);
    h.runtime.spawn(async move {
        video.inject_decoded_jpeg(kind, bytes, w, h_px).await;
    });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn beni_mobile_get_video_encode_params(
    handle: *const BeniMobileHandle,
    jpeg_quality_out: *mut u8,
    target_fps_out: *mut u8,
) {
    let (q, fps) = if handle.is_null() {
        (90u8, 30u8)
    } else {
        let h = unsafe { &*handle };
        h.core.video_decoder.encode_params()
    };
    if !jpeg_quality_out.is_null() {
        unsafe { *jpeg_quality_out = q };
    }
    if !target_fps_out.is_null() {
        unsafe { *target_fps_out = fps };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn beni_mobile_complete_tts(
    handle: *const BeniMobileHandle,
    req_id: u64,
    pcm48k_samples: *const i16,
    sample_count: usize,
    error_msg: *const c_char,
) {
    if handle.is_null() {
        return;
    }
    let h = unsafe { &*handle };
    let tx = h
        .pending_tts
        .lock()
        .ok()
        .and_then(|mut map| map.remove(&req_id));
    let Some(tx) = tx else {
        return;
    };
    if let Some(err) = c_str_opt(error_msg) {
        let _ = tx.send(Err(anyhow!(err)));
        return;
    }
    if pcm48k_samples.is_null() || sample_count == 0 {
        let _ = tx.send(Err(anyhow!("iOS AVSpeechSynthesizer returned empty PCM")));
        return;
    }
    let samples = unsafe { std::slice::from_raw_parts(pcm48k_samples, sample_count) }.to_vec();
    let _ = tx.send(Ok(samples));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn beni_mobile_complete_asr(
    handle: *const BeniMobileHandle,
    req_id: u64,
    transcript: *const c_char,
    error_msg: *const c_char,
) {
    if handle.is_null() {
        return;
    }
    let h = unsafe { &*handle };
    let tx = h
        .pending_asr
        .lock()
        .ok()
        .and_then(|mut map| map.remove(&req_id));
    let Some(tx) = tx else {
        return;
    };
    if let Some(err) = c_str_opt(error_msg) {
        let _ = tx.send(Err(anyhow!(err)));
        return;
    }
    let text = if transcript.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(transcript) }
            .to_string_lossy()
            .trim()
            .to_string()
    };
    let _ = tx.send(Ok(text));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn beni_mobile_register_embedded_dsh(
    handle: *const BeniMobileHandle,
    console_url: *const c_char,
    console_token: *const c_char,
    version: *const c_char,
) -> bool {
    if handle.is_null() {
        return false;
    }
    let Some(url) = c_str_opt(console_url) else {
        return false;
    };
    let tok = c_str_opt(console_token);
    let ver = c_str_opt(version);
    let h = unsafe { &*handle };
    h.runtime
        .block_on(h.dsh.register_embedded_console(url, tok, None, ver))
        .is_ok()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn beni_mobile_on_lifecycle(handle: *const BeniMobileHandle, state: u32) {
    if handle.is_null() {
        return;
    }
    let h = unsafe { &*handle };
    let core = h.core.clone();
    match state {
        // 0 = App returned to foreground/active: request a fresh H.265 IDR keyframe on active video tracks
        //     so VideoToolbox immediately recovers after iOS background invalidation (-12903).
        0 => {
            h.runtime.spawn(async move {
                let _ = core.request_video_keyframe(None).await;
            });
        }
        // 1 = App entered background: immediately zero manual drive sticks and stop active streaming
        1 => {
            let streaming = h.streaming.clone();
            h.runtime.spawn(async move {
                streaming.stop_task("app_background", true).await;
                let _ = core
                    .set_manual_intent(ClientRole::Debug, 0.0, 0.0, 0.0, 0.0)
                    .await;
            });
        }
        // 3 = Explicit native E-Stop
        3 => {
            h.runtime.spawn(async move {
                let source = if cfg!(target_os = "macos") {
                    "macos-native"
                } else {
                    "ios-native"
                };
                let _ = core
                    .emergency_stop(source, "App lifecycle safety E-Stop")
                    .await;
            });
        }
        _ => {}
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn beni_mobile_set_system_voice_prefs(
    handle: *const BeniMobileHandle,
    use_system_tts: bool,
    use_system_asr: bool,
) {
    if handle.is_null() {
        return;
    }
    let h = unsafe { &*handle };
    h.core.audio.set_use_system_tts(use_system_tts);
    h.core.audio.set_use_system_asr(use_system_asr);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn beni_mobile_stop(handle: *mut BeniMobileHandle) {
    if handle.is_null() {
        return;
    }
    let mut boxed = unsafe { Box::from_raw(handle) };
    if let Ok(mut guard) = boxed.shutdown_tx.lock() {
        if let Some(tx) = guard.take() {
            let _ = tx.send(());
        }
    }
    let core = boxed.core.clone();
    let dsh = boxed.dsh.clone();
    let ros2 = boxed.ros2.clone();
    boxed.runtime.block_on(async move {
        core.disconnect().await;
        ros2.stop().await;
        dsh.shutdown().await;
    });
    boxed._uds_server = None;
    let _ = std::fs::remove_file(&boxed.uds_path);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn beni_mobile_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        unsafe {
            let _ = CString::from_raw(ptr);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    struct TestCtx {
        handle_ptr: StdMutex<usize>,
        tts_locales: tokio::sync::mpsc::UnboundedSender<(String, Option<String>)>,
        asr_called: AtomicBool,
    }

    unsafe extern "C" fn mock_tts_cb(
        ctx: *mut c_void,
        req_id: u64,
        text: *const c_char,
        voice: *const c_char,
    ) {
        unsafe { mock_localized_tts_cb(ctx, req_id, text, voice, std::ptr::null()) };
    }

    unsafe extern "C" fn mock_localized_tts_cb(
        ctx: *mut c_void,
        req_id: u64,
        text: *const c_char,
        _voice: *const c_char,
        locale: *const c_char,
    ) {
        let tc = unsafe { &*(ctx as *const TestCtx) };
        let _ = tc.tts_locales.send((c_str_opt(text).unwrap_or_default(), c_str_opt(locale)));
        let h = *tc.handle_ptr.lock().unwrap() as *const BeniMobileHandle;
        let samples = vec![0i16; 960];
        unsafe {
            beni_mobile_complete_tts(h, req_id, samples.as_ptr(), samples.len(), std::ptr::null());
        }
    }

    unsafe extern "C" fn mock_asr_cb(
        ctx: *mut c_void,
        req_id: u64,
        _pcm: *const u8,
        _len: usize,
    ) {
        let tc = unsafe { &*(ctx as *const TestCtx) };
        tc.asr_called.store(true, Ordering::SeqCst);
        let h = *tc.handle_ptr.lock().unwrap() as *const BeniMobileHandle;
        let txt = CString::new("你好班尼").unwrap();
        unsafe {
            beni_mobile_complete_asr(h, req_id, txt.as_ptr(), std::ptr::null());
        }
    }

    #[test]
    fn boots_embedded_daemon_and_bridges_system_voice_video_and_dsh() {
        check_embedded_bridge(false);
    }

    #[test]
    fn native_receipt_warmup_uses_both_locales_without_switching_the_dashboard() {
        check_embedded_bridge(true);
    }

    fn check_embedded_bridge(localized: bool) {
        let short_id = &uuid::Uuid::new_v4().simple().to_string()[..8];
        let tmp = PathBuf::from(format!("/tmp/beni-mob-{short_id}"));
        std::fs::create_dir_all(&tmp).unwrap();
        let uds = tmp.join("beni.sock");

        let c_data = CString::new(tmp.to_string_lossy().as_ref()).unwrap();
        let c_uds = CString::new(uds.to_string_lossy().as_ref()).unwrap();
        let (tts_locales, mut calls) = tokio::sync::mpsc::unbounded_channel();
        let ctx = Box::new(TestCtx {
            handle_ptr: StdMutex::new(0),
            tts_locales,
            asr_called: AtomicBool::new(false),
        });
        let ctx_ptr = &*ctx as *const TestCtx as *mut c_void;

        let cfg = BeniMobileConfig {
            data_dir: c_data.as_ptr(),
            static_dir: std::ptr::null(),
            uds_path: c_uds.as_ptr(),
            listen_port: 0,
            companion_mode: true,
            enable_system_tts: true,
            enable_system_asr: true,
            callback_ctx: ctx_ptr,
            on_h265: None,
            on_tts: Some(mock_tts_cb),
            on_asr: Some(mock_asr_cb),
            on_log: None,
        };

        let mut err_ptr: *mut c_char = std::ptr::null_mut();
        let handle = if localized {
            unsafe {
                beni_mobile_start_with_tts_locale(&cfg, false, false, Some(mock_localized_tts_cb), &mut err_ptr)
            }
        } else {
            unsafe { beni_mobile_start(&cfg, &mut err_ptr) }
        };
        if handle.is_null() {
            let err = if !err_ptr.is_null() {
                let s = unsafe { CStr::from_ptr(err_ptr) }.to_string_lossy().to_string();
                unsafe { beni_mobile_free_string(err_ptr) };
                s
            } else {
                "unknown".into()
            };
            panic!("beni_mobile_start failed: {err}");
        }
        assert!(err_ptr.is_null());
        *ctx.handle_ptr.lock().unwrap() = handle as usize;

        let port = unsafe { beni_mobile_http_port(handle) };
        assert!(port > 0);

        let env_ptr = unsafe { beni_mobile_dsh_env_json(handle) };
        assert!(!env_ptr.is_null());
        let env_json: serde_json::Value =
            serde_json::from_str(unsafe { CStr::from_ptr(env_ptr) }.to_str().unwrap()).unwrap();
        unsafe { beni_mobile_free_string(env_ptr) };
        assert_eq!(env_json["http_url"].as_str(), Some(format!("http://127.0.0.1:{port}").as_str()));

        // Register embedded DSH & inject decoded JPEG
        let c_dsh_url = CString::new("http://127.0.0.1:19999").unwrap();
        let c_dsh_ver = CString::new("0.2.2-rc.5-ios").unwrap();
        assert!(unsafe {
            beni_mobile_register_embedded_dsh(handle, c_dsh_url.as_ptr(), std::ptr::null(), c_dsh_ver.as_ptr())
        });

        let fake_jpeg = [0xFFu8, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0xFF, 0xD9];
        unsafe {
            beni_mobile_push_decoded_jpeg(
                handle,
                c"main".as_ptr(),
                fake_jpeg.as_ptr(),
                fake_jpeg.len(),
                640,
                360,
                123456,
            );
        }

        // Verify loopback HTTP + System ASR + System TTS round-trips
        let h_ref = unsafe { &*handle };
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            // The two banks warm concurrently and may start before a handle is available.
            tokio::time::timeout(Duration::from_secs(2), async {
                let (mut heard_en, mut heard_zh) = (false, false);
                while !heard_en || !heard_zh {
                    let (text, locale) = calls.recv().await.unwrap();
                    heard_en |= text.is_ascii();
                    heard_zh |= !text.is_ascii();
                    let expected = if text.is_ascii() { "en-US" } else { "zh-CN" };
                    assert_eq!(locale.as_deref(), localized.then_some(expected), "{text}");
                }
            }).await.unwrap();
            let text = h_ref.core.audio.transcribe_system_asr(&vec![0u8; 3200]).await.unwrap();
            assert_eq!(text, "你好班尼");

            let client = reqwest::Client::new();
            let health: serde_json::Value = client
                .get(format!("http://127.0.0.1:{port}/api/health"))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(health["ok"], true);
            assert_eq!(health["system_tts_available"], true);
            assert_eq!(health["system_asr_available"], true);
            assert_eq!(health["use_system_tts"], true);
            assert_eq!(health["use_system_asr"], true);

            let dsh_st: serde_json::Value = client
                .get(format!("http://127.0.0.1:{port}/api/dsh/status"))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(dsh_st["data"]["mode"], "embedded");
            assert_eq!(dsh_st["data"]["console_ready"], true);

            let snap: serde_json::Value = client
                .get(format!("http://127.0.0.1:{port}/api/video/snapshot?camera=main"))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(snap["data"]["width"], 640);
            assert_eq!(snap["data"]["height"], 360);

            let state_json: serde_json::Value = client
                .get(format!("http://127.0.0.1:{port}/api/state"))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(state_json["data"]["video"]["main_decoded_frames"], 1);
            assert!(state_json["data"]["video"]["last_main_decoded_ms"].as_u64().is_some());

            let kf_res: serde_json::Value = client
                .post(format!("http://127.0.0.1:{port}/api/video/keyframe"))
                .json(&json!({ "camera": "main" }))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(kf_res["ok"], true);
        });
        assert!(ctx.asr_called.load(Ordering::SeqCst));

        unsafe { beni_mobile_stop(handle) };
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[cfg(feature = "ros2")]
    #[test]
    fn boots_macos_lan_and_auto_starts_ros2_dds_bridge() {
        let short_id = &uuid::Uuid::new_v4().simple().to_string()[..8];
        let tmp = PathBuf::from(format!("/tmp/beni-mac-{short_id}"));
        std::fs::create_dir_all(&tmp).unwrap();
        let uds = tmp.join("beni.sock");

        let c_data = CString::new(tmp.to_string_lossy().as_ref()).unwrap();
        let c_uds = CString::new(uds.to_string_lossy().as_ref()).unwrap();

        let cfg = BeniMobileConfig {
            data_dir: c_data.as_ptr(),
            static_dir: std::ptr::null(),
            uds_path: c_uds.as_ptr(),
            listen_port: 0,
            companion_mode: false,
            enable_system_tts: false,
            enable_system_asr: false,
            callback_ctx: std::ptr::null_mut(),
            on_h265: None,
            on_tts: None,
            on_asr: None,
            on_log: None,
        };

        let mut err_ptr: *mut c_char = std::ptr::null_mut();
        let handle = unsafe { beni_mobile_start_ex(&cfg, true, true, &mut err_ptr) };
        assert!(!handle.is_null(), "beni_mobile_start_ex failed");
        assert!(err_ptr.is_null());

        let port = unsafe { beni_mobile_http_port(handle) };
        assert!(port > 0);

        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let client = reqwest::Client::new();
            let mut running = false;
            let mut topic_count = 0usize;
            for _ in 0..25 {
                tokio::time::sleep(Duration::from_millis(120)).await;
                let st: serde_json::Value = client
                    .get(format!("http://127.0.0.1:{port}/api/ros2/status"))
                    .send()
                    .await
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                if st["data"]["state"] == "running" {
                    running = true;
                    topic_count = st["data"]["monitor"]["topics"]
                        .as_array()
                        .map(|a| a.len())
                        .unwrap_or(0);
                    break;
                }
            }
            assert!(running, "ROS 2 DDS bridge did not reach state=running");
            assert!(topic_count >= 25, "expected ROS 2 topic catalog, got {topic_count}");

            let net: serde_json::Value = client
                .get(format!("http://127.0.0.1:{port}/api/server/network"))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(net["data"]["bind_host"], "0.0.0.0");
            assert_eq!(net["data"]["lan_enabled"], true);

            // Verify all Settings switches work cleanly offline on a fresh macOS data_dir (no Bailian/Beni keys)
            let ros2_st: serde_json::Value = client
                .get(format!("http://127.0.0.1:{port}/api/ros2/status"))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(ros2_st["data"]["config"]["auto_start"], true);

            let ros2_patch: serde_json::Value = client
                .post(format!("http://127.0.0.1:{port}/api/ros2/config"))
                .json(&json!({ "publish_camera": false, "publish_stereo_camera": true, "restart_if_running": false }))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(ros2_patch["ok"], true);
            assert_eq!(ros2_patch["data"]["config"]["publish_camera"], false);
            assert_eq!(ros2_patch["data"]["config"]["publish_stereo_camera"], true);

            let safety_res: serde_json::Value = client
                .post(format!("http://127.0.0.1:{port}/api/safety"))
                .json(&json!({ "companion_mode": true, "suppress_onboard_ego": false, "speech_body_sway": false }))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(safety_res["ok"], true);

            let voice_sys: serde_json::Value = client
                .post(format!("http://127.0.0.1:{port}/api/voice/system"))
                .json(&json!({ "use_system_tts": true, "use_system_asr": true }))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(voice_sys["ok"], true);
            assert_eq!(voice_sys["data"]["use_system_tts"], true);
            assert_eq!(voice_sys["data"]["use_system_asr"], true);

            let omni_patch: serde_json::Value = client
                .post(format!("http://127.0.0.1:{port}/api/omni/config"))
                .json(&json!({ "speak_to_beni": false, "mute_while_speaking": false, "voice_architecture": "asr_worker_tts" }))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(omni_patch["ok"], true);
            assert_eq!(omni_patch["data"]["configured"], false);
            assert_eq!(omni_patch["data"]["speak_to_beni"], false);
            assert_eq!(omni_patch["data"]["mute_while_speaking"], false);
            assert_eq!(omni_patch["data"]["voice_architecture"], "asr_worker_tts");
        });

        unsafe { beni_mobile_stop(handle) };
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
