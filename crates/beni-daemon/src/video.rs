//! Real-time H.265 Annex-B -> JPEG decoder hub backed by `ffmpeg`.
//!
//! Receives raw Annex-B H.265 Access Units from `str0m` WebRTC tracks (`Main` / `Stereo`),
//! feeds them into a lazy per-track `ffmpeg` child process emitting length-delimited `mpjpeg`
//! frames, caches the latest decoded JPEG for `/api/video/snapshot` & ClawSpine `look()`, and
//! broadcasts every decoded frame to `/api/video/stream` live MJPEG subscribers.

use beni_transport::VideoTrackKind;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{broadcast, mpsc, Mutex, RwLock};
use tracing::{debug, info, warn};

const MPJPEG_BOUNDARY: &str = "BENIFRAMEDELIM";
const MAX_JPEG_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct DecodedJpegFrame {
    pub bytes: Arc<Vec<u8>>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub decoded_ms: u64,
    pub seq: u64,
}

struct TrackDecoder {
    label: &'static str,
    latest: Arc<RwLock<Option<DecodedJpegFrame>>>,
    frame_tx: broadcast::Sender<DecodedJpegFrame>,
    decoded_count: Arc<AtomicU64>,
    input_tx: Arc<Mutex<Option<mpsc::Sender<Vec<u8>>>>>,
}

impl TrackDecoder {
    fn new(label: &'static str) -> Self {
        let (frame_tx, _) = broadcast::channel(8);
        Self {
            label,
            latest: Arc::new(RwLock::new(None)),
            frame_tx,
            decoded_count: Arc::new(AtomicU64::new(0)),
            input_tx: Arc::new(Mutex::new(None)),
        }
    }

    async fn push_annexb(&self, mut annexb: Vec<u8>) {
        if annexb.is_empty() {
            return;
        }
        // Defensively ensure Annex-B start code prefix
        if !(annexb.starts_with(&[0, 0, 0, 1]) || annexb.starts_with(&[0, 0, 1])) {
            let mut prefixed = Vec::with_capacity(annexb.len() + 4);
            prefixed.extend_from_slice(&[0, 0, 0, 1]);
            prefixed.extend_from_slice(&annexb);
            annexb = prefixed;
        }

        let tx_opt = {
            let mut guard = self.input_tx.lock().await;
            let need_spawn = match guard.as_ref() {
                Some(tx) => tx.is_closed(),
                None => true,
            };
            if need_spawn {
                match self.spawn_ffmpeg() {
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
            // Never block the WebRTC receiver task if ffmpeg lags momentarily
            let _ = tx.try_send(annexb);
        }
    }

    fn spawn_ffmpeg(&self) -> std::io::Result<mpsc::Sender<Vec<u8>>> {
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
                "5",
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
        let input_slot = self.input_tx.clone();

        info!("Spawned ffmpeg H.265->MJPEG decoder for `{label}` camera");

        // Feed Annex-B H.265 units to ffmpeg stdin
        tokio::spawn(async move {
            while let Some(au) = rx.recv().await {
                if stdin.write_all(&au).await.is_err() {
                    break;
                }
            }
            let _ = stdin.shutdown().await;
        });

        // Log ffmpeg stderr at debug/warn level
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

        // Read mpjpeg frames from ffmpeg stdout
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
                            if seq == 1 {
                                info!(
                                    "First decoded H.265->JPEG frame on `{label}` ({}B, {:?}x{:?})",
                                    buf.len(),
                                    width,
                                    height
                                );
                            }
                            let frame = DecodedJpegFrame {
                                bytes: Arc::new(buf),
                                width,
                                height,
                                decoded_ms: chrono::Utc::now().timestamp_millis() as u64,
                                seq,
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
        let mut guard = self.input_tx.lock().await;
        *guard = None;
        *self.latest.write().await = None;
        self.decoded_count.store(0, Ordering::Relaxed);
    }
}

pub struct VideoDecoderHub {
    main: TrackDecoder,
    stereo: TrackDecoder,
}

impl Default for VideoDecoderHub {
    fn default() -> Self {
        Self::new()
    }
}

impl VideoDecoderHub {
    pub fn new() -> Self {
        Self {
            main: TrackDecoder::new("main"),
            stereo: TrackDecoder::new("stereo"),
        }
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

    pub async fn push_annexb(&self, kind: VideoTrackKind, annexb: Vec<u8>) {
        self.track(kind).push_annexb(annexb).await;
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
