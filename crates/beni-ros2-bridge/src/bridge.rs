//! Bidirectional Pure-Rust ROS 2 DDS Bridge connecting `beni-daemon` (HTTP/WS) to ROS 2 RTPS/DDS.
//!
//! Architecture:
//! - Never steals MONDO Beni's single SDK client connection slot!
//! - Connects to persistent `beni-daemon` over localhost WS (`/ws`), MJPEG (`/api/video/stream`), and REST (`/api/...`).
//! - Publishes ALL available Beni telemetry & sensors over standard ROS 2 Humble/Iron/Jazzy topics
//!   (JointState, Body/Gimbal Imu, BatteryState, Obstacle Float32, TwistStamped, Odometry, Path, TF,
//!   Main/Stereo CompressedImage, DiagnosticArray, LED pixels, Posture, Tracking targets, Voice transcript, Status).
//! - Subscribes to ALL actionable Beni command topics (`cmd_vel`, `cmd_gimbal`, `cmd_posture`, `cmd_height`,
//!   `cmd_jump`, `cmd_mode`, `cmd_tracking`, `cmd_camera`, `say`, `voice/cancel`, `voice/utterance`, `sfx`,
//!   `led_preset`, `led_pixels`, `gesture`, `estop`, `safety_lock`, `odom/external_pose`, `odom/reset`),
//!   preserving `beni-daemon`'s safety lock and guardian resume authority.
//! - Tracks live per-topic RX/TX counters, message rates (Hz), last payload summaries, discovered peer ROS 2 nodes,
//!   and recent command execution logs for real-time Dashboard monitoring.

