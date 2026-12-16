import { useEffect, useState } from "react";

export type RuntimePlatform = "web" | "ios" | "macos" | "android" | "windows";
export type HapticStyle = "light" | "medium" | "heavy" | "warning" | "error";
export type DriveControlMode = "auto" | "joystick" | "keyboard";
export type OrientationLockMode = "auto" | "landscape" | "portrait";
export type VideoFitMode = "auto" | "contain" | "cover";
export type AudioInputTransport =
  | "bluetooth"
  | "built-in"
  | "usb"
  | "continuity"
  | "virtual"
  | "headset"
  | "other";

export interface NativeAudioInputDevice {
  uid: string;
  name: string;
  transport: AudioInputTransport;
  sampleRate: number;
  channels: number;
  isDefault: boolean;
}

export interface PreferredMicSetting {
  uid?: string;
  label?: string;
}

export interface NativeCapabilities {
  /** Native hardware H.265 decoder active (VideoToolbox / MediaCodec). */
  hardwareVideoDecoder: boolean;
  /** Native 16 kHz PCM microphone stream feeding Rust AEC directly (AVAudioEngine / AudioRecord). */
  nativeAudioCapture: boolean;
  /** Device on-device offline TTS available (iOS/macOS AVSpeechSynthesizer / Android TextToSpeech). */
  systemTts: boolean;
  /** Device on-device offline ASR available (iOS/macOS SpeechAnalyzer / Android OnDeviceSpeechRecognizer). */
  systemAsr: boolean;
  /** Embedded local DSH runtime (libnode / portable Node) available inside the app process. */
  embeddedDsh: boolean;
  /** Outbound WSS reverse tunnel to remote multi-device Agent Relay supported. */
  remoteTunnel: boolean;
  /** Local pure-Rust ROS 2 DDS bridge available (desktop/macOS; false on mobile apps). */
  localRos2: boolean;
}

/**
 * Contract injected by native macOS / iOS (Swift WKWebView) and Android (Kotlin WebView)
 * shells as `window.__OHMYBENI_NATIVE__`. Plain browsers operate cleanly without it.
 */
export interface OhMyBeniNativeBridge {
  personalWakeTemplates?: import("./hooks/wakeAcoustic").WakeAcousticTemplate[];
  forgetPersonalWakeTemplates?: (ids: string[]) => void;
  readonly platform: "ios" | "macos" | "android" | "windows";
  readonly appVersion?: string;
  readonly osVersion?: string;
  readonly capabilities?: Partial<NativeCapabilities>;
  haptic?: (style: HapticStyle) => void;
  setOrientationLock?: (mode: OrientationLockMode) => void;
  setNativeMicActive?: (active: boolean) => Promise<boolean> | void;
  openNativeSettings?: () => void;
  setDeepSeekApiKey?: (apiKey: string) => Promise<boolean> | void;
  hasDeepSeekApiKey?: boolean;
  /** First-launch onboarding already finished or skipped (persisted natively, survives port changes). */
  onboardingDone?: boolean;
  setOnboardingDone?: () => void;
  systemTtsVoice?: {
    name: string;
    identifier: string;
    quality: string;
    is_neural: boolean;
  } | null;
  setSystemVoicePrefs?: (prefs: { useSystemTts?: boolean; useSystemAsr?: boolean }) => void;
  /** Live OS audio input devices pushed from CoreAudio HAL (macOS) or AVAudioSession (iOS). */
  audioInputs?: NativeAudioInputDevice[];
  /** User-pinned microphone persisted in native UserDefaults (survives ephemeral port changes). */
  preferredMic?: PreferredMicSetting | null;
  setPreferredMic?: (pref: PreferredMicSetting | null) => void;
  refreshAudioInputs?: () => void;
}

declare const __OHMYBENI_BUILD_VERSION__: string | undefined;
declare const __OHMYBENI_BUILD_TIME__: string | undefined;
declare const __OHMYBENI_GIT_SHA__: string | undefined;

