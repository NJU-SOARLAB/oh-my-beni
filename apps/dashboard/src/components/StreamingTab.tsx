import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import {
  chatStreaming,
  clearStreamingHistory,
  getStreamingContext,
  getStreamingModels,
  getStreamingStatus,
  resolveDaemonUrl,
  resumeStreamingTask,
  startStreamingTask,
  stopStreamingTask,
  updateStreamingConfig,
  type AgentCommEntry,
  type DashboardSnapshot,
  type DialogEntry,
  type LatencyPoint,
  type StreamingConfig,
  type StreamingContextSnapshot,
  type StreamingModelOption,
  type StreamingPhase,
  type StreamingReasoningEffort,
  type StreamingStatusSnapshot,
  type StreamingTickRecord,
  type StreamingTickStatus,
  type UiRole,
} from "../api";
import { fmt, t } from "../i18n";
import { Beni3DViewport } from "./Beni3DViewport";
import { Icon, Segmented, StatusDot, type ColorMode, type Tone } from "./ui";

type FeedFilter = "all" | "dialog" | "ticks" | "context";
type SidecarVisual = "camera" | "twin";

interface StreamingTabProps {
  snap: DashboardSnapshot;
  streaming: StreamingStatusSnapshot;
  role: UiRole;
  colorMode: ColorMode;
  demoMode: boolean;
  sidecarOpen: boolean;
  onStreamingChange: (next: StreamingStatusSnapshot) => void;
  onOpenSettings: () => void;
  onOpenAgent: () => void;
  notify: (msg: string) => void;
}

type FeedItem =
  | { kind: "dialog"; ts: number; order: number; key: string; entry: DialogEntry }
  | { kind: "message"; ts: number; order: number; key: string; entry: AgentCommEntry }
  | { kind: "tick"; ts: number; order: number; key: string; tick: StreamingTickRecord };

const EFFORT_OPTIONS: Array<{ value: StreamingReasoningEffort; label: string }> = [
  { value: "none", label: t("不思考", "None") },
  { value: "minimal", label: "minimal" },
  { value: "low", label: "low" },
  { value: "medium", label: "medium" },
];

function clamp(v: number, lo: number, hi: number): number {
  return Math.max(lo, Math.min(hi, v));
}

function formatClockMs(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return "--:--:--";
  const d = new Date(ms);
  const hh = String(d.getHours()).padStart(2, "0");
  const mm = String(d.getMinutes()).padStart(2, "0");
  const ss = String(d.getSeconds()).padStart(2, "0");
  const frac = String(d.getMilliseconds()).padStart(3, "0");
  return `${hh}:${mm}:${ss}.${frac}`;
}

function formatSigned(v: number): string {
  const rounded = Math.abs(v) < 0.005 ? 0 : v;
  return `${rounded >= 0 ? "+" : ""}${rounded.toFixed(2)}`;
}

function phaseMeta(phase: StreamingPhase, hz: number, enabled: boolean): { label: string; tone: Tone } {
  if (!enabled && phase === "idle") {
    return { label: t("已关闭", "Off"), tone: "neutral" };
  }
  switch (phase) {
    case "running":
      return {
        label: hz > 0 ? `${t("运行中", "Running")} · ${hz.toFixed(1)} Hz` : t("运行中", "Running"),
        tone: "ok",
      };
    case "watching":
      return { label: t("监控中", "Watching"), tone: "info" };
    case "soft_paused":
      return { label: t("软暂停", "Soft paused"), tone: "warn" };
    case "yielded":
      return { label: t("已让权", "Yielded"), tone: "warn" };
    case "asking":
      return { label: t("等待确认", "Asking"), tone: "warn" };
    default:
      return { label: t("待命", "Idle"), tone: "neutral" };
  }
}

function tickStatusMeta(status: StreamingTickStatus): { label: string; tone: Tone } {
  switch (status) {
    case "executed":
      return { label: t("已执行", "Executed"), tone: "ok" };
    case "inflight":
      return { label: t("推理中", "In flight"), tone: "accent" };
    case "superseded":
      return { label: t("已覆盖", "Superseded"), tone: "neutral" };
    case "empty":
      return { label: t("空输出", "Empty"), tone: "warn" };
    case "error":
      return { label: t("出错", "Error"), tone: "danger" };
  }
}

function actorLabel(actor: string): string {
  switch (actor) {
    case "dsh":
      return "Agent";
    case "stream":
      return "Beni";
    case "user":
      return t("主人", "You");
    case "memory":
      return t("记忆", "Memory");
    case "body":
      return t("机身", "Body");
    case "ui":
      return t("界面", "UI");
    case "system":
      return t("系统", "System");
    default:
      return actor;
  }
}

function messageKindLabel(kind: string): { label: string; tone: Tone } {
  switch (kind) {
    case "chat":
      return { label: t("对话", "Chat"), tone: "accent" };
    case "say":
      return { label: t("说话", "Say"), tone: "ok" };
    case "goal":
      return { label: t("目标", "Goal"), tone: "info" };
    case "start":
      return { label: t("启动", "Start"), tone: "accent" };
    case "tell":
      return { label: t("补充", "Tell"), tone: "accent" };
    case "replace_goal":
      return { label: t("替换目标", "Replace goal"), tone: "accent" };
    case "stop":
      return { label: t("停止", "Stop"), tone: "neutral" };
    case "stream.done":
      return { label: t("完成", "Done"), tone: "ok" };
    case "stream.ask":
      return { label: t("询问", "Ask"), tone: "warn" };
    case "stream.yielded":
      return { label: t("让权", "Yielded"), tone: "warn" };
    case "stream.fail":
      return { label: t("失败", "Failed"), tone: "danger" };
    case "stream.note":
      return { label: t("上报", "Note"), tone: "info" };
    default:
      return { label: kind, tone: "neutral" };
  }
}

const FrameLightbox: React.FC<{
  tick: StreamingTickRecord;
  src: string;
  onClose: () => void;
}> = ({ tick, src, onClose }) => {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !e.shiftKey) {
        e.preventDefault();
        e.stopPropagation();
        onClose();
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [onClose]);

  const title = `#${tick.req_id} · F${tick.frame_seq}`;
  const meta = `${formatClockMs(tick.started_ms)} · ${tick.model}`;

  return createPortal(
    <div
      className="lightbox"
      role="dialog"
      aria-modal="true"
      aria-label={t("流式输入帧原图", "Streaming input frame")}
      onClick={onClose}
    >
      <figure className="lightbox-frame" onClick={(e) => e.stopPropagation()}>
        <img src={src} alt={title} />
        <figcaption className="lightbox-bar">
          <span className="lightbox-name mono">{title}</span>
          <span className="lightbox-meta">{meta}</span>
          <a href={src} target="_blank" rel="noopener noreferrer" className="lightbox-link">
            {t("新标签打开", "Open in a new tab")}
            <Icon name="externalLink" size={12} />
          </a>
          <button type="button" className="lightbox-close" onClick={onClose} aria-label={t("关闭原图", "Close")}>
            <Icon name="close" size={15} />
          </button>
        </figcaption>
      </figure>
    </div>,
    document.body,
  );
};

const StickDial: React.FC<{
  title: string;
  x: number;
  y: number;
  xLabel: string;
  yLabel: string;
  xVal: number;
  yVal: number;
  active: boolean;
  tone: "accent" | "warn" | "neutral";
}> = ({ title, x, y, xLabel, yLabel, xVal, yVal, active, tone }) => {
  const cx = 50;
  const cy = 50;
  const r = 36;
  const px = cx + clamp(x, -1, 1) * r;
  const py = cy + clamp(y, -1, 1) * r;
  const moved = Math.hypot(x, y) > 0.02;
  const strokeColor =
    tone === "warn" ? "var(--warn)" : tone === "accent" && active ? "var(--accent)" : "var(--text-subtle)";

  return (
    <div className="st-dial">
      <div className="st-dial-title">{title}</div>
      <svg className="st-dial-svg" viewBox="0 0 100 100" aria-label={`${title} ${xLabel} ${xVal.toFixed(2)} ${yLabel} ${yVal.toFixed(2)}`}>
        <rect x="6" y="6" width="88" height="88" rx="14" className="st-dial-bg" />
        <circle cx={cx} cy={cy} r={r} className="st-dial-ring" />
        <line x1="12" y1={cy} x2="88" y2={cy} className="st-dial-axis" />
        <line x1={cx} y1="12" x2={cx} y2="88" className="st-dial-axis" />
        {moved && (
          <line
            x1={cx}
            y1={cy}
            x2={px}
            y2={py}
            stroke={strokeColor}
            strokeWidth={2.5}
            strokeLinecap="round"
            opacity={active ? 0.9 : 0.45}
          />
        )}
        <circle
          cx={px}
          cy={py}
          r={active ? 6.5 : 5}
          fill={active ? strokeColor : "var(--surface-raised)"}
          stroke={strokeColor}
          strokeWidth={2}
        />
      </svg>
      <div className="st-dial-readout mono">
        <span>
          {yLabel} {formatSigned(yVal)}
        </span>
        <span>
          {xLabel} {formatSigned(xVal)}
        </span>
      </div>
    </div>
  );
};

