//! Official Eclipse Zenoh loopback byte-pump over arbitrary byte streams (PSK-TLS or WebRTC DataChannel).
//!
//! Standard Zenoh links are compile-time fixed (tcp/udp/tls/ws/...), so we open a local
//! loopback TCP listener (`127.0.0.1:<ephemeral>`, `TCP_NODELAY`), point an official Zenoh
//! client session (`scouting=false`) at it, and pump raw stream bytes bidirectionally into
//! the TLS 1.3 PSK socket (signaling) or WebRTC DataChannel `beni` (business session).

use anyhow::{Context, Result};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use zenoh::bytes::Encoding;
use zenoh::Config;

pub const DC_MAX_CHUNK_BYTES: usize = 16_384;

#[derive(Debug, Clone)]
pub struct WireSample {
    pub key: String,
    pub payload: Vec<u8>,
    pub encoding: String,
    pub attachment: Option<Vec<u8>>,
}

pub struct ZenohPumpSession {
    pub session: zenoh::Session,
    pub first_wire_dumps: Arc<Mutex<Vec<(String, String)>>>,
    remote_closed_rx: watch::Receiver<Option<String>>,
    pump_task: JoinHandle<()>,
}

impl ZenohPumpSession {
    /// Start a Zenoh client session pumped over any `AsyncRead + AsyncWrite` stream (e.g. PSK-TLS).
    pub async fn over_async_stream<S>(stream: S) -> Result<Self>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let dumps = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        let dumps_bg = dumps.clone();
        let (closed_tx, closed_rx) = watch::channel::<Option<String>>(None);
        let t0 = Instant::now();

        let pump_task = tokio::spawn(async move {
            let Ok((local_tcp, _)) = listener.accept().await else {
                return;
            };
            let _ = local_tcp.set_nodelay(true);
            let (mut lr, mut lw) = tokio::io::split(local_tcp);
            let (mut rr, mut rw) = tokio::io::split(stream);

            let d1 = dumps_bg.clone();
            let c2s = async move {
                let mut buf = [0u8; DC_MAX_CHUNK_BYTES];
                loop {
                    match lr.read(&mut buf).await {
                        Ok(0) => {
                            tracing::debug!("zenoh_pump c2s: local TCP EOF (+{}ms)", t0.elapsed().as_millis());
                            break;
                        }
                        Err(e) => {
                            tracing::debug!("zenoh_pump c2s: local TCP err (+{}ms): {e}", t0.elapsed().as_millis());
                            break;
                        }
                        Ok(n) => {
                            let ms = t0.elapsed().as_millis();
                            tracing::debug!("zenoh_pump TX +{ms}ms {n}B: {}", hex::encode(&buf[..n.min(64)]));
                            if let Ok(mut guard) = d1.lock() {
                                if guard.len() < 32 {
                                    guard.push((
                                        format!("TX +{ms}ms ({n}B)"),
                                        hex::encode(&buf[..n.min(64)]),
                                    ));
                                }
                            }
                            if let Err(e) = rw.write_all(&buf[..n]).await {
                                tracing::debug!("zenoh_pump c2s: remote write err (+{}ms): {e}", t0.elapsed().as_millis());
                                break;
                            }
                            let _ = rw.flush().await;
                        }
                    }
                }
                let _ = rw.shutdown().await;
            };

            let d2 = dumps_bg.clone();
            let closed_tx_rx = closed_tx.clone();
            let s2c = async move {
                let mut buf = [0u8; DC_MAX_CHUNK_BYTES];
                loop {
                    match rr.read(&mut buf).await {
                        Ok(0) => {
                            let ms = t0.elapsed().as_millis();
                            tracing::debug!("zenoh_pump s2c: remote TLS EOF (+{ms}ms)");
                            if let Ok(mut guard) = d2.lock() {
                                if guard.len() < 32 {
                                    guard.push((format!("EOF +{ms}ms"), "remote TLS EOF".into()));
                                }
                            }
                            let _ = closed_tx_rx.send(Some(format!("remote TLS EOF at +{ms}ms")));
                            break;
                        }
                        Err(e) => {
                            let ms = t0.elapsed().as_millis();
                            tracing::debug!("zenoh_pump s2c: remote TLS err (+{ms}ms): {e}");
                            if let Ok(mut guard) = d2.lock() {
                                if guard.len() < 32 {
                                    guard.push((format!("ERR +{ms}ms"), format!("remote TLS err: {e}")));
                                }
                            }
                            let _ = closed_tx_rx.send(Some(format!("remote TLS err at +{ms}ms: {e}")));
                            break;
                        }
                        Ok(n) => {
                            let ms = t0.elapsed().as_millis();
                            tracing::debug!("zenoh_pump RX +{ms}ms {n}B: {}", hex::encode(&buf[..n.min(64)]));
                            if let Ok(mut guard) = d2.lock() {
                                if guard.len() < 32 {
                                    guard.push((
                                        format!("RX +{ms}ms ({n}B)"),
                                        hex::encode(&buf[..n.min(64)]),
                                    ));
                                }
                            }
                            if let Err(e) = lw.write_all(&buf[..n]).await {
                                tracing::debug!("zenoh_pump s2c: local write err (+{ms}ms): {e}");
                                break;
                            }
                        }
                    }
                }
                let _ = lw.shutdown().await;
            };

            tokio::pin!(c2s);
            tokio::pin!(s2c);
            tokio::select! {
                _ = &mut c2s => {
                    let _ = tokio::time::timeout(Duration::from_millis(150), &mut s2c).await;
                }
                _ = &mut s2c => {
                    // Robot closes TCP 1024 immediately after publishing SDP answer: keep
                    // local_tcp open briefly after half-closing `lw` so local Zenoh finishes
                    // reading any final RX frames without hitting a loopback TCP RST.
                    let _ = tokio::time::timeout(Duration::from_millis(500), &mut c2s).await;
                }
            }
        });

