//! High-level Beni SDK LAN Client Session:
//! TLS 1.3 External PSK -> Signaling Zenoh -> SDP Offer/Answer -> WebRTC (`beni` DC + H.265)
//! -> Business Zenoh -> `beni/session` 16B attachment -> `seq_num` RPC matcher & `device/**` sniffer.

use crate::credentials::BeniCredentials;
use crate::psk_tls::{dial_psk_tls, TlsHandshakeReport};
use crate::rtc::{PreparedClientRtc, ReceivedVideoAu, RtcStatsSnapshot, RunningRtcEndpoint, VideoTrackKind};
use crate::zenoh_pump::ZenohPumpSession;
use anyhow::{anyhow, bail, Context, Result};
use beni_protocol::{BeniCodec, DecodedEnvelope};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, oneshot, RwLock};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionStage {
    Disconnected,
    TlsPsk,
    SignalingZenoh,
    SdpExchange,
    WebRtcConnecting,
    WaitingSessionId,
    Online,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageTiming {
    pub stage: ConnectionStage,
    pub elapsed_ms: u64,
    pub detail: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ConnectionTimeline {
    pub stage: Option<ConnectionStage>,
    pub robot_addr: String,
    pub stages: Vec<StageTiming>,
    pub offer_sdp: Option<String>,
    pub answer_sdp: Option<String>,
    pub signaling_wire_dumps: Vec<(String, String)>,
    pub business_wire_dumps: Vec<(String, String)>,
    pub session_id_hex: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboundPacket {
    pub recv_unix_ms: u64,
    pub key: String,
    pub raw_hex: String,
    pub decoded: Option<DecodedEnvelope>,
    pub decode_error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ConnectOptions {
    pub enable_stereo: bool,
    /// Optional WebRTC target video bitrate in kbps (`None` or `0` = auto / firmware native max).
    pub target_bitrate_kbps: Option<u32>,
    pub tls_timeout: Duration,
    pub signaling_timeout: Duration,
    pub datachannel_timeout: Duration,
    pub session_id_timeout: Duration,
    pub zigzag_robot_status: bool,
}

impl Default for ConnectOptions {
    fn default() -> Self {
        Self {
            enable_stereo: true,
            target_bitrate_kbps: None,
            tls_timeout: Duration::from_secs(3),
            signaling_timeout: Duration::from_secs(20),
            datachannel_timeout: Duration::from_secs(30),
            session_id_timeout: Duration::from_secs(10),
            zigzag_robot_status: true,
        }
    }
}

type PendingKey = (String, u32);

pub struct BeniClientSession {
    pub codec: Arc<BeniCodec>,
    pub timeline: Arc<RwLock<ConnectionTimeline>>,
    zenoh: Arc<ZenohPumpSession>,
    rtc: Arc<RunningRtcEndpoint>,
    session_id: Arc<RwLock<[u8; 16]>>,
    last_session_rx_ms: Arc<AtomicU64>,
    seq_counter: AtomicU32,
    pending_rpcs: Arc<Mutex<HashMap<PendingKey, oneshot::Sender<DecodedEnvelope>>>>,
    inbound_tx: broadcast::Sender<InboundPacket>,
    bg_tasks: Vec<JoinHandle<()>>,
}

impl BeniClientSession {
    /// Execute full G1 -> G5 Beni SDK connection handshake.
    pub async fn connect(creds: &BeniCredentials, opts: ConnectOptions) -> Result<Self> {
        match Self::connect_with_timeline(creds, opts).await {
            Ok(s) => Ok(s),
            Err((err, tl)) => {
                if !tl.signaling_wire_dumps.is_empty() {
                    warn!(
                        "Connection failed at {:?} ({:#}); signaling wire dumps ({}): {:?}",
                        tl.stage,
                        err,
                        tl.signaling_wire_dumps.len(),
                        tl.signaling_wire_dumps
                    );
                }
                Err(err)
            }
        }
    }

    /// Execute full G1 -> G5 handshake, preserving partial `ConnectionTimeline` (including
    /// `offer_sdp`, `answer_sdp`, and `signaling_wire_dumps`) even when a stage fails.
    pub async fn connect_with_timeline(
        creds: &BeniCredentials,
        opts: ConnectOptions,
    ) -> std::result::Result<Self, (anyhow::Error, ConnectionTimeline)> {
        let mut tl = ConnectionTimeline {
            stage: Some(ConnectionStage::TlsPsk),
            robot_addr: format!("{}:{}", creds.local_ip, creds.port),
            ..Default::default()
        };
        let fail = |mut tl: ConnectionTimeline, err: anyhow::Error| -> (anyhow::Error, ConnectionTimeline) {
            tl.stage = Some(ConnectionStage::Failed);
            tl.last_error = Some(format!("{err:#}"));
            (err, tl)
        };

        let t_total = Instant::now();
        let target_ip: Ipv4Addr = match creds
            .local_ip
            .parse()
            .with_context(|| format!("Invalid robot IPv4 local_ip: {}", creds.local_ip))
        {
            Ok(ip) => ip,
            Err(e) => return Err(fail(tl, e)),
        };
        let robot_addr = SocketAddr::new(IpAddr::V4(target_ip), creds.port);

        // Step 1 (G1): Derive external PSK & establish TLS 1.3 External PSK over TCP 1024
        let psk = match creds.derive_external_psk() {
            Ok(p) => p,
            Err(e) => return Err(fail(tl, e)),
        };
        let (tls_stream, tls_report): (_, TlsHandshakeReport) =
            match dial_psk_tls(robot_addr, psk, opts.tls_timeout).await {
                Ok(v) => v,
                Err(e) => return Err(fail(tl, e)),
            };
        tl.stages.push(StageTiming {
            stage: ConnectionStage::TlsPsk,
            elapsed_ms: tls_report.elapsed_ms,
            detail: format!(
                "{} / {} (reused={}, no_cert={})",
                tls_report.version, tls_report.cipher, tls_report.session_reused, tls_report.peer_cert_absent
            ),
        });
        info!("G1 TLS 1.3 External PSK verified to {robot_addr} in {}ms", tls_report.elapsed_ms);

        // Step 2 (G2): Prepare local WebRTC Offer BEFORE signaling & open signaling Zenoh over TLS
        tl.stage = Some(ConnectionStage::SignalingZenoh);
        let t_sig = Instant::now();
        let prepared_rtc = match PreparedClientRtc::create_offer_with_bitrate(
            target_ip,
            opts.enable_stereo,
            opts.target_bitrate_kbps,
        )
        .await
        {
            Ok(r) => r,
            Err(e) => return Err(fail(tl, e)),
        };
        let offer_sdp = prepared_rtc.offer_sdp().to_string();
        tl.offer_sdp = Some(offer_sdp.clone());

        let sig_zenoh = match tokio::time::timeout(
            opts.signaling_timeout,
            ZenohPumpSession::over_async_stream(tls_stream),
        )
        .await
        .context("G2 signaling Zenoh handshake timed out")
        .and_then(|r| r)
        {
            Ok(z) => z,
            Err(e) => return Err(fail(tl, e)),
        };
        tl.stages.push(StageTiming {
            stage: ConnectionStage::SignalingZenoh,
            elapsed_ms: t_sig.elapsed().as_millis() as u64,
            detail: "Signaling Zenoh session established over PSK-TLS".into(),
        });
        info!("G2 signaling Zenoh established in {}ms", t_sig.elapsed().as_millis());

        // Step 3 (G3): Subscribe `device/sdk/webrtc/answer` FIRST, then publish `app/sdk/webrtc/offer`
        // Strictly avoid wildcard `**` subscribers on the signaling session.
        tl.stage = Some(ConnectionStage::SdpExchange);
        let t_sdp = Instant::now();
        debug!("G3 sanitized offer SDP ({} bytes):\n{}", offer_sdp.len(), offer_sdp);
        let answer_sub = match sig_zenoh
            .session
            .declare_subscriber("device/sdk/webrtc/answer")
            .await
            .map_err(|e| anyhow!("Failed to subscribe device/sdk/webrtc/answer: {e}"))
        {
            Ok(s) => s,
            Err(e) => {
                tl.signaling_wire_dumps = sig_zenoh.dumps();
                sig_zenoh.close().await;
                return Err(fail(tl, e));
            }
        };
        // Brief settle so subscriber declaration reaches robot before offer PUT
        tokio::time::sleep(Duration::from_millis(120)).await;
        if let Err(e) = sig_zenoh
            .put_octet_stream("app/sdk/webrtc/offer", offer_sdp.as_bytes().to_vec())
            .await
        {
            tl.signaling_wire_dumps = sig_zenoh.dumps();
            drop(answer_sub);
            sig_zenoh.close().await;
            return Err(fail(tl, e));
        }
        info!(
            "G3 published sanitized app/sdk/webrtc/offer ({}B, stereo={}), awaiting device/sdk/webrtc/answer...",
            offer_sdp.len(),
            opts.enable_stereo
        );

        let answer_sample = match tokio::time::timeout(opts.signaling_timeout, async {
            tokio::select! {
                ans = answer_sub.recv_async() => {
                    ans.map_err(|e| anyhow!("G3 answer subscriber closed: {e}"))
                }
                reason = sig_zenoh.wait_remote_closed() => {
                    // Robot closes TCP 1024 right after sending answer: give local Zenoh a short
                    // grace window to finish delivering any buffered answer frame before failing.
                    match tokio::time::timeout(Duration::from_millis(500), answer_sub.recv_async()).await {
                        Ok(Ok(sample)) => Ok(sample),
                        Ok(Err(e)) => Err(anyhow!(
                            "G3 remote closed signaling TLS ({reason}); answer subscriber closed: {e}"
                        )),
                        Err(_) => Err(anyhow!(
                            "G3 remote closed signaling TLS before device/sdk/webrtc/answer arrived ({reason})"
                        )),
                    }
                }
            }
        })
        .await
        .context("G3 timed out waiting for device/sdk/webrtc/answer")
        .and_then(|r| r)
        {
            Ok(s) => s,
            Err(e) => {
                tl.signaling_wire_dumps = sig_zenoh.dumps();
                drop(answer_sub);
                sig_zenoh.close().await;
                return Err(fail(tl, e));
            }
        };
        let answer_bytes = answer_sample.payload().to_bytes();
        let answer_sdp = match String::from_utf8(answer_bytes.to_vec())
            .context("G3 SDP answer is not valid UTF-8")
        {
            Ok(s) => s,
            Err(e) => {
                tl.signaling_wire_dumps = sig_zenoh.dumps();
                drop(answer_sub);
                sig_zenoh.close().await;
                return Err(fail(tl, e));
            }
        };
        tl.answer_sdp = Some(answer_sdp.clone());
        tl.signaling_wire_dumps = sig_zenoh.dumps();
        tl.stages.push(StageTiming {
            stage: ConnectionStage::SdpExchange,
            elapsed_ms: t_sdp.elapsed().as_millis() as u64,
            detail: format!("Exchanged SDP ({}B offer / {}B answer)", offer_sdp.len(), answer_sdp.len()),
        });
        info!(
            "G3 received device/sdk/webrtc/answer ({}B) in {}ms",
            answer_sdp.len(),
            t_sdp.elapsed().as_millis()
        );
        drop(answer_sub);
        sig_zenoh.close().await;

        // Step 4 (G4): Establish WebRTC (UDP 1024) and open DataChannel `beni` within 30s
        tl.stage = Some(ConnectionStage::WebRtcConnecting);
        let t_rtc = Instant::now();
        let (rtc, dc_tx, dc_rx) = match prepared_rtc
            .accept_answer_and_run(&answer_sdp, opts.datachannel_timeout)
            .await
        {
            Ok(v) => v,
            Err(e) => return Err(fail(tl, e)),
        };
        tl.stages.push(StageTiming {
            stage: ConnectionStage::WebRtcConnecting,
            elapsed_ms: t_rtc.elapsed().as_millis() as u64,
            detail: "WebRTC ICE/DTLS connected & DataChannel `beni` open".into(),
        });
        info!("G4 WebRTC connected & DataChannel `beni` open in {}ms", t_rtc.elapsed().as_millis());

        // Step 5 (G5): Start business Zenoh over DataChannel & wait for 17-byte `beni/session`
        tl.stage = Some(ConnectionStage::WaitingSessionId);
        let t_sid = Instant::now();
        let biz_zenoh = match ZenohPumpSession::over_datachannel(dc_tx, dc_rx).await {
            Ok(z) => Arc::new(z),
            Err(e) => {
                rtc.close();
                return Err(fail(tl, e));
            }
        };

        let sid_sub = match biz_zenoh
            .session
            .declare_subscriber("beni/session")
            .await
            .map_err(|e| anyhow!("Failed to subscribe beni/session: {e}"))
        {
            Ok(s) => s,
            Err(e) => {
                tl.business_wire_dumps = biz_zenoh.dumps();
                rtc.close();
                return Err(fail(tl, e));
            }
        };
        let dev_sub = match biz_zenoh
            .session
            .declare_subscriber("device/**")
            .await
            .map_err(|e| anyhow!("Failed to subscribe device/**: {e}"))
        {
            Ok(s) => s,
            Err(e) => {
                tl.business_wire_dumps = biz_zenoh.dumps();
                rtc.close();
                return Err(fail(tl, e));
            }
        };

        let first_sid_sample = match tokio::time::timeout(opts.session_id_timeout, sid_sub.recv_async())
            .await
            .context("G5 timed out waiting for 17-byte beni/session ID")
            .and_then(|r| r.map_err(|e| anyhow!("G5 beni/session subscriber closed: {e}")))
        {
            Ok(s) => s,
            Err(e) => {
                tl.business_wire_dumps = biz_zenoh.dumps();
                rtc.close();
                return Err(fail(tl, e));
            }
        };
        let first_sid_bytes = first_sid_sample.payload().to_bytes();
        if first_sid_bytes.len() < 16 {
            tl.business_wire_dumps = biz_zenoh.dumps();
            rtc.close();
            return Err(fail(
                tl,
                anyhow!("Invalid beni/session payload length: {}", first_sid_bytes.len()),
            ));
        }
        let mut initial_sid = [0u8; 16];
        initial_sid.copy_from_slice(&first_sid_bytes[..16]);

        tl.session_id_hex = Some(hex::encode(initial_sid));
        tl.business_wire_dumps = biz_zenoh.dumps();
        tl.stage = Some(ConnectionStage::Online);
        tl.stages.push(StageTiming {
            stage: ConnectionStage::WaitingSessionId,
            elapsed_ms: t_sid.elapsed().as_millis() as u64,
            detail: format!("Session ID {} received (total {}ms)", hex::encode(initial_sid), t_total.elapsed().as_millis()),
        });
        info!(
            "G5 session online: beni/session ID={} (total {}ms)",
            hex::encode(initial_sid),
            t_total.elapsed().as_millis()
        );

        let session_id = Arc::new(RwLock::new(initial_sid));
        let now_ms = chrono::Utc::now().timestamp_millis() as u64;
        let last_session_rx_ms = Arc::new(AtomicU64::new(now_ms));
        let codec = Arc::new(BeniCodec::new(
            beni_protocol::TopicRegistry::default_global().clone(),
            opts.zigzag_robot_status,
        ));
        let pending_rpcs: Arc<Mutex<HashMap<PendingKey, oneshot::Sender<DecodedEnvelope>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let (inbound_tx, _) = broadcast::channel::<InboundPacket>(1024);

        // Background task 1: keep tracking 250ms `beni/session` heartbeat
        let sid_store = session_id.clone();
        let sid_ts = last_session_rx_ms.clone();
        let sid_task = tokio::spawn(async move {
            while let Ok(sample) = sid_sub.recv_async().await {
                let b = sample.payload().to_bytes();
                if b.len() >= 16 {
                    let mut arr = [0u8; 16];
                    arr.copy_from_slice(&b[..16]);
                    *sid_store.write().await = arr;
                    sid_ts.store(chrono::Utc::now().timestamp_millis() as u64, Ordering::Relaxed);
                }
            }
        });

        // Background task 2: wildcard `device/**` subscriber + Protobuf decoder + RPC response router
        let codec_bg = codec.clone();
        let pending_bg = pending_rpcs.clone();
        let inbound_bg = inbound_tx.clone();
        let dev_task = tokio::spawn(async move {
            while let Ok(sample) = dev_sub.recv_async().await {
                let key = sample.key_expr().as_str().to_string();
                let raw = sample.payload().to_bytes().to_vec();
                let recv_unix_ms = chrono::Utc::now().timestamp_millis() as u64;

                let (decoded, decode_error) = if codec_bg.registry().resolve(&key).is_some() {
                    match codec_bg.decode_envelope(&key, &raw) {
                        Ok(env) => {
                            if let Some(seq) = env.header_seq_num {
                                if let Ok(mut map) = pending_bg.lock() {
                                    if let Some(tx) = map.remove(&(key.clone(), seq)) {
                                        let _ = tx.send(env.clone());
                                    }
                                }
                            }
                            (Some(codec_bg.scrub_envelope(&env)), None)
                        }
                        Err(e) => (None, Some(e.to_string())),
                    }
                } else {
                    debug!("Undocumented device key observed: {key} ({}B)", raw.len());
                    (None, None)
                };

                let _ = inbound_bg.send(InboundPacket {
                    recv_unix_ms,
                    key,
                    raw_hex: hex::encode(&raw),
                    decoded,
                    decode_error,
                });
            }
        });

        Ok(Self {
            codec,
            timeline: Arc::new(RwLock::new(tl)),
            zenoh: biz_zenoh,
            rtc: Arc::new(rtc),
            session_id,
            last_session_rx_ms,
            seq_counter: AtomicU32::new(1),
            pending_rpcs,
            inbound_tx,
            bg_tasks: vec![sid_task, dev_task],
        })
    }

    pub fn next_seq(&self) -> u32 {
        let s = self.seq_counter.fetch_add(1, Ordering::Relaxed);
        if s == 0 {
            self.seq_counter.fetch_add(1, Ordering::Relaxed)
        } else {
            s
        }
    }

    pub async fn session_id(&self) -> [u8; 16] {
        *self.session_id.read().await
    }

    pub fn session_stale_ms(&self) -> u64 {
        let now = chrono::Utc::now().timestamp_millis() as u64;
        now.saturating_sub(self.last_session_rx_ms.load(Ordering::Relaxed))
    }

    pub fn rtc_stats(&self) -> RtcStatsSnapshot {
        self.rtc.stats()
    }

    pub fn subscribe_inbound(&self) -> broadcast::Receiver<InboundPacket> {
        self.inbound_tx.subscribe()
    }

    pub fn subscribe_video(&self) -> broadcast::Receiver<ReceivedVideoAu> {
        self.rtc.subscribe_video()
    }

    pub async fn request_keyframe(&self, track: VideoTrackKind) {
        self.rtc.request_keyframe(track).await;
    }

    pub async fn set_target_bitrate_kbps(&self, kbps: Option<u32>) {
        self.rtc.set_target_bitrate_kbps(kbps).await;
    }

    /// Publish a one-way Protobuf command (`app/...`) with automatic 16-byte session attachment.
    pub async fn publish_topic(&self, topic_or_key: &str, data: &Value, seq_num: Option<u32>) -> Result<Vec<u8>> {
        let spec = self
            .codec
            .registry()
            .resolve(topic_or_key)
            .ok_or_else(|| anyhow!("Unknown topic: {topic_or_key}"))?;
        let payload = self.codec.encode_envelope(&spec.topic, data, seq_num)?;
        let sid = self.session_id().await;
        self.zenoh.put_protobuf(&spec.key, payload.clone(), &sid).await?;
        Ok(payload)
    }

    /// Publish a request/response RPC and await matched `(response_key, header.seq_num)`.
    pub async fn call_rpc(
        &self,
        topic_or_key: &str,
        data: &Value,
        timeout_override: Option<Duration>,
    ) -> Result<DecodedEnvelope> {
        let spec = self
            .codec
            .registry()
            .resolve(topic_or_key)
            .ok_or_else(|| anyhow!("Unknown topic: {topic_or_key}"))?;
        let rsp_topic = spec
            .response_topic
            .as_deref()
            .ok_or_else(|| anyhow!("Topic {} has no declared response_topic", spec.topic))?;
        let rsp_spec = self
            .codec
            .registry()
            .resolve(rsp_topic)
            .ok_or_else(|| anyhow!("Unknown response topic: {rsp_topic}"))?;

        let seq = self.next_seq();
        let (tx, rx) = oneshot::channel();
        let pending_key = (rsp_spec.key.clone(), seq);
        {
            let mut map = self.pending_rpcs.lock().unwrap();
            map.insert(pending_key.clone(), tx);
        }

        if let Err(e) = self.publish_topic(&spec.topic, data, Some(seq)).await {
            self.pending_rpcs.lock().unwrap().remove(&pending_key);
            return Err(e);
        }

        let timeout = timeout_override
            .unwrap_or_else(|| Duration::from_millis(spec.timeout_ms.unwrap_or(5000)));
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(rsp)) => Ok(rsp),
            Ok(Err(_)) => {
                self.pending_rpcs.lock().unwrap().remove(&pending_key);
                bail!("RPC {} (seq={seq}) channel dropped", spec.topic)
            }
            Err(_) => {
                self.pending_rpcs.lock().unwrap().remove(&pending_key);
                bail!("RPC {} (seq={seq}) timed out after {}ms", spec.topic, timeout.as_millis())
            }
        }
    }

    pub async fn close(self) {
        for h in self.bg_tasks {
            h.abort();
        }
        if let Ok(z) = Arc::try_unwrap(self.zenoh) {
            z.close().await;
        }
        if let Ok(r) = Arc::try_unwrap(self.rtc) {
            r.close();
        }
    }
}
