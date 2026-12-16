import { displayDaemonError } from "../daemonErrors";
import { faultDescription, telemetryLabel } from "../telemetryLabels";
import { t, fmt } from "../i18n";
import React, { useMemo, useState } from "react";
import { apiRequest, type DashboardSnapshot, type Ros2StatusSnapshot, type UiRole } from "../api";
import { Icon, Segmented, Sheet, StatusDot, toneForLevel } from "./ui";
import { ImuFftCard } from "./ImuFftCard";
import { SlamRecorderCard } from "./SlamRecorderCard";

interface TelemetryHmsTabProps {
  snap: DashboardSnapshot;
  role: UiRole;
  demoMode?: boolean;
  ros2Status?: Ros2StatusSnapshot | null;
  onRos2StatusChange?: (next: Ros2StatusSnapshot) => void;
  notify: (msg: string) => void;
  onOpenSettings?: () => void;
  onOpenRos2Settings?: () => void;
  onOpenMapping?: () => void;
}

const DEFAULT_STAGES = ["TLS 1.3 PSK", t("信令 Zenoh", "Zenoh signaling"), t("SDP 交换", "SDP exchange"), t("WebRTC 建连", "WebRTC connection"), t("17B 会话 ID", "17-byte session ID")];

function friendlyStage(raw: string): string {
  if (/tls|psk/i.test(raw)) return "TLS 1.3 PSK";
  if (/signal|zenoh/i.test(raw)) return t("信令 Zenoh", "Zenoh signaling");
  if (/sdp/i.test(raw)) return t("SDP 交换", "SDP exchange");
  if (/webrtc|rtc|datachannel/i.test(raw)) return t("WebRTC 建连", "WebRTC connection");
  if (/session|connected/i.test(raw)) return t("17B 会话 ID", "17-byte session ID");
  return raw;
}

const fmtVec = (v: unknown, digits = 3) =>
  Array.isArray(v) ? v.map((x) => (typeof x === "number" ? x.toFixed(digits) : String(x))).join(", ") : "--";

