import React, { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import {
  labelsMatch,
  openAudioInputStream,
  transportBadgeText,
  useAudioInputs,
  type AudioInputOption,
} from "../hooks/audioInput";
import type { HandsFreeVoiceState } from "../hooks/useHandsFreeVoice";
import { Icon, StatusDot } from "./ui";

function formatSampleRate(hz?: number): string {
  if (!hz || hz <= 0) return "";
  return hz >= 1000 ? `${(hz / 1000).toFixed(hz % 1000 === 0 ? 0 : 1)} kHz` : `${hz} Hz`;
}

/** Shorten verbose CoreAudio/Bluetooth labels for compact toolbar pills while preserving recognizability. */
function shortMicLabel(raw: string): string {
  const clean = raw.trim();
  if (!clean) return "选麦克风";
  return clean
    .replace(/-[0-9A-Fa-f]{4,8}$/, "") // e.g. "DJI Mic Mini 2-96B82D" -> "DJI Mic Mini 2"
    .replace(/\bVirtual\s+Microphone\b/i, "虚拟麦")
    .replace(/\bMicrophone\b/i, "麦克风")
    .trim();
}

/**
 * Self-explanatory microphone selector button + portal popover.
 * Always displays the active microphone name (with Bluetooth/Virtual cue) and dropdown chevron
 * so users immediately recognize it as the microphone switcher.
 */
export const MicPickerPopoverButton: React.FC<{
  handsFree: HandsFreeVoiceState;
  demoMode: boolean;
  notify: (msg: string) => void;
  variant?: "topbar" | "chip";
  compact?: boolean;
}> = ({ handsFree, demoMode, notify, variant = "topbar", compact = false }) => {
  const {
    devices,
    preference,
    active,
    defaultDevice,
    selectedDevice,
    bluetoothDevices,
    refreshing,
    refresh,
    select,
  } = useAudioInputs();
  const [open, setOpen] = useState(false);
  const [unlocking, setUnlocking] = useState(false);
  const [pos, setPos] = useState<{ top: number; left: number } | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const popoverRef = useRef<HTMLDivElement | null>(null);

  const updatePopoverPosition = useCallback(() => {
    const btn = triggerRef.current;
    if (!btn) return;
    const rect = btn.getBoundingClientRect();
    const popWidth = Math.min(316, window.innerWidth - 20);
    const preferredLeft = rect.right - popWidth;
    const left = Math.max(10, Math.min(preferredLeft, window.innerWidth - popWidth - 10));
    const top = Math.min(rect.bottom + 6, window.innerHeight - 120);
    setPos({ top, left });
  }, []);

  useLayoutEffect(() => {
    if (!open) return;
    updatePopoverPosition();
  }, [open, updatePopoverPosition, devices.length]);

  useEffect(() => {
    if (!open) return;
    void refresh();
    const onPointerDown = (e: PointerEvent) => {
      const target = e.target as Node;
      if (
        triggerRef.current?.contains(target) ||
        popoverRef.current?.contains(target)
      ) {
        return;
      }
      setOpen(false);
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    const onReflow = () => updatePopoverPosition();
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
  }, [open, refresh, updatePopoverPosition]);

  const effectiveLabel =
    handsFree.activeDeviceLabel ||
    active?.label ||
    selectedDevice?.label ||
    defaultDevice?.label ||
    "";
  const effectiveTransport =
    handsFree.activeDeviceTransport ||
    active?.transport ||
    selectedDevice?.transport ||
    defaultDevice?.transport ||
    "other";

  const virtualHijackingBluetooth =
    preference.mode === "auto" &&
    defaultDevice?.transport === "virtual" &&
    bluetoothDevices.length > 0;

  const pinnedOffline =
    preference.mode === "pinned" && Boolean(preference.label) && !selectedDevice;

  const displayShortName = effectiveLabel ? shortMicLabel(effectiveLabel) : "选麦克风";

  const handleSelect = (opt: AudioInputOption | "auto") => {
    select(opt);
    setOpen(false);
    if (!handsFree.enabled) {
      if (opt === "auto") {
        notify(
          defaultDevice
            ? `收音麦克风已设为跟随系统默认（${defaultDevice.label}）`
            : "收音麦克风已设为跟随系统默认",
        );
      } else {
        notify(`已选择收音麦克风：${opt.label}（${transportBadgeText(opt.transport)}）`);
      }
    }
  };

  const handleUnlockScan = async () => {
    setUnlocking(true);
    try {
      const opened = await openAudioInputStream({ ignorePreference: true });
      opened.stream.getTracks().forEach((t) => t.stop());
      await refresh();
    } catch (e) {
      notify(`无法扫描麦克风设备: ${(e as Error).message}`);
    } finally {
      setUnlocking(false);
    }
  };

  const titleText = virtualHijackingBluetooth
    ? `切换收音麦克风 · 提示：系统默认当前为虚拟麦「${defaultDevice?.label}」，点击可一键切至蓝牙麦「${bluetoothDevices[0].label}」`
    : effectiveLabel
      ? `点击切换收音麦克风（当前：${effectiveLabel} · ${transportBadgeText(effectiveTransport)}）`
      : "点击选择收音麦克风（支持蓝牙 / USB / 内置麦）";

  const btnClass =
    variant === "chip"
      ? `voice-chip mic-voice-chip ${open ? "open" : ""} ${
          effectiveTransport === "bluetooth" ? "is-bt" : ""
        } ${virtualHijackingBluetooth || pinnedOffline ? "has-alert" : ""}`
      : `hf-mic-pill ${open ? "open" : ""} ${
          effectiveTransport === "bluetooth" ? "is-bt" : ""
        } ${virtualHijackingBluetooth || pinnedOffline ? "has-alert" : ""}`;

  const popoverNode =
    open && pos
      ? createPortal(
          <div
            ref={popoverRef}
            className="hf-mic-popover"
            role="menu"
            aria-label="选择收音麦克风"
            style={{ top: pos.top, left: pos.left }}
          >
            <div className="hf-mic-pop-head">
              <div className="hf-mic-pop-title">
                <Icon name="mic" size={13} />
                <span>选择收音麦克风</span>
              </div>
              <button
                type="button"
                className="hf-mic-refresh"
                disabled={refreshing}
                onClick={() => void refresh()}
                title="刷新蓝牙与外接麦克风列表"
                aria-label="刷新麦克风列表"
              >
                <Icon name="refresh" size={12} />
              </button>
            </div>

            {handsFree.enabled && handsFree.activeDeviceLabel && (
              <div className="hf-mic-live-strip">
                <StatusDot tone={effectiveTransport === "virtual" ? "warn" : "ok"} />
                <span className="hf-mic-live-name" title={handsFree.activeDeviceLabel}>
                  收音中：{handsFree.activeDeviceLabel}
                </span>
                <span className="hf-meter" aria-hidden="true">
                  <span
                    className="hf-meter-fill"
                    style={{ width: `${Math.max(10, Math.round(handsFree.level * 100))}%` }}
                  />
                </span>
              </div>
            )}

            {virtualHijackingBluetooth && (
              <div className="hf-mic-hint warn">
                <div className="hf-mic-hint-text">
                  系统默认输入当前为虚拟麦「{defaultDevice?.label}」，未自动切到蓝牙麦。
                </div>
                <button
                  type="button"
                  className="btn btn-sm btn-primary"
                  onClick={() => handleSelect(bluetoothDevices[0])}
                >
                  <Icon name="bluetooth" size={11} />
                  切到 {bluetoothDevices[0].label}
                </button>
              </div>
            )}

            {pinnedOffline && (
              <div className="hf-mic-hint warn">
                <div className="hf-mic-hint-text">
                  已固定「{preference.label}」（当前离线），重新连接蓝牙后将自动切回。
                </div>
              </div>
            )}

            <div className="hf-mic-list">
              <button
                type="button"
                role="menuitemradio"
                aria-checked={preference.mode === "auto"}
                className={`hf-mic-item ${preference.mode === "auto" ? "selected" : ""}`}
                onClick={() => handleSelect("auto")}
              >
                <span className="hf-mic-check">
                  {preference.mode === "auto" ? <Icon name="check" size={12} /> : null}
                </span>
                <span className="hf-mic-item-main">
                  <span className="hf-mic-item-name">跟随系统默认</span>
                  <span className="hf-mic-item-sub">
                    {defaultDevice
                      ? `当前默认：${defaultDevice.label}（${transportBadgeText(defaultDevice.transport)}）`
                      : "自动跟随 macOS / 系统默认输入切换"}
                  </span>
                </span>
              </button>

              {devices.map((dev) => {
                const isSelected =
                  preference.mode === "pinned" &&
                  ((Boolean(preference.uid) && preference.uid === dev.uid) ||
                    (Boolean(preference.deviceId) && preference.deviceId === dev.deviceId) ||
                    labelsMatch(preference.label, dev.label));
                const isLive =
                  handsFree.enabled && labelsMatch(handsFree.activeDeviceLabel, dev.label);
                const rateText = formatSampleRate(dev.sampleRate);
                return (
                  <button
                    key={dev.key}
                    type="button"
                    role="menuitemradio"
                    aria-checked={isSelected}
                    className={`hf-mic-item ${isSelected ? "selected" : ""}`}
                    onClick={() => handleSelect(dev)}
                  >
                    <span className="hf-mic-check">
                      {isSelected ? <Icon name="check" size={12} /> : null}
                    </span>
                    <span className="hf-mic-item-main">
                      <span className="hf-mic-item-row">
                        <span className="hf-mic-item-name">{dev.label}</span>
                        <span className={`mic-badge t-${dev.transport}`}>
                          {transportBadgeText(dev.transport)}
                        </span>
                      </span>
                      <span className="hf-mic-item-sub">
                        {[
                          dev.isDefault ? "系统默认" : "",
                          isLive ? "收音中" : "",
                          rateText,
                        ]
                          .filter(Boolean)
                          .join(" · ") || "点击固定为此收音设备"}
                      </span>
                    </span>
                  </button>
                );
              })}

              {devices.length === 0 && (
                <div className="hf-mic-empty">
                  <div className="text-xs muted">暂未读取到设备名称（浏览器需先授权麦克风）</div>
                  <button
                    type="button"
                    className="btn btn-sm btn-subtle"
                    disabled={unlocking}
                    onClick={() => void handleUnlockScan()}
                  >
                    {unlocking ? "扫描中…" : "授权并扫描麦克风"}
                  </button>
                </div>
              )}
            </div>
          </div>,
          document.body,
        )
      : null;

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        className={btnClass}
        disabled={demoMode}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={`选择收音麦克风，当前：${effectiveLabel || "系统默认"}`}
        title={titleText}
        onClick={() => setOpen((v) => !v)}
      >
        <Icon name="mic" size={compact ? 11 : 12} />
        {effectiveTransport === "bluetooth" && (
          <span className="hf-mic-bt-tag">蓝牙</span>
        )}
        <span className="hf-mic-label">{displayShortName}</span>
        {(virtualHijackingBluetooth || pinnedOffline) && (
          <span className="hf-mic-inline-dot" aria-hidden="true" />
        )}
        <Icon name="chevronDown" size={compact ? 11 : 12} />
      </button>
      {popoverNode}
    </>
  );
};

/**
 * Settings -> Voice & Wake microphone selector card.
 */
export const MicDeviceSettingsCard: React.FC<{
  demoMode: boolean;
  notify: (msg: string) => void;
}> = ({ demoMode, notify }) => {
  const {
    devices,
    preference,
    active,
    defaultDevice,
    selectedDevice,
    bluetoothDevices,
    refreshing,
    refresh,
    select,
  } = useAudioInputs();
  const [unlocking, setUnlocking] = useState(false);

  const selectedValue =
    preference.mode === "auto"
      ? "__auto__"
      : selectedDevice?.key ?? (preference.label ? `__offline__:${preference.label}` : "__auto__");

  const activeLabel = active?.label || selectedDevice?.label || defaultDevice?.label || "系统默认";
  const activeTransport =
    active?.transport || selectedDevice?.transport || defaultDevice?.transport || "other";

  const virtualHijackingBluetooth =
    preference.mode === "auto" &&
    defaultDevice?.transport === "virtual" &&
    bluetoothDevices.length > 0;

  const pinnedOffline =
    preference.mode === "pinned" && Boolean(preference.label) && !selectedDevice;

  const handleChange = (val: string) => {
    if (val === "__auto__") {
      select("auto");
      notify(
        defaultDevice
          ? `收音麦克风已设为跟随系统默认（${defaultDevice.label}）`
          : "收音麦克风已设为跟随系统默认",
      );
      return;
    }
    const found = devices.find((d) => d.key === val);
    if (found) {
      select(found);
      notify(`已选择收音麦克风：${found.label}（${transportBadgeText(found.transport)}）`);
    }
  };

  const handleUnlockScan = async () => {
    setUnlocking(true);
    try {
      const opened = await openAudioInputStream({ ignorePreference: true });
      opened.stream.getTracks().forEach((t) => t.stop());
      await refresh();
    } catch (e) {
      notify(`无法扫描麦克风设备: ${(e as Error).message}`);
    } finally {
      setUnlocking(false);
    }
  };

  return (
    <div className="enroll-box">
      <div className="row between" style={{ gap: 10, flexWrap: "wrap" }}>
        <div style={{ minWidth: 0 }}>
          <div className="enroll-title">
            <StatusDot
              tone={
                pinnedOffline || virtualHijackingBluetooth
                  ? "warn"
                  : active
                    ? "ok"
                    : "neutral"
              }
            />
            收音麦克风
            <span className={`mic-badge t-${activeTransport}`}>
              {transportBadgeText(activeTransport)}
            </span>
            <span className="text-xs muted mono">{activeLabel}</span>
          </div>
          <div className="text-sm muted">
            支持蓝牙 / USB 麦克风热插拔自动切换；若系统装有虚拟声卡（如 PICO 虚拟麦），可直接固定你的蓝牙麦克风。
          </div>
        </div>
        <button
          type="button"
          className="btn btn-sm btn-subtle"
          disabled={refreshing || demoMode}
          onClick={() => void refresh()}
        >
          <Icon name="refresh" size={12} />
          {refreshing ? "扫描中…" : "刷新设备"}
        </button>
      </div>

      <div className="mic-settings-row">
        <select
          aria-label="选择收音麦克风"
          disabled={demoMode}
          value={selectedValue}
          onChange={(e) => handleChange(e.target.value)}
        >
          <option value="__auto__">
            跟随系统默认
            {defaultDevice
              ? `（${defaultDevice.label} · ${transportBadgeText(defaultDevice.transport)}）`
              : ""}
          </option>
          {pinnedOffline && preference.label && (
            <option value={`__offline__:${preference.label}`}>
              {preference.label}（已固定 · 当前离线）
            </option>
          )}
          {devices.map((dev) => {
            const rate = formatSampleRate(dev.sampleRate);
            const meta = [
              transportBadgeText(dev.transport),
              dev.isDefault ? "系统默认" : "",
              rate,
            ]
              .filter(Boolean)
              .join(" · ");
            return (
              <option key={dev.key} value={dev.key}>
                {dev.label}（{meta}）
              </option>
            );
          })}
        </select>

        {devices.length === 0 && (
          <button
            type="button"
            className="btn btn-sm btn-subtle"
            disabled={unlocking || demoMode}
            onClick={() => void handleUnlockScan()}
          >
            {unlocking ? "授权中…" : "授权扫描设备"}
          </button>
        )}
      </div>

      {virtualHijackingBluetooth && (
        <div className="hf-mic-hint warn" style={{ marginTop: 8 }}>
          <div className="hf-mic-hint-text">
            当前系统默认输入为虚拟设备「{defaultDevice?.label}」，检测到已连接的蓝牙麦克风「
            {bluetoothDevices[0].label}」。
          </div>
          <button
            type="button"
            className="btn btn-sm btn-primary"
            onClick={() => handleChange(bluetoothDevices[0].key)}
          >
            <Icon name="bluetooth" size={11} />
            一键固定蓝牙麦
          </button>
        </div>
      )}

      {!virtualHijackingBluetooth &&
        bluetoothDevices.length > 0 &&
        activeTransport !== "bluetooth" && (
          <div className="row" style={{ gap: 6, marginTop: 8, flexWrap: "wrap" }}>
            {bluetoothDevices.map((bt) => (
              <button
                key={bt.key}
                type="button"
                className="btn btn-sm btn-subtle"
                onClick={() => handleChange(bt.key)}
              >
                <Icon name="bluetooth" size={11} />
                切换至蓝牙麦：{bt.label}
              </button>
            ))}
          </div>
        )}
    </div>
  );
};