const LatencyChart: React.FC<{
  points: LatencyPoint[];
  ttlMs: number;
}> = ({ points, ttlMs }) => {
  const w = 316;
  const h = 86;
  const padL = 6;
  const padR = 38;
  const padT = 8;
  const padB = 12;
  const plotW = w - padL - padR;
  const plotH = h - padT - padB;

  const maxData = points.reduce((acc, p) => Math.max(acc, p.tick_ms, p.ttft_ms), 0);
  const yMax = Math.max(600, Math.ceil(Math.max(maxData, ttlMs * 1.05) / 200) * 200);
  const yOf = (ms: number) => padT + plotH - clamp(ms / yMax, 0, 1) * plotH;
  const ttlY = yOf(ttlMs);
  const midY = padT + plotH / 2;

  const buildPath = (pick: (p: LatencyPoint) => number) =>
    points
      .map((p, idx) => {
        const x = points.length === 1 ? padL + plotW / 2 : padL + (idx / (points.length - 1)) * plotW;
        const y = yOf(pick(p));
        return `${idx === 0 ? "M" : "L"}${x.toFixed(1)},${y.toFixed(1)}`;
      })
      .join(" ");

  return (
    <div className="st-chart-wrap">
      <svg className="st-chart-svg" viewBox={`0 0 ${w} ${h}`} role="img" aria-label={t("流式延迟趋势图", "Streaming latency trend")}>
        <line x1={padL} y1={padT} x2={padL + plotW} y2={padT} className="st-chart-grid" />
        <line x1={padL} y1={midY} x2={padL + plotW} y2={midY} className="st-chart-grid" />
        <line x1={padL} y1={padT + plotH} x2={padL + plotW} y2={padT + plotH} className="st-chart-grid" />

        {ttlY >= padT && ttlY <= padT + plotH && (
          <>
            <line x1={padL} y1={ttlY} x2={padL + plotW} y2={ttlY} className="st-chart-ttl" />
            <text x={padL + plotW + 4} y={ttlY + 3} className="st-chart-label st-chart-label-ttl">
              TTL
            </text>
          </>
        )}

        <text x={padL + plotW + 4} y={padT + 4} className="st-chart-label">
          {yMax >= 1000 ? `${(yMax / 1000).toFixed(1)}s` : `${yMax}`}
        </text>
        <text x={padL + plotW + 4} y={padT + plotH + 3} className="st-chart-label">
          0
        </text>

        {points.length >= 2 ? (
          <>
            <path d={buildPath((p) => p.ttft_ms)} className="st-chart-line st-chart-line-ttft" />
            <path d={buildPath((p) => p.tick_ms)} className="st-chart-line st-chart-line-tick" />
          </>
        ) : points.length === 1 ? (
          <>
            <circle cx={padL + plotW / 2} cy={yOf(points[0].ttft_ms)} r={3} fill="var(--info)" />
            <circle cx={padL + plotW / 2} cy={yOf(points[0].tick_ms)} r={3} fill="var(--accent)" />
          </>
        ) : (
          <text x={padL + plotW / 2} y={padT + plotH / 2 + 4} textAnchor="middle" className="st-chart-empty">
            {t("等待采样数据", "Waiting for samples")}
          </text>
        )}
      </svg>
      <div className="st-legend">
        <span className="st-legend-item">
          <i className="st-swatch st-swatch-accent" />
          {t("总耗时", "Tick")}
        </span>
        <span className="st-legend-item">
          <i className="st-swatch st-swatch-info" />
          TTFT
        </span>
        <span className="st-legend-item">
          <i className="st-swatch st-swatch-ttl" />
          {fmt("TTL {0}ms", "TTL {0}ms", ttlMs)}
        </span>
      </div>
    </div>
  );
};

