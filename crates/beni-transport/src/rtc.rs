//! `str0m` Sans-IO WebRTC endpoint for Beni SDK (`beni` binary DataChannel + 1 or 2 H.265 tracks).
//!
//! Enforces Beni SDK WebRTC rules:
//! - Non-trickle LAN IPv4 UDP host candidate only (zero STUN/TURN/ICE-TCP/VPN leaks)
//! - BUNDLE + RTCP-mux (default in str0m)
//! - H.265 (`video/H265`) receive track(s): track 1 = main (`beni`), optional track 2 = stereo (`beni-stereo`)
//! - Reliable, ordered binary DataChannel named `beni`
//! - Exposes real `buffered_amount()` for `TxScheduler` congestion control and PLI keyframe requests.

use anyhow::{anyhow, Context, Result};
use beni_protocol::sei::{parse_stereo_sei, StereoSeiMetadata};
use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol as SockProtocol, Socket, Type};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use str0m::bwe::Bitrate;
use str0m::change::{SdpAnswer, SdpOffer, SdpPendingOffer};
use str0m::channel::ChannelId;
use str0m::media::{Direction, KeyframeRequestKind, MediaKind, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output, Rtc, RtcError};
use tokio::net::UdpSocket;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

/// Default str0m video packet reordering window.
/// Beni's 960x720@60 H.265 IDR keyframes frequently span 40–90 RTP packets (~45–100 KB),
/// which exceeded str0m's default of 30 packets and caused early frame truncation -> VideoToolbox
/// `-12909` cascades -> PLI storms -> libwebrtc BWE bitrate collapse.
const VIDEO_REORDERING_PACKETS: usize = 256;

/// Target bitrate clamp bounds for user-requested WebRTC video bitrate control (kbps).
pub const MIN_VIDEO_BITRATE_KBPS: u32 = 500;
pub const MAX_VIDEO_BITRATE_KBPS: u32 = 12_000;

/// Normalize an optional target bitrate (0 or None = auto / unlimited).
pub fn normalize_target_bitrate_kbps(kbps: Option<u32>) -> Option<u32> {
    kbps.filter(|&v| v > 0)
        .map(|v| v.clamp(MIN_VIDEO_BITRATE_KBPS, MAX_VIDEO_BITRATE_KBPS))
}

/// Bind a non-blocking UDP socket with enlarged OS kernel receive/send buffers so large
/// H.265 IDR packet bursts (45–100 KB arriving in <2 ms over LAN Wi-Fi) never drop in the kernel.
async fn bind_tuned_udp_socket(bind_addr: SocketAddr) -> Result<UdpSocket> {
    let domain = match bind_addr {
        SocketAddr::V4(_) => Domain::IPV4,
        SocketAddr::V6(_) => Domain::IPV6,
    };
    let sock = Socket::new(domain, Type::DGRAM, Some(SockProtocol::UDP))
        .context("Failed to create UDP socket2 handle for WebRTC")?;
    let _ = sock.set_nonblocking(true);

    // Gracefully step down if OS kern.ipc.maxsockbuf caps lower (e.g. iOS sandbox).
    for sz in [4 * 1024 * 1024, 2 * 1024 * 1024, 1024 * 1024, 512 * 1024] {
        if sock.set_recv_buffer_size(sz).is_ok() {
            break;
        }
    }
    for sz in [1024 * 1024, 512 * 1024, 256 * 1024] {
        if sock.set_send_buffer_size(sz).is_ok() {
            break;
        }
    }
    sock.bind(&bind_addr.into())
        .with_context(|| format!("Failed to bind local UDP socket {bind_addr} for WebRTC"))?;

    let std_sock: std::net::UdpSocket = sock.into();
    UdpSocket::from_std(std_sock).context("Failed to wrap UDP socket in tokio UdpSocket")
}

/// Strip local video send-source SDP attributes (`a=msid-semantic:`, `a=msid:`, `a=ssrc:`,
/// `a=ssrc-group:`) from a client `recvonly` WebRTC Offer.
///
/// Beni robot firmware disconnects/fails to answer `recvonly` offers containing local video
/// send-source declarations (confirmed by Beni engineers; `str0m` emits them unconditionally).
/// Preserves `\r\n` SDP line endings and retains H.265 `recvonly`, ICE, DTLS, BUNDLE, and `beni` DC.
pub fn sanitize_beni_offer_sdp(raw_sdp: &str) -> String {
    sanitize_beni_offer_sdp_inner(raw_sdp, None, false)
}

/// Sanitize client `recvonly` WebRTC Offer SDP and inject Google libwebrtc-compatible bitrate hints
/// on the main H.265 video track:
/// - Explicit `Some(kbps)`: sets `b=AS:<kbps>` and `x-google-{min,start,max}-bitrate`.
/// - Auto `None`: omits `b=AS:` cap and sets `x-google-min-bitrate=1500;x-google-start-bitrate=4000;x-google-max-bitrate=8000`
///   so Beni's libwebrtc starts sharp at 4 Mbps from frame #1 (instead of libwebrtc's 300 kbps default)
///   and resists collapsing into blurry low-bitrate mush on minor Wi-Fi jitter.
pub fn sanitize_beni_offer_sdp_with_bitrate(raw_sdp: &str, target_bitrate_kbps: Option<u32>) -> String {
    sanitize_beni_offer_sdp_inner(raw_sdp, target_bitrate_kbps, true)
}

