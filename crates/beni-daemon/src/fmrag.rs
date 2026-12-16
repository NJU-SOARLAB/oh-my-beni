//! Managed client & live RGB-D/Odometry streamer for the remote NVIDIA AGX Orin
//! FM-RAG-Fusion spatial memory gateway (`http://<agx-ip>:8780`).
//!
//! Keeps OhMyBeni's Windows/macOS/Linux Rust daemon lightweight while letting the
//! Dashboard UI and ClawSpine voice Agent seamlessly:
//! - Check AGX health, memory headroom, VLM/OpenCLIP/ROS mapping status
//! - Start/stop FM-RAG-Fusion (`orin_agx_32g_online_4b`) on AGX
//! - Stream synchronized main RGB + binocular stereo JPEG frames + 15-state ESKF
//!   odometry at a configurable rate (default 1.0 Hz) without blocking control
//! - Optionally inject AGX loop-closed pose updates back via `inject_external_pose`
//! - Inspect Floor -> Room -> Entity scene graphs and run grounded Spatial QA.

use crate::core::BeniCore;
use crate::video::DecodedJpegFrame;
use anyhow::{anyhow, Context, Result};
use base64::Engine as _;
use beni_protocol::{ExternalPoseInput, ImuSampleInput, LocalizationKind, OdomEstimate};
use beni_transport::VideoTrackKind;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex;
use tracing::{debug, info, warn};

/// Default main-RGB vs stereo exposure offset calibrated on Beni (`rgb_calib.yaml`: -0.14 s).
/// Negative means the main H.265 frame arrives/decodes `|dt|` ms *after* the physically
/// contemporaneous stereo frame (`t_stereo ≈ t_main + dt_rgb_offset_ms`).
const DEFAULT_DT_RGB_OFFSET_MS: i64 = -140;
/// Maximum residual timestamp skew allowed for a synchronized main+stereo pair.
const MAX_SYNC_SKEW_MS: u64 = 250;
/// History ring capacity for stereo (30 fps -> ~1.6 s) and main (60 fps -> ~0.8 s).
const SYNC_HISTORY_CAP: usize = 48;
/// Motion-gating thresholds to skip only severe rotational whip or wheel slip so steady turns
/// continue feeding dense 3-5 Hz frames into GTSAM & real-time 3D surfel mapping.
const MAX_STREAM_ANGULAR_RATE_RADS: f64 = 1.25; // ~72 deg/s
const MAX_STREAM_LINEAR_SPEED_MS: f64 = 1.35;   // m/s
/// Retry interval when a tick is skipped due to fast motion so we capture immediately once steady.
const MOTION_GATE_RETRY_MS: u64 = 80;
/// Maximum wait at stream startup for the first H.265 stereo frame after enabling `mask=3`.
const STEREO_STARTUP_WAIT_MS: u64 = 2_500;

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn default_agx_url() -> String {
    std::env::var("OHMYBENI_FMRAG_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:8780".to_string())
}

fn default_profile() -> String {
    "orin_agx_32g_online_4b".to_string()
}

fn default_vlm_lifecycle() -> String {
    "deferred".to_string()
}

