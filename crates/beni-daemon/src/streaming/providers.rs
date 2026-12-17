//! Streaming multimodal LLM providers for the Beni streaming sub-loop.
//!
//! - Direct OpenAI-compatible SSE (`deepseek-official`, `bailian`, `openrouter`) via `reqwest`.
//! - Thin DSH console-bridge SSE (`POST /llm/stream`) for `openai` (ChatGPT OAuth) and
//!   `deepseek-account` (plus any other provider managed exclusively inside DSH).
//! - Pluggable `VisionStreamBrain` trait for deterministic offline unit tests.

use crate::dsh::DshManager;
use crate::omni_realtime::{brain_upstream, resolve_deepseek_api_key, OmniRealtimeManager};
use anyhow::{anyhow, bail, Result};
use axum::http::Method;
use base64::Engine as _;
use serde::Serialize;
use serde_json::{json, Value};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio::sync::mpsc;

const DEEPSEEK_CHAT_URL: &str = "https://api.deepseek.com/v1/chat/completions";

#[derive(Debug, Clone)]
pub struct VisionStreamRequest {
    pub req_id: u64,
    pub provider: String,
    pub model: String,
    pub reasoning_effort: String,
    pub system: String,
    pub user_text: String,
    /// Ordered oldest -> newest raw JPEG frames (usually 1, or 2 when `dual_frame` is enabled).
    pub frames: Vec<Arc<Vec<u8>>>,
    pub max_tokens: u32,
}

#[derive(Debug, Clone)]
pub enum StreamDelta {
    /// First response headers received (used to compute `transport_ms`).
    Connected,
    /// Raw text chunk from the model (not reasoning text).
    Text(String),
    /// Upstream `finish_reason` (e.g. `"stop"`, `"length"`).
    FinishReason(String),
}

pub type BoxStreamFuture<'a> =
    Pin<Box<dyn Future<Output = Result<mpsc::UnboundedReceiver<Result<StreamDelta>>>> + Send + 'a>>;

pub trait VisionStreamBrain: Send + Sync {
    fn stream(&self, req: VisionStreamRequest) -> BoxStreamFuture<'_>;
}

pub struct LiveVisionStreamBrain {
    http: reqwest::Client,
    omni: Arc<OmniRealtimeManager>,
    dsh: Arc<DshManager>,
}

impl LiveVisionStreamBrain {
    pub fn new(omni: Arc<OmniRealtimeManager>, dsh: Arc<DshManager>) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(10))
            .timeout(std::time::Duration::from_secs(45))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { http, omni, dsh }
    }
}

impl VisionStreamBrain for LiveVisionStreamBrain {
    fn stream(&self, req: VisionStreamRequest) -> BoxStreamFuture<'_> {
        let http = self.http.clone();
        let omni = self.omni.clone();
        let dsh = self.dsh.clone();
        Box::pin(async move {
            let (tx, rx) = mpsc::unbounded_channel::<Result<StreamDelta>>();
            let provider = req.provider.trim().to_ascii_lowercase();
            let model = req.model.trim().to_string();
            if model.is_empty() {
                bail!("流式模型名称不能为空");
            }

            let is_direct = matches!(
                provider.as_str(),
                "deepseek-official" | "deepseek" | "bailian" | "openrouter"
            );

            if is_direct {
                let omni_cfg = omni.snapshot_config().await;
                let (url, api_key) = match provider.as_str() {
                    "deepseek-official" | "deepseek" => {
                        let key = resolve_deepseek_api_key(&omni_cfg).map(|(k, _)| k);
                        (DEEPSEEK_CHAT_URL.to_string(), key)
                    }
                    "bailian" => brain_upstream(&omni_cfg, "bailian")
                        .ok_or_else(|| anyhow!("无法解析百炼上游地址"))?,
                    "openrouter" => brain_upstream(&omni_cfg, "openrouter")
                        .ok_or_else(|| anyhow!("无法解析 OpenRouter 上游地址"))?,
                    _ => unreachable!(),
                };
                let api_key = api_key.ok_or_else(|| {
                    anyhow!(
                        "未配置流式模型 `{}` 的 API Key（请在设置中填写或切换到已登录的模型）",
                        provider
                    )
                })?;
                let payload = build_openai_compat_body(&provider, &req);
                tokio::spawn(async move {
                    if let Err(err) = run_direct_sse(&http, &url, &api_key, payload, &tx).await {
                        let _ = tx.send(Err(anyhow!(redact_secret(&err.to_string(), &api_key))));
                    }
                });
            } else {
                // Bridge via DSH console-bridge `POST /llm/stream` (supports ChatGPT OAuth `openai`,
                // `deepseek-account`, and any other provider registered in DSH).
                let images: Vec<String> = req
                    .frames
                    .iter()
                    .map(|f| base64::engine::general_purpose::STANDARD.encode(f.as_slice()))
                    .collect();
                let body = json!({
                    "provider": req.provider.trim(),
                    "model": model,
                    "system": req.system,
                    "text": req.user_text,
                    "images": images,
                    "reasoningEffort": req.reasoning_effort,
                    "maxTokens": req.max_tokens,
                });
                let bytes = serde_json::to_vec(&body)?;
                tokio::spawn(async move {
                    if let Err(err) = run_dsh_bridge_sse(&dsh, bytes, &tx).await {
                        let _ = tx.send(Err(err));
                    }
                });
            }

            Ok(rx)
        })
    }
}

