//! Lossless raw SLAM & stereo-calibration dataset recorder.
//!
//! Captures raw WebRTC H.265 Annex-B access units (preserving hardware `MDSTEREOPAIRV1\0\1`
//! Prefix SEI `CLOCK_MONOTONIC` nanosecond timestamps) alongside lossless 25 Hz
//! `sdk_sensor_batch` streams (100 Hz body IMU + 50 Hz gimbal IMU + 50 Hz 7-joint encoders
//! sharing the exact same `CLOCK_MONOTONIC` clock).
//!
//! Designed to run non-blocking inside `beni-daemon` across Windows, Android, macOS, and Linux.

use anyhow::{anyhow, Context, Result};
use beni_protocol::localization::{
    OdomEstimate, URDF_L1_THIGH_M, URDF_L2_SHANK_M, URDF_WHEEL_HALF_TRACK_M, URDF_WHEEL_RADIUS_M,
    URDF_WHEEL_TRACK_M,
};
use beni_protocol::{parse_stereo_sei, StereoSeiMetadata};
use beni_transport::{ReceivedVideoAu, VideoTrackKind};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock as StdRwLock};
use tokio::fs::File;
use tokio::io::{AsyncWriteExt, BufWriter};
use tokio::sync::{mpsc, Mutex};
use tokio::task::JoinHandle;
use tracing::{info, warn};

const CHANNEL_CAPACITY: usize = 2048;
const FILE_BUF_CAPACITY: usize = 256 * 1024;