export interface AppBuildInfo {
  version: string;
  buildTime: string;
  gitSha: string;
  nativeAppVersion?: string;
}

export function getAppBuildInfo(): AppBuildInfo {
  const native = typeof window !== "undefined" ? window.__OHMYBENI_NATIVE__ : undefined;
  return {
    version: typeof __OHMYBENI_BUILD_VERSION__ === "string" ? __OHMYBENI_BUILD_VERSION__ : "0.1.0",
    buildTime: typeof __OHMYBENI_BUILD_TIME__ === "string" ? __OHMYBENI_BUILD_TIME__ : "",
    gitSha: typeof __OHMYBENI_GIT_SHA__ === "string" ? __OHMYBENI_GIT_SHA__ : "",
    nativeAppVersion: native?.appVersion,
  };
}

declare global {
  interface Window {
    __OHMYBENI_NATIVE__?: OhMyBeniNativeBridge;
  }
}

export interface MobilePrefs {
  /** Driving control surface in the cockpit deck: auto picks dual joysticks on touch devices. */
  driveControlMode: DriveControlMode;
  /** Automatically enter immersive Fullscreen Driving HUD when rotating a phone to landscape. */
  autoLandscapeHud: boolean;
  /** Enable light tactile haptic ticks on joystick grab, posture change, and E-Stop. */
  hapticsEnabled: boolean;
  /** Reduce 3D twin shadow map, DPR cap, and mini-tile frame rate on touch/mobile viewports. */
  mobile3dPowerSaver: boolean;
  /** Show compact 3D digital twin PiP overlay in the corner of the live camera feed. */
  show3dPip: boolean;
  /** Video framing mode: `contain` preserves full FOV (letterboxed), `cover` fills the viewport. */
  videoFit: VideoFitMode;
}

const MOBILE_PREFS_KEY = "ohmybeni_mobile_prefs_v1";

const DEFAULT_MOBILE_PREFS: MobilePrefs = {
  driveControlMode: "auto",
  autoLandscapeHud: false,
  hapticsEnabled: true,
  mobile3dPowerSaver: true,
  show3dPip: true,
  videoFit: "auto",
};

let currentPrefs: MobilePrefs = loadMobilePrefs();
const prefsListeners = new Set<(next: MobilePrefs) => void>();

function loadMobilePrefs(): MobilePrefs {
  try {
    const raw = window.localStorage.getItem(MOBILE_PREFS_KEY);
    if (!raw) return { ...DEFAULT_MOBILE_PREFS };
    const parsed = JSON.parse(raw) as Partial<MobilePrefs>;
    const mode =
      parsed.driveControlMode === "joystick" ||
      parsed.driveControlMode === "keyboard" ||
      parsed.driveControlMode === "auto"
        ? parsed.driveControlMode
        : DEFAULT_MOBILE_PREFS.driveControlMode;
    return {
      driveControlMode: mode,
      autoLandscapeHud:
        typeof parsed.autoLandscapeHud === "boolean"
          ? parsed.autoLandscapeHud
          : DEFAULT_MOBILE_PREFS.autoLandscapeHud,
      hapticsEnabled:
        typeof parsed.hapticsEnabled === "boolean"
          ? parsed.hapticsEnabled
          : DEFAULT_MOBILE_PREFS.hapticsEnabled,
      mobile3dPowerSaver:
        typeof parsed.mobile3dPowerSaver === "boolean"
          ? parsed.mobile3dPowerSaver
          : DEFAULT_MOBILE_PREFS.mobile3dPowerSaver,
      show3dPip:
        typeof parsed.show3dPip === "boolean"
          ? parsed.show3dPip
          : DEFAULT_MOBILE_PREFS.show3dPip,
      videoFit:
        parsed.videoFit === "contain" || parsed.videoFit === "cover" || parsed.videoFit === "auto"
          ? parsed.videoFit
          : DEFAULT_MOBILE_PREFS.videoFit,
    };
  } catch {
    return { ...DEFAULT_MOBILE_PREFS };
  }
}

