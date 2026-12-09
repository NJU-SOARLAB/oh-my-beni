import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import {
  apiRequest,
  dshConsoleRequest,
  resolveDaemonUrl,
  uploadVoiceAudio,
  type DshConsoleImage,
  type DshConsoleItem,
  type DshConsoleToolCall,
  type DshConsoleOptions,
  type DshConsoleSessionSummary,
  type DshStatusSnapshot,
  type MailboxStatusSnapshot,
  type OmniPublicStatus,
  type UiRole,
} from "../api";
import type { HandsFreeVoiceState } from "../hooks/useHandsFreeVoice";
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
  "beni-companion": "Beni 语音陪伴",
  "beni-dev": "Beni 工程联调",
  standard: "标准编程",
  ptc: "PTC 代码模式",
  minimal: "精简模式",
  cordis: "Cordis 开发",
};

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
const BeniBadge: React.FC = () => (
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
            图像不可用
          </span>
        ) : (
          <button
            key={img.id}
            type="button"
            className="ac-shot"
            onClick={() => onOpen(img)}
            title={`${img.name ?? "Beni 视觉快照"} · 点击查看原图`}
          >
            <img
              src={resolveDaemonUrl(img.url)}
              alt={img.name ?? "Beni 视觉快照"}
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
    <div className="lightbox" role="dialog" aria-modal="true" aria-label="视觉快照原图" onClick={onClose}>
      <figure className="lightbox-frame" onClick={(e) => e.stopPropagation()}>
        <img src={src} alt={image.name ?? "Beni 视觉快照"} />
        <figcaption className="lightbox-bar">
          <span className="lightbox-name">{image.name ?? "Beni 视觉快照"}</span>
          <span className="lightbox-meta">{image.mediaType}</span>
          {!src.startsWith("data:") && (
            <a href={src} target="_blank" rel="noopener noreferrer" className="lightbox-link">
              新标签打开
              <Icon name="externalLink" size={12} />
            </a>
          )}
          <button type="button" className="lightbox-close" onClick={onClose} aria-label="关闭原图">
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

  const loadMeta = useCallback(async () => {
    if (!consoleReady) return;
    try {
      const [opt, sess] = await Promise.all([
        dshConsoleRequest<DshConsoleOptions>("/options"),
        dshConsoleRequest<{ sessionId: string | null; items: DshConsoleSessionSummary[] }>("/sessions"),
      ]);
      setOptions(opt);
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

    void loadMeta();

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
    };
  }, [consoleReady, loadMeta]);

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
        text: "正在思考…",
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
      notify("DeepSeek Harness 已启动并接入主页面控制台");
    } catch (e) {
      notify(`启动 DSH 失败: ${(e as Error).message}`);
    } finally {
      setStartingDsh(false);
    }
  };

  const handleSend = async () => {
    const text = input.trim();
    if (!text || !consoleReady || sending) return;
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
      notify(`发送给 Agent 失败: ${(e as Error).message}`);
    } finally {
      setSending(false);
    }
  };

  const handleCancel = async () => {
    try {
      await dshConsoleRequest("/cancel", { method: "POST", body: {} });
      notify("已请求 Agent 停止当前生成");
    } catch (e) {
      notify(`停止生成失败: ${(e as Error).message}`);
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
      notify(`已新建「${PRESET_LABEL[preset] ?? preset}」会话`);
    } catch (e) {
      notify(`新建会话失败: ${(e as Error).message}`);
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
      notify(`切换会话失败: ${(e as Error).message}`);
    }
  };

  const currentModelKey = options?.model?.provider && options?.model?.model
    ? `${options.model.provider}::${options.model.model}`
    : "";
  const activeModelObj = options?.models.find((m) => `${m.provider}::${m.id}` === currentModelKey);

  const handleModelChange = async (value: string) => {
    const [provider, model] = value.split("::");
    if (!provider || !model) return;
    try {
      await dshConsoleRequest("/model", { method: "POST", body: { provider, model } });
      await loadMeta();
    } catch (e) {
      notify(`切换模型失败: ${(e as Error).message}`);
    }
  };

  const handleToggleVoiceMic = async () => {
    if (recording) {
      mediaRecorderRef.current?.stop();
      setRecording(false);
      return;
    }
    if (!navigator.mediaDevices?.getUserMedia || typeof MediaRecorder === "undefined") {
      notify("当前浏览器不支持 MediaRecorder 实时录音");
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
          notify("录音过短，已取消发送");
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
                  ? `前台已回应，已派发 DeepSeek 执行：「${res.delegated_task}」`
                  : res.layered_ack
                    ? `前台秒回：「${res.layered_ack}」`
                    : res.dsh_dispatched
                      ? `实时语音已送达：「${res.transcript}」`
                      : `语音已识别：「${res.transcript}」`,
              );
            }
          })
          .catch((e) => {
            notify(`实时语音发送失败: ${(e as Error).message}`);
          })
          .finally(() => setUploadingAudio(false));
      };
      mediaRecorderRef.current = recorder;
      recorder.start();
      setRecording(true);
    } catch (e) {
      notify(`无法打开麦克风: ${(e as Error).message}`);
    }
  };

  const handleEffortChange = async (effort: string) => {
    if (!activeModelObj) return;
    try {
      await dshConsoleRequest("/model", {
        method: "POST",
        body: { provider: activeModelObj.provider, model: activeModelObj.id, reasoningEffort: effort },
      });
      // Keep daemon's persisted `worker_reasoning_effort` aligned so voice turns don't override it
      if (role === "debug" && !demoMode && ["off", "low", "high", "max"].includes(effort)) {
        void apiRequest("/api/omni/config", {
          method: "POST",
          role,
          body: { worker_reasoning_effort: effort },
        }).catch(() => {});
      }
      await loadMeta();
    } catch (e) {
      notify(`切换思考档位失败: ${(e as Error).message}`);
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
      return omni?.system_tts_voice ? `系统 · ${omni.system_tts_voice}` : "系统默认 · 离线";
    }
    if (prov === "openrouter") {
      return `OpenRouter · ${omni?.openrouter_voice || "alloy"}`;
    }
    if (prov === "custom") {
      return `自定义 TTS · ${omni?.custom_tts_voice || "默认"}`;
    }
    const arch = omni?.voice_architecture ?? "asr_worker_tts";
    const model = omni?.model ?? "qwen-audio-3.1-realtime-flash";
    const use31 = arch === "asr_worker_tts" || model.includes("3.1");
    const pool = use31 ? (omni?.tts_voices ?? omni?.voices ?? []) : (omni?.voices ?? []);
    const vid = use31 ? omni?.tts_voice || "longanwen_v3.1" : omni?.voice || "Serena";
    const found = pool.find((v) => v.id === vid);
    return `百炼 · ${found ? found.name : vid}`;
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
    ? "未连静音"
    : !handsFree.enabled
      ? "免提唤醒"
    : handsFree.awaitingGesture
      ? "点页面启麦"
      : liveSubtitleShort && (handsFree.phase === "capturing" || handsFree.phase === "processing")
        ? `「${liveSubtitleShort}」`
        : duplex && aec.dtd_state === "Barge"
          ? "聆听插话…"
          : canInterrupt && handsFree.phase !== "capturing" && handsFree.phase !== "processing"
            ? "可随时插话"
            : handsFree.phase === "capturing"
              ? "收音中…"
              : handsFree.phase === "processing"
                ? "识别中…"
                : handsFree.phase === "muted_echo"
                  ? "防回声"
                  : handsFree.phase === "awake"
                    ? omni?.wake_mode === "continuous"
                      ? "连续免提"
                      : `已唤醒 ${handsFree.awakeRemainingSec}s`
                    : `喊“${wakeWord}”`;

  const handsFreeTitle = !handsFree.connected
    ? "未连接机器人时已自动关闭语音监听"
    : !handsFree.enabled
      ? `开启免提唤醒：直接说“${wakeWord}，…”即可开始对话与控制`
    : handsFree.awaitingGesture
      ? "免提唤醒已默认开启：点击页面任意处即可激活浏览器麦克风"
      : handsFree.liveTranscript
        ? `实时识别中：「${handsFree.liveTranscript}」`
        : `${handsFreeShort}${
            handsFree.lastSpeakerMatched && handsFree.lastSpeakerName
              ? ` · 说话人：${handsFree.lastSpeakerName}${
                  handsFree.lastSpeakerScore !== null ? ` (${Math.round(handsFree.lastSpeakerScore * 100)}%)` : ""
                }`
              : handsFree.lastAction === "ignored_non_whitelist"
                ? " · 最近已拦截非白名单人声"
                : ""
          }${handsFree.lastTranscript ? ` · 最近：「${handsFree.lastTranscript}」` : ""}`;

  const statusTone = !consoleReady ? (isBooting ? "warn" : "neutral") : running ? "accent" : "ok";
  const statusLabel = !consoleReady
    ? isBooting
      ? "启动中"
      : dshStatus?.mode === "external"
        ? "外部"
        : "未启动"
    : running
      ? "思考中"
      : simulated
        ? "仿真就绪"
        : "就绪";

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
            <span className="ac-tool-label">{state === "running" ? "正在调用工具" : "已调用工具"}</span>
            <code className="ac-tool-name">{call.name}</code>
            <span className="ac-tool-state">
              {state === "done"
                ? "· 执行成功"
                : state === "error"
                  ? "· 执行失败"
                  : state === "running"
                    ? "· 执行中…"
                    : "· 未返回结果"}
            </span>
            {args && <span className="ac-tool-args">{args}</span>}
            <ChevronIcon />
          </summary>
          <div className="ac-tool-detail">
            <span className="ac-tool-k">参数</span>
            <pre>{prettyToolArgs(call.args)}</pre>
            {res && (
              <>
                <span className="ac-tool-k">{res.error ? "错误输出" : "原始输出"}</span>
                <pre>{res.text || (typeof res.error === "string" ? res.error : "(空输出)")}</pre>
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
          ? "DeepSeek Harness 正在启动…"
          : dshStatus?.mode === "external"
            ? "当前使用外部 DSH 页面"
            : "Agent 控制台尚未启动"}
      </strong>
      <p className="text-sm muted">
        {dshStatus?.mode === "external"
          ? "外部 URL 模式下请点击「完整界面 ↗」操作。"
          : "启动本机 DSH 后即可直接与 Beni 对话。"}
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
            {startingDsh || isBooting ? "正在启动 DSH…" : "一键启动 DSH"}
          </button>
        )}
        {onOpenFullAgent && (
          <button type="button" className="btn btn-sm btn-subtle" onClick={() => onOpenFullAgent(sessionId)}>
            <Icon name="externalLink" size={14} />
            打开 Agent 页
          </button>
        )}
        <button type="button" className="btn btn-sm btn-ghost" onClick={onOpenDshSettings}>
          DSH 设置
        </button>
      </div>
    </div>
  );

  const readyBody = (
    <>
      {/* Compact single-row voice brain chip + inline hands-free wake toggle */}
      <div className="ac-voice">
        <div className="ac-voice-row">
          <span className="ac-voice-k">语音大脑</span>
          <button
            type="button"
            className="voice-chip"
            onClick={onOpenVoiceSettings}
            title="在设置中热切换语音大脑架构（分层双脑 / SOTA 管线 / 单模型直连）、模型、音色及唤醒词"
          >
            <Icon name="volume" size={12} />
            <span>{voiceChipLabel}</span>
          </button>
          <span className="ac-voice-k">麦克风</span>
          <MicPickerPopoverButton
            handsFree={handsFree}
            demoMode={demoMode}
            notify={notify}
            variant="chip"
            compact={compact}
          />
          {simulated && (
            <span className="ac-sim-tag" title="浏览器仿真模式：回复为脚本化示例，连接本机 beni-daemon --dsh 后由 DeepSeek Harness 真实执行">
              仿真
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
                    ? `声纹识别：${handsFree.lastSpeakerName} (${Math.round(handsFree.lastSpeakerScore * 100)}%)`
                    : `声纹识别：${handsFree.lastSpeakerName}`
                }
              >
                {handsFree.lastSpeakerName}
              </span>
            ) : handsFree.enabled && handsFree.lastAction === "ignored_non_whitelist" ? (
              <span className="hf-speaker-badge blocked" title="已按家庭白名单拦截非成员人声">
                已拦截
              </span>
            ) : null}
            {mailboxPendingCount > 0 ? (
              <span
                className="hf-gk-badge queued"
                title={`班尼正在执行上一轮，信箱已暂存 ${mailboxPendingCount} 条待合并指令`}
              >
                待合并 {mailboxPendingCount} 条
              </span>
            ) : handsFree.enabled && handsFree.lastAction === "ignored_side_chat" ? (
              <span
                className="hf-gk-badge ignored"
                title={`听觉守门员已过滤旁白（不进入主脑）：${handsFree.lastGatekeeperReason || "非对班尼说话"}${
                  handsFree.lastGatekeeperLatencyMs !== null ? ` · ${handsFree.lastGatekeeperLatencyMs}ms` : ""
                }`}
              >
                已过滤旁白
              </span>
            ) : handsFree.enabled && handsFree.lastAction === "ignored_backchannel" ? (
              <span
                className="hf-gk-badge backchannel"
                title={`播报中简短附和（继续播报不打断）：${handsFree.lastGatekeeperReason || "听众附和"}`}
              >
                附和继续
              </span>
            ) : handsFree.enabled && handsFree.lastGatekeeperAction === "INTERRUPT_AND_DISPATCH" ? (
              <span
                className="hf-gk-badge preempt"
                title={`已打断当前任务并优先派发：${handsFree.lastGatekeeperReason || "高优覆盖"}`}
              >
                已打断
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
              aria-label="免提唤醒"
              className={`mini-switch ${handsFree.enabled ? "on" : ""}`}
              disabled={demoMode || !handsFree.connected}
              onClick={() => void handsFree.toggle()}
              title={
                demoMode
                  ? "浏览器仿真模式不支持免提收音"
                  : !handsFree.connected
                    ? "未连接机器人时自动关闭语音监听"
                    : handsFree.enabled
                      ? "关闭免提语音监听"
                      : `开启免提唤醒，直接喊「${wakeWord}」或「${wakeWord}，…」`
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
            <strong>和 Beni 说点什么</strong>
            <span className="text-sm muted">
              说一句话，或输入指令让 Beni 行动。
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
                        title={`BENI-29 信箱已将 ${item.coalescedCount} 条语音指令合并为单轮执行`}
                      >
                        合并 {item.coalescedCount} 条指令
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
                    工具 <code>{item.toolName ?? "unknown"}</code> 等待审批
                    {onOpenFullAgent && (
                      <>
                        ：
                        <button type="button" className="ac-link" onClick={() => onOpenFullAgent(sessionId)}>
                          前往完整界面处理 ↗
                        </button>
                      </>
                    )}
                  </div>
                );
              }
              if (item.kind === "turn") {
                return (
                  <div key={item.seq} className="ac-note danger">
                    执行中断：{String(item.error)}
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
                            <summary>思考过程（{item.reasoning.length} 字）</summary>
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
              <div className="ac-typing" aria-label="Beni 正在思考">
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
            placeholder={compact ? "对 Beni 说话…" : "对 Beni 说话或输入指令…"}
          />
          <button
            type="button"
            className={`ac-mic ${recording ? "live" : ""}`}
            disabled={uploadingAudio || demoMode}
            onClick={() => void handleToggleVoiceMic()}
            aria-label={recording ? "结束录音并发送" : "按下说话"}
            title={
              demoMode
                ? "浏览器仿真模式不支持实时语音上传"
                : recording
                  ? "点击结束录音并立刻发送"
                  : uploadingAudio
                    ? "语音识别中…"
                    : "点击麦克风直接语音对话"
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
                aria-label="停止"
                title="停止当前生成"
              >
                <Icon name="stop" size={11} />
              </button>
            ) : (
              <button
                type="button"
                className="ac-send ac-send-inline"
                disabled={sending || !input.trim()}
                onClick={() => void handleSend()}
                aria-label="发送"
                title="发送"
              >
                <Icon name="send" size={12} />
              </button>
            ))}
        </div>

        {!compact && (
          <div className="ac-toolbar">
            {options && options.models.length > 0 && (
              <select
                aria-label="模型"
                className="ac-select"
                value={currentModelKey}
                onChange={(e) => void handleModelChange(e.target.value)}
              >
                {options.models.map((m) => (
                  <option key={`${m.provider}::${m.id}`} value={`${m.provider}::${m.id}`}>
                    {m.name}
                  </option>
                ))}
              </select>
            )}

            {activeModelObj && activeModelObj.efforts.length > 0 && (
              <select
                aria-label="思考强度"
                className="ac-select ac-select-narrow"
                value={options?.model?.reasoningEffort ?? activeModelObj.defaultEffort ?? ""}
                onChange={(e) => void handleEffortChange(e.target.value)}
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
                aria-label="Agent 模式"
                className="ac-select"
                value={options.preset ?? options.defaultPreset}
                onChange={(e) => void handleNewSession(e.target.value)}
                title="切换模式将新建一个对应预设的会话"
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
                <span className="ac-rec-note">{recording ? "录音中…再点麦克风发送" : "识别中…"}</span>
              )}
              {running && (
                <button type="button" className="ac-send ac-stop" onClick={() => void handleCancel()}>
                  <Icon name="stop" size={11} />
                  停止
                </button>
              )}
              {(!running || input.trim()) && (
                <button
                  type="button"
                  className="ac-send"
                  disabled={sending || !input.trim()}
                  onClick={() => void handleSend()}
                >
                  <Icon name="send" size={13} />
                  发送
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
        <h2 className="ac-title">{compact ? "Agent" : "Agent 控制台"}</h2>
        <span className={`ac-status ${statusTone}`} title={statusLabel}>
          <StatusDot tone={statusTone} />
          <span className="ac-status-text">{statusLabel}</span>
        </span>

        <div className="ac-head-tools">
          {consoleReady && !compact && (
            <select
              aria-label="切换 DSH 会话"
              className="ac-select ac-session-select"
              value={sessionId ?? ""}
              onChange={(e) => void handleSelectSession(e.target.value)}
            >
              {sessions.length === 0 && <option value="">新会话</option>}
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
              onClick={() => void handleNewSession()}
              title="新建一个同模式 DSH 会话"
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
              <span className="ac-btn-label">新会话</span>
            </button>
          )}
          {!compact && onOpenFullAgent && (
            <button
              type="button"
              className="ac-head-btn"
              onClick={() => onOpenFullAgent(sessionId)}
              title="在独立 Agent 页面继续当前会话（完整 DeepSeek Harness UI）"
            >
              <span className="ac-btn-label">完整界面</span>
              <Icon name="externalLink" size={13} />
            </button>
          )}
          {headerExtra}
          {onCollapse && (
            <button
              type="button"
              className="ac-head-btn ac-collapse-btn"
              onClick={onCollapse}
              title="关闭 Agent 浮窗"
              aria-label="关闭 Agent 浮窗"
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
