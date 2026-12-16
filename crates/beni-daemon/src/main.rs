//! OhMyBeni Cross-Platform Rust Daemon & Day-1 Hardware Bring-up CLI (`beni-daemon`).

#[cfg(has_macos_cli_asr)]
mod macos_cli_asr;

use anyhow::{Context, Result};
use beni_daemon::{
    audio::{generate_sine_tone_pcm, AudioEngine, TtsConfig},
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
use beni_transport::{BeniClientSession, BeniCredentials, ConnectOptions};
use clap::{Parser, Subcommand};
use serde_json::json;
use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use tracing::info;

#[derive(Parser)]
#[command(name = "beni-daemon", version, about = "OhMyBeni Rust Robot Daemon, Day-1 Probe & M2 Mock Robot")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Run persistent Beni daemon (Web Dashboard HTTP/WS + ClawSpine BodyProtocol 2.1 UDS).
    Daemon {
        /// Auto-spawn an embedded M2 wire-level Mock Beni robot and connect on startup.
        #[arg(long)]
        mock: bool,
        /// Path to real Beni SDK pairing JSON (optional; can also connect via Dashboard later).
        #[arg(long)]
        credentials: Option<PathBuf>,
        /// HTTP bind address (default 0.0.0.0 so iPhone/iPad on the same LAN can access the mobile Web App directly; pass 127.0.0.1 for loopback-only).
        #[arg(long, default_value = "0.0.0.0")]
        host: String,
        /// HTTP/WS port for Dashboard & REST API.
        #[arg(long, default_value_t = 8765)]
        port: u16,
        /// Unix Domain Socket path for ClawSpine BodyProtocol 2.1.
        #[arg(long)]
        uds: Option<PathBuf>,
        /// Disable companion mode hard safety caps (NOT recommended around children).
        #[arg(long)]
        no_companion: bool,
        /// Directory containing built Dashboard static files (`apps/dashboard/dist`).
        #[arg(long, default_value = "apps/dashboard/dist")]
        static_dir: PathBuf,
        /// Loadable localization module (`wheel_eskf`, `wheel_kinematic`, `external`, or `none`).
        #[arg(long, default_value = "wheel_eskf")]
        odom: String,
        /// Auto-start a managed DeepSeek Harness (DSH) Web UI process on daemon startup.
        #[arg(long)]
        dsh: bool,
        /// DSH profile name for managed launch (default `ohmybeni`).
        #[arg(long, default_value = "ohmybeni")]
        dsh_profile: String,
        /// Loopback HTTP port for managed DSH Web UI (default `8890`).
        #[arg(long, default_value_t = 8890)]
        dsh_port: u16,
        /// External DSH Web URL to embed directly (skips managed process spawn).
        #[arg(long)]
        dsh_url: Option<String>,
        /// Explicit path to `dsh` CLI binary (optional; auto-detected by default).
        #[arg(long)]
        dsh_bin: Option<PathBuf>,
        /// Auto-start the embedded Pure-Rust ROS 2 DDS Bridge on daemon startup.
        #[arg(long)]
        ros2: bool,
        /// Override ROS_DOMAIN_ID for the embedded ROS 2 bridge.
        #[arg(long)]
        ros2_domain_id: Option<u16>,
    },
    /// Day-1 Hardware Bring-up Probe (executes G1-G7 non-motion verification & 15s topic sniffer).
    Probe {
        /// Path to real Beni SDK pairing JSON (or pass --mock to self-test against M2 mock).
        #[arg(long)]
        credentials: Option<PathBuf>,
        /// Run probe against an ephemeral local M2 mock robot.
        #[arg(long)]
        mock: bool,
        /// Duration (seconds) to sniff `device/**` telemetry and discover undocumented keys.
        #[arg(long, default_value_t = 10)]
        sniff_secs: u64,
        /// Also run G7 speaker voice test ("说人话" + 1 kHz tone + SFX 0/1).
        #[arg(long)]
        test_voice: bool,
        /// Path to save JSON probe report.
        #[arg(long, default_value = "captures/day1-probe-report.json")]
        out: PathBuf,
    },
    /// Run a standalone wire-level M2 Mock Beni Robot on TCP (TLS 1.3 PSK + Zenoh + WebRTC).
    Mock {
        #[arg(long, default_value = "127.0.0.1")]
        bind: Ipv4Addr,
        #[arg(long, default_value_t = 1024)]
        port: u16,
        /// Write ephemeral pairing credentials JSON for another client to consume.
        #[arg(long, default_value = "captures/mock-credentials.json")]
        write_creds: PathBuf,
    },
}

