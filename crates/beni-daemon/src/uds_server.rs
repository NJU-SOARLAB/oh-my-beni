//! ClawSpine BodyProtocol 2.1 Unix Domain Socket NDJSON Server.
//!
//! Wire framing: one JSON object per newline (`\n`).
//! - Client -> Server: `{"id": 1, "method": "...", "params": {...}}`
//! - Server -> Client (RPC reply): `{"id": 1, "ok": true, "result": ...}` or `{"id": 1, "ok": false, "error": "..."}`
//! - Server -> Client (push): `{"event": BodyEvent}`

use crate::core::BeniCore;
use anyhow::{Context, Result};
use beni_protocol::{
    BodyEvent, ClientRole, EventLevel, SupersededByRule, WatchSpec, BODY_PROTOCOL_VERSION,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
#[cfg(unix)]
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

/// Deterministically map any path into a valid Windows Named Pipe path (`\\.\pipe\...`).
/// Matches TypeScript `normalizeIpcPath()` in `@ohmybeni/clawspine-beni`.
pub fn normalize_windows_pipe_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with(r"\\.\pipe\")
        || lower.starts_with("//./pipe/")
        || lower.starts_with(r"\\.\pipe/")
        || lower.starts_with(r"//./pipe\")
    {
        let rest = trimmed[9..].replace('/', "\\");
        return format!(r"\\.\pipe\{rest}");
    }
    let without_drive = if trimmed.len() >= 2
        && trimmed.as_bytes()[0].is_ascii_alphabetic()
        && trimmed.as_bytes()[1] == b':'
    {
        &trimmed[2..]
    } else {
        trimmed
    };
    let stripped = without_drive.trim_start_matches(['/', '\\']);
    let mut slug: String = stripped
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.len() > 120 {
        slug.truncate(120);
    }
    if slug.is_empty() {
        slug.push_str("beni");
    }
    format!(r"\\.\pipe\{slug}")
}

#[cfg(unix)]
pub type IpcClientStream = UnixStream;

#[cfg(windows)]
pub type IpcClientStream = tokio::net::windows::named_pipe::NamedPipeClient;

/// Connect an IPC client stream (Unix Domain Socket on Unix, Named Pipe on Windows).
pub async fn connect_ipc_client(path: &Path) -> std::io::Result<IpcClientStream> {
    #[cfg(unix)]
    {
        UnixStream::connect(path).await
    }
    #[cfg(windows)]
    {
        use std::time::{Duration, Instant};
        use tokio::net::windows::named_pipe::ClientOptions;

        let pipe_name = normalize_windows_pipe_path(path);
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match ClientOptions::new().open(&pipe_name) {
                Ok(client) => return Ok(client),
                Err(e) if e.raw_os_error() == Some(231) && Instant::now() < deadline => {
                    // ERROR_PIPE_BUSY: server is spinning up the next pipe instance
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(e) => return Err(e),
            }
        }
    }
}

#[derive(Debug, Deserialize)]
struct RpcRequest {
    id: Value,
    method: String,
    #[serde(default)]
    params: Value,
}

pub struct RunningUdsServer {
    pub socket_path: PathBuf,
    task: JoinHandle<()>,
}

impl RunningUdsServer {
    pub async fn start(core: Arc<BeniCore>, socket_path: impl AsRef<Path>) -> Result<Self> {
        let path = socket_path.as_ref().to_path_buf();

        #[cfg(unix)]
        {
            if let Some(parent) = path.parent() {
                tokio::fs::create_dir_all(parent)
                    .await
                    .with_context(|| format!("Failed to create UDS dir {}", parent.display()))?;
            }
            let _ = tokio::fs::remove_file(&path).await;
            let listener = UnixListener::bind(&path)
                .with_context(|| format!("Failed to bind BodyProtocol 2.1 UDS at {}", path.display()))?;
            info!("ClawSpine BodyProtocol 2.1 UDS listening at {}", path.display());

            let task = tokio::spawn(async move {
                loop {
                    match listener.accept().await {
                        Ok((stream, _)) => {
                            let c = core.clone();
                            tokio::spawn(async move {
                                handle_ipc_client(c, stream).await;
                            });
                        }
                        Err(e) => {
                            warn!("UDS accept error: {e}");
                            break;
                        }
                    }
                }
            });

            Ok(Self {
                socket_path: path,
                task,
            })
        }

        #[cfg(windows)]
        {
            use tokio::net::windows::named_pipe::ServerOptions;

            let pipe_name = normalize_windows_pipe_path(&path);
            let mut server = ServerOptions::new()
                .first_pipe_instance(true)
                .create(&pipe_name)
                .with_context(|| {
                    format!("Failed to bind BodyProtocol 2.1 Named Pipe at {pipe_name}")
                })?;
            info!("ClawSpine BodyProtocol 2.1 Named Pipe listening at {pipe_name}");

            let pipe_for_loop = pipe_name.clone();
            let task = tokio::spawn(async move {
                loop {
                    match server.connect().await {
                        Ok(()) => {
                            let connected = server;
                            let c = core.clone();
                            tokio::spawn(async move {
                                handle_ipc_client(c, connected).await;
                            });
                            match ServerOptions::new().create(&pipe_for_loop) {
                                Ok(next) => server = next,
                                Err(e) => {
                                    warn!("Named Pipe create next instance error: {e}");
                                    break;
                                }
                            }
                        }
                        Err(e) => {
                            warn!("Named Pipe accept error: {e}");
                            break;
                        }
                    }
                }
            });

            Ok(Self {
                socket_path: PathBuf::from(pipe_name),
                task,
            })
        }
    }

    pub fn stop(self) {
        self.task.abort();
        #[cfg(unix)]
        {
            let _ = std::fs::remove_file(&self.socket_path);
        }
    }
}

async fn handle_ipc_client<S>(core: Arc<BeniCore>, stream: S)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (rd, mut wr) = tokio::io::split(stream);
    let (tx, mut rx) = mpsc::channel::<String>(256);

    // Writer task
    let writer = tokio::spawn(async move {
        while let Some(mut line) = rx.recv().await {
            if !line.ends_with('\n') {
                line.push('\n');
            }
            if wr.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
    });

    // Live BodyEvent forwarder task
    let mut ev_rx = core.subscribe_events();
    let tx_ev = tx.clone();
    let ev_task = tokio::spawn(async move {
        loop {
            match ev_rx.recv().await {
                Ok(ev) => {
                    if let Ok(s) = serde_json::to_string(&json!({ "event": ev })) {
                        if tx_ev.send(s).await.is_err() {
                            break;
                        }
                    }
                }
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    warn!("UDS client event stream lagged by {n}");
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    let mut client_id = format!("uds-{}", uuid::Uuid::new_v4().simple());
    let mut client_role = ClientRole::Agent;
    core.register_uds_client(&client_id, client_role).await;
    let mut reader = BufReader::new(rd);
    let mut line = String::new();

    loop {
        line.clear();
        match reader.read_line(&mut line).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: RpcRequest = match serde_json::from_str(trimmed) {
            Ok(r) => r,
            Err(e) => {
                let _ = tx
                    .send(
                        json!({ "id": null, "ok": false, "error": format!("Invalid JSON: {e}") })
                            .to_string(),
                    )
                    .await;
                continue;
            }
        };

        if req.method == "hello" {
            let mut replay_events: Vec<BodyEvent> = Vec::new();
            let mut send_events_lost = false;
            let prev_client_id = client_id.clone();
            if let Some(cid) = req.params.get("clientId").and_then(Value::as_str) {
                client_id = cid.to_string();
            }
            if let Some(role_str) = req.params.get("role").and_then(Value::as_str) {
                client_role = parse_role(role_str);
            }
            if prev_client_id != client_id {
                core.unregister_uds_client(&prev_client_id).await;
            }
            core.register_uds_client(&client_id, client_role).await;
            let after_seq = req.params.get("afterSeq").and_then(Value::as_u64);
            let last_inst = req.params.get("lastInstanceId").and_then(Value::as_str);

            if let Some(prev) = last_inst {
                if prev != core.instance_id {
                    send_events_lost = true;
                }
            }
            if !send_events_lost {
                if let Some(seq) = after_seq {
                    let (missed, lost) = core.events_since(seq).await;
                    replay_events = missed;
                    send_events_lost = lost;
                }
            }

            let st = core.body_state().await;
            let val = json!({
                "protocolVersion": BODY_PROTOCOL_VERSION,
                "instanceId": core.instance_id,
                "clientId": client_id,
                "role": client_role,
                "features": ["speech", "multi_client", "after_seq", "pause_authority"],
                "state": st,
            });
            let reply = json!({ "id": req.id, "ok": true, "result": val });
            if tx.send(reply.to_string()).await.is_err() {
                break;
            }

            if send_events_lost {
                let st = core.body_state().await;
                let lost_ev = BodyEvent {
                    event_type: "body.events_lost".into(),
                    goal_id: None,
                    epoch: 0,
                    seq: 0,
                    t: chrono::Utc::now().timestamp_millis() as u64,
                    level: EventLevel::Interrupt,
                    superseded_by: SupersededByRule::Never,
                    coalesce_key: None,
                    source_client: Some("beni-daemon".into()),
                    facts: json!({ "instanceId": core.instance_id, "reason": "instance_changed_or_gap" }),
                    state: st,
                    image: None,
                };
                let _ = tx.send(json!({ "event": lost_ev }).to_string()).await;
            } else {
                for ev in replay_events {
                    let _ = tx.send(json!({ "event": ev }).to_string()).await;
                }
            }
            continue;
        }

        // Dispatch all other RPCs concurrently so long-running `awaitGoal` never blocks `ping`, `stop`, or parallel tools!
        let core_rpc = core.clone();
        let tx_rpc = tx.clone();
        let cid_rpc = client_id.clone();
        let role_rpc = client_role;
        tokio::spawn(async move {
            let res: Result<Value> = dispatch_rpc(core_rpc, &cid_rpc, role_rpc, &req.method, req.params).await;
            let reply = match res {
                Ok(val) => json!({ "id": req.id, "ok": true, "result": val }),
                Err(e) => json!({ "id": req.id, "ok": false, "error": e.to_string() }),
            };
            let _ = tx_rpc.send(reply.to_string()).await;
        });
    }

    debug!("UDS client `{client_id}` disconnected");
    ev_task.abort();
    writer.abort();
    core.handle_client_disconnect(&client_id).await;
}

async fn dispatch_rpc(
    core: Arc<BeniCore>,
    client_id: &str,
    client_role: ClientRole,
    method: &str,
    params: Value,
) -> Result<Value> {
    match method {
        "ping" => Ok(json!({ "pong": true, "instanceId": core.instance_id })),
        "manifest" => Ok(serde_json::to_value(core.body_manifest())?),
        "state" => Ok(serde_json::to_value(core.body_state().await)?),
        "soul" => Ok(serde_json::to_value(core.read_soul_settings().await)?),
        "look" => {
            let cam = params.get("camera").and_then(Value::as_str).unwrap_or("main");
            Ok(serde_json::to_value(core.look(cam).await)?)
        }
        "check" => {
            let skill = params.get("skill").and_then(Value::as_str).unwrap_or("");
            let p = params.get("params").cloned().unwrap_or(json!({}));
            Ok(serde_json::to_value(core.check_plan(skill, &p).await)?)
        }
        "startGoal" => {
            let skill = params.get("skill").and_then(Value::as_str).unwrap_or("");
            let p = params.get("params").cloned().unwrap_or(json!({}));
            let g = core.start_goal(client_id, client_role, skill, p).await?;
            Ok(serde_json::to_value(g)?)
        }
        "awaitGoal" => {
            let gid = params.get("goalId").and_then(Value::as_str).unwrap_or("");
            let timeout = params.get("timeoutMs").and_then(Value::as_u64).unwrap_or(8000);
            let g = core.await_goal(gid, timeout).await?;
            Ok(serde_json::to_value(g)?)
        }
        "cancelGoal" => {
            let gid = params.get("goalId").and_then(Value::as_str).unwrap_or("");
            let g = core.cancel_goal(gid).await?;
            Ok(serde_json::to_value(g)?)
        }
        "attention" => {
            let kind = params.get("kind").and_then(Value::as_str).unwrap_or("thinking");
            if kind == "thinking" {
                core.set_led_auto_preset("thinking_amber").await;
            } else if kind == "listening" {
                core.set_led_auto_preset("listening_cyan").await;
            }
            Ok(json!({ "ok": true, "kind": kind }))
        }
        "stop" => {
            let by = params.get("by").and_then(Value::as_str).unwrap_or(client_id);
            let reason = params
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("UDS stop request");
            let st = core.emergency_stop(by, reason).await;
            Ok(serde_json::to_value(st)?)
        }
        "resume" => {
            let by = params.get("by").and_then(Value::as_str).unwrap_or(client_id);
            let st = core.resume(client_role, by).await?;
            Ok(serde_json::to_value(st)?)
        }
        "watch" => {
            let spec: WatchSpec = serde_json::from_value(params)?;
            let wid = spec.id.clone();
            core.register_watch(client_id, spec).await;
            Ok(json!({ "ok": true, "id": wid }))
        }
        "unwatch" => {
            let wid = params.get("id").and_then(Value::as_str).unwrap_or("");
            core.remove_watch(wid).await;
            Ok(json!({ "ok": true, "id": wid }))
        }
        "speech.begin" => {
            let reply_language = params.get("replyLanguage")
                .and_then(|value| serde_json::from_value(value.clone()).ok());
            let sess = core.current_session().await;
            let omni_opt = core.omni_manager().await;
            let native_active = omni_opt
                .as_ref()
                .is_some_and(|o| o.native_audio_active_within(8_000));
            if !native_active {
                core.set_led_auto_preset("speaking_wave").await;
            }
            let core_done = core.clone();
            let omni_done = omni_opt.clone();
            let on_complete = Arc::new(move |spoken: String| {
                let c = core_done.clone();
                let o = omni_done.clone();
                tokio::spawn(async move {
                    if !spoken.trim().is_empty() {
                        c.record_agent_spoken(&spoken).await;
                        if let Some(om) = o {
                            om.note_worker_result(&spoken).await;
                        }
                    }
                    if c.body_state().await
                        .digest
                        .get("led_preset")
                        .and_then(Value::as_str)
                        == Some("speaking_wave")
                    {
                        c.set_led_auto_preset("idle_breath").await;
                    }
                });
            });
            let stream_id = core
                .audio
                .begin_reply_stream(sess, None, Some(on_complete), reply_language)
                .await;
            Ok(json!({ "streamId": stream_id }))
        }
        "speech.push" => {
            let stream_id = params.get("streamId").and_then(Value::as_str).unwrap_or("");
            let delta = params.get("textDelta").and_then(Value::as_str).unwrap_or("");
            core.audio.push_stream_delta(stream_id, delta).await?;
            Ok(json!({ "ok": true }))
        }
        "speech.end" => {
            let stream_id = params.get("streamId").and_then(Value::as_str).unwrap_or("");
            let spoken = core.audio.end_stream(stream_id).await?;
            Ok(json!({ "spokenText": spoken }))
        }
        "speech.cancel" => {
            let was_speaking = core.audio.is_speaking();
            let spoken = core.audio.cancel(None).await;
            if was_speaking || !spoken.trim().is_empty() {
                core.trigger_led_cue(crate::core::LedCueKind::BargeIn).await;
            }
            core.set_led_auto_preset("idle_breath").await;
            Ok(json!({ "spokenText": spoken }))
        }
        "voice.utterance" => {
            let text = params.get("text").and_then(Value::as_str).unwrap_or("");
            let speaker = params
                .get("speaker")
                .and_then(Value::as_str)
                .unwrap_or("child");
            core.handle_voice_utterance(text, speaker, client_role).await
        }
        other => Err(anyhow::anyhow!("Unknown BodyProtocol method: {other}")),
    }
}

fn parse_role(s: &str) -> ClientRole {
    match s {
        "debug" => ClientRole::Debug,
        "guardian" => ClientRole::Guardian,
        "child-surface" | "child" => ClientRole::ChildSurface,
        _ => ClientRole::Agent,
    }
}
