import { initialRole, reloadWithRole } from "./role";
import { LanguageSwitch } from "./components/LanguageSwitch";
import { t, fmt, getLanguage, setLanguage, languageStorageKey, type Language } from "./i18n";
import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  apiRequest,
  getDaemonBaseUrl,
  getDaemonWsUrl,
  getStreamingStatus,
  HEIGHT_STAND,
  setDaemonBaseUrl,
  setDemoMode,
  updateStreamingConfig,
  type DashboardSnapshot,
  type DshStatusSnapshot,
  type OmniPublicStatus,
  type RegistryData,
  type Ros2StatusSnapshot,
  type SafetyRequest,
  type StandRequest,
  type StreamingStatusSnapshot,
  type UiRole,
} from "./api";
import { demoEngine } from "./demoBackend";
import { useHandsFreeVoice } from "./hooks/useHandsFreeVoice";
import { useVoiceQuickMic } from "./hooks/useVoiceQuickMic";
import {
  getNativeCapabilities,
  getRuntimePlatform,
  isNativeApp,
  triggerHaptic,
  useViewportProfile,
} from "./platformBridge";
import { VoiceTab } from "./components/VoiceTab";
import { DshTab, resolveSameSiteIframeUrl } from "./components/DshTab";
import { TelemetryHmsTab } from "./components/TelemetryHmsTab";
import { ExplorerTab } from "./components/ExplorerTab";
import { SettingsModal, type SettingsSection } from "./components/SettingsModal";
import { StreamingTab, type StreamingView } from "./components/StreamingTab";
import { MicPickerPopoverButton } from "./components/MicDevicePicker";
import { OnboardingWizard, shouldShowOnboarding } from "./components/OnboardingWizard";
import {
  Icon,
  Segmented,
  StatusDot,
  toneForMode,
  type ColorMode,
  type IconName,
  type Tone,
} from "./components/ui";

type TabId = "voice" | "telemetry" | "dsh" | "explorer";

/** Legacy hashes that now live inside another tab (`#streaming` became the Agent tab's streaming mode). */
const LEGACY_TAB_HASH: Record<string, TabId> = { drive: "voice", streaming: "dsh" };

function initialTabFromHash(): TabId {
  const raw = window.location.hash.replace("#", "");
  const id = (LEGACY_TAB_HASH[raw] ?? raw) as TabId;
  return NAV_ITEMS.some((i) => i.id === id) ? id : "voice";
}

const NAV_ITEMS: Array<{ id: TabId; label: string; mobileLabel: string; icon: IconName }> = [
  { id: "voice", label: t("互动与驾驶", "Drive & voice"), mobileLabel: t("互动驾驶", "Drive & voice"), icon: "joystick" },
  { id: "telemetry", label: t("遥测与健康", "Telemetry & health"), mobileLabel: t("遥测", "Telemetry"), icon: "activity" },
  { id: "dsh", label: "Agent", mobileLabel: "Agent", icon: "sparkle" },
  { id: "explorer", label: t("协议实验室", "Protocol lab"), mobileLabel: t("协议", "Protocol"), icon: "compass" },
];

interface ToastItem {
  id: number;
  msg: string;
  tone: Tone;
}

function toneForMessage(msg: string): Tone {
  if (/失败|被拒|错误|拦截|Forbidden|ERROR|failed|rejected|denied/i.test(msg)) return "danger";
  if (/急停|PAUSED|快停|安全锁已解除/.test(msg)) return "warn";
  return "ok";
}

function loadInitialTheme(): ColorMode {
  try {
    const q = new URLSearchParams(window.location.search).get("theme");
    if (q === "light" || q === "dark") return q;
    const saved = window.localStorage.getItem("ohmybeni_theme");
    if (saved === "light" || saved === "dark") return saved;
  } catch {
    // ignore storage error
  }
  return "light";
}

/** Padlock glyph for the single topbar safety lock (closed = limiting jump & boost, open = released). */
const LockGlyph: React.FC<{ open: boolean }> = ({ open }) => (
  <svg
    width={13}
    height={13}
    viewBox="0 0 24 24"
    fill="none"
    stroke="currentColor"
    strokeWidth={2.2}
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
  >
    <rect x="4" y="11" width="16" height="10" rx="2.5" />
    <path d={open ? "M8 11V7a4 4 0 0 1 7.6-1.7" : "M8 11V7a4 4 0 0 1 8 0v4"} />
  </svg>
);

