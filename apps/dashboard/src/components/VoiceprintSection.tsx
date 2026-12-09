import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  deleteVoiceSpeaker,
  enrollVoiceSpeakerSample,
  getVoiceSpeakers,
  updateVoiceSpeaker,
  updateVoiceSpeakersConfig,
  verifyVoiceSpeakerSample,
  type EnrollVoiceprintResult,
  type SpeakerMatchInfo,
  type UiRole,
  type VoiceprintMemberSummary,
  type VoiceprintMode,
  type VoiceprintPublicStatus,
} from "../api";
import { Icon, Segmented, StatusDot, Toggle } from "./ui";
import { openAudioInputStream } from "../hooks/audioInput";

const TARGET_SAMPLE_RATE = 16_000;

const ROLE_OPTIONS = ["家长", "孩子", "家人"] as const;

const ENROLL_PROMPTS = [
  "班尼，今天天气怎么样，我们一起去客厅玩吧。",
  "Hey Beni，往前走半米，然后转过来看看我。",
  "你好班尼，现在几点了，给我讲个小故事吧。",
  "班尼，把眼灯调成暖黄色，然后站起来看看前面。",
  "班尼，客厅里人有点多，记得只听我们家里人的话。",
];

const MODE_DESC: Record<VoiceprintMode, string> = {
  off: "不区分说话人。",
  tag_only: "识别说话人身份，不拦截陌生人。",
  whitelist: "仅响应已录入的家庭成员。",
};

interface RecordedClip {
  pcm16k: Int16Array;
  durationMs: number;
}

/** Record a 16 kHz mono Int16 PCM clip via Web Audio with live level meter and manual early-stop support. */
async function recordVoiceprintClip(opts: {
  maxMs?: number;
  minSpeechMs?: number;
  silenceStopMs?: number;
  onLevel?: (level: number) => void;
  onElapsedMs?: (ms: number) => void;
  stopSignalRef?: React.MutableRefObject<(() => void) | null>;
} = {}): Promise<RecordedClip> {
  const maxMs = opts.maxMs ?? 3400;
  const minSpeechMs = opts.minSpeechMs ?? 1200;
  const silenceStopMs = opts.silenceStopMs ?? 650;

  if (!navigator.mediaDevices?.getUserMedia) {
    throw new Error("当前浏览器或环境不支持麦克风录音");
  }
  const { stream } = await openAudioInputStream({
    echoCancellation: true,
    noiseSuppression: true,
    autoGainControl: true,
    channelCount: 1,
  });
  const AudioCtx =
    window.AudioContext ||
    (window as unknown as { webkitAudioContext: typeof AudioContext }).webkitAudioContext;
  const ctx = new AudioCtx();
  if (ctx.state === "suspended") {
    await ctx.resume();
  }
  const source = ctx.createMediaStreamSource(stream);
  const proc = ctx.createScriptProcessor(2048, 1, 1);
  const silentGain = ctx.createGain();
  silentGain.gain.value = 0;

  const chunks: Int16Array[] = [];
  const startedAt = Date.now();
  let heardVoice = false;
  let firstVoiceAt = 0;
  let lastVoiceAt = startedAt;

  return await new Promise<RecordedClip>((resolve) => {
    let finished = false;
    const finish = () => {
      if (finished) return;
      finished = true;
      if (opts.stopSignalRef) {
        opts.stopSignalRef.current = null;
      }
      window.clearTimeout(hardTimer);
      try {
        proc.disconnect();
        source.disconnect();
      } catch {
        // ignore
      }
      stream.getTracks().forEach((t) => t.stop());
      void ctx.close().catch(() => {});
      let total = 0;
      for (const c of chunks) total += c.length;
      const merged = new Int16Array(total);
      let off = 0;
      for (const c of chunks) {
        merged.set(c, off);
        off += c.length;
      }
      resolve({
        pcm16k: merged,
        durationMs: Math.round((merged.length * 1000) / TARGET_SAMPLE_RATE),
      });
    };

    if (opts.stopSignalRef) {
      opts.stopSignalRef.current = finish;
    }

    const ratio = ctx.sampleRate / TARGET_SAMPLE_RATE;
    proc.onaudioprocess = (ev) => {
      if (finished) return;
      const inp = ev.inputBuffer.getChannelData(0);
      let sumSq = 0;
      for (let i = 0; i < inp.length; i++) sumSq += inp[i] * inp[i];
      const rms = Math.sqrt(sumSq / inp.length);
      opts.onLevel?.(Math.min(1, rms * 14));

      const outLen = Math.max(1, Math.floor(inp.length / ratio));
      const out = new Int16Array(outLen);
      let pos = 0;
      for (let i = 0; i < outLen; i++) {
        const nextPos = Math.min(inp.length, Math.round((i + 1) * ratio));
        let sum = 0;
        let cnt = 0;
        for (let j = pos; j < nextPos; j++) {
          sum += inp[j];
          cnt++;
        }
        const s = Math.max(-1, Math.min(1, cnt > 0 ? sum / cnt : 0));
        out[i] = s < 0 ? Math.round(s * 32768) : Math.round(s * 32767);
        pos = nextPos;
      }
      chunks.push(out);

      const now = Date.now();
      opts.onElapsedMs?.(now - startedAt);
      if (rms >= 0.012) {
        if (!heardVoice) firstVoiceAt = now;
        heardVoice = true;
        lastVoiceAt = now;
      }
      if (
        (heardVoice && now - firstVoiceAt >= minSpeechMs && now - lastVoiceAt >= silenceStopMs) ||
        now - startedAt >= maxMs
      ) {
        finish();
      }
    };

    source.connect(proc);
    proc.connect(silentGain);
    silentGain.connect(ctx.destination);
    const hardTimer = window.setTimeout(finish, maxMs + 150);
  });
}

