import { t, fmt } from "../i18n";
import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import {
  apiRequest,
  dshConsoleRequest,
  resolveDaemonUrl,
  uploadVoiceAudio,
  type DshConsoleImage,
  type DshConsoleItem,
  type DshConsoleModel,
  type DshConsoleToolCall,
  type DshConsoleOptions,
  type DshConsoleSessionSummary,
  type DshStatusSnapshot,
  type MailboxStatusSnapshot,
  type OmniPublicStatus,
  type UiRole,
} from "../api";
import type { HandsFreeVoiceState } from "../hooks/useHandsFreeVoice";
import { selectAgentModel } from "../agentModel";
import { openAudioInputStream } from "../hooks/audioInput";
import { MicPickerPopoverButton } from "./MicDevicePicker";
import { Icon, StatusDot } from "./ui";

export interface AgentLivePreview {
  key: string;
  role: "assistant" | "user" | "tool" | "error";
  text: string;
  toolName?: string;
  running: boolean;
}

interface AgentConsoleProps {
  role: UiRole;
  demoMode: boolean;
  omni: OmniPublicStatus | null;
  onOmniChange: (next: OmniPublicStatus) => void;
  handsFree: HandsFreeVoiceState;
  dshStatus: DshStatusSnapshot | null;
  onDshStatusChange: (next: DshStatusSnapshot) => void;
  onOpenFullAgent?: (sessionId?: string | null) => void;
  onOpenDshSettings: () => void;
  onOpenVoiceSettings: () => void;
  onActiveSessionChange?: (sessionId: string | null) => void;
  onLatestActivity?: (preview: AgentLivePreview | null) => void;
  onCollapse?: () => void;
  /** Compact floating mode: slim single-line composer (hides dropdown row) and cleaner header for small overlay sizes. */
  compact?: boolean;
  notify: (msg: string) => void;
  /** Extra controls appended to the header utility cluster (e.g. shrink/expand buttons or debug toggle). */
  headerExtra?: React.ReactNode;
  /** Overlay rendered above the console body, below the header (e.g. the legacy direct-voice debug drawer). */
  drawer?: React.ReactNode;
}

const PRESET_LABEL: Record<string, string> = {
  "beni-companion": t("Beni 语音陪伴", "Beni voice companion"),
  "beni-dev": t("Beni 工程联调", "Beni engineering"),
  standard: t("标准编程", "Standard coding"),
  ptc: t("PTC 代码模式", "PTC code mode"),
  minimal: t("精简模式", "Minimal"),
  cordis: t("Cordis 开发", "Cordis development"),
};

const omniModelLabels: Record<string, [name: string, zh: string, en: string]> = {
  "qwen3.8-omni-flash-realtime": ["Qwen3.8 Omni Realtime", "百炼实时语音", "Bailian real-time voice"],
  "qwen-audio-3.1-realtime-flash": ["Qwen-Audio-3.1-Realtime-Flash", "超低延迟实时语音", "Ultra-low-latency real-time voice"],
};

function modelLabel(model: DshConsoleModel): string {
  if (model.provider === "deepseek-official") return model.name + t("（密钥）", " (API)");
  if (model.provider === "deepseek-account") return model.name + t("（账号）", " (Account)");
  const label = model.provider === "ohmybeni-omni" && Object.hasOwn(omniModelLabels, model.id)
    ? omniModelLabels[model.id] : undefined;
  if (!label) return model.name;
  const [name, zh, en] = label;
  if (model.name !== name && model.name !== `${name} (${zh})`) return model.name;
  return `${name} (${t(zh, en)})`;
}

function shortToolArgs(raw: string): string {
  try {
    const obj = JSON.parse(raw || "{}") as Record<string, unknown>;
    const summary =
      obj.text ?? obj.preset ?? obj.kind ?? obj.camera ?? obj.skill ?? obj.reason ?? obj.command ?? obj.file_path;
    if (typeof summary === "string" && summary.trim()) return summary.slice(0, 96);
    const keys = Object.keys(obj);
    return keys.length ? JSON.stringify(obj).slice(0, 96) : "";
  } catch {
    return (raw || "").slice(0, 96);
  }
}

function prettyToolArgs(raw: string): string {
  try {
    const obj = JSON.parse(raw || "{}") as unknown;
    return JSON.stringify(obj, null, 2);
  } catch {
    return raw || "{}";
  }
}

/** Compact Beni face badge that anchors every assistant utterance. */
export const BeniBadge: React.FC = () => (
  <span className="ac-avatar" aria-hidden="true">
    <i />
    <i />
  </span>
);

const ChevronIcon: React.FC = () => (
  <svg
    className="ac-tool-chevron"
    width={12}
    height={12}
    viewBox="0 0 24 24"
    fill="none"
    stroke="currentColor"
    strokeWidth={2.2}
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
  >
    <path d="m6 9 6 6 6-6" />
  </svg>
);

/** Inline camera thumbnails (e.g. what `beni_look` returned); click to inspect the full frame. */
const ShotStrip: React.FC<{
  images: DshConsoleImage[];
  align?: "start" | "end";
  onOpen: (img: DshConsoleImage) => void;
}> = ({ images, align = "start", onOpen }) => {
  const [failed, setFailed] = useState<ReadonlySet<string>>(() => new Set());
  return (
    <div className={`ac-shots ${align === "end" ? "end" : ""}`}>
      {images.map((img) =>
        failed.has(img.id) ? (
          <span key={img.id} className="ac-shot ac-shot-missing" title={img.name ?? img.id}>
            <Icon name="eyeOff" size={15} />
            {t("图像不可用", "Image unavailable")}
          </span>
        ) : (
          <button
            key={img.id}
            type="button"
            className="ac-shot"
            onClick={() => onOpen(img)}
            title={fmt("{0} · 点击查看原图", "{0} · View original", img.name ?? t("Beni 视觉快照", "Beni camera snapshot"))}
          >
            <img
              src={resolveDaemonUrl(img.url)}
              alt={img.name ?? t("Beni 视觉快照", "Beni camera snapshot")}
              loading="lazy"
              draggable={false}
              onError={() => setFailed((prev) => new Set(prev).add(img.id))}
            />
          </button>
        ),
      )}
    </div>
  );
};