export const TelemetryHmsTab: React.FC<TelemetryHmsTabProps> = ({
  snap,
  role,
  demoMode,
  ros2Status,
  onRos2StatusChange,
  notify,
  onOpenSettings,
  onOpenRos2Settings,
  onOpenMapping,
}) => {
  const [connecting, setConnecting] = useState(false);
  const [ros2Busy, setRos2Busy] = useState(false);
  const [ros2Filter, setRos2Filter] = useState<"all" | "pub" | "sub" | "active">("all");

  const toggleRos2 = async (start: boolean) => {
    setRos2Busy(true);
    try {
      const res = await apiRequest<{ data: Ros2StatusSnapshot }>(start ? "/api/ros2/start" : "/api/ros2/stop", {
        method: "POST",
        role,
        body: {},
      });
      onRos2StatusChange?.(res.data);
      notify(
        start
          ? fmt("ROS 2 DDS 桥接已启动（ROS_DOMAIN_ID={0}）", "ROS 2 DDS bridge started (ROS_DOMAIN_ID={0})", res.data.config.domain_id)
          : t("ROS 2 DDS 桥接已停止", "ROS 2 DDS bridge stopped"),
      );
    } catch (e) {
      notify(fmt("{0} ROS 2 桥接失败: {1}", "ROS 2 bridge action ({0}) failed: {1}", start ? t("启动", "Start") : t("停止", "Stop"), (e as Error).message));
    } finally {
      setRos2Busy(false);
    }
  };

  const ros2Topics = ros2Status?.monitor.topics ?? [];
  const filteredRos2Topics = useMemo(() => {
    if (ros2Filter === "pub") return ros2Topics.filter((t) => t.direction === "pub");
    if (ros2Filter === "sub") return ros2Topics.filter((t) => t.direction === "sub");
    if (ros2Filter === "active") return ros2Topics.filter((t) => t.count > 0);
    return ros2Topics;
  }, [ros2Topics, ros2Filter]);
  const ros2PubCount = useMemo(() => ros2Topics.filter((t) => t.direction === "pub").length, [ros2Topics]);
  const ros2SubCount = useMemo(() => ros2Topics.filter((t) => t.direction === "sub").length, [ros2Topics]);

  const rstat = snap.topics["device/status/robot/status"]?.data ?? {};
  const pmu = snap.topics["device/status/pmu/osd_status"]?.data ?? {};
  const mic = snap.topics["device/status/mic/status"]?.data ?? {};
  const batch = snap.topics["device/data/robot/sdk_sensor_batch"]?.data ?? {};
  const bodyImuArr = batch.body_imu as Array<Record<string, unknown>> | undefined;
  const jointsArr = batch.joints as Array<Record<string, unknown>> | undefined;
  const bodyImu = bodyImuArr && bodyImuArr.length > 0 ? bodyImuArr[bodyImuArr.length - 1] : undefined;
  const joints = jointsArr && jointsArr.length > 0 ? jointsArr[jointsArr.length - 1] : undefined;

  const doConnect = async (mock: boolean) => {
    setConnecting(true);
    try {
      await apiRequest("/api/connect", {
        method: "POST",
        role,
        body: mock ? { mock: true } : {},
      });
      notify(mock ? t("已连接内置 M2 线级仿真 Beni", "Connected to the built-in M2 wire-level Beni simulator") : t("已使用已保存凭据连接真机 Beni", "Connected to Beni using saved credentials"));
    } catch (e) {
      notify(fmt("连接失败: {0}", "Connection failed: {0}", (e as Error).message));
    } finally {
      setConnecting(false);
    }
  };

  const connected = Boolean(snap.body_state.link?.connected);
  const stages = snap.connection.stages;
  const odom = snap.odometry;
  const eskf = Boolean(snap.active_odom_module?.uses_covariance_filter);
  const soc = connected && pmu.soc !== undefined && pmu.soc !== null ? Number(pmu.soc) : null;
  const obstacle = connected && rstat.obstacle_dis !== undefined ? Number(rstat.obstacle_dis) : null;
  const micLevel = connected && mic.input_level !== undefined ? Number(mic.input_level) : null;
  const odomState = !connected
    ? t("未连接", "Disconnected")
    : odom?.slip_detected
      ? t("检测到打滑", "Wheel slip detected")
      : odom?.stationary
        ? t("静止零偏校准", "Stationary bias calibration")
        : odom
          ? t("追踪正常", "Tracking")
          : t("未启用", "Disabled");
  const levelTone = connected ? toneForLevel(snap.tx_scheduler.level) : "neutral";

  return (
    <div className="layout-grid">
      {/* Connection Pipeline */}
      <Sheet
        className="span-12"
        title={t("连接握手管线", "Connection handshake")}
        subtitle={fmt("会话标识：{0}", "Session ID: {0}", snap.connection.session_id_hex ?? t("尚未建立", "No session"))}
        actions={
          <>
            {onOpenSettings && (
              <button type="button" className="btn btn-sm btn-subtle" onClick={onOpenSettings}>
                <Icon name="settings" size={14} />{t("配置凭据与 IP", "Pairing and IP settings")}</button>
            )}
            <button
              type="button"
              className="btn btn-sm btn-primary"
              disabled={connecting}
              onClick={() => void doConnect(false)}
            >
              <Icon name="plug" size={14} />{t("连接真机", "Connect robot")}</button>
            <button
              type="button"
              className="btn btn-sm btn-subtle"
              disabled={connecting}
              onClick={() => void doConnect(true)}
            >{t("连接仿真", "Connect simulator")}</button>
            <button
              type="button"
              className="btn btn-sm btn-ghost"
              disabled={!connected}
              onClick={() =>
                apiRequest("/api/disconnect", { method: "POST", role, body: {} })
                  .then(() => notify(t("已断开机器人连接", "Robot disconnected")))
                  .catch((e) => notify((e as Error).message))
              }
            >{t("断开", "Disconnect")}</button>
          </>
        }
      >
        <div className="stepper">
          {(stages.length > 0 ? stages : DEFAULT_STAGES.map((s) => ({ stage: s, elapsed_ms: -1, detail: t("等待建连", "Waiting for connection") }))).map(
            (st, idx) => {
              const done = st.elapsed_ms >= 0 && stages.length > 0;
              return (
                <div key={idx} className={`step-node ${done ? "done" : ""}`}>
                  <div className="step-bar">
                    <span className="step-circle">
                      {done ? <Icon name="check" size={13} stroke={2.4} /> : idx + 1}
                    </span>
                    <span className="step-connector" />
                  </div>
                  <div className="step-title">{stages.length > 0 ? friendlyStage(st.stage) : st.stage}</div>
                  <div className="step-detail" title={st.detail}>
                    {done ? `${st.elapsed_ms} ms · ${st.detail}` : st.detail}
                  </div>
                </div>
              );
            },
          )}
        </div>

        {snap.connection.last_error && (
          <div className="notice danger">
            <div>
              <strong>{t("最近连接异常", "Last connection error")}</strong>
              {displayDaemonError(snap.connection.last_error)}
            </div>
          </div>
        )}
      </Sheet>

      {/* Core Live Metrics Strip */}
      <div className="span-12 metrics-strip">
        <div className="metric-cell">
          <span className="metric-label">{t("电池电量", "Battery level")}</span>
          <span className={`metric-value ${soc !== null && soc < 25 ? "danger" : ""}`}>
            {soc ?? "--"}
            <span className="metric-unit">%</span>
          </span>
          <div className="meter-bar">
            <span style={{ width: `${Math.max(0, Math.min(100, soc ?? 0))}%` }} />
          </div>
        </div>

        <div className="metric-cell">
          <span className="metric-label">{t("前方障碍距离", "Front obstacle distance")}</span>
          <span className={`metric-value ${obstacle !== null ? (obstacle < 50 ? "danger" : "ok") : ""}`}>
            {obstacle ?? "--"}
            <span className="metric-unit">cm</span>
          </span>
        </div>

        <div className="metric-cell">
          <span className="metric-label">{t("当前行驶速度", "Driving speed")}</span>
          <span className="metric-value">
            {connected ? String(rstat.velocity ?? 0) : "--"}
            <span className="metric-unit">cm/s</span>
          </span>
        </div>

        <div className="metric-cell">
          <span className="metric-label">{t("俯仰 / 横滚 / 云台", "Pitch / roll / gimbal")}</span>
          <span className="metric-value compact">
            {connected
              ? `${Number(rstat.pitch_angle ?? 0) / 10}° / ${Number(rstat.roll_angle ?? 0) / 10}° / ${Number(rstat.gimbal_angle ?? 0) / 10}°`
              : "-- / -- / --"}
          </span>
        </div>

        <div className="metric-cell">
          <span className="metric-label">{t("机载麦克风电平", "Onboard microphone level")}</span>
          <span className="metric-value">
            {micLevel ?? "--"}
            <span className="metric-unit">/ 100</span>
          </span>
          <div className="meter-bar">
            <span style={{ width: `${Math.max(0, Math.min(100, micLevel ?? 0))}%` }} />
          </div>
        </div>

        <div className="metric-cell">
          <span className="metric-label">{t("数据链路（", "Data link (")}{connected ? snap.tx_scheduler.level : t("未连接", "Disconnected")}）</span>
          <span className={`metric-value ${levelTone === "ok" ? "" : levelTone}`}>
            {connected ? (snap.tx_scheduler.last_ping_rtt_ms ?? "--") : "--"}
            <span className="metric-unit">ms</span>
          </span>
        </div>
      </div>

      {/* Lossless SLAM & Stereo Calibration Recorder */}
      <SlamRecorderCard snap={snap} role={role} notify={notify} onOpenMapping={onOpenMapping} />

      {/* Pluggable Odometry & Raw Sensors */}
      <Sheet
        className="span-7"
        title={t("可加载轮足里程计与定位", "Wheel odometry and localization")}
        subtitle={`${snap.active_odom_module?.display_name ?? odom?.module_id ?? t("未加载", "Unloaded")} · ${odomState}`}
        actions={
          <span className="hw-item text-sm muted">
            <StatusDot tone={!connected ? "neutral" : !odom || odom.localization_kind === "none" ? "warn" : "ok"} />
            {connected ? (odom?.localization_kind ?? "none") : t("离线", "Offline")}
          </span>
        }
      >
        {snap.odom_modules && snap.odom_modules.length > 0 && role === "debug" && (
          <div className="field">
            <span className="field-label">{t("定位算法模块（运行期热切换）", "Localization module (switch while running)")}</span>
            <Segmented<string>
              ariaLabel={t("定位模块切换", "Switch localization module")}
              value={snap.active_odom_module?.id ?? "none"}
              onChange={(id) =>
                apiRequest("/api/odom/module", { method: "POST", role, body: { module: id } })
                  .then(() => notify(fmt("已热加载定位模块：{0}", "Localization module loaded: {0}", id)))
                  .catch((e) => notify((e as Error).message))
              }
              options={snap.odom_modules.map((m) => ({
                value: m.id,
                title: m.description,
                label: m.uses_covariance_filter ? fmt("{0} (默认 ESKF)", "{0} (default ESKF)", m.id) : m.id,
              }))}
            />
          </div>
        )}

        {!connected ? (
          <div className="notice">{t("尚未连接机器人，当前无实时里程计与传感器数据。", "Connect a robot to view live odometry and sensor data.")}</div>
        ) : odom ? (
          <div className="kv-matrix kv-responsive" style={{ gridTemplateColumns: `repeat(${eskf ? 4 : 3}, minmax(0, 1fr))` }}>
            <div className="kv-cell">
              <div className="kv-k">{t("位置 X", "Position X")}</div>
              <div className="kv-v">{odom.x.toFixed(3)} m</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">{t("位置 Y", "Position Y")}</div>
              <div className="kv-v">{odom.y.toFixed(3)} m</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">{t("高度 Z", "Height Z")}</div>
              <div className="kv-v">{odom.z.toFixed(3)} m</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">{t("航向角 Yaw", "Yaw")}</div>
              <div className="kv-v">{((odom.yaw * 180) / Math.PI).toFixed(1)}°</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">{t("纵向速度 vx", "Forward velocity vx")}</div>
              <div className="kv-v">{odom.vx.toFixed(2)} m/s</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">{t("累计里程", "Distance traveled")}</div>
              <div className="kv-v">{odom.distance_traveled_m.toFixed(2)} m</div>
            </div>
            {eskf && (
              <>
                <div className="kv-cell">
                  <div className="kv-k">{t("位置不确定度 σx", "Position uncertainty σx")}</div>
                  <div className="kv-v">
                    {(Math.sqrt(Math.max(0, odom.pose_cov_diag?.[0] ?? 0)) * 100).toFixed(1)} cm
                  </div>
                </div>
                <div className="kv-cell">
                  <div className="kv-k">{t("马氏门控 χ²", "Mahalanobis gate χ²")}</div>
                  <div className="kv-v" style={{ color: (odom.mahalanobis_sq ?? 0) > 11.34 ? "var(--warn)" : undefined }}>
                    {(odom.mahalanobis_sq ?? 0).toFixed(2)}
                  </div>
                </div>
              </>
            )}
          </div>
        ) : (
          <div className="notice">{t("当前未加载定位模块。请切换到 wheel_eskf 启用 15 维 ESKF 轮足里程计。", "Select wheel_eskf to enable 15-state wheel odometry.")}</div>
        )}

        <div className="row">
          <button
            type="button"
            className="btn btn-sm btn-subtle"
            disabled={!connected}
            onClick={() =>
              apiRequest("/api/odom/reset", { method: "POST", role, body: {} })
                .then(() => notify(t("里程计原点与轨迹已归零", "Odometry origin and track reset")))
                .catch((e) => notify((e as Error).message))
            }
          >
            <Icon name="crosshair" size={14} />{t("归零原点", "Reset origin")}</button>
          {snap.odom_config && role === "debug" && (
            <button
              type="button"
              className="btn btn-sm btn-ghost"
              onClick={() => {
                const cur = snap.odom_config!;
                const nextSigns: [number, number, number, number, number, number] = [
                  cur.joint_signs[0],
                  cur.joint_signs[1],
                  -cur.joint_signs[2],
                  cur.joint_signs[3],
                  cur.joint_signs[4],
                  -cur.joint_signs[5],
                ];
                void apiRequest("/api/odom/config", { method: "POST", role, body: { ...cur, joint_signs: nextSigns } })
                  .then(() => notify(fmt("已翻转轮编码器极性：LW={0}, RW={1}", "Wheel encoder polarity reversed: LW={0}, RW={1}", nextSigns[2], nextSigns[5])))
                  .catch((e) => notify((e as Error).message));
              }}
            >
              <Icon name="refresh" size={14} />{t("翻转轮编码器极性（LW ", "Reverse wheel encoder polarity (LW ")}{snap.odom_config.joint_signs[2] > 0 ? "+" : "-"}{t("）", ")")}
            </button>
          )}
        </div>

        <div className="sheet-divider" />

        <div className="field">
          <span className="field-label">{t("原始传感器批次（online_mask ", "Raw sensor batch (online_mask ")}{String(joints?.online_mask ?? "--")} · seq {String(batch.batch_seq ?? "--")}）
          </span>
          <div className="kv-matrix" style={{ gridTemplateColumns: "1fr" }}>
            <div className="kv-cell">
              <div className="kv-k">{t("Body IMU 角速度 (rad/s)", "Body IMU angular velocity (rad/s)")}</div>
              <div className="kv-v mono">{fmtVec(bodyImu?.gyro)}</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">{t("Body IMU 加速度 (m/s²)", "Body IMU acceleration (m/s²)")}</div>
              <div className="kv-v mono">{fmtVec(bodyImu?.accel)}</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">{t("Body IMU 欧拉角 (rad)", "Body IMU Euler angles (rad)")}</div>
              <div className="kv-v mono">{fmtVec(bodyImu?.euler)}</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">{t("7 关节编码器位置 (rad · L1/L2/LW/R1/R2/RW/GIMY)", "7 joint encoder positions (rad · L1/L2/LW/R1/R2/RW/GIMY)")}</div>
              <div className="kv-v mono">{fmtVec(joints?.position, 2)}</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">{t("7 关节编码器速度 (rad/s)", "7 joint encoder velocities (rad/s)")}</div>
              <div className="kv-v mono">{fmtVec(joints?.velocity, 2)}</div>
            </div>
          </div>
        </div>
      </Sheet>

      {/* HMS Health & TxScheduler */}
      <Sheet
        className="span-5"
        title={t("HMS 健康管理", "Hardware health (HMS)")}
        subtitle={fmt("49 项故障码字典 · {0}", "49 fault codes · {0}", !connected ? t("未连接", "Disconnected") : snap.hms_synced ? t("已同步", "Synchronized") : t("未同步", "Not synchronized"))}
        actions={
          <span className="hw-item text-sm muted">
            <StatusDot tone={!connected ? "neutral" : snap.hms_faults.length === 0 ? "ok" : "danger"} />
            {!connected ? t("离线", "Offline") : snap.hms_faults.length === 0 ? t("健康", "Healthy") : fmt("{0} 条活跃故障", "{0} active faults", snap.hms_faults.length)}
          </span>
        }
      >
        {!connected ? (
          <div className="notice">
            <div>
              <strong>{t("尚未连接机器人", "No robot connected")}</strong>{t("建连后将自动拉取并实时同步 49 项硬件健康故障码。", "Connect to load the 49 hardware fault codes and receive live updates.")}</div>
          </div>
        ) : snap.hms_faults.length === 0 ? (
          <div className="notice ok">
            <div>
              <strong>{t("当前无活跃硬件故障", "No active hardware faults")}</strong>{t("若发生严重度 2 级及以上故障，守护进程会自动进入 FAULT 状态并阻断所有运动指令。", "Faults of severity 2 or higher put the daemon in FAULT and block motion commands.")}</div>
          </div>
        ) : (
          <div className="table-scroll-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th>{t("故障码", "Fault code")}</th>
                  <th>{t("级别", "Level")}</th>
                  <th>{t("故障说明", "Description")}</th>
                </tr>
              </thead>
              <tbody>
                {snap.hms_faults.map((f, i) => (
                  <tr key={i}>
                    <td className="mono">0x{f.fault_code.toString(16).toUpperCase().padStart(8, "0")}</td>
                    <td style={{ color: f.severity >= 2 ? "var(--danger)" : "var(--warn)", fontWeight: 700 }}>
                      S{f.severity}
                    </td>
                    <td>{faultDescription(f)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}

        <div className="sheet-divider" />

        <div className="field">
          <span className="field-label">{t("TxScheduler 通道拥塞治理", "Transmit scheduler congestion")}</span>
          <div className="kv-matrix kv-responsive" style={{ gridTemplateColumns: "repeat(3, minmax(0, 1fr))" }}>
            <div className="kv-cell">
              <div className="kv-k">{t("LED 限流丢弃", "LED rate-limit drops")}</div>
              <div className="kv-v">{snap.tx_scheduler.dropped_led}</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">{t("音频过旧丢弃", "Stale audio drops")}</div>
              <div className="kv-v">{snap.tx_scheduler.dropped_audio}</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">{t("强制回中次数", "Forced recenters")}</div>
              <div className="kv-v">{snap.tx_scheduler.neutral_forced_count}</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">{t("排队时延估计", "Estimated queue delay")}</div>
              <div className="kv-v">
                {snap.tx_scheduler.estimated_queue_ms.toFixed?.(0) ?? snap.tx_scheduler.estimated_queue_ms} ms
              </div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">{t("缓冲字节数", "Buffered bytes")}</div>
              <div className="kv-v">{snap.tx_scheduler.buffered_bytes} B</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">{t("会话心跳间隔", "Session heartbeat interval")}</div>
              <div className="kv-v">{snap.tx_scheduler.session_stale_ms} ms</div>
            </div>
          </div>
        </div>
      </Sheet>

      {/* IMU Real-Time FFT & Vibration Diagnostics */}
      <ImuFftCard connected={connected} />

      {/* ROS 2 DDS Bridge Live Monitor */}
      <Sheet
        className="span-12"
        title={t("ROS 2 DDS 桥接实时监控", "Live ROS 2 DDS bridge")}
        subtitle={
          ros2Status
            ? fmt("节点 {0} · ROS_DOMAIN_ID={1} · 发布 {2} 话题 / 订阅 {3} 指令", "Node {0} · ROS_DOMAIN_ID={1} · Publishing {2} topics / subscribing to {3} commands", ros2Status.monitor.node_fqn, ros2Status.config.domain_id, ros2PubCount, ros2SubCount)
            : t("纯 Rust RTPS/DDS 原生桥接（兼容 Humble / Iron / Jazzy）", "Native Rust RTPS/DDS bridge (Humble / Iron / Jazzy)")
        }
        actions={
          <div className="row" style={{ gap: 8, flexWrap: "wrap" }}>
            <span className="hw-item text-sm muted">
              <StatusDot
                tone={
                  ros2Status?.state === "running"
                    ? "ok"
                    : ros2Status?.state === "error"
                      ? "danger"
                      : "neutral"
                }
              />
              {ros2Status?.state === "running"
                ? ros2Status.monitor.ws_connected
                  ? t("DDS 运行中 · WS 已连通", "DDS running · WebSocket connected")
                  : t("DDS 运行中 · 等待 WS", "DDS running · waiting for WebSocket")
                : ros2Status?.state === "error"
                  ? t("桥接异常", "Bridge error")
                  : t("桥接未启动", "Bridge stopped")}
            </span>
            {onOpenRos2Settings && (
              <button type="button" className="btn btn-sm btn-subtle" onClick={onOpenRos2Settings}>
                <Icon name="settings" size={14} />{t("ROS 2 设置", "ROS 2 settings")}</button>
            )}
            {ros2Status?.state === "running" ? (
              <button
                type="button"
                className="btn btn-sm btn-danger-soft"
                disabled={ros2Busy || role !== "debug" || demoMode}
                onClick={() => void toggleRos2(false)}
              >
                <Icon name="stop" size={13} />{t("停止桥接", "Stop bridge")}</button>
            ) : (
              <button
                type="button"
                className="btn btn-sm btn-primary"
                disabled={ros2Busy || role !== "debug" || demoMode}
                onClick={() => void toggleRos2(true)}
              >
                <Icon name="play" size={13} />
                {ros2Busy ? t("启动中…", "Starting…") : t("启动 ROS 2 桥接", "Start ROS 2 bridge")}
              </button>
            )}
          </div>
        }
      >
        {ros2Status?.last_error && (
          <div className="notice danger" style={{ marginBottom: 12 }}>
            <div>
              <strong>{t("ROS 2 桥接异常", "ROS 2 bridge error")}</strong>
              {displayDaemonError(ros2Status.last_error)}
            </div>
          </div>
        )}

        <div className="kv-matrix kv-responsive" style={{ gridTemplateColumns: "repeat(4, minmax(0, 1fr))", marginBottom: 14 }}>
          <div className="kv-cell">
            <div className="kv-k">{t("DDS 域 / 命名空间", "DDS domain / namespace")}</div>
            <div className="kv-v mono">
              D{ros2Status?.config.domain_id ?? 0} · {ros2Status?.config.namespace ?? "/beni"}
            </div>
          </div>
          <div className="kv-cell">
            <div className="kv-k">{t("累计发布消息 (TX)", "Published messages (TX)")}</div>
            <div className="kv-v mono">{ros2Status?.monitor.published_messages ?? 0}</div>
          </div>
          <div className="kv-cell">
            <div className="kv-k">{t("累计接收指令 (RX)", "Received commands (RX)")}</div>
            <div className="kv-v mono">{ros2Status?.monitor.received_commands ?? 0}</div>
          </div>
          <div className="kv-cell">
            <div className="kv-k">{t("已发现外部 ROS 2 节点", "External ROS 2 nodes discovered")}</div>
            <div className="kv-v mono">{ros2Status?.monitor.discovered_nodes.length ?? 0}{t(" 个", " nodes")}</div>
          </div>
        </div>

        {(ros2Status?.monitor.discovered_nodes.length ?? 0) > 0 && (
          <div className="row" style={{ gap: 6, flexWrap: "wrap", marginBottom: 12 }}>
            <span className="text-sm muted">{t("已发现对端节点：", "Discovered peers: ")}</span>
            {ros2Status!.monitor.discovered_nodes.map((node) => (
              <span key={node} className="ros2-peer-chip mono">
                <StatusDot tone="ok" />
                {node}
              </span>
            ))}
          </div>
        )}

        <div className="row between" style={{ marginBottom: 10, flexWrap: "wrap", gap: 8 }}>
          <Segmented<"all" | "pub" | "sub" | "active">
            compact
            ariaLabel={t("ROS 2 话题过滤", "Filter ROS 2 topics")}
            value={ros2Filter}
            onChange={setRos2Filter}
            options={[
              { value: "all", label: fmt("全部 ({0})", "All ({0})", ros2Topics.length) },
              { value: "pub", label: fmt("发布 Pub ({0})", "Published ({0})", ros2PubCount) },
              { value: "sub", label: fmt("订阅 Sub ({0})", "Subscribed ({0})", ros2SubCount) },
              { value: "active", label: fmt("有流量 ({0})", "Active ({0})", ros2Topics.filter((t) => t.count > 0).length) },
            ]}
          />
          <span className="text-sm muted mono">
            {ros2Status?.config.publish_camera
              ? fmt("主摄图像流 ≤{0}fps", "Main camera ≤{0} fps", ros2Status.config.camera_max_fps)
              : t("相机图像流关闭", "Camera stream off")}
            {ros2Status?.config.publish_stereo_camera ? t(" · 含双目", " · stereo included") : ""}
          </span>
        </div>

        <div className="ros2-topic-scroll">
          <table className="data-table">
            <thead>
              <tr>
                <th style={{ width: 64 }}>{t("方向", "Direction")}</th>
                <th>{t("话题名称", "Topic")}</th>
                <th>{t("ROS 2 消息类型", "ROS 2 message type")}</th>
                <th style={{ width: 76 }}>{t("速率", "Rate")}</th>
                <th style={{ width: 76 }}>{t("计数", "Count")}</th>
                <th>{t("实时载荷 / 说明", "Live payload / description")}</th>
              </tr>
            </thead>
            <tbody>
              {filteredRos2Topics.map((t) => (
                <tr key={`${t.direction}:${t.name}`}>
                  <td>
                    <span className={`ros2-dir-badge ${t.direction}`}>{t.direction === "pub" ? "PUB" : "SUB"}</span>
                  </td>
                  <td className="mono" style={{ fontWeight: 600 }}>
                    {t.name}
                  </td>
                  <td className="mono muted" style={{ fontSize: 12 }}>
                    {t.msg_type}
                  </td>
                  <td className="mono">{t.hz > 0.05 ? `${t.hz.toFixed(1)} Hz` : "—"}</td>
                  <td className="mono">{t.count}</td>
                  <td>
                    {t.last_preview ? (
                      <span className="mono" style={{ fontSize: 12 }}>
                        {t.last_preview}
                      </span>
                    ) : (
                      <span className="muted" style={{ fontSize: 12 }}>
                        {telemetryLabel(t.description)}
                      </span>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>

        {(ros2Status?.monitor.recent_commands.length ?? 0) > 0 && (
          <>
            <div className="sheet-divider" />
            <div className="field">
              <span className="field-label">{t("最近收到的 ROS 2 控制指令（最新 25 条）", "Recent ROS 2 commands (latest 25)")}</span>
              <div className="ros2-cmd-list">
                {ros2Status!.monitor.recent_commands.map((c, idx) => (
                  <div key={`${c.ts_ms}-${idx}`} className="ros2-cmd-row">
                    <StatusDot tone={c.ok ? "ok" : "danger"} />
                    <span className="mono muted" style={{ fontSize: 11.5 }}>
                      {new Date(c.ts_ms).toLocaleTimeString()}
                    </span>
                    <code className="mono" style={{ fontWeight: 600 }}>
                      {c.topic}
                    </code>
                    <span className="mono" style={{ fontSize: 12 }}>
                      {c.summary}
                    </span>
                    {c.error && (
                      <span style={{ color: "var(--danger)", fontSize: 12, marginLeft: "auto" }}>{c.error}</span>
                    )}
                  </div>
                ))}
              </div>
            </div>
          </>
        )}
      </Sheet>
    </div>
  );
};
