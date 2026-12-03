//! Managed Pure-Rust ROS 2 DDS Bridge lifecycle, persisted configuration & live topic monitor
//! inside `beni-daemon`.
//!
//! Exposes `GET /api/ros2/status`, `POST /api/ros2/config`, `POST /api/ros2/start`, `POST /api/ros2/stop`
//! so Dashboard Settings & Telemetry can configure (`ROS_DOMAIN_ID`, namespace, node name, velocity limits,
//! camera streaming), start/stop, and monitor all 36 standard ROS 2 topics in real time.

use anyhow::{anyhow, Result};
#[cfg(feature = "ros2")]
use anyhow::Context;
#[cfg(feature = "ros2")]
use beni_ros2_bridge::bridge::{
    normalize_namespace, start_bridge, topic_catalog, BridgeConfig, Ros2MonitorSnapshot,
    RunningRos2Bridge,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(feature = "ros2")]
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex;
#[cfg(feature = "ros2")]
use tracing::{info, warn};

#[cfg(not(feature = "ros2"))]
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Ros2MonitorSnapshot {
    pub ws_connected: bool,
    pub node_fqn: String,
    pub published_snapshots: u64,
    pub published_messages: u64,
    pub received_commands: u64,
    pub discovered_nodes: Vec<String>,
    pub topics: Vec<serde_json::Value>,
    pub recent_commands: Vec<serde_json::Value>,
}

#[cfg(feature = "ros2")]
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn default_true() -> bool {
    true
}

fn default_namespace() -> String {
    "/beni".into()
}

fn default_node_name() -> String {
    "beni_ros2_bridge".into()
}

fn default_max_linear() -> f64 {
    0.8
}

fn default_max_angular() -> f64 {
    1.5
}

