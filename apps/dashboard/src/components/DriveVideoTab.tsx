import { t, fmt } from "../i18n";
import React, { useEffect, useRef, useState } from "react";
import { apiRequest, type DashboardSnapshot, type UiRole } from "../api";
import { useGamepadDrive } from "../hooks/useGamepadDrive";
import { Beni3DViewport } from "./Beni3DViewport";
import { LiveCameraView } from "./LiveCameraView";
import { VideoQualityPopoverButton } from "./VideoQualityControl";
import { Icon, Segmented, Sheet, StatusDot, type ColorMode } from "./ui";

interface DriveVideoTabProps {
  snap: DashboardSnapshot;
  role: UiRole;
  colorMode: ColorMode;
  notify: (msg: string) => void;
  onOpenSettings?: () => void;
}

export const DriveVideoTab: React.FC<DriveVideoTabProps> = ({
  snap,
  role,
  colorMode,
  notify,
  onOpenSettings,
}) => {
  const connected = Boolean(snap.body_state.link?.connected);
  const [camera, setCamera] = useState<"main" | "stereo">("main");
  const [snapshotUrl, setSnapshotUrl] = useState<string>("");
  const [streamNonce, setStreamNonce] = useState<number>(0);
  const [previewRequested, setPreviewRequested] = useState<boolean>(false);
  const [driveMode, setDriveMode] = useState<number>(1);
  const [controlOrientation, setControlOrientation] = useState<number>(2);
  const [kbdActive, setKbdActive] = useState(false);
  const kbdMutedRef = useRef(false);
  const keysRef = useRef<Set<string>>(new Set());

  const t2 = connected && snap.unlocked_t2;
  const canDrive = connected && t2 && role === "debug";

  const { gamepadConnected, gamepadName, gamepadActive, gamepadVectorRef } = useGamepadDrive(canDrive, {
    onEmergencyStop: () => {
      void apiRequest("/api/estop", { method: "POST", role, body: {} })
        .then(() => notify(t("手柄已触发急停", "Emergency stop triggered by gamepad")))
        .catch(() => {});
    },
    onCycleView: () => setCamera((c) => (c === "main" ? "stereo" : "main")),
  });

  useEffect(() => {
    if (!canDrive) {
      setKbdActive(false);
      keysRef.current.clear();
    } else if (!kbdMutedRef.current) {
      setKbdActive(true);
    }
  }, [canDrive]);

  const activeFrames = camera === "main" ? snap.video.main_frames : snap.video.stereo_frames;
  const liveStreamActive = connected && (activeFrames > 0 || previewRequested);

  const refreshSnapshot = async () => {
    if (!connected || liveStreamActive) {
      if (!connected) setSnapshotUrl("");
      return;
    }
    try {
      const res = await apiRequest<{ data: { mediaType: string; dataBase64: string } }>(
        `/api/video/snapshot?camera=${camera}`,
        { role },
      );
      setSnapshotUrl(`data:${res.data.mediaType};base64,${res.data.dataBase64}`);
    } catch {
      // ignore offline
    }
  };

  useEffect(() => {
    if (!connected) {
      setSnapshotUrl("");
      setPreviewRequested(false);
      setKbdActive(false);
      return;
    }
    if (liveStreamActive) return;
    void refreshSnapshot();
    const t = setInterval(() => void refreshSnapshot(), 1500);
    return () => clearInterval(t);
  }, [camera, connected, liveStreamActive]);

  // 20 Hz keyboard (WASD / Arrow / IJKL) + hardware gamepad intent loop
  useEffect(() => {
    if (!canDrive) return;
    const norm = (code: string) => {
      if (code === "ArrowUp") return "KeyW";
      if (code === "ArrowDown") return "KeyS";
      if (code === "ArrowLeft") return "KeyA";
      if (code === "ArrowRight") return "KeyD";
      return code;
    };
    const driveKeys = new Set(["KeyW", "KeyA", "KeyS", "KeyD", "KeyI", "KeyJ", "KeyK", "KeyL"]);
    const onDown = (e: KeyboardEvent) => {
      if (!kbdActive) return;
      if (e.metaKey || e.ctrlKey || e.altKey) return;
      const el = e.target as HTMLElement | null;
      const tag = el?.tagName;
      if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || el?.isContentEditable) return;
      if (document.querySelector('[role="dialog"], .modal-backdrop')) return;
      const c = norm(e.code);
      if (driveKeys.has(c)) {
        e.preventDefault();
        keysRef.current.add(c);
      }
    };
    const onUp = (e: KeyboardEvent) => {
      keysRef.current.delete(norm(e.code));
    };
    const onBlur = () => keysRef.current.clear();
    window.addEventListener("keydown", onDown);
    window.addEventListener("keyup", onUp);
    window.addEventListener("blur", onBlur);

    let wasActive = false;
    const iv = setInterval(() => {
      const k = keysRef.current;
      const gp = gamepadVectorRef.current;
      const kFwd = (k.has("KeyW") ? 1 : 0) - (k.has("KeyS") ? 1 : 0);
      const kTurn = (k.has("KeyD") ? 1 : 0) - (k.has("KeyA") ? 1 : 0);
      const kYaw = (k.has("KeyL") ? 1 : 0) - (k.has("KeyJ") ? 1 : 0);
      const kPitch = (k.has("KeyI") ? 1 : 0) - (k.has("KeyK") ? 1 : 0);
      const pick = (a: number, b: number) => (Math.abs(b) > Math.abs(a) ? b : a);
      const forward = pick(kFwd, gp.forward);
      const turn = pick(kTurn, gp.turn);
      const gimbal_yaw = pick(kYaw, gp.gimbal_yaw);
      const pitch = pick(kPitch, gp.pitch);
      const active = forward !== 0 || turn !== 0 || gimbal_yaw !== 0 || pitch !== 0;
      if (!active) {
        if (wasActive) {
          wasActive = false;
          void apiRequest("/api/joystick/intent", {
            method: "POST",
            role,
            body: { forward: 0, turn: 0, gimbal_yaw: 0, pitch: 0 },
          }).catch(() => {});
        }
        return;
      }
      wasActive = true;
      void apiRequest("/api/joystick/intent", {
        method: "POST",
        role,
        body: { forward, turn, gimbal_yaw, pitch, ...(gp.boost ? { boost: true } : {}) },
      }).catch(() => {});
    }, 50);

    return () => {
      clearInterval(iv);
      window.removeEventListener("keydown", onDown);
      window.removeEventListener("keyup", onUp);
      window.removeEventListener("blur", onBlur);
      keysRef.current.clear();
    };
  }, [canDrive, kbdActive, role, gamepadVectorRef]);

  const pulseIntent = (forward: number, turn: number, gimbal_yaw = 0, pitch = 0) => {
    apiRequest("/api/joystick/intent", {
      method: "POST",
      role,
      body: { forward, turn, gimbal_yaw, pitch },
    }).catch((e) => notify(fmt("摇杆被拒: {0}", "Joystick input rejected: {0}", (e as Error).message)));
  };

  const post = (path: string, body: unknown, ok: string, errPrefix = "") =>
    apiRequest(path, { method: "POST", role, body })
      .then(() => notify(ok))
      .catch((e) => notify(`${errPrefix}${(e as Error).message}`));

  const targets =
    (snap.topics["device/data/tracking/target_data"]?.data?.targets as Array<Record<string, number>> | undefined) ??
    [];

  const f = snap.joystick.fields;

  return (
    <div className="layout-grid">
      {/* Camera Preview & Visual Tracking */}
      <Sheet
        className="span-7"
        title={t("相机预览与视觉追踪", "Camera preview and visual tracking")}
        subtitle={connected ? fmt("主摄 {0} 帧 · 双目 {1} 帧", "Main: {0} frames · Stereo: {1} frames", snap.video.main_frames, snap.video.stereo_frames) : t("尚未连接机器人", "No robot connected")}
        actions={
          <div className="row" style={{ gap: 8 }}>
            {connected && (
              <VideoQualityPopoverButton
                variant="stage"
                snap={snap}
                connected={connected}
                role={role}
                notify={notify}
                onForceMainView={() => setCamera("main")}
                onStreamChanged={() => setStreamNonce((n) => n + 1)}
                onOpenRobotSettings={onOpenSettings}
              />
            )}
            <Segmented<"main" | "stereo">
              compact
              ariaLabel={t("相机视图", "Camera view")}
              value={camera}
              onChange={setCamera}
              options={[
                { value: "main", label: t("主摄", "Main camera"), disabled: !connected },
                { value: "stereo", label: t("双目", "Stereo"), disabled: !connected },
              ]}
            />
          </div>
        }
      >
        <div className="video-stage">
          {liveStreamActive || (connected && snapshotUrl) ? (
            <LiveCameraView
              camera={camera}
              streamNonce={streamNonce}
              useStream={liveStreamActive}
              snapshotUrl={connected ? snapshotUrl : ""}
              alt="Beni live camera stream"
              fit="contain"
            />
          ) : (
            <span className="text-sm muted">
              {connected ? t("预览默认关闭，点击下方「开启主摄」查看实时画面", "Preview is off. Select Start main camera to see live video.") : t("未连接机器人，暂无视频流", "Connect the robot to view video")}
            </span>
          )}
        </div>

        <div className="row between">
          <div className="row">
            <button
              type="button"
              className="btn btn-sm btn-primary"
              disabled={!connected}
              onClick={() => {
                void apiRequest("/api/preview", {
                  method: "POST",
                  role,
                  body: { version: 1, enabled: true, stream_mask: 1 },
                })
                  .then(() => {
                    setCamera("main");
                    setPreviewRequested(true);
                    setStreamNonce((n) => n + 1);
                    notify(t("已开启主摄实时预览", "Main camera preview started"));
                  })
                  .catch((e) => notify(fmt("开启主摄失败: {0}", "Main camera failed to start: {0}", (e as Error).message)));
              }}
            >
              <Icon name="play" size={13} />{t("开启主摄", "Start main camera")}</button>
            <button
              type="button"
              className="btn btn-sm btn-subtle"
              disabled={!connected}
              onClick={() => {
                void apiRequest("/api/preview", {
                  method: "POST",
                  role,
                  body: { version: 2, enabled: true, stream_mask: 3 },
                })
                  .then(() => {
                    setPreviewRequested(true);
                    setStreamNonce((n) => n + 1);
                    notify(t("已请求主摄与双目预览", "Main and stereo previews requested"));
                  })
                  .catch((e) => notify(fmt("开启预览失败: {0}", "Preview failed to start: {0}", (e as Error).message)));
              }}
            >{t("主摄 + 双目", "Main + stereo")}</button>
            <button
              type="button"
              className="btn btn-sm btn-ghost"
              disabled={!connected}
              onClick={() => {
                void apiRequest("/api/preview", {
                  method: "POST",
                  role,
                  body: { version: 1, enabled: false, stream_mask: 0 },
                })
                  .then(() => {
                    setPreviewRequested(false);
                    notify(t("已关闭视频预览", "Video preview stopped"));
                  })
                  .catch((e) => notify(fmt("关闭预览失败: {0}", "Failed to stop preview: {0}", (e as Error).message)));
              }}
            >{t("关闭预览", "Stop preview")}</button>
          </div>

          {connected && snap.video.last_sei && (
            <span className="text-sm muted mono">
              SEI L{snap.video.last_sei.left_seq} / R{snap.video.last_sei.right_seq}
            </span>
          )}
        </div>

        <div className="sheet-divider" />

        <div className="row between">
          <div className="row">
            <span className="field-label">{t("视觉追踪目标（", "Tracking targets (")}{connected ? targets.length : 0}）</span>
            {!connected || targets.length === 0 ? (
              <span className="text-sm muted">{connected ? t("暂无检测目标", "No targets detected") : t("未连接机器人", "Robot disconnected")}</span>
            ) : (
              targets.map((target) => (
                <button
                  key={target.id}
                  type="button"
                  className="option-pill"
                  onClick={() =>
                    void post("/api/tracking", { selected_id: target.id, start: true }, fmt("开始追踪目标 #{0}", "Started tracking target #{0}", target.id))
                  }
                >
                  <Icon name="crosshair" size={13} />{t("目标 #", "Target #")}{target.id}
                </button>
              ))
            )}
          </div>
          <button
            type="button"
            className="btn btn-sm btn-ghost"
            disabled={!connected}
            onClick={() => void post("/api/tracking", { selected_id: 255, start: false }, t("已停止追踪", "Tracking stopped"))}
          >{t("停止追踪", "Stop tracking")}</button>
        </div>
      </Sheet>

      {/* Live 3D Kinematic Twin */}
      <Sheet className="span-5" flush>
        <Beni3DViewport
          snap={snap}
          colorMode={colorMode}
          height={446}
          onOpenSettings={onOpenSettings}
        />
      </Sheet>

      {/* Joystick Controls */}
      <Sheet
        className="span-4"
        title={t("摇杆驾驶", "Joystick controls")}
        subtitle={t("50 Hz 单写者混控，200 ms 死人开关", "50 Hz command mixer · 200 ms dead-man timeout")}
        actions={
          <span className="hw-item text-sm muted">
            <StatusDot tone={!connected ? "neutral" : t2 ? "warn" : "neutral"} />
            {!connected ? t("未连接", "Disconnected") : t2 ? t("T2 已解锁", "T2 unlocked") : t("T2 锁定", "T2 locked")}
          </span>
        }
      >
        {!connected ? (
          <div className="notice">{t("请先连接机器人，再开启「T2 运动解锁」进行摇杆驾驶。", "Connect the robot, then enable T2 motion to drive.")}</div>
        ) : !t2 ? (
          <div className="notice">{t("请在顶部安全栏开启「T2 运动解锁」，并在空旷地面手持实体遥控器后再操作驾驶。", "Enable T2 motion in the safety toolbar. Drive in an open area with the physical remote at hand.")}</div>
        ) : null}

        <div className="dpad-grid">
          <span />
          <button
            type="button"
            className="dpad-btn"
            disabled={!t2}
            onPointerDown={(e) => {
              if (e.pointerType === "mouse" && e.button !== 0) return;
              pulseIntent(0.6, 0);
            }}
            onPointerUp={() => pulseIntent(0, 0)}
            onPointerCancel={() => pulseIntent(0, 0)}
            title={t("前进", "Forward")}
          >
            <Icon name="arrowUp" size={18} />
            <span>W</span>
          </button>
          <span />
          <button
            type="button"
            className="dpad-btn"
            disabled={!t2}
            onPointerDown={(e) => {
              if (e.pointerType === "mouse" && e.button !== 0) return;
              pulseIntent(0, -0.6);
            }}
            onPointerUp={() => pulseIntent(0, 0)}
            onPointerCancel={() => pulseIntent(0, 0)}
            title={t("左转", "Turn left")}
          >
            <Icon name="arrowLeft" size={18} />
            <span>A</span>
          </button>
          <button type="button" className="dpad-btn center" disabled={!t2} onClick={() => pulseIntent(0, 0)} title={t("回中", "Center")}>{t("回中", "Center")}</button>
          <button
            type="button"
            className="dpad-btn"
            disabled={!t2}
            onPointerDown={(e) => {
              if (e.pointerType === "mouse" && e.button !== 0) return;
              pulseIntent(0, 0.6);
            }}
            onPointerUp={() => pulseIntent(0, 0)}
            onPointerCancel={() => pulseIntent(0, 0)}
            title={t("右转", "Turn right")}
          >
            <Icon name="arrowRight" size={18} />
            <span>D</span>
          </button>
          <span />
          <button
            type="button"
            className="dpad-btn"
            disabled={!t2}
            onPointerDown={(e) => {
              if (e.pointerType === "mouse" && e.button !== 0) return;
              pulseIntent(-0.5, 0);
            }}
            onPointerUp={() => pulseIntent(0, 0)}
            onPointerCancel={() => pulseIntent(0, 0)}
            title={t("后退", "Reverse")}
          >
            <Icon name="arrowDown" size={18} />
            <span>S</span>
          </button>
          <span />
        </div>

        <div className="row" style={{ gap: 8, flexWrap: "wrap" }}>
          <button
            type="button"
            className={`btn ${kbdActive ? "btn-ok" : "btn-subtle"}`}
            disabled={!canDrive}
            onClick={() => {
              const next = !kbdActive;
              kbdMutedRef.current = !next;
              setKbdActive(next);
            }}
          >
            {kbdActive ? t("键盘驾驶已激活（WASD/方向键 · IJKL 云台）", "Keyboard driving active (WASD/arrows · IJKL gimbal)") : t("启用键盘驾驶", "Enable keyboard driving")}
          </button>
          <span className="hw-item text-sm muted">
            <StatusDot tone={gamepadActive ? "accent" : gamepadConnected ? "ok" : "neutral"} />
            {gamepadConnected ? fmt("{0} 已接入", "{0} connected", gamepadName ?? t("手柄", "Gamepad")) : t("未接手柄（支持蓝牙/USB）", "No gamepad connected (Bluetooth / USB supported)")}
          </span>
        </div>
      </Sheet>

      {/* Camera / Manual Mode Switch */}
      <Sheet className="span-4" title={t("模式切换", "Change mode")} subtitle={t("Camera / Manual 模式参数防错构造", "Camera / Manual parameters")}>
        <div className="field">
          <span className="field-label">{t("驾驶模式 drive_mode", "Driving mode (drive_mode)")}</span>
          <Segmented<number>
            full
            ariaLabel={t("驾驶模式", "Driving mode")}
            value={driveMode}
            onChange={setDriveMode}
            options={[
              { value: 0, label: t("标准 (0)", "Standard (0)") },
              { value: 1, label: t("独立云台 (1)", "Independent gimbal (1)") },
            ]}
          />
        </div>

        <div className="field">
          <span className="field-label">{t("控制方向 control_orientation", "Control orientation (control_orientation)")}</span>
          <Segmented<number>
            full
            ariaLabel={t("控制方向", "Control orientation")}
            value={controlOrientation}
            onChange={setControlOrientation}
            options={[
              { value: 2, label: t("横屏推荐 (2)", "Landscape · recommended (2)") },
              { value: 1, label: t("竖屏校验 (1)", "Portrait · validation test (1)") },
            ]}
          />
          {controlOrientation === 1 && (
            <span className="text-sm" style={{ color: "var(--warn)" }}>{t("竖屏组合会被本地安全校验拦截，用于验证防错规则。", "Local validation rejects the portrait combination. Use it to test parameter checks.")}</span>
          )}
        </div>

        <button
          type="button"
          className="btn btn-primary"
          disabled={!connected}
          onClick={() =>
            void post(
              "/api/mode",
              { mission_id: 1, sub_mode: 0, drive_mode: driveMode, control_orientation: controlOrientation },
              t("模式切换请求已确认", "Mode change confirmed"),
              t("模式切换被拦截/失败: ", "Mode change rejected or failed: "),
            )
          }
        >{t("切换到 Camera / Manual", "Switch to Camera / Manual")}</button>
      </Sheet>

      {/* 64-bit Joystick Bitfield Inspector */}
      <Sheet
        className="span-4"
        title={t("RcJoystick 64 位打包", "64-bit RcJoystick packet")}
        subtitle={t("无 Header 实时帧检视", "Live headerless frames")}
        actions={
          <span className="hw-item text-sm muted">
            <StatusDot tone={snap.joystick.tx_armed ? "accent" : "neutral"} />
            {snap.joystick.tx_armed ? t("发送中", "Transmitting") : t("空闲", "Idle")}
          </span>
        }
      >
        <pre className="code-block" style={{ fontSize: 14, letterSpacing: "0.06em" }}>
          {snap.joystick.packed_hex}
        </pre>

        <div className="kv-matrix" style={{ gridTemplateColumns: "repeat(2, minmax(0, 1fr))" }}>
          <div className="kv-cell">
            <div className="kv-k">{t("发送帧数", "Frames sent")}</div>
            <div className="kv-v">{snap.joystick.tx_count}</div>
          </div>
          <div className="kv-cell">
            <div className="kv-k">{t("锁定 / 暂停位", "Lock / pause bits")}</div>
            <div className="kv-v" style={{ color: snap.joystick.ispause ? "var(--danger)" : undefined }}>
              {snap.joystick.islock} / {snap.joystick.ispause}
            </div>
          </div>
          <div className="kv-cell">
            <div className="kv-k">{t("摇杆 ch0 / ch1 / ch2", "Joystick ch0 / ch1 / ch2")}</div>
            <div className="kv-v">
              {f.channel0} / {f.channel1} / {f.channel2}
            </div>
          </div>
          <div className="kv-cell">
            <div className="kv-k">{t("云台 / 横滚 / 高度", "Gimbal / roll / height")}</div>
            <div className="kv-v">
              {f.channel3} / {f.roll} / {f.height}
            </div>
          </div>
        </div>
      </Sheet>
    </div>
  );
};