use crate::msgs::{
    diag6_to_cov36, quat_from_rpy, BatteryState, CompressedImage, DiagnosticArray, DiagnosticStatus,
    Header, Imu, JointState, KeyValue, MultiArrayDimension, MultiArrayLayout, Odometry, Path, Point,
    Pose, PoseStamped, PoseWithCovariance, Quaternion, RosBool, RosFloat32, RosInt32, RosString,
    TFMessage, Time, Transform, TransformStamped, Twist, TwistStamped, TwistWithCovariance,
    UInt32MultiArray, Vector3,
};
use anyhow::{anyhow, Result};
use futures_util::StreamExt;
use ros2_client::{
    entities_info::ParticipantEntitiesInfo,
    qos::{Durability, History, WhenFull},
    Context, ContextOptions, MessageTypeName, Name, NodeEvent, NodeName, NodeOptions, QosProfile,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock as StdRwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::task::JoinHandle;
use tokio_tungstenite::connect_async;
use tracing::{debug, info, warn};

pub const BENI_JOINT_NAMES: [&str; 7] = [
    "left_hip",
    "left_knee",
    "left_wheel",
    "right_hip",
    "right_knee",
    "right_wheel",
    "gimbal_yaw",
];

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn default_true() -> bool {
    true
}

fn default_camera_max_fps() -> f32 {
    10.0
}

fn default_daemon_url() -> String {
    "http://127.0.0.1:8765".into()
}

fn default_namespace() -> String {
    "/beni".into()
}

fn default_node_name() -> String {
    "beni_ros2_bridge".into()
}

fn default_role() -> String {
    "debug".into()
}

fn default_max_linear() -> f64 {
    0.8
}

fn default_max_angular() -> f64 {
    1.5
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeConfig {
    #[serde(default = "default_daemon_url")]
    pub daemon_http_url: String,
    #[serde(default)]
    pub domain_id: u16,
    #[serde(default = "default_namespace")]
    pub namespace: String,
    #[serde(default = "default_node_name")]
    pub node_name: String,
    #[serde(default = "default_role")]
    pub role: String,
    #[serde(default, skip_serializing)]
    pub bearer_token: Option<String>,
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

impl Default for BridgeConfig {
    fn default() -> Self {
        let domain_id = std::env::var("ROS_DOMAIN_ID")
            .ok()
            .and_then(|s| s.trim().parse::<u16>().ok())
            .unwrap_or(0);
        Self {
            daemon_http_url: default_daemon_url(),
            domain_id,
            namespace: default_namespace(),
            node_name: default_node_name(),
            role: default_role(),
            bearer_token: std::env::var("BENI_DEBUG_TOKEN").ok(),
            max_linear_vel_ms: default_max_linear(),
            max_angular_vel_rads: default_max_angular(),
            publish_camera: true,
            publish_stereo_camera: false,
            camera_max_fps: default_camera_max_fps(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ros2TopicMetric {
    pub name: String,
    pub direction: String, // "pub" | "sub"
    pub msg_type: String,
    pub description: String,
    pub count: u64,
    pub hz: f32,
    pub last_ms: Option<u64>,
    pub last_preview: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ros2CommandLogEntry {
    pub ts_ms: u64,
    pub topic: String,
    pub summary: String,
    pub ok: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Ros2MonitorSnapshot {
    pub ws_connected: bool,
    pub node_fqn: String,
    pub published_snapshots: u64,
    pub published_messages: u64,
    pub received_commands: u64,
    pub discovered_nodes: Vec<String>,
    pub topics: Vec<Ros2TopicMetric>,
    pub recent_commands: Vec<Ros2CommandLogEntry>,
}

struct TopicTracker {
    meta: Ros2TopicMetric,
    last_instant: Option<Instant>,
}

struct BridgeMonitor {
    ws_connected: AtomicBool,
    node_fqn: String,
    published_snapshots: Arc<AtomicU64>,
    published_messages: AtomicU64,
    received_commands: Arc<AtomicU64>,
    topics: StdRwLock<BTreeMap<String, TopicTracker>>,
    discovered_nodes: StdRwLock<BTreeSet<String>>,
    recent_commands: StdRwLock<VecDeque<Ros2CommandLogEntry>>,
}

impl BridgeMonitor {
    fn new(
        node_fqn: String,
        published_snapshots: Arc<AtomicU64>,
        received_commands: Arc<AtomicU64>,
    ) -> Self {
        Self {
            ws_connected: AtomicBool::new(false),
            node_fqn,
            published_snapshots,
            published_messages: AtomicU64::new(0),
            received_commands,
            topics: StdRwLock::new(BTreeMap::new()),
            discovered_nodes: StdRwLock::new(BTreeSet::new()),
            recent_commands: StdRwLock::new(VecDeque::with_capacity(32)),
        }
    }

    fn register_topic(&self, name: &str, direction: &str, msg_type: &str, description: &str) {
        if let Ok(mut map) = self.topics.write() {
            map.insert(
                name.to_string(),
                TopicTracker {
                    meta: Ros2TopicMetric {
                        name: name.to_string(),
                        direction: direction.to_string(),
                        msg_type: msg_type.to_string(),
                        description: description.to_string(),
                        count: 0,
                        hz: 0.0,
                        last_ms: None,
                        last_preview: String::new(),
                    },
                    last_instant: None,
                },
            );
        }
    }

    fn record_pub(&self, topic: &str, preview: String) {
        self.published_messages.fetch_add(1, Ordering::Relaxed);
        let now = Instant::now();
        let ts = now_ms();
        if let Ok(mut map) = self.topics.write() {
            if let Some(tr) = map.get_mut(topic) {
                if let Some(prev) = tr.last_instant {
                    let dt = now.duration_since(prev).as_secs_f32();
                    if dt > 0.001 {
                        let inst_hz = (1.0 / dt).min(200.0);
                        tr.meta.hz = if tr.meta.hz == 0.0 {
                            inst_hz
                        } else {
                            tr.meta.hz * 0.75 + inst_hz * 0.25
                        };
                    }
                }
                tr.last_instant = Some(now);
                tr.meta.count += 1;
                tr.meta.last_ms = Some(ts);
                tr.meta.last_preview = preview;
            }
        }
    }

    fn record_sub(&self, topic: &str, summary: String, ok: bool, error: Option<String>) {
        self.received_commands.fetch_add(1, Ordering::Relaxed);
        let now = Instant::now();
        let ts = now_ms();
        if let Ok(mut map) = self.topics.write() {
            if let Some(tr) = map.get_mut(topic) {
                if let Some(prev) = tr.last_instant {
                    let dt = now.duration_since(prev).as_secs_f32();
                    if dt > 0.001 {
                        let inst_hz = (1.0 / dt).min(200.0);
                        tr.meta.hz = if tr.meta.hz == 0.0 {
                            inst_hz
                        } else {
                            tr.meta.hz * 0.7 + inst_hz * 0.3
                        };
                    }
                }
                tr.last_instant = Some(now);
                tr.meta.count += 1;
                tr.meta.last_ms = Some(ts);
                tr.meta.last_preview = summary.clone();
            }
        }
        if let Ok(mut log) = self.recent_commands.write() {
            log.push_front(Ros2CommandLogEntry {
                ts_ms: ts,
                topic: topic.to_string(),
                summary,
                ok,
                error,
            });
            while log.len() > 25 {
                log.pop_back();
            }
        }
    }

    fn note_participant(&self, info: &ParticipantEntitiesInfo) {
        if let Ok(mut set) = self.discovered_nodes.write() {
            for n in info.nodes() {
                let fqn = n.fully_qualified_name();
                if fqn != self.node_fqn && !fqn.is_empty() {
                    set.insert(fqn);
                }
            }
        }
    }

    fn snapshot(&self) -> Ros2MonitorSnapshot {
        let now = Instant::now();
        let topics = self
            .topics
            .read()
            .map(|m| {
                m.values()
                    .map(|tr| {
                        let mut meta = tr.meta.clone();
                        // Decay stale Hz to 0 after 4s of inactivity
                        if let Some(prev) = tr.last_instant {
                            if now.duration_since(prev) > Duration::from_secs(4) {
                                meta.hz = 0.0;
                            }
                        }
                        meta
                    })
                    .collect()
            })
            .unwrap_or_default();
        let discovered_nodes = self
            .discovered_nodes
            .read()
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default();
        let recent_commands = self
            .recent_commands
            .read()
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default();
        Ros2MonitorSnapshot {
            ws_connected: self.ws_connected.load(Ordering::Relaxed),
            node_fqn: self.node_fqn.clone(),
            published_snapshots: self.published_snapshots.load(Ordering::Relaxed),
            published_messages: self.published_messages.load(Ordering::Relaxed),
            received_commands: self.received_commands.load(Ordering::Relaxed),
            discovered_nodes,
            topics,
            recent_commands,
        }
    }
}

pub struct RunningRos2Bridge {
    pub published_snapshots: Arc<AtomicU64>,
    pub received_commands: Arc<AtomicU64>,
    monitor: Arc<BridgeMonitor>,
    shutdown: Arc<AtomicBool>,
    tasks: Vec<JoinHandle<()>>,
    // Keep `Node` alive (dropped before `_context`) so `ros_discovery_info` stays advertised
    // and `NodeEvent::ParticipantEntities` peer discovery remains active.
    _node: ros2_client::Node,
    _context: Context,
}

impl RunningRos2Bridge {
    pub fn monitor_snapshot(&self) -> Ros2MonitorSnapshot {
        self.monitor.snapshot()
    }

    pub fn stop(self) {
        self.shutdown.store(true, Ordering::Relaxed);
        for t in self.tasks {
            t.abort();
        }
    }
}

pub fn reliable_qos() -> QosProfile {
    QosProfile::publisher_default()
        .reliability_reliable(WhenFull::DEFAULT)
        .durability(Durability::Volatile)
        .history(History::KeepLast { depth: 10 })
}

pub fn sensor_qos() -> QosProfile {
    QosProfile::publisher_default()
        .reliability_reliable(WhenFull::DEFAULT)
        .durability(Durability::Volatile)
        .history(History::KeepLast { depth: 10 })
}

pub fn normalize_namespace(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "/" {
        return "/".to_string();
    }
    let with_leading = if trimmed.starts_with('/') {
        trimmed.to_string()
    } else {
        format!("/{trimmed}")
    };
    let clean = with_leading.trim_end_matches('/').to_string();
    if clean.is_empty() {
        "/".to_string()
    } else {
        clean
    }
}

fn full_topic_path(ns: &str, base: &str) -> String {
    if ns == "/" {
        format!("/{}", base.trim_start_matches('/'))
    } else {
        format!("{}/{}", ns.trim_end_matches('/'), base.trim_start_matches('/'))
    }
}

/// Static topic catalog preview (useful when the bridge is stopped so Dashboard still shows what will be exposed).
pub fn topic_catalog(namespace: &str, publish_camera: bool, publish_stereo_camera: bool) -> Vec<Ros2TopicMetric> {
    let ns = normalize_namespace(namespace);
    let mut rows = Vec::new();
    let mut add = |name: String, dir: &str, msg_type: &str, desc: &str| {
        rows.push(Ros2TopicMetric {
            name,
            direction: dir.to_string(),
            msg_type: msg_type.to_string(),
            description: desc.to_string(),
            count: 0,
            hz: 0.0,
            last_ms: None,
            last_preview: String::new(),
        });
    };
    // Publishers
    add(full_topic_path(&ns, "joint_states"), "pub", "sensor_msgs/msg/JointState", "7 轴轮腿与云台关节状态");
    add(full_topic_path(&ns, "imu/body"), "pub", "sensor_msgs/msg/Imu", "机身 6 轴 IMU 与姿态四元数");
    add(full_topic_path(&ns, "imu/gimbal"), "pub", "sensor_msgs/msg/Imu", "云台 IMU 与朝向四元数");
    add(full_topic_path(&ns, "battery_state"), "pub", "sensor_msgs/msg/BatteryState", "电池电量、电压与温度");
    add(full_topic_path(&ns, "obstacle_distance"), "pub", "std_msgs/msg/Float32", "前方障碍距离（米）");
    add(full_topic_path(&ns, "odom_twist"), "pub", "geometry_msgs/msg/TwistStamped", "机体线速度与角速度");
    add(full_topic_path(&ns, "odom"), "pub", "nav_msgs/msg/Odometry", "融合 3D 里程计位姿与协方差");
    add(full_topic_path(&ns, "odom/path"), "pub", "nav_msgs/msg/Path", "历史里程计轨迹路径");
    add("/tf".into(), "pub", "tf2_msgs/msg/TFMessage", "动态坐标变换 (odom → base_link → gimbal_link → camera)");
    if publish_camera {
        add(full_topic_path(&ns, "camera/main/image_raw/compressed"), "pub", "sensor_msgs/msg/CompressedImage", "主摄实时 JPEG 图像流");
    }
    if publish_stereo_camera {
        add(full_topic_path(&ns, "camera/stereo/image_raw/compressed"), "pub", "sensor_msgs/msg/CompressedImage", "双目实时 JPEG 图像流");
    }
    add(full_topic_path(&ns, "diagnostics"), "pub", "diagnostic_msgs/msg/DiagnosticArray", "HMS 故障、链路、调度与定位诊断");
    add(full_topic_path(&ns, "led/pixels"), "pub", "std_msgs/msg/UInt32MultiArray", "14 颗 RGBW 眼灯实时像素");
    add(full_topic_path(&ns, "posture"), "pub", "std_msgs/msg/String", "姿态、高度、安全锁与任务模式 JSON");
    add(full_topic_path(&ns, "tracking/targets"), "pub", "std_msgs/msg/String", "视觉追踪目标列表 JSON");
    add(full_topic_path(&ns, "voice/transcript"), "pub", "std_msgs/msg/String", "语音交互实时转写事件 JSON");
    add(full_topic_path(&ns, "status"), "pub", "std_msgs/msg/String", "全量机身综合状态摘要 JSON");

    // Subscribers
    add(full_topic_path(&ns, "cmd_vel"), "sub", "geometry_msgs/msg/Twist", "底盘速度指令 (linear.x / angular.z)");
    add(full_topic_path(&ns, "cmd_gimbal"), "sub", "geometry_msgs/msg/Vector3", "云台偏航与俯仰指令 (x=yaw, y=pitch)");
    add(full_topic_path(&ns, "cmd_posture"), "sub", "std_msgs/msg/String", "姿态切换 (stand/crouch/stowed 或 JSON)");
    add(full_topic_path(&ns, "cmd_height"), "sub", "std_msgs/msg/Float32", "机身高度指令 (0..31 或 0..1 归一化)");
    add(full_topic_path(&ns, "cmd_jump"), "sub", "std_msgs/msg/Bool", "跳跃触发 (受安全锁约束)");
    add(full_topic_path(&ns, "cmd_mode"), "sub", "std_msgs/msg/String", "任务模式 (manual/spotlight/follow/dock)");
    add(full_topic_path(&ns, "cmd_tracking"), "sub", "std_msgs/msg/Int32", "锁定视觉目标 ID (-1/255 停止追踪)");
    add(full_topic_path(&ns, "cmd_camera"), "sub", "std_msgs/msg/String", "相机与预览控制 (preview_on/stereo/off/photo)");
    add(full_topic_path(&ns, "say"), "sub", "std_msgs/msg/String", "扬声器 TTS 语音播报");
    add(full_topic_path(&ns, "voice/cancel"), "sub", "std_msgs/msg/Bool", "打断当前语音播报");
    add(full_topic_path(&ns, "voice/utterance"), "sub", "std_msgs/msg/String", "下发对话/Agent 语义指令");
    add(full_topic_path(&ns, "sfx"), "sub", "std_msgs/msg/Int32", "播放机身内置音效 ID (0/1/...)");
    add(full_topic_path(&ns, "led_preset"), "sub", "std_msgs/msg/String", "切换眼灯灯效预设");
    add(full_topic_path(&ns, "led_pixels"), "sub", "std_msgs/msg/UInt32MultiArray", "直写 14 颗 RGBW 眼灯像素");
    add(full_topic_path(&ns, "gesture"), "sub", "std_msgs/msg/String", "执行陪伴动作 (nod/shake_head/...)");
    add(full_topic_path(&ns, "estop"), "sub", "std_msgs/msg/Bool", "急停锁定 (仅 true 生效，绝不绕过监护恢复)");
    add(full_topic_path(&ns, "safety_lock"), "sub", "std_msgs/msg/Bool", "切换唯一安全锁 (限制跳跃与 >1 m/s)");
    add(full_topic_path(&ns, "odom/external_pose"), "sub", "geometry_msgs/msg/PoseStamped", "外部 SLAM/动捕位姿注入融合");
    add(full_topic_path(&ns, "odom/reset"), "sub", "std_msgs/msg/Bool", "重置里程计原点");
    rows
}

/// Create a ROS 2 DDS `Context` that works reliably even on Windows hosts with
/// disconnected/virtual/Fake-IP TUN adapters where default `rustdds` multicast
/// binding hits `WSAEADDRNOTAVAIL` (Os error 10049).
pub fn create_ros2_context(domain_id: u16) -> Result<Context> {
    match Context::with_options(ContextOptions::new().domain_id(domain_id)) {
        Ok(ctx) => Ok(ctx),
        Err(initial_err) => {
            let bindable = discover_bindable_dds_ipv4s();
            warn!(
                domain_id,
                ?bindable,
                err = ?initial_err,
                "Default ROS 2 DDS context failed; retrying with filtered bindable IPv4 interfaces"
            );
            if !bindable.is_empty() {
                if let Ok(dp) = rustdds::DomainParticipantBuilder::new(domain_id)
                    .with_only_networks(bindable.iter().copied())
                    .build()
                {
                    if let Ok(ctx) = Context::from_domain_participant(dp) {
                        return Ok(ctx);
                    }
                }
            }
            let dp = rustdds::DomainParticipantBuilder::new(domain_id)
                .with_only_networks([std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)])
                .build()
                .map_err(|e| {
                    anyhow!(
                        "Failed to create ROS 2 DDS context (domain={domain_id}): initial={initial_err:?}, loopback_fallback={e:?}"
                    )
                })?;
            Context::from_domain_participant(dp).map_err(|e| {
                anyhow!("Failed to wrap ROS 2 DDS participant (domain={domain_id}): {e:?}")
            })
        }
    }
}

fn is_bindable_multicast_ipv4(ip: std::net::Ipv4Addr) -> bool {
    let Ok(sock) = std::net::UdpSocket::bind((ip, 0)) else {
        return false;
    };
    sock.set_multicast_loop_v4(true).is_ok()
}

fn discover_bindable_dds_ipv4s() -> Vec<std::net::IpAddr> {
    use std::net::{IpAddr, Ipv4Addr, UdpSocket};

    let mut candidates: Vec<Ipv4Addr> = Vec::new();
    let is_rfc1918 = |ip: Ipv4Addr| {
        let [a, b, _, _] = ip.octets();
        a == 10 || (a == 192 && b == 168) || (a == 172 && (16..=31).contains(&b))
    };
    let mut push_unique = |ip: Ipv4Addr, allow_non_rfc1918: bool| {
        let [a, b, _, _] = ip.octets();
        let is_proxy_fake_ip = a == 198 && (b == 18 || b == 19);
        let is_cgnat = a == 100 && (64..=127).contains(&b);
        if ip.is_unspecified()
            || ip.is_link_local()
            || ip.is_multicast()
            || ip.is_broadcast()
            || is_proxy_fake_ip
            || is_cgnat
        {
            return;
        }
        if !allow_non_rfc1918 && !ip.is_loopback() && !is_rfc1918(ip) {
            return;
        }
        if !candidates.contains(&ip) && is_bindable_multicast_ipv4(ip) {
            candidates.push(ip);
        }
    };

    for target in ["192.168.1.1:80", "10.0.0.1:80", "1.1.1.1:80"] {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(target).is_ok() {
                if let Ok(addr) = sock.local_addr() {
                    if let IpAddr::V4(ip) = addr.ip() {
                        push_unique(ip, false);
                    }
                }
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = std::process::Command::new("ipconfig");
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        if let Ok(out) = cmd.output() {
            if out.status.success() {
                let mut current_virtual = false;
                for line in String::from_utf8_lossy(&out.stdout).lines() {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if !line.starts_with(' ') && !line.starts_with('\t') && trimmed.ends_with(':') {
                        let lower = trimmed.to_ascii_lowercase();
                        current_virtual = lower.contains("vpn")
                            || lower.contains("radmin")
                            || lower.contains("tailscale")
                            || lower.contains("mihomo")
                            || lower.contains("clash")
                            || lower.contains("vethernet")
                            || lower.contains("wsl")
                            || lower.contains("hyper-v")
                            || lower.contains("vmware")
                            || lower.contains("virtualbox")
                            || lower.contains("wintun");
                        continue;
                    }
                    if !current_virtual && trimmed.contains("IPv4") {
                        if let Some((_, rhs)) = trimmed.split_once(':') {
                            let token = rhs
                                .trim()
                                .split(|c: char| !c.is_ascii_digit() && c != '.')
                                .next()
                                .unwrap_or("");
                            if let Ok(ip) = token.parse::<Ipv4Addr>() {
                                push_unique(ip, false);
                            }
                        }
                    }
                }
            }
        }
    }

    push_unique(Ipv4Addr::LOCALHOST, true);
    candidates.into_iter().map(IpAddr::V4).collect()
}

pub async fn start_bridge(cfg: BridgeConfig) -> Result<RunningRos2Bridge> {
    let context = create_ros2_context(cfg.domain_id)?;

    let topic_ns_str = normalize_namespace(&cfg.namespace);
    let topic_ns = topic_ns_str.as_str();

    let mut node = context
        .new_node(
            NodeName::new(topic_ns, &cfg.node_name)
                .map_err(|e| anyhow!("Invalid ROS 2 node name: {e:?}"))?,
            NodeOptions::new().enable_rosout(true),
        )
        .map_err(|e| anyhow!("Failed to create ROS 2 node: {e:?}"))?;

    let node_fqn = node.fully_qualified_name();
    let mut tasks = Vec::new();
    let shutdown = Arc::new(AtomicBool::new(false));
    let published_snapshots = Arc::new(AtomicU64::new(0));
    let received_commands = Arc::new(AtomicU64::new(0));
    let monitor = Arc::new(BridgeMonitor::new(
        node_fqn.clone(),
        published_snapshots.clone(),
        received_commands.clone(),
    ));

    for row in topic_catalog(topic_ns, cfg.publish_camera, cfg.publish_stereo_camera) {
        monitor.register_topic(&row.name, &row.direction, &row.msg_type, &row.description);
    }

    // Spin ROS 2 node discovery & parameter graph on Tokio runtime
    let spinner = node
        .spinner()
        .map_err(|e| anyhow!("Failed to create ROS 2 spinner: {e:?}"))?;
    let status_rx = node.status_receiver();
    tasks.push(tokio::spawn(async move {
        let _ = spinner.spin().await;
    }));

    // Track discovered peer ROS 2 nodes in real time
    if let Some(rx) = status_rx {
        let mon = monitor.clone();
        let stop_flag = shutdown.clone();
        tasks.push(tokio::spawn(async move {
            while !stop_flag.load(Ordering::Relaxed) {
                match rx.recv().await {
                    Ok(NodeEvent::ParticipantEntities(pe)) => mon.note_participant(&pe),
                    Ok(NodeEvent::Graph(_)) => {}
                    Err(_) => break,
                }
            }
        }));
    }

    let qos = sensor_qos();
    let cmd_qos = reliable_qos();

    let mk_topic = |node: &ros2_client::Node,
                    ns_str: &str,
                    base: &str,
                    pkg: &str,
                    msg: &str,
                    q: &QosProfile|
     -> Result<rustdds::Topic> {
        let (full_ns, leaf) = match base.rsplit_once('/') {
            Some((sub, leaf)) => {
                let prefix = ns_str.trim_end_matches('/');
                (format!("{prefix}/{sub}"), leaf)
            }
            None => (ns_str.to_string(), base),
        };
        let name = Name::new(&full_ns, leaf).map_err(|e| anyhow!("Topic name {full_ns}/{leaf}: {e:?}"))?;
        node.create_topic(&name, MessageTypeName::new(pkg, msg), q)
            .map_err(|e| anyhow!("Create topic {full_ns}/{leaf}: {e:?}"))
    };

    // --- Publishers (Beni -> ROS 2) ---
    let p_joints = full_topic_path(topic_ns, "joint_states");
    let p_imu_body = full_topic_path(topic_ns, "imu/body");
    let p_imu_gimbal = full_topic_path(topic_ns, "imu/gimbal");
    let p_battery = full_topic_path(topic_ns, "battery_state");
    let p_obstacle = full_topic_path(topic_ns, "obstacle_distance");
    let p_twist = full_topic_path(topic_ns, "odom_twist");
    let p_odom = full_topic_path(topic_ns, "odom");
    let p_path = full_topic_path(topic_ns, "odom/path");
    let p_tf = "/tf".to_string();
    let p_diag = full_topic_path(topic_ns, "diagnostics");
    let p_led_pixels = full_topic_path(topic_ns, "led/pixels");
    let p_posture = full_topic_path(topic_ns, "posture");
    let p_targets = full_topic_path(topic_ns, "tracking/targets");
    let p_transcript = full_topic_path(topic_ns, "voice/transcript");
    let p_status = full_topic_path(topic_ns, "status");

    let t_joints = mk_topic(&node, topic_ns, "joint_states", "sensor_msgs", "JointState", &qos)?;
    let t_imu_body = mk_topic(&node, topic_ns, "imu/body", "sensor_msgs", "Imu", &qos)?;
    let t_imu_gimbal = mk_topic(&node, topic_ns, "imu/gimbal", "sensor_msgs", "Imu", &qos)?;
    let t_battery = mk_topic(&node, topic_ns, "battery_state", "sensor_msgs", "BatteryState", &qos)?;
    let t_obstacle = mk_topic(&node, topic_ns, "obstacle_distance", "std_msgs", "Float32", &qos)?;
    let t_twist = mk_topic(&node, topic_ns, "odom_twist", "geometry_msgs", "TwistStamped", &qos)?;
    let t_odom = mk_topic(&node, topic_ns, "odom", "nav_msgs", "Odometry", &qos)?;
    let t_path = mk_topic(&node, topic_ns, "odom/path", "nav_msgs", "Path", &qos)?;
    let t_tf = mk_topic(&node, "/", "tf", "tf2_msgs", "TFMessage", &qos)?;
    let t_diag = mk_topic(&node, topic_ns, "diagnostics", "diagnostic_msgs", "DiagnosticArray", &qos)?;
    let t_led_pixels = mk_topic(&node, topic_ns, "led/pixels", "std_msgs", "UInt32MultiArray", &qos)?;
    let t_posture = mk_topic(&node, topic_ns, "posture", "std_msgs", "String", &qos)?;
    let t_targets = mk_topic(&node, topic_ns, "tracking/targets", "std_msgs", "String", &qos)?;
    let t_transcript = mk_topic(&node, topic_ns, "voice/transcript", "std_msgs", "String", &qos)?;
    let t_status = mk_topic(&node, topic_ns, "status", "std_msgs", "String", &qos)?;

    let pub_joints = node.create_publisher::<JointState>(&t_joints, Some(qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let pub_imu_body = node.create_publisher::<Imu>(&t_imu_body, Some(qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let pub_imu_gimbal = node.create_publisher::<Imu>(&t_imu_gimbal, Some(qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let pub_battery = node.create_publisher::<BatteryState>(&t_battery, Some(qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let pub_obstacle = node.create_publisher::<RosFloat32>(&t_obstacle, Some(qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let pub_twist = node.create_publisher::<TwistStamped>(&t_twist, Some(qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let pub_odom = node.create_publisher::<Odometry>(&t_odom, Some(qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let pub_path = node.create_publisher::<Path>(&t_path, Some(qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let pub_tf = node.create_publisher::<TFMessage>(&t_tf, Some(qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let pub_diag = node.create_publisher::<DiagnosticArray>(&t_diag, Some(qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let pub_led_pixels = node.create_publisher::<UInt32MultiArray>(&t_led_pixels, Some(qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let pub_posture = node.create_publisher::<RosString>(&t_posture, Some(qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let pub_targets = node.create_publisher::<RosString>(&t_targets, Some(qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let pub_transcript = node.create_publisher::<RosString>(&t_transcript, Some(qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let pub_status = node.create_publisher::<RosString>(&t_status, Some(qos.clone())).map_err(|e| anyhow!("{e:?}"))?;

    // Optional camera compressed image publishers
    let pub_cam_main = if cfg.publish_camera {
        let t = mk_topic(&node, topic_ns, "camera/main/image_raw/compressed", "sensor_msgs", "CompressedImage", &qos)?;
        Some((
            full_topic_path(topic_ns, "camera/main/image_raw/compressed"),
            node.create_publisher::<CompressedImage>(&t, Some(qos.clone())).map_err(|e| anyhow!("{e:?}"))?,
        ))
    } else {
        None
    };
    let pub_cam_stereo = if cfg.publish_stereo_camera {
        let t = mk_topic(&node, topic_ns, "camera/stereo/image_raw/compressed", "sensor_msgs", "CompressedImage", &qos)?;
        Some((
            full_topic_path(topic_ns, "camera/stereo/image_raw/compressed"),
            node.create_publisher::<CompressedImage>(&t, Some(qos.clone())).map_err(|e| anyhow!("{e:?}"))?,
        ))
    } else {
        None
    };

    // --- Subscribers (ROS 2 -> Beni) ---
    let sub_cmd_vel = node.create_subscription::<Twist>(&mk_topic(&node, topic_ns, "cmd_vel", "geometry_msgs", "Twist", &cmd_qos)?, Some(cmd_qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let sub_cmd_gimbal = node.create_subscription::<Vector3>(&mk_topic(&node, topic_ns, "cmd_gimbal", "geometry_msgs", "Vector3", &cmd_qos)?, Some(cmd_qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let sub_cmd_posture = node.create_subscription::<RosString>(&mk_topic(&node, topic_ns, "cmd_posture", "std_msgs", "String", &cmd_qos)?, Some(cmd_qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let sub_cmd_height = node.create_subscription::<RosFloat32>(&mk_topic(&node, topic_ns, "cmd_height", "std_msgs", "Float32", &cmd_qos)?, Some(cmd_qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let sub_cmd_jump = node.create_subscription::<RosBool>(&mk_topic(&node, topic_ns, "cmd_jump", "std_msgs", "Bool", &cmd_qos)?, Some(cmd_qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let sub_cmd_mode = node.create_subscription::<RosString>(&mk_topic(&node, topic_ns, "cmd_mode", "std_msgs", "String", &cmd_qos)?, Some(cmd_qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let sub_cmd_tracking = node.create_subscription::<RosInt32>(&mk_topic(&node, topic_ns, "cmd_tracking", "std_msgs", "Int32", &cmd_qos)?, Some(cmd_qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let sub_cmd_camera = node.create_subscription::<RosString>(&mk_topic(&node, topic_ns, "cmd_camera", "std_msgs", "String", &cmd_qos)?, Some(cmd_qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let sub_say = node.create_subscription::<RosString>(&mk_topic(&node, topic_ns, "say", "std_msgs", "String", &cmd_qos)?, Some(cmd_qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let sub_voice_cancel = node.create_subscription::<RosBool>(&mk_topic(&node, topic_ns, "voice/cancel", "std_msgs", "Bool", &cmd_qos)?, Some(cmd_qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let sub_voice_utterance = node.create_subscription::<RosString>(&mk_topic(&node, topic_ns, "voice/utterance", "std_msgs", "String", &cmd_qos)?, Some(cmd_qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let sub_sfx = node.create_subscription::<RosInt32>(&mk_topic(&node, topic_ns, "sfx", "std_msgs", "Int32", &cmd_qos)?, Some(cmd_qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let sub_led = node.create_subscription::<RosString>(&mk_topic(&node, topic_ns, "led_preset", "std_msgs", "String", &cmd_qos)?, Some(cmd_qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let sub_led_pixels = node.create_subscription::<UInt32MultiArray>(&mk_topic(&node, topic_ns, "led_pixels", "std_msgs", "UInt32MultiArray", &cmd_qos)?, Some(cmd_qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let sub_gesture = node.create_subscription::<RosString>(&mk_topic(&node, topic_ns, "gesture", "std_msgs", "String", &cmd_qos)?, Some(cmd_qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let sub_estop = node.create_subscription::<RosBool>(&mk_topic(&node, topic_ns, "estop", "std_msgs", "Bool", &cmd_qos)?, Some(cmd_qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let sub_safety_lock = node.create_subscription::<RosBool>(&mk_topic(&node, topic_ns, "safety_lock", "std_msgs", "Bool", &cmd_qos)?, Some(cmd_qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let sub_ext_pose = node.create_subscription::<PoseStamped>(&mk_topic(&node, topic_ns, "odom/external_pose", "geometry_msgs", "PoseStamped", &cmd_qos)?, Some(cmd_qos.clone())).map_err(|e| anyhow!("{e:?}"))?;
    let sub_odom_reset = node.create_subscription::<RosBool>(&mk_topic(&node, topic_ns, "odom/reset", "std_msgs", "Bool", &cmd_qos)?, Some(cmd_qos.clone())).map_err(|e| anyhow!("{e:?}"))?;

    info!(
        "Pure-Rust ROS 2 DDS Bridge online (ROS_DOMAIN_ID={}, node={}, ns={}, daemon={}, pub_cam={})",
        cfg.domain_id, node_fqn, topic_ns, cfg.daemon_http_url, cfg.publish_camera
    );

    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()?;
    let stream_http = reqwest::Client::builder().build()?;
    let base_http = cfg.daemon_http_url.trim_end_matches('/').to_string();

    // --- Task 1: Telemetry WS stream from beni-daemon -> ROS 2 Publishers ---
    {
        let ws_url = base_http
            .replacen("https://", "wss://", 1)
            .replacen("http://", "ws://", 1)
            + "/ws";
        let stop_flag = shutdown.clone();
        let pub_counter = published_snapshots.clone();
        let mon = monitor.clone();
        let names = PubTopicNames {
            joints: p_joints,
            imu_body: p_imu_body,
            imu_gimbal: p_imu_gimbal,
            battery: p_battery,
            obstacle: p_obstacle,
            twist: p_twist,
            odom: p_odom,
            path: p_path,
            tf: p_tf,
            diag: p_diag,
            led_pixels: p_led_pixels,
            posture: p_posture,
            targets: p_targets,
            transcript: p_transcript,
            status: p_status,
        };
        let pubs = SnapshotPublishers {
            joints: pub_joints,
            imu_body: pub_imu_body,
            imu_gimbal: pub_imu_gimbal,
            battery: pub_battery,
            obstacle: pub_obstacle,
            twist: pub_twist,
            odom: pub_odom,
            path: pub_path,
            tf: pub_tf,
            diag: pub_diag,
            led_pixels: pub_led_pixels,
            posture: pub_posture,
            targets: pub_targets,
            transcript: pub_transcript,
            status: pub_status,
        };
        tasks.push(tokio::spawn(async move {
            let mut last_transcript_id = String::new();
            while !stop_flag.load(Ordering::Relaxed) {
                match connect_async(&ws_url).await {
                    Ok((mut ws, _)) => {
                        mon.ws_connected.store(true, Ordering::Relaxed);
                        info!("ROS 2 bridge connected to beni-daemon WS at {ws_url}");
                        while !stop_flag.load(Ordering::Relaxed) {
                            match ws.next().await {
                                Some(Ok(msg)) if msg.is_text() => {
                                    let Ok(txt) = msg.to_text() else { continue };
                                    let Ok(env) = serde_json::from_str::<Value>(txt) else { continue };
                                    let ev_type = env.get("type").and_then(Value::as_str).unwrap_or("");
                                    if ev_type == "transcript" {
                                        if let Some(entry) = env.get("data") {
                                            let id = entry.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                                            if !id.is_empty() && id != last_transcript_id {
                                                last_transcript_id = id;
                                                let txt_preview = entry
                                                    .get("text")
                                                    .and_then(Value::as_str)
                                                    .unwrap_or("")
                                                    .chars()
                                                    .take(36)
                                                    .collect::<String>();
                                                if pubs.transcript.async_publish(RosString { data: entry.to_string() }).await.is_ok() {
                                                    mon.record_pub(&names.transcript, txt_preview);
                                                }
                                            }
                                        }
                                        continue;
                                    }
                                    if ev_type != "snapshot" {
                                        continue;
                                    }
                                    let Some(snap) = env.get("data") else { continue };
                                    publish_snapshot(snap, &pubs, &names, &mon, &mut last_transcript_id).await;
                                    pub_counter.fetch_add(1, Ordering::Relaxed);
                                }
                                Some(Ok(_)) => continue,
                                _ => break,
                            }
                        }
                        mon.ws_connected.store(false, Ordering::Relaxed);
                    }
                    Err(e) => {
                        mon.ws_connected.store(false, Ordering::Relaxed);
                        debug!("Waiting for beni-daemon WS ({ws_url}): {e}");
                    }
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }));
    }

    // --- Optional Camera MJPEG -> ROS 2 CompressedImage publishers ---
    let max_fps = cfg.camera_max_fps.clamp(0.5, 30.0);
    if let Some((topic_name, pub_img)) = pub_cam_main {
        tasks.push(spawn_camera_mjpeg_task(
            stream_http.clone(),
            format!("{base_http}/api/video/stream?camera=main"),
            "camera_main_link".to_string(),
            topic_name,
            pub_img,
            max_fps,
            monitor.clone(),
            shutdown.clone(),
        ));
    }
    if let Some((topic_name, pub_img)) = pub_cam_stereo {
        tasks.push(spawn_camera_mjpeg_task(
            stream_http.clone(),
            format!("{base_http}/api/video/stream?camera=stereo"),
            "camera_stereo_link".to_string(),
            topic_name,
            pub_img,
            max_fps,
            monitor.clone(),
            shutdown.clone(),
        ));
    }

    // Helper for authorized HTTP POST to beni-daemon with error capture for Monitor UI
    async fn post_daemon_tracked(
        http: &reqwest::Client,
        url: &str,
        role: &str,
        token: Option<&str>,
        body: Value,
        mon: &BridgeMonitor,
        topic: &str,
        summary: String,
    ) {
        let mut req = http.post(url).header("x-beni-role", role).json(&body);
        if let Some(tok) = token {
            req = req.bearer_auth(tok);
        }
        match req.send().await {
            Ok(resp) if resp.status().is_success() => {
                mon.record_sub(topic, summary, true, None);
            }
            Ok(resp) => {
                let status = resp.status();
                let txt = resp.text().await.unwrap_or_default();
                let err = format!("HTTP {status}: {}", txt.chars().take(120).collect::<String>());
                warn!("ROS 2 bridge -> beni-daemon POST {url} rejected: {err}");
                mon.record_sub(topic, summary, false, Some(err));
            }
            Err(e) => {
                let err = format!("{e}");
                warn!("ROS 2 bridge -> beni-daemon POST {url} failed: {err}");
                mon.record_sub(topic, summary, false, Some(err));
            }
        }
    }

    // --- Sub 1: `cmd_vel` -> `/api/joystick/intent` ---
    {
        let h = http.clone();
        let url = format!("{base_http}/api/joystick/intent");
        let topic = full_topic_path(topic_ns, "cmd_vel");
        let role = cfg.role.clone();
        let tok = cfg.bearer_token.clone();
        let max_v = cfg.max_linear_vel_ms.max(0.1);
        let max_w = cfg.max_angular_vel_rads.max(0.1);
        let mon = monitor.clone();
        let stop_flag = shutdown.clone();
        tasks.push(tokio::spawn(async move {
            let stream = sub_cmd_vel.async_stream();
            tokio::pin!(stream);
            while !stop_flag.load(Ordering::Relaxed) {
                match stream.next().await {
                    Some(Ok((twist, _))) => {
                        let boost = twist.linear.x.abs() > 1.0;
                        let scale_v = if boost { max_v.max(1.8) } else { max_v };
                        let forward = (twist.linear.x / scale_v).clamp(-1.0, 1.0);
                        let turn = (-twist.angular.z / max_w).clamp(-1.0, 1.0);
                        let summary = format!(
                            "vx={:.2} m/s wz={:.2} rad/s{}",
                            twist.linear.x,
                            twist.angular.z,
                            if boost { " [boost]" } else { "" }
                        );
                        post_daemon_tracked(
                            &h,
                            &url,
                            &role,
                            tok.as_deref(),
                            json!({
                                "forward": forward,
                                "turn": turn,
                                "gimbal_yaw": 0.0,
                                "pitch": 0.0,
                                "boost": boost
                            }),
                            &mon,
                            &topic,
                            summary,
                        )
                        .await;
                    }
                    Some(Err(e)) => debug!("cmd_vel recv err: {e:?}"),
                    None => break,
                }
            }
        }));
    }

    // --- Sub 2: `cmd_gimbal` (`Vector3`: x=yaw, y=pitch) -> `/api/joystick/intent` ---
    {
        let h = http.clone();
        let url = format!("{base_http}/api/joystick/intent");
        let topic = full_topic_path(topic_ns, "cmd_gimbal");
        let role = cfg.role.clone();
        let tok = cfg.bearer_token.clone();
        let mon = monitor.clone();
        let stop_flag = shutdown.clone();
        tasks.push(tokio::spawn(async move {
            let stream = sub_cmd_gimbal.async_stream();
            tokio::pin!(stream);
            while !stop_flag.load(Ordering::Relaxed) {
                match stream.next().await {
                    Some(Ok((v, _))) => {
                        let yaw = v.x.clamp(-1.0, 1.0);
                        let pitch = v.y.clamp(-1.0, 1.0);
                        post_daemon_tracked(
                            &h,
                            &url,
                            &role,
                            tok.as_deref(),
                            json!({ "forward": 0.0, "turn": 0.0, "gimbal_yaw": yaw, "pitch": pitch }),
                            &mon,
                            &topic,
                            format!("yaw={yaw:.2} pitch={pitch:.2}"),
                        )
                        .await;
                    }
                    Some(Err(e)) => debug!("cmd_gimbal recv err: {e:?}"),
                    None => break,
                }
            }
        }));
    }

    // --- Sub 3: `cmd_posture` -> `/api/stand` ---
    {
        let h = http.clone();
        let url = format!("{base_http}/api/stand");
        let topic = full_topic_path(topic_ns, "cmd_posture");
        let role = cfg.role.clone();
        let tok = cfg.bearer_token.clone();
        let mon = monitor.clone();
        let stop_flag = shutdown.clone();
        tasks.push(tokio::spawn(async move {
            let stream = sub_cmd_posture.async_stream();
            tokio::pin!(stream);
            while !stop_flag.load(Ordering::Relaxed) {
                match stream.next().await {
                    Some(Ok((s, _))) => {
                        let raw = s.data.trim();
                        if raw.is_empty() {
                            continue;
                        }
                        let body = if raw.starts_with('{') {
                            serde_json::from_str::<Value>(raw).unwrap_or_else(|_| json!({ "stand": true, "height": 15 }))
                        } else {
                            match raw.to_ascii_lowercase().as_str() {
                                "stand" | "up" | "站立" => json!({ "stand": true, "height": 15 }),
                                "crouch" | "low" | "蹲伏" | "蹲下" => json!({ "stand": true, "height": 3 }),
                                "stow" | "stowed" | "fold" | "sit" | "down" | "趴下" | "收纳" => {
                                    json!({ "stand": false })
                                }
                                _ => continue,
                            }
                        };
                        post_daemon_tracked(&h, &url, &role, tok.as_deref(), body, &mon, &topic, raw.to_string()).await;
                    }
                    Some(Err(e)) => debug!("cmd_posture recv err: {e:?}"),
                    None => break,
                }
            }
        }));
    }

    // --- Sub 4: `cmd_height` -> `/api/stand` ---
    {
        let h = http.clone();
        let url = format!("{base_http}/api/stand");
        let topic = full_topic_path(topic_ns, "cmd_height");
        let role = cfg.role.clone();
        let tok = cfg.bearer_token.clone();
        let mon = monitor.clone();
        let stop_flag = shutdown.clone();
        tasks.push(tokio::spawn(async move {
            let stream = sub_cmd_height.async_stream();
            tokio::pin!(stream);
            while !stop_flag.load(Ordering::Relaxed) {
                match stream.next().await {
                    Some(Ok((f, _))) => {
                        let raw = f.data;
                        if !raw.is_finite() {
                            continue;
                        }
                        let height = if (0.0..=1.0).contains(&raw) {
                            (raw * 31.0).round().clamp(0.0, 31.0) as u8
                        } else {
                            raw.round().clamp(0.0, 31.0) as u8
                        };
                        post_daemon_tracked(
                            &h,
                            &url,
                            &role,
                            tok.as_deref(),
                            json!({ "stand": true, "height": height }),
                            &mon,
                            &topic,
                            format!("H{height}"),
                        )
                        .await;
                    }
                    Some(Err(e)) => debug!("cmd_height recv err: {e:?}"),
                    None => break,
                }
            }
        }));
    }

    // --- Sub 5: `cmd_jump` -> `/api/joystick/intent` (jump: true, honors daemon safety lock) ---
    {
        let h = http.clone();
        let url = format!("{base_http}/api/joystick/intent");
        let topic = full_topic_path(topic_ns, "cmd_jump");
        let role = cfg.role.clone();
        let tok = cfg.bearer_token.clone();
        let mon = monitor.clone();
        let stop_flag = shutdown.clone();
        tasks.push(tokio::spawn(async move {
            let stream = sub_cmd_jump.async_stream();
            tokio::pin!(stream);
            while !stop_flag.load(Ordering::Relaxed) {
                match stream.next().await {
                    Some(Ok((b, _))) => {
                        if b.data {
                            post_daemon_tracked(
                                &h,
                                &url,
                                &role,
                                tok.as_deref(),
                                json!({ "forward": 0.0, "turn": 0.0, "gimbal_yaw": 0.0, "pitch": 0.0, "jump": true }),
                                &mon,
                                &topic,
                                "jump=true".into(),
                            )
                            .await;
                        }
                    }
                    Some(Err(e)) => debug!("cmd_jump recv err: {e:?}"),
                    None => break,
                }
            }
        }));
    }

    // --- Sub 6: `cmd_mode` -> `/api/mode` ---
    {
        let h = http.clone();
        let url = format!("{base_http}/api/mode");
        let topic = full_topic_path(topic_ns, "cmd_mode");
        let role = cfg.role.clone();
        let tok = cfg.bearer_token.clone();
        let mon = monitor.clone();
        let stop_flag = shutdown.clone();
        tasks.push(tokio::spawn(async move {
            let stream = sub_cmd_mode.async_stream();
            tokio::pin!(stream);
            while !stop_flag.load(Ordering::Relaxed) {
                match stream.next().await {
                    Some(Ok((s, _))) => {
                        let raw = s.data.trim();
                        if raw.is_empty() {
                            continue;
                        }
                        let body = if raw.starts_with('{') {
                            match serde_json::from_str::<Value>(raw) {
                                Ok(v) => v,
                                Err(_) => continue,
                            }
                        } else {
                            match raw.to_ascii_lowercase().as_str() {
                                "manual" => json!({ "mission_id": 1, "sub_mode": 0, "drive_mode": 1, "control_orientation": 2 }),
                                "spotlight" => json!({ "mission_id": 1, "sub_mode": 1 }),
                                "follow" => json!({ "mission_id": 1, "sub_mode": 2, "follow_distance_m": 1.8 }),
                                "dock" | "recharge" | "回充" => json!({ "mission_id": 3, "sub_mode": 2 }),
                                _ => continue,
                            }
                        };
                        post_daemon_tracked(&h, &url, &role, tok.as_deref(), body, &mon, &topic, raw.to_string()).await;
                    }
                    Some(Err(e)) => debug!("cmd_mode recv err: {e:?}"),
                    None => break,
                }
            }
        }));
    }

    // --- Sub 7: `cmd_tracking` -> `/api/tracking` ---
    {
        let h = http.clone();
        let url = format!("{base_http}/api/tracking");
        let topic = full_topic_path(topic_ns, "cmd_tracking");
        let role = cfg.role.clone();
        let tok = cfg.bearer_token.clone();
        let mon = monitor.clone();
        let stop_flag = shutdown.clone();
        tasks.push(tokio::spawn(async move {
            let stream = sub_cmd_tracking.async_stream();
            tokio::pin!(stream);
            while !stop_flag.load(Ordering::Relaxed) {
                match stream.next().await {
                    Some(Ok((id, _))) => {
                        let (selected_id, start) = if id.data < 0 || id.data >= 255 {
                            (255u8, false)
                        } else {
                            (id.data as u8, true)
                        };
                        post_daemon_tracked(
                            &h,
                            &url,
                            &role,
                            tok.as_deref(),
                            json!({ "selected_id": selected_id, "start": start }),
                            &mon,
                            &topic,
                            if start { format!("track #{selected_id}") } else { "stop tracking".into() },
                        )
                        .await;
                    }
                    Some(Err(e)) => debug!("cmd_tracking recv err: {e:?}"),
                    None => break,
                }
            }
        }));
    }

    // --- Sub 8: `cmd_camera` -> `/api/preview` or `/api/camera/control` ---
    {
        let h = http.clone();
        let preview_url = format!("{base_http}/api/preview");
        let cam_url = format!("{base_http}/api/camera/control");
        let topic = full_topic_path(topic_ns, "cmd_camera");
        let role = cfg.role.clone();
        let tok = cfg.bearer_token.clone();
        let mon = monitor.clone();
        let stop_flag = shutdown.clone();
        tasks.push(tokio::spawn(async move {
            let stream = sub_cmd_camera.async_stream();
            tokio::pin!(stream);
            while !stop_flag.load(Ordering::Relaxed) {
                match stream.next().await {
                    Some(Ok((s, _))) => {
                        let raw = s.data.trim();
                        if raw.is_empty() {
                            continue;
                        }
                        let lower = raw.to_ascii_lowercase();
                        let (url, body) = match lower.as_str() {
                            "preview_on" | "main" => (
                                preview_url.as_str(),
                                json!({ "version": 1, "enabled": true, "stream_mask": 1 }),
                            ),
                            "preview_stereo" | "stereo" => (
                                preview_url.as_str(),
                                json!({ "version": 2, "enabled": true, "stream_mask": 3 }),
                            ),
                            "preview_off" | "off" => (
                                preview_url.as_str(),
                                json!({ "version": 1, "enabled": false, "stream_mask": 0 }),
                            ),
                            _ if raw.starts_with('{') => match serde_json::from_str::<Value>(raw) {
                                Ok(v) => (cam_url.as_str(), v),
                                Err(_) => continue,
                            },
                            _ => (cam_url.as_str(), json!({ "action": raw })),
                        };
                        post_daemon_tracked(&h, url, &role, tok.as_deref(), body, &mon, &topic, raw.to_string()).await;
                    }
                    Some(Err(e)) => debug!("cmd_camera recv err: {e:?}"),
                    None => break,
                }
            }
        }));
    }

    // --- Sub 9: `say` -> `/api/voice/say` ---
    {
        let h = http.clone();
        let url = format!("{base_http}/api/voice/say");
        let topic = full_topic_path(topic_ns, "say");
        let role = cfg.role.clone();
        let tok = cfg.bearer_token.clone();
        let mon = monitor.clone();
        let stop_flag = shutdown.clone();
        tasks.push(tokio::spawn(async move {
            let stream = sub_say.async_stream();
            tokio::pin!(stream);
            while !stop_flag.load(Ordering::Relaxed) {
                match stream.next().await {
                    Some(Ok((s, _))) => {
                        let txt = s.data.trim();
                        if !txt.is_empty() {
                            post_daemon_tracked(
                                &h,
                                &url,
                                &role,
                                tok.as_deref(),
                                json!({ "text": txt }),
                                &mon,
                                &topic,
                                txt.chars().take(40).collect(),
                            )
                            .await;
                        }
                    }
                    Some(Err(e)) => debug!("say recv err: {e:?}"),
                    None => break,
                }
            }
        }));
    }

    // --- Sub 10: `voice/cancel` -> `/api/voice/cancel` ---
    {
        let h = http.clone();
        let url = format!("{base_http}/api/voice/cancel");
        let topic = full_topic_path(topic_ns, "voice/cancel");
        let role = cfg.role.clone();
        let tok = cfg.bearer_token.clone();
        let mon = monitor.clone();
        let stop_flag = shutdown.clone();
        tasks.push(tokio::spawn(async move {
            let stream = sub_voice_cancel.async_stream();
            tokio::pin!(stream);
            while !stop_flag.load(Ordering::Relaxed) {
                match stream.next().await {
                    Some(Ok((b, _))) => {
                        if b.data {
                            post_daemon_tracked(&h, &url, &role, tok.as_deref(), json!({}), &mon, &topic, "cancel".into())
                                .await;
                        }
                    }
                    Some(Err(e)) => debug!("voice/cancel recv err: {e:?}"),
                    None => break,
                }
            }
        }));
    }

    // --- Sub 11: `voice/utterance` -> `/api/voice/utterance` ---
    {
        let h = http.clone();
        let url = format!("{base_http}/api/voice/utterance");
        let topic = full_topic_path(topic_ns, "voice/utterance");
        let role = cfg.role.clone();
        let tok = cfg.bearer_token.clone();
        let mon = monitor.clone();
        let stop_flag = shutdown.clone();
        tasks.push(tokio::spawn(async move {
            let stream = sub_voice_utterance.async_stream();
            tokio::pin!(stream);
            while !stop_flag.load(Ordering::Relaxed) {
                match stream.next().await {
                    Some(Ok((s, _))) => {
                        let txt = s.data.trim();
                        if !txt.is_empty() {
                            post_daemon_tracked(
                                &h,
                                &url,
                                &role,
                                tok.as_deref(),
                                json!({ "text": txt, "speaker": "ros2", "role": "child-surface" }),
                                &mon,
                                &topic,
                                txt.chars().take(40).collect(),
                            )
                            .await;
                        }
                    }
                    Some(Err(e)) => debug!("voice/utterance recv err: {e:?}"),
                    None => break,
                }
            }
        }));
    }

    // --- Sub 12: `sfx` -> `/api/sfx` ---
    {
        let h = http.clone();
        let url = format!("{base_http}/api/sfx");
        let topic = full_topic_path(topic_ns, "sfx");
        let role = cfg.role.clone();
        let tok = cfg.bearer_token.clone();
        let mon = monitor.clone();
        let stop_flag = shutdown.clone();
        tasks.push(tokio::spawn(async move {
            let stream = sub_sfx.async_stream();
            tokio::pin!(stream);
            while !stop_flag.load(Ordering::Relaxed) {
                match stream.next().await {
                    Some(Ok((id, _))) => {
                        if id.data >= 0 {
                            post_daemon_tracked(
                                &h,
                                &url,
                                &role,
                                tok.as_deref(),
                                json!({ "sound_effect_id": id.data as u32 }),
                                &mon,
                                &topic,
                                format!("sfx #{}", id.data),
                            )
                            .await;
                        }
                    }
                    Some(Err(e)) => debug!("sfx recv err: {e:?}"),
                    None => break,
                }
            }
        }));
    }

    // --- Sub 13: `led_preset` -> `/api/led/preset` ---
    {
        let h = http.clone();
        let url = format!("{base_http}/api/led/preset");
        let topic = full_topic_path(topic_ns, "led_preset");
        let role = cfg.role.clone();
        let tok = cfg.bearer_token.clone();
        let mon = monitor.clone();
        let stop_flag = shutdown.clone();
        tasks.push(tokio::spawn(async move {
            let stream = sub_led.async_stream();
            tokio::pin!(stream);
            while !stop_flag.load(Ordering::Relaxed) {
                match stream.next().await {
                    Some(Ok((s, _))) => {
                        let preset = s.data.trim();
                        if !preset.is_empty() {
                            post_daemon_tracked(
                                &h,
                                &url,
                                &role,
                                tok.as_deref(),
                                json!({ "preset": preset }),
                                &mon,
                                &topic,
                                preset.to_string(),
                            )
                            .await;
                        }
                    }
                    Some(Err(e)) => debug!("led_preset recv err: {e:?}"),
                    None => break,
                }
            }
        }));
    }

    // --- Sub 14: `led_pixels` -> `/api/led/pixels` ---
    {
        let h = http.clone();
        let url = format!("{base_http}/api/led/pixels");
        let topic = full_topic_path(topic_ns, "led_pixels");
        let role = cfg.role.clone();
        let tok = cfg.bearer_token.clone();
        let mon = monitor.clone();
        let stop_flag = shutdown.clone();
        tasks.push(tokio::spawn(async move {
            let stream = sub_led_pixels.async_stream();
            tokio::pin!(stream);
            while !stop_flag.load(Ordering::Relaxed) {
                match stream.next().await {
                    Some(Ok((arr, _))) => {
                        let pixels: Vec<u32> = arr.data.into_iter().take(14).collect();
                        if !pixels.is_empty() {
                            let n = pixels.len();
                            post_daemon_tracked(
                                &h,
                                &url,
                                &role,
                                tok.as_deref(),
                                json!({ "pixels": pixels }),
                                &mon,
                                &topic,
                                format!("{n} px RGBW"),
                            )
                            .await;
                        }
                    }
                    Some(Err(e)) => debug!("led_pixels recv err: {e:?}"),
                    None => break,
                }
            }
        }));
    }

    // --- Sub 15: `gesture` -> `/api/gesture` ---
    {
        let h = http.clone();
        let url = format!("{base_http}/api/gesture");
        let topic = full_topic_path(topic_ns, "gesture");
        let role = cfg.role.clone();
        let tok = cfg.bearer_token.clone();
        let mon = monitor.clone();
        let stop_flag = shutdown.clone();
        tasks.push(tokio::spawn(async move {
            let stream = sub_gesture.async_stream();
            tokio::pin!(stream);
            while !stop_flag.load(Ordering::Relaxed) {
                match stream.next().await {
                    Some(Ok((s, _))) => {
                        let raw = s.data.trim();
                        if raw.is_empty() {
                            continue;
                        }
                        let body = if raw.starts_with('{') {
                            serde_json::from_str::<Value>(raw).unwrap_or_else(|_| json!({ "kind": raw, "duration_ms": 1200 }))
                        } else {
                            json!({ "kind": raw, "duration_ms": 1200 })
                        };
                        post_daemon_tracked(&h, &url, &role, tok.as_deref(), body, &mon, &topic, raw.to_string()).await;
                    }
                    Some(Err(e)) => debug!("gesture recv err: {e:?}"),
                    None => break,
                }
            }
        }));
    }

    // --- Sub 16: `estop` -> `/api/estop` (true pauses; false NEVER resumes!) ---
    {
        let h = http.clone();
        let url = format!("{base_http}/api/estop");
        let topic = full_topic_path(topic_ns, "estop");
        let role = cfg.role.clone();
        let tok = cfg.bearer_token.clone();
        let mon = monitor.clone();
        let stop_flag = shutdown.clone();
        tasks.push(tokio::spawn(async move {
            let stream = sub_estop.async_stream();
            tokio::pin!(stream);
            while !stop_flag.load(Ordering::Relaxed) {
                match stream.next().await {
                    Some(Ok((b, _))) => {
                        if b.data {
                            post_daemon_tracked(
                                &h,
                                &url,
                                &role,
                                tok.as_deref(),
                                json!({ "by": "ros2-estop", "reason": "ROS 2 /estop topic triggered" }),
                                &mon,
                                &topic,
                                "ESTOP=true".into(),
                            )
                            .await;
                        }
                    }
                    Some(Err(e)) => debug!("estop recv err: {e:?}"),
                    None => break,
                }
            }
        }));
    }

    // --- Sub 17: `safety_lock` -> `/api/safety/unlock` (`companion_mode`) ---
    {
        let h = http.clone();
        let url = format!("{base_http}/api/safety/unlock");
        let topic = full_topic_path(topic_ns, "safety_lock");
        let role = cfg.role.clone();
        let tok = cfg.bearer_token.clone();
        let mon = monitor.clone();
        let stop_flag = shutdown.clone();
        tasks.push(tokio::spawn(async move {
            let stream = sub_safety_lock.async_stream();
            tokio::pin!(stream);
            while !stop_flag.load(Ordering::Relaxed) {
                match stream.next().await {
                    Some(Ok((b, _))) => {
                        post_daemon_tracked(
                            &h,
                            &url,
                            &role,
                            tok.as_deref(),
                            json!({ "companion_mode": b.data }),
                            &mon,
                            &topic,
                            if b.data { "LOCK".into() } else { "UNLOCK".into() },
                        )
                        .await;
                    }
                    Some(Err(e)) => debug!("safety_lock recv err: {e:?}"),
                    None => break,
                }
            }
        }));
    }

    // --- Sub 18: `odom/external_pose` (`PoseStamped`) -> `/api/odom/external` ---
    {
        let h = http.clone();
        let url = format!("{base_http}/api/odom/external");
        let topic = full_topic_path(topic_ns, "odom/external_pose");
        let role = cfg.role.clone();
        let tok = cfg.bearer_token.clone();
        let mon = monitor.clone();
        let stop_flag = shutdown.clone();
        tasks.push(tokio::spawn(async move {
            let stream = sub_ext_pose.async_stream();
            tokio::pin!(stream);
            while !stop_flag.load(Ordering::Relaxed) {
                match stream.next().await {
                    Some(Ok((ps, _))) => {
                        let stamp_ns = (ps.header.stamp.sec.max(0) as u64)
                            .saturating_mul(1_000_000_000)
                            .saturating_add(ps.header.stamp.nanosec as u64);
                        let stamp_ns = if stamp_ns == 0 {
                            now_ms().saturating_mul(1_000_000)
                        } else {
                            stamp_ns
                        };
                        let p = ps.pose.position;
                        let q = ps.pose.orientation;
                        post_daemon_tracked(
                            &h,
                            &url,
                            &role,
                            tok.as_deref(),
                            json!({
                                "stamp_ns": stamp_ns,
                                "x": p.x,
                                "y": p.y,
                                "z": p.z,
                                "quat": [q.x, q.y, q.z, q.w],
                                "yaw": null,
                                "pos_std_m": 0.05,
                                "yaw_std_rad": 0.05,
                                "frame_kind": "global"
                            }),
                            &mon,
                            &topic,
                            format!("({:.2}, {:.2}, {:.2})", p.x, p.y, p.z),
                        )
                        .await;
                    }
                    Some(Err(e)) => debug!("odom/external_pose recv err: {e:?}"),
                    None => break,
                }
            }
        }));
    }

    // --- Sub 19: `odom/reset` -> `/api/odom/reset` ---
    {
        let h = http.clone();
        let url = format!("{base_http}/api/odom/reset");
        let topic = full_topic_path(topic_ns, "odom/reset");
        let role = cfg.role.clone();
        let tok = cfg.bearer_token.clone();
        let mon = monitor.clone();
        let stop_flag = shutdown.clone();
        tasks.push(tokio::spawn(async move {
            let stream = sub_odom_reset.async_stream();
            tokio::pin!(stream);
            while !stop_flag.load(Ordering::Relaxed) {
                match stream.next().await {
                    Some(Ok((b, _))) => {
                        if b.data {
                            post_daemon_tracked(&h, &url, &role, tok.as_deref(), json!({}), &mon, &topic, "reset".into())
                                .await;
                        }
                    }
                    Some(Err(e)) => debug!("odom/reset recv err: {e:?}"),
                    None => break,
                }
            }
        }));
    }

    Ok(RunningRos2Bridge {
        published_snapshots,
        received_commands,
        monitor,
        shutdown,
        tasks,
        _node: node,
        _context: context,
    })
}

#[allow(clippy::too_many_arguments)]
fn spawn_camera_mjpeg_task(
    http: reqwest::Client,
    stream_url: String,
    frame_id: String,
    topic_name: String,
    publisher: ros2_client::Publisher<CompressedImage>,
    max_fps: f32,
    mon: Arc<BridgeMonitor>,
    stop_flag: Arc<AtomicBool>,
) -> JoinHandle<()> {
    let min_interval = Duration::from_secs_f32(1.0 / max_fps.max(0.5));
    tokio::spawn(async move {
        while !stop_flag.load(Ordering::Relaxed) {
            match http.get(&stream_url).send().await {
                Ok(mut resp) if resp.status().is_success() => {
                    let mut buf: Vec<u8> = Vec::with_capacity(64 * 1024);
                    let mut last_pub = Instant::now() - min_interval;
                    while !stop_flag.load(Ordering::Relaxed) {
                        match resp.chunk().await {
                            Ok(Some(chunk)) => {
                                buf.extend_from_slice(&chunk);
                                // Extract complete JPEG frames bounded by SOI (0xFF 0xD8) .. EOI (0xFF 0xD9)
                                while let Some(soi) = find_bytes(&buf, &[0xFF, 0xD8]) {
                                    if soi > 0 {
                                        buf.drain(..soi);
                                    }
                                    let Some(rel_eoi) = find_bytes(&buf[2..], &[0xFF, 0xD9]) else {
                                        break;
                                    };
                                    let end = 2 + rel_eoi + 2;
                                    let jpeg = buf.drain(..end).collect::<Vec<u8>>();
                                    if last_pub.elapsed() >= min_interval {
                                        last_pub = Instant::now();
                                        let kb = jpeg.len() as f32 / 1024.0;
                                        let msg = CompressedImage {
                                            header: Header {
                                                stamp: Time::now(),
                                                frame_id: frame_id.clone(),
                                            },
                                            format: "jpeg".into(),
                                            data: jpeg,
                                        };
                                        if publisher.async_publish(msg).await.is_ok() {
                                            mon.record_pub(&topic_name, format!("JPEG {kb:.1} KB"));
                                        }
                                    }
                                }
                                if buf.len() > 4 * 1024 * 1024 {
                                    buf.clear();
                                }
                            }
                            Ok(None) | Err(_) => break,
                        }
                    }
                }
                _ => {}
            }
            tokio::time::sleep(Duration::from_millis(800)).await;
        }
    })
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

struct PubTopicNames {
    joints: String,
    imu_body: String,
    imu_gimbal: String,
    battery: String,
    obstacle: String,
    twist: String,
    odom: String,
    path: String,
    tf: String,
    diag: String,
    led_pixels: String,
    posture: String,
    targets: String,
    transcript: String,
    status: String,
}

struct SnapshotPublishers {
    joints: ros2_client::Publisher<JointState>,
    imu_body: ros2_client::Publisher<Imu>,
    imu_gimbal: ros2_client::Publisher<Imu>,
    battery: ros2_client::Publisher<BatteryState>,
    obstacle: ros2_client::Publisher<RosFloat32>,
    twist: ros2_client::Publisher<TwistStamped>,
    odom: ros2_client::Publisher<Odometry>,
    path: ros2_client::Publisher<Path>,
    tf: ros2_client::Publisher<TFMessage>,
    diag: ros2_client::Publisher<DiagnosticArray>,
    led_pixels: ros2_client::Publisher<UInt32MultiArray>,
    posture: ros2_client::Publisher<RosString>,
    targets: ros2_client::Publisher<RosString>,
    transcript: ros2_client::Publisher<RosString>,
    status: ros2_client::Publisher<RosString>,
}

async fn publish_snapshot(
    snap: &Value,
    pubs: &SnapshotPublishers,
    names: &PubTopicNames,
    mon: &BridgeMonitor,
    last_transcript_id: &mut String,
) {
    let stamp = Time::now();
    let topics = snap.get("topics");
    let rstat = topics
        .and_then(|t| t.get("device/status/robot/status"))
        .and_then(|s| s.get("data"));
    let pmu = topics
        .and_then(|t| t.get("device/status/pmu/osd_status"))
        .and_then(|s| s.get("data"));
    let sched = topics
        .and_then(|t| t.get("device/status/scheduler/status"))
        .and_then(|s| s.get("data"));
    let batch = topics
        .and_then(|t| t.get("device/data/robot/sdk_sensor_batch"))
        .and_then(|s| s.get("data"));
    let track_targets = topics
        .and_then(|t| t.get("device/data/tracking/target_data"))
        .and_then(|s| s.get("data"));

    // 1. JointState (7 joints) — batches are sorted ascending by sample_ts_ns, so `.last()` is freshest
    let j_latest = batch
        .and_then(|b| b.get("joints"))
        .and_then(Value::as_array)
        .and_then(|a| a.last());
    let pos: Vec<f64> = j_latest
        .and_then(|j| j.get("position"))
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|v| v.as_f64().unwrap_or(0.0)).collect())
        .filter(|v: &Vec<f64>| v.len() == 7)
        .unwrap_or_else(|| vec![0.0; 7]);
    let vel: Vec<f64> = j_latest
        .and_then(|j| j.get("velocity"))
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|v| v.as_f64().unwrap_or(0.0)).collect())
        .filter(|v: &Vec<f64>| v.len() == 7)
        .unwrap_or_else(|| vec![0.0; 7]);
    if pubs
        .joints
        .async_publish(JointState {
            header: Header {
                stamp,
                frame_id: "base_link".into(),
            },
            name: BENI_JOINT_NAMES.iter().map(|s| (*s).to_string()).collect(),
            position: pos.clone(),
            velocity: vel,
            effort: Vec::new(),
        })
        .await
        .is_ok()
    {
        mon.record_pub(&names.joints, format!("7 joints · yaw {:.2} rad", pos[6]));
    }

    // 2. Body IMU & Gimbal IMU (use newest sample `.last()` in each 25 Hz batch)
    let build_imu = |arr_key: &str, frame_id: &str| -> (Imu, Vector3) {
        let item = batch
            .and_then(|b| b.get(arr_key))
            .and_then(Value::as_array)
            .and_then(|a| a.last());
        let vec3 = |field: &str| -> Vector3 {
            let a = item.and_then(|i| i.get(field)).and_then(Value::as_array);
            Vector3 {
                x: a.and_then(|v| v.first()).and_then(Value::as_f64).unwrap_or(0.0),
                y: a.and_then(|v| v.get(1)).and_then(Value::as_f64).unwrap_or(0.0),
                z: a.and_then(|v| v.get(2)).and_then(Value::as_f64).unwrap_or(0.0),
            }
        };
        let euler = vec3("euler");
        (
            Imu {
                header: Header {
                    stamp,
                    frame_id: frame_id.into(),
                },
                orientation: quat_from_rpy(euler.x, euler.y, euler.z),
                angular_velocity: vec3("gyro"),
                linear_acceleration: vec3("accel"),
                ..Default::default()
            },
            euler,
        )
    };
    let (body_imu, body_euler) = build_imu("body_imu", "base_link");
    if pubs.imu_body.async_publish(body_imu).await.is_ok() {
        mon.record_pub(
            &names.imu_body,
            format!("R {:.1}° P {:.1}°", body_euler.x.to_degrees(), body_euler.y.to_degrees()),
        );
    }
    let (gimbal_imu, gimbal_euler) = build_imu("gimbal_imu", "gimbal_link");
    if pubs.imu_gimbal.async_publish(gimbal_imu).await.is_ok() {
        mon.record_pub(
            &names.imu_gimbal,
            format!("P {:.1}° Y {:.1}°", gimbal_euler.y.to_degrees(), gimbal_euler.z.to_degrees()),
        );
    }

    // 3. BatteryState
    let soc = pmu
        .and_then(|p| p.get("soc"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0) as f32;
    let voltage_v = pmu
        .and_then(|p| p.get("voltage"))
        .and_then(Value::as_f64)
        .map(|mv| if mv > 100.0 { (mv / 1000.0) as f32 } else { mv as f32 })
        .unwrap_or(0.0);
    let temp_c = pmu
        .and_then(|p| p.get("temperature"))
        .and_then(Value::as_f64)
        .map(|t| if t > 150.0 { (t / 10.0) as f32 } else { t as f32 })
        .unwrap_or(0.0);
    if pubs
        .battery
        .async_publish(BatteryState {
            header: Header {
                stamp,
                frame_id: "base_link".into(),
            },
            voltage: voltage_v,
            temperature: temp_c,
            percentage: (soc / 100.0).clamp(0.0, 1.0),
            present: soc > 0.0,
            location: "beni_chassis".into(),
            ..Default::default()
        })
        .await
        .is_ok()
    {
        mon.record_pub(&names.battery, format!("{soc:.0}% · {voltage_v:.2} V"));
    }

    // 4. Obstacle distance (meters)
    let obs_m = rstat
        .and_then(|r| r.get("obstacle_dis"))
        .and_then(Value::as_f64)
        .map(|cm| (cm / 100.0) as f32)
        .unwrap_or(f32::INFINITY);
    if pubs.obstacle.async_publish(RosFloat32 { data: obs_m }).await.is_ok() {
        let preview = if obs_m.is_finite() {
            format!("{obs_m:.2} m")
        } else {
            "∞".into()
        };
        mon.record_pub(&names.obstacle, preview);
    }

    // 5. TwistStamped (linear + angular velocity)
    let vel_ms = rstat
        .and_then(|r| r.get("velocity"))
        .and_then(Value::as_f64)
        .map(|cms| cms / 100.0)
        .unwrap_or(0.0);
    let odom_val = snap.get("odometry");
    let ox = odom_val.and_then(|o| o.get("x")).and_then(Value::as_f64).unwrap_or(0.0);
    let oy = odom_val.and_then(|o| o.get("y")).and_then(Value::as_f64).unwrap_or(0.0);
    let oz = odom_val.and_then(|o| o.get("z")).and_then(Value::as_f64).unwrap_or(0.11);
    let ovx = odom_val.and_then(|o| o.get("vx")).and_then(Value::as_f64).unwrap_or(vel_ms);
    let ovy = odom_val.and_then(|o| o.get("vy")).and_then(Value::as_f64).unwrap_or(0.0);
    let ovz = odom_val.and_then(|o| o.get("vz")).and_then(Value::as_f64).unwrap_or(0.0);
    let owx = odom_val.and_then(|o| o.get("wx")).and_then(Value::as_f64).unwrap_or(0.0);
    let owy = odom_val.and_then(|o| o.get("wy")).and_then(Value::as_f64).unwrap_or(0.0);
    let owz = odom_val.and_then(|o| o.get("wz")).and_then(Value::as_f64).unwrap_or(0.0);
    let oq = odom_val
        .and_then(|o| o.get("quat"))
        .and_then(Value::as_array)
        .filter(|a| a.len() == 4)
        .map(|a| Quaternion {
            x: a[0].as_f64().unwrap_or(0.0),
            y: a[1].as_f64().unwrap_or(0.0),
            z: a[2].as_f64().unwrap_or(0.0),
            w: a[3].as_f64().unwrap_or(1.0),
        })
        .unwrap_or_default();

    if pubs
        .twist
        .async_publish(TwistStamped {
            header: Header {
                stamp,
                frame_id: "base_link".into(),
            },
            twist: Twist {
                linear: Vector3 { x: ovx, y: ovy, z: ovz },
                angular: Vector3 { x: owx, y: owy, z: owz },
            },
        })
        .await
        .is_ok()
    {
        mon.record_pub(&names.twist, format!("v={ovx:.2} m/s wz={owz:.2} rad/s"));
    }

    // 6. Standard ROS 2 `nav_msgs/msg/Odometry` (`/beni/odom`: `odom -> base_link`)
    let parse_diag6 = |key: &str| -> [f64; 6] {
        let mut d = [0.01; 6];
        if let Some(a) = odom_val.and_then(|o| o.get(key)).and_then(Value::as_array) {
            for (i, v) in a.iter().take(6).enumerate() {
                d[i] = v.as_f64().unwrap_or(0.01);
            }
        }
        d
    };
    if pubs
        .odom
        .async_publish(Odometry {
            header: Header {
                stamp,
                frame_id: "odom".into(),
            },
            child_frame_id: "base_link".into(),
            pose: PoseWithCovariance {
                pose: Pose {
                    position: Point { x: ox, y: oy, z: oz },
                    orientation: oq,
                },
                covariance: diag6_to_cov36(parse_diag6("pose_cov_diag")),
            },
            twist: TwistWithCovariance {
                twist: Twist {
                    linear: Vector3 { x: ovx, y: ovy, z: ovz },
                    angular: Vector3 { x: owx, y: owy, z: owz },
                },
                covariance: diag6_to_cov36(parse_diag6("twist_cov_diag")),
            },
        })
        .await
        .is_ok()
    {
        mon.record_pub(&names.odom, format!("({ox:.2}, {oy:.2}, {oz:.2}) m"));
    }

    // 7. Odometry Path (`nav_msgs/msg/Path`)
    let trail_poses: Vec<PoseStamped> = odom_val
        .and_then(|o| o.get("trail"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|pt| {
                    let yaw = pt.get("yaw").and_then(Value::as_f64).unwrap_or(0.0);
                    PoseStamped {
                        header: Header {
                            stamp,
                            frame_id: "odom".into(),
                        },
                        pose: Pose {
                            position: Point {
                                x: pt.get("x").and_then(Value::as_f64).unwrap_or(0.0),
                                y: pt.get("y").and_then(Value::as_f64).unwrap_or(0.0),
                                z: pt.get("z").and_then(Value::as_f64).unwrap_or(0.11),
                            },
                            orientation: quat_from_rpy(0.0, 0.0, yaw),
                        },
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let trail_len = trail_poses.len();
    if pubs
        .path
        .async_publish(Path {
            header: Header {
                stamp,
                frame_id: "odom".into(),
            },
            poses: trail_poses,
        })
        .await
        .is_ok()
    {
        mon.record_pub(&names.path, format!("{trail_len} waypoints"));
    }

    // 8. Dynamic TF (`odom -> base_link` + `base_link -> gimbal_link` + `gimbal_link -> camera_main_link`)
    let gimbal_yaw_rad = rstat
        .and_then(|r| r.get("gimbal_angle"))
        .and_then(Value::as_f64)
        .map(|d| (d / 10.0).to_radians())
        .unwrap_or(pos[6]);
    if pubs
        .tf
        .async_publish(TFMessage {
            transforms: vec![
                TransformStamped {
                    header: Header {
                        stamp,
                        frame_id: "odom".into(),
                    },
                    child_frame_id: "base_link".into(),
                    transform: Transform {
                        translation: Vector3 { x: ox, y: oy, z: oz },
                        rotation: oq,
                    },
                },
                TransformStamped {
                    header: Header {
                        stamp,
                        frame_id: "base_link".into(),
                    },
                    child_frame_id: "gimbal_link".into(),
                    transform: Transform {
                        translation: Vector3 {
                            x: 0.0,
                            y: 0.0,
                            z: 0.0369, // Official Open-Beni URDF head_roll_joint z offset
                        },
                        rotation: quat_from_rpy(0.0, 0.0, gimbal_yaw_rad),
                    },
                },
                TransformStamped {
                    header: Header {
                        stamp,
                        frame_id: "gimbal_link".into(),
                    },
                    child_frame_id: "camera_main_link".into(),
                    transform: Transform {
                        translation: Vector3 { x: 0.045, y: 0.0, z: 0.015 },
                        rotation: Quaternion::default(),
                    },
                },
            ],
        })
        .await
        .is_ok()
    {
        mon.record_pub(&names.tf, "3 frames (odom→base→gimbal→cam)".into());
    }

    // 9. Diagnostics (`diagnostic_msgs/msg/DiagnosticArray`)
    let connected = snap
        .get("body_state")
        .and_then(|b| b.get("link"))
        .and_then(|l| l.get("connected"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let body_mode = snap
        .get("body_state")
        .and_then(|b| b.get("mode"))
        .and_then(Value::as_str)
        .unwrap_or("UNKNOWN");
    let tx_level = snap
        .get("tx_scheduler")
        .and_then(|t| t.get("level"))
        .and_then(Value::as_str)
        .unwrap_or("GREEN");
    let rtt_ms = snap
        .get("tx_scheduler")
        .and_then(|t| t.get("last_ping_rtt_ms"))
        .and_then(Value::as_u64);
    let companion_mode = snap
        .get("companion_mode")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let hms_faults = snap
        .get("hms_faults")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let odom_mod = snap
        .get("active_odom_module")
        .and_then(|m| m.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("none");

    let mut diag_items = vec![DiagnosticStatus {
        level: if !connected {
            2
        } else if body_mode != "READY" || tx_level != "GREEN" || !hms_faults.is_empty() {
            1
        } else {
            0
        },
        name: "beni_chassis".into(),
        message: if connected {
            format!("{body_mode} · TX {tx_level}")
        } else {
            "DISCONNECTED".into()
        },
        hardware_id: "mondo-beni".into(),
        values: vec![
            KeyValue { key: "connected".into(), value: connected.to_string() },
            KeyValue { key: "mode".into(), value: body_mode.into() },
            KeyValue { key: "safety_lock".into(), value: companion_mode.to_string() },
            KeyValue { key: "tx_level".into(), value: tx_level.into() },
            KeyValue { key: "rtt_ms".into(), value: rtt_ms.map(|v| v.to_string()).unwrap_or_else(|| "n/a".into()) },
            KeyValue { key: "odom_module".into(), value: odom_mod.into() },
            KeyValue { key: "hms_fault_count".into(), value: hms_faults.len().to_string() },
        ],
    }];
    for fault in &hms_faults {
        let code = fault.get("fault_code").and_then(Value::as_u64).unwrap_or(0);
        let desc = fault.get("description").and_then(Value::as_str).unwrap_or("HMS Fault");
        let sev = fault.get("severity").and_then(Value::as_u64).unwrap_or(1);
        diag_items.push(DiagnosticStatus {
            level: if sev >= 2 { 2 } else { 1 },
            name: format!("hms/{code:#x}"),
            message: desc.to_string(),
            hardware_id: "mondo-beni".into(),
            values: vec![KeyValue { key: "severity".into(), value: sev.to_string() }],
        });
    }
    if pubs
        .diag
        .async_publish(DiagnosticArray {
            header: Header {
                stamp,
                frame_id: "base_link".into(),
            },
            status: diag_items,
        })
        .await
        .is_ok()
    {
        mon.record_pub(
            &names.diag,
            format!("{body_mode} · {} HMS faults", hms_faults.len()),
        );
    }

    // 10. LED 14 RGBW pixels (`std_msgs/msg/UInt32MultiArray`)
    let pixels: Vec<u32> = snap
        .get("led")
        .and_then(|l| l.get("pixels"))
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|v| v.as_u64().unwrap_or(0) as u32).collect())
        .unwrap_or_else(|| vec![0; 14]);
    let preset = snap
        .get("led")
        .and_then(|l| l.get("preset"))
        .and_then(Value::as_str)
        .unwrap_or("idle_breath");
    if pubs
        .led_pixels
        .async_publish(UInt32MultiArray {
            layout: MultiArrayLayout {
                dim: vec![MultiArrayDimension {
                    label: "rgbw_14".into(),
                    size: pixels.len() as u32,
                    stride: pixels.len() as u32,
                }],
                data_offset: 0,
            },
            data: pixels,
        })
        .await
        .is_ok()
    {
        mon.record_pub(&names.led_pixels, format!("preset={preset}"));
    }

    // 11. Posture / safety / mission mode digest (`std_msgs/msg/String`)
    let islock = snap
        .get("joystick")
        .and_then(|j| j.get("islock"))
        .and_then(Value::as_u64)
        .unwrap_or(1);
    let height = snap
        .get("joystick")
        .and_then(|j| j.get("fields"))
        .and_then(|f| f.get("height"))
        .and_then(Value::as_u64)
        .unwrap_or(15);
    let posture_label = if islock == 1 {
        "stowed"
    } else if height < 9 {
        "crouch"
    } else {
        "stand"
    };
    let posture_json = json!({
        "posture": posture_label,
        "islock": islock,
        "height": height,
        "companion_mode": companion_mode,
        "mode": body_mode,
        "mission_id": sched.and_then(|s| s.get("current_mode")).unwrap_or(&Value::Null),
        "sub_mode": sched.and_then(|s| s.get("sub_mode")).unwrap_or(&Value::Null),
    });
    if pubs
        .posture
        .async_publish(RosString {
            data: posture_json.to_string(),
        })
        .await
        .is_ok()
    {
        mon.record_pub(
            &names.posture,
            format!("{posture_label} (H{height}) · {}", if companion_mode { "LOCK" } else { "UNLOCK" }),
        );
    }

    // 12. Visual tracking targets (`std_msgs/msg/String`)
    let target_list = track_targets
        .and_then(|d| d.get("targets"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if pubs
        .targets
        .async_publish(RosString {
            data: json!({ "targets": target_list }).to_string(),
        })
        .await
        .is_ok()
    {
        mon.record_pub(&names.targets, format!("{} targets", target_list.len()));
    }

    // 13. Voice transcript tail (`std_msgs/msg/String`, emitted when a new entry appears)
    if let Some(last_tr) = snap
        .get("transcript")
        .and_then(Value::as_array)
        .and_then(|a| a.last())
    {
        let id = last_tr.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        if !id.is_empty() && id != *last_transcript_id {
            *last_transcript_id = id;
            let preview = last_tr
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .take(36)
                .collect::<String>();
            if pubs
                .transcript
                .async_publish(RosString {
                    data: last_tr.to_string(),
                })
                .await
                .is_ok()
            {
                mon.record_pub(&names.transcript, preview);
            }
        }
    }

    // 14. Rich JSON Status Digest (`std_msgs/msg/String`)
    let status_json = json!({
        "mode": body_mode,
        "connected": connected,
        "battery_soc": soc,
        "obstacle_m": if obs_m.is_finite() { json!(obs_m) } else { Value::Null },
        "posture": posture_label,
        "height": height,
        "safety_lock": companion_mode,
        "led_preset": preset,
        "speaking": snap.get("audio").and_then(|a| a.get("speaking")).unwrap_or(&json!(false)),
        "localization": odom_mod,
        "odom": { "x": ox, "y": oy, "z": oz, "vx": ovx, "wz": owz },
        "video": snap.get("video").unwrap_or(&Value::Null),
    });
    if pubs
        .status
        .async_publish(RosString {
            data: status_json.to_string(),
        })
        .await
        .is_ok()
    {
        mon.record_pub(
            &names.status,
            format!("{body_mode} · {soc:.0}% · {posture_label}"),
        );
    }
}
