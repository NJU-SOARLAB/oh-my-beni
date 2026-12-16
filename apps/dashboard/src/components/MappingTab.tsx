import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  apiRequest,
  getDaemonBaseUrl,
  HEIGHT_CROUCH,
  HEIGHT_STAND,
  type DashboardSnapshot,
  type UiRole,
} from "../api";
import { useGamepadDrive } from "../hooks/useGamepadDrive";
import { LiveCameraView } from "./LiveCameraView";
import { FmragBevElevationCanvas } from "./FmragBevElevationCanvas";
import { Fmrag3DRoomCanvas, type FocusRequest } from "./Fmrag3DRoomCanvas";
import {
  EMPTY_FMRAG_SCENE,
  entityColorHex,
  formatRoomTitle,
  hexToCss,
  roomColorHex,
  type FmragEntity,
  type FmragLiveSceneState,
  type FmragQueryResult,
  type FmragReplayDataset,
  type FmragReplayState,
  type FmragRoom,
  type FmragStatusPayload,
  type FmragSurfelDelta,
  type FmragVioStatus,
} from "./fmrag3dTypes";
import { StatusDot, type ColorMode } from "./ui";

interface MappingTabProps {
  snap: DashboardSnapshot;
  role: UiRole;
  colorMode: ColorMode;
  demoMode?: boolean;
  notify: (msg: string) => void;
  onOpenSettings?: () => void;
}

type InspectorTab = "detail" | "rooms" | "entities" | "events";

function fmtTimestampSession(): string {
  const d = new Date();
  const p = (n: number) => String(n).padStart(2, "0");
  return `beni_${d.getFullYear()}${p(d.getMonth() + 1)}${p(d.getDate())}_${p(d.getHours())}${p(d.getMinutes())}${p(d.getSeconds())}`;
}

function fmtSec(sec: number): string {
  const s = Math.max(0, Math.floor(sec));
  return `${String(Math.floor(s / 60)).padStart(2, "0")}:${String(s % 60).padStart(2, "0")}`;
}

function toWs3dUrl(agxUrl: string): string {
  const clean = agxUrl.trim().replace(/\/+$/, "");
  if (clean.startsWith("https://")) return `wss://${clean.slice(8)}/ws/live_3d`;
  if (clean.startsWith("http://")) return `ws://${clean.slice(7)}/ws/live_3d`;
  return `ws://${clean}/ws/live_3d`;
}

const FMRAG_PROFILE = "orin_agx_32g_online_4b" as const;

const QA_PRESETS = [
  "这个空间里有哪些房间和主要物体？",
  "Where is the desk?",
  "Where is the television?",
  "Where is the chair?",
];