const Lightbox: React.FC<{ image: DshConsoleImage; onClose: () => void }> = ({ image, onClose }) => {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const src = resolveDaemonUrl(image.url);
  return createPortal(
    <div className="lightbox" role="dialog" aria-modal="true" aria-label={t("视觉快照原图", "Full-size snapshot")} onClick={onClose}>
      <figure className="lightbox-frame" onClick={(e) => e.stopPropagation()}>
        <img src={src} alt={image.name ?? t("Beni 视觉快照", "Beni camera snapshot")} />
        <figcaption className="lightbox-bar">
          <span className="lightbox-name">{image.name ?? t("Beni 视觉快照", "Beni camera snapshot")}</span>
          <span className="lightbox-meta">{image.mediaType}</span>
          {!src.startsWith("data:") && (
            <a href={src} target="_blank" rel="noopener noreferrer" className="lightbox-link">
              {t("新标签打开", "Open in a new tab")}
              <Icon name="externalLink" size={12} />
            </a>
          )}
          <button type="button" className="lightbox-close" onClick={onClose} aria-label={t("关闭原图", "Close original")}>
            <Icon name="close" size={15} />
          </button>
        </figcaption>
      </figure>
    </div>,
    document.body,
  );
};

function renderSimpleText(text: string): React.ReactNode {
  const blocks = text.split(/(```[\s\S]*?```)/g);
  return blocks.map((part, idx) => {
    if (part.startsWith("```") && part.endsWith("```")) {
      const code = part.replace(/^```[^\n]*\n?/, "").replace(/\n?```$/, "");
      return (
        <pre key={idx} className="ac-code">
          <code>{code}</code>
        </pre>
      );
    }
    const lines = part.split("\n");
    return (
      <React.Fragment key={idx}>
        {lines.map((line, i) => (
          <React.Fragment key={i}>
            {line}
            {i < lines.length - 1 ? <br /> : null}
          </React.Fragment>
        ))}
      </React.Fragment>
    );
  });
}