        let session = open_zenoh_client(port).await?;
        Ok(Self {
            session,
            first_wire_dumps: dumps,
            remote_closed_rx: closed_rx,
            pump_task,
        })
    }

    /// Start a Zenoh client session pumped over WebRTC DataChannel byte channels (chunked <=16 KiB).
    pub async fn over_datachannel(
        dc_tx: mpsc::Sender<Vec<u8>>,
        mut dc_rx: mpsc::Receiver<Vec<u8>>,
    ) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let dumps = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        let dumps_bg = dumps.clone();
        let (closed_tx, closed_rx) = watch::channel::<Option<String>>(None);

        let pump_task = tokio::spawn(async move {
            let Ok((local_tcp, _)) = listener.accept().await else {
                return;
            };
            let _ = local_tcp.set_nodelay(true);
            let (mut lr, mut lw) = tokio::io::split(local_tcp);

            let d1 = dumps_bg.clone();
            let c2dc = async move {
                let mut buf = [0u8; DC_MAX_CHUNK_BYTES];
                loop {
                    match lr.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if let Ok(mut guard) = d1.lock() {
                                if guard.len() < 12 {
                                    guard.push(("DC_TX".into(), hex::encode(&buf[..n.min(48)])));
                                }
                            }
                            if dc_tx.send(buf[..n].to_vec()).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            };

            let d2 = dumps_bg.clone();
            let dc2c = async move {
                while let Some(chunk) = dc_rx.recv().await {
                    if chunk.is_empty() {
                        continue; // Spec: ignore empty binary DataChannel messages
                    }
                    if let Ok(mut guard) = d2.lock() {
                        if guard.len() < 12 {
                            guard.push((
                                "DC_RX".into(),
                                hex::encode(&chunk[..chunk.len().min(48)]),
                            ));
                        }
                    }
                    if lw.write_all(&chunk).await.is_err() {
                        break;
                    }
                }
                let _ = closed_tx.send(Some("DataChannel RX closed".into()));
                let _ = lw.shutdown().await;
            };

            tokio::select! {
                _ = c2dc => {},
                _ = dc2c => {},
            }
        });

        let session = open_zenoh_client(port).await?;
        Ok(Self {
            session,
            first_wire_dumps: dumps,
            remote_closed_rx: closed_rx,
            pump_task,
        })
    }

    /// Wait until the remote byte stream reports EOF or an I/O error.
    pub async fn wait_remote_closed(&self) -> String {
        let mut rx = self.remote_closed_rx.clone();
        loop {
            if let Some(reason) = rx.borrow().clone() {
                return reason;
            }
            if rx.changed().await.is_err() {
                return "pump task exited".into();
            }
        }
    }

    pub async fn put_protobuf(&self, key: &str, payload: Vec<u8>, session_id: &[u8; 16]) -> Result<()> {
        self.session
            .put(key, payload)
            .encoding(Encoding::APPLICATION_PROTOBUF)
            .attachment(session_id.as_slice())
            .await
            .map_err(|e| anyhow::anyhow!("Zenoh put {key} failed: {e}"))?;
        Ok(())
    }

    pub async fn put_octet_stream(&self, key: &str, payload: Vec<u8>) -> Result<()> {
        self.session
            .put(key, payload)
            .encoding(Encoding::APPLICATION_OCTET_STREAM)
            .await
            .map_err(|e| anyhow::anyhow!("Zenoh put {key} failed: {e}"))?;
        Ok(())
    }

    pub fn dumps(&self) -> Vec<(String, String)> {
        self.first_wire_dumps
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub async fn close(self) {
        let _ = self.session.close().await;
        self.pump_task.abort();
    }
}