fn build_openai_compat_body(provider: &str, req: &VisionStreamRequest) -> Value {
    let mut user_parts: Vec<Value> = Vec::with_capacity(req.frames.len() + 1);
    user_parts.push(json!({ "type": "text", "text": req.user_text }));
    let include_detail = !matches!(provider, "deepseek-official" | "deepseek" | "bailian");
    for frame in &req.frames {
        let b64 = base64::engine::general_purpose::STANDARD.encode(frame.as_slice());
        let mut img_obj = json!({ "url": format!("data:image/jpeg;base64,{b64}") });
        if include_detail {
            img_obj["detail"] = json!("low");
        }
        user_parts.push(json!({
            "type": "image_url",
            "image_url": img_obj
        }));
    }

    let mut body = json!({
        "model": req.model.trim(),
        "stream": true,
        "max_tokens": req.max_tokens,
        "temperature": 0.1,
        "messages": [
            { "role": "system", "content": req.system },
            { "role": "user", "content": user_parts }
        ]
    });

    let effort = req.reasoning_effort.trim().to_ascii_lowercase();
    if let Some(obj) = body.as_object_mut() {
        match provider {
            "deepseek-official" | "deepseek" => {
                if effort == "none" {
                    obj.insert("thinking".into(), json!({ "type": "disabled" }));
                } else {
                    obj.insert("reasoning_effort".into(), json!(effort));
                }
            }
            "bailian" => {
                if req.model.to_ascii_lowercase().contains("qwen") {
                    if effort == "none" {
                        obj.insert("enable_thinking".into(), json!(false));
                    } else {
                        obj.insert("enable_thinking".into(), json!(true));
                        let budget = match effort.as_str() {
                            "minimal" => 128,
                            "low" => 256,
                            _ => 512,
                        };
                        obj.insert("thinking_budget".into(), json!(budget));
                    }
                } else if effort != "none" {
                    obj.insert("reasoning_effort".into(), json!(effort));
                }
            }
            "openrouter" => {
                if effort == "none" {
                    obj.insert("reasoning".into(), json!({ "enabled": false }));
                } else {
                    obj.insert("reasoning".into(), json!({ "effort": effort }));
                }
            }
            _ => {}
        }
    }
    body
}

async fn run_direct_sse(
    http: &reqwest::Client,
    url: &str,
    api_key: &str,
    payload: Value,
    tx: &mpsc::UnboundedSender<Result<StreamDelta>>,
) -> Result<()> {
    let mut resp = http
        .post(url)
        .bearer_auth(api_key)
        .header("content-type", "application/json")
        .header("accept", "text/event-stream")
        .json(&payload)
        .send()
        .await?;

    if !resp.status().is_success() {
        let code = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        let short: String = text.chars().take(280).collect();
        bail!("流式模型返回 HTTP {code}: {short}");
    }
    if tx.send(Ok(StreamDelta::Connected)).is_err() {
        return Ok(());
    }
    consume_sse_response(&mut resp, tx, false).await
}

