import { t, fmt } from "../i18n";
import { useCallback, useEffect, useState } from "react";
import type { AudioInputTransport, NativeAudioInputDevice } from "../platformBridge";

export interface AudioInputOption {
  /** Stable identifier (`uid` on native macOS/iOS, else Web `deviceId` or `label:<name>`). */
  key: string;
  /** Browser MediaDeviceInfo.deviceId (may be empty prior to mic permission grant in WebKit). */
  deviceId: string;
  /** OS hardware UID (CoreAudio DeviceUID / AVAudioSession port UID) when available. */
  uid: string;
  /** Human-readable display name (e.g. "DJI Mic Mini 2-96B82D", "MacBook Pro Microphone"). */
  label: string;
  /** Normalized hardware transport category for badges and virtual-driver hints. */
  transport: AudioInputTransport;
  /** Nominal input sample rate in Hz when reported by native audio HAL. */
  sampleRate?: number;
  /** True when the OS or browser reports this device as the active system default input. */
  isDefault: boolean;
}

export interface AudioInputPreference {
  mode: "auto" | "pinned";
  uid?: string;
  deviceId?: string;
  label?: string;
}

export interface ActiveAudioInputInfo {
  label: string;
  deviceId: string;
  transport: AudioInputTransport;
}

export interface OpenAudioStreamOptions {
  echoCancellation?: boolean;
  noiseSuppression?: boolean;
  autoGainControl?: boolean;
  channelCount?: number;
  ignorePreference?: boolean;
}

export interface OpenedAudioStream {
  stream: MediaStream;
  track: MediaStreamTrack;
  label: string;
  deviceId: string;
  transport: AudioInputTransport;
  usedFallback: boolean;
  fallbackReason?: string;
}

export type AudioInputChangeReason = "preference" | "devices" | "native" | "active";

const PREF_STORAGE_KEY = "ohmybeni.audio_input.pref.v1";

export function normalizeAudioLabel(label: string): string {
  return label
    .replace(/^(Default|Communications|默认|通信)\s*[-–—:]\s*/i, "")
    .trim();
}

export function labelsMatch(a?: string | null, b?: string | null): boolean {
  if (!a || !b) return false;
  const na = normalizeAudioLabel(a).toLowerCase();
  const nb = normalizeAudioLabel(b).toLowerCase();
  return na.length > 0 && na === nb;
}

export function inferAudioTransport(label: string, uid = ""): AudioInputTransport {
  const s = `${label} ${uid}`.toLowerCase();
  if (
    /virtual|blackhole|pico\s*virtual|loopback|soundflower|vb-cable|zoomaudio|teams\s*audio|krisp|obs|ndi/.test(s)
  ) {
    return "virtual";
  }
  if (
    /bluetooth|airpods|dji\s*mic|wh-1000|wf-1000|bose|jabra|buds|hands-free|hfp|earbuds|shokz|beats|sony|蓝牙|无线麦/.test(
      s,
    ) ||
    /:input$/i.test(uid)
  ) {
    return "bluetooth";
  }
  if (/iphone|ipad|continuity|ccwd|ccwl/.test(s)) {
    return "continuity";
  }
  if (/headset|earphone|耳机/.test(s)) {
    return "headset";
  }
  if (/usb|yeti|shure|rode|scarlett|focusrite|fifine|hyperx|elgato|at2020|audio-technica|webcam|c920/.test(s)) {
    return "usb";
  }
  if (/macbook|built-?in|internal|内置|imac|mac\s*(mini|studio|pro)\s*mic/.test(s)) {
    return "built-in";
  }
  return "other";
}

export function transportBadgeText(transport: AudioInputTransport): string {
  switch (transport) {
    case "bluetooth":
      return t("蓝牙", "Bluetooth");
    case "built-in":
      return t("内置", "Built-in");
    case "usb":
      return "USB";
    case "continuity":
      return "iPhone";
    case "virtual":
      return t("虚拟", "Virtual");
    case "headset":
      return t("耳机", "Headset");
    default:
      return t("外接", "External");
  }
}

function readInitialPreference(): AudioInputPreference {
  if (typeof window === "undefined") return { mode: "auto" };
  const nativePref = window.__OHMYBENI_NATIVE__?.preferredMic;
  if (nativePref && (nativePref.uid || nativePref.label)) {
    return {
      mode: "pinned",
      uid: nativePref.uid || undefined,
      label: nativePref.label || undefined,
    };
  }
  try {
    const raw = window.localStorage.getItem(PREF_STORAGE_KEY);
    if (raw) {
      const parsed = JSON.parse(raw) as Partial<AudioInputPreference>;
      if (parsed.mode === "pinned" && (parsed.uid || parsed.deviceId || parsed.label)) {
        return {
          mode: "pinned",
          uid: parsed.uid || undefined,
          deviceId: parsed.deviceId || undefined,
          label: parsed.label || undefined,
        };
      }
    }
  } catch {
    // ignore corrupt storage
  }
  return { mode: "auto" };
}

