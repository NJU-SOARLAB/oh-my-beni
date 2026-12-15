import { t, fmt } from "../i18n";
import React, { useCallback, useEffect, useState } from "react";
import {
  clearVoiceGatekeeperLog,
  getVoiceGatekeeperStatus,
  updateVoiceGatekeeperConfig,
  type GatekeeperAction,
  type GatekeeperBackend,
  type GatekeeperStatusSnapshot,
  type OmniPublicStatus,
  type UiRole,
} from "../api";
import { Icon, StatusDot, Toggle } from "./ui";

interface GatekeeperMailboxSectionProps {
  role: UiRole;
  demoMode: boolean;
  omni: OmniPublicStatus | null;
  onRefreshOmni?: () => void;
  notify: (msg: string) => void;
}

const ACTION_META: Record<GatekeeperAction, { label: string; cls: string }> = {
  IGNORE: { label: t("已过滤旁白", "Side conversation filtered"), cls: "ignored" },
  BACKCHANNEL: { label: t("附和继续", "Acknowledgment · Continue"), cls: "backchannel" },
  DISPATCH: { label: t("正常派发", "Dispatch normally"), cls: "dispatch" },
  INTERRUPT_AND_DISPATCH: { label: t("打断覆盖", "Interrupt and replace"), cls: "preempt" },
};

function formatAgeShort(tsMs: number): string {
  const diff = Math.max(0, Math.round((Date.now() - tsMs) / 1000));
  if (diff < 5) return t("刚刚", "Just now");
  if (diff < 60) return fmt("{0}秒前", "{0}s ago", diff);
  const m = Math.floor(diff / 60);
  return fmt("{0}分钟前", "{0}m ago", m);
}

