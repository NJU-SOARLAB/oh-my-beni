//! Real-time H.265 Annex-B -> JPEG decoder hub.
//!
//! Supports two backends transparently:
//! 1. **External hardware decoder sink** (iOS VideoToolbox / Android MediaCodec): raw Annex-B H.265
//!    Access Units are forwarded synchronously via `ExternalH265Sink`, and the host injects decoded
//!    JPEG frames back via `VideoDecoderHub::inject_decoded_jpeg(...)`.
//! 2. **Desktop `ffmpeg` fallback** (`feature = "ffmpeg-video"`): lazy per-track `ffmpeg` child
//!    process emitting length-delimited `mpjpeg` frames.
//!
//! Both paths populate the exact same `/api/video/snapshot`, `/api/video/stream`, and ClawSpine
//! `beni_look` cache/broadcast channels.

use beni_transport::VideoTrackKind;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use tokio::sync::{broadcast, RwLock};
use tracing::info;

pub const DEFAULT_VIDEO_JPEG_QUALITY: u8 = 90;
pub const MIN_VIDEO_JPEG_QUALITY: u8 = 60;
pub const MAX_VIDEO_JPEG_QUALITY: u8 = 98;
pub const DEFAULT_VIDEO_TARGET_FPS: u8 = 30;
pub const MIN_VIDEO_TARGET_FPS: u8 = 10;
pub const MAX_VIDEO_TARGET_FPS: u8 = 60;

pub fn clamp_jpeg_quality(q: u8) -> u8 {
    q.clamp(MIN_VIDEO_JPEG_QUALITY, MAX_VIDEO_JPEG_QUALITY)
}

pub fn clamp_target_fps(fps: u8) -> u8 {
    fps.clamp(MIN_VIDEO_TARGET_FPS, MAX_VIDEO_TARGET_FPS)
}

/// Map JPEG quality percentage (60..=98) to FFmpeg MJPEG `-q:v` (2=highest .. 5=standard).
pub fn map_jpeg_quality_to_ffmpeg_qv(quality: u8) -> u8 {
    match clamp_jpeg_quality(quality) {
        92..=98 => 2,
        84..=91 => 3,
        74..=83 => 4,
        _ => 5,
    }
}

/// Returns `true` when an Annex-B HEVC (H.265) access unit contains an IRAP keyframe NAL unit
/// (BLA/IDR/CRA, NAL types 16..=23). Used to gate decoding cleanly after RTP discontinuities so
/// orphaned/corrupted P-frames never trigger hardware `-12909` error cascades.
pub fn contains_hevc_irap(annexb: &[u8]) -> bool {
    let n = annexb.len();
    let mut i = 0usize;
    while i + 3 < n {
        let start_len = if annexb[i] == 0 && annexb[i + 1] == 0 && annexb[i + 2] == 1 {
            3
        } else if i + 4 < n
            && annexb[i] == 0
            && annexb[i + 1] == 0
            && annexb[i + 2] == 0
            && annexb[i + 3] == 1
        {
            4
        } else {
            i += 1;
            continue;
        };
        let nal_idx = i + start_len;
        if nal_idx < n {
            let nal_type = (annexb[nal_idx] >> 1) & 0x3F;
            if (16..=23).contains(&nal_type) {
                return true;
            }
        }
        i = nal_idx + 1;
    }
    false
}

#[cfg(feature = "ffmpeg-video")]
use std::process::Stdio;
#[cfg(feature = "ffmpeg-video")]
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
#[cfg(feature = "ffmpeg-video")]
use tokio::process::Command;
#[cfg(feature = "ffmpeg-video")]
use tokio::sync::{mpsc, Mutex};
#[cfg(feature = "ffmpeg-video")]
use tracing::{debug, warn};

#[cfg(feature = "ffmpeg-video")]
const MPJPEG_BOUNDARY: &str = "BENIFRAMEDELIM";
#[cfg(feature = "ffmpeg-video")]
const MAX_JPEG_BYTES: usize = 8 * 1024 * 1024;

/// External hardware H.265 decoder callback (e.g. Apple VideoToolbox `VTDecompressionSession`).
pub trait ExternalH265Sink: Send + Sync {
    fn on_h265_access_unit(&self, kind: VideoTrackKind, annexb: &[u8]);
}