async fn open_zenoh_client(local_port: u16) -> Result<zenoh::Session> {
    let mut cfg = Config::default();
    cfg.insert_json5("mode", r#""client""#)
        .map_err(|e| anyhow::anyhow!("zenoh mode config: {e}"))?;
    cfg.insert_json5(
        "connect/endpoints",
        &format!(r#"["tcp/127.0.0.1:{local_port}"]"#),
    )
    .map_err(|e| anyhow::anyhow!("zenoh connect config: {e}"))?;
    cfg.insert_json5("scouting/multicast/enabled", "false")
        .map_err(|e| anyhow::anyhow!("zenoh multicast config: {e}"))?;
    cfg.insert_json5("scouting/gossip/enabled", "false")
        .map_err(|e| anyhow::anyhow!("zenoh gossip config: {e}"))?;
    zenoh::open(cfg)
        .await
        .map_err(|e| anyhow::anyhow!("zenoh::open failed: {e}"))
        .context("Failed to establish Zenoh session over loopback byte-pump")
}

/// Open a local Zenoh peer listening on an ephemeral loopback TCP port (for M2 Mock Beni robot).
pub async fn open_mock_zenoh_peer() -> Result<(zenoh::Session, u16)> {
    let probe = TcpListener::bind("127.0.0.1:0").await?;
    let port = probe.local_addr()?.port();
    drop(probe);

    let mut cfg = Config::default();
    cfg.insert_json5("mode", r#""peer""#)
        .map_err(|e| anyhow::anyhow!("zenoh peer mode: {e}"))?;
    cfg.insert_json5(
        "listen/endpoints",
        &format!(r#"["tcp/127.0.0.1:{port}"]"#),
    )
    .map_err(|e| anyhow::anyhow!("zenoh listen: {e}"))?;
    cfg.insert_json5("scouting/multicast/enabled", "false")
        .map_err(|e| anyhow::anyhow!("zenoh multicast: {e}"))?;
    cfg.insert_json5("scouting/gossip/enabled", "false")
        .map_err(|e| anyhow::anyhow!("zenoh gossip: {e}"))?;
    let session = zenoh::open(cfg)
        .await
        .map_err(|e| anyhow::anyhow!("mock zenoh peer open failed: {e}"))?;
    Ok((session, port))
}
