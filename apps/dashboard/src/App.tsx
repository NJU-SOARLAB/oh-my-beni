import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  apiRequest,
  getDaemonWsUrl,
  HEIGHT_STAND,
  setDaemonBaseUrl,
  setDemoMode,
  type DashboardSnapshot,
  type DshStatusSnapshot,
  type OmniPublicStatus,
  type RegistryData,
  type Ros2StatusSnapshot,
  type SafetyRequest,
  type StandRequest,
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

const NAV_ITEMS: Array<{ id: TabId; label: string; mobileLabel: string; icon: IconName }> = [
  { id: "voice", label: "互动与驾驶", mobileLabel: "互动驾驶", icon: "joystick" },
  { id: "telemetry", label: "遥测与健康", mobileLabel: "遥测", icon: "activity" },
  { id: "dsh", label: "Agent", mobileLabel: "Agent", icon: "sparkle" },
  { id: "explorer", label: "协议实验室", mobileLabel: "协议", icon: "compass" },
];

interface ToastItem {
  id: number;
  msg: string;
  tone: Tone;
}

function toneForMessage(msg: string): Tone {
  if (/失败|被拒|错误|拦截|Forbidden|ERROR/i.test(msg)) return "danger";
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
  const [tab, setTabState] = useState<TabId>(() => {
    const raw = window.location.hash.replace("#", "");
    if (raw === "drive") return "voice";
    const h = raw as TabId;
    return NAV_ITEMS.some((i) => i.id === h) ? h : "voice";
  });
  const [phonePane, setPhonePane] = useState<"drive" | "agent">("drive");
  const [role, setRole] = useState<UiRole>("debug");
  const [snap, setSnap] = useState<DashboardSnapshot | null>(null);
  const [registry, setRegistry] = useState<RegistryData | null>(null);
  const [wsConnected, setWsConnected] = useState(false);
  const [demoMode, setDemoModeState] = useState(false);
  const [connNonce, setConnNonce] = useState(0);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsSection, setSettingsSection] = useState<SettingsSection>("robot");
  const [onboardingOpen, setOnboardingOpen] = useState(shouldShowOnboarding);
  const [safetyBusy, setSafetyBusy] = useState(false);
  const [dshStatus, setDshStatus] = useState<DshStatusSnapshot | null>(null);
  const [ros2Status, setRos2Status] = useState<Ros2StatusSnapshot | null>(null);
  const [omni, setOmni] = useState<OmniPublicStatus | null>(null);
  const [dshMounted, setDshMounted] = useState(() => window.location.hash === "#dsh");
  const [dshSidecarOpen, setDshSidecarOpen] = useState(() => window.innerWidth >= 1200);
  const [activeConsoleSessionId, setActiveConsoleSessionId] = useState<string | null>(null);
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const toastId = useRef(0);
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
    if (window.location.hash !== `#${id}`) window.history.replaceState(null, "", `#${id}`);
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

  const notify = useCallback((msg: string) => {
    const id = ++toastId.current;
    setToasts((cur) => [...cur.slice(-2), { id, msg, tone: toneForMessage(msg) }]);
    window.setTimeout(() => setToasts((cur) => cur.filter((t) => t.id !== id)), 3600);
  }, []);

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
          body: { by, reason: "用户触发全局急停" },
        });
        notify("全局急停已执行：已发送 ispause=1 并切断语音与运动");
      } catch (e) {
        notify(`急停失败: ${(e as Error).message}`);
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
      notify("安全锁仅「调试」角色可切换");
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
          ? "安全锁已开启：限制跳跃与 >1 m/s 高速，键盘驾驶不受影响"
          : "安全锁已解除：可跳跃（Space）与高速加速（Shift）",
      );
    } catch (e) {
      notify(`安全锁变更被拒: ${(e as Error).message}`);
    } finally {
      setSafetyBusy(false);
    }
  };

  const sendStand = (stand: boolean) => {
    const body: StandRequest = stand ? { stand: true, height: HEIGHT_STAND } : { stand: false };
    return apiRequest("/api/stand", { method: "POST", role, body })
      .then(() => notify(stand ? "已发送站立指令 (islock=0)" : "已发送折叠趴下指令 (islock=1)"))
      .catch((e) => notify((e as Error).message));
  };

  const disconnectRobot = () =>
    apiRequest("/api/disconnect", { method: "POST", role, body: {} })
      .then(() => {
        triggerHaptic("light");
        notify("已断开机器人连接");
      })
      .catch((e) => notify(`断开连接失败: ${(e as Error).message}`));

  const connectDaemon = (url: string) => {
    setDaemonBaseUrl(url);
    setDemoMode(false);
    setDemoModeState(false);
    setSnap(null);
    setConnNonce((n) => n + 1);
    notify(`正在连接 ${url || "同源"} beni-daemon…`);
  };

  const mode = snap?.body_state.mode ?? "READY";
  const soc = snap?.body_state.digest?.battery_soc as number | string | null | undefined;
  const socNum = soc === null || soc === undefined ? null : Number(soc);
  const rtt = snap?.tx_scheduler.last_ping_rtt_ms;
  const sched = snap?.topics["device/status/scheduler/status"]?.data ?? {};
  const isLocked = Number(sched.is_locked ?? snap?.joystick.islock ?? 1) === 1;
  const dshPopoutUrl = resolveSameSiteIframeUrl(dshStatus?.embed_url);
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
    ? "未连静音"
    : !handsFree.enabled
      ? "免提唤醒"
    : handsFree.awaitingGesture
      ? "点页面启麦"
      : liveSubtitleSnippet && (handsFree.phase === "capturing" || handsFree.phase === "processing")
        ? `「${liveSubtitleSnippet}」`
        : duplex && aec.dtd_state === "Barge"
          ? "聆听插话…"
          : handsFree.phase === "capturing"
            ? "收音中…"
            : handsFree.phase === "processing"
              ? "识别中…"
              : canInterrupt && snap?.audio.speaking
                ? "可随时插话"
                : handsFree.phase === "muted_echo"
                  ? "防回声"
                  : handsFree.phase === "awake"
                    ? omni?.wake_mode === "continuous"
                      ? "连续免提"
                      : `已唤醒 ${handsFree.awakeRemainingSec}s`
                    : `喊「${firstWakeWord}」`;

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

          <nav className="primary-nav" aria-label="主导航">
            {NAV_ITEMS.map((item) => (
              <button
                key={item.id}
                type="button"
                className={`nav-link ${tab === item.id ? "active" : ""}`}
                aria-current={tab === item.id ? "page" : undefined}
                onClick={() => setTab(item.id)}
              >
                {item.label}
                {item.id === "dsh" && dshStatus && dshStatus.state !== "stopped" && (
                  <StatusDot
                    tone={
                      dshStatus.state === "running"
                        ? "ok"
                        : dshStatus.state === "error"
                          ? "danger"
                          : "warn"
                    }
                  />
                )}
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
                title={`ROS 2 DDS 桥接${ros2Status.state === "running" ? "运行中" : "异常"} · ROS_DOMAIN_ID=${ros2Status.config.domain_id} · ${ros2Status.monitor.node_fqn}（点击配置）`}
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
                  title={`机器人 ${snap.connection.robot_addr} · ${isLocked ? "折叠" : "站立"} · 点击设置`}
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
                    title="断开当前机器人连接"
                  >
                    <span className="tb-disconnect-full">断开连接</span>
                    <span className="tb-disconnect-short">断开</span>
                  </button>
                )}
              </div>
            ) : (
              <div className="tb-group">
                <button
                  type="button"
                  className="tb-chip"
                  onClick={() => openSettings("robot")}
                  title={demoMode ? "当前为浏览器仿真模式，点击连接本机 beni-daemon" : "未连接机器人，点击配置真机"}
                >
                  <StatusDot tone={wsConnected ? "warn" : demoMode ? "info" : "danger"} />
                  <span>{wsConnected ? "未连真机" : demoMode ? "浏览器仿真" : "守护离线"}</span>
                </button>
              </div>
            )}

            {/* Quick posture switch — the cockpit page owns the full 3-step posture ladder instead */}
            {snap && robotConnected && tab !== "voice" && (
              <span className="tb-desktop-only">
                <Segmented<"stand" | "fold">
                  compact
                  ariaLabel="机器人姿态"
                  value={isLocked ? "fold" : "stand"}
                  onChange={(v) => void sendStand(v === "stand")}
                  options={[
                    { value: "stand", label: "站立" },
                    { value: "fold", label: "趴下" },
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
                aria-label="安全锁"
                aria-disabled={role !== "debug" || undefined}
                disabled={safetyBusy}
                onClick={() => void setSafetyLock(!snap.companion_mode)}
                title={
                  (snap.companion_mode
                    ? "安全锁已开启：仅限制「跳跃」与「>1 m/s 高速」，键盘驾驶与姿态切换不受影响。点击解除。"
                    : "安全锁已解除：允许跳跃（Space）与高速加速（按住 Shift）。点击重新开启。") +
                  (role !== "debug" ? "（仅「调试」角色可切换）" : "")
                }
              >
                <LockGlyph open={!snap.companion_mode} />
                <span>安全锁</span>
                <span className="safety-pill-sub">{snap.companion_mode ? "限速禁跳" : "已解除"}</span>
                <span className="safety-switch" aria-hidden="true" />
              </button>
            )}

            {/* Agent view quick layout controls (sidecar toggle + popout) */}
            {tab === "dsh" && (
              <div className="tb-group">
                {dshPopoutUrl && (
                  <a
                    href={dshPopoutUrl}
                    target="_blank"
                    rel="noopener noreferrer"
                    className="tb-icon-btn"
                    title="在新标签页打开完整 DSH"
                    aria-label="在新标签页打开完整 DSH"
                  >
                    <Icon name="externalLink" size={14} />
                  </a>
                )}
                <button
                  type="button"
                  className={`tb-icon-btn tb-desktop-only ${dshSidecarOpen ? "active" : ""}`}
                  onClick={() => setDshSidecarOpen((v) => !v)}
                  title={dshSidecarOpen ? "隐藏右侧 Beni 伴随栏" : "显示右侧 Beni 伴随栏"}
                  aria-label="切换右侧 Beni 伴随栏"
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
                    ? "未连接机器人时自动关闭语音监听，避免空闲设备误听"
                    : handsFree.enabled
                      ? `免提语音监听已开启（点击关闭）· 模式：${omni?.wake_mode === "continuous" ? "全免提连续对话" : `唤醒词「${firstWakeWord}」`}${handsFree.activeDeviceLabel ? ` · 麦克风：${handsFree.activeDeviceLabel}` : ""}`
                      : `开启免提语音唤醒：直接喊「${firstWakeWord}」或「${firstWakeWord}，帮我…」下发语音指令`
                }
              >
                <Icon name={handsFree.enabled ? "waveform" : "mic"} size={13} />
                <span className="hf-btn-label">{handsFreeLabel}</span>
                {handsFree.enabled && handsFree.lastSpeakerMatched && handsFree.lastSpeakerName && (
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

            <button
              type="button"
              className="tb-icon-btn tb-desktop-only"
              onClick={() => setTheme((t) => (t === "light" ? "dark" : "light"))}
              title={theme === "light" ? "切换暗色模式" : "切换亮色模式"}
              aria-label="切换明暗主题"
            >
              <Icon name={theme === "light" ? "moon" : "sun"} size={14} />
            </button>

            <span className="tb-desktop-only">
              <Segmented<UiRole>
                compact
                ariaLabel="权限主体"
                value={role}
                onChange={setRole}
                options={[
                  { value: "debug", label: "调试", title: "Debug：全功能调试" },
                  { value: "guardian", label: "监护", title: "Guardian：屏蔽原始协议" },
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
              title="系统设置（机器人凭据 / Agent 与大模型 / 语音与系统朗读 / ROS 2 / 手机与触控）"
              aria-label="系统设置"
            >
              <Icon name="settings" size={14} />
            </button>

            {robotConnected && mode === "PAUSED" && (
              <button
                type="button"
                className="tb-resume"
                onClick={() =>
                  apiRequest("/api/resume", { method: "POST", role, body: { by: `dashboard-${role}` } })
                    .then(() => notify("已解除暂停锁定，恢复 READY"))
                    .catch((e) => notify(`解除暂停失败: ${(e as Error).message}`))
                }
                title="解除急停/暂停锁定，恢复 READY"
              >
                解除暂停
              </button>
            )}

            <button
              type="button"
              className="estop-btn"
              disabled={!robotConnected}
              onClick={() => void triggerEstop()}
              title={robotConnected ? "全局急停（Shift + Esc）" : "未连接机器人"}
            >
              <Icon name="octagon" size={14} stroke={2.2} />
              急停
            </button>
          </div>
        </div>
      </header>

      {/* Live workspace */}
      <main className={`workspace ${tab === "dsh" ? "workspace-dsh" : tab === "voice" ? "workspace-cockpit" : ""}`}>
        {!snap ? (
          <div className="loading-state">
            <div>
              <div className="spinner" />
              <div style={{ color: "var(--text)", fontWeight: 650 }}>正在连接 beni-daemon…</div>
              <div className="text-sm" style={{ marginTop: 6 }}>
                本机请运行 <code>beni-daemon daemon --dsh</code>（默认 http://127.0.0.1:8765）
              </div>
            </div>
          </div>
        ) : (
          <>
            {dshMounted && (
              <div className="dsh-keepalive" style={{ display: tab === "dsh" ? "flex" : "none" }}>
                <DshTab
                  snap={snap}
                  role={role}
                  colorMode={theme}
                  demoMode={demoMode}
                  active={tab === "dsh"}
                  sidecarOpen={dshSidecarOpen}
                  activeSessionId={activeConsoleSessionId}
                  omni={omni}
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

            {tab === "voice" ? (
              <VoiceTab
                snap={snap}
                role={role}
                colorMode={theme}
                demoMode={demoMode}
                omni={omni}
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
          <span>{quickMic.pttRecording ? "正在聆听，松开发送语音指令…" : "正在识别并下发给 Beni…"}</span>
        </div>
      )}

      {/* Native 5-Slot Phone Bottom Tab Bar with Raised Center Mic FAB (Hold-to-Talk + Tap-for-Hands-Free) */}
      <nav className="mobile-bottom-nav" aria-label="移动端主导航">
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
          <span className="mobile-tab-label">驾驶</span>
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
            <Icon name="sparkle" size={19} stroke={tab === "voice" && phonePane === "agent" ? 2.1 : 1.8} />
            {dshStatus && dshStatus.state !== "stopped" && (
              <StatusDot
                tone={
                  dshStatus.state === "running"
                    ? "ok"
                    : dshStatus.state === "error"
                      ? "danger"
                      : "warn"
                }
              />
            )}
          </span>
          <span className="mobile-tab-label">Agent</span>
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
                ? "松开发送语音"
                : quickMic.handsFreeOn
                  ? "免提唤醒运行中，单击关闭，长按说话"
                  : "按住说话，单击开启免提唤醒"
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
              ? "松开发送"
              : quickMic.uploading
                ? "识别中"
                : quickMic.handsFreeOn
                  ? "免提中"
                  : "按住说"}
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
          <span className="mobile-tab-label">遥测</span>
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
          <span className="mobile-tab-label">协议</span>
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
        onConnectDaemon={connectDaemon}
        onOpenOnboarding={() => {
          setSettingsOpen(false);
          setOnboardingOpen(true);
        }}
        onClose={() => setSettingsOpen(false)}
        notify={notify}
      />

      <OnboardingWizard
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