/// Compact robot pose stamped onto a decoded camera frame at capture/decode time (`BENI-52`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct FramePose {
    pub x_m: f32,
    pub y_m: f32,
    pub yaw_deg: f32,
    pub gimbal_deg: f32,
    pub pitch_deg: f32,
    pub velocity_cms: i32,
}

/// Compact per-image capture metadata (sequence, UTC wall-clock ms, and pose at decode time).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct FrameMeta {
    pub seq: u64,
    pub wall_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pose: Option<FramePose>,
}

#[derive(Debug, Clone)]
pub struct DecodedJpegFrame {
    pub bytes: Arc<Vec<u8>>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub decoded_ms: u64,
    pub seq: u64,
    pub pose: Option<FramePose>,
}

struct TrackDecoder {
    label: &'static str,
    latest: Arc<RwLock<Option<DecodedJpegFrame>>>,
    frame_tx: broadcast::Sender<DecodedJpegFrame>,
    decoded_count: Arc<AtomicU64>,
    last_decoded_ms: Arc<AtomicU64>,
    latest_pose: Arc<StdMutex<Option<FramePose>>>,
    #[cfg(feature = "ffmpeg-video")]
    input_tx: Arc<Mutex<Option<mpsc::Sender<Vec<u8>>>>>,
}

impl TrackDecoder {
    fn new(label: &'static str, latest_pose: Arc<StdMutex<Option<FramePose>>>) -> Self {
        let (frame_tx, _) = broadcast::channel(16);
        Self {
            label,
            latest: Arc::new(RwLock::new(None)),
            frame_tx,
            decoded_count: Arc::new(AtomicU64::new(0)),
            last_decoded_ms: Arc::new(AtomicU64::new(0)),
            latest_pose,
            #[cfg(feature = "ffmpeg-video")]
            input_tx: Arc::new(Mutex::new(None)),
        }
    }

    async fn publish_jpeg(&self, buf: Vec<u8>, width_hint: Option<u32>, height_hint: Option<u32>) {
        if buf.len() < 2 || buf[0] != 0xFF || buf[1] != 0xD8 {
            return;
        }
        let (parsed_w, parsed_h) = if width_hint.is_some() && height_hint.is_some() {
            (width_hint, height_hint)
        } else {
            parse_jpeg_dimensions(&buf)
        };
        let width = width_hint.or(parsed_w);
        let height = height_hint.or(parsed_h);
        let seq = self.decoded_count.fetch_add(1, Ordering::Relaxed) + 1;
        let decoded_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
        self.last_decoded_ms.store(decoded_ms, Ordering::Relaxed);
        if seq == 1 {
            info!(
                "First decoded H.265->JPEG frame on `{}` ({}B, {:?}x{:?})",
                self.label,
                buf.len(),
                width,
                height
            );
        }
        let pose = *self.latest_pose.lock().unwrap_or_else(|e| e.into_inner());
        let frame = DecodedJpegFrame {
            bytes: Arc::new(buf),
            width,
            height,
            decoded_ms,
            seq,
            pose,
        };
        *self.latest.write().await = Some(frame.clone());
        let _ = self.frame_tx.send(frame);
    }

    #[cfg(feature = "ffmpeg-video")]
    async fn push_annexb_ffmpeg(&self, annexb: Vec<u8>, qv: u8) {
        let tx_opt = {
            let mut guard = self.input_tx.lock().await;
            let need_spawn = match guard.as_ref() {
                Some(tx) => tx.is_closed(),
                None => true,
            };
            if need_spawn {
                match self.spawn_ffmpeg(qv) {
                    Ok(tx) => {
                        *guard = Some(tx.clone());
                        Some(tx)
                    }
                    Err(e) => {
                        warn!("Failed to spawn ffmpeg H.265 decoder for {}: {e}", self.label);
                        None
                    }
                }
            } else {
                guard.clone()
            }
        };

        if let Some(tx) = tx_opt {
            let _ = tx.try_send(annexb);
        }
    }

    #[cfg(feature = "ffmpeg-video")]
    async fn restart_ffmpeg(&self) {
        let mut guard = self.input_tx.lock().await;
        *guard = None;
    }

