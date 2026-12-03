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
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use str0m::change::{SdpAnswer, SdpOffer, SdpPendingOffer};
use str0m::channel::ChannelId;
use str0m::media::{Direction, KeyframeRequestKind, MediaKind, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output, Rtc, RtcError};
use tokio::net::UdpSocket;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

/// Strip local video send-source SDP attributes (`a=msid-semantic:`, `a=msid:`, `a=ssrc:`,
/// `a=ssrc-group:`) from a client `recvonly` WebRTC Offer.
///
/// Beni robot firmware disconnects/fails to answer `recvonly` offers containing local video
/// send-source declarations (confirmed by Beni engineers; `str0m` emits them unconditionally).
/// Preserves `\r\n` SDP line endings and retains H.265 `recvonly`, ICE, DTLS, BUNDLE, and `beni` DC.
pub fn sanitize_beni_offer_sdp(raw_sdp: &str) -> String {
    let mut out = String::with_capacity(raw_sdp.len());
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
}

impl PreparedClientRtc {
    /// Prepare a client WebRTC offer with 1 or 2 H.265 recvonly tracks + reliable ordered `beni` DataChannel.
    pub async fn create_offer(target_ip: Ipv4Addr, enable_stereo: bool) -> Result<Self> {
        let local_ip = discover_local_ipv4_for(target_ip);
        let udp = UdpSocket::bind(SocketAddr::new(IpAddr::V4(local_ip), 0))
            .await
            .context("Failed to bind local UDP socket for WebRTC")?;
        let local_addr = udp.local_addr()?;

        let mut rtc = Rtc::builder()
            .clear_codecs()
            .enable_h265(true)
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
        let offer_sdp = sanitize_beni_offer_sdp(&offer.to_sdp_string());

        Ok(Self {
            rtc,
            udp,
            local_addr,
            pending,
            offer_sdp,
            main_mid,
            stereo_mid,
            dc_id,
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
        let (dc_rx_in, dc_rx_out) = mpsc::channel::<Vec<u8>>(512);
        let (video_tx, _) = broadcast::channel::<ReceivedVideoAu>(32);
        let (pli_tx, pli_rx) = mpsc::channel::<VideoTrackKind>(16);
        let (open_tx, open_rx) = oneshot::channel::<()>();

        let telemetry = Arc::new(RtcTelemetry::default());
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
    task: JoinHandle<()>,
}

impl RunningRtcEndpoint {
    pub fn subscribe_video(&self) -> broadcast::Receiver<ReceivedVideoAu> {
        self.video_tx.subscribe()
    }

    pub async fn request_keyframe(&self, track: VideoTrackKind) {
        let _ = self.pli_tx.send(track).await;
    }

    pub fn stats(&self) -> RtcStatsSnapshot {
        self.telemetry.snapshot()
    }

    pub fn close(self) {
        self.task.abort();
    }
}

/// Answer-side WebRTC peer for M2 wire-level Mock Beni robot testing!
pub async fn accept_mock_robot_offer(
    offer_sdp: &str,
    bind_addr: SocketAddr,
) -> Result<(String, RunningRtcEndpoint, mpsc::Sender<Vec<u8>>, mpsc::Receiver<Vec<u8>>)> {
    let udp = UdpSocket::bind(bind_addr).await?;
    let local_addr = udp.local_addr()?;

    let mut rtc = Rtc::builder()
        .clear_codecs()
        .enable_h265(true)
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
    let (dc_rx_in, dc_rx_out) = mpsc::channel::<Vec<u8>>(512);
    let (video_tx, _) = broadcast::channel::<ReceivedVideoAu>(16);
    let (pli_tx, pli_rx) = mpsc::channel::<VideoTrackKind>(8);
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
        None,
        tel_bg,
    ));

    Ok((
        answer_sdp,
        RunningRtcEndpoint {
            telemetry,
            video_tx,
            pli_tx,
            task,
        },
        dc_tx_in,
        dc_rx_out,
    ))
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
    mut open_tx: Option<oneshot::Sender<()>>,
    telemetry: Arc<RtcTelemetry>,
) {
    let mut udp_buf = vec![0u8; 65_536];
    let mut pending_tx: Vec<Vec<u8>> = Vec::new();
    let mut last_auto_pli_main: Option<Instant> = None;
    let mut last_auto_pli_stereo: Option<Instant> = None;
    const AUTO_PLI_COOLDOWN: Duration = Duration::from_secs(1);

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
                            let _ = dc_rx_in.send(cd.data).await;
                        }
                    }
                    Event::ChannelClose(cid) => {
                        if active_dc == Some(cid) {
                            telemetry.dc_open.store(false, Ordering::Relaxed);
                            return;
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
                        if let Ok(contents) = udp_buf[..n].try_into() {
                            let input = Input::Receive(
                                Instant::now(),
                                Receive {
                                    proto: Protocol::Udp,
                                    source: src,
                                    destination: local_addr,
                                    contents,
                                },
                            );
                            let _ = rtc.handle_input(input);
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
        }
    }
}