function persistPreference(pref: AudioInputPreference): void {
  try {
    if (pref.mode === "auto") {
      window.localStorage.removeItem(PREF_STORAGE_KEY);
    } else {
      window.localStorage.setItem(PREF_STORAGE_KEY, JSON.stringify(pref));
    }
  } catch {
    // ignore storage errors
  }
  try {
    const native = window.__OHMYBENI_NATIVE__;
    if (native?.setPreferredMic) {
      native.setPreferredMic(
        pref.mode === "pinned" ? { uid: pref.uid ?? "", label: pref.label ?? "" } : null,
      );
    }
  } catch {
    // ignore bridge errors
  }
}

function getNativeInputs(): NativeAudioInputDevice[] {
  if (typeof window === "undefined") return [];
  const raw = window.__OHMYBENI_NATIVE__?.audioInputs;
  return Array.isArray(raw) ? raw : [];
}

function mergeAudioInputs(
  nativeList: NativeAudioInputDevice[],
  webList: MediaDeviceInfo[],
): AudioInputOption[] {
  const webInputs = webList.filter((d) => d.kind === "audioinput");

  // Chrome/Edge expose synthetic "default" / "communications" entries whose label names the real default.
  let webDefaultLabel = "";
  for (const d of webInputs) {
    if (d.deviceId === "default" && d.label) {
      webDefaultLabel = normalizeAudioLabel(d.label);
      break;
    }
  }

  const realWebInputs = webInputs.filter(
    (d) =>
      d.deviceId !== "default" &&
      d.deviceId !== "communications" &&
      (Boolean(d.label) || Boolean(d.deviceId)),
  );

  const usedWebIdx = new Set<number>();
  const out: AudioInputOption[] = [];

  for (const n of nativeList) {
    let matchedDeviceId = "";
    for (let i = 0; i < realWebInputs.length; i++) {
      if (usedWebIdx.has(i)) continue;
      if (labelsMatch(realWebInputs[i].label, n.name)) {
        matchedDeviceId = realWebInputs[i].deviceId;
        usedWebIdx.add(i);
        break;
      }
    }
    out.push({
      key: n.uid || matchedDeviceId || `label:${n.name}`,
      deviceId: matchedDeviceId,
      uid: n.uid,
      label: n.name,
      transport: n.transport || inferAudioTransport(n.name, n.uid),
      sampleRate: n.sampleRate > 0 ? n.sampleRate : undefined,
      isDefault: Boolean(n.isDefault),
    });
  }

  for (let i = 0; i < realWebInputs.length; i++) {
    if (usedWebIdx.has(i)) continue;
    const w = realWebInputs[i];
    const cleanLabel = normalizeAudioLabel(w.label);
    if (!cleanLabel) continue;
    const dup = out.find((x) => labelsMatch(x.label, cleanLabel));
    if (dup) {
      if (!dup.deviceId && w.deviceId) dup.deviceId = w.deviceId;
      continue;
    }
    out.push({
      key: w.deviceId || `label:${cleanLabel}`,
      deviceId: w.deviceId,
      uid: "",
      label: cleanLabel,
      transport: inferAudioTransport(cleanLabel),
      isDefault: webDefaultLabel ? labelsMatch(cleanLabel, webDefaultLabel) : out.length === 0 && i === 0,
    });
  }

  // If browser only returned a single default entry (e.g. before labels unlocked or minimal browser)
  if (out.length === 0 && webDefaultLabel) {
    out.push({
      key: "default",
      deviceId: "default",
      uid: "",
      label: webDefaultLabel,
      transport: inferAudioTransport(webDefaultLabel),
      isDefault: true,
    });
  }

  return out;
}

// Module-level shared store
let cachedDevices: AudioInputOption[] = mergeAudioInputs(getNativeInputs(), []);
let currentPref: AudioInputPreference = readInitialPreference();
let currentActive: ActiveAudioInputInfo | null = null;
let listenersBound = false;
let refreshInFlight: Promise<AudioInputOption[]> | null = null;

type StateListener = (reason: AudioInputChangeReason) => void;
const listeners = new Set<StateListener>();