export const StreamingTab: React.FC<StreamingTabProps> = ({
  snap,
  streaming,
  role,
  colorMode,
  demoMode,
  sidecarOpen,
  onStreamingChange,
  onOpenSettings,
  onOpenAgent,
  notify,
}) => {
  const cfg = streaming.config;
  const stats = streaming.stats;
  const isIdle = streaming.phase === "idle";
  const isWatching = streaming.phase === "watching";
  const hasGoal = Boolean(streaming.goal && streaming.goal.trim()) && !isIdle && !isWatching;
  const canControl = role === "debug" || role === "guardian";
  const robotConnected = Boolean(snap.body_state.link?.connected);

  const [models, setModels] = useState<StreamingModelOption[]>([]);
  const [filter, setFilter] = useState<FeedFilter>("all");
  const [visual, setVisual] = useState<SidecarVisual>(demoMode ? "twin" : "camera");
  const [inputText, setInputText] = useState("");
  const [busy, setBusy] = useState(false);
  const [cfgBusy, setCfgBusy] = useState(false);
  const [lightboxTick, setLightboxTick] = useState<StreamingTickRecord | null>(null);
  const [highlightedTickId, setHighlightedTickId] = useState<number | null>(null);
  const [isNearBottom, setIsNearBottom] = useState(true);

  const [draftTickMs, setDraftTickMs] = useState(cfg.target_tick_ms);
  const [draftWatchMs, setDraftWatchMs] = useState(cfg.watch_tick_ms ?? 2500);
  const [draftTtlMs, setDraftTtlMs] = useState(cfg.lease_ttl_ms);
  const [draftSpeed, setDraftSpeed] = useState(cfg.speed_scale);
  const [fetchedContext, setFetchedContext] = useState<StreamingContextSnapshot | null>(null);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  useEffect(() => setDraftTickMs(cfg.target_tick_ms), [cfg.target_tick_ms]);
  useEffect(() => setDraftWatchMs(cfg.watch_tick_ms ?? 2500), [cfg.watch_tick_ms]);
  useEffect(() => setDraftTtlMs(cfg.lease_ttl_ms), [cfg.lease_ttl_ms]);
  useEffect(() => setDraftSpeed(cfg.speed_scale), [cfg.speed_scale]);

  const ctxSnap = streaming.context ?? fetchedContext;

  const copyText = useCallback(
    async (key: string, text: string) => {
      try {
        await navigator.clipboard.writeText(text);
        setCopiedKey(key);
        window.setTimeout(() => setCopiedKey((cur) => (cur === key ? null : cur)), 1400);
      } catch {
        notify(t("复制失败，请手动选中复制", "Copy failed"));
      }
    },
    [notify],
  );

  // Refresh status & model list once when opening the tab so cached ticks/frames are current.
  useEffect(() => {
    let cancelled = false;
    void getStreamingModels()
      .then((list) => {
        if (!cancelled) setModels(list);
      })
      .catch(() => {});
    void getStreamingStatus()
      .then((fresh) => {
        if (!cancelled) onStreamingChange(fresh);
      })
      .catch(() => {});
    void getStreamingContext()
      .then((ctx) => {
        if (!cancelled) setFetchedContext(ctx);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [onStreamingChange]);

  // Smooth local clock interpolation (~30 fps) only while a request is in flight or a lease is ticking down.
  const snapPerfRef = useRef<number>(performance.now());
  const [clockDeltaMs, setClockDeltaMs] = useState(0);
  const hasActiveLease = Boolean(streaming.lease && streaming.lease.remaining_ms > 0);
  const needsClock = streaming.inflight > 0 || hasActiveLease;

  useEffect(() => {
    snapPerfRef.current = performance.now();
    setClockDeltaMs(0);
  }, [streaming.server_now_ms, streaming.inflight, streaming.lease?.remaining_ms]);

  useEffect(() => {
    if (!needsClock) {
      setClockDeltaMs(0);
      return;
    }
    let rafId = 0;
    let lastPaint = 0;
    const step = (now: number) => {
      if (now - lastPaint >= 33) {
        lastPaint = now;
        setClockDeltaMs(clamp(now - snapPerfRef.current, 0, 5000));
      }
      rafId = window.requestAnimationFrame(step);
    };
    rafId = window.requestAnimationFrame(step);
    return () => window.cancelAnimationFrame(rafId);
  }, [needsClock]);

  const anchorNowMs = streaming.server_now_ms + (streaming.inflight > 0 ? clockDeltaMs : 0);
  const liveLeaseRemainingMs = streaming.lease
    ? Math.max(0, Math.round(streaming.lease.remaining_ms - clockDeltaMs))
    : 0;
  const leaseRatio = cfg.lease_ttl_ms > 0 ? clamp(liveLeaseRemainingMs / cfg.lease_ttl_ms, 0, 1) : 0;
  const rampRatio =
    streaming.lease && cfg.lease_ttl_ms > 0
      ? clamp(streaming.lease.ramp_down_ms / cfg.lease_ttl_ms, 0, 1)
      : 0;

  // Config updates
  const patchConfig = useCallback(
    async (patch: Partial<StreamingConfig>) => {
      if (!canControl) return;
      setCfgBusy(true);
      try {
        const next = await updateStreamingConfig(patch, role);
        onStreamingChange(next);
      } catch (err) {
        notify(
          fmt(
            "更新流式配置失败：{0}",
            "Failed to update streaming config: {0}",
            err instanceof Error ? err.message : String(err),
          ),
        );
      } finally {
        setCfgBusy(false);
      }
    },
    [canControl, notify, onStreamingChange, role],
  );

  // Task actions
  const handleStart = async (mode: "continuous" | "once") => {
    const goal =
      inputText.trim() ||
      (mode === "once"
        ? t("观察当前画面并给出一步最合适的动作", "Inspect the frame and take one best action")
        : "");
    if (!goal || !canControl) return;
    setBusy(true);
    try {
      const next = await startStreamingTask(goal, mode, undefined, role);
      onStreamingChange(next);
      if (mode === "continuous") setInputText("");
    } catch (err) {
      notify(
        fmt(
          "启动流式任务失败：{0}",
          "Failed to start streaming task: {0}",
          err instanceof Error ? err.message : String(err),
        ),
      );
    } finally {
      setBusy(false);
    }
  };

  const handleChat = async (replaceGoal = false) => {
    const msg = inputText.trim();
    if (!msg || !canControl) return;
    setBusy(true);
    try {
      const next = await chatStreaming(msg, { replace_goal: replaceGoal, role });
      onStreamingChange(next);
      setInputText("");
    } catch (err) {
      notify(
        fmt(
          "发送消息失败：{0}",
          "Failed to send message: {0}",
          err instanceof Error ? err.message : String(err),
        ),
      );
    } finally {
      setBusy(false);
    }
  };

  const handleResume = async () => {
    if (!canControl) return;
    setBusy(true);
    try {
      const next = await resumeStreamingTask(role);
      onStreamingChange(next);
    } catch (err) {
      notify(
        fmt(
          "继续流式任务失败：{0}",
          "Failed to resume streaming task: {0}",
          err instanceof Error ? err.message : String(err),
        ),
      );
    } finally {
      setBusy(false);
    }
  };

  const handleStop = async () => {
    setBusy(true);
    try {
      const next = await stopStreamingTask(t("用户在流式监控面板停止", "Stopped from streaming monitor"));
      onStreamingChange(next);
    } catch (err) {
      notify(
        fmt(
          "停止流式任务失败：{0}",
          "Failed to stop streaming task: {0}",
          err instanceof Error ? err.message : String(err),
        ),
      );
    } finally {
      setBusy(false);
    }
  };

  const handleClear = async () => {
    if (!canControl) return;
    setBusy(true);
    try {
      const next = await clearStreamingHistory(role);
      onStreamingChange(next);
    } catch (err) {
      notify(
        fmt(
          "清空记录失败：{0}",
          "Failed to clear history: {0}",
          err instanceof Error ? err.message : String(err),
        ),
      );
    } finally {
      setBusy(false);
    }
  };

  // Feed interleaving
  const dialogEntries = ctxSnap?.dialog ?? [];
  const memoryEntries = ctxSnap?.memory ?? [];
  const pendingUsers = ctxSnap?.pending_user ?? [];

  const feedItems = useMemo<FeedItem[]>(() => {
    const out: FeedItem[] = [];
    if (filter === "all" || filter === "dialog") {
      dialogEntries.forEach((entry, idx) => {
        out.push({
          kind: "dialog",
          ts: entry.ts_ms,
          order: idx,
          key: `dlg-${entry.id}`,
          entry,
        });
      });
    }
    if (filter === "all") {
      streaming.messages.forEach((entry, idx) => {
        if (entry.kind === "chat" || entry.kind === "say" || entry.kind === "stream.note") {
          return;
        }
        out.push({
          kind: "message",
          ts: entry.ts_ms,
          order: idx,
          key: `msg-${entry.ts_ms}-${entry.from}-${entry.kind}-${idx}`,
          entry,
        });
      });
    }
    if (filter === "all" || filter === "ticks") {
      streaming.ticks.forEach((tick, idx) => {
        out.push({
          kind: "tick",
          ts: tick.started_ms,
          order: idx,
          key: `tick-${tick.id}`,
          tick,
        });
      });
    }
    out.sort((a, b) => {
      if (a.ts !== b.ts) return a.ts - b.ts;
      const rank = (k: FeedItem["kind"]) => (k === "dialog" ? 0 : k === "message" ? 1 : 2);
      if (a.kind !== b.kind) return rank(a.kind) - rank(b.kind);
      return a.order - b.order;
    });
    return out;
  }, [dialogEntries, filter, streaming.messages, streaming.ticks]);

  // Smart auto-scroll
  const feedRef = useRef<HTMLDivElement | null>(null);
  const isNearBottomRef = useRef(true);

  const handleFeedScroll = () => {
    const el = feedRef.current;
    if (!el) return;
    const near = el.scrollHeight - el.scrollTop - el.clientHeight < 52;
    isNearBottomRef.current = near;
    setIsNearBottom(near);
  };

  const scrollToBottom = useCallback((smooth = true) => {
    const el = feedRef.current;
    if (!el) return;
    el.scrollTo({ top: el.scrollHeight, behavior: smooth ? "smooth" : "auto" });
    isNearBottomRef.current = true;
    setIsNearBottom(true);
  }, []);

  const lastTick = streaming.ticks[streaming.ticks.length - 1];
  const feedSignature = `${feedItems.length}:${lastTick?.id ?? 0}:${lastTick?.status ?? ""}:${lastTick?.raw_output.length ?? 0}`;

  useEffect(() => {
    if (isNearBottomRef.current) {
      const el = feedRef.current;
      if (el) el.scrollTop = el.scrollHeight;
    }
  }, [feedSignature]);

  const jumpToTick = (tickId: number) => {
    if (filter === "dialog" || filter === "context") setFilter("all");
    window.requestAnimationFrame(() => {
      const el = feedRef.current?.querySelector(`[data-tick-id="${tickId}"]`) as HTMLElement | null;
      if (el) {
        el.scrollIntoView({ behavior: "smooth", block: "center" });
        setHighlightedTickId(tickId);
        window.setTimeout(() => {
          setHighlightedTickId((cur) => (cur === tickId ? null : cur));
        }, 1400);
      }
    });
  };

  // Gantt window (last 14 ticks)
  const laneCount = clamp(cfg.pipeline_depth, 1, 3);
  const ganttTicks = useMemo(() => streaming.ticks.slice(-14), [streaming.ticks]);
  const ganttWindow = useMemo(() => {
    if (ganttTicks.length === 0) {
      const end = anchorNowMs || Date.now();
      return { start: end - 5000, end, span: 5000, isLive: streaming.inflight > 0 };
    }
    let minStart = Infinity;
    let maxEnd = 0;
    for (const tk of ganttTicks) {
      if (tk.started_ms < minStart) minStart = tk.started_ms;
      const end =
        tk.status === "inflight"
          ? Math.max(anchorNowMs, tk.started_ms + 80)
          : tk.finished_ms ?? tk.started_ms + Math.max(tk.timing.tick_ms, 80);
      if (end > maxEnd) maxEnd = end;
    }
    if (streaming.inflight > 0) {
      const end = Math.max(anchorNowMs, maxEnd);
      const span = clamp(Math.max(5000, end - minStart + 250), 5000, 12000);
      return { start: end - span, end, span, isLive: true };
    }
    const end = maxEnd + 180;
    const span = clamp(Math.max(4000, end - minStart + 180), 4000, 15000);
    return { start: end - span, end, span, isLive: false };
  }, [anchorNowMs, ganttTicks, streaming.inflight]);

  const maxTickScaleMs = useMemo(() => {
    let m = Math.max(1000, cfg.lease_ttl_ms);
    for (const tk of streaming.ticks) {
      const total = tk.timing.tick_ms || (tk.finished_ms ? tk.finished_ms - tk.started_ms : 0);
      if (total > m) m = total;
    }
    return m;
  }, [cfg.lease_ttl_ms, streaming.ticks]);

  // Body telemetry for sidecar
  const sched = snap.topics["device/status/scheduler/status"]?.data ?? {};
  const rstat = snap.topics["device/status/robot/status"]?.data ?? {};
  const isLocked = Number(sched.is_locked ?? snap.joystick.islock ?? 1) === 1;
  const soc = snap.body_state.digest?.battery_soc;
  const obstacle = rstat.obstacle_dis ?? snap.body_state.digest?.obstacle_cm;
  const velocityRaw = rstat.velocity ?? snap.body_state.digest?.velocity_cms;
  const velocityNum = velocityRaw !== null && velocityRaw !== undefined ? Number(velocityRaw) : NaN;
  const mainFps = snap.video.main_fps;

  const modelValue = `${cfg.provider}::${cfg.model}`;
  const modelOptions = useMemo(() => {
    const exists = models.some((m) => `${m.provider}::${m.model}` === modelValue);
    if (exists) return models;
    return [
      {
        provider: cfg.provider,
        model: cfg.model,
        label: cfg.model,
        via: cfg.provider,
        available: true,
      },
      ...models,
    ];
  }, [cfg.model, cfg.provider, modelValue, models]);

  const pMeta = phaseMeta(streaming.phase, stats.live_hz, cfg.enabled);
  const supersededTotal = stats.dropped_stale_req + stats.dropped_stale_epoch;
  const hasHistory =
    streaming.ticks.length > 0 ||
    streaming.messages.length > 0 ||
    dialogEntries.length > 0 ||
    memoryEntries.length > 0;
  const lease = streaming.lease;
  const leaseActiveNow = Boolean(lease && liveLeaseRemainingMs > 0);
  const leaseGateLabel = !leaseActiveNow
    ? t("空闲", "Idle")
    : lease?.gate === "soft_paused"
      ? t("软暂停", "Soft paused")
      : lease?.gate === "yielded"
        ? t("已让权", "Yielded")
        : t("输出中", "Active");
  const leaseTone: "accent" | "warn" | "neutral" = !leaseActiveNow
    ? "neutral"
    : lease?.gate === "open"
      ? "accent"
      : "warn";

  const mainCamUrl = resolveDaemonUrl("/api/video/stream?camera=main");
  const ganttStepMs = ganttWindow.span <= 6000 ? 1000 : ganttWindow.span <= 10000 ? 2000 : 3000;
  const ganttGridMarks: Array<{ pct: number; label: string }> = [];
  for (let offset = ganttStepMs; offset < ganttWindow.span - 200; offset += ganttStepMs) {
    const pct = ((ganttWindow.span - offset) / ganttWindow.span) * 100;
    ganttGridMarks.push({ pct, label: `-${(offset / 1000).toFixed(0)}s` });
  }

  return (
    <div className={`agent-page-layout ${sidecarOpen ? "with-sidecar" : ""}`}>
      <div className="agent-frame-pane">
        <section className="st-console" aria-label={t("流式视觉子环监控台", "Streaming vision loop monitor")}>
          {/* Header */}
          <header className="st-head">
            <div className="st-head-left">
              <StatusDot tone={pMeta.tone} />
              <h2 className="st-title">{t("流式直连", "Streaming direct")}</h2>
              <span className={`st-phase st-tone-${pMeta.tone} mono`}>{pMeta.label}</span>
            </div>

            <div className="st-head-tools">
              <select
                className="ac-select st-model-select"
                aria-label={t("流式模型", "Streaming model")}
                value={modelValue}
                disabled={cfgBusy || !canControl}
                onChange={(e) => {
                  const [provider, model] = e.target.value.split("::");
                  if (provider && model) void patchConfig({ provider, model });
                }}
              >
                {modelOptions.map((m) => {
                  const val = `${m.provider}::${m.model}`;
                  return (
                    <option key={val} value={val} disabled={!m.available && val !== modelValue}>
                      {m.label}
                      {!m.available ? ` (${t("未配置", "unavailable")})` : ""}
                    </option>
                  );
                })}
              </select>

              <select
                className="ac-select ac-select-narrow"
                aria-label={t("思考深度", "Reasoning effort")}
                value={cfg.reasoning_effort}
                disabled={cfgBusy || !canControl}
                title={t("推理思考深度（建议不思考以压低延迟）", "Reasoning effort (none recommended for lowest latency)")}
                onChange={(e) =>
                  void patchConfig({ reasoning_effort: e.target.value as StreamingReasoningEffort })
                }
              >
                {EFFORT_OPTIONS.map((o) => (
                  <option key={o.value} value={o.value}>
                    {o.label}
                  </option>
                ))}
              </select>

              <Segmented<FeedFilter>
                compact
                ariaLabel={t("视图切换", "View switch")}
                value={filter}
                onChange={setFilter}
                options={[
                  { value: "all", label: t("全部", "All") },
                  { value: "dialog", label: t("对话", "Chat") },
                  { value: "ticks", label: t("帧流", "Ticks") },
                  { value: "context", label: t("上下文", "Context") },
                ]}
              />

              <label className="st-switch-wrap" title={cfg.enabled ? t("关闭流式模式", "Disable streaming") : t("开启流式模式", "Enable streaming")}>
                <span className="st-switch-text">{cfg.enabled ? t("已开", "On") : t("已关", "Off")}</span>
                <button
                  type="button"
                  role="switch"
                  aria-checked={cfg.enabled}
                  aria-label={t("切换流式模式", "Toggle streaming mode")}
                  className={`mini-switch st-mini-switch ${cfg.enabled ? "on" : ""}`}
                  disabled={cfgBusy || !canControl}
                  onClick={() => void patchConfig({ enabled: !cfg.enabled })}
                />
              </label>

              <button
                type="button"
                className="ac-head-btn"
                disabled={busy || !hasHistory || !canControl}
                onClick={() => void handleClear()}
                title={t("清空历史帧与通信记录", "Clear tick and message history")}
              >
                <Icon name="refresh" size={13} />
                <span className="st-btn-label">{t("清空", "Clear")}</span>
              </button>
              {!cfg.enabled && (
                <button
                  type="button"
                  className="ac-head-btn"
                  onClick={onOpenAgent}
                  title={t("切换到 Agent 对话页", "Switch to Agent tab")}
                >
                  <Icon name="sparkle" size={13} />
                  <span className="st-btn-label">Agent</span>
                </button>
              )}
              <button
                type="button"
                className="ac-head-btn"
                onClick={onOpenSettings}
                title={t("打开流式与 Agent 设置", "Open streaming and agent settings")}
              >
                <Icon name="settings" size={13} />
                <span className="st-btn-label">{t("设置", "Settings")}</span>
              </button>
            </div>
          </header>

          {/* Active goal / question / error strip */}
          {hasGoal || streaming.pending_question || streaming.last_error || pendingUsers.length > 0 ? (
            <div className={`st-banner ${streaming.last_error ? "is-danger" : streaming.pending_question ? "is-warn" : ""}`}>
              {hasGoal && streaming.goal && (
                <div className="st-banner-line">
                  <span className="st-banner-key">
                    {streaming.mode === "once" ? t("单步目标", "Single step") : t("当前目标", "Active goal")}
                  </span>
                  <span className="st-banner-val">{streaming.goal}</span>
                  {streaming.yield_source && (
                    <span className="st-banner-note">
                      {fmt("让权给 {0}", "Yielded to {0}", streaming.yield_source)}
                    </span>
                  )}
                </div>
              )}
              {pendingUsers.length > 0 && (
                <div className="st-banner-line">
                  <span className="st-banner-key">{t("待回复", "Pending")}</span>
                  <span className="st-banner-val">{pendingUsers[pendingUsers.length - 1].text}</span>
                </div>
              )}
              {streaming.pending_question && (
                <div className="st-banner-line">
                  <span className="st-banner-key">{t("待确认", "Question")}</span>
                  <span className="st-banner-val">{streaming.pending_question}</span>
                </div>
              )}
              {streaming.last_error && (
                <div className="st-banner-line">
                  <span className="st-banner-key">{t("最近错误", "Last error")}</span>
                  <span className="st-banner-val mono">{streaming.last_error}</span>
                </div>
              )}
            </div>
          ) : null}

          {/* Overlapped pipeline Gantt + KPI strip */}
          <div className="st-pipeline">
            <div className="st-kpis">
              <div className="st-kpi">
                <span className="st-kpi-label">{t("吞吐", "Rate")}</span>
                <strong className="st-kpi-val mono">
                  {stats.live_hz > 0 ? stats.live_hz.toFixed(1) : "0.0"} <small>Hz</small>
                </strong>
              </div>
              <div
                className="st-kpi"
                title={fmt(
                  "TTFT p95: {0} ms · 单帧 p50/p95: {1}/{2} ms",
                  "TTFT p95: {0} ms · Tick p50/p95: {1}/{2} ms",
                  stats.p95_ttft_ms,
                  stats.p50_tick_ms,
                  stats.p95_tick_ms,
                )}
              >
                <span className="st-kpi-label">TTFT p50</span>
                <strong className="st-kpi-val mono">
                  {stats.p50_ttft_ms > 0 ? stats.p50_ttft_ms : "--"} {stats.p50_ttft_ms > 0 && <small>ms</small>}
                </strong>
              </div>
              <div className="st-kpi">
                <span className="st-kpi-label">{t("在途", "In flight")}</span>
                <strong className="st-kpi-val mono">
                  {streaming.inflight}/{cfg.pipeline_depth}
                </strong>
              </div>
              <div
                className="st-kpi"
                title={fmt(
                  "已派发 {0} 帧 · 已完成 {1} 帧 · 无效输出 {2}",
                  "Dispatched {0} · Completed {1} · Invalid {2}",
                  stats.ticks_dispatched,
                  stats.ticks_completed,
                  stats.dropped_invalid,
                )}
              >
                <span className="st-kpi-label">{t("执行 / 覆盖", "Exec / stale")}</span>
                <strong className="st-kpi-val mono">
                  {stats.commands_executed} / {supersededTotal}
                </strong>
              </div>
            </div>

            <div className="st-gantt">
              <div className="st-gantt-tracks">
                {ganttGridMarks.map((m) => (
                  <span key={m.label} className="st-gantt-grid" style={{ left: `calc(30px + (100% - 30px) * ${m.pct / 100})` }} aria-hidden="true" />
                ))}
                {Array.from({ length: laneCount }, (_, laneIdx) => {
                  const laneTicks = ganttTicks.filter((tk) => (Math.max(1, tk.req_id) - 1) % laneCount === laneIdx);
                  return (
                    <div key={laneIdx} className="st-gantt-row">
                      <span className="st-gantt-lane-id mono">L{laneIdx + 1}</span>
                      <div className="st-gantt-lane">
                        {laneTicks.map((tk) => {
                          const rawEnd =
                            tk.status === "inflight"
                              ? Math.max(anchorNowMs, tk.started_ms + 40)
                              : tk.finished_ms ?? tk.started_ms + Math.max(tk.timing.tick_ms, 40);
                          const visStart = Math.max(tk.started_ms, ganttWindow.start);
                          const visEnd = Math.min(rawEnd, ganttWindow.end);
                          if (visEnd <= visStart) return null;
                          const leftPct = ((visStart - ganttWindow.start) / ganttWindow.span) * 100;
                          const widthPct = Math.max(1.2, ((visEnd - visStart) / ganttWindow.span) * 100);
                          const durMs = Math.max(1, rawEnd - tk.started_ms);
                          const ttftMs =
                            tk.timing.ttft_ms > 0
                              ? clamp(tk.timing.ttft_ms, 0, durMs)
                              : tk.status === "inflight"
                                ? durMs
                                : 0;
                          const ttftPct = clamp((ttftMs / durMs) * 100, 0, 100);
                          const statusInfo = tickStatusMeta(tk.status);
                          const tip = `#${tk.req_id} F${tk.frame_seq} · ${statusInfo.label} · ${Math.round(durMs)} ms${
                            tk.timing.ttft_ms > 0 ? ` (TTFT ${tk.timing.ttft_ms} ms)` : ""
                          }${tk.commands.length > 0 ? ` · ${tk.commands.join("; ")}` : ""}`;
                          return (
                            <button
                              key={tk.id}
                              type="button"
                              className={`st-gantt-bar is-${tk.status}`}
                              style={{ left: `${leftPct}%`, width: `${widthPct}%` }}
                              title={tip}
                              aria-label={tip}
                              onClick={() => jumpToTick(tk.id)}
                            >
                              {ttftPct > 0 && <span className="st-gantt-ttft" style={{ width: `${ttftPct}%` }} />}
                              {widthPct >= 6.5 && <span className="st-gantt-bar-label mono">#{tk.req_id}</span>}
                            </button>
                          );
                        })}
                      </div>
                    </div>
                  );
                })}
              </div>

              <div className="st-gantt-foot">
                <div className="st-legend">
                  <span className="st-legend-item">
                    <i className="st-swatch st-swatch-ttft-bar" />
                    {t("等待首字", "TTFT")}
                  </span>
                  <span className="st-legend-item">
                    <i className="st-swatch st-swatch-ok" />
                    {t("已执行", "Executed")}
                  </span>
                  <span className="st-legend-item">
                    <i className="st-swatch st-swatch-accent" />
                    {t("推理中", "In flight")}
                  </span>
                  <span className="st-legend-item">
                    <i className="st-swatch st-swatch-stale" />
                    {t("已覆盖", "Superseded")}
                  </span>
                </div>
                <span className="st-gantt-axis-note mono">
                  {t("窗口", "Window")} {(ganttWindow.span / 1000).toFixed(0)}s
                  {ganttWindow.isLive ? ` · ${t("实时", "live")}` : ""}
                </span>
              </div>
            </div>
          </div>

          {/* Unified chronological feed OR Context Inspector */}
          {filter === "context" ? (
            <div className="st-ctx-pane" data-allow-scroll="true">
              <div className="st-ctx-summary">
                <div className="st-kpi">
                  <span className="st-kpi-label">{t("当前模式", "Mode")}</span>
                  <strong className="st-kpi-val">{pMeta.label}</strong>
                </div>
                <div className="st-kpi">
                  <span className="st-kpi-label">{t("对话记忆", "Dialog")}</span>
                  <strong className="st-kpi-val mono">{dialogEntries.length}</strong>
                </div>
                <div className="st-kpi">
                  <span className="st-kpi-label">{t("场景记忆", "Memory")}</span>
                  <strong className="st-kpi-val mono">{memoryEntries.length}</strong>
                </div>
                <div className="st-kpi">
                  <span className="st-kpi-label">{t("估算规模", "Est. size")}</span>
                  <strong className="st-kpi-val mono">
                    ~{ctxSnap?.estimated_tokens ?? 0} <small>tok</small>
                  </strong>
                </div>
                <button
                  type="button"
                  className="ac-head-btn st-ctx-refresh"
                  onClick={() => {
                    void getStreamingContext().then(setFetchedContext).catch(() => {});
                  }}
                >
                  <Icon name="refresh" size={13} />
                  {t("刷新", "Refresh")}
                </button>
              </div>

              <section className="st-ctx-section">
                <div className="st-ctx-sec-head">
                  <h3>{t("当前目标与待回复", "Active goal & pending")}</h3>
                  {hasGoal && (
                    <button type="button" className="ac-head-btn" disabled={busy} onClick={() => void handleStop()}>
                      {t("清除目标", "Clear goal")}
                    </button>
                  )}
                </div>
                <div className="st-ctx-line">
                  <span className="muted">{t("目标", "Goal")}</span>
                  <strong>{ctxSnap?.goal ?? streaming.goal ?? t("无（持续监控待命）", "None (watching)")}</strong>
                </div>
                {pendingUsers.length > 0 && (
                  <div className="st-ctx-line">
                    <span className="st-tone-warn">{t("待回复", "Pending")}</span>
                    <span>{pendingUsers.map((p) => p.text).join(" / ")}</span>
                  </div>
                )}
              </section>

              <section className="st-ctx-section">
                <div className="st-ctx-sec-head">
                  <h3>DIALOG ({dialogEntries.length})</h3>
                </div>
                {dialogEntries.length === 0 ? (
                  <p className="muted text-sm">{t("暂无对话记录", "No dialog entries yet")}</p>
                ) : (
                  <ul className="st-ctx-list">
                    {dialogEntries.map((d) => (
                      <li key={d.id}>
                        <span className="mono muted">{formatClockMs(d.ts_ms)}</span>
                        <strong className={d.role === "assistant" ? "st-tone-accent" : ""}>
                          {d.speaker || actorLabel(d.role)}
                        </strong>
                        <span>{d.text}</span>
                      </li>
                    ))}
                  </ul>
                )}
              </section>

              <section className="st-ctx-section">
                <div className="st-ctx-sec-head">
                  <h3>MEMORY ({memoryEntries.length})</h3>
                </div>
                {memoryEntries.length === 0 ? (
                  <p className="muted text-sm">{t("暂无场景或事件记忆", "No memory entries yet")}</p>
                ) : (
                  <ul className="st-ctx-list">
                    {memoryEntries.map((m, i) => (
                      <li key={`${m.ts_ms}-${i}`}>
                        <span className="mono muted">{formatClockMs(m.ts_ms)}</span>
                        <span className="mono muted">{m.kind}</span>
                        <span>{m.text}</span>
                      </li>
                    ))}
                  </ul>
                )}
              </section>

              {(ctxSnap?.recent_actions.length ?? 0) > 0 && (
                <section className="st-ctx-section">
                  <div className="st-ctx-sec-head">
                    <h3>PREV</h3>
                  </div>
                  <div className="st-ctx-pre mono">{ctxSnap!.recent_actions.join(" | ")}</div>
                </section>
              )}

              <section className="st-ctx-section">
                <div className="st-ctx-sec-head">
                  <h3>{t("下一帧实际发送的 User Prompt", "Next User Prompt preview")}</h3>
                  {ctxSnap?.next_user_prompt && (
                    <button
                      type="button"
                      className="ac-head-btn"
                      onClick={() => void copyText("next-prompt", ctxSnap.next_user_prompt)}
                    >
                      {copiedKey === "next-prompt" ? t("已复制", "Copied") : t("复制", "Copy")}
                    </button>
                  )}
                </div>
                <pre className="st-ctx-pre mono">
                  {ctxSnap?.next_user_prompt || t("尚无预览，发一条消息或等待首帧触发后即显示。", "No preview yet.")}
                </pre>
              </section>

              <section className="st-ctx-section">
                <details className="st-details">
                  <summary>{t("System Prompt（含 SOUL 人设摘要）", "System Prompt (with SOUL excerpt)")}</summary>
                  <div className="st-details-body">
                    {ctxSnap?.system_prompt && (
                      <div>
                        <button
                          type="button"
                          className="ac-head-btn"
                          onClick={() => void copyText("sys-prompt", ctxSnap.system_prompt)}
                        >
                          {copiedKey === "sys-prompt" ? t("已复制", "Copied") : t("复制全文", "Copy")}
                        </button>
                      </div>
                    )}
                    <pre className="st-ctx-pre mono">
                      {ctxSnap?.system_prompt || t("开启流式模式后加载", "Loaded when streaming is enabled")}
                    </pre>
                  </div>
                </details>
              </section>
            </div>
          ) : (
          <div className="st-feed-wrap">
            <div className="st-feed" ref={feedRef} onScroll={handleFeedScroll} data-allow-scroll="true">
              {feedItems.length === 0 ? (
                <div className="st-empty">
                  <h3>{hasHistory ? t("当前过滤条件下无记录", "No entries match this filter") : t("尚无流式记录", "No streaming activity yet")}</h3>
                  <p className="muted">
                    {hasHistory
                      ? t("切换上方「全部」即可查看完整对话、帧流与状态记录。", "Switch back to All to inspect every turn and tick.")
                      : t("开启流式后原 Agent 模式将自动禁用；直接语音对 Beni 说话或在下方输入消息，即可直接对话、下发任务并持续监控上下文。", "When enabled, the original Agent mode is paused. Speak to Beni or type below to chat directly while streaming continuously tracks context.")}
                  </p>
                  {!cfg.enabled && !hasHistory && (
                    <button
                      type="button"
                      className="btn btn-primary"
                      disabled={cfgBusy || !canControl}
                      onClick={() => void patchConfig({ enabled: true })}
                    >
                      <Icon name="play" size={14} />
                      {t("开启流式模式", "Enable streaming mode")}
                    </button>
                  )}
                </div>
              ) : (
                feedItems.map((item) => {
                  if (item.kind === "dialog") {
                    const d = item.entry;
                    const isUser = d.role === "user";
                    return (
                      <div key={item.key} className={`st-msg-row ${isUser ? "is-out" : "is-in"}`}>
                        <div className={`st-msg-bubble ${isUser ? "is-out" : "is-in is-dialog"}`}>
                          <div className="st-msg-meta">
                            <span className="st-msg-route">{d.speaker || actorLabel(d.role)}</span>
                            <span className="muted">{d.source === "voice" ? t("语音", "Voice") : d.source === "ui" ? t("文本", "Text") : t("直连", "Direct")}</span>
                            <span className="st-msg-time mono">{formatClockMs(d.ts_ms)}</span>
                          </div>
                          <div className="st-msg-text">{d.text}</div>
                        </div>
                      </div>
                    );
                  }
                  if (item.kind === "message") {
                    const m = item.entry;
                    const outbound = (m.from === "dsh" || m.from === "ui" || m.from === "system") && m.to === "stream";
                    const km = messageKindLabel(m.kind);
                    return (
                      <div key={item.key} className={`st-msg-row ${outbound ? "is-out" : "is-in"}`}>
                        <div className={`st-msg-bubble ${outbound ? "is-out" : `is-in is-${km.tone}`}`}>
                          <div className="st-msg-meta">
                            <span className="st-msg-route">
                              {actorLabel(m.from)} → {actorLabel(m.to)}
                            </span>
                            <span className={`st-msg-kind st-tone-${km.tone}`}>{km.label}</span>
                            <span className="st-msg-time mono">{formatClockMs(m.ts_ms)}</span>
                          </div>
                          <div className="st-msg-text">{m.text}</div>
                        </div>
                      </div>
                    );
                  }

                  const tk = item.tick;
                  const sMeta = tickStatusMeta(tk.status);
                  const frameUrl = resolveDaemonUrl(`/api/streaming/frame/${tk.id}?t=${tk.started_ms}`);
                  const elapsedMs =
                    tk.status === "inflight"
                      ? Math.max(0, Math.round(anchorNowMs - tk.started_ms))
                      : tk.timing.tick_ms || (tk.finished_ms ? Math.max(0, tk.finished_ms - tk.started_ms) : 0);
                  const preMs = tk.timing.observe_ms + tk.timing.transport_ms;
                  const ttftSeg = tk.timing.ttft_ms > 0 ? Math.max(0, tk.timing.ttft_ms - preMs) : 0;
                  const tailSeg = Math.max(0, elapsedMs - Math.max(tk.timing.ttft_ms, preMs));
                  const barTotalPct = clamp((elapsedMs / maxTickScaleMs) * 100, 3, 100);
                  const prePct = elapsedMs > 0 ? (preMs / elapsedMs) * 100 : 0;
                  const ttftSegPct = elapsedMs > 0 ? (ttftSeg / elapsedMs) * 100 : 0;
                  const tailPct = elapsedMs > 0 ? (tailSeg / elapsedMs) * 100 : 100;
                  const rawTrim = tk.raw_output.trim();
                  const cmdJoined = tk.commands.join("\n").trim();
                  const hasExtraRaw = rawTrim.length > 0 && rawTrim !== cmdJoined;
                  const hasDetails =
                    Boolean(tk.telemetry_line) ||
                    tk.invalid_lines.length > 0 ||
                    Boolean(tk.finish_reason) ||
                    hasExtraRaw ||
                    tk.status !== "inflight";

                  return (
                    <article
                      key={item.key}
                      data-tick-id={tk.id}
                      className={`st-tick is-${tk.status} ${highlightedTickId === tk.id ? "is-highlighted" : ""}`}
                    >
                      <div className="st-tick-media">
                        {tk.has_frame ? (
                          <button
                            type="button"
                            className="st-thumb-btn"
                            onClick={() => setLightboxTick(tk)}
                            title={t("点击查看输入帧原图", "Click to view full-size input frame")}
                          >
                            <img src={frameUrl} loading="lazy" alt={`#${tk.req_id} F${tk.frame_seq}`} />
                          </button>
                        ) : (
                          <div className="st-thumb-empty mono">F{tk.frame_seq}</div>
                        )}
                      </div>

                      <div className="st-tick-body">
                        <div className="st-tick-meta">
                          <StatusDot tone={sMeta.tone} />
                          <strong className="mono">#{tk.req_id}</strong>
                          <span className="mono muted">F{tk.frame_seq}</span>
                          <span className="mono muted">{formatClockMs(tk.started_ms)}</span>
                          <span className={`st-tick-status st-tone-${sMeta.tone}`}>{sMeta.label}</span>
                          <span className="muted st-tick-model">
                            {tk.model}/{tk.reasoning_effort}
                            {tk.escalated ? ` · ${t("升级", "escalated")}` : ""}
                            {tk.dual_frame ? ` · ${t("双帧", "dual")}` : ""}
                          </span>
                        </div>

                        {tk.commands.length > 0 ? (
                          <pre className={`st-cmd-block mono is-${tk.status}`}>{tk.commands.join("\n")}</pre>
                        ) : rawTrim.length > 0 ? (
                          <pre className="st-cmd-block mono is-raw">{rawTrim}</pre>
                        ) : tk.status === "inflight" ? (
                          <div className="st-tick-note muted st-waiting">{t("等待模型首字输出…", "Waiting for first token…")}</div>
                        ) : tk.status === "error" ? (
                          <div className="st-tick-note st-tone-danger">{tk.error ?? t("请求失败", "Request failed")}</div>
                        ) : tk.status === "empty" ? (
                          <div className="st-tick-note st-tone-warn">
                            {t("模型未输出有效指令", "Model returned no valid commands")}
                            {tk.finish_reason ? ` (${tk.finish_reason})` : ""}
                          </div>
                        ) : (
                          <div className="st-tick-note muted">{t("已被更新的帧结果覆盖", "Superseded by a newer frame")}</div>
                        )}

                        {hasDetails && (
                          <details className="st-details">
                            <summary>
                              {t("细节", "Details")}
                              {tk.invalid_lines.length > 0 && (
                                <span className="st-tone-warn">
                                  {" "}
                                  · {fmt("{0} 行无效", "{0} invalid", tk.invalid_lines.length)}
                                </span>
                              )}
                              {tk.finish_reason && tk.finish_reason !== "stop" && (
                                <span className="muted"> · {tk.finish_reason}</span>
                              )}
                            </summary>
                            <div className="st-details-body">
                              {tk.telemetry_line && (
                                <div className="st-detail-row">
                                  <span className="muted">{t("遥测输入", "Telemetry")}</span>
                                  <code className="mono">{tk.telemetry_line}</code>
                                </div>
                              )}
                              {tk.user_prompt && (
                                <div className="st-detail-row">
                                  <div className="st-detail-head">
                                    <span className="muted">
                                      {fmt("发送的完整 Prompt（附图 {0} 张）", "Sent prompt ({0} img)", tk.image_count ?? (tk.has_frame ? 1 : 0))}
                                    </span>
                                    <button
                                      type="button"
                                      className="st-copy-mini"
                                      onClick={() => void copyText(`tk-${tk.id}`, tk.user_prompt)}
                                    >
                                      {copiedKey === `tk-${tk.id}` ? t("已复制", "Copied") : t("复制", "Copy")}
                                    </button>
                                  </div>
                                  <pre className="st-detail-pre st-detail-prompt mono">{tk.user_prompt}</pre>
                                </div>
                              )}
                              {hasExtraRaw && (
                                <div className="st-detail-row">
                                  <span className="muted">{t("原始输出", "Raw output")}</span>
                                  <pre className="st-detail-pre mono">{rawTrim}</pre>
                                </div>
                              )}
                              {tk.invalid_lines.length > 0 && (
                                <div className="st-detail-row">
                                  <span className="st-tone-warn">{t("忽略行", "Ignored lines")}</span>
                                  <pre className="st-detail-pre mono">{tk.invalid_lines.join("\n")}</pre>
                                </div>
                              )}
                              <div className="st-stage-grid mono">
                                <span>obs {tk.timing.observe_ms}ms</span>
                                <span>net {tk.timing.transport_ms}ms</span>
                                <span>ttft {tk.timing.ttft_ms}ms</span>
                                <span>line {tk.timing.line_ms}ms</span>
                                <span>disp {tk.timing.dispatch_ms}ms</span>
                                <span>tot {tk.timing.tick_ms}ms</span>
                              </div>
                              <div className="st-detail-foot muted mono">
                                {tk.provider}
                                {tk.finish_reason ? ` · finish=${tk.finish_reason}` : ""}
                              </div>
                            </div>
                          </details>
                        )}
                      </div>

                      <div className="st-tick-timing">
                        <div className="st-mini-bar-track" aria-hidden="true">
                          <div className={`st-mini-bar-fill is-${tk.status}`} style={{ width: `${barTotalPct}%` }}>
                            {prePct > 0 && <span className="st-seg-pre" style={{ width: `${prePct}%` }} />}
                            {ttftSegPct > 0 && <span className="st-seg-ttft" style={{ width: `${ttftSegPct}%` }} />}
                            {tailPct > 0 && <span className="st-seg-tail" style={{ width: `${tailPct}%` }} />}
                          </div>
                        </div>
                        <div className="st-tick-ms mono">{elapsedMs} ms</div>
                        <div className="st-tick-ttft mono muted">
                          {tk.timing.ttft_ms > 0 ? `TTFT ${tk.timing.ttft_ms} ms` : tk.status === "inflight" ? "..." : "--"}
                        </div>
                      </div>
                    </article>
                  );
                })
              )}
            </div>

            {!isNearBottom && feedItems.length > 4 && (
              <button type="button" className="st-jump-bottom" onClick={() => scrollToBottom(true)}>
                <Icon name="chevronDown" size={14} />
                {t("回到底部", "Latest")}
              </button>
            )}
          </div>
          )}

          {/* Bottom composer */}
          <form
            className="st-composer"
            onSubmit={(e) => {
              e.preventDefault();
              if (!cfg.enabled) return;
              void handleChat(false);
            }}
          >
            {!cfg.enabled && isIdle ? (
              <div className="st-composer-off">
                <span className="muted text-sm">
                  {t("流式模式当前已关闭。开启后将禁用原 Agent，支持直接对话与持续上下文监控。", "Streaming mode is off. Enable it to pause Agent and chat directly with live context monitoring.")}
                </span>
                <button
                  type="button"
                  className="btn btn-primary btn-sm"
                  disabled={cfgBusy || !canControl}
                  onClick={() => void patchConfig({ enabled: true })}
                >
                  {t("开启流式", "Enable")}
                </button>
              </div>
            ) : (
              <>
                <input
                  type="text"
                  className="st-composer-input"
                  value={inputText}
                  disabled={busy || !canControl}
                  onChange={(e) => setInputText(e.target.value)}
                  placeholder={
                    streaming.phase === "asking"
                      ? t("直接回复 Beni 的提问…", "Reply to Beni's question…")
                      : hasGoal
                        ? t("直接和 Beni 对话、补充引导，或点击替换目标…", "Chat, guide, or replace the active goal…")
                        : t("直接和 Beni 对话，或下达任务（如：帮我找红杯子）…", "Chat directly with Beni, or give a goal…")
                  }
                />
                <button
                  type="submit"
                  className="btn btn-primary btn-sm"
                  disabled={busy || !canControl || !inputText.trim()}
                >
                  <Icon name="send" size={13} />
                  {streaming.phase === "asking" ? t("回复", "Reply") : t("发送", "Send")}
                </button>
                {hasGoal ? (
                  <>
                    <button
                      type="button"
                      className="btn btn-subtle btn-sm"
                      disabled={busy || !canControl || !inputText.trim()}
                      onClick={() => void handleChat(true)}
                    >
                      {t("替换目标", "Replace")}
                    </button>
                    {(streaming.phase === "yielded" || streaming.phase === "soft_paused") && (
                      <button
                        type="button"
                        className="btn btn-subtle btn-sm"
                        disabled={busy || !canControl}
                        onClick={() => void handleResume()}
                      >
                        <Icon name="play" size={13} />
                        {t("继续", "Resume")}
                      </button>
                    )}
                    <button
                      type="button"
                      className="btn btn-sm st-btn-danger"
                      disabled={busy}
                      onClick={() => void handleStop()}
                      title={t("停止当前运动并返回持续监控", "Stop motion and return to watching")}
                    >
                      <Icon name="stop" size={13} />
                      {t("停止任务", "Stop")}
                    </button>
                  </>
                ) : (
                  <button
                    type="button"
                    className="btn btn-subtle btn-sm"
                    disabled={busy || !canControl}
                    onClick={() => void handleStart("once")}
                    title={t("立即执行一帧观察", "Run one immediate observation")}
                  >
                    {t("单步观察", "Observe")}
                  </button>
                )}
              </>
            )}
          </form>
        </section>
      </div>

      {/* Collapsible Right Sidecar */}
      {sidecarOpen && (
        <aside className="agent-sidecar" aria-label={t("流式监控伴随栏", "Streaming monitor sidebar")}>
          {/* Card 1: Live camera / 3D twin */}
          <div className="agent-sidecar-card">
            <div className="agent-sidecar-card-head">
              <Segmented<SidecarVisual>
                compact
                ariaLabel={t("实时视图", "Live view")}
                value={visual}
                onChange={setVisual}
                options={[
                  { value: "camera", label: t("实时镜头", "Camera") },
                  { value: "twin", label: t("3D 孪生", "3D twin") },
                ]}
              />
              <span className="hw-item text-sm muted mono">
                <StatusDot tone={robotConnected ? "ok" : "neutral"} />
                {visual === "camera" && robotConnected && !demoMode && typeof mainFps === "number" && mainFps > 0
                  ? `${mainFps.toFixed(0)} fps`
                  : snap.body_state.mode}
              </span>
            </div>
            {visual === "camera" ? (
              robotConnected && !demoMode ? (
                <div className="st-cam-box">
                  <img className="st-live-cam" src={mainCamUrl} alt={t("Beni 主摄像头实时画面", "Beni main camera feed")} />
                </div>
              ) : (
                <div className="st-cam-empty">
                  <span className="muted text-sm">
                    {demoMode
                      ? t("仿真模式无摄像头画面", "No camera feed in simulation mode")
                      : t("未连接机器人，暂无实时画面", "Connect a robot to view the live camera")}
                  </span>
                  <button type="button" className="btn btn-subtle btn-sm" onClick={() => setVisual("twin")}>
                    {t("查看 3D 孪生", "View 3D twin")}
                  </button>
                </div>
              )
            ) : (
              <Beni3DViewport snap={snap} colorMode={colorMode} height={220} onOpenSettings={onOpenSettings} />
            )}
          </div>

          {/* Card 2: Motion output & lease */}
          <div className="agent-sidecar-card">
            <div className="agent-sidecar-card-head">
              <span className="sub-heading">{t("运动输出与租约", "Motion and lease")}</span>
              <span className={`hw-item text-sm st-tone-${leaseTone}`}>
                <StatusDot tone={leaseTone} />
                <strong>{leaseGateLabel}</strong>
              </span>
            </div>
            <div className="agent-sidecar-body">
              <div className="st-dials">
                <StickDial
                  title={t("底盘", "Chassis")}
                  x={leaseActiveNow && lease ? lease.turn : 0}
                  y={leaseActiveNow && lease ? -lease.forward : 0}
                  xLabel="T"
                  yLabel="F"
                  xVal={leaseActiveNow && lease ? lease.turn : 0}
                  yVal={leaseActiveNow && lease ? lease.forward : 0}
                  active={leaseActiveNow}
                  tone={leaseTone}
                />
                <StickDial
                  title={t("云台", "Gimbal")}
                  x={leaseActiveNow && lease ? lease.gimbal_yaw : 0}
                  y={leaseActiveNow && lease ? -lease.pitch : 0}
                  xLabel="G"
                  yLabel="P"
                  xVal={leaseActiveNow && lease ? lease.gimbal_yaw : 0}
                  yVal={leaseActiveNow && lease ? lease.pitch : 0}
                  active={leaseActiveNow}
                  tone={leaseTone}
                />
              </div>

              <div className="st-ttl">
                <div className="st-ttl-head text-sm">
                  <span className="muted">{t("速度租约 TTL", "Velocity lease TTL")}</span>
                  <span className="mono">
                    {leaseActiveNow
                      ? `${liveLeaseRemainingMs} / ${cfg.lease_ttl_ms} ms`
                      : fmt("空闲 · {0} ms", "Idle · {0} ms", cfg.lease_ttl_ms)}
                  </span>
                </div>
                <div className="st-ttl-track" aria-hidden="true">
                  {rampRatio > 0 && rampRatio < 1 && (
                    <span className="st-ttl-ramp" style={{ left: `${rampRatio * 100}%` }} />
                  )}
                  <div
                    className={`st-ttl-fill is-${leaseTone}`}
                    style={{ width: `${(leaseRatio * 100).toFixed(1)}%` }}
                  />
                </div>
              </div>

              <div className="dsh-sidecar-metrics">
                <div>
                  <span className="text-sm muted">{t("姿态", "Posture")}</span>
                  <strong>{isLocked ? t("趴下", "Folded") : t("站立", "Standing")}</strong>
                </div>
                <div>
                  <span className="text-sm muted">{t("速度", "Speed")}</span>
                  <strong className="mono">
                    {Number.isFinite(velocityNum) ? `${(velocityNum / 100).toFixed(2)} m/s` : "--"}
                  </strong>
                </div>
                <div>
                  <span className="text-sm muted">{t("前向障碍", "Front obstacle")}</span>
                  <strong className="mono">
                    {obstacle !== null && obstacle !== undefined ? `${String(obstacle)} cm` : "--"}
                  </strong>
                </div>
                <div>
                  <span className="text-sm muted">{t("电量", "Battery")}</span>
                  <strong className="mono">
                    {soc !== null && soc !== undefined ? `${String(soc)}%` : "--"}
                  </strong>
                </div>
              </div>
            </div>
          </div>

          {/* Card 3: Latency trend & live parameters */}
          <div className="agent-sidecar-card">
            <div className="agent-sidecar-card-head">
              <span className="sub-heading">{t("延迟趋势与参数", "Latency and tuning")}</span>
              {stats.p95_tick_ms > 0 && (
                <span className="text-sm muted mono">p95 {stats.p95_tick_ms} ms</span>
              )}
            </div>
            <div className="agent-sidecar-body">
              <LatencyChart points={streaming.latency_history} ttlMs={cfg.lease_ttl_ms} />

              <div className="st-params">
                <div className="st-param-row">
                  <span className="text-sm">{t("并发深度", "Pipeline depth")}</span>
                  <Segmented<number>
                    compact
                    ariaLabel={t("并发深度", "Pipeline depth")}
                    value={cfg.pipeline_depth}
                    onChange={(v) => void patchConfig({ pipeline_depth: v })}
                    options={[
                      { value: 1, label: "1", disabled: cfgBusy || !canControl },
                      { value: 2, label: "2", disabled: cfgBusy || !canControl },
                      { value: 3, label: "3", disabled: cfgBusy || !canControl },
                    ]}
                  />
                </div>

                <label className="st-param-slider">
                  <div className="st-param-head text-sm">
                    <span>{t("目标节拍", "Target tick")}</span>
                    <span className="mono">{draftTickMs} ms</span>
                  </div>
                  <input
                    type="range"
                    min={120}
                    max={2000}
                    step={20}
                    value={draftTickMs}
                    disabled={cfgBusy || !canControl}
                    onChange={(e) => setDraftTickMs(Number(e.target.value))}
                    onPointerUp={() => {
                      if (draftTickMs !== cfg.target_tick_ms) void patchConfig({ target_tick_ms: draftTickMs });
                    }}
                    onKeyUp={() => {
                      if (draftTickMs !== cfg.target_tick_ms) void patchConfig({ target_tick_ms: draftTickMs });
                    }}
                    onBlur={() => {
                      if (draftTickMs !== cfg.target_tick_ms) void patchConfig({ target_tick_ms: draftTickMs });
                    }}
                  />
                </label>

                <label className="st-param-slider">
                  <div className="st-param-head text-sm">
                    <span>{t("速度租约 TTL", "Lease TTL")}</span>
                    <span className="mono">{draftTtlMs} ms</span>
                  </div>
                  <input
                    type="range"
                    min={300}
                    max={3000}
                    step={100}
                    value={draftTtlMs}
                    disabled={cfgBusy || !canControl}
                    onChange={(e) => setDraftTtlMs(Number(e.target.value))}
                    onPointerUp={() => {
                      if (draftTtlMs !== cfg.lease_ttl_ms) void patchConfig({ lease_ttl_ms: draftTtlMs });
                    }}
                    onKeyUp={() => {
                      if (draftTtlMs !== cfg.lease_ttl_ms) void patchConfig({ lease_ttl_ms: draftTtlMs });
                    }}
                    onBlur={() => {
                      if (draftTtlMs !== cfg.lease_ttl_ms) void patchConfig({ lease_ttl_ms: draftTtlMs });
                    }}
                  />
                </label>

                <label className="st-param-slider">
                  <div className="st-param-head text-sm">
                    <span>{t("速度比例", "Speed scale")}</span>
                    <span className="mono">{Math.round(draftSpeed * 100)}%</span>
                  </div>
                  <input
                    type="range"
                    min={0.2}
                    max={1.0}
                    step={0.05}
                    value={draftSpeed}
                    disabled={cfgBusy || !canControl}
                    onChange={(e) => setDraftSpeed(Number(e.target.value))}
                    onPointerUp={() => {
                      if (Math.abs(draftSpeed - cfg.speed_scale) > 0.001) {
                        void patchConfig({ speed_scale: draftSpeed });
                      }
                    }}
                    onKeyUp={() => {
                      if (Math.abs(draftSpeed - cfg.speed_scale) > 0.001) {
                        void patchConfig({ speed_scale: draftSpeed });
                      }
                    }}
                    onBlur={() => {
                      if (Math.abs(draftSpeed - cfg.speed_scale) > 0.001) {
                        void patchConfig({ speed_scale: draftSpeed });
                      }
                    }}
                  />
                </label>

                <label className="st-param-row st-param-toggle">
                  <span className="text-sm">{t("双帧输入", "Dual-frame input")}</span>
                  <button
                    type="button"
                    role="switch"
                    aria-checked={cfg.dual_frame}
                    className={`mini-switch ${cfg.dual_frame ? "on" : ""}`}
                    disabled={cfgBusy || !canControl}
                    onClick={() => void patchConfig({ dual_frame: !cfg.dual_frame })}
                  />
                </label>

                <label className="st-param-row st-param-toggle">
                  <span className="text-sm">{t("持续上下文监控", "Continuous watch")}</span>
                  <button
                    type="button"
                    role="switch"
                    aria-checked={cfg.continuous_watch ?? true}
                    className={`mini-switch ${(cfg.continuous_watch ?? true) ? "on" : ""}`}
                    disabled={cfgBusy || !canControl}
                    onClick={() => void patchConfig({ continuous_watch: !(cfg.continuous_watch ?? true) })}
                  />
                </label>

                {(cfg.continuous_watch ?? true) && (
                  <label className="st-param-slider">
                    <div className="st-param-head text-sm">
                      <span>{t("监控间隔", "Watch interval")}</span>
                      <span className="mono">{draftWatchMs} ms</span>
                    </div>
                    <input
                      type="range"
                      min={1000}
                      max={15000}
                      step={500}
                      value={draftWatchMs}
                      disabled={cfgBusy || !canControl}
                      onChange={(e) => setDraftWatchMs(Number(e.target.value))}
                      onPointerUp={() => {
                        if (draftWatchMs !== cfg.watch_tick_ms) void patchConfig({ watch_tick_ms: draftWatchMs });
                      }}
                      onKeyUp={() => {
                        if (draftWatchMs !== cfg.watch_tick_ms) void patchConfig({ watch_tick_ms: draftWatchMs });
                      }}
                      onBlur={() => {
                        if (draftWatchMs !== cfg.watch_tick_ms) void patchConfig({ watch_tick_ms: draftWatchMs });
                      }}
                    />
                  </label>
                )}
              </div>
            </div>
          </div>
        </aside>
      )}

      {lightboxTick && (
        <FrameLightbox
          tick={lightboxTick}
          src={resolveDaemonUrl(`/api/streaming/frame/${lightboxTick.id}?t=${lightboxTick.started_ms}`)}
          onClose={() => setLightboxTick(null)}
        />
      )}
    </div>
  );
};

/** Compact embedded direct-chat console shown in VoiceTab when exclusive streaming mode is active. */
export const StreamingDirectPane: React.FC<{
  streaming: StreamingStatusSnapshot;
  role: UiRole;
  compact?: boolean;
  onStreamingChange: (next: StreamingStatusSnapshot) => void;
  onOpenMonitor?: () => void;
  onCollapse?: () => void;
  notify: (msg: string) => void;
}> = ({ streaming, role, compact, onStreamingChange, onOpenMonitor, onCollapse, notify }) => {
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const logRef = useRef<HTMLDivElement | null>(null);
  const dialog = streaming.context?.dialog ?? [];
  const pending = streaming.context?.pending_user ?? [];
  const meta = phaseMeta(streaming.phase, streaming.stats.live_hz, streaming.config.enabled);
  const hasGoal = Boolean(streaming.goal && streaming.goal.trim()) && streaming.phase !== "idle" && streaming.phase !== "watching";

  useEffect(() => {
    const el = logRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [dialog.length, pending.length]);

  const send = async () => {
    const msg = text.trim();
    if (!msg || busy) return;
    setBusy(true);
    try {
      const next = await chatStreaming(msg, { role });
      onStreamingChange(next);
      setText("");
    } catch (err) {
      notify(String(err instanceof Error ? err.message : err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className={`ac-root st-direct-root ${compact ? "is-compact" : ""}`}>
      <div className="ac-head">
        <StatusDot tone={meta.tone} />
        <h2 className="ac-title">{t("流式直连", "Streaming direct")}</h2>
        <span className={`st-phase st-tone-${meta.tone} mono`}>{meta.label}</span>
        <div className="ac-head-tools">
          {onOpenMonitor && (
            <button type="button" className="ac-head-btn" onClick={onOpenMonitor}>
              <Icon name="waveform" size={13} />
              <span className="ac-btn-label">{t("监控与上下文", "Monitor")}</span>
            </button>
          )}
          {onCollapse && (
            <button type="button" className="ac-icon-btn" onClick={onCollapse} aria-label={t("收起", "Collapse")}>
              <Icon name="close" size={14} />
            </button>
          )}
        </div>
      </div>

      {hasGoal && streaming.goal && (
        <div className="st-banner">
          <div className="st-banner-line">
            <span className="st-banner-key">{t("目标", "Goal")}</span>
            <span className="st-banner-val">{streaming.goal}</span>
            <button
              type="button"
              className="st-copy-mini"
              disabled={busy}
              onClick={() => void stopStreamingTask(t("用户在主页停止任务", "Stopped")).then(onStreamingChange).catch(() => {})}
            >
              {t("停止", "Stop")}
            </button>
          </div>
        </div>
      )}

      <div className="st-feed st-direct-log" ref={logRef} data-allow-scroll="true">
        {dialog.length === 0 ? (
          <div className="st-empty">
            <p className="muted">
              {t("流式模式已接管（原 Agent 已禁用）。直接语音说话或在这里输入即可与 Beni 对话。", "Streaming mode is active (Agent disabled). Speak or type below to chat directly.")}
            </p>
          </div>
        ) : (
          dialog.map((d) => {
            const isUser = d.role === "user";
            return (
              <div key={d.id} className={`st-msg-row ${isUser ? "is-out" : "is-in"}`}>
                <div className={`st-msg-bubble ${isUser ? "is-out" : "is-in is-dialog"}`}>
                  <div className="st-msg-meta">
                    <span className="st-msg-route">{d.speaker || actorLabel(d.role)}</span>
                    <span className="st-msg-time mono">{formatClockMs(d.ts_ms)}</span>
                  </div>
                  <div className="st-msg-text">{d.text}</div>
                </div>
              </div>
            );
          })
        )}
        {pending.length > 0 && (
          <div className="st-msg-row is-in">
            <div className="st-tick-note muted st-waiting">{t("Beni 正在结合画面思考回复…", "Thinking with live view…")}</div>
          </div>
        )}
      </div>

      <form
        className="st-composer"
        onSubmit={(e) => {
          e.preventDefault();
          void send();
        }}
      >
        <input
          type="text"
          className="st-composer-input"
          value={text}
          disabled={busy}
          onChange={(e) => setText(e.target.value)}
          placeholder={t("直接和 Beni 对话或下达任务…", "Chat or give Beni a goal…")}
        />
        <button type="submit" className="btn btn-primary btn-sm" disabled={busy || !text.trim()}>
          <Icon name="send" size={13} />
          {t("发送", "Send")}
        </button>
      </form>
    </div>
  );
};
