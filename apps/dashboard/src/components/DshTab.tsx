import { displayDaemonError } from "../daemonErrors";
import { t, fmt, getLanguage } from "../i18n";
import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  apiRequest,
  type DashboardSnapshot,
  type DshStatusSnapshot,
  type OmniPublicStatus,
  type StreamingStatusSnapshot,
  type UiRole,
} from "../api";
import type { HandsFreeVoiceState } from "../hooks/useHandsFreeVoice";
import { AgentConsole } from "./AgentConsole";
import { Beni3DViewport } from "./Beni3DViewport";
import { Icon, StatusDot, toneForMode, type ColorMode } from "./ui";

interface DshTabProps {
  snap: DashboardSnapshot;
  role: UiRole;
  colorMode: ColorMode;
  demoMode: boolean;
  active: boolean;
  sidecarOpen: boolean;
  activeSessionId: string | null;
  omni: OmniPublicStatus | null;
  onOmniChange: (next: OmniPublicStatus) => void;
  handsFree: HandsFreeVoiceState;
  dshStatus: DshStatusSnapshot | null;
  onStatusChange: (next: DshStatusSnapshot) => void;
  onOpenDshSettings: () => void;
  onOpenVoiceSettings: () => void;
  onActiveSessionChange?: (sessionId: string | null) => void;
  notify: (msg: string) => void;
  onOpenSettings: () => void;
  streaming?: StreamingStatusSnapshot | null;
  onOpenStreaming?: () => void;
  onDisableStreaming?: () => void;
}

/**
 * Align loopback host (`127.0.0.1` vs `localhost`) with the current Dashboard page origin
 * so DSH's `SameSite=Strict` browser session cookie is strictly same-site inside the iframe.
 */
export function resolveSameSiteIframeUrl(rawUrl: string | null | undefined): string | null {
  if (!rawUrl) return null;
  try {
    const u = new URL(rawUrl);
    const pageHost = window.location.hostname;
    if (
      (pageHost === "localhost" || pageHost === "127.0.0.1") &&
      (u.hostname === "127.0.0.1" || u.hostname === "localhost") &&
      u.hostname !== pageHost
    ) {
      u.hostname = pageHost;
    }
    return u.href;
  } catch {
    return rawUrl;
  }
}