async fn run_dsh_bridge_sse(
    dsh: &DshManager,
    body: Vec<u8>,
    tx: &mpsc::UnboundedSender<Result<StreamDelta>>,
) -> Result<()> {
    let mut resp = dsh
        .proxy_console_stream(Method::POST, "llm/stream", body)
        .await
        .map_err(|(_, msg)| anyhow!(msg))?;
    if tx.send(Ok(StreamDelta::Connected)).is_err() {
        return Ok(());
    }
    consume_sse_response(&mut resp, tx, true).await
}

async fn consume_sse_response(
    resp: &mut reqwest::Response,
    tx: &mpsc::UnboundedSender<Result<StreamDelta>>,
    is_bridge: bool,
) -> Result<()> {
    let mut raw_buf: Vec<u8> = Vec::with_capacity(4096);
    while let Some(chunk) = resp.chunk().await? {
        if tx.is_closed() {
            return Ok(());
        }
        raw_buf.extend_from_slice(&chunk);
        while let Some(pos) = raw_buf.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = raw_buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes);
            let trimmed = line.trim();
            if !trimmed.starts_with("data:") {
                continue;
            }
            let data = trimmed[5..].trim();
            if data.is_empty() {
                continue;
            }
            if data == "[DONE]" {
                return Ok(());
            }
            let Ok(val) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            if let Some(err) = val.get("error") {
                let msg = err
                    .as_str()
                    .or_else(|| err.get("message").and_then(Value::as_str))
                    .unwrap_or("流式上游返回错误");
                bail!("{msg}");
            }
            let delta = if is_bridge {
                val.get("delta").and_then(Value::as_str)
            } else {
                val.pointer("/choices/0/delta/content")
                    .and_then(Value::as_str)
                    .or_else(|| val.get("delta").and_then(Value::as_str))
            };
            if let Some(text) = delta {
                if !text.is_empty() && tx.send(Ok(StreamDelta::Text(text.to_string()))).is_err() {
                    return Ok(());
                }
            }
            if let Some(fr) = val
                .pointer("/choices/0/finish_reason")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                let _ = tx.send(Ok(StreamDelta::FinishReason(fr.to_string())));
            }
        }
    }
    Ok(())
}

fn redact_secret(msg: &str, secret: &str) -> String {
    if secret.trim().len() < 6 {
        return msg.to_string();
    }
    msg.replace(secret.trim(), "[REDACTED]")
}

