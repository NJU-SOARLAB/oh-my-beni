//! DeepSeek Harness (DSH) local runtime manager for `beni-daemon`.
//!
//! Manages either:
//! - A local managed `dsh --profile <profile> --no-open --port <port>` child process
//!   (bootstrapped with `@ohmybeni/clawspine-beni` connected to this daemon's UDS socket), or
//! - An explicitly configured external DSH Web URL for direct embedding in OhMyBeni Dashboard.
//!
//! Security: launch `?token=...` values are redacted from all logs and status traces.

#[cfg(feature = "desktop-dsh")]
use anyhow::{anyhow, Context};
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
#[cfg(feature = "desktop-dsh")]
use std::path::Path;
use std::path::PathBuf;
#[cfg(feature = "desktop-dsh")]
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
#[cfg(feature = "desktop-dsh")]
use tokio::io::{AsyncBufReadExt, BufReader};
#[cfg(feature = "desktop-dsh")]
use tokio::process::{Child, Command};
#[cfg(feature = "desktop-dsh")]
use tokio::sync::Mutex;
use tokio::sync::{Notify, RwLock};
use tracing::info;
#[cfg(feature = "desktop-dsh")]
use tracing::warn;

const MAX_LOG_LINES: usize = 120;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UdsClientInfo {
    pub client_id: String,
    pub role: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DshStatusSnapshot {
    pub mode: String,  // "managed" | "external" | "stopped"
    pub state: String, // "stopped" | "bootstrapping" | "starting" | "running" | "error"
    pub dsh_bin: Option<String>,
    pub dsh_version: Option<String>,
    pub dsh_available: bool,
    pub profile: String,
    pub port: u16,
    pub pid: Option<u32>,
    pub web_url: Option<String>,
    pub embed_url: Option<String>,
    pub external_url: Option<String>,
    pub console_ready: bool,
    pub uds_path: String,
    pub uds_clients: Vec<UdsClientInfo>,
    pub started_at_ms: Option<u64>,
    pub last_error: Option<String>,
    pub recent_logs: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct DshInitialConfig {
    pub dsh_bin: Option<PathBuf>,
    pub profile: String,
    pub port: u16,
    pub external_url: Option<String>,
    pub uds_path: PathBuf,
    pub daemon_http_url: String,
    pub repo_root: PathBuf,
    pub omni_bridge_token: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct StartDshRequest {
    pub profile: Option<String>,
    pub port: Option<u16>,
    pub dsh_bin: Option<String>,
    pub bootstrap: Option<bool>,
    pub force_restart: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct DshConfigPatch {
    pub profile: Option<String>,
    pub port: Option<u16>,
    pub external_url: Option<String>,
    pub dsh_bin: Option<String>,
}

struct DshRuntimeState {
    mode: String,
    state: String,
    dsh_bin: Option<PathBuf>,
    dsh_version: Option<String>,
    profile: String,
    port: u16,
    pid: Option<u32>,
    web_url: Option<String>,
    embed_url: Option<String>,
    external_url: Option<String>,
    console_url: Option<String>,
    console_token: String,
    #[allow(dead_code)]
    omni_bridge_token: String,
    uds_path: PathBuf,
    #[allow(dead_code)]
    daemon_http_url: String,
    #[allow(dead_code)]
    repo_root: PathBuf,
    started_at_ms: Option<u64>,
    last_error: Option<String>,
    recent_logs: VecDeque<String>,
    run_generation: u64,
}

pub struct DshManager {
    inner: Arc<RwLock<DshRuntimeState>>,
    #[cfg(feature = "desktop-dsh")]
    child: Arc<Mutex<Option<Child>>>,
    ready_notify: Arc<Notify>,
    http_client: reqwest::Client,
}

impl DshManager {
    pub fn new(cfg: DshInitialConfig) -> Arc<Self> {
        #[cfg(feature = "desktop-dsh")]
        let detected_bin = cfg
            .dsh_bin
            .clone()
            .filter(|p| is_executable(p))
            .or_else(detect_dsh_binary);
        #[cfg(not(feature = "desktop-dsh"))]
        let detected_bin: Option<PathBuf> = None;

        #[cfg(feature = "desktop-dsh")]
        let dsh_version = detected_bin.as_deref().and_then(probe_dsh_version);
        #[cfg(not(feature = "desktop-dsh"))]
        let dsh_version: Option<String> = None;

        let external = cfg
            .external_url
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let (mode, state, web_url, embed_url) = if let Some(ref ext) = external {
            (
                "external".to_string(),
                "running".to_string(),
                Some(strip_url_token(ext)),
                Some(ext.clone()),
            )
        } else {
            ("stopped".to_string(), "stopped".to_string(), None, None)
        };

        let mut logs = VecDeque::with_capacity(MAX_LOG_LINES);
        #[cfg(feature = "desktop-dsh")]
        if let Some(ref bin) = detected_bin {
            logs.push_back(format!(
                "[dsh-manager] Detected DSH binary: {} ({})",
                bin.display(),
                dsh_version.as_deref().unwrap_or("unknown")
            ));
        } else {
            logs.push_back(
                "[dsh-manager] Local `dsh` binary not found in PATH or /Applications/DeepSeek Harness.app".into(),
            );
        }
        #[cfg(not(feature = "desktop-dsh"))]
        logs.push_back("[dsh-manager] Embedded mobile DSH host mode active".into());

        Arc::new(Self {
            inner: Arc::new(RwLock::new(DshRuntimeState {
                mode,
                state,
                dsh_bin: detected_bin,
                dsh_version,
                profile: if cfg.profile.trim().is_empty() {
                    "ohmybeni".into()
                } else {
                    cfg.profile.trim().to_string()
                },
                port: if cfg.port == 0 { 8890 } else { cfg.port },
                pid: None,
                web_url,
                embed_url,
                external_url: external,
                console_url: None,
                console_token: uuid::Uuid::new_v4().simple().to_string(),
                omni_bridge_token: cfg.omni_bridge_token,
                uds_path: cfg.uds_path,
                daemon_http_url: cfg.daemon_http_url,
                repo_root: cfg.repo_root,
                started_at_ms: None,
                last_error: None,
                recent_logs: logs,
                run_generation: 0,
            })),
            #[cfg(feature = "desktop-dsh")]
            child: Arc::new(Mutex::new(None)),
            ready_notify: Arc::new(Notify::new()),
            http_client: reqwest::Client::builder()
                .timeout(Duration::from_secs(35))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
        })
    }

    pub async fn console_token(&self) -> String {
        self.inner.read().await.console_token.clone()
    }

    /// Register an in-process / embedded DSH runtime's loopback Console Bridge URL
    /// (used by iOS `NodeMobile` running the real Cordis + `@deepseek-ai/dsh-*` + `@ohmybeni/clawspine-beni` tree).
    pub async fn register_embedded_console(
        &self,
        console_url: String,
        console_token: Option<String>,
        web_url: Option<String>,
        version: Option<String>,
    ) -> Result<()> {
        let trimmed = console_url.trim().trim_end_matches('/').to_string();
        if !trimmed.starts_with("http://127.0.0.1:") && !trimmed.starts_with("http://localhost:") {
            bail!("Embedded DSH console URL must be loopback http://127.0.0.1:<port>");
        }
        let mut st = self.inner.write().await;
        st.mode = "embedded".into();
        st.state = "running".into();
        st.console_url = Some(trimmed.clone());
        if let Some(tok) = console_token.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
            st.console_token = tok;
        }
        if let Some(w) = web_url.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
            st.web_url = Some(strip_url_token(&w));
            st.embed_url = Some(w);
        }
        if let Some(ver) = version.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
            st.dsh_version = Some(ver);
        }
        if st.started_at_ms.is_none() {
            st.started_at_ms = Some(chrono::Utc::now().timestamp_millis() as u64);
        }
        st.last_error = None;
        push_log(
            &mut st.recent_logs,
            &format!("[dsh-manager] Embedded DSH console bridge registered at {trimmed}"),
        );
        info!(console_url = %trimmed, "Embedded DSH console bridge registered");
        drop(st);
        self.ready_notify.notify_waiters();
        Ok(())
    }

    pub async fn unregister_embedded_console(&self, reason: Option<String>) {
        let mut st = self.inner.write().await;
        if st.mode == "embedded" {
            st.console_url = None;
            st.state = if reason.is_some() { "error" } else { "stopped" }.into();
            st.last_error = reason.clone();
            if let Some(ref r) = reason {
                push_log(&mut st.recent_logs, &format!("[dsh-manager] Embedded DSH error: {r}"));
            } else {
                push_log(&mut st.recent_logs, "[dsh-manager] Embedded DSH stopped");
            }
        }
    }

    pub async fn status(&self, uds_clients: Vec<UdsClientInfo>) -> DshStatusSnapshot {
        let st = self.inner.read().await;
        DshStatusSnapshot {
            mode: st.mode.clone(),
            state: st.state.clone(),
            dsh_bin: st.dsh_bin.as_ref().map(|p| p.display().to_string()),
            dsh_version: st.dsh_version.clone(),
            dsh_available: st.dsh_bin.is_some() || st.mode == "embedded",
            profile: st.profile.clone(),
            port: st.port,
            pid: st.pid,
            web_url: st.web_url.clone(),
            embed_url: st.embed_url.clone(),
            external_url: st.external_url.clone(),
            console_ready: st.console_url.is_some() && st.state == "running",
            uds_path: st.uds_path.display().to_string(),
            uds_clients,
            started_at_ms: st.started_at_ms,
            last_error: st.last_error.clone(),
            recent_logs: st.recent_logs.iter().cloned().collect(),
        }
    }

    pub async fn set_config(
        &self,
        patch: DshConfigPatch,
        uds_clients: Vec<UdsClientInfo>,
    ) -> Result<DshStatusSnapshot> {
        if let Some(ref prof) = patch.profile {
            let trimmed = prof.trim();
            if !trimmed.is_empty() && !is_valid_profile_name(trimmed) {
                bail!("非法 DSH profile 名称: {trimmed}");
            }
        }
        if let Some(ref ext) = patch.external_url {
            let trimmed = ext.trim();
            if !trimmed.is_empty()
                && !trimmed.starts_with("http://")
                && !trimmed.starts_with("https://")
            {
                bail!("DSH 地址必须以 http:// 或 https:// 开头");
            }
        }

        let mut st = self.inner.write().await;
        if let Some(prof) = patch.profile.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
            st.profile = prof;
        }
        if let Some(port) = patch.port.filter(|&p| p > 0) {
            st.port = port;
        }
        #[cfg(feature = "desktop-dsh")]
        if let Some(bin_str) = patch.dsh_bin {
            let trimmed = bin_str.trim();
            if trimmed.is_empty() {
                st.dsh_bin = detect_dsh_binary();
            } else {
                let p = PathBuf::from(trimmed);
                if !is_executable(&p) {
                    bail!("指定的 dsh 可执行文件不存在或不可执行: {}", p.display());
                }
                st.dsh_bin = Some(p);
            }
            st.dsh_version = st.dsh_bin.as_deref().and_then(probe_dsh_version);
        }
        if let Some(ext) = patch.external_url {
            let trimmed = ext.trim().to_string();
            if trimmed.is_empty() {
                st.external_url = None;
                if st.mode == "external" {
                    st.mode = "stopped".into();
                    st.state = "stopped".into();
                    st.web_url = None;
                    st.embed_url = None;
                }
            } else {
                st.external_url = Some(trimmed.clone());
                st.mode = "external".into();
                st.state = "running".into();
                st.web_url = Some(strip_url_token(&trimmed));
                st.embed_url = Some(trimmed);
                st.last_error = None;
                push_log(&mut st.recent_logs, "[dsh-manager] Switched to external DSH Web URL");
            }
        }
        drop(st);
        Ok(self.status(uds_clients).await)
    }

    pub async fn stop(&self, uds_clients: Vec<UdsClientInfo>) -> DshStatusSnapshot {
        self.stop_child_only().await;
        let mut st = self.inner.write().await;
        st.run_generation += 1;
        st.pid = None;
        st.console_url = None;
        st.last_error = None;
        if let Some(ext) = st.external_url.clone() {
            st.mode = "external".into();
            st.state = "running".into();
            st.web_url = Some(strip_url_token(&ext));
            st.embed_url = Some(ext);
        } else {
            st.mode = "stopped".into();
            st.state = "stopped".into();
            st.web_url = None;
            st.embed_url = None;
        }
        push_log(&mut st.recent_logs, "[dsh-manager] Managed DSH process stopped");
        drop(st);
        self.status(uds_clients).await
    }

    pub async fn proxy_console(
        &self,
        method: axum::http::Method,
        subpath: &str,
        query: Option<&str>,
        body: Vec<u8>,
    ) -> Result<(axum::http::StatusCode, String, Vec<u8>), (axum::http::StatusCode, String)> {
        let (base_url, token) = {
            let st = self.inner.read().await;
            match st.console_url.clone() {
                Some(u) => (u, st.console_token.clone()),
                None => {
                    return Err((
                        axum::http::StatusCode::SERVICE_UNAVAILABLE,
                        "DSH Agent 控制台桥接尚未就绪（请先启动托管 DSH）".into(),
                    ));
                }
            }
        };

        let clean_sub = subpath.trim_start_matches('/');
        let mut target = format!("{base_url}/{clean_sub}");
        if let Some(q) = query.filter(|q| !q.is_empty()) {
            target.push('?');
            target.push_str(q);
        }

        let req_method = reqwest::Method::from_bytes(method.as_str().as_bytes())
            .unwrap_or(reqwest::Method::GET);
        let mut req = self
            .http_client
            .request(req_method, &target)
            .header("x-ohmybeni-console-token", token);
        if !body.is_empty() {
            req = req
                .header("content-type", "application/json")
                .body(body);
        }

        let resp = req.send().await.map_err(|e| {
            (
                axum::http::StatusCode::BAD_GATEWAY,
                format!("连接 DSH 控制台桥接失败: {e}"),
            )
        })?;
        let status = axum::http::StatusCode::from_u16(resp.status().as_u16())
            .unwrap_or(axum::http::StatusCode::BAD_GATEWAY);
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
            .unwrap_or_else(|| "application/json; charset=utf-8".to_string());
        let bytes = resp.bytes().await.map_err(|e| {
            (
                axum::http::StatusCode::BAD_GATEWAY,
                format!("读取 DSH 控制台响应失败: {e}"),
            )
        })?;
        Ok((status, content_type, bytes.to_vec()))
    }

    pub async fn shutdown(&self) {
        self.stop_child_only().await;
    }

    #[cfg(feature = "desktop-dsh")]
    async fn stop_child_only(&self) {
        let mut guard = self.child.lock().await;
        if let Some(mut c) = guard.take() {
            #[cfg(unix)]
            let pgid = c.id();
            #[cfg(unix)]
            if let Some(pid) = pgid {
                signal_process_group(pid, "-TERM").await;
            }
            #[cfg(windows)]
            if let Some(pid) = c.id() {
                kill_windows_process_tree(pid).await;
            }
            if tokio::time::timeout(Duration::from_secs(2), c.wait())
                .await
                .is_err()
            {
                #[cfg(unix)]
                if let Some(pid) = pgid {
                    signal_process_group(pid, "-KILL").await;
                }
                let _ = c.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(2), c.wait()).await;
            }
        }
    }

    #[cfg(not(feature = "desktop-dsh"))]
    async fn stop_child_only(&self) {}

    #[cfg(feature = "desktop-dsh")]
    async fn reclaim_stale_dsh_on_port(
        &self,
        #[cfg_attr(not(unix), allow(unused_variables))] profile: &str,
        port: u16,
        #[cfg_attr(not(unix), allow(unused_variables))] generation: u64,
    ) -> Result<()> {
        if !is_loopback_port_in_use(port).await {
            return Ok(());
        }

        #[cfg(unix)]
        {
            let pids = list_listening_pids_on_port(port).await;
            if pids.is_empty() {
                return Ok(());
            }

            let mut stale_pids = Vec::new();
            for pid in pids {
                let cmdline = read_process_cmdline(pid).await.unwrap_or_default();
                if is_matching_managed_dsh_cmdline(&cmdline, profile, port) {
                    stale_pids.push(pid);
                } else {
                    let short_cmd: String = cmdline.chars().take(120).collect();
                    let msg = format!(
                        "端口 127.0.0.1:{port} 已被其他进程占用 (pid={pid}: {})，请在 DSH 设置中更换端口",
                        if short_cmd.is_empty() { "unknown" } else { &short_cmd }
                    );
                    let mut st = self.inner.write().await;
                    if st.run_generation == generation {
                        st.state = "error".into();
                        st.last_error = Some(msg.clone());
                        push_log(&mut st.recent_logs, &format!("[dsh-manager] {msg}"));
                    }
                    bail!("{msg}");
                }
            }

            if !stale_pids.is_empty() {
                {
                    let mut st = self.inner.write().await;
                    if st.run_generation == generation {
                        push_log(
                            &mut st.recent_logs,
                            &format!(
                                "[dsh-manager] 检测到残留 DSH 进程 (pid={:?}) 占用 127.0.0.1:{port}，正在自动清理…",
                                stale_pids
                            ),
                        );
                    }
                }
                warn!(
                    ?stale_pids,
                    profile,
                    port,
                    "Reclaiming stale orphan DSH process(es) holding loopback port"
                );
                for &pid in &stale_pids {
                    signal_pid_and_group(pid, "-TERM").await;
                }
                if wait_loopback_port_free(port, Duration::from_millis(2500)).await {
                    return Ok(());
                }
                for &pid in &stale_pids {
                    signal_pid_and_group(pid, "-KILL").await;
                }
                if wait_loopback_port_free(port, Duration::from_millis(1500)).await {
                    return Ok(());
                }
                let msg = format!(
                    "尝试清理残留 DSH 进程 (pid={:?}) 后，端口 127.0.0.1:{port} 仍被占用",
                    stale_pids
                );
                let mut st = self.inner.write().await;
                if st.run_generation == generation {
                    st.state = "error".into();
                    st.last_error = Some(msg.clone());
                    push_log(&mut st.recent_logs, &format!("[dsh-manager] {msg}"));
                }
                bail!("{msg}");
            }
        }

        Ok(())
    }

    #[cfg(not(feature = "desktop-dsh"))]
    pub async fn start(
        &self,
        _req: Option<StartDshRequest>,
        uds_clients: Vec<UdsClientInfo>,
    ) -> Result<DshStatusSnapshot> {
        let st = self.inner.read().await;
        if st.mode == "embedded" && st.state == "running" {
            drop(st);
            return Ok(self.status(uds_clients).await);
        }
        drop(st);
        bail!("移动端内嵌 DeepSeek Harness 由 App 原生宿主自动托管；如需连接外部 DSH，请在设置中填写外部地址")
    }

    #[cfg(feature = "desktop-dsh")]
    pub async fn start(
        &self,
        req: Option<StartDshRequest>,
        uds_clients: Vec<UdsClientInfo>,
    ) -> Result<DshStatusSnapshot> {
        let req = req.unwrap_or_default();
        if let Some(ref prof) = req.profile {
            let trimmed = prof.trim();
            if !trimmed.is_empty() && !is_valid_profile_name(trimmed) {
                bail!("非法 DSH profile 名称: {trimmed}");
            }
        }

        // Check if already running with matching config
        {
            let st = self.inner.read().await;
            let same_prof = req.profile.as_deref().map(str::trim).filter(|s| !s.is_empty()).is_none_or(|p| p == st.profile);
            let same_port = req.port.filter(|&p| p > 0).is_none_or(|p| p == st.port);
            if !req.force_restart.unwrap_or(false)
                && st.mode == "managed"
                && st.state == "running"
                && st.embed_url.is_some()
                && same_prof
                && same_port
            {
                drop(st);
                return Ok(self.status(uds_clients).await);
            }
        }

        self.stop_child_only().await;

        let (
            dsh_bin,
            profile,
            port,
            uds_path,
            daemon_http_url,
            repo_root,
            generation,
            console_token,
            omni_bridge_token,
        ) = {
            let mut st = self.inner.write().await;
            if let Some(p) = req.profile.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
                st.profile = p;
            }
            if let Some(port) = req.port.filter(|&p| p > 0) {
                st.port = port;
            }
            if let Some(bin_str) = req.dsh_bin.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
                let p = PathBuf::from(&bin_str);
                if !is_executable(&p) {
                    bail!("指定的 dsh 可执行文件不可用: {bin_str}");
                }
                st.dsh_bin = Some(p);
                st.dsh_version = st.dsh_bin.as_deref().and_then(probe_dsh_version);
            } else if st.dsh_bin.is_none() {
                st.dsh_bin = detect_dsh_binary();
                st.dsh_version = st.dsh_bin.as_deref().and_then(probe_dsh_version);
            }
            let Some(bin) = st.dsh_bin.clone() else {
                st.state = "error".into();
                st.last_error = Some("未检测到本机 DeepSeek Harness (`dsh`) 可执行文件".into());
                bail!("未检测到本机 DeepSeek Harness (`dsh`) 可执行文件；请在设置中输入已有 DSH Web 地址或安装 DeepSeek Harness");
            };

            st.run_generation += 1;
            let current_gen = st.run_generation;
            let next_console_token = uuid::Uuid::new_v4().simple().to_string();
            st.console_token = next_console_token.clone();
            st.console_url = None;
            st.external_url = None;
            st.mode = "managed".into();
            st.state = "bootstrapping".into();
            st.pid = None;
            st.web_url = None;
            st.embed_url = None;
            st.last_error = None;
            st.started_at_ms = Some(chrono::Utc::now().timestamp_millis() as u64);
            let prep_msg = format!(
                "[dsh-manager] Preparing DSH profile '{}' on 127.0.0.1:{}",
                st.profile, st.port
            );
            push_log(&mut st.recent_logs, &prep_msg);
            (
                bin,
                st.profile.clone(),
                st.port,
                st.uds_path.clone(),
                st.daemon_http_url.clone(),
                st.repo_root.clone(),
                current_gen,
                next_console_token,
                st.omni_bridge_token.clone(),
            )
        };

        // Optional bootstrap step for ohmybeni profiles so `@ohmybeni/clawspine-beni` is linked
        let should_bootstrap = req.bootstrap.unwrap_or_else(|| profile.starts_with("ohmybeni"));
        let bootstrap_script = repo_root.join("scripts/bootstrap_ohmybeni_dsh.mjs");
        if should_bootstrap && bootstrap_script.exists() {
            let mut boot_cmd = Command::new("node");
            #[cfg(windows)]
            boot_cmd.creation_flags(0x0800_0000);
            let output = boot_cmd
                .arg(&bootstrap_script)
                .arg("--profile")
                .arg(&profile)
                .arg("--dsh-bin")
                .arg(&dsh_bin)
                .arg("--json")
                .current_dir(&repo_root)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .output()
                .await
                .context("执行 scripts/bootstrap_ohmybeni_dsh.mjs 失败")?;

            let stdout_str = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let stderr_str = String::from_utf8_lossy(&output.stderr).trim().to_string();
            if !output.status.success() {
                let err_msg = serde_json::from_str::<serde_json::Value>(&stdout_str)
                    .ok()
                    .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(String::from))
                    .unwrap_or_else(|| {
                        if !stderr_str.is_empty() {
                            stderr_str.clone()
                        } else {
                            format!("DSH profile bootstrap failed (exit {:?})", output.status.code())
                        }
                    });
                let mut st = self.inner.write().await;
                if st.run_generation == generation {
                    st.state = "error".into();
                    st.last_error = Some(err_msg.clone());
                    push_log(&mut st.recent_logs, &format!("[bootstrap error] {}", redact_tokens(&err_msg)));
                }
                return Err(anyhow!(err_msg));
            } else {
                let mut st = self.inner.write().await;
                push_log(
                    &mut st.recent_logs,
                    &format!("[bootstrap] Profile '{profile}' verified with @ohmybeni/clawspine-beni"),
                );
            }
        }

        // Reclaim any stale orphan DSH process for this profile/port (e.g. left behind after SIGKILL)
        self.reclaim_stale_dsh_on_port(&profile, port, generation)
            .await?;

        // Spawn managed `dsh --profile <profile> --no-open --port <port>` in its own process group
        // so shutdown/restart cleanly terminates both the CLI wrapper and DeepSeek Harness child.
        let mut cmd = build_dsh_tokio_command(&dsh_bin);
        #[cfg(unix)]
        cmd.process_group(0);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: never pop a black console window from GUI app
        cmd.arg("--profile")
            .arg(&profile)
            .arg("--no-open")
            .arg("--port")
            .arg(port.to_string())
            .current_dir(&repo_root)
            .env("OHMYBENI_UDS_PATH", &uds_path)
            .env("OHMYBENI_DAEMON_URL", &daemon_http_url)
            .env("OHMYBENI_CONSOLE_PORT", "0")
            .env("OHMYBENI_DSH_PROFILE", &profile)
            .env("OHMYBENI_CONSOLE_TOKEN", &console_token)
            .env("OHMYBENI_OMNI_BRIDGE_TOKEN", &omni_bridge_token)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut spawned = cmd
            .spawn()
            .with_context(|| format!("启动 DSH 进程失败: {}", dsh_bin.display()))?;
        let child_pid = spawned.id();
        let stdout = spawned.stdout.take();
        let stderr = spawned.stderr.take();

        {
            let mut st = self.inner.write().await;
            st.state = "starting".into();
            st.pid = child_pid;
            push_log(
                &mut st.recent_logs,
                &format!(
                    "[dsh-manager] Spawned dsh pid={:?} (--profile {} --no-open --port {})",
                    child_pid, profile, port
                ),
            );
        }
        *self.child.lock().await = Some(spawned);

        // Pump stdout and detect `dsh web: http://127.0.0.1:<port>/?token=...`
        if let Some(out) = stdout {
            let inner = self.inner.clone();
            let notify = self.ready_notify.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(out).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let parsed_url = parse_dsh_web_url(&line);
                    let parsed_console = parse_console_bridge_url(&line);
                    let safe_line = redact_tokens(&line);
                    let mut st = inner.write().await;
                    if st.run_generation != generation {
                        break;
                    }
                    push_log(&mut st.recent_logs, &safe_line);
                    let mut changed = false;
                    if let Some(c_url) = parsed_console {
                        info!(console_url = %c_url, "OhMyBeni embedded DSH console bridge is ready");
                        st.console_url = Some(c_url);
                        changed = true;
                    }
                    if let Some(url) = parsed_url {
                        let clean = strip_url_token(&url);
                        info!(url = %clean, "Managed DeepSeek Harness Web UI is ready");
                        st.web_url = Some(clean);
                        st.embed_url = Some(url);
                        st.state = "running".into();
                        st.last_error = None;
                        changed = true;
                    }
                    if changed {
                        drop(st);
                        notify.notify_waiters();
                    }
                }
            });
        }

        // Pump stderr
        if let Some(err) = stderr {
            let inner = self.inner.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(err).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let safe_line = redact_tokens(&line);
                    let mut st = inner.write().await;
                    if st.run_generation != generation {
                        break;
                    }
                    push_log(&mut st.recent_logs, &format!("[stderr] {safe_line}"));
                }
            });
        }

        // Monitor child exit
        {
            let inner = self.inner.clone();
            let child_arc = self.child.clone();
            let notify = self.ready_notify.clone();
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_millis(350)).await;
                    let mut exit_result = None;
                    {
                        let mut guard = child_arc.lock().await;
                        if let Some(c) = guard.as_mut() {
                            match c.try_wait() {
                                Ok(Some(status)) => {
                                    exit_result = Some(Ok(status));
                                    *guard = None;
                                }
                                Ok(None) => {}
                                Err(e) => {
                                    exit_result = Some(Err(e));
                                    *guard = None;
                                }
                            }
                        } else {
                            break;
                        }
                    }
                    if let Some(res) = exit_result {
                        let mut st = inner.write().await;
                        if st.run_generation == generation && st.mode == "managed" {
                            st.pid = None;
                            st.embed_url = None;
                            st.web_url = None;
                            st.console_url = None;
                            match res {
                                Ok(code) => {
                                    let detail = extract_recent_error_summary(&st.recent_logs);
                                    let msg = match detail {
                                        Some(d) => format!("DSH 进程已退出 ({code}): {d}"),
                                        None => format!("DSH 进程已退出 ({code})"),
                                    };
                                    warn!("{msg}");
                                    st.state = "error".into();
                                    st.last_error = Some(msg.clone());
                                    push_log(&mut st.recent_logs, &format!("[dsh-manager] {msg}"));
                                }
                                Err(e) => {
                                    let msg = format!("DSH 进程监控异常: {e}");
                                    st.state = "error".into();
                                    st.last_error = Some(msg.clone());
                                    push_log(&mut st.recent_logs, &format!("[dsh-manager] {msg}"));
                                }
                            }
                            drop(st);
                            notify.notify_waiters();
                        }
                        break;
                    }
                }
            });
        }

        // Wait up to 35s on Windows (20s elsewhere) for DSH to emit its authenticated Web URL
        let wait_secs = if cfg!(windows) { 35 } else { 20 };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(wait_secs);
        loop {
            {
                let st = self.inner.read().await;
                if st.run_generation != generation {
                    break;
                }
                if st.state == "running" && st.embed_url.is_some() {
                    break;
                }
                if st.state == "error" {
                    let err = st
                        .last_error
                        .clone()
                        .unwrap_or_else(|| "DSH 启动失败".into());
                    return Err(anyhow!(err));
                }
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                break;
            }
            let rem = (deadline - now).min(Duration::from_millis(300));
            let _ = tokio::time::timeout(rem, self.ready_notify.notified()).await;
        }

        Ok(self.status(uds_clients).await)
    }
}