    #[cfg(feature = "ffmpeg-video")]
    fn spawn_ffmpeg(&self, qv: u8) -> std::io::Result<mpsc::Sender<Vec<u8>>> {
        let qv_str = qv.clamp(2, 10).to_string();
        let mut child = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-probesize",
                "65536",
                "-analyzeduration",
                "100000",
                "-fflags",
                "nobuffer",
                "-flags",
                "low_delay",
                "-f",
                "hevc",
                "-i",
                "pipe:0",
                "-an",
                "-strict",
                "unofficial",
                "-pix_fmt",
                "yuvj420p",
                "-f",
                "mpjpeg",
                "-flush_packets",
                "1",
                "-boundary_tag",
                MPJPEG_BOUNDARY,
                "-q:v",
                &qv_str,
                "pipe:1",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;

        let mut stdin = child.stdin.take().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::Other, "ffmpeg missing stdin")
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::Other, "ffmpeg missing stdout")
        })?;
        let stderr = child.stderr.take();

        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(64);
        let label = self.label;
        let latest = self.latest.clone();
        let frame_tx = self.frame_tx.clone();
        let decoded_count = self.decoded_count.clone();
        let last_decoded_ms = self.last_decoded_ms.clone();
        let latest_pose = self.latest_pose.clone();
        let input_slot = self.input_tx.clone();

        info!("Spawned ffmpeg H.265->MJPEG decoder for `{label}` camera");

        tokio::spawn(async move {
            while let Some(au) = rx.recv().await {
                if stdin.write_all(&au).await.is_err() {
                    break;
                }
            }
            let _ = stdin.shutdown().await;
        });

        if let Some(err_stream) = stderr {
            tokio::spawn(async move {
                let mut err_reader = BufReader::new(err_stream);
                let mut line = String::new();
                while let Ok(n) = err_reader.read_line(&mut line).await {
                    if n == 0 {
                        break;
                    }
                    let msg = line.trim();
                    if !msg.is_empty() {
                        debug!("ffmpeg[{label}]: {msg}");
                    }
                    line.clear();
                }
            });
        }

        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            let mut content_length: Option<usize> = None;

            loop {
                line.clear();
                match reader.read_line(&mut line).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    if let Some(len) = content_length.take() {
                        if len == 0 || len > MAX_JPEG_BYTES {
                            warn!("ffmpeg[{label}] unexpected JPEG frame length {len}");
                            break;
                        }
                        let mut buf = vec![0u8; len];
                        if reader.read_exact(&mut buf).await.is_err() {
                            break;
                        }
                        if buf.len() >= 2 && buf[0] == 0xFF && buf[1] == 0xD8 {
                            let (width, height) = parse_jpeg_dimensions(&buf);
                            let seq = decoded_count.fetch_add(1, Ordering::Relaxed) + 1;
                            let decoded_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
                            last_decoded_ms.store(decoded_ms, Ordering::Relaxed);
                            if seq == 1 {
                                info!(
                                    "First decoded H.265->JPEG frame on `{label}` ({}B, {:?}x{:?})",
                                    buf.len(),
                                    width,
                                    height
                                );
                            }
                            let pose = *latest_pose.lock().unwrap_or_else(|e| e.into_inner());
                            let frame = DecodedJpegFrame {
                                bytes: Arc::new(buf),
                                width,
                                height,
                                decoded_ms,
                                seq,
                                pose,
                            };
                            *latest.write().await = Some(frame.clone());
                            let _ = frame_tx.send(frame);
                        }
                    }
                    continue;
                }
                if trimmed.starts_with("--") {
                    content_length = None;
                    continue;
                }
                if let Some((k, v)) = trimmed.split_once(':') {
                    if k.trim().eq_ignore_ascii_case("content-length") {
                        content_length = v.trim().parse::<usize>().ok();
                    }
                }
            }

            let _ = child.wait().await;
            let mut guard = input_slot.lock().await;
            if guard.as_ref().map(|t| t.is_closed()).unwrap_or(false) {
                *guard = None;
            }
            debug!("ffmpeg[{label}] decoder exited");
        });

        Ok(tx)
    }

    async fn reset(&self) {
        #[cfg(feature = "ffmpeg-video")]
        {
            let mut guard = self.input_tx.lock().await;
            *guard = None;
        }
        *self.latest.write().await = None;
        self.decoded_count.store(0, Ordering::Relaxed);
        self.last_decoded_ms.store(0, Ordering::Relaxed);
    }
}

