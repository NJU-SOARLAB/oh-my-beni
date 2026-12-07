import React, { useMemo, useState } from "react";
import { apiRequest, type DashboardSnapshot, type Ros2StatusSnapshot, type UiRole } from "../api";
import { Icon, Segmented, Sheet, StatusDot, toneForLevel } from "./ui";
import { ImuFftCard } from "./ImuFftCard";

interface TelemetryHmsTabProps {
  snap: DashboardSnapshot;
  role: UiRole;
  demoMode?: boolean;
  ros2Status?: Ros2StatusSnapshot | null;
  onRos2StatusChange?: (next: Ros2StatusSnapshot) => void;
  notify: (msg: string) => void;
  onOpenSettings?: () => void;
  onOpenRos2Settings?: () => void;
}

const DEFAULT_STAGES = ["TLS 1.3 PSK", "信令 Zenoh", "SDP 交换", "WebRTC 建连", "17B 会话 ID"];

function friendlyStage(raw: string): string {
  if (/tls|psk/i.test(raw)) return "TLS 1.3 PSK";
  if (/signal|zenoh/i.test(raw)) return "信令 Zenoh";
  if (/sdp/i.test(raw)) return "SDP 交换";
  if (/webrtc|rtc|datachannel/i.test(raw)) return "WebRTC 建连";
  if (/session|connected/i.test(raw)) return "17B 会话 ID";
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
          ? `ROS 2 DDS 桥接已启动（ROS_DOMAIN_ID=${res.data.config.domain_id}）`
          : "ROS 2 DDS 桥接已停止",
      );
    } catch (e) {
      notify(`${start ? "启动" : "停止"} ROS 2 桥接失败: ${(e as Error).message}`);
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
      notify(mock ? "已连接内置 M2 线级仿真 Beni" : "已使用已保存凭据连接真机 Beni");
    } catch (e) {
      notify(`连接失败: ${(e as Error).message}`);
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
    ? "未连接"
    : odom?.slip_detected
      ? "检测到打滑"
      : odom?.stationary
        ? "静止零偏校准"
        : odom
          ? "追踪正常"
          : "未启用";
  const levelTone = connected ? toneForLevel(snap.tx_scheduler.level) : "neutral";

  return (
    <div className="layout-grid">
      {/* Connection Pipeline */}
      <Sheet
        className="span-12"
        title="连接握手管线"
        subtitle={`会话标识：${snap.connection.session_id_hex ?? "尚未建立"}`}
        actions={
          <>
            {onOpenSettings && (
              <button type="button" className="btn btn-sm btn-subtle" onClick={onOpenSettings}>
                <Icon name="settings" size={14} />
                配置凭据与 IP
              </button>
            )}
            <button
              type="button"
              className="btn btn-sm btn-primary"
              disabled={connecting}
              onClick={() => void doConnect(false)}
            >
              <Icon name="plug" size={14} />
              连接真机
            </button>
            <button
              type="button"
              className="btn btn-sm btn-subtle"
              disabled={connecting}
              onClick={() => void doConnect(true)}
            >
              连接仿真
            </button>
            <button
              type="button"
              className="btn btn-sm btn-ghost"
              disabled={!connected}
              onClick={() =>
                apiRequest("/api/disconnect", { method: "POST", role, body: {} })
                  .then(() => notify("已断开机器人连接"))
                  .catch((e) => notify((e as Error).message))
              }
            >
              断开
            </button>
          </>
        }
      >
        <div className="stepper">
          {(stages.length > 0 ? stages : DEFAULT_STAGES.map((s) => ({ stage: s, elapsed_ms: -1, detail: "等待建连" }))).map(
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
              <strong>最近连接异常</strong>
              {snap.connection.last_error}
            </div>
          </div>
        )}
      </Sheet>

      {/* Core Live Metrics Strip */}
      <div className="span-12 metrics-strip">
        <div className="metric-cell">
          <span className="metric-label">电池电量</span>
          <span className={`metric-value ${soc !== null && soc < 25 ? "danger" : ""}`}>
            {soc ?? "--"}
            <span className="metric-unit">%</span>
          </span>
          <div className="meter-bar">
            <span style={{ width: `${Math.max(0, Math.min(100, soc ?? 0))}%` }} />
          </div>
        </div>

        <div className="metric-cell">
          <span className="metric-label">前方障碍距离</span>
          <span className={`metric-value ${obstacle !== null ? (obstacle < 50 ? "danger" : "ok") : ""}`}>
            {obstacle ?? "--"}
            <span className="metric-unit">cm</span>
          </span>
        </div>

        <div className="metric-cell">
          <span className="metric-label">当前行驶速度</span>
          <span className="metric-value">
            {connected ? String(rstat.velocity ?? 0) : "--"}
            <span className="metric-unit">cm/s</span>
          </span>
        </div>

        <div className="metric-cell">
          <span className="metric-label">俯仰 / 横滚 / 云台</span>
          <span className="metric-value compact">
            {connected
              ? `${Number(rstat.pitch_angle ?? 0) / 10}° / ${Number(rstat.roll_angle ?? 0) / 10}° / ${Number(rstat.gimbal_angle ?? 0) / 10}°`
              : "-- / -- / --"}
          </span>
        </div>

        <div className="metric-cell">
          <span className="metric-label">机载麦克风电平</span>
          <span className="metric-value">
            {micLevel ?? "--"}
            <span className="metric-unit">/ 100</span>
          </span>
          <div className="meter-bar">
            <span style={{ width: `${Math.max(0, Math.min(100, micLevel ?? 0))}%` }} />
          </div>
        </div>

        <div className="metric-cell">
          <span className="metric-label">数据链路（{connected ? snap.tx_scheduler.level : "未连接"}）</span>
          <span className={`metric-value ${levelTone === "ok" ? "" : levelTone}`}>
            {connected ? (snap.tx_scheduler.last_ping_rtt_ms ?? "--") : "--"}
            <span className="metric-unit">ms</span>
          </span>
        </div>
      </div>

      {/* Pluggable Odometry & Raw Sensors */}
      <Sheet
        className="span-7"
        title="可加载轮足里程计与定位"
        subtitle={`${snap.active_odom_module?.display_name ?? odom?.module_id ?? "未加载"} · ${odomState}`}
        actions={
          <span className="hw-item text-sm muted">
            <StatusDot tone={!connected ? "neutral" : !odom || odom.localization_kind === "none" ? "warn" : "ok"} />
            {connected ? (odom?.localization_kind ?? "none") : "离线"}
          </span>
        }
      >
        {snap.odom_modules && snap.odom_modules.length > 0 && role === "debug" && (
          <div className="field">
            <span className="field-label">定位算法模块（运行期热切换）</span>
            <Segmented<string>
              ariaLabel="定位模块切换"
              value={snap.active_odom_module?.id ?? "none"}
              onChange={(id) =>
                apiRequest("/api/odom/module", { method: "POST", role, body: { module: id } })
                  .then(() => notify(`已热加载定位模块：${id}`))
                  .catch((e) => notify((e as Error).message))
              }
              options={snap.odom_modules.map((m) => ({
                value: m.id,
                title: m.description,
                label: m.uses_covariance_filter ? `${m.id} (默认 ESKF)` : m.id,
              }))}
            />
          </div>
        )}

        {!connected ? (
          <div className="notice">尚未连接机器人，当前无实时里程计与传感器数据。</div>
        ) : odom ? (
          <div className="kv-matrix kv-responsive" style={{ gridTemplateColumns: `repeat(${eskf ? 4 : 3}, minmax(0, 1fr))` }}>
            <div className="kv-cell">
              <div className="kv-k">位置 X</div>
              <div className="kv-v">{odom.x.toFixed(3)} m</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">位置 Y</div>
              <div className="kv-v">{odom.y.toFixed(3)} m</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">高度 Z</div>
              <div className="kv-v">{odom.z.toFixed(3)} m</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">航向角 Yaw</div>
              <div className="kv-v">{((odom.yaw * 180) / Math.PI).toFixed(1)}°</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">纵向速度 vx</div>
              <div className="kv-v">{odom.vx.toFixed(2)} m/s</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">累计里程</div>
              <div className="kv-v">{odom.distance_traveled_m.toFixed(2)} m</div>
            </div>
            {eskf && (
              <>
                <div className="kv-cell">
                  <div className="kv-k">位置不确定度 σx</div>
                  <div className="kv-v">
                    {(Math.sqrt(Math.max(0, odom.pose_cov_diag?.[0] ?? 0)) * 100).toFixed(1)} cm
                  </div>
                </div>
                <div className="kv-cell">
                  <div className="kv-k">马氏门控 χ²</div>
                  <div className="kv-v" style={{ color: (odom.mahalanobis_sq ?? 0) > 11.34 ? "var(--warn)" : undefined }}>
                    {(odom.mahalanobis_sq ?? 0).toFixed(2)}
                  </div>
                </div>
              </>
            )}
          </div>
        ) : (
          <div className="notice">当前未加载定位模块。请切换到 wheel_eskf 启用 15 维 ESKF 轮足里程计。</div>
        )}

        <div className="row">
          <button
            type="button"
            className="btn btn-sm btn-subtle"
            disabled={!connected}
            onClick={() =>
              apiRequest("/api/odom/reset", { method: "POST", role, body: {} })
                .then(() => notify("里程计原点与轨迹已归零"))
                .catch((e) => notify((e as Error).message))
            }
          >
            <Icon name="crosshair" size={14} />
            归零原点
          </button>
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
                  .then(() => notify(`已翻转轮编码器极性：LW=${nextSigns[2]}, RW=${nextSigns[5]}`))
                  .catch((e) => notify((e as Error).message));
              }}
            >
              <Icon name="refresh" size={14} />
              翻转轮编码器极性（LW {snap.odom_config.joint_signs[2] > 0 ? "+" : "-"}）
            </button>
          )}
        </div>

        <div className="sheet-divider" />

        <div className="field">
          <span className="field-label">
            原始传感器批次（online_mask {String(joints?.online_mask ?? "--")} · seq {String(batch.batch_seq ?? "--")}）
          </span>
          <div className="kv-matrix" style={{ gridTemplateColumns: "1fr" }}>
            <div className="kv-cell">
              <div className="kv-k">Body IMU 角速度 (rad/s)</div>
              <div className="kv-v mono">{fmtVec(bodyImu?.gyro)}</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">Body IMU 加速度 (m/s²)</div>
              <div className="kv-v mono">{fmtVec(bodyImu?.accel)}</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">Body IMU 欧拉角 (rad)</div>
              <div className="kv-v mono">{fmtVec(bodyImu?.euler)}</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">7 关节编码器位置 (rad · L1/L2/LW/R1/R2/RW/GIMY)</div>
              <div className="kv-v mono">{fmtVec(joints?.position, 2)}</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">7 关节编码器速度 (rad/s)</div>
              <div className="kv-v mono">{fmtVec(joints?.velocity, 2)}</div>
            </div>
          </div>
        </div>
      </Sheet>

      {/* HMS Health & TxScheduler */}
      <Sheet
        className="span-5"
        title="HMS 健康管理"
        subtitle={`49 项故障码字典 · ${!connected ? "未连接" : snap.hms_synced ? "已同步" : "未同步"}`}
        actions={
          <span className="hw-item text-sm muted">
            <StatusDot tone={!connected ? "neutral" : snap.hms_faults.length === 0 ? "ok" : "danger"} />
            {!connected ? "离线" : snap.hms_faults.length === 0 ? "健康" : `${snap.hms_faults.length} 条活跃故障`}
          </span>
        }
      >
        {!connected ? (
          <div className="notice">
            <div>
              <strong>尚未连接机器人</strong>
              建连后将自动拉取并实时同步 49 项硬件健康故障码。
            </div>
          </div>
        ) : snap.hms_faults.length === 0 ? (
          <div className="notice ok">
            <div>
              <strong>当前无活跃硬件故障</strong>
              若发生严重度 2 级及以上故障，守护进程会自动进入 FAULT 状态并阻断所有运动指令。
            </div>
          </div>
        ) : (
          <div className="table-scroll-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th>故障码</th>
                  <th>级别</th>
                  <th>故障说明</th>
                </tr>
              </thead>
              <tbody>
                {snap.hms_faults.map((f, i) => (
                  <tr key={i}>
                    <td className="mono">0x{f.fault_code.toString(16).toUpperCase().padStart(8, "0")}</td>
                    <td style={{ color: f.severity >= 2 ? "var(--danger)" : "var(--warn)", fontWeight: 700 }}>
                      S{f.severity}
                    </td>
                    <td>{f.description}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}

        <div className="sheet-divider" />

        <div className="field">
          <span className="field-label">TxScheduler 通道拥塞治理</span>
          <div className="kv-matrix kv-responsive" style={{ gridTemplateColumns: "repeat(3, minmax(0, 1fr))" }}>
            <div className="kv-cell">
              <div className="kv-k">LED 限流丢弃</div>
              <div className="kv-v">{snap.tx_scheduler.dropped_led}</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">音频过旧丢弃</div>
              <div className="kv-v">{snap.tx_scheduler.dropped_audio}</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">强制回中次数</div>
              <div className="kv-v">{snap.tx_scheduler.neutral_forced_count}</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">排队时延估计</div>
              <div className="kv-v">
                {snap.tx_scheduler.estimated_queue_ms.toFixed?.(0) ?? snap.tx_scheduler.estimated_queue_ms} ms
              </div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">缓冲字节数</div>
              <div className="kv-v">{snap.tx_scheduler.buffered_bytes} B</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">会话心跳间隔</div>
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
        title="ROS 2 DDS 桥接实时监控"
        subtitle={
          ros2Status
            ? `节点 ${ros2Status.monitor.node_fqn} · ROS_DOMAIN_ID=${ros2Status.config.domain_id} · 发布 ${ros2PubCount} 话题 / 订阅 ${ros2SubCount} 指令`
            : "纯 Rust RTPS/DDS 原生桥接（兼容 Humble / Iron / Jazzy）"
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
                  ? "DDS 运行中 · WS 已连通"
                  : "DDS 运行中 · 等待 WS"
                : ros2Status?.state === "error"
                  ? "桥接异常"
                  : "桥接未启动"}
            </span>
            {onOpenRos2Settings && (
              <button type="button" className="btn btn-sm btn-subtle" onClick={onOpenRos2Settings}>
                <Icon name="settings" size={14} />
                ROS 2 设置
              </button>
            )}
            {ros2Status?.state === "running" ? (
              <button
                type="button"
                className="btn btn-sm btn-danger-soft"
                disabled={ros2Busy || role !== "debug" || demoMode}
                onClick={() => void toggleRos2(false)}
              >
                <Icon name="stop" size={13} />
                停止桥接
              </button>
            ) : (
              <button
                type="button"
                className="btn btn-sm btn-primary"
                disabled={ros2Busy || role !== "debug" || demoMode}
                onClick={() => void toggleRos2(true)}
              >
                <Icon name="play" size={13} />
                {ros2Busy ? "启动中…" : "启动 ROS 2 桥接"}
              </button>
            )}
          </div>
        }
      >
        {ros2Status?.last_error && (
          <div className="notice danger" style={{ marginBottom: 12 }}>
            <div>
              <strong>ROS 2 桥接异常</strong>
              {ros2Status.last_error}
            </div>
          </div>
        )}

        <div className="kv-matrix kv-responsive" style={{ gridTemplateColumns: "repeat(4, minmax(0, 1fr))", marginBottom: 14 }}>
          <div className="kv-cell">
            <div className="kv-k">DDS 域 / 命名空间</div>
            <div className="kv-v mono">
              D{ros2Status?.config.domain_id ?? 0} · {ros2Status?.config.namespace ?? "/beni"}
            </div>
          </div>
          <div className="kv-cell">
            <div className="kv-k">累计发布消息 (TX)</div>
            <div className="kv-v mono">{ros2Status?.monitor.published_messages ?? 0}</div>
          </div>
          <div className="kv-cell">
            <div className="kv-k">累计接收指令 (RX)</div>
            <div className="kv-v mono">{ros2Status?.monitor.received_commands ?? 0}</div>
          </div>
          <div className="kv-cell">
            <div className="kv-k">已发现外部 ROS 2 节点</div>
            <div className="kv-v mono">{ros2Status?.monitor.discovered_nodes.length ?? 0} 个</div>
          </div>
        </div>

        {(ros2Status?.monitor.discovered_nodes.length ?? 0) > 0 && (
          <div className="row" style={{ gap: 6, flexWrap: "wrap", marginBottom: 12 }}>
            <span className="text-sm muted">已发现对端节点：</span>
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
            ariaLabel="ROS 2 话题过滤"
            value={ros2Filter}
            onChange={setRos2Filter}
            options={[
              { value: "all", label: `全部 (${ros2Topics.length})` },
              { value: "pub", label: `发布 Pub (${ros2PubCount})` },
              { value: "sub", label: `订阅 Sub (${ros2SubCount})` },
              { value: "active", label: `有流量 (${ros2Topics.filter((t) => t.count > 0).length})` },
            ]}
          />
          <span className="text-sm muted mono">
            {ros2Status?.config.publish_camera
              ? `主摄图像流 ≤${ros2Status.config.camera_max_fps}fps`
              : "相机图像流关闭"}
            {ros2Status?.config.publish_stereo_camera ? " · 含双目" : ""}
          </span>
        </div>

        <div className="ros2-topic-scroll">
          <table className="data-table">
            <thead>
              <tr>
                <th style={{ width: 64 }}>方向</th>
                <th>话题名称</th>
                <th>ROS 2 消息类型</th>
                <th style={{ width: 76 }}>速率</th>
                <th style={{ width: 76 }}>计数</th>
                <th>实时载荷 / 说明</th>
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
                        {t.description}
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
              <span className="field-label">最近收到的 ROS 2 控制指令（最新 25 条）</span>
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