fn default_uds_path() -> PathBuf {
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "user".into());
    #[cfg(windows)]
    {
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
        PathBuf::from(format!(r"\\.\pipe\ohmybeni-{safe_user}-beni"))
    }
    #[cfg(not(windows))]
    {
        PathBuf::from(format!("/tmp/ohmybeni-{user}/beni.sock"))
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,beni_daemon=debug,beni_transport=info,str0m=warn,zenoh=warn".into()),
        )
        .init();

    let cli = Cli::parse();
    match cli.command {
        Commands::Daemon {
            mock,
            credentials,
            host,
            port,
            uds,
            no_companion,
            static_dir,
            odom,
            dsh,
            dsh_profile,
            dsh_port,
            dsh_url,
            dsh_bin,
            ros2,
            ros2_domain_id,
        } => {
            let mut cfg = DaemonConfig::default();
            cfg.companion_mode = !no_companion;
            cfg.odom_module = odom;
            cfg.bind_host = host.clone();
            cfg.bind_port = port;
            let debug_token = cfg.debug_token.clone();
            let core = BeniCore::new(cfg);

            let uds_path = uds.unwrap_or_else(default_uds_path);
            let _uds_srv = RunningUdsServer::start(core.clone(), &uds_path).await?;

            let repo_root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let internal_host = if host == "0.0.0.0" || host == "::" || host == "[::]" {
                "127.0.0.1"
            } else {
                host.as_str()
            };
            let daemon_http_url = format!("http://{internal_host}:{port}");
            let omni_manager = OmniRealtimeManager::load(repo_root.join("secrets/bailian_realtime.json"));
            core.attach_omni(omni_manager.clone()).await;
            #[cfg(has_macos_cli_asr)]
            macos_cli_asr::attach(&core, omni_manager.clone()).await;
            let voiceprint_manager = VoiceprintManager::load(repo_root.join("secrets/voiceprints.json"));
            let fmrag_manager = FmragManager::load(repo_root.join("secrets/fmrag_config.json"));

            let ros2_manager = Ros2Manager::load(
                repo_root.join("secrets/ros2_config.json"),
                daemon_http_url.clone(),
                debug_token,
            );
            if let Some(did) = ros2_domain_id {
                let _ = ros2_manager.set_runtime_domain_id(did).await;
            }

            let dsh_manager = DshManager::new(DshInitialConfig {
                dsh_bin,
                profile: dsh_profile,
                port: dsh_port,
                external_url: dsh_url,
                uds_path: uds_path.clone(),
                daemon_http_url,
                repo_root,
                omni_bridge_token: omni_manager.bridge_token().to_string(),
            });
            if dsh {
                let mgr = dsh_manager.clone();
                let core_for_dsh = core.clone();
                tokio::spawn(async move {
                    let clients = core_for_dsh.list_uds_clients().await;
                    if let Err(e) = mgr.start(None, clients).await {
                        tracing::warn!("Auto-starting DeepSeek Harness failed ({e:#}); Dashboard remains available");
                    }
                });
            }

            let credentials_path = credentials
                .clone()
                .unwrap_or_else(|| PathBuf::from("secrets/beni_pairing.json"));

            let mut embedded_mock = None;
            if mock {
                let m = RunningMockRobot::spawn(Ipv4Addr::LOCALHOST, 0).await?;
                let c = m.credentials.clone();
                core.connect(c).await?;
                embedded_mock = Some(m);
            } else if let Some(path) = credentials {
                match BeniCredentials::from_file(&path) {
                    Ok(c) => {
                        if let Err(e) = core.connect(c).await {
                            tracing::warn!(
                                "Initial connection to real Beni using {} failed ({e:#}); Dashboard remains available for live Settings & reconnect",
                                path.display()
                            );
                        }
                    }
                    Err(e) => {
                        tracing::warn!(
                            "Could not load credentials from {} ({e:#}); Dashboard remains available for live Settings",
                            path.display()
                        );
                    }
                }
            }

            let dsh_for_shutdown = dsh_manager.clone();
            let ros2_for_boot = ros2_manager.clone();
            let ros2_for_shutdown = ros2_manager.clone();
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
            let addr: SocketAddr = format!("{host}:{port}").parse()?;
            let listener = tokio::net::TcpListener::bind(addr).await?;
            let actual_port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
            app_state.core.config.write().await.bind_port = actual_port;
            let app = build_router(app_state, Some(static_dir));
            let net_info = build_server_network_info(&host, actual_port);
            println!("\n{}\n", format_startup_banner(&net_info, &uds_path));
            info!(
                "OhMyBeni Dashboard & Mobile Web App listening on http://{addr} (Local: {}, LAN: {})",
                net_info.local_url,
                net_info.primary_lan_url.as_deref().unwrap_or("disabled")
            );
            info!("ClawSpine BodyProtocol 2.1 UDS at {}", uds_path.display());
            if ros2 || ros2_for_boot.should_auto_start().await {
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    if let Err(e) = ros2_for_boot.start(None).await {
                        tracing::warn!("Auto-starting ROS 2 DDS bridge failed ({e:#}); Dashboard remains available");
                    }
                });
            }
            axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
                .with_graceful_shutdown(async move {
                    shutdown_signal().await;
                    info!("Shutting down beni-daemon...");
                    ros2_for_shutdown.stop().await;
                    dsh_for_shutdown.shutdown().await;
                })
                .await?;
            Ok(())
        }
        Commands::Probe {
            credentials,
            mock,
            sniff_secs,
            test_voice,
            out,
        } => run_probe(credentials, mock, sniff_secs, test_voice, out).await,
        Commands::Mock {
            bind,
            port,
            write_creds,
        } => {
            let mock = RunningMockRobot::spawn(bind, port).await?;
            if let Some(p) = write_creds.parent() {
                tokio::fs::create_dir_all(p).await?;
            }
            tokio::fs::write(&write_creds, serde_json::to_string_pretty(&mock.credentials)?).await?;
            info!(
                "Standalone Mock Beni listening on {} — credentials written to {}",
                mock.tcp_addr,
                write_creds.display()
            );
            let _ = shutdown_signal().await;
            mock.stop();
            Ok(())
        }
    }
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                if let Some(ref mut s) = sigterm {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

async fn run_probe(
    credentials: Option<PathBuf>,
    mock: bool,
    sniff_secs: u64,
    test_voice: bool,
    out: PathBuf,
) -> Result<()> {
    let mut mock_guard = None;
    let creds = if mock {
        let m = RunningMockRobot::spawn(Ipv4Addr::LOCALHOST, 0).await?;
        let c = m.credentials.clone();
        mock_guard = Some(m);
        c
    } else {
        let p = credentials.context("Pass --credentials <pairing.json> or --mock")?;
        BeniCredentials::from_file(p)?
    };

    println!("=== OhMyBeni Day-1 Hardware Bring-up Probe ===");
    println!("Target: {}:{}", creds.local_ip, creds.port);

    let opts = ConnectOptions {
        enable_stereo: true,
        ..Default::default()
    };
    let sess = BeniClientSession::connect(&creds, opts).await?;
    let tl = sess.timeline.read().await.clone();
    println!("G1-G5 Handshake PASSED! Session ID: {:?}", tl.session_id_hex);
    for st in &tl.stages {
        println!("  - {:?}: {}ms ({})", st.stage, st.elapsed_ms, st.detail);
    }

    // G5b: Safe read-only RPCs
    let t_ping = Instant::now();
    let ping = sess
        .call_rpc(
            "/cmd/common/ping_req",
            &json!({ "ping_data": "hex:4F4D4200000000000000000000000001" }),
            None,
        )
        .await?;
    println!("  - ping_req RTT: {}ms -> {:?}", t_ping.elapsed().as_millis(), ping.data);

    let ver = sess.call_rpc("/cmd/common/get_version_req", &json!({}), None).await?;
    println!("  - get_version_rsp: {:?}", ver.data);

    let sn = sess.call_rpc("/cmd/robot/sn_req", &json!({ "sn_type": 0 }), None).await?;
    println!("  - sn_rsp: {:?}", sn.data);

    // G6: Wildcard `device/**` sniffer
    println!("Sniffing `device/**` telemetry for {sniff_secs}s...");
    let mut rx = sess.subscribe_inbound();
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut undocumented: BTreeMap<String, u64> = BTreeMap::new();
    let mut sample_values: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    let deadline = Instant::now() + Duration::from_secs(sniff_secs);

    while Instant::now() < deadline {
        let rem = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(rem, rx.recv()).await {
            Ok(Ok(pkt)) => {
                *counts.entry(pkt.key.clone()).or_insert(0) += 1;
                if pkt.decoded.is_none() && pkt.decode_error.is_none() {
                    *undocumented.entry(pkt.key.clone()).or_insert(0) += 1;
                } else if let Some(d) = pkt.decoded {
                    sample_values
                        .entry(pkt.key)
                        .or_insert(serde_json::Value::Object(d.data));
                }
            }
            _ => break,
        }
    }

    println!("Observed {} unique `device/**` keys ({} undocumented):", counts.len(), undocumented.len());
    for (k, c) in &counts {
        println!("  - {k}: {c} pkts");
    }

    // G7: Optional Voice "说人话" check
    let mut voice_report = json!(null);
    if test_voice {
        println!("Running G7 Voice Calibration (`op_req(0)` -> 1 kHz tone -> SFX -> Chinese TTS -> `op_req(1)`)...");
        let audio = AudioEngine::new(TtsConfig::default());
        let open_ms = audio.ensure_call_open(&sess).await?;
        let pcm = generate_sine_tone_pcm(1000.0, 1000, 0.45);
        let ok_tone = audio.play_pcm(&sess, &pcm, "Probe 1kHz Tone", None).await?;
        let (spoken, ok_tts) = audio
            .speak_text(&sess, "你好，我是班尼，首日联调语音测试通过。", None)
            .await?;
        let sfx = sess
            .call_rpc("/cmd/speaker/play_cmd", &json!({ "sound_effect_id": 1 }), None)
            .await
            .ok()
            .map(|r| r.data);
        audio.close_call(Some(&sess)).await;
        voice_report = json!({
            "op_req_open_ms": open_ms,
            "tone_1khz_ok": ok_tone,
            "tts_ok": ok_tts,
            "spoken": spoken,
            "sfx1": sfx,
            "audio_status": audio.status().await,
        });
        println!("G7 Voice Result: {voice_report}");
    }

    let report = json!({
        "timestamp_utc": chrono::Utc::now().to_rfc3339(),
        "mock": mock,
        "timeline": tl,
        "version": ver.data,
        "sn": sn.data,
        "observed_counts": counts,
        "undocumented_keys": undocumented,
        "sample_values": sample_values,
        "voice_report": voice_report,
    });

    if let Some(p) = out.parent() {
        tokio::fs::create_dir_all(p).await?;
    }
    tokio::fs::write(&out, serde_json::to_string_pretty(&report)?).await?;
    println!("Probe report saved to {}", out.display());

    sess.close().await;
    if let Some(m) = mock_guard {
        m.stop();
    }
    Ok(())
}
