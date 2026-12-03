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
  IGNORE: { label: "已过滤旁白", cls: "ignored" },
  BACKCHANNEL: { label: "附和继续", cls: "backchannel" },
  DISPATCH: { label: "正常派发", cls: "dispatch" },
  INTERRUPT_AND_DISPATCH: { label: "打断覆盖", cls: "preempt" },
};

function formatAgeShort(tsMs: number): string {
  const diff = Math.max(0, Math.round((Date.now() - tsMs) / 1000));
  if (diff < 5) return "刚刚";
  if (diff < 60) return `${diff}秒前`;
  const m = Math.floor(diff / 60);
  return `${m}分钟前`;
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
      notify(`加载听觉守门员状态失败: ${(e as Error).message}`);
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
      notify(`更新听觉守门员 / 信箱失败: ${(e as Error).message}`);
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
      notify("已清空听觉守门员近期判定记录");
    } catch (e) {
      notify(`清空记录失败: ${(e as Error).message}`);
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
          <strong>听觉守门员与指令合并</strong>
        </div>
        <div className="row" style={{ gap: 6 }}>
          {counters && (
            <span className="text-xs muted mono">
              滤旁白 {counters.ignored} · 附和 {counters.backchannel} · 派发 {counters.dispatched + counters.interrupted}
            </span>
          )}
          <button
            type="button"
            className="btn btn-sm btn-ghost"
            disabled={loading}
            onClick={() => void refresh()}
            title="刷新守门员与信箱实时状态"
          >
            <Icon name="refresh" size={12} />
          </button>
        </div>
      </div>

      {/* Master Toggle */}
      <div className="row between" style={{ gap: 10, flexWrap: "wrap" }}>
        <div className="stack" style={{ gap: 2 }}>
          <span className="field-label">听觉守门员</span>
          <span className="text-xs muted">过滤旁白闲聊，不污染主脑对话。</span>
        </div>
        <Toggle
          on={enabled}
          disabled={readOnly || busy}
          onToggle={() => {
            const next = !enabled;
            void applyPatch(
              { gatekeeper_enabled: next },
              next ? "已开启听觉守门员" : "已关闭听觉守门员",
            );
          }}
          label={enabled ? "已开启" : "已关闭"}
        />
      </div>

      {/* Backend Cards */}
      {enabled && (
        <>
          <div className="tts-provider-grid" role="radiogroup" aria-label="听觉守门员后端">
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
                    "守门员已切换为 DeepSeek",
                  );
                }
              }}
            >
              <div className="row between" style={{ gap: 6, width: "100%" }}>
                <strong className="arch-card-title">DeepSeek</strong>
                <span className={`voice-tag ${backend === "deepseek" ? "accent" : ""}`}>
                  默认
                </span>
              </div>
              <div className="arch-card-desc">付费 API</div>
              <div className="tts-provider-foot">
                <StatusDot tone={deepseekReady ? "ok" : "warn"} />
                <span>{deepseekReady ? "已就绪" : "待配置 Key"}</span>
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
                    "守门员已切换为纯本地规则",
                  );
                }
              }}
            >
              <div className="row between" style={{ gap: 6, width: "100%" }}>
                <strong className="arch-card-title">纯本地规则</strong>
                <span className={`voice-tag ${backend === "deterministic_only" ? "accent" : ""}`}>
                  离线
                </span>
              </div>
              <div className="arch-card-desc">零费用</div>
              <div className="tts-provider-foot">
                <StatusDot tone="ok" />
                <span>本地规则</span>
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
              <span>进阶设置</span>
              <span className="text-xs muted mono">
                {backend === "gemini_audio" ? "Gemini 原生音频" : `${windowDraft}s 窗 · ${timeoutDraft}ms`}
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
                        "守门员已切换为 Gemini 原生音频",
                      );
                    }
                  }}
                >
                  <div className="row between" style={{ gap: 6, width: "100%" }}>
                    <strong className="arch-card-title">Gemini 原生音频</strong>
                    <span className={`voice-tag ${backend === "gemini_audio" ? "accent" : ""}`}>
                      付费 API
                    </span>
                  </div>
                  <div className="arch-card-desc">直传音频判断语气与远近</div>
                  <div className="tts-provider-foot">
                    <StatusDot tone={geminiOrOpenRouterReady ? "ok" : "warn"} />
                    <span>
                      {omni?.gemini_key_configured
                        ? `Gemini Key (${omni.gemini_key_masked})`
                        : omni?.openrouter_configured
                          ? `OpenRouter Key (${omni.openrouter_key_masked})`
                          : "未配置 Key"}
                    </span>
                  </div>
                </button>

                <div className="form-grid-2">
                  <div className="field">
                    <span className="field-label">守门员模型 ID</span>
                    <input
                      type="text"
                      disabled={readOnly || busy}
                      value={modelDraft}
                      onChange={(e) => setModelDraft(e.target.value)}
                      onBlur={() => {
                        if (modelDraft.trim() && modelDraft.trim() !== snap?.model) {
                          void applyPatch({ gatekeeper_model: modelDraft.trim() }, "已更新守门员模型");
                        }
                      }}
                      placeholder="deepseek-chat / google/gemini-3.8-flash"
                    />
                  </div>
                  <div className="field">
                    <span className="field-label">
                      直连 Gemini API Key（可选，留空复用 OpenRouter）
                    </span>
                    <div className="row" style={{ gap: 6 }}>
                      <input
                        type="password"
                        disabled={readOnly || busy}
                        value={geminiKeyDraft}
                        onChange={(e) => setGeminiKeyDraft(e.target.value)}
                        placeholder={omni?.gemini_key_masked ? `已保存 ${omni.gemini_key_masked}` : "AIza..."}
                      />
                      <button
                        type="button"
                        className="btn btn-sm btn-subtle"
                        disabled={readOnly || busy || !geminiKeyDraft.trim()}
                        onClick={() => {
                          const k = geminiKeyDraft.trim();
                          setGeminiKeyDraft("");
                          void applyPatch({ gemini_api_key: k }, "已安全保存 Gemini Key (0600)");
                        }}
                      >
                        保存
                      </button>
                    </div>
                  </div>
                </div>

                <div className="form-grid-2">
                  <div className="field" style={{ gap: 4 }}>
                    <div className="row between">
                      <span className="field-label">滑动环境旁白窗</span>
                      <span className="text-xs mono">{windowDraft} 秒</span>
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
                      <span className="field-label">超时安全兜底</span>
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
          <strong className="text-sm">指令合并信箱</strong>
          <span className="text-xs muted mono">
            {mb?.online === false
              ? "DSH 离线"
              : `待合并 ${mb?.pendingCount ?? 0} · 已合并 ${mb?.stats?.coalescedUtterances ?? 0} · 过期 ${mb?.stats?.droppedExpired ?? 0} · 打断 ${mb?.stats?.preemptions ?? 0}`}
          </span>
        </div>

        <div className="vp-controls-grid">
          <div className="field" style={{ gap: 5 }}>
            <div className="row between" style={{ gap: 6, flexWrap: "wrap" }}>
              <span className="field-label">过期丢弃 (TTL)</span>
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
                      void applyPatch({ mailbox_ttl_secs: v }, `信箱过期阈值已设为 ${v} 秒`);
                    }}
                  >
                    {v === 35 ? "35s 推荐" : `${v}s`}
                  </button>
                ))}
              </div>
            </div>
            <input
              type="range"
              aria-label="信箱指令过期时间"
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
              <span className="field-label">连说合并窗</span>
              <div className="row" style={{ gap: 4 }}>
                <span className="text-xs mono" style={{ fontWeight: 700, color: "var(--accent)" }}>
                  {coalesceDraft === 0 ? "关闭" : `${coalesceDraft}ms`}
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
                        v === 0 ? "已关闭空闲连说防抖" : `连说合并窗已设为 ${v}ms`,
                      );
                    }}
                  >
                    {v === 0 ? "关闭" : v === 400 ? "400ms" : "800ms"}
                  </button>
                ))}
              </div>
            </div>
            <input
              type="range"
              aria-label="空闲连说合并防抖毫秒数"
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
          <span className="field-label">近期判定</span>
          {recent.length > 0 && !readOnly && (
            <button
              type="button"
              className="btn btn-sm btn-ghost"
              disabled={busy}
              onClick={() => void handleClearLog()}
            >
              清空
            </button>
          )}
        </div>
        {recent.length === 0 ? (
          <div className="text-xs muted" style={{ padding: "6px 0" }}>
            暂无记录。
          </div>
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
