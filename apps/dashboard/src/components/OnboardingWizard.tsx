import { ChatGptAccountCard } from "./ChatGptAccountCard";
import { displayDaemonError } from "../daemonErrors";
import { t, fmt, type Language } from "../i18n";
import { localizeVoice, usesBailianTtsVoices } from "./voiceLabels";
import { LanguageSwitch } from "./LanguageSwitch";
import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  apiRequest,
  enrollWakeSample,
  type CredentialsSettingsData,
  type OmniAuditionResponse,
  type OmniPublicStatus,
  type OmniVoiceOption,
  type SaveCredentialsResponse,
  type UiRole,
} from "../api";
import {
  extractAcousticFrames,
  loadWakeTemplates,
  recordWakeSamplePcm16k,
  saveWakeTemplates,
  type WakeAcousticTemplate,
} from "../hooks/wakeAcoustic";
import {
  BASE_PROVIDERS,
  buildBaseProviderPatch,
  currentBaseProvider,
  getBaseProvider,
  isBaseProviderKeyReady,
  type BaseProviderId,
} from "../baseProviders";
import { getRuntimePlatform, isNativeApp, triggerHaptic } from "../platformBridge";
import { FALLBACK_DEEPSEEK_VOICES, FALLBACK_OPENROUTER_VOICES } from "./SettingsModal";
import { BeniHero, type BeniHeroScene } from "./BeniHero";
import { Icon, StatusDot, type ColorMode, type IconName, type Tone } from "./ui";

const ONBOARDING_DONE_KEY = "ohmybeni_onboarding_done_v1";

/**
 * First-launch gate. Native iOS / macOS shells open the wizard until it has been finished or
 * skipped once; plain browsers (docs demo, LAN dashboard) never auto-open it.
 * `?onboarding=1` forces it and `?onboarding=0` suppresses it on any platform.
 */
export function shouldShowOnboarding(): boolean {
  try {
    const q = new URLSearchParams(window.location.search).get("onboarding");
    if (q === "1") return true;
    if (q === "0") return false;
    if (!isNativeApp()) return false;
    if (window.__OHMYBENI_NATIVE__?.onboardingDone) return false;
    return window.localStorage.getItem(ONBOARDING_DONE_KEY) !== "1";
  } catch {
    return isNativeApp();
  }
}

function markOnboardingDone(): void {
  // Native shells persist the flag themselves: localStorage is keyed by origin, and the embedded
  // daemon's port (hence the origin) changes whenever 8765 is already taken.
  window.__OHMYBENI_NATIVE__?.setOnboardingDone?.();
  try {
    window.localStorage.setItem(ONBOARDING_DONE_KEY, "1");
  } catch {
    // ignore storage errors
  }
}

export type OnboardingTarget = "voice" | "telemetry" | "dsh" | "explorer";

interface OnboardingWizardProps {
  onLanguageChange?: (language: Language) => void;
  languageBusy?: boolean;
  open: boolean;
  role: UiRole;
  demoMode: boolean;
  colorMode: ColorMode;
  connected: boolean;
  robotAddr?: string;
  omni: OmniPublicStatus | null;
  onOmniChange: (next: OmniPublicStatus) => void;
  /** Called once the wizard is finished or skipped; `target` is the tab picked on the last page. */
  onFinish: (target?: OnboardingTarget) => void;
}

type StepId = "intro-talk" | "intro-drive" | "intro-agent" | "sdk" | "provider" | "wake" | "done";
type Feedback = { tone: "ok" | "warn" | "danger"; text: string } | null;

const STEPS: StepId[] = ["intro-talk", "intro-drive", "intro-agent", "sdk", "provider", "wake", "done"];
const SETUP_STEPS: StepId[] = ["sdk", "provider", "wake"];

const INTRO: Record<
  "intro-talk" | "intro-drive" | "intro-agent",
  { icon: IconName; scene: BeniHeroScene; title: string; lead: string; points: Array<{ icon: IconName; title: string; desc: string }> }
> = {
  "intro-talk": {
    icon: "mic",
    scene: "talk",
    title: t("喊一声，它就听见", "Talk to Beni"),
    lead: t("OhMyBeni 给 Mondo Beni 装上一套能听、能想、能说的陪伴大脑。", "OhMyBeni gives Mondo Beni voice recognition, reasoning, and speech."),
    points: [
      { icon: "waveform", title: t("免提唤醒", "Hands-free wake words"), desc: t("录下你自己的唤醒词，不用按键，直接开口聊。", "Record your wake word and start a conversation without pressing a button.") },
      { icon: "volume", title: t("音色与人设", "Voice and personality"), desc: t("挑一个喜欢的声音，再给它写一份性格说明。", "Choose a voice you like and describe Beni’s personality.") },
      { icon: "shield", title: t("认得家里人", "Recognize family members"), desc: t("声纹区分家庭成员，旁人的闲聊不会误触发。", "Voiceprints distinguish family members and help ignore conversations nearby.") },
    ],
  },
  "intro-drive": {
    icon: "joystick",
    scene: "drive",
    title: t("看它所见，带它走走", "See what Beni sees and take it for a drive"),
    lead: t("一块屏幕里同时看到实时画面、机身姿态和驾驶控制。", "See live video, robot posture, and driving controls on one screen."),
    points: [
      { icon: "play", title: t("低延迟实时画面", "Low-latency video"), desc: t("主摄视频硬件解码，叠加姿态与速度 HUD。", "Hardware-decoded main camera video with a posture and speed overlay.") },
      { icon: "crosshair", title: t("摇杆与键盘驾驶", "Drive with sticks or keyboard"), desc: t("触屏双摇杆或键盘操控，站立、蹲下、换灯色。", "Use touch sticks or a keyboard to drive, stand, crouch, and change light colors.") },
      { icon: "activity", title: t("遥测与健康", "Telemetry and health"), desc: t("电量、关节、里程计和告警，全部实时可查。", "Monitor battery, joints, odometry, and alerts live.") },
    ],
  },
  "intro-agent": {
    icon: "sparkle",
    scene: "agent",
    title: t("交代一句，它自己办", "Give Beni a task"),
    lead: t("DeepSeek Harness 具身智能体会看路、规划，再一步步把动作做完。", "The DeepSeek Harness agent checks its surroundings, plans, and carries out each step."),
    points: [
      { icon: "cpu", title: t("会思考的执行大脑", "Planning and execution"), desc: t("「去门口看看有没有快递」这样的话也听得懂。", "Try “Go to the door and check for a package.”") },
      { icon: "terminal", title: t("过程全透明", "Review each step"), desc: t("每一次看图、思考和工具调用都能在 Agent 页回看。", "See images, reasoning, and tool calls on the Agent page.") },
      { icon: "octagon", title: t("安全始终在手", "Safety controls"), desc: t("急停与安全锁随时可用，跳跃等高风险动作默认锁定。", "The emergency stop and safety lock are always available. High-risk actions such as jumps are locked by default.") },
    ],
  },
};