function emitChange(reason: AudioInputChangeReason): void {
  for (const fn of listeners) {
    try {
      fn(reason);
    } catch {
      // isolate subscriber errors
    }
  }
}

export async function refreshAudioInputs(reason: AudioInputChangeReason = "devices"): Promise<AudioInputOption[]> {
  if (refreshInFlight) return refreshInFlight;
  const run = (async () => {
    let webList: MediaDeviceInfo[] = [];
    if (typeof navigator !== "undefined" && navigator.mediaDevices?.enumerateDevices) {
      try {
        webList = await navigator.mediaDevices.enumerateDevices();
      } catch {
        webList = [];
      }
    }
    const merged = mergeAudioInputs(getNativeInputs(), webList);
    const prevSig = JSON.stringify(cachedDevices);
    const nextSig = JSON.stringify(merged);
    cachedDevices = merged;
    if (prevSig !== nextSig || reason === "native") {
      emitChange(reason);
    }
    return merged;
  })();
  refreshInFlight = run;
  try {
    return await run;
  } finally {
    if (refreshInFlight === run) refreshInFlight = null;
  }
}

function ensureGlobalListeners(): void {
  if (listenersBound || typeof window === "undefined") return;
  listenersBound = true;

  // Re-sync native persisted pref if Swift injected it after module evaluation
  const nativePref = window.__OHMYBENI_NATIVE__?.preferredMic;
  if (nativePref && (nativePref.uid || nativePref.label) && currentPref.mode === "auto") {
    currentPref = {
      mode: "pinned",
      uid: nativePref.uid || undefined,
      label: nativePref.label || undefined,
    };
  }

  if (navigator.mediaDevices?.addEventListener) {
    navigator.mediaDevices.addEventListener("devicechange", () => {
      window.__OHMYBENI_NATIVE__?.refreshAudioInputs?.();
      void refreshAudioInputs("devices");
    });
  }

  window.addEventListener("ohmybeni:audio-inputs", () => {
    void refreshAudioInputs("native");
  });

  void refreshAudioInputs("devices");
}

export function getAudioInputSnapshot(): {
  devices: AudioInputOption[];
  preference: AudioInputPreference;
  active: ActiveAudioInputInfo | null;
} {
  ensureGlobalListeners();
  return {
    devices: cachedDevices,
    preference: currentPref,
    active: currentActive,
  };
}

