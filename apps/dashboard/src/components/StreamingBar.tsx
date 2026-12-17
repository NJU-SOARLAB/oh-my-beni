import React, { useEffect, useState } from "react";
import {
  chatStreaming,
  getStreamingModels,
  getStreamingStatus,
  resumeStreamingTask,
  startStreamingTask,
  stopStreamingTask,
  updateStreamingConfig,
  type StreamingConfig,
  type StreamingModelOption,
  type StreamingPhase,
  type StreamingReasoningEffort,
  type StreamingStatusSnapshot,
  type UiRole,
} from "../api";
import { t } from "../i18n";
import { StatusDot, type Tone } from "./ui";

function phaseMeta(phase: StreamingPhase, hz: number): { label: string; tone: Tone } {
  switch (phase) {
    case "running":
      return {
        label: hz > 0 ? `${t("流式中", "Streaming")} · ${hz.toFixed(1)} Hz` : t("流式中", "Streaming"),
        tone: "ok",
      };
    case "watching":
      return { label: t("流式监控", "Watching"), tone: "info" };
    case "soft_paused":
      return { label: t("软暂停", "Soft paused"), tone: "warn" };
    case "yielded":
      return { label: t("已让权", "Yielded"), tone: "warn" };
    case "asking":
      return { label: t("等待确认", "Asking"), tone: "warn" };
    default:
      return { label: t("流式待命", "Stream idle"), tone: "neutral" };
  }
}

interface StreamingBarProps {
  status: StreamingStatusSnapshot;
  role: UiRole;
  onStatusChange: (next: StreamingStatusSnapshot) => void;
  onOpenSettings: () => void;
  onOpenMonitor?: () => void;
  notify: (msg: string) => void;
}

