#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("ohmybeni-windows is a Windows-only WebView2 desktop shell.");
}

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    windows_app::run()
}

#[cfg(windows)]
mod windows_app {
    use anyhow::{Context, Result};
    use beni_daemon::{
        core::{BeniCore, DaemonConfig},
        dsh::{DshInitialConfig, DshManager},
        fmrag::FmragManager,
        http_api::{build_router, AppState},
        mock_robot::RunningMockRobot,
        network::{build_server_network_info, format_startup_banner},
        omni_realtime::OmniRealtimeManager,
        ros2::Ros2Manager,
        uds_server::RunningUdsServer,
        voiceprint::VoiceprintManager,
    };
    use beni_transport::BeniCredentials;
    use clap::Parser;
    use serde::{Deserialize, Serialize};
    use serde_json::Value;
    use std::net::{Ipv4Addr, SocketAddr};
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex as StdMutex};
    use std::time::Duration;
    use tao::{
        dpi::LogicalSize,
        event::{Event, WindowEvent},
        event_loop::{ControlFlow, EventLoopBuilder},
        window::{Icon, WindowBuilder},
    };
    use tokio::sync::{oneshot, Mutex};
    use tracing::{info, warn};
    use wry::{WebContext, WebViewBuilder};

    const APP_ICON_RGBA_64: &[u8] = include_bytes!("../assets/icon_64.rgba");

    #[derive(Parser, Debug)]
    #[command(
        name = "OhMyBeni",
        version,
        about = "OhMyBeni Native Windows WebView2 Desktop App"
    )]
    struct Args {
        /// Launch with an embedded wire-level M2 Mock Beni robot connected automatically.
        #[arg(long)]
        mock: bool,
        /// Path to real Beni SDK pairing JSON (optional; can be configured in the 7-page onboarding wizard).
        #[arg(long)]
        credentials: Option<PathBuf>,
        /// HTTP bind address (0.0.0.0 allows LAN QR-code access from iPhone/iPad).
        #[arg(long, default_value = "0.0.0.0")]
        host: String,
        /// Preferred HTTP/WS port (falls back to an ephemeral port if busy).
        #[arg(long, default_value_t = 8765)]
        port: u16,
        /// Optional override for built Dashboard static directory.
        #[arg(long)]
        static_dir: Option<PathBuf>,
        /// Auto-start the embedded Pure-Rust ROS 2 DDS bridge.
        #[arg(long)]
        ros2: bool,
        /// Auto-start managed DeepSeek Harness (DSH) if installed on this PC.
        #[arg(long)]
        dsh: bool,
        /// Disable companion mode speed clamps (NOT recommended around children).
        #[arg(long)]
        no_companion: bool,
        /// Open WebView2 DevTools on launch (for debugging).
        #[arg(long)]
        devtools: bool,
        /// Automated smoke test mode: open window + verify daemon, then auto-close after N seconds.
        #[arg(long, hide = true)]
        smoke_close_secs: Option<u64>,
    }

    #[derive(Debug, Clone, Default, Serialize, Deserialize)]
    struct NativePrefs {
        #[serde(default)]
        onboarding_done: bool,
        #[serde(default)]
        use_system_tts: Option<bool>,
        #[serde(default)]
        use_system_asr: Option<bool>,
        #[serde(default)]
        personal_wake_templates: Vec<Value>,
    }

    #[derive(Debug)]
    enum UserEvent {
        SmokeExit,
    }

    fn local_app_data_dir() -> PathBuf {
        let base = std::env::var("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|_| std::env::temp_dir());
        let dir = base.join("OhMyBeni");
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    fn load_prefs(path: &Path) -> NativePrefs {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    fn save_prefs(path: &Path, prefs: &NativePrefs) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(prefs) {
            let _ = std::fs::write(path, json);
        }
    }

    fn default_windows_pipe() -> PathBuf {
        let user = std::env::var("USERNAME")
            .or_else(|_| std::env::var("USER"))
            .unwrap_or_else(|_| "user".into());
        let safe_user: String = user
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        PathBuf::from(format!(r"\\.\pipe\ohmybeni-{safe_user}-desktop"))
    }

    fn resolve_workspace_paths(static_override: Option<PathBuf>) -> (PathBuf, PathBuf) {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."));
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));

        // Prepend exe_dir to PATH so bundled ffmpeg.exe / DLLs are discovered automatically
        if let Ok(existing_path) = std::env::var("PATH") {
            let joined = format!("{};{existing_path}", exe_dir.display());
            unsafe {
                std::env::set_var("PATH", joined);
            }
        }

        // Resolve repo / app root (contains scripts/bootstrap_ohmybeni_dsh.mjs or dashboard/)
        let mut root_candidates = vec![exe_dir.clone(), cwd.clone()];
        if let Some(p) = exe_dir.parent().and_then(Path::parent) {
            root_candidates.push(p.to_path_buf());
        }
        let repo_root = root_candidates
            .iter()
            .find(|dir| {
                dir.join("scripts/bootstrap_ohmybeni_dsh.mjs").exists()
                    || dir.join("dashboard/index.html").exists()
                    || dir.join("apps/dashboard/dist/index.html").exists()
            })
            .cloned()
            .unwrap_or(cwd.clone());

        if let Some(explicit) = static_override {
            return (repo_root, explicit);
        }

        let static_candidates = [
            exe_dir.join("dashboard"),
            exe_dir.join("apps/dashboard/dist"),
            repo_root.join("dashboard"),
            repo_root.join("apps/dashboard/dist"),
            cwd.join("apps/dashboard/dist"),
        ];
        let static_dir = static_candidates
            .into_iter()
            .find(|p| p.join("index.html").exists())
            .unwrap_or_else(|| repo_root.join("apps/dashboard/dist"));

        (repo_root, static_dir)
    }

    fn build_native_bridge_script(prefs: &NativePrefs, dsh_available: bool) -> String {
        let version = env!("CARGO_PKG_VERSION");
        let onboarding_done = if prefs.onboarding_done { "true" } else { "false" };
        let embedded_dsh = if dsh_available { "true" } else { "false" };
        let templates_json =
            serde_json::to_string(&prefs.personal_wake_templates).unwrap_or_else(|_| "[]".into());

        format!(
            r#"(function() {{
  if (window.__OHMYBENI_NATIVE__) return;
  const post = (payload) => {{
    try {{
      window.ipc?.postMessage(JSON.stringify(payload));
    }} catch (_) {{}}
  }};
  window.__OHMYBENI_NATIVE__ = {{
    platform: "windows",
    appVersion: "{version}",
    osVersion: "Windows",
    hasDeepSeekApiKey: false,
    onboardingDone: {onboarding_done},
    personalWakeTemplates: {templates_json},
    systemTtsVoice: {{
      name: "Windows SAPI",
      identifier: "windows-sapi",
      quality: "standard",
      is_neural: false
    }},
    capabilities: {{
      hardwareVideoDecoder: false,
      nativeAudioCapture: false,
      systemTts: true,
      systemAsr: false,
      embeddedDsh: {embedded_dsh},
      remoteTunnel: false,
      localRos2: true
    }},
    haptic: function(_style) {{}},
    setOrientationLock: function(_mode) {{}},
    setOnboardingDone: function() {{
      this.onboardingDone = true;
      post({{ type: "onboardingDone" }});
    }},
    forgetPersonalWakeTemplates: function(ids) {{
      const list = Array.isArray(ids) ? ids : [];
      if (Array.isArray(this.personalWakeTemplates)) {{
        this.personalWakeTemplates = this.personalWakeTemplates.filter(t => !list.includes(t.id));
      }}
      post({{ type: "forgetPersonalWakeTemplates", ids: list }});
    }},
    setSystemVoicePrefs: function(prefs) {{
      post({{
        type: "setSystemVoicePrefs",
        useSystemTts: typeof prefs?.useSystemTts === "boolean" ? prefs.useSystemTts : null,
        useSystemAsr: typeof prefs?.useSystemAsr === "boolean" ? prefs.useSystemAsr : null
      }});
    }}
  }};
}})();"#,
        )
    }

    pub fn run() -> Result<()> {
        let args = Args::parse();
        let app_data = local_app_data_dir();
        let prefs_path = app_data.join("native_prefs.json");
        let prefs_state = Arc::new(StdMutex::new(load_prefs(&prefs_path)));

        let log_file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(app_data.join("ohmybeni.log"))
            .ok();

        let env_filter = tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| "info,beni_daemon=info,beni_transport=info,str0m=warn,zenoh=warn".into());

        if let Some(file) = log_file {
            let _ = tracing_subscriber::fmt()
                .with_env_filter(env_filter)
                .with_ansi(false)
                .with_writer(StdMutex::new(file))
                .try_init();
        } else {
            let _ = tracing_subscriber::fmt()
                .with_env_filter(env_filter)
                .try_init();
        }

        let (repo_root, static_dir) = resolve_workspace_paths(args.static_dir.clone());
        let secrets_dir = if repo_root.join("secrets").exists() {
            repo_root.join("secrets")
        } else {
            app_data.join("secrets")
        };
        let _ = std::fs::create_dir_all(&secrets_dir);

        info!(
            repo_root = %repo_root.display(),
            static_dir = %static_dir.display(),
            secrets_dir = %secrets_dir.display(),
            mock = args.mock,
            "Booting OhMyBeni Windows Native Desktop App"
        );

        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .context("Failed to create Tokio runtime")?;

        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

        let (actual_port, dsh_available, server_handle) = rt.block_on(async {
            let mut cfg = DaemonConfig::default();
            cfg.companion_mode = !args.no_companion;
            cfg.bind_host = args.host.clone();
            cfg.bind_port = args.port;
            if std::env::var("BENI_RECORD_DIR").ok().filter(|s| !s.trim().is_empty()).is_none() {
                cfg.record_dir = repo_root.join("captures");
            }
            let debug_token = cfg.debug_token.clone();
            let core = BeniCore::new(cfg);

            let uds_path = default_windows_pipe();
            let uds_srv = match RunningUdsServer::start(core.clone(), &uds_path).await {
                Ok(srv) => srv,
                Err(_) => {
                    let unique = PathBuf::from(format!(
                        r"\\.\pipe\ohmybeni-desktop-{}",
                        std::process::id()
                    ));
                    RunningUdsServer::start(core.clone(), &unique).await?
                }
            };
            let active_uds = uds_srv.socket_path.clone();

            // Try preferred port first; fall back to ephemeral port if busy
            let preferred_addr: SocketAddr = format!("{}:{}", args.host, args.port).parse()?;
            let listener = match tokio::net::TcpListener::bind(preferred_addr).await {
                Ok(l) => l,
                Err(e) => {
                    warn!("Preferred bind {preferred_addr} busy ({e}); falling back to ephemeral port");
                    let fallback_addr: SocketAddr = format!("{}:0", args.host).parse()?;
                    tokio::net::TcpListener::bind(fallback_addr).await?
                }
            };
            let actual_port = listener.local_addr()?.port();
            core.config.write().await.bind_port = actual_port;

            let internal_host = if args.host == "0.0.0.0" || args.host == "::" || args.host == "[::]" {
                "127.0.0.1"
            } else {
                args.host.as_str()
            };
            let daemon_http_url = format!("http://{internal_host}:{actual_port}");

            let omni_manager = OmniRealtimeManager::load(secrets_dir.join("bailian_realtime.json"));
            core.attach_omni(omni_manager.clone()).await;
            let voiceprint_manager = VoiceprintManager::load(secrets_dir.join("voiceprints.json"));
            let fmrag_manager = FmragManager::load(secrets_dir.join("fmrag_config.json"));
            let ros2_manager = Ros2Manager::load(
                secrets_dir.join("ros2_config.json"),
                daemon_http_url.clone(),
                debug_token,
            );
            let dsh_manager = DshManager::new(DshInitialConfig {
                dsh_bin: None,
                profile: "ohmybeni".into(),
                port: 8890,
                external_url: None,
                uds_path: active_uds.clone(),
                daemon_http_url,
                repo_root: repo_root.clone(),
                omni_bridge_token: omni_manager.bridge_token().to_string(),
            });
            let dsh_available = dsh_manager.status(Vec::new()).await.dsh_available;

            if args.dsh && dsh_available {
                let mgr = dsh_manager.clone();
                let core_for_dsh = core.clone();
                tokio::spawn(async move {
                    let clients = core_for_dsh.list_uds_clients().await;
                    if let Err(e) = mgr.start(None, clients).await {
                        warn!("Auto-starting DSH failed ({e:#})");
                    }
                });
            }

            let credentials_path = args
                .credentials
                .clone()
                .unwrap_or_else(|| secrets_dir.join("beni_pairing.json"));

            let mut embedded_mock = None;
            if args.mock {
                let m = RunningMockRobot::spawn(Ipv4Addr::LOCALHOST, 0).await?;
                let c = m.credentials.clone();
                core.connect(c).await?;
                embedded_mock = Some(m);
            } else if credentials_path.exists() {
                if let Ok(c) = BeniCredentials::from_file(&credentials_path) {
                    if let Err(e) = core.connect(c).await {
                        warn!("Initial auto-connect to Beni failed ({e:#}); onboarding/settings ready");
                    }
                }
            }

            let ros2_boot = ros2_manager.clone();
            let ros2_stop = ros2_manager.clone();
            let dsh_stop = dsh_manager.clone();
            let core_stop = core.clone();

            let app_state = Arc::new(AppState {
                core,
                mock_robot: Mutex::new(embedded_mock),
                credentials_path,
                dsh: dsh_manager,
                omni: omni_manager,
                ros2: ros2_manager,
                voiceprint: voiceprint_manager,
                fmrag: fmrag_manager,
            });
            let router = build_router(app_state, Some(static_dir.clone()));

            let net_info = build_server_network_info(&args.host, actual_port);
            info!("\n{}", format_startup_banner(&net_info, &active_uds));

            if args.ros2 || ros2_boot.should_auto_start().await {
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    if let Err(e) = ros2_boot.start(None).await {
                        warn!("Auto-starting ROS 2 DDS bridge failed ({e:#})");
                    }
                });
            }

            let server_handle = tokio::spawn(async move {
                let _ = axum::serve(
                    listener,
                    router.into_make_service_with_connect_info::<SocketAddr>(),
                )
                    .with_graceful_shutdown(async move {
                        let _ = shutdown_rx.await;
                        info!("Shutting down embedded OhMyBeni daemon...");
                        let _ = core_stop.stop_slam_recording().await;
                        ros2_stop.stop().await;
                        dsh_stop.shutdown().await;
                        core_stop.disconnect().await;
                        uds_srv.stop();
                    })
                    .await;
            });

            Ok::<_, anyhow::Error>((actual_port, dsh_available, server_handle))
        })?;

        let launch_url = format!("http://127.0.0.1:{actual_port}/");
        info!(url = %launch_url, "Opening native Windows WebView2 cockpit");

        let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
        let proxy = event_loop.create_proxy();

        if let Some(secs) = args.smoke_close_secs {
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(secs));
                let _ = proxy.send_event(UserEvent::SmokeExit);
            });
        }

        let window_icon = Icon::from_rgba(APP_ICON_RGBA_64.to_vec(), 64, 64).ok();
        let title = if args.mock {
            format!("OhMyBeni — MONDO Beni Cockpit (Mock Mode · :{actual_port})")
        } else {
            format!("OhMyBeni — MONDO Beni Cockpit (:{actual_port})")
        };

        let window = WindowBuilder::new()
            .with_title(title)
            .with_inner_size(LogicalSize::new(1400.0, 900.0))
            .with_min_inner_size(LogicalSize::new(960.0, 640.0))
            .with_window_icon(window_icon)
            .build(&event_loop)
            .context("Failed to create Win32 desktop window")?;

        let webview_data_dir = app_data.join("WebView2");
        let _ = std::fs::create_dir_all(&webview_data_dir);
        let mut web_context = WebContext::new(Some(webview_data_dir));

        let init_script = {
            let guard = prefs_state.lock().unwrap();
            build_native_bridge_script(&guard, dsh_available)
        };

        let prefs_for_ipc = prefs_state.clone();
        let prefs_path_for_ipc = prefs_path.clone();

        let _webview = WebViewBuilder::new_with_web_context(&mut web_context)
            .with_url(&launch_url)
            .with_initialization_script(&init_script)
            .with_devtools(args.devtools || cfg!(debug_assertions))
            .with_ipc_handler(move |req| {
                let body = req.body();
                if let Ok(msg) = serde_json::from_str::<Value>(body) {
                    let kind = msg.get("type").and_then(Value::as_str).unwrap_or("");
                    let mut guard = prefs_for_ipc.lock().unwrap();
                    match kind {
                        "onboardingDone" => {
                            guard.onboarding_done = true;
                            save_prefs(&prefs_path_for_ipc, &guard);
                        }
                        "forgetPersonalWakeTemplates" => {
                            if let Some(ids) = msg.get("ids").and_then(Value::as_array) {
                                let remove_ids: Vec<&str> =
                                    ids.iter().filter_map(Value::as_str).collect();
                                guard.personal_wake_templates.retain(|t| {
                                    t.get("id")
                                        .and_then(Value::as_str)
                                        .is_none_or(|id| !remove_ids.contains(&id))
                                });
                                save_prefs(&prefs_path_for_ipc, &guard);
                            }
                        }
                        "setSystemVoicePrefs" => {
                            if let Some(v) = msg.get("useSystemTts").and_then(Value::as_bool) {
                                guard.use_system_tts = Some(v);
                            }
                            if let Some(v) = msg.get("useSystemAsr").and_then(Value::as_bool) {
                                guard.use_system_asr = Some(v);
                            }
                            save_prefs(&prefs_path_for_ipc, &guard);
                        }
                        _ => {}
                    }
                }
            })
            .build(&window)
            .context("Failed to initialize Microsoft Edge WebView2")?;

        let mut shutdown_tx = Some(shutdown_tx);
        let mut server_handle = Some(server_handle);

        event_loop.run(move |event, _, control_flow| {
            *control_flow = ControlFlow::Wait;
            match event {
                Event::WindowEvent {
                    event: WindowEvent::CloseRequested,
                    ..
                }
                | Event::UserEvent(UserEvent::SmokeExit) => {
                    if let Some(tx) = shutdown_tx.take() {
                        let _ = tx.send(());
                    }
                    if let Some(h) = server_handle.take() {
                        let _ = rt.block_on(async {
                            tokio::time::timeout(Duration::from_secs(3), h).await
                        });
                    }
                    *control_flow = ControlFlow::Exit;
                }
                _ => {}
            }
        });
    }
}