#[derive(Debug, Clone, Serialize)]
pub struct StreamingModelOption {
    pub provider: String,
    pub model: String,
    pub label: String,
    pub via: String,
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

pub async fn list_streaming_models(
    omni: &OmniRealtimeManager,
    dsh: &DshManager,
) -> Vec<StreamingModelOption> {
    let cfg = omni.snapshot_config().await;
    let has_ds = resolve_deepseek_api_key(&cfg).is_some();
    let has_bailian = cfg
        .api_key
        .as_deref()
        .is_some_and(|k| !k.trim().is_empty());
    let has_or = brain_upstream(&cfg, "openrouter")
        .and_then(|(_, k)| k)
        .is_some();

    let mut out = vec![
        StreamingModelOption {
            provider: "deepseek-official".into(),
            model: "deepseek-flash".into(),
            label: "DeepSeek Flash (默认)".into(),
            via: "direct".into(),
            available: has_ds,
            hint: (!has_ds).then(|| "需配置 DeepSeek API Key".into()),
        },
        StreamingModelOption {
            provider: "deepseek-official".into(),
            model: "deepseek-v4-pro".into(),
            label: "DeepSeek V4 Pro".into(),
            via: "direct".into(),
            available: has_ds,
            hint: (!has_ds).then(|| "需配置 DeepSeek API Key".into()),
        },
        StreamingModelOption {
            provider: "bailian".into(),
            model: "deepseek-v4.1-flash".into(),
            label: "百炼 DeepSeek V4.1 Flash".into(),
            via: "direct".into(),
            available: has_bailian,
            hint: (!has_bailian).then(|| "需配置百炼 API Key".into()),
        },
        StreamingModelOption {
            provider: "bailian".into(),
            model: "qwen3.5-flash".into(),
            label: "百炼 Qwen3.5 Flash".into(),
            via: "direct".into(),
            available: has_bailian,
            hint: (!has_bailian).then(|| "需配置百炼 API Key".into()),
        },
        StreamingModelOption {
            provider: "bailian".into(),
            model: "qwen3.5-plus".into(),
            label: "百炼 Qwen3.5 Plus".into(),
            via: "direct".into(),
            available: has_bailian,
            hint: (!has_bailian).then(|| "需配置百炼 API Key".into()),
        },
        StreamingModelOption {
            provider: "bailian".into(),
            model: "qwen-vl-max".into(),
            label: "百炼 Qwen-VL Max".into(),
            via: "direct".into(),
            available: has_bailian,
            hint: (!has_bailian).then(|| "需配置百炼 API Key".into()),
        },
        StreamingModelOption {
            provider: "openrouter".into(),
            model: "deepseek/deepseek-v4.1-flash".into(),
            label: "OpenRouter DeepSeek V4.1 Flash".into(),
            via: "direct".into(),
            available: has_or,
            hint: (!has_or).then(|| "需配置 OpenRouter API Key".into()),
        },
        StreamingModelOption {
            provider: "openrouter".into(),
            model: "google/gemini-2.5-flash".into(),
            label: "OpenRouter Gemini 2.5 Flash".into(),
            via: "direct".into(),
            available: has_or,
            hint: (!has_or).then(|| "需配置 OpenRouter API Key".into()),
        },
        StreamingModelOption {
            provider: "openrouter".into(),
            model: "openai/gpt-4.1-mini".into(),
            label: "OpenRouter GPT-4.1 Mini".into(),
            via: "direct".into(),
            available: has_or,
            hint: (!has_or).then(|| "需配置 OpenRouter API Key".into()),
        },
    ];

    // Query live DSH console options for ChatGPT OAuth (`openai`) / `deepseek-account`
    let mut found_dsh_openai = false;
    if dsh.status(vec![]).await.console_ready {
        if let Ok(Ok((status, _, bytes))) = tokio::time::timeout(
            std::time::Duration::from_millis(800),
            dsh.proxy_console(Method::GET, "options", None, Vec::new()),
        )
        .await
        {
            if status.is_success() {
                if let Ok(val) = serde_json::from_slice::<Value>(&bytes) {
                    if let Some(models) = val.get("models").and_then(Value::as_array) {
                        for m in models {
                            let prov = m.get("provider").and_then(Value::as_str).unwrap_or("");
                            let id = m.get("id").and_then(Value::as_str).unwrap_or("");
                            let name = m.get("name").and_then(Value::as_str).unwrap_or(id);
                            if id.is_empty() {
                                continue;
                            }
                            if prov == "openai" || prov == "deepseek-account" {
                                if prov == "openai" {
                                    found_dsh_openai = true;
                                }
                                let tag = if prov == "openai" { "ChatGPT" } else { "DS 账号" };
                                out.push(StreamingModelOption {
                                    provider: prov.into(),
                                    model: id.into(),
                                    label: format!("{tag} · {name}"),
                                    via: "dsh-bridge".into(),
                                    available: true,
                                    hint: None,
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    if !found_dsh_openai {
        out.push(StreamingModelOption {
            provider: "openai".into(),
            model: "gpt-5".into(),
            label: "ChatGPT (DSH OAuth)".into(),
            via: "dsh-bridge".into(),
            available: false,
            hint: Some("需在 DSH 中登录 ChatGPT 账号".into()),
        });
    }

    out
}
