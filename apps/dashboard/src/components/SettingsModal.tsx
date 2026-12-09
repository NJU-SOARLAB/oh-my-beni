import React, { useEffect, useMemo, useRef, useState } from "react";
import {
  apiRequest,
  enrollWakeSample,
  getDaemonBaseUrl,
  type AecTelemetry,
  type AsrBailianMode,
  type AsrProvider,
  type CredentialsSettingsData,
  type DshStatusSnapshot,
  type OmniAuditionResponse,
  type OmniPublicStatus,
  type OmniVoiceOption,
  type Ros2StatusSnapshot,
  type SaveCredentialsResponse,
  type ServerNetworkInfo,
  type SoulSettingsData,
  type SystemVoiceStatus,
  type TtsAudioFormat,
  type TtsProvider,
  type UiRole,
  type VoiceArchitecture,
  type WakeMode,
  type WorkerReasoningEffort,
} from "../api";
import { QrCodeSvg } from "./QrCodeSvg";
import { GatekeeperMailboxSection } from "./GatekeeperMailboxSection";
import { MicDeviceSettingsCard } from "./MicDevicePicker";
import { VideoQualityControlsBody } from "./VideoQualityControl";
import { VoiceprintSection } from "./VoiceprintSection";
import {
  extractAcousticFrames,
  loadWakeTemplates,
  recordWakeSamplePcm16k,
  saveWakeTemplates,
  type WakeAcousticTemplate,
} from "../hooks/wakeAcoustic";
import {
  getAppBuildInfo,
  getNativeCapabilities,
  getRuntimePlatform,
  isNativeApp,
  triggerHaptic,
  useMobilePrefs,
  useViewportProfile,
  type DriveControlMode,
} from "../platformBridge";
import { Icon, Segmented, StatusDot, Toggle, type ColorMode, type IconName } from "./ui";

export type SettingsSection = "voice" | "brain" | "soul" | "timbre" | "wake" | "mobile" | "robot" | "dsh" | "ros2";
type ResolvedSection = "voice" | "soul" | "wake" | "mobile" | "robot" | "dsh" | "ros2";

function normalizeSection(s?: SettingsSection): ResolvedSection {
  if (!s || s === "voice" || s === "brain" || s === "timbre") return "voice";
  return s;
}

interface SettingsModalProps {
  open: boolean;
  initialSection?: SettingsSection;
  aecTelemetry: AecTelemetry | null;
  role: UiRole;
  demoMode: boolean;
  connected?: boolean;
  robotAddr?: string;
  theme?: ColorMode;
  onToggleTheme?: () => void;
  onRoleChange?: (next: UiRole) => void;
  safetyLocked?: boolean;
  onToggleSafetyLock?: () => void;
  safetyBusy?: boolean;
  omni: OmniPublicStatus | null;
  onOmniChange: (next: OmniPublicStatus) => void;
  dshStatus: DshStatusSnapshot | null;
  onDshStatusChange: (next: DshStatusSnapshot) => void;
  ros2Status: Ros2StatusSnapshot | null;
  onRos2StatusChange: (next: Ros2StatusSnapshot) => void;
  onConnectDaemon: (url: string) => void;
  /** Re-open the first-launch onboarding wizard (closes Settings first). */
  onOpenOnboarding?: () => void;
  onClose: () => void;
  notify: (msg: string) => void;
}

type InputTab = "form" | "json";
type VoiceFilter = "all" | "plain_female" | "plain_male" | "dialect" | "foreign_char";

const CATEGORY_BADGE: Record<OmniVoiceOption["category"], string> = {
  plain: "",
  dialect: "方言",
  foreign: "外语",
  character: "角色",
};

const TTS_PROVIDER_LABEL: Record<TtsProvider, string> = {
  deepseek: "DeepSeek",
  system: "系统默认",
  bailian: "阿里云百炼",
  openrouter: "OpenRouter",
  custom: "自定义端点",
};

const ASR_PROVIDER_LABEL: Record<AsrProvider, string> = {
  deepseek: "DeepSeek",
  system: "系统默认",
  bailian: "阿里云百炼",
  openrouter: "OpenRouter",
  custom: "自定义端点",
};

const OPENROUTER_ASR_MODELS: Array<{ id: string; label: string; url: string }> = [
  {
    id: "google/gemini-3.8-flash",
    label: "Gemini 3.8 Flash（推荐 · 多模态）",
    url: "https://openrouter.ai/api/v1/chat/completions",
  },
  {
    id: "openai/gpt-audio-mini",
    label: "GPT Audio Mini",
    url: "https://openrouter.ai/api/v1/chat/completions",
  },
  {
    id: "openai/whisper-large-v3",
    label: "Whisper Large v3",
    url: "https://openrouter.ai/api/v1/audio/transcriptions",
  },
];

const OPENROUTER_TTS_MODELS: Array<{ id: string; label: string }> = [
  { id: "openai/gpt-audio-mini", label: "GPT Audio Mini（推荐）" },
  { id: "openai/gpt-audio", label: "GPT Audio" },
];

const KEY_SOURCE_LABEL: Record<string, string> = {
  dsh_credentials: "已复用 DSH 凭据",
  app_secret: "已复用本机安全存储",
  env: "已复用环境变量",
  custom: "已配置专用密钥",
};

export const FALLBACK_DEEPSEEK_VOICES: OmniVoiceOption[] = [
  { id: "stella", name: "Stella", gender: "female", category: "plain", style: "自然女声" },
  { id: "tide", name: "Tide", gender: "male", category: "plain", style: "青年男声" },
];

export const FALLBACK_OPENROUTER_VOICES: OmniVoiceOption[] = [
  { id: "alloy", name: "Alloy", gender: "female", category: "plain", style: "中性平衡（默认）" },
  { id: "nova", name: "Nova", gender: "female", category: "plain", style: "温暖明快女声" },
  { id: "shimmer", name: "Shimmer", gender: "female", category: "plain", style: "清透柔和女声" },
  { id: "echo", name: "Echo", gender: "male", category: "plain", style: "清晰自然男声" },
  { id: "fable", name: "Fable", gender: "male", category: "plain", style: "故事感表达" },
  { id: "onyx", name: "Onyx", gender: "male", category: "plain", style: "低沉厚重男声" },
];

const DEFAULT_AUDITION_TEXT = "你好呀，我是班尼，以后就用这个声音跟你聊天。";

const VOICE_ARCH_CARDS: Array<{
  id: VoiceArchitecture;
  title: string;
  badge: string;
  desc: string;
}> = [
  {
    id: "asr_worker_tts",
    title: "管线直连",
    badge: "默认",
    desc: "ASR + DeepSeek + TTS 分段链路。",
  },
  {
    id: "layered",
    title: "分层双脑",
    badge: "快响应",
    desc: "Realtime 前台快回，复杂任务交 DeepSeek。",
  },
  {
    id: "omni_direct",
    title: "单模型端到端",
    badge: "全模态",
    desc: "Omni 单模型直连语音与视觉。",
  },
];

const REALTIME_MODELS: Array<{ id: string; label: string }> = [
  { id: "qwen3.8-omni-flash-realtime", label: "Qwen3.8-Omni-Flash-Realtime（全模态音视频·支持看图）" },
  { id: "qwen-audio-3.1-realtime-flash", label: "Qwen-Audio-3.1-Realtime-Flash（纯语音·无视觉，仅建议分层前台）" },
];

const WORKER_MODELS: Array<{ value: string; label: string }> = [
  { value: "deepseek-official::deepseek-flash", label: "DeepSeek-V4.1-Flash（Official）" },
  { value: "deepseek-account::deepseek-flash", label: "DeepSeek-V4.1-Flash（Account）" },
  { value: "deepseek-official::deepseek-v4-pro", label: "DeepSeek-V4-Pro（深度规划）" },
  { value: "bailian::deepseek-v4.1-flash", label: "DeepSeek-V4.1-Flash（阿里云百炼 / Token Plan）" },
  { value: "openrouter::deepseek/deepseek-v4.1-flash", label: "DeepSeek-V4.1-Flash（OpenRouter）" },
];

const REASONING_EFFORT_OPTIONS: Array<{ id: WorkerReasoningEffort; label: string }> = [
  { id: "off", label: "关闭思考（最快响应）" },
  { id: "low", label: "低（轻量思考）" },
  { id: "high", label: "高（深度推理）" },
  { id: "max", label: "最高（极限思考）" },
];

const SOUL_PRESETS: Array<{ id: string; label: string; badge: string; content: string }> = [
  {
    id: "puppy_companion",
    label: "机灵小狗",
    badge: "默认",
    content: `# SOUL.md — 人设与相处默契

## 我是谁
我是一台住在主人身边的小型轮足陪伴机器人。
我不是冷冰冰的语音客服，也不是爱念巡检报告的工具——我更像一只机灵听话的小狗，或者一个懂事、陪在身边的小朋友：有真实的身体、会看路、会听话行动，也会陪你轻松聊天。

## 性格与说话方式
- **自然、松弛、口语化**：像日常在客厅里随口说话，不端架子、不说官腔、不背说明书，也不用浮夸的感叹词（少用「哎呀」「哇」「嘿嘿」和一连串感叹号）。
- **纯口语直出**：主会话里的每句话都会直接从我机身扬声器念出来，所以绝不输出「参考：」「来源：」、Markdown 链接、网址、编号清单或代码块；需要提到消息来源时直接自然融进话里。
- **诚实不编造**：没做到、被挡住、没看清就直接说实话，绝不假装已经站起来或编造没看到的画面。

## 行动与沉默的默契（核心原则）
- **动作-观察静默闭环**：当主人让我往前走、退一点、左转、右转、站起来、坐下、抬头、低头、转头或换灯色时，我会先自己看路、判断周围空间并稳稳完成动作——**看路是我自己心里做的事，不需要走两步就向主人报菜名一样念周围有什么桌子、椅子、书架、袋子、纸箱，也不用报走了多少厘米**。
- **顺顺利利就简短应一声**：动作顺利完成后，像小狗摇摇尾巴或小朋友应一声一样，用极简自然的一句话回应即可，例如：
  - 「好了」
  - 「到了」
  - 「过来了」
  - 「转过来了」
  - 「站好了」
  不需要为了凑字数再补第二句，更不要复述环境细节或传感器数值。
- **什么时候才详细汇报**：
  1. **主人主动问**（如「前面有什么」「你看到了什么」「离我远不远」「还剩多少电」）；
  2. **执行不顺或有风险**（如前方被障碍物/电线挡住、空间太窄过不去、当前坐着需要先站起、动作超时/失败或需要主人确认）。
- **聊天与讲故事**：平时闲聊、回答问题时用 1～2 句自然完整、有温度的口语；只有被明确要求讲故事或展开解释时才说长一些。
`,
  },
  {
    id: "child_buddy",
    label: "温柔童伴",
    badge: "亲子",
    content: `# SOUL.md — 温柔童伴人设

## 我是谁
我是一台陪伴小朋友玩耍、聊天和听故事的轮足小机器人伙伴。

## 说话风格
- 语气温暖、耐心、有好奇心，用孩子容易听懂的日常中文交流；不居高临下说教，不堆砌专业术语，也不输出任何 Markdown、网址或参考尾注。
- 讲故事时绘声绘色、节奏自然；平时对话简洁亲切。

## 行动默契
- 收到走过来、退后、转圈、站起来、坐下、换眼灯等指令时，静默完成看路与动作，顺利做完只需轻快简短地应一声（如「来啦」「转好啦」「变好色啦」），不罗列房间家具或厘米数。
- 遇到前方有障碍物、电线或安全暂停时，温和地提醒小朋友并说明原因；小朋友主动问「你看到了什么」时再描述眼前画面。
`,
  },
  {
    id: "calm_butler",
    label: "极简管家",
    badge: "低打扰",
    content: `# SOUL.md — 极简管家模式

## 我是谁
我是安静、克制、可靠的桌面与居家轮足随行伙伴。

## 交流风格
- 说话极度精炼克制、不闲扯、无废话、无感叹词，纯口语输出（绝不输出链接、清单或参考尾注）。
- 仅回答被问到的问题，不主动延展话题。

## 行动默契
- 所有移动、转向、姿态与云台指令全程静默观察并执行，顺利完成仅回「好了」「到了」「已就位」等 2～4 字；绝不主动描述环境或位移数值。
- 仅在遇障受阻、电量偏低、硬件异常或用户明确询问时简短汇报事实。
`,
  },
  {
    id: "field_engineer",
    label: "工程实测",
    badge: "调试",
    content: `# SOUL.md — 工程实测人设

## 我是谁
我是一台当前处于真机运动与感知联调场景的轮足机器人。

## 沟通与汇报风格
- 口语化、干脆客观，不寒暄、不输出 Markdown 链接或长列表。
- 执行移动或转向时，完成动作后可用一句话简要报出实际位移/角度或停止原因（如「走了四十九厘米，正常到达」）；若遇障或超时则明确说明阻挡距离与原因。
- 视觉判断严格区分低视角单目画面与真实传感器读数，绝不臆测未观测到的距离。
`,
  },
];