// HEVC NAL unit types (ITU-T H.265 Table 7-1)
const HEVC_NAL_BLA_W_LP: u8 = 16;
const HEVC_NAL_CRA_NUT: u8 = 21;
const HEVC_NAL_VPS: u8 = 32;
const HEVC_NAL_SPS: u8 = 33;
const HEVC_NAL_PPS: u8 = 34;

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct SlamRecordStartRequest {
    /// `"slam"` (main + stereo), `"calibration"` (joint main + stereo board capture), or `"custom"`.
    #[serde(default)]
    pub mode: Option<String>,
    /// Optional human-readable label appended to the dataset folder name.
    #[serde(default)]
    pub label: Option<String>,
    /// Optional free-form notes stored inside `meta.json`.
    #[serde(default)]
    pub notes: Option<String>,
    /// Override whether to record the binocular stereo H.265 track.
    #[serde(default)]
    pub include_stereo: Option<bool>,
    /// Override whether to record the gimbal main H.265 track.
    #[serde(default)]
    pub include_main: Option<bool>,
    /// Automatically send `/cmd/vt/sdk_preview_req` when connected (default: `true`).
    #[serde(default)]
    pub auto_preview: Option<bool>,
    /// Wait for the first IDR/CRA keyframe on each H.265 track before writing (default: `true`)
    /// so every `.h265` file decodes cleanly from frame 0 with 1:1 index alignment.
    #[serde(default)]
    pub require_keyframe: Option<bool>,
    /// Keep existing live coverage map when starting a new recording pass (for multi-session gap filling).
    #[serde(default)]
    pub keep_existing_map: Option<bool>,
    /// Lock and center the gimbal (`drive_mode=0`, zero yaw/pitch/sway) during recording.
    /// Defaults to `true` when `mode == "calibration"` and `false` otherwise.
    #[serde(default)]
    pub lock_gimbal: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SlamRecorderContextMeta {
    pub robot_addr: Option<String>,
    pub session_id_hex: Option<String>,
    pub firmware_version: Option<Value>,
    pub serial_number: Option<Value>,
    pub enable_stereo_negotiated: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SlamRecorderStatus {
    pub active: bool,
    pub recording_id: Option<String>,
    pub dir_path: Option<String>,
    pub record_root: String,
    pub mode: Option<String>,
    pub label: Option<String>,
    pub notes: Option<String>,
    pub started_at_ms: Option<u64>,
    pub stopped_at_ms: Option<u64>,
    pub elapsed_ms: u64,
    pub include_stereo: bool,
    pub include_main: bool,
    pub require_keyframe: bool,
    #[serde(default)]
    pub gimbal_locked: bool,
    pub stereo_waiting_keyframe: bool,
    pub main_waiting_keyframe: bool,
    pub stereo_frames: u64,
    pub stereo_sei_frames: u64,
    pub stereo_skipped_pre_idr: u64,
    pub stereo_seq_drops: u64,
    pub stereo_last_left_seq: Option<u32>,
    pub stereo_last_right_seq: Option<u32>,
    pub stereo_last_lr_skew_us: Option<i64>,
    pub main_frames: u64,
    pub main_skipped_pre_idr: u64,
    pub sensor_batches: u64,
    pub sensor_batch_drops: u64,
    pub body_imu_samples: u64,
    pub gimbal_imu_samples: u64,
    pub joint_samples: u64,
    pub other_sensor_events: u64,
    pub dropped_queue_events: u64,
    pub bytes_written: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlamRecordingFileInfo {
    pub name: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlamRecordingEntry {
    pub id: String,
    pub dir_path: String,
    pub active: bool,
    pub total_bytes: u64,
    pub files: Vec<SlamRecordingFileInfo>,
    pub meta: Option<Value>,
}

#[derive(Debug, Clone, Default)]
struct HevcParamCache {
    vps: Option<Vec<u8>>,
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
}

impl HevcParamCache {
    fn update_from_au(&mut self, annexb: &[u8]) {
        for nalu in split_annexb_nalus(annexb) {
            if nalu.is_empty() {
                continue;
            }
            match (nalu[0] >> 1) & 0x3F {
                HEVC_NAL_VPS => self.vps = Some(nalu.to_vec()),
                HEVC_NAL_SPS => self.sps = Some(nalu.to_vec()),
                HEVC_NAL_PPS => self.pps = Some(nalu.to_vec()),
                _ => {}
            }
        }
    }

    fn prepend_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for item in [&self.vps, &self.sps, &self.pps] {
            if let Some(nalu) = item {
                out.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
                out.extend_from_slice(nalu);
            }
        }
        out
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct HevcAuInfo {
    is_keyframe: bool,
    has_vps: bool,
    has_sps: bool,
    has_pps: bool,
}

impl HevcAuInfo {
    fn has_all_params(self) -> bool {
        self.has_vps && self.has_sps && self.has_pps
    }
}

fn split_annexb_nalus(au: &[u8]) -> Vec<&[u8]> {
    let mut starts: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    while i + 2 < au.len() {
        if au[i] == 0 && au[i + 1] == 0 {
            if au[i + 2] == 1 {
                starts.push((i, i + 3));
                i += 3;
                continue;
            }
            if i + 3 < au.len() && au[i + 2] == 0 && au[i + 3] == 1 {
                starts.push((i, i + 4));
                i += 4;
                continue;
            }
        }
        i += 1;
    }
    let mut nalus = Vec::with_capacity(starts.len());
    for idx in 0..starts.len() {
        let payload_start = starts[idx].1;
        let end = if idx + 1 < starts.len() {
            starts[idx + 1].0
        } else {
            au.len()
        };
        if payload_start < end {
            nalus.push(&au[payload_start..end]);
        }
    }
    nalus
}

fn ensure_annexb_start_code(mut data: Vec<u8>) -> Vec<u8> {
    if data.starts_with(&[0, 0, 0, 1]) || data.starts_with(&[0, 0, 1]) {
        return data;
    }
    let mut prefixed = Vec::with_capacity(data.len() + 4);
    prefixed.extend_from_slice(&[0, 0, 0, 1]);
    prefixed.append(&mut data);
    prefixed
}

fn inspect_hevc_annexb(annexb: &[u8]) -> HevcAuInfo {
    let mut info = HevcAuInfo::default();
    for nalu in split_annexb_nalus(annexb) {
        if nalu.is_empty() {
            continue;
        }
        let nal_type = (nalu[0] >> 1) & 0x3F;
        match nal_type {
            HEVC_NAL_VPS => info.has_vps = true,
            HEVC_NAL_SPS => info.has_sps = true,
            HEVC_NAL_PPS => info.has_pps = true,
            t if (HEVC_NAL_BLA_W_LP..=HEVC_NAL_CRA_NUT).contains(&t) => info.is_keyframe = true,
            _ => {}
        }
    }
    info
}

fn now_ms() -> u64 {
    chrono::Utc::now().timestamp_millis().max(0) as u64
}

fn sanitize_slug(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let collapsed = cleaned
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    collapsed.chars().take(36).collect()
}

/// Topics included in lossless `sensors.jsonl` during SLAM / calibration capture.
pub fn is_slam_sensor_topic(key: &str) -> bool {
    matches!(
        key,
        "device/data/robot/sdk_sensor_batch"
            | "device/status/robot/status"
            | "device/status/camera/status"
            | "device/status/camera/capture_controls"
            | "device/status/scheduler/status"
            | "device/status/pmu/osd_status"
            | "device/cmd/vt/sdk_preview_rsp"
    )
}

enum RecorderEvent {
    Video {
        track: VideoTrackKind,
        rtp_ts: u32,
        recv_unix_ms: u64,
        contiguous: bool,
        annexb_au: Vec<u8>,
        sei: Option<StereoSeiMetadata>,
        cached_params: Vec<u8>,
    },
    Sensor {
        recv_unix_ms: u64,
        key: String,
        seq_num: Option<u32>,
        data: Value,
        odom: Option<OdomEstimate>,
    },
    Flush,
    Stop,
}

struct ActiveSession {
    tx: mpsc::Sender<RecorderEvent>,
    writer_task: JoinHandle<()>,
}

pub struct SlamRecorder {
    record_root: PathBuf,
    active_flag: AtomicBool,
    dropped_queue_events: Arc<AtomicU64>,
    status: Arc<StdRwLock<SlamRecorderStatus>>,
    main_params: StdRwLock<HevcParamCache>,
    stereo_params: StdRwLock<HevcParamCache>,
    active_tx: StdRwLock<Option<(mpsc::Sender<RecorderEvent>, bool, bool)>>,
    session_lock: Mutex<Option<ActiveSession>>,
}

impl SlamRecorder {
    pub fn new(record_root: PathBuf) -> Arc<Self> {
        let status = SlamRecorderStatus {
            record_root: record_root.to_string_lossy().to_string(),
            ..Default::default()
        };
        Arc::new(Self {
            record_root,
            active_flag: AtomicBool::new(false),
            dropped_queue_events: Arc::new(AtomicU64::new(0)),
            status: Arc::new(StdRwLock::new(status)),
            main_params: StdRwLock::new(HevcParamCache::default()),
            stereo_params: StdRwLock::new(HevcParamCache::default()),
            active_tx: StdRwLock::new(None),
            session_lock: Mutex::new(None),
        })
    }

    pub fn record_root(&self) -> &Path {
        &self.record_root
    }

    pub fn is_active(&self) -> bool {
        self.active_flag.load(Ordering::Relaxed)
    }

    /// Resolve effective `(mode, include_stereo, include_main, require_keyframe, stream_mask)`.
    pub fn resolve_options(req: &SlamRecordStartRequest) -> (String, bool, bool, bool, u8) {
        let mode = match req.mode.as_deref().map(str::trim).unwrap_or("slam") {
            "calibration" | "calib" => "calibration".to_string(),
            "custom" => "custom".to_string(),
            _ => "slam".to_string(),
        };
        let default_stereo = true;
        let default_main = true;
        let include_stereo = req.include_stereo.unwrap_or(default_stereo);
        let include_main = req.include_main.unwrap_or(default_main);
        let require_keyframe = req.require_keyframe.unwrap_or(true);
        let stream_mask = (u8::from(include_main)) | (u8::from(include_stereo) << 1);
        (mode, include_stereo, include_main, require_keyframe, stream_mask)
    }

    /// Feed every received H.265 Access Unit here (non-blocking).
    /// Even when idle, caches VPS/SPS/PPS parameter sets so mid-stream recording start
    /// can always emit a self-contained bitstream from the first IDR frame.
    pub fn on_video_au(&self, au: &ReceivedVideoAu) {
        let annexb = ensure_annexb_start_code(au.annexb_au.clone());
        let cached_params = match au.track {
            VideoTrackKind::Main => {
                if let Ok(mut guard) = self.main_params.write() {
                    guard.update_from_au(&annexb);
                    guard.prepend_bytes()
                } else {
                    Vec::new()
                }
            }
            VideoTrackKind::Stereo => {
                if let Ok(mut guard) = self.stereo_params.write() {
                    guard.update_from_au(&annexb);
                    guard.prepend_bytes()
                } else {
                    Vec::new()
                }
            }
        };

        if !self.active_flag.load(Ordering::Relaxed) {
            return;
        }

        let tx_opt = self.active_tx.read().ok().and_then(|g| g.clone());
        let Some((tx, include_stereo, include_main)) = tx_opt else {
            return;
        };
        match au.track {
            VideoTrackKind::Stereo if !include_stereo => return,
            VideoTrackKind::Main if !include_main => return,
            _ => {}
        }

        let sei = match au.track {
            VideoTrackKind::Stereo => au.sei.or_else(|| parse_stereo_sei(&annexb)),
            VideoTrackKind::Main => None,
        };

        let ev = RecorderEvent::Video {
            track: au.track,
            rtp_ts: au.rtp_ts,
            recv_unix_ms: au.recv_unix_ms,
            contiguous: au.contiguous,
            annexb_au: annexb,
            sei,
            cached_params,
        };
        if tx.try_send(ev).is_err() {
            self.dropped_queue_events.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Feed decoded inbound robotics sensor/status packets here (non-blocking).
    pub fn on_sensor_packet(
        &self,
        recv_unix_ms: u64,
        key: &str,
        seq_num: Option<u32>,
        data: &Value,
        mut odom: Option<OdomEstimate>,
    ) {
        if !self.active_flag.load(Ordering::Relaxed) || !is_slam_sensor_topic(key) {
            return;
        }
        let tx_opt = self.active_tx.read().ok().and_then(|g| g.clone());
        let Some((tx, _, _)) = tx_opt else {
            return;
        };
        if let Some(ref mut od) = odom {
            // Strip cumulative historical `trail` so 25 Hz sensor packets don't repeat the entire
            // trajectory on every line (~50-200 KB/line -> ~2 GB bloat per 9-min capture!).
            // Every frame's full 15-state ESKF pose is already stored individually in sensors.jsonl.
            od.trail.clear();
        }
        let ev = RecorderEvent::Sensor {
            recv_unix_ms,
            key: key.to_string(),
            seq_num,
            data: data.clone(),
            odom,
        };
        if tx.try_send(ev).is_err() {
            self.dropped_queue_events.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn request_flush(&self) {
        if !self.active_flag.load(Ordering::Relaxed) {
            return;
        }
        if let Some((tx, _, _)) = self.active_tx.read().ok().and_then(|g| g.clone()) {
            let _ = tx.try_send(RecorderEvent::Flush);
        }
    }

    pub fn clear_param_caches(&self) {
        if let Ok(mut g) = self.main_params.write() {
            *g = HevcParamCache::default();
        }
        if let Ok(mut g) = self.stereo_params.write() {
            *g = HevcParamCache::default();
        }
    }

    pub fn status(&self) -> SlamRecorderStatus {
        let mut st = self
            .status
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| SlamRecorderStatus {
                record_root: self.record_root.to_string_lossy().to_string(),
                ..Default::default()
            });
        st.dropped_queue_events = self.dropped_queue_events.load(Ordering::Relaxed);
        if st.active {
            if let Some(started) = st.started_at_ms {
                st.elapsed_ms = now_ms().saturating_sub(started);
            }
        }
        st
    }

    pub async fn start(
        &self,
        req: SlamRecordStartRequest,
        ctx_meta: SlamRecorderContextMeta,
    ) -> Result<SlamRecorderStatus> {
        let mut lock = self.session_lock.lock().await;
        if lock.is_some() {
            return Err(anyhow!("已有 SLAM 录制任务正在进行中，请先停止当前录制"));
        }

        let (mode, include_stereo, include_main, require_keyframe, _stream_mask) =
            Self::resolve_options(&req);

        tokio::fs::create_dir_all(&self.record_root)
            .await
            .with_context(|| format!("create record root {}", self.record_root.display()))?;

        let ts_tag = chrono::Utc::now().format("%Y%m%d-%H%M%S").to_string();
        let label_clean = req.label.as_deref().map(sanitize_slug).unwrap_or_default();
        let mut recording_id = if label_clean.is_empty() {
            format!("slam-{ts_tag}-{mode}")
        } else {
            format!("slam-{ts_tag}-{mode}-{label_clean}")
        };
        let mut dir = self.record_root.join(&recording_id);
        if dir.exists() {
            recording_id = format!("{recording_id}-{}", now_ms() % 1000);
            dir = self.record_root.join(&recording_id);
        }
        tokio::fs::create_dir_all(&dir)
            .await
            .with_context(|| format!("create recording dir {}", dir.display()))?;

        let stereo_files = if include_stereo {
            let f_bin = File::create(dir.join("stereo.h265")).await?;
            let f_idx = File::create(dir.join("stereo_index.jsonl")).await?;
            Some((
                BufWriter::with_capacity(FILE_BUF_CAPACITY, f_bin),
                BufWriter::with_capacity(64 * 1024, f_idx),
            ))
        } else {
            None
        };

        let main_files = if include_main {
            let f_bin = File::create(dir.join("main.h265")).await?;
            let f_idx = File::create(dir.join("main_index.jsonl")).await?;
            Some((
                BufWriter::with_capacity(FILE_BUF_CAPACITY, f_bin),
                BufWriter::with_capacity(64 * 1024, f_idx),
            ))
        } else {
            None
        };

        let sensors_file = BufWriter::with_capacity(
            FILE_BUF_CAPACITY,
            File::create(dir.join("sensors.jsonl")).await?,
        );

        let started_at_ms = now_ms();
        self.dropped_queue_events.store(0, Ordering::Relaxed);

        let lock_gimbal = req.lock_gimbal.unwrap_or(mode == "calibration");

        let initial_status = SlamRecorderStatus {
            active: true,
            recording_id: Some(recording_id.clone()),
            dir_path: Some(dir.to_string_lossy().to_string()),
            record_root: self.record_root.to_string_lossy().to_string(),
            mode: Some(mode.clone()),
            label: req.label.clone().filter(|s| !s.trim().is_empty()),
            notes: req.notes.clone().filter(|s| !s.trim().is_empty()),
            started_at_ms: Some(started_at_ms),
            stopped_at_ms: None,
            elapsed_ms: 0,
            include_stereo,
            include_main,
            require_keyframe,
            gimbal_locked: lock_gimbal,
            stereo_waiting_keyframe: include_stereo && require_keyframe,
            main_waiting_keyframe: include_main && require_keyframe,
            ..Default::default()
        };

        let meta_path = dir.join("meta.json");
        write_meta_json(&meta_path, &initial_status, &ctx_meta).await?;

        if let Ok(mut g) = self.status.write() {
            *g = initial_status.clone();
        }

        let (tx, rx) = mpsc::channel::<RecorderEvent>(CHANNEL_CAPACITY);
        if let Ok(mut g) = self.active_tx.write() {
            *g = Some((tx.clone(), include_stereo, include_main));
        }
        self.active_flag.store(true, Ordering::Relaxed);

        let status_arc = self.status.clone();
        let dropped_arc = self.dropped_queue_events.clone();
        let meta_path_bg = meta_path.clone();
        let ctx_meta_bg = ctx_meta.clone();

        let writer_task = tokio::spawn(async move {
            run_writer_loop(
                rx,
                stereo_files,
                main_files,
                sensors_file,
                meta_path_bg,
                ctx_meta_bg,
                status_arc,
                dropped_arc,
                require_keyframe,
            )
            .await;
        });

        *lock = Some(ActiveSession {
            tx,
            writer_task,
        });

        info!(
            recording_id = %recording_id,
            mode = %mode,
            include_stereo,
            include_main,
            dir = %dir.display(),
            "Started lossless SLAM dataset recording"
        );

        Ok(self.status())
    }

    pub async fn stop(&self) -> Result<SlamRecorderStatus> {
        let session = {
            let mut lock = self.session_lock.lock().await;
            self.active_flag.store(false, Ordering::Relaxed);
            if let Ok(mut g) = self.active_tx.write() {
                *g = None;
            }
            lock.take()
        };

        if let Some(sess) = session {
            let _ = sess.tx.send(RecorderEvent::Stop).await;
            if let Err(e) = sess.writer_task.await {
                warn!("SLAM recorder writer task join error: {e}");
            }
            let st = self.status();
            info!(
                recording_id = ?st.recording_id,
                stereo_frames = st.stereo_frames,
                main_frames = st.main_frames,
                body_imu_samples = st.body_imu_samples,
                joint_samples = st.joint_samples,
                bytes_written = st.bytes_written,
                "Stopped lossless SLAM dataset recording"
            );
            return Ok(st);
        }

        Ok(self.status())
    }

    /// List recorded `slam-*` dataset folders in `record_root`, newest first.
    pub async fn list_recordings(&self) -> Result<Vec<SlamRecordingEntry>> {
        let active_id = self
            .status
            .read()
            .ok()
            .and_then(|s| if s.active { s.recording_id.clone() } else { None });
        let root = self.record_root.clone();

        tokio::task::spawn_blocking(move || {
            let mut entries = Vec::new();
            let Ok(rd) = std::fs::read_dir(&root) else {
                return Ok(entries);
            };
            for item in rd.flatten() {
                let path = item.path();
                if !path.is_dir() {
                    continue;
                }
                let Some(id) = path.file_name().and_then(|n| n.to_str()).map(str::to_string) else {
                    continue;
                };
                if !id.starts_with("slam-") {
                    continue;
                }
                let mut files = Vec::new();
                let mut total_bytes = 0u64;
                if let Ok(sub) = std::fs::read_dir(&path) {
                    for f in sub.flatten() {
                        if let Ok(md) = f.metadata() {
                            if md.is_file() {
                                let name = f.file_name().to_string_lossy().to_string();
                                total_bytes = total_bytes.saturating_add(md.len());
                                files.push(SlamRecordingFileInfo {
                                    name,
                                    bytes: md.len(),
                                });
                            }
                        }
                    }
                }
                files.sort_by(|a, b| a.name.cmp(&b.name));
                let meta = std::fs::read_to_string(path.join("meta.json"))
                    .ok()
                    .and_then(|s| serde_json::from_str::<Value>(&s).ok());
                entries.push(SlamRecordingEntry {
                    active: active_id.as_deref() == Some(id.as_str()),
                    dir_path: path.to_string_lossy().to_string(),
                    id,
                    total_bytes,
                    files,
                    meta,
                });
            }
            entries.sort_by(|a, b| b.id.cmp(&a.id));
            Ok(entries)
        })
        .await?
    }

    /// Safely resolve a recorded dataset directory by id.
    pub fn resolve_recording_dir(&self, id: &str) -> Result<PathBuf> {
        let valid_seg = |s: &str| -> bool {
            !s.is_empty()
                && s != "."
                && s != ".."
                && !s.contains('/')
                && !s.contains('\\')
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        };
        if !valid_seg(id) || !id.starts_with("slam-") {
            return Err(anyhow!("Invalid recording id"));
        }
        let path = self.record_root.join(id);
        if !path.is_dir() {
            return Err(anyhow!("Recording directory not found: {id}"));
        }
        Ok(path)
    }

    /// Safely resolve a single file inside a recorded dataset directory for HTTP download.
    pub fn resolve_recording_file(&self, id: &str, filename: &str) -> Result<PathBuf> {
        let valid_seg = |s: &str| -> bool {
            !s.is_empty()
                && s != "."
                && s != ".."
                && !s.contains('/')
                && !s.contains('\\')
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        };
        if !valid_seg(id) || !id.starts_with("slam-") || !valid_seg(filename) {
            return Err(anyhow!("Invalid recording id or filename"));
        }
        let path = self.record_root.join(id).join(filename);
        if !path.is_file() {
            return Err(anyhow!("Recording file not found: {id}/{filename}"));
        }
        Ok(path)
    }
}

async fn write_meta_json(
    path: &Path,
    status: &SlamRecorderStatus,
    ctx: &SlamRecorderContextMeta,
) -> Result<()> {
    let doc = json!({
        "format": "ohmybeni-slam-raw-v1",
        "recording_id": status.recording_id,
        "mode": status.mode,
        "label": status.label,
        "notes": status.notes,
        "started_at_ms": status.started_at_ms,
        "stopped_at_ms": status.stopped_at_ms,
        "elapsed_ms": status.elapsed_ms,
        "active": status.active,
        "streams": {
            "stereo": {
                "enabled": status.include_stereo,
                "codec": "hevc",
                "layout": "vertical_top_left_bottom_right",
                "full_resolution": [640, 960],
                "eye_resolution": [640, 480],
                "nominal_fps": 30,
                "sei_uuid": "MDSTEREOPAIRV1\\0\\1",
                "clock_source": "device_clock_monotonic_ns",
                "bin_file": "stereo.h265",
                "index_file": "stereo_index.jsonl"
            },
            "main": {
                "enabled": status.include_main,
                "codec": "hevc",
                "nominal_resolution": [960, 720],
                "nominal_fps": 60,
                "mounted_on": "gimbal_link",
                "bin_file": "main.h265",
                "index_file": "main_index.jsonl"
            },
            "sensors": {
                "file": "sensors.jsonl",
                "clock_source": "device_clock_monotonic_ns",
                "body_imu_hz": 100,
                "gimbal_imu_hz": 50,
                "joints_hz": 50,
                "joint_order": ["left_hip", "left_knee", "left_wheel", "right_hip", "right_knee", "right_wheel", "gimbal_yaw"]
            }
        },
        "urdf_geometry": {
            "source": "Mondo-Robotics/Open-Beni",
            "frame_convention": "REP-103 (+X forward, +Y left, +Z up)",
            "body_imu_in_base_link_m": [0.0, 0.0, 0.0],
            "gimbal_in_base_link_m": [0.0, 0.0, 0.0369],
            "l1_thigh_m": URDF_L1_THIGH_M,
            "l2_shank_m": URDF_L2_SHANK_M,
            "wheel_half_track_m": URDF_WHEEL_HALF_TRACK_M,
            "wheel_track_m": URDF_WHEEL_TRACK_M,
            "wheel_radius_m": URDF_WHEEL_RADIUS_M
        },
        "robot": ctx,
        "summary": {
            "stereo_frames": status.stereo_frames,
            "stereo_sei_frames": status.stereo_sei_frames,
            "stereo_skipped_pre_idr": status.stereo_skipped_pre_idr,
            "stereo_seq_drops": status.stereo_seq_drops,
            "stereo_last_left_seq": status.stereo_last_left_seq,
            "stereo_last_right_seq": status.stereo_last_right_seq,
            "stereo_last_lr_skew_us": status.stereo_last_lr_skew_us,
            "main_frames": status.main_frames,
            "main_skipped_pre_idr": status.main_skipped_pre_idr,
            "sensor_batches": status.sensor_batches,
            "sensor_batch_drops": status.sensor_batch_drops,
            "body_imu_samples": status.body_imu_samples,
            "gimbal_imu_samples": status.gimbal_imu_samples,
            "joint_samples": status.joint_samples,
            "other_sensor_events": status.other_sensor_events,
            "dropped_queue_events": status.dropped_queue_events,
            "bytes_written": status.bytes_written
        }
    });
    let pretty = serde_json::to_string_pretty(&doc)?;
    tokio::fs::write(path, format!("{pretty}\n")).await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn run_writer_loop(
    mut rx: mpsc::Receiver<RecorderEvent>,
    mut stereo_files: Option<(BufWriter<File>, BufWriter<File>)>,
    mut main_files: Option<(BufWriter<File>, BufWriter<File>)>,
    mut sensors_file: BufWriter<File>,
    meta_path: PathBuf,
    ctx_meta: SlamRecorderContextMeta,
    status: Arc<StdRwLock<SlamRecorderStatus>>,
    dropped_queue_events: Arc<AtomicU64>,
    require_keyframe: bool,
) {
    let mut stereo_offset = 0u64;
    let mut main_offset = 0u64;
    let mut stereo_got_idr = !require_keyframe;
    let mut main_got_idr = !require_keyframe;
    let mut stereo_au_idx = 0u64;
    let mut main_au_idx = 0u64;
    let mut last_left_seq: Option<u32> = None;
    let mut last_right_seq: Option<u32> = None;
    let mut last_batch_seq: Option<u32> = None;

    let mut flush_ticker = tokio::time::interval(std::time::Duration::from_secs(1));
    flush_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            _ = flush_ticker.tick() => {
                flush_all(&mut stereo_files, &mut main_files, &mut sensors_file).await;
            }
            ev_opt = rx.recv() => {
                let Some(ev) = ev_opt else {
                    break;
                };
                match ev {
                    RecorderEvent::Flush => {
                        flush_all(&mut stereo_files, &mut main_files, &mut sensors_file).await;
                    }
                    RecorderEvent::Stop => {
                        break;
                    }
                    RecorderEvent::Video {
                        track,
                        rtp_ts,
                        recv_unix_ms,
                        contiguous,
                        annexb_au,
                        sei,
                        cached_params,
                    } => {
                        let au_info = inspect_hevc_annexb(&annexb_au);
                        match track {
                            VideoTrackKind::Stereo => {
                                let Some((ref mut bin_w, ref mut idx_w)) = stereo_files else {
                                    continue;
                                };
                                if !stereo_got_idr {
                                    if !au_info.is_keyframe {
                                        if let Ok(mut st) = status.write() {
                                            st.stereo_skipped_pre_idr += 1;
                                        }
                                        continue;
                                    }
                                    stereo_got_idr = true;
                                }

                                let prepended = !au_info.has_all_params()
                                    && au_info.is_keyframe
                                    && !cached_params.is_empty();
                                let write_len = (if prepended { cached_params.len() } else { 0 }
                                    + annexb_au.len()) as u64;

                                let mut ok = true;
                                if prepended && bin_w.write_all(&cached_params).await.is_err() {
                                    ok = false;
                                }
                                if ok && bin_w.write_all(&annexb_au).await.is_err() {
                                    ok = false;
                                }
                                if !ok {
                                    warn!("Failed writing stereo.h265 frame");
                                    continue;
                                }

                                let idx_line = json!({
                                    "au_idx": stereo_au_idx,
                                    "byte_offset": stereo_offset,
                                    "byte_len": write_len,
                                    "rtp_ts": rtp_ts,
                                    "recv_unix_ms": recv_unix_ms,
                                    "contiguous": contiguous,
                                    "is_keyframe": au_info.is_keyframe,
                                    "has_vps_sps_pps": au_info.has_all_params() || prepended,
                                    "sei": sei,
                                });
                                let mut idx_bytes = 0u64;
                                if let Ok(mut s) = serde_json::to_string(&idx_line) {
                                    s.push('\n');
                                    idx_bytes = s.len() as u64;
                                    let _ = idx_w.write_all(s.as_bytes()).await;
                                }

                                stereo_offset = stereo_offset.saturating_add(write_len);
                                stereo_au_idx += 1;

                                let mut seq_drop = 0u64;
                                let mut lr_skew_us: Option<i64> = None;
                                if let Some(ref s) = sei {
                                    if let Some(prev_l) = last_left_seq {
                                        if s.left_seq > prev_l + 1 {
                                            seq_drop = seq_drop.max((s.left_seq - prev_l - 1) as u64);
                                        }
                                    }
                                    if let Some(prev_r) = last_right_seq {
                                        if s.right_seq > prev_r + 1 {
                                            seq_drop = seq_drop.max((s.right_seq - prev_r - 1) as u64);
                                        }
                                    }
                                    last_left_seq = Some(s.left_seq);
                                    last_right_seq = Some(s.right_seq);
                                    lr_skew_us = Some(
                                        ((s.right_mono_ns as i128 - s.left_mono_ns as i128) / 1000) as i64,
                                    );
                                }

                                if let Ok(mut st) = status.write() {
                                    st.stereo_waiting_keyframe = false;
                                    st.stereo_frames += 1;
                                    if let Some(ref s) = sei {
                                        st.stereo_sei_frames += 1;
                                        st.stereo_last_left_seq = Some(s.left_seq);
                                        st.stereo_last_right_seq = Some(s.right_seq);
                                        st.stereo_last_lr_skew_us = lr_skew_us;
                                    }
                                    st.stereo_seq_drops += seq_drop;
                                    st.bytes_written += write_len + idx_bytes;
                                }
                            }
                            VideoTrackKind::Main => {
                                let Some((ref mut bin_w, ref mut idx_w)) = main_files else {
                                    continue;
                                };
                                if !main_got_idr {
                                    if !au_info.is_keyframe {
                                        if let Ok(mut st) = status.write() {
                                            st.main_skipped_pre_idr += 1;
                                        }
                                        continue;
                                    }
                                    main_got_idr = true;
                                }

                                let prepended = !au_info.has_all_params()
                                    && au_info.is_keyframe
                                    && !cached_params.is_empty();
                                let write_len = (if prepended { cached_params.len() } else { 0 }
                                    + annexb_au.len()) as u64;

                                let mut ok = true;
                                if prepended && bin_w.write_all(&cached_params).await.is_err() {
                                    ok = false;
                                }
                                if ok && bin_w.write_all(&annexb_au).await.is_err() {
                                    ok = false;
                                }
                                if !ok {
                                    warn!("Failed writing main.h265 frame");
                                    continue;
                                }

                                let idx_line = json!({
                                    "au_idx": main_au_idx,
                                    "byte_offset": main_offset,
                                    "byte_len": write_len,
                                    "rtp_ts": rtp_ts,
                                    "recv_unix_ms": recv_unix_ms,
                                    "contiguous": contiguous,
                                    "is_keyframe": au_info.is_keyframe,
                                    "has_vps_sps_pps": au_info.has_all_params() || prepended,
                                });
                                let mut idx_bytes = 0u64;
                                if let Ok(mut s) = serde_json::to_string(&idx_line) {
                                    s.push('\n');
                                    idx_bytes = s.len() as u64;
                                    let _ = idx_w.write_all(s.as_bytes()).await;
                                }

                                main_offset = main_offset.saturating_add(write_len);
                                main_au_idx += 1;

                                if let Ok(mut st) = status.write() {
                                    st.main_waiting_keyframe = false;
                                    st.main_frames += 1;
                                    st.bytes_written += write_len + idx_bytes;
                                }
                            }
                        }
                    }
                    RecorderEvent::Sensor {
                        recv_unix_ms,
                        key,
                        seq_num,
                        data,
                        odom,
                    } => {
                        let line_obj = json!({
                            "recv_unix_ms": recv_unix_ms,
                            "key": key,
                            "seq_num": seq_num,
                            "data": data,
                            "odom": odom,
                        });
                        let mut line_bytes = 0u64;
                        if let Ok(mut s) = serde_json::to_string(&line_obj) {
                            s.push('\n');
                            line_bytes = s.len() as u64;
                            let _ = sensors_file.write_all(s.as_bytes()).await;
                        }

                        if key == "device/data/robot/sdk_sensor_batch" {
                            let mut batch_drop = 0u64;
                            if let Some(seq) = data.get("batch_seq").and_then(Value::as_u64) {
                                let seq32 = seq as u32;
                                if let Some(prev) = last_batch_seq {
                                    if seq32 > prev + 1 {
                                        batch_drop = (seq32 - prev - 1) as u64;
                                    }
                                }
                                last_batch_seq = Some(seq32);
                            }
                            let n_body = data
                                .get("body_imu")
                                .and_then(Value::as_array)
                                .map(|a| a.len() as u64)
                                .unwrap_or(0);
                            let n_gimbal = data
                                .get("gimbal_imu")
                                .and_then(Value::as_array)
                                .map(|a| a.len() as u64)
                                .unwrap_or(0);
                            let n_joints = data
                                .get("joints")
                                .and_then(Value::as_array)
                                .map(|a| a.len() as u64)
                                .unwrap_or(0);

                            if let Ok(mut st) = status.write() {
                                st.sensor_batches += 1;
                                st.sensor_batch_drops += batch_drop;
                                st.body_imu_samples += n_body;
                                st.gimbal_imu_samples += n_gimbal;
                                st.joint_samples += n_joints;
                                st.bytes_written += line_bytes;
                            }
                        } else if let Ok(mut st) = status.write() {
                            st.other_sensor_events += 1;
                            st.bytes_written += line_bytes;
                        }
                    }
                }
            }
        }
    }

    flush_all(&mut stereo_files, &mut main_files, &mut sensors_file).await;

    let final_snapshot = {
        let stopped_at = now_ms();
        let dropped = dropped_queue_events.load(Ordering::Relaxed);
        if let Ok(mut st) = status.write() {
            st.active = false;
            st.stopped_at_ms = Some(stopped_at);
            st.dropped_queue_events = dropped;
            if let Some(started) = st.started_at_ms {
                st.elapsed_ms = stopped_at.saturating_sub(started);
            }
            Some(st.clone())
        } else {
            None
        }
    };

    if let Some(ref snap) = final_snapshot {
        if let Err(e) = write_meta_json(&meta_path, snap, &ctx_meta).await {
            warn!("Failed writing final SLAM meta.json: {e}");
        }
    }
}

async fn flush_all(
    stereo_files: &mut Option<(BufWriter<File>, BufWriter<File>)>,
    main_files: &mut Option<(BufWriter<File>, BufWriter<File>)>,
    sensors_file: &mut BufWriter<File>,
) {
    if let Some((b, i)) = stereo_files {
        let _ = b.flush().await;
        let _ = i.flush().await;
    }
    if let Some((b, i)) = main_files {
        let _ = b.flush().await;
        let _ = i.flush().await;
    }
    let _ = sensors_file.flush().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use beni_protocol::sei::build_stereo_sei_nalu;

    fn make_nalu(nal_type: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![0x00, 0x00, 0x00, 0x01, nal_type << 1, 0x01];
        out.extend_from_slice(payload);
        out
    }

    #[tokio::test]
    async fn records_lossless_stereo_sei_and_sensors_with_keyframe_alignment() {
        let tmp = std::env::temp_dir().join(format!("ohmybeni-slam-rec-test-{}", now_ms()));
        let rec = SlamRecorder::new(tmp.clone());

        // Pre-feed parameter sets before recording starts (simulating mid-stream start)
        let mut param_au = Vec::new();
        param_au.extend_from_slice(&make_nalu(HEVC_NAL_VPS, &[0xAA, 0x01]));
        param_au.extend_from_slice(&make_nalu(HEVC_NAL_SPS, &[0xBB, 0x02]));
        param_au.extend_from_slice(&make_nalu(HEVC_NAL_PPS, &[0xCC, 0x03]));
        param_au.extend_from_slice(&make_nalu(19, &[0xDD, 0x04]));
        rec.on_video_au(&ReceivedVideoAu {
            track: VideoTrackKind::Stereo,
            rtp_ts: 9000,
            recv_unix_ms: 1000,
            annexb_au: param_au,
            sei: None,
            contiguous: true,
        });

        let started = rec
            .start(
                SlamRecordStartRequest {
                    mode: Some("calibration".into()),
                    label: Some("AprilGrid Test".into()),
                    notes: Some("unit test".into()),
                    include_stereo: Some(true),
                    include_main: Some(false),
                    auto_preview: Some(false),
                    require_keyframe: Some(true),
                    keep_existing_map: None,
                    lock_gimbal: Some(true),
                },
                SlamRecorderContextMeta {
                    robot_addr: Some("192.168.43.88:1024".into()),
                    session_id_hex: Some("deadbeef".into()),
                    enable_stereo_negotiated: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(started.active);
        assert!(started.stereo_waiting_keyframe);
        assert!(!started.include_main);

        // 1. Leading P-frame before IDR must be skipped so frame 0 is always decodable
        rec.on_video_au(&ReceivedVideoAu {
            track: VideoTrackKind::Stereo,
            rtp_ts: 12000,
            recv_unix_ms: 1033,
            annexb_au: make_nalu(1, &[0x11, 0x22]),
            sei: None,
            contiguous: true,
        });

        // 2. IDR frame with Prefix SEI (no inline VPS/SPS/PPS -> cached params must be prepended)
        let sei1 = StereoSeiMetadata {
            version: 1,
            layout: 1,
            left_seq: 100,
            right_seq: 100,
            left_mono_ns: 5_000_000_000,
            right_mono_ns: 5_000_020_000,
            unix_ns: 1_700_000_000_000_000_000,
        };
        let mut idr_au = build_stereo_sei_nalu(&sei1);
        idr_au.extend_from_slice(&make_nalu(19, &[0x33, 0x44, 0x55]));
        rec.on_video_au(&ReceivedVideoAu {
            track: VideoTrackKind::Stereo,
            rtp_ts: 15000,
            recv_unix_ms: 1066,
            annexb_au: idr_au,
            sei: None,
            contiguous: true,
        });

        // 3. Subsequent P-frame with left_seq jump (100 -> 102 => 1 drop)
        let sei2 = StereoSeiMetadata {
            version: 1,
            layout: 1,
            left_seq: 102,
            right_seq: 102,
            left_mono_ns: 5_066_666_666,
            right_mono_ns: 5_066_686_666,
            unix_ns: 1_700_000_000_066_666_666,
        };
        let mut p_au = build_stereo_sei_nalu(&sei2);
        p_au.extend_from_slice(&make_nalu(1, &[0x66, 0x77]));
        rec.on_video_au(&ReceivedVideoAu {
            track: VideoTrackKind::Stereo,
            rtp_ts: 21000,
            recv_unix_ms: 1133,
            annexb_au: p_au,
            sei: None,
            contiguous: true,
        });

        // 4. Sensor batches (batch_seq 10 and 12 -> 1 batch drop, 4 body IMU + 2 gimbal + 2 joints each)
        for batch_seq in [10u64, 12u64] {
            let batch = json!({
                "version": 1,
                "batch_seq": batch_seq,
                "body_imu": [
                    {"sample_ts_ns": 5_000_000_000u64, "gyro": [0.0, 0.0, 0.1], "accel": [0.0, 0.0, 9.81], "euler": [0.0, 0.0, 0.0], "online": 1},
                    {"sample_ts_ns": 5_010_000_000u64, "gyro": [0.0, 0.0, 0.1], "accel": [0.0, 0.0, 9.81], "euler": [0.0, 0.0, 0.0], "online": 1},
                    {"sample_ts_ns": 5_020_000_000u64, "gyro": [0.0, 0.0, 0.1], "accel": [0.0, 0.0, 9.81], "euler": [0.0, 0.0, 0.0], "online": 1},
                    {"sample_ts_ns": 5_030_000_000u64, "gyro": [0.0, 0.0, 0.1], "accel": [0.0, 0.0, 9.81], "euler": [0.0, 0.0, 0.0], "online": 1}
                ],
                "gimbal_imu": [
                    {"sample_ts_ns": 5_000_000_000u64, "gyro": [0.0, 0.0, 0.0], "accel": [0.0, 0.0, 9.81], "euler": [0.0, 0.0, 0.0], "online": 1},
                    {"sample_ts_ns": 5_020_000_000u64, "gyro": [0.0, 0.0, 0.0], "accel": [0.0, 0.0, 9.81], "euler": [0.0, 0.0, 0.0], "online": 1}
                ],
                "joints": [
                    {"sample_ts_ns": 5_000_000_000u64, "position": [0.3, 0.5, 0.0, 0.3, 0.5, 0.0, 0.0], "velocity": [0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0], "online_mask": 127},
                    {"sample_ts_ns": 5_020_000_000u64, "position": [0.3, 0.5, 0.02, 0.3, 0.5, 0.02, 0.0], "velocity": [0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0], "online_mask": 127}
                ]
            });
            rec.on_sensor_packet(1066, "device/data/robot/sdk_sensor_batch", None, &batch, None);
        }

        let stopped = rec.stop().await.unwrap();
        assert!(!stopped.active);
        assert_eq!(stopped.stereo_skipped_pre_idr, 1);
        assert_eq!(stopped.stereo_frames, 2);
        assert_eq!(stopped.stereo_sei_frames, 2);
        assert_eq!(stopped.stereo_seq_drops, 1);
        assert_eq!(stopped.stereo_last_lr_skew_us, Some(20));
        assert_eq!(stopped.sensor_batches, 2);
        assert_eq!(stopped.sensor_batch_drops, 1);
        assert_eq!(stopped.body_imu_samples, 8);
        assert_eq!(stopped.gimbal_imu_samples, 4);
        assert_eq!(stopped.joint_samples, 4);

        let dir = PathBuf::from(stopped.dir_path.as_ref().unwrap());
        let stereo_bin = std::fs::read(dir.join("stereo.h265")).unwrap();
        let info = inspect_hevc_annexb(&stereo_bin);
        assert!(info.has_all_params(), "Cached VPS/SPS/PPS should be prepended to IDR");
        assert!(info.is_keyframe);
        assert_eq!(parse_stereo_sei(&stereo_bin), Some(sei1));

        let idx_lines: Vec<Value> = std::fs::read_to_string(dir.join("stereo_index.jsonl"))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(idx_lines.len(), 2);
        assert_eq!(idx_lines[0]["sei"]["left_mono_ns"], 5_000_000_000u64);
        assert_eq!(idx_lines[1]["sei"]["left_mono_ns"], 5_066_666_666u64);

        let listed = rec.list_recordings().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, stopped.recording_id.unwrap());

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