export const GatekeeperMailboxSection: React.FC<GatekeeperMailboxSectionProps> = ({
  role,
  demoMode,
  omni,
  onRefreshOmni,
  notify,
}) => {
  const readOnly = role !== "debug";
  const [snap, setSnap] = useState<GatekeeperStatusSnapshot | null>(null);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [advancedOpen, setAdvancedOpen] = useState(false);

  const [ttlDraft, setTtlDraft] = useState(omni?.mailbox_ttl_secs ?? 35);
  const [coalesceDraft, setCoalesceDraft] = useState(omni?.mailbox_idle_coalesce_ms ?? 400);
  const [windowDraft, setWindowDraft] = useState(omni?.gatekeeper_window_secs ?? 45);
  const [timeoutDraft, setTimeoutDraft] = useState(omni?.gatekeeper_timeout_ms ?? 2500);
  const [modelDraft, setModelDraft] = useState(omni?.gatekeeper_model ?? "deepseek-chat");
  const [geminiKeyDraft, setGeminiKeyDraft] = useState("");

  const refresh = useCallback(async () => {
    setLoading(true);
    try {
      const data = await getVoiceGatekeeperStatus();
      setSnap(data);
      setTtlDraft(data.mailbox_ttl_secs);
      setCoalesceDraft(data.mailbox_idle_coalesce_ms);
      setWindowDraft(data.window_secs);
      setTimeoutDraft(data.timeout_ms);
      setModelDraft(data.model);
      if (data.backend === "gemini_audio") {
        setAdvancedOpen(true);
      }
    } catch (e) {
      notify(fmt("加载听觉守门员状态失败: {0}", "Could not load voice gatekeeper status: {0}", (e as Error).message));
    } finally {
      setLoading(false);
    }
  }, [notify]);

  useEffect(() => {
    void refresh();
  }, [refresh, demoMode]);

  const applyPatch = async (
    patch: Parameters<typeof updateVoiceGatekeeperConfig>[0],
    toast?: string,
  ) => {
    if (readOnly) return;
    setBusy(true);
    try {
      const next = await updateVoiceGatekeeperConfig(patch, role);
      setSnap(next);
      setTtlDraft(next.mailbox_ttl_secs);
      setCoalesceDraft(next.mailbox_idle_coalesce_ms);
      setWindowDraft(next.window_secs);
      setTimeoutDraft(next.timeout_ms);
      setModelDraft(next.model);
      onRefreshOmni?.();
      if (toast) notify(toast);
    } catch (e) {
      notify(fmt("更新听觉守门员 / 信箱失败: {0}", "Could not update gatekeeper / mailbox: {0}", (e as Error).message));
    } finally {
      setBusy(false);
    }
  };

  const handleClearLog = async () => {
    if (readOnly) return;
    setBusy(true);
    try {
      const next = await clearVoiceGatekeeperLog(role);
      setSnap(next);
      notify(t("已清空听觉守门员近期判定记录", "Recent gatekeeper decisions cleared"));
    } catch (e) {
      notify(fmt("清空记录失败: {0}", "Could not clear history: {0}", (e as Error).message));
    } finally {
      setBusy(false);
    }
  };

  const enabled = snap?.enabled ?? omni?.gatekeeper_enabled ?? true;
  const backend: GatekeeperBackend = snap?.backend ?? omni?.gatekeeper_backend ?? "deepseek";
  const counters = snap?.counters;
  const mb = snap?.mailbox;
  const recent = (snap?.recent_decisions ?? []).slice(0, 8);
  const deepseekReady = Boolean(omni?.deepseek_key_configured);
  const geminiOrOpenRouterReady = Boolean(omni?.gemini_key_configured || omni?.openrouter_configured);

  return (
    <div className="vp-card gk-card">
      <div className="row between" style={{ gap: 10, flexWrap: "wrap" }}>
        <div className="row" style={{ gap: 8 }}>
          <StatusDot tone={enabled ? "ok" : "neutral"} />
          <strong>{t("听觉守门员与指令合并", "Voice gatekeeper and command grouping")}</strong>
        </div>
        <div className="row" style={{ gap: 6 }}>
          {counters && (
            <span className="text-xs muted mono">{t("滤旁白 ", "Side conversations ")}{counters.ignored}{t(" · 附和 ", " · Acknowledgments ")}{counters.backchannel}{t(" · 派发 ", " · Dispatched ")}{counters.dispatched + counters.interrupted}
            </span>
          )}
          <button
            type="button"
            className="btn btn-sm btn-ghost"
            disabled={loading}
            onClick={() => void refresh()}
            title={t("刷新守门员与信箱实时状态", "Refresh gatekeeper and mailbox status")}
          >
            <Icon name="refresh" size={12} />
          </button>
        </div>
      </div>

      {/* Master Toggle */}
      <div className="row between" style={{ gap: 10, flexWrap: "wrap" }}>
        <div className="stack" style={{ gap: 2 }}>
          <span className="field-label">{t("可选听觉守门员", "Optional voice gatekeeper")}</span>
          <span className="text-xs muted">{t("每条语音指令都会先在本地判断是否在对 Beni 说话。开启守门员并选择云端模型，可结合对话上下文进一步判断。", "Each voice command gets a local check for whether you’re speaking to Beni. A cloud gatekeeper can also check the conversation context.")}</span>
        </div>
        <Toggle
          on={enabled}
          disabled={readOnly || busy}
          onToggle={() => {
            const next = !enabled;
            void applyPatch(
              { gatekeeper_enabled: next },
              next ? t("已开启听觉守门员", "Voice gatekeeper enabled") : t("已关闭听觉守门员", "Voice gatekeeper disabled"),
            );
          }}
          label={enabled ? t("已开启", "Enabled") : t("已关闭", "Disabled")}
        />
      </div>

      {/* Backend Cards */}
      {enabled && (
        <>
          <div className="tts-provider-grid" role="radiogroup" aria-label={t("听觉守门员后端", "Voice gatekeeper backend")}>
            <button
              type="button"
              role="radio"
              aria-checked={backend === "deepseek"}
              disabled={readOnly || busy}
              className={`tts-provider-card ${backend === "deepseek" ? "selected" : ""}`}
              onClick={() => {
                if (backend !== "deepseek") {
                  void applyPatch(
                    { gatekeeper_backend: "deepseek", gatekeeper_model: "deepseek-chat" },
                    t("守门员已切换为 DeepSeek", "Gatekeeper switched to DeepSeek"),
                  );
                }
              }}
            >
              <div className="row between" style={{ gap: 6, width: "100%" }}>
                <strong className="arch-card-title">DeepSeek</strong>
                <span className={`voice-tag ${backend === "deepseek" ? "accent" : ""}`}>{t("默认", "Default")}</span>
              </div>
              <div className="arch-card-desc">{t("付费 API", "Paid API")}</div>
              <div className="tts-provider-foot">
                <StatusDot tone={deepseekReady ? "ok" : "warn"} />
                <span>{deepseekReady ? t("已就绪", "Ready") : t("待配置 Key", "Key required")}</span>
              </div>
            </button>

            <button
              type="button"
              role="radio"
              aria-checked={backend === "deterministic_only"}
              disabled={readOnly || busy}
              className={`tts-provider-card ${backend === "deterministic_only" ? "selected" : ""}`}
              onClick={() => {
                if (backend !== "deterministic_only") {
                  void applyPatch(
                    { gatekeeper_backend: "deterministic_only" },
                    t("守门员已切换为纯本地规则", "Gatekeeper switched to local rules"),
                  );
                }
              }}
            >
              <div className="row between" style={{ gap: 6, width: "100%" }}>
                <strong className="arch-card-title">{t("纯本地规则", "Local rules only")}</strong>
                <span className={`voice-tag ${backend === "deterministic_only" ? "accent" : ""}`}>{t("离线", "Offline")}</span>
              </div>
              <div className="arch-card-desc">{t("零费用", "Free")}</div>
              <div className="tts-provider-foot">
                <StatusDot tone="ok" />
                <span>{t("本地规则", "Local rules")}</span>
              </div>
            </button>
          </div>

          {/* Collapsed-by-default Advanced Gatekeeper: Gemini Native Audio + Window + Timeout */}
          <div className="tts-advanced-fold">
            <button
              type="button"
              className="tts-advanced-toggle"
              aria-expanded={advancedOpen}
              onClick={() => setAdvancedOpen((v) => !v)}
            >
              <span>{t("进阶设置", "Advanced settings")}</span>
              <span className="text-xs muted mono">
                {backend === "gemini_audio" ? t("Gemini 原生音频", "Gemini native audio") : fmt("{0}s 窗 · {1}ms", "{0}s window · {1}ms", windowDraft, timeoutDraft)}
              </span>
            </button>

            {advancedOpen && (
              <div className="tts-advanced-body stack" style={{ gap: 12 }}>
                <button
                  type="button"
                  role="radio"
                  aria-checked={backend === "gemini_audio"}
                  disabled={readOnly || busy}
                  className={`tts-provider-card ${backend === "gemini_audio" ? "selected" : ""}`}
                  style={{ width: "100%" }}
                  onClick={() => {
                    if (backend !== "gemini_audio") {
                      const nextModel = omni?.gemini_key_configured
                        ? "gemini-2.5-flash"
                        : "google/gemini-3.8-flash";
                      void applyPatch(
                        { gatekeeper_backend: "gemini_audio", gatekeeper_model: nextModel },
                        t("守门员已切换为 Gemini 原生音频", "Gatekeeper switched to Gemini native audio"),
                      );
                    }
                  }}
                >
                  <div className="row between" style={{ gap: 6, width: "100%" }}>
                    <strong className="arch-card-title">{t("Gemini 原生音频", "Gemini native audio")}</strong>
                    <span className={`voice-tag ${backend === "gemini_audio" ? "accent" : ""}`}>{t("付费 API", "Paid API")}</span>
                  </div>
                  <div className="arch-card-desc">{t("直传音频判断语气与远近", "Send audio directly to assess tone and distance")}</div>
                  <div className="tts-provider-foot">
                    <StatusDot tone={geminiOrOpenRouterReady ? "ok" : "warn"} />
                    <span>
                      {omni?.gemini_key_configured
                        ? `Gemini Key (${omni.gemini_key_masked})`
                        : omni?.openrouter_configured
                          ? `OpenRouter Key (${omni.openrouter_key_masked})`
                          : t("未配置 Key", "Key not configured")}
                    </span>
                  </div>
                </button>

                <div className="form-grid-2">
                  <div className="field">
                    <span className="field-label">{t("守门员模型 ID", "Gatekeeper model ID")}</span>
                    <input
                      type="text"
                      disabled={readOnly || busy}
                      value={modelDraft}
                      onChange={(e) => setModelDraft(e.target.value)}
                      onBlur={() => {
                        if (modelDraft.trim() && modelDraft.trim() !== snap?.model) {
                          void applyPatch({ gatekeeper_model: modelDraft.trim() }, t("已更新守门员模型", "Gatekeeper model updated"));
                        }
                      }}
                      placeholder="deepseek-chat / google/gemini-3.8-flash"
                    />
                  </div>
                  <div className="field">
                    <span className="field-label">{t("直连 Gemini API Key（可选，留空复用 OpenRouter）", "Direct Gemini API key (optional, leave blank to use OpenRouter)")}</span>
                    <div className="row" style={{ gap: 6 }}>
                      <input
                        type="password"
                        disabled={readOnly || busy}
                        value={geminiKeyDraft}
                        onChange={(e) => setGeminiKeyDraft(e.target.value)}
                        placeholder={omni?.gemini_key_masked ? fmt("已保存 {0}", "Saved {0}", omni.gemini_key_masked) : "AIza..."}
                      />
                      <button
                        type="button"
                        className="btn btn-sm btn-subtle"
                        disabled={readOnly || busy || !geminiKeyDraft.trim()}
                        onClick={() => {
                          const k = geminiKeyDraft.trim();
                          setGeminiKeyDraft("");
                          void applyPatch({ gemini_api_key: k }, t("已安全保存 Gemini Key (0600)", "Gemini key saved securely (0600)"));
                        }}
                      >{t("保存", "Save")}</button>
                    </div>
                  </div>
                </div>

                <div className="form-grid-2">
                  <div className="field" style={{ gap: 4 }}>
                    <div className="row between">
                      <span className="field-label">{t("滑动环境旁白窗", "Rolling ambient speech window")}</span>
                      <span className="text-xs mono">{windowDraft}{t(" 秒", " seconds")}</span>
                    </div>
                    <input
                      type="range"
                      min={20}
                      max={60}
                      step={5}
                      disabled={readOnly || busy}
                      value={windowDraft}
                      onChange={(e) => setWindowDraft(Number(e.target.value))}
                      onMouseUp={() => void applyPatch({ gatekeeper_window_secs: windowDraft })}
                      onTouchEnd={() => void applyPatch({ gatekeeper_window_secs: windowDraft })}
                    />
                  </div>
                  <div className="field" style={{ gap: 4 }}>
                    <div className="row between">
                      <span className="field-label">{t("超时安全兜底", "Safe fallback on timeout")}</span>
                      <span className="text-xs mono">{timeoutDraft} ms</span>
                    </div>
                    <input
                      type="range"
                      min={800}
                      max={6000}
                      step={200}
                      disabled={readOnly || busy}
                      value={timeoutDraft}
                      onChange={(e) => setTimeoutDraft(Number(e.target.value))}
                      onMouseUp={() => void applyPatch({ gatekeeper_timeout_ms: timeoutDraft })}
                      onTouchEnd={() => void applyPatch({ gatekeeper_timeout_ms: timeoutDraft })}
                    />
                  </div>
                </div>
              </div>
            )}
          </div>
        </>
      )}

      {/* BENI-29 Pending Utterance Mailbox Controls */}
      <div className="gk-mailbox-box">
        <div className="row between" style={{ gap: 8, flexWrap: "wrap" }}>
          <strong className="text-sm">{t("指令合并信箱", "Command mailbox")}</strong>
          <span className="text-xs muted mono">
            {mb?.online === false
              ? t("DSH 离线", "DSH offline")
              : fmt("待合并 {0} · 已合并 {1} · 过期 {2} · 打断 {3}", "Pending: {0} · Merged: {1} · Expired: {2} · Interrupted: {3}", mb?.pendingCount ?? 0, mb?.stats?.coalescedUtterances ?? 0, mb?.stats?.droppedExpired ?? 0, mb?.stats?.preemptions ?? 0)}
          </span>
        </div>

        <div className="vp-controls-grid">
          <div className="field" style={{ gap: 5 }}>
            <div className="row between" style={{ gap: 6, flexWrap: "wrap" }}>
              <span className="field-label">{t("过期丢弃 (TTL)", "Discard after (TTL)")}</span>
              <div className="row" style={{ gap: 4 }}>
                <span className="text-xs mono" style={{ fontWeight: 700, color: "var(--accent)" }}>
                  {ttlDraft}s
                </span>
                {[15, 35, 60].map((v) => (
                  <button
                    key={v}
                    type="button"
                    disabled={readOnly || busy}
                    className={`option-pill compact-pill ${ttlDraft === v ? "selected" : ""}`}
                    onClick={() => {
                      setTtlDraft(v);
                      void applyPatch({ mailbox_ttl_secs: v }, fmt("信箱过期阈值已设为 {0} 秒", "Mailbox expiry set to {0} seconds", v));
                    }}
                  >
                    {v === 35 ? t("35s 推荐", "35s recommended") : `${v}s`}
                  </button>
                ))}
              </div>
            </div>
            <input
              type="range"
              aria-label={t("信箱指令过期时间", "Command expiry time")}
              min={5}
              max={120}
              step={5}
              disabled={readOnly || busy}
              value={ttlDraft}
              onChange={(e) => setTtlDraft(Number(e.target.value))}
              onMouseUp={() => void applyPatch({ mailbox_ttl_secs: ttlDraft })}
              onTouchEnd={() => void applyPatch({ mailbox_ttl_secs: ttlDraft })}
            />
          </div>

          <div className="field" style={{ gap: 5 }}>
            <div className="row between" style={{ gap: 6, flexWrap: "wrap" }}>
              <span className="field-label">{t("连说合并窗", "Merge consecutive utterances")}</span>
              <div className="row" style={{ gap: 4 }}>
                <span className="text-xs mono" style={{ fontWeight: 700, color: "var(--accent)" }}>
                  {coalesceDraft === 0 ? t("关闭", "Off") : `${coalesceDraft}ms`}
                </span>
                {[0, 400, 800].map((v) => (
                  <button
                    key={v}
                    type="button"
                    disabled={readOnly || busy}
                    className={`option-pill compact-pill ${coalesceDraft === v ? "selected" : ""}`}
                    onClick={() => {
                      setCoalesceDraft(v);
                      void applyPatch(
                        { mailbox_idle_coalesce_ms: v },
                        v === 0 ? t("已关闭空闲连说防抖", "Idle utterance grouping disabled") : fmt("连说合并窗已设为 {0}ms", "Utterance grouping window set to {0}ms", v),
                      );
                    }}
                  >
                    {v === 0 ? t("关闭", "Off") : v === 400 ? "400ms" : "800ms"}
                  </button>
                ))}
              </div>
            </div>
            <input
              type="range"
              aria-label={t("空闲连说合并防抖毫秒数", "Idle utterance grouping delay in milliseconds")}
              min={0}
              max={1500}
              step={50}
              disabled={readOnly || busy}
              value={coalesceDraft}
              onChange={(e) => setCoalesceDraft(Number(e.target.value))}
              onMouseUp={() => void applyPatch({ mailbox_idle_coalesce_ms: coalesceDraft })}
              onTouchEnd={() => void applyPatch({ mailbox_idle_coalesce_ms: coalesceDraft })}
            />
          </div>
        </div>
      </div>

      {/* Recent Gatekeeper Decisions Live Feed */}
      <div className="gk-feed">
        <div className="row between" style={{ gap: 8 }}>
          <span className="field-label">{t("近期判定", "Recent decisions")}</span>
          {recent.length > 0 && !readOnly && (
            <button
              type="button"
              className="btn btn-sm btn-ghost"
              disabled={busy}
              onClick={() => void handleClearLog()}
            >{t("清空", "Clear")}</button>
          )}
        </div>
        {recent.length === 0 ? (
          <div className="text-xs muted" style={{ padding: "6px 0" }}>{t("暂无记录。", "No history yet.")}</div>
        ) : (
          <div className="gk-feed-list">
            {recent.map((item) => {
              const meta = ACTION_META[item.action] ?? { label: item.action, cls: "ignored" };
              return (
                <div key={item.id} className="gk-feed-row">
                  <span className={`gk-badge ${meta.cls}`}>{meta.label}</span>
                  {item.speaker && <span className="gk-speaker">{item.speaker}</span>}
                  <span className="gk-utterance" title={item.utterance}>
                    「{item.utterance}」
                  </span>
                  <span className="gk-meta mono muted">
                    {item.tone} · {item.latency_ms}ms{item.fast_track ? " ⚡" : ""}
                    {item.reason ? ` · ${item.reason}` : ""} · {formatAgeShort(item.ts_ms)}
                  </span>
                </div>
              );
            })}
          </div>
        )}
      </div>
    </div>
  );
};