const SDK_GUIDE: string[] = [
  t("打开 Mondo App 并近场连上 Beni，进入「固件中心 → 设备信息」，连续点击机器人信息卡片 5 次。", "Connect to Beni nearby in the Mondo app. Under Firmware Center → Device Information, tap the robot information card five times."),
  t("进入「设备管理 → SDK 设置」，依次点「生成凭据」「开始配网」，并打开「SDK 功能」开关。", "Open Device Management → SDK Settings. Select Generate credentials, then Configure Wi-Fi, and turn on SDK."),
  t("立刻复制页面上的完整 JSON —— 私钥只显示这一次。", "Copy the full JSON now. The app shows the private key only once."),
  t("把 JSON 粘贴到下面，确认 Beni 和这台设备连着同一个 Wi-Fi。", "Paste the JSON below. Connect Beni and this device to the same Wi-Fi network."),
];

const DONE_FEATURES: Array<{ id: OnboardingTarget; icon: IconName; title: string; desc: string }> = [
  { id: "voice", icon: "joystick", title: t("互动与驾驶", "Interact and drive"), desc: t("对话、看实时画面、遥控行走", "Chat, watch live video, and drive remotely") },
  { id: "dsh", icon: "sparkle", title: "Agent", desc: t("给 Beni 派任务，回看思考过程", "Give Beni tasks and review its reasoning") },
  { id: "telemetry", icon: "activity", title: t("遥测与健康", "Telemetry and health"), desc: t("电量、关节、里程计与告警", "Battery, joints, odometry, and alerts") },
  { id: "explorer", icon: "compass", title: t("协议实验室", "Protocol lab"), desc: t("逐条查看和发送 SDK 话题", "Inspect and send individual SDK topics") },
];

const AUDITION_TEXT = t("你好呀，我是班尼，以后就用这个声音跟你聊天。", "Hi, I'm Beni. This is the voice I'll use when we chat.");
const MAX_VOICE_CARDS = 12;

interface ParsedPairing {
  ip: string;
  sn: string;
  hasPrivateKey: boolean;
}

function parsePairingJson(text: string): ParsedPairing | null {
  try {
    const obj = JSON.parse(text.trim()) as Record<string, unknown>;
    if (!obj || typeof obj !== "object") return null;
    return {
      ip: typeof obj.local_ip === "string" ? obj.local_ip : "",
      sn: typeof obj.sn === "string" ? obj.sn : "",
      hasPrivateKey: typeof obj.private_key === "string" && obj.private_key.length > 0,
    };
  } catch {
    return null;
  }
}

const Note: React.FC<{ fb: Feedback }> = ({ fb }) =>
  fb ? (
    <div className={`onb-note onb-note-${fb.tone}`} role="status">
      {fb.text}
    </div>
  ) : null;