export function subscribeAudioInputChanges(listener: StateListener): () => void {
  ensureGlobalListeners();
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function setActiveAudioInput(info: ActiveAudioInputInfo | null): void {
  const prev = currentActive;
  if (
    prev?.label === info?.label &&
    prev?.deviceId === info?.deviceId &&
    prev?.transport === info?.transport
  ) {
    return;
  }
  currentActive = info;
  emitChange("active");
}

export function selectAudioInput(option: AudioInputOption | "auto"): void {
  ensureGlobalListeners();
  if (option === "auto") {
    currentPref = { mode: "auto" };
  } else {
    currentPref = {
      mode: "pinned",
      uid: option.uid || undefined,
      deviceId: option.deviceId || undefined,
      label: option.label,
    };
  }
  persistPreference(currentPref);
  emitChange("preference");
}

export function matchAudioOption(
  devices: AudioInputOption[],
  pref: AudioInputPreference,
): AudioInputOption | null {
  if (pref.mode !== "pinned") return null;
  if (pref.uid) {
    const byUid = devices.find((d) => d.uid && d.uid === pref.uid);
    if (byUid) return byUid;
  }
  if (pref.deviceId) {
    const byId = devices.find((d) => d.deviceId && d.deviceId === pref.deviceId);
    if (byId) return byId;
  }
  if (pref.label) {
    const byLabel = devices.find((d) => labelsMatch(d.label, pref.label));
    if (byLabel) return byLabel;
  }
  return null;
}

export function resolveTargetAudioInput(
  devices: AudioInputOption[],
  pref: AudioInputPreference,
): { target: AudioInputOption | null; pinnedMissing: boolean; forceExact: boolean } {
  const osDefault = devices.find((d) => d.isDefault) ?? null;
  if (pref.mode === "pinned") {
    const matched = matchAudioOption(devices, pref);
    if (matched) {
      return { target: matched, pinnedMissing: false, forceExact: true };
    }
    return { target: osDefault, pinnedMissing: true, forceExact: false };
  }
  const platform = typeof window !== "undefined" ? window.__OHMYBENI_NATIVE__?.platform : undefined;
  // On macOS WKWebView, explicitly pin to CoreAudio's true default input so WebKit never stays
  // stuck on a stale Built-in Microphone when a Bluetooth mic becomes system default.
  const forceExact = platform === "macos" && Boolean(osDefault);
  return { target: osDefault, pinnedMissing: false, forceExact };
}

function buildAudioConstraint(
  opts: OpenAudioStreamOptions,
  deviceIdConstraint?: ConstrainDOMString,
  omitChannelCount = false,
): MediaTrackConstraints {
  const c: MediaTrackConstraints = {};
  if (typeof opts.echoCancellation === "boolean") c.echoCancellation = opts.echoCancellation;
  if (typeof opts.noiseSuppression === "boolean") c.noiseSuppression = opts.noiseSuppression;
  if (typeof opts.autoGainControl === "boolean") c.autoGainControl = opts.autoGainControl;
  if (!omitChannelCount && typeof opts.channelCount === "number") c.channelCount = opts.channelCount;
  if (deviceIdConstraint !== undefined) c.deviceId = deviceIdConstraint;
  return c;
}

async function openWithDeviceCascade(
  targetDeviceId: string,
  opts: OpenAudioStreamOptions,
): Promise<{ stream: MediaStream; usedFallback: boolean }> {
  const attempts: Array<{ audio: MediaTrackConstraints | boolean; fallback: boolean }> = [];
  if (targetDeviceId) {
    attempts.push({ audio: buildAudioConstraint(opts, { exact: targetDeviceId }, false), fallback: false });
    if (typeof opts.channelCount === "number") {
      attempts.push({ audio: buildAudioConstraint(opts, { exact: targetDeviceId }, true), fallback: false });
    }
    attempts.push({ audio: buildAudioConstraint(opts, { ideal: targetDeviceId }, true), fallback: false });
  }
  const baseWithCh = buildAudioConstraint(opts, undefined, false);
  const baseNoCh = buildAudioConstraint(opts, undefined, true);
  attempts.push({
    audio: Object.keys(baseWithCh).length > 0 ? baseWithCh : true,
    fallback: Boolean(targetDeviceId),
  });
  if (typeof opts.channelCount === "number") {
    attempts.push({
      audio: Object.keys(baseNoCh).length > 0 ? baseNoCh : true,
      fallback: Boolean(targetDeviceId),
    });
  }
  attempts.push({ audio: true, fallback: Boolean(targetDeviceId) });

  let lastErr: unknown;
  for (const step of attempts) {
    try {
      const stream = await navigator.mediaDevices.getUserMedia({ audio: step.audio });
      return { stream, usedFallback: step.fallback };
    } catch (err) {
      lastErr = err;
      const name = (err as { name?: string })?.name ?? "";
      // Permission denied is fatal — don't retry and trigger repeated prompts.
      if (name === "NotAllowedError" || name === "PermissionDeniedError" || name === "SecurityError") {
        throw err;
      }
    }
  }
  throw lastErr ?? new Error(t("无法打开麦克风", "Could not open microphone"));
}

/**
 * Open a microphone MediaStream honoring the user's pinned microphone or macOS CoreAudio's true
 * system default input (automatically unlocking WebKit hidden device labels on first capture and
 * cascading Bluetooth HFP-compatible constraints).
 */
export async function openAudioInputStream(
  opts: OpenAudioStreamOptions = {},
): Promise<OpenedAudioStream> {
  ensureGlobalListeners();
  if (!navigator.mediaDevices?.getUserMedia) {
    throw new Error(t("当前浏览器或环境不支持麦克风音频采集", "This browser or environment does not support microphone capture"));
  }

  let devices = await refreshAudioInputs("devices");
  const pref = opts.ignorePreference ? { mode: "auto" as const } : currentPref;
  let { target, pinnedMissing, forceExact } = resolveTargetAudioInput(devices, pref);

  const desiredLabel = target?.label || (pref.mode === "pinned" ? pref.label || "" : "");
  let targetDeviceId = target?.deviceId || (pref.mode === "pinned" ? pref.deviceId || "" : "");

  // In fresh WKWebView origins (including ephemeral ports), enumerateDevices() hides deviceId/label
  // until the first getUserMedia grant. Prime once, unlock labels, and switch if needed!
  let primeStream: MediaStream | null = null;
  if (desiredLabel && !targetDeviceId && (forceExact || pref.mode === "pinned")) {
    const base = buildAudioConstraint(opts, undefined, false);
    try {
      primeStream = await navigator.mediaDevices.getUserMedia({
        audio: Object.keys(base).length > 0 ? base : true,
      });
    } catch {
      primeStream = await navigator.mediaDevices.getUserMedia({ audio: true });
    }
    const primeTrack = primeStream.getAudioTracks()[0];
    devices = await refreshAudioInputs("devices");
    const resolved = resolveTargetAudioInput(devices, pref);
    target = resolved.target;
    pinnedMissing = resolved.pinnedMissing;
    forceExact = resolved.forceExact;
    targetDeviceId = target?.deviceId || "";

    if (primeTrack && labelsMatch(primeTrack.label, desiredLabel)) {
      const cleanLabel = normalizeAudioLabel(primeTrack.label) || desiredLabel;
      const transport = target?.transport ?? inferAudioTransport(cleanLabel, target?.uid);
      const settings = primeTrack.getSettings?.() ?? {};
      const actualId = settings.deviceId || targetDeviceId || "";
      setActiveAudioInput({ label: cleanLabel, deviceId: actualId, transport });
      return {
        stream: primeStream,
        track: primeTrack,
        label: cleanLabel,
        deviceId: actualId,
        transport,
        usedFallback: false,
      };
    }

    if (targetDeviceId) {
      primeStream.getTracks().forEach((t) => t.stop());
      primeStream = null;
    }
  }

  let stream: MediaStream;
  let usedFallback = pinnedMissing;
  if (primeStream) {
    stream = primeStream;
  } else {
    const opened = await openWithDeviceCascade(forceExact || pref.mode === "pinned" ? targetDeviceId : "", opts);
    stream = opened.stream;
    usedFallback = usedFallback || opened.usedFallback;
  }

  const track = stream.getAudioTracks()[0];
  if (!track) {
    stream.getTracks().forEach((t) => t.stop());
    throw new Error(t("未获取到有效麦克风音轨", "No usable microphone audio track"));
  }

  // Refresh devices now that permission is definitely granted so UI shows full names immediately.
  const latestDevices = await refreshAudioInputs("devices");
  const settings = track.getSettings?.() ?? {};
  const actualId = settings.deviceId || targetDeviceId || "";
  const matchedOption =
    latestDevices.find((d) => actualId && d.deviceId === actualId) ??
    latestDevices.find((d) => labelsMatch(d.label, track.label)) ??
    target;

  const cleanLabel = normalizeAudioLabel(track.label) || matchedOption?.label || t("系统默认麦克风", "System default microphone");
  const transport = matchedOption?.transport ?? inferAudioTransport(cleanLabel, matchedOption?.uid);

  setActiveAudioInput({ label: cleanLabel, deviceId: actualId, transport });

  let fallbackReason: string | undefined;
  if (pinnedMissing && pref.label) {
    fallbackReason = fmt("未检测到已选麦克风「{0}」，已临时回退至「{1}」", "Selected microphone {0} is unavailable. Temporarily using {1}.", pref.label, cleanLabel);
  } else if (usedFallback && desiredLabel && !labelsMatch(cleanLabel, desiredLabel)) {
    fallbackReason = fmt("无法独占打开「{0}」，已回退至「{1}」", "Could not open {0} exclusively. Using {1}.", desiredLabel, cleanLabel);
  }

  return {
    stream,
    track,
    label: cleanLabel,
    deviceId: actualId,
    transport,
    usedFallback,
    fallbackReason,
  };
}

/** React hook subscribing to live OS + browser microphone inventory, preference, and active mic. */
export function useAudioInputs() {
  const [state, setState] = useState(getAudioInputSnapshot);
  const [refreshing, setRefreshing] = useState(false);

  useEffect(() => {
    setState(getAudioInputSnapshot());
    return subscribeAudioInputChanges(() => {
      setState(getAudioInputSnapshot());
    });
  }, []);

  const refresh = useCallback(async () => {
    setRefreshing(true);
    try {
      window.__OHMYBENI_NATIVE__?.refreshAudioInputs?.();
      await refreshAudioInputs("devices");
      setState(getAudioInputSnapshot());
    } finally {
      setRefreshing(false);
    }
  }, []);

  const select = useCallback((option: AudioInputOption | "auto") => {
    selectAudioInput(option);
  }, []);

  const defaultDevice = state.devices.find((d) => d.isDefault) ?? null;
  const selectedDevice =
    state.preference.mode === "pinned" ? matchAudioOption(state.devices, state.preference) : null;
  const bluetoothDevices = state.devices.filter((d) => d.transport === "bluetooth");

  return {
    devices: state.devices,
    preference: state.preference,
    active: state.active,
    defaultDevice,
    selectedDevice,
    bluetoothDevices,
    refreshing,
    refresh,
    select,
  };
}
