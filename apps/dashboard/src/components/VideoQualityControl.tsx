import { t, fmt } from "../i18n";
import React, { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { apiRequest, type DashboardSnapshot, type UiRole, type VideoSettingsData } from "../api";
import { Icon, StatusDot, Toggle } from "./ui";

const BITRATE_PRESETS: Array<{ kbps: number; label: string; sub: string }> = [
  { kbps: 0, label: t("自动最高", "Auto (maximum)"), sub: t("不限速", "Unlimited") },
  { kbps: 1500, label: "1.5M", sub: t("弱网流畅", "Low bandwidth") },
  { kbps: 2500, label: "2.5M", sub: t("均衡", "Balanced") },
  { kbps: 4000, label: "4M", sub: t("高清", "High") },
  { kbps: 6000, label: "6M", sub: t("超清", "Ultra") },
  { kbps: 8000, label: "8M", sub: t("极限", "Maximum") },
];

const QUALITY_PRESETS: Array<{ value: number; label: string }> = [
  { value: 78, label: t("标准 78%", "Standard 78%") },
  { value: 90, label: t("高清 90%", "High 90%") },
  { value: 96, label: t("原画 96%", "Original 96%") },
];

const FPS_PRESETS: Array<{ value: number; label: string }> = [
  { value: 24, label: "24 fps" },
  { value: 30, label: "30 fps" },
  { value: 60, label: "60 fps" },
];

function formatMbps(kbps?: number): string {
  if (!kbps || kbps <= 0) return "0";
  return kbps >= 1000 ? `${(kbps / 1000).toFixed(1)}M` : `${kbps}k`;
}

function readCamStatus(snap?: DashboardSnapshot | null): {
  vtBitrate: number;
  vtWidth: number;
  vtHeight: number;
  vtFps: number;
} {
  const data = snap?.topics?.["device/status/camera/status"]?.data ?? {};
  return {
    vtBitrate: Number(data.vt_bitrate ?? 0) || 0,
    vtWidth: Number(data.vt_width ?? 0) || 0,
    vtHeight: Number(data.vt_height ?? 0) || 0,
    vtFps: Number(data.vt_frame_rate ?? 0) || 0,
  };
}

export interface VideoQualityPanelProps {
  snap?: DashboardSnapshot | null;
  connected: boolean;
  role: UiRole;
  notify: (msg: string) => void;
  /** Called when user forces main-only mode while viewing stereo, so the stage switches to main cleanly. */
  onForceMainView?: () => void;
  /** Called when user forces stereo ON so the stage can refresh stream nonce if needed. */
  onStreamChanged?: () => void;
  /** Optional shortcut to Robot settings tab. */
  onOpenRobotSettings?: () => void;
  compact?: boolean;
}

/**
 * Shared interactive video bitrate, decode quality, and stereo-stream control body.
 * Used inside both the Video Stage Popover and the Robot Settings Card.
 */
export const VideoQualityControlsBody: React.FC<VideoQualityPanelProps> = ({
  snap,
  connected,
  role,
  notify,
  onForceMainView,
  onStreamChanged,
  onOpenRobotSettings,
  compact = false,
}) => {
  const [serverData, setServerData] = useState<VideoSettingsData | null>(null);
  const [busy, setBusy] = useState(false);
  const [needsReconnect, setNeedsReconnect] = useState(false);
  const [sliderKbps, setSliderKbps] = useState<number>(4000);
  const [sliderDirty, setSliderDirty] = useState(false);

  const loadSettings = useCallback(async () => {
    try {
      const res = await apiRequest<{ ok: boolean; data: VideoSettingsData }>("/api/video/settings", { role });
      if (res?.data) {
        setServerData(res.data);
        if (!sliderDirty) {
          setSliderKbps(res.data.video_bitrate_kbps > 0 ? res.data.video_bitrate_kbps : 4000);
        }
      }
    } catch {
      // Fall back to snapshot telemetry cleanly
    }
  }, [role, sliderDirty]);

  useEffect(() => {
    void loadSettings();
  }, [loadSettings]);

  const v = snap?.video;
  const cam = readCamStatus(snap);

  const targetBitrate = serverData?.video_bitrate_kbps ?? v?.target_bitrate_kbps ?? 0;
  const jpegQuality = serverData?.video_jpeg_quality ?? v?.jpeg_quality ?? 90;
  const targetFps = serverData?.video_target_fps ?? v?.target_fps ?? 30;
  const stereoOnDemand = serverData?.stereo_on_demand ?? v?.stereo_on_demand ?? true;
  const enableStereo = serverData?.enable_stereo ?? v?.enable_stereo ?? true;
  const activeMask = v?.active_stream_mask ?? serverData?.active_stream_mask ?? 0;
  const stereoNegotiated = v?.stereo_negotiated ?? serverData?.stereo_negotiated ?? enableStereo;
  const stereoRunning = (activeMask & 2) !== 0;

  const mainKbps = Math.max(v?.main_ingress_kbps ?? 0, v?.main_bitrate_kbps ?? 0, serverData?.main_ingress_kbps ?? 0);
  const stereoKbps = Math.max(
    v?.stereo_ingress_kbps ?? 0,
    v?.stereo_bitrate_kbps ?? 0,
    serverData?.stereo_ingress_kbps ?? 0,
  );
  const mainFps = v?.main_fps ?? serverData?.main_fps ?? 0;
  const mainLoss = v?.main_loss_pct ?? serverData?.main_loss_pct ?? 0;
  const mainDisc = v?.main_discontinuities ?? serverData?.main_discontinuities ?? 0;
  const fwBitrate = cam.vtBitrate || serverData?.firmware_vt_bitrate_kbps || 0;
  const fwRes =
    cam.vtWidth > 0 && cam.vtHeight > 0
      ? `${cam.vtWidth}×${cam.vtHeight}@${cam.vtFps || 60}`
      : serverData && serverData.firmware_vt_width > 0
        ? `${serverData.firmware_vt_width}×${serverData.firmware_vt_height}@${serverData.firmware_vt_fps || 60}`
        : "";

  const applyPatch = async (
    patch: Partial<{
      enable_stereo: boolean;
      stereo_on_demand: boolean;
      video_bitrate_kbps: number;
      video_jpeg_quality: number;
      video_target_fps: number;
      stereo_stream_enabled: boolean;
      reconnect: boolean;
    }>,
    okMsg: string,
  ) => {
    setBusy(true);
    try {
      const res = await apiRequest<{ ok: boolean; data: VideoSettingsData }>("/api/video/settings", {
        method: "POST",
        role,
        body: patch,
      });
      if (res?.data) {
        setServerData(res.data);
        setSliderKbps(res.data.video_bitrate_kbps > 0 ? res.data.video_bitrate_kbps : 4000);
        setSliderDirty(false);
        if (res.data.reconnected) {
          setNeedsReconnect(false);
          onStreamChanged?.();
        } else if (res.data.reconnect_recommended) {
          setNeedsReconnect(true);
        }
      }
      if (patch.stereo_stream_enabled === false) {
        onForceMainView?.();
      }
      if (patch.stereo_stream_enabled !== undefined || patch.reconnect) {
        onStreamChanged?.();
      }
      notify(okMsg);
    } catch (err) {
      notify(fmt("图传设置失败: {0}", "Video settings failed: {0}", (err as Error).message));
    } finally {
      setBusy(false);
    }
  };

  const requestKeyframe = async () => {
    setBusy(true);
    try {
      await apiRequest("/api/video/keyframe", { method: "POST", role, body: { camera: "main" } });
      notify(t("已向机器人请求最新 H.265 关键帧 (PLI)", "Requested a fresh H.265 keyframe (PLI)"));
    } catch (err) {
      notify(fmt("刷新关键帧失败: {0}", "Keyframe request failed: {0}", (err as Error).message));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className={`vq-body ${compact ? "is-compact" : ""}`}>
      {/* Live telemetry readout */}
      <div className="vq-telemetry">
        <div className="vq-telemetry-row">
          <span className="vq-metric-chip">
            <StatusDot tone={mainKbps > 0 ? (mainLoss > 1.5 ? "warn" : "ok") : "neutral"} />
            <span>{t("主摄 ", "Main ")}<strong>{formatMbps(mainKbps)}bps</strong>
              {mainFps > 0 ? ` · ${Math.round(mainFps)}fps` : ""}
            </span>
          </span>
          <span className={`vq-metric-chip ${stereoRunning ? "is-warn" : "is-ok"}`}>
            <StatusDot tone={stereoRunning ? "warn" : "ok"} />
            <span>
              {stereoRunning ? fmt("双目推流中 {0}bps", "Stereo streaming at {0}bps", formatMbps(stereoKbps)) : t("双目已关 · 独享主摄", "Stereo off · main camera only")}
            </span>
          </span>
        </div>
        <div className="vq-telemetry-sub">
          {fwRes && <span>{t("固件图传 ", "Firmware video ")}{fwRes}</span>}
          {fwBitrate > 0 && <span>{t("默认上限 ", "Default limit ")}{formatMbps(fwBitrate)}bps</span>}
          <span>{t("丢包 ", "Loss ")}{mainLoss.toFixed(1)}%</span>
          {mainDisc > 0 && <span>{t("断续 ", "Gaps ")}{mainDisc}</span>}
        </div>
      </div>

      {/* Section 1: Stereo vs Main-only */}
      <div className="vq-section">
        <div className="vq-section-head">
          <strong>{t("双目流开关", "Stereo stream")}</strong>
          <span className="text-xs muted">{t("关闭双目可把全部带宽和硬解留给主摄", "Turn off stereo to dedicate bandwidth and hardware decoding to the main camera")}</span>
        </div>
        <div className="vq-seg-row">
          <button
            type="button"
            className={`vq-choice ${!stereoRunning ? "is-active" : ""}`}
            disabled={busy}
            onClick={() =>
              void applyPatch(
                { stereo_on_demand: true, stereo_stream_enabled: false },
                t("已关闭双目推流，当前仅保留主摄（无需重连）", "Stereo stopped. Main camera only."),
              )
            }
          >
            <strong>{t("仅开主摄（推荐）", "Main only (recommended)")}</strong>
            <span>{t("立即停双目 · 最清晰", "Stop stereo for best detail")}</span>
          </button>
          <button
            type="button"
            className={`vq-choice ${stereoRunning ? "is-active" : ""}`}
            disabled={busy || (connected && !stereoNegotiated)}
            title={connected && !stereoNegotiated ? t("当前连接未协商双目轨，请先开启下方双目轨并重连", "Enable the stereo track below and reconnect before starting the stereo stream") : undefined}
            onClick={() =>
              void applyPatch(
                { stereo_on_demand: false, stereo_stream_enabled: true },
                t("已开启主摄 + 双目双路推流", "Main and stereo streams enabled"),
              )
            }
          >
            <strong>{t("主摄 + 双目", "Main + stereo")}</strong>
            <span>{connected && !stereoNegotiated ? t("需先启用双目轨", "Enable the stereo track first") : t("同时传输双目流", "Stream stereo too")}</span>
          </button>
        </div>

        <div className="vq-toggle-row">
          <Toggle
            on={stereoOnDemand}
            disabled={busy}
            label={t("切回主摄时自动关闭双目流", "Stop stereo when returning to the main camera")}
            title={t("仅在点击「双目」视图时临时开启双目，切回主摄立即关闭以节省 Wi-Fi 带宽", "Enable stereo only in the Stereo view to conserve Wi-Fi bandwidth")}
            onToggle={() =>
              void applyPatch(
                {
                  stereo_on_demand: !stereoOnDemand,
                  ...(!stereoOnDemand ? { stereo_stream_enabled: false } : {}),
                },
                !stereoOnDemand ? t("已开启按需双目：切回主摄自动停双目", "On-demand stereo enabled") : t("已关闭按需双目：双目保持常开", "On-demand stereo off. Stereo stays on."),
              )
            }
          />
        </div>

        <div className="vq-toggle-row">
          <Toggle
            on={enableStereo}
            disabled={busy}
            label={t("建连时协商双目轨 (enable_stereo)", "Negotiate stereo track on connect (enable_stereo)")}
            title={t("彻底关闭后 WebRTC Offer 仅建立单条主摄视频轨（下次连接或点击重连生效）", "Turn off to offer only the main camera track. Reconnect to apply.")}
            onToggle={() =>
              void applyPatch(
                { enable_stereo: !enableStereo },
                !enableStereo
                  ? t("已设为建连时协商双目轨（重连后生效）", "Stereo track will be negotiated on next connection")
                  : t("已设为建连仅协商单主摄轨（重连后生效）", "Only the main camera track will be negotiated on next connection"),
              )
            }
          />
        </div>
      </div>

      {/* Section 2: WebRTC Bitrate */}
      <div className="vq-section">
        <div className="vq-section-head">
          <strong>{t("WebRTC 目标码率", "WebRTC target bitrate")}</strong>
          <span className="text-xs muted">{t("当前：", "Current: ")}{targetBitrate === 0 ? t("自动最高", "Auto (maximum)") : `${(targetBitrate / 1000).toFixed(2)} Mbps`}
          </span>
        </div>
        <div className="vq-preset-grid">
          {BITRATE_PRESETS.map((p) => {
            const active = targetBitrate === p.kbps;
            return (
              <button
                key={p.kbps}
                type="button"
                className={`vq-preset-btn ${active ? "is-active" : ""}`}
                disabled={busy}
                onClick={() =>
                  void applyPatch(
                    { video_bitrate_kbps: p.kbps },
                    p.kbps === 0
                      ? t("已切换为自动最高码率（已即时下发 RTCP REMB）", "Automatic maximum bitrate set (RTCP REMB sent)")
                      : fmt("目标码率已设为 {0}bps（已即时下发 RTCP REMB）", "Target bitrate set to {0}bps (RTCP REMB sent)", p.label),
                  )
                }
              >
                <strong>{p.label}</strong>
                <span>{p.sub}</span>
              </button>
            );
          })}
        </div>

        <div className="vq-slider-row">
          <input
            type="range"
            min={500}
            max={10000}
            step={250}
            value={sliderKbps}
            disabled={busy}
            aria-label={t("自定义目标码率 (kbps)", "Custom target bitrate (kbps)")}
            onChange={(e) => {
              setSliderKbps(Number(e.target.value));
              setSliderDirty(true);
            }}
            onMouseUp={() => {
              if (sliderDirty) {
                void applyPatch(
                  { video_bitrate_kbps: sliderKbps },
                  fmt("目标码率已设为 {0} Mbps", "Target bitrate set to {0} Mbps", (sliderKbps / 1000).toFixed(2)),
                );
              }
            }}
            onTouchEnd={() => {
              if (sliderDirty) {
                void applyPatch(
                  { video_bitrate_kbps: sliderKbps },
                  fmt("目标码率已设为 {0} Mbps", "Target bitrate set to {0} Mbps", (sliderKbps / 1000).toFixed(2)),
                );
              }
            }}
          />
          <span className="mono text-xs vq-slider-val">{(sliderKbps / 1000).toFixed(2)}M</span>
        </div>

        <div className="text-xs muted vq-hint">{t("说明：Beni 固件通过 WebRTC RTCP REMB 动态调码（机身默认图传上限约", "Beni adjusts its bitrate through RTCP REMB. The default firmware limit is about ")}{" "}
          {fwBitrate > 0 ? `${(fwBitrate / 1000).toFixed(1)} Mbps` : "4.0 Mbps"}{t("）。切换目标码率约 2 秒内即时生效，无需重连；如需同步写入 SDP 码率声明或切换单/双视频轨，可点击下方重连。", ". Changes take about two seconds. Reconnect below to update the SDP bitrate or track count.")}</div>

        {connected && needsReconnect && (
          <button
            type="button"
            className="btn btn-sm btn-primary vq-reconnect-btn"
            disabled={busy}
            onClick={() =>
              void applyPatch(
                { reconnect: true },
                t("已按新码率与轨道配置重连机器人并恢复预览", "Reconnected with the new bitrate and tracks. Preview resumed."),
              )
            }
          >
            <Icon name="refresh" size={12} />{t("立即重连应用新 SDP 码率 / 轨道配置", "Reconnect with new SDP bitrate / tracks")}</button>
        )}
      </div>

      {/* Section 3: Local JPEG quality & FPS */}
      <div className="vq-section">
        <div className="vq-section-head">
          <strong>{t("本机渲染清晰度与帧率", "Local image quality and frame rate")}</strong>
          <span className="text-xs muted">{t("VideoToolbox / FFmpeg 即时生效", "Applies immediately to VideoToolbox / FFmpeg")}</span>
        </div>
        <div className="vq-inline-pills">
          {QUALITY_PRESETS.map((q) => (
            <button
              key={q.value}
              type="button"
              className={`vq-pill-opt ${Math.abs(jpegQuality - q.value) <= 3 ? "is-active" : ""}`}
              disabled={busy}
              onClick={() =>
                void applyPatch({ video_jpeg_quality: q.value }, fmt("本机渲染画质已设为 {0}", "Local image quality set to {0}", q.label))
              }
            >
              {q.label}
            </button>
          ))}
        </div>
        <div className="vq-inline-pills" style={{ marginTop: 6 }}>
          {FPS_PRESETS.map((f) => (
            <button
              key={f.value}
              type="button"
              className={`vq-pill-opt ${targetFps === f.value ? "is-active" : ""}`}
              disabled={busy}
              onClick={() =>
                void applyPatch({ video_target_fps: f.value }, fmt("目标渲染帧率已设为 {0}", "Target frame rate set to {0}", f.label))
              }
            >
              {f.label}
            </button>
          ))}
        </div>
      </div>

      {/* Footer actions */}
      <div className="vq-footer">
        <button
          type="button"
          className="btn btn-sm btn-subtle"
          disabled={busy || !connected}
          onClick={() => void requestKeyframe()}
          title={t("画面偶发发糊或花屏时，立即发送 RTCP PLI 拉取新关键帧", "Request an RTCP PLI keyframe to clear blurry or corrupted video")}
        >
          <Icon name="refresh" size={12} />{t("刷新关键帧 (PLI)", "Request keyframe (PLI)")}</button>
        {onOpenRobotSettings && (
          <button
            type="button"
            className="btn btn-sm btn-ghost"
            onClick={onOpenRobotSettings}
          >{t("机器人设置", "Robot settings")}</button>
        )}
      </div>
    </div>
  );
};

/**
 * Unmistakable stage-toolbar trigger button + Portal popover for video bitrate, clarity & stereo-off control.
 */
export const VideoQualityPopoverButton: React.FC<
  VideoQualityPanelProps & { variant?: "stage" | "touch" | "hud" }
> = ({
  snap,
  connected,
  role,
  notify,
  onForceMainView,
  onStreamChanged,
  onOpenRobotSettings,
  variant = "stage",
}) => {
  const [open, setOpen] = useState(false);
  const [pos, setPos] = useState<{ top: number; left: number } | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const popoverRef = useRef<HTMLDivElement | null>(null);

  const updatePos = useCallback(() => {
    const btn = triggerRef.current;
    if (!btn) return;
    const rect = btn.getBoundingClientRect();
    const popW = Math.min(356, window.innerWidth - 20);
    const preferredLeft = rect.left;
    const left = Math.max(10, Math.min(preferredLeft, window.innerWidth - popW - 10));
    const maxTop = Math.max(12, window.innerHeight - 520);
    const top = Math.min(rect.bottom + 6, maxTop);
    setPos({ top, left });
  }, []);

  useLayoutEffect(() => {
    if (!open) return;
    updatePos();
  }, [open, updatePos]);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (e: PointerEvent) => {
      const target = e.target as Node;
      if (triggerRef.current?.contains(target) || popoverRef.current?.contains(target)) {
        return;
      }
      setOpen(false);
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    const onReflow = () => updatePos();
    window.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("resize", onReflow, { passive: true });
    window.addEventListener("scroll", onReflow, { capture: true, passive: true });
    return () => {
      window.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("resize", onReflow);
      window.removeEventListener("scroll", onReflow, true);
    };
  }, [open, updatePos]);

  const v = snap?.video;
  const activeMask = v?.active_stream_mask ?? 0;
  const stereoRunning = (activeMask & 2) !== 0;
  const mainKbps = Math.max(v?.main_ingress_kbps ?? 0, v?.main_bitrate_kbps ?? 0);
  const targetKbps = v?.target_bitrate_kbps ?? 0;

  const badgeText = (() => {
    if (variant === "touch" || variant === "hud") {
      if (stereoRunning) return t("双目中", "Stereo on");
      if (mainKbps > 0) return formatMbps(mainKbps);
      return t("画质", "Quality");
    }
    if (stereoRunning) {
      return mainKbps > 0 ? fmt("画质 {0} · 双目中", "Quality {0} · stereo on", formatMbps(mainKbps)) : t("画质 · 双目中", "Quality · stereo on");
    }
    if (mainKbps > 0) {
      return fmt("画质 {0} · 仅主摄", "Quality {0} · main only", formatMbps(mainKbps));
    }
    if (targetKbps > 0) {
      return fmt("画质 {0} · 仅主摄", "Quality {0} · main only", formatMbps(targetKbps));
    }
    return t("画质 · 仅主摄", "Quality · main only");
  })();

  const triggerClass =
    variant === "touch"
      ? `touch-glass-pill vq-trigger ${stereoRunning ? "is-warn" : ""} ${open ? "is-open" : ""}`
      : variant === "hud"
        ? `hud-chip-btn vq-trigger ${stereoRunning ? "is-warn" : ""} ${open ? "is-open" : ""}`
        : `stage-quick vq-trigger ${stereoRunning ? "is-warn" : ""} ${open ? "is-open" : ""}`;

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        className={triggerClass}
        aria-expanded={open}
        aria-haspopup="dialog"
        onClick={(e) => {
          e.stopPropagation();
          setOpen((v) => !v);
        }}
        title={t("设置图传码率、本机清晰度/帧率，或一键关闭双目仅开主摄", "Adjust bitrate, local quality, frame rate or stereo")}
      >
        <Icon name="sliders" size={12} />
        <span>{badgeText}</span>
        <span className="vq-caret" aria-hidden="true">▾</span>
      </button>

      {open &&
        pos &&
        createPortal(
          <div
            ref={popoverRef}
            className="vq-popover"
            role="dialog"
            aria-label={t("图传画质与双目控制", "Video quality and stereo")}
            style={{ top: pos.top, left: pos.left }}
            onClick={(e) => e.stopPropagation()}
          >
            <div className="vq-popover-head">
              <div className="row" style={{ gap: 6 }}>
                <Icon name="sliders" size={14} />
                <strong>{t("图传画质与双目控制", "Video quality and stereo")}</strong>
              </div>
              <button
                type="button"
                className="icon-btn"
                onClick={() => setOpen(false)}
                aria-label={t("关闭画质面板", "Close quality panel")}
              >
                <Icon name="close" size={13} />
              </button>
            </div>
            <VideoQualityControlsBody
              snap={snap}
              connected={connected}
              role={role}
              notify={notify}
              compact
              onForceMainView={() => {
                onForceMainView?.();
              }}
              onStreamChanged={onStreamChanged}
              onOpenRobotSettings={
                onOpenRobotSettings
                  ? () => {
                      setOpen(false);
                      onOpenRobotSettings();
                    }
                  : undefined
              }
            />
          </div>,
          document.body,
        )}
    </>
  );
};