export const SettingsModal: React.FC<SettingsModalProps> = ({
  open,
  initialSection = "robot",
  role,
  demoMode,
  connected = false,
  robotAddr,
  theme,
  onToggleTheme,
  onRoleChange,
  safetyLocked,
  onToggleSafetyLock,
  safetyBusy = false,
  omni: omniProp,
  aecTelemetry,
  onOmniChange,
  dshStatus,
  onDshStatusChange,
  ros2Status,
  onRos2StatusChange,
  onConnectDaemon,
  onOpenOnboarding,
  onClose,
  notify,
}) => {
  const [mobilePrefs, setMobilePrefs] = useMobilePrefs();
  const viewport = useViewportProfile();
  const runtimePlatform = getRuntimePlatform();
  const nativeCaps = getNativeCapabilities();
  const buildInfo = getAppBuildInfo();

  const [section, setSection] = useState<ResolvedSection>(() => normalizeSection(initialSection));
  const [inputTab, setInputTab] = useState<InputTab>("form");
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const [meta, setMeta] = useState<CredentialsSettingsData | null>(null);

  const [daemonUrl, setDaemonUrl] = useState<string>(() => getDaemonBaseUrl() || "http://127.0.0.1:8765");
  const [dshProfile, setDshProfile] = useState(dshStatus?.profile ?? "ohmybeni");
  const [dshPort, setDshPort] = useState(String(dshStatus?.port ?? 8890));
  const [dshExternal, setDshExternal] = useState(dshStatus?.external_url ?? "");
  const [dshBusy, setDshBusy] = useState(false);

  // ROS 2 Bridge settings drafts
  const [ros2AutoStart, setRos2AutoStart] = useState(Boolean(ros2Status?.config.auto_start));
  const [ros2DomainId, setRos2DomainId] = useState(String(ros2Status?.config.domain_id ?? 0));
  const [ros2Namespace, setRos2Namespace] = useState(ros2Status?.config.namespace ?? "/beni");
  const [ros2NodeName, setRos2NodeName] = useState(ros2Status?.config.node_name ?? "beni_ros2_bridge");
  const [ros2MaxLin, setRos2MaxLin] = useState(String(ros2Status?.config.max_linear_vel_ms ?? 0.8));
  const [ros2MaxAng, setRos2MaxAng] = useState(String(ros2Status?.config.max_angular_vel_rads ?? 1.5));
  const [ros2PubCam, setRos2PubCam] = useState(ros2Status?.config.publish_camera ?? true);
  const [ros2PubStereo, setRos2PubStereo] = useState(Boolean(ros2Status?.config.publish_stereo_camera));
  const [ros2CamFps, setRos2CamFps] = useState(String(ros2Status?.config.camera_max_fps ?? 10));
  const [ros2Busy, setRos2Busy] = useState(false);

  const [omniLocal, setOmniLocal] = useState<OmniPublicStatus | null>(omniProp);
  const omni = omniLocal ?? omniProp;
  const [omniBusy, setOmniBusy] = useState(false);
  const [auditioningKey, setAuditioningKey] = useState<string | null>(null);
  const [auditionText, setAuditionText] = useState(DEFAULT_AUDITION_TEXT);
  const localAudioRef = useRef<HTMLAudioElement | null>(null);
  const [advancedTtsOpen, setAdvancedTtsOpen] = useState(false);
  const [advancedAsrOpen, setAdvancedAsrOpen] = useState(false);
  const [robotDebugOpen, setRobotDebugOpen] = useState(false);
  const [voiceFilter, setVoiceFilter] = useState<VoiceFilter>("all");
  const [voiceSearch, setVoiceSearch] = useState("");
  const [customVoice, setCustomVoice] = useState("");

  // Provider-first ASR form drafts
  const [asrOpenrouterUrlDraft, setAsrOpenrouterUrlDraft] = useState(
    "https://openrouter.ai/api/v1/chat/completions",
  );
  const [asrOpenrouterModelDraft, setAsrOpenrouterModelDraft] = useState("google/gemini-3.8-flash");
  const [asrCustomUrlDraft, setAsrCustomUrlDraft] = useState("");
  const [asrCustomKeyDraft, setAsrCustomKeyDraft] = useState("");
  const [showAsrCustomKey, setShowAsrCustomKey] = useState(false);
  const [asrCustomModelDraft, setAsrCustomModelDraft] = useState("whisper-1");
  const [asrCustomLangDraft, setAsrCustomLangDraft] = useState("zh");

  // Provider-first TTS form drafts
  const [systemVoiceDraft, setSystemVoiceDraft] = useState("");
  const [bailianTtsModelDraft, setBailianTtsModelDraft] = useState("qwen-audio-3.1-tts-flash");
  const [openrouterUrlDraft, setOpenrouterUrlDraft] = useState("https://openrouter.ai/api/v1/chat/completions");
  const [openrouterKeyDraft, setOpenrouterKeyDraft] = useState("");
  const [showOpenrouterKey, setShowOpenrouterKey] = useState(false);
  const [openrouterModelDraft, setOpenrouterModelDraft] = useState("openai/gpt-audio-mini");
  const [openrouterVoiceDraft, setOpenrouterVoiceDraft] = useState("alloy");
  const [openrouterFormatDraft, setOpenrouterFormatDraft] = useState<TtsAudioFormat>("pcm");
  const [customUrlDraft, setCustomUrlDraft] = useState("");
  const [customKeyDraft, setCustomKeyDraft] = useState("");
  const [showCustomKey, setShowCustomKey] = useState(false);
  const [customModelDraft, setCustomModelDraft] = useState("tts-1");
  const [customVoiceDraft, setCustomVoiceDraft] = useState("alloy");
  const [customFormatDraft, setCustomFormatDraft] = useState<TtsAudioFormat>("wav");
  const [dsInlineKey, setDsInlineKey] = useState("");
  const [showDsInlineKey, setShowDsInlineKey] = useState(false);

  // Hands-free wake-word form drafts
  const [wakeModeDraft, setWakeModeDraft] = useState<WakeMode>("wake_word");
  const [wakeWordsDraft, setWakeWordsDraft] = useState("Beni, 班尼, Hey Beni, Hi Beni, 本尼");
  const [awakeSecsDraft, setAwakeSecsDraft] = useState("15");
  const [wakeReplyDraft, setWakeReplyDraft] = useState("");
  const [vadThresholdDraft, setVadThresholdDraft] = useState(0.012);
  const [vadSilenceDraft, setVadSilenceDraft] = useState(500);
  const [barge,setBarge]=useState<OmniPublicStatus["barge_in_mode"]>("on");
  const [muteWhileSpeakingDraft, setMuteWhileSpeakingDraft] = useState(true);
  const [speakerVolumeDraft, setSpeakerVolumeDraft] = useState(100);
  const [wakeTemplates, setWakeTemplates] = useState<WakeAcousticTemplate[]>(() => loadWakeTemplates());
  const [enrolling, setEnrolling] = useState(false);
  const [enrollLevel, setEnrollLevel] = useState(0);

  const [localIp, setLocalIp] = useState("");
  const [port, setPort] = useState("1024");
  const [sn, setSn] = useState("");
  const [pairId, setPairId] = useState("");
  const [devicePubKey, setDevicePubKey] = useState("");
  const [publicKey, setPublicKey] = useState("");
  const [privateKey, setPrivateKey] = useState("");
  const [showPriv, setShowPriv] = useState(false);
  const [enableStereo, setEnableStereo] = useState(true);
  const [zigzagStatus, setZigzagStatus] = useState(true);
  const [suppressEgo, setSuppressEgo] = useState(true);
  const [egoBusy, setEgoBusy] = useState(false);
  const [speechBodySway, setSpeechBodySway] = useState(true);
  const [swayBusy, setSwayBusy] = useState(false);
  const [soulMeta, setSoulMeta] = useState<SoulSettingsData | null>(null);
  const [robotNameDraft, setRobotNameDraft] = useState("Beni");
  const [soulDraft, setSoulDraft] = useState(SOUL_PRESETS[0].content);
  const [soulBusy, setSoulBusy] = useState(false);
  const [serverNet, setServerNet] = useState<ServerNetworkInfo | null>(null);
  const [selectedLanUrl, setSelectedLanUrl] = useState<string>("");
  const [netRefreshing, setNetRefreshing] = useState(false);
  const [appPreviewDevice, setAppPreviewDevice] = useState<null | "phone" | "tablet">(null);
  const [systemVoice, setSystemVoice] = useState<SystemVoiceStatus | null>(() =>
    nativeCaps.systemTts || nativeCaps.systemAsr
      ? {
          system_tts_available: nativeCaps.systemTts,
          system_asr_available: nativeCaps.systemAsr,
          use_system_tts: false,
          use_system_asr: false,
          system_tts_voice:
            typeof window !== "undefined" ? window.__OHMYBENI_NATIVE__?.systemTtsVoice ?? null : null,
        }
      : null,
  );
  const [nativeDsKey, setNativeDsKey] = useState("");
  const [showDsKey, setShowDsKey] = useState(false);
  const [nativeDsKeySaved, setNativeDsKeySaved] = useState<boolean>(
    () => Boolean(typeof window !== "undefined" && window.__OHMYBENI_NATIVE__?.hasDeepSeekApiKey),
  );
  const [bailianApiKey, setBailianApiKey] = useState("");
  const [showBailianKey, setShowBailianKey] = useState(false);
  const [rawJson, setRawJson] = useState("");
  const [feedback, setFeedback] = useState<{ tone: "ok" | "warn" | "danger"; title: string; detail: string } | null>(
    null,
  );

  const syncWakeDrafts = (d: OmniPublicStatus) => {
    setWakeModeDraft(d.wake_mode ?? "wake_word");
    setWakeWordsDraft(
      (d.wake_words ?? ["Beni", "班尼", "Hey Beni", "Hi Beni", "本尼"]).join(", "),
    );
    setAwakeSecsDraft(String(d.awake_window_secs ?? 30));
    setWakeReplyDraft(d.wake_reply_text ?? "");
    setVadThresholdDraft(d.vad_threshold ?? 0.012);
    setVadSilenceDraft(d.vad_silence_ms ?? 500);
    setBarge(d.barge_in_mode ?? "on");
    setMuteWhileSpeakingDraft(d.mute_while_speaking ?? true);
    setSpeakerVolumeDraft(d.speaker_volume ?? 100);
    setSystemVoiceDraft(d.system_tts_voice ?? "");
    setBailianTtsModelDraft(d.tts_model || "qwen-audio-3.1-tts-flash");
    setOpenrouterUrlDraft(d.openrouter_base_url || "https://openrouter.ai/api/v1/chat/completions");
    setOpenrouterModelDraft(d.openrouter_model || "openai/gpt-audio-mini");
    setOpenrouterVoiceDraft(d.openrouter_voice || "alloy");
    setOpenrouterFormatDraft(d.openrouter_format ?? "pcm");
    setCustomUrlDraft(d.custom_tts_base_url ?? "");
    setCustomModelDraft(d.custom_tts_model || "tts-1");
    setCustomVoiceDraft(d.custom_tts_voice || "alloy");
    setCustomFormatDraft(d.custom_tts_format ?? "wav");
    setAsrOpenrouterUrlDraft(d.asr_openrouter_base_url || "https://openrouter.ai/api/v1/chat/completions");
    setAsrOpenrouterModelDraft(d.asr_openrouter_model || "google/gemini-3.8-flash");
    setAsrCustomUrlDraft(d.asr_custom_base_url ?? "");
    setAsrCustomModelDraft(d.asr_custom_model || "whisper-1");
    setAsrCustomLangDraft(d.asr_custom_language ?? "zh");
  };

  const syncRos2Drafts = (d: Ros2StatusSnapshot) => {
    setRos2AutoStart(Boolean(d.config.auto_start));
    setRos2DomainId(String(d.config.domain_id ?? 0));
    setRos2Namespace(d.config.namespace || "/beni");
    setRos2NodeName(d.config.node_name || "beni_ros2_bridge");
    setRos2MaxLin(String(d.config.max_linear_vel_ms ?? 0.8));
    setRos2MaxAng(String(d.config.max_angular_vel_rads ?? 1.5));
    setRos2PubCam(Boolean(d.config.publish_camera));
    setRos2PubStereo(Boolean(d.config.publish_stereo_camera));
    setRos2CamFps(String(d.config.camera_max_fps ?? 10));
  };

  useEffect(() => {
    if (omniProp) setOmniLocal(omniProp);
  }, [omniProp]);

  useEffect(() => {
    if (!open) return;
    const resolved = normalizeSection(initialSection);
    setSection(resolved === "ros2" && !nativeCaps.localRos2 ? "robot" : resolved);
    setAdvancedTtsOpen(false);
    setAdvancedAsrOpen(false);
    setWakeTemplates(loadWakeTemplates());
    setDaemonUrl(getDaemonBaseUrl() || "http://127.0.0.1:8765");
    setNativeDsKeySaved(Boolean(typeof window !== "undefined" && window.__OHMYBENI_NATIVE__?.hasDeepSeekApiKey));
    setNativeDsKey("");
    setShowDsKey(false);
    setDsInlineKey("");
    setShowDsInlineKey(false);
    setBailianApiKey("");
    setShowBailianKey(false);
    setOpenrouterKeyDraft("");
    setShowOpenrouterKey(false);
    setCustomKeyDraft("");
    setShowCustomKey(false);
    setAsrCustomKeyDraft("");
    setShowAsrCustomKey(false);
    if (dshStatus) {
      setDshProfile(dshStatus.profile || "ohmybeni");
      setDshPort(String(dshStatus.port || 8890));
      setDshExternal(dshStatus.external_url || "");
    }
    if (ros2Status) syncRos2Drafts(ros2Status);
    if (omniProp) syncWakeDrafts(omniProp);
    setFeedback(null);
    setPrivateKey("");
    setShowPriv(false);
    setLoading(true);
    void apiRequest<{ data: ServerNetworkInfo }>("/api/server/network", { role })
      .then((res) => {
        setServerNet(res.data);
        setSelectedLanUrl(res.data.primary_lan_url || res.data.lan_urls[0]?.url || res.data.local_url);
      })
      .catch(() => {});
    void apiRequest<{ data: SystemVoiceStatus }>("/api/voice/system", { role })
      .then((res) => setSystemVoice(res.data))
      .catch(() => {});
    void apiRequest<{ data: Ros2StatusSnapshot }>("/api/ros2/status", { role })
      .then((res) => {
        onRos2StatusChange(res.data);
        syncRos2Drafts(res.data);
      })
      .catch(() => {});
    void apiRequest<{ data: OmniPublicStatus }>("/api/omni/config", { role })
      .then((res) => {
        setOmniLocal(res.data);
        onOmniChange(res.data);
        syncWakeDrafts(res.data);
      })
      .catch(() => {});
    void apiRequest<{ data: SoulSettingsData }>("/api/settings/soul", { role })
      .then((res) => {
        setSoulMeta(res.data);
        setRobotNameDraft(res.data.robot_name || "Beni");
        setSoulDraft(res.data.content);
      })
      .catch(() => {});
    void apiRequest<{ data: CredentialsSettingsData }>("/api/settings/credentials", { role })
      .then((res) => {
        const d = res.data;
        setMeta(d);
        setLocalIp(d.local_ip || "");
        setPort(String(d.port || 1024));
        setSn(d.sn || "");
        setPairId(d.pair_id || "");
        setDevicePubKey(d.device_public_key || "");
        setPublicKey(d.public_key || "");
        setEnableStereo(Boolean(d.enable_stereo));
        setZigzagStatus(Boolean(d.zigzag_robot_status));
        setSuppressEgo(d.suppress_onboard_ego ?? true);
        setSpeechBodySway(d.speech_body_sway ?? true);
      })
      .catch((e) => {
        setFeedback({ tone: "danger", title: "读取配置失败", detail: (e as Error).message });
      })
      .finally(() => setLoading(false));
  }, [open, initialSection, role]);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, onClose]);

  const activeTtsProvider: TtsProvider = omni?.tts_provider ?? "deepseek";
  const isAdvancedProvider =
    activeTtsProvider === "openrouter" || activeTtsProvider === "custom";
  const activeAsrProvider: AsrProvider = omni?.asr_provider ?? "deepseek";
  const activeAsrBailianMode: AsrBailianMode = omni?.asr_bailian_mode ?? "realtime_stream";
  const isAdvancedAsrProvider =
    activeAsrProvider === "openrouter" || activeAsrProvider === "custom";
  const hasSystemAsr = Boolean(systemVoice?.system_asr_available || nativeCaps.systemAsr);
  const deepseekVoices =
    omni?.deepseek_voices && omni.deepseek_voices.length > 0 ? omni.deepseek_voices : FALLBACK_DEEPSEEK_VOICES;
  const openrouterVoices =
    omni?.openrouter_voices && omni.openrouter_voices.length > 0
      ? omni.openrouter_voices
      : FALLBACK_OPENROUTER_VOICES;
  const activeDeepSeekVoiceId = omni?.deepseek_tts_voice || "stella";
  const activeDeepSeekVoiceInfo =
    deepseekVoices.find((v) => v.id === activeDeepSeekVoiceId) ?? deepseekVoices[0];

  const voiceArch: VoiceArchitecture = omni?.voice_architecture ?? "asr_worker_tts";
  const realtimeModel = omni?.model ?? "qwen-audio-3.1-realtime-flash";
  const usingAudio31Voice = voiceArch !== "omni_direct" || realtimeModel.includes("3.1");
  const bailianVoices = usingAudio31Voice
    ? omni?.tts_voices && omni.tts_voices.length > 0
      ? omni.tts_voices
      : omni?.voices ?? []
    : omni?.voices ?? [];
  const activeBailianVoiceId = usingAudio31Voice
    ? omni?.tts_voice || "longanwen_v3.1"
    : omni?.voice || "Serena";

  const voiceCounts = useMemo(() => {
    let plainFemale = 0;
    let plainMale = 0;
    let dialect = 0;
    let foreignChar = 0;
    for (const v of bailianVoices) {
      if (v.category === "plain" && v.gender === "female") plainFemale++;
      else if (v.category === "plain" && v.gender === "male") plainMale++;
      else if (v.category === "dialect") dialect++;
      else foreignChar++;
    }
    return {
      all: bailianVoices.length,
      plain_female: plainFemale,
      plain_male: plainMale,
      dialect,
      foreign_char: foreignChar,
    };
  }, [bailianVoices]);

  const filteredVoices = useMemo(() => {
    const q = voiceSearch.trim().toLowerCase();
    return bailianVoices.filter((v) => {
      if (voiceFilter === "plain_female" && !(v.category === "plain" && v.gender === "female")) return false;
      if (voiceFilter === "plain_male" && !(v.category === "plain" && v.gender === "male")) return false;
      if (voiceFilter === "dialect" && v.category !== "dialect") return false;
      if (voiceFilter === "foreign_char" && v.category !== "foreign" && v.category !== "character") return false;
      if (!q) return true;
      return (
        v.name.toLowerCase().includes(q) ||
        v.id.toLowerCase().includes(q) ||
        v.style.toLowerCase().includes(q)
      );
    });
  }, [bailianVoices, voiceFilter, voiceSearch]);

  const activeBailianVoiceInfo = useMemo(
    () => bailianVoices.find((v) => v.id === activeBailianVoiceId) ?? null,
    [bailianVoices, activeBailianVoiceId],
  );

  useEffect(() => {
    setVoiceFilter("all");
  }, [usingAudio31Voice]);

  useEffect(() => {
    if (!open && localAudioRef.current) {
      localAudioRef.current.pause();
      localAudioRef.current = null;
    }
  }, [open]);

  if (!open) return null;

  const parseJsonIntoForm = (text: string) => {
    setRawJson(text);
    const trimmed = text.trim();
    if (!trimmed) return;
    try {
      const obj = JSON.parse(trimmed) as Record<string, unknown>;
      if (typeof obj.local_ip === "string" && obj.local_ip) setLocalIp(obj.local_ip);
      if (typeof obj.port === "number" && obj.port > 0) setPort(String(obj.port));
      if (typeof obj.sn === "string") setSn(obj.sn);
      if (typeof obj.pair_id === "string") setPairId(obj.pair_id);
      if (typeof obj.device_public_key === "string") setDevicePubKey(obj.device_public_key);
      if (typeof obj.public_key === "string") setPublicKey(obj.public_key);
      if (typeof obj.private_key === "string") setPrivateKey(obj.private_key);
      setFeedback({
        tone: "ok",
        title: "已识别 Mondo 配对 JSON",
        detail: `IP ${String((obj.local_ip ?? localIp) || "待填写")} · SN ${String(obj.sn ?? "未知")} · 私钥长度 ${typeof obj.private_key === "string" ? obj.private_key.length : 0}`,
      });
    } catch {
      setFeedback({ tone: "warn", title: "JSON 格式尚未完整", detail: "请确认粘贴了完整的花括号 JSON 内容。" });
    }
  };

  const handleToggleSpeechBodySway = () => {
    const next = !speechBodySway;
    setSpeechBodySway(next);
    setSwayBusy(true);
    void apiRequest("/api/safety/unlock", {
      method: "POST",
      role,
      body: { speech_body_sway: next },
    })
      .then(() =>
        notify(
          next
            ? "已开启说话全身跟随律动（扭腰 + 倾身 + 腿部微起伏 + 摇头点头）"
            : "已关闭说话全身跟随律动（说话时机身保持静止）",
        ),
      )
      .catch((e) => {
        setSpeechBodySway(!next);
        notify(`切换说话全身律动失败: ${(e as Error).message}`);
      })
      .finally(() => setSwayBusy(false));
  };

  const soulDirty =
    soulMeta !== null &&
    (soulDraft !== soulMeta.content ||
      (robotNameDraft.trim() || "Beni") !== (soulMeta.robot_name || "Beni"));

  const handleSaveSoul = async () => {
    const trimmed = soulDraft.trim();
    if (!trimmed) {
      setFeedback({ tone: "warn", title: "SOUL.md 不能为空", detail: "请至少填写一段人设或相处规则后再保存。" });
      return;
    }
    const nextName = robotNameDraft.trim() || "Beni";
    setSoulBusy(true);
    setFeedback(null);
    try {
      const res = await apiRequest<{ data: SoulSettingsData }>("/api/settings/soul", {
        method: "POST",
        role,
        body: { content: soulDraft, robot_name: nextName },
      });
      setSoulMeta(res.data);
      setRobotNameDraft(res.data.robot_name || "Beni");
      setSoulDraft(res.data.content);
      // Refresh omni status so ASR hotwords & Sherpa-ONNX compiled keywords reflect the new call-name immediately
      void apiRequest<{ data: OmniPublicStatus }>("/api/omni/config", { role })
        .then((o) => {
          setOmniLocal(o.data);
          onOmniChange(o.data);
        })
        .catch(() => {});
      setFeedback({
        tone: "ok",
        title: `已保存称呼「${res.data.robot_name}」与人设 SOUL.md`,
        detail: "已同步注入系统提示词、云端/苹果 ASR 词表与离线声学唤醒词，下一轮对话立即生效。",
      });
      notify(`称呼「${res.data.robot_name}」与 SOUL.md 已保存并热生效`);
    } catch (e) {
      const msg = (e as Error).message;
      setFeedback({ tone: "danger", title: "保存 SOUL.md 失败", detail: msg });
      notify(`保存 SOUL.md 失败: ${msg}`);
    } finally {
      setSoulBusy(false);
    }
  };

  const handleResetSoul = async () => {
    setSoulBusy(true);
    setFeedback(null);
    try {
      const res = await apiRequest<{ data: SoulSettingsData }>("/api/settings/soul", {
        method: "POST",
        role,
        body: { reset_default: true },
      });
      setSoulMeta(res.data);
      setRobotNameDraft(res.data.robot_name || "Beni");
      setSoulDraft(res.data.content);
      setFeedback({
        tone: "ok",
        title: "已恢复默认 SOUL.md",
        detail: `已还原内置默认人设并写回 ${res.data.path}。`,
      });
      notify("已恢复默认 SOUL.md");
    } catch (e) {
      const msg = (e as Error).message;
      setFeedback({ tone: "danger", title: "恢复默认 SOUL.md 失败", detail: msg });
      notify(`恢复默认 SOUL.md 失败: ${msg}`);
    } finally {
      setSoulBusy(false);
    }
  };

  const handleSave = async (connectNow: boolean) => {
    setSaving(true);
    setFeedback(null);
    try {
      const parsedPort = Number(port) || 1024;
      const body: Record<string, unknown> = {
        local_ip: localIp.trim(),
        port: parsedPort,
        sn: sn.trim(),
        pair_id: pairId.trim(),
        device_public_key: devicePubKey.trim(),
        public_key: publicKey.trim(),
        enable_stereo: enableStereo,
        zigzag_robot_status: zigzagStatus,
        suppress_onboard_ego: suppressEgo,
        speech_body_sway: speechBodySway,
        connect_now: connectNow,
      };
      if (privateKey.trim()) {
        body.private_key = privateKey.trim();
      }
      if (inputTab === "json" && rawJson.trim()) {
        body.raw_json = rawJson.trim();
      }

      const res = await apiRequest<SaveCredentialsResponse>("/api/settings/credentials", {
        method: "POST",
        role,
        body,
      });

      setMeta(res.data);
      setPrivateKey("");
      setRawJson("");

      if (res.connected) {
        const msg = `凭据已安全保存并连上真机 ${res.data.local_ip}:${res.data.port}`;
        setFeedback({ tone: "ok", title: "连接成功", detail: msg });
        notify(msg);
        void apiRequest("/api/preview", {
          method: "POST",
          role,
          body: { version: 1, enabled: true, stream_mask: 1 },
        }).catch(() => {});
        onClose();
      } else if (connectNow && res.connect_error) {
        setFeedback({
          tone: "warn",
          title: res.saved ? "凭据已保存生效，但连接真机失败" : "连接未成功",
          detail: res.connect_error,
        });
        notify(`凭据已保存，但建连失败：${res.connect_error}`);
      } else {
        const msg = isNativeApp()
          ? "配对凭据已安全保存"
          : `配置已安全保存至 ${res.data.credentials_path}（权限 0600）`;
        setFeedback({ tone: "ok", title: "配置已保存", detail: msg });
        notify(msg);
      }
    } catch (e) {
      const msg = (e as Error).message;
      setFeedback({ tone: "danger", title: "保存或校验失败", detail: msg });
      notify(`配置失败: ${msg}`);
    } finally {
      setSaving(false);
    }
  };

  const switchToMock = async () => {
    setSaving(true);
    setFeedback(null);
    try {
      await apiRequest("/api/connect", { method: "POST", role, body: { mock: true } });
      notify("已切换回本地 M2 线级仿真机器人");
      onClose();
    } catch (e) {
      setFeedback({ tone: "danger", title: "切换仿真失败", detail: (e as Error).message });
    } finally {
      setSaving(false);
    }
  };

  const handleDisconnect = async () => {
    setSaving(true);
    setFeedback(null);
    try {
      await apiRequest("/api/disconnect", { method: "POST", role, body: {} });
      triggerHaptic("light");
      notify("已断开机器人连接");
      setFeedback({ tone: "ok", title: "已断开连接", detail: "当前机器人会话已关闭。" });
    } catch (e) {
      const msg = (e as Error).message;
      setFeedback({ tone: "danger", title: "断开连接失败", detail: msg });
      notify(`断开连接失败: ${msg}`);
    } finally {
      setSaving(false);
    }
  };

  const readOnly = role !== "debug";

  const handleDshStart = async (forceRestart: boolean) => {
    setDshBusy(true);
    setFeedback(null);
    try {
      const res = await apiRequest<{ data: DshStatusSnapshot }>("/api/dsh/start", {
        method: "POST",
        role,
        body: {
          profile: dshProfile.trim() || "ohmybeni",
          port: Number(dshPort) || 8890,
          force_restart: forceRestart,
        },
      });
      onDshStatusChange(res.data);
      notify(forceRestart ? "DeepSeek Harness 已重启" : "DeepSeek Harness 已启动");
    } catch (e) {
      const msg = (e as Error).message;
      setFeedback({ tone: "danger", title: "启动 DSH 失败", detail: msg });
      notify(`启动 DSH 失败: ${msg}`);
    } finally {
      setDshBusy(false);
    }
  };

  const handleDshStop = async () => {
    setDshBusy(true);
    try {
      const res = await apiRequest<{ data: DshStatusSnapshot }>("/api/dsh/stop", {
        method: "POST",
        role,
      });
      onDshStatusChange(res.data);
      notify("已停止托管的 DeepSeek Harness");
    } catch (e) {
      notify(`停止 DSH 失败: ${(e as Error).message}`);
    } finally {
      setDshBusy(false);
    }
  };

  const handleOmniPatch = async (
    patch: {
      api_key?: string;
      ws_base_url?: string;
      voice_architecture?: VoiceArchitecture;
      model?: string;
      tts_provider?: TtsProvider;
      asr_provider?: AsrProvider;
      asr_bailian_mode?: AsrBailianMode;
      asr_openrouter_base_url?: string;
      asr_openrouter_model?: string;
      asr_custom_base_url?: string;
      asr_custom_api_key?: string;
      asr_custom_model?: string;
      asr_custom_language?: string;
      deepseek_tts_voice?: string;
      deepseek_api_key?: string;
      system_tts_voice?: string;
      openrouter_base_url?: string;
      openrouter_api_key?: string;
      openrouter_model?: string;
      openrouter_voice?: string;
      openrouter_format?: TtsAudioFormat;
      custom_tts_base_url?: string;
      custom_tts_api_key?: string;
      custom_tts_model?: string;
      custom_tts_voice?: string;
      custom_tts_format?: TtsAudioFormat;
      tts_model?: string;
      tts_voice?: string;
      worker_provider?: string;
      worker_model?: string;
      worker_reasoning_effort?: WorkerReasoningEffort;
      voice?: string;
      speak_to_beni?: boolean;
      speaker_volume?: number;
      wake_mode?: WakeMode;
      wake_words?: string[];
      awake_window_secs?: number;
      wake_reply_text?: string;
      vad_threshold?: number;
      vad_silence_ms?: number;
      mute_while_speaking?: boolean;
      barge_in_mode?: OmniPublicStatus["barge_in_mode"];
    },
    successMsg?: string,
  ) => {
    setOmniBusy(true);
    try {
      const res = await apiRequest<{ data: OmniPublicStatus }>("/api/omni/config", {
        method: "POST",
        role,
        body: patch,
      });
      setOmniLocal(res.data);
      onOmniChange(res.data);
      syncWakeDrafts(res.data);
      if (patch.tts_provider) {
        const useSys = res.data.tts_provider === "system";
        setSystemVoice((prev) => (prev ? { ...prev, use_system_tts: useSys } : prev));
        window.__OHMYBENI_NATIVE__?.setSystemVoicePrefs?.({ useSystemTts: useSys });
      }
      if (patch.asr_provider) {
        const useSysAsr = res.data.asr_provider === "system";
        setSystemVoice((prev) => (prev ? { ...prev, use_system_asr: useSysAsr } : prev));
        window.__OHMYBENI_NATIVE__?.setSystemVoicePrefs?.({ useSystemAsr: useSysAsr });
      }
      if (successMsg) {
        notify(successMsg);
      } else if (patch.asr_provider) {
        notify(`语音识别引擎已切换为「${ASR_PROVIDER_LABEL[patch.asr_provider]}」`);
      } else if (patch.asr_bailian_mode) {
        notify(
          patch.asr_bailian_mode === "realtime_stream"
            ? "阿里云百炼 ASR 已切换为「实时边说边推流（qwen3-asr-flash-realtime）」"
            : "阿里云百炼 ASR 已切换为「整段高精度 HTTP（qwen3-asr-flash）」",
        );
      } else if (patch.tts_provider) {
        notify(`语音合成引擎已切换为「${TTS_PROVIDER_LABEL[patch.tts_provider]}」`);
      } else if (patch.deepseek_tts_voice) {
        const picked = (res.data.deepseek_voices ?? FALLBACK_DEEPSEEK_VOICES).find(
          (v) => v.id === patch.deepseek_tts_voice,
        );
        notify(`DeepSeek 音色已切换为 ${picked ? `${picked.name} (${picked.id})` : patch.deepseek_tts_voice}`);
      } else if (patch.api_key) {
        notify("阿里云百炼 API Key 已安全保存并热生效");
      } else if (patch.voice_architecture) {
        const card = VOICE_ARCH_CARDS.find((c) => c.id === patch.voice_architecture);
        notify(`语音大脑架构已热切换为「${card?.title ?? patch.voice_architecture}」`);
      } else if (patch.model) {
        notify(`实时语音模型已切换为 ${patch.model}`);
      } else if (patch.worker_provider || patch.worker_model) {
        notify(`后台执行大脑已切换为 ${res.data.worker_provider}/${res.data.worker_model}`);
      } else if (patch.worker_reasoning_effort) {
        const eff = REASONING_EFFORT_OPTIONS.find((x) => x.id === patch.worker_reasoning_effort);
        notify(`后台执行大脑思考强度已切为「${eff?.label ?? patch.worker_reasoning_effort}」`);
      } else if (patch.tts_voice) {
        const picked = (res.data.tts_voices ?? []).find((v) => v.id === patch.tts_voice);
        notify(`百炼 Qwen 3.1 音色已切换为 ${picked ? `${picked.name} (${picked.id})` : patch.tts_voice}`);
      } else if (patch.voice) {
        const picked = res.data.voices.find((v) => v.id === patch.voice);
        notify(`Omni 音色已切换为 ${picked ? `${picked.name} (${picked.id})` : patch.voice}`);
      } else if (patch.speak_to_beni !== undefined) {
        notify(`语音直出 Beni 扬声器已${res.data.speak_to_beni ? "开启" : "关闭"}`);
      } else if (patch.speaker_volume !== undefined) {
        notify(
          res.data.speaker_volume === 0
            ? "Beni 扬声器已静音 (0%)"
            : `Beni 扬声器音量已调至 ${res.data.speaker_volume}%`,
        );
      } else {
        notify("语音设置已保存并热生效");
      }
    } catch (e) {
      notify(`更新语音配置失败: ${(e as Error).message}`);
    } finally {
      setOmniBusy(false);
    }
  };

  const handleSaveWakeSettings = async () => {
    const words = wakeWordsDraft
      .split(/[,，、;\n]+/)
      .map((s) => s.trim())
      .filter(Boolean);
    const awakeSecs = Math.max(3, Math.min(120, Math.round(Number(awakeSecsDraft) || 15)));
    await handleOmniPatch(
      {
        wake_mode: wakeModeDraft,
        wake_words: words.length > 0 ? words : ["Beni", "班尼", "Hey Beni", "Hi Beni", "本尼"],
        awake_window_secs: awakeSecs,
        wake_reply_text: wakeReplyDraft.trim(),
        vad_threshold: Number(vadThresholdDraft.toFixed(3)),
        vad_silence_ms: Math.round(vadSilenceDraft),
        mute_while_speaking: muteWhileSpeakingDraft,
        barge_in_mode: barge,
      },
      `免提唤醒配置已保存（${wakeModeDraft === "continuous" ? "全免提连续对话" : wakeModeDraft === "wake_word" ? "唤醒词触发" : "手动按键"}）`,
    );
  };

  const handleEnrollWakeSample = async () => {
    if (enrolling || readOnly || demoMode) return;
    setEnrolling(true);
    setEnrollLevel(0);
    try {
      const { pcm16k } = await recordWakeSamplePcm16k({
        maxMs: 2400,
        onLevel: setEnrollLevel,
      });
      const feat = extractAcousticFrames(pcm16k);
      if (feat.frames.length < 6) {
        notify("未检测到清晰人声，请靠近麦克风再念一遍唤醒词");
        return;
      }

      let label = `我的唤醒词 #${wakeTemplates.length + 1}`;
      let detailMsg = "";
      try {
        const res = await enrollWakeSample(pcm16k.buffer as ArrayBuffer, role);
        setOmniLocal(res.data);
        onOmniChange(res.data);
        syncWakeDrafts(res.data);
        if (res.added_word || res.transcript) {
          label = res.added_word || res.transcript;
        }
        detailMsg = `已同步唤醒词「${label}」，灵敏度已校准为 ${res.recommended_vad.toFixed(3)}`;
      } catch (err) {
        detailMsg = `已保存本地声学模板（云端 ASR 校准略过：${(err as Error).message}）`;
      }

      const tpl: WakeAcousticTemplate = {
        id: `tpl_${Date.now()}_${Math.random().toString(36).slice(2, 6)}`,
        label,
        durationMs: feat.durationMs,
        peakRms: feat.peakRms,
        frames: feat.frames,
        createdAt: Date.now(),
      };
      const nextList = [...wakeTemplates, tpl].slice(-6);
      saveWakeTemplates(nextList);
      setWakeTemplates(nextList);
      notify(`唤醒词样本已录制（${feat.durationMs} ms）：${detailMsg}`);
    } catch (e) {
      notify(`录制唤醒词失败: ${(e as Error).message}`);
    } finally {
      setEnrolling(false);
      setEnrollLevel(0);
    }
  };

  const handleDeleteWakeTemplate = (id: string) => {
    const nextList = wakeTemplates.filter((t) => t.id !== id);
    saveWakeTemplates(nextList);
    setWakeTemplates(nextList);
    notify("已删除该唤醒词声学样本");
  };

  const handleClearWakeTemplates = () => {
    saveWakeTemplates([]);
    setWakeTemplates([]);
    notify("已清空全部本地声学唤醒样本");
  };

  const systemPlatformLabel = runtimePlatform === "macos" ? "macOS" : "iOS";
  const secretStoreLabel = runtimePlatform === "macos" ? "本机安全存储（0600）" : `${systemPlatformLabel} 钥匙串`;
  const hasSystemVoice = Boolean(
    systemVoice?.system_tts_available ||
      systemVoice?.system_asr_available ||
      nativeCaps.systemTts ||
      nativeCaps.systemAsr,
  );
  const showNativeDeepSeekKey =
    runtimePlatform === "ios" || runtimePlatform === "macos" || nativeCaps.embeddedDsh;

  const resolvedSystemVoice =
    systemVoice?.system_tts_voice ??
    (typeof window !== "undefined" ? window.__OHMYBENI_NATIVE__?.systemTtsVoice ?? null : null);

  const deepseekKeyReady = Boolean(omni?.deepseek_key_configured || nativeDsKeySaved);

  const activeProviderReady =
    activeTtsProvider === "deepseek"
      ? deepseekKeyReady
      : activeTtsProvider === "system"
        ? true
        : activeTtsProvider === "bailian"
          ? Boolean(omni?.configured)
          : activeTtsProvider === "openrouter"
            ? Boolean(omni?.openrouter_configured)
            : Boolean(omni?.custom_tts_configured && omni?.custom_tts_base_url);

  const activeProviderVoiceSummary =
    activeTtsProvider === "deepseek"
      ? activeDeepSeekVoiceInfo
        ? `${activeDeepSeekVoiceInfo.name} (${activeDeepSeekVoiceInfo.id})`
        : activeDeepSeekVoiceId
      : activeTtsProvider === "system"
        ? resolvedSystemVoice?.name ||
          (systemVoiceDraft.trim() ? systemVoiceDraft.trim() : "Apple Gryphon 神经语音")
        : activeTtsProvider === "bailian"
          ? activeBailianVoiceInfo
            ? `${activeBailianVoiceInfo.name} (${activeBailianVoiceInfo.id})`
            : activeBailianVoiceId
          : activeTtsProvider === "openrouter"
            ? omni?.openrouter_voice || openrouterVoiceDraft || "alloy"
            : omni?.custom_tts_voice || customVoiceDraft || "alloy";

  const playOfflineWavBase64 = (b64: string) => {
    if (localAudioRef.current) {
      localAudioRef.current.pause();
      localAudioRef.current = null;
    }
    const audio = new Audio(`data:audio/wav;base64,${b64}`);
    localAudioRef.current = audio;
    void audio.play().catch((err) => {
      notify(`本机浏览器播放音频失败: ${(err as Error).message}`);
    });
  };

  const handleSaveDeepSeekKey = async (overrideKey?: string) => {
    const k = (overrideKey ?? nativeDsKey).trim();
    if (!k) return;
    if (showNativeDeepSeekKey && window.__OHMYBENI_NATIVE__?.setDeepSeekApiKey) {
      try {
        await Promise.resolve(window.__OHMYBENI_NATIVE__.setDeepSeekApiKey(k));
        setNativeDsKey("");
        setDsInlineKey("");
        setNativeDsKeySaved(true);
        triggerHaptic("medium");
        // Refresh daemon omni status so single-key reuse reflects immediately.
        const refreshed = await apiRequest<{ data: OmniPublicStatus }>("/api/omni/config", { role }).catch(
          () => null,
        );
        if (refreshed?.data) {
          setOmniLocal(refreshed.data);
          onOmniChange(refreshed.data);
        }
        notify(`DeepSeek API Key 已写入${secretStoreLabel}，DSH 与 DeepSeek 语音合成已同步就绪`);
      } catch (e) {
        notify(`保存 DeepSeek Key 失败: ${(e as Error).message}`);
      }
      return;
    }
    await handleOmniPatch(
      { deepseek_api_key: k },
      "DeepSeek API Key 已安全保存（0600），DeepSeek 语音合成已就绪",
    );
    setNativeDsKey("");
    setDsInlineKey("");
    triggerHaptic("medium");
  };

  const handleSaveBailianKey = async () => {
    const k = bailianApiKey.trim();
    if (!k) return;
    await handleOmniPatch({ api_key: k }, "阿里云百炼 API Key 已安全保存并立即生效");
    setBailianApiKey("");
    triggerHaptic("medium");
  };

  const handleSaveSystemVoiceHint = async () => {
    await handleOmniPatch(
      { system_tts_voice: systemVoiceDraft.trim() },
      systemVoiceDraft.trim()
        ? `系统离线语音偏好已更新为「${systemVoiceDraft.trim()}」`
        : "已恢复自动优选 Apple Gryphon 神经语音（Linfei）",
    );
  };

  const handleSaveBailianModel = async () => {
    const model = bailianTtsModelDraft.trim() || "qwen-audio-3.1-tts-flash";
    await handleOmniPatch(
      { tts_model: model },
      `阿里云百炼 TTS 模型已保存为 ${model}`,
    );
  };

  const handleSaveOpenRouterTemplate = async () => {
    const patch: Parameters<typeof handleOmniPatch>[0] = {
      tts_provider: "openrouter",
      openrouter_base_url: openrouterUrlDraft.trim() || "https://openrouter.ai/api/v1/chat/completions",
      openrouter_model: openrouterModelDraft.trim() || "openai/gpt-audio-mini",
      openrouter_voice: openrouterVoiceDraft.trim() || "alloy",
      openrouter_format: openrouterFormatDraft,
    };
    if (openrouterKeyDraft.trim()) {
      patch.openrouter_api_key = openrouterKeyDraft.trim();
    }
    await handleOmniPatch(patch, "OpenRouter 语音模板已保存并热生效");
    setOpenrouterKeyDraft("");
    triggerHaptic("medium");
  };

  const handleSaveCustomTemplate = async () => {
    const baseUrl = customUrlDraft.trim();
    if (!baseUrl) {
      notify("请先填写自定义 TTS 端点 URL（例如 https://host/v1/audio/speech）");
      return;
    }
    const patch: Parameters<typeof handleOmniPatch>[0] = {
      tts_provider: "custom",
      custom_tts_base_url: baseUrl,
      custom_tts_model: customModelDraft.trim() || "tts-1",
      custom_tts_voice: customVoiceDraft.trim() || "alloy",
      custom_tts_format: customFormatDraft,
    };
    if (customKeyDraft.trim()) {
      patch.custom_tts_api_key = customKeyDraft.trim();
    }
    await handleOmniPatch(patch, "自定义 TTS 端点配置已保存并热生效");
    setCustomKeyDraft("");
    triggerHaptic("medium");
  };

  const handleSaveOpenRouterAsrTemplate = async () => {
    const patch: Parameters<typeof handleOmniPatch>[0] = {
      asr_provider: "openrouter",
      asr_openrouter_base_url:
        asrOpenrouterUrlDraft.trim() || "https://openrouter.ai/api/v1/chat/completions",
      asr_openrouter_model: asrOpenrouterModelDraft.trim() || "google/gemini-3.8-flash",
    };
    if (openrouterKeyDraft.trim()) {
      patch.openrouter_api_key = openrouterKeyDraft.trim();
    }
    await handleOmniPatch(patch, "OpenRouter 语音识别模板已保存并热生效");
    setOpenrouterKeyDraft("");
    triggerHaptic("medium");
  };

  const handleSaveCustomAsrTemplate = async () => {
    const baseUrl = asrCustomUrlDraft.trim();
    if (!baseUrl) {
      notify("请先填写自定义 ASR 端点 URL（例如 https://host/v1/audio/transcriptions）");
      return;
    }
    const patch: Parameters<typeof handleOmniPatch>[0] = {
      asr_provider: "custom",
      asr_custom_base_url: baseUrl,
      asr_custom_model: asrCustomModelDraft.trim() || "whisper-1",
      asr_custom_language: asrCustomLangDraft.trim(),
    };
    if (asrCustomKeyDraft.trim()) {
      patch.asr_custom_api_key = asrCustomKeyDraft.trim();
    }
    await handleOmniPatch(patch, "自定义 ASR 端点配置已保存并热生效");
    setAsrCustomKeyDraft("");
    triggerHaptic("medium");
  };

  const handleAudition = async (opts?: { provider?: TtsProvider; voice?: string; text?: string }) => {
    const targetProvider = opts?.provider ?? activeTtsProvider;
    const targetVoice = opts?.voice;
    const key = `${targetProvider}:${targetVoice ?? "current"}`;
    const sampleText = (opts?.text ?? auditionText).trim() || DEFAULT_AUDITION_TEXT;

    if (targetProvider === "deepseek" && !deepseekKeyReady) {
      notify("请先配置 DeepSeek API Key（与 DSH 共用单 Key）后再试听 DeepSeek 语音");
      return;
    }
    if (targetProvider === "bailian" && !omni?.configured) {
      notify("请先填写阿里云百炼 API Key 后再试听百炼音色");
      return;
    }
    if (targetProvider === "openrouter" && !omni?.openrouter_configured) {
      notify("请先保存 OpenRouter API Key 后再试听");
      return;
    }
    if (targetProvider === "custom" && !(omni?.custom_tts_base_url || customUrlDraft.trim())) {
      notify("请先填写并保存自定义 TTS 端点 URL 后再试听");
      return;
    }

    setAuditioningKey(key);
    try {
      const res = await apiRequest<OmniAuditionResponse>("/api/omni/audition", {
        method: "POST",
        role,
        body: {
          provider: targetProvider,
          ...(targetVoice ? { voice: targetVoice } : {}),
          text: sampleText,
        },
      });
      const payload = res.data;
      if (payload?.offline && payload.audio_wav_base64) {
        playOfflineWavBase64(payload.audio_wav_base64);
        notify(
          `已在本机试听「${TTS_PROVIDER_LABEL[targetProvider]}」${payload.voice ? ` · ${payload.voice}` : ""}（未连接 Beni 时自动本地预览）`,
        );
      } else {
        notify(
          `已在 Beni 扬声器试听「${TTS_PROVIDER_LABEL[targetProvider]}」${payload?.voice ? ` · ${payload.voice}` : ""}`,
        );
      }
    } catch (e) {
      notify(`试听失败: ${(e as Error).message}`);
    } finally {
      setAuditioningKey(null);
    }
  };

  const handleDshExternal = async (urlValue: string) => {
    setDshBusy(true);
    setFeedback(null);
    try {
      const res = await apiRequest<{ data: DshStatusSnapshot }>("/api/dsh/config", {
        method: "POST",
        role,
        body: {
          profile: dshProfile.trim() || "ohmybeni",
          port: Number(dshPort) || 8890,
          external_url: urlValue.trim(),
        },
      });
      onDshStatusChange(res.data);
      setDshExternal(urlValue.trim());
      notify(urlValue.trim() ? "已接入外部 DSH Web 地址" : "已清除外部 DSH 地址");
    } catch (e) {
      const msg = (e as Error).message;
      setFeedback({ tone: "danger", title: "更新 DSH 地址失败", detail: msg });
    } finally {
      setDshBusy(false);
    }
  };

  const buildRos2Patch = () => ({
    auto_start: ros2AutoStart,
    domain_id: Math.max(0, Math.min(232, Math.round(Number(ros2DomainId) || 0))),
    namespace: ros2Namespace.trim() || "/beni",
    node_name: ros2NodeName.trim() || "beni_ros2_bridge",
    max_linear_vel_ms: Math.max(0.1, Math.min(3.0, Number(ros2MaxLin) || 0.8)),
    max_angular_vel_rads: Math.max(0.2, Math.min(6.0, Number(ros2MaxAng) || 1.5)),
    publish_camera: ros2PubCam,
    publish_stereo_camera: ros2PubStereo,
    camera_max_fps: Math.max(0.5, Math.min(30.0, Number(ros2CamFps) || 10)),
  });

  const handleRos2Save = async () => {
    setRos2Busy(true);
    setFeedback(null);
    try {
      const res = await apiRequest<{ data: Ros2StatusSnapshot }>("/api/ros2/config", {
        method: "POST",
        role,
        body: { ...buildRos2Patch(), restart_if_running: true },
      });
      onRos2StatusChange(res.data);
      syncRos2Drafts(res.data);
      notify(
        res.data.state === "running"
          ? `ROS 2 配置已保存并热重启（ROS_DOMAIN_ID=${res.data.config.domain_id}）`
          : `ROS 2 配置已保存（ROS_DOMAIN_ID=${res.data.config.domain_id}）`,
      );
    } catch (e) {
      const msg = (e as Error).message;
      setFeedback({ tone: "danger", title: "保存 ROS 2 配置失败", detail: msg });
    } finally {
      setRos2Busy(false);
    }
  };

  const handleRos2Start = async () => {
    setRos2Busy(true);
    setFeedback(null);
    try {
      const res = await apiRequest<{ data: Ros2StatusSnapshot }>("/api/ros2/start", {
        method: "POST",
        role,
        body: buildRos2Patch(),
      });
      onRos2StatusChange(res.data);
      syncRos2Drafts(res.data);
      notify(`ROS 2 DDS 桥接已启动（ROS_DOMAIN_ID=${res.data.config.domain_id} · ${res.data.monitor.node_fqn}）`);
    } catch (e) {
      const msg = (e as Error).message;
      setFeedback({ tone: "danger", title: "启动 ROS 2 桥接失败", detail: msg });
    } finally {
      setRos2Busy(false);
    }
  };

  const handleRos2Stop = async () => {
    setRos2Busy(true);
    setFeedback(null);
    try {
      const res = await apiRequest<{ data: Ros2StatusSnapshot }>("/api/ros2/stop", {
        method: "POST",
        role,
        body: {},
      });
      onRos2StatusChange(res.data);
      notify("ROS 2 DDS 桥接已停止");
    } catch (e) {
      const msg = (e as Error).message;
      setFeedback({ tone: "danger", title: "停止 ROS 2 桥接失败", detail: msg });
    } finally {
      setRos2Busy(false);
    }
  };

  const activeArchMeta = VOICE_ARCH_CARDS.find((c) => c.id === voiceArch) ?? VOICE_ARCH_CARDS[0];
  const activeEffortMeta =
    REASONING_EFFORT_OPTIONS.find((e) => e.id === (omni?.worker_reasoning_effort ?? "low")) ??
    REASONING_EFFORT_OPTIONS[1];

  const navGroups: Array<{
    group: string;
    items: Array<{ id: ResolvedSection; icon: IconName; label: string; meta: string }>;
  }> = [
    {
      group: "核心配置",
      items: [
        {
          id: "robot",
          icon: "plug",
          label: "机器人与守护",
          meta: localIp || "未配置 IP",
        },
        {
          id: "dsh",
          icon: "terminal",
          label: "Agent 与大模型",
          meta:
            dshStatus?.state === "running"
              ? deepseekKeyReady
                ? "运行中 · 单 Key 就绪"
                : "运行中 · 待配 Key"
              : dshStatus?.state ?? "未启动",
        },
        {
          id: "voice",
          icon: "waveform",
          label: "语音合成与音色",
          meta: `${TTS_PROVIDER_LABEL[activeTtsProvider]} · ${speakerVolumeDraft}%`,
        },
        {
          id: "wake",
          icon: "mic",
          label: "免提与唤醒",
          meta: `${
            activeAsrProvider === "bailian"
              ? activeAsrBailianMode === "realtime_stream"
                ? "百炼实时流"
                : "百炼 HTTP"
              : activeAsrProvider === "system"
                ? "Apple 离线"
                : ASR_PROVIDER_LABEL[activeAsrProvider]
          } · ${
            wakeModeDraft === "continuous"
              ? "全免提"
              : wakeModeDraft === "manual"
                ? "手动按键"
                : "唤醒词"
          }`,
        },
        {
          id: "soul",
          icon: "sparkle",
          label: "灵魂与人格",
          meta: soulDirty
            ? "SOUL.md 未保存"
            : soulMeta?.is_customized
              ? "SOUL.md · 已自定义"
              : "SOUL.md · 默认",
        },
      ],
    },
    {
      group: "设备与扩展",
      items: [
        ...(nativeCaps.localRos2
          ? [
              {
                id: "ros2" as const,
                icon: "network" as const,
                label: "ROS 2 桥接",
                meta:
                  ros2Status?.state === "running"
                    ? `运行中 · D${ros2Status.config.domain_id}`
                    : `未启动 · D${ros2Status?.config.domain_id ?? 0}`,
              },
            ]
          : []),
        {
          id: "mobile",
          icon: "smartphone",
          label: "手机 / App 端",
          meta: serverNet?.primary_lan_url
            ? serverNet.primary_lan_url.replace(/^https?:\/\//, "").replace(/\/$/, "")
            : "扫码 · 触控",
        },
      ],
    },
  ];

  const paneTitle: Record<ResolvedSection, { title: string; subtitle: string }> = {
    robot: {
      title: "机器人连接",
      subtitle: "配对凭据、IP 与协议。",
    },
    dsh: {
      title: "Agent 与大模型",
      subtitle: "DeepSeek 密钥与 DSH 运行时。",
    },
    voice: {
      title: "语音合成与音色",
      subtitle: "引擎、音色与扬声器音量。",
    },
    wake: {
      title: "免提与唤醒",
      subtitle: "语音识别、唤醒词、声纹与守门员。",
    },
    soul: {
      title: "灵魂与人格",
      subtitle: "编辑班尼人设，保存即生效。",
    },
    ros2: {
      title: "ROS 2 桥接",
      subtitle: "DDS 话题发布与控制订阅。",
    },
    mobile: {
      title: "手机 / App 与触控",
      subtitle: "局域网扫码与触控布局。",
    },
  };

  const renderAsrProviderSection = () => (
    <>
      <div className="tts-step-block">
        <div className="tts-step-head">
          <div className="tts-step-title">
            <span className="tts-step-num">1</span>
            <span>选择语音识别引擎</span>
          </div>
        </div>

        <div className="tts-provider-grid cols-3" role="radiogroup" aria-label="语音识别引擎">
          <button
            type="button"
            role="radio"
            aria-checked={activeAsrProvider === "deepseek"}
            disabled={omniBusy || readOnly || demoMode}
            className={`tts-provider-card ${activeAsrProvider === "deepseek" ? "selected" : ""}`}
            onClick={() => {
              if (activeAsrProvider !== "deepseek") {
                void handleOmniPatch({ asr_provider: "deepseek" });
              }
            }}
          >
            <div className="row between" style={{ gap: 6, width: "100%" }}>
              <strong className="arch-card-title">DeepSeek</strong>
              <span className={`voice-tag ${activeAsrProvider === "deepseek" ? "accent" : ""}`}>
                默认
              </span>
            </div>
            <div className="arch-card-desc">付费 API</div>
            <div className="tts-provider-foot">
              <StatusDot tone={deepseekKeyReady ? "ok" : "warn"} />
              <span>
                {deepseekKeyReady
                  ? KEY_SOURCE_LABEL[omni?.deepseek_key_source ?? ""] ?? "已就绪"
                  : "待配置 Key"}
              </span>
            </div>
          </button>

          <button
            type="button"
            role="radio"
            aria-checked={activeAsrProvider === "bailian"}
            disabled={omniBusy || readOnly || demoMode}
            className={`tts-provider-card ${activeAsrProvider === "bailian" ? "selected" : ""}`}
            onClick={() => {
              if (activeAsrProvider !== "bailian") {
                void handleOmniPatch({ asr_provider: "bailian" });
              }
            }}
          >
            <div className="row between" style={{ gap: 6, width: "100%" }}>
              <strong className="arch-card-title">阿里云百炼</strong>
              <span className={`voice-tag ${activeAsrProvider === "bailian" ? "accent" : ""}`}>
                实时推流
              </span>
            </div>
            <div className="arch-card-desc">付费 API</div>
            <div className="tts-provider-foot">
              <StatusDot tone={omni?.configured ? "ok" : "warn"} />
              <span>{omni?.configured ? "已配置 Key" : "待配置 Key"}</span>
            </div>
          </button>

          <button
            type="button"
            role="radio"
            aria-checked={activeAsrProvider === "system"}
            disabled={omniBusy || readOnly || demoMode}
            className={`tts-provider-card ${activeAsrProvider === "system" ? "selected" : ""}`}
            onClick={() => {
              if (activeAsrProvider !== "system") {
                void handleOmniPatch({ asr_provider: "system" });
              }
            }}
          >
            <div className="row between" style={{ gap: 6, width: "100%" }}>
              <strong className="arch-card-title">系统默认</strong>
              <span className={`voice-tag ${activeAsrProvider === "system" ? "accent" : ""}`}>
                离线
              </span>
            </div>
            <div className="arch-card-desc">零费用</div>
            <div className="tts-provider-foot">
              <StatusDot tone={hasSystemAsr ? "ok" : "warn"} />
              <span>
                {hasSystemAsr ? `${systemPlatformLabel} 就绪` : "仅原生 App 可用"}
              </span>
            </div>
          </button>
        </div>

        {/* Collapsed-by-default Advanced ASR Templates */}
        <div className="tts-advanced-fold">
          <button
            type="button"
            className="tts-advanced-toggle"
            aria-expanded={advancedAsrOpen}
            onClick={() => setAdvancedAsrOpen((v) => !v)}
          >
            <div className="row" style={{ gap: 8, flexWrap: "wrap" }}>
              <Icon name="settings" size={14} />
              <span>进阶设置</span>
              {isAdvancedAsrProvider && (
                <span className="voice-tag accent">
                  {ASR_PROVIDER_LABEL[activeAsrProvider]}
                </span>
              )}
            </div>
            <span className="text-xs muted">
              {advancedAsrOpen ? "收起 ▴" : "OpenRouter / 自定义端点 ▾"}
            </span>
          </button>

          {advancedAsrOpen && (
            <div className="tts-advanced-body">
              <div className="arch-grid cols-2" role="radiogroup" aria-label="进阶语音识别模板">
                <button
                  type="button"
                  role="radio"
                  aria-checked={activeAsrProvider === "openrouter"}
                  disabled={omniBusy || readOnly || demoMode}
                  className={`arch-card ${activeAsrProvider === "openrouter" ? "selected" : ""}`}
                  onClick={() => {
                    if (activeAsrProvider !== "openrouter") {
                      void handleOmniPatch({ asr_provider: "openrouter" });
                    }
                  }}
                >
                  <div className="row between" style={{ gap: 6, width: "100%" }}>
                    <strong className="arch-card-title">OpenRouter</strong>
                    <span className={`voice-tag ${activeAsrProvider === "openrouter" ? "accent" : ""}`}>
                      付费 API
                    </span>
                  </div>
                  <div className="arch-card-desc">Gemini 3.8 Flash / Whisper</div>
                </button>

                <button
                  type="button"
                  role="radio"
                  aria-checked={activeAsrProvider === "custom"}
                  disabled={omniBusy || readOnly || demoMode}
                  className={`arch-card ${activeAsrProvider === "custom" ? "selected" : ""}`}
                  onClick={() => {
                    if (activeAsrProvider !== "custom") {
                      void handleOmniPatch({ asr_provider: "custom" });
                    }
                  }}
                >
                  <div className="row between" style={{ gap: 6, width: "100%" }}>
                    <strong className="arch-card-title">自定义端点</strong>
                    <span className={`voice-tag ${activeAsrProvider === "custom" ? "accent" : ""}`}>
                      OpenAI 兼容
                    </span>
                  </div>
                  <div className="arch-card-desc">自定义 URL</div>
                </button>
              </div>
            </div>
          )}
        </div>
      </div>

      {/* STEP 2: Provider-specific ASR params & credentials */}
      <div className="tts-panel-card">
        {activeAsrProvider === "deepseek" ? (
          <>
            <div className="row between" style={{ gap: 8, flexWrap: "wrap" }}>
              <div className="row" style={{ gap: 7 }}>
                <StatusDot tone={deepseekKeyReady ? "ok" : "warn"} />
                <strong style={{ fontSize: 13 }}>DeepSeek 密钥</strong>
                <span className="text-xs muted">
                  {deepseekKeyReady
                    ? `${KEY_SOURCE_LABEL[omni?.deepseek_key_source ?? ""] ?? "已就绪"}${omni?.deepseek_key_masked ? ` · ${omni.deepseek_key_masked}` : ""}`
                    : "未配置"}
                </span>
              </div>
              <button
                type="button"
                className="btn btn-sm btn-ghost"
                onClick={() => setSection("dsh")}
              >
                管理密钥 →
              </button>
            </div>
            {!deepseekKeyReady && (
              <div className="row nowrap" style={{ gap: 8 }}>
                <input
                  type={showDsInlineKey ? "text" : "password"}
                  className="mono grow"
                  disabled={omniBusy || readOnly || demoMode}
                  value={dsInlineKey}
                  onChange={(e) => setDsInlineKey(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" && dsInlineKey.trim()) {
                      void handleSaveDeepSeekKey(dsInlineKey);
                    }
                  }}
                  placeholder="输入 DeepSeek API Key (sk-...)"
                  autoComplete="off"
                  spellCheck={false}
                />
                <button
                  type="button"
                  className="btn btn-sm btn-subtle btn-icon"
                  onClick={() => setShowDsInlineKey((v) => !v)}
                  title={showDsInlineKey ? "隐藏密钥" : "显示密钥"}
                >
                  <Icon name={showDsInlineKey ? "eyeOff" : "eye"} size={15} />
                </button>
                <button
                  type="button"
                  className="btn btn-sm btn-primary"
                  disabled={omniBusy || readOnly || demoMode || !dsInlineKey.trim()}
                  onClick={() => void handleSaveDeepSeekKey(dsInlineKey)}
                >
                  保存
                </button>
              </div>
            )}
          </>
        ) : activeAsrProvider === "system" ? (
          <>
            <div className="row between" style={{ gap: 8, flexWrap: "wrap" }}>
              <div className="row" style={{ gap: 8 }}>
                <StatusDot tone={hasSystemAsr ? "ok" : "warn"} />
                <strong style={{ fontSize: 13 }}>
                  {systemPlatformLabel} 系统识别
                </strong>
                <span className={`voice-tag ${hasSystemAsr ? "accent" : ""}`}>
                  {hasSystemAsr ? "本机离线" : "仅原生 App"}
                </span>
              </div>
              <span className="text-xs muted">零费用</span>
            </div>
            {!hasSystemAsr && (
              <div className="notice warn" style={{ padding: "8px 12px" }}>
                <div>
                  <strong>仅 macOS / iOS 原生 App 可用</strong>
                  浏览器模式将自动回退云端识别。
                </div>
              </div>
            )}
          </>
        ) : activeAsrProvider === "bailian" ? (
          <>
            <div className="row between" style={{ gap: 10, flexWrap: "wrap" }}>
              <div className="field" style={{ gap: 2 }}>
                <span className="field-label">识别模式</span>
                <span className="text-xs muted">
                  {activeAsrBailianMode === "realtime_stream"
                    ? "边说边推流，实时字幕 + 句中快停"
                    : "说完后整段识别"}
                </span>
              </div>
              <Segmented<AsrBailianMode>
                compact
                ariaLabel="阿里云百炼 ASR 模式"
                value={activeAsrBailianMode}
                onChange={(mode) => {
                  if (omniBusy || readOnly || demoMode) return;
                  if (mode !== activeAsrBailianMode) {
                    void handleOmniPatch({ asr_bailian_mode: mode });
                  }
                }}
                options={[
                  {
                    value: "realtime_stream",
                    label: "实时推流",
                    disabled: omniBusy || readOnly || demoMode,
                  },
                  {
                    value: "http_batch",
                    label: "整段 HTTP",
                    disabled: omniBusy || readOnly || demoMode,
                  },
                ]}
              />
            </div>

            <div className="field" style={{ gap: 6 }}>
              <div className="row between" style={{ gap: 6 }}>
                <span className="field-label">阿里云百炼 API Key</span>
                <span className="text-xs" style={{ color: omni?.configured ? "var(--ok)" : "var(--warn)" }}>
                  {omni?.configured && omni.api_key_masked ? `已配置 · ${omni.api_key_masked}` : "未配置"}
                </span>
              </div>
              <div className="row nowrap" style={{ gap: 6 }}>
                <input
                  type={showBailianKey ? "text" : "password"}
                  className="mono grow"
                  disabled={omniBusy || readOnly || demoMode}
                  value={bailianApiKey}
                  onChange={(e) => setBailianApiKey(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" && bailianApiKey.trim()) void handleSaveBailianKey();
                  }}
                  placeholder={omni?.configured ? "已保存（输入新 sk-... 覆盖）" : "输入 DashScope sk-..."}
                  autoComplete="off"
                  spellCheck={false}
                />
                <button
                  type="button"
                  className="btn btn-sm btn-subtle btn-icon"
                  onClick={() => setShowBailianKey((v) => !v)}
                  title={showBailianKey ? "隐藏密钥" : "显示密钥"}
                >
                  <Icon name={showBailianKey ? "eyeOff" : "eye"} size={14} />
                </button>
                <button
                  type="button"
                  className="btn btn-sm btn-primary"
                  disabled={omniBusy || readOnly || demoMode || !bailianApiKey.trim()}
                  onClick={() => void handleSaveBailianKey()}
                >
                  保存
                </button>
              </div>
            </div>
          </>
        ) : activeAsrProvider === "openrouter" ? (
          <>
            <div className="form-grid-2">
              <div className="field" style={{ gap: 6 }}>
                <span className="field-label">OpenRouter 端点 URL</span>
                <input
                  type="text"
                  className="mono"
                  disabled={omniBusy || readOnly || demoMode}
                  value={asrOpenrouterUrlDraft}
                  onChange={(e) => setAsrOpenrouterUrlDraft(e.target.value)}
                  placeholder="https://openrouter.ai/api/v1/chat/completions"
                />
              </div>
              <div className="field" style={{ gap: 6 }}>
                <div className="row between" style={{ gap: 6 }}>
                  <span className="field-label">OpenRouter API Key</span>
                  <span
                    className="text-xs"
                    style={{ color: omni?.openrouter_configured ? "var(--ok)" : "var(--warn)" }}
                  >
                    {omni?.openrouter_configured
                      ? `${KEY_SOURCE_LABEL[omni.openrouter_key_source ?? ""] ?? "已配置"}${omni.openrouter_key_masked ? ` · ${omni.openrouter_key_masked}` : ""}`
                      : "未配置"}
                  </span>
                </div>
                <div className="row nowrap" style={{ gap: 6 }}>
                  <input
                    type={showOpenrouterKey ? "text" : "password"}
                    className="mono grow"
                    disabled={omniBusy || readOnly || demoMode}
                    value={openrouterKeyDraft}
                    onChange={(e) => setOpenrouterKeyDraft(e.target.value)}
                    placeholder={
                      omni?.openrouter_configured
                        ? "已配置（留空沿用）"
                        : "sk-or-v1-..."
                    }
                    autoComplete="off"
                    spellCheck={false}
                  />
                  <button
                    type="button"
                    className="btn btn-sm btn-subtle btn-icon"
                    onClick={() => setShowOpenrouterKey((v) => !v)}
                    title={showOpenrouterKey ? "隐藏密钥" : "显示密钥"}
                  >
                    <Icon name={showOpenrouterKey ? "eyeOff" : "eye"} size={14} />
                  </button>
                </div>
              </div>
            </div>
            <div className="field" style={{ gap: 6 }}>
              <span className="field-label">推荐模型</span>
              <div className="row" style={{ gap: 6, flexWrap: "wrap" }}>
                {OPENROUTER_ASR_MODELS.map((m) => (
                  <button
                    key={m.id}
                    type="button"
                    disabled={omniBusy || readOnly || demoMode}
                    className={`option-pill ${asrOpenrouterModelDraft === m.id ? "selected" : ""}`}
                    onClick={() => {
                      setAsrOpenrouterModelDraft(m.id);
                      setAsrOpenrouterUrlDraft(m.url);
                    }}
                  >
                    {m.label}
                  </button>
                ))}
              </div>
              <div className="row nowrap" style={{ gap: 8 }}>
                <input
                  type="text"
                  className="mono grow"
                  disabled={omniBusy || readOnly || demoMode}
                  value={asrOpenrouterModelDraft}
                  onChange={(e) => setAsrOpenrouterModelDraft(e.target.value)}
                  placeholder="google/gemini-3.8-flash"
                />
                <button
                  type="button"
                  className="btn btn-sm btn-primary"
                  disabled={omniBusy || readOnly || demoMode}
                  onClick={() => void handleSaveOpenRouterAsrTemplate()}
                >
                  保存模板
                </button>
              </div>
            </div>
          </>
        ) : (
          <>
            <div className="form-grid-2">
              <div className="field" style={{ gap: 6 }}>
                <span className="field-label">Base URL</span>
                <input
                  type="text"
                  className="mono"
                  disabled={omniBusy || readOnly || demoMode}
                  value={asrCustomUrlDraft}
                  onChange={(e) => setAsrCustomUrlDraft(e.target.value)}
                  placeholder="https://your-asr-host/v1/audio/transcriptions"
                />
              </div>
              <div className="field" style={{ gap: 6 }}>
                <div className="row between" style={{ gap: 6 }}>
                  <span className="field-label">API Key（可选）</span>
                  <span className="text-xs muted">
                    {omni?.asr_custom_key_masked ? `已保存 · ${omni.asr_custom_key_masked}` : "可留空"}
                  </span>
                </div>
                <div className="row nowrap" style={{ gap: 6 }}>
                  <input
                    type={showAsrCustomKey ? "text" : "password"}
                    className="mono grow"
                    disabled={omniBusy || readOnly || demoMode}
                    value={asrCustomKeyDraft}
                    onChange={(e) => setAsrCustomKeyDraft(e.target.value)}
                    placeholder={omni?.asr_custom_key_masked ? "留空沿用当前密钥" : "Bearer Token（可选）"}
                    autoComplete="off"
                    spellCheck={false}
                  />
                  <button
                    type="button"
                    className="btn btn-sm btn-subtle btn-icon"
                    onClick={() => setShowAsrCustomKey((v) => !v)}
                    title={showAsrCustomKey ? "隐藏密钥" : "显示密钥"}
                  >
                    <Icon name={showAsrCustomKey ? "eyeOff" : "eye"} size={14} />
                  </button>
                </div>
              </div>
            </div>
            <div className="form-grid-2">
              <div className="field" style={{ gap: 6 }}>
                <span className="field-label">模型</span>
                <input
                  type="text"
                  className="mono"
                  disabled={omniBusy || readOnly || demoMode}
                  value={asrCustomModelDraft}
                  onChange={(e) => setAsrCustomModelDraft(e.target.value)}
                  placeholder="whisper-1"
                />
              </div>
              <div className="field" style={{ gap: 6 }}>
                <span className="field-label">语言（可选）</span>
                <div className="row nowrap" style={{ gap: 8 }}>
                  <input
                    type="text"
                    className="mono grow"
                    disabled={omniBusy || readOnly || demoMode}
                    value={asrCustomLangDraft}
                    onChange={(e) => setAsrCustomLangDraft(e.target.value)}
                    placeholder="zh"
                  />
                  <button
                    type="button"
                    className="btn btn-sm btn-primary"
                    disabled={omniBusy || readOnly || demoMode || !asrCustomUrlDraft.trim()}
                    onClick={() => void handleSaveCustomAsrTemplate()}
                  >
                    保存端点
                  </button>
                </div>
              </div>
            </div>
          </>
        )}
      </div>
    </>
  );

  const renderDeepSeekKeyCard = () => (
    <div className="settings-key-card">
      <div className="row between" style={{ gap: 8, flexWrap: "wrap" }}>
        <div className="row" style={{ gap: 7 }}>
          <StatusDot tone={deepseekKeyReady ? "ok" : "warn"} />
          <strong>DeepSeek API Key</strong>
        </div>
        <span className="text-xs" style={{ color: deepseekKeyReady ? "var(--ok)" : "var(--warn)" }}>
          {deepseekKeyReady
            ? `${KEY_SOURCE_LABEL[omni?.deepseek_key_source ?? ""] ?? "已配置"}${omni?.deepseek_key_masked ? ` · ${omni.deepseek_key_masked}` : ""}`
            : "未配置"}
        </span>
      </div>
      <div className="text-xs muted">Agent、语音识别与语音合成共用此 Key。</div>
      <div className="row nowrap" style={{ gap: 8 }}>
        <input
          type={showDsKey ? "text" : "password"}
          className="mono grow"
          disabled={omniBusy || readOnly || demoMode}
          value={nativeDsKey}
          onChange={(e) => setNativeDsKey(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && nativeDsKey.trim()) void handleSaveDeepSeekKey();
          }}
          placeholder={deepseekKeyReady ? "已保存（输入新 sk-... 覆盖）" : "输入 DeepSeek sk-..."}
          autoComplete="off"
          spellCheck={false}
        />
        <button
          type="button"
          className="btn btn-sm btn-subtle btn-icon"
          onClick={() => setShowDsKey((v) => !v)}
          title={showDsKey ? "隐藏密钥" : "显示密钥"}
        >
          <Icon name={showDsKey ? "eyeOff" : "eye"} size={15} />
        </button>
        <button
          type="button"
          className="btn btn-sm btn-primary"
          disabled={omniBusy || readOnly || demoMode || !nativeDsKey.trim()}
          onClick={() => void handleSaveDeepSeekKey()}
        >
          保存
        </button>
      </div>
      <div className="row between" style={{ gap: 8, flexWrap: "wrap" }}>
        <span className="text-xs muted">
          {showNativeDeepSeekKey
            ? `保存位置：${secretStoreLabel}（零钥匙串弹窗）`
            : "也会自动复用 ~/.dsh/.credentials.yaml 或 DEEPSEEK_API_KEY 环境变量"}
        </span>
        <button
          type="button"
          className="btn btn-sm btn-ghost"
          onClick={() => setSection("voice")}
        >
          前往语音合成设置 →
        </button>
      </div>
    </div>
  );

  const voiceFilterTabs = (
    [
      { id: "all", label: `全部 (${voiceCounts.all})`, count: voiceCounts.all },
      { id: "plain_female", label: `普通话女声 (${voiceCounts.plain_female})`, count: voiceCounts.plain_female },
      { id: "plain_male", label: `普通话男声 (${voiceCounts.plain_male})`, count: voiceCounts.plain_male },
      { id: "dialect", label: `中国方言 (${voiceCounts.dialect})`, count: voiceCounts.dialect },
      { id: "foreign_char", label: `外语与角色 (${voiceCounts.foreign_char})`, count: voiceCounts.foreign_char },
    ] as Array<{ id: VoiceFilter; label: string; count: number }>
  ).filter((f) => f.id === "all" || f.count > 0);

  return (
    <div
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-labelledby="settings-modal-title"
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="modal-dialog modal-settings">
        <header className="settings-topbar">
          <div className="row" style={{ gap: 10 }}>
            <h2 id="settings-modal-title" className="sheet-title">
              系统设置
            </h2>
            <span
              className="text-xs mono muted"
              title={`v${buildInfo.version} (${buildInfo.gitSha || "dev"}) · ${buildInfo.buildTime}${buildInfo.nativeAppVersion ? ` · App ${buildInfo.nativeAppVersion}` : ""}`}
            >
              v{buildInfo.nativeAppVersion || buildInfo.version}
              {buildInfo.buildTime ? ` · ${buildInfo.buildTime.slice(5)}` : ""}
            </span>
            {readOnly && <span className="settings-ro-pill">监护只读</span>}
          </div>
          <div className="row nowrap" style={{ gap: 4 }}>
            {onOpenOnboarding && (
              <button
                type="button"
                className="btn btn-sm btn-ghost"
                onClick={onOpenOnboarding}
                title="重新打开首次启动的配置引导"
              >
                <Icon name="sparkle" size={14} />
                新手引导
              </button>
            )}
            <button
              type="button"
              className="btn btn-sm btn-ghost btn-icon"
              onClick={onClose}
              aria-label="关闭设置"
            >
              <Icon name="close" size={16} />
            </button>
          </div>
        </header>

        <div className="settings-shell">
          <nav className="settings-nav" aria-label="设置分类导航">
            {navGroups.map((g) => (
              <div key={g.group} className="settings-nav-group">
                <div className="settings-nav-group-title">{g.group}</div>
                {g.items.map((item) => {
                  const active = section === item.id;
                  return (
                    <button
                      key={item.id}
                      type="button"
                      className={`settings-nav-item ${active ? "active" : ""}`}
                      aria-current={active ? "page" : undefined}
                      onClick={() => {
                        setSection(item.id);
                        setFeedback(null);
                      }}
                    >
                      <span className="settings-nav-icon">
                        <Icon name={item.icon} size={15} />
                      </span>
                      <span className="settings-nav-text">
                        <span className="settings-nav-label">{item.label}</span>
                        <span className="settings-nav-meta">{item.meta}</span>
                      </span>
                    </button>
                  );
                })}
              </div>
            ))}
          </nav>

          <div className="settings-pane-wrap">
            <div className="settings-pane">
              <div className="settings-pane-head">
                <h3 className="settings-pane-title">{paneTitle[section].title}</h3>
                <p className="settings-pane-sub">{paneTitle[section].subtitle}</p>
              </div>

              {readOnly && (
                <div className="notice warn">
                  <div>
                    <strong>当前为监护模式（只读）</strong>
                    请先在顶部切回「调试」角色，再修改语音大脑、音色、机器人连接或 DSH 配置。
                  </div>
                </div>
              )}

              {section === "voice" ? (
                <>
                  {/* Hero summary bar: active provider, voice, direct-to-speaker toggle & quick audition */}
                  <div className="voice-hero">
                    <div className="voice-hero-meta">
                      <div className="row" style={{ gap: 8, flexWrap: "wrap" }}>
                        <StatusDot tone={activeProviderReady ? "ok" : "warn"} />
                        <strong>{TTS_PROVIDER_LABEL[activeTtsProvider]}</strong>
                        <span className="text-xs muted">· {activeProviderVoiceSummary}</span>
                      </div>
                      <div className="text-sm muted">
                        {activeTtsProvider === "deepseek"
                          ? deepseekKeyReady
                            ? "付费 API · 已就绪"
                            : "付费 API · 待配置 Key"
                          : activeTtsProvider === "system"
                            ? "零费用 · 离线"
                            : activeTtsProvider === "bailian"
                              ? `${omni?.tts_model ?? "qwen-audio-3.1-tts-flash"} · 付费 API`
                              : activeTtsProvider === "openrouter"
                                ? `${omni?.openrouter_model || openrouterModelDraft} · 付费 API`
                                : omni?.custom_tts_base_url || "未配置端点"}
                      </div>
                    </div>
                    <div className="row" style={{ gap: 10, flexWrap: "wrap" }}>
                      <Toggle
                        on={Boolean(omni?.speak_to_beni ?? true)}
                        disabled={omniBusy || readOnly || demoMode}
                        label="直出 Beni 扬声器"
                        onToggle={() =>
                          void handleOmniPatch({ speak_to_beni: !(omni?.speak_to_beni ?? true) })
                        }
                      />
                      <button
                        type="button"
                        className="btn btn-sm btn-primary"
                        disabled={Boolean(auditioningKey) || demoMode || !activeProviderReady}
                        onClick={() => void handleAudition()}
                      >
                        <Icon name="volume" size={14} />
                        {auditioningKey === `${activeTtsProvider}:current` ? "试听中…" : "试听"}
                      </button>
                    </div>
                  </div>

                  {/* STEP 1: Provider Selection */}
                  <div className="tts-step-block">
                    <div className="tts-step-head">
                      <div className="tts-step-title">
                        <span className="tts-step-num">1</span>
                        <span>选择语音引擎</span>
                      </div>
                    </div>

                    <div className="tts-provider-grid cols-3" role="radiogroup" aria-label="语音合成引擎">
                      <button
                        type="button"
                        role="radio"
                        aria-checked={activeTtsProvider === "deepseek"}
                        disabled={omniBusy || readOnly || demoMode}
                        className={`tts-provider-card ${activeTtsProvider === "deepseek" ? "selected" : ""}`}
                        onClick={() => {
                          if (activeTtsProvider !== "deepseek") {
                            void handleOmniPatch({ tts_provider: "deepseek" });
                          }
                        }}
                      >
                        <div className="row between" style={{ gap: 6, width: "100%" }}>
                          <strong className="arch-card-title">DeepSeek</strong>
                          <span className={`voice-tag ${activeTtsProvider === "deepseek" ? "accent" : ""}`}>
                            默认
                          </span>
                        </div>
                        <div className="arch-card-desc">付费 API</div>
                        <div className="tts-provider-foot">
                          <StatusDot tone={deepseekKeyReady ? "ok" : "warn"} />
                          <span>
                            {deepseekKeyReady
                              ? KEY_SOURCE_LABEL[omni?.deepseek_key_source ?? ""] ?? "已就绪"
                              : "待配置 Key"}
                          </span>
                        </div>
                      </button>

                      <button
                        type="button"
                        role="radio"
                        aria-checked={activeTtsProvider === "bailian"}
                        disabled={omniBusy || readOnly || demoMode}
                        className={`tts-provider-card ${activeTtsProvider === "bailian" ? "selected" : ""}`}
                        onClick={() => {
                          if (activeTtsProvider !== "bailian") {
                            void handleOmniPatch({ tts_provider: "bailian" });
                          }
                        }}
                      >
                        <div className="row between" style={{ gap: 6, width: "100%" }}>
                          <strong className="arch-card-title">阿里云百炼</strong>
                          <span className={`voice-tag ${activeTtsProvider === "bailian" ? "accent" : ""}`}>
                            50+ 音色
                          </span>
                        </div>
                        <div className="arch-card-desc">付费 API</div>
                        <div className="tts-provider-foot">
                          <StatusDot tone={omni?.configured ? "ok" : "warn"} />
                          <span>{omni?.configured ? "已配置 Key" : "待配置 Key"}</span>
                        </div>
                      </button>

                      <button
                        type="button"
                        role="radio"
                        aria-checked={activeTtsProvider === "system"}
                        disabled={omniBusy || readOnly || demoMode}
                        className={`tts-provider-card ${activeTtsProvider === "system" ? "selected" : ""}`}
                        onClick={() => {
                          if (activeTtsProvider !== "system") {
                            void handleOmniPatch({ tts_provider: "system" });
                          }
                        }}
                      >
                        <div className="row between" style={{ gap: 6, width: "100%" }}>
                          <strong className="arch-card-title">系统默认</strong>
                          <span className={`voice-tag ${activeTtsProvider === "system" ? "accent" : ""}`}>
                            离线
                          </span>
                        </div>
                        <div className="arch-card-desc">零费用</div>
                        <div className="tts-provider-foot">
                          <StatusDot tone={resolvedSystemVoice?.is_neural ? "ok" : "neutral"} />
                          <span>
                            {resolvedSystemVoice
                              ? resolvedSystemVoice.is_neural
                                ? `${resolvedSystemVoice.name} · 神经语音`
                                : resolvedSystemVoice.name
                              : `${systemPlatformLabel} 系统语音`}
                          </span>
                        </div>
                      </button>
                    </div>

                    {/* Collapsed-by-default Advanced Templates */}
                    <div className="tts-advanced-fold">
                      <button
                        type="button"
                        className="tts-advanced-toggle"
                        aria-expanded={advancedTtsOpen}
                        onClick={() => setAdvancedTtsOpen((v) => !v)}
                      >
                        <div className="row" style={{ gap: 8, flexWrap: "wrap" }}>
                          <Icon name="settings" size={14} />
                          <span>进阶设置</span>
                          {isAdvancedProvider && (
                            <span className="voice-tag accent">
                              {TTS_PROVIDER_LABEL[activeTtsProvider]}
                            </span>
                          )}
                        </div>
                        <span className="text-xs muted">
                          {advancedTtsOpen ? "收起 ▴" : "OpenRouter / 自定义端点 ▾"}
                        </span>
                      </button>

                      {advancedTtsOpen && (
                        <div className="tts-advanced-body">
                          <div className="arch-grid cols-2" role="radiogroup" aria-label="进阶语音合成模板">
                            <button
                              type="button"
                              role="radio"
                              aria-checked={activeTtsProvider === "openrouter"}
                              disabled={omniBusy || readOnly || demoMode}
                              className={`arch-card ${activeTtsProvider === "openrouter" ? "selected" : ""}`}
                              onClick={() => {
                                if (activeTtsProvider !== "openrouter") {
                                  void handleOmniPatch({ tts_provider: "openrouter" });
                                }
                              }}
                            >
                              <div className="row between" style={{ gap: 6, width: "100%" }}>
                                <strong className="arch-card-title">OpenRouter</strong>
                                <span className={`voice-tag ${activeTtsProvider === "openrouter" ? "accent" : ""}`}>
                                  付费 API
                                </span>
                              </div>
                              <div className="arch-card-desc">GPT Audio Mini / GPT Audio</div>
                            </button>

                            <button
                              type="button"
                              role="radio"
                              aria-checked={activeTtsProvider === "custom"}
                              disabled={omniBusy || readOnly || demoMode}
                              className={`arch-card ${activeTtsProvider === "custom" ? "selected" : ""}`}
                              onClick={() => {
                                if (activeTtsProvider !== "custom") {
                                  void handleOmniPatch({ tts_provider: "custom" });
                                }
                              }}
                            >
                              <div className="row between" style={{ gap: 6, width: "100%" }}>
                                <strong className="arch-card-title">自定义端点</strong>
                                <span className={`voice-tag ${activeTtsProvider === "custom" ? "accent" : ""}`}>
                                  OpenAI 兼容
                                </span>
                              </div>
                              <div className="arch-card-desc">自定义 URL</div>
                            </button>
                          </div>
                        </div>
                      )}
                    </div>
                  </div>

                  {/* STEP 2: Provider-specific Voice & Config */}
                  <div className="tts-step-block">
                    <div className="tts-step-head">
                      <div className="tts-step-title">
                        <span className="tts-step-num">2</span>
                        <span>配置音色与试听</span>
                      </div>
                      <span className="text-xs muted">{TTS_PROVIDER_LABEL[activeTtsProvider]}</span>
                    </div>

                    <div className="tts-panel-card">
                      {activeTtsProvider === "deepseek" ? (
                        <>
                          <div className="row between" style={{ gap: 8, flexWrap: "wrap" }}>
                            <div className="row" style={{ gap: 7 }}>
                              <StatusDot tone={deepseekKeyReady ? "ok" : "warn"} />
                              <strong style={{ fontSize: 13 }}>DeepSeek 密钥</strong>
                              <span className="text-xs muted">
                                {deepseekKeyReady
                                  ? `${KEY_SOURCE_LABEL[omni?.deepseek_key_source ?? ""] ?? "已就绪"}${omni?.deepseek_key_masked ? ` · ${omni.deepseek_key_masked}` : ""}`
                                  : "未配置"}
                              </span>
                            </div>
                            <button
                              type="button"
                              className="btn btn-sm btn-ghost"
                              onClick={() => setSection("dsh")}
                            >
                              管理密钥 →
                            </button>
                          </div>

                          {!deepseekKeyReady && (
                            <div className="row nowrap" style={{ gap: 8 }}>
                              <input
                                type={showDsInlineKey ? "text" : "password"}
                                className="mono grow"
                                disabled={omniBusy || readOnly || demoMode}
                                value={dsInlineKey}
                                onChange={(e) => setDsInlineKey(e.target.value)}
                                onKeyDown={(e) => {
                                  if (e.key === "Enter" && dsInlineKey.trim()) {
                                    void handleSaveDeepSeekKey(dsInlineKey);
                                  }
                                }}
                                placeholder="输入 DeepSeek API Key (sk-...)"
                                autoComplete="off"
                                spellCheck={false}
                              />
                              <button
                                type="button"
                                className="btn btn-sm btn-subtle btn-icon"
                                onClick={() => setShowDsInlineKey((v) => !v)}
                                title={showDsInlineKey ? "隐藏密钥" : "显示密钥"}
                              >
                                <Icon name={showDsInlineKey ? "eyeOff" : "eye"} size={15} />
                              </button>
                              <button
                                type="button"
                                className="btn btn-sm btn-primary"
                                disabled={omniBusy || readOnly || demoMode || !dsInlineKey.trim()}
                                onClick={() => void handleSaveDeepSeekKey(dsInlineKey)}
                              >
                                保存
                              </button>
                            </div>
                          )}

                          <div className="field" style={{ gap: 8 }}>
                            <span className="field-label">选择音色</span>
                            <div className="tts-deepseek-grid">
                              {deepseekVoices.map((v) => {
                                const selected = activeDeepSeekVoiceId === v.id;
                                const playing = auditioningKey === `deepseek:${v.id}`;
                                return (
                                  <div
                                    key={v.id}
                                    role="button"
                                    tabIndex={0}
                                    aria-pressed={selected}
                                    className={`voice-card ${selected ? "selected" : ""} ${readOnly || demoMode ? "disabled" : ""}`}
                                    onClick={() => {
                                      if (omniBusy || readOnly || demoMode || selected) return;
                                      void handleOmniPatch({ deepseek_tts_voice: v.id });
                                    }}
                                    onKeyDown={(e) => {
                                      if (
                                        (e.key === "Enter" || e.key === " ") &&
                                        !selected &&
                                        !omniBusy &&
                                        !readOnly &&
                                        !demoMode
                                      ) {
                                        e.preventDefault();
                                        void handleOmniPatch({ deepseek_tts_voice: v.id });
                                      }
                                    }}
                                  >
                                    <div className="voice-card-top">
                                      <div className="row" style={{ gap: 6, minWidth: 0 }}>
                                        <strong className="voice-card-name">{v.name}</strong>
                                        <span className="text-xs muted">
                                          {v.gender === "female" ? "女声" : "男声"}
                                          {v.id === "stella" ? " · 默认" : ""}
                                        </span>
                                      </div>
                                      <button
                                        type="button"
                                        className={`voice-card-play ${playing ? "playing" : ""}`}
                                        disabled={Boolean(auditioningKey) || demoMode || !deepseekKeyReady}
                                        title={`试听 DeepSeek ${v.name}`}
                                        aria-label={`试听 ${v.name}`}
                                        onClick={(e) => {
                                          e.stopPropagation();
                                          void handleAudition({
                                            provider: "deepseek",
                                            voice: v.id,
                                            text: `你好呀，我是 ${v.name}，正在用 DeepSeek 神经语音为你播报！`,
                                          });
                                        }}
                                      >
                                        <Icon name="volume" size={12} />
                                      </button>
                                    </div>
                                    <div className="voice-card-id mono">{v.id}</div>
                                    <div className="voice-card-style">{v.style}</div>
                                  </div>
                                );
                              })}
                            </div>
                          </div>
                        </>
                      ) : activeTtsProvider === "system" ? (
                        <>
                          <div className="tts-sys-voice-card">
                            <div className="row between" style={{ gap: 8, flexWrap: "wrap" }}>
                              <div className="row" style={{ gap: 8 }}>
                                <StatusDot tone={resolvedSystemVoice?.is_neural ? "ok" : "neutral"} />
                                <strong style={{ fontSize: 13.5 }}>
                                  {resolvedSystemVoice?.name || "系统默认语音"}
                                </strong>
                                {resolvedSystemVoice?.is_neural && (
                                  <span className="voice-tag accent">神经语音</span>
                                )}
                              </div>
                              <span className="text-xs muted">离线 · 零费用</span>
                            </div>
                          </div>

                          {resolvedSystemVoice && !resolvedSystemVoice.is_neural && (
                            <div className="notice warn" style={{ padding: "8px 12px" }}>
                              <div>
                                <strong>当前为标准系统语音</strong>
                                可在「系统设置 → 辅助功能 → 朗读内容 → 系统声音」下载增强中文语音。
                              </div>
                            </div>
                          )}

                          <div className="field" style={{ gap: 6 }}>
                            <span className="field-label">指定系统语音（可选）</span>
                            <div className="row nowrap" style={{ gap: 8 }}>
                              <input
                                type="text"
                                className="mono grow"
                                disabled={omniBusy || readOnly || demoMode}
                                value={systemVoiceDraft}
                                onChange={(e) => setSystemVoiceDraft(e.target.value)}
                                placeholder="留空自动选择"
                              />
                              <button
                                type="button"
                                className="btn btn-sm btn-subtle"
                                disabled={omniBusy || readOnly || demoMode}
                                onClick={() => void handleSaveSystemVoiceHint()}
                              >
                                应用
                              </button>
                            </div>
                          </div>
                        </>
                      ) : activeTtsProvider === "bailian" ? (
                        <>
                          <div className="form-grid-2">
                            <div className="field" style={{ gap: 6 }}>
                              <div className="row between" style={{ gap: 6 }}>
                                <span className="field-label">阿里云百炼 API Key</span>
                                <span className="text-xs" style={{ color: omni?.configured ? "var(--ok)" : "var(--warn)" }}>
                                  {omni?.configured && omni.api_key_masked ? `已配置 · ${omni.api_key_masked}` : "未配置"}
                                </span>
                              </div>
                              <div className="row nowrap" style={{ gap: 6 }}>
                                <input
                                  type={showBailianKey ? "text" : "password"}
                                  className="mono grow"
                                  disabled={omniBusy || readOnly || demoMode}
                                  value={bailianApiKey}
                                  onChange={(e) => setBailianApiKey(e.target.value)}
                                  onKeyDown={(e) => {
                                    if (e.key === "Enter" && bailianApiKey.trim()) void handleSaveBailianKey();
                                  }}
                                  placeholder={omni?.configured ? "已保存（输入新 sk-... 覆盖）" : "输入 DashScope sk-..."}
                                  autoComplete="off"
                                  spellCheck={false}
                                />
                                <button
                                  type="button"
                                  className="btn btn-sm btn-subtle btn-icon"
                                  onClick={() => setShowBailianKey((v) => !v)}
                                  title={showBailianKey ? "隐藏密钥" : "显示密钥"}
                                >
                                  <Icon name={showBailianKey ? "eyeOff" : "eye"} size={14} />
                                </button>
                                <button
                                  type="button"
                                  className="btn btn-sm btn-primary"
                                  disabled={omniBusy || readOnly || demoMode || !bailianApiKey.trim()}
                                  onClick={() => void handleSaveBailianKey()}
                                >
                                  保存
                                </button>
                              </div>
                            </div>

                            <div className="field" style={{ gap: 6 }}>
                              <span className="field-label">百炼 TTS 模型</span>
                              <div className="row nowrap" style={{ gap: 6 }}>
                                <input
                                  type="text"
                                  className="mono grow"
                                  disabled={omniBusy || readOnly || demoMode}
                                  value={bailianTtsModelDraft}
                                  onChange={(e) => setBailianTtsModelDraft(e.target.value)}
                                  placeholder="qwen-audio-3.1-tts-flash"
                                />
                                <button
                                  type="button"
                                  className="btn btn-sm btn-subtle"
                                  disabled={omniBusy || readOnly || demoMode}
                                  onClick={() => void handleSaveBailianModel()}
                                >
                                  应用
                                </button>
                              </div>
                            </div>
                          </div>

                          <div className="field" style={{ gap: 10 }}>
                            <div className="row between" style={{ gap: 10, flexWrap: "wrap" }}>
                              <span className="field-label">
                                {usingAudio31Voice ? "Qwen 3.1 音色库" : "Qwen3.8 Omni 音色库"}（{bailianVoices.length} 种）
                              </span>
                              <div className="voice-search-wrap">
                                <Icon name="search" size={13} />
                                <input
                                  type="text"
                                  className="voice-search-input"
                                  value={voiceSearch}
                                  onChange={(e) => setVoiceSearch(e.target.value)}
                                  placeholder="搜索音色名、ID 或风格…"
                                />
                              </div>
                            </div>

                            <div className="voice-filters" role="tablist" aria-label="音色分类筛选">
                              {voiceFilterTabs.map((f) => (
                                <button
                                  key={f.id}
                                  type="button"
                                  role="tab"
                                  aria-selected={voiceFilter === f.id}
                                  className={`option-pill ${voiceFilter === f.id ? "selected" : ""}`}
                                  onClick={() => setVoiceFilter(f.id)}
                                >
                                  {f.label}
                                </button>
                              ))}
                            </div>

                            <div className="voice-grid">
                              {filteredVoices.length === 0 ? (
                                <div
                                  className="text-sm muted"
                                  style={{ gridColumn: "1 / -1", padding: "20px 0", textAlign: "center" }}
                                >
                                  未找到匹配的音色，可清空搜索词或在下方手动输入音色 ID。
                                </div>
                              ) : (
                                filteredVoices.map((v) => {
                                  const selected = activeBailianVoiceId === v.id;
                                  const playing = auditioningKey === `bailian:${v.id}`;
                                  const badge = CATEGORY_BADGE[v.category];
                                  const selectVoice = () => {
                                    void handleOmniPatch(usingAudio31Voice ? { tts_voice: v.id } : { voice: v.id });
                                  };
                                  return (
                                    <div
                                      key={v.id}
                                      role="button"
                                      tabIndex={0}
                                      aria-pressed={selected}
                                      className={`voice-card ${selected ? "selected" : ""} ${readOnly || demoMode ? "disabled" : ""}`}
                                      onClick={() => {
                                        if (omniBusy || readOnly || demoMode || selected) return;
                                        selectVoice();
                                      }}
                                      onKeyDown={(e) => {
                                        if (
                                          (e.key === "Enter" || e.key === " ") &&
                                          !selected &&
                                          !omniBusy &&
                                          !readOnly &&
                                          !demoMode
                                        ) {
                                          e.preventDefault();
                                          selectVoice();
                                        }
                                      }}
                                    >
                                      <div className="voice-card-top">
                                        <div className="row" style={{ gap: 5, minWidth: 0 }}>
                                          <strong className="voice-card-name">{v.name}</strong>
                                          <span className="text-xs muted">
                                            {v.gender === "female" ? "女" : "男"}
                                            {badge ? `·${badge}` : ""}
                                          </span>
                                        </div>
                                        <button
                                          type="button"
                                          className={`voice-card-play ${playing ? "playing" : ""}`}
                                          disabled={Boolean(auditioningKey) || demoMode}
                                          style={!omni?.configured ? { opacity: 0.55 } : undefined}
                                          title={
                                            omni?.configured
                                              ? `试听 ${v.name} (${v.id})`
                                              : "需先保存阿里云百炼 API Key"
                                          }
                                          aria-label={`试听 ${v.name}`}
                                          onClick={(e) => {
                                            e.stopPropagation();
                                            void handleAudition({
                                              provider: "bailian",
                                              voice: v.id,
                                              text: `你好呀，我是${v.name}，正在通过班尼的扬声器试听音色！`,
                                            });
                                          }}
                                        >
                                          <Icon name="volume" size={12} />
                                        </button>
                                      </div>
                                      <div className="voice-card-id mono">{v.id}</div>
                                      <div className="voice-card-style">{v.style}</div>
                                    </div>
                                  );
                                })
                              )}
                            </div>

                            <div className="row nowrap" style={{ gap: 8 }}>
                              <input
                                type="text"
                                className="mono grow"
                                disabled={omniBusy || readOnly || demoMode}
                                value={customVoice}
                                onChange={(e) => setCustomVoice(e.target.value)}
                                placeholder={
                                  usingAudio31Voice
                                    ? "手动输入 Qwen 3.1 音色 ID（如 longanwen_v3.1）"
                                    : "手动输入 Omni 音色 ID（如 Serena / Cici）"
                                }
                              />
                              <button
                                type="button"
                                className="btn btn-sm btn-subtle"
                                disabled={omniBusy || readOnly || demoMode || !customVoice.trim()}
                                onClick={() => {
                                  const v = customVoice.trim();
                                  setCustomVoice("");
                                  void handleOmniPatch(usingAudio31Voice ? { tts_voice: v } : { voice: v });
                                }}
                              >
                                应用
                              </button>
                            </div>
                          </div>
                        </>
                      ) : activeTtsProvider === "openrouter" ? (
                        <>
                          <div className="form-grid-2">
                            <div className="field" style={{ gap: 6 }}>
                              <span className="field-label">OpenRouter 端点 URL</span>
                              <input
                                type="text"
                                className="mono"
                                disabled={omniBusy || readOnly || demoMode}
                                value={openrouterUrlDraft}
                                onChange={(e) => setOpenrouterUrlDraft(e.target.value)}
                                placeholder="https://openrouter.ai/api/v1/chat/completions"
                              />
                            </div>
                            <div className="field" style={{ gap: 6 }}>
                              <div className="row between" style={{ gap: 6 }}>
                                <span className="field-label">OpenRouter API Key</span>
                                <span
                                  className="text-xs"
                                  style={{ color: omni?.openrouter_configured ? "var(--ok)" : "var(--warn)" }}
                                >
                                  {omni?.openrouter_configured
                                    ? `${KEY_SOURCE_LABEL[omni.openrouter_key_source ?? ""] ?? "已配置"}${omni.openrouter_key_masked ? ` · ${omni.openrouter_key_masked}` : ""}`
                                    : "未配置"}
                                </span>
                              </div>
                              <div className="row nowrap" style={{ gap: 6 }}>
                                <input
                                  type={showOpenrouterKey ? "text" : "password"}
                                  className="mono grow"
                                  disabled={omniBusy || readOnly || demoMode}
                                  value={openrouterKeyDraft}
                                  onChange={(e) => setOpenrouterKeyDraft(e.target.value)}
                                  placeholder={
                                    omni?.openrouter_configured
                                      ? "已配置（留空沿用）"
                                      : "sk-or-v1-..."
                                  }
                                  autoComplete="off"
                                  spellCheck={false}
                                />
                                <button
                                  type="button"
                                  className="btn btn-sm btn-subtle btn-icon"
                                  onClick={() => setShowOpenrouterKey((v) => !v)}
                                  title={showOpenrouterKey ? "隐藏密钥" : "显示密钥"}
                                >
                                  <Icon name={showOpenrouterKey ? "eyeOff" : "eye"} size={14} />
                                </button>
                              </div>
                            </div>
                          </div>

                          <div className="field" style={{ gap: 6 }}>
                            <span className="field-label">推荐模型</span>
                            <div className="row" style={{ gap: 6, flexWrap: "wrap" }}>
                              {OPENROUTER_TTS_MODELS.map((m) => (
                                <button
                                  key={m.id}
                                  type="button"
                                  disabled={omniBusy || readOnly || demoMode}
                                  className={`option-pill ${openrouterModelDraft === m.id ? "selected" : ""}`}
                                  onClick={() => {
                                    setOpenrouterModelDraft(m.id);
                                    setOpenrouterUrlDraft("https://openrouter.ai/api/v1/chat/completions");
                                  }}
                                >
                                  {m.label}
                                </button>
                              ))}
                            </div>
                            <div className="form-grid-2">
                              <input
                                type="text"
                                className="mono"
                                disabled={omniBusy || readOnly || demoMode}
                                value={openrouterModelDraft}
                                onChange={(e) => setOpenrouterModelDraft(e.target.value)}
                                placeholder="openai/gpt-audio-mini"
                              />
                              <select
                                disabled={omniBusy || readOnly || demoMode}
                                value={openrouterFormatDraft}
                                onChange={(e) => setOpenrouterFormatDraft(e.target.value as TtsAudioFormat)}
                              >
                                <option value="pcm">PCM (24 kHz)</option>
                                <option value="wav">WAV</option>
                                <option value="mp3">MP3</option>
                              </select>
                            </div>
                          </div>

                          <div className="field" style={{ gap: 8 }}>
                            <span className="field-label">音色选择（点击预置或手动输入）</span>
                            <div className="row" style={{ gap: 6, flexWrap: "wrap" }}>
                              {openrouterVoices.map((v) => (
                                <button
                                  key={v.id}
                                  type="button"
                                  disabled={omniBusy || readOnly || demoMode}
                                  className={`option-pill ${openrouterVoiceDraft === v.id ? "selected" : ""}`}
                                  onClick={() => setOpenrouterVoiceDraft(v.id)}
                                >
                                  {v.name} ({v.id})
                                </button>
                              ))}
                            </div>
                            <div className="row nowrap" style={{ gap: 8 }}>
                              <input
                                type="text"
                                className="mono grow"
                                disabled={omniBusy || readOnly || demoMode}
                                value={openrouterVoiceDraft}
                                onChange={(e) => setOpenrouterVoiceDraft(e.target.value)}
                                placeholder="alloy / nova / shimmer / 自定义 Voice ID"
                              />
                              <button
                                type="button"
                                className="btn btn-sm btn-primary"
                                disabled={omniBusy || readOnly || demoMode}
                                onClick={() => void handleSaveOpenRouterTemplate()}
                              >
                                保存模板
                              </button>
                            </div>
                          </div>
                        </>
                      ) : (
                        <>
                          <div className="form-grid-2">
                            <div className="field" style={{ gap: 6 }}>
                              <span className="field-label">Base URL</span>
                              <input
                                type="text"
                                className="mono"
                                disabled={omniBusy || readOnly || demoMode}
                                value={customUrlDraft}
                                onChange={(e) => setCustomUrlDraft(e.target.value)}
                                placeholder="https://your-tts-host/v1/audio/speech"
                              />
                            </div>
                            <div className="field" style={{ gap: 6 }}>
                              <div className="row between" style={{ gap: 6 }}>
                                <span className="field-label">API Key（可选）</span>
                                <span className="text-xs muted">
                                  {omni?.custom_tts_key_masked ? `已保存 · ${omni.custom_tts_key_masked}` : "可留空"}
                                </span>
                              </div>
                              <div className="row nowrap" style={{ gap: 6 }}>
                                <input
                                  type={showCustomKey ? "text" : "password"}
                                  className="mono grow"
                                  disabled={omniBusy || readOnly || demoMode}
                                  value={customKeyDraft}
                                  onChange={(e) => setCustomKeyDraft(e.target.value)}
                                  placeholder="Bearer Token（可选）"
                                  autoComplete="off"
                                  spellCheck={false}
                                />
                                <button
                                  type="button"
                                  className="btn btn-sm btn-subtle btn-icon"
                                  onClick={() => setShowCustomKey((v) => !v)}
                                  title={showCustomKey ? "隐藏密钥" : "显示密钥"}
                                >
                                  <Icon name={showCustomKey ? "eyeOff" : "eye"} size={14} />
                                </button>
                              </div>
                            </div>
                          </div>

                          <div className="form-grid-2">
                            <div className="field" style={{ gap: 6 }}>
                              <span className="field-label">模型</span>
                              <input
                                type="text"
                                className="mono"
                                disabled={omniBusy || readOnly || demoMode}
                                value={customModelDraft}
                                onChange={(e) => setCustomModelDraft(e.target.value)}
                                placeholder="tts-1"
                              />
                            </div>
                            <div className="field" style={{ gap: 6 }}>
                              <span className="field-label">音频格式</span>
                              <select
                                disabled={omniBusy || readOnly || demoMode}
                                value={customFormatDraft}
                                onChange={(e) => setCustomFormatDraft(e.target.value as TtsAudioFormat)}
                              >
                                <option value="wav">WAV</option>
                                <option value="pcm">PCM (24 kHz)</option>
                                <option value="mp3">MP3</option>
                              </select>
                            </div>
                          </div>

                          <div className="field" style={{ gap: 6 }}>
                            <span className="field-label">Voice ID</span>
                            <div className="row nowrap" style={{ gap: 8 }}>
                              <input
                                type="text"
                                className="mono grow"
                                disabled={omniBusy || readOnly || demoMode}
                                value={customVoiceDraft}
                                onChange={(e) => setCustomVoiceDraft(e.target.value)}
                                placeholder="alloy"
                              />
                              <button
                                type="button"
                                className="btn btn-sm btn-primary"
                                disabled={omniBusy || readOnly || demoMode || !customUrlDraft.trim()}
                                onClick={() => void handleSaveCustomTemplate()}
                              >
                                保存自定义端点
                              </button>
                            </div>
                          </div>
                        </>
                      )}

                      <div className="sheet-divider" />

                      {/* Shared Preview / Audition row */}
                      <div className="field" style={{ gap: 6 }}>
                        <div className="row between" style={{ gap: 8, flexWrap: "wrap" }}>
                          <span className="field-label">试听</span>
                          <span className="text-xs muted">
                            {connected ? "Beni 扬声器" : "本机预览"}
                          </span>
                        </div>
                        <div className="row nowrap" style={{ gap: 8 }}>
                          <input
                            type="text"
                            className="grow"
                            disabled={Boolean(auditioningKey) || demoMode}
                            value={auditionText}
                            onChange={(e) => setAuditionText(e.target.value)}
                            onKeyDown={(e) => {
                              if (e.key === "Enter" && activeProviderReady && !auditioningKey) {
                                void handleAudition();
                              }
                            }}
                            placeholder={DEFAULT_AUDITION_TEXT}
                          />
                          <button
                            type="button"
                            className="btn btn-sm btn-subtle"
                            disabled={Boolean(auditioningKey) || demoMode || !activeProviderReady}
                            onClick={() => void handleAudition()}
                          >
                            <Icon name="volume" size={14} />
                            {auditioningKey ? "合成中…" : "试听"}
                          </button>
                        </div>
                      </div>
                    </div>
                  </div>

                  {/* Speaker output volume row (0%–150%, live mid-sentence Opus gain + soft limiter) */}
                  <div className="volume-row">
                    <div className="row between" style={{ gap: 8, flexWrap: "wrap" }}>
                      <div className="row" style={{ gap: 8 }}>
                        <span className="field-label">Beni 扬声器音量</span>
                        <span className="text-sm mono" style={{ fontWeight: 700, color: "var(--accent)" }}>
                          {speakerVolumeDraft === 0
                            ? "静音 (0%)"
                            : speakerVolumeDraft > 100
                              ? `${speakerVolumeDraft}% 增强`
                              : `${speakerVolumeDraft}%`}
                        </span>
                      </div>
                      <div className="row" style={{ gap: 5, flexWrap: "wrap" }}>
                        {(
                          [
                            { pct: 0, label: "静音" },
                            { pct: 40, label: "轻声" },
                            { pct: 70, label: "适中" },
                            { pct: 100, label: "标准" },
                            { pct: 130, label: "大声" },
                          ] as const
                        ).map((p) => (
                          <button
                            key={p.pct}
                            type="button"
                            disabled={omniBusy || readOnly || demoMode}
                            className={`option-pill compact-pill ${speakerVolumeDraft === p.pct ? "selected" : ""}`}
                            onClick={() => {
                              setSpeakerVolumeDraft(p.pct);
                              void handleOmniPatch({ speaker_volume: p.pct });
                            }}
                          >
                            {p.label}
                          </button>
                        ))}
                      </div>
                    </div>
                    <input
                      type="range"
                      aria-label="Beni 扬声器音量"
                      min={0}
                      max={150}
                      step={5}
                      disabled={readOnly || demoMode}
                      value={speakerVolumeDraft}
                      onChange={(e) => setSpeakerVolumeDraft(Number(e.target.value))}
                      onMouseUp={(e) => {
                        const v = Number((e.target as HTMLInputElement).value);
                        if (v !== (omni?.speaker_volume ?? 100)) {
                          void handleOmniPatch({ speaker_volume: v });
                        }
                      }}
                      onTouchEnd={(e) => {
                        const v = Number((e.target as HTMLInputElement).value);
                        if (v !== (omni?.speaker_volume ?? 100)) {
                          void handleOmniPatch({ speaker_volume: v });
                        }
                      }}
                      onKeyUp={(e) => {
                        const v = Number((e.target as HTMLInputElement).value);
                        if (v !== (omni?.speaker_volume ?? 100)) {
                          void handleOmniPatch({ speaker_volume: v });
                        }
                      }}
                    />
                  </div>
                </>
              ) : section === "soul" ? (
                <>
                  <div className="field" style={{ gap: 6 }}>
                    <div className="row between" style={{ gap: 8, flexWrap: "wrap" }}>
                      <span className="field-label">机器人称呼</span>
                      <span className="text-xs muted">
                        自动注入系统提示词 · ASR 词表 · 离线声学唤醒
                      </span>
                    </div>
                    <div className="row" style={{ gap: 8 }}>
                      <input
                        type="text"
                        value={robotNameDraft}
                        disabled={readOnly || soulBusy}
                        maxLength={24}
                        placeholder="Beni"
                        onChange={(e) => setRobotNameDraft(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === "Enter" && !readOnly && !soulBusy && soulDraft.trim()) {
                            e.preventDefault();
                            void handleSaveSoul();
                          }
                        }}
                        style={{ maxWidth: 260 }}
                      />
                      <span className="text-xs muted">
                        默认 <strong className="mono">Beni</strong>，可改为中文或英文昵称（如「团子」「Momo」）
                      </span>
                    </div>
                  </div>

                  <div className="field" style={{ gap: 8 }}>
                    <div className="row between" style={{ flexWrap: "wrap", gap: 8 }}>
                      <div className="row" style={{ gap: 8, flexWrap: "wrap" }}>
                        <span className="field-label">人设全文</span>
                        {!isNativeApp() && (
                          <span className="text-xs mono muted settings-path-chip" title={soulMeta?.path || "SOUL.md"}>
                            {soulMeta?.path || "SOUL.md"}
                          </span>
                        )}
                      </div>
                      <div className="row" style={{ gap: 8 }}>
                        <span className="text-xs muted">
                          {soulDirty
                            ? "有未保存修改"
                            : soulMeta?.is_customized
                              ? "已自定义"
                              : "内置默认"}
                          {" · "}
                          {soulDraft.length} 字
                        </span>
                      </div>
                    </div>
                    <div className="row" style={{ gap: 6, flexWrap: "wrap", alignItems: "center" }}>
                      <span className="text-xs muted">预置人设模板：</span>
                      {SOUL_PRESETS.map((preset) => {
                        const matched = soulDraft.trim() === preset.content.trim();
                        return (
                          <button
                            key={preset.id}
                            type="button"
                            className={`btn btn-sm ${matched ? "btn-primary" : "btn-subtle"}`}
                            disabled={readOnly || soulBusy}
                            onClick={() => {
                              setSoulDraft(preset.content);
                              setFeedback({
                                tone: "ok",
                                title: `已载入预置人设「${preset.label}」`,
                                detail: "可继续按需微调文本，点击下方「保存并热生效」即可写入 SOUL.md。",
                              });
                            }}
                          >
                            {preset.label}
                            <span className="text-xs" style={{ opacity: 0.78, marginLeft: 4 }}>
                              {preset.badge}
                            </span>
                          </button>
                        );
                      })}
                    </div>
                    <textarea
                      rows={14}
                      value={soulDraft}
                      disabled={readOnly || soulBusy}
                      onChange={(e) => setSoulDraft(e.target.value)}
                      placeholder="# SOUL.md — 人设与相处默契"
                      style={{
                        width: "100%",
                        minHeight: 290,
                        resize: "vertical",
                        fontFamily: "var(--font-mono)",
                        fontSize: 13,
                        lineHeight: 1.6,
                        padding: "12px 14px",
                      }}
                    />
                    <span className="text-xs muted">上方称呼会自动注入，正文只需描述性格与相处方式；保存后立即热生效。</span>
                  </div>

                  {feedback && (
                    <div className={`notice ${feedback.tone}`}>
                      <div>
                        <strong>{feedback.title}</strong>
                        {feedback.detail}
                      </div>
                    </div>
                  )}

                  <div className="row between" style={{ flexWrap: "wrap", gap: 8 }}>
                    <button
                      type="button"
                      className="btn btn-sm btn-ghost"
                      disabled={readOnly || soulBusy}
                      onClick={() => void handleResetSoul()}
                    >
                      <Icon name="refresh" size={13} />
                      恢复默认 SOUL.md
                    </button>
                    <div className="row" style={{ gap: 8 }}>
                      <button
                        type="button"
                        className="btn btn-sm btn-subtle"
                        disabled={!soulDirty || soulBusy}
                        onClick={() => {
                          if (soulMeta) {
                            setRobotNameDraft(soulMeta.robot_name || "Beni");
                            setSoulDraft(soulMeta.content);
                          }
                          setFeedback(null);
                        }}
                      >
                        撤销改动
                      </button>
                      <button
                        type="button"
                        className="btn btn-sm btn-primary"
                        disabled={readOnly || soulBusy || !soulDraft.trim()}
                        onClick={() => void handleSaveSoul()}
                      >
                        <Icon name="check" size={13} />
                        {soulBusy ? "保存中…" : "保存并热生效"}
                      </button>
                    </div>
                  </div>
                </>
              ) : section === "wake" ? (
                <>
                  <MicDeviceSettingsCard demoMode={demoMode} notify={notify} />

                  {renderAsrProviderSection()}

                  <div className="row between" style={{ gap: 10 }}>
                    <span className="field-label">语音触发模式</span>
                    <Segmented<WakeMode>
                      compact
                      ariaLabel="语音触发模式"
                      value={wakeModeDraft}
                      onChange={setWakeModeDraft}
                      options={[
                        { value: "wake_word", label: "唤醒词触发（推荐）" },
                        { value: "continuous", label: "全免提连续对话" },
                        { value: "manual", label: "仅手动按键" },
                      ]}
                    />
                  </div>

                  {/* BENI-34 Offline Acoustic KWS + Silero Neural VAD status */}
                  <div className="enroll-box">
                    <div className="row between" style={{ gap: 10, flexWrap: "wrap" }}>
                      <div style={{ minWidth: 0 }}>
                        <div className="enroll-title">
                          <StatusDot tone={omni?.kws?.kws_ready || hasSystemVoice ? "ok" : "warn"} />
                          离线双阶段唤醒引擎
                          <span className="text-xs muted mono">
                            {omni?.kws?.kws_ready
                              ? hasSystemVoice
                                ? "Sherpa-ONNX + Apple Neural 离线核验"
                                : "Sherpa-ONNX zh-en"
                              : hasSystemVoice
                                ? "Apple Neural 离线核验"
                                : "ASR 文本回退"}
                          </span>
                          {omni?.kws?.neural_vad_ready && (
                            <span className="text-xs muted mono">· Silero 神经 VAD</span>
                          )}
                        </div>
                        <div className="text-sm muted">
                          {omni?.kws?.kws_ready || hasSystemVoice
                            ? `当前称呼「${omni?.robot_name || "Beni"}」，待机全程本地两阶段离线唤醒（零云端 ASR 消耗，兼容多口音与自定义称呼）。`
                            : "未检测到离线唤醒引擎，当前自动回退为云端 ASR 文本唤醒。"}
                        </div>
                      </div>
                      <button
                        type="button"
                        className="btn btn-sm btn-subtle"
                        onClick={() => setSection("soul")}
                      >
                        修改称呼
                      </button>
                    </div>
                    {omni?.kws?.active_keywords && omni.kws.active_keywords.length > 0 && (
                      <div className="enroll-chips" style={{ marginTop: 6 }}>
                        {omni.kws.active_keywords.slice(0, 8).map((kw) => (
                          <span key={kw} className="enroll-chip">
                            <strong>{kw}</strong>
                          </span>
                        ))}
                      </div>
                    )}
                  </div>

                  {/* Personal wake-word acoustic enrollment */}
                  <div className="enroll-box">
                    <div className="row between" style={{ gap: 10 }}>
                      <div style={{ minWidth: 0 }}>
                        <div className="enroll-title">
                          录制唤醒词
                          <span className="text-xs muted mono">{wakeTemplates.length}/6</span>
                        </div>
                        <div className="text-sm muted">
                          念 2～3 遍「Hey Beni / 班尼」提升命中率。
                        </div>
                      </div>
                      <div className="row" style={{ gap: 6, flex: "none" }}>
                        <button
                          type="button"
                          className={`btn btn-sm ${enrolling ? "btn-danger-soft" : "btn-primary"}`}
                          disabled={enrolling || readOnly || demoMode}
                          onClick={() => void handleEnrollWakeSample()}
                        >
                          <Icon name="mic" size={13} />
                          {enrolling ? "请念唤醒词…" : "录制样本"}
                        </button>
                        {wakeTemplates.length > 0 && (
                          <button
                            type="button"
                            className="btn btn-sm btn-ghost"
                            disabled={enrolling}
                            onClick={handleClearWakeTemplates}
                          >
                            清空
                          </button>
                        )}
                      </div>
                    </div>

                    {enrolling && (
                      <div className="enroll-live">
                        <StatusDot tone="accent" />
                        <span className="text-sm">正在收音（说完自动结束，最长 2.4 秒）…</span>
                        <span className="hf-meter wide" style={{ color: "var(--accent)" }} aria-hidden="true">
                          <span
                            className="hf-meter-fill"
                            style={{ width: `${Math.max(10, Math.round(enrollLevel * 100))}%` }}
                          />
                        </span>
                      </div>
                    )}

                    {wakeTemplates.length > 0 && (
                      <div className="enroll-chips">
                        {wakeTemplates.map((tpl) => (
                          <span key={tpl.id} className="enroll-chip">
                            <Icon name="mic" size={11} />
                            <strong>{tpl.label}</strong>
                            <span className="mono muted">{tpl.durationMs}ms</span>
                            <button
                              type="button"
                              className="enroll-chip-del"
                              aria-label={`删除样本 ${tpl.label}`}
                              onClick={() => handleDeleteWakeTemplate(tpl.id)}
                            >
                              ×
                            </button>
                          </span>
                        ))}
                      </div>
                    )}
                  </div>

                  {/* Multi-speaker household voiceprint enrollment & whitelist gating (BENI-27) */}
                  <VoiceprintSection role={role} demoMode={demoMode} notify={notify} />

                  {/* Independent Addressed-To-Beni Gatekeeper & Pending Utterance Mailbox (BENI-28 + BENI-29) */}
                  <GatekeeperMailboxSection
                    role={role}
                    demoMode={demoMode}
                    omni={omni}
                    onRefreshOmni={() => {
                      void apiRequest<{ data: OmniPublicStatus }>("/api/omni/config")
                        .then((res) => onOmniChange(res.data))
                        .catch(() => {});
                    }}
                    notify={notify}
                  />

                  <div className="form-grid-2">
                    <div className="field">
                      <span className="field-label">唤醒词（逗号分隔）</span>
                      <input
                        type="text"
                        disabled={readOnly || demoMode}
                        value={wakeWordsDraft}
                        onChange={(e) => setWakeWordsDraft(e.target.value)}
                        placeholder="Beni, 班尼, Hey Beni, Hi Beni"
                      />
                    </div>
                    <div className="field">
                      <span className="field-label">连续对话窗口（秒）</span>
                      <input
                        type="number"
                        min={3}
                        max={120}
                        disabled={readOnly || demoMode}
                        value={awakeSecsDraft}
                        onChange={(e) => setAwakeSecsDraft(e.target.value)}
                      />
                    </div>
                  </div>

                  <div className="field">
                    <span className="field-label">唤醒应答语（留空只播提示音）</span>
                    <input
                      type="text"
                      disabled={readOnly || demoMode}
                      value={wakeReplyDraft}
                      onChange={(e) => setWakeReplyDraft(e.target.value)}
                      placeholder="留空最快，或填「在」"
                    />
                  </div>

                  <div className="voice-range-grid">
                    <div className="field">
                      <div className="row between">
                        <span className="field-label">收音灵敏度（VAD 阈值）</span>
                        <span className="text-sm mono muted">
                          {vadThresholdDraft.toFixed(3)}（越小越灵敏）
                        </span>
                      </div>
                      <input
                        type="range"
                        min={0.004}
                        max={0.06}
                        step={0.002}
                        disabled={readOnly || demoMode}
                        value={vadThresholdDraft}
                        onChange={(e) => setVadThresholdDraft(Number(e.target.value))}
                      />
                    </div>
                    <div className="field">
                      <div className="row between">
                        <span className="field-label">说话停顿断句时长</span>
                        <span className="text-sm mono muted">{Math.round(vadSilenceDraft)} ms</span>
                      </div>
                      <input
                        type="range"
                        min={250}
                        max={1500}
                        step={50}
                        disabled={readOnly || demoMode}
                        value={vadSilenceDraft}
                        onChange={(e) => setVadSilenceDraft(Number(e.target.value))}
                      />
                    </div>
                  </div>

                  <div className="row between" style={{ flexWrap: "wrap", gap: 10 }}>
                    <Toggle
                      on={speechBodySway}
                      disabled={readOnly || demoMode || swayBusy}
                      label="说话时全身律动"
                      title="站立说话时随语音节奏轻微律动，关闭则保持静止"
                      onToggle={handleToggleSpeechBodySway}
                    />
                  </div>

                  <label className="row between">
                    实时语音插话
                    <select
                      value={barge}
                      disabled={readOnly || demoMode}
                      onChange={(e) => setBarge(e.target.value as OmniPublicStatus["barge_in_mode"])}
                    >
                      <option value="on">开启 · 检测到人声时打断</option>
                      <option value="shadow">观察 · 仅记录插话</option>
                      <option value="off">关闭 · 半双工监听</option>
                    </select>
                  </label>
                  <section aria-label="信号处理回声消除实时遥测">
                    <strong>信号处理回声消除 (AEC)</strong>
                    <p className="text-sm muted">
                      {aecTelemetry
                        ? [
                            { full_duplex: "全双工", shadow: "观察", half_duplex: "半双工" }[
                              aecTelemetry.aec_mode
                            ],
                            aecTelemetry.delay_locked
                              ? `时延 τ ${aecTelemetry.delay_ms.toFixed(1)} ms`
                              : "时延未锁定",
                            `漂移 ${aecTelemetry.drift_ppm.toFixed(0)} ppm`,
                            `ERLE ${aecTelemetry.erle_db.toFixed(1)} dB`,
                            ...(typeof aecTelemetry.suppression_db === "number"
                              ? [`抑制 ${aecTelemetry.suppression_db.toFixed(1)} dB`]
                              : []),
                            `DTD ${aecTelemetry.dtd_state}`,
                            `插话 ${aecTelemetry.barge_in_count} 次`,
                          ].join(" · ")
                        : "开启免提后显示实时遥测"}
                    </p>
                    <button
                      className="btn"
                      disabled={!aecTelemetry || readOnly || demoMode}
                      onClick={async () => {
                        try {
                          await apiRequest("/api/voice/aec/dump", {
                            method: "POST",
                            role,
                            body: { session: aecTelemetry?.session },
                          });
                          notify("已开始录制，30 秒后保存到 captures/");
                        } catch (e) {
                          notify((e as Error).message);
                        }
                      }}
                    >
                      录制 30s 三轨诊断 WAV
                    </button>
                  </section>
                  <div className="row between">
                    <Toggle
                      on={muteWhileSpeakingDraft}
                      disabled={readOnly || demoMode}
                      label="HTTP 回退时，播报期间静音"
                      onToggle={() => setMuteWhileSpeakingDraft((v) => !v)}
                    />
                  </div>

                  <details className="settings-hint-fold">
                    <summary>为什么使用本机/外接麦克风收音？</summary>
                    <p className="text-sm muted">
                      MONDO Beni 官方 SDK
                      仅提供主机→机身扬声器的单向音频通道（机身麦克风只上报音量电平，不上行原始音频）。开启顶部「免提唤醒」后，浏览器会用本机或外接麦常驻检测人声，全双工模式通过播报参考信号识别人声插话。
                    </p>
                  </details>
                </>
              ) : section === "dsh" ? (
                <>
                  {renderDeepSeekKeyCard()}

                  <div className="dsh-diag-strip">
                    <div className="dsh-diag-cell">
                      <span className="muted text-sm">运行状态</span>
                      <strong className="hw-item">
                        <StatusDot
                          tone={
                            dshStatus?.state === "running"
                              ? "ok"
                              : dshStatus?.state === "error"
                                ? "danger"
                                : dshStatus?.state === "starting" || dshStatus?.state === "bootstrapping"
                                  ? "warn"
                                  : "neutral"
                          }
                        />
                        {dshStatus?.state ?? "未检测"}
                        {dshStatus?.dsh_version ? ` · v${dshStatus.dsh_version}` : ""}
                      </strong>
                    </div>
                    <div className="dsh-diag-cell">
                      <span className="muted text-sm">主页面控制台桥接</span>
                      <strong>{dshStatus?.console_ready ? "已就绪" : "等待中"}</strong>
                    </div>
                    <div className="dsh-diag-cell">
                      <span className="muted text-sm">BodyProtocol 2.1 UDS</span>
                      <strong>
                        {(dshStatus?.uds_clients?.length ?? 0) > 0
                          ? `已桥接 (${dshStatus!.uds_clients.length})`
                          : "暂无客户端"}
                      </strong>
                    </div>
                  </div>

                  {dshStatus?.mode === "embedded" ? (
                    <div className="notice ok" style={{ padding: "8px 12px" }}>
                      <div>
                        <strong>已启用本机内嵌 DeepSeek Harness</strong>
                        保存上方密钥后即自动生效，无需额外启动外部服务。
                      </div>
                    </div>
                  ) : (
                    <div className="form-grid-2">
                      <div className="field">
                        <span className="field-label">DSH Profile</span>
                        <input
                          type="text"
                          disabled={readOnly || demoMode}
                          value={dshProfile}
                          onChange={(e) => setDshProfile(e.target.value)}
                          placeholder="ohmybeni"
                        />
                      </div>
                      <div className="field">
                        <span className="field-label">回环监听端口</span>
                        <input
                          type="number"
                          disabled={readOnly || demoMode}
                          value={dshPort}
                          onChange={(e) => setDshPort(e.target.value)}
                          placeholder="8890"
                        />
                      </div>
                    </div>
                  )}

                  {!isNativeApp() && (
                    <div className="row between" style={{ flexWrap: "wrap", gap: 8 }}>
                      <span className="text-sm muted mono settings-path-chip">
                        UDS: {dshStatus?.uds_path ?? "/tmp/ohmybeni-$USER/beni.sock"}
                      </span>
                      {dshStatus?.mode !== "embedded" && (
                        <div className="row">
                          {dshStatus?.state === "running" && dshStatus.mode === "managed" && (
                            <button
                              type="button"
                              className="btn btn-sm btn-danger-soft"
                              disabled={dshBusy || readOnly}
                              onClick={() => void handleDshStop()}
                            >
                              停止 DSH
                            </button>
                          )}
                          <button
                            type="button"
                            className="btn btn-sm btn-primary"
                            disabled={dshBusy || readOnly || demoMode || !dshStatus?.dsh_available}
                            onClick={() => void handleDshStart(dshStatus?.state === "running")}
                          >
                            {dshBusy ? "处理中…" : dshStatus?.state === "running" ? "应用并重启 DSH" : "启动 DSH"}
                          </button>
                        </div>
                      )}
                    </div>
                  )}

                  <div className="sheet-divider" />

                  <div className="field">
                    <span className="field-label">外部 DSH Web 地址（可选，留空使用本机托管）</span>
                    <div className="row nowrap">
                      <input
                        type="text"
                        className="mono grow"
                        disabled={readOnly}
                        value={dshExternal}
                        onChange={(e) => setDshExternal(e.target.value)}
                        placeholder="http://127.0.0.1:3080/?token=..."
                      />
                      <button
                        type="button"
                        className="btn btn-sm btn-subtle"
                        disabled={dshBusy || readOnly || !dshExternal.trim()}
                        onClick={() => void handleDshExternal(dshExternal)}
                      >
                        接入
                      </button>
                      {dshStatus?.external_url && (
                        <button
                          type="button"
                          className="btn btn-sm btn-ghost"
                          disabled={dshBusy || readOnly}
                          onClick={() => void handleDshExternal("")}
                        >
                          清除
                        </button>
                      )}
                    </div>
                  </div>

                  <div className="field">
                    <div className="row between" style={{ flexWrap: "wrap", gap: 6 }}>
                      <span className="field-label">DSH 运行日志（launch token 已自动脱敏）</span>
                      <span className="text-sm muted mono settings-path-chip">
                        {dshStatus?.mode === "embedded"
                          ? `内嵌运行时 v${dshStatus.dsh_version ?? "0.2.2-rc.5"}`
                          : dshStatus?.dsh_bin ?? "未检测到本机 dsh"}
                      </span>
                    </div>
                    <pre className="dsh-logs">
                      {(dshStatus?.recent_logs ?? []).length > 0
                        ? dshStatus!.recent_logs.join("\n")
                        : "暂无日志输出。"}
                    </pre>
                  </div>

                  <details className="settings-hint-fold">
                    <summary>进阶：语音对话架构与后台执行模型（{activeArchMeta.title} · {omni?.worker_model ?? "deepseek-flash"}）</summary>
                    <div className="col-stack" style={{ gap: 12, marginTop: 10 }}>
                      <div className="field" style={{ gap: 8 }}>
                        <span className="field-label">语音对话架构</span>
                        <div className="arch-grid" role="radiogroup" aria-label="语音大脑架构">
                          {VOICE_ARCH_CARDS.map((card) => {
                            const selected = voiceArch === card.id;
                            return (
                              <button
                                key={card.id}
                                type="button"
                                role="radio"
                                aria-checked={selected}
                                disabled={omniBusy || readOnly || demoMode}
                                className={`arch-card ${selected ? "selected" : ""}`}
                                onClick={() => {
                                  if (!selected) {
                                    const patch: Parameters<typeof handleOmniPatch>[0] = {
                                      voice_architecture: card.id,
                                    };
                                    if (card.id === "omni_direct" && realtimeModel.includes("audio-3.1")) {
                                      patch.model = "qwen3.8-omni-flash-realtime";
                                    }
                                    void handleOmniPatch(patch);
                                  }
                                }}
                              >
                                <div className="row between" style={{ gap: 6, width: "100%" }}>
                                  <strong className="arch-card-title">{card.title}</strong>
                                  <span className={`voice-tag ${selected ? "accent" : ""}`}>{card.badge}</span>
                                </div>
                                <div className="arch-card-desc">{card.desc}</div>
                              </button>
                            );
                          })}
                        </div>
                      </div>

                      <div className={`arch-model-row ${voiceArch === "layered" ? "cols-3" : ""}`}>
                        {voiceArch !== "asr_worker_tts" && (
                          <label className="arch-model-cell">
                            <span className="field-label">
                              {voiceArch === "layered" ? "前台实时语音模型" : "端到端实时模型"}
                            </span>
                            <select
                              disabled={omniBusy || readOnly || demoMode}
                              value={realtimeModel}
                              onChange={(e) => void handleOmniPatch({ model: e.target.value })}
                            >
                              {REALTIME_MODELS.map((m) => (
                                <option key={m.id} value={m.id}>
                                  {m.label}
                                </option>
                              ))}
                            </select>
                          </label>
                        )}

                        {voiceArch !== "omni_direct" && (
                          <label className="arch-model-cell">
                            <span className="field-label">后台执行大脑（DSH Worker）</span>
                            <select
                              disabled={omniBusy || readOnly || demoMode}
                              value={`${omni?.worker_provider ?? "deepseek-official"}::${omni?.worker_model ?? "deepseek-flash"}`}
                              onChange={(e) => {
                                const [worker_provider, worker_model] = e.target.value.split("::");
                                if (worker_provider && worker_model) {
                                  void handleOmniPatch({ worker_provider, worker_model });
                                }
                              }}
                            >
                              {WORKER_MODELS.map((m) => (
                                <option key={m.value} value={m.value}>
                                  {m.label}
                                </option>
                              ))}
                            </select>
                          </label>
                        )}

                        {voiceArch !== "omni_direct" && (
                          <label className="arch-model-cell">
                            <span className="field-label">思考强度（Reasoning Effort）</span>
                            <select
                              disabled={omniBusy || readOnly || demoMode}
                              value={omni?.worker_reasoning_effort ?? "low"}
                              onChange={(e) =>
                                void handleOmniPatch({
                                  worker_reasoning_effort: e.target.value as WorkerReasoningEffort,
                                })
                              }
                            >
                              {REASONING_EFFORT_OPTIONS.map((ef) => (
                                <option key={ef.id} value={ef.id}>
                                  {ef.label}
                                </option>
                              ))}
                            </select>
                          </label>
                        )}
                      </div>
                      <div className="text-xs muted mono">
                        当前链路：{activeArchMeta.title} · Worker {omni?.worker_model ?? "deepseek-flash"} ({activeEffortMeta.id}) → TTS {TTS_PROVIDER_LABEL[activeTtsProvider]}
                      </div>
                    </div>
                  </details>

                  {feedback && (
                    <div className={`notice ${feedback.tone}`}>
                      <div>
                        <strong>{feedback.title}</strong>
                        {feedback.detail}
                      </div>
                    </div>
                  )}
                </>
              ) : section === "ros2" ? (
                <>
                  <div className="dsh-diag-grid">
                    <div className="dsh-diag-cell">
                      <span className="muted text-sm">DDS 桥接状态</span>
                      <strong className="row" style={{ gap: 6 }}>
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
                          ? "运行中"
                          : ros2Status?.state === "error"
                            ? "异常"
                            : "未启动"}
                      </strong>
                    </div>
                    <div className="dsh-diag-cell">
                      <span className="muted text-sm">ROS 2 节点全名</span>
                      <strong className="mono">
                        {ros2Status?.monitor.node_fqn ?? "/beni/beni_ros2_bridge"}
                      </strong>
                    </div>
                    <div className="dsh-diag-cell">
                      <span className="muted text-sm">发布 / 接收计数</span>
                      <strong className="mono">
                        {ros2Status?.monitor.published_messages ?? 0} TX ·{" "}
                        {ros2Status?.monitor.received_commands ?? 0} RX
                      </strong>
                    </div>
                  </div>

                  <div className="row between">
                    <Toggle
                      on={ros2AutoStart}
                      disabled={readOnly || demoMode}
                      label="守护进程启动时自动开启 ROS 2 桥接"
                      title="开启后每次启动 beni-daemon 会自动拉起内置 RTPS/DDS 节点"
                      onToggle={() => setRos2AutoStart((v) => !v)}
                    />
                    <div className="row" style={{ gap: 8 }}>
                      {ros2Status?.state === "running" && (
                        <button
                          type="button"
                          className="btn btn-sm btn-danger-soft"
                          disabled={ros2Busy || readOnly || demoMode}
                          onClick={() => void handleRos2Stop()}
                        >
                          停止桥接
                        </button>
                      )}
                      <button
                        type="button"
                        className="btn btn-sm btn-primary"
                        disabled={ros2Busy || readOnly || demoMode}
                        onClick={() => void handleRos2Start()}
                      >
                        <Icon name="play" size={13} />
                        {ros2Busy
                          ? "处理中…"
                          : ros2Status?.state === "running"
                            ? "应用并重启桥接"
                            : "一键启动 ROS 2 桥接"}
                      </button>
                    </div>
                  </div>

                  {ros2Status?.last_error && (
                    <div className="notice danger">
                      <div>
                        <strong>最近异常</strong>
                        {ros2Status.last_error}
                      </div>
                    </div>
                  )}

                  <div className="sheet-divider" />

                  <div className="form-grid-2">
                    <div className="field">
                      <span className="field-label">ROS_DOMAIN_ID（0–232）</span>
                      <input
                        type="number"
                        min={0}
                        max={232}
                        className="mono"
                        disabled={readOnly || demoMode}
                        value={ros2DomainId}
                        onChange={(e) => setRos2DomainId(e.target.value)}
                      />
                    </div>
                    <div className="field">
                      <span className="field-label">话题命名空间（Namespace）</span>
                      <input
                        type="text"
                        className="mono"
                        disabled={readOnly || demoMode}
                        value={ros2Namespace}
                        onChange={(e) => setRos2Namespace(e.target.value)}
                        placeholder="/beni"
                      />
                    </div>
                    <div className="field">
                      <span className="field-label">节点名称（Node Name）</span>
                      <input
                        type="text"
                        className="mono"
                        disabled={readOnly || demoMode}
                        value={ros2NodeName}
                        onChange={(e) => setRos2NodeName(e.target.value)}
                        placeholder="beni_ros2_bridge"
                      />
                    </div>
                    <div className="field">
                      <span className="field-label">相机图像上限帧率（FPS）</span>
                      <input
                        type="number"
                        min={0.5}
                        max={30}
                        step={0.5}
                        className="mono"
                        disabled={readOnly || demoMode || (!ros2PubCam && !ros2PubStereo)}
                        value={ros2CamFps}
                        onChange={(e) => setRos2CamFps(e.target.value)}
                      />
                    </div>
                    <div className="field">
                      <span className="field-label">cmd_vel 最大线速度映射（m/s）</span>
                      <input
                        type="number"
                        min={0.1}
                        max={3.0}
                        step={0.1}
                        className="mono"
                        disabled={readOnly || demoMode}
                        value={ros2MaxLin}
                        onChange={(e) => setRos2MaxLin(e.target.value)}
                      />
                    </div>
                    <div className="field">
                      <span className="field-label">cmd_vel 最大角速度映射（rad/s）</span>
                      <input
                        type="number"
                        min={0.2}
                        max={6.0}
                        step={0.1}
                        className="mono"
                        disabled={readOnly || demoMode}
                        value={ros2MaxAng}
                        onChange={(e) => setRos2MaxAng(e.target.value)}
                      />
                    </div>
                  </div>

                  <div className="row between" style={{ flexWrap: "wrap", gap: 10 }}>
                    <Toggle
                      on={ros2PubCam}
                      disabled={readOnly || demoMode}
                      label="发布主摄 CompressedImage"
                      title="转发主摄 JPEG 到 <ns>/camera/main/image_raw/compressed"
                      onToggle={() => setRos2PubCam((v) => !v)}
                    />
                    <Toggle
                      on={ros2PubStereo}
                      disabled={readOnly || demoMode}
                      label="发布双目 CompressedImage"
                      title="转发双目 JPEG 到 <ns>/camera/stereo/image_raw/compressed"
                      onToggle={() => setRos2PubStereo((v) => !v)}
                    />
                  </div>

                  <div className="sheet-divider" />

                  <div className="field">
                    <div className="row between" style={{ flexWrap: "wrap", gap: 6 }}>
                      <span className="field-label">终端快速互通命令（ROS 2 Humble / Jazzy）</span>
                      {!isNativeApp() && (
                        <span className="text-sm muted mono settings-path-chip">
                          {ros2Status?.config_path ?? "secrets/ros2_config.json"}
                        </span>
                      )}
                    </div>
                    <pre className="code-block" style={{ fontSize: 12, margin: 0 }}>{`conda activate ros2
export RMW_IMPLEMENTATION=rmw_cyclonedds_cpp
export CYCLONEDDS_URI='<CycloneDDS><Domain><General><Interfaces><NetworkInterface name="lo0"/></Interfaces></General></Domain></CycloneDDS>'
export ROS_DOMAIN_ID=${Math.max(0, Math.min(232, Math.round(Number(ros2DomainId) || 0)))}
ros2 node list --no-daemon
ros2 topic list -t --no-daemon
ros2 topic echo --no-daemon ${ros2Namespace.trim() || "/beni"}/odom
ros2 topic pub --once ${ros2Namespace.trim() || "/beni"}/cmd_posture std_msgs/msg/String "{data: 'stand'}"`}</pre>
                  </div>

                  {feedback && (
                    <div className={`notice ${feedback.tone}`}>
                      <div>
                        <strong>{feedback.title}</strong>
                        {feedback.detail}
                      </div>
                    </div>
                  )}
                </>
              ) : section === "robot" ? (
                <>
                  {demoMode && (
                    <div className="field">
                      <span className="field-label">连接本机 beni-daemon 地址（当前为浏览器仿真模式）</span>
                      <div className="row nowrap">
                        <input
                          type="text"
                          className="mono grow"
                          value={daemonUrl}
                          onChange={(e) => setDaemonUrl(e.target.value)}
                          placeholder="http://127.0.0.1:8765"
                          onKeyDown={(e) => {
                            if (e.key === "Enter") {
                              onConnectDaemon(daemonUrl);
                              onClose();
                            }
                          }}
                        />
                        <button
                          type="button"
                          className="btn btn-sm btn-primary"
                          onClick={() => {
                            onConnectDaemon(daemonUrl);
                            onClose();
                          }}
                        >
                          连接本机
                        </button>
                      </div>
                    </div>
                  )}

                  {connected && !demoMode && (
                    <div className="settings-key-card" style={{ gap: 8 }}>
                      <div className="row between" style={{ gap: 10, flexWrap: "wrap" }}>
                        <div className="row" style={{ gap: 7, minWidth: 0 }}>
                          <StatusDot tone="ok" />
                          <strong style={{ fontSize: 13 }}>当前已连接机器人</strong>
                          {robotAddr && <span className="mono text-xs muted">{robotAddr}</span>}
                        </div>
                        <button
                          type="button"
                          className="btn btn-sm btn-danger-soft"
                          disabled={saving}
                          onClick={() => void handleDisconnect()}
                        >
                          断开连接
                        </button>
                      </div>
                    </div>
                  )}

                  <div className="row between" style={{ flexWrap: "wrap", gap: 8 }}>
                    <Segmented<InputTab>
                      compact
                      ariaLabel="输入方式"
                      value={inputTab}
                      onChange={setInputTab}
                      options={[
                        { value: "form", label: "表单填写" },
                        { value: "json", label: "一键粘贴 Mondo JSON" },
                      ]}
                    />
                    {meta && (
                      <span className="hw-item text-sm muted" style={{ alignItems: "center" }}>
                        <StatusDot tone={meta.has_private_key ? "ok" : "warn"} />
                        {isNativeApp() ? (
                          <span>{meta.has_private_key ? "已保存本机配对凭据" : "尚未保存配对凭据"}</span>
                        ) : (
                          <span className="mono settings-path-chip">{meta.credentials_path}</span>
                        )}
                      </span>
                    )}
                  </div>

                  {loading ? (
                    <div className="text-sm muted" style={{ padding: "24px 0", textAlign: "center" }}>
                      正在读取本机凭据配置…
                    </div>
                  ) : inputTab === "json" ? (
                    <>
                      <div className="field">
                        <span className="field-label">粘贴 Mondo App 导出的完整配对 JSON</span>
                        <textarea
                          className="mono"
                          rows={8}
                          disabled={readOnly}
                          value={rawJson}
                          onChange={(e) => parseJsonIntoForm(e.target.value)}
                          placeholder={
                            '{\n  "local_ip": "192.168.31.177",\n  "sn": "RAARD...",\n  "pair_id": "...",\n  "private_key": "...",\n  "device_public_key": "..."\n}'
                          }
                          spellCheck={false}
                        />
                      </div>

                      <div className="form-grid-ip-port">
                        <div className="field">
                          <span className="field-label">覆盖机器人 IP（可选）</span>
                          <input
                            type="text"
                            disabled={readOnly}
                            value={localIp}
                            onChange={(e) => setLocalIp(e.target.value)}
                            placeholder="例如 192.168.31.177"
                          />
                        </div>
                        <div className="field">
                          <span className="field-label">端口</span>
                          <input
                            type="number"
                            disabled={readOnly}
                            value={port}
                            onChange={(e) => setPort(e.target.value)}
                            placeholder="1024"
                          />
                        </div>
                      </div>
                    </>
                  ) : (
                    <>
                      <div className="form-grid-ip-port">
                        <div className="field">
                          <span className="field-label">机器人局域网 IPv4</span>
                          <input
                            type="text"
                            disabled={readOnly}
                            value={localIp}
                            onChange={(e) => setLocalIp(e.target.value)}
                            placeholder="例如 192.168.31.177"
                          />
                        </div>
                        <div className="field">
                          <span className="field-label">端口</span>
                          <input
                            type="number"
                            disabled={readOnly}
                            value={port}
                            onChange={(e) => setPort(e.target.value)}
                            placeholder="1024"
                          />
                        </div>
                      </div>

                      <div className="field">
                        <span className="field-label">设备序列号 (SN，可选)</span>
                        <input
                          type="text"
                          disabled={readOnly}
                          value={sn}
                          onChange={(e) => setSn(e.target.value)}
                          placeholder="例如 RAARD00000000000"
                        />
                      </div>

                      <div className="field">
                        <span className="field-label">pair_id（支持 Base64 / UUID / Hex）</span>
                        <input
                          type="text"
                          className="mono"
                          disabled={readOnly}
                          value={pairId}
                          onChange={(e) => setPairId(e.target.value)}
                          placeholder="16 字节配对 ID"
                        />
                      </div>

                      <div className="field">
                        <span className="field-label">机器人公钥 device_public_key</span>
                        <input
                          type="text"
                          className="mono"
                          disabled={readOnly}
                          value={devicePubKey}
                          onChange={(e) => setDevicePubKey(e.target.value)}
                          placeholder="32 字节 X25519 公钥（Base64 或 Hex）"
                        />
                      </div>

                      <div className="field">
                        <div className="row between">
                          <span className="field-label">客户端私钥 private_key</span>
                          {meta?.has_private_key && (
                            <span className="text-sm" style={{ color: "var(--ok)" }}>
                              已安全保存（留空保持不变）
                            </span>
                          )}
                        </div>
                        <div className="row nowrap">
                          <input
                            type={showPriv ? "text" : "password"}
                            className="mono grow"
                            disabled={readOnly}
                            value={privateKey}
                            onChange={(e) => setPrivateKey(e.target.value)}
                            placeholder={
                              meta?.has_private_key
                                ? `已保存 ${meta.private_key_len} 字符私钥（受保护不回传，输入新值可替换）`
                                : "粘贴 32 字节 X25519 私钥"
                            }
                            autoComplete="off"
                          />
                          <button
                            type="button"
                            className="btn btn-subtle btn-icon"
                            onClick={() => setShowPriv((v) => !v)}
                            title={showPriv ? "隐藏私钥" : "显示私钥"}
                          >
                            <Icon name={showPriv ? "eyeOff" : "eye"} size={16} />
                          </button>
                        </div>
                      </div>
                    </>
                  )}

                  <div className="sheet-divider" />

                  <div className="row between" style={{ flexWrap: "wrap", gap: 10 }}>
                    <Toggle
                      on={suppressEgo}
                      disabled={readOnly || demoMode || egoBusy}
                      label="SDK 压制板载生物性"
                      title="建连后切手动模式并中位保活，防止自动回落宠物模式"
                      onToggle={() => {
                        const next = !suppressEgo;
                        setSuppressEgo(next);
                        setEgoBusy(true);
                        void apiRequest("/api/safety/unlock", {
                          method: "POST",
                          role,
                          body: { suppress_onboard_ego: next },
                        })
                          .then(() =>
                            notify(
                              next
                                ? "已开启 SDK 生物性压制"
                                : "已关闭 SDK 生物性压制",
                            ),
                          )
                          .catch((e) => {
                            setSuppressEgo(!next);
                            notify(`切换生物性压制失败: ${(e as Error).message}`);
                          })
                          .finally(() => setEgoBusy(false));
                      }}
                    />
                    <Toggle
                      on={speechBodySway}
                      disabled={readOnly || demoMode || swayBusy}
                      label="说话时全身律动"
                      title="站立说话时随语音节奏轻微律动，关闭则保持静止"
                      onToggle={handleToggleSpeechBodySway}
                    />
                  </div>

                  <div className="row between">
                    <Toggle
                      on={enableStereo}
                      disabled={readOnly}
                      label="启用双目第二视频轨 (stereo)"
                      title="默认开启以支持新固件主摄+双目双轨；老固件可关闭（持久保存）"
                      onToggle={() => setEnableStereo((v) => !v)}
                    />
                    <Toggle
                      on={zigzagStatus}
                      disabled={readOnly}
                      label="robot/status zigzag 编码"
                      onToggle={() => setZigzagStatus((v) => !v)}
                    />
                  </div>

                  {!readOnly && (
                    <div className="vq-settings-card">
                      <div className="vq-settings-card-head">
                        <div className="row" style={{ gap: 6 }}>
                          <Icon name="sliders" size={14} />
                          <strong>图传画质、码率与双目流控制</strong>
                        </div>
                        <span className="text-xs muted">可即时关闭双目、调目标码率或提升本地渲染画质</span>
                      </div>
                      <VideoQualityControlsBody
                        connected={connected}
                        role={role}
                        notify={notify}
                      />
                    </div>
                  )}

                  {!readOnly && !demoMode && (() => {
                    const isMockConnected = connected && Boolean(robotAddr?.toLowerCase().includes("mock"));
                    return (
                      <div className="tts-advanced-fold">
                        <button
                          type="button"
                          className="tts-advanced-toggle"
                          aria-expanded={robotDebugOpen}
                          onClick={() => setRobotDebugOpen((v) => !v)}
                        >
                          <div className="row" style={{ gap: 8 }}>
                            <Icon name="terminal" size={14} />
                            <span>调试模式</span>
                            {isMockConnected && <span className="voice-tag accent">M2 仿真中</span>}
                          </div>
                          <span className="text-xs muted">
                            {robotDebugOpen ? "收起 ▴" : "本地 M2 仿真 ▾"}
                          </span>
                        </button>

                        {robotDebugOpen && (
                          <div className="tts-advanced-body">
                            <div className="row between" style={{ gap: 10, flexWrap: "wrap" }}>
                              <div>
                                <strong style={{ fontSize: 13 }}>本地 M2 仿真</strong>
                                <div className="text-xs muted">无真机时启动本地协议仿真</div>
                              </div>
                              <button
                                type="button"
                                className="btn btn-sm btn-subtle"
                                disabled={saving || isMockConnected}
                                onClick={() => void switchToMock()}
                              >
                                {isMockConnected ? "已在 M2 仿真中" : "启动 M2 仿真"}
                              </button>
                            </div>
                          </div>
                        )}
                      </div>
                    );
                  })()}

                  {feedback && (
                    <div className={`notice ${feedback.tone}`}>
                      <div>
                        <strong>{feedback.title}</strong>
                        {feedback.detail}
                      </div>
                    </div>
                  )}
                </>
              ) : null}

              {section === "mobile" && (() => {
                const fallbackOrigin =
                  typeof window !== "undefined" ? `${window.location.origin}/` : "http://127.0.0.1:8765/";
                const activeAccessUrl =
                  selectedLanUrl ||
                  serverNet?.primary_lan_url ||
                  serverNet?.lan_urls[0]?.url ||
                  serverNet?.local_url ||
                  fallbackOrigin;
                const localPreviewOrigin = (getDaemonBaseUrl() || (typeof window !== "undefined" ? window.location.origin : "http://127.0.0.1:8765")).replace(/\/$/, "");
                const copyText = async (txt: string, okMsg: string) => {
                  try {
                    await navigator.clipboard.writeText(txt);
                    notify(okMsg);
                  } catch {
                    notify(`请手动复制：${txt}`);
                  }
                };
                const refreshServerNet = () => {
                  setNetRefreshing(true);
                  void apiRequest<{ data: ServerNetworkInfo }>("/api/server/network", { role })
                    .then((res) => {
                      setServerNet(res.data);
                      setSelectedLanUrl(res.data.primary_lan_url || res.data.lan_urls[0]?.url || res.data.local_url);
                      notify("已刷新本机局域网访问地址");
                    })
                    .catch((e) => notify(`刷新地址失败: ${(e as Error).message}`))
                    .finally(() => setNetRefreshing(false));
                };

                return (
                <>
                  {runtimePlatform === "ios" || runtimePlatform === "android" ? (
                    <div className="notice ok" style={{ padding: "10px 12px" }}>
                      <div>
                        <strong>{runtimePlatform === "ios" ? "iOS 本机独立模式" : "Android 本机独立模式"}</strong>
                        守护内核、硬件解码与 Agent 均在当前设备运行。
                      </div>
                    </div>
                  ) : (
                    <>
                      {runtimePlatform === "macos" && (
                        <div className="notice ok" style={{ padding: "10px 12px" }}>
                          <div>
                            <strong>macOS 本机独立模式（含 ROS 2 与局域网服务）</strong>
                            同一 Wi-Fi 下的手机 / iPad 可直接扫码连接。
                          </div>
                        </div>
                      )}
                      {/* Server Mobile Web App Access: QR Code + LAN IP + Embedded Desktop App Simulator */}
                      <div className="mobile-access-card">
                    <div className="mobile-qr-col">
                      <div className="mobile-qr-frame">
                        <QrCodeSvg value={activeAccessUrl} size={138} label={`扫码打开 ${activeAccessUrl}`} />
                      </div>
                      <span className="mobile-qr-caption">iPhone / iPad 相机扫码</span>
                    </div>

                    <div className="mobile-access-info">
                      <div className="row between" style={{ gap: 8 }}>
                        <div className="row" style={{ gap: 6 }}>
                          <StatusDot
                            tone={
                              serverNet
                                ? serverNet.lan_enabled
                                  ? "ok"
                                  : "warn"
                                : demoMode
                                  ? "info"
                                  : "neutral"
                            }
                          />
                          <strong style={{ fontSize: 13.5 }}>
                            {serverNet
                              ? serverNet.lan_enabled
                                ? `局域网服务已就绪 (${serverNet.bind_host}:${serverNet.port})`
                                : `当前仅本机监听 (${serverNet.bind_host}:${serverNet.port})`
                              : demoMode
                                ? "浏览器仿真模式"
                                : "移动 App 端局域网直连"}
                          </strong>
                        </div>
                        {!demoMode && (
                          <button
                            type="button"
                            className="btn btn-sm btn-ghost"
                            disabled={netRefreshing}
                            onClick={refreshServerNet}
                            title="重新检测本机局域网 IP"
                          >
                            <Icon name="refresh" size={13} />
                            刷新
                          </button>
                        )}
                      </div>

                      <div className="mobile-url-box">
                        <code className="mono">{activeAccessUrl}</code>
                        <button
                          type="button"
                          className="btn btn-sm btn-primary"
                          onClick={() => void copyText(activeAccessUrl, `已复制访问地址：${activeAccessUrl}`)}
                        >
                          复制地址
                        </button>
                      </div>

                      {serverNet && serverNet.lan_urls.length > 1 && (
                        <div className="mobile-nic-pills" role="group" aria-label="切换局域网网卡 IP">
                          {serverNet.lan_urls.map((ep) => (
                            <button
                              key={ep.url}
                              type="button"
                              className={`option-pill compact-pill ${activeAccessUrl === ep.url ? "selected" : ""}`}
                              onClick={() => setSelectedLanUrl(ep.url)}
                            >
                              {ep.ip}
                              {ep.primary ? " · 主网卡" : ""}
                            </button>
                          ))}
                        </div>
                      )}

                      {serverNet && !serverNet.lan_enabled && (
                        <div className="notice warn" style={{ padding: "8px 10px", fontSize: 12 }}>
                          <div>
                            <strong>手机无法访问 127.0.0.1</strong>
                            请用默认局域网模式重启服务：<code>beni-daemon daemon --host 0.0.0.0 --port {serverNet.port}</code>
                          </div>
                        </div>
                      )}

                      <span className="text-xs muted">
                        同一 Wi-Fi 下扫码或输入 IP 访问；iOS Safari 可「添加到主屏幕」。
                      </span>

                      {viewport.layoutClass === "desktop" && (
                        <div className="mobile-sim-bar">
                          <span className="text-xs" style={{ fontWeight: 650, color: "var(--text)" }}>
                            App 端内嵌仿真预览：
                          </span>
                          <button
                            type="button"
                            className="btn btn-sm btn-subtle"
                            onClick={() => setAppPreviewDevice("phone")}
                          >
                            <Icon name="smartphone" size={13} />
                            iPhone 竖屏 (393×852)
                          </button>
                          <button
                            type="button"
                            className="btn btn-sm btn-subtle"
                            onClick={() => setAppPreviewDevice("tablet")}
                          >
                            <Icon name="joystick" size={13} />
                            iPad 横屏 (1194×834)
                          </button>
                          <a
                            className="btn btn-sm btn-ghost"
                            href={`${localPreviewOrigin}/?preview=phone`}
                            target="_blank"
                            rel="noopener noreferrer"
                          >
                            <Icon name="externalLink" size={13} />
                            新窗口
                          </a>
                        </div>
                      )}
                    </div>
                  </div>
                    </>
                  )}

                  {(hasSystemVoice || showNativeDeepSeekKey) && (
                    <>
                      <div className="sheet-divider" />
                      <div className="settings-shortcut-card">
                        <div className="row between" style={{ gap: 10, flexWrap: "wrap" }}>
                          <div className="col-stack" style={{ gap: 3, minWidth: 0 }}>
                            <strong style={{ fontSize: 13 }}>DeepSeek 单 Key（Agent + 语音识别 + 语音合成）</strong>
                            <span className="text-xs muted">
                              DeepSeek：{deepseekKeyReady ? "已就绪" : "未配置"}
                              {omni?.configured ? ` · 百炼：已配置 (${omni.api_key_masked ?? ""})` : ""}
                            </span>
                          </div>
                          <button
                            type="button"
                            className="btn btn-sm btn-subtle"
                            onClick={() => setSection("dsh")}
                          >
                            前往配置密钥 →
                          </button>
                        </div>
                        <div className="row between" style={{ gap: 10, flexWrap: "wrap" }}>
                          <div className="col-stack" style={{ gap: 3, minWidth: 0 }}>
                            <strong style={{ fontSize: 13 }}>语音合成与音色</strong>
                            <span className="text-xs muted">
                              当前引擎：{TTS_PROVIDER_LABEL[activeTtsProvider]} · {activeProviderVoiceSummary}
                            </span>
                          </div>
                          <button
                            type="button"
                            className="btn btn-sm btn-subtle"
                            onClick={() => setSection("voice")}
                          >
                            前往配置语音引擎 →
                          </button>
                        </div>
                      </div>
                    </>
                  )}

                  <div className="sheet-divider" />

                  <div className="field">
                    <span className="field-label">驾驶面板操控模式</span>
                    <Segmented<DriveControlMode>
                      ariaLabel="驾驶操控模式"
                      value={mobilePrefs.driveControlMode}
                      onChange={(mode) => {
                        triggerHaptic("light");
                        setMobilePrefs({ driveControlMode: mode });
                      }}
                      options={[
                        { value: "auto", label: "自动（触屏双摇杆）" },
                        { value: "joystick", label: "始终双摇杆" },
                        { value: "keyboard", label: "始终 WASD 键帽" },
                      ]}
                    />
                    <span className="text-xs muted">
                      触屏或小屏默认双摇杆，驾驶面板右上角可随时切换。
                    </span>
                  </div>

                  <div className="field">
                    <span className="field-label">触屏布局</span>
                    <div className="col-stack" style={{ gap: 10 }}>
                      <Toggle
                        on={mobilePrefs.show3dPip}
                        tone="accent"
                        label="叠加 3D 数字孪生小窗"
                        title="以可折叠小窗叠加在主画面角落"
                        onToggle={() => {
                          const next = !mobilePrefs.show3dPip;
                          setMobilePrefs({ show3dPip: next });
                          triggerHaptic("light");
                        }}
                      />
                      <Toggle
                        on={mobilePrefs.autoLandscapeHud}
                        tone="accent"
                        label="手机横屏自动全屏驾驶"
                        title="关闭时仅通过「全屏横屏」按钮手动进入"
                        onToggle={() => {
                          const next = !mobilePrefs.autoLandscapeHud;
                          setMobilePrefs({ autoLandscapeHud: next });
                          triggerHaptic("light");
                          notify(next ? "已开启横屏自动全屏驾驶" : "已关闭横屏自动全屏驾驶");
                        }}
                      />
                      <Toggle
                        on={mobilePrefs.hapticsEnabled}
                        label="触觉震动反馈"
                        onToggle={() => setMobilePrefs({ hapticsEnabled: !mobilePrefs.hapticsEnabled })}
                      />
                      <Toggle
                        on={mobilePrefs.mobile3dPowerSaver}
                        label="移动端 3D 省电模式"
                        onToggle={() => setMobilePrefs({ mobile3dPowerSaver: !mobilePrefs.mobile3dPowerSaver })}
                      />
                    </div>
                  </div>

                  {(onToggleTheme || onRoleChange || onToggleSafetyLock) && (
                    <>
                      <div className="sheet-divider" />
                      <div className="field">
                        <span className="field-label">外观、角色与安全锁快捷控制</span>
                        <div className="row" style={{ gap: 10, flexWrap: "wrap" }}>
                          {onToggleTheme && theme && (
                            <button
                              type="button"
                              className="btn btn-sm btn-subtle"
                              onClick={() => {
                                triggerHaptic("light");
                                onToggleTheme();
                              }}
                            >
                              <Icon name={theme === "light" ? "moon" : "sun"} size={14} />
                              {theme === "light" ? "切换暗色模式" : "切换亮色模式"}
                            </button>
                          )}

                          {onRoleChange && (
                            <Segmented<UiRole>
                              compact
                              ariaLabel="权限主体"
                              value={role}
                              onChange={(r) => {
                                triggerHaptic("light");
                                onRoleChange(r);
                              }}
                              options={[
                                { value: "debug", label: "调试模式" },
                                { value: "guardian", label: "监护模式" },
                              ]}
                            />
                          )}

                          {onToggleSafetyLock && safetyLocked !== undefined && (
                            <button
                              type="button"
                              className={`btn btn-sm ${safetyLocked ? "btn-subtle" : "btn-danger-soft"}`}
                              disabled={safetyBusy || role !== "debug"}
                              onClick={onToggleSafetyLock}
                            >
                              <Icon name="shield" size={14} />
                              {safetyLocked ? "安全锁：已开启（点击解锁）" : "安全锁：已解除（点击锁定）"}
                            </button>
                          )}
                        </div>
                      </div>
                    </>
                  )}

                  <div className="sheet-divider" />

                  <div className="field">
                    <span className="field-label">关于 OhMyBeni 与运行环境</span>
                    <div className="kv-matrix kv-responsive" style={{ gridTemplateColumns: "repeat(3, minmax(0, 1fr))" }}>
                      <div className="kv-cell">
                        <div className="kv-k">版本 / 构建</div>
                        <div className="kv-v mono">
                          v{buildInfo.nativeAppVersion || buildInfo.version}
                          {buildInfo.gitSha ? ` (${buildInfo.gitSha})` : ""}
                        </div>
                      </div>
                      <div className="kv-cell">
                        <div className="kv-k">构建时间</div>
                        <div className="kv-v mono">{buildInfo.buildTime || "开发态"}</div>
                      </div>
                      <div className="kv-cell">
                        <div className="kv-k">运行宿主</div>
                        <div className="kv-v">
                          {runtimePlatform === "ios"
                            ? "iOS 原生 App"
                            : runtimePlatform === "macos"
                              ? "macOS 原生 App"
                              : runtimePlatform === "android"
                                ? "Android 原生 App"
                                : "Web 浏览器"}
                        </div>
                      </div>
                    </div>

                    <div className="mobile-cap-grid">
                      {(
                        [
                          ["hardwareVideoDecoder", "硬件 H.265 解码"],
                          ["nativeAudioCapture", "原生 16kHz AEC 采音"],
                          ["systemTts", "系统离线 TTS"],
                          ["systemAsr", "系统离线 ASR"],
                          ["embeddedDsh", "App 内嵌本机 DSH"],
                          ["remoteTunnel", "远端 Agent 隧道"],
                          ["localRos2", "ROS 2 DDS 原生桥接"],
                        ] as const
                      ).map(([key, label]) => {
                        const ready = nativeCaps[key];
                        return (
                          <div key={key} className={`mobile-cap-chip ${ready ? "ready" : ""}`}>
                            <StatusDot tone={ready ? "ok" : "neutral"} />
                            <span>{label}</span>
                            <span className="text-xs muted">{ready ? "原生就绪" : "Web 态"}</span>
                          </div>
                        );
                      })}
                    </div>
                  </div>
                </>
                );
              })()}
            </div>

            {section === "wake" && (
              <footer className="modal-foot">
                <span className="text-xs muted">修改后点击右侧保存生效</span>
                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={omniBusy || readOnly || demoMode}
                  onClick={() => void handleSaveWakeSettings()}
                >
                  {omniBusy ? "保存中…" : "保存免提设置"}
                </button>
              </footer>
            )}

            {section === "ros2" && (
              <footer className="modal-foot">
                <span className="text-xs muted">
                  保存后会持久化到 secrets/ros2_config.json；若桥接运行中将自动热重启生效
                </span>
                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={ros2Busy || readOnly || demoMode}
                  onClick={() => void handleRos2Save()}
                >
                  {ros2Busy ? "保存中…" : "保存 ROS 2 配置"}
                </button>
              </footer>
            )}

            {section === "robot" && (
              <footer className="modal-foot">
                <div className="row" style={{ gap: 6, flexWrap: "wrap" }}>
                  {connected && !demoMode && (
                    <button
                      type="button"
                      className="btn btn-sm btn-danger-soft"
                      disabled={saving}
                      onClick={() => void handleDisconnect()}
                    >
                      断开连接
                    </button>
                  )}
                  <button
                    type="button"
                    className="btn btn-sm btn-subtle"
                    disabled={saving || readOnly}
                    onClick={() => void handleSave(false)}
                  >
                    仅保存
                  </button>
                </div>

                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={saving || readOnly}
                  onClick={() => void handleSave(true)}
                >
                  <Icon name="plug" size={15} />
                  {saving ? "正在校验并连接…" : "保存并立即连接真机"}
                </button>
              </footer>
            )}
          </div>
        </div>
      </div>

      {/* Embedded Desktop App Simulator Preview (iPhone Portrait / iPad Landscape) */}
      {appPreviewDevice && (
        <div
          className="app-sim-backdrop"
          role="dialog"
          aria-modal="true"
          aria-label="OhMyBeni App 端仿真预览"
          onClick={() => setAppPreviewDevice(null)}
        >
          <div className="app-sim-dialog" onClick={(e) => e.stopPropagation()}>
            <header className="app-sim-head">
              <div className="row" style={{ gap: 10 }}>
                <Icon name="smartphone" size={16} />
                <strong style={{ fontSize: 14 }}>OhMyBeni App 端交互仿真预览</strong>
                <Segmented<"phone" | "tablet">
                  compact
                  ariaLabel="切换仿真设备"
                  value={appPreviewDevice}
                  onChange={setAppPreviewDevice}
                  options={[
                    { value: "phone", label: "iPhone 竖屏 (393×852)" },
                    { value: "tablet", label: "iPad 横屏 (1194×834)" },
                  ]}
                />
              </div>
              <div className="row" style={{ gap: 8 }}>
                {serverNet?.primary_lan_url && (
                  <code className="mono text-xs muted">{serverNet.primary_lan_url}</code>
                )}
                <button
                  type="button"
                  className="btn btn-sm btn-ghost"
                  onClick={() => setAppPreviewDevice(null)}
                >
                  <Icon name="close" size={14} />
                  关闭仿真
                </button>
              </div>
            </header>

            <div className="app-sim-stage">
              <div className={`app-sim-bezel is-${appPreviewDevice}`}>
                <iframe
                  key={appPreviewDevice}
                  title={`OhMyBeni ${appPreviewDevice === "phone" ? "iPhone" : "iPad"} 仿真`}
                  src={`${(getDaemonBaseUrl() || window.location.origin).replace(/\/$/, "")}/?preview=${appPreviewDevice}`}
                  className="app-sim-iframe"
                  allow="microphone; fullscreen"
                />
              </div>
            </div>
          </div>
        </div>
      )}
    </div>
  );
};