export const AgentConsole: React.FC<AgentConsoleProps> = ({
  role,
  demoMode,
  omni,
  onOmniChange,
  handsFree,
  dshStatus,
  onDshStatusChange,
  onOpenFullAgent,
  onOpenDshSettings,
  onOpenVoiceSettings,
  onActiveSessionChange,
  onLatestActivity,
  onCollapse,
  compact = false,
  notify,
  headerExtra,
  drawer,
}) => {
  const [items, setItems] = useState<DshConsoleItem[]>([]);
  const [sessionId, setSessionId] = useState<string | null>(null);
  const [running, setRunning] = useState(false);
  const [mailboxPendingCount, setMailboxPendingCount] = useState(0);
  const [options, setOptions] = useState<DshConsoleOptions | null>(null);
  const [sessions, setSessions] = useState<DshConsoleSessionSummary[]>([]);
  const [input, setInput] = useState("");
  const [pendingUserText, setPendingUserText] = useState<string | null>(null);
  const [startingDsh, setStartingDsh] = useState(false);
  const [sending, setSending] = useState(false);
  const [changingModel, setChangingModel] = useState(false);
  const modelRevision = useRef(0);
  const [recording, setRecording] = useState(false);
  const [uploadingAudio, setUploadingAudio] = useState(false);
  const [bridgeError, setBridgeError] = useState<string | null>(null);
  const [lightbox, setLightbox] = useState<DshConsoleImage | null>(null);
  const closeLightbox = useCallback(() => setLightbox(null), []);
  const composingRef = useRef(false);
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const cursorRef = useRef(0);
  const sessionIdRef = useRef<string | null>(null);
  const mediaRecorderRef = useRef<MediaRecorder | null>(null);
  const mediaChunksRef = useRef<Blob[]>([]);

  /** Browser simulation ships a scripted stand-in bridge so the console stays explorable without a daemon. */
  const simulated = demoMode && dshStatus?.mode !== "external";
  const consoleReady = simulated || Boolean(dshStatus?.console_ready && dshStatus?.state === "running");

  useEffect(() => {
    sessionIdRef.current = sessionId;
    // Simulated session ids mean nothing to the standalone Agent page
    onActiveSessionChange?.(simulated ? null : sessionId);
  }, [sessionId, simulated, onActiveSessionChange]);

  const refreshModel = useCallback(async () => {
    const revision = ++modelRevision.current;
    try {
      const opt = await dshConsoleRequest<DshConsoleOptions>("/options");
      if (revision === modelRevision.current) setOptions(opt);
    } catch (e) {
      if (revision === modelRevision.current) setBridgeError((e as Error).message);
    }
  }, []);

  // Settings can change the worker without changing the session ID.
  const workerKey = JSON.stringify([omni?.voice_architecture, omni?.worker_provider,
    omni?.worker_model, omni?.worker_reasoning_effort]);
  const previousWorker = useRef(workerKey);
  useEffect(() => {
    if (previousWorker.current === workerKey) return;
    previousWorker.current = workerKey;
    if (consoleReady && options && !changingModel) void refreshModel();
  }, [workerKey, consoleReady, options, changingModel, refreshModel]);

  const loadMeta = useCallback(async () => {
    if (!consoleReady) return;
    const revision = ++modelRevision.current;
    try {
      const [opt, sess] = await Promise.all([
        dshConsoleRequest<DshConsoleOptions>("/options"),
        dshConsoleRequest<{ sessionId: string | null; items: DshConsoleSessionSummary[] }>("/sessions"),
      ]);
      if (revision === modelRevision.current) setOptions(opt);
      setSessions(sess.items ?? []);
      if (opt.sessionId) setSessionId(opt.sessionId);
      setRunning(Boolean(opt.running));
      setBridgeError(null);
    } catch (e) {
      setBridgeError((e as Error).message);
    }
  }, [consoleReady]);

  // Initial snapshot + continuous long-poll loop while DSH console bridge is ready
  useEffect(() => {
    if (!consoleReady) {
      setRunning(false);
      return;
    }
    let cancelled = false;
    const ac = new AbortController();
    cursorRef.current = 0;

    const loop = async () => {
      try {
        const init = await dshConsoleRequest<{
          sessionId: string | null;
          running: boolean;
          items: DshConsoleItem[];
          cursor: number;
          mailbox?: MailboxStatusSnapshot;
        }>("/events", { signal: ac.signal });
        if (cancelled) return;
        // /events restores the saved session. Before it resolves, /options
        // on older bridges can return the catalog default instead.
        void loadMeta();
        setSessionId(init.sessionId ?? null);
        setRunning(Boolean(init.running));
        setMailboxPendingCount(init.mailbox?.pendingCount ?? 0);
        setItems(init.items ?? []);
        cursorRef.current = init.cursor ?? 0;
        setBridgeError(null);
      } catch (e) {
        if (!cancelled) setBridgeError((e as Error).message);
        return;
      }

      while (!cancelled) {
        try {
          const poll = await dshConsoleRequest<{
            sessionId: string | null;
            running: boolean;
            items: DshConsoleItem[];
            cursor: number;
            mailbox?: MailboxStatusSnapshot;
          }>(`/events?after=${cursorRef.current}&wait=20`, { signal: ac.signal });
          if (cancelled) return;
          if (poll.sessionId !== sessionIdRef.current) {
            // Session switched or created -> reload full snapshot cleanly
            setSessionId(poll.sessionId ?? null);
            const snap = await dshConsoleRequest<{
              sessionId: string | null;
              running: boolean;
              items: DshConsoleItem[];
              cursor: number;
              mailbox?: MailboxStatusSnapshot;
            }>("/events", { signal: ac.signal });
            if (cancelled) return;
            setItems(snap.items ?? []);
            cursorRef.current = snap.cursor ?? 0;
            setRunning(Boolean(snap.running));
            setMailboxPendingCount(snap.mailbox?.pendingCount ?? 0);
            setPendingUserText(null);
            void loadMeta();
            continue;
          }
          setRunning(Boolean(poll.running));
          if (poll.mailbox) {
            setMailboxPendingCount(poll.mailbox.pendingCount ?? 0);
          }
          if (poll.items?.some(item => item.kind === "turn" && item.phase === "end")) {
            void refreshModel();
          }
          if (poll.items?.length) {
            setItems((prev) => {
              const seen = new Set(prev.map((x) => x.seq));
              const merged = [...prev];
              for (const item of poll.items) {
                if (!seen.has(item.seq)) merged.push(item);
              }
              return merged.slice(-400);
            });
            setPendingUserText(null);
          }
          cursorRef.current = Math.max(cursorRef.current, poll.cursor ?? 0);
          setBridgeError(null);
        } catch (e) {
          if (cancelled || ac.signal.aborted) return;
          setBridgeError((e as Error).message);
          await new Promise((r) => setTimeout(r, 2000));
        }
      }
    };

    void loop();
    return () => {
      cancelled = true;
      ac.abort();
      modelRevision.current++;
    };
  }, [consoleReady, loadMeta, refreshModel]);

  useEffect(() => {
    const el = scrollRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [items.length, pendingUserText]);

  const toolResultsByCallId = useMemo(() => {
    const map = new Map<string, DshConsoleItem>();
    for (const item of items) {
      if (item.kind === "tool" && item.callId) {
        map.set(item.callId, item);
      }
    }
    return map;
  }, [items]);

  const visibleItems = useMemo(
    () =>
      items.filter(
        (it) =>
          it.kind === "user" ||
          it.kind === "assistant" ||
          it.kind === "approval" ||
          (it.kind === "turn" && it.phase === "end" && Boolean(it.error)),
      ),
    [items],
  );

  const latestActivity = useMemo<AgentLivePreview | null>(() => {
    if (!consoleReady) return null;
    if (pendingUserText) {
      return {
        key: `pending:${pendingUserText}`,
        role: "user",
        text: pendingUserText,
        running: true,
      };
    }
    for (let i = visibleItems.length - 1; i >= 0; i -= 1) {
      const it = visibleItems[i];
      if (it.kind === "assistant") {
        const cleanText = (it.text ?? "").replace(/\s+/g, " ").trim();
        if (cleanText) {
          return {
            key: `asst:${it.seq}:${cleanText.length}:${running ? 1 : 0}`,
            role: "assistant",
            text: cleanText,
            running,
          };
        }
        const lastCall = it.calls?.[it.calls.length - 1];
        if (lastCall) {
          const argHint = shortToolArgs(lastCall.args);
          return {
            key: `tool:${it.seq}:${lastCall.id}:${running ? 1 : 0}`,
            role: "tool",
            toolName: lastCall.name,
            text: argHint ? `${lastCall.name} · ${argHint}` : lastCall.name,
            running,
          };
        }
      } else if (it.kind === "user") {
        const cleanText = (it.text ?? "").replace(/\s+/g, " ").trim();
        if (cleanText) {
          return {
            key: `user:${it.seq}:${running ? 1 : 0}`,
            role: "user",
            text: cleanText,
            running,
          };
        }
      } else if (it.kind === "turn" && it.error) {
        return {
          key: `err:${it.seq}`,
          role: "error",
          text: String(it.error),
          running: false,
        };
      }
    }
    if (running) {
      return {
        key: "thinking",
        role: "assistant",
        text: t("正在思考…", "Thinking…"),
        running: true,
      };
    }
    return null;
  }, [consoleReady, pendingUserText, running, visibleItems]);

  const lastReportedKeyRef = useRef<string>("");
  useEffect(() => {
    if (!onLatestActivity) return;
    const nextKey = latestActivity ? `${latestActivity.key}|${latestActivity.text}` : "";
    if (nextKey === lastReportedKeyRef.current) return;
    lastReportedKeyRef.current = nextKey;
    onLatestActivity(latestActivity);
  }, [latestActivity, onLatestActivity]);

  const handleStartDsh = async () => {
    setStartingDsh(true);
    try {
      const res = await apiRequest<{ data: DshStatusSnapshot }>("/api/dsh/start", {
        method: "POST",
        role,
        body: { profile: dshStatus?.profile || "ohmybeni", port: dshStatus?.port || 8890 },
      });
      onDshStatusChange(res.data);
      notify(t("DeepSeek Harness 已启动并接入主页面控制台", "DeepSeek Harness started and connected to the dashboard console"));
    } catch (e) {
      notify(fmt("启动 DSH 失败: {0}", "Could not start DSH: {0}", (e as Error).message));
    } finally {
      setStartingDsh(false);
    }
  };

  const handleSend = async () => {
    const text = input.trim();
    if (!text || !consoleReady || sending || changingModel) return;
    setInput("");
    setPendingUserText(text);
    setSending(true);
    try {
      const timeZone = Intl.DateTimeFormat().resolvedOptions().timeZone;
      const res = await dshConsoleRequest<{ accepted: boolean; sessionId: string }>("/prompt", {
        method: "POST",
        body: { text, timeZone },
      });
      setRunning(true);
      if (res.sessionId && res.sessionId !== sessionId) {
        setSessionId(res.sessionId);
        void loadMeta();
      }
    } catch (e) {
      setPendingUserText(null);
      setInput(text);
      notify(fmt("发送给 Agent 失败: {0}", "Could not send to agent: {0}", (e as Error).message));
    } finally {
      setSending(false);
    }
  };

  const handleCancel = async () => {
    try {
      await dshConsoleRequest("/cancel", { method: "POST", body: {} });
      notify(t("已请求 Agent 停止当前生成", "Asked the agent to stop generating"));
    } catch (e) {
      notify(fmt("停止生成失败: {0}", "Could not stop generation: {0}", (e as Error).message));
    }
  };

  const handleNewSession = async (presetOverride?: string) => {
    try {
      const preset = presetOverride ?? options?.preset ?? options?.defaultPreset ?? "beni-companion";
      const res = await dshConsoleRequest<{ sessionId: string; preset: string | null }>("/new", {
        method: "POST",
        body: { preset },
      });
      setItems([]);
      cursorRef.current = 0;
      setSessionId(res.sessionId);
      setRunning(false);
      await loadMeta();
      notify(fmt("已新建「{0}」会话", "Created a new {0} session", PRESET_LABEL[preset] ?? preset));
    } catch (e) {
      notify(fmt("新建会话失败: {0}", "Could not create session: {0}", (e as Error).message));
    }
  };

  const handleSelectSession = async (nextId: string) => {
    if (!nextId || nextId === sessionId) return;
    try {
      await dshConsoleRequest("/select", { method: "POST", body: { sessionId: nextId } });
      const snap = await dshConsoleRequest<{
        sessionId: string | null;
        running: boolean;
        items: DshConsoleItem[];
        cursor: number;
      }>("/events");
      setSessionId(snap.sessionId ?? nextId);
      setItems(snap.items ?? []);
      cursorRef.current = snap.cursor ?? 0;
      setRunning(Boolean(snap.running));
      await loadMeta();
    } catch (e) {
      notify(fmt("切换会话失败: {0}", "Could not switch session: {0}", (e as Error).message));
    }
  };

  const currentModelKey = options?.model?.provider && options?.model?.model
    ? `${options.model.provider}::${options.model.model}`
    : "";
  const activeModelObj = options?.models.find((m) => `${m.provider}::${m.id}` === currentModelKey);

  const handleModelChange = async (target?: DshConsoleModel, effort?: string) => {
    if (!target || changingModel) return;
    setChangingModel(true);
    ++modelRevision.current;
    try {
      const result = await selectAgentModel(target, { role, demoMode, omni }, effort);
      ++modelRevision.current;
      setOptions(result.options);
      if (result.config) onOmniChange(result.config);
    } catch (e) {
      notify(fmt("切换模型失败: {0}", "Could not switch model: {0}", (e as Error).message));
      await refreshModel();
    } finally {
      setChangingModel(false);
    }
  };

  const handleToggleVoiceMic = async () => {
    if (recording) {
      mediaRecorderRef.current?.stop();
      setRecording(false);
      return;
    }
    if (!navigator.mediaDevices?.getUserMedia || typeof MediaRecorder === "undefined") {
      notify(t("当前浏览器不支持 MediaRecorder 实时录音", "This browser does not support live MediaRecorder audio"));
      return;
    }
    try {
      const { stream } = await openAudioInputStream({});
      const mimeCandidates = [
        "audio/webm;codecs=opus",
        "audio/webm",
        "audio/mp4;codecs=mp4a.40.2",
        "audio/mp4",
      ];
      const preferredMime =
        typeof MediaRecorder.isTypeSupported === "function"
          ? (mimeCandidates.find((m) => MediaRecorder.isTypeSupported(m)) ?? "")
          : "";
      const recorder = preferredMime
        ? new MediaRecorder(stream, { mimeType: preferredMime })
        : new MediaRecorder(stream);
      mediaChunksRef.current = [];
      recorder.ondataavailable = (ev) => {
        if (ev.data.size > 0) mediaChunksRef.current.push(ev.data);
      };
      recorder.onstop = () => {
        stream.getTracks().forEach((t) => t.stop());
        const blob = new Blob(mediaChunksRef.current, {
          type: recorder.mimeType || preferredMime || "audio/mp4",
        });
        mediaChunksRef.current = [];
        if (blob.size < 400) {
          notify(t("录音过短，已取消发送", "Recording too short to send"));
          return;
        }
        setUploadingAudio(true);
        void uploadVoiceAudio(blob, { dispatchToDsh: true, role, mode: "manual", awake: true })
          .then((res) => {
            if (res.transcript) {
              if (res.dsh_dispatched) {
                setPendingUserText(res.delegated_task || res.command || res.transcript);
                setRunning(true);
              }
              notify(
                res.delegated_task
                  ? fmt("前台已回应，已派发给执行模型：「{0}」", "Immediate reply sent. Forwarded to the agent: “{0}”", res.delegated_task)
                  : res.layered_ack
                    ? fmt("前台秒回：「{0}」", "Immediate reply: “{0}”", res.layered_ack)
                    : res.dsh_dispatched
                      ? fmt("实时语音已送达：「{0}」", "Live voice sent: “{0}”", res.transcript)
                      : fmt("语音已识别：「{0}」", "Recognized: “{0}”", res.transcript),
              );
            }
          })
          .catch((e) => {
            notify(fmt("实时语音发送失败: {0}", "Could not send live voice: {0}", (e as Error).message));
          })
          .finally(() => setUploadingAudio(false));
      };
      mediaRecorderRef.current = recorder;
      recorder.start();
      setRecording(true);
    } catch (e) {
      notify(fmt("无法打开麦克风: {0}", "Could not open microphone: {0}", (e as Error).message));
    }
  };

  const isBooting = dshStatus?.state === "bootstrapping" || dshStatus?.state === "starting";
  const wakeWord = omni?.wake_words?.[0] ?? "Beni";

  const voiceChipLabel = (() => {
    const prov = omni?.tts_provider ?? "deepseek";
    if (prov === "deepseek") {
      const vid = omni?.deepseek_tts_voice || "stella";
      const found = (omni?.deepseek_voices ?? []).find((v) => v.id === vid);
      return `DeepSeek · ${found ? found.name : vid}`;
    }
    if (prov === "system") {
      return omni?.system_tts_voice ? fmt("系统 · {0}", "System · {0}", omni.system_tts_voice) : t("系统默认 · 离线", "System default · Offline");
    }
    if (prov === "openrouter") {
      return `OpenRouter · ${omni?.openrouter_voice || "alloy"}`;
    }
    if (prov === "custom") {
      return fmt("自定义 TTS · {0}", "Custom TTS · {0}", omni?.custom_tts_voice || t("默认", "Default"));
    }
    const arch = omni?.voice_architecture ?? "asr_worker_tts";
    const model = omni?.model ?? "qwen-audio-3.1-realtime-flash";
    const use31 = arch === "asr_worker_tts" || model.includes("3.1");
    const pool = use31 ? (omni?.tts_voices ?? omni?.voices ?? []) : (omni?.voices ?? []);
    const vid = use31 ? omni?.tts_voice || "longanwen_v3.1" : omni?.voice || "Serena";
    const found = pool.find((v) => v.id === vid);
    return fmt("百炼 · {0}", "Bailian · {0}", found ? found.name : vid);
  })();

  const aec = handsFree.aecTelemetry;
  const duplex = aec?.aec_mode === "full_duplex";
  const effSuppression = Math.max(aec?.erle_db ?? 0, aec?.suppression_db ?? 0);
  const canInterrupt =
    duplex &&
    ((aec.delay_locked && effSuppression >= 8) || Boolean(aec.nl_ready)) &&
    ["Idle", "FarSingle", "NearCand", "EchoTail", "OnsetBlank"].includes(aec.dtd_state);
  const liveSubtitleShort = handsFree.liveTranscript
    ? handsFree.liveTranscript.length > 26
      ? `…${handsFree.liveTranscript.slice(-25)}`
      : handsFree.liveTranscript
    : "";
  const handsFreeShort = !handsFree.connected
    ? t("未连静音", "Muted offline")
    : !handsFree.enabled
      ? t("免提唤醒", "Hands-free wake")
    : handsFree.awaitingGesture
      ? t("点页面启麦", "Click to enable mic")
      : liveSubtitleShort && (handsFree.phase === "capturing" || handsFree.phase === "processing")
        ? fmt("「{0}」", "“{0}”", liveSubtitleShort)
        : duplex && aec.dtd_state === "Barge"
          ? t("聆听插话…", "Listening for interruptions…")
          : canInterrupt && handsFree.phase !== "capturing" && handsFree.phase !== "processing"
            ? t("可随时插话", "Interrupt anytime")
            : handsFree.phase === "capturing"
              ? t("收音中…", "Recording…")
              : handsFree.phase === "processing"
                ? t("识别中…", "Recognizing…")
                : handsFree.phase === "muted_echo"
                  ? t("防回声", "Echo guard")
                  : handsFree.phase === "awake"
                    ? omni?.wake_mode === "continuous"
                      ? t("连续免提", "Continuous hands-free")
                      : fmt("已唤醒 {0}s", "Awake for {0}s", handsFree.awakeRemainingSec)
                    : fmt("喊“{0}”", "Say “{0}”", wakeWord);

  const handsFreeTitle = !handsFree.connected
    ? t("未连接机器人时已自动关闭语音监听", "Voice listening is off while the robot is disconnected")
    : !handsFree.enabled
      ? fmt("开启免提唤醒：直接说“{0}，…”即可开始对话与控制", "Enable hands-free wake, then say “{0}, …” to talk to Beni", wakeWord)
    : handsFree.awaitingGesture
      ? t("免提唤醒已默认开启：点击页面任意处即可激活浏览器麦克风", "Hands-free wake is on. Click the page to activate your microphone.")
      : handsFree.liveTranscript
        ? fmt("实时识别中：「{0}」", "Recognizing: “{0}”", handsFree.liveTranscript)
        : `${handsFreeShort}${
            handsFree.lastSpeakerMatched && handsFree.lastSpeakerName
              ? fmt(" · 说话人：{0}{1}", " · Speaker: {0}{1}", handsFree.lastSpeakerName, handsFree.lastSpeakerScore !== null ? ` (${Math.round(handsFree.lastSpeakerScore * 100)}%)` : "")
              : handsFree.lastAction === "ignored_non_whitelist"
                ? t(" · 最近已拦截非白名单人声", " · A voice outside the allowlist was recently blocked")
                : ""
          }${handsFree.lastTranscript ? fmt(" · 最近：「{0}」", " · Latest: “{0}”", handsFree.lastTranscript) : ""}`;

  const statusTone = !consoleReady ? (isBooting ? "warn" : "neutral") : running ? "accent" : "ok";
  const statusLabel = !consoleReady
    ? isBooting
      ? t("启动中", "Starting")
      : dshStatus?.mode === "external"
        ? t("外部", "External")
        : t("未启动", "Stopped")
    : running
      ? t("思考中", "Thinking")
      : simulated
        ? t("仿真就绪", "Simulation ready")
        : t("就绪", "Ready");

  const renderCall = (call: DshConsoleToolCall) => {
    const res = toolResultsByCallId.get(call.id);
    const state = !res ? (running ? "running" : "idle") : res.error ? "error" : "done";
    const args = shortToolArgs(call.args);
    return (
      <div key={call.id} className="ac-toolwrap">
        <details className={`ac-tool ${state}`}>
          <summary>
            <span className="ac-tool-icon" aria-hidden="true">
              {state === "done" ? (
                <Icon name="check" size={11} stroke={3} />
              ) : state === "error" ? (
                <Icon name="close" size={11} stroke={3} />
              ) : null}
            </span>
            <span className="ac-tool-label">{state === "running" ? t("正在调用工具", "Calling tool") : t("已调用工具", "Tool called")}</span>
            <code className="ac-tool-name">{call.name}</code>
            <span className="ac-tool-state">
              {state === "done"
                ? t("· 执行成功", "· Succeeded")
                : state === "error"
                  ? t("· 执行失败", "· Failed")
                  : state === "running"
                    ? t("· 执行中…", "· Running…")
                    : t("· 未返回结果", "· No result")}
            </span>
            {args && <span className="ac-tool-args">{args}</span>}
            <ChevronIcon />
          </summary>
          <div className="ac-tool-detail">
            <span className="ac-tool-k">{t("参数", "Arguments")}</span>
            <pre>{prettyToolArgs(call.args)}</pre>
            {res && (
              <>
                <span className="ac-tool-k">{res.error ? t("错误输出", "Error output") : t("原始输出", "Raw output")}</span>
                <pre>{res.text || (typeof res.error === "string" ? res.error : t("(空输出)", "(No output)"))}</pre>
              </>
            )}
          </div>
        </details>
        {res?.images && res.images.length > 0 && <ShotStrip images={res.images} onOpen={setLightbox} />}
      </div>
    );
  };

  const offlineBody = (
    <div className="ac-offline">
      <div className="ac-offline-icon">
        <Icon name="cpu" size={20} />
      </div>
      <strong>
        {isBooting
          ? t("DeepSeek Harness 正在启动…", "DeepSeek Harness is starting…")
          : dshStatus?.mode === "external"
            ? t("当前使用外部 DSH 页面", "Using external DSH")
            : t("Agent 控制台尚未启动", "Agent console is offline")}
      </strong>
      <p className="text-sm muted">
        {dshStatus?.mode === "external"
          ? t("外部 URL 模式下请点击「完整界面 ↗」操作。", "Select Full interface ↗ to use the external DSH page.")
          : t("启动本机 DSH 后即可直接与 Beni 对话。", "Start local DSH to talk to Beni.")}
      </p>
      <div className="row" style={{ justifyContent: "center" }}>
        {!demoMode && dshStatus?.dsh_available && dshStatus?.mode !== "external" && (
          <button
            type="button"
            className="btn btn-sm btn-primary"
            disabled={startingDsh || isBooting || role !== "debug"}
            onClick={() => void handleStartDsh()}
          >
            <Icon name="play" size={14} />
            {startingDsh || isBooting ? t("正在启动 DSH…", "Starting DSH…") : t("一键启动 DSH", "Start DSH")}
          </button>
        )}
        {onOpenFullAgent && (
          <button type="button" className="btn btn-sm btn-subtle" onClick={() => onOpenFullAgent(sessionId)}>
            <Icon name="externalLink" size={14} />
            {t("打开 Agent 页", "Open agent page")}
          </button>
        )}
        <button type="button" className="btn btn-sm btn-ghost" onClick={onOpenDshSettings}>
          {t("DSH 设置", "DSH settings")}
        </button>
      </div>
    </div>
  );

  const readyBody = (
    <>
      {/* Compact single-row voice brain chip + inline hands-free wake toggle */}
      <div className="ac-voice">
        <div className="ac-voice-row">
          <span className="ac-voice-k">{t("语音大脑", "Voice engine")}</span>
          <button
            type="button"
            className="voice-chip"
            onClick={onOpenVoiceSettings}
            title={t("在设置中热切换语音大脑架构（分层双脑 / SOTA 管线 / 单模型直连）、模型、音色及唤醒词", "Change voice architecture, model, voice, and wake words in settings")}
          >
            <Icon name="volume" size={12} />
            <span>{voiceChipLabel}</span>
          </button>
          <span className="ac-voice-k">{t("麦克风", "Microphone")}</span>
          <MicPickerPopoverButton
            handsFree={handsFree}
            demoMode={demoMode}
            notify={notify}
            variant="chip"
            compact={compact}
          />
          {simulated && (
            <span className="ac-sim-tag" title={t("浏览器仿真模式：回复为脚本化示例，连接本机 beni-daemon --dsh 后由 DeepSeek Harness 真实执行", "Browser simulation uses scripted replies. Connect to a local beni-daemon --dsh to use DeepSeek Harness.")}>
              {t("仿真", "Simulation")}
            </span>
          )}

          <div
            className={`hf-inline phase-${handsFree.phase} ${handsFree.enabled ? "on" : ""}`}
            title={handsFreeTitle}
          >
            <span className="hf-strip-icon" aria-hidden="true">
              <Icon name={handsFree.enabled ? "waveform" : "mic"} size={13} />
            </span>
            <span className="hf-inline-text">{handsFreeShort}</span>
            {handsFree.enabled && handsFree.lastSpeakerMatched && handsFree.lastSpeakerName ? (
              <span
                className="hf-speaker-badge"
                title={
                  handsFree.lastSpeakerScore !== null
                    ? fmt("声纹识别：{0} ({1}%)", "Speaker match: {0} ({1}%)", handsFree.lastSpeakerName, Math.round(handsFree.lastSpeakerScore * 100))
                    : fmt("声纹识别：{0}", "Speaker match: {0}", handsFree.lastSpeakerName)
                }
              >
                {handsFree.lastSpeakerName}
              </span>
            ) : handsFree.enabled && handsFree.lastAction === "ignored_non_whitelist" ? (
              <span className="hf-speaker-badge blocked" title={t("已按家庭白名单拦截非成员人声", "Blocked a speaker outside the family allowlist")}>
                {t("已拦截", "Blocked")}
              </span>
            ) : null}
            {mailboxPendingCount > 0 ? (
              <span
                className="hf-gk-badge queued"
                title={fmt("班尼正在执行上一轮，信箱已暂存 {0} 条待合并指令", "Beni is completing the previous turn. {0} messages are queued.", mailboxPendingCount)}
              >
                {t("待合并", "Queued")} {mailboxPendingCount} {t("条", "messages")}
              </span>
            ) : handsFree.enabled && handsFree.lastAction === "ignored_side_chat" ? (
              <span
                className="hf-gk-badge ignored"
                title={fmt("听觉守门员已过滤旁白（不进入主脑）：{0}{1}", "Speech filter excluded a side remark: {0}{1}", handsFree.lastGatekeeperReason || t("非对班尼说话", "Not addressed to Beni"), handsFree.lastGatekeeperLatencyMs !== null ? ` · ${handsFree.lastGatekeeperLatencyMs}ms` : "")}
              >
                {t("已过滤旁白", "Side remark filtered")}
              </span>
            ) : handsFree.enabled && handsFree.lastAction === "ignored_backchannel" ? (
              <span
                className="hf-gk-badge backchannel"
                title={fmt("播报中简短附和（继续播报不打断）：{0}", "Brief acknowledgement during speech. Playback continues: {0}", handsFree.lastGatekeeperReason || t("听众附和", "Listener acknowledgement"))}
              >
                {t("附和继续", "Continue speaking")}
              </span>
            ) : handsFree.enabled && handsFree.lastGatekeeperAction === "INTERRUPT_AND_DISPATCH" ? (
              <span
                className="hf-gk-badge preempt"
                title={fmt("已打断当前任务并优先派发：{0}", "Interrupted current task and prioritized: {0}", handsFree.lastGatekeeperReason || t("高优覆盖", "Priority override"))}
              >
                {t("已打断", "Interrupted")}
              </span>
            ) : null}
            {handsFree.enabled && (
              <span className="hf-meter" aria-hidden="true">
                <span
                  className="hf-meter-fill"
                  style={{ width: `${Math.max(10, Math.round(handsFree.level * 100))}%` }}
                />
              </span>
            )}
            <button
              type="button"
              role="switch"
              aria-checked={handsFree.enabled}
              aria-label={t("免提唤醒", "Hands-free wake")}
              className={`mini-switch ${handsFree.enabled ? "on" : ""}`}
              disabled={demoMode || !handsFree.connected}
              onClick={() => void handsFree.toggle()}
              title={
                demoMode
                  ? t("浏览器仿真模式不支持免提收音", "Hands-free recording is unavailable in browser simulation")
                  : !handsFree.connected
                    ? t("未连接机器人时自动关闭语音监听", "Voice listening turns off when the robot disconnects")
                    : handsFree.enabled
                      ? t("关闭免提语音监听", "Turn off hands-free listening")
                      : fmt("开启免提唤醒，直接喊「{0}」或「{1}，…」", "Enable hands-free wake and say “{0}” or “{1}, …”", wakeWord, wakeWord)
              }
            />
          </div>
        </div>
      </div>

      {bridgeError && (
        <div className="notice warn ac-bridge-error">
          <div className="text-sm">{bridgeError}</div>
        </div>
      )}

      {/* Conversation stream */}
      <div className="ac-log" ref={scrollRef}>
        {visibleItems.length === 0 && !pendingUserText ? (
          <div className="ac-empty">
            <BeniBadge />
            <strong>{t("和 Beni 说点什么", "Talk to Beni")}</strong>
            <span className="text-sm muted">
              {t("说一句话，或输入指令让 Beni 行动。", "Speak or type a command for Beni.")}
            </span>
          </div>
        ) : (
          <>
            {visibleItems.map((item) => {
              if (item.kind === "user") {
                return (
                  <div key={item.seq} className="ac-msg-user">
                    {item.coalescedCount && item.coalescedCount >= 2 && (
                      <span
                        className="ac-coalesced-tag"
                        title={fmt("BENI-29 信箱已将 {0} 条语音指令合并为单轮执行", "The mailbox combined {0} voice commands into one turn", item.coalescedCount)}
                      >
                        {t("合并", "Merged")} {item.coalescedCount} {t("条指令", "commands")}
                      </span>
                    )}
                    {item.text && <div className="ac-bubble-user">{item.text}</div>}
                    {item.images && item.images.length > 0 && (
                      <ShotStrip images={item.images} align="end" onOpen={setLightbox} />
                    )}
                  </div>
                );
              }
              if (item.kind === "approval") {
                if (item.phase !== "asked") return null;
                return (
                  <div key={item.seq} className="ac-note warn">
                    {t("工具", "Tool")} <code>{item.toolName ?? "unknown"}</code> {t("等待审批", "Awaiting approval")}
                    {onOpenFullAgent && (
                      <>
                        {t("：", ": ")}
                        <button type="button" className="ac-link" onClick={() => onOpenFullAgent(sessionId)}>
                          {t("前往完整界面处理 ↗", "Review in full interface ↗")}
                        </button>
                      </>
                    )}
                  </div>
                );
              }
              if (item.kind === "turn") {
                return (
                  <div key={item.seq} className="ac-note danger">
                    {t("执行中断：", "Execution interrupted: ")}{String(item.error)}
                  </div>
                );
              }
              const hasSpeech = Boolean(item.text || item.reasoning);
              const calls = item.calls ?? [];
              if (!hasSpeech && calls.length === 0 && !item.images?.length) return null;
              return (
                <div key={item.seq} className="ac-turn">
                  {hasSpeech && (
                    <div className="ac-say">
                      <BeniBadge />
                      <div className="ac-say-body">
                        {item.reasoning && (
                          <details className="ac-think">
                            <summary>{t("思考过程（", "Reasoning (")}{item.reasoning.length} {t("字）", " characters)")}</summary>
                            <div className="ac-think-body">{item.reasoning}</div>
                          </details>
                        )}
                        {item.text && <div className="ac-assistant-text">{renderSimpleText(item.text)}</div>}
                      </div>
                    </div>
                  )}
                  {calls.length > 0 && <div className="ac-tools">{calls.map(renderCall)}</div>}
                  {item.images && item.images.length > 0 && <ShotStrip images={item.images} onOpen={setLightbox} />}
                </div>
              );
            })}
            {pendingUserText && (
              <div className="ac-msg-user pending">
                <div className="ac-bubble-user">{pendingUserText}</div>
              </div>
            )}
            {running && !pendingUserText && (
              <div className="ac-typing" aria-label={t("Beni 正在思考", "Beni is thinking")}>
                <BeniBadge />
                <span className="ac-typing-dots">
                  <i />
                  <i />
                  <i />
                </span>
              </div>
            )}
          </>
        )}
      </div>

      {/* Minimal composer: slim single-row in compact float mode, full toolbar otherwise */}
      <div className={`ac-composer ${compact ? "is-compact" : ""}`}>
        <div className="ac-inputbox">
          <textarea
            className="ac-input"
            rows={compact ? 1 : 2}
            value={input}
            onChange={(e) => setInput(e.target.value)}
            onCompositionStart={() => {
              composingRef.current = true;
            }}
            onCompositionEnd={() => {
              composingRef.current = false;
            }}
            onKeyDown={(e) => {
              e.stopPropagation();
              if (composingRef.current || e.nativeEvent.isComposing || e.keyCode === 229) return;
              if (e.key === "Enter" && !e.shiftKey) {
                e.preventDefault();
                void handleSend();
              }
            }}
            placeholder={compact ? t("对 Beni 说话…", "Talk to Beni…") : t("对 Beni 说话或输入指令…", "Talk to Beni or type a command…")}
          />
          <button
            type="button"
            className={`ac-mic ${recording ? "live" : ""}`}
            disabled={uploadingAudio || demoMode || changingModel}
            onClick={() => void handleToggleVoiceMic()}
            aria-label={recording ? t("结束录音并发送", "Stop recording and send") : t("按下说话", "Press to talk")}
            title={
              demoMode
                ? t("浏览器仿真模式不支持实时语音上传", "Browser simulation does not support live voice uploads")
                : recording
                  ? t("点击结束录音并立刻发送", "Click to finish recording and send now")
                  : uploadingAudio
                    ? t("语音识别中…", "Recognizing speech…")
                    : t("点击麦克风直接语音对话", "Click the microphone to talk")
            }
          >
            <Icon name={recording ? "stop" : "mic"} size={compact ? 14 : 16} />
          </button>
          {compact &&
            (running && !input.trim() ? (
              <button
                type="button"
                className="ac-send ac-stop ac-send-inline"
                onClick={() => void handleCancel()}
                aria-label={t("停止", "Stop")}
                title={t("停止当前生成", "Stop generation")}
              >
                <Icon name="stop" size={11} />
              </button>
            ) : (
              <button
                type="button"
                className="ac-send ac-send-inline"
                disabled={sending || changingModel || !input.trim()}
                onClick={() => void handleSend()}
                aria-label={t("发送", "Send")}
                title={t("发送", "Send")}
              >
                <Icon name="send" size={12} />
              </button>
            ))}
        </div>

        {!compact && (
          <div className="ac-toolbar">
            {options && options.models.length > 0 && (
              <select
                aria-label={t("模型", "Model")}
                className="ac-select ac-model-select"
                value={currentModelKey}
                title={activeModelObj ? modelLabel(activeModelObj) : currentModelKey}
                disabled={changingModel || sending || recording || uploadingAudio}
                onChange={(e) => void handleModelChange(options.models.find(
                  m => `${m.provider}::${m.id}` === e.target.value,
                ))}
              >
                {!activeModelObj && (
                  <option value={currentModelKey} disabled>
                    {options.model?.model ?? t("选择模型", "Select model")}
                  </option>
                )}
                {options.models.map((m) => (
                  <option key={`${m.provider}::${m.id}`} value={`${m.provider}::${m.id}`}>
                    {modelLabel(m)}
                  </option>
                ))}
              </select>
            )}

            {activeModelObj && activeModelObj.efforts.length > 0 && (
              <select
                aria-label={t("思考强度", "Reasoning level")}
                className="ac-select ac-select-narrow"
                value={options?.model?.reasoningEffort ?? activeModelObj.defaultEffort ?? ""}
                disabled={changingModel || sending || recording || uploadingAudio}
                onChange={(e) => void handleModelChange(activeModelObj, e.target.value)}
              >
                {activeModelObj.efforts.map((ef) => (
                  <option key={ef.id} value={ef.id}>
                    {ef.name}
                  </option>
                ))}
              </select>
            )}

            {options && options.presets.length > 0 && (
              <select
                aria-label={t("Agent 模式", "Agent mode")}
                className="ac-select"
                value={options.preset ?? options.defaultPreset}
                disabled={changingModel}
                onChange={(e) => void handleNewSession(e.target.value)}
                title={t("切换模式将新建一个对应预设的会话", "Switching modes starts a session with the selected preset")}
              >
                {options.presets.map((p) => (
                  <option key={p.id} value={p.id} disabled={p.failed}>
                    {PRESET_LABEL[p.id] ?? p.name}
                  </option>
                ))}
              </select>
            )}

            <div className="ac-toolbar-end">
              {(recording || uploadingAudio) && (
                <span className="ac-rec-note">{recording ? t("录音中…再点麦克风发送", "Recording… Click the microphone again to send") : t("识别中…", "Recognizing…")}</span>
              )}
              {running && (
                <button type="button" className="ac-send ac-stop" onClick={() => void handleCancel()}>
                  <Icon name="stop" size={11} />
                  {t("停止", "Stop")}
                </button>
              )}
              {(!running || input.trim()) && (
                <button
                  type="button"
                  className="ac-send"
                  disabled={sending || changingModel || !input.trim()}
                  onClick={() => void handleSend()}
                >
                  <Icon name="send" size={13} />
                  {t("发送", "Send")}
                </button>
              )}
            </div>
          </div>
        )}
      </div>
    </>
  );

  return (
    <div className={`ac-root ${compact ? "is-compact" : ""}`}>
      {/* One clean header: title + status + session switcher + utilities */}
      <header className="ac-head">
        <h2 className="ac-title">{compact ? "Agent" : t("Agent 控制台", "Agent console")}</h2>
        <span className={`ac-status ${statusTone}`} title={statusLabel}>
          <StatusDot tone={statusTone} />
          <span className="ac-status-text">{statusLabel}</span>
        </span>

        <div className="ac-head-tools">
          {consoleReady && !compact && (
            <select
              aria-label={t("切换 DSH 会话", "Switch DSH session")}
              className="ac-select ac-session-select"
              value={sessionId ?? ""}
              disabled={changingModel}
              onChange={(e) => void handleSelectSession(e.target.value)}
            >
              {sessions.length === 0 && <option value="">{t("新会话", "New session")}</option>}
              {sessions.map((s) => (
                <option key={s.sessionId} value={s.sessionId}>
                  {(s.title || s.sessionId.slice(0, 10)).slice(0, 28)}
                  {s.preset ? ` · ${PRESET_LABEL[s.preset] ?? s.preset}` : ""}
                </option>
              ))}
            </select>
          )}
          {consoleReady && !compact && (
            <button
              type="button"
              className="ac-head-btn"
              disabled={changingModel}
              onClick={() => void handleNewSession()}
              title={t("新建一个同模式 DSH 会话", "Start a DSH session in the same mode")}
            >
              <svg
                width={13}
                height={13}
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth={2.2}
                strokeLinecap="round"
                aria-hidden="true"
              >
                <path d="M12 5v14M5 12h14" />
              </svg>
              <span className="ac-btn-label">{t("新会话", "New session")}</span>
            </button>
          )}
          {!compact && onOpenFullAgent && (
            <button
              type="button"
              className="ac-head-btn"
              onClick={() => onOpenFullAgent(sessionId)}
              title={t("在独立 Agent 页面继续当前会话（完整 DeepSeek Harness UI）", "Continue this session on the agent page in the full DeepSeek Harness interface")}
            >
              <span className="ac-btn-label">{t("完整界面", "Full interface")}</span>
              <Icon name="externalLink" size={13} />
            </button>
          )}
          {headerExtra}
          {onCollapse && (
            <button
              type="button"
              className="ac-head-btn ac-collapse-btn"
              onClick={onCollapse}
              title={t("关闭 Agent 浮窗", "Close agent overlay")}
              aria-label={t("关闭 Agent 浮窗", "Close agent overlay")}
            >
              <Icon name="close" size={13} />
            </button>
          )}
        </div>
      </header>

      <div className="ac-body">
        {consoleReady ? readyBody : offlineBody}
        {drawer}
      </div>

      {lightbox && <Lightbox image={lightbox} onClose={closeLightbox} />}
    </div>
  );
};