pub struct VideoDecoderHub {
    main: TrackDecoder,
    stereo: TrackDecoder,
    latest_pose: Arc<StdMutex<Option<FramePose>>>,
    external_sink: RwLock<Option<Arc<dyn ExternalH265Sink>>>,
    jpeg_quality: AtomicU8,
    target_fps: AtomicU8,
}

impl Default for VideoDecoderHub {
    fn default() -> Self {
        Self::new()
    }
}

impl VideoDecoderHub {
    pub fn new() -> Self {
        Self::with_params(DEFAULT_VIDEO_JPEG_QUALITY, DEFAULT_VIDEO_TARGET_FPS)
    }

    pub fn with_params(jpeg_quality: u8, target_fps: u8) -> Self {
        let latest_pose = Arc::new(StdMutex::new(None));
        Self {
            main: TrackDecoder::new("main", latest_pose.clone()),
            stereo: TrackDecoder::new("stereo", latest_pose.clone()),
            latest_pose,
            external_sink: RwLock::new(None),
            jpeg_quality: AtomicU8::new(clamp_jpeg_quality(jpeg_quality)),
            target_fps: AtomicU8::new(clamp_target_fps(target_fps)),
        }
    }

    /// Update the live odometry pose (and optional head-relative gimbal yaw in deg from joint 6)
    /// used to stamp incoming decoded frames (lock-free of async runtime).
    pub fn update_pose_odom(&self, x_m: f32, y_m: f32, yaw_deg: f32, gimbal_rel_deg: Option<f32>) {
        let mut g = self.latest_pose.lock().unwrap_or_else(|e| e.into_inner());
        let p = g.get_or_insert_with(FramePose::default);
        p.x_m = x_m;
        p.y_m = y_m;
        p.yaw_deg = yaw_deg;
        if let Some(gim) = gimbal_rel_deg {
            p.gimbal_deg = gim;
        }
    }

    /// Update live pitch/velocity fields used to stamp incoming decoded frames.
    /// Does NOT overwrite `gimbal_deg` because `robot/status.gimbal_angle` is in the robot-boot
    /// absolute IMU frame rather than the head-relative joint frame (`BENI-54`).
    pub fn update_pose_body(&self, velocity_cms: i32, pitch_deg: f32) {
        let mut g = self.latest_pose.lock().unwrap_or_else(|e| e.into_inner());
        let p = g.get_or_insert_with(FramePose::default);
        p.velocity_cms = velocity_cms;
        p.pitch_deg = pitch_deg;
    }

