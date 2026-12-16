import React, { useCallback, useEffect, useState } from "react";
import {
  apiRequest,
  type DashboardSnapshot,
  type SlamRecorderStatus,
  type SlamRecordingEntry,
  type UiRole,
} from "../api";
import { Icon, Segmented, Sheet, StatusDot } from "./ui";

interface SlamRecorderCardProps {
  snap: DashboardSnapshot;
  role: UiRole;
  notify: (msg: string) => void;
  onOpenMapping?: () => void;
}

function fmtBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  if (n < 1024 * 1024 * 1024) return `${(n / (1024 * 1024)).toFixed(2)} MB`;
  return `${(n / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

function fmtElapsed(ms: number): string {
  const totalSec = Math.max(0, Math.floor(ms / 1000));
  const min = Math.floor(totalSec / 60);
  const sec = totalSec % 60;
  return `${String(min).padStart(2, "0")}:${String(sec).padStart(2, "0")}`;
}

export const SlamRecorderCard: React.FC<SlamRecorderCardProps> = ({ snap, role, notify, onOpenMapping }) => {
  const connected = Boolean(snap.body_state.link?.connected);
  const rec: SlamRecorderStatus | undefined = snap.slam_recorder;
  const active = Boolean(rec?.active);

  const [mode, setMode] = useState<"slam" | "calibration">("slam");
  const [label, setLabel] = useState("");
  const [autoPreview, setAutoPreview] = useState(true);
  const [lockGimbal, setLockGimbal] = useState(false);
  const [busy, setBusy] = useState(false);
  const [previewWarn, setPreviewWarn] = useState<string | null>(null);
  const [recordings, setRecordings] = useState<SlamRecordingEntry[]>([]);
  const [showList, setShowList] = useState(false);

  const refreshList = useCallback(async () => {
    try {
      const res = await apiRequest<{ data: SlamRecordingEntry[] }>("/api/slam/recordings", { role });
      setRecordings(res.data ?? []);
    } catch {
      // ignore offline
    }
  }, [role]);

  useEffect(() => {
    void refreshList();
  }, [refreshList, active]);

  const startRecording = async () => {
    setBusy(true);
    setPreviewWarn(null);
    try {
      const res = await apiRequest<{
        data: SlamRecorderStatus;
        preview_warning?: string | null;
      }>("/api/slam/start", {
        method: "POST",
        role,
        body: {
          mode,
          label: label.trim() || undefined,
          auto_preview: autoPreview,
          include_stereo: true,
          include_main: true,
          require_keyframe: true,
          lock_gimbal: lockGimbal,
        },
      });
      if (res.preview_warning) {
        setPreviewWarn(res.preview_warning);
        notify(`已开始录包（提示：${res.preview_warning}）`);
      } else {
        notify(
          mode === "calibration"
            ? `已开始联合标定无损录包（主摄 + 双目 + IMU${lockGimbal ? "，云台已锁定居中" : ""}）`
            : "已开始 SLAM 无损录包（双目 + 主摄 + 100Hz IMU + 50Hz 编码器）",
        );
      }
      await refreshList();
    } catch (e) {
      notify(`启动录包失败: ${(e as Error).message}`);
    } finally {
      setBusy(false);
    }
  };

  const stopRecording = async () => {
    setBusy(true);
    try {
      const res = await apiRequest<{ data: SlamRecorderStatus }>("/api/slam/stop", {
        method: "POST",
        role,
        body: {},
      });
      const st = res.data;
      notify(
        `录包已完成：双目 ${st.stereo_frames} 帧、主摄 ${st.main_frames} 帧、IMU ${st.body_imu_samples} 条（${fmtBytes(st.bytes_written)}）`,
      );
      await refreshList();
    } catch (e) {
      notify(`停止录包失败: ${(e as Error).message}`);
    } finally {
      setBusy(false);
    }
  };

  const hasDrops =
    (rec?.stereo_seq_drops ?? 0) > 0 ||
    (rec?.sensor_batch_drops ?? 0) > 0 ||
    (rec?.dropped_queue_events ?? 0) > 0;

  return (
    <Sheet
      className="span-12"
      title="SLAM 与双目标定无损录包"
      subtitle={
        active && rec
          ? `录制中 ${fmtElapsed(rec.elapsed_ms)} · ${rec.recording_id ?? ""} · ${fmtBytes(rec.bytes_written)}`
          : `原始 H.265 + SEI 纳秒时钟 + 100 Hz IMU + 50 Hz 7 轴编码器 · 目录：${rec?.record_root ?? "captures"}`
      }
      actions={
        <div className="row" style={{ gap: 8, flexWrap: "wrap" }}>
          <span className="hw-item text-sm muted">
            <StatusDot tone={active ? "danger" : connected ? "ok" : "neutral"} />
            {active ? `REC ${fmtElapsed(rec?.elapsed_ms ?? 0)}` : connected ? "就绪" : "未连接"}
          </span>
          {!active ? (
            <button
              type="button"
              className="btn btn-sm btn-primary"
              disabled={busy}
              onClick={() => void startRecording()}
            >
              <Icon name="record" size={13} />
              {mode === "calibration" ? "开始标定录包" : "开始 SLAM 录包"}
            </button>
          ) : (
            <button
              type="button"
              className="btn btn-sm btn-danger"
              disabled={busy}
              onClick={() => void stopRecording()}
            >
              <Icon name="stop" size={13} />
              停止并落盘
            </button>
          )}
          {onOpenMapping && (
            <button
              type="button"
              className="btn btn-sm btn-subtle"
              onClick={onOpenMapping}
            >
              <Icon name="layers" size={13} />
              打开 3D 采集建图工作台
            </button>
          )}
          <button
            type="button"
            className="btn btn-sm btn-ghost"
            onClick={() => {
              setShowList((v) => !v);
              void refreshList();
            }}
          >
            <Icon name="refresh" size={13} />
            历史录包 ({recordings.length})
          </button>
        </div>
      }
    >
      <div className="row between" style={{ gap: 12, flexWrap: "wrap", marginBottom: 12 }}>
        <Segmented<"slam" | "calibration">
          compact
          ariaLabel="录制预设模式"
          value={mode}
          onChange={(v) => {
            if (!active) {
              setMode(v);
              setLockGimbal(v === "calibration");
            }
          }}
          options={[
            { value: "slam", label: "SLAM 跑图（双目 + 主摄 + IMU + 轮速）" },
            { value: "calibration", label: "联合标定（主摄 + 双目 + 锁云台）" },
          ]}
        />

        <div className="row" style={{ gap: 8, flexWrap: "wrap", alignItems: "center" }}>
          <input
            type="text"
            className="input"
            style={{ width: 190, height: 30, fontSize: 12.5 }}
            placeholder="可选标签（如 lab-loop1）"
            disabled={active}
            value={label}
            onChange={(e) => setLabel(e.target.value)}
          />
          <label className="row text-sm muted" style={{ gap: 6, cursor: active ? "not-allowed" : "pointer" }}>
            <input
              type="checkbox"
              checked={autoPreview}
              disabled={active}
              onChange={(e) => setAutoPreview(e.target.checked)}
            />
            自动开启对应视频轨
          </label>
          <label className="row text-sm muted" style={{ gap: 6, cursor: active ? "not-allowed" : "pointer" }} title="切换至标准模式 drive_mode=0 并屏蔽云台偏航/俯仰/说话摆动，保证标定外参稳定">
            <input
              type="checkbox"
              checked={lockGimbal}
              disabled={active}
              onChange={(e) => setLockGimbal(e.target.checked)}
            />
            锁定云台归零
          </label>
          {active && rec?.gimbal_locked && (
            <span className="pill" style={{ fontSize: 11.5, padding: "2px 8px", borderColor: "var(--accent)", color: "var(--accent)" }}>
              云台已锁定 (drive_mode=0)
            </span>
          )}
        </div>
      </div>

      {previewWarn && (
        <div className="notice" style={{ marginBottom: 12 }}>
          <strong>视频轨提示：</strong>
          {previewWarn}
        </div>
      )}

      {!connected && !active && (
        <div className="notice" style={{ marginBottom: 12 }}>
          尚未连接 Beni 真机。通过手机热点把 Beni 与电脑连在同一网段后，在「配置凭据与 IP」更新 <code>local_ip</code> 并点「连接真机」，即可一键开始无损录包。
        </div>
      )}

      {(active || (rec && (rec.stereo_frames > 0 || rec.main_frames > 0 || rec.body_imu_samples > 0))) && rec && (
        <>
          <div className="kv-grid cols-4" style={{ marginBottom: 10 }}>
            <div className="kv-item">
              <div className="kv-k">双目 H.265 / SEI 同步</div>
              <div className="kv-v mono">
                {rec.stereo_waiting_keyframe && rec.stereo_frames === 0
                  ? "等待关键帧 IDR…"
                  : `${rec.stereo_frames} 帧 (${rec.stereo_sei_frames} SEI)`}
              </div>
              <div className="text-sm muted mono" style={{ marginTop: 2 }}>
                {rec.stereo_last_lr_skew_us !== null && rec.stereo_last_lr_skew_us !== undefined
                  ? `L/R 曝光差 ${rec.stereo_last_lr_skew_us} μs`
                  : rec.include_stereo
                    ? "640×960 上左/下右"
                    : "本模式未录双目"}
              </div>
            </div>

            <div className="kv-item">
              <div className="kv-k">主摄 H.265（云台）</div>
              <div className="kv-v mono">
                {!rec.include_main
                  ? "已关闭（留带宽给双目）"
                  : rec.main_waiting_keyframe && rec.main_frames === 0
                    ? "等待关键帧 IDR…"
                    : `${rec.main_frames} 帧`}
              </div>
              <div className="text-sm muted mono" style={{ marginTop: 2 }}>
                {rec.include_main ? "960×720 @ 60 fps" : "标定推荐配置"}
              </div>
            </div>

            <div className="kv-item">
              <div className="kv-k">100 Hz 机身 IMU / 50 Hz 编码器</div>
              <div className="kv-v mono">
                {rec.body_imu_samples} / {rec.joint_samples}
              </div>
              <div className="text-sm muted mono" style={{ marginTop: 2 }}>
                云台 IMU {rec.gimbal_imu_samples} · 批次 {rec.sensor_batches}
              </div>
            </div>

            <div className="kv-item">
              <div className="kv-k">数据完整性与落盘</div>
              <div className="kv-v mono" style={{ color: hasDrops ? "var(--warn)" : undefined }}>
                {fmtBytes(rec.bytes_written)}
              </div>
              <div className="text-sm muted mono" style={{ marginTop: 2 }}>
                双目跳号 {rec.stereo_seq_drops} · 传感丢包 {rec.sensor_batch_drops}
              </div>
            </div>
          </div>

          {rec.dir_path && (
            <div className="text-sm muted mono" style={{ wordBreak: "break-all" }}>
              保存路径：{rec.dir_path}
            </div>
          )}
        </>
      )}

      {showList && (
        <>
          <div className="sheet-divider" />
          {recordings.length === 0 ? (
            <div className="text-sm muted">当前目录下还没有 SLAM 录包记录（{rec?.record_root ?? "captures"}）。</div>
          ) : (
            <div className="ros2-topic-scroll" style={{ maxHeight: 220 }}>
              <table className="data-table">
                <thead>
                  <tr>
                    <th>数据集 ID</th>
                    <th style={{ width: 92 }}>模式</th>
                    <th style={{ width: 92 }}>大小</th>
                    <th>文件列表（可点击下载）</th>
                  </tr>
                </thead>
                <tbody>
                  {recordings.map((item) => {
                    const metaMode = String(item.meta?.mode ?? "slam");
                    return (
                      <tr key={item.id}>
                        <td className="mono" style={{ fontWeight: 600 }}>
                          {item.id}
                          {item.active && (
                            <span className="ros2-dir-badge sub" style={{ marginLeft: 6 }}>
                              REC
                            </span>
                          )}
                        </td>
                        <td className="mono">{metaMode}</td>
                        <td className="mono">{fmtBytes(item.total_bytes)}</td>
                        <td>
                          <div className="row" style={{ gap: 6, flexWrap: "wrap" }}>
                            {item.files.map((f) => (
                              <a
                                key={f.name}
                                className="option-pill mono"
                                style={{ fontSize: 11.5, textDecoration: "none" }}
                                href={`/api/slam/recordings/${encodeURIComponent(item.id)}/file/${encodeURIComponent(f.name)}`}
                                download={f.name}
                              >
                                {f.name} ({fmtBytes(f.bytes)})
                              </a>
                            ))}
                          </div>
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          )}
        </>
      )}
    </Sheet>
  );
};
