import { imuDiagnosis, telemetryLabel } from "../telemetryLabels";
import { t, fmt } from "../i18n";
import React, { useEffect, useRef, useState } from "react";
import {
  apiRequest,
  type ImuChannelReport,
  type ImuDiagnosticsReport,
  type SignalSpectrum,
} from "../api";
import { Icon, Segmented, Sheet, StatusDot } from "./ui";

interface ImuFftCardProps {
  connected: boolean;
}

type ChannelId = "body" | "gimbal";
type SignalId = "accel" | "gyro";

export const ImuFftCard: React.FC<ImuFftCardProps> = ({ connected }) => {
  const [channel, setChannel] = useState<ChannelId>("body");
  const [signal, setSignal] = useState<SignalId>("accel");
  const [showAxes, setShowAxes] = useState(true);
  const [peakHold, setPeakHold] = useState(true);
  const [report, setReport] = useState<ImuDiagnosticsReport | null>(null);
  const [err, setErr] = useState<string | null>(null);

  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const holdRef = useRef<{ key: string; vals: number[] }>({ key: "", vals: [] });

  useEffect(() => {
    if (!connected) {
      setReport(null);
      setErr(null);
      holdRef.current = { key: "", vals: [] };
      return;
    }
    let alive = true;
    const poll = async () => {
      try {
        const res = await apiRequest<{ ok: boolean; data: ImuDiagnosticsReport }>("/api/imu/diagnostics");
        if (alive && res?.data) {
          setReport(res.data);
          setErr(null);
        }
      } catch (e) {
        if (alive) setErr((e as Error).message);
      }
    };
    void poll();
    const timer = window.setInterval(() => {
      void poll();
    }, 250);
    return () => {
      alive = false;
      window.clearInterval(timer);
    };
  }, [connected]);

  const activeChan: ImuChannelReport | null = report ? report[channel] : null;
  const activeSpec: SignalSpectrum | null = activeChan ? activeChan[signal] : null;

  // Update peak-hold envelope whenever spectrum updates
  useEffect(() => {
    const key = `${channel}:${signal}`;
    if (!activeSpec || !peakHold) {
      if (holdRef.current.key !== key) holdRef.current = { key, vals: [] };
      return;
    }
    const cur = activeSpec.amp_total;
    if (holdRef.current.key !== key || holdRef.current.vals.length !== cur.length) {
      holdRef.current = { key, vals: cur.slice() };
    } else {
      const prev = holdRef.current.vals;
      for (let i = 0; i < cur.length; i++) {
        prev[i] = Math.max(cur[i], prev[i] * 0.985);
      }
    }
  }, [activeSpec, channel, signal, peakHold]);

  // Render high-DPI FFT spectrum canvas
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const cssW = canvas.clientWidth || 680;
    const cssH = canvas.clientHeight || 220;
    if (canvas.width !== Math.round(cssW * dpr) || canvas.height !== Math.round(cssH * dpr)) {
      canvas.width = Math.round(cssW * dpr);
      canvas.height = Math.round(cssH * dpr);
    }
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

    const cs = getComputedStyle(document.documentElement);
    const textMuted = cs.getPropertyValue("--text-muted").trim() || "#8b92a1";
    const textMain = cs.getPropertyValue("--text").trim() || "#e5e7eb";
    const borderCol = cs.getPropertyValue("--border").trim() || "rgba(148,163,184,0.18)";
    const isDark = document.documentElement.dataset.theme !== "light";

    ctx.clearRect(0, 0, cssW, cssH);

    const padL = 46;
    const padR = 16;
    const padT = 18;
    const padB = 28;
    const plotW = Math.max(40, cssW - padL - padR);
    const plotH = Math.max(40, cssH - padT - padB);

    const freqs = activeChan?.freqs_hz ?? [];
    const maxHz = Math.max(10, activeChan?.nyquist_hz ?? (channel === "body" ? 50 : 25));

    // Subtle shaded frequency bands (Low sway / Mid resonance / High motor)
    const bands = activeSpec?.bands ?? [
      { label: t("低频摆动", "Low-frequency sway"), min_hz: 0.5, max_hz: 5, rms: 0 },
      { label: t("中频共振", "Mid-frequency resonance"), min_hz: 5, max_hz: maxHz >= 30 ? 20 : 15, rms: 0 },
      { label: maxHz >= 30 ? t("高频电机", "High-frequency motor vibration") : t("高频抖动", "High-frequency jitter"), min_hz: maxHz >= 30 ? 20 : 15, max_hz: maxHz, rms: 0 },
    ];
    const bandFills = isDark
      ? ["rgba(56,189,248,0.05)", "rgba(251,191,36,0.05)", "rgba(244,122,82,0.06)"]
      : ["rgba(14,165,233,0.05)", "rgba(217,119,6,0.05)", "rgba(217,78,40,0.05)"];

    const xOfHz = (hz: number) => padL + (Math.min(maxHz, Math.max(0, hz)) / maxHz) * plotW;

    bands.forEach((b, i) => {
      const x0 = xOfHz(b.min_hz);
      const x1 = xOfHz(b.max_hz);
      ctx.fillStyle = bandFills[i % bandFills.length];
      ctx.fillRect(x0, padT, Math.max(0, x1 - x0), plotH);
      ctx.fillStyle = textMuted;
      ctx.font = "10px ui-sans-serif, system-ui, sans-serif";
      ctx.textAlign = "center";
      if (x1 - x0 > 52) {
        ctx.fillText(telemetryLabel(b.label), 0.5 * (x0 + x1), padT + 12);
      }
    });

    // Determine Y ceiling
    let maxVal = signal === "accel" ? 0.5 : 0.2;
    if (activeSpec) {
      for (let i = 1; i < activeSpec.amp_total.length; i++) {
        if (activeSpec.amp_total[i] > maxVal) maxVal = activeSpec.amp_total[i];
      }
      if (peakHold && holdRef.current.vals.length === activeSpec.amp_total.length) {
        for (let i = 1; i < holdRef.current.vals.length; i++) {
          if (holdRef.current.vals[i] > maxVal) maxVal = holdRef.current.vals[i];
        }
      }
    }
    const yMax = maxVal * 1.18;
    const yOfVal = (v: number) => padT + plotH - (Math.min(yMax, Math.max(0, v)) / yMax) * plotH;

    // Horizontal grid lines + Y labels
    ctx.strokeStyle = borderCol;
    ctx.lineWidth = 1;
    ctx.font = "10px ui-monospace, SFMono-Regular, Menlo, monospace";
    ctx.fillStyle = textMuted;
    ctx.textAlign = "right";
    const yTicks = 4;
    for (let t = 0; t <= yTicks; t++) {
      const val = (yMax * t) / yTicks;
      const y = yOfVal(val);
      ctx.beginPath();
      ctx.moveTo(padL, y);
      ctx.lineTo(padL + plotW, y);
      ctx.stroke();
      ctx.fillText(val >= 10 ? val.toFixed(1) : val.toFixed(2), padL - 6, y + 3);
    }

    // Vertical grid lines + X Hz ticks
    const stepHz = maxHz >= 40 ? 5 : 2.5;
    ctx.textAlign = "center";
    for (let hz = 0; hz <= maxHz + 0.01; hz += stepHz) {
      const x = xOfHz(hz);
      ctx.beginPath();
      ctx.moveTo(x, padT);
      ctx.lineTo(x, padT + plotH);
      ctx.stroke();
      ctx.fillText(`${Number.isInteger(hz) ? hz : hz.toFixed(1)}`, x, padT + plotH + 16);
    }
    ctx.textAlign = "right";
    ctx.fillText("Hz", padL + plotW, padT + plotH + 16);

    if (!activeSpec || freqs.length < 2) {
      ctx.fillStyle = textMuted;
      ctx.font = "12px ui-sans-serif, system-ui, sans-serif";
      ctx.textAlign = "center";
      ctx.fillText(
        !connected
          ? t("连接机器人后自动开始 100 Hz / 50 Hz 实时频谱诊断", "Connect Beni to start live 100 Hz / 50 Hz spectrum analysis")
          : activeChan
            ? imuDiagnosis(activeChan.diagnosis)
            : t("等待传感器批次…", "Waiting for sensor batches…"),
        padL + plotW * 0.5,
        padT + plotH * 0.54,
      );
      return;
    }

    const drawSeries = (vals: number[], stroke: string, width: number, fillAlpha = 0, dashed = false) => {
      if (vals.length < 2) return;
      ctx.save();
      ctx.beginPath();
      // Start at bin 1 (skip 0 Hz DC bin)
      for (let i = 1; i < vals.length && i < freqs.length; i++) {
        const x = xOfHz(freqs[i]);
        const y = yOfVal(vals[i]);
        if (i === 1) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      }
      ctx.strokeStyle = stroke;
      ctx.lineWidth = width;
      if (dashed) ctx.setLineDash([4, 4]);
      ctx.stroke();
      if (fillAlpha > 0) {
        const lastIdx = Math.min(vals.length, freqs.length) - 1;
        ctx.lineTo(xOfHz(freqs[lastIdx]), padT + plotH);
        ctx.lineTo(xOfHz(freqs[1]), padT + plotH);
        ctx.closePath();
        ctx.globalAlpha = fillAlpha;
        ctx.fillStyle = stroke;
        ctx.fill();
      }
      ctx.restore();
    };

    // Peak-hold envelope
    if (peakHold && holdRef.current.vals.length === activeSpec.amp_total.length) {
      drawSeries(holdRef.current.vals, isDark ? "rgba(244,122,82,0.45)" : "rgba(207,92,54,0.4)", 1.1, 0, true);
    }

    // Per-axis curves
    if (showAxes) {
      drawSeries(activeSpec.amp_x, "#ef4444", 1.2);
      drawSeries(activeSpec.amp_y, "#10b981", 1.2);
      drawSeries(activeSpec.amp_z, "#3b82f6", 1.2);
    }

    // Combined 3-axis RSS amplitude spectrum
    drawSeries(activeSpec.amp_total, isDark ? "#f59e0b" : "#d97706", 2.0, 0.12);

    // Annotate top 3 peaks directly on canvas
    const minAnnotAmp = signal === "accel" ? 0.06 : 0.025;
    const topPeaks = activeSpec.peaks.filter((p) => p.amplitude >= minAnnotAmp).slice(0, 3);
    ctx.font = "10px ui-monospace, SFMono-Regular, Menlo, monospace";
    topPeaks.forEach((pk, idx) => {
      const px = xOfHz(pk.freq_hz);
      const py = yOfVal(pk.amplitude);
      ctx.fillStyle = isDark ? "#fbbf24" : "#b45309";
      ctx.beginPath();
      ctx.arc(px, py, 3, 0, Math.PI * 2);
      ctx.fill();

      const label = `${pk.freq_hz.toFixed(1)}Hz(${pk.axis}) ${pk.amplitude.toFixed(2)}`;
      const alignRight = px > padL + plotW - 95;
      ctx.textAlign = alignRight ? "right" : "left";
      ctx.fillStyle = textMain;
      ctx.fillText(label, alignRight ? px - 5 : px + 5, Math.max(padT + 14 + idx * 12, py - 5));
    });
  }, [activeChan, activeSpec, channel, signal, showAxes, peakHold, connected]);

  const healthTone: "ok" | "warn" | "danger" | "neutral" = !connected || !activeChan
    ? "neutral"
    : activeChan.health === "smooth"
      ? "ok"
      : activeChan.health === "moderate"
        ? "warn"
        : activeChan.health === "high"
          ? "danger"
          : "neutral";

  const healthLabel = !connected
    ? t("离线", "Offline")
    : !activeChan
      ? t("等待", "Waiting")
      : activeChan.health === "smooth"
        ? t("平稳", "Stable")
        : activeChan.health === "moderate"
          ? t("轻微震动", "Mild vibration")
          : activeChan.health === "high"
            ? t("震动偏高", "Elevated vibration")
            : fmt("缓冲 {0}/{1}", "Buffer {0}/{1}", activeChan.buffered_samples, activeChan.fft_len);

  const bandMaxRef = signal === "accel" ? 1.5 : 0.6;

  return (
    <Sheet
      className="span-12"
      title={t("IMU 实时傅里叶变换（FFT）与震动诊断", "Live IMU spectrum (FFT) and vibration")}
      subtitle={
        activeChan
          ? fmt("{0} · 实测 {1} Hz（Nyquist {2} Hz · Δf {3} Hz · Hann 窗 N={4}）", "{0} · measured {1} Hz (Nyquist {2} Hz · Δf {3} Hz · Hann window N={4})", telemetryLabel(activeChan.label), activeChan.sample_rate_hz.toFixed(1), activeChan.nyquist_hz.toFixed(1), activeChan.freq_step_hz.toFixed(2), activeChan.fft_len)
          : t("守护进程端无损采集 100 Hz 机身 IMU / 50 Hz 云台 IMU，实时分析低频摆动、腿部共振与高频电机抖动", "The daemon captures the 100 Hz body IMU and 50 Hz gimbal IMU to analyze sway, leg resonance, and motor vibration.")
      }
      actions={
        <div className="row" style={{ gap: 8, flexWrap: "wrap" }}>
          <span className="hw-item text-sm muted">
            <StatusDot tone={healthTone} />
            {healthLabel}
          </span>
          <Segmented<ChannelId>
            compact
            ariaLabel={t("IMU 通道", "IMU channel")}
            value={channel}
            onChange={setChannel}
            options={[
              { value: "body", label: t("机身 100Hz", "Body 100 Hz") },
              { value: "gimbal", label: t("云台 50Hz", "Gimbal 50 Hz") },
            ]}
          />
          <Segmented<SignalId>
            compact
            ariaLabel={t("物理量", "Measurement")}
            value={signal}
            onChange={setSignal}
            options={[
              { value: "accel", label: t("加速度", "Acceleration") },
              { value: "gyro", label: t("角速度", "Angular velocity") },
            ]}
          />
        </div>
      }
    >
      {/* Health & Diagnosis Banner */}
      <div className={`notice ${healthTone === "ok" ? "ok" : ""}`} style={{ marginBottom: 12 }}>
        <div className="row between" style={{ width: "100%", gap: 12, flexWrap: "wrap" }}>
          <div>
            <strong>{activeChan ? imuDiagnosis(activeChan.diagnosis) : t("尚未连接机器人", "No robot connected")}</strong>
            {report && (
              <span className="muted text-sm" style={{ marginLeft: 10 }}>{t("累计批次 ", "Batches ")}{report.batch_count}{t(" · 批丢包 ", " · Lost batches ")}{report.batch_drop_count}
                {activeChan
                  ? fmt(" · 采样间隔中位 {0} ms / 最大 {1} ms", " · Sample interval: median {0} ms / max {1} ms", activeChan.dt_median_ms.toFixed(2), activeChan.dt_max_ms.toFixed(1))
                  : ""}
              </span>
            )}
            {err && (
              <span style={{ color: "var(--danger)", marginLeft: 10 }} className="text-sm">
                ({err})
              </span>
            )}
          </div>
          <div className="row" style={{ gap: 6 }}>
            <button
              type="button"
              className={`btn btn-sm ${showAxes ? "btn-subtle" : "btn-ghost"}`}
              onClick={() => setShowAxes((v) => !v)}
            >
              {showAxes ? t("三轴 X/Y/Z 已显", "Showing all three axes (X/Y/Z)") : t("仅看合成", "Magnitude only")}
            </button>
            <button
              type="button"
              className={`btn btn-sm ${peakHold ? "btn-subtle" : "btn-ghost"}`}
              onClick={() => setPeakHold((v) => !v)}
            >
              {peakHold ? t("峰值保持开", "Peak hold on") : t("峰值保持关", "Peak hold off")}
            </button>
            <button
              type="button"
              className="btn btn-sm btn-ghost"
              disabled={!connected}
              onClick={() => {
                holdRef.current = { key: "", vals: [] };
                void apiRequest("/api/imu/diagnostics/reset", { method: "POST", body: {} }).catch(() => {});
              }}
            >
              <Icon name="refresh" size={14} />{t("重置缓冲", "Reset buffer")}</button>
          </div>
        </div>
      </div>

      {/* Live FFT Spectrum Canvas */}
      <div
        style={{
          position: "relative",
          width: "100%",
          height: 230,
          borderRadius: 10,
          border: "1px solid var(--border)",
          background: "var(--surface-2, rgba(0,0,0,0.03))",
          overflow: "hidden",
        }}
      >
        <canvas ref={canvasRef} style={{ width: "100%", height: "100%", display: "block" }} />
        <div
          style={{
            position: "absolute",
            top: 8,
            right: 12,
            display: "flex",
            gap: 10,
            fontSize: 11,
            color: "var(--text-muted)",
            pointerEvents: "none",
          }}
        >
          <span style={{ color: "#f59e0b", fontWeight: 600 }}>{t("● 合成幅值 (", "● Magnitude (")}{activeSpec?.unit ?? "m/s²"})</span>
          {showAxes && (
            <>
              <span style={{ color: "#ef4444" }}>— X</span>
              <span style={{ color: "#10b981" }}>— Y</span>
              <span style={{ color: "#3b82f6" }}>— Z</span>
            </>
          )}
          {peakHold && <span style={{ opacity: 0.7 }}>{t("┄ 峰值保持", "┄ Peak hold")}</span>}
        </div>
      </div>

      {/* Band Energy & RMS Metrics */}
      {activeSpec && (
        <>
          <div className="sheet-divider" />
          <div
            className="kv-matrix kv-responsive"
            style={{ gridTemplateColumns: "repeat(4, minmax(0, 1fr))", marginBottom: 10 }}
          >
            <div className="kv-cell">
              <div className="kv-k">{t("三轴合成 RMS (", "Combined RMS (")}{activeSpec.unit})</div>
              <div className="kv-v mono">{activeSpec.rms_total.toFixed(3)}</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">{t("分轴 RMS (X / Y / Z)", "RMS by axis (X / Y / Z)")}</div>
              <div className="kv-v mono">
                {activeSpec.rms.map((v) => v.toFixed(2)).join(" / ")}
              </div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">{t("窗口峰峰值 (", "Peak-to-peak (")}{activeSpec.unit})</div>
              <div className="kv-v mono">{activeSpec.peak_to_peak.toFixed(3)}</div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">{t("波峰因数 (冲击 > 4.5)", "Crest factor (impact > 4.5)")}</div>
              <div
                className="kv-v mono"
                style={{ color: activeSpec.crest_factor > 4.5 ? "var(--warn)" : undefined }}
              >
                {activeSpec.crest_factor.toFixed(2)}
              </div>
            </div>
          </div>

          <div
            className="kv-matrix kv-responsive"
            style={{ gridTemplateColumns: "repeat(3, minmax(0, 1fr))", marginBottom: 10 }}
          >
            {activeSpec.bands.map((b) => {
              const pct = Math.min(100, (b.rms / bandMaxRef) * 100);
              return (
                <div className="kv-cell" key={b.label}>
                  <div className="row between" style={{ marginBottom: 4 }}>
                    <span className="kv-k">
                      {telemetryLabel(b.label)} ({b.min_hz}–{b.max_hz} Hz)
                    </span>
                    <span className="mono text-sm" style={{ fontWeight: 600 }}>
                      {b.rms.toFixed(3)} {activeSpec.unit}
                    </span>
                  </div>
                  <div
                    style={{
                      height: 6,
                      borderRadius: 99,
                      background: "var(--border)",
                      overflow: "hidden",
                    }}
                  >
                    <div
                      style={{
                        width: `${pct}%`,
                        height: "100%",
                        borderRadius: 99,
                        background: pct > 75 ? "var(--danger)" : pct > 40 ? "var(--warn)" : "var(--accent)",
                        transition: "width 180ms ease",
                      }}
                    />
                  </div>
                </div>
              );
            })}
          </div>

          {activeSpec.peaks.length > 0 && (
            <div className="field">
              <span className="field-label">{t("主震动峰 Top-", "Dominant peaks · Top ")}{activeSpec.peaks.length}{t("（抛物线子频点插值）", " (parabolic interpolation)")}</span>
              <div className="row" style={{ gap: 8, flexWrap: "wrap" }}>
                {activeSpec.peaks.map((pk, i) => (
                  <span
                    key={`${pk.freq_hz}-${i}`}
                    className="mono text-sm"
                    style={{
                      padding: "4px 10px",
                      borderRadius: 999,
                      border: "1px solid var(--border)",
                      background: "var(--surface-2, rgba(0,0,0,0.03))",
                    }}
                  >
                    #{i + 1} <strong>{pk.freq_hz.toFixed(2)} Hz</strong> · {pk.axis}{t("轴 · ", " axis · ")}{pk.amplitude.toFixed(3)}{" "}
                    {activeSpec.unit}
                  </span>
                ))}
              </div>
            </div>
          )}
        </>
      )}
    </Sheet>
  );
};