export const App: React.FC = () => {
  const viewport = useViewportProfile();
  const [theme, setTheme] = useState<ColorMode>(loadInitialTheme);
  const [tab, setTabState] = useState<TabId>(initialTabFromHash);
  const [phonePane, setPhonePane] = useState<"drive" | "agent">("drive");
  const [role, setRole] = useState<UiRole>(() => initialRole(window.history));
  const [snap, setSnap] = useState<DashboardSnapshot | null>(null);
  const [registry, setRegistry] = useState<RegistryData | null>(null);
  const [wsConnected, setWsConnected] = useState(false);
  const [demoMode, setDemoModeState] = useState(false);
  const [connNonce, setConnNonce] = useState(0);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsSection, setSettingsSection] = useState<SettingsSection>("robot");
  const [onboardingOpen, setOnboardingOpen] = useState(shouldShowOnboarding);
  const [safetyBusy, setSafetyBusy] = useState(false);
  const [streaming, setStreaming] = useState<StreamingStatusSnapshot | null>(null);
  const [streamingBusy, setStreamingBusy] = useState(false);
  const [dshStatus, setDshStatus] = useState<DshStatusSnapshot | null>(null);
  const [ros2Status, setRos2Status] = useState<Ros2StatusSnapshot | null>(null);
  const [omni, setOmni] = useState<OmniPublicStatus | null>(null);
  const [streamingView, setStreamingView] = useState<StreamingView>("all");
  const [dshMounted, setDshMounted] = useState(() => initialTabFromHash() === "dsh");
  const [dshSidecarOpen, setDshSidecarOpen] = useState(() => window.innerWidth >= 1200);
  const [activeConsoleSessionId, setActiveConsoleSessionId] = useState<string | null>(null);
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const toastId = useRef(0);
  const navRef = useRef<HTMLElement | null>(null);
  const roleRef = useRef(role);
  roleRef.current = role;
  const robotConnected = Boolean(snap?.body_state.link?.connected);
  const robotConnectedRef = useRef(robotConnected);
  robotConnectedRef.current = robotConnected;

  useEffect(() => {
    document.documentElement.setAttribute("data-theme", theme);
    try {
      window.localStorage.setItem("ohmybeni_theme", theme);
    } catch {
      // ignore
    }
  }, [theme]);

  const setTab = useCallback((id: TabId) => {
    setTabState(id);
    if (id === "dsh") setDshMounted(true);
    if (window.location.hash !== `#${id}`) window.history.replaceState(window.history.state, "", `#${id}`);
  }, []);

  // Rewrite a legacy `#streaming` bookmark to the Agent tab it now lives in.
  useEffect(() => {
    if (window.location.hash === "#streaming") window.history.replaceState(window.history.state, "", "#dsh");
  }, []);

  const openSettings = useCallback((section: SettingsSection = "robot") => {
    setSettingsSection(section);
    setSettingsOpen(true);
  }, []);

  const openFullAgent = useCallback(
    (sessionId?: string | null) => {
      if (sessionId) setActiveConsoleSessionId(sessionId);
      setTab("dsh");
    },
    [setTab],
  );

  /** Open the Agent tab while streaming mode owns it, optionally jumping to one of its views. */
  const openStreamingAgent = useCallback(
    (view?: StreamingView) => {
      if (view) setStreamingView(view);
      setTab("dsh");
    },
    [setTab],
  );

  const notify = useCallback((msg: string) => {
    const id = ++toastId.current;
    setToasts((cur) => [...cur.slice(-2), { id, msg, tone: toneForMessage(msg) }]);
    window.setTimeout(() => setToasts((cur) => cur.filter((t) => t.id !== id)), 3600);
  }, []);

  useEffect(() => {
    const followOtherTab = (event: StorageEvent) => {
      if (event.key === languageStorageKey() && (event.newValue === "en" || event.newValue === "zh")
          && event.newValue !== getLanguage()) reloadWithRole(roleRef.current, window);
    };
    window.addEventListener("storage", followOtherTab);
    return () => window.removeEventListener("storage", followOtherTab);
  }, []);

  const [languageBusy, setLanguageBusy] = useState(false);
  async function changeLanguage(next: Language) {
    if (next === getLanguage() || languageBusy) return;
    setLanguageBusy(true);
    try {
      if (!demoMode) {
        const saved = await apiRequest<{ data: { language: Language } }>("/api/settings/language", {
          method: "POST", body: { language: next }, role,
        });
        if (saved?.data?.language !== next) throw new Error(t("守护进程未确认更改", "The daemon did not confirm the change"));
      }
      setLanguage(next);
      reloadWithRole(roleRef.current, window);
    } catch (error) {
      notify(fmt("语言切换失败：{0}", "Language change failed: {0}", error instanceof Error ? error.message : error));
      setLanguageBusy(false);
    }
  }

  useEffect(() => {
    setDemoMode(demoMode);
    if (demoMode) {
      setWsConnected(false);
      void apiRequest<{ data: RegistryData }>("/api/registry")
        .then((r) => setRegistry(r.data))
        .catch(() => {});
      return demoEngine.subscribe((s) => setSnap(s));
    }

    let ws: WebSocket | null = null;
    let closed = false;
    let liveReady = false;
    let stateRetryTimer: number | null = null;
    const nativeShell = isNativeApp();

    void apiRequest<{ data: RegistryData }>("/api/registry")
      .then((r) => {
        if (!closed) setRegistry(r.data);
      })
      .catch(() => {});

    const fetchInitialState = () => {
      if (closed || liveReady) return;
      void apiRequest<{ data: DashboardSnapshot }>("/api/state")
        .then((r) => {
          if (!closed) {
            liveReady = true;
            if (stateRetryTimer !== null) {
              window.clearTimeout(stateRetryTimer);
              stateRetryTimer = null;
            }
            setSnap(r.data);
          }
        })
        .catch(() => {
          if (!closed && !liveReady && nativeShell) {
            stateRetryTimer = window.setTimeout(fetchInitialState, 800);
          }
        });
    };
    fetchInitialState();

    // Plain web browsers fall back to browser simulation if no daemon responds within 1.2 s.
    // Native iOS/macOS shells always run an embedded local daemon and must never auto-lock into demoMode.
    const demoFallbackTimer = nativeShell
      ? null
      : window.setTimeout(() => {
          if (!closed && !liveReady) {
            setDemoMode(true);
            setDemoModeState(true);
          }
        }, 1200);

    const connectWs = () => {
      if (closed) return;
      try {
        ws = new WebSocket(getDaemonWsUrl());
      } catch {
        return;
      }
      ws.onopen = () => {
        liveReady = true;
        if (demoFallbackTimer !== null) window.clearTimeout(demoFallbackTimer);
        if (stateRetryTimer !== null) {
          window.clearTimeout(stateRetryTimer);
          stateRetryTimer = null;
        }
        setWsConnected(true);
      };
      ws.onclose = () => {
        setWsConnected(false);
        if (!closed && (liveReady || nativeShell)) setTimeout(connectWs, 1500);
      };
      ws.onmessage = (ev) => {
        try {
          const msg = JSON.parse(ev.data as string) as { type: string; data: unknown };
          if (msg.type === "snapshot") {
            liveReady = true;
            setSnap(msg.data as DashboardSnapshot);
          } else if (msg.type === "streaming") {
            setStreaming(msg.data as StreamingStatusSnapshot);
          } else if (msg.type === "transcript") {
            setSnap((prev) =>
              prev
                ? {
                    ...prev,
                    transcript: [...prev.transcript.slice(-119), msg.data as DashboardSnapshot["transcript"][0]],
                  }
                : prev,
            );
          }
        } catch {
          // ignore
        }
      };
    };

    connectWs();
    return () => {
      closed = true;
      if (demoFallbackTimer !== null) window.clearTimeout(demoFallbackTimer);
      if (stateRetryTimer !== null) window.clearTimeout(stateRetryTimer);
      ws?.close();
    };
  }, [demoMode, connNonce]);

  // Load Qwen3.8 Omni Realtime voice & hands-free wake-word config
  useEffect(() => {
    let cancelled = false;
    void apiRequest<{ data: OmniPublicStatus }>("/api/omni/config")
      .then((r) => {
        if (!cancelled) setOmni(r.data);
      })
      .catch(() => {});
    void getStreamingStatus()
      .then((s) => {
        if (!cancelled) setStreaming(s);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [demoMode, connNonce]);

  const handsFree = useHandsFreeVoice({
    omni,
    role,
    demoMode,
    connected: robotConnected,
    beniSpeaking: Boolean(snap?.audio.speaking),
    notify,
  });

  const quickMic = useVoiceQuickMic({
    handsFree,
    role,
    demoMode,
    notify,
  });

  // Poll DSH runtime status (fast while active/booting, gentle in background)
  const dshState = dshStatus?.state;
  useEffect(() => {
    let cancelled = false;
    const poll = () => {
      void apiRequest<{ data: DshStatusSnapshot }>("/api/dsh/status")
        .then((r) => {
          if (!cancelled) {
            setDshStatus(r.data);
            if (r.data.state === "running") setDshMounted(true);
          }
        })
        .catch(() => {});
    };
    poll();
    const intervalMs =
      dshState === "bootstrapping" || dshState === "starting"
        ? 1200
        : tab === "dsh" || tab === "voice"
          ? 4000
          : 15000;
    const timer = window.setInterval(poll, intervalMs);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [tab, dshState, demoMode, connNonce]);

  // Poll embedded Pure-Rust ROS 2 DDS bridge status & live topic counters
  const ros2State = ros2Status?.state;
  useEffect(() => {
    let cancelled = false;
    const poll = () => {
      void apiRequest<{ data: Ros2StatusSnapshot }>("/api/ros2/status")
        .then((r) => {
          if (!cancelled) setRos2Status(r.data);
        })
        .catch(() => {});
    };
    poll();
    const intervalMs = tab === "telemetry" ? 1500 : ros2State === "running" ? 4000 : 12000;
    const timer = window.setInterval(poll, intervalMs);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [tab, ros2State, demoMode, connNonce]);

  const triggerEstop = useCallback(
    async (by = "dashboard-estop") => {
      triggerHaptic("error");
      try {
        await apiRequest("/api/estop", {
          method: "POST",
          role: roleRef.current,
          body: { by, reason: t("用户触发全局急停", "User triggered emergency stop") },
        });
        notify(t("全局急停已执行：已发送 ispause=1 并切断语音与运动", "Emergency stop engaged. Motion and speech stopped (ispause=1)."));
      } catch (e) {
        notify(fmt("急停失败: {0}", "Emergency stop failed: {0}", (e as Error).message));
      }
    },
    [notify],
  );

  // Global Shift+Escape E-Stop shortcut (never hijack bare Spacebar, which is used for jump/scroll)
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!robotConnectedRef.current) return;
      const tag = (e.target as HTMLElement | null)?.tagName;
      if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || tag === "IFRAME") return;
      if (e.shiftKey && e.code === "Escape") {
        e.preventDefault();
        void triggerEstop("keyboard-shift-esc");
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [triggerEstop]);

  // The ONE safety lock: on = no jumping and no >1 m/s boost. It never gates keyboard driving.
  const setSafetyLock = async (locked: boolean) => {
    if (role !== "debug") {
      notify(t("安全锁仅「调试」角色可切换", "The Debug role is required to change the safety lock"));
      return;
    }
    const body: SafetyRequest = { companion_mode: locked };
    setSafetyBusy(true);
    try {
      try {
        await apiRequest("/api/safety", { method: "POST", role, body });
      } catch (e) {
        // Daemons that predate `/api/safety` only expose the legacy unlock route
        if (!/HTTP 40[45]|JSON|Unexpected|not valid/i.test((e as Error).message)) throw e;
        await apiRequest("/api/safety/unlock", { method: "POST", role, body });
      }
      const st = await apiRequest<{ data: DashboardSnapshot }>("/api/state");
      setSnap(st.data);
      triggerHaptic("medium");
      notify(
        locked
          ? t("安全锁已开启：限制跳跃与 >1 m/s 高速，键盘驾驶不受影响", "Safety lock on. Jumps and speeds above 1 m/s are restricted; keyboard driving is available.")
          : t("安全锁已解除：可跳跃（Space）与高速加速（Shift）", "Safety lock off. Space enables jumping and Shift enables boost."),
      );
    } catch (e) {
      notify(fmt("安全锁变更被拒: {0}", "Safety lock change rejected: {0}", (e as Error).message));
    } finally {
      setSafetyBusy(false);
    }
  };

  const sendStand = (stand: boolean) => {
    const body: StandRequest = stand ? { stand: true, height: HEIGHT_STAND } : { stand: false };
    return apiRequest("/api/stand", { method: "POST", role, body })
      .then(() => notify(stand ? t("已发送站立指令 (islock=0)", "Stand command sent (islock=0)") : t("已发送折叠趴下指令 (islock=1)", "Fold command sent (islock=1)")))
      .catch((e) => notify((e as Error).message));
  };

  const disconnectRobot = () =>
    apiRequest("/api/disconnect", { method: "POST", role, body: {} })
      .then(() => {
        triggerHaptic("light");
        notify(t("已断开机器人连接", "Robot disconnected"));
      })
      .catch((e) => notify(fmt("断开连接失败: {0}", "Disconnect failed: {0}", (e as Error).message)));

  const connectDaemon = (url: string) => {
    const previousBase = getDaemonBaseUrl();
    setDaemonBaseUrl(url);
    if (getDaemonBaseUrl() !== previousBase || demoMode) {
      // Load this robot's saved language together with its dashboard.
      reloadWithRole(roleRef.current, window);
      return;
    }
    setDemoMode(false);
    setDemoModeState(false);
    setSnap(null);
    setConnNonce((n) => n + 1);
    notify(fmt("正在连接 {0} beni-daemon…", "Connecting to {0} beni-daemon…", url || t("同源", "same-origin")));
  };

  const mode = snap?.body_state.mode ?? "READY";
  const soc = snap?.body_state.digest?.battery_soc as number | string | null | undefined;
  const socNum = soc === null || soc === undefined ? null : Number(soc);
  const rtt = snap?.tx_scheduler.last_ping_rtt_ms;
  const sched = snap?.topics["device/status/scheduler/status"]?.data ?? {};
  const isLocked = Number(sched.is_locked ?? snap?.joystick.islock ?? 1) === 1;
  const dshPopoutUrl = resolveSameSiteIframeUrl(dshStatus?.embed_url);
  // Streaming mode replaces the Agent tab and the home Agent console in place (never an extra tab or strip).
  const streamingOn = Boolean(streaming?.config.enabled);
  const streamingTone: Tone =
    streaming?.phase === "running"
      ? "ok"
      : streaming?.phase === "watching"
        ? "info"
        : streaming?.phase === "idle"
          ? "neutral"
          : "warn";
  const streamingNavDetail = !streaming
    ? ""
    : streaming.phase === "running" && streaming.stats.live_hz > 0
      ? `${streaming.stats.live_hz.toFixed(1)}Hz`
      : streaming.phase === "watching"
        ? t("监控", "Watch")
        : streaming.phase === "asking"
          ? t("待确认", "Asking")
          : streaming.phase === "yielded"
            ? t("让权", "Yielded")
            : streaming.phase === "soft_paused"
              ? t("暂停", "Paused")
              : "";
  const firstWakeWord = omni?.wake_words?.[0] || "Beni";
  const aec = handsFree.aecTelemetry;
  const duplex = aec?.aec_mode === "full_duplex";
  const effSupp = Math.max(aec?.erle_db ?? 0, aec?.suppression_db ?? 0);
  const canInterrupt =
    duplex &&
    ((aec.delay_locked && effSupp >= 8) || Boolean(aec.nl_ready)) &&
    ["Idle", "FarSingle", "NearCand", "EchoTail", "OnsetBlank"].includes(aec.dtd_state);
  const liveSubtitleSnippet = handsFree.liveTranscript
    ? handsFree.liveTranscript.length > 16
      ? `…${handsFree.liveTranscript.slice(-15)}`
      : handsFree.liveTranscript
    : "";
  const handsFreeLabel = !robotConnected
    ? t("未连静音", "Offline · muted")
    : !handsFree.enabled
      ? t("免提唤醒", "Hands-free")
    : handsFree.awaitingGesture
      ? t("点页面启麦", "Click to enable mic")
      : liveSubtitleSnippet && (handsFree.phase === "capturing" || handsFree.phase === "processing")
        ? `「${liveSubtitleSnippet}」`
        : duplex && aec.dtd_state === "Barge"
          ? t("聆听插话…", "Listening for interruption…")
          : handsFree.phase === "capturing"
            ? t("收音中…", "Listening…")
            : handsFree.phase === "processing"
              ? t("识别中…", "Transcribing…")
              : canInterrupt && snap?.audio.speaking
                ? t("可随时插话", "Ready for interruptions")
                : handsFree.phase === "muted_echo"
                  ? t("防回声", "Echo guard")
                  : handsFree.phase === "awake"
                    ? omni?.wake_mode === "continuous"
                      ? t("连续免提", "Continuous listening")
                      : fmt("已唤醒 {0}s", "Awake for {0}s", handsFree.awakeRemainingSec)
                    : fmt("喊「{0}」", "Say “{0}”", firstWakeWord);

  // On tight desktop widths the tab strip scrolls horizontally: keep the current tab (and its
  // streaming-mode label) inside the visible part instead of letting it clip at the edge.
  useEffect(() => {
    const nav = navRef.current;
    const link = nav?.querySelector<HTMLElement>(".nav-link.active");
    if (!nav || !link) return;
    const navBox = nav.getBoundingClientRect();
    const linkBox = link.getBoundingClientRect();
    if (linkBox.left < navBox.left) nav.scrollLeft += linkBox.left - navBox.left;
    else if (linkBox.right > navBox.right) nav.scrollLeft += linkBox.right - navBox.right;
  }, [tab, streamingOn, streamingNavDetail, viewport.layoutClass]);

  const isMacNative = getRuntimePlatform() === "macos";
  const isPhoneLockedView = viewport.layoutClass === "phone" && tab === "voice";
  const isTabletLockedView = viewport.layoutClass === "tablet" && tab === "voice";
  const isDesktopLockedView =
    isMacNative || (viewport.layoutClass === "desktop" && (tab === "voice" || tab === "dsh"));
  // Pause page-level touch scroll lock while SettingsModal is open so Settings scrolls freely on iPhone/iPad,
  // while keeping `.app-root-phone-cockpit` / `.app-root-tablet-cockpit` fixed underneath.
  const isTouchCockpitLocked = (isPhoneLockedView || isTabletLockedView) && !settingsOpen && !onboardingOpen;

  // Lock root html/body on macOS native app and desktop cockpit/Agent tabs so the outer document
  // never drags or rubber-bands vertically (internal panels & scrollable tabs keep smooth scroll).
  useEffect(() => {
    if (!isDesktopLockedView) return;
    const html = document.documentElement;
    const body = document.body;
    html.classList.add("desktop-viewport-lock");
    body.classList.add("desktop-viewport-lock");
    window.scrollTo(0, 0);
    return () => {
      html.classList.remove("desktop-viewport-lock");
      body.classList.remove("desktop-viewport-lock");
    };
  }, [isDesktopLockedView]);

  // Strictly lock vertical page scrolling & Safari rubber-band bounce on iPhone & iPad
  // while on the 互动与驾驶 cockpit page, preserving scroll inside chat/modal scrollers.
  useEffect(() => {
    if (!isTouchCockpitLocked) return;
    const html = document.documentElement;
    const body = document.body;
    html.classList.add("touch-cockpit-lock");
    body.classList.add("touch-cockpit-lock");
    window.scrollTo(0, 0);

    const SCROLL_ALLOW_SELECTOR =
      '.ac-log, .ac-stream, .modal-body, .modal-sidebar, .settings-pane, .settings-nav, .voice-grid, .dsh-logs, .code-block, .touch-extras-body, .ac-tool-body, .ac-think-body, textarea, [data-allow-scroll="true"]';

    const onTouchMove = (e: TouchEvent) => {
      const target = e.target as HTMLElement | null;
      if (!target) {
        if (e.cancelable) e.preventDefault();
        return;
      }
      if (target.closest('input[type="range"], select')) return;

      // Never trap touch scrolling inside any open modal/dialog (Settings, Touch Extras, G7 Report, etc.)
      const dialog = target.closest('.modal-backdrop, [role="dialog"]') as HTMLElement | null;
      if (dialog) {
        let cur: HTMLElement | null = target;
        while (cur && cur !== dialog) {
          if (
            cur.matches(SCROLL_ALLOW_SELECTOR) ||
            cur.scrollHeight > cur.clientHeight + 1 ||
            cur.scrollWidth > cur.clientWidth + 1
          ) {
            return;
          }
          cur = cur.parentElement;
        }
        return;
      }

      const scroller = target.closest(SCROLL_ALLOW_SELECTOR) as HTMLElement | null;
      if (scroller) {
        const canScrollY = scroller.scrollHeight > scroller.clientHeight + 1;
        const canScrollX = scroller.scrollWidth > scroller.clientWidth + 1;
        if (canScrollY || canScrollX) return;
      }
      if (e.cancelable) e.preventDefault();
    };

    document.addEventListener("touchmove", onTouchMove, { passive: false });
    return () => {
      document.removeEventListener("touchmove", onTouchMove);
      html.classList.remove("touch-cockpit-lock");
      body.classList.remove("touch-cockpit-lock");
    };
  }, [isTouchCockpitLocked]);

  return (
    <div
      className={`app-root ${tab === "dsh" ? "app-root-dsh" : ""} ${
        isDesktopLockedView ? "app-root-desktop-locked" : ""
      } ${isPhoneLockedView ? "app-root-phone-cockpit" : ""} ${
        isTabletLockedView ? "app-root-tablet-cockpit" : ""
      }`}
      data-layout={viewport.layoutClass}
    >
      {/* Calm 48px single-row studio bar: brand + underline tabs + live telemetry + safety / voice / theme / role / E-stop */}
      <header className="topbar">
        <div className="topbar-inner">
          <a
            href="#voice"
            className="brand"
            onClick={(e) => {
              e.preventDefault();
              setTab("voice");
            }}
          >
            <span className="brand-glyph" aria-hidden="true">
              <span className="brand-eyes">
                <span />
                <span />
              </span>
            </span>
            <span className="brand-wordmark">OhMyBeni</span>
          </a>

          <nav className="primary-nav" ref={navRef} aria-label={t("主导航", "Main navigation")}>
            {NAV_ITEMS.map((item) => (
              <button
                key={item.id}
                type="button"
                className={`nav-link ${tab === item.id ? "active" : ""}`}
                aria-current={tab === item.id ? "page" : undefined}
                title={
                  item.id === "dsh" && streamingOn
                    ? t("Agent 当前处于流式模式", "Agent is running in streaming mode")
                    : undefined
                }
                onClick={() => setTab(item.id)}
              >
                {item.label}
                {item.id === "dsh" && streamingOn ? (
                  <>
                    <StatusDot tone={streamingTone} />
                    <span className="nav-meta nav-meta-stream">
                      {t("流式", "Stream")}
                      {streamingNavDetail && <span className="nav-meta-detail"> · {streamingNavDetail}</span>}
                    </span>
                  </>
                ) : item.id === "dsh" && dshStatus && dshStatus.state !== "stopped" ? (
                  <StatusDot
                    tone={
                      dshStatus.state === "running"
                        ? "ok"
                        : dshStatus.state === "error"
                          ? "danger"
                          : "warn"
                    }
                  />
                ) : null}
                {item.id === "explorer" && snap && (
                  <span className="nav-meta">
                    {snap.observed_count}/{snap.total_registry_topics}
                  </span>
                )}
                {item.id === "telemetry" && snap && snap.hms_faults.length > 0 && <StatusDot tone="danger" />}
                {item.id === "telemetry" && (!snap || snap.hms_faults.length === 0) && ros2Status?.state === "running" && (
                  <StatusDot tone="ok" />
                )}
              </button>
            ))}
          </nav>

          <div className="topbar-tools">
            {/* Compact ROS 2 DDS status chip (appears when running or in error; click to configure/monitor) */}
            {ros2Status && ros2Status.state !== "stopped" && (
              <button
                type="button"
                className="tb-chip tb-ros2-chip tb-desktop-only"
                onClick={() => openSettings("ros2")}
                title={fmt("ROS 2 DDS 桥接{0} · ROS_DOMAIN_ID={1} · {2}（点击配置）", "ROS 2 DDS bridge {0} · ROS_DOMAIN_ID={1} · {2} (click to configure)", ros2Status.state === "running" ? t("运行中", "running") : t("异常", "error"), ros2Status.config.domain_id, ros2Status.monitor.node_fqn)}
              >
                <StatusDot tone={ros2Status.state === "running" ? "ok" : "danger"} />
                <strong>ROS2</strong>
                <span className="tb-chip-rtt">D{ros2Status.config.domain_id}</span>
              </button>
            )}

            {/* Compact live hardware & robot status chip */}
            {snap && robotConnected ? (
              <div className="tb-group">
                <button
                  type="button"
                  className="tb-chip"
                  onClick={() => openSettings("robot")}
                  title={fmt("机器人 {0} · {1} · 点击设置", "Robot {0} · {1} · Click for settings", snap.connection.robot_addr, isLocked ? t("折叠", "Folded") : t("站立", "Stand"))}
                >
                  <StatusDot tone={toneForMode(mode)} />
                  <strong>{mode}</strong>
                  {socNum !== null && !Number.isNaN(socNum) && (
                    <span style={{ color: socNum < 25 ? "var(--danger)" : undefined }}>{socNum}%</span>
                  )}
                  {rtt !== null && rtt !== undefined && <span className="tb-chip-rtt">{rtt}ms</span>}
                </button>
                {!demoMode && (
                  <button
                    type="button"
                    className="tb-btn tb-disconnect-btn"
                    onClick={() => void disconnectRobot()}
                    title={t("断开当前机器人连接", "Disconnect the current robot")}
                  >
                    <span className="tb-disconnect-full">{t("断开连接", "Disconnect robot")}</span>
                    <span className="tb-disconnect-short">{t("断开", "Disconnect")}</span>
                  </button>
                )}
              </div>
            ) : (
              <div className="tb-group">
                <button
                  type="button"
                  className="tb-chip"
                  onClick={() => openSettings("robot")}
                  title={demoMode ? t("当前为浏览器仿真模式，点击连接本机 beni-daemon", "Browser simulation. Click to connect to the local beni-daemon.") : t("未连接机器人，点击配置真机", "No robot connected. Click to configure pairing.")}
                >
                  <StatusDot tone={wsConnected ? "warn" : demoMode ? "info" : "danger"} />
                  <span>{wsConnected ? t("未连真机", "No robot") : demoMode ? t("浏览器仿真", "Simulation") : t("守护离线", "Daemon offline")}</span>
                </button>
              </div>
            )}

            {/* Quick posture switch — the cockpit page owns the full 3-step posture ladder instead */}
            {snap && robotConnected && tab !== "voice" && (
              <span className="tb-desktop-only">
                <Segmented<"stand" | "fold">
                  compact
                  ariaLabel={t("机器人姿态", "Robot posture")}
                  value={isLocked ? "fold" : "stand"}
                  onChange={(v) => void sendStand(v === "stand")}
                  options={[
                    { value: "stand", label: t("站立", "Stand") },
                    { value: "fold", label: t("趴下", "Fold") },
                  ]}
                />
              </span>
            )}

            {/* The single safety lock: on = no jumping + no >1 m/s boost (keyboard driving is never gated) */}
            {snap && (
              <button
                type="button"
                role="switch"
                className={`safety-pill tb-desktop-only ${snap.companion_mode ? "locked" : "unlocked"}`}
                aria-checked={snap.companion_mode}
                aria-label={t("安全锁", "Safety lock")}
                aria-disabled={role !== "debug" || undefined}
                disabled={safetyBusy}
                onClick={() => void setSafetyLock(!snap.companion_mode)}
                title={
                  (snap.companion_mode
                    ? t("安全锁已开启：仅限制「跳跃」与「>1 m/s 高速」，键盘驾驶与姿态切换不受影响。点击解除。", "Safety lock on. Jumping and speeds above 1 m/s are restricted. Keyboard driving and posture controls remain available. Click to unlock.")
                    : t("安全锁已解除：允许跳跃（Space）与高速加速（按住 Shift）。点击重新开启。", "Safety lock off. Press Space to jump or hold Shift to boost. Click to lock.")) +
                  (role !== "debug" ? t("（仅「调试」角色可切换）", " (Debug role required)") : "")
                }
              >
                <LockGlyph open={!snap.companion_mode} />
                <span>{t("安全锁", "Safety lock")}</span>
                <span className="safety-pill-sub">{snap.companion_mode ? t("限速禁跳", "Speed cap · no jumps") : t("已解除", "Unlocked")}</span>
                <span className="safety-switch" aria-hidden="true" />
              </button>
            )}

            {/* Streaming mode switch (default OFF): morphs the Agent tab and the home Agent console in place */}
            {snap && streaming && (
              <button
                type="button"
                role="switch"
                className={`safety-pill stream-pill tb-desktop-only ${streaming.config.enabled ? "locked stream-on" : ""}`}
                aria-checked={streaming.config.enabled}
                aria-label={t("流式模式", "Streaming mode")}
                disabled={streamingBusy}
                onClick={async () => {
                  const wantEnabled = !streaming.config.enabled;
                  setStreamingBusy(true);
                  try {
                    const next = await updateStreamingConfig({ enabled: wantEnabled }, role);
                    setStreaming(next);
                    notify(
                      wantEnabled
                        ? t("流式模式已开启：Agent 已切换为流式，直接说话或输入即可对话", "Streaming mode is on. Agent now runs in streaming mode; speak or type to talk to Beni.")
                        : t("流式模式已关闭，已恢复普通 Agent", "Streaming mode is off. The regular Agent is back."),
                    );
                  } catch (err) {
                    notify(t("切换流式模式失败：", "Failed to toggle streaming mode: ") + String(err instanceof Error ? err.message : err));
                  } finally {
                    setStreamingBusy(false);
                  }
                }}
                title={
                  streaming.config.enabled
                    ? t("流式模式已开启：Agent 页面与主页 Agent 控制台已切换为流式，原 Agent 暂停。点击关闭并恢复普通 Agent。", "Streaming mode is on. The Agent page and the home Agent console run in streaming mode and the regular Agent is paused. Click to turn it off.")
                    : t("开启流式模式：Agent 页面与主页 Agent 控制台原地切换为流式，直接对话并持续监控上下文。", "Turn on streaming mode. The Agent page and the home Agent console switch in place to direct chat with continuous context monitoring.")
                }
              >
                <Icon name="waveform" size={13} />
                <span>{t("流式", "Stream")}</span>
                <span className="safety-pill-sub">
                  {streaming.config.enabled
                    ? streaming.phase === "running" && streaming.stats.live_hz > 0
                      ? `${streaming.stats.live_hz.toFixed(1)}Hz`
                      : streaming.phase === "watching"
                        ? t("监控", "Watch")
                        : t("已开", "On")
                    : t("关", "Off")}
                </span>
                <span className="safety-switch" aria-hidden="true" />
              </button>
            )}

            {/* Agent tab quick layout controls (sidecar toggle + DSH popout; the popout is hidden in streaming mode) */}
            {tab === "dsh" && (
              <div className="tb-group">
                {!streamingOn && dshPopoutUrl && (
                  <a
                    href={dshPopoutUrl}
                    target="_blank"
                    rel="noopener noreferrer"
                    className="tb-icon-btn"
                    title={t("在新标签页打开完整 DSH", "Open DSH in a new tab")}
                    aria-label={t("在新标签页打开完整 DSH", "Open DSH in a new tab")}
                  >
                    <Icon name="externalLink" size={14} />
                  </a>
                )}
                <button
                  type="button"
                  className={`tb-icon-btn tb-desktop-only ${dshSidecarOpen ? "active" : ""}`}
                  onClick={() => setDshSidecarOpen((v) => !v)}
                  title={dshSidecarOpen ? t("隐藏右侧 Beni 伴随栏", "Hide Beni sidebar") : t("显示右侧 Beni 伴随栏", "Show Beni sidebar")}
                  aria-label={t("切换右侧 Beni 伴随栏", "Toggle Beni sidebar")}
                >
                  <Icon name="panelRight" size={14} />
                </button>
              </div>
            )}

            {/* Hands-free wake-word listener toggle + microphone selector (on iPhone, voice lives in bottom mic FAB) */}
            <div className="hf-split tb-desktop-only">
              <button
                type="button"
                className={`hf-btn phase-${handsFree.phase}`}
                disabled={demoMode || !robotConnected}
                onClick={() => void handsFree.toggle()}
                title={
                  !robotConnected
                    ? t("未连接机器人时自动关闭语音监听，避免空闲设备误听", "Listening stops automatically when the robot disconnects")
                    : handsFree.enabled
                      ? fmt("免提语音监听已开启（点击关闭）· 模式：{0}{1}", "Hands-free listening is on (click to turn off) · {0}{1}", omni?.wake_mode === "continuous" ? t("全免提连续对话", "Continuous conversation") : fmt("唤醒词「{0}」", "Wake word “{0}”", firstWakeWord), handsFree.activeDeviceLabel ? fmt(" · 麦克风：{0}", " · Microphone: {0}", handsFree.activeDeviceLabel) : "")
                      : fmt("开启免提语音唤醒：直接喊「{0}」或「{1}，帮我…」下发语音指令", "Enable hands-free voice. Say “{0}” or “{1}, help me…” to give a command.", firstWakeWord, firstWakeWord)
                }
              >
                <Icon name={handsFree.enabled ? "waveform" : "mic"} size={13} />
                <span className="hf-btn-label">{handsFreeLabel}</span>
                {handsFree.enabled && handsFree.lastSpeakerMatched && handsFree.lastSpeakerName && (
                  <span
                    className="hf-speaker-badge"
                    title={
                      handsFree.lastSpeakerScore !== null
                        ? fmt("声纹识别：{0} ({1}%)", "Speaker identified: {0} ({1}%)", handsFree.lastSpeakerName, Math.round(handsFree.lastSpeakerScore * 100))
                        : fmt("声纹识别：{0}", "Speaker identified: {0}", handsFree.lastSpeakerName)
                    }
                  >
                    {handsFree.lastSpeakerName}
                  </span>
                )}
                {handsFree.enabled && (
                  <span className="hf-meter" aria-hidden="true">
                    <span
                      className="hf-meter-fill"
                      style={{ width: `${Math.max(12, Math.round(handsFree.level * 100))}%` }}
                    />
                  </span>
                )}
              </button>
              <MicPickerPopoverButton handsFree={handsFree} demoMode={demoMode} notify={notify} />
            </div>

            <LanguageSwitch onChange={changeLanguage} busy={languageBusy} />
            <button
              type="button"
              className="tb-icon-btn tb-desktop-only"
              onClick={() => setTheme((t) => (t === "light" ? "dark" : "light"))}
              title={theme === "light" ? t("切换暗色模式", "Switch to dark mode") : t("切换亮色模式", "Switch to light mode")}
              aria-label={t("切换明暗主题", "Switch color theme")}
            >
              <Icon name={theme === "light" ? "moon" : "sun"} size={14} />
            </button>

            <span className="tb-desktop-only">
              <Segmented<UiRole>
                compact
                ariaLabel={t("权限主体", "Access role")}
                value={role}
                onChange={setRole}
                options={[
                  { value: "debug", label: t("调试", "Debug"), title: t("Debug：全功能调试", "Debug: all engineering controls") },
                  { value: "guardian", label: t("监护", "Guardian"), title: t("Guardian：屏蔽原始协议", "Guardian: raw protocol controls unavailable") },
                ]}
              />
            </span>

            <button
              type="button"
              className="tb-icon-btn"
              onClick={() =>
                openSettings(
                  tab === "dsh"
                    ? "dsh"
                    : tab === "telemetry"
                      ? getNativeCapabilities().localRos2
                        ? "ros2"
                        : "robot"
                      : tab === "voice"
                        ? "voice"
                        : "robot",
                )
              }
              title={t("系统设置（机器人凭据 / Agent 与大模型 / 语音与系统朗读 / ROS 2 / 手机与触控）", "Settings (robot pairing, agent and models, speech, ROS 2, mobile controls)")}
              aria-label={t("系统设置", "Settings")}
            >
              <Icon name="settings" size={14} />
            </button>

            {robotConnected && mode === "PAUSED" && (
              <button
                type="button"
                className="tb-resume"
                onClick={() =>
                  apiRequest("/api/resume", { method: "POST", role, body: { by: `dashboard-${role}` } })
                    .then(() => notify(t("已解除暂停锁定，恢复 READY", "Pause released · READY")))
                    .catch((e) => notify(fmt("解除暂停失败: {0}", "Failed to resume: {0}", (e as Error).message)))
                }
                title={t("解除急停/暂停锁定，恢复 READY", "Release emergency stop or pause and return to READY")}
              >{t("解除暂停", "Resume")}</button>
            )}

            <button
              type="button"
              className="estop-btn"
              disabled={!robotConnected}
              onClick={() => void triggerEstop()}
              title={robotConnected ? t("全局急停（Shift + Esc）", "Emergency stop (Shift + Esc)") : t("未连接机器人", "Robot disconnected")}
            >
              <Icon name="octagon" size={14} stroke={2.2} />{t("急停", "E-stop")}</button>
          </div>
        </div>
      </header>

      {/* Live workspace */}
      <main className={`workspace ${tab === "dsh" ? "workspace-dsh" : tab === "voice" ? "workspace-cockpit" : ""}`}>
        {!snap ? (
          <div className="loading-state">
            <div>
              <div className="spinner" />
              <div style={{ color: "var(--text)", fontWeight: 650 }}>{t("正在连接 beni-daemon…", "Connecting to beni-daemon…")}</div>
              <div className="text-sm" style={{ marginTop: 6 }}>{t("本机请运行 ", "Run locally: ")}<code>beni-daemon daemon --dsh</code>{t("（默认 http://127.0.0.1:8765）", " (default http://127.0.0.1:8765)")}</div>
            </div>
          </div>
        ) : (
          <>
            {/* Regular Agent (DSH) stays mounted but hidden and inactive while streaming mode owns the Agent tab */}
            {dshMounted && (
              <div className="dsh-keepalive" style={{ display: tab === "dsh" && !streamingOn ? "flex" : "none" }}>
                <DshTab
                  snap={snap}
                  role={role}
                  colorMode={theme}
                  demoMode={demoMode}
                  active={tab === "dsh" && !streamingOn}
                  sidecarOpen={dshSidecarOpen}
                  activeSessionId={activeConsoleSessionId}
                  omni={omni}
                  onOmniChange={setOmni}
                  handsFree={handsFree}
                  dshStatus={dshStatus}
                  onStatusChange={setDshStatus}
                  onOpenDshSettings={() => openSettings("dsh")}
                  onOpenVoiceSettings={() => openSettings("voice")}
                  onActiveSessionChange={setActiveConsoleSessionId}
                  notify={notify}
                  onOpenSettings={() => openSettings("robot")}
                />
              </div>
            )}

            {/* Streaming mode: the Agent tab itself becomes the streaming view, in place */}
            {tab === "dsh" && streamingOn && streaming && (
              <StreamingTab
                snap={snap}
                streaming={streaming}
                role={role}
                colorMode={theme}
                demoMode={demoMode}
                omni={omni}
                handsFree={handsFree}
                sidecarOpen={dshSidecarOpen}
                view={streamingView}
                onViewChange={setStreamingView}
                onStreamingChange={setStreaming}
                onOpenSettings={() => openSettings("dsh")}
                onOpenRobotSettings={() => openSettings("robot")}
                onOpenVoiceSettings={() => openSettings("voice")}
                notify={notify}
              />
            )}

            {tab === "voice" ? (
              <VoiceTab
                snap={snap}
                role={role}
                colorMode={theme}
                demoMode={demoMode}
                omni={omni}
                onOmniChange={setOmni}
                handsFree={handsFree}
                quickMic={quickMic}
                phonePane={phonePane}
                onPhonePaneChange={setPhonePane}
                dshStatus={dshStatus}
                onDshStatusChange={setDshStatus}
                onOpenFullAgent={openFullAgent}
                onOpenDshSettings={() => openSettings("dsh")}
                onOpenVoiceSettings={() => openSettings("voice")}
                onActiveSessionChange={setActiveConsoleSessionId}
                notify={notify}
                onOpenSettings={() => openSettings("robot")}
                onTriggerEstop={() => void triggerEstop("hud-estop")}
                onToggleSafetyLock={() => snap && void setSafetyLock(!snap.companion_mode)}
                safetyBusy={safetyBusy}
                streaming={streaming}
                onStreamingChange={setStreaming}
                onOpenStreaming={openStreamingAgent}
              />
            ) : tab === "telemetry" ? (
              <TelemetryHmsTab
                snap={snap}
                role={role}
                demoMode={demoMode}
                ros2Status={ros2Status}
                onRos2StatusChange={setRos2Status}
                notify={notify}
                onOpenSettings={() => openSettings("robot")}
                onOpenRos2Settings={() => openSettings("ros2")}
              />
            ) : tab === "explorer" ? (
              <ExplorerTab snap={snap} registry={registry} role={role} notify={notify} />
            ) : null}
          </>
        )}
      </main>

      {(quickMic.pttRecording || quickMic.uploading) && (
        <div className="ptt-float-banner" role="status" aria-live="polite">
          <span className={`status-dot ${quickMic.pttRecording ? "danger" : "warn"}`} />
          <span>{quickMic.pttRecording ? t("正在聆听，松开发送语音指令…", "Listening. Release to send your voice command…") : t("正在识别并下发给 Beni…", "Transcribing and sending to Beni…")}</span>
        </div>
      )}

      {/* Native 5-Slot Phone Bottom Tab Bar with Raised Center Mic FAB (Hold-to-Talk + Tap-for-Hands-Free) */}
      <nav className="mobile-bottom-nav" aria-label={t("移动端主导航", "Mobile navigation")}>
        <button
          type="button"
          className={`mobile-tab-btn ${tab === "voice" && phonePane === "drive" ? "active" : ""}`}
          aria-current={tab === "voice" && phonePane === "drive" ? "page" : undefined}
          onClick={() => {
            triggerHaptic("light");
            setPhonePane("drive");
            setTab("voice");
          }}
        >
          <span className="mobile-tab-icon">
            <Icon name="joystick" size={19} stroke={tab === "voice" && phonePane === "drive" ? 2.1 : 1.8} />
          </span>
          <span className="mobile-tab-label">{t("驾驶", "Drive")}</span>
        </button>

        <button
          type="button"
          className={`mobile-tab-btn ${tab === "voice" && phonePane === "agent" ? "active" : ""}`}
          aria-current={tab === "voice" && phonePane === "agent" ? "page" : undefined}
          onClick={() => {
            triggerHaptic("light");
            setPhonePane("agent");
            setTab("voice");
          }}
        >
          <span className="mobile-tab-icon">
            <Icon
              name={streamingOn ? "waveform" : "sparkle"}
              size={19}
              stroke={tab === "voice" && phonePane === "agent" ? 2.1 : 1.8}
            />
            {streamingOn ? (
              <StatusDot tone={streamingTone} />
            ) : dshStatus && dshStatus.state !== "stopped" ? (
              <StatusDot
                tone={
                  dshStatus.state === "running"
                    ? "ok"
                    : dshStatus.state === "error"
                      ? "danger"
                      : "warn"
                }
              />
            ) : null}
          </span>
          <span className="mobile-tab-label">{streamingOn ? t("流式 Agent", "Stream") : "Agent"}</span>
        </button>

        <div className="mobile-mic-slot">
          <button
            type="button"
            className={`mobile-mic-fab ${
              quickMic.pttRecording
                ? "is-ptt"
                : quickMic.uploading
                  ? "is-busy"
                  : quickMic.handsFreeOn
                    ? "is-handsfree"
                    : ""
            }`}
            aria-label={
              quickMic.pttRecording
                ? t("松开发送语音", "Release to send voice")
                : quickMic.handsFreeOn
                  ? t("免提唤醒运行中，单击关闭，长按说话", "Hands-free is on. Tap to turn off or hold to speak.")
                  : t("按住说话，单击开启免提唤醒", "Hold to speak or tap for hands-free mode")
            }
            {...quickMic.handlers}
          >
            <Icon
              name={quickMic.pttRecording || quickMic.handsFreeOn ? "waveform" : "mic"}
              size={22}
              stroke={2.1}
            />
          </button>
          <span
            className={`mobile-mic-label ${
              quickMic.pttRecording
                ? "is-ptt"
                : quickMic.handsFreeOn
                  ? "is-handsfree"
                  : ""
            }`}
          >
            {quickMic.pttRecording
              ? t("松开发送", "Release to send")
              : quickMic.uploading
                ? t("识别中", "Transcribing")
                : quickMic.handsFreeOn
                  ? t("免提中", "Hands-free on")
                  : t("按住说", "Hold to talk")}
          </span>
        </div>

        <button
          type="button"
          className={`mobile-tab-btn ${tab === "telemetry" ? "active" : ""}`}
          aria-current={tab === "telemetry" ? "page" : undefined}
          onClick={() => {
            triggerHaptic("light");
            setTab("telemetry");
          }}
        >
          <span className="mobile-tab-icon">
            <Icon name="activity" size={19} stroke={tab === "telemetry" ? 2.1 : 1.8} />
            {snap && snap.hms_faults.length > 0 ? (
              <StatusDot tone="danger" />
            ) : ros2Status?.state === "running" ? (
              <StatusDot tone="ok" />
            ) : null}
          </span>
          <span className="mobile-tab-label">{t("遥测", "Telemetry")}</span>
        </button>

        <button
          type="button"
          className={`mobile-tab-btn ${tab === "explorer" ? "active" : ""}`}
          aria-current={tab === "explorer" ? "page" : undefined}
          onClick={() => {
            triggerHaptic("light");
            setTab("explorer");
          }}
        >
          <span className="mobile-tab-icon">
            <Icon name="compass" size={19} stroke={tab === "explorer" ? 2.1 : 1.8} />
          </span>
          <span className="mobile-tab-label">{t("协议", "Protocol")}</span>
        </button>
      </nav>

      <SettingsModal
        aecTelemetry={handsFree.aecTelemetry}
        open={settingsOpen}
        initialSection={settingsSection}
        role={role}
        demoMode={demoMode}
        connected={robotConnected}
        robotAddr={snap?.connection.robot_addr}
        theme={theme}
        onToggleTheme={() => setTheme((t) => (t === "light" ? "dark" : "light"))}
        onRoleChange={setRole}
        safetyLocked={snap?.companion_mode}
        onToggleSafetyLock={snap ? () => void setSafetyLock(!snap.companion_mode) : undefined}
        safetyBusy={safetyBusy}
        omni={omni}
        onOmniChange={setOmni}
        dshStatus={dshStatus}
        onDshStatusChange={setDshStatus}
        ros2Status={ros2Status}
        onRos2StatusChange={setRos2Status}
        streaming={streaming}
        onStreamingChange={setStreaming}
        onConnectDaemon={connectDaemon}
        onOpenOnboarding={() => {
          setSettingsOpen(false);
          setOnboardingOpen(true);
        }}
        onClose={() => setSettingsOpen(false)}
        notify={notify}
      />

      <OnboardingWizard
        onLanguageChange={changeLanguage}
        languageBusy={languageBusy}
        open={onboardingOpen}
        role={role}
        demoMode={demoMode}
        colorMode={theme}
        connected={robotConnected}
        robotAddr={snap?.connection.robot_addr}
        omni={omni}
        onOmniChange={setOmni}
        onFinish={(target) => {
          setOnboardingOpen(false);
          if (target) setTab(target);
        }}
      />

      <div className="toast-stack" aria-live="polite">
        {toasts.map((t) => (
          <div key={t.id} className="toast-item">
            <StatusDot tone={t.tone} />
            <span>{t.msg}</span>
          </div>
        ))}
      </div>
    </div>
  );
};