fn default_camera_max_fps() -> f32 {
    10.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ros2PersistedConfig {
    #[serde(default)]
    pub auto_start: bool,
    #[serde(default)]
    pub domain_id: u16,
    #[serde(default = "default_namespace")]
    pub namespace: String,
    #[serde(default = "default_node_name")]
    pub node_name: String,
    #[serde(default = "default_max_linear")]
    pub max_linear_vel_ms: f64,
    #[serde(default = "default_max_angular")]
    pub max_angular_vel_rads: f64,
    #[serde(default = "default_true")]
    pub publish_camera: bool,
    #[serde(default)]
    pub publish_stereo_camera: bool,
    #[serde(default = "default_camera_max_fps")]
    pub camera_max_fps: f32,
}

impl Default for Ros2PersistedConfig {
    fn default() -> Self {
        let domain_id = std::env::var("ROS_DOMAIN_ID")
            .ok()
            .and_then(|s| s.trim().parse::<u16>().ok())
            .unwrap_or(0);
        Self {
            auto_start: false,
            domain_id,
            namespace: default_namespace(),
            node_name: default_node_name(),
            max_linear_vel_ms: default_max_linear(),
            max_angular_vel_rads: default_max_angular(),
            publish_camera: true,
            publish_stereo_camera: false,
            camera_max_fps: default_camera_max_fps(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Ros2ConfigPatch {
    pub auto_start: Option<bool>,
    pub domain_id: Option<u16>,
    pub namespace: Option<String>,
    pub node_name: Option<String>,
    pub max_linear_vel_ms: Option<f64>,
    pub max_angular_vel_rads: Option<f64>,
    pub publish_camera: Option<bool>,
    pub publish_stereo_camera: Option<bool>,
    pub camera_max_fps: Option<f32>,
    pub restart_if_running: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ros2StatusSnapshot {
    pub state: String, // "stopped" | "running" | "error"
    pub config_path: String,
    pub config: Ros2PersistedConfig,
    pub started_at_ms: Option<u64>,
    pub last_error: Option<String>,
    pub monitor: Ros2MonitorSnapshot,
}

struct Ros2Inner {
    config: Ros2PersistedConfig,
    #[cfg(feature = "ros2")]
    running: Option<RunningRos2Bridge>,
    #[allow(dead_code)]
    started_at_ms: Option<u64>,
    #[allow(dead_code)]
    last_error: Option<String>,
}

pub struct Ros2Manager {
    config_path: PathBuf,
    #[allow(dead_code)]
    daemon_http_url: String,
    #[allow(dead_code)]
    debug_token: Option<String>,
    inner: Mutex<Ros2Inner>,
}

#[cfg(not(feature = "ros2"))]
impl Ros2Manager {
    pub fn load(
        config_path: impl AsRef<Path>,
        daemon_http_url: String,
        debug_token: Option<String>,
    ) -> Arc<Self> {
        Arc::new(Self {
            config_path: config_path.as_ref().to_path_buf(),
            daemon_http_url,
            debug_token,
            inner: Mutex::new(Ros2Inner {
                config: Ros2PersistedConfig::default(),
                started_at_ms: None,
                last_error: None,
            }),
        })
    }

    pub async fn should_auto_start(&self) -> bool {
        false
    }

    pub async fn set_default_auto_start(&self, enabled: bool) {
        self.inner.lock().await.config.auto_start = enabled;
    }

    pub async fn set_runtime_domain_id(&self, domain_id: u16) -> Result<()> {
        if domain_id > 232 {
            return Err(anyhow!("ROS_DOMAIN_ID 必须在 0..=232 范围内"));
        }
        self.inner.lock().await.config.domain_id = domain_id;
        Ok(())
    }

    pub async fn status(&self) -> Ros2StatusSnapshot {
        let st = self.inner.lock().await;
        Ros2StatusSnapshot {
            state: "stopped".to_string(),
            config_path: self.config_path.display().to_string(),
            config: st.config.clone(),
            started_at_ms: None,
            last_error: Some("移动端精简构建已裁剪本地 ROS 2 DDS 桥接".into()),
            monitor: Ros2MonitorSnapshot {
                node_fqn: format!(
                    "{}/{}",
                    st.config.namespace.trim_end_matches('/'),
                    st.config.node_name
                ),
                ..Default::default()
            },
        }
    }

    pub async fn update_config(&self, _patch: Ros2ConfigPatch) -> Result<Ros2StatusSnapshot> {
        Err(anyhow!("移动端精简构建不包含本地 ROS 2 DDS 桥接"))
    }

    pub async fn start(&self, _override_patch: Option<Ros2ConfigPatch>) -> Result<Ros2StatusSnapshot> {
        Err(anyhow!("移动端精简构建不包含本地 ROS 2 DDS 桥接"))
    }

    pub async fn stop(&self) -> Ros2StatusSnapshot {
        self.status().await
    }
}

#[cfg(feature = "ros2")]
impl Ros2Manager {
    pub fn load(config_path: impl AsRef<Path>, daemon_http_url: String, debug_token: Option<String>) -> Arc<Self> {
        let path = config_path.as_ref().to_path_buf();
        let config = match std::fs::read_to_string(&path) {
            Ok(raw) => match serde_json::from_str::<Ros2PersistedConfig>(&raw) {
                Ok(mut c) => {
                    c.namespace = normalize_namespace(&c.namespace);
                    if c.node_name.trim().is_empty() {
                        c.node_name = default_node_name();
                    }
                    c
                }
                Err(e) => {
                    warn!("Invalid ROS 2 config at {} ({e}); using defaults", path.display());
                    Ros2PersistedConfig::default()
                }
            },
            Err(_) => Ros2PersistedConfig::default(),
        };
        Arc::new(Self {
            config_path: path,
            daemon_http_url,
            debug_token,
            inner: Mutex::new(Ros2Inner {
                config,
                running: None,
                started_at_ms: None,
                last_error: None,
            }),
        })
    }

    pub async fn should_auto_start(&self) -> bool {
        self.inner.lock().await.config.auto_start
    }

    /// Set the in-memory default `auto_start` flag (e.g. macOS first launch before `ros2_config.json` exists)
    /// so `GET /api/ros2/status` reflects the real runtime default without writing disk prematurely.
    pub async fn set_default_auto_start(&self, enabled: bool) {
        self.inner.lock().await.config.auto_start = enabled;
    }

    /// Override `domain_id` in memory for this process (e.g. CLI `--ros2-domain-id`)
    /// without overwriting the user's persisted `secrets/ros2_config.json`.
    pub async fn set_runtime_domain_id(&self, domain_id: u16) -> Result<()> {
        if domain_id > 232 {
            return Err(anyhow!("ROS_DOMAIN_ID 必须在 0..=232 范围内"));
        }
        self.inner.lock().await.config.domain_id = domain_id;
        Ok(())
    }

    pub async fn status(&self) -> Ros2StatusSnapshot {
        let guard = self.inner.lock().await;
        self.snapshot_locked(&guard)
    }

    fn snapshot_locked(&self, st: &Ros2Inner) -> Ros2StatusSnapshot {
        let (state, monitor) = if let Some(ref br) = st.running {
            ("running".to_string(), br.monitor_snapshot())
        } else {
            let state = if st.last_error.is_some() {
                "error".to_string()
            } else {
                "stopped".to_string()
            };
            let mon = Ros2MonitorSnapshot {
                ws_connected: false,
                node_fqn: format!(
                    "{}/{}",
                    st.config.namespace.trim_end_matches('/'),
                    st.config.node_name
                ),
                published_snapshots: 0,
                published_messages: 0,
                received_commands: 0,
                discovered_nodes: Vec::new(),
                topics: topic_catalog(
                    &st.config.namespace,
                    st.config.publish_camera,
                    st.config.publish_stereo_camera,
                ),
                recent_commands: Vec::new(),
            };
            (state, mon)
        };
        Ros2StatusSnapshot {
            state,
            config_path: self.config_path.display().to_string(),
            config: st.config.clone(),
            started_at_ms: st.started_at_ms,
            last_error: st.last_error.clone(),
            monitor,
        }
    }

    fn persist_config(&self, cfg: &Ros2PersistedConfig) -> Result<()> {
        if let Some(parent) = self.config_path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create dir {}", parent.display()))?;
        }
        let body = serde_json::to_string_pretty(cfg)?;
        std::fs::write(&self.config_path, format!("{body}\n"))
            .with_context(|| format!("write {}", self.config_path.display()))?;
        Ok(())
    }

    fn to_bridge_config(&self, cfg: &Ros2PersistedConfig) -> BridgeConfig {
        BridgeConfig {
            daemon_http_url: self.daemon_http_url.clone(),
            domain_id: cfg.domain_id,
            namespace: normalize_namespace(&cfg.namespace),
            node_name: cfg.node_name.trim().to_string(),
            role: "debug".into(),
            bearer_token: self.debug_token.clone(),
            max_linear_vel_ms: cfg.max_linear_vel_ms.clamp(0.1, 3.0),
            max_angular_vel_rads: cfg.max_angular_vel_rads.clamp(0.2, 6.0),
            publish_camera: cfg.publish_camera,
            publish_stereo_camera: cfg.publish_stereo_camera,
            camera_max_fps: cfg.camera_max_fps.clamp(0.5, 30.0),
        }
    }

    fn apply_patch(cfg: &mut Ros2PersistedConfig, patch: &Ros2ConfigPatch) -> Result<()> {
        if let Some(v) = patch.auto_start {
            cfg.auto_start = v;
        }
        if let Some(d) = patch.domain_id {
            if d > 232 {
                return Err(anyhow!("ROS_DOMAIN_ID 必须在 0..=232 范围内"));
            }
            cfg.domain_id = d;
        }
        if let Some(ref ns) = patch.namespace {
            let norm = normalize_namespace(ns);
            if !norm.chars().all(|c| c.is_ascii_alphanumeric() || c == '/' || c == '_') {
                return Err(anyhow!("ROS 2 命名空间仅允许字母、数字、下划线与 `/`"));
            }
            cfg.namespace = norm;
        }
        if let Some(ref nn) = patch.node_name {
            let clean = nn.trim();
            if clean.is_empty() || !clean.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return Err(anyhow!("ROS 2 节点名仅允许字母、数字与下划线"));
            }
            cfg.node_name = clean.to_string();
        }
        if let Some(v) = patch.max_linear_vel_ms {
            if !v.is_finite() || v < 0.1 || v > 3.0 {
                return Err(anyhow!("最大线速度映射需在 0.1..=3.0 m/s"));
            }
            cfg.max_linear_vel_ms = v;
        }
        if let Some(w) = patch.max_angular_vel_rads {
            if !w.is_finite() || w < 0.2 || w > 6.0 {
                return Err(anyhow!("最大角速度映射需在 0.2..=6.0 rad/s"));
            }
            cfg.max_angular_vel_rads = w;
        }
        if let Some(v) = patch.publish_camera {
            cfg.publish_camera = v;
        }
        if let Some(v) = patch.publish_stereo_camera {
            cfg.publish_stereo_camera = v;
        }
        if let Some(fps) = patch.camera_max_fps {
            if !fps.is_finite() || fps < 0.5 || fps > 30.0 {
                return Err(anyhow!("图像发布上限帧率需在 0.5..=30 FPS"));
            }
            cfg.camera_max_fps = fps;
        }
        Ok(())
    }

    pub async fn update_config(&self, patch: Ros2ConfigPatch) -> Result<Ros2StatusSnapshot> {
        let mut st = self.inner.lock().await;
        let mut next = st.config.clone();
        Self::apply_patch(&mut next, &patch)?;
        self.persist_config(&next)?;
        st.config = next;

        let should_restart = st.running.is_some() && patch.restart_if_running.unwrap_or(true);
        if should_restart {
            if let Some(old) = st.running.take() {
                old.stop();
            }
            let bcfg = self.to_bridge_config(&st.config);
            match start_bridge(bcfg).await {
                Ok(br) => {
                    st.running = Some(br);
                    st.started_at_ms = Some(now_ms());
                    st.last_error = None;
                }
                Err(e) => {
                    st.started_at_ms = None;
                    st.last_error = Some(format!("{e:#}"));
                    return Err(e);
                }
            }
        }
        Ok(self.snapshot_locked(&st))
    }

    pub async fn start(&self, override_patch: Option<Ros2ConfigPatch>) -> Result<Ros2StatusSnapshot> {
        let mut st = self.inner.lock().await;
        if let Some(patch) = override_patch {
            let mut next = st.config.clone();
            Self::apply_patch(&mut next, &patch)?;
            self.persist_config(&next)?;
            st.config = next;
        }
        if let Some(old) = st.running.take() {
            old.stop();
        }
        let bcfg = self.to_bridge_config(&st.config);
        info!(
            domain_id = bcfg.domain_id,
            ns = %bcfg.namespace,
            node = %bcfg.node_name,
            "Starting embedded Pure-Rust ROS 2 DDS Bridge"
        );
        match start_bridge(bcfg).await {
            Ok(br) => {
                st.running = Some(br);
                st.started_at_ms = Some(now_ms());
                st.last_error = None;
                Ok(self.snapshot_locked(&st))
            }
            Err(e) => {
                st.started_at_ms = None;
                st.last_error = Some(format!("{e:#}"));
                Err(e)
            }
        }
    }

    pub async fn stop(&self) -> Ros2StatusSnapshot {
        let mut st = self.inner.lock().await;
        if let Some(old) = st.running.take() {
            info!("Stopping embedded ROS 2 DDS Bridge");
            old.stop();
        }
        st.started_at_ms = None;
        self.snapshot_locked(&st)
    }
}