export function getMobilePrefs(): MobilePrefs {
  return currentPrefs;
}

export function updateMobilePrefs(patch: Partial<MobilePrefs>): MobilePrefs {
  currentPrefs = { ...currentPrefs, ...patch };
  try {
    window.localStorage.setItem(MOBILE_PREFS_KEY, JSON.stringify(currentPrefs));
  } catch {
    // ignore storage errors
  }
  for (const fn of prefsListeners) fn(currentPrefs);
  return currentPrefs;
}

export function useMobilePrefs(): [MobilePrefs, (patch: Partial<MobilePrefs>) => void] {
  const [prefs, setPrefs] = useState<MobilePrefs>(currentPrefs);
  useEffect(() => {
    setPrefs(currentPrefs);
    prefsListeners.add(setPrefs);
    return () => {
      prefsListeners.delete(setPrefs);
    };
  }, []);
  return [prefs, updateMobilePrefs];
}

export function getRuntimePlatform(): RuntimePlatform {
  const native = typeof window !== "undefined" ? window.__OHMYBENI_NATIVE__ : undefined;
  if (
    native?.platform === "ios" ||
    native?.platform === "macos" ||
    native?.platform === "android" ||
    native?.platform === "windows"
  ) {
    return native.platform;
  }
  return "web";
}

export function isNativeApp(): boolean {
  return getRuntimePlatform() !== "web";
}

export function getNativeCapabilities(): NativeCapabilities {
  const native = typeof window !== "undefined" ? window.__OHMYBENI_NATIVE__ : undefined;
  const isNative = Boolean(native);
  return {
    hardwareVideoDecoder: Boolean(native?.capabilities?.hardwareVideoDecoder),
    nativeAudioCapture: Boolean(native?.capabilities?.nativeAudioCapture),
    systemTts: Boolean(native?.capabilities?.systemTts),
    systemAsr: Boolean(native?.capabilities?.systemAsr),
    embeddedDsh: Boolean(native?.capabilities?.embeddedDsh),
    remoteTunnel: Boolean(native?.capabilities?.remoteTunnel),
    localRos2: native?.capabilities?.localRos2 ?? (!isNative || native?.platform === "macos" || native?.platform === "windows"),
  };
}

export function triggerHaptic(style: HapticStyle = "light"): void {
  if (!currentPrefs.hapticsEnabled) return;
  try {
    const native = window.__OHMYBENI_NATIVE__;
    if (native?.haptic) {
      native.haptic(style);
      return;
    }
    if (typeof navigator !== "undefined" && typeof navigator.vibrate === "function") {
      const pattern =
        style === "error"
          ? [24, 30, 36]
          : style === "warning"
            ? [18, 24, 18]
            : style === "heavy"
              ? 22
              : style === "medium"
                ? 12
                : 6;
      navigator.vibrate(pattern);
    }
  } catch {
    // ignore unsupported haptic errors
  }
}

export function requestOrientationLock(mode: OrientationLockMode): void {
  try {
    const native = window.__OHMYBENI_NATIVE__;
    if (native?.setOrientationLock) {
      native.setOrientationLock(mode);
      return;
    }
    const orientation = (
      screen as unknown as {
        orientation?: {
          lock?: (o: string) => Promise<void>;
          unlock?: () => void;
        };
      }
    ).orientation;
    if (!orientation) return;
    if (mode === "auto") {
      orientation.unlock?.();
    } else if (typeof orientation.lock === "function") {
      void orientation.lock(mode).catch(() => {});
    }
  } catch {
    // ignore unsupported orientation lock
  }
}