export const StreamingBar: React.FC<StreamingBarProps> = ({
  status,
  role,
  onStatusChange,
  onOpenSettings,
  onOpenMonitor,
  notify,
}) => {
  const [goalInput, setGoalInput] = useState("");
  const [tellInput, setTellInput] = useState("");
  const [busy, setBusy] = useState(false);
  const [expanded, setExpanded] = useState(false);

  const canControl = role === "debug" || role === "guardian";
  const isIdle = status.phase === "idle" || status.phase === "watching";
  const meta = phaseMeta(status.phase, status.stats.live_hz);

  const handleStart = async (mode: "continuous" | "once") => {
    const goal = goalInput.trim() || (mode === "once" ? t("观察当前画面并给出一步最合适的动作", "Inspect the frame and take one best action") : "");
    if (!goal) return;
    setBusy(true);
    try {
      const next = await startStreamingTask(goal, mode, undefined, role);
      onStatusChange(next);
      if (mode === "continuous") setGoalInput("");
    } catch (err) {
      notify(t("启动流式任务失败：", "Failed to start streaming task: ") + String(err instanceof Error ? err.message : err));
    } finally {
      setBusy(false);
    }
  };

  const handleStop = async () => {
    setBusy(true);
    try {
      const next = await stopStreamingTask(t("用户在界面停止", "Stopped from UI"));
      onStatusChange(next);
    } catch (err) {
      notify(t("停止流式任务失败：", "Failed to stop streaming task: ") + String(err instanceof Error ? err.message : err));
    } finally {
      setBusy(false);
    }
  };

  const handleResume = async () => {
    setBusy(true);
    try {
      const next = await resumeStreamingTask(role);
      onStatusChange(next);
    } catch (err) {
      notify(t("继续流式任务失败：", "Failed to resume streaming task: ") + String(err instanceof Error ? err.message : err));
    } finally {
      setBusy(false);
    }
  };

  const handleTell = async (replaceGoal: boolean) => {
    const msg = tellInput.trim();
    if (!msg) return;
    setBusy(true);
    try {
      const next = await chatStreaming(msg, { replace_goal: replaceGoal, role });
      onStatusChange(next);
      setTellInput("");
    } catch (err) {
      notify(t("发送消息失败：", "Failed to send message: ") + String(err instanceof Error ? err.message : err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="stream-bar" role="region" aria-label={t("流式视觉控制条", "Streaming vision control bar")}>
      <div className="stream-bar-main">
        <span className="stream-phase-badge">
          <StatusDot tone={meta.tone} />
          <strong>{meta.label}</strong>
        </span>

        {isIdle ? (
          <form
            className="stream-inline-form"
            onSubmit={(e) => {
              e.preventDefault();
              const msg = goalInput.trim();
              if (!msg) return;
              setBusy(true);
              void chatStreaming(msg, { role })
                .then((next) => {
                  onStatusChange(next);
                  setGoalInput("");
                })
                .catch((err) => notify(t("发送消息失败：", "Failed to send message: ") + String(err instanceof Error ? err.message : err)))
                .finally(() => setBusy(false));
            }}
          >
            <input
              type="text"
              className="stream-input"
              value={goalInput}
              disabled={busy || !canControl}
              onChange={(e) => setGoalInput(e.target.value)}
              placeholder={t("直接和 Beni 对话或输入任务（如：找到红杯子并靠近），回车发送…", "Chat directly with Beni or enter a goal…")}
            />
            <button type="submit" className="stream-btn primary" disabled={busy || !canControl || !goalInput.trim()}>
              {t("发送", "Send")}
            </button>
            <button
              type="button"
              className="stream-btn"
              disabled={busy || !canControl}
              onClick={() => void handleStart("once")}
              title={t("执行单步视觉观察与动作", "Run one visual-motor tick")}
            >
              {t("自主观察", "Observe")}
            </button>
          </form>
        ) : (
          <div className="stream-active-summary">
            <span className="stream-goal-text" title={status.goal ?? ""}>
              {status.goal}
            </span>
            <span className="stream-meta-chip mono" title={t("已派发帧数与在途并发", "Dispatched frames and in-flight requests")}>
              {t("帧", "F")}{status.stats.ticks_dispatched} · {status.inflight}/{status.config.pipeline_depth}
              {(status.stats.p50_ttft_ms || status.stats.last.ttft_ms) > 0
                ? ` · ${status.stats.p50_ttft_ms || status.stats.last.ttft_ms}ms`
                : ""}
            </span>
            {status.last_command && (
              <code className="stream-cmd-chip" title={t("最近一条流式指令", "Last streaming command")}>
                {status.last_command}
              </code>
            )}
            {status.phase === "asking" && status.pending_question && (
              <span className="stream-question-chip">{status.pending_question}</span>
            )}
            {status.phase === "yielded" && status.yield_source && (
              <span className="stream-meta-chip">{status.yield_source}</span>
            )}
            {(status.phase === "yielded" || status.phase === "soft_paused") && (
              <button type="button" className="stream-btn primary" disabled={busy || !canControl} onClick={() => void handleResume()}>
                {t("继续", "Resume")}
              </button>
            )}
            <button type="button" className="stream-btn danger" disabled={busy} onClick={() => void handleStop()}>
              {t("停止", "Stop")}
            </button>
          </div>
        )}

        <div className="stream-bar-right">
          {status.last_error && (
            <span className="stream-err-chip" title={status.last_error}>
              {status.last_error}
            </span>
          )}
          {onOpenMonitor && (
            <button
              type="button"
              className="stream-btn"
              onClick={onOpenMonitor}
              title={t("打开独立流式监控面板（与 Agent 并行）", "Open full streaming monitor view")}
            >
              {t("监控面板", "Monitor")}
            </button>
          )}
          <button
            type="button"
            className="stream-btn ghost mono"
            onClick={onOpenSettings}
            title={t("配置流式模型与参数", "Configure streaming model and parameters")}
          >
            {status.config.model} · {status.config.reasoning_effort}
          </button>
          <button
            type="button"
            className="stream-btn ghost"
            aria-expanded={expanded}
            onClick={() => setExpanded((v) => !v)}
          >
            {expanded ? t("收起", "Hide") : t("通信/耗时", "Log & stats")}
          </button>
        </div>
      </div>

      {expanded && (
        <div className="stream-bar-drawer">
          <div className="stream-stats-row mono">
            <span>{t("在途", "Inflight")}: {status.inflight}/{status.config.pipeline_depth}</span>
            <span>{t("TTFT p50", "TTFT p50")}: {status.stats.p50_ttft_ms}ms</span>
            <span>{t("Tick p50", "Tick p50")}: {status.stats.p50_tick_ms}ms</span>
            <span>{t("指令", "Cmds")}: {status.stats.commands_executed}</span>
            <span>{t("丢弃(旧)", "Stale")}: {status.stats.dropped_stale_req + status.stats.dropped_stale_epoch}</span>
            <span>{t("TTL", "TTL")}: {status.config.lease_ttl_ms}ms</span>
            <span>{t("租约", "Lease")}: {status.lease_active ? t("活跃", "active") : t("空闲", "idle")}</span>
          </div>

          {!isIdle && canControl && (
            <form
              className="stream-inline-form"
              onSubmit={(e) => {
                e.preventDefault();
                void handleTell(false);
              }}
            >
              <input
                type="text"
                className="stream-input"
                value={tellInput}
                disabled={busy}
                onChange={(e) => setTellInput(e.target.value)}
                placeholder={
                  status.phase === "asking"
                    ? t("回复流式子环的提问…", "Answer the streaming agent's question…")
                    : t("向流式子环补充提示或改向…", "Send live guidance to the streaming agent…")
                }
              />
              <button type="submit" className="stream-btn primary" disabled={busy || !tellInput.trim()}>
                {status.phase === "asking" ? t("回复", "Reply") : t("补充", "Tell")}
              </button>
              <button
                type="button"
                className="stream-btn"
                disabled={busy || !tellInput.trim()}
                onClick={() => void handleTell(true)}
              >
                {t("替换目标", "Replace goal")}
              </button>
            </form>
          )}

          <div className="stream-msg-list">
            {status.messages.length === 0 ? (
              <div className="stream-msg-empty">{t("暂无 DSH ↔ 流式子环通信记录", "No DSH ↔ streaming agent messages yet")}</div>
            ) : (
              status.messages.slice(-8).map((m, idx) => (
                <div key={`${m.ts_ms}-${idx}`} className="stream-msg-row">
                  <span className="stream-msg-route mono">{m.from}→{m.to}</span>
                  <span className="stream-msg-kind mono">{m.kind}</span>
                  <span className="stream-msg-text">{m.text}</span>
                </div>
              ))
            )}
          </div>
        </div>
      )}
    </div>
  );
};

interface StreamingSettingsCardProps {
  role: UiRole;
  streaming: StreamingStatusSnapshot | null;
  onStreamingChange: (next: StreamingStatusSnapshot) => void;
  notify: (msg: string) => void;
}

export const StreamingSettingsCard: React.FC<StreamingSettingsCardProps> = ({
  role,
  streaming,
  onStreamingChange,
  notify,
}) => {
  const [models, setModels] = useState<StreamingModelOption[]>([]);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    let cancelled = false;
    if (!streaming) {
      void getStreamingStatus()
        .then((s) => {
          if (!cancelled) onStreamingChange(s);
        })
        .catch(() => {});
    }
    void getStreamingModels()
      .then((list) => {
        if (!cancelled) setModels(list);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [streaming, onStreamingChange]);

  const cfg: StreamingConfig = streaming?.config ?? {
    enabled: false,
    provider: "deepseek-official",
    model: "deepseek-flash",
    reasoning_effort: "none",
    pipeline_depth: 2,
    target_tick_ms: 440,
    lease_ttl_ms: 1200,
    ramp_down_ms: 250,
    speed_scale: 0.65,
    dual_frame: false,
    max_frame_age_ms: 1500,
    continuous_watch: true,
    watch_tick_ms: 2500,
  };

  const canEdit = role === "debug" || role === "guardian";

  const patchCfg = async (patch: Partial<StreamingConfig>) => {
    setSaving(true);
    try {
      const next = await updateStreamingConfig(patch, role);
      onStreamingChange(next);
    } catch (err) {
      notify(t("保存流式配置失败：", "Failed to save streaming config: ") + String(err instanceof Error ? err.message : err));
    } finally {
      setSaving(false);
    }
  };

  const currentModelKey = `${cfg.provider}::${cfg.model}`;
  const hasCurrentInList = models.some((m) => `${m.provider}::${m.model}` === currentModelKey);

  return (
    <div className="stream-settings-card">
      <div className="stream-settings-head">
        <div>
          <strong>{t("流式视觉-运动模式（实验性）", "Streaming vision-motor mode (beta)")}</strong>
          <div className="text-xs muted">
            {t(
              "在 beni-daemon 内运行低延迟并发视觉子环，默认关闭。由主脑 DSH 统一在完成/受阻/提问时开口；语音停词仅原地停止不锁死。",
              "Runs a low-latency overlapped vision-motor sub-loop inside beni-daemon (off by default). DSH speaks on done/ask/fail; voice stops halt in place without locking.",
            )}
          </div>
        </div>
        <label className="stream-toggle-label">
          <input
            type="checkbox"
            checked={cfg.enabled}
            disabled={saving || !canEdit}
            onChange={(e) => void patchCfg({ enabled: e.target.checked })}
          />
          <span>{cfg.enabled ? t("已开启", "On") : t("已关闭", "Off")}</span>
        </label>
      </div>

      <div className="form-grid-2" style={{ marginTop: 10 }}>
        <div className="field">
          <span className="field-label">{t("流式子环模型", "Streaming model")}</span>
          <select
            value={currentModelKey}
            disabled={saving || !canEdit}
            onChange={(e) => {
              const [provider, model] = e.target.value.split("::");
              if (provider && model) void patchCfg({ provider, model });
            }}
          >
            {!hasCurrentInList && (
              <option value={currentModelKey}>
                {cfg.provider} / {cfg.model}
              </option>
            )}
            {models.map((m) => (
              <option key={`${m.provider}::${m.model}`} value={`${m.provider}::${m.model}`}>
                {m.label}{!m.available && m.hint ? ` (${m.hint})` : ""}
              </option>
            ))}
          </select>
        </div>

        <div className="field">
          <span className="field-label">{t("思考深度", "Reasoning effort")}</span>
          <select
            value={cfg.reasoning_effort}
            disabled={saving || !canEdit}
            onChange={(e) => void patchCfg({ reasoning_effort: e.target.value as StreamingReasoningEffort })}
          >
            <option value="none">none ({t("默认·最快", "default · fastest")})</option>
            <option value="minimal">minimal</option>
            <option value="low">low ({t("较慢", "slower")})</option>
            <option value="medium">medium ({t("最慢", "slowest")})</option>
          </select>
        </div>

        <div className="field">
          <span className="field-label">{t("并发深度 (1–3)", "Pipeline depth (1–3)")}</span>
          <input
            type="number"
            min={1}
            max={3}
            value={cfg.pipeline_depth}
            disabled={saving || !canEdit}
            onChange={(e) => void patchCfg({ pipeline_depth: Number(e.target.value) || 2 })}
          />
        </div>

        <div className="field">
          <span className="field-label">{t("派发节拍 (ms)", "Target tick (ms)")}</span>
          <input
            type="number"
            min={120}
            max={3000}
            step={20}
            value={cfg.target_tick_ms}
            disabled={saving || !canEdit}
            onChange={(e) => void patchCfg({ target_tick_ms: Number(e.target.value) || 440 })}
          />
        </div>

        <div className="field">
          <span className="field-label">{t("速度租约 TTL (ms)", "Velocity lease TTL (ms)")}</span>
          <input
            type="number"
            min={300}
            max={3000}
            step={100}
            value={cfg.lease_ttl_ms}
            disabled={saving || !canEdit}
            onChange={(e) => void patchCfg({ lease_ttl_ms: Number(e.target.value) || 1200 })}
          />
        </div>

        <div className="field">
          <span className="field-label">{t("速度比例 (0.2–1.0)", "Speed scale (0.2–1.0)")}</span>
          <input
            type="number"
            min={0.2}
            max={1.0}
            step={0.05}
            value={cfg.speed_scale}
            disabled={saving || !canEdit}
            onChange={(e) => void patchCfg({ speed_scale: Number(e.target.value) || 0.65 })}
          />
        </div>
      </div>

      <label className="stream-dual-check">
        <input
          type="checkbox"
          checked={cfg.dual_frame}
          disabled={saving || !canEdit}
          onChange={(e) => void patchCfg({ dual_frame: e.target.checked })}
        />
        <span>{t("双帧输入（同时附带上一帧与最新帧以增强运动感）", "Dual-frame input (attach previous + latest frame for motion cues)")}</span>
      </label>
    </div>
  );
};