fn push_log(logs: &mut VecDeque<String>, line: &str) {
    if logs.len() >= MAX_LOG_LINES {
        logs.pop_front();
    }
    logs.push_back(line.to_string());
}

#[cfg(feature = "desktop-dsh")]
async fn is_loopback_port_in_use(port: u16) -> bool {
    matches!(
        tokio::time::timeout(
            Duration::from_millis(150),
            tokio::net::TcpStream::connect(("127.0.0.1", port)),
        )
        .await,
        Ok(Ok(_))
    )
}

#[cfg(all(unix, feature = "desktop-dsh"))]
async fn wait_loopback_port_free(port: u16, timeout: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if !is_loopback_port_in_use(port).await {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
}

#[cfg(all(unix, feature = "desktop-dsh"))]
async fn signal_process_group(pgid: u32, sig: &str) {
    let _ = Command::new("/bin/kill")
        .arg(sig)
        .arg("--")
        .arg(format!("-{pgid}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
}

#[cfg(all(unix, feature = "desktop-dsh"))]
async fn signal_pid_and_group(pid: u32, sig: &str) {
    let _ = Command::new("/bin/kill")
        .arg(sig)
        .arg("--")
        .arg(format!("-{pid}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
    let _ = Command::new("/bin/kill")
        .arg(sig)
        .arg(pid.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
}

#[cfg(all(unix, feature = "desktop-dsh"))]
async fn list_listening_pids_on_port(port: u16) -> Vec<u32> {
    let out = Command::new("lsof")
        .arg("-nP")
        .arg(format!("-tiTCP:{port}"))
        .arg("-sTCP:LISTEN")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .await;
    let Ok(out) = out else {
        return Vec::new();
    };
    let mut pids = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if let Ok(pid) = line.trim().parse::<u32>() {
            if pid != std::process::id() && !pids.contains(&pid) {
                pids.push(pid);
            }
        }
    }
    pids
}

#[cfg(all(unix, feature = "desktop-dsh"))]
async fn read_process_cmdline(pid: u32) -> Option<String> {
    let out = Command::new("ps")
        .arg("-o")
        .arg("command=")
        .arg("-p")
        .arg(pid.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

#[cfg(all(windows, feature = "desktop-dsh"))]
async fn kill_windows_process_tree(pid: u32) {
    let mut cmd = Command::new("taskkill");
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let _ = cmd
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
}

#[cfg(feature = "desktop-dsh")]
fn is_windows_batch_script(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
}

#[cfg(all(windows, feature = "desktop-dsh"))]
fn resolve_npm_dsh_js_entry(bin: &Path) -> Option<PathBuf> {
    if !is_windows_batch_script(bin) {
        return None;
    }
    let dir = bin.parent()?;
    let entry = dir.join("node_modules\\@deepseek-ai\\dsh\\lib\\bin.js");
    if entry.is_file() {
        Some(entry)
    } else {
        None
    }
}

#[cfg(feature = "desktop-dsh")]
fn build_dsh_tokio_command(bin: &Path) -> Command {
    #[cfg(windows)]
    if let Some(js_entry) = resolve_npm_dsh_js_entry(bin) {
        let mut cmd = Command::new("node");
        cmd.creation_flags(0x0800_0000);
        cmd.arg(js_entry);
        return cmd;
    }
    #[cfg(windows)]
    if is_windows_batch_script(bin) {
        let mut cmd = Command::new("cmd.exe");
        cmd.creation_flags(0x0800_0000);
        cmd.args(["/d", "/s", "/c"]).arg(bin);
        return cmd;
    }
    #[allow(unused_mut)]
    let mut cmd = Command::new(bin);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    cmd
}

#[cfg(feature = "desktop-dsh")]
fn build_dsh_std_command(bin: &Path) -> std::process::Command {
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;
    #[cfg(windows)]
    if let Some(js_entry) = resolve_npm_dsh_js_entry(bin) {
        let mut cmd = std::process::Command::new("node");
        cmd.creation_flags(0x0800_0000);
        cmd.arg(js_entry);
        return cmd;
    }
    #[cfg(windows)]
    if is_windows_batch_script(bin) {
        let mut cmd = std::process::Command::new("cmd.exe");
        cmd.creation_flags(0x0800_0000);
        cmd.args(["/d", "/s", "/c"]).arg(bin);
        return cmd;
    }
    #[allow(unused_mut)]
    let mut cmd = std::process::Command::new(bin);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    cmd
}

pub fn is_matching_managed_dsh_cmdline(cmdline: &str, profile: &str, port: u16) -> bool {
    let trimmed = cmdline.trim();
    if trimmed.is_empty() || profile.is_empty() || port == 0 {
        return false;
    }
    let looks_like_dsh = trimmed.contains("DeepSeek Harness")
        || trimmed.contains("dsh-desktop-host")
        || trimmed.contains("@deepseek-ai\\dsh")
        || trimmed.contains("@deepseek-ai/dsh")
        || trimmed.contains("/dsh ")
        || trimmed.contains("\\dsh ")
        || trimmed.contains("\\dsh.cmd")
        || trimmed.starts_with("dsh ");
    if !looks_like_dsh {
        return false;
    }
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    let port_str = port.to_string();
    let profile_eq = format!("--profile={profile}");
    let port_eq = format!("--port={port_str}");
    let has_profile = tokens
        .windows(2)
        .any(|w| w[0] == "--profile" && w[1] == profile)
        || tokens.iter().any(|t| *t == profile_eq);
    let has_port = tokens
        .windows(2)
        .any(|w| w[0] == "--port" && w[1] == port_str)
        || tokens.iter().any(|t| *t == port_eq);
    has_profile && has_port
}

pub fn extract_recent_error_summary(logs: &VecDeque<String>) -> Option<String> {
    for line in logs.iter().rev().take(35) {
        if line.starts_with("[dsh-manager] Spawned dsh") {
            break;
        }
        let body = line
            .strip_prefix("[stderr]")
            .map(str::trim)
            .unwrap_or_else(|| line.trim());
        if let Some(idx) = body.find("Error:") {
            let detail = body[idx..].trim();
            if !detail.is_empty() {
                return Some(detail.chars().take(180).collect());
            }
        }
    }
    None
}

fn is_valid_profile_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name != "node_modules"
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

#[cfg(feature = "desktop-dsh")]
fn is_executable(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(windows)]
    {
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("ps1"))
        {
            return false;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(path) {
            return (meta.permissions().mode() & 0o111) != 0;
        }
    }
    true
}

#[cfg(feature = "desktop-dsh")]
pub fn detect_dsh_binary() -> Option<PathBuf> {
    if let Ok(env_bin) = std::env::var("OHMYBENI_DSH_BIN") {
        let p = PathBuf::from(env_bin.trim());
        if is_executable(&p) {
            return Some(p);
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut where_cmd = std::process::Command::new("where");
        where_cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        if let Ok(out) = where_cmd
            .arg("dsh")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
        {
            if out.status.success() {
                let mut found: Vec<PathBuf> = String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .map(|l| PathBuf::from(l.trim()))
                    .filter(|p| is_executable(p))
                    .collect();
                found.sort_by_key(|p| {
                    let ext = p
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    match ext.as_str() {
                        "exe" => 0,
                        "cmd" | "bat" => 1,
                        _ => 2,
                    }
                });
                if let Some(best) = found.into_iter().next() {
                    return Some(best);
                }
            }
        }
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(appdata) = std::env::var("APPDATA") {
            candidates.push(PathBuf::from(&appdata).join("npm\\dsh.cmd"));
            candidates.push(PathBuf::from(&appdata).join("npm\\dsh.exe"));
        }
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            candidates.push(
                PathBuf::from(&local)
                    .join("Programs\\DeepSeek Harness\\resources\\runtime\\cli\\bin\\dsh.cmd"),
            );
            candidates.push(
                PathBuf::from(&local)
                    .join("Programs\\DeepSeek Harness\\resources\\runtime\\cli\\bin\\dsh.exe"),
            );
        }
        return candidates.into_iter().find(|p| is_executable(p));
    }

    #[cfg(not(windows))]
    {
        if let Ok(out) = std::process::Command::new("which")
            .arg("dsh")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
        {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !s.is_empty() {
                    let p = PathBuf::from(s);
                    if is_executable(&p) {
                        return Some(p);
                    }
                }
            }
        }

        let mut candidates: Vec<PathBuf> = Vec::new();
        #[cfg(target_os = "macos")]
        {
            candidates.push(PathBuf::from(
                "/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh",
            ));
            if let Ok(home) = std::env::var("HOME") {
                candidates.push(
                    PathBuf::from(&home)
                        .join("Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh"),
                );
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            candidates.push(PathBuf::from(&home).join(".local/bin/dsh"));
        }
        candidates.push(PathBuf::from("/opt/homebrew/bin/dsh"));
        candidates.push(PathBuf::from("/usr/local/bin/dsh"));

        candidates.into_iter().find(|p| is_executable(p))
    }
}

#[cfg(not(feature = "desktop-dsh"))]
pub fn detect_dsh_binary() -> Option<PathBuf> {
    None
}

#[cfg(feature = "desktop-dsh")]
fn probe_dsh_version(bin: &Path) -> Option<String> {
    let out = build_dsh_std_command(bin)
        .arg("--version")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// Extract authenticated loopback URL from a DSH stdout line like:
/// `dsh web: http://127.0.0.1:8890/?token=abc123 (LAN: ...)`
pub fn parse_dsh_web_url(line: &str) -> Option<String> {
    let rest = line.trim().strip_prefix("dsh web:")?.trim();
    let first = rest.split_whitespace().next()?;
    if (first.starts_with("http://127.0.0.1:") || first.starts_with("http://localhost:"))
        && first.contains("token=")
    {
        Some(first.to_string())
    } else {
        None
    }
}

pub fn parse_console_bridge_url(line: &str) -> Option<String> {
    let rest = line.trim().strip_prefix("ohmybeni-console:")?.trim();
    let first = rest.split_whitespace().next()?;
    if first.starts_with("http://127.0.0.1:") {
        Some(first.trim_end_matches('/').to_string())
    } else {
        None
    }
}

pub fn strip_url_token(url: &str) -> String {
    if let Some(idx) = url.find('?') {
        url[..idx].to_string()
    } else {
        url.to_string()
    }
}

pub fn redact_tokens(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find("token=") {
        out.push_str(&rest[..pos + 6]);
        out.push_str("[redacted]");
        let after = &rest[pos + 6..];
        let end = after
            .find(|c: char| c.is_whitespace() || matches!(c, '&' | '#' | ')' | '"' | '\''))
            .unwrap_or(after.len());
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dsh_web_url_and_redacts_tokens() {
        let line = "dsh web: http://127.0.0.1:8890/?token=secret_xyz_123 (LAN: http://192.168.1.5:8890/?token=secret_xyz_123)";
        let parsed = parse_dsh_web_url(line).unwrap();
        assert_eq!(parsed, "http://127.0.0.1:8890/?token=secret_xyz_123");
        assert_eq!(strip_url_token(&parsed), "http://127.0.0.1:8890/");
        let redacted = redact_tokens(line);
        assert!(!redacted.contains("secret_xyz_123"));
        assert!(redacted.contains("token=[redacted]"));
    }

    #[test]
    fn matches_only_same_profile_and_port_dsh_cmdline() {
        let orphan = "/Applications/DeepSeek Harness.app/Contents/Resources/../MacOS/DeepSeek Harness --expose-internals /Applications/DeepSeek Harness.app/Contents/Resources/app.asar/dsh/node_modules/@deepseek-ai/dsh-desktop-host/lib/cli.js --profile ohmybeni --no-open --port 8890";
        assert!(is_matching_managed_dsh_cmdline(orphan, "ohmybeni", 8890));
        assert!(!is_matching_managed_dsh_cmdline(orphan, "other", 8890));
        assert!(!is_matching_managed_dsh_cmdline(orphan, "ohmybeni", 8891));
        assert!(!is_matching_managed_dsh_cmdline("python3 -m http.server 8890 --profile ohmybeni --port 8890", "ohmybeni", 8890));
    }

    #[test]
    fn extracts_recent_error_summary_since_last_spawn() {
        let mut logs = VecDeque::new();
        logs.push_back("[stderr] Error: stale old error".into());
        logs.push_back("[dsh-manager] Spawned dsh pid=Some(123) (--profile ohmybeni --no-open --port 8890)".into());
        logs.push_back("[stderr]     Error: listen EADDRINUSE: address already in use 127.0.0.1:8890".into());
        assert_eq!(
            extract_recent_error_summary(&logs).as_deref(),
            Some("Error: listen EADDRINUSE: address already in use 127.0.0.1:8890")
        );
    }
}
