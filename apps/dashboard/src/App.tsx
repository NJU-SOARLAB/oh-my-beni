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
import { VoiceTab } from "./components/VoiceTab";
import { DshTab, resolveSameSiteIframeUrl } from "./components/DshTab";
import { TelemetryHmsTab } from "./components/TelemetryHmsTab";
import { ExplorerTab } from "./components/ExplorerTab";
import { SettingsModal, type SettingsSection } from "./components/SettingsModal";
import {
  Icon,
  Segmented,
  StatusDot,
  toneForMode,
  type ColorMode,
  type Tone,
} from "./components/ui";

type TabId = "voice" | "telemetry" | "dsh" | "explorer";

const NAV_ITEMS: Array<{ id: TabId; label: string }> = [
  { id: "voice", label: "互动与驾驶" },
  { id: "telemetry", label: "遥测与健康" },
  { id: "dsh", label: "Agent" },
  { id: "explorer", label: "协议实验室" },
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
  const [theme, setTheme] = useState<ColorMode>(loadInitialTheme);
  const [tab, setTabState] = useState<TabId>(() => {
    const raw = window.location.hash.replace("#", "");
    if (raw === "drive") return "voice";
    const h = raw as TabId;
    return NAV_ITEMS.some((i) => i.id === h) ? h : "voice";
  });
  const [role, setRole] = useState<UiRole>("debug");
  const [snap, setSnap] = useState<DashboardSnapshot | null>(null);
  const [registry, setRegistry] = useState<RegistryData | null>(null);
  const [wsConnected, setWsConnected] = useState(false);
  const [demoMode, setDemoModeState] = useState(false);
  const [connNonce, setConnNonce] = useState(0);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsSection, setSettingsSection] = useState<SettingsSection>("robot");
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

    void apiRequest<{ data: RegistryData }>("/api/registry")
      .then((r) => {
        if (!closed) setRegistry(r.data);
      })
      .catch(() => {});

    void apiRequest<{ data: DashboardSnapshot }>("/api/state")
      .then((r) => {
        if (!closed) {
          liveReady = true;
          setSnap(r.data);
        }
      })
      .catch(() => {});

    const demoFallbackTimer = window.setTimeout(() => {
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
        window.clearTimeout(demoFallbackTimer);
        setWsConnected(true);
      };
      ws.onclose = () => {
        setWsConnected(false);
        if (!closed && liveReady) setTimeout(connectWs, 1500);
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
      window.clearTimeout(demoFallbackTimer);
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

  const connectMock = () =>
    apiRequest("/api/connect", { method: "POST", role, body: { mock: true } })
      .then(() => notify("已连接本地 M2 线级仿真机器人"))
      .catch((e) => notify(`启动仿真失败: ${(e as Error).message}`));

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
  const handsFreeLabel = !handsFree.enabled
    ? "免提唤醒"
    : handsFree.awaitingGesture
      ? "点页面启麦"
      : duplex && aec.dtd_state === "Barge"
        ? "已打断"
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

  return (
    <div className={`app-root ${tab === "dsh" ? "app-root-dsh" : ""}`}>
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
                className="tb-chip tb-ros2-chip"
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
                {snap && !demoMode && (
                  <button
                    type="button"
                    className="tb-btn"
                    onClick={() => void connectMock()}
                    title="启动本地 M2 线级仿真机器人"
                  >
                    M2 仿真
                  </button>
                )}
              </div>
            )}

            {/* Quick posture switch — the cockpit page owns the full 3-step posture ladder instead */}
            {snap && robotConnected && tab !== "voice" && (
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
            )}

            {/* The single safety lock: on = no jumping + no >1 m/s boost (keyboard driving is never gated) */}
            {snap && (
              <button
                type="button"
                role="switch"
                className={`safety-pill ${snap.companion_mode ? "locked" : "unlocked"}`}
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
                  className={`tb-icon-btn ${dshSidecarOpen ? "active" : ""}`}
                  onClick={() => setDshSidecarOpen((v) => !v)}
                  title={dshSidecarOpen ? "隐藏右侧 Beni 伴随栏" : "显示右侧 Beni 伴随栏"}
                  aria-label="切换右侧 Beni 伴随栏"
                >
                  <Icon name="panelRight" size={14} />
                </button>
              </div>
            )}

            {/* Hands-free wake-word listener toggle (persists across tabs) */}
            <button
              type="button"
              className={`hf-btn phase-${handsFree.phase}`}
              disabled={demoMode}
              onClick={() => void handsFree.toggle()}
              title={
                handsFree.enabled
                  ? `免提语音监听已开启（点击关闭）· 模式：${omni?.wake_mode === "continuous" ? "全免提连续对话" : `唤醒词「${firstWakeWord}」`}`
                  : `开启免提语音唤醒：直接喊「${firstWakeWord}」或「${firstWakeWord}，帮我…」下发语音指令`
              }
            >
              <Icon name={handsFree.enabled ? "waveform" : "mic"} size={13} />
              <span>{handsFreeLabel}</span>
              {handsFree.enabled && (
                <span className="hf-meter" aria-hidden="true">
                  <span
                    className="hf-meter-fill"
                    style={{ width: `${Math.max(12, Math.round(handsFree.level * 100))}%` }}
                  />
                </span>
              )}
            </button>

            <button
              type="button"
              className="tb-icon-btn"
              onClick={() => setTheme((t) => (t === "light" ? "dark" : "light"))}
              title={theme === "light" ? "切换暗色模式" : "切换亮色模式"}
              aria-label="切换明暗主题"
            >
              <Icon name={theme === "light" ? "moon" : "sun"} size={14} />
            </button>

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

            <button
              type="button"
              className="tb-icon-btn"
              onClick={() => openSettings(tab === "dsh" ? "dsh" : tab === "telemetry" ? "ros2" : tab === "voice" ? "voice" : "robot")}
              title="系统设置（语音音色 / 机器人连接 / Agent DSH / ROS 2 桥接）"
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
                  dshStatus={dshStatus}
                  onStatusChange={setDshStatus}
                  onOpenDshSettings={() => openSettings("dsh")}
                  notify={notify}
                  onOpenSettings={() => openSettings("robot")}
                  onConnectMock={() => void connectMock()}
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
                dshStatus={dshStatus}
                onDshStatusChange={setDshStatus}
                onOpenFullAgent={openFullAgent}
                onOpenDshSettings={() => openSettings("dsh")}
                onOpenVoiceSettings={() => openSettings("voice")}
                onActiveSessionChange={setActiveConsoleSessionId}
                notify={notify}
                onOpenSettings={() => openSettings("robot")}
                onConnectMock={() => void connectMock()}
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

      <SettingsModal
        aecTelemetry={handsFree.aecTelemetry}
        open={settingsOpen}
        initialSection={settingsSection}
        role={role}
        demoMode={demoMode}
        omni={omni}
        onOmniChange={setOmni}
        dshStatus={dshStatus}
        onDshStatusChange={setDshStatus}
        ros2Status={ros2Status}
        onRos2StatusChange={setRos2Status}
        onConnectDaemon={connectDaemon}
        onClose={() => setSettingsOpen(false)}
        notify={notify}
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