export const DshTab: React.FC<DshTabProps> = ({
  snap,
  role,
  colorMode,
  demoMode,
  active,
  sidecarOpen,
  activeSessionId,
  omni,
  onOmniChange,
  handsFree,
  dshStatus,
  onStatusChange,
  onOpenDshSettings,
  onOpenVoiceSettings,
  onActiveSessionChange,
  notify,
  onOpenSettings,
  streaming,
  onOpenStreaming,
  onDisableStreaming,
}) => {
  const [busy, setBusy] = useState(false);
  const [externalInput, setExternalInput] = useState(dshStatus?.external_url ?? "");
  const [quickSpeak, setQuickSpeak] = useState("");
  const [sendingVoice, setSendingVoice] = useState(false);
  const iframeRef = useRef<HTMLIFrameElement | null>(null);
  const lastHandedSessionRef = useRef<string | null>(null);

  const resolvedIframeUrl = useMemo(
    () => resolveSameSiteIframeUrl(dshStatus?.embed_url),
    [dshStatus?.embed_url],
  );

  const iframeOrigin = useMemo(() => {
    if (!resolvedIframeUrl) return null;
    try {
      return new URL(resolvedIframeUrl).origin;
    } catch {
      return null;
    }
  }, [resolvedIframeUrl]);

  const mixedContentBlocked = useMemo(() => {
    if (!resolvedIframeUrl) return false;
    try {
      return window.location.protocol === "https:" && new URL(resolvedIframeUrl).protocol === "http:";
    } catch {
      return false;
    }
  }, [resolvedIframeUrl]);

  const postTheme = useCallback(() => {
    if (!iframeOrigin || !iframeRef.current?.contentWindow) return;
    iframeRef.current.contentWindow.postMessage(
      { type: "ohmybeni.theme", scheme: colorMode, language: dshStatus?.mode === "managed" ? getLanguage() : undefined },
      iframeOrigin,
    );
  }, [colorMode, iframeOrigin, dshStatus?.mode]);

  const postSession = useCallback(
    (force = false) => {
      if (!iframeOrigin || !iframeRef.current?.contentWindow || !activeSessionId) return;
      if (!force && lastHandedSessionRef.current === activeSessionId) return;
      lastHandedSessionRef.current = activeSessionId;
      iframeRef.current.contentWindow.postMessage(
        { type: "ohmybeni.session", sessionId: activeSessionId },
        iframeOrigin,
      );
    },
    [activeSessionId, iframeOrigin],
  );

  // Live light/dark theme sync into `@ohmybeni/dsh-theme`
  useEffect(() => {
    postTheme();
  }, [postTheme]);

  // Hand over the main-page Agent Console's session when switching to the standalone Agent view
  useEffect(() => {
    if (active) {
      postTheme();
      postSession(false);
    }
  }, [active, postTheme, postSession]);

  // Answer handshake requests from `@ohmybeni/dsh-theme` inside the iframe
  useEffect(() => {
    const onMessage = (event: MessageEvent) => {
      if (event.source !== iframeRef.current?.contentWindow) return;
      const t = (event.data as { type?: string } | null)?.type;
      if (t === "ohmybeni.theme.request") postTheme();
      else if (t === "ohmybeni.session.request") postSession(true);
    };
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, [postTheme, postSession]);

  const readOnly = role !== "debug";
  const isRunning = dshStatus?.state === "running" && Boolean(resolvedIframeUrl);
  const isEmbeddedConsoleReady = Boolean(
    !resolvedIframeUrl && (dshStatus?.console_ready && dshStatus?.state === "running"),
  );
  const isBooting =
    dshStatus?.state === "bootstrapping" ||
    dshStatus?.state === "starting" ||
    (dshStatus?.mode === "embedded" && dshStatus?.state !== "error" && !isEmbeddedConsoleReady && !resolvedIframeUrl);

  const handleStart = async () => {
    setBusy(true);
    try {
      const res = await apiRequest<{ data: DshStatusSnapshot }>("/api/dsh/start", {
        method: "POST",
        role,
        body: { profile: dshStatus?.profile || "ohmybeni", port: dshStatus?.port || 8890 },
      });
      onStatusChange(res.data);
      notify(t("DeepSeek Harness 已启动并嵌入 Agent 页面", "DeepSeek Harness started and opened in the agent page"));
    } catch (e) {
      notify(fmt("启动 DSH 失败: {0}", "Could not start DSH: {0}", (e as Error).message));
    } finally {
      setBusy(false);
    }
  };

  const handleApplyExternal = async () => {
    const trimmed = externalInput.trim();
    if (!trimmed) return;
    setBusy(true);
    try {
      const res = await apiRequest<{ data: DshStatusSnapshot }>("/api/dsh/config", {
        method: "POST",
        role,
        body: { external_url: trimmed },
      });
      onStatusChange(res.data);
      notify(t("已接入外部 DeepSeek Harness 页面", "Connected to external DeepSeek Harness"));
    } catch (e) {
      notify(fmt("接入外部 DSH 失败: {0}", "Could not connect to external DSH: {0}", (e as Error).message));
    } finally {
      setBusy(false);
    }
  };

  const handleQuickUtterance = async () => {
    const text = quickSpeak.trim();
    if (!text) return;
    setSendingVoice(true);
    try {
      await apiRequest("/api/voice/utterance", {
        method: "POST",
        role,
        body: { text, speaker: "dashboard-child", role: "child-surface" },
      });
      setQuickSpeak("");
      notify(fmt("已注入儿童语音事件：「{0}」", "Injected simulated child speech: “{0}”", text));
    } catch (e) {
      notify(fmt("发送语音事件失败: {0}", "Could not send speech event: {0}", (e as Error).message));
    } finally {
      setSendingVoice(false);
    }
  };

  const handleResume = async () => {
    try {
      await apiRequest("/api/resume", {
        method: "POST",
        role,
        body: { by: "dsh-companion-sidecar" },
      });
      notify(t("已解除暂停并恢复 READY 状态", "Robot resumed. State is READY."));
    } catch (e) {
      notify(fmt("恢复失败: {0}", "Could not resume: {0}", (e as Error).message));
    }
  };

  const soc = snap.body_state.digest?.battery_soc;
  const obstacle = snap.body_state.digest?.obstacle_cm;
  const mode = snap.body_state.mode;
  const udsClients = dshStatus?.uds_clients ?? [];

  return (
    <div className={`agent-page-layout ${sidecarOpen ? "with-sidecar" : ""}`}>
      {/* Primary Full-Height Native DeepSeek Harness Frame (directly under 48px topbar) */}
      <div className="agent-frame-pane">
        {streaming?.config.enabled ? (
          <div className="dsh-empty">
            <div className="dsh-empty-card">
              <div className="dsh-empty-icon">
                <Icon name="waveform" size={22} />
              </div>
              <h3>{t("流式模式已开启，原 Agent 模式已禁用", "Streaming mode is active; Agent mode is disabled")}</h3>
              <p className="muted">
                {t(
                  "为避免流式直连与原 Agent 同时抢占对话、语音和运动控制，开启流式模式期间已暂停原 Agent 响应。请直接语音对机器人说话，或前往「流式」页直接对话并查看实时上下文。",
                  "To avoid conflicts over speech, chat, and motion, the original Agent is paused while streaming mode is on. Speak directly to Beni or open the Stream tab to chat and inspect live context.",
                )}
              </p>
              <div className="row" style={{ justifyContent: "center" }}>
                {onOpenStreaming && (
                  <button type="button" className="btn btn-primary" onClick={onOpenStreaming}>
                    <Icon name="waveform" size={14} />
                    {t("前往流式直连页", "Open Stream tab")}
                  </button>
                )}
                {onDisableStreaming && (
                  <button type="button" className="btn btn-subtle" onClick={onDisableStreaming}>
                    {t("关闭流式并恢复 Agent", "Turn off streaming")}
                  </button>
                )}
              </div>
            </div>
          </div>
        ) : mixedContentBlocked && resolvedIframeUrl ? (
          <div className="dsh-empty">
            <div className="dsh-empty-card">
              <div className="dsh-empty-icon">
                <Icon name="shield" size={22} />
              </div>
              <h3>{t("HTTPS 页面无法直接内嵌 HTTP 回环 DSH", "An HTTPS page cannot embed a local HTTP DSH page")}</h3>
              <p className="muted">
                {t("请访问本地", "Visit ")} <code>http://127.0.0.1:8765/#dsh</code>{t("，或直接在新标签页打开 DSH。", " or open DSH in a new tab.")}
              </p>
              <div className="row" style={{ justifyContent: "center" }}>
                <a
                  href={resolvedIframeUrl}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="btn btn-primary"
                  style={{ textDecoration: "none" }}
                >
                  <Icon name="externalLink" size={14} />
                  {t("在新标签页打开 DSH", "Open DSH in a new tab")}
                </a>
              </div>
            </div>
          </div>
        ) : isRunning && resolvedIframeUrl ? (
          <iframe
            ref={iframeRef}
            key={resolvedIframeUrl}
            src={resolvedIframeUrl}
            title="DeepSeek Harness · OhMyBeni"
            className="agent-full-iframe"
            allow="clipboard-read; clipboard-write; microphone"
            onLoad={postTheme}
          />
        ) : isEmbeddedConsoleReady ? (
          <div className="agent-card agent-embedded-full">
            {active && (
              <AgentConsole
                role={role}
                demoMode={demoMode}
                omni={omni}
                onOmniChange={onOmniChange}
                handsFree={handsFree}
                dshStatus={dshStatus}
                onDshStatusChange={onStatusChange}
                onOpenDshSettings={onOpenDshSettings}
                onOpenVoiceSettings={onOpenVoiceSettings}
                onActiveSessionChange={onActiveSessionChange}
                notify={notify}
                headerExtra={
                  <button
                    type="button"
                    className="ac-head-btn"
                    onClick={onOpenDshSettings}
                    title={t("查看内嵌 DSH 设置、日志或接入外部 DSH 地址", "View embedded DSH settings and logs, or connect an external DSH")}
                  >
                    <Icon name="settings" size={13} />
                    <span className="ac-btn-label">{t("DSH 设置", "DSH settings")}</span>
                  </button>
                }
              />
            )}
          </div>
        ) : isBooting ? (
          <div className="dsh-empty">
            <div className="dsh-empty-card">
              <div className="spinner" />
              <h3>
                {dshStatus?.state === "bootstrapping"
                  ? t("正在装配 ohmybeni Profile…", "Preparing the ohmybeni profile…")
                  : t("正在启动 DeepSeek Harness…", "Starting DeepSeek Harness…")}
              </h3>
              <p className="muted">
                {t("挂载", "Mounting ")} <code>@ohmybeni/clawspine-beni</code> {t("与", " and ")} <code>@ohmybeni/dsh-theme</code>{t("，并桥接", " and connecting ")}{" "}
                <code className="mono">{dshStatus?.uds_path}</code>{t("。", ".")}
              </p>
              {(dshStatus?.recent_logs ?? []).length > 0 && (
                <pre className="dsh-logs compact">{dshStatus!.recent_logs.slice(-6).join("\n")}</pre>
              )}
            </div>
          </div>
        ) : (
          <div className="dsh-empty">
            <div className="dsh-empty-card">
              <div className="dsh-empty-icon">
                <Icon name="cpu" size={22} />
              </div>
              <h3>{t("DeepSeek Harness · 完整 Agent 工作台", "DeepSeek Harness · Agent workspace")}</h3>
              <p className="muted">
                {t("完整原生 DSH 界面与主页面「Agent 控制台」共享同一个 DSH Host 与会话，并实时跟随 OhMyBeni 明暗主题。", "The workspace shares its DSH host and sessions with the main agent console and follows the OhMyBeni theme.")}
              </p>

              {dshStatus?.last_error && (
                <div className="notice danger" style={{ textAlign: "left" }}>
                  <div>
                    <strong>{t("启动失败", "Startup failed")}</strong>
                    {displayDaemonError(dshStatus.last_error)}
                  </div>
                </div>
              )}

              <div className="row" style={{ justifyContent: "center" }}>
                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={busy || readOnly || demoMode || !dshStatus?.dsh_available}
                  onClick={() => void handleStart()}
                >
                  <Icon name="play" size={14} />
                  {busy ? t("启动中…", "Starting…") : t("一键启动 DeepSeek Harness", "Start DeepSeek Harness")}
                </button>
                <button type="button" className="btn btn-subtle" onClick={onOpenDshSettings}>
                  <Icon name="settings" size={14} />
                  {t("DSH 设置与日志", "DSH settings and logs")}
                </button>
              </div>

              <div className="sheet-divider" />

              <div className="dsh-external-connect">
                <span className="field-label">{t("或粘贴已运行的 DSH Web 地址直接嵌入", "Or enter a running DSH web address to embed it")}</span>
                <div className="row nowrap">
                  <input
                    type="text"
                    className="mono grow"
                    value={externalInput}
                    disabled={readOnly}
                    onChange={(e) => setExternalInput(e.target.value)}
                    placeholder="http://127.0.0.1:3080/?token=..."
                    onKeyDown={(e) => {
                      if (e.key === "Enter" && externalInput.trim()) void handleApplyExternal();
                    }}
                  />
                  <button
                    type="button"
                    className="btn btn-subtle"
                    disabled={busy || readOnly || !externalInput.trim()}
                    onClick={() => void handleApplyExternal()}
                  >
                    {t("嵌入", "Embed")}
                  </button>
                </div>
              </div>
            </div>
          </div>
        )}
      </div>

      {/* Collapsible Right Live Beni Sidecar (SOARSpaceLab /dsh companion column) */}
      {sidecarOpen && (
        <aside className="agent-sidecar" aria-label={t("Beni 实时状态伴随栏", "Live Beni status")}>
          <div className="agent-sidecar-card">
            <div className="agent-sidecar-card-head">
              <span className="sub-heading">{t("Beni 实时孪生", "Live digital twin")}</span>
              <span className="hw-item text-sm">
                <StatusDot tone={toneForMode(mode)} />
                <strong>{mode}</strong>
              </span>
            </div>
            <Beni3DViewport
              snap={snap}
              colorMode={colorMode}
              height={240}
              onOpenSettings={onOpenSettings}
            />
          </div>

          <div className="agent-sidecar-card">
            <div className="agent-sidecar-card-head">
              <span className="sub-heading">{t("机身遥测与桥接", "Body telemetry and bridge")}</span>
              <span className="hw-item text-sm muted">
                <StatusDot tone={udsClients.length > 0 ? "ok" : "neutral"} />
                {udsClients.length > 0 ? `UDS (${udsClients.length})` : t("等待 UDS", "Waiting for UDS")}
              </span>
            </div>
            <div className="agent-sidecar-body">
              <div className="dsh-sidecar-metrics">
                <div>
                  <span className="text-sm muted">{t("电量", "Battery")}</span>
                  <strong>{soc !== null && soc !== undefined ? `${String(soc)}%` : "--"}</strong>
                </div>
                <div>
                  <span className="text-sm muted">{t("前向障碍", "Front obstacle")}</span>
                  <strong>{obstacle !== null && obstacle !== undefined ? `${String(obstacle)} cm` : "--"}</strong>
                </div>
                <div>
                  <span className="text-sm muted">{t("眼灯预设", "Eye light preset")}</span>
                  <strong className="mono" style={{ fontSize: 12 }}>
                    {snap.led.preset}
                  </strong>
                </div>
                <div>
                  <span className="text-sm muted">{t("语音播报", "Speech playback")}</span>
                  <strong>{snap.audio.speaking ? t("播报中", "Speaking") : t("空闲", "Idle")}</strong>
                </div>
              </div>

              {mode === "PAUSED" && (
                <div className="notice warn">
                  <div>
                    <strong>{t("PAUSED 已锁定", "PAUSED · Locked")}</strong>
                    {snap.body_state.pause?.reason ?? t("急停", "Emergency stop")}
                  </div>
                  <button type="button" className="btn btn-sm btn-ok" onClick={() => void handleResume()}>
                    {t("解除", "Resume")}
                  </button>
                </div>
              )}

              <div className="field">
                <span className="field-label">{t("注入模拟儿童语音事件", "Inject simulated child speech")}</span>
                <div className="row nowrap">
                  <input
                    type="text"
                    className="grow"
                    value={quickSpeak}
                    onChange={(e) => setQuickSpeak(e.target.value)}
                    placeholder={t("例如：班尼点点头", "For example: Beni, nod your head")}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") void handleQuickUtterance();
                    }}
                  />
                  <button
                    type="button"
                    className="btn btn-sm btn-primary"
                    disabled={sendingVoice || !quickSpeak.trim()}
                    onClick={() => void handleQuickUtterance()}
                  >
                    <Icon name="send" size={13} />
                  </button>
                </div>
              </div>
            </div>
          </div>
        </aside>
      )}
    </div>
  );
};