export const OnboardingWizard: React.FC<OnboardingWizardProps> = ({
  open,
  role,
  demoMode,
  colorMode,
  connected,
  robotAddr,
  omni,
  onOmniChange,
  onFinish,
  onLanguageChange,
  languageBusy,
}) => {
  const platform = getRuntimePlatform();
  const secretStoreLabel = platform === "ios" ? t("iOS 钥匙串", "iOS Keychain") : t("本机安全存储", "Local secure storage");

  const [stepIdx, setStepIdx] = useState(0);
  const step = STEPS[stepIdx];
  const bodyRef = useRef<HTMLDivElement | null>(null);

  // SDK pairing
  const [creds, setCreds] = useState<CredentialsSettingsData | null>(null);
  const [rawJson, setRawJson] = useState("");
  const [ipOverride, setIpOverride] = useState("");
  const [sdkBusy, setSdkBusy] = useState(false);
  const [sdkFb, setSdkFb] = useState<Feedback>(null);
  const [justConnected, setJustConnected] = useState(false);

  // Base provider (brain + voice, one key)
  const [gptVerified, setGptVerified] = useState(false);
  const [providerChoice, setProviderChoice] = useState<BaseProviderId | "chatgpt">("bailian-token-plan");
  const [providerTouched, setProviderTouched] = useState(false);
  const [providerKey, setProviderKey] = useState("");
  const [showProviderKey, setShowProviderKey] = useState(false);
  const [providerBusy, setProviderBusy] = useState(false);
  const [providerFb, setProviderFb] = useState<Feedback>(null);
  const [nativeDsSaved, setNativeDsSaved] = useState(false);

  // Wake word & timbre
  const [wakeTemplates, setWakeTemplates] = useState<WakeAcousticTemplate[]>([]);
  const [enrolling, setEnrolling] = useState(false);
  const [enrollLevel, setEnrollLevel] = useState(0);
  const [wakeFb, setWakeFb] = useState<Feedback>(null);
  const [timbreBusy, setTimbreBusy] = useState(false);
  const [auditioning, setAuditioning] = useState<string | null>(null);
  const [timbreFb, setTimbreFb] = useState<Feedback>(null);
  const audioRef = useRef<HTMLAudioElement | null>(null);

  const refreshOmni = useCallback(async () => {
    try {
      const res = await apiRequest<{ data: OmniPublicStatus }>("/api/omni/config", { role });
      onOmniChange(res.data);
      return res.data;
    } catch {
      return null;
    }
  }, [role, onOmniChange]);

  const refreshCreds = useCallback(async () => {
    try {
      const res = await apiRequest<{ data: CredentialsSettingsData }>("/api/settings/credentials", { role });
      setCreds(res.data);
    } catch {
      // The daemon may still be booting on a cold first launch; the SDK step retries on entry.
    }
  }, [role]);

  useEffect(() => {
    if (!open) return;
    setStepIdx(0);
    setRawJson("");
    setIpOverride("");
    setSdkFb(null);
    setJustConnected(false);
    setProviderKey("");
    setProviderFb(null);
    setWakeFb(null);
    setTimbreFb(null);
    setNativeDsSaved(Boolean(window.__OHMYBENI_NATIVE__?.hasDeepSeekApiKey));
    setWakeTemplates(loadWakeTemplates());
    void refreshCreds();
    setProviderTouched(false);
    void refreshOmni();
  }, [open, refreshCreds, refreshOmni]);

  useEffect(() => {
    if (!open) return;
    bodyRef.current?.scrollTo({ top: 0 });
    if (step === "sdk") void refreshCreds();
    if (step === "provider" || step === "done") void refreshOmni();
  }, [open, step, refreshCreds, refreshOmni]);

  // Until the user picks a card, preselect whatever already works; a fresh install starts on the
  // recommended preset. Follows `omni` because the daemon may answer after the wizard has mounted.
  useEffect(() => {
    if (!open || providerTouched) return;
    const current = currentBaseProvider(omni);
    setProviderChoice(current === "chatgpt" || (current && isBaseProviderKeyReady(current, omni, nativeDsSaved)) ? current : "bailian-token-plan");
  }, [open, providerTouched, omni, nativeDsSaved]);

  useEffect(() => {
    if (open) return;
    audioRef.current?.pause();
    audioRef.current = null;
  }, [open]);

  const patchOmni = useCallback(
    async (patch: Record<string, unknown>) => {
      const res = await apiRequest<{ data: OmniPublicStatus }>("/api/omni/config", {
        method: "POST",
        role,
        body: patch,
      });
      onOmniChange(res.data);
      return res.data;
    },
    [role, onOmniChange],
  );

  const parsed = useMemo(() => (rawJson.trim() ? parsePairingJson(rawJson) : null), [rawJson]);

  const ttsProvider = omni?.tts_provider ?? "deepseek";
  const timbre = useMemo(() => {
    let list: OmniVoiceOption[] = [];
    let active = "";
    let patchKey = "";
    if (ttsProvider === "deepseek") {
      list = omni?.deepseek_voices?.length ? omni.deepseek_voices : FALLBACK_DEEPSEEK_VOICES;
      active = omni?.deepseek_tts_voice || "stella";
      patchKey = "deepseek_tts_voice";
    } else if (ttsProvider === "bailian") {
      const using31 = usesBailianTtsVoices(omni);
      list = using31 && omni?.tts_voices?.length ? omni.tts_voices : omni?.voices ?? [];
      active = using31 ? omni?.tts_voice || "longanwen_v3.1" : omni?.voice || "Serena";
      patchKey = using31 ? "tts_voice" : "voice";
    } else if (ttsProvider === "openrouter") {
      list = omni?.openrouter_voices?.length ? omni.openrouter_voices : FALLBACK_OPENROUTER_VOICES;
      active = omni?.openrouter_voice || "alloy";
      patchKey = "openrouter_voice";
    }
    // Everyday Mandarin voices first; always keep the active one visible in the short list.
    const ranked = list.map(localizeVoice).sort((a, b) => Number(a.category !== "plain") - Number(b.category !== "plain"));
    const shown = ranked.slice(0, MAX_VOICE_CARDS);
    const current = ranked.find((v) => v.id === active);
    if (current && !shown.includes(current)) shown[shown.length - 1] = current;
    return { shown, total: list.length, active, patchKey };
  }, [omni, ttsProvider]);

  if (!open) return null;

  const hasCreds = Boolean(creds?.has_private_key);
  const sdkReady = connected || justConnected;
  const deepseekReady = isBaseProviderKeyReady("deepseek", omni, nativeDsSaved);
  const activeProvider = currentBaseProvider(omni);
  const chosen = providerChoice === "chatgpt" ? null : getBaseProvider(providerChoice);
  const chosenKeyReady = providerChoice === "chatgpt" ? gptVerified : isBaseProviderKeyReady(providerChoice, omni, nativeDsSaved);
  // Apply when a new key was typed or the selection differs from the brain route in use; simply
  // paging through an already-configured wizard must not overwrite hand-tuned voice settings.
  const providerNeedsApply = chosen !== null && (providerKey.trim().length > 0 || providerChoice !== activeProvider);
  const wakeWords = omni?.wake_words?.length ? omni.wake_words : ["Beni", "班尼"];

  const finish = (target?: OnboardingTarget) => {
    markOnboardingDone();
    audioRef.current?.pause();
    onFinish(target);
  };

  const go = (delta: number) => {
    triggerHaptic("light");
    setStepIdx((i) => Math.max(0, Math.min(STEPS.length - 1, i + delta)));
  };

  const saveCredentials = async () => {
    if (!rawJson.trim() || sdkBusy) return;
    if (!parsed) {
      setSdkFb({ tone: "warn", text: t("这段内容不是完整的 JSON，请确认连同首尾花括号一起复制。", "This JSON is incomplete. Include the opening and closing braces when copying it.") });
      return;
    }
    setSdkBusy(true);
    setSdkFb(null);
    try {
      const body: Record<string, unknown> = { raw_json: rawJson.trim(), connect_now: true };
      if (ipOverride.trim()) body.local_ip = ipOverride.trim();
      const res = await apiRequest<SaveCredentialsResponse>("/api/settings/credentials", {
        method: "POST",
        role,
        body,
      });
      setCreds(res.data);
      if (res.connected) {
        setRawJson("");
        setJustConnected(true);
        triggerHaptic("medium");
        setSdkFb({ tone: "ok", text: fmt("已连上 Beni（{0}:{1}）。", "Connected to Beni ({0}:{1}).", res.data.local_ip, res.data.port) });
        void apiRequest("/api/preview", {
          method: "POST",
          role,
          body: { version: 1, enabled: true, stream_mask: 1 },
        }).catch(() => {});
      } else if (res.saved) {
        setRawJson("");
        setSdkFb({
          tone: "warn",
          text: fmt("凭据已保存，但暂时没连上：{0}。可以先继续，稍后在「设置 → 机器人」里重连。", "Credentials saved. Could not connect yet: {0}. You can continue and reconnect later under Settings → Robot.", displayDaemonError(res.connect_error ?? t("未知原因", "Unknown reason"))),
        });
      } else {
        setSdkFb({ tone: "warn", text: displayDaemonError(res.connect_error ?? t("凭据未能保存，请检查 JSON 内容。", "Could not save credentials. Check the JSON.")) });
      }
    } catch (e) {
      setSdkFb({ tone: "danger", text: fmt("保存失败：{0}", "Could not save: {0}", (e as Error).message) });
    } finally {
      setSdkBusy(false);
    }
  };

  /** Stores the typed key (if any) and points brain + voice at the chosen base provider. */
  const applyProvider = async (): Promise<boolean> => {
    const k = providerKey.trim();
    if (providerChoice === "chatgpt" || !chosen || providerBusy || (!k && !chosenKeyReady)) return false;
    setProviderBusy(true);
    setProviderTouched(true);
    setProviderFb(null);
    try {
      let hasDeepSeekKey = deepseekReady;
      let keyForPatch = k;
      const native = window.__OHMYBENI_NATIVE__;
      if (providerChoice === "deepseek" && k && native?.setDeepSeekApiKey) {
        // Native shells keep the DeepSeek key in the Keychain / app secret store and export it to
        // both the daemon and the embedded DSH runtime; the daemon must not hold a second copy.
        await Promise.resolve(native.setDeepSeekApiKey(k));
        setNativeDsSaved(true);
        hasDeepSeekKey = true;
        keyForPatch = "";
      }
      const next = await patchOmni(
        buildBaseProviderPatch(providerChoice, keyForPatch, { hasDeepSeekKey }),
      );
      native?.setSystemVoicePrefs?.({
        useSystemTts: next.tts_provider === "system",
        useSystemAsr: next.asr_provider === "system",
      });
      setProviderKey("");
      setShowProviderKey(false);
      triggerHaptic("medium");
      setProviderFb({ tone: "ok", text: fmt("已切换到「{0}」，思考大脑和语音都配置好了。", "Switched to “{0}”. The model and speech settings are ready.", chosen.title) });
      return true;
    } catch (e) {
      setProviderFb({ tone: "danger", text: fmt("配置失败：{0}", "Configuration failed: {0}", (e as Error).message) });
      return false;
    } finally {
      setProviderBusy(false);
    }
  };

  const recordWake = async () => {
    if (enrolling || demoMode) return;
    setEnrolling(true);
    setEnrollLevel(0);
    setWakeFb(null);
    try {
      const { pcm16k } = await recordWakeSamplePcm16k({ maxMs: 2400, onLevel: setEnrollLevel });
      const feat = extractAcousticFrames(pcm16k);
      if (feat.frames.length < 6) {
        setWakeFb({ tone: "warn", text: t("没听清，请靠近麦克风再念一遍。", "Audio unclear. Move closer to the microphone and try again.") });
        return;
      }
      let label = fmt("我的唤醒词 #{0}", "My wake word #{0}", wakeTemplates.length + 1);
      let text: string;
      try {
        const res = await enrollWakeSample(pcm16k.buffer as ArrayBuffer, role);
        onOmniChange(res.data);
        if (res.added_word || res.transcript) label = res.added_word || res.transcript;
        text = fmt("已录入「{0}」，灵敏度也按你的声音校准好了。", "Recorded “{0}”. Sensitivity is calibrated to your voice.", label);
      } catch (err) {
        text = fmt("已保存本机声学样本；云端识别校准没成功（{0}），不影响本地唤醒。", "Local acoustic sample saved. Cloud calibration failed ({0}). Local wake detection still works.", (err as Error).message);
      }
      const next = [
        ...wakeTemplates,
        {
          id: `tpl_${Date.now()}_${Math.random().toString(36).slice(2, 6)}`,
          label,
          durationMs: feat.durationMs,
          peakRms: feat.peakRms,
          frames: feat.frames,
          createdAt: Date.now(),
        },
      ].slice(-6);
      saveWakeTemplates(next);
      setWakeTemplates(next);
      triggerHaptic("medium");
      setWakeFb({ tone: "ok", text });
    } catch (e) {
      setWakeFb({ tone: "danger", text: fmt("录制失败：{0}。请确认已允许使用麦克风。", "Recording failed: {0}. Check microphone permission.", (e as Error).message) });
    } finally {
      setEnrolling(false);
      setEnrollLevel(0);
    }
  };

  const pickVoice = async (id: string) => {
    if (!timbre.patchKey || id === timbre.active || timbreBusy) return;
    setTimbreBusy(true);
    setTimbreFb(null);
    try {
      await patchOmni({ [timbre.patchKey]: id });
      triggerHaptic("light");
    } catch (e) {
      setTimbreFb({ tone: "danger", text: fmt("切换音色失败：{0}", "Could not change voice: {0}", (e as Error).message) });
    } finally {
      setTimbreBusy(false);
    }
  };

  const audition = async (id: string) => {
    if (auditioning) return;
    setAuditioning(id);
    setTimbreFb(null);
    try {
      const res = await apiRequest<OmniAuditionResponse>("/api/omni/audition", {
        method: "POST",
        role,
        body: { provider: ttsProvider, voice: id, text: AUDITION_TEXT },
      });
      if (res.data?.offline && res.data.audio_wav_base64) {
        audioRef.current?.pause();
        const audio = new Audio(`data:audio/wav;base64,${res.data.audio_wav_base64}`);
        audioRef.current = audio;
        await audio.play();
      }
    } catch (e) {
      setTimbreFb({ tone: "danger", text: fmt("试听失败：{0}", "Preview failed: {0}", (e as Error).message) });
    } finally {
      setAuditioning(null);
    }
  };

  const handleNext = async () => {
    if (step === "provider" && providerNeedsApply) {
      if (!(await applyProvider())) return;
    }
    if (step === "done") {
      finish();
      return;
    }
    go(1);
  };

  const nextLabel =
    step === "intro-agent"
      ? t("开始配置", "Start setup")
      : step === "sdk" && !hasCreds && !sdkReady
        ? t("稍后配置", "Set up later")
        : step === "provider" && providerNeedsApply
          ? t("保存并继续", "Save and continue")
          : step === "done"
            ? t("开始使用", "Get started")
            : t("下一步", "Next");
  const providerBlocked = step === "provider" && !chosenKeyReady && !providerKey.trim();
  const nextDisabled = providerBlocked || providerBusy || sdkBusy;

  const setupIdx = SETUP_STEPS.indexOf(step);
  const eyebrow =
    setupIdx >= 0 ? fmt("配置 {0} / {1}", "Configure {0} / {1}", setupIdx + 1, SETUP_STEPS.length) : step === "done" ? t("全部就绪", "Ready") : t("认识 OhMyBeni", "Meet OhMyBeni");

  const keyField = (opts: {
    value: string;
    onChange: (v: string) => void;
    show: boolean;
    onToggleShow: () => void;
    placeholder: string;
    busy: boolean;
    onSave: () => void;
  }) => (
    <div className="row nowrap onb-key-row">
      <input
        type={opts.show ? "text" : "password"}
        className="mono grow"
        value={opts.value}
        onChange={(e) => opts.onChange(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter") opts.onSave();
        }}
        placeholder={opts.placeholder}
        autoComplete="off"
        autoCapitalize="off"
        autoCorrect="off"
        spellCheck={false}
      />
      <button
        type="button"
        className="btn btn-subtle btn-icon"
        onClick={opts.onToggleShow}
        aria-label={opts.show ? t("隐藏密钥", "Hide key") : t("显示密钥", "Show key")}
      >
        <Icon name={opts.show ? "eyeOff" : "eye"} size={16} />
      </button>
      <button
        type="button"
        className="btn btn-primary"
        disabled={!opts.value.trim() || opts.busy}
        onClick={opts.onSave}
      >
        {opts.busy ? t("保存中…", "Saving…") : t("保存", "Save")}
      </button>
    </div>
  );

  const statusLine = (tone: Tone, text: string) => (
    <div className={`onb-status onb-status-${tone}`}>
      <StatusDot tone={tone} />
      <span>{text}</span>
    </div>
  );

  const renderIntro = (id: "intro-talk" | "intro-drive" | "intro-agent") => {
    const s = INTRO[id];
    return (
      <div className="onb-intro">
        <BeniHero
          scene={s.scene}
          colorMode={colorMode}
          fallback={
            <div className="onb-hero" aria-hidden="true">
              <Icon name={s.icon} size={40} stroke={1.6} />
            </div>
          }
        />
        {/* Keyed so the copy re-plays its entrance per page while the 3D hero stays mounted. */}
        <div className="onb-intro-copy" key={id}>
          <h2 className="onb-title onb-title-lg">{s.title}</h2>
          <p className="onb-lead">{s.lead}</p>
          <ul className="onb-points">
          {s.points.map((p) => (
            <li key={p.title} className="onb-point">
              <span className="onb-point-icon">
                <Icon name={p.icon} size={18} />
              </span>
              <span>
                <strong>{p.title}</strong>
                <span className="onb-point-desc">{p.desc}</span>
              </span>
              </li>
            ))}
          </ul>
        </div>
      </div>
    );
  };

  const renderSdk = () => (
    <>
      <h2 className="onb-title">{t("连接你的 Beni", "Connect your Beni")}</h2>
      <p className="onb-lead">{t("OhMyBeni 通过 Mondo 官方 SDK 在局域网里直连机器人，需要一份从 Mondo App 导出的配对凭据。", "OhMyBeni connects directly to Beni on your LAN through Mondo’s SDK. Export your pairing credentials from the Mondo app.")}</p>
      {demoMode
        ? statusLine("neutral", t("当前是浏览器仿真机器人，连接本机 daemon 后才能保存真机凭据", "Browser simulation active. Connect to the local daemon to save robot credentials."))
        : sdkReady
          ? statusLine("ok", fmt("已连接真机{0}", "Robot connected{0}", robotAddr ? ` ${robotAddr}` : ""))
        : hasCreds
          ? statusLine("warn", fmt("已保存配对凭据（{0}），当前未连接", "Pairing credentials saved ({0}), currently disconnected", creds?.local_ip || t("未填 IP", "IP missing")))
          : null}
      <ol className="onb-guide">
        {SDK_GUIDE.map((t, i) => (
          <li key={i}>
            <span className="onb-guide-num">{i + 1}</span>
            <span>{t}</span>
          </li>
        ))}
      </ol>
      <div className="field">
        <span className="field-label">{hasCreds ? t("粘贴新的配对 JSON（留空则沿用已保存的凭据）", "Paste new pairing JSON (leave blank to keep saved credentials)") : t("粘贴配对 JSON", "Paste pairing JSON")}</span>
        <textarea
          className="mono"
          rows={6}
          value={rawJson}
          onChange={(e) => {
            setRawJson(e.target.value);
            setSdkFb(null);
          }}
          placeholder={'{\n  "local_ip": "192.168.31.177",\n  "sn": "RAARD...",\n  "pair_id": "...",\n  "private_key": "...",\n  "device_public_key": "..."\n}'}
          spellCheck={false}
          autoCapitalize="off"
          autoCorrect="off"
        />
      </div>
      {rawJson.trim() &&
        (parsed ? (
          <div className="onb-chips">
            <span className="onb-chip">IP {parsed.ip || t("未包含", "Missing")}</span>
            <span className="onb-chip">SN {parsed.sn || t("未包含", "Missing")}</span>
            <span className={`onb-chip ${parsed.hasPrivateKey ? "ok" : "warn"}`}>
              {parsed.hasPrivateKey ? t("私钥已识别", "Private key found") : t("缺少私钥", "Private key missing")}
            </span>
          </div>
        ) : (
          <div className="onb-chips">
            <span className="onb-chip warn">{t("JSON 还不完整", "JSON incomplete")}</span>
          </div>
        ))}
      <div className="row nowrap onb-key-row">
        <input
          type="text"
          className="grow"
          inputMode="decimal"
          value={ipOverride}
          onChange={(e) => setIpOverride(e.target.value)}
          placeholder={t("机器人 IP（可选，JSON 里没有或已变化时填写）", "Robot IP (optional, if missing from JSON or changed)")}
        />
        <button
          type="button"
          className="btn btn-primary"
          disabled={!rawJson.trim() || sdkBusy}
          onClick={() => void saveCredentials()}
        >
          {sdkBusy ? t("正在连接…", "Connecting…") : t("保存并连接", "Save and connect")}
        </button>
      </div>
      <Note fb={sdkFb} />
      <p className="onb-hint">
        {platform === "ios"
          ? t("首次连接时 iOS 会询问「本地网络」权限，请选择允许。", "On the first connection, allow Local Network access when iOS asks.")
          : t("首次连接时如果系统询问是否允许接收网络连接，请选择允许。", "Allow incoming network connections if your system asks on the first connection.")}{t("凭据只保存在本机，不会上传。", "Credentials stay on this device.")}</p>
    </>
  );

  const renderProvider = () => (
    <>
      <h2 className="onb-title">{t("选择基础模型服务 ", "Choose a model provider ")}<span className="onb-badge req">{t("必选", "Required")}</span>
      </h2>
      <p className="onb-lead">{t("选择 Beni 的推理模型。使用 ChatGPT 账号登录，或选择 API 密钥方案同时配置模型和语音。", "Choose a reasoning model for Beni. Sign in with ChatGPT, or choose an API-key provider to configure both reasoning and speech.")}</p>
      <div className="onb-options" role="radiogroup" aria-label={t("基础模型服务", "Model provider")}>
        <button type="button" role="radio" aria-checked={providerChoice === "chatgpt"}
          className={`onb-option ${providerChoice === "chatgpt" ? "selected" : ""}`}
          onClick={() => {
            setProviderTouched(true);
            setProviderChoice("chatgpt");
            setProviderKey("");
            setProviderFb(null);
          }}>
          <span className="onb-option-radio" aria-hidden="true" />
          <span className="onb-option-text">
            <span className="onb-option-title">ChatGPT</span>
            <span className="onb-option-desc">{t("使用 ChatGPT 账号为 Beni 的对话提供 GPT 推理。", "Use your ChatGPT account for GPT reasoning in Beni conversations.")}</span>
          </span>
        </button>
        {BASE_PROVIDERS.map((o) => {
          const ready = isBaseProviderKeyReady(o.id, omni, nativeDsSaved);
          return (
            <button
              key={o.id}
              type="button"
              role="radio"
              aria-checked={providerChoice === o.id}
              className={`onb-option ${providerChoice === o.id ? "selected" : ""}`}
              onClick={() => {
                setProviderTouched(true);
                if (providerChoice === o.id) return;
                setProviderChoice(o.id);
                setProviderKey("");
                setShowProviderKey(false);
                setProviderFb(null);
              }}
            >
              <span className="onb-option-radio" aria-hidden="true" />
              <span className="onb-option-text">
                <span className="onb-option-title">
                  {o.title}
                  {o.badge && <span className="onb-badge rec">{o.badge}</span>}
                  {ready && activeProvider === o.id ? (
                    <span className="onb-badge ok">{t("使用中", "Active")}</span>
                  ) : ready ? (
                    <span className="onb-badge ok">{t("已有密钥", "Key saved")}</span>
                  ) : null}
                </span>
                <span className="onb-option-desc">{o.desc}</span>
              </span>
            </button>
          );
        })}
      </div>
      {chosen === null ? (
        <ChatGptAccountCard role={role} demoMode={demoMode} omni={omni} onOmniChange={onOmniChange} onVerified={setGptVerified} />
      ) : <>
        <div className="field">
          <span className="field-label">
            {chosen.keyLabel}
            {chosenKeyReady ? t("（已保存，留空保持不变）", " (saved, leave blank to keep)") : ""}
          </span>
          {keyField({
            value: providerKey,
            onChange: (v) => {
              setProviderKey(v);
              setProviderFb(null);
            },
            show: showProviderKey,
            onToggleShow: () => setShowProviderKey((v) => !v),
            placeholder: chosen.keyPlaceholder,
            busy: providerBusy,
            onSave: () => void applyProvider(),
          })}
        </div>
        <Note fb={providerFb} />
        <p className="onb-hint">{t("在", "Get a key from ")}{" "}
          <a href={chosen.keyUrl} target="_blank" rel="noreferrer">
            {chosen.keyUrlLabel}
          </a>{" "}{t("获取密钥。密钥保存在", ". Your key is stored in ")}{isNativeApp() ? secretStoreLabel : t("本机（仅当前用户可读）", "local storage (readable only by you)")}{t("，只用于直接请求所选服务。", " and used only to contact your selected provider.")}</p>
        <p className="onb-hint">{t("想让语音用另一家服务（比如大脑用 DeepSeek、语音用百炼）？完成引导后到「设置 → 语音」里单独配置。", "You can use different providers for reasoning and speech. Set them separately in Settings → Voice after setup.")}</p>
      </>}
    </>
  );

  const providerName =
    ttsProvider === "bailian"
      ? t("阿里云百炼", "Alibaba Cloud Model Studio")
      : ttsProvider === "openrouter"
        ? "OpenRouter"
        : ttsProvider === "system"
          ? t("系统语音", "System voice")
          : ttsProvider === "custom"
            ? t("自定义端点", "Custom endpoint")
            : "DeepSeek";

  const renderWake = () => (
    <>
      <h2 className="onb-title">{t("唤醒词与音色", "Wake word and voice")}</h2>
      <p className="onb-lead">{t("让 Beni 记住你怎么叫它，再给它挑一个声音。两项都可以先跳过。", "Teach Beni how you call it and choose a voice. You can skip both steps.")}</p>

      <section className="onb-section">
        <div className="onb-section-head">
          <strong>{t("录制唤醒词", "Record wake word")}</strong>
          <span className="onb-section-sub">
            {wakeTemplates.length > 0 ? fmt("已录 {0} 条样本", "Recorded {0} samples", wakeTemplates.length) : t("建议录 2～3 遍", "Two or three samples recommended")}
          </span>
        </div>
        <div className="onb-record">
          <button
            type="button"
            className={`onb-record-btn ${enrolling ? "recording" : ""}`}
            style={{ ["--onb-level" as string]: String(Math.min(1, enrollLevel * 6)) }}
            disabled={enrolling || demoMode}
            onClick={() => void recordWake()}
            aria-label={t("录制唤醒词", "Record wake word")}
          >
            <Icon name={enrolling ? "waveform" : "mic"} size={26} />
          </button>
          <div className="onb-record-text">
            <strong>{enrolling ? t("正在听…请念出唤醒词", "Listening… Say the wake word") : t("点一下，然后清楚地念一遍", "Tap and say the word clearly once")}</strong>
            <span className="onb-chips">
              {wakeWords.slice(0, 5).map((w) => (
                <span key={w} className="onb-chip">
                  {w}
                </span>
              ))}
            </span>
          </div>
        </div>
        {demoMode && <p className="onb-hint">{t("浏览器仿真模式下不能录制，连接真实 daemon 后可用。", "Connect to a real daemon to record wake words. Recording is unavailable in browser simulation.")}</p>}
        <Note fb={wakeFb} />
      </section>

      <section className="onb-section">
        <div className="onb-section-head">
          <strong>{t("挑选音色", "Choose a voice")}</strong>
          <span className="onb-section-sub">{t("当前语音服务：", "Current speech service: ")}{providerName}</span>
        </div>
        {timbre.shown.length > 0 ? (
          <>
            <div className="onb-voice-grid">
              {timbre.shown.map((v) => {
                const selected = v.id === timbre.active;
                return (
                  <div
                    key={v.id}
                    role="button"
                    tabIndex={0}
                    aria-pressed={selected}
                    className={`voice-card ${selected ? "selected" : ""}`}
                    onClick={() => void pickVoice(v.id)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" || e.key === " ") {
                        e.preventDefault();
                        void pickVoice(v.id);
                      }
                    }}
                  >
                    <div className="voice-card-top">
                      <strong className="voice-card-name">{v.name}</strong>
                      <button
                        type="button"
                        className={`voice-card-play ${auditioning === v.id ? "playing" : ""}`}
                        disabled={auditioning !== null && auditioning !== v.id}
                        onClick={(e) => {
                          e.stopPropagation();
                          void audition(v.id);
                        }}
                        aria-label={fmt("试听 {0}", "Preview {0}", v.name)}
                      >
                        <Icon name={auditioning === v.id ? "waveform" : "play"} size={12} />
                      </button>
                    </div>
                    <div className="voice-card-style">{v.style}</div>
                  </div>
                );
              })}
            </div>
            {timbre.total > timbre.shown.length && (
              <p className="onb-hint">{t("共 ", "Total:  ")}{timbre.total}{t(" 个音色，其余可在「设置 → 语音」里挑选。", "  voices. Find more in Settings → Voice.")}</p>
            )}
          </>
        ) : (
          <p className="onb-hint">
            {ttsProvider === "bailian"
              ? t("音色列表还没加载出来，稍后可在「设置 → 语音」里挑选。", "The voice list hasn't loaded yet. You can choose a voice later in Settings → Voice.")
              : fmt("{0}的音色在「设置 → 语音」里调整。", "{0} voices can be adjusted in Settings → Voice.", providerName)}
          </p>
        )}
        <Note fb={timbreFb} />
      </section>
    </>
  );

  const renderDone = () => {
    const brain = activeProvider === "chatgpt" ? "ChatGPT" : activeProvider ? getBaseProvider(activeProvider).title : omni?.worker_provider;
    const brainReady = activeProvider === "chatgpt" ? gptVerified : activeProvider && isBaseProviderKeyReady(activeProvider, omni, nativeDsSaved);
    const voiceReady =
      ttsProvider === "bailian"
        ? Boolean(omni?.configured)
        : ttsProvider === "openrouter"
          ? Boolean(omni?.openrouter_configured)
          : ttsProvider === "deepseek"
            ? deepseekReady
            : true;
    const checklist: Array<{ tone: Tone; label: string; value: string }> = [
      {
        tone: sdkReady ? "ok" : "warn",
        label: t("机器人 SDK", "Robot SDK"),
        value: sdkReady ? t("已连接", "Connected") : hasCreds ? t("凭据已保存，未连接", "Credentials saved, disconnected") : t("未配置", "Not configured"),
      },
      {
        tone: brainReady ? "ok" : "danger",
        label: t("基础模型", "Base model"),
        value: brain && omni?.worker_model ? `${brain} · ${omni.worker_model}` : t("未配置", "Not configured"),
      },
      { tone: voiceReady ? "ok" : "warn", label: t("语音服务", "Speech service"), value: voiceReady ? providerName : fmt("{0}（未就绪）", "{0} (not ready)", providerName) },
      {
        tone: wakeTemplates.length > 0 ? "ok" : "neutral",
        label: t("唤醒词", "Wake word"),
        value: wakeTemplates.length > 0 ? fmt("已录 {0} 条样本", "Recorded {0} samples", wakeTemplates.length) : fmt("默认「{0}」", "Default: “{0}”", wakeWords[0]),
      },
    ];
    return (
      <>
        <h2 className="onb-title onb-title-lg">{t("准备好了", "Ready to go")}</h2>
        <p className="onb-lead">
          {sdkReady ? fmt("对它喊一声「{0}」试试。", "Try saying “{0}”.", wakeWords[0]) : t("连上 Beni 之后，对它喊一声试试。", "After connecting Beni, try calling its name.")}{t("下面这些都可以随时在右上角的设置里修改。", "You can change these options anytime in Settings at the top right.")}</p>
        <ul className="onb-checklist">
          {checklist.map((c) => (
            <li key={c.label}>
              <StatusDot tone={c.tone} />
              <span className="onb-check-label">{c.label}</span>
              <span className="onb-check-value">{c.value}</span>
            </li>
          ))}
        </ul>
        <div className="onb-section-head">
          <strong>{t("从哪里开始", "Where to start")}</strong>
        </div>
        <div className="onb-feature-grid">
          {DONE_FEATURES.map((f) => (
            <button key={f.id} type="button" className="onb-feature" onClick={() => finish(f.id)}>
              <span className="onb-point-icon">
                <Icon name={f.icon} size={18} />
              </span>
              <span>
                <strong>{f.title}</strong>
                <span className="onb-point-desc">{f.desc}</span>
              </span>
            </button>
          ))}
        </div>
      </>
    );
  };

  return (
    <div className="onb-root" role="dialog" aria-modal="true" aria-labelledby="onb-brand">
      <div className="onb-card">
        <header className="onb-head">
          <div className="onb-head-row">
            <span id="onb-brand" className="onb-brand">
              OhMyBeni
            </span>
            <span className="onb-eyebrow">{eyebrow}</span>
            {onLanguageChange && <LanguageSwitch onChange={onLanguageChange} busy={languageBusy} />}
            {step !== "done" && (
              <button type="button" className="btn btn-sm btn-ghost onb-skip" onClick={() => finish()}>{t("跳过引导", "Skip setup")}</button>
            )}
          </div>
          <div
            className="onb-progress"
            role="progressbar"
            aria-valuemin={1}
            aria-valuemax={STEPS.length}
            aria-valuenow={stepIdx + 1}
          >
            {STEPS.map((s, i) => (
              <span key={s} className={`onb-progress-seg ${i <= stepIdx ? "on" : ""}`} />
            ))}
          </div>
        </header>

        <div className="onb-body" ref={bodyRef} data-allow-scroll="true" key={step.startsWith("intro-") ? "intro" : step}>
          {step === "intro-talk" || step === "intro-drive" || step === "intro-agent"
            ? renderIntro(step)
            : step === "sdk"
              ? renderSdk()
              : step === "provider"
                ? renderProvider()
                : step === "wake"
                  ? renderWake()
                  : renderDone()}
        </div>

        <footer className="onb-foot">
          {stepIdx > 0 ? (
            <button type="button" className="btn btn-ghost" onClick={() => go(-1)}>{t("上一步", "Back")}</button>
          ) : (
            <span />
          )}
          <div className="row nowrap" style={{ gap: 12 }}>
            {providerBlocked && <span className="onb-foot-hint">{providerChoice === "chatgpt" ? t("请登录并选择「使用 GPT」", "Sign in and select Use GPT") : t("填入密钥后才能继续", "Enter a key to continue")}</span>}
            <button
              type="button"
              className="btn btn-primary onb-next"
              disabled={nextDisabled}
              onClick={() => void handleNext()}
            >
              {nextLabel}
            </button>
          </div>
        </footer>
      </div>
    </div>
  );
};