fn sanitize_beni_offer_sdp_inner(
    raw_sdp: &str,
    target_bitrate_kbps: Option<u32>,
    apply_bitrate_hints: bool,
) -> String {
    let target = normalize_target_bitrate_kbps(target_bitrate_kbps);
    let mut out = String::with_capacity(raw_sdp.len() + 192);
    let mut video_section_idx: usize = 0;
    let mut in_video = false;
    let mut h265_pt: Option<String> = None;

    for line in raw_sdp.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("a=msid-semantic:")
            || trimmed.starts_with("a=msid:")
            || trimmed.starts_with("a=ssrc:")
            || trimmed.starts_with("a=ssrc-group:")
        {
            continue;
        }

        if trimmed.starts_with("m=") {
            if trimmed.starts_with("m=video ") {
                in_video = true;
                video_section_idx += 1;
                h265_pt = None;
            } else {
                in_video = false;
                h265_pt = None;
            }
            out.push_str(trimmed);
            out.push_str("\r\n");
            continue;
        }

        // Track H.265 payload type in the current m=video section.
        if in_video && trimmed.starts_with("a=rtpmap:") {
            if let Some(rest) = trimmed.strip_prefix("a=rtpmap:") {
                if let Some((pt, codec)) = rest.split_once(' ') {
                    if codec.to_ascii_uppercase().starts_with("H265/") {
                        h265_pt = Some(pt.to_string());
                    }
                }
            }
        }

        // Inject `b=AS:<kbps>` immediately after `c=` inside the main video section when explicitly capped.
        if apply_bitrate_hints && in_video && video_section_idx == 1 && trimmed.starts_with("c=") {
            out.push_str(trimmed);
            out.push_str("\r\n");
            if let Some(kbps) = target {
                out.push_str(&format!("b=AS:{kbps}\r\n"));
            }
            continue;
        }

        // Inject Google libwebrtc bitrate hints onto the main video track's H.265 `a=fmtp:` line.
        if apply_bitrate_hints && in_video && video_section_idx == 1 {
            if let Some(pt) = h265_pt.as_deref() {
                let prefix = format!("a=fmtp:{pt} ");
                if trimmed.starts_with(&prefix) && !trimmed.contains("x-google-max-bitrate") {
                    let (min_kbps, start_kbps, max_kbps) = match target {
                        Some(kbps) => (
                            (kbps / 2).clamp(300, 3000).min(kbps),
                            kbps.clamp(800, 6000).min(kbps),
                            kbps,
                        ),
                        None => (1500, 4000, AUTO_REMB_KBPS),
                    };
                    out.push_str(trimmed);
                    out.push_str(&format!(
                        ";x-google-min-bitrate={min_kbps};x-google-start-bitrate={start_kbps};x-google-max-bitrate={max_kbps}\r\n"
                    ));
                    continue;
                }
            }
        }

        out.push_str(trimmed);
        out.push_str("\r\n");
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoTrackKind {
    Main,
    Stereo,
}

#[derive(Debug, Clone)]
pub struct ReceivedVideoAu {
    pub track: VideoTrackKind,
    pub rtp_ts: u32,
    pub recv_unix_ms: u64,
    pub annexb_au: Vec<u8>,
    pub sei: Option<StereoSeiMetadata>,
    pub contiguous: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RtcStatsSnapshot {
    pub connected: bool,
    pub dc_open: bool,
    pub buffered_amount: usize,
    pub dc_tx_bytes: u64,
    pub dc_rx_bytes: u64,
    pub main_video_frames: u64,
    pub stereo_video_frames: u64,
    pub sei_parsed_count: u64,
    #[serde(default)]
    pub main_discontinuities: u64,
    #[serde(default)]
    pub stereo_discontinuities: u64,
    #[serde(default)]
    pub main_ingress_kbps: u32,
    #[serde(default)]
    pub stereo_ingress_kbps: u32,
    #[serde(default)]
    pub main_loss_pct: f32,
    #[serde(default)]
    pub main_nacks: u64,
    #[serde(default)]
    pub main_plis: u64,
    #[serde(default)]
    pub remb_kbps: u32,
}

pub struct RtcTelemetry {
    pub connected: AtomicBool,
    pub dc_open: AtomicBool,
    pub buffered_amount: AtomicUsize,
    pub dc_tx_bytes: AtomicU64,
    pub dc_rx_bytes: AtomicU64,
    pub main_video_frames: AtomicU64,
    pub stereo_video_frames: AtomicU64,
    pub sei_parsed_count: AtomicU64,
    pub main_discontinuities: AtomicU64,
    pub stereo_discontinuities: AtomicU64,
    pub main_ingress_kbps: AtomicU32,
    pub stereo_ingress_kbps: AtomicU32,
    /// Packet loss percentage scaled by 100 (e.g. 125 = 1.25%).
    pub main_loss_pct_x100: AtomicU32,
    pub main_nacks: AtomicU64,
    pub main_plis: AtomicU64,
    pub remb_kbps: AtomicU32,
}

impl Default for RtcTelemetry {
    fn default() -> Self {
        Self {
            connected: AtomicBool::new(false),
            dc_open: AtomicBool::new(false),
            buffered_amount: AtomicUsize::new(0),
            dc_tx_bytes: AtomicU64::new(0),
            dc_rx_bytes: AtomicU64::new(0),
            main_video_frames: AtomicU64::new(0),
            stereo_video_frames: AtomicU64::new(0),
            sei_parsed_count: AtomicU64::new(0),
            main_discontinuities: AtomicU64::new(0),
            stereo_discontinuities: AtomicU64::new(0),
            main_ingress_kbps: AtomicU32::new(0),
            stereo_ingress_kbps: AtomicU32::new(0),
            main_loss_pct_x100: AtomicU32::new(0),
            main_nacks: AtomicU64::new(0),
            main_plis: AtomicU64::new(0),
            remb_kbps: AtomicU32::new(0),
        }
    }
}

impl RtcTelemetry {
    pub fn snapshot(&self) -> RtcStatsSnapshot {
        RtcStatsSnapshot {
            connected: self.connected.load(Ordering::Relaxed),
            dc_open: self.dc_open.load(Ordering::Relaxed),
            buffered_amount: self.buffered_amount.load(Ordering::Relaxed),
            dc_tx_bytes: self.dc_tx_bytes.load(Ordering::Relaxed),
            dc_rx_bytes: self.dc_rx_bytes.load(Ordering::Relaxed),
            main_video_frames: self.main_video_frames.load(Ordering::Relaxed),
            stereo_video_frames: self.stereo_video_frames.load(Ordering::Relaxed),
            sei_parsed_count: self.sei_parsed_count.load(Ordering::Relaxed),
            main_discontinuities: self.main_discontinuities.load(Ordering::Relaxed),
            stereo_discontinuities: self.stereo_discontinuities.load(Ordering::Relaxed),
            main_ingress_kbps: self.main_ingress_kbps.load(Ordering::Relaxed),
            stereo_ingress_kbps: self.stereo_ingress_kbps.load(Ordering::Relaxed),
            main_loss_pct: self.main_loss_pct_x100.load(Ordering::Relaxed) as f32 / 100.0,
            main_nacks: self.main_nacks.load(Ordering::Relaxed),
            main_plis: self.main_plis.load(Ordering::Relaxed),
            remb_kbps: self.remb_kbps.load(Ordering::Relaxed),
        }
    }
}

/// Discover the exact local IPv4 address used to reach `target_ip` (avoids VPN/multi-NIC leaks).
pub fn discover_local_ipv4_for(target_ip: Ipv4Addr) -> Ipv4Addr {
    if target_ip.is_loopback() {
        return Ipv4Addr::LOCALHOST;
    }
    if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") {
        if sock.connect(SocketAddr::new(IpAddr::V4(target_ip), 1024)).is_ok() {
            if let Ok(SocketAddr::V4(v4)) = sock.local_addr() {
                if !v4.ip().is_unspecified() {
                    return *v4.ip();
                }
            }
        }
    }
    Ipv4Addr::LOCALHOST
}

pub struct PreparedClientRtc {
    rtc: Rtc,
    udp: UdpSocket,
    local_addr: SocketAddr,
    pending: SdpPendingOffer,
    offer_sdp: String,
    main_mid: Mid,
    stereo_mid: Option<Mid>,
    dc_id: ChannelId,
    initial_bitrate_kbps: Option<u32>,
}

impl PreparedClientRtc {
    /// Prepare a client WebRTC offer with 1 or 2 H.265 recvonly tracks + reliable ordered `beni` DataChannel.
    pub async fn create_offer(target_ip: Ipv4Addr, enable_stereo: bool) -> Result<Self> {
        Self::create_offer_with_bitrate(target_ip, enable_stereo, None).await
    }

    /// Prepare a client WebRTC offer with optional target video bitrate (kbps; `None` or `0` = auto).
    pub async fn create_offer_with_bitrate(
        target_ip: Ipv4Addr,
        enable_stereo: bool,
        target_bitrate_kbps: Option<u32>,
    ) -> Result<Self> {
        let local_ip = discover_local_ipv4_for(target_ip);
        let udp = bind_tuned_udp_socket(SocketAddr::new(IpAddr::V4(local_ip), 0)).await?;
        let local_addr = udp.local_addr()?;

        let mut rtc = Rtc::builder()
            .clear_codecs()
            .enable_h265(true)
            .set_reordering_size_video(VIDEO_REORDERING_PACKETS)
            .set_stats_interval(Some(Duration::from_secs(2)))
            .build(Instant::now());

        let cand = Candidate::host(local_addr, Protocol::Udp)
            .map_err(|e| anyhow!("Failed to create host ICE candidate {local_addr}: {e}"))?;
        rtc.add_local_candidate(cand);

        let mut changes = rtc.sdp_api();
        let main_mid = changes.add_media(
            MediaKind::Video,
            Direction::RecvOnly,
            Some("beni".into()),
            Some("beni-main".into()),
            None,
        );
        let stereo_mid = if enable_stereo {
            Some(changes.add_media(
                MediaKind::Video,
                Direction::RecvOnly,
                Some("beni-stereo".into()),
                Some("beni-stereo".into()),
                None,
            ))
        } else {
            None
        };
        let dc_id = changes.add_channel("beni".into());

        let (offer, pending) = changes
            .apply()
            .ok_or_else(|| anyhow!("str0m failed to produce SDP offer"))?;
        let initial_bitrate_kbps = normalize_target_bitrate_kbps(target_bitrate_kbps);
        let offer_sdp = sanitize_beni_offer_sdp_with_bitrate(&offer.to_sdp_string(), initial_bitrate_kbps);

        Ok(Self {
            rtc,
            udp,
            local_addr,
            pending,
            offer_sdp,
            main_mid,
            stereo_mid,
            dc_id,
            initial_bitrate_kbps,
        })
    }

    pub fn offer_sdp(&self) -> &str {
        &self.offer_sdp
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Apply robot SDP answer and spawn the sans-IO WebRTC driver task.
    /// Returns the active `RunningRtcEndpoint` and DataChannel byte streams for `ZenohPumpSession`.
    pub async fn accept_answer_and_run(
        mut self,
        answer_sdp: &str,
        open_timeout: Duration,
    ) -> Result<(RunningRtcEndpoint, mpsc::Sender<Vec<u8>>, mpsc::Receiver<Vec<u8>>)> {
        let answer = SdpAnswer::from_sdp_string(answer_sdp)
            .map_err(|e| anyhow!("Invalid SDP answer from robot: {e}"))?;
        self.rtc
            .sdp_api()
            .accept_answer(self.pending, answer)
            .map_err(|e| anyhow!("str0m accept_answer failed: {e}"))?;

        let (dc_tx_in, dc_tx_out) = mpsc::channel::<Vec<u8>>(512);
        let (dc_rx_in, dc_rx_out) = mpsc::channel::<Vec<u8>>(1024);
        let (video_tx, _) = broadcast::channel::<ReceivedVideoAu>(256);
        let (pli_tx, pli_rx) = mpsc::channel::<VideoTrackKind>(16);
        let (remb_tx, remb_rx) = mpsc::channel::<Option<u32>>(16);
        let (close_tx, close_rx) = oneshot::channel::<()>();
        let (open_tx, open_rx) = oneshot::channel::<()>();

        let telemetry = Arc::new(RtcTelemetry::default());
        telemetry
            .remb_kbps
            .store(self.initial_bitrate_kbps.unwrap_or(0), Ordering::Relaxed);
        let tel_bg = telemetry.clone();
        let video_tx_bg = video_tx.clone();

        let task = tokio::spawn(run_rtc_loop(
            self.rtc,
            self.udp,
            self.local_addr,
            self.main_mid,
            self.stereo_mid,
            Some(self.dc_id),
            dc_tx_out,
            dc_rx_in,
            video_tx_bg,
            pli_rx,
            remb_rx,
            close_rx,
            self.initial_bitrate_kbps,
            Some(open_tx),
            tel_bg,
        ));

        tokio::time::timeout(open_timeout, open_rx)
            .await
            .context("Timed out waiting for WebRTC DataChannel `beni` to open (robot limit is 30s)")?
            .map_err(|_| anyhow!("WebRTC loop exited before DataChannel `beni` opened"))?;

        Ok((
            RunningRtcEndpoint {
                telemetry,
                video_tx,
                pli_tx,
                remb_tx,
                close_tx: Some(close_tx),
                task,
            },
            dc_tx_in,
            dc_rx_out,
        ))
    }
}

pub struct RunningRtcEndpoint {
    pub telemetry: Arc<RtcTelemetry>,
    pub video_tx: broadcast::Sender<ReceivedVideoAu>,
    pli_tx: mpsc::Sender<VideoTrackKind>,
    remb_tx: mpsc::Sender<Option<u32>>,
    close_tx: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl RunningRtcEndpoint {
    pub fn subscribe_video(&self) -> broadcast::Receiver<ReceivedVideoAu> {
        self.video_tx.subscribe()
    }

    pub async fn request_keyframe(&self, track: VideoTrackKind) {
        let _ = self.pli_tx.send(track).await;
    }

    /// Dynamically adjust RTCP REMB target bitrate (kbps) on the live WebRTC session without reconnecting.
    /// `None` or `Some(0)` lifts any REMB cap (sends a high REMB so the robot runs at full link capacity).
    pub async fn set_target_bitrate_kbps(&self, kbps: Option<u32>) {
        let normalized = normalize_target_bitrate_kbps(kbps);
        self.telemetry
            .remb_kbps
            .store(normalized.unwrap_or(0), Ordering::Relaxed);
        let _ = self.remb_tx.send(normalized).await;
    }

    pub fn stats(&self) -> RtcStatsSnapshot {
        self.telemetry.snapshot()
    }

    pub fn close(mut self) {
        if let Some(tx) = self.close_tx.take() {
            let _ = tx.send(());
        } else {
            self.task.abort();
        }
    }
}

/// Answer-side WebRTC peer for M2 wire-level Mock Beni robot testing!
pub async fn accept_mock_robot_offer(
    offer_sdp: &str,
    bind_addr: SocketAddr,
) -> Result<(String, RunningRtcEndpoint, mpsc::Sender<Vec<u8>>, mpsc::Receiver<Vec<u8>>)> {
    let udp = bind_tuned_udp_socket(bind_addr).await?;
    let local_addr = udp.local_addr()?;

    let mut rtc = Rtc::builder()
        .clear_codecs()
        .enable_h265(true)
        .set_reordering_size_video(VIDEO_REORDERING_PACKETS)
        .build(Instant::now());
    let cand = Candidate::host(local_addr, Protocol::Udp)
        .map_err(|e| anyhow!("mock candidate error: {e}"))?;
    rtc.add_local_candidate(cand);

    let offer = SdpOffer::from_sdp_string(offer_sdp)
        .map_err(|e| anyhow!("mock invalid offer SDP: {e}"))?;
    let answer = rtc
        .sdp_api()
        .accept_offer(offer)
        .map_err(|e| anyhow!("mock accept_offer failed: {e}"))?;
    let answer_sdp = answer.to_sdp_string();

    let (dc_tx_in, dc_tx_out) = mpsc::channel::<Vec<u8>>(512);
    let (dc_rx_in, dc_rx_out) = mpsc::channel::<Vec<u8>>(1024);
    let (video_tx, _) = broadcast::channel::<ReceivedVideoAu>(64);
    let (pli_tx, pli_rx) = mpsc::channel::<VideoTrackKind>(8);
    let (remb_tx, remb_rx) = mpsc::channel::<Option<u32>>(8);
    let (close_tx, close_rx) = oneshot::channel::<()>();
    let telemetry = Arc::new(RtcTelemetry::default());
    let tel_bg = telemetry.clone();
    let video_tx_bg = video_tx.clone();

    let task = tokio::spawn(run_rtc_loop(
        rtc,
        udp,
        local_addr,
        Mid::from("0"),
        None,
        None,
        dc_tx_out,
        dc_rx_in,
        video_tx_bg,
        pli_rx,
        remb_rx,
        close_rx,
        None,
        None,
        tel_bg,
    ));

    Ok((
        answer_sdp,
        RunningRtcEndpoint {
            telemetry,
            video_tx,
            pli_tx,
            remb_tx,
            close_tx: Some(close_tx),
            task,
        },
        dc_tx_in,
        dc_rx_out,
    ))
}

/// Default generous REMB sent periodically in Auto mode (`target_bitrate_kbps = None / 0`)
/// so the robot's libwebrtc encoder stays at full clarity instead of drifting downward.
const AUTO_REMB_KBPS: u32 = 8_000;

fn apply_remb_to_tracks(rtc: &mut Rtc, main_mid: Mid, stereo_mid: Option<Mid>, target_kbps: Option<u32>) -> bool {
    let main_kbps = target_kbps.unwrap_or(AUTO_REMB_KBPS);
    let mut applied = false;
    {
        let mut direct = rtc.direct_api();
        if let Some(rx) = direct.stream_rx_by_mid(main_mid, None) {
            rx.request_remb(Bitrate::kbps(u64::from(main_kbps)));
            applied = true;
        }
        if let Some(smid) = stereo_mid {
            if let Some(rx) = direct.stream_rx_by_mid(smid, None) {
                let stereo_kbps = match target_kbps {
                    Some(k) => (k / 3).clamp(400, 2_000),
                    None => 2_000,
                };
                rx.request_remb(Bitrate::kbps(u64::from(stereo_kbps)));
                applied = true;
            }
        }
    }
    if applied {
        let _ = rtc.handle_input(Input::Timeout(Instant::now()));
    }
    applied
}

#[allow(clippy::too_many_arguments)]
async fn run_rtc_loop(
    mut rtc: Rtc,
    udp: UdpSocket,
    local_addr: SocketAddr,
    main_mid: Mid,
    stereo_mid: Option<Mid>,
    mut active_dc: Option<ChannelId>,
    mut dc_tx_out: mpsc::Receiver<Vec<u8>>,
    dc_rx_in: mpsc::Sender<Vec<u8>>,
    video_tx: broadcast::Sender<ReceivedVideoAu>,
    mut pli_rx: mpsc::Receiver<VideoTrackKind>,
    mut remb_rx: mpsc::Receiver<Option<u32>>,
    mut close_rx: oneshot::Receiver<()>,
    mut active_remb_kbps: Option<u32>,
    mut open_tx: Option<oneshot::Sender<()>>,
    telemetry: Arc<RtcTelemetry>,
) {
    let mut udp_buf = vec![0u8; 65_536];
    let mut pending_tx: Vec<Vec<u8>> = Vec::new();
    let mut last_auto_pli_main: Option<Instant> = None;
    let mut last_auto_pli_stereo: Option<Instant> = None;
    let mut last_remb_sent: Option<Instant> = None;
    let mut prev_main_stats: Option<(Instant, u64)> = None;
    let mut prev_stereo_stats: Option<(Instant, u64)> = None;
    const AUTO_PLI_COOLDOWN: Duration = Duration::from_secs(1);
    const REMB_REFRESH_INTERVAL: Duration = Duration::from_secs(1);

    loop {
        // 1. Drain all str0m outputs until Timeout
        let next_timeout = loop {
            match rtc.poll_output() {
                Ok(Output::Timeout(t)) => break t,
                Ok(Output::Transmit(tx)) => {
                    if let Err(e) = udp.send_to(&tx.contents, tx.destination).await {
                        debug!("WebRTC UDP send error: {e}");
                    }
                }
                Ok(Output::Event(ev)) => match ev {
                    Event::Connected => {
                        info!("WebRTC ICE/DTLS connected (local={local_addr})");
                        telemetry.connected.store(true, Ordering::Relaxed);
                    }
                    Event::IceConnectionStateChange(state) => {
                        info!("WebRTC ICE state changed: {state:?}");
                    }
                    Event::ChannelOpen(cid, label) => {
                        info!("WebRTC DataChannel open: {label} ({cid:?})");
                        if label == "beni" || active_dc.is_none() {
                            active_dc = Some(cid);
                            telemetry.dc_open.store(true, Ordering::Relaxed);
                            if let Some(tx) = open_tx.take() {
                                let _ = tx.send(());
                            }
                            if let Some(mut ch) = rtc.channel(cid) {
                                for chunk in pending_tx.drain(..) {
                                    telemetry
                                        .dc_tx_bytes
                                        .fetch_add(chunk.len() as u64, Ordering::Relaxed);
                                    let _ = ch.write(true, &chunk);
                                }
                                telemetry
                                    .buffered_amount
                                    .store(ch.buffered_amount(), Ordering::Relaxed);
                            }
                        }
                    }
                    Event::ChannelData(cd) => {
                        if !cd.data.is_empty() {
                            telemetry
                                .dc_rx_bytes
                                .fetch_add(cd.data.len() as u64, Ordering::Relaxed);
                            if let Err(tokio::sync::mpsc::error::TrySendError::Full(data)) =
                                dc_rx_in.try_send(cd.data)
                            {
                                let _ = dc_rx_in.send(data).await;
                            }
                        }
                    }
                    Event::ChannelClose(cid) => {
                        if active_dc == Some(cid) {
                            telemetry.dc_open.store(false, Ordering::Relaxed);
                            return;
                        }
                    }
                    Event::MediaIngressStats(st) => {
                        let is_stereo = stereo_mid == Some(st.mid);
                        if is_stereo {
                            if let Some((prev_ts, prev_bytes)) = prev_stereo_stats {
                                let dt_ms = st.timestamp.saturating_duration_since(prev_ts).as_millis() as u64;
                                if dt_ms >= 200 {
                                    let delta_bytes = st.bytes.saturating_sub(prev_bytes);
                                    let kbps = ((delta_bytes.saturating_mul(8)) / dt_ms).min(u32::MAX as u64) as u32;
                                    telemetry.stereo_ingress_kbps.store(kbps, Ordering::Relaxed);
                                }
                            }
                            prev_stereo_stats = Some((st.timestamp, st.bytes));
                        } else {
                            if let Some((prev_ts, prev_bytes)) = prev_main_stats {
                                let dt_ms = st.timestamp.saturating_duration_since(prev_ts).as_millis() as u64;
                                if dt_ms >= 200 {
                                    let delta_bytes = st.bytes.saturating_sub(prev_bytes);
                                    let kbps = ((delta_bytes.saturating_mul(8)) / dt_ms).min(u32::MAX as u64) as u32;
                                    telemetry.main_ingress_kbps.store(kbps, Ordering::Relaxed);
                                }
                            }
                            prev_main_stats = Some((st.timestamp, st.bytes));
                            telemetry.main_nacks.store(st.nacks, Ordering::Relaxed);
                            telemetry.main_plis.store(st.plis, Ordering::Relaxed);
                            if let Some(loss) = st.loss {
                                let pct_x100 = (loss.clamp(0.0, 1.0) * 10_000.0).round() as u32;
                                telemetry.main_loss_pct_x100.store(pct_x100, Ordering::Relaxed);
                            }
                        }
                    }
                    Event::MediaData(md) => {
                        let track = if stereo_mid == Some(md.mid) {
                            telemetry.stereo_video_frames.fetch_add(1, Ordering::Relaxed);
                            VideoTrackKind::Stereo
                        } else {
                            telemetry.main_video_frames.fetch_add(1, Ordering::Relaxed);
                            VideoTrackKind::Main
                        };
                        let contiguous = md.contiguous;
                        if !contiguous {
                            match track {
                                VideoTrackKind::Main => {
                                    telemetry.main_discontinuities.fetch_add(1, Ordering::Relaxed);
                                }
                                VideoTrackKind::Stereo => {
                                    telemetry.stereo_discontinuities.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                            let last_slot = match track {
                                VideoTrackKind::Main => &mut last_auto_pli_main,
                                VideoTrackKind::Stereo => &mut last_auto_pli_stereo,
                            };
                            let now = Instant::now();
                            if last_slot.is_none_or(|t| now.duration_since(t) >= AUTO_PLI_COOLDOWN) {
                                *last_slot = Some(now);
                                if let Some(mut writer) = rtc.writer(md.mid) {
                                    let res = writer.request_keyframe(None, KeyframeRequestKind::Pli);
                                    info!(
                                        ?track,
                                        ?res,
                                        bytes = md.data.len(),
                                        "H.265 RTP discontinuity detected; requested RTCP PLI keyframe"
                                    );
                                    let _ = rtc.handle_input(Input::Timeout(now));
                                }
                            }
                        }
                        let sei = if track == VideoTrackKind::Stereo {
                            let parsed = parse_stereo_sei(&md.data);
                            if parsed.is_some() {
                                telemetry.sei_parsed_count.fetch_add(1, Ordering::Relaxed);
                            }
                            parsed
                        } else {
                            None
                        };
                        let recv_unix_ms = chrono::Utc::now().timestamp_millis() as u64;
                        let _ = video_tx.send(ReceivedVideoAu {
                            track,
                            rtp_ts: md.time.numer() as u32,
                            recv_unix_ms,
                            annexb_au: md.data.to_vec(),
                            sei,
                            contiguous,
                        });
                    }
                    _ => {}
                },
                Err(RtcError::Packet(mid, pt, e)) => {
                    // str0m already consumed/discarded the corrupted segment; never tear down
                    // the whole WebRTC session on a single bad H.265 RTP packet—request PLI instead!
                    warn!("str0m H.265 depacketize error on mid={mid:?} pt={pt:?}: {e}; requesting PLI recovery");
                    if stereo_mid == Some(mid) {
                        telemetry.stereo_discontinuities.fetch_add(1, Ordering::Relaxed);
                    } else {
                        telemetry.main_discontinuities.fetch_add(1, Ordering::Relaxed);
                    }
                    let last_slot = if stereo_mid == Some(mid) {
                        &mut last_auto_pli_stereo
                    } else {
                        &mut last_auto_pli_main
                    };
                    let now = Instant::now();
                    if last_slot.is_none_or(|t| now.duration_since(t) >= AUTO_PLI_COOLDOWN) {
                        *last_slot = Some(now);
                        if let Some(mut writer) = rtc.writer(mid) {
                            let _ = writer.request_keyframe(None, KeyframeRequestKind::Pli);
                            let _ = rtc.handle_input(Input::Timeout(now));
                        }
                    }
                    continue;
                }
                Err(e) => {
                    warn!("str0m poll_output error: {e}");
                    return;
                }
            }
        };

        // Periodically refresh RTCP REMB once video is flowing (explicit user target OR generous
        // Auto 8 Mbps ceiling) so the robot's libwebrtc encoder responds dynamically and never
        // drifts to low bitrate unnecessarily.
        let video_active = telemetry.main_video_frames.load(Ordering::Relaxed) > 0
            || telemetry.stereo_video_frames.load(Ordering::Relaxed) > 0;
        if video_active || active_remb_kbps.is_some() {
            let now = Instant::now();
            if last_remb_sent.is_none_or(|t| now.duration_since(t) >= REMB_REFRESH_INTERVAL) {
                if apply_remb_to_tracks(&mut rtc, main_mid, stereo_mid, active_remb_kbps) {
                    last_remb_sent = Some(now);
                    telemetry
                        .remb_kbps
                        .store(active_remb_kbps.unwrap_or(AUTO_REMB_KBPS), Ordering::Relaxed);
                }
            }
        }

        if let Some(cid) = active_dc {
            if let Some(mut ch) = rtc.channel(cid) {
                telemetry
                    .buffered_amount
                    .store(ch.buffered_amount(), Ordering::Relaxed);
            }
        }

        if !rtc.is_alive() {
            telemetry.connected.store(false, Ordering::Relaxed);
            telemetry.dc_open.store(false, Ordering::Relaxed);
            return;
        }

        let sleep_dur = next_timeout
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(25));

        tokio::select! {
            _ = tokio::time::sleep(sleep_dur) => {
                if rtc.handle_input(Input::Timeout(Instant::now())).is_err() {
                    return;
                }
            }
            recv_res = udp.recv_from(&mut udp_buf) => {
                match recv_res {
                    Ok((n, src)) => {
                        let first_now = Instant::now();
                        if let Ok(contents) = udp_buf[..n].try_into() {
                            let input = Input::Receive(
                                first_now,
                                Receive {
                                    proto: Protocol::Udp,
                                    source: src,
                                    destination: local_addr,
                                    contents,
                                },
                            );
                            let _ = rtc.handle_input(input);
                        }
                        // Drain queued burst datagrams non-blockingly so IDR bursts don't pile up
                        // in the OS UDP receive queue or skew TWCC arrival timestamps.
                        for _ in 0..15 {
                            match udp.try_recv_from(&mut udp_buf) {
                                Ok((bn, bsrc)) => {
                                    if let Ok(contents) = udp_buf[..bn].try_into() {
                                        let input = Input::Receive(
                                            Instant::now(),
                                            Receive {
                                                proto: Protocol::Udp,
                                                source: bsrc,
                                                destination: local_addr,
                                                contents,
                                            },
                                        );
                                        let _ = rtc.handle_input(input);
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                    }
                    Err(e) => {
                        warn!("WebRTC UDP recv error: {e}");
                        return;
                    }
                }
            }
            maybe_chunk = dc_tx_out.recv() => {
                let Some(chunk) = maybe_chunk else { return; };
                if telemetry.dc_open.load(Ordering::Relaxed) {
                    if let Some(cid) = active_dc {
                        if let Some(mut ch) = rtc.channel(cid) {
                            telemetry.dc_tx_bytes.fetch_add(chunk.len() as u64, Ordering::Relaxed);
                            let _ = ch.write(true, &chunk);
                            telemetry.buffered_amount.store(ch.buffered_amount(), Ordering::Relaxed);
                        }
                    }
                } else {
                    pending_tx.push(chunk);
                }
            }
            maybe_pli = pli_rx.recv() => {
                if let Some(track) = maybe_pli {
                    let target_mid = match track {
                        VideoTrackKind::Main => main_mid,
                        VideoTrackKind::Stereo => stereo_mid.unwrap_or(main_mid),
                    };
                    if let Some(mut writer) = rtc.writer(target_mid) {
                        let res = writer.request_keyframe(None, KeyframeRequestKind::Pli);
                        info!(?track, ?target_mid, ?res, "Sent manual/watchdog RTCP PLI keyframe request");
                        let _ = rtc.handle_input(Input::Timeout(Instant::now()));
                    } else {
                        warn!(?track, ?target_mid, "RTCP PLI skipped: rtc.writer(mid) returned None");
                    }
                }
            }
            maybe_remb = remb_rx.recv() => {
                if let Some(next_kbps) = maybe_remb {
                    active_remb_kbps = next_kbps;
                    let applied = apply_remb_to_tracks(&mut rtc, main_mid, stereo_mid, next_kbps);
                    last_remb_sent = applied.then(Instant::now);
                    info!(?next_kbps, applied, "Updated live WebRTC RTCP REMB target bitrate");
                }
            }
            _ = &mut close_rx => {
                // Gracefully close DataChannel so the robot detects peer disconnect immediately
                // and re-opens TCP 1024 without waiting for ICE consent timeout.
                if let Some(cid) = active_dc {
                    rtc.direct_api().close_data_channel(cid);
                    let _ = rtc.handle_input(Input::Timeout(Instant::now()));
                    for _ in 0..8 {
                        match rtc.poll_output() {
                            Ok(Output::Transmit(tx)) => {
                                let _ = udp.send_to(&tx.contents, tx.destination).await;
                            }
                            Ok(Output::Timeout(_)) | Err(_) => break,
                            Ok(Output::Event(_)) => {}
                        }
                    }
                }
                rtc.disconnect();
                telemetry.connected.store(false, Ordering::Relaxed);
                telemetry.dc_open.store(false, Ordering::Relaxed);
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_sdp_injects_bitrate_hints_only_on_main_video_track() {
        let raw = "\
v=0\r\n\
o=str0m 1 2 IN IP4 0.0.0.0\r\n\
s=-\r\n\
t=0 0\r\n\
a=msid-semantic: WMS *\r\n\
m=video 9 UDP/TLS/RTP/SAVPF 102 103\r\n\
c=IN IP4 0.0.0.0\r\n\
a=recvonly\r\n\
a=ssrc:1234 cname:foo\r\n\
a=rtpmap:102 H265/90000\r\n\
a=fmtp:102 profile-id=1;tier-flag=0;level-id=180\r\n\
m=video 9 UDP/TLS/RTP/SAVPF 102 103\r\n\
c=IN IP4 0.0.0.0\r\n\
a=recvonly\r\n\
a=rtpmap:102 H265/90000\r\n\
a=fmtp:102 profile-id=1;tier-flag=0;level-id=180\r\n";

        let stripped_only = sanitize_beni_offer_sdp(raw);
        assert!(!stripped_only.contains("a=ssrc:"));
        assert!(!stripped_only.contains("b=AS:"));
        assert!(!stripped_only.contains("x-google-max-bitrate"));

        let auto_sdp = sanitize_beni_offer_sdp_with_bitrate(raw, None);
        assert!(!auto_sdp.contains("a=ssrc:"));
        assert!(!auto_sdp.contains("b=AS:"));
        assert_eq!(
            auto_sdp
                .matches("x-google-min-bitrate=1500;x-google-start-bitrate=4000;x-google-max-bitrate=8000")
                .count(),
            1
        );

        let capped_sdp = sanitize_beni_offer_sdp_with_bitrate(raw, Some(6000));
        assert_eq!(capped_sdp.matches("b=AS:6000\r\n").count(), 1);
        assert_eq!(
            capped_sdp
                .matches("x-google-min-bitrate=3000;x-google-start-bitrate=6000;x-google-max-bitrate=6000")
                .count(),
            1
        );
        // Second (stereo) track retains untouched fmtp without main's bitrate hints
        assert_eq!(
            capped_sdp
                .matches("a=fmtp:102 profile-id=1;tier-flag=0;level-id=180\r\n")
                .count(),
            1
        );
    }
}