/// Default stream rate: `0.0` means unlimited / full hardware throughput (send every new
/// synced main+stereo frame immediately as soon as AGX completes the previous POST).
fn default_stream_hz() -> f32 {
    0.0
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FmragPersistedConfig {
    #[serde(default = "default_agx_url")]
    pub agx_url: String,
    #[serde(default = "default_profile")]
    pub profile: String,
    #[serde(default = "default_vlm_lifecycle")]
    pub vlm_lifecycle: String,
    #[serde(default = "default_stream_hz")]
    pub stream_hz: f32,
    #[serde(default = "default_true")]
    pub include_stereo: bool,
    #[serde(default = "default_true")]
    pub sync_optimized_pose: bool,
}

impl Default for FmragPersistedConfig {
    fn default() -> Self {
        Self {
            agx_url: default_agx_url(),
            profile: default_profile(),
            vlm_lifecycle: default_vlm_lifecycle(),
            stream_hz: default_stream_hz(),
            include_stereo: true,
            sync_optimized_pose: true,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct FmragConfigPatch {
    pub agx_url: Option<String>,
    pub profile: Option<String>,
    pub vlm_lifecycle: Option<String>,
    pub stream_hz: Option<f32>,
    pub include_stereo: Option<bool>,
    pub sync_optimized_pose: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FmragStreamStats {
    pub streaming: bool,
    pub frames_sent: u64,
    pub frames_failed: u64,
    pub frames_skipped_stale: u64,
    #[serde(default)]
    pub frames_skipped_motion: u64,
    pub poses_synced_back: u64,
    pub last_rtt_ms: Option<u64>,
    pub last_sent_ms: Option<u64>,
    #[serde(default)]
    pub last_sync_skew_ms: Option<i64>,
    #[serde(default)]
    pub dt_rgb_offset_ms: i64,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FmragStatusSnapshot {
    pub config: FmragPersistedConfig,
    pub reachable: bool,
    pub probe_rtt_ms: Option<u64>,
    pub probe_error: Option<String>,
    pub remote_health: Option<Value>,
    pub stream: FmragStreamStats,
}

pub struct FmragManager {
    config_path: PathBuf,
    config: Mutex<FmragPersistedConfig>,
    stats: Arc<Mutex<FmragStreamStats>>,
    streaming_flag: Arc<AtomicBool>,
    stream_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    client: reqwest::Client,
}

impl FmragManager {
    pub fn load(config_path: PathBuf) -> Arc<Self> {
        let loaded = load_persisted(&config_path).unwrap_or_default();
        let client = reqwest::Client::builder()
            .pool_max_idle_per_host(4)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Arc::new(Self {
            config_path,
            config: Mutex::new(loaded),
            stats: Arc::new(Mutex::new(FmragStreamStats::default())),
            streaming_flag: Arc::new(AtomicBool::new(false)),
            stream_task: Mutex::new(None),
            client,
        })
    }

    pub async fn get_config(&self) -> FmragPersistedConfig {
        self.config.lock().await.clone()
    }

    pub async fn update_config(&self, patch: FmragConfigPatch) -> Result<FmragPersistedConfig> {
        let mut cfg = self.config.lock().await;
        if let Some(url) = patch.agx_url {
            let trimmed = url.trim().trim_end_matches('/').to_string();
            if !trimmed.is_empty() {
                if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
                    cfg.agx_url = format!("http://{trimmed}");
                } else {
                    cfg.agx_url = trimmed;
                }
            }
        }
        if let Some(profile) = patch.profile {
            let p = profile.trim();
            if !p.is_empty() {
                cfg.profile = p.to_string();
            }
        }
        if let Some(vl) = patch.vlm_lifecycle {
            let v = vl.trim();
            if matches!(v, "online" | "deferred") {
                cfg.vlm_lifecycle = v.to_string();
            }
        }
        if let Some(hz) = patch.stream_hz {
            if hz.is_finite() {
                cfg.stream_hz = if hz <= 0.0 { 0.0 } else { hz.clamp(0.5, 30.0) };
            }
        }
        if let Some(inc) = patch.include_stereo {
            cfg.include_stereo = inc;
        }
        if let Some(sync) = patch.sync_optimized_pose {
            cfg.sync_optimized_pose = sync;
        }
        let cloned = cfg.clone();
        drop(cfg);
        save_persisted(&self.config_path, &cloned)?;
        Ok(cloned)
    }

    pub async fn status(&self) -> FmragStatusSnapshot {
        let cfg = self.config.lock().await.clone();
        let stream = {
            let mut st = self.stats.lock().await;
            st.streaming = self.streaming_flag.load(Ordering::Relaxed);
            st.clone()
        };
        let url = format!("{}/api/health", cfg.agx_url.trim_end_matches('/'));
        let t0 = Instant::now();
        match self
            .client
            .get(&url)
            .timeout(Duration::from_millis(2500))
            .send()
            .await
        {
            Ok(resp) => {
                let rtt = t0.elapsed().as_millis() as u64;
                if resp.status().is_success() {
                    match resp.json::<Value>().await {
                        Ok(val) => FmragStatusSnapshot {
                            config: cfg,
                            reachable: true,
                            probe_rtt_ms: Some(rtt),
                            probe_error: None,
                            remote_health: Some(val),
                            stream,
                        },
                        Err(e) => FmragStatusSnapshot {
                            config: cfg,
                            reachable: false,
                            probe_rtt_ms: Some(rtt),
                            probe_error: Some(format!("Invalid AGX health JSON: {e}")),
                            remote_health: None,
                            stream,
                        },
                    }
                } else {
                    let status = resp.status();
                    let body = resp.text().await.unwrap_or_default();
                    FmragStatusSnapshot {
                        config: cfg,
                        reachable: false,
                        probe_rtt_ms: Some(rtt),
                        probe_error: Some(format!(
                            "AGX returned HTTP {status}: {}",
                            body.chars().take(180).collect::<String>()
                        )),
                        remote_health: None,
                        stream,
                    }
                }
            }
            Err(e) => FmragStatusSnapshot {
                config: cfg,
                reachable: false,
                probe_rtt_ms: None,
                probe_error: Some(format!("Cannot reach AGX ({url}): {e}")),
                remote_health: None,
                stream,
            },
        }
    }

    pub async fn proxy_get(&self, path: &str, timeout_secs: u64) -> Result<Value> {
        let base = self.config.lock().await.agx_url.clone();
        let url = format!("{}{}", base.trim_end_matches('/'), path);
        let resp = self
            .client
            .get(&url)
            .timeout(Duration::from_secs(timeout_secs))
            .send()
            .await
            .with_context(|| format!("GET {url} failed"))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let parsed: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "raw": text }));
        if !status.is_success() {
            let msg = parsed
                .get("error")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| format!("AGX HTTP {status}: {}", text.chars().take(240).collect::<String>()));
            return Err(anyhow!(msg));
        }
        Ok(parsed)
    }

    pub async fn proxy_get_stream(&self, path: &str) -> Result<reqwest::Response> {
        let base = self.config.lock().await.agx_url.clone();
        let url = format!("{}{}", base.trim_end_matches('/'), path);
        let resp = self
            .client
            .get(&url)
            .send()
            .await
            .with_context(|| format!("GET stream {url} failed"))?;
        if !resp.status().is_success() {
            return Err(anyhow!("AGX HTTP {}", resp.status()));
        }
        Ok(resp)
    }

    pub async fn proxy_get_bytes(&self, path: &str, timeout_secs: u64) -> Result<(Vec<u8>, String)> {
        let base = self.config.lock().await.agx_url.clone();
        let url = format!("{}{}", base.trim_end_matches('/'), path);
        let resp = self
            .client
            .get(&url)
            .timeout(Duration::from_secs(timeout_secs))
            .send()
            .await
            .with_context(|| format!("GET {url} failed"))?;
        let status = resp.status();
        let ct = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/octet-stream")
            .to_string();
        let bytes = resp.bytes().await.unwrap_or_default().to_vec();
        if !status.is_success() {
            return Err(anyhow!("AGX HTTP {status}"));
        }
        Ok((bytes, ct))
    }

    pub async fn proxy_post(&self, path: &str, body: Value, timeout_secs: u64) -> Result<Value> {
        let base = self.config.lock().await.agx_url.clone();
        let url = format!("{}{}", base.trim_end_matches('/'), path);
        let resp = self
            .client
            .post(&url)
            .json(&body)
            .timeout(Duration::from_secs(timeout_secs))
            .send()
            .await
            .with_context(|| format!("POST {url} failed"))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let parsed: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "raw": text }));
        if !status.is_success() {
            let msg = parsed
                .get("error")
                .or_else(|| parsed.get("detail"))
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| format!("AGX HTTP {status}: {}", text.chars().take(240).collect::<String>()));
            return Err(anyhow!(msg));
        }
        Ok(parsed)
    }

    pub async fn start_streaming(self: &Arc<Self>, core: Arc<BeniCore>) -> Result<FmragStreamStats> {
        let mut handle_guard = self.stream_task.lock().await;
        if self.streaming_flag.load(Ordering::Relaxed) && handle_guard.is_some() {
            let st = self.stats.lock().await.clone();
            return Ok(st);
        }

        let cfg_init = self.config.lock().await.clone();
        if cfg_init.include_stereo {
            if let Some(sess) = core.current_session().await {
                // Beni firmware only starts transmitting the H.265 stereo track after
                // preview version=2 with stream_mask=3 (main+stereo) is requested.
                if let Err(e) = core.set_preview(2, true, 3).await {
                    warn!("FM-RAG live stream failed to enable stereo preview (mask=3): {e}");
                }
                let sess_pli = sess.clone();
                tokio::spawn(async move {
                    for delay_ms in [0u64, 250, 650] {
                        if delay_ms > 0 {
                            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                        }
                        sess_pli.request_keyframe(VideoTrackKind::Stereo).await;
                        sess_pli.request_keyframe(VideoTrackKind::Main).await;
                    }
                });
            }
        }

        let dt_rgb_offset_ms = load_dt_rgb_offset_ms(&self.config_path);
        self.streaming_flag.store(true, Ordering::Relaxed);
        {
            let mut st = self.stats.lock().await;
            st.streaming = true;
            st.dt_rgb_offset_ms = dt_rgb_offset_ms;
            st.last_error = None;
        }

        let this = Arc::clone(self);
        let flag = Arc::clone(&self.streaming_flag);
        let stats = Arc::clone(&self.stats);
        let handle = tokio::spawn(async move {
            info!(
                "Started live FM-RAG AGX frame streaming loop (dt_rgb_offset_ms={dt_rgb_offset_ms}, include_stereo={})",
                cfg_init.include_stereo
            );

            let stereo_history: Arc<Mutex<VecDeque<(DecodedJpegFrame, OdomEstimate)>>> =
                Arc::new(Mutex::new(VecDeque::with_capacity(SYNC_HISTORY_CAP)));
            let main_history: Arc<Mutex<VecDeque<DecodedJpegFrame>>> =
                Arc::new(Mutex::new(VecDeque::with_capacity(SYNC_HISTORY_CAP)));
            let imu_buffer: Arc<Mutex<VecDeque<ImuSampleInput>>> =
                Arc::new(Mutex::new(VecDeque::with_capacity(512)));

            let _imu_collector = {
                let mut rx_imu = core.body_imu_tx.subscribe();
                let ib = Arc::clone(&imu_buffer);
                AbortOnDrop(tokio::spawn(async move {
                    loop {
                        match rx_imu.recv().await {
                            Ok(sample) => {
                                let mut buf = ib.lock().await;
                                if buf.len() >= 512 {
                                    buf.pop_front();
                                }
                                buf.push_back(sample);
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }))
            };

            // Maintain rolling main & stereo+odom history buffers AND keep a stereo broadcast
            // subscriber alive so BENI-42's `stereo_on_demand` never disables stereo mid-mapping.
            let _main_collector = {
                let (latest_m, mut rx_m) = core.video_decoder.subscribe(VideoTrackKind::Main).await;
                if let Some(f) = latest_m {
                    main_history.lock().await.push_back(f);
                }
                let mh = Arc::clone(&main_history);
                AbortOnDrop(tokio::spawn(async move {
                    loop {
                        match rx_m.recv().await {
                            Ok(frame) => {
                                let mut buf = mh.lock().await;
                                if buf.len() >= SYNC_HISTORY_CAP {
                                    buf.pop_front();
                                }
                                buf.push_back(frame);
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }))
            };

            let _stereo_collector = if cfg_init.include_stereo {
                let (latest_s, mut rx_s) = core.video_decoder.subscribe(VideoTrackKind::Stereo).await;
                if let Some(f) = latest_s {
                    let odom0 = core.odometry_estimate().await;
                    stereo_history.lock().await.push_back((f, odom0));
                }
                let sh = Arc::clone(&stereo_history);
                let core_s = Arc::clone(&core);
                Some(AbortOnDrop(tokio::spawn(async move {
                    loop {
                        match rx_s.recv().await {
                            Ok(frame) => {
                                let odom_at_s = core_s.odometry_estimate().await;
                                let mut buf = sh.lock().await;
                                if buf.len() >= SYNC_HISTORY_CAP {
                                    buf.pop_front();
                                }
                                buf.push_back((frame, odom_at_s));
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        }
                    }
                })))
            } else {
                None
            };

            // Wait briefly for the first stereo frame to arrive after enabling `mask=3` so
            // frames 0..2 are not sent with empty depth.
            if cfg_init.include_stereo {
                let wait_deadline = Instant::now() + Duration::from_millis(STEREO_STARTUP_WAIT_MS);
                while flag.load(Ordering::Relaxed) && Instant::now() < wait_deadline {
                    if core.video_decoder.latest_frame(VideoTrackKind::Stereo).await.is_some() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                if core.video_decoder.latest_frame(VideoTrackKind::Stereo).await.is_none() {
                    warn!("Stereo frame did not arrive within {STEREO_STARTUP_WAIT_MS} ms; streaming will continue and attach stereo once available");
                }
            }

            let mut last_main_seq: u64 = 0;
            let mut last_stereo_seq: u64 = 0;
            let mut last_sent_imu_ns: u64 = 0;
            while flag.load(Ordering::Relaxed) {
                let cfg = this.config.lock().await.clone();
                let period_ms: u64 = if cfg.stream_hz <= 0.0 {
                    0
                } else {
                    (1000.0 / cfg.stream_hz.clamp(0.5, 30.0)).round() as u64
                };
                let tick_start = Instant::now();
                let mut fast_retry = false;

                let latest_main = core.video_decoder.latest_frame(VideoTrackKind::Main).await;
                let latest_stereo = if cfg.include_stereo {
                    core.video_decoder.latest_frame(VideoTrackKind::Stereo).await
                } else {
                    None
                };

                let (main_frame, stereo_frame, paired_odom, sync_skew_ms) = if cfg.include_stereo {
                    let mh = main_history.lock().await;
                    let sh = stereo_history.lock().await;
                    select_synced_pair(
                        latest_main.as_ref(),
                        latest_stereo.as_ref(),
                        &mh,
                        &sh,
                        dt_rgb_offset_ms,
                        MAX_SYNC_SKEW_MS,
                    )
                } else {
                    (latest_main, None, None, None)
                };

                let now = now_ms();
                let main_fresh = main_frame
                    .as_ref()
                    .filter(|f| f.seq > last_main_seq && now.saturating_sub(f.decoded_ms) <= 3_000);
                let stereo_fresh = stereo_frame
                    .as_ref()
                    .filter(|f| f.seq > last_stereo_seq && now.saturating_sub(f.decoded_ms) <= 3_000);

                if main_fresh.is_none() && stereo_fresh.is_none() {
                    let mut st = stats.lock().await;
                    st.frames_skipped_stale += 1;
                } else {
                    let live_odom = core.odometry_estimate().await;
                    let chosen_odom = paired_odom.unwrap_or_else(|| live_odom.clone());

                    // Motion gate: check BOTH the synchronized exposure-time odom and the current
                    // live odom so rapid yaw turns or wheel slip inside the 140 ms window are
                    // skipped and quickly retried once the robot steadies.
                    let motion_reason = should_gate_motion(&chosen_odom)
                        .or_else(|| should_gate_motion(&live_odom));
                    if motion_reason.is_some() && !cfg.include_stereo {
                        let reason = motion_reason.unwrap_or("motion");
                        debug!(
                            "FM-RAG motion gate skipped frame (reason={reason}, wz={:.2} rad/s, v={:.2} m/s, slip={})",
                            chosen_odom.wz,
                            chosen_odom.vx.hypot(chosen_odom.vy),
                            chosen_odom.slip_detected
                        );
                        let mut st = stats.lock().await;
                        st.frames_skipped_stale += 1;
                        st.frames_skipped_motion += 1;
                        fast_retry = true;
                    } else {
                        if let Some(f) = main_fresh {
                            last_main_seq = f.seq;
                        }
                        if let Some(f) = stereo_fresh {
                            last_stereo_seq = f.seq;
                        }

                        let imu_rows: Vec<[serde_json::Value; 7]> = {
                            let mut buf = imu_buffer.lock().await;
                            let mut rows = Vec::with_capacity(buf.len().min(128));
                            while let Some(s) = buf.pop_front() {
                                if s.sample_ts_ns > last_sent_imu_ns {
                                    last_sent_imu_ns = s.sample_ts_ns;
                                    rows.push([
                                        json!(s.sample_ts_ns),
                                        json!(s.gyro[0]),
                                        json!(s.gyro[1]),
                                        json!(s.gyro[2]),
                                        json!(s.accel[0]),
                                        json!(s.accel[1]),
                                        json!(s.accel[2]),
                                    ]);
                                    if rows.len() >= 128 {
                                        break;
                                    }
                                }
                            }
                            rows
                        };

                        let main_bytes = main_frame.as_ref().map(|f| f.bytes.as_slice());
                        let stereo_bytes = stereo_frame.as_ref().map(|f| f.bytes.as_slice());
                        let stereo_mono_ns = stereo_frame.as_ref().and_then(|f| f.mono_ns);
                        let meta = json!({
                            "stamp_ns": chosen_odom.stamp_ns,
                            "stereo_mono_ns": stereo_mono_ns,
                            "imu_samples": &imu_rows,
                            "motion_gated": motion_reason.is_some(),
                            "captured_ms": now,
                            "sync_skew_ms": sync_skew_ms,
                            "main_len": main_bytes.map(|b| b.len()).unwrap_or(0),
                            "stereo_len": stereo_bytes.map(|b| b.len()).unwrap_or(0),
                            "main_width": main_frame.as_ref().and_then(|f| f.width),
                            "main_height": main_frame.as_ref().and_then(|f| f.height),
                            "stereo_width": stereo_frame.as_ref().and_then(|f| f.width),
                            "stereo_height": stereo_frame.as_ref().and_then(|f| f.height),
                            "odom": {
                                "stamp_ns": chosen_odom.stamp_ns,
                                "x": chosen_odom.x,
                                "y": chosen_odom.y,
                                "z": chosen_odom.z,
                                "roll": chosen_odom.roll,
                                "pitch": chosen_odom.pitch,
                                "yaw": chosen_odom.yaw,
                                "quat_xyzw": chosen_odom.quat,
                                "stationary": chosen_odom.stationary,
                                "slip_detected": chosen_odom.slip_detected,
                            },
                        });
                        let meta_bytes = serde_json::to_vec(&meta).unwrap_or_default();
                        let bin_body = encode_binary_frame_payload(&meta_bytes, main_bytes, stereo_bytes);

                        let base_url = cfg.agx_url.trim_end_matches('/');
                        let bin_url = format!("{base_url}/api/ingest/frame_bin");
                        let t_req = Instant::now();
                        let send_res = match this
                            .client
                            .post(&bin_url)
                            .header("Content-Type", "application/octet-stream")
                            .body(bin_body)
                            .timeout(Duration::from_secs(3))
                            .send()
                            .await
                        {
                            Ok(resp) if resp.status() == reqwest::StatusCode::NOT_FOUND => {
                                // Graceful fallback for legacy AGX gateway without /api/ingest/frame_bin
                                let legacy_payload = json!({
                                    "stamp_ns": chosen_odom.stamp_ns,
                                    "stereo_mono_ns": stereo_mono_ns,
                                    "imu_samples": &imu_rows,
                                    "captured_ms": now,
                                    "sync_skew_ms": sync_skew_ms,
                                    "main_jpeg_b64": main_bytes.map(|b| base64::engine::general_purpose::STANDARD.encode(b)),
                                    "stereo_jpeg_b64": stereo_bytes.map(|b| base64::engine::general_purpose::STANDARD.encode(b)),
                                    "odom": meta["odom"],
                                });
                                this.client
                                    .post(format!("{base_url}/api/ingest/frame"))
                                    .json(&legacy_payload)
                                    .timeout(Duration::from_secs(5))
                                    .send()
                                    .await
                            }
                            other => other,
                        };
                        match send_res {
                            Ok(resp) if resp.status().is_success() => {
                                let rtt = t_req.elapsed().as_millis() as u64;
                                let resp_json = resp.json::<Value>().await.ok();
                                let mut synced = false;
                                if cfg.sync_optimized_pose {
                                    if let Some(pose_val) = resp_json
                                        .as_ref()
                                        .and_then(|v| v.get("optimized_pose"))
                                        .filter(|v| v.is_object())
                                    {
                                        if let (Some(x), Some(y), Some(z)) = (
                                            pose_val.get("x").and_then(|v| v.as_f64()),
                                            pose_val.get("y").and_then(|v| v.as_f64()),
                                            pose_val.get("z").and_then(|v| v.as_f64()),
                                        ) {
                                            let quat = pose_val
                                                .get("quat_xyzw")
                                                .and_then(|v| v.as_array())
                                                .filter(|a| a.len() == 4)
                                                .and_then(|a| {
                                                    Some([
                                                        a[0].as_f64()?,
                                                        a[1].as_f64()?,
                                                        a[2].as_f64()?,
                                                        a[3].as_f64()?,
                                                    ])
                                                });
                                            let yaw = pose_val.get("yaw").and_then(|v| v.as_f64());
                                            let ext = ExternalPoseInput {
                                                stamp_ns: chosen_odom.stamp_ns,
                                                x,
                                                y,
                                                z,
                                                quat,
                                                yaw,
                                                pos_std_m: 0.05,
                                                yaw_std_rad: 0.05,
                                                frame_kind: LocalizationKind::Global,
                                            };
                                            if core.inject_external_pose(ext).await.is_ok() {
                                                synced = true;
                                            }
                                        }
                                    }
                                }
                                let mut st = stats.lock().await;
                                st.frames_sent += 1;
                                if synced {
                                    st.poses_synced_back += 1;
                                }
                                st.last_rtt_ms = Some(rtt);
                                st.last_sent_ms = Some(now_ms());
                                st.last_sync_skew_ms = sync_skew_ms;
                                if cfg.include_stereo && stereo_frame.is_none() {
                                    st.last_error = Some(
                                        "未收到 Beni 双目流（仅主摄，深度为空）；正在请求双目流，若持续无画面请重新点击开启推流或开始采集"
                                            .to_string(),
                                    );
                                } else {
                                    st.last_error = None;
                                }
                            }
                            Ok(resp) => {
                                let status = resp.status();
                                let txt = resp.text().await.unwrap_or_default();
                                let mut st = stats.lock().await;
                                st.frames_failed += 1;
                                st.last_error = Some(format!(
                                    "HTTP {status}: {}",
                                    txt.chars().take(160).collect::<String>()
                                ));
                            }
                            Err(e) => {
                                let mut st = stats.lock().await;
                                st.frames_failed += 1;
                                st.last_error = Some(format!("Stream POST failed: {e}"));
                            }
                        }
                    }
                }

                let sleep_target_ms = if fast_retry {
                    if period_ms == 0 {
                        MOTION_GATE_RETRY_MS
                    } else {
                        period_ms.min(MOTION_GATE_RETRY_MS)
                    }
                } else if period_ms == 0 {
                    // Unlimited mode: brief 12 ms yield only if no new decoded frame was ready yet
                    if main_fresh.is_none() && stereo_fresh.is_none() {
                        12
                    } else {
                        0
                    }
                } else {
                    period_ms
                };
                let elapsed = tick_start.elapsed();
                if sleep_target_ms > 0 && elapsed < Duration::from_millis(sleep_target_ms) {
                    tokio::time::sleep(Duration::from_millis(sleep_target_ms) - elapsed).await;
                }
            }
            let mut st = stats.lock().await;
            st.streaming = false;
            info!("Stopped live FM-RAG AGX frame streaming loop");
        });

        *handle_guard = Some(handle);
        Ok(self.stats.lock().await.clone())
    }

    pub async fn stop_streaming(&self) -> FmragStreamStats {
        self.streaming_flag.store(false, Ordering::Relaxed);
        let mut handle_guard = self.stream_task.lock().await;
        if let Some(h) = handle_guard.take() {
            h.abort();
        }
        let mut st = self.stats.lock().await;
        st.streaming = false;
        st.clone()
    }
}

fn load_persisted(path: &Path) -> Option<FmragPersistedConfig> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn save_persisted(path: &Path, cfg: &FmragPersistedConfig) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(cfg)?;
    std::fs::write(path, json).with_context(|| format!("Writing {}", path.display()))?;
    Ok(())
}

/// Parse `dt_rgb_offset_s: <float>` from a `rgb_calib.yaml` text payload into integer milliseconds.
fn parse_dt_rgb_offset_ms(yaml_text: &str) -> Option<i64> {
    for line in yaml_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("dt_rgb_offset_s:") {
            let value_part = rest.split('#').next().unwrap_or("").trim();
            if let Ok(secs) = value_part.parse::<f64>() {
                if secs.is_finite() {
                    let ms = (secs * 1000.0).round() as i64;
                    return Some(ms.clamp(-1_000, 1_000));
                }
            }
        }
    }
    None
}

/// Discover `rgb_calib.yaml` next to config / executable / repo calibration reference and extract
/// `dt_rgb_offset_s` in milliseconds (falls back to Beni's calibrated `-140` ms).
fn load_dt_rgb_offset_ms(config_path: &Path) -> i64 {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(parent) = config_path.parent() {
        candidates.push(parent.join("rgb_calib.yaml"));
        if let Some(grandparent) = parent.parent() {
            candidates.push(grandparent.join("rgb_calib.yaml"));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("rgb_calib.yaml"));
        }
    }
    candidates.push(PathBuf::from("rgb_calib.yaml"));
    candidates.push(PathBuf::from("data/calibration_reference/rgb_calib.yaml"));

    for path in candidates {
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Some(ms) = parse_dt_rgb_offset_ms(&text) {
                info!(
                    "Loaded dt_rgb_offset_ms={ms} from {}",
                    path.display()
                );
                return ms;
            }
        }
    }
    DEFAULT_DT_RGB_OFFSET_MS
}

/// Pack `[u32_le meta_len][meta_json][main_jpeg][stereo_jpeg]` for zero-Base64 frame ingest.
fn encode_binary_frame_payload(
    meta_json: &[u8],
    main_jpeg: Option<&[u8]>,
    stereo_jpeg: Option<&[u8]>,
) -> Vec<u8> {
    let m_len = main_jpeg.map(|b| b.len()).unwrap_or(0);
    let s_len = stereo_jpeg.map(|b| b.len()).unwrap_or(0);
    let mut out = Vec::with_capacity(4 + meta_json.len() + m_len + s_len);
    out.extend_from_slice(&(meta_json.len() as u32).to_le_bytes());
    out.extend_from_slice(meta_json);
    if let Some(m) = main_jpeg {
        out.extend_from_slice(m);
    }
    if let Some(s) = stereo_jpeg {
        out.extend_from_slice(s);
    }
    out
}

/// Gate frames taken during rapid yaw whip, very high linear speed, or wheel slip so mask-to-depth
/// shear and motion blur do not corrupt the semantic 3D map.
fn should_gate_motion(odom: &OdomEstimate) -> Option<&'static str> {
    if odom.slip_detected {
        return Some("slip");
    }
    if odom.wz.abs() > MAX_STREAM_ANGULAR_RATE_RADS
        || odom.wx.abs() > MAX_STREAM_ANGULAR_RATE_RADS
        || odom.wy.abs() > MAX_STREAM_ANGULAR_RATE_RADS
    {
        return Some("high_angular_rate");
    }
    if odom.vx.hypot(odom.vy) > MAX_STREAM_LINEAR_SPEED_MS {
        return Some("high_linear_speed");
    }
    None
}

/// Pair the freshest RGB & stereo frames accounting for hardware exposure/pipeline skew
/// `dt_rgb_offset_ms` (`t_stereo_decoded ≈ t_main_decoded + dt_rgb_offset_ms`).
///
/// When `dt_rgb_offset_ms <= 0` (Beni default: `-140 ms`, main arrives 140 ms later than stereo
/// for the same physical instant), anchors on `latest_main` and picks the historical stereo frame
/// (+ its contemporaneous odometry) closest to `main.decoded_ms + dt_rgb_offset_ms`.
/// When `dt_rgb_offset_ms > 0`, symmetrically anchors on `latest_stereo` and searches `main_history`.
fn select_synced_pair(
    latest_main: Option<&DecodedJpegFrame>,
    latest_stereo: Option<&DecodedJpegFrame>,
    main_history: &VecDeque<DecodedJpegFrame>,
    stereo_history: &VecDeque<(DecodedJpegFrame, OdomEstimate)>,
    dt_rgb_offset_ms: i64,
    max_skew_ms: u64,
) -> (
    Option<DecodedJpegFrame>,
    Option<DecodedJpegFrame>,
    Option<OdomEstimate>,
    Option<i64>,
) {
    if dt_rgb_offset_ms <= 0 {
        let Some(main_f) = latest_main else {
            let stereo_pair = stereo_history.back().cloned();
            return match stereo_pair {
                Some((s, o)) => (None, Some(s), Some(o), None),
                None => (None, latest_stereo.cloned(), None, None),
            };
        };
        let target_stereo_ms = (main_f.decoded_ms as i64 + dt_rgb_offset_ms).max(0) as u64;
        let best = stereo_history
            .iter()
            .min_by_key(|(s, _)| s.decoded_ms.abs_diff(target_stereo_ms));
        if let Some((s, o)) = best {
            let diff = s.decoded_ms.abs_diff(target_stereo_ms);
            if diff <= max_skew_ms {
                let signed_skew = s.decoded_ms as i64 - target_stereo_ms as i64;
                return (
                    Some(main_f.clone()),
                    Some(s.clone()),
                    Some(o.clone()),
                    Some(signed_skew),
                );
            }
        }
        let fallback_skew = latest_stereo.map(|s| s.decoded_ms as i64 - target_stereo_ms as i64);
        (
            Some(main_f.clone()),
            latest_stereo.cloned(),
            None,
            fallback_skew,
        )
    } else {
        let anchor_stereo = stereo_history
            .back()
            .map(|(s, o)| (s.clone(), Some(o.clone())))
            .or_else(|| latest_stereo.map(|s| (s.clone(), None)));
        let Some((stereo_f, stereo_o)) = anchor_stereo else {
            return (latest_main.cloned(), None, None, None);
        };
        let target_main_ms = (stereo_f.decoded_ms as i64 - dt_rgb_offset_ms).max(0) as u64;
        let best = main_history
            .iter()
            .min_by_key(|m| m.decoded_ms.abs_diff(target_main_ms));
        if let Some(m) = best {
            let diff = m.decoded_ms.abs_diff(target_main_ms);
            if diff <= max_skew_ms {
                let signed_skew = m.decoded_ms as i64 - target_main_ms as i64;
                return (Some(m.clone()), Some(stereo_f), stereo_o, Some(signed_skew));
            }
        }
        let fallback_skew = latest_main.map(|m| m.decoded_ms as i64 - target_main_ms as i64);
        (latest_main.cloned(), Some(stereo_f), stereo_o, fallback_skew)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_frame(seq: u64, decoded_ms: u64) -> DecodedJpegFrame {
        DecodedJpegFrame {
            bytes: Arc::new(vec![0xFF, 0xD8, 0xFF, 0xD9]),
            width: Some(640),
            height: Some(480),
            decoded_ms,
            seq,
            mono_ns: None,
        }
    }

    fn mk_odom(stamp_ns: u64, vx: f64, vy: f64, wz: f64, slip: bool) -> OdomEstimate {
        OdomEstimate {
            stamp_ns,
            module_id: "wheel_eskf".to_string(),
            localization_kind: "relative".to_string(),
            x: 0.0,
            y: 0.0,
            z: 0.0,
            roll: 0.0,
            pitch: 0.0,
            yaw: 0.0,
            quat: [0.0, 0.0, 0.0, 1.0],
            vx,
            vy,
            vz: 0.0,
            wx: 0.0,
            wy: 0.0,
            wz,
            distance_traveled_m: 0.0,
            gyro_bias: [0.0; 3],
            accel_bias: [0.0; 3],
            stationary: vx == 0.0 && vy == 0.0 && wz == 0.0,
            grounded: true,
            slip_detected: slip,
            yaw_rate_residual_rads: 0.0,
            wheel_vel_discrepancy_ms: 0.0,
            mahalanobis_sq: 0.0,
            pose_cov_diag: [0.0; 6],
            twist_cov_diag: [0.0; 6],
            imu_samples: 0,
            joint_samples: 0,
            trail: Vec::new(),
        }
    }

    #[test]
    fn parse_dt_rgb_offset_reads_yaml_value() {
        let yaml = "image_width: 960\ndt_rgb_offset_s: -0.14\nmain_t0_mono_ns: 123\n";
        assert_eq!(parse_dt_rgb_offset_ms(yaml), Some(-140));
        assert_eq!(parse_dt_rgb_offset_ms("dt_rgb_offset_s: 0.08 # comment"), Some(80));
        assert_eq!(parse_dt_rgb_offset_ms("# dt_rgb_offset_s: -0.5"), None);
    }

    #[test]
    fn select_synced_pair_matches_negative_offset_in_stereo_history() {
        // Main arrives at t=1000 ms; with dt=-140 ms, contemporaneous stereo was decoded at t=860 ms.
        let main_latest = mk_frame(50, 1000);
        let main_hist = VecDeque::from([main_latest.clone()]);
        let stereo_hist = VecDeque::from([
            (mk_frame(10, 825), mk_odom(825_000_000, 0.0, 0.0, 0.0, false)),
            (mk_frame(11, 858), mk_odom(858_000_000, 0.1, 0.0, 0.05, false)),
            (mk_frame(12, 892), mk_odom(892_000_000, 0.1, 0.0, 0.05, false)),
            (mk_frame(15, 995), mk_odom(995_000_000, 0.2, 0.0, 0.3, false)),
        ]);
        let latest_stereo = stereo_hist.back().map(|(s, _)| s.clone());

        let (m, s, o, skew) = select_synced_pair(
            Some(&main_latest),
            latest_stereo.as_ref(),
            &main_hist,
            &stereo_hist,
            -140,
            MAX_SYNC_SKEW_MS,
        );
        assert_eq!(m.unwrap().seq, 50);
        assert_eq!(s.unwrap().seq, 11);
        assert_eq!(o.unwrap().stamp_ns, 858_000_000);
        assert_eq!(skew, Some(-2));
    }

    #[test]
    fn select_synced_pair_falls_back_when_skew_exceeds_limit() {
        let main_latest = mk_frame(60, 5000);
        let stereo_hist = VecDeque::from([(
            mk_frame(1, 1000),
            mk_odom(1_000_000_000, 0.0, 0.0, 0.0, false),
        )]);
        let latest_stereo = mk_frame(2, 4200);

        let (m, s, o, skew) = select_synced_pair(
            Some(&main_latest),
            Some(&latest_stereo),
            &VecDeque::new(),
            &stereo_hist,
            -140,
            MAX_SYNC_SKEW_MS,
        );
        assert_eq!(m.unwrap().seq, 60);
        assert_eq!(s.unwrap().seq, 2);
        assert!(o.is_none());
        assert_eq!(skew, Some(-660));
    }

    #[test]
    fn select_synced_pair_supports_positive_offset() {
        let main_hist = VecDeque::from([
            mk_frame(1, 880),
            mk_frame(2, 905),
            mk_frame(3, 1000),
        ]);
        let stereo_latest = mk_frame(9, 1000);
        let stereo_hist = VecDeque::from([(
            stereo_latest.clone(),
            mk_odom(1_000_000_000, 0.0, 0.0, 0.0, false),
        )]);
        let (m, s, o, skew) = select_synced_pair(
            main_hist.back(),
            Some(&stereo_latest),
            &main_hist,
            &stereo_hist,
            100,
            MAX_SYNC_SKEW_MS,
        );
        assert_eq!(m.unwrap().seq, 2);
        assert_eq!(s.unwrap().seq, 9);
        assert_eq!(o.unwrap().stamp_ns, 1_000_000_000);
        assert_eq!(skew, Some(5));
    }

    #[test]
    fn motion_gate_blocks_fast_spin_speed_and_slip() {
        let steady_turn = mk_odom(1, 0.35, 0.0, 0.75, false);
        assert_eq!(should_gate_motion(&steady_turn), None);

        let fast_yaw = mk_odom(2, 0.1, 0.0, -1.35, false);
        assert_eq!(should_gate_motion(&fast_yaw), Some("high_angular_rate"));

        let fast_linear = mk_odom(3, 1.10, 0.90, 0.0, false);
        assert_eq!(should_gate_motion(&fast_linear), Some("high_linear_speed"));

        let slip = mk_odom(4, 0.0, 0.0, 0.0, true);
        assert_eq!(should_gate_motion(&slip), Some("slip"));
    }

    #[test]
    fn encode_binary_frame_payload_packs_lengths_and_segments() {
        let meta = br#"{"main_len":3,"stereo_len":2}"#;
        let main = [0xFFu8, 0xD8, 0x01];
        let stereo = [0xFFu8, 0xD9];
        let buf = encode_binary_frame_payload(meta, Some(&main), Some(&stereo));
        let meta_len = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        assert_eq!(meta_len, meta.len());
        assert_eq!(&buf[4..4 + meta_len], meta);
        assert_eq!(&buf[4 + meta_len..4 + meta_len + 3], &main);
        assert_eq!(&buf[4 + meta_len + 3..], &stereo);
    }
}
