import React, { useEffect, useState } from "react";
import {
  getStreamingModels,
  getStreamingStatus,
  updateStreamingConfig,
  type ChangeGateSensitivity,
  type StreamingConfig,
  type StreamingControlMode,
  type StreamingModelOption,
  type StreamingReasoningEffort,
  type StreamingStatusSnapshot,
  type UiRole,
} from "../api";
import { t } from "../i18n";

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
    control_mode: "global",
    change_gate_enabled: true,
    change_gate_sensitivity: "medium",
    change_gate_heartbeat_ms: 20000,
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
          <strong>{t("流式模式（实验性）", "Streaming mode (beta)")}</strong>
          <div className="text-xs muted">
            {t(
              "开启后，流式模式原地接管 Agent 页面与主页的 Agent 控制台，原 Agent 暂停响应。你可以直接说话或输入与 Beni 对话、下达任务，Beni 会持续观察画面并记住上下文。语音说「停」只会原地停止运动，不会锁死机器人。默认关闭。",
              "When on, streaming mode takes over the Agent page and the home Agent console in place, and the regular Agent is paused. Speak or type to chat with Beni or give a goal while Beni keeps watching the camera and remembers context. Saying \"stop\" halts motion in place without locking the robot. Off by default.",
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
          <span className="field-label">{t("流式模型", "Streaming model")}</span>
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
          <span className="field-label">{t("输出控制模式", "Output control mode")}</span>
          <select
            value={cfg.control_mode ?? "global"}
            disabled={saving || !canEdit}
            onChange={(e) => void patchCfg({ control_mode: e.target.value as StreamingControlMode })}
          >
            <option value="global">{t("全局坐标优先（推荐）", "Global odom (recommended)")}</option>
            <option value="local">{t("局部速度（仅 d）", "Local velocity (d only)")}</option>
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
          <span className="field-label">{t("任务节拍 (ms)", "Task tick (ms)")}</span>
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
          <span className="field-label">{t("监控间隔 (ms)", "Watch interval (ms)")}</span>
          <input
            type="number"
            min={1000}
            max={15000}
            step={500}
            value={cfg.watch_tick_ms ?? 2500}
            disabled={saving || !canEdit || !(cfg.continuous_watch ?? true)}
            onChange={(e) => void patchCfg({ watch_tick_ms: Number(e.target.value) || 2500 })}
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
        <div className="field">
          <span className="field-label">{t("变化门控灵敏度", "Change gate sensitivity")}</span>
          <select
            value={cfg.change_gate_sensitivity ?? "medium"}
            disabled={saving || !canEdit || !(cfg.change_gate_enabled ?? true)}
            onChange={(e) => void patchCfg({ change_gate_sensitivity: e.target.value as ChangeGateSensitivity })}
          >
            <option value="low">{t("低（更省流，忽略轻微晃动）", "Low (fewer uploads, ignores mild motion)")}</option>
            <option value="medium">{t("中（默认推荐）", "Medium (recommended)")}</option>
            <option value="high">{t("高（对细微变化更敏感）", "High (more sensitive)")}</option>
          </select>
        </div>

        <div className="field">
          <span className="field-label">{t("静默保活心跳", "Idle keepalive heartbeat")}</span>
          <select
            value={String(cfg.change_gate_heartbeat_ms ?? 20000)}
            disabled={saving || !canEdit || !(cfg.change_gate_enabled ?? true)}
            onChange={(e) => void patchCfg({ change_gate_heartbeat_ms: Number(e.target.value) })}
          >
            <option value="10000">{t("每 10 秒", "Every 10s")}</option>
            <option value="20000">{t("每 20 秒（默认）", "Every 20s (default)")}</option>
            <option value="60000">{t("每 60 秒", "Every 60s")}</option>
            <option value="0">{t("关闭（仅变化时上传）", "Off (upload only on change)")}</option>
          </select>
        </div>
      </div>

      <label className="stream-dual-check">
        <input
          type="checkbox"
          checked={cfg.change_gate_enabled ?? true}
          disabled={saving || !canEdit}
          onChange={(e) => void patchCfg({ change_gate_enabled: e.target.checked })}
        />
        <span>{t("画面与语音无变化时暂停上传（感知结构/目标/位姿检测，抗曝光波动与噪点；说话或运动时立即放行）", "Pause uploads when scene and voice are unchanged (perceptual structure, target, and pose check; ignores flicker and passes voice/motion immediately)")}</span>
      </label>

      <label className="stream-dual-check">
        <input
          type="checkbox"
          checked={cfg.continuous_watch ?? true}
          disabled={saving || !canEdit}
          onChange={(e) => void patchCfg({ continuous_watch: e.target.checked })}
        />
        <span>{t("持续上下文监控（没有任务时也定时观察画面，保持对话与场景记忆）", "Continuous context watch (keep observing between goals so dialog and scene memory stay current)")}</span>
      </label>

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