    /// Clear cached pose when disconnected so stale poses are never attached to future frames.
    pub fn clear_pose(&self) {
        *self.latest_pose.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Lock-free read of `(jpeg_quality_pct, target_fps)` for hardware VideoToolbox / FFmpeg encoders.
    pub fn encode_params(&self) -> (u8, u8) {
        (
            clamp_jpeg_quality(self.jpeg_quality.load(Ordering::Relaxed)),
            clamp_target_fps(self.target_fps.load(Ordering::Relaxed)),
        )
    }

    /// Update JPEG encode quality (`60..=98`) and target display FPS (`10..=60`).
    /// Takes effect immediately for native VideoToolbox and respawns FFmpeg cleanly if `-q:v` changed.
    pub async fn set_encode_params(&self, jpeg_quality: u8, target_fps: u8) {
        let q = clamp_jpeg_quality(jpeg_quality);
        let fps = clamp_target_fps(target_fps);
        let prev_q = self.jpeg_quality.swap(q, Ordering::Relaxed);
        self.target_fps.store(fps, Ordering::Relaxed);
        #[cfg(feature = "ffmpeg-video")]
        if map_jpeg_quality_to_ffmpeg_qv(prev_q) != map_jpeg_quality_to_ffmpeg_qv(q) {
            self.main.restart_ffmpeg().await;
            self.stereo.restart_ffmpeg().await;
        }
        #[cfg(not(feature = "ffmpeg-video"))]
        let _ = prev_q;
    }

    pub fn subscriber_count(&self, kind: VideoTrackKind) -> usize {
        self.track(kind).frame_tx.receiver_count()
    }

    fn track(&self, kind: VideoTrackKind) -> &TrackDecoder {
        match kind {
            VideoTrackKind::Main => &self.main,
            VideoTrackKind::Stereo => &self.stereo,
        }
    }

    pub fn parse_camera(camera: &str) -> VideoTrackKind {
        if camera.eq_ignore_ascii_case("stereo") {
            VideoTrackKind::Stereo
        } else {
            VideoTrackKind::Main
        }
    }

    /// Attach or detach a platform-native hardware H.265 decoder sink (e.g. iOS VideoToolbox).
    pub async fn set_external_sink(&self, sink: Option<Arc<dyn ExternalH265Sink>>) {
        *self.external_sink.write().await = sink;
    }

    /// Inject a hardware-decoded JPEG frame directly from the native host into the broadcast hub.
    pub async fn inject_decoded_jpeg(
        &self,
        kind: VideoTrackKind,
        jpeg: Vec<u8>,
        width: Option<u32>,
        height: Option<u32>,
    ) {
        self.track(kind).publish_jpeg(jpeg, width, height).await;
    }

    pub async fn push_annexb(&self, kind: VideoTrackKind, mut annexb: Vec<u8>) {
        if annexb.is_empty() {
            return;
        }
        if !(annexb.starts_with(&[0, 0, 0, 1]) || annexb.starts_with(&[0, 0, 1])) {
            let mut prefixed = Vec::with_capacity(annexb.len() + 4);
            prefixed.extend_from_slice(&[0, 0, 0, 1]);
            prefixed.extend_from_slice(&annexb);
            annexb = prefixed;
        }

        if let Some(sink) = self.external_sink.read().await.clone() {
            sink.on_h265_access_unit(kind, &annexb);
            return;
        }

        #[cfg(feature = "ffmpeg-video")]
        {
            let qv = map_jpeg_quality_to_ffmpeg_qv(self.jpeg_quality.load(Ordering::Relaxed));
            self.track(kind).push_annexb_ffmpeg(annexb, qv).await;
        }
    }

    pub async fn latest_frame(&self, kind: VideoTrackKind) -> Option<DecodedJpegFrame> {
        self.track(kind).latest.read().await.clone()
    }

    pub async fn subscribe(
        &self,
        kind: VideoTrackKind,
    ) -> (Option<DecodedJpegFrame>, broadcast::Receiver<DecodedJpegFrame>) {
        let t = self.track(kind);
        let latest = t.latest.read().await.clone();
        (latest, t.frame_tx.subscribe())
    }

    pub fn decoded_count(&self, kind: VideoTrackKind) -> u64 {
        self.track(kind).decoded_count.load(Ordering::Relaxed)
    }

    pub fn last_decoded_ms(&self, kind: VideoTrackKind) -> Option<u64> {
        let ms = self.track(kind).last_decoded_ms.load(Ordering::Relaxed);
        (ms > 0).then_some(ms)
    }

    pub async fn reset(&self) {
        self.main.reset().await;
        self.stereo.reset().await;
    }
}

/// Extract `(width, height)` from a JPEG SOF0/SOF1/SOF2 marker without extra crate dependencies.
fn parse_jpeg_dimensions(jpeg: &[u8]) -> (Option<u32>, Option<u32>) {
    if jpeg.len() < 4 || jpeg[0] != 0xFF || jpeg[1] != 0xD8 {
        return (None, None);
    }
    let mut i = 2usize;
    while i + 4 <= jpeg.len() {
        if jpeg[i] != 0xFF {
            i += 1;
            continue;
        }
        while i < jpeg.len() && jpeg[i] == 0xFF {
            i += 1;
        }
        if i >= jpeg.len() {
            break;
        }
        let marker = jpeg[i];
        i += 1;
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if i + 2 > jpeg.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([jpeg[i], jpeg[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > jpeg.len() {
            break;
        }
        if matches!(marker, 0xC0 | 0xC1 | 0xC2) && seg_len >= 7 {
            let h = u16::from_be_bytes([jpeg[i + 3], jpeg[i + 4]]) as u32;
            let w = u16::from_be_bytes([jpeg[i + 5], jpeg[i + 6]]) as u32;
            return (Some(w), Some(h));
        }
        i += seg_len;
    }
    (None, None)
}