export interface ViewportProfile {
  width: number;
  height: number;
  /** Touch-primary device (iPhone, iPad, Android phone/tablet). */
  isTouch: boolean;
  /** Compact phone-class device (iPhone portrait or landscape). */
  isPhone: boolean;
  /** Narrow portrait/compact shell using the mobile bottom tab bar (`width <= 760` or phone portrait). */
  isCompactNav: boolean;
  /** Landscape phone viewport (`short side <= 500 && w > h`). */
  isPhoneLandscape: boolean;
  /** Dedicated iPad / touch-tablet layout (covers iPad Mini / Air / Pro 11" / Pro 13"). */
  isTablet: boolean;
  /** High-level touch layout class used to select dedicated mobile vs tablet vs desktop shells. */
  layoutClass: "phone" | "tablet" | "desktop";
}

function readViewportProfile(): ViewportProfile {
  if (typeof window === "undefined") {
    return {
      width: 1440,
      height: 900,
      isTouch: false,
      isPhone: false,
      isCompactNav: false,
      isPhoneLandscape: false,
      isTablet: false,
      layoutClass: "desktop",
    };
  }
  const width = window.innerWidth || 1440;
  const height = window.innerHeight || 900;
  const shortSide = Math.min(width, height);
  const longSide = Math.max(width, height);

  // Optional embedded App Preview simulation mode (`?preview=phone` or `?preview=tablet`)
  const previewMode = (() => {
    try {
      const p = new URLSearchParams(window.location.search).get("preview");
      if (p === "phone" || p === "tablet" || p === "ipad") return p;
    } catch {
      // ignore malformed URL
    }
    return null;
  })();

  if (previewMode === "phone") {
    const isPhoneLandscape = width > height;
    return {
      width,
      height,
      isTouch: true,
      isPhone: true,
      isCompactNav: !isPhoneLandscape || width <= 760,
      isPhoneLandscape,
      isTablet: false,
      layoutClass: "phone",
    };
  }
  if (previewMode === "tablet" || previewMode === "ipad") {
    return {
      width,
      height,
      isTouch: true,
      isPhone: false,
      isCompactNav: false,
      isPhoneLandscape: false,
      isTablet: true,
      layoutClass: "tablet",
    };
  }

  const ua = navigator.userAgent || "";
  const isIPadUa =
    /iPad/i.test(ua) || (navigator.platform === "MacIntel" && (navigator.maxTouchPoints ?? 0) > 1);
  const isIPhoneUa = /iPhone|iPod/i.test(ua);
  const coarse = Boolean(window.matchMedia?.("(pointer: coarse)").matches);
  const noHover = Boolean(window.matchMedia?.("(hover: none)").matches);
  const hasTouch = isIPadUa || isIPhoneUa || coarse || noHover || (navigator.maxTouchPoints ?? 0) > 1;
  const isPhone = isIPhoneUa || (shortSide <= 500 && longSide <= 980);
  const isPhoneLandscape = isPhone && width > height;
  const isCompactNav = width <= 760 || (isPhone && !isPhoneLandscape);
  // Treat touch tablets (including iPad Pro 11"/13" up to 1366px wide) AND medium narrow screens as tablet layout
  const isTablet = !isPhone && (isIPadUa || (hasTouch && width <= 1440) || (width > 760 && width <= 1179));
  const layoutClass: "phone" | "tablet" | "desktop" = isPhone || width <= 760 ? "phone" : isTablet ? "tablet" : "desktop";
  return {
    width,
    height,
    isTouch: hasTouch,
    isPhone,
    isCompactNav,
    isPhoneLandscape,
    isTablet,
    layoutClass,
  };
}

export function useViewportProfile(): ViewportProfile {
  const [profile, setProfile] = useState<ViewportProfile>(readViewportProfile);

  useEffect(() => {
    const sync = () => setProfile(readViewportProfile());
    window.addEventListener("resize", sync, { passive: true });
    window.addEventListener("orientationchange", sync, { passive: true });
    const mq = window.matchMedia?.("(pointer: coarse)");
    mq?.addEventListener?.("change", sync);
    return () => {
      window.removeEventListener("resize", sync);
      window.removeEventListener("orientationchange", sync);
      mq?.removeEventListener?.("change", sync);
    };
  }, []);

  return profile;
}