export const MappingTab: React.FC<MappingTabProps> = ({
  snap,
  role,
  demoMode,
  notify,
  onOpenSettings,
}) => {
  const connected = Boolean(snap.body_state.link?.connected);
  const bodyMode = snap.body_state.mode;
  const safetyLocked = snap.companion_mode;
  const sched = snap.topics["device/status/scheduler/status"]?.data ?? {};
  const isLocked = Number(sched.is_locked ?? snap.joystick.islock ?? 1) === 1;

  // ── AGX & Live 3D Room State ──
  const [fmragStatus, setFmragStatus] = useState<FmragStatusPayload | null>(null);
  const [scene, setScene] = useState<FmragLiveSceneState>(EMPTY_FMRAG_SCENE);
  const surfelQueueRef = useRef<FmragSurfelDelta[]>([]);
  const surfelHistoryRef = useRef<FmragSurfelDelta[]>([]);
  const wsReceivedSurfelRef = useRef<boolean>(false);
  const [surfelTick, setSurfelTick] = useState<number>(0);
  const [resetEpoch, setResetEpoch] = useState<number>(0);
  const [viewMode, setViewMode] = useState<"bev" | "3d">("bev");
  const [vlmLifecycle, setVlmLifecycle] = useState<"deferred" | "online">("deferred");
  const [wsLive, setWsLive] = useState(false);
  const [sessionLive, setSessionLive] = useState(false);
  const [vioStatus, setVioStatus] = useState<FmragVioStatus | null>(null);
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const [liveStats, setLiveStats] = useState<{
    frames: number;
    fps: number;
    frontendFps: number;
    stereoMs: number;
    surfels: number;
    frameSeq: number;
  }>({ frames: 0, fps: 0, frontendFps: 0, stereoMs: 0, surfels: 0, frameSeq: 0 });

  // ── Virtual Replay State (Default: realtime 1.0x wall-clock speed!) ──
  const [replayDatasets, setReplayDatasets] = useState<FmragReplayDataset[]>([]);
  const [selectedDatasetId, setSelectedDatasetId] = useState<string>("beni_collab_144557");
  const [playbackMode, setPlaybackMode] = useState<"realtime" | "all_frames">("realtime");
  const [replaySpeedX, setReplaySpeedX] = useState<number>(1.0);
  const [replayRateHz, setReplayRateHz] = useState<number>(0);
  const [replayLoop, setReplayLoop] = useState<boolean>(false);
  const [replayState, setReplayState] = useState<FmragReplayState | null>(null);
  const [mjpegNonce, setMjpegNonce] = useState<number>(1);
  const [mjpegBroken, setMjpegBroken] = useState<boolean>(false);
  const [streamNonce, setStreamNonce] = useState<number>(1);

  // ── 3D Selection, Camera Focus & Inspector ──
  const [selectedEntityUid, setSelectedEntityUid] = useState<string | null>(null);
  const [selectedRoomUid, setSelectedRoomUid] = useState<string | null>(null);
  const [highlightedUids, setHighlightedUids] = useState<Set<string>>(new Set());
  const [focusRequest, setFocusRequest] = useState<FocusRequest | null>(null);
  const [inspectorTab, setInspectorTab] = useState<InspectorTab>("detail");
  const [entitySearch, setEntitySearch] = useState<string>("");
  const [entityOnlyObjects, setEntityOnlyObjects] = useState<boolean>(true);

  // ── Official Paper SpatialRAG QA State ──
  const [qaInput, setQaInput] = useState<string>("");
  const [qaLoading, setQaLoading] = useState<boolean>(false);
  const [qaResult, setQaResult] = useState<FmragQueryResult | null>(null);
  const [qaError, setQaError] = useState<string | null>(null);

  // ── AGX Settings Popover ──
  const [showAgxConfig, setShowAgxConfig] = useState<boolean>(false);
  const [agxUrlInput, setAgxUrlInput] = useState<string>("http://127.0.0.1:8780");
  const [streamHzInput, setStreamHzInput] = useState<string>("0");

  // ── Physical Beni Driving Controls (when Beni is connected) ──
  const snapRef = useRef(snap);
  snapRef.current = snap;
  const [kbdDrive, setKbdDrive] = useState<boolean>(true);
  const [pressedKeys, setPressedKeys] = useState<Set<string>>(new Set());
  const keysRef = useRef<Set<string>>(new Set());
  const pointerDriveRef = useRef({ forward: 0, turn: 0, gimbal_yaw: 0, pitch: 0 });
  const [spinDir, setSpinDir] = useState<0 | 1 | -1>(0);
  const spinRef = useRef<{
    active: boolean;
    dir: 1 | -1;
    accumRad: number;
    lastYaw: number | null;
    startedMs: number;
  }>({ active: false, dir: 1, accumRad: 0, lastYaw: null, startedMs: 0 });
  const canDrive = connected && !isLocked && bodyMode !== "PAUSED" && bodyMode !== "FAULT";

  const stopSpin = useCallback(() => {
    if (spinRef.current.active) {
      spinRef.current.active = false;
      spinRef.current.accumRad = 0;
      spinRef.current.lastYaw = null;
      setSpinDir(0);
    }
  }, []);

  const toggleSpin = useCallback(
    (dir: 1 | -1 = 1) => {
      if (!canDrive) return;
      if (spinRef.current.active) {
        stopSpin();
        return;
      }
      const y = snapRef.current.odometry?.yaw;
      spinRef.current = {
        active: true,
        dir,
        accumRad: 0,
        lastYaw: typeof y === "number" && Number.isFinite(y) ? y : null,
        startedMs: Date.now(),
      };
      setSpinDir(dir);
    },
    [canDrive, stopSpin],
  );

  const gamepad = useGamepadDrive(canDrive, {
    onStepUp: () => {
      void apiRequest("/api/stand", { method: "POST", role, body: { stand: true, height: HEIGHT_STAND } }).catch(
        () => {},
      );
    },
    onStepDown: () => {
      void apiRequest("/api/stand", { method: "POST", role, body: { stand: true, height: HEIGHT_CROUCH } }).catch(
        () => {},
      );
    },
    onEmergencyStop: () => {
      void apiRequest("/api/estop", { method: "POST", role, body: {} }).catch(() => {});
    },
  });
  const gamepadVectorRef = gamepad.gamepadVectorRef;

  // ── Poll AGX Status & Replay Datasets ──
  const refreshFmragStatus = useCallback(async () => {
    if (demoMode) return;
    try {
      const res = await apiRequest<{ data: FmragStatusPayload }>("/api/fmrag/status", { role });
      const st = res.data;
      setFmragStatus(st);
      if (st?.config?.agx_url) {
        setAgxUrlInput((prev) => (prev ? prev : st.config.agx_url));
      }
      const running = Boolean(st?.remote_health?.mapping_stack?.running);
      setSessionLive(running);
      if (st?.remote_health?.mapping_stack?.vio !== undefined) {
        setVioStatus(st.remote_health.mapping_stack.vio ?? null);
      } else if (!running) {
        setVioStatus(null);
      }
      setReplayState(running ? (st?.remote_health?.mapping_stack?.replay ?? null) : null);
    } catch {
      // Keep last known status
    }
  }, [demoMode, role]);

  const refreshDatasets = useCallback(async () => {
    if (demoMode) return;
    try {
      const res = await apiRequest<{ data: { datasets?: FmragReplayDataset[] } }>("/api/fmrag/replay/datasets", {
        role,
      });
      const list = res.data?.datasets ?? [];
      setReplayDatasets(list);
      if (list.length > 0) {
        setSelectedDatasetId((prev) => (list.some((d) => d.id === prev) ? prev : list[0].id));
      }
    } catch {
      // Ignore when AGX offline
    }
  }, [demoMode, role]);

  useEffect(() => {
    void refreshFmragStatus();
    void refreshDatasets();
    const iv = window.setInterval(() => {
      void refreshFmragStatus();
    }, 3500);
    return () => window.clearInterval(iv);
  }, [refreshFmragStatus, refreshDatasets]);

  // Initial HTTP snapshot load (ensures offline saved room shows immediately even before WS finishes)
  useEffect(() => {
    if (demoMode || !fmragStatus?.reachable) return;
    let cancelled = false;
    (async () => {
      try {
        const res = await apiRequest<{
          data: { live?: boolean; scene?: FmragLiveSceneState; surfels?: FmragSurfelDelta | null };
        }>("/api/fmrag/snapshot?include_surfels=true", { role });
        if (cancelled || !res.data) return;
        if (res.data.scene) setScene(res.data.scene);
        if (res.data.surfels && !wsReceivedSurfelRef.current) {
          surfelHistoryRef.current = [res.data.surfels];
          surfelQueueRef.current = [res.data.surfels];
          setResetEpoch((n) => n + 1);
          setSurfelTick((n) => n + 1);
          setLiveStats((prev) => ({
            ...prev,
            surfels: res.data.surfels?.total_surfels ?? prev.surfels,
            frames: res.data.surfels?.frames_ingested ?? prev.frames,
          }));
          if (res.data.surfels.replay) setReplayState(res.data.surfels.replay);
        }
      } catch {
        // WS will populate
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [demoMode, fmragStatus?.reachable, role]);

  // ── Direct WebSocket `/ws/live_3d` for 12+ Hz Incremental Point Cloud + 1 Hz Full Scene Graph ──
  const agxUrl = fmragStatus?.config?.agx_url || "http://127.0.0.1:8780";
  useEffect(() => {
    if (demoMode || !fmragStatus?.reachable) {
      setWsLive(false);
      return;
    }
    let closed = false;
    let ws: WebSocket | null = null;
    let reconnectTimer: number | null = null;

    const connect = () => {
      if (closed) return;
      try {
        ws = new WebSocket(toWs3dUrl(agxUrl));
      } catch {
        reconnectTimer = window.setTimeout(connect, 2500);
        return;
      }
      ws.onopen = () => {
        if (!closed) setWsLive(true);
      };
      ws.onmessage = (ev) => {
        if (closed) return;
        try {
          const msg = JSON.parse(ev.data as string) as Record<string, unknown>;
          const mtype = String(msg.type || "");
          if (mtype === "reset") {
            wsReceivedSurfelRef.current = true;
            surfelHistoryRef.current = [];
            surfelQueueRef.current = [];
            setResetEpoch((n) => n + 1);
            if (msg.mode === "live") {
              setSessionLive(true);
              setScene(EMPTY_FMRAG_SCENE);
              setMjpegBroken(false);
              setMjpegNonce((n) => n + 1);
            }
          } else if (mtype === "surfel_delta") {
            wsReceivedSurfelRef.current = true;
            const delta = msg as unknown as FmragSurfelDelta;
            if ((delta.batch_count ?? 0) > 0 || (delta.trail && delta.trail.length >= 2) || delta.T_wc) {
              if (surfelHistoryRef.current.length > 400) {
                surfelHistoryRef.current = surfelHistoryRef.current.slice(-250);
              }
              surfelHistoryRef.current.push(delta);
            }
            surfelQueueRef.current.push(delta);
            setSurfelTick((n) => n + 1);
            setLiveStats({
              frames: delta.frames_ingested ?? 0,
              fps: delta.effective_fps ?? 0,
              frontendFps: delta.frontend_fps ?? 0,
              stereoMs: delta.last_stereo_ms ?? 0,
              surfels: delta.total_surfels ?? 0,
              frameSeq: delta.frame_seq ?? 0,
            });
            if (delta.replay !== undefined) {
              setReplayState(delta.replay ?? null);
            }
            if (delta.vio !== undefined) {
              setVioStatus(delta.vio ?? null);
            }
            if (delta.mode === "live") setSessionLive(true);
          } else if (mtype === "scene") {
            if (msg.scene) setScene(msg.scene as FmragLiveSceneState);
            if (typeof msg.live === "boolean") {
              setSessionLive(msg.live);
              if (!msg.live) setReplayState(null);
            }
          } else if (mtype === "heartbeat") {
            if (typeof msg.live === "boolean") {
              setSessionLive(msg.live);
              if (!msg.live) setReplayState(null);
            }
          }
        } catch {
          // Ignore malformed frame
        }
      };
      ws.onclose = () => {
        if (closed) return;
        setWsLive(false);
        reconnectTimer = window.setTimeout(connect, 2000);
      };
      ws.onerror = () => {
        try {
          ws?.close();
        } catch {
          // ignore
        }
      };
    };

    connect();
    return () => {
      closed = true;
      if (reconnectTimer !== null) window.clearTimeout(reconnectTimer);
      try {
        ws?.close();
      } catch {
        // ignore
      }
      setWsLive(false);
    };
  }, [demoMode, fmragStatus?.reachable, agxUrl]);

  const handleSwitchViewMode = useCallback(
    (nextMode: "bev" | "3d") => {
      if (nextMode === viewMode) return;
      surfelQueueRef.current = [...surfelHistoryRef.current];
      setViewMode(nextMode);
      setSurfelTick((n) => n + 1);
    },
    [viewMode],
  );

  // ── Actions: Start Live Beni Mapping / Start Virtual Replay / Stop & Save ──
  const handleStartLiveMapping = useCallback(async () => {
    setBusyAction("starting_live");
    try {
      const sessionName = fmtTimestampSession();
      setScene(EMPTY_FMRAG_SCENE);
      surfelHistoryRef.current = [];
      surfelQueueRef.current = [];
      setResetEpoch((n) => n + 1);
      setSelectedEntityUid(null);
      setSelectedRoomUid(null);
      setHighlightedUids(new Set());
      setQaResult(null);

      await apiRequest("/api/fmrag/stack/start", {
        method: "POST",
        role,
        body: {
          mode: "live",
          profile: FMRAG_PROFILE,
          vlm_lifecycle: vlmLifecycle,
          session_name: sessionName,
        },
      });
      setSessionLive(true);
      if (connected) {
        await apiRequest("/api/fmrag/config", {
          method: "POST",
          role,
          body: { stream_hz: 0.0, include_stereo: true },
        }).catch(() => {});
        setStreamNonce((n) => n + 1);
        await apiRequest("/api/fmrag/stream/start", { method: "POST", role, body: {} });
        notify(`已开启真机全速建图（${sessionName}，无帧率上限）`);
      } else {
        notify(`AGX 建图会话 ${sessionName} 已启动`);
      }
      await refreshFmragStatus();
    } catch (e) {
      notify(`启动建图失败: ${(e as Error).message}`);
    } finally {
      setBusyAction(null);
    }
  }, [connected, role, notify, refreshFmragStatus, vlmLifecycle]);

  const handleStartVirtualReplay = useCallback(
    async (datasetIdOverride?: string, rateOverride?: number) => {
      const dsId = datasetIdOverride || selectedDatasetId || "beni_collab_144557";
      const rate = rateOverride !== undefined ? rateOverride : replayRateHz;
      const pm = rateOverride !== undefined && rateOverride > 0 ? "all_frames" : playbackMode;
      const sx = replaySpeedX;
      setBusyAction("replay");
      try {
        if (fmragStatus?.stream?.streaming) {
          await apiRequest("/api/fmrag/stream/stop", { method: "POST", role, body: {} }).catch(() => {});
        }
        setScene(EMPTY_FMRAG_SCENE);
        surfelHistoryRef.current = [];
        surfelQueueRef.current = [];
        setResetEpoch((n) => n + 1);
        setSelectedEntityUid(null);
        setSelectedRoomUid(null);
        setHighlightedUids(new Set());
        setQaResult(null);

        await apiRequest("/api/fmrag/replay", {
          method: "POST",
          role,
          body: {
            dataset_id: dsId,
            rate_hz: pm === "all_frames" ? rate : 0,
            playback_mode: pm,
            speed_x: sx,
            max_frames: 0,
            loop: replayLoop,
            restart_stack: true,
            profile: FMRAG_PROFILE,
            vlm_lifecycle: vlmLifecycle,
          },
        });
        setSessionLive(true);
        setMjpegBroken(false);
        setMjpegNonce((n) => n + 1);
        const speedDesc = pm === "realtime" ? `${sx}× 实际速度` : rate <= 0 ? "逐帧全量无丢" : `${rate} Hz`;
        notify(`已启动离线虚拟回放 ${dsId}（${speedDesc} · 纯论文管线）`);
        await refreshFmragStatus();
      } catch (e) {
        notify(`启动回放失败: ${(e as Error).message}`);
      } finally {
        setBusyAction(null);
      }
    },
    [selectedDatasetId, playbackMode, replaySpeedX, replayRateHz, replayLoop, fmragStatus?.stream?.streaming, role, notify, refreshFmragStatus, vlmLifecycle],
  );

  const handleReplayControl = useCallback(
    async (payload: Record<string, unknown>) => {
      try {
        const res = await apiRequest<{ data: { replay?: FmragReplayState } }>("/api/fmrag/replay/control", {
          method: "POST",
          role,
          body: payload,
        });
        if (res.data?.replay) setReplayState(res.data.replay);
        if (typeof payload.rate_hz === "number") setReplayRateHz(payload.rate_hz);
        if (typeof payload.loop === "boolean") setReplayLoop(payload.loop);
      } catch (e) {
        notify(`回放控制失败: ${(e as Error).message}`);
      }
    },
    [role, notify],
  );

  const handleStopMapping = useCallback(async () => {
    setBusyAction("stopping");
    try {
      await apiRequest("/api/fmrag/stack/stop", { method: "POST", role, body: {} });
      setSessionLive(false);
      setReplayState(null);
      notify("已停止建图并完成最终房间语义与空间记忆同步");
      await refreshFmragStatus();
    } catch (e) {
      notify(`停止失败: ${(e as Error).message}`);
    } finally {
      setBusyAction(null);
    }
  }, [role, notify, refreshFmragStatus]);

  const handleSaveAgxConfig = useCallback(async () => {
    try {
      const hz = Number(streamHzInput);
      await apiRequest("/api/fmrag/config", {
        method: "POST",
        role,
        body: {
          agx_url: agxUrlInput.trim(),
          stream_hz: Number.isFinite(hz) ? hz : 0.0,
        },
      });
      setShowAgxConfig(false);
      notify("AGX 连接配置已保存");
      await refreshFmragStatus();
      await refreshDatasets();
    } catch (e) {
      notify(`保存失败: ${(e as Error).message}`);
    }
  }, [agxUrlInput, streamHzInput, role, notify, refreshFmragStatus, refreshDatasets]);

  // ── Official Paper SpatialRAG Query ──
  const runSpatialRagQuery = useCallback(
    async (qOverride?: string) => {
      const q = (qOverride ?? qaInput).trim();
      if (!q) return;
      if (qOverride) setQaInput(qOverride);
      setQaLoading(true);
      setQaError(null);
      try {
        const res = await apiRequest<{ data: FmragQueryResult }>("/api/fmrag/query", {
          method: "POST",
          role,
          body: { question: q, top_k: 5 },
        });
        const data = res.data;
        setQaResult(data);
        const hi = new Set<string>();
        for (const uid of data.answer_evidence_ids ?? []) hi.add(uid);
        for (const t of data.grounded_targets ?? []) {
          if (t.cited || hi.size < 2) hi.add(t.uid);
        }
        setHighlightedUids(hi);
        const primary = data.grounded_targets?.[0];
        if (primary) {
          if (primary.owner_type === "room") {
            setSelectedRoomUid(primary.uid);
            setSelectedEntityUid(null);
          } else {
            setSelectedEntityUid(primary.uid);
            setSelectedRoomUid(null);
          }
          setInspectorTab("detail");
          if (primary.centroid && primary.centroid.length === 3) {
            setFocusRequest({
              x: primary.centroid[0],
              y: primary.centroid[1],
              z: primary.centroid[2],
              radius: primary.owner_type === "room" ? 4.5 : 2.2,
              nonce: Date.now(),
            });
          }
        }
      } catch (e) {
        setQaError((e as Error).message);
      } finally {
        setQaLoading(false);
      }
    },
    [qaInput, role],
  );

  // ── 20 Hz Keyboard + Gamepad Driving Loop (when Beni is connected) ──
  const sendStandPosture = useCallback(
    async (stand: boolean, height: number) => {
      if (!connected) return;
      try {
        await apiRequest("/api/stand", { method: "POST", role, body: { stand, height } });
      } catch (e) {
        notify(`姿态切换失败: ${(e as Error).message}`);
      }
    },
    [connected, role, notify],
  );
  const shortcutRef = useRef({ sendStandPosture, toggleSpin, stopSpin });
  shortcutRef.current = { sendStandPosture, toggleSpin, stopSpin };

  useEffect(() => {
    if (!canDrive) {
      keysRef.current.clear();
      pointerDriveRef.current = { forward: 0, turn: 0, gimbal_yaw: 0, pitch: 0 };
      shortcutRef.current.stopSpin();
      return;
    }
    const driveKeys = new Set(["KeyW", "KeyA", "KeyS", "KeyD", "KeyI", "KeyJ", "KeyK", "KeyL", "Shift"]);
    const norm = (c: string) =>
      c === "ArrowUp"
        ? "KeyW"
        : c === "ArrowDown"
        ? "KeyS"
        : c === "ArrowLeft"
        ? "KeyA"
        : c === "ArrowRight"
        ? "KeyD"
        : c === "ShiftLeft" || c === "ShiftRight"
        ? "Shift"
        : c;

    const syncPressed = () => setPressedKeys(new Set(keysRef.current));
    const onDown = (e: KeyboardEvent) => {
      if (!kbdDrive || e.metaKey || e.ctrlKey || e.altKey) return;
      const el = e.target as HTMLElement | null;
      if (el && (el.tagName === "INPUT" || el.tagName === "TEXTAREA" || el.tagName === "SELECT" || el.isContentEditable)) {
        return;
      }
      if (e.code === "Escape" && spinRef.current.active) {
        e.preventDefault();
        shortcutRef.current.stopSpin();
        return;
      }
      if (!e.repeat) {
        if (e.code === "KeyR") {
          e.preventDefault();
          shortcutRef.current.toggleSpin(e.shiftKey ? -1 : 1);
          return;
        }
        if (e.code === "Space") {
          e.preventDefault();
          shortcutRef.current.stopSpin();
          void shortcutRef.current.sendStandPosture(true, HEIGHT_STAND);
          return;
        }
        if (e.code === "KeyC") {
          e.preventDefault();
          shortcutRef.current.stopSpin();
          void shortcutRef.current.sendStandPosture(true, HEIGHT_CROUCH);
          return;
        }
      }
      const c = norm(e.code);
      if (driveKeys.has(c)) {
        e.preventDefault();
        if (c !== "Shift") shortcutRef.current.stopSpin();
        if (!keysRef.current.has(c)) {
          keysRef.current.add(c);
          syncPressed();
        }
      }
    };
    const onUp = (e: KeyboardEvent) => {
      const c = norm(e.code);
      if (keysRef.current.delete(c)) syncPressed();
    };
    const onBlur = () => {
      keysRef.current.clear();
      pointerDriveRef.current = { forward: 0, turn: 0, gimbal_yaw: 0, pitch: 0 };
      shortcutRef.current.stopSpin();
      syncPressed();
    };
    window.addEventListener("keydown", onDown);
    window.addEventListener("keyup", onUp);
    window.addEventListener("blur", onBlur);

    let wasActive = false;
    const iv = window.setInterval(() => {
      const k = keysRef.current;
      const gp = gamepadVectorRef.current;
      const pt = pointerDriveRef.current;
      const kFwd = kbdDrive ? (k.has("KeyW") ? 1 : 0) - (k.has("KeyS") ? 1 : 0) : 0;
      const kTurn = kbdDrive ? (k.has("KeyD") ? 1 : 0) - (k.has("KeyA") ? 1 : 0) : 0;
      const kYaw = kbdDrive ? (k.has("KeyL") ? 1 : 0) - (k.has("KeyJ") ? 1 : 0) : 0;
      const kPitch = kbdDrive ? (k.has("KeyI") ? 1 : 0) - (k.has("KeyK") ? 1 : 0) : 0;
      const pick3 = (a: number, b: number, c: number) => {
        const ab = Math.abs(b) > Math.abs(a) ? b : a;
        return Math.abs(c) > Math.abs(ab) ? c : ab;
      };
      const fwd = pick3(kFwd, gp.forward, pt.forward);
      const turn = pick3(kTurn, gp.turn, pt.turn);
      const gy = pick3(kYaw, gp.gimbal_yaw, pt.gimbal_yaw);
      const gpch = pick3(kPitch, gp.pitch, pt.pitch);

      if (spinRef.current.active && (Math.abs(fwd) > 0.02 || Math.abs(turn) > 0.02)) {
        shortcutRef.current.stopSpin();
      }
      if (spinRef.current.active) {
        const curYaw = snapRef.current.odometry?.yaw;
        if (typeof curYaw === "number" && Number.isFinite(curYaw)) {
          if (spinRef.current.lastYaw !== null) {
            const delta = Math.atan2(
              Math.sin(curYaw - spinRef.current.lastYaw),
              Math.cos(curYaw - spinRef.current.lastYaw),
            );
            if (Math.abs(delta) < 1.2) {
              spinRef.current.accumRad += Math.abs(delta);
            }
          }
          spinRef.current.lastYaw = curYaw;
        }
        if (
          spinRef.current.accumRad >= Math.PI * 2 - 0.08 ||
          Date.now() - spinRef.current.startedMs >= 14_000
        ) {
          shortcutRef.current.stopSpin();
        }
      }

      const spinning = spinRef.current.active;
      const manualActive =
        Math.abs(fwd) > 0.02 || Math.abs(turn) > 0.02 || Math.abs(gy) > 0.02 || Math.abs(gpch) > 0.02;
      const active = spinning || manualActive;
      if (!active && !wasActive) return;
      wasActive = active;

      const speedScale = (k.has("Shift") || gp.boost) && !safetyLocked ? 1.0 : 0.6;
      const isBoost = !spinning && Boolean((k.has("Shift") || gp.boost) && !safetyLocked);
      const finalForward = spinning ? 0 : active ? fwd * speedScale : 0;
      const finalTurn = spinning ? spinRef.current.dir * 0.55 : active ? turn * 0.75 : 0;
      const finalYaw = spinning ? 0 : active ? gy * 0.6 : 0;
      const finalPitch = spinning ? 0 : active ? gpch * 0.4 : 0;
      void apiRequest("/api/joystick/intent", {
        method: "POST",
        role,
        body: {
          forward: finalForward,
          turn: finalTurn,
          gimbal_yaw: finalYaw,
          pitch: finalPitch,
          ...(isBoost ? { boost: true } : {}),
        },
      }).catch(() => {});
    }, 50);

    return () => {
      shortcutRef.current.stopSpin();
      window.removeEventListener("keydown", onDown);
      window.removeEventListener("keyup", onUp);
      window.removeEventListener("blur", onBlur);
      window.clearInterval(iv);
    };
  }, [canDrive, kbdDrive, role, safetyLocked]);

  // ── Derived Selection & Lists ──
  const entityByUid = useMemo(() => {
    const m = new Map<string, FmragEntity>();
    for (const e of scene.entities) m.set(e.uid, e);
    return m;
  }, [scene.entities]);

  const roomByUid = useMemo(() => {
    const m = new Map<string, FmragRoom>();
    for (const r of scene.rooms) m.set(r.uid, r);
    return m;
  }, [scene.rooms]);

  const selectedEntity = selectedEntityUid ? entityByUid.get(selectedEntityUid) ?? null : null;
  const selectedRoom = selectedRoomUid ? roomByUid.get(selectedRoomUid) ?? null : null;

  const selectedEntityRelations = useMemo(() => {
    if (!selectedEntityUid) return [];
    return scene.relations
      .filter((r) => r.subject_uid === selectedEntityUid || r.object_uid === selectedEntityUid)
      .slice(0, 14);
  }, [scene.relations, selectedEntityUid]);

  const selectedRoomEntities = useMemo(() => {
    if (!selectedRoomUid) return [];
    return scene.entities.filter((e) => e.room_uid === selectedRoomUid && !e.is_structure);
  }, [scene.entities, selectedRoomUid]);

  const filteredEntities = useMemo(() => {
    const q = entitySearch.trim().toLowerCase();
    return scene.entities.filter((e) => {
      if (entityOnlyObjects && e.is_structure) return false;
      if (!q) return true;
      return (
        e.label.toLowerCase().includes(q) ||
        (e.room_type || "").toLowerCase().includes(q) ||
        (e.visual || "").toLowerCase().includes(q)
      );
    });
  }, [scene.entities, entitySearch, entityOnlyObjects]);

  const handleSelectEntity = useCallback(
    (uid: string | null) => {
      setSelectedEntityUid(uid);
      if (uid) {
        setSelectedRoomUid(null);
        setInspectorTab("detail");
        const ent = entityByUid.get(uid);
        if (ent) {
          setFocusRequest({
            x: ent.centroid[0],
            y: ent.centroid[1],
            z: ent.centroid[2],
            radius: 2.2,
            nonce: Date.now(),
          });
        }
      }
    },
    [entityByUid],
  );

  const handleSelectRoom = useCallback(
    (uid: string | null) => {
      setSelectedRoomUid(uid);
      if (uid) {
        setSelectedEntityUid(null);
        setInspectorTab("detail");
        const rm = roomByUid.get(uid);
        if (rm) {
          setFocusRequest({
            x: rm.centroid[0],
            y: rm.centroid[1],
            z: rm.centroid[2],
            radius: Math.max(3.5, Math.sqrt(Math.max(4, rm.area_m2)) * 1.15),
            nonce: Date.now(),
          });
        }
      }
    },
    [roomByUid],
  );

  const isReplayActive = Boolean(sessionLive && replayState?.active);
  const useLocalBeniVideo = connected && !isReplayActive;

  // Auto-enable Beni main+stereo camera preview when entering MappingTab with a real robot connected
  const autoPreviewSentRef = useRef<boolean>(false);
  useEffect(() => {
    if (!connected) {
      autoPreviewSentRef.current = false;
      return;
    }
    if (!demoMode && !isReplayActive && snap.video.main_frames === 0 && !autoPreviewSentRef.current) {
      autoPreviewSentRef.current = true;
      void apiRequest("/api/preview", {
        method: "POST",
        role,
        body: { version: 2, enabled: true, stream_mask: 3 },
      })
        .then(() => {
          setStreamNonce((n) => n + 1);
        })
        .catch(() => {
          autoPreviewSentRef.current = false;
        });
    }
  }, [demoMode, connected, isReplayActive, snap.video.main_frames, role]);
  const mjpegSrc = `${getDaemonBaseUrl()}/api/fmrag/live_video.mjpeg?v=${mjpegNonce}`;
  const snapshotSrc = `${getDaemonBaseUrl()}/api/fmrag/live_frame.jpg?seq=${liveStats.frameSeq}`;
  const agxReachable = Boolean(fmragStatus?.reachable);

  const holdDrive = (patch: Partial<{ forward: number; turn: number; gimbal_yaw: number; pitch: number }>) => ({
    onPointerDown: (e: React.PointerEvent) => {
      e.preventDefault();
      pointerDriveRef.current = { ...pointerDriveRef.current, ...patch };
    },
    onPointerUp: () => {
      pointerDriveRef.current = { forward: 0, turn: 0, gimbal_yaw: 0, pitch: 0 };
    },
    onPointerLeave: () => {
      pointerDriveRef.current = { forward: 0, turn: 0, gimbal_yaw: 0, pitch: 0 };
    },
  });

  return (
    <div
      style={{
        display: "grid",
        gridTemplateColumns: "minmax(370px, 430px) minmax(0, 1fr)",
        gap: 14,
        height: "calc(100vh - 84px)",
        minHeight: 620,
        padding: "10px 14px 14px",
        boxSizing: "border-box",
      }}
    >
      {/* ══════════════════════════════════════════════════════════════════
          LEFT COLUMN: Clean Camera + Virtual Replay / Drive + Paper QA
         ══════════════════════════════════════════════════════════════════ */}
      <div
        style={{
          display: "flex",
          flexDirection: "column",
          gap: 10,
          minHeight: 0,
          overflowY: "auto",
          paddingRight: 2,
        }}
      >
        {/* Top Status & Session Action Header */}
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 8,
            padding: "8px 12px",
            borderRadius: 12,
            background: "var(--surface)",
            border: "1px solid var(--border)",
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 8, minWidth: 0 }}>
            <StatusDot tone={agxReachable ? (sessionLive ? "ok" : "info") : "danger"} />
            <div style={{ minWidth: 0 }}>
              <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                <span style={{ fontSize: 13, fontWeight: 700, color: "var(--text)", whiteSpace: "nowrap" }}>
                  FM-RAG-Fusion · AGX Orin 32G
                </span>
                {sessionLive && (() => {
                  const isD2 = vioStatus?.source === "d2slam2";
                  const isOv = isD2 || vioStatus?.source === "openvins";
                  const isInit = Boolean(vioStatus?.enabled && !vioStatus?.initialized);
                  const syncedCount = fmragStatus?.stream?.poses_synced_back ?? 0;
                  const pgoLoops = vioStatus?.pgo_loops ?? 0;
                  const slamName = isD2 ? "D2SLAM2" : "OpenVINS";
                  const label = isOv
                    ? `SLAM · ${slamName}${pgoLoops > 0 ? ` · PGO ${pgoLoops}` : ""}${syncedCount > 0 ? ` · 回传 ${syncedCount}` : ""}`
                    : isInit
                    ? "SLAM · 初始化"
                    : "Odom · ESKF";
                  const tip = isOv
                    ? `${slamName} 双目-IMU ${isD2 ? "VIO+PGO " : "VIO "}已锁定（位姿 ${vioStatus?.poses_received ?? 0}，回环 ${pgoLoops}，回传 ${syncedCount}）`
                    : isInit
                    ? "D2SLAM2 正在初始化双目-IMU 视觉惯性窗口，暂时使用 ESKF 位姿"
                    : "当前使用 Beni 机载 ESKF 里程计";
                  return (
                    <span
                      title={tip}
                      style={{
                        padding: "1px 6px",
                        borderRadius: 999,
                        fontSize: 10,
                        fontWeight: 600,
                        fontFamily: "var(--font-mono)",
                        whiteSpace: "nowrap",
                        border: isOv
                          ? "1px solid rgba(16, 185, 129, 0.45)"
                          : isInit
                          ? "1px solid rgba(245, 158, 11, 0.45)"
                          : "1px solid var(--border)",
                        background: isOv
                          ? "rgba(16, 185, 129, 0.14)"
                          : isInit
                          ? "rgba(245, 158, 11, 0.14)"
                          : "var(--surface-subtle)",
                        color: isOv
                          ? "#10b981"
                          : isInit
                          ? "#f59e0b"
                          : "var(--text-muted)",
                      }}
                    >
                      {label}
                    </span>
                  );
                })()}
              </div>
              <div style={{ fontSize: 11, color: "var(--text-muted)", fontFamily: "var(--font-mono)" }}>
                {agxReachable
                  ? sessionLive
                    ? `运行中 · 3D ${liveStats.fps.toFixed(1)} FPS · 语义 ${liveStats.frontendFps.toFixed(1)} Hz · 点云 ${liveStats.surfels.toLocaleString()}${wsLive ? " · WS" : ""}`
                    : `就绪 · VLM ${fmragStatus?.remote_health?.vlm?.running ? "ON" : "OFF"} · ${
                        fmragStatus?.remote_health?.clip_service?.frontend === "yoloe"
                          ? "YOLOE TRT"
                          : fmragStatus?.remote_health?.clip_service?.edgesam_trt
                          ? "YOLO-W+EdgeSAM TRT"
                          : "CLIP"
                      } ${fmragStatus?.remote_health?.clip_service?.running ? "ON" : "OFF"}`
                  : `AGX 网关离线（请检查 ${agxUrl}）`}
              </div>
            </div>
          </div>

          <div style={{ display: "flex", gap: 6, flexShrink: 0 }}>
            {sessionLive && (
              <button
                type="button"
                disabled={busyAction !== null}
                onClick={() => void handleStopMapping()}
                style={{
                  padding: "5px 10px",
                  borderRadius: 8,
                  fontSize: 12,
                  fontWeight: 600,
                  border: "1px solid var(--danger)",
                  background: "var(--danger-soft)",
                  color: "var(--danger)",
                  cursor: busyAction ? "wait" : "pointer",
                }}
              >
                {busyAction === "stopping" ? "同步中..." : "停止保存"}
              </button>
            )}
            <button
              type="button"
              onClick={() => setShowAgxConfig((v) => !v)}
              style={{
                padding: "5px 9px",
                borderRadius: 8,
                fontSize: 12,
                fontWeight: 600,
                border: "1px solid var(--border-strong)",
                background: "var(--surface-subtle)",
                color: "var(--text)",
                cursor: "pointer",
              }}
            >
              配置
            </button>
          </div>
        </div>

        {/* Collapsible AGX Config Box */}
        {showAgxConfig && (
          <div
            style={{
              padding: 10,
              borderRadius: 10,
              background: "var(--surface)",
              border: "1px solid var(--border-strong)",
              display: "flex",
              flexDirection: "column",
              gap: 8,
            }}
          >
            <div style={{ display: "flex", gap: 6, alignItems: "center" }}>
              <span style={{ fontSize: 12, color: "var(--text-muted)", width: 64 }}>AGX 地址</span>
              <input
                value={agxUrlInput}
                onChange={(e) => setAgxUrlInput(e.target.value)}
                style={{
                  flex: 1,
                  padding: "4px 8px",
                  borderRadius: 6,
                  border: "1px solid var(--input-border)",
                  background: "var(--input-bg)",
                  color: "var(--text)",
                  fontSize: 12,
                  fontFamily: "var(--font-mono)",
                }}
              />
            </div>
            <div style={{ display: "flex", gap: 6, alignItems: "center" }}>
              <span style={{ fontSize: 12, color: "var(--text-muted)", width: 64 }}>推流限速</span>
              <input
                value={streamHzInput}
                onChange={(e) => setStreamHzInput(e.target.value)}
                placeholder="0 = 全速无上限"
                style={{
                  width: 110,
                  padding: "4px 8px",
                  borderRadius: 6,
                  border: "1px solid var(--input-border)",
                  background: "var(--input-bg)",
                  color: "var(--text)",
                  fontSize: 12,
                  fontFamily: "var(--font-mono)",
                }}
              />
              <span style={{ fontSize: 11, color: "var(--text-subtle)" }}>Hz（0 = 不限帧率跑满 AGX）</span>
              <button
                type="button"
                onClick={() => void handleSaveAgxConfig()}
                style={{
                  marginLeft: "auto",
                  padding: "4px 10px",
                  borderRadius: 6,
                  border: "none",
                  background: "var(--accent)",
                  color: "var(--accent-ink)",
                  fontSize: 12,
                  fontWeight: 600,
                  cursor: "pointer",
                }}
              >
                保存
              </button>
            </div>
          </div>
        )}

        {/* Clean Unobstructed Camera Viewport (ZERO HUD overlays!) */}
        <div
          style={{
            position: "relative",
            width: "100%",
            aspectRatio: "4 / 3",
            borderRadius: 12,
            overflow: "hidden",
            background: "var(--video-bg)",
            border: "1px solid var(--border-strong)",
            flexShrink: 0,
          }}
        >
          {useLocalBeniVideo ? (
            <LiveCameraView
              camera="main"
              streamNonce={streamNonce}
              useStream={true}
              snapshotUrl={`${getDaemonBaseUrl()}/api/video/snapshot?camera=main`}
              alt="Beni Main Camera"
              fit="contain"
            />
          ) : sessionLive ? (
            !mjpegBroken ? (
              <img
                key={mjpegNonce}
                src={mjpegSrc}
                alt="AGX Live Video"
                onError={() => setMjpegBroken(true)}
                style={{ width: "100%", height: "100%", objectFit: "contain", display: "block" }}
              />
            ) : (
              <img
                src={snapshotSrc}
                alt="AGX Snapshot"
                style={{ width: "100%", height: "100%", objectFit: "contain", display: "block" }}
              />
            )
          ) : (
            <div
              style={{
                width: "100%",
                height: "100%",
                display: "flex",
                flexDirection: "column",
                alignItems: "center",
                justifyContent: "center",
                gap: 8,
                color: "#a8a29e",
                padding: 16,
                textAlign: "center",
              }}
            >
              <div style={{ fontSize: 13, fontWeight: 600, color: "#e7e5e4" }}>纯净实时画面（无 HUD 遮挡）</div>
              <div style={{ fontSize: 11.5 }}>
                点击下方「开始虚拟回放」即可无真机测试完整论文建图，或连接 Beni 开启真机建图。
              </div>
              {onOpenSettings && !connected && (
                <button
                  type="button"
                  onClick={onOpenSettings}
                  style={{
                    marginTop: 4,
                    padding: "5px 12px",
                    borderRadius: 8,
                    border: "1px solid rgba(255,255,255,0.2)",
                    background: "rgba(255,255,255,0.08)",
                    color: "#f5f5f4",
                    fontSize: 12,
                    cursor: "pointer",
                  }}
                >
                  连接真机 Beni
                </button>
              )}
            </div>
          )}

          {/* Minimal unobtrusive top-left status tag */}
          <div
            style={{
              position: "absolute",
              top: 8,
              left: 8,
              padding: "3px 8px",
              borderRadius: 999,
              background: "rgba(15, 17, 23, 0.74)",
              color: "#f8fafc",
              fontSize: 11,
              fontWeight: 600,
              fontFamily: "var(--font-mono)",
              backdropFilter: "blur(6px)",
              pointerEvents: "none",
            }}
          >
            {useLocalBeniVideo
              ? "LIVE · 真机主摄"
              : isReplayActive
              ? `REPLAY · ${replayState?.done ?? 0}/${replayState?.total ?? 0} · ${
                  replayState?.playback_mode === "realtime"
                    ? `${(replayState?.actual_speed_x ?? replayState?.speed_x ?? 1).toFixed(1)}×`
                    : (replayState?.rate_hz ?? 0) <= 0
                    ? "逐帧全量"
                    : `${replayState?.rate_hz} Hz`
                }`
              : sessionLive
              ? `LIVE · #${liveStats.frames}`
              : "待机"}
          </div>
        </div>

        {/* Virtual Replay & Live Mapping Controls Card */}
        <div
          style={{
            padding: 11,
            borderRadius: 12,
            background: "var(--surface)",
            border: "1px solid var(--border)",
            display: "flex",
            flexDirection: "column",
            gap: 8,
          }}
        >
          {connected && (
            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 8,
                padding: "7px 9px",
                borderRadius: 9,
                background: "rgba(16, 185, 129, 0.10)",
                border: "1px solid rgba(16, 185, 129, 0.35)",
              }}
            >
              <div style={{ display: "flex", flexDirection: "column", gap: 1, minWidth: 0 }}>
                <span style={{ fontSize: 12, fontWeight: 700, color: "#10b981" }}>
                  真机 Beni 已连接
                </span>
                <span style={{ fontSize: 10.5, fontFamily: "var(--font-mono)", color: "var(--text-muted)" }}>
                  主摄 {snap.video.main_frames} 帧 · 双目 {snap.video.stereo_frames} 帧
                </span>
              </div>
              {!sessionLive && (
                <button
                  type="button"
                  disabled={!agxReachable || busyAction !== null}
                  onClick={() => void handleStartLiveMapping()}
                  style={{
                    padding: "6px 12px",
                    borderRadius: 8,
                    border: "none",
                    background: agxReachable ? "#10b981" : "var(--surface-subtle)",
                    color: agxReachable ? "#ffffff" : "var(--text-subtle)",
                    fontSize: 12,
                    fontWeight: 700,
                    cursor: agxReachable ? "pointer" : "not-allowed",
                    whiteSpace: "nowrap",
                  }}
                >
                  {busyAction === "starting_live" ? "启动中..." : "开始真机全速建图"}
                </button>
              )}
            </div>
          )}

          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
            <span style={{ fontSize: 12, fontWeight: 600, color: "var(--text-muted)" }}>
              {connected ? "或使用 AGX 离线虚拟回放" : "离线虚拟回放 / 真机建图"}
            </span>
          </div>

          {/* 51f04e0 Route A Fixed Profile Badge & VLM Lifecycle Selector */}
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6, flexWrap: "wrap" }}>
            <span
              style={{
                padding: "2px 8px",
                borderRadius: 7,
                fontSize: 11,
                fontWeight: 700,
                border: "1px solid var(--accent-border)",
                background: "var(--accent-soft)",
                color: "var(--accent)",
              }}
            >
              管线: 路线 A · YOLO-W+EdgeSAM TRT (51f04e0 · 98类 · CLIP Guard)
            </span>
          </div>
          <div style={{ display: "flex", alignItems: "center", gap: 5, flexWrap: "wrap" }}>
            <span style={{ fontSize: 11.5, color: "var(--text-muted)" }}>VLM:</span>
            {(
              [
                { id: "deferred" as const, label: "延后(高帧率)" },
                { id: "online" as const, label: "在线(同步分类)" },
              ] as const
            ).map((v) => {
              const active = vlmLifecycle === v.id;
              return (
                <button
                  key={v.id}
                  type="button"
                  disabled={sessionLive}
                  onClick={() => setVlmLifecycle(v.id)}
                  style={{
                    padding: "2px 8px",
                    borderRadius: 7,
                    fontSize: 11,
                    fontWeight: active ? 700 : 500,
                    cursor: sessionLive ? "not-allowed" : "pointer",
                    border: active ? "1px solid rgba(16, 185, 129, 0.7)" : "1px solid var(--border-strong)",
                    background: active ? "rgba(16, 185, 129, 0.14)" : "var(--surface-raised)",
                    color: active ? "#10b981" : "var(--text-muted)",
                    opacity: sessionLive && !active ? 0.55 : 1,
                  }}
                >
                  {v.label}
                </button>
              );
            })}
          </div>

          {/* Dataset Selector */}
          <div style={{ display: "flex", gap: 6, alignItems: "center" }}>
            <select
              value={selectedDatasetId}
              onChange={(e) => setSelectedDatasetId(e.target.value)}
              style={{
                flex: 1,
                minWidth: 0,
                padding: "6px 8px",
                borderRadius: 8,
                border: "1px solid var(--input-border)",
                background: "var(--input-bg)",
                color: "var(--text)",
                fontSize: 12,
              }}
            >
              {replayDatasets.length === 0 ? (
                <>
                  <option value="beni_collab_144557">轨迹 1 · 144557 实验室环线 (68m)</option>
                  <option value="beni_collab_150650">轨迹 2 · 150650 实验室+走廊大环线 (98m)</option>
                </>
              ) : (
                replayDatasets.map((ds) => (
                  <option key={ds.id} value={ds.id}>
                    {ds.name} ({ds.total_frames}帧 · {ds.duration_s.toFixed(0)}s)
                  </option>
                ))
              )}
            </select>
            <button
              type="button"
              disabled={!agxReachable || busyAction !== null}
              onClick={() => void handleStartVirtualReplay()}
              style={{
                padding: "6px 12px",
                borderRadius: 8,
                border: "none",
                background: agxReachable ? "var(--accent)" : "var(--surface-subtle)",
                color: agxReachable ? "var(--accent-ink)" : "var(--text-subtle)",
                fontSize: 12,
                fontWeight: 700,
                cursor: agxReachable && !busyAction ? "pointer" : "not-allowed",
                whiteSpace: "nowrap",
              }}
            >
              {busyAction === "replay" ? "启动中..." : isReplayActive ? "重播" : "开始回放"}
            </button>
          </div>

          {/* Speed Pills (Realtime wall-clock 0.5x/1x/2x or All-frames unthrottled) + Loop */}
          <div style={{ display: "flex", alignItems: "center", gap: 5, flexWrap: "wrap" }}>
            <span style={{ fontSize: 11.5, color: "var(--text-muted)" }}>速度:</span>
            {(
              [
                { key: "rt_0.5", mode: "realtime" as const, sx: 0.5, label: "0.5×" },
                { key: "rt_1.0", mode: "realtime" as const, sx: 1.0, label: "1× 实际速度" },
                { key: "rt_2.0", mode: "realtime" as const, sx: 2.0, label: "2×" },
                { key: "all", mode: "all_frames" as const, sx: 1.0, label: "逐帧全量" },
              ]
            ).map((opt) => {
              const active =
                opt.mode === "all_frames"
                  ? playbackMode === "all_frames"
                  : playbackMode === "realtime" && Math.abs(replaySpeedX - opt.sx) < 0.05;
              return (
                <button
                  key={opt.key}
                  type="button"
                  onClick={() => {
                    setPlaybackMode(opt.mode);
                    setReplaySpeedX(opt.sx);
                    setReplayRateHz(0);
                    if (isReplayActive) {
                      void handleReplayControl({
                        action: "set_speed",
                        playback_mode: opt.mode,
                        speed_x: opt.sx,
                        rate_hz: 0,
                      });
                    }
                  }}
                  style={{
                    padding: "3px 8px",
                    borderRadius: 7,
                    fontSize: 11.5,
                    fontWeight: active ? 700 : 500,
                    cursor: "pointer",
                    border: active ? "1px solid var(--accent)" : "1px solid var(--border-strong)",
                    background: active ? "var(--accent-soft)" : "var(--surface-raised)",
                    color: active ? "var(--accent)" : "var(--text-muted)",
                  }}
                >
                  {opt.label}
                </button>
              );
            })}
            <label
              style={{
                marginLeft: "auto",
                display: "flex",
                alignItems: "center",
                gap: 4,
                fontSize: 11.5,
                color: "var(--text-muted)",
                cursor: "pointer",
              }}
            >
              <input
                type="checkbox"
                checked={replayLoop}
                onChange={(e) => {
                  const v = e.target.checked;
                  setReplayLoop(v);
                  if (isReplayActive) void handleReplayControl({ action: "set_loop", loop: v });
                }}
              />
              循环
            </label>
          </div>

          {/* Active Replay Transport Scrubber */}
          {isReplayActive && replayState && (
            <div style={{ display: "flex", flexDirection: "column", gap: 6, paddingTop: 4, borderTop: "1px solid var(--border)" }}>
              <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                <button
                  type="button"
                  onClick={() =>
                    void handleReplayControl({ action: replayState.paused ? "resume" : "pause" })
                  }
                  style={{
                    padding: "3px 10px",
                    borderRadius: 7,
                    fontSize: 11.5,
                    fontWeight: 600,
                    border: "1px solid var(--border-strong)",
                    background: "var(--surface-raised)",
                    color: "var(--text)",
                    cursor: "pointer",
                  }}
                >
                  {replayState.paused ? "继续" : "暂停"}
                </button>
                <input
                  type="range"
                  min={0}
                  max={Math.max(1, replayState.total - 1)}
                  value={Math.min(replayState.done, Math.max(0, replayState.total - 1))}
                  onChange={(e) =>
                    void handleReplayControl({ action: "seek", frame_idx: Number(e.target.value) })
                  }
                  style={{ flex: 1, accentColor: "var(--accent)" }}
                />
                <span style={{ fontSize: 11, fontFamily: "var(--font-mono)", color: "var(--text-muted)" }}>
                  {fmtSec(replayState.t_sec)} / {fmtSec(replayState.duration_s)}
                </span>
              </div>
              <div style={{ display: "flex", justifyContent: "space-between", fontSize: 11, color: "var(--text-subtle)", fontFamily: "var(--font-mono)" }}>
                <span>进度 {replayState.done}/{replayState.total} 帧 · 点云 {liveStats.surfels.toLocaleString()}</span>
                <span>
                  实际 {(replayState.actual_speed_x ?? 0).toFixed(2)}× · 3D {liveStats.fps.toFixed(1)} FPS · 语义{" "}
                  {liveStats.frontendFps.toFixed(1)} Hz · {liveStats.stereoMs.toFixed(0)}ms
                </span>
              </div>
            </div>
          )}

          {/* Compact Physical Beni Driving Bar (shown only when Beni connected) */}
          {connected && (
            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 6,
                paddingTop: 6,
                borderTop: "1px solid var(--border)",
                flexWrap: "wrap",
              }}
            >
              <div style={{ display: "flex", gap: 4 }}>
                {(
                  [
                    ["W", { forward: 1 }, "KeyW"],
                    ["A", { turn: -1 }, "KeyA"],
                    ["S", { forward: -1 }, "KeyS"],
                    ["D", { turn: 1 }, "KeyD"],
                  ] as const
                ).map(([lbl, patch, code]) => (
                  <button
                    key={lbl}
                    type="button"
                    disabled={!canDrive}
                    {...holdDrive(patch)}
                    style={{
                      width: 28,
                      height: 26,
                      borderRadius: 6,
                      border: "1px solid var(--key-border)",
                      background: pressedKeys.has(code) ? "var(--accent)" : "var(--surface-raised)",
                      color: pressedKeys.has(code) ? "#fff" : "var(--text)",
                      fontSize: 11.5,
                      fontWeight: 700,
                      cursor: canDrive ? "pointer" : "not-allowed",
                    }}
                  >
                    {lbl}
                  </button>
                ))}
              </div>
              <div style={{ display: "flex", gap: 4 }}>
                <button
                  type="button"
                  disabled={!canDrive}
                  onClick={() => toggleSpin(1)}
                  title="原地慢速转一圈 360°（快捷键 R，Shift+R 反向，再按 R 或任意方向键停止）"
                  style={{
                    padding: "3px 7px",
                    borderRadius: 6,
                    fontSize: 11,
                    fontWeight: 600,
                    border: "1px solid var(--border-strong)",
                    background: spinDir !== 0 ? "var(--accent)" : "var(--surface-raised)",
                    color: spinDir !== 0 ? "#fff" : "var(--text)",
                    cursor: canDrive ? "pointer" : "not-allowed",
                  }}
                >
                  {spinDir !== 0 ? "停转 R" : "转圈 R"}
                </button>
                <button
                  type="button"
                  onClick={() => void sendStandPosture(true, HEIGHT_STAND)}
                  style={{
                    padding: "3px 7px",
                    borderRadius: 6,
                    fontSize: 11,
                    border: "1px solid var(--border-strong)",
                    background: "var(--surface-raised)",
                    color: "var(--text)",
                    cursor: "pointer",
                  }}
                >
                  站立
                </button>
                <button
                  type="button"
                  onClick={() => void sendStandPosture(true, HEIGHT_CROUCH)}
                  style={{
                    padding: "3px 7px",
                    borderRadius: 6,
                    fontSize: 11,
                    border: "1px solid var(--border-strong)",
                    background: "var(--surface-raised)",
                    color: "var(--text)",
                    cursor: "pointer",
                  }}
                >
                  低姿
                </button>
                <label style={{ display: "flex", alignItems: "center", gap: 3, fontSize: 11, color: "var(--text-muted)" }}>
                  <input type="checkbox" checked={kbdDrive} onChange={(e) => setKbdDrive(e.target.checked)} />
                  键盘
                </label>
              </div>
            </div>
          )}
        </div>

        {/* Official Paper SpatialRAG QA Card */}
        <div
          style={{
            padding: 11,
            borderRadius: 12,
            background: "var(--surface)",
            border: "1px solid var(--border)",
            display: "flex",
            flexDirection: "column",
            gap: 8,
            flex: 1,
            minHeight: 190,
          }}
        >
          <div style={{ display: "flex", alignItems: "baseline", justifyContent: "space-between", gap: 6 }}>
            <span style={{ fontSize: 12.5, fontWeight: 700, color: "var(--text)" }}>论文 SpatialRAG 空间问答</span>
            <span style={{ fontSize: 10.5, color: "var(--text-subtle)" }}>分层检索 + MobileCLIP + Qwen3-VL-4B</span>
          </div>

          <div style={{ display: "flex", gap: 6 }}>
            <input
              value={qaInput}
              onChange={(e) => setQaInput(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !qaLoading) void runSpatialRagQuery();
              }}
              placeholder="输入空间问题（中/英文），命中将定位右侧 3D 物体..."
              style={{
                flex: 1,
                minWidth: 0,
                padding: "6px 9px",
                borderRadius: 8,
                border: "1px solid var(--input-border)",
                background: "var(--input-bg)",
                color: "var(--text)",
                fontSize: 12,
              }}
            />
            <button
              type="button"
              disabled={!agxReachable || qaLoading || !qaInput.trim()}
              onClick={() => void runSpatialRagQuery()}
              style={{
                padding: "6px 12px",
                borderRadius: 8,
                border: "none",
                background: "var(--accent)",
                color: "var(--accent-ink)",
                fontSize: 12,
                fontWeight: 700,
                cursor: qaLoading ? "wait" : "pointer",
                whiteSpace: "nowrap",
              }}
            >
              {qaLoading ? "检索中..." : "提问"}
            </button>
          </div>

          {/* Preset question chips */}
          <div style={{ display: "flex", gap: 5, flexWrap: "wrap" }}>
            {QA_PRESETS.map((q) => (
              <button
                key={q}
                type="button"
                disabled={!agxReachable || qaLoading}
                onClick={() => void runSpatialRagQuery(q)}
                style={{
                  padding: "2px 7px",
                  borderRadius: 999,
                  fontSize: 11,
                  border: "1px solid var(--border-strong)",
                  background: "var(--surface-subtle)",
                  color: "var(--text-muted)",
                  cursor: "pointer",
                }}
              >
                {q}
              </button>
            ))}
          </div>

          {qaError && (
            <div style={{ fontSize: 11.5, color: "var(--danger)", padding: "6px 8px", borderRadius: 8, background: "var(--danger-soft)" }}>
              查询失败: {qaError}
            </div>
          )}

          {qaResult && (
            <div
              style={{
                padding: 9,
                borderRadius: 9,
                background: "var(--surface-raised)",
                border: "1px solid var(--border-strong)",
                display: "flex",
                flexDirection: "column",
                gap: 6,
                overflowY: "auto",
              }}
            >
              <div style={{ fontSize: 12.5, color: "var(--text)", lineHeight: 1.5, whiteSpace: "pre-wrap" }}>
                {qaResult.answer}
              </div>
              <div style={{ display: "flex", gap: 8, fontSize: 10.5, color: "var(--text-subtle)", fontFamily: "var(--font-mono)" }}>
                <span>校验: {qaResult.answer_validation || "n/a"}</span>
                <span>证据: {qaResult.evidence_count ?? 0}</span>
                {qaResult.latency_ms !== undefined && <span>{(qaResult.latency_ms / 1000).toFixed(2)}s</span>}
              </div>
              {qaResult.grounded_targets && qaResult.grounded_targets.length > 0 && (
                <div style={{ display: "flex", flexWrap: "wrap", gap: 5 }}>
                  {qaResult.grounded_targets.map((t) => (
                    <button
                      key={t.uid}
                      type="button"
                      onClick={() => {
                        if (t.owner_type === "room") handleSelectRoom(t.uid);
                        else handleSelectEntity(t.uid);
                        if (t.centroid && t.centroid.length === 3) {
                          setFocusRequest({
                            x: t.centroid[0],
                            y: t.centroid[1],
                            z: t.centroid[2],
                            radius: t.owner_type === "room" ? 4.2 : 2.1,
                            nonce: Date.now(),
                          });
                        }
                      }}
                      style={{
                        padding: "3px 8px",
                        borderRadius: 7,
                        fontSize: 11,
                        fontWeight: t.cited ? 700 : 500,
                        border: t.cited ? "1px solid var(--accent)" : "1px solid var(--border-strong)",
                        background: t.cited ? "var(--accent-soft)" : "var(--surface-subtle)",
                        color: t.cited ? "var(--accent)" : "var(--text)",
                        cursor: "pointer",
                      }}
                    >
                      {t.cited ? "★ " : ""}
                      {t.label}
                      {t.room ? ` · ${t.room}` : ""}
                      {t.centroid ? ` (${t.centroid[0].toFixed(1)}, ${t.centroid[1].toFixed(1)})` : ""}
                    </button>
                  ))}
                </div>
              )}
            </div>
          )}
        </div>
      </div>

      {/* ══════════════════════════════════════════════════════════════════
          RIGHT COLUMN: Real-Time 3D Semantic Room + Paper Memory Inspector
         ══════════════════════════════════════════════════════════════════ */}
      <div
        style={{
          display: "flex",
          flexDirection: "column",
          gap: 10,
          minHeight: 0,
          minWidth: 0,
        }}
      >
        {/* Top Hierarchical Scene Graph KPI Bar */}
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 8,
            padding: "7px 12px",
            borderRadius: 12,
            background: "var(--surface)",
            border: "1px solid var(--border)",
            flexWrap: "wrap",
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
            <span style={{ fontSize: 13, fontWeight: 700, color: "var(--text)" }}>实时语义建图</span>
            <div style={{ display: "flex", gap: 4 }}>
              {(
                [
                  ["bev", "BEV + 侧剖面"],
                  ["3d", "3D 透视"],
                ] as const
              ).map(([m, lbl]) => {
                const active = viewMode === m;
                return (
                  <button
                    key={m}
                    type="button"
                    onClick={() => handleSwitchViewMode(m)}
                    style={{
                      padding: "2px 9px",
                      borderRadius: 999,
                      fontSize: 11,
                      fontWeight: active ? 700 : 500,
                      cursor: "pointer",
                      border: active ? "1px solid var(--accent)" : "1px solid var(--border-strong)",
                      background: active ? "var(--accent-soft)" : "var(--surface-subtle)",
                      color: active ? "var(--accent)" : "var(--text-muted)",
                    }}
                  >
                    {lbl}
                  </button>
                );
              })}
            </div>
            <span style={{ fontSize: 11, color: "var(--text-subtle)", fontFamily: "var(--font-mono)" }}>
              {scene.session_id ? `Session ${scene.session_id.slice(-10)}` : "等待建图数据"}
              {scene.revision != null ? ` · rev ${scene.revision}` : ""}
            </span>
          </div>
          <div style={{ display: "flex", gap: 6, flexWrap: "wrap", fontFamily: "var(--font-mono)", fontSize: 11.5 }}>
            {[
              ["楼层", scene.counts.floors],
              ["房间", scene.counts.rooms],
              ["物体", scene.counts.objects],
              ["VLM描述", scene.counts.visual_states],
              ["空间关系", scene.counts.relations],
              ["动态事件", scene.counts.events],
            ].map(([lbl, val]) => (
              <span
                key={String(lbl)}
                style={{
                  padding: "2px 8px",
                  borderRadius: 7,
                  background: "var(--surface-subtle)",
                  color: "var(--text)",
                  border: "1px solid var(--border)",
                }}
              >
                <span style={{ color: "var(--text-muted)", marginRight: 4 }}>{lbl}</span>
                <strong>{val}</strong>
              </span>
            ))}
          </div>
        </div>

        {/* Interactive Semantic BEV+Elevation or Three.js 3D Room Canvas */}
        <div style={{ flex: 1, minHeight: 380 }}>
          {viewMode === "bev" ? (
            <FmragBevElevationCanvas
              scene={scene}
              surfelQueueRef={surfelQueueRef}
              surfelTick={surfelTick}
              resetEpoch={resetEpoch}
              selectedEntityUid={selectedEntityUid}
              selectedRoomUid={selectedRoomUid}
              highlightedUids={highlightedUids}
              focusRequest={focusRequest}
              vioStatus={vioStatus}
              sessionLive={sessionLive}
              liveFps={liveStats.fps}
              frontendFps={liveStats.frontendFps}
              onSelectEntity={handleSelectEntity}
              onSelectRoom={handleSelectRoom}
            />
          ) : (
            <Fmrag3DRoomCanvas
              scene={scene}
              surfelQueueRef={surfelQueueRef}
              surfelTick={surfelTick}
              resetEpoch={resetEpoch}
              selectedEntityUid={selectedEntityUid}
              selectedRoomUid={selectedRoomUid}
              highlightedUids={highlightedUids}
              focusRequest={focusRequest}
              onSelectEntity={handleSelectEntity}
              onSelectRoom={handleSelectRoom}
            />
          )}
        </div>

        {/* Bottom Structured Official FM-RAG Memory Inspector */}
        <div
          style={{
            height: 215,
            flexShrink: 0,
            borderRadius: 12,
            background: "var(--surface)",
            border: "1px solid var(--border)",
            display: "flex",
            flexDirection: "column",
            overflow: "hidden",
          }}
        >
          {/* Inspector Tab Bar */}
          <div
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              padding: "6px 10px",
              borderBottom: "1px solid var(--border)",
              gap: 8,
            }}
          >
            <div style={{ display: "flex", gap: 5 }}>
              {(
                [
                  ["detail", "选中详情"],
                  ["rooms", `房间 (${scene.rooms.length})`],
                  ["entities", `物体 (${scene.counts.objects})`],
                  ["events", `动态事件 (${scene.events.length})`],
                ] as Array<[InspectorTab, string]>
              ).map(([tab, label]) => {
                const active = inspectorTab === tab;
                return (
                  <button
                    key={tab}
                    type="button"
                    onClick={() => setInspectorTab(tab)}
                    style={{
                      padding: "3px 10px",
                      borderRadius: 7,
                      fontSize: 12,
                      fontWeight: active ? 700 : 500,
                      border: active ? "1px solid var(--accent-border)" : "1px solid transparent",
                      background: active ? "var(--accent-soft)" : "transparent",
                      color: active ? "var(--accent)" : "var(--text-muted)",
                      cursor: "pointer",
                    }}
                  >
                    {label}
                  </button>
                );
              })}
            </div>

            {inspectorTab === "entities" && (
              <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                <input
                  value={entitySearch}
                  onChange={(e) => setEntitySearch(e.target.value)}
                  placeholder="过滤类别 / 房间 / VLM描述..."
                  style={{
                    width: 170,
                    padding: "3px 8px",
                    borderRadius: 6,
                    border: "1px solid var(--input-border)",
                    background: "var(--input-bg)",
                    color: "var(--text)",
                    fontSize: 11.5,
                  }}
                />
                <label style={{ display: "flex", alignItems: "center", gap: 4, fontSize: 11.5, color: "var(--text-muted)" }}>
                  <input
                    type="checkbox"
                    checked={entityOnlyObjects}
                    onChange={(e) => setEntityOnlyObjects(e.target.checked)}
                  />
                  仅物体
                </label>
              </div>
            )}
          </div>

          {/* Inspector Content */}
          <div style={{ flex: 1, overflowY: "auto", padding: "8px 12px" }}>
            {inspectorTab === "detail" && (
              <>
                {selectedEntity ? (
                  <div style={{ display: "grid", gridTemplateColumns: "1.1fr 1.2fr", gap: 12 }}>
                    <div style={{ display: "flex", flexDirection: "column", gap: 5 }}>
                      <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                        <span
                          style={{
                            width: 10,
                            height: 10,
                            borderRadius: 3,
                            background: hexToCss(entityColorHex(selectedEntity.label, selectedEntity.is_structure)),
                          }}
                        />
                        <strong style={{ fontSize: 13.5, color: "var(--text)" }}>
                          {selectedEntity.label} (#{selectedEntity.cid})
                        </strong>
                        <span style={{ fontSize: 11, color: "var(--text-subtle)", fontFamily: "var(--font-mono)" }}>
                          score {selectedEntity.score.toFixed(2)} · obs {selectedEntity.obs} · {selectedEntity.pts} pts
                        </span>
                      </div>
                      <div style={{ fontSize: 11.5, color: "var(--text-muted)", fontFamily: "var(--font-mono)" }}>
                        房间: {selectedEntity.room_type || "未分配"} · 状态: {selectedEntity.dynamic_state}
                      </div>
                      <div style={{ fontSize: 11.5, color: "var(--text-muted)", fontFamily: "var(--font-mono)" }}>
                        中心: ({selectedEntity.centroid[0].toFixed(2)}, {selectedEntity.centroid[1].toFixed(2)},{" "}
                        {selectedEntity.centroid[2].toFixed(2)}) m
                        {selectedEntity.bbox_min && selectedEntity.bbox_max && (
                          <span>
                            {" "}
                            · 尺寸{" "}
                            {(selectedEntity.bbox_max[0] - selectedEntity.bbox_min[0]).toFixed(2)}×
                            {(selectedEntity.bbox_max[1] - selectedEntity.bbox_min[1]).toFixed(2)}×
                            {(selectedEntity.bbox_max[2] - selectedEntity.bbox_min[2]).toFixed(2)} m
                          </span>
                        )}
                      </div>
                      <div
                        style={{
                          marginTop: 2,
                          padding: "6px 8px",
                          borderRadius: 8,
                          background: "var(--surface-raised)",
                          border: "1px solid var(--border)",
                          fontSize: 12,
                          color: "var(--text)",
                          lineHeight: 1.45,
                        }}
                      >
                        <div style={{ fontSize: 10.5, color: "var(--text-subtle)", marginBottom: 2 }}>
                          Qwen3-VL-4B 视觉记忆 ({selectedEntity.visual_model || "未触发"})
                        </div>
                        {selectedEntity.visual || "尚无该物体的 VLM 视觉摘要（待关键帧触发或停止同步后生成）。"}
                      </div>
                    </div>

                    <div style={{ display: "flex", flexDirection: "column", gap: 5 }}>
                      <div style={{ fontSize: 11.5, fontWeight: 700, color: "var(--text-muted)" }}>
                        空间关系（scene_entity_relations · {selectedEntityRelations.length}）
                      </div>
                      {selectedEntityRelations.length === 0 ? (
                        <div style={{ fontSize: 11.5, color: "var(--text-subtle)" }}>暂无记录的 3D 空间关系。</div>
                      ) : (
                        <div style={{ display: "flex", flexWrap: "wrap", gap: 5 }}>
                          {selectedEntityRelations.map((r, i) => {
                            const isSubj = r.subject_uid === selectedEntity.uid;
                            const otherUid = isSubj ? r.object_uid : r.subject_uid;
                            const other = entityByUid.get(otherUid);
                            return (
                              <button
                                key={`${r.subject_uid}-${r.predicate}-${r.object_uid}-${i}`}
                                type="button"
                                onClick={() => handleSelectEntity(otherUid)}
                                style={{
                                  padding: "3px 8px",
                                  borderRadius: 7,
                                  fontSize: 11,
                                  border: "1px solid var(--border-strong)",
                                  background: "var(--surface-raised)",
                                  color: "var(--text)",
                                  cursor: "pointer",
                                }}
                              >
                                {isSubj ? `${r.predicate} → ` : `← ${r.predicate} `}
                                <strong>{other?.label || otherUid.slice(-8)}</strong>
                                <span style={{ color: "var(--text-subtle)", marginLeft: 4 }}>
                                  {(r.confidence * 100).toFixed(0)}%
                                </span>
                              </button>
                            );
                          })}
                        </div>
                      )}
                    </div>
                  </div>
                ) : selectedRoom ? (
                  <div style={{ display: "grid", gridTemplateColumns: "1.1fr 1.2fr", gap: 12 }}>
                    <div style={{ display: "flex", flexDirection: "column", gap: 5 }}>
                      <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                        <strong style={{ fontSize: 13.5, color: "var(--text)" }}>
                          {formatRoomTitle(selectedRoom.room_type, selectedRoom.id)}
                        </strong>
                        <span style={{ fontSize: 11.5, fontFamily: "var(--font-mono)", color: "var(--text-muted)" }}>
                          {selectedRoom.area_m2.toFixed(2)} m² · {selectedRoom.classification_status}
                          {selectedRoom.confidence != null ? ` · ${(selectedRoom.confidence * 100).toFixed(0)}%` : ""}
                        </span>
                      </div>
                      {selectedRoom.functions && selectedRoom.functions.length > 0 && (
                        <div style={{ fontSize: 11.5, color: "var(--text-muted)" }}>
                          功能属性: {selectedRoom.functions.join(", ")}
                        </div>
                      )}
                      <div
                        style={{
                          padding: "6px 8px",
                          borderRadius: 8,
                          background: "var(--surface-raised)",
                          border: "1px solid var(--border)",
                          fontSize: 12,
                          color: "var(--text)",
                          lineHeight: 1.45,
                        }}
                      >
                        <div style={{ fontSize: 10.5, color: "var(--text-subtle)", marginBottom: 2 }}>
                          Qwen3-VL-4B 房间分类依据
                        </div>
                        {selectedRoom.reason || "待房间结构稳定后由 VLM 分类生成。"}
                      </div>
                    </div>
                    <div style={{ display: "flex", flexDirection: "column", gap: 5 }}>
                      <div style={{ fontSize: 11.5, fontWeight: 700, color: "var(--text-muted)" }}>
                        房间内物体（{selectedRoomEntities.length}）
                      </div>
                      <div style={{ display: "flex", flexWrap: "wrap", gap: 5 }}>
                        {selectedRoomEntities.slice(0, 36).map((ent) => (
                          <button
                            key={ent.uid}
                            type="button"
                            onClick={() => handleSelectEntity(ent.uid)}
                            style={{
                              padding: "2px 8px",
                              borderRadius: 7,
                              fontSize: 11.5,
                              border: "1px solid var(--border-strong)",
                              background: "var(--surface-raised)",
                              color: "var(--text)",
                              cursor: "pointer",
                            }}
                          >
                            {ent.label}
                            {ent.visual ? " · VLM" : ""}
                          </button>
                        ))}
                      </div>
                    </div>
                  </div>
                ) : (
                  <div style={{ fontSize: 12, color: "var(--text-subtle)", paddingTop: 18 }}>
                    在上方 3D 语义房间中点击任意物体或房间，即可查看 FM-RAG-Fusion 生成的真实 3D 包围盒、Qwen3-VL-4B
                    视觉语义摘要与空间拓扑关系。
                  </div>
                )}
              </>
            )}

            {inspectorTab === "rooms" && (
              <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fill, minmax(220px, 1fr))", gap: 8 }}>
                {scene.rooms.map((rm, idx) => (
                  <button
                    key={rm.uid}
                    type="button"
                    onClick={() => handleSelectRoom(rm.uid)}
                    style={{
                      textAlign: "left",
                      padding: "8px 10px",
                      borderRadius: 9,
                      border: selectedRoomUid === rm.uid ? "1px solid var(--accent)" : "1px solid var(--border-strong)",
                      background: "var(--surface-raised)",
                      cursor: "pointer",
                      display: "flex",
                      flexDirection: "column",
                      gap: 3,
                    }}
                  >
                    <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                      <span style={{ display: "flex", alignItems: "center", gap: 6, fontSize: 12.5, fontWeight: 700, color: "var(--text)" }}>
                        <span
                          style={{
                            width: 9,
                            height: 9,
                            borderRadius: 99,
                            background: hexToCss(roomColorHex(rm.room_type, idx)),
                          }}
                        />
                        {formatRoomTitle(rm.room_type, rm.id)}
                      </span>
                      <span style={{ fontSize: 11, fontFamily: "var(--font-mono)", color: "var(--text-muted)" }}>
                        {rm.area_m2.toFixed(1)} m²
                      </span>
                    </div>
                    <div style={{ fontSize: 11, color: "var(--text-subtle)", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                      {rm.reason || `${rm.entity_count ?? 0} 个实例 · ${rm.classification_status}`}
                    </div>
                  </button>
                ))}
                {scene.rooms.length === 0 && (
                  <div style={{ fontSize: 12, color: "var(--text-subtle)" }}>
                    尚未分割出房间（RoomLevel 周期触发后会实时出现在此列表及 3D 视图中）。
                  </div>
                )}
              </div>
            )}

            {inspectorTab === "entities" && (
              <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                {filteredEntities.slice(0, 120).map((ent) => {
                  const sel = selectedEntityUid === ent.uid;
                  return (
                    <button
                      key={ent.uid}
                      type="button"
                      onClick={() => handleSelectEntity(ent.uid)}
                      style={{
                        padding: "4px 9px",
                        borderRadius: 8,
                        fontSize: 11.5,
                        border: sel ? "1px solid var(--accent)" : "1px solid var(--border-strong)",
                        background: sel ? "var(--accent-soft)" : "var(--surface-raised)",
                        color: "var(--text)",
                        cursor: "pointer",
                        display: "flex",
                        alignItems: "center",
                        gap: 5,
                      }}
                    >
                      <span
                        style={{
                          width: 7,
                          height: 7,
                          borderRadius: 99,
                          background: hexToCss(entityColorHex(ent.label, ent.is_structure)),
                        }}
                      />
                      <strong>{ent.label}</strong>
                      <span style={{ color: "var(--text-subtle)", fontSize: 10.5 }}>
                        {ent.room_type || ""} · {ent.obs}帧{ent.visual ? " · VLM" : ""}
                      </span>
                    </button>
                  );
                })}
                {filteredEntities.length === 0 && (
                  <div style={{ fontSize: 12, color: "var(--text-subtle)" }}>暂无匹配的物体实例。</div>
                )}
              </div>
            )}

            {inspectorTab === "events" && (
              <div style={{ display: "flex", flexDirection: "column", gap: 5 }}>
                {scene.events.map((ev) => (
                  <button
                    key={ev.event_uid}
                    type="button"
                    onClick={() => {
                      if (ev.entity_uid) handleSelectEntity(ev.entity_uid);
                      else if (ev.centroid) {
                        setFocusRequest({
                          x: ev.centroid[0],
                          y: ev.centroid[1],
                          z: ev.centroid[2],
                          radius: 2.2,
                          nonce: Date.now(),
                        });
                      }
                    }}
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      padding: "5px 9px",
                      borderRadius: 8,
                      border: "1px solid var(--border)",
                      background: "var(--surface-raised)",
                      color: "var(--text)",
                      fontSize: 11.5,
                      cursor: "pointer",
                      textAlign: "left",
                    }}
                  >
                    <span>
                      <strong style={{ color: "var(--accent)", marginRight: 6 }}>{ev.event_type}</strong>
                      {ev.entity_uid ? entityByUid.get(ev.entity_uid)?.label || ev.entity_uid.slice(-10) : ""}
                      {ev.related_entity_uid
                        ? ` ↔ ${entityByUid.get(ev.related_entity_uid)?.label || ev.related_entity_uid.slice(-10)}`
                        : ""}
                    </span>
                    <span style={{ fontFamily: "var(--font-mono)", fontSize: 11, color: "var(--text-subtle)" }}>
                      {ev.frame_id != null ? `frame ${ev.frame_id}` : ""}
                      {ev.centroid ? ` · (${ev.centroid[0].toFixed(1)}, ${ev.centroid[1].toFixed(1)})` : ""}
                    </span>
                  </button>
                ))}
                {scene.events.length === 0 && (
                  <div style={{ fontSize: 12, color: "var(--text-subtle)" }}>暂无动态物体变化事件。</div>
                )}
              </div>
            )}
          </div>
        </div>
      </div>
    </div>
  );
};