interface VoiceprintSectionProps {
  role: UiRole;
  demoMode: boolean;
  notify: (msg: string) => void;
}

export const VoiceprintSection: React.FC<VoiceprintSectionProps> = ({ role, demoMode, notify }) => {
  const readOnly = role !== "debug";

  const [status, setStatus] = useState<VoiceprintPublicStatus | null>(null);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [thresholdDraft, setThresholdDraft] = useState(0.76);

  // Enrollment wizard state
  const [targetMemberId, setTargetMemberId] = useState<string | null>(null);
  const [memberNameDraft, setMemberNameDraft] = useState("");
  const [memberRoleDraft, setMemberRoleDraft] = useState<string>("家长");
  const [promptIdx, setPromptIdx] = useState(0);
  const [recordingMode, setRecordingMode] = useState<"idle" | "enroll" | "verify">("idle");
  const [liveLevel, setLiveLevel] = useState(0);
  const [elapsedMs, setElapsedMs] = useState(0);
  const stopRecRef = useRef<(() => void) | null>(null);

  const [enrollNotice, setEnrollNotice] = useState<{
    tone: "ok" | "warn" | "danger";
    title: string;
    detail: string;
  } | null>(null);
  const [verifyResult, setVerifyResult] = useState<SpeakerMatchInfo | null>(null);

  // Inline rename state
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editName, setEditName] = useState("");
  const [editRole, setEditRole] = useState("家人");

  const refresh = useCallback(async () => {
    setLoading(true);
    try {
      const data = await getVoiceSpeakers();
      setStatus(data);
      setThresholdDraft(data.threshold);
    } catch (e) {
      notify(`加载声纹配置失败: ${(e as Error).message}`);
    } finally {
      setLoading(false);
    }
  }, [notify]);

  useEffect(() => {
    void refresh();
  }, [refresh, demoMode]);

  useEffect(
    () => () => {
      stopRecRef.current?.();
    },
    [],
  );

  const handleConfigPatch = async (patch: {
    mode?: VoiceprintMode;
    threshold?: number;
    fast_stop_exempt?: boolean;
  }) => {
    if (readOnly) return;
    setBusy(true);
    try {
      const next = await updateVoiceSpeakersConfig(patch, role);
      setStatus(next);
      setThresholdDraft(next.threshold);
      if (patch.mode !== undefined) {
        const label =
          patch.mode === "whitelist"
            ? "已切换为严格家庭白名单模式"
            : patch.mode === "tag_only"
              ? "已切换为说话人身份标注模式"
              : "已关闭声纹过滤";
        notify(label);
      }
    } catch (e) {
      notify(`更新声纹设置失败: ${(e as Error).message}`);
    } finally {
      setBusy(false);
    }
  };

  const handleEnrollOneSample = async () => {
    if (readOnly) return;
    if (recordingMode === "enroll") {
      stopRecRef.current?.();
      return;
    }
    const cleanName = memberNameDraft.trim();
    if (!targetMemberId && !cleanName) {
      setEnrollNotice({
        tone: "warn",
        title: "请先输入成员昵称",
        detail: "例如「爸爸」「妈妈」「宝宝」，再点击录制语音样本。",
      });
      return;
    }

    setEnrollNotice(null);
    setRecordingMode("enroll");
    setLiveLevel(0);
    setElapsedMs(0);

    try {
      let pcmBuffer: ArrayBuffer;
      if (demoMode) {
        await new Promise((r) => window.setTimeout(r, 700));
        pcmBuffer = new Int16Array(TARGET_SAMPLE_RATE * 2).buffer;
      } else {
        const clip = await recordVoiceprintClip({
          maxMs: 3600,
          minSpeechMs: 1400,
          silenceStopMs: 700,
          onLevel: setLiveLevel,
          onElapsedMs: setElapsedMs,
          stopSignalRef: stopRecRef,
        });
        if (clip.durationMs < 550) {
          throw new Error("录音时间过短，请清晰朗读完整一句（约 2～3 秒）");
        }
        pcmBuffer = clip.pcm16k.buffer as ArrayBuffer;
      }

      setBusy(true);
      const outcome: EnrollVoiceprintResult = await enrollVoiceSpeakerSample(
        pcmBuffer,
        {
          id: targetMemberId ?? undefined,
          name: cleanName,
          role: memberRoleDraft,
        },
        role,
      );
      setStatus(outcome.data);
      setTargetMemberId(outcome.member.id);
      setMemberNameDraft(outcome.member.name);
      setMemberRoleDraft(outcome.member.role);
      setPromptIdx((i) => (i + 1) % ENROLL_PROMPTS.length);

      const moreHint =
        outcome.recommended_more_samples > 0
          ? `建议再录 ${outcome.recommended_more_samples} 句不同语句，抗噪和识别更稳。`
          : "已达到推荐样本数，现在可点击下方「实时声纹测试」验证效果！";
      setEnrollNotice({
        tone: outcome.quality_score >= 65 ? "ok" : "warn",
        title: `已录入「${outcome.member.name}」第 ${outcome.sample_count} 句声纹（音质 ${outcome.quality_score} 分）`,
        detail: `有效人声 ${(outcome.voiced_ms / 1000).toFixed(1)}s · 基频 ~${Math.round(outcome.estimated_f0_hz)} Hz · ${moreHint}`,
      });
      notify(`声纹样本已保存：「${outcome.member.name}」(${outcome.sample_count} 句)`);
    } catch (e) {
      const msg = (e as Error).message;
      setEnrollNotice({
        tone: "danger",
        title: "录制或录入未成功",
        detail: msg,
      });
    } finally {
      setRecordingMode("idle");
      setLiveLevel(0);
      setElapsedMs(0);
      setBusy(false);
    }
  };

  const handleLiveVerify = async () => {
    if (recordingMode === "verify") {
      stopRecRef.current?.();
      return;
    }
    if (!status || status.member_count === 0) {
      notify("请先录入至少 1 位家庭成员声纹再进行测试");
      return;
    }

    setRecordingMode("verify");
    setLiveLevel(0);
    setElapsedMs(0);
    try {
      let pcmBuffer: ArrayBuffer;
      if (demoMode) {
        await new Promise((r) => window.setTimeout(r, 600));
        pcmBuffer = new Int16Array(TARGET_SAMPLE_RATE * 2).buffer;
      } else {
        const clip = await recordVoiceprintClip({
          maxMs: 3000,
          minSpeechMs: 1000,
          silenceStopMs: 600,
          onLevel: setLiveLevel,
          onElapsedMs: setElapsedMs,
          stopSignalRef: stopRecRef,
        });
        if (clip.durationMs < 450) {
          throw new Error("测试录音过短，请说一句完整的话（约 1.5～2.5 秒）");
        }
        pcmBuffer = clip.pcm16k.buffer as ArrayBuffer;
      }
      setBusy(true);
      const res = await verifyVoiceSpeakerSample(pcmBuffer, role);
      setVerifyResult(res.data);
      setStatus(res.status);
    } catch (e) {
      notify(`实时声纹测试失败: ${(e as Error).message}`);
    } finally {
      setRecordingMode("idle");
      setLiveLevel(0);
      setElapsedMs(0);
      setBusy(false);
    }
  };

  const handleDeleteMember = async (m: VoiceprintMemberSummary) => {
    if (readOnly) return;
    setBusy(true);
    try {
      const next = await deleteVoiceSpeaker(m.id, role);
      setStatus(next);
      if (targetMemberId === m.id) {
        setTargetMemberId(null);
      }
      if (editingId === m.id) {
        setEditingId(null);
      }
      notify(`已删除成员声纹：「${m.name}」`);
    } catch (e) {
      notify(`删除成员失败: ${(e as Error).message}`);
    } finally {
      setBusy(false);
    }
  };

  const handleSaveRename = async (id: string) => {
    if (readOnly || !editName.trim()) return;
    setBusy(true);
    try {
      const next = await updateVoiceSpeaker(id, { name: editName.trim(), role: editRole }, role);
      setStatus(next);
      if (targetMemberId === id) {
        setMemberNameDraft(editName.trim());
        setMemberRoleDraft(editRole);
      }
      setEditingId(null);
      notify(`已更新成员信息：「${editName.trim()}」`);
    } catch (e) {
      notify(`更新成员失败: ${(e as Error).message}`);
    } finally {
      setBusy(false);
    }
  };

  const mode: VoiceprintMode = status?.mode ?? "off";
  const members = status?.members ?? [];
  const fastStopExempt = status?.fast_stop_exempt ?? true;
  const activeTarget = targetMemberId ? members.find((m) => m.id === targetMemberId) ?? null : null;

  return (
    <div className="vp-card">
      <div className="row between" style={{ gap: 10, flexWrap: "wrap" }}>
        <div className="row" style={{ gap: 8 }}>
          <StatusDot
            tone={
              mode === "whitelist"
                ? members.length > 0
                  ? "ok"
                  : "warn"
                : mode === "tag_only"
                  ? "accent"
                  : "neutral"
            }
          />
          <strong>家庭成员声纹</strong>
          <span className="vp-pill mono">离线 · 零费用</span>
        </div>
        <div className="row" style={{ gap: 6 }}>
          <span className="text-xs muted mono">{members.length} 位已录入</span>
          <button
            type="button"
            className="btn btn-sm btn-ghost"
            disabled={loading || recordingMode !== "idle"}
            onClick={() => void refresh()}
            title="刷新声纹状态"
          >
            <Icon name="refresh" size={12} />
          </button>
        </div>
      </div>

      {/* Mode Selector */}
      <div className="field" style={{ gap: 6 }}>
        <div className="row between" style={{ gap: 10, flexWrap: "wrap" }}>
          <span className="field-label">门控模式</span>
          <Segmented<VoiceprintMode>
            compact
            ariaLabel="声纹白名单模式"
            value={mode}
            onChange={(next) => void handleConfigPatch({ mode: next })}
            options={[
              { value: "off", label: "关闭" },
              { value: "tag_only", label: "仅标注身份" },
              { value: "whitelist", label: "仅家庭白名单" },
            ]}
          />
        </div>
        <div className="text-xs muted" style={{ lineHeight: 1.5 }}>
          {MODE_DESC[mode]}
        </div>
      </div>

      {mode === "whitelist" && members.length === 0 && (
        <div className="notice warn" style={{ padding: "8px 10px" }}>
          <div>
            <strong>尚未录入成员（暂不拦截）</strong>
            录入至少 1 位后自动生效。
          </div>
        </div>
      )}

      {/* Threshold + Fast-Stop Exempt */}
      <div className="vp-controls-grid">
        <div className="field" style={{ gap: 5 }}>
          <div className="row between" style={{ gap: 6, flexWrap: "wrap" }}>
            <span className="field-label">匹配阈值</span>
            <div className="row" style={{ gap: 4 }}>
              <span className="text-xs mono" style={{ fontWeight: 700, color: "var(--accent)" }}>
                {Math.round(thresholdDraft * 100)}%
              </span>
              {(
                [
                  { v: 0.7, label: "宽松" },
                  { v: 0.76, label: "推荐" },
                  { v: 0.82, label: "严格" },
                ] as const
              ).map((p) => (
                <button
                  key={p.v}
                  type="button"
                  disabled={readOnly || busy}
                  className={`option-pill compact-pill ${Math.abs(thresholdDraft - p.v) < 0.015 ? "selected" : ""}`}
                  onClick={() => {
                    setThresholdDraft(p.v);
                    void handleConfigPatch({ threshold: p.v });
                  }}
                >
                  {p.label}
                </button>
              ))}
            </div>
          </div>
          <input
            type="range"
            aria-label="声纹匹配相似度阈值"
            min={0.5}
            max={0.92}
            step={0.01}
            disabled={readOnly || busy}
            value={thresholdDraft}
            onChange={(e) => setThresholdDraft(Number(e.target.value))}
            onMouseUp={(e) => {
              const v = Number((e.target as HTMLInputElement).value);
              if (Math.abs(v - (status?.threshold ?? 0.76)) >= 0.005) {
                void handleConfigPatch({ threshold: v });
              }
            }}
            onTouchEnd={(e) => {
              const v = Number((e.target as HTMLInputElement).value);
              if (Math.abs(v - (status?.threshold ?? 0.76)) >= 0.005) {
                void handleConfigPatch({ threshold: v });
              }
            }}
            onKeyUp={(e) => {
              const v = Number((e.target as HTMLInputElement).value);
              if (Math.abs(v - (status?.threshold ?? 0.76)) >= 0.005) {
                void handleConfigPatch({ threshold: v });
              }
            }}
          />
        </div>

        <div className="vp-exempt-row">
          <Toggle
            on={fastStopExempt}
            disabled={readOnly || busy}
            label="紧急停下豁免（任何人喊「停下」均生效）"
            title="白名单模式下，非成员喊「停下 / 别动」仍可急停"
            onToggle={() => void handleConfigPatch({ fast_stop_exempt: !fastStopExempt })}
          />
        </div>
      </div>

      {/* Enrolled Member Cards */}
      {members.length > 0 && (
        <div className="vp-member-list">
          {members.map((m) => {
            const isEditing = editingId === m.id;
            const isSelected = targetMemberId === m.id;
            const sampleTone = m.sample_count >= 3 ? "ok" : "warn";
            return (
              <div key={m.id} className={`vp-member-card ${isSelected ? "selected" : ""}`}>
                <div className="vp-avatar" aria-hidden="true">
                  {m.name.slice(0, 1)}
                </div>
                <div className="vp-member-main">
                  {isEditing ? (
                    <div className="row" style={{ gap: 6, flexWrap: "wrap" }}>
                      <input
                        type="text"
                        value={editName}
                        maxLength={24}
                        onChange={(e) => setEditName(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === "Enter") void handleSaveRename(m.id);
                          if (e.key === "Escape") setEditingId(null);
                        }}
                        style={{ width: 110, height: 28, padding: "0 8px", fontSize: 12 }}
                        placeholder="成员昵称"
                      />
                      <select
                        value={editRole}
                        onChange={(e) => setEditRole(e.target.value)}
                        style={{ height: 28, fontSize: 12, padding: "0 6px" }}
                      >
                        {ROLE_OPTIONS.map((r) => (
                          <option key={r} value={r}>
                            {r}
                          </option>
                        ))}
                      </select>
                      <button
                        type="button"
                        className="btn btn-sm btn-primary"
                        disabled={busy || !editName.trim()}
                        onClick={() => void handleSaveRename(m.id)}
                      >
                        保存
                      </button>
                      <button
                        type="button"
                        className="btn btn-sm btn-ghost"
                        onClick={() => setEditingId(null)}
                      >
                        取消
                      </button>
                    </div>
                  ) : (
                    <>
                      <div className="row" style={{ gap: 6, flexWrap: "wrap" }}>
                        <strong>{m.name}</strong>
                        <span className="vp-role-tag">{m.role}</span>
                        <span className={`vp-sample-tag ${sampleTone} mono`}>
                          {m.sample_count}/5 句
                        </span>
                        <span className="text-xs muted mono">~{Math.round(m.median_f0_hz)} Hz</span>
                        <span className="text-xs muted mono">音质 {m.avg_quality}</span>
                      </div>
                    </>
                  )}
                </div>

                {!isEditing && !readOnly && (
                  <div className="row" style={{ gap: 4, flex: "none" }}>
                    <button
                      type="button"
                      className={`btn btn-sm ${isSelected ? "btn-primary" : "btn-subtle"}`}
                      disabled={recordingMode !== "idle" || busy}
                      onClick={() => {
                        setTargetMemberId(m.id);
                        setMemberNameDraft(m.name);
                        setMemberRoleDraft(m.role);
                      }}
                    >
                      <Icon name="mic" size={12} />
                      补录
                    </button>
                    <button
                      type="button"
                      className="btn btn-sm btn-ghost"
                      disabled={recordingMode !== "idle" || busy}
                      onClick={() => {
                        setEditingId(m.id);
                        setEditName(m.name);
                        setEditRole(m.role);
                      }}
                    >
                      改名
                    </button>
                    <button
                      type="button"
                      className="btn btn-sm btn-ghost"
                      style={{ color: "var(--danger)" }}
                      disabled={recordingMode !== "idle" || busy}
                      onClick={() => void handleDeleteMember(m)}
                      aria-label={`删除 ${m.name}`}
                    >
                      删除
                    </button>
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}

      {/* 1-Click Microphone Enrollment Wizard */}
      <div className="vp-wizard">
        <div className="row between" style={{ gap: 8, flexWrap: "wrap" }}>
          <div className="row" style={{ gap: 6 }}>
            <Icon name="mic" size={14} />
            <strong>
              {activeTarget
                ? `为「${activeTarget.name}」补录（已录 ${activeTarget.sample_count} 句）`
                : "录入成员声纹（建议 3 句）"}
            </strong>
          </div>
          {activeTarget && (
            <button
              type="button"
              className="btn btn-sm btn-ghost"
              disabled={recordingMode !== "idle"}
              onClick={() => {
                setTargetMemberId(null);
                setMemberNameDraft("");
                setMemberRoleDraft("家长");
                setEnrollNotice(null);
              }}
            >
              + 改为新增成员
            </button>
          )}
        </div>

        <div className="vp-wizard-inputs">
          <input
            type="text"
            maxLength={24}
            disabled={readOnly || recordingMode !== "idle" || Boolean(activeTarget)}
            value={memberNameDraft}
            onChange={(e) => setMemberNameDraft(e.target.value)}
            placeholder="成员昵称（如 爸爸 / 妈妈 / 宝宝）"
            className="grow"
          />
          <div className="row" style={{ gap: 4, flex: "none" }}>
            {ROLE_OPTIONS.map((r) => (
              <button
                key={r}
                type="button"
                disabled={readOnly || recordingMode !== "idle"}
                className={`option-pill compact-pill ${memberRoleDraft === r ? "selected" : ""}`}
                onClick={() => setMemberRoleDraft(r)}
              >
                {r}
              </button>
            ))}
          </div>
        </div>

        <div className="vp-prompt-box">
          <div className="row between" style={{ gap: 8 }}>
            <span className="text-xs muted">
              朗读例句（{promptIdx + 1}/{ENROLL_PROMPTS.length}）
            </span>
            <button
              type="button"
              className="btn btn-sm btn-ghost"
              disabled={recordingMode !== "idle"}
              onClick={() => setPromptIdx((i) => (i + 1) % ENROLL_PROMPTS.length)}
            >
              换一句
            </button>
          </div>
          <div className="vp-prompt-text">「{ENROLL_PROMPTS[promptIdx]}」</div>
        </div>

        <div className="row between" style={{ gap: 8, flexWrap: "wrap" }}>
          <div className="row" style={{ gap: 8 }}>
            <button
              type="button"
              className={`btn btn-sm ${recordingMode === "enroll" ? "btn-danger-soft" : "btn-primary"}`}
              disabled={readOnly || busy || recordingMode === "verify"}
              onClick={() => void handleEnrollOneSample()}
            >
              <Icon name={recordingMode === "enroll" ? "stop" : "mic"} size={13} />
              {recordingMode === "enroll"
                ? `录音中 ${(elapsedMs / 1000).toFixed(1)}s（点此结束）`
                : activeTarget
                  ? "补录 1 句样本"
                  : "开始录一句 (约 3 秒)"}
            </button>

            <button
              type="button"
              className={`btn btn-sm ${recordingMode === "verify" ? "btn-danger-soft" : "btn-subtle"}`}
              disabled={busy || recordingMode === "enroll" || members.length === 0}
              onClick={() => void handleLiveVerify()}
            >
              <Icon name={recordingMode === "verify" ? "stop" : "shield"} size={13} />
              {recordingMode === "verify"
                ? `测试收音中 ${(elapsedMs / 1000).toFixed(1)}s…`
                : "实时声纹测试"}
            </button>
          </div>
          <span className="text-xs muted">仅存本机，不上传云端</span>
        </div>

        {recordingMode !== "idle" && (
          <div className="enroll-live">
            <StatusDot tone="accent" />
            <span className="text-sm">
              {recordingMode === "enroll"
                ? "请按平时语速清晰朗读（说完停顿自动结束）…"
                : "请任意说一句日常指令进行声纹命中自测…"}
            </span>
            <span className="hf-meter wide" style={{ color: "var(--accent)" }} aria-hidden="true">
              <span
                className="hf-meter-fill"
                style={{ width: `${Math.max(10, Math.round(liveLevel * 100))}%` }}
              />
            </span>
          </div>
        )}

        {enrollNotice && (
          <div className={`notice ${enrollNotice.tone}`} style={{ padding: "8px 10px" }}>
            <div>
              <strong>{enrollNotice.title}</strong>
              {enrollNotice.detail}
            </div>
          </div>
        )}

        {/* Live Verify Result Card */}
        {verifyResult && (
          <div className={`vp-verify-card ${verifyResult.matched ? "matched" : "rejected"}`}>
            <div className="row between" style={{ gap: 8, flexWrap: "wrap" }}>
              <div className="row" style={{ gap: 7 }}>
                <StatusDot tone={verifyResult.matched ? "ok" : "warn"} />
                <strong>
                  {verifyResult.matched && verifyResult.speaker_name
                    ? `命中成员：${verifyResult.speaker_name}${verifyResult.speaker_role ? `（${verifyResult.speaker_role}）` : ""}`
                    : "未命中白名单成员（陌生人声 / 置信度不足）"}
                </strong>
              </div>
              <span className="text-xs mono muted">
                相似度 {Math.round(verifyResult.score * 100)}% / 阈值 {Math.round(verifyResult.threshold * 100)}% ·{" "}
                {verifyResult.latency_ms.toFixed(1)} ms
              </span>
            </div>
            <div className="vp-score-bar" aria-hidden="true">
              <div
                className={`vp-score-fill ${verifyResult.matched ? "ok" : "warn"}`}
                style={{ width: `${Math.min(100, Math.round(verifyResult.score * 100))}%` }}
              />
              <div
                className="vp-score-thresh"
                style={{ left: `${Math.min(100, Math.round(verifyResult.threshold * 100))}%` }}
                title={`当前阈值 ${Math.round(verifyResult.threshold * 100)}%`}
              />
            </div>
            {verifyResult.candidates.length > 0 && (
              <div className="row" style={{ gap: 6, flexWrap: "wrap" }}>
                {verifyResult.candidates.map((c) => (
                  <span key={c.member_id} className="vp-cand-chip mono">
                    {c.name}: {Math.round(c.score * 100)}%
                  </span>
                ))}
              </div>
            )}
          </div>
        )}
      </div>

      {/* Latest live match telemetry */}
      {status?.last_match && (
        <div className="vp-telemetry text-xs muted">
          <StatusDot
            tone={
              status.last_match.blocked
                ? "danger"
                : status.last_match.matched
                  ? "ok"
                  : "neutral"
            }
          />
          <span>
            最近{status.last_match.source === "verify" ? "自测" : "实时"}声纹：
            {status.last_match.matched && status.last_match.speaker_name
              ? `命中「${status.last_match.speaker_name}」`
              : status.last_match.blocked
                ? "已拦截非白名单人声"
                : "未命中已录成员"}
            {" · "}
            <span className="mono">
              {Math.round(status.last_match.score * 100)}% / {Math.round(status.last_match.threshold * 100)}% ·{" "}
              {status.last_match.latency_ms.toFixed(1)}ms
            </span>
          </span>
        </div>
      )}
    </div>
  );
};
