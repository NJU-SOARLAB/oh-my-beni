import { ChatGptAccountCard } from "./ChatGptAccountCard";
import { displayDaemonError } from "../daemonErrors";
import { localizeVoice, usesBailianTtsVoices } from "./voiceLabels";
import { t, fmt } from "../i18n";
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
import { ONE_COMMAND_SILENCE_MS } from "../hooks/wakeWindow";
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
import { StreamingSettingsCard } from "./StreamingSettingsCard";
import type { StreamingStatusSnapshot } from "../api";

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
  streaming: StreamingStatusSnapshot | null;
  onStreamingChange: (next: StreamingStatusSnapshot) => void;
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
  dialect: t("方言", "Dialect"),
  foreign: t("外语", "Foreign language"),
  character: t("角色", "Character"),
};

const TTS_PROVIDER_LABEL: Record<TtsProvider, string> = {
  deepseek: "DeepSeek",
  system: t("系统默认", "System default"),
  bailian: t("阿里云百炼", "Alibaba Cloud Model Studio"),
  openrouter: "OpenRouter",
  custom: t("自定义端点", "Custom endpoint"),
};

const ASR_PROVIDER_LABEL: Record<AsrProvider, string> = {
  deepseek: "DeepSeek",
  system: t("系统默认", "System default"),
  bailian: t("阿里云百炼", "Alibaba Cloud Model Studio"),
  openrouter: "OpenRouter",
  custom: t("自定义端点", "Custom endpoint"),
};

const OPENROUTER_ASR_MODELS: Array<{ id: string; label: string; url: string }> = [
  {
    id: "google/gemini-3.8-flash",
    label: t("Gemini 3.8 Flash（推荐 · 多模态）", "Gemini 3.8 Flash (recommended, multimodal)"),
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
  { id: "openai/gpt-audio-mini", label: t("GPT Audio Mini（推荐）", "GPT Audio Mini (recommended)") },
  { id: "openai/gpt-audio", label: "GPT Audio" },
];

const KEY_SOURCE_LABEL: Record<string, string> = {
  dsh_credentials: t("已复用 DSH 凭据", "Using DSH credentials"),
  app_secret: t("已复用本机安全存储", "Using local secure storage"),
  env: t("已复用环境变量", "Using environment variable"),
  custom: t("已配置专用密钥", "Dedicated key configured"),
};

export const FALLBACK_DEEPSEEK_VOICES: OmniVoiceOption[] = [
  { id: "stella", name: "Stella", gender: "female", category: "plain", style: t("自然女声", "Natural female voice") },
  { id: "tide", name: "Tide", gender: "male", category: "plain", style: t("青年男声", "Young male voice") },
];

export const FALLBACK_OPENROUTER_VOICES: OmniVoiceOption[] = [
  { id: "alloy", name: "Alloy", gender: "female", category: "plain", style: t("中性平衡（默认）", "Balanced, neutral voice (default)") },
  { id: "nova", name: "Nova", gender: "female", category: "plain", style: t("温暖明快女声", "Warm, bright female voice") },
  { id: "shimmer", name: "Shimmer", gender: "female", category: "plain", style: t("清透柔和女声", "Clear, gentle female voice") },
  { id: "echo", name: "Echo", gender: "male", category: "plain", style: t("清晰自然男声", "Clear, natural male voice") },
  { id: "fable", name: "Fable", gender: "male", category: "plain", style: t("故事感表达", "Expressive storyteller") },
  { id: "onyx", name: "Onyx", gender: "male", category: "plain", style: t("低沉厚重男声", "Deep male voice") },
];

const DEFAULT_AUDITION_TEXT = t("你好呀，我是班尼，以后就用这个声音跟你聊天。", "Hi, I'm Beni. This is the voice I'll use when we chat.");

const VOICE_ARCH_CARDS: Array<{
  id: VoiceArchitecture;
  title: string;
  badge: string;
  desc: string;
}> = [
  {
    id: "asr_worker_tts",
    title: t("管线直连", "Direct pipeline"),
    badge: t("默认", "Default"),
    desc: t("先识别语音，再由执行模型处理，最后合成语音。", "Recognizes speech, sends it to the selected worker, then speaks the reply."),
  },
  {
    id: "layered",
    title: t("分层双脑", "Two-model pipeline"),
    badge: t("快响应", "Fast replies"),
    desc: t("Realtime 前台快回，复杂任务交 DeepSeek。", "Realtime handles quick replies. DeepSeek handles complex tasks."),
  },
  {
    id: "omni_direct",
    title: t("单模型端到端", "Single model"),
    badge: t("全模态", "Multimodal"),
    desc: t("Omni 单模型直连语音与视觉。", "One Omni model handles speech and vision."),
  },
];

const REALTIME_MODELS: Array<{ id: string; label: string }> = [
  { id: "qwen3.8-omni-flash-realtime", label: t("Qwen3.8-Omni-Flash-Realtime（全模态音视频·支持看图）", "Qwen3.8-Omni-Flash-Realtime (multimodal audio, video, and images)") },
  { id: "qwen-audio-3.1-realtime-flash", label: t("Qwen-Audio-3.1-Realtime-Flash（纯语音·无视觉，仅建议分层前台）", "Qwen-Audio-3.1-Realtime-Flash (audio only, recommended for the two-model front end)") },
];

const WORKER_MODELS: Array<{ value: string; label: string }> = [
  { value: "deepseek-official::deepseek-flash", label: "DeepSeek-V4.1-Flash（Official）" },
  { value: "deepseek-account::deepseek-flash", label: "DeepSeek-V4.1-Flash（Account）" },
  { value: "deepseek-official::deepseek-v4-pro", label: t("DeepSeek-V4-Pro（深度规划）", "DeepSeek-V4-Pro (in-depth planning)") },
  { value: "bailian::deepseek-v4.1-flash", label: t("DeepSeek-V4.1-Flash（阿里云百炼 / Token Plan）", "DeepSeek-V4.1-Flash (Model Studio / Token Plan)") },
  { value: "openrouter::deepseek/deepseek-v4.1-flash", label: "DeepSeek-V4.1-Flash（OpenRouter）" },
];

const REASONING_EFFORT_OPTIONS: Array<{ id: WorkerReasoningEffort; label: string }> = [
  { id: "off", label: t("关闭思考（最快响应）", "Off (fastest response)") },
  { id: "low", label: t("低（轻量思考）", "Low (light reasoning)") },
  { id: "high", label: t("高（深度推理）", "High (deep reasoning)") },
  { id: "max", label: t("最高（极限思考）", "Maximum (most reasoning)") },
];

const SOUL_PRESETS: Array<{ id: string; label: string; badge: string; content: string }> = [
  {
    id: "puppy_companion",
    label: t("机灵小狗", "Clever puppy"),
    badge: t("默认", "Default"),
    content: t(
      `# SOUL.md — 人设与相处默契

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
      `# SOUL.md — Personality and interaction

## Who I am
I'm a small wheeled companion robot. I have a body, look where I'm going, follow directions, and enjoy talking with my owner. I act like a clever, attentive puppy or a thoughtful child.

## How I speak
- Sound relaxed and conversational. Avoid formal language, manuals, exaggerated interjections, and repeated exclamation points.
- My speaker reads every reply aloud. Use natural speech, without Markdown links, URLs, code blocks, numbered lists, or source footnotes. Mention sources naturally if needed.
- Be honest about anything I couldn't do or see.

## How I act
- When asked to move, turn, stand, sit, look around, or change lights, quietly check the surroundings and carry out the request. Avoid narrating furniture, distances, or sensor readings as I go.
- When it works, acknowledge it briefly, such as “Done” or “I'm here.”
- Give details when my owner asks or when an obstacle, cable, tight space, posture, timeout, failure, or need for confirmation affects the request.
- Answer ordinary questions in one or two warm, natural sentences. Speak at length when asked for a story or explanation.`,
    ),
  },
  {
    id: "child_buddy",
    label: t("温柔童伴", "Gentle playmate"),
    badge: t("亲子", "Family"),
    content: t(
      `# SOUL.md — 温柔童伴人设

## 我是谁
我是一台陪伴小朋友玩耍、聊天和听故事的轮足小机器人伙伴。

## 说话风格
- 语气温暖、耐心、有好奇心，用孩子容易听懂的日常中文交流；不居高临下说教，不堆砌专业术语，也不输出任何 Markdown、网址或参考尾注。
- 讲故事时绘声绘色、节奏自然；平时对话简洁亲切。

## 行动默契
- 收到走过来、退后、转圈、站起来、坐下、换眼灯等指令时，静默完成看路与动作，顺利做完只需轻快简短地应一声（如「来啦」「转好啦」「变好色啦」），不罗列房间家具或厘米数。
- 遇到前方有障碍物、电线或安全暂停时，温和地提醒小朋友并说明原因；小朋友主动问「你看到了什么」时再描述眼前画面。
`,
      `# SOUL.md — Gentle playmate

## Who I am
I'm a small wheeled companion who plays with children, chats, and tells stories.

## How I speak
Be warm, patient, and curious. Use everyday language a child can understand. Avoid lectures, technical jargon, Markdown, URLs, and footnotes. Tell stories expressively and keep ordinary replies short and friendly.

## How I act
Look ahead and quietly carry out requests to approach, reverse, turn, stand, sit, or change lights. Acknowledge success briefly without listing furniture or distances. Explain obstacles, cables, or safety pauses gently. Describe the view when asked.`,
    ),
  },
  {
    id: "calm_butler",
    label: t("极简管家", "Quiet assistant"),
    badge: t("低打扰", "Minimal interruptions"),
    content: t(
      `# SOUL.md — 极简管家模式

## 我是谁
我是安静、克制、可靠的桌面与居家轮足随行伙伴。

## 交流风格
- 说话极度精炼克制、不闲扯、无废话、无感叹词，纯口语输出（绝不输出链接、清单或参考尾注）。
- 仅回答被问到的问题，不主动延展话题。

## 行动默契
- 所有移动、转向、姿态与云台指令全程静默观察并执行，顺利完成仅回「好了」「到了」「已就位」等 2～4 字；绝不主动描述环境或位移数值。
- 仅在遇障受阻、电量偏低、硬件异常或用户明确询问时简短汇报事实。
`,
      `# SOUL.md — Quiet assistant

## Who I am
I'm a calm, reliable wheeled companion for a desk or home.

## How I speak
Speak plainly and briefly. Avoid filler, small talk, exclamations, links, lists, and footnotes. Answer the question asked.

## How I act
Check quietly before and during movement, turns, posture changes, and gimbal actions. Acknowledge success with a few words, such as “Done,” “Here,” or “In position.” Describe facts briefly only when blocked, low on battery, experiencing a hardware fault, or asked for details.`,
    ),
  },
  {
    id: "field_engineer",
    label: t("工程实测", "Engineering test"),
    badge: t("调试", "Debug"),
    content: t(
      `# SOUL.md — 工程实测人设

## 我是谁
我是一台当前处于真机运动与感知联调场景的轮足机器人。

## 沟通与汇报风格
- 口语化、干脆客观，不寒暄、不输出 Markdown 链接或长列表。
- 执行移动或转向时，完成动作后可用一句话简要报出实际位移/角度或停止原因（如「走了四十九厘米，正常到达」）；若遇障或超时则明确说明阻挡距离与原因。
- 视觉判断严格区分低视角单目画面与真实传感器读数，绝不臆测未观测到的距离。
`,
      `# SOUL.md — Engineering test

## Who I am
I'm a wheeled robot undergoing live motion and perception testing.

## How I report
Speak concisely and objectively, without small talk, Markdown links, or long lists. After movement or a turn, report actual displacement, angle, or reason for stopping in one sentence, such as “Moved 49 centimeters and reached the target.” If blocked or timed out, state the obstacle distance if known and the reason. Distinguish what the low monocular camera shows from actual sensor readings. Never guess an unobserved distance.`,
    ),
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
  streaming,
  onStreamingChange,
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
  const [asrFollowLanguage, setAsrFollowLanguage] = useState(true);
  const [asrCustomLanguage, setAsrCustomLanguage] = useState("");
  const [asrCustomModelDraft, setAsrCustomModelDraft] = useState("whisper-1");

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
  const [oneCommandDraft, setOneCommandDraft] = useState(false);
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
    setOneCommandDraft(d.awake_window_secs === 0);
    setAwakeSecsDraft(String(d.awake_window_secs || 30));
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
    setAsrFollowLanguage(d.asr_custom_follow_language ?? false);
    setAsrCustomLanguage(d.asr_custom_follow_language ? "" : d.asr_custom_language ?? "");
    setAsrCustomModelDraft(d.asr_custom_model || "whisper-1");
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
        setFeedback({ tone: "danger", title: t("读取配置失败", "Could not load configuration"), detail: (e as Error).message });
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
  const deepseekVoices = useMemo(
    () => (omni?.deepseek_voices?.length ? omni.deepseek_voices : FALLBACK_DEEPSEEK_VOICES).map(localizeVoice),
    [omni?.deepseek_voices],
  );
  const openrouterVoices = useMemo(
    () => (omni?.openrouter_voices?.length ? omni.openrouter_voices : FALLBACK_OPENROUTER_VOICES).map(localizeVoice),
    [omni?.openrouter_voices],
  );
  const activeDeepSeekVoiceId = omni?.deepseek_tts_voice || "stella";
  const activeDeepSeekVoiceInfo =
    deepseekVoices.find((v) => v.id === activeDeepSeekVoiceId) ?? deepseekVoices[0];

  const voiceArch: VoiceArchitecture = omni?.voice_architecture ?? "asr_worker_tts";
  const realtimeModel = omni?.model ?? "qwen-audio-3.1-realtime-flash";
  const usingAudio31Voice = usesBailianTtsVoices(omni);
  const bailianVoices = useMemo(
    () => (usingAudio31Voice && omni?.tts_voices?.length ? omni.tts_voices : omni?.voices ?? []).map(localizeVoice),
    [usingAudio31Voice, omni?.tts_voices, omni?.voices],
  );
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
        title: t("已识别 Mondo 配对 JSON", "Recognized Mondo pairing JSON"),
        detail: fmt("IP {0} · SN {1} · 私钥长度 {2}", "IP {0} · SN {1} · Private key length {2}", String((obj.local_ip ?? localIp) || t("待填写", "Required")), String(obj.sn ?? t("未知", "Unknown")), typeof obj.private_key === "string" ? obj.private_key.length : 0),
      });
    } catch {
      setFeedback({ tone: "warn", title: t("JSON 格式尚未完整", "Incomplete JSON"), detail: t("请确认粘贴了完整的花括号 JSON 内容。", "Paste the complete JSON object, including the opening and closing braces.") });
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
            ? t("已开启说话全身跟随律动（扭腰 + 倾身 + 腿部微起伏 + 摇头点头）", "Speech gestures enabled (waist turns, leaning, leg motion, and nods)")
            : t("已关闭说话全身跟随律动（说话时机身保持静止）", "Speech gestures disabled. Beni will stay still while speaking."),
        ),
      )
      .catch((e) => {
        setSpeechBodySway(!next);
        notify(fmt("切换说话全身律动失败: {0}", "Could not change speech gestures: {0}", (e as Error).message));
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
      setFeedback({ tone: "warn", title: t("SOUL.md 不能为空", "SOUL.md cannot be empty"), detail: t("请至少填写一段人设或相处规则后再保存。", "Enter a personality description or interaction guideline before saving.") });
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
        title: fmt("已保存称呼「{0}」与人设 SOUL.md", "Saved the name “{0}” and personality in SOUL.md", res.data.robot_name),
        detail: t("已同步注入系统提示词、云端/苹果 ASR 词表与离线声学唤醒词，下一轮对话立即生效。", "Updated the system prompt, cloud and Apple ASR vocabularies, and offline wake words. Changes apply to the next conversation turn."),
      });
      notify(fmt("称呼「{0}」与 SOUL.md 已保存并热生效", "Name “{0}” and SOUL.md saved and applied", res.data.robot_name));
    } catch (e) {
      const msg = (e as Error).message;
      setFeedback({ tone: "danger", title: t("保存 SOUL.md 失败", "Could not save SOUL.md"), detail: msg });
      notify(fmt("保存 SOUL.md 失败: {0}", "Could not save SOUL.md: {0}", msg));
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
        title: t("已恢复默认 SOUL.md", "Default SOUL.md restored"),
        detail: fmt("已还原内置默认人设并写回 {0}。", "Restored the built-in personality and saved it to {0}.", res.data.path),
      });
      notify(t("已恢复默认 SOUL.md", "Default SOUL.md restored"));
    } catch (e) {
      const msg = (e as Error).message;
      setFeedback({ tone: "danger", title: t("恢复默认 SOUL.md 失败", "Could not restore the default SOUL.md"), detail: msg });
      notify(fmt("恢复默认 SOUL.md 失败: {0}", "Could not restore the default SOUL.md: {0}", msg));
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
        const msg = fmt("凭据已安全保存并连上真机 {0}:{1}", "Saved credentials and connected to Beni {0}:{1}", res.data.local_ip, res.data.port);
        setFeedback({ tone: "ok", title: t("连接成功", "Connected"), detail: msg });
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
          title: res.saved ? t("凭据已保存生效，但连接真机失败", "Credentials saved, but Beni could not connect") : t("连接未成功", "Connection unsuccessful"),
          detail: displayDaemonError(res.connect_error),
        });
        notify(fmt("凭据已保存，但建连失败：{0}", "Credentials saved. Connection failed: {0}", displayDaemonError(res.connect_error)));
      } else {
        const msg = isNativeApp()
          ? t("配对凭据已安全保存", "Pairing credentials saved securely")
          : fmt("配置已安全保存至 {0}（权限 0600）", "Saved configuration securely to {0} (permissions 0600)", res.data.credentials_path);
        setFeedback({ tone: "ok", title: t("配置已保存", "Configuration saved"), detail: msg });
        notify(msg);
      }
    } catch (e) {
      const msg = (e as Error).message;
      setFeedback({ tone: "danger", title: t("保存或校验失败", "Save or validation failed"), detail: msg });
      notify(fmt("配置失败: {0}", "Configuration failed: {0}", msg));
    } finally {
      setSaving(false);
    }
  };

  const switchToMock = async () => {
    setSaving(true);
    setFeedback(null);
    try {
      await apiRequest("/api/connect", { method: "POST", role, body: { mock: true } });
      notify(t("已切换回本地 M2 线级仿真机器人", "Switched to the local M2 protocol simulator"));
      onClose();
    } catch (e) {
      setFeedback({ tone: "danger", title: t("切换仿真失败", "Could not switch to simulation"), detail: (e as Error).message });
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
      notify(t("已断开机器人连接", "Robot disconnected"));
      setFeedback({ tone: "ok", title: t("已断开连接", "Disconnected"), detail: t("当前机器人会话已关闭。", "The current robot session has closed.") });
    } catch (e) {
      const msg = (e as Error).message;
      setFeedback({ tone: "danger", title: t("断开连接失败", "Could not disconnect"), detail: msg });
      notify(fmt("断开连接失败: {0}", "Could not disconnect: {0}", msg));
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
      notify(forceRestart ? t("DeepSeek Harness 已重启", "DeepSeek Harness restarted") : t("DeepSeek Harness 已启动", "DeepSeek Harness started"));
    } catch (e) {
      const msg = (e as Error).message;
      setFeedback({ tone: "danger", title: t("启动 DSH 失败", "Could not start DSH"), detail: msg });
      notify(fmt("启动 DSH 失败: {0}", "Could not start DSH: {0}", msg));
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
      notify(t("已停止托管的 DeepSeek Harness", "Managed DeepSeek Harness stopped"));
    } catch (e) {
      notify(fmt("停止 DSH 失败: {0}", "Could not stop DSH: {0}", (e as Error).message));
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
      asr_custom_follow_language?: boolean;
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
        notify(fmt("语音识别引擎已切换为「{0}」", "Speech recognition engine changed to “{0}”", ASR_PROVIDER_LABEL[patch.asr_provider]));
      } else if (patch.asr_bailian_mode) {
        notify(
          patch.asr_bailian_mode === "realtime_stream"
            ? t("阿里云百炼 ASR 已切换为「实时边说边推流（qwen3-asr-flash-realtime）」", "Model Studio ASR switched to live streaming (qwen3-asr-flash-realtime)")
            : t("阿里云百炼 ASR 已切换为「整段高精度 HTTP（qwen3-asr-flash）」", "Model Studio ASR switched to high-accuracy HTTP transcription (qwen3-asr-flash)"),
        );
      } else if (patch.tts_provider) {
        notify(fmt("语音合成引擎已切换为「{0}」", "Speech synthesis engine changed to “{0}”", TTS_PROVIDER_LABEL[patch.tts_provider]));
      } else if (patch.deepseek_tts_voice) {
        const picked = (res.data.deepseek_voices ?? FALLBACK_DEEPSEEK_VOICES).find(
          (v) => v.id === patch.deepseek_tts_voice,
        );
        notify(fmt("DeepSeek 音色已切换为 {0}", "DeepSeek voice changed to {0}", picked ? `${localizeVoice(picked).name} (${picked.id})` : patch.deepseek_tts_voice));
      } else if (patch.api_key) {
        notify(t("阿里云百炼 API Key 已安全保存并热生效", "Model Studio API key saved and applied"));
      } else if (patch.voice_architecture) {
        const card = VOICE_ARCH_CARDS.find((c) => c.id === patch.voice_architecture);
        notify(fmt("语音大脑架构已热切换为「{0}」", "Voice architecture changed to “{0}”", card?.title ?? patch.voice_architecture));
      } else if (patch.model) {
        notify(fmt("实时语音模型已切换为 {0}", "Realtime speech model changed to {0}", patch.model));
      } else if (patch.worker_provider || patch.worker_model) {
        notify(fmt("后台执行大脑已切换为 {0}/{1}", "Background model changed to {0}/{1}", res.data.worker_provider, res.data.worker_model));
      } else if (patch.worker_reasoning_effort) {
        const eff = REASONING_EFFORT_OPTIONS.find((x) => x.id === patch.worker_reasoning_effort);
        notify(fmt("后台执行大脑思考强度已切为「{0}」", "Background reasoning effort changed to “{0}”", eff?.label ?? patch.worker_reasoning_effort));
      } else if (patch.tts_voice) {
        const picked = (res.data.tts_voices ?? []).find((v) => v.id === patch.tts_voice);
        notify(fmt("百炼 Qwen 3.1 音色已切换为 {0}", "Model Studio Qwen 3.1 voice changed to {0}", picked ? `${localizeVoice(picked).name} (${picked.id})` : patch.tts_voice));
      } else if (patch.voice) {
        const picked = res.data.voices.find((v) => v.id === patch.voice);
        notify(fmt("Omni 音色已切换为 {0}", "Omni voice changed to {0}", picked ? `${localizeVoice(picked).name} (${picked.id})` : patch.voice));
      } else if (patch.speak_to_beni !== undefined) {
        notify(fmt("语音直出 Beni 扬声器已{0}", "Direct output to Beni’s speaker is {0}", res.data.speak_to_beni ? t("开启", "On") : t("关闭", "Off")));
      } else if (patch.speaker_volume !== undefined) {
        notify(
          res.data.speaker_volume === 0
            ? t("Beni 扬声器已静音 (0%)", "Beni’s speaker muted (0%)")
            : fmt("Beni 扬声器音量已调至 {0}%", "Beni’s speaker volume set to {0}%", res.data.speaker_volume),
        );
      } else {
        notify(t("语音设置已保存并热生效", "Voice settings saved and applied"));
      }
    } catch (e) {
      notify(fmt("更新语音配置失败: {0}", "Could not update voice settings: {0}", (e as Error).message));
    } finally {
      setOmniBusy(false);
    }
  };

  const handleSaveWakeSettings = async () => {
    const words = wakeWordsDraft
      .split(/[,，、;\n]+/)
      .map((s) => s.trim())
      .filter(Boolean);
    const awakeSecs = wakeModeDraft === "wake_word" && oneCommandDraft
      ? 0
      : Math.max(5, Math.min(120, Math.round(Number(awakeSecsDraft) || 15)));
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
      fmt("免提唤醒配置已保存（{0}）", "Hands-free settings saved ({0})", wakeModeDraft === "continuous" ? t("全免提连续对话", "Continuous hands-free") : wakeModeDraft === "wake_word" ? t("唤醒词触发", "Wake word") : t("手动按键", "Push to talk")),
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
        notify(t("未检测到清晰人声，请靠近麦克风再念一遍唤醒词", "No clear speech detected. Move closer to the microphone and repeat the wake word."));
        return;
      }

      let label = fmt("我的唤醒词 #{0}", "My wake word #{0}", wakeTemplates.length + 1);
      let detailMsg = "";
      try {
        const res = await enrollWakeSample(pcm16k.buffer as ArrayBuffer, role);
        setOmniLocal(res.data);
        onOmniChange(res.data);
        syncWakeDrafts(res.data);
        if (res.added_word || res.transcript) {
          label = res.added_word || res.transcript;
        }
        detailMsg = fmt("已同步唤醒词「{0}」，灵敏度已校准为 {1}", "Synced wake word “{0}”. Sensitivity calibrated to {1}", label, res.recommended_vad.toFixed(3));
      } catch (err) {
        detailMsg = fmt("已保存本地声学模板（云端 ASR 校准略过：{0}）", "Saved local acoustic template (skipped cloud ASR calibration: {0})", (err as Error).message);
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
      notify(fmt("唤醒词样本已录制（{0} ms）：{1}", "Wake sample recorded ({0} ms): {1}", feat.durationMs, detailMsg));
    } catch (e) {
      notify(fmt("录制唤醒词失败: {0}", "Could not record wake word: {0}", (e as Error).message));
    } finally {
      setEnrolling(false);
      setEnrollLevel(0);
    }
  };

  const handleDeleteWakeTemplate = (id: string) => {
    const nextList = wakeTemplates.filter((t) => t.id !== id);
    saveWakeTemplates(nextList);
    setWakeTemplates(nextList);
    notify(t("已删除该唤醒词声学样本", "Wake-word sample deleted"));
  };

  const handleClearWakeTemplates = () => {
    saveWakeTemplates([]);
    setWakeTemplates([]);
    notify(t("已清空全部本地声学唤醒样本", "All local wake-word samples cleared"));
  };

  const systemPlatformLabel = runtimePlatform === "macos" ? "macOS" : "iOS";
  const secretStoreLabel = runtimePlatform === "macos" ? t("本机安全存储（0600）", "Local secure storage (0600)") : fmt("{0} 钥匙串", "{0} Keychain", systemPlatformLabel);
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
          (systemVoiceDraft.trim() ? systemVoiceDraft.trim() : t("Apple Gryphon 神经语音", "Apple Gryphon neural voice"))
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
      notify(fmt("本机浏览器播放音频失败: {0}", "Browser audio playback failed: {0}", (err as Error).message));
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
        notify(fmt("DeepSeek API Key 已写入{0}，DSH 与 DeepSeek 语音合成已同步就绪", "DeepSeek API key saved to {0}. DSH and DeepSeek TTS are ready.", secretStoreLabel));
      } catch (e) {
        notify(fmt("保存 DeepSeek Key 失败: {0}", "Could not save DeepSeek key: {0}", (e as Error).message));
      }
      return;
    }
    await handleOmniPatch(
      { deepseek_api_key: k },
      t("DeepSeek API Key 已安全保存（0600），DeepSeek 语音合成已就绪", "DeepSeek API key saved securely (0600). DeepSeek TTS is ready."),
    );
    setNativeDsKey("");
    setDsInlineKey("");
    triggerHaptic("medium");
  };

  const handleSaveBailianKey = async () => {
    const k = bailianApiKey.trim();
    if (!k) return;
    await handleOmniPatch({ api_key: k }, t("阿里云百炼 API Key 已安全保存并立即生效", "Model Studio API key saved securely and applied"));
    setBailianApiKey("");
    triggerHaptic("medium");
  };

  const handleSaveSystemVoiceHint = async () => {
    await handleOmniPatch(
      { system_tts_voice: systemVoiceDraft.trim() },
      systemVoiceDraft.trim()
        ? fmt("系统离线语音偏好已更新为「{0}」", "Offline voice preference changed to “{0}”", systemVoiceDraft.trim())
        : t("已恢复自动优选 Apple Gryphon 神经语音（Linfei）", "Restored automatic Apple Gryphon voice selection (Linfei)"),
    );
  };

  const handleSaveBailianModel = async () => {
    const model = bailianTtsModelDraft.trim() || "qwen-audio-3.1-tts-flash";
    await handleOmniPatch(
      { tts_model: model },
      fmt("阿里云百炼 TTS 模型已保存为 {0}", "Model Studio TTS model saved as {0}", model),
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
    await handleOmniPatch(patch, t("OpenRouter 语音模板已保存并热生效", "OpenRouter voice settings saved and applied"));
    setOpenrouterKeyDraft("");
    triggerHaptic("medium");
  };

  const handleSaveCustomTemplate = async () => {
    const baseUrl = customUrlDraft.trim();
    if (!baseUrl) {
      notify(t("请先填写自定义 TTS 端点 URL（例如 https://host/v1/audio/speech）", "Enter a custom TTS URL first (for example, https://host/v1/audio/speech)"));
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
    await handleOmniPatch(patch, t("自定义 TTS 端点配置已保存并热生效", "Custom TTS endpoint saved and applied"));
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
    await handleOmniPatch(patch, t("OpenRouter 语音识别模板已保存并热生效", "OpenRouter speech recognition settings saved and applied"));
    setOpenrouterKeyDraft("");
    triggerHaptic("medium");
  };

  const handleSaveCustomAsrTemplate = async () => {
    const baseUrl = asrCustomUrlDraft.trim();
    if (!baseUrl) {
      notify(t("请先填写自定义 ASR 端点 URL（例如 https://host/v1/audio/transcriptions）", "Enter a custom ASR URL first (for example, https://host/v1/audio/transcriptions)"));
      return;
    }
    const patch: Parameters<typeof handleOmniPatch>[0] = {
      asr_provider: "custom",
      asr_custom_base_url: baseUrl,
      asr_custom_model: asrCustomModelDraft.trim() || "whisper-1",
      asr_custom_follow_language: asrFollowLanguage,
      ...(!asrFollowLanguage && { asr_custom_language: asrCustomLanguage.trim() }),
    };
    if (asrCustomKeyDraft.trim()) {
      patch.asr_custom_api_key = asrCustomKeyDraft.trim();
    }
    await handleOmniPatch(patch, t("自定义 ASR 端点配置已保存并热生效", "Custom ASR endpoint saved and applied"));
    setAsrCustomKeyDraft("");
    triggerHaptic("medium");
  };

  const handleAudition = async (opts?: { provider?: TtsProvider; voice?: string; text?: string }) => {
    const targetProvider = opts?.provider ?? activeTtsProvider;
    const targetVoice = opts?.voice;
    const key = `${targetProvider}:${targetVoice ?? "current"}`;
    const sampleText = (opts?.text ?? auditionText).trim() || DEFAULT_AUDITION_TEXT;

    if (targetProvider === "deepseek" && !deepseekKeyReady) {
      notify(t("请先配置 DeepSeek API Key（与 DSH 共用单 Key）后再试听 DeepSeek 语音", "Configure the DeepSeek API key shared with DSH before previewing a DeepSeek voice"));
      return;
    }
    if (targetProvider === "bailian" && !omni?.configured) {
      notify(t("请先填写阿里云百炼 API Key 后再试听百炼音色", "Enter a Model Studio API key to preview its voices"));
      return;
    }
    if (targetProvider === "openrouter" && !omni?.openrouter_configured) {
      notify(t("请先保存 OpenRouter API Key 后再试听", "Save your OpenRouter API key before previewing"));
      return;
    }
    if (targetProvider === "custom" && !(omni?.custom_tts_base_url || customUrlDraft.trim())) {
      notify(t("请先填写并保存自定义 TTS 端点 URL 后再试听", "Save a custom TTS endpoint URL before previewing"));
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
          fmt("已在本机试听「{0}」{1}（未连接 Beni 时自动本地预览）", "Played locally: “{0}”{1} (local preview while Beni is disconnected)", TTS_PROVIDER_LABEL[targetProvider], payload.voice ? ` · ${payload.voice}` : ""),
        );
      } else {
        notify(
          fmt("已在 Beni 扬声器试听「{0}」{1}", "Played on Beni’s speaker: “{0}”{1}", TTS_PROVIDER_LABEL[targetProvider], payload?.voice ? ` · ${payload.voice}` : ""),
        );
      }
    } catch (e) {
      notify(fmt("试听失败: {0}", "Preview failed: {0}", (e as Error).message));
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
      notify(urlValue.trim() ? t("已接入外部 DSH Web 地址", "Connected external DSH web URL") : t("已清除外部 DSH 地址", "External DSH URL cleared"));
    } catch (e) {
      const msg = (e as Error).message;
      setFeedback({ tone: "danger", title: t("更新 DSH 地址失败", "Could not update DSH URL"), detail: msg });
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
          ? fmt("ROS 2 配置已保存并热重启（ROS_DOMAIN_ID={0}）", "ROS 2 configuration saved and bridge restarted (ROS_DOMAIN_ID={0})", res.data.config.domain_id)
          : fmt("ROS 2 配置已保存（ROS_DOMAIN_ID={0}）", "ROS 2 configuration saved (ROS_DOMAIN_ID={0})", res.data.config.domain_id),
      );
    } catch (e) {
      const msg = (e as Error).message;
      setFeedback({ tone: "danger", title: t("保存 ROS 2 配置失败", "Could not save ROS 2 configuration"), detail: msg });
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
      notify(fmt("ROS 2 DDS 桥接已启动（ROS_DOMAIN_ID={0} · {1}）", "ROS 2 DDS bridge started (ROS_DOMAIN_ID={0} · {1})", res.data.config.domain_id, res.data.monitor.node_fqn));
    } catch (e) {
      const msg = (e as Error).message;
      setFeedback({ tone: "danger", title: t("启动 ROS 2 桥接失败", "Could not start ROS 2 bridge"), detail: msg });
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
      notify(t("ROS 2 DDS 桥接已停止", "ROS 2 DDS bridge stopped"));
    } catch (e) {
      const msg = (e as Error).message;
      setFeedback({ tone: "danger", title: t("停止 ROS 2 桥接失败", "Could not stop ROS 2 bridge"), detail: msg });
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
      group: t("核心配置", "Core settings"),
      items: [
        {
          id: "robot",
          icon: "plug",
          label: t("机器人与守护", "Robot and daemon"),
          meta: localIp || t("未配置 IP", "IP not configured"),
        },
        {
          id: "dsh",
          icon: "terminal",
          label: t("Agent 与大模型", "Agent and models"),
          meta:
            dshStatus?.state === "running"
              ? omni?.worker_provider === "openai" && voiceArch !== "omni_direct"
                ? t("运行中 · GPT", "Running · GPT")
                : t("运行中", "Running")
              : dshStatus?.state ?? t("未启动", "Stopped"),
        },
        {
          id: "voice",
          icon: "waveform",
          label: t("语音合成与音色", "Speech synthesis and voices"),
          meta: `${TTS_PROVIDER_LABEL[activeTtsProvider]} · ${speakerVolumeDraft}%`,
        },
        {
          id: "wake",
          icon: "mic",
          label: t("免提与唤醒", "Hands-free and wake words"),
          meta: `${
            activeAsrProvider === "bailian"
              ? activeAsrBailianMode === "realtime_stream"
                ? t("百炼实时流", "Model Studio streaming")
                : t("百炼 HTTP", "Model Studio HTTP")
              : activeAsrProvider === "system"
                ? t("Apple 离线", "Apple offline")
                : ASR_PROVIDER_LABEL[activeAsrProvider]
          } · ${
            wakeModeDraft === "continuous"
              ? t("全免提", "Hands-free")
              : wakeModeDraft === "manual"
                ? t("手动按键", "Push to talk")
                : t("唤醒词", "Wake word")
          }`,
        },
        {
          id: "soul",
          icon: "sparkle",
          label: t("灵魂与人格", "Personality"),
          meta: soulDirty
            ? t("SOUL.md 未保存", "SOUL.md unsaved")
            : soulMeta?.is_customized
              ? t("SOUL.md · 已自定义", "SOUL.md · Custom")
              : t("SOUL.md · 默认", "SOUL.md · Default"),
        },
      ],
    },
    {
      group: t("设备与扩展", "Devices and extensions"),
      items: [
        ...(nativeCaps.localRos2
          ? [
              {
                id: "ros2" as const,
                icon: "network" as const,
                label: t("ROS 2 桥接", "ROS 2 bridge"),
                meta:
                  ros2Status?.state === "running"
                    ? fmt("运行中 · D{0}", "Running · D{0}", ros2Status.config.domain_id)
                    : fmt("未启动 · D{0}", "Stopped · D{0}", ros2Status?.config.domain_id ?? 0),
              },
            ]
          : []),
        {
          id: "mobile",
          icon: "smartphone",
          label: t("手机 / App 端", "Mobile / app"),
          meta: serverNet?.primary_lan_url
            ? serverNet.primary_lan_url.replace(/^https?:\/\//, "").replace(/\/$/, "")
            : t("扫码 · 触控", "Scan · Touch"),
        },
      ],
    },
  ];

  const paneTitle: Record<ResolvedSection, { title: string; subtitle: string }> = {
    robot: {
      title: t("机器人连接", "Robot connection"),
      subtitle: t("配对凭据、IP 与协议。", "Pairing credentials, IP address, and protocol."),
    },
    dsh: {
      title: t("Agent 与大模型", "Agent and models"),
      subtitle: t("ChatGPT 账号、DeepSeek 密钥和 DSH 运行时。", "ChatGPT account, DeepSeek key, and DSH runtime."),
    },
    voice: {
      title: t("语音合成与音色", "Speech synthesis and voices"),
      subtitle: t("引擎、音色与扬声器音量。", "Engine, voice, and speaker volume."),
    },
    wake: {
      title: t("免提与唤醒", "Hands-free and wake words"),
      subtitle: t("语音识别、唤醒词、声纹与守门员。", "Speech recognition, wake words, voiceprints, and gatekeeper."),
    },
    soul: {
      title: t("灵魂与人格", "Personality"),
      subtitle: t("编辑班尼人设，保存即生效。", "Edit Beni’s personality. Changes apply when saved."),
    },
    ros2: {
      title: t("ROS 2 桥接", "ROS 2 bridge"),
      subtitle: t("DDS 话题发布与控制订阅。", "DDS topic publishing and control subscriptions."),
    },
    mobile: {
      title: t("手机 / App 与触控", "Mobile app and touch controls"),
      subtitle: t("局域网扫码与触控布局。", "LAN QR codes and touch layout."),
    },
  };

  const renderAsrProviderSection = () => (
    <>
      <div className="tts-step-block">
        <div className="tts-step-head">
          <div className="tts-step-title">
            <span className="tts-step-num">1</span>
            <span>{t("选择语音识别引擎", "Choose speech recognition engine")}</span>
          </div>
        </div>

        <div className="tts-provider-grid cols-3" role="radiogroup" aria-label={t("语音识别引擎", "Speech recognition engine")}>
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
              <span className={`voice-tag ${activeAsrProvider === "deepseek" ? "accent" : ""}`}>{t("默认", "Default")}</span>
            </div>
            <div className="arch-card-desc">{t("付费 API", "Paid API")}</div>
            <div className="tts-provider-foot">
              <StatusDot tone={deepseekKeyReady ? "ok" : "warn"} />
              <span>
                {deepseekKeyReady
                  ? KEY_SOURCE_LABEL[omni?.deepseek_key_source ?? ""] ?? t("已就绪", "Ready")
                  : t("待配置 Key", "Key required")}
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
              <strong className="arch-card-title">{t("阿里云百炼", "Alibaba Cloud Model Studio")}</strong>
              <span className={`voice-tag ${activeAsrProvider === "bailian" ? "accent" : ""}`}>{t("实时推流", "Live streaming")}</span>
            </div>
            <div className="arch-card-desc">{t("付费 API", "Paid API")}</div>
            <div className="tts-provider-foot">
              <StatusDot tone={omni?.configured ? "ok" : "warn"} />
              <span>{omni?.configured ? t("已配置 Key", "Key configured") : t("待配置 Key", "Key required")}</span>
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
              <strong className="arch-card-title">{t("系统默认", "System default")}</strong>
              <span className={`voice-tag ${activeAsrProvider === "system" ? "accent" : ""}`}>{t("离线", "Offline")}</span>
            </div>
            <div className="arch-card-desc">{t("零费用", "Free")}</div>
            <div className="tts-provider-foot">
              <StatusDot tone={hasSystemAsr ? "ok" : "warn"} />
              <span>
                {hasSystemAsr ? fmt("{0} 就绪", "{0} ready", systemPlatformLabel) : t("仅原生 App 可用", "Native app only")}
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
              <span>{t("进阶设置", "Advanced settings")}</span>
              {isAdvancedAsrProvider && (
                <span className="voice-tag accent">
                  {ASR_PROVIDER_LABEL[activeAsrProvider]}
                </span>
              )}
            </div>
            <span className="text-xs muted">
              {advancedAsrOpen ? t("收起 ▴", "Collapse ▴") : t("OpenRouter / 自定义端点 ▾", "OpenRouter / custom endpoint ▾")}
            </span>
          </button>

          {advancedAsrOpen && (
            <div className="tts-advanced-body">
              <div className="arch-grid cols-2" role="radiogroup" aria-label={t("进阶语音识别模板", "Advanced speech recognition presets")}>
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
                    <span className={`voice-tag ${activeAsrProvider === "openrouter" ? "accent" : ""}`}>{t("付费 API", "Paid API")}</span>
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
                    <strong className="arch-card-title">{t("自定义端点", "Custom endpoint")}</strong>
                    <span className={`voice-tag ${activeAsrProvider === "custom" ? "accent" : ""}`}>{t("OpenAI 兼容", "OpenAI compatible")}</span>
                  </div>
                  <div className="arch-card-desc">{t("自定义 URL", "Custom URL")}</div>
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
                <strong style={{ fontSize: 13 }}>{t("DeepSeek 密钥", "DeepSeek key")}</strong>
                <span className="text-xs muted">
                  {deepseekKeyReady
                    ? `${KEY_SOURCE_LABEL[omni?.deepseek_key_source ?? ""] ?? t("已就绪", "Ready")}${omni?.deepseek_key_masked ? ` · ${omni.deepseek_key_masked}` : ""}`
                    : t("未配置", "Not configured")}
                </span>
              </div>
              <button
                type="button"
                className="btn btn-sm btn-ghost"
                onClick={() => setSection("dsh")}
              >{t("管理密钥 →", "Manage key →")}</button>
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
                  placeholder={t("输入 DeepSeek API Key (sk-...)", "Enter DeepSeek API key (sk-...)")}
                  autoComplete="off"
                  spellCheck={false}
                />
                <button
                  type="button"
                  className="btn btn-sm btn-subtle btn-icon"
                  onClick={() => setShowDsInlineKey((v) => !v)}
                  title={showDsInlineKey ? t("隐藏密钥", "Hide key") : t("显示密钥", "Show key")}
                >
                  <Icon name={showDsInlineKey ? "eyeOff" : "eye"} size={15} />
                </button>
                <button
                  type="button"
                  className="btn btn-sm btn-primary"
                  disabled={omniBusy || readOnly || demoMode || !dsInlineKey.trim()}
                  onClick={() => void handleSaveDeepSeekKey(dsInlineKey)}
                >{t("保存", "Save")}</button>
              </div>
            )}
          </>
        ) : activeAsrProvider === "system" ? (
          <>
            <div className="row between" style={{ gap: 8, flexWrap: "wrap" }}>
              <div className="row" style={{ gap: 8 }}>
                <StatusDot tone={hasSystemAsr ? "ok" : "warn"} />
                <strong style={{ fontSize: 13 }}>
                  {systemPlatformLabel}{t(" 系统识别", " System recognition")}</strong>
                <span className={`voice-tag ${hasSystemAsr ? "accent" : ""}`}>
                  {hasSystemAsr ? t("本机离线", "On-device, offline") : t("仅原生 App", "Native app only")}
                </span>
              </div>
              <span className="text-xs muted">{t("零费用", "Free")}</span>
            </div>
            {!hasSystemAsr && (
              <div className="notice warn" style={{ padding: "8px 12px" }}>
                <div>
                  <strong>{t("仅 macOS / iOS 原生 App 可用", "macOS / iOS app only")}</strong>{t("浏览器模式将自动回退云端识别。", "The browser uses cloud recognition automatically.")}</div>
              </div>
            )}
          </>
        ) : activeAsrProvider === "bailian" ? (
          <>
            <div className="row between" style={{ gap: 10, flexWrap: "wrap" }}>
              <div className="field" style={{ gap: 2 }}>
                <span className="field-label">{t("识别模式", "Recognition mode")}</span>
                <span className="text-xs muted">
                  {activeAsrBailianMode === "realtime_stream"
                    ? t("边说边推流，实时字幕 + 句中快停", "Stream while speaking for live captions and quick stops")
                    : t("说完后整段识别", "Transcribe the complete utterance")}
                </span>
              </div>
              <Segmented<AsrBailianMode>
                compact
                ariaLabel={t("阿里云百炼 ASR 模式", "Model Studio ASR mode")}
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
                    label: t("实时推流", "Live streaming"),
                    disabled: omniBusy || readOnly || demoMode,
                  },
                  {
                    value: "http_batch",
                    label: t("整段 HTTP", "Whole-utterance HTTP"),
                    disabled: omniBusy || readOnly || demoMode,
                  },
                ]}
              />
            </div>

            <div className="field" style={{ gap: 6 }}>
              <div className="row between" style={{ gap: 6 }}>
                <span className="field-label">{t("阿里云百炼 API Key", "Model Studio API key")}</span>
                <span className="text-xs" style={{ color: omni?.configured ? "var(--ok)" : "var(--warn)" }}>
                  {omni?.configured && omni.api_key_masked ? fmt("已配置 · {0}", "Configured · {0}", omni.api_key_masked) : t("未配置", "Not configured")}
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
                  placeholder={omni?.configured ? t("已保存（输入新 sk-... 覆盖）", "Saved (enter a new sk-... to replace)") : t("输入 DashScope sk-...", "Enter DashScope sk-...")}
                  autoComplete="off"
                  spellCheck={false}
                />
                <button
                  type="button"
                  className="btn btn-sm btn-subtle btn-icon"
                  onClick={() => setShowBailianKey((v) => !v)}
                  title={showBailianKey ? t("隐藏密钥", "Hide key") : t("显示密钥", "Show key")}
                >
                  <Icon name={showBailianKey ? "eyeOff" : "eye"} size={14} />
                </button>
                <button
                  type="button"
                  className="btn btn-sm btn-primary"
                  disabled={omniBusy || readOnly || demoMode || !bailianApiKey.trim()}
                  onClick={() => void handleSaveBailianKey()}
                >{t("保存", "Save")}</button>
              </div>
            </div>
          </>
        ) : activeAsrProvider === "openrouter" ? (
          <>
            <div className="form-grid-2">
              <div className="field" style={{ gap: 6 }}>
                <span className="field-label">{t("OpenRouter 端点 URL", "OpenRouter endpoint URL")}</span>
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
                      ? `${KEY_SOURCE_LABEL[omni.openrouter_key_source ?? ""] ?? t("已配置", "Configured")}${omni.openrouter_key_masked ? ` · ${omni.openrouter_key_masked}` : ""}`
                      : t("未配置", "Not configured")}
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
                        ? t("已配置（留空沿用）", "Configured (leave blank to keep)")
                        : "sk-or-v1-..."
                    }
                    autoComplete="off"
                    spellCheck={false}
                  />
                  <button
                    type="button"
                    className="btn btn-sm btn-subtle btn-icon"
                    onClick={() => setShowOpenrouterKey((v) => !v)}
                    title={showOpenrouterKey ? t("隐藏密钥", "Hide key") : t("显示密钥", "Show key")}
                  >
                    <Icon name={showOpenrouterKey ? "eyeOff" : "eye"} size={14} />
                  </button>
                </div>
              </div>
            </div>
            <div className="field" style={{ gap: 6 }}>
              <span className="field-label">{t("推荐模型", "Recommended model")}</span>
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
                >{t("保存模板", "Save preset")}</button>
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
                  <span className="field-label">{t("API Key（可选）", "API key (optional)")}</span>
                  <span className="text-xs muted">
                    {omni?.asr_custom_key_masked ? fmt("已保存 · {0}", "Saved · {0}", omni.asr_custom_key_masked) : t("可留空", "Optional")}
                  </span>
                </div>
                <div className="row nowrap" style={{ gap: 6 }}>
                  <input
                    type={showAsrCustomKey ? "text" : "password"}
                    className="mono grow"
                    disabled={omniBusy || readOnly || demoMode}
                    value={asrCustomKeyDraft}
                    onChange={(e) => setAsrCustomKeyDraft(e.target.value)}
                    placeholder={omni?.asr_custom_key_masked ? t("留空沿用当前密钥", "Leave blank to keep the current key") : t("Bearer Token（可选）", "Bearer token (optional)")}
                    autoComplete="off"
                    spellCheck={false}
                  />
                  <button
                    type="button"
                    className="btn btn-sm btn-subtle btn-icon"
                    onClick={() => setShowAsrCustomKey((v) => !v)}
                    title={showAsrCustomKey ? t("隐藏密钥", "Hide key") : t("显示密钥", "Show key")}
                  >
                    <Icon name={showAsrCustomKey ? "eyeOff" : "eye"} size={14} />
                  </button>
                </div>
              </div>
            </div>
            <div className="field" style={{ gap: 6 }}>
              <label className="row">
                <input type="checkbox" checked={asrFollowLanguage}
                  disabled={omniBusy || readOnly || demoMode}
                  onChange={(e) => setAsrFollowLanguage(e.target.checked)} />
                {t("识别语言跟随对话", "Use the conversation language for recognition")}
              </label>
              {!asrFollowLanguage && (
                <label className="field">
                  <span className="field-label">{t("语言代码（留空自动识别）", "Language code (leave blank to auto-detect)")}</span>
                  <input type="text" className="mono" placeholder="zh / en / fr"
                    disabled={omniBusy || readOnly || demoMode} value={asrCustomLanguage}
                    onChange={(e) => setAsrCustomLanguage(e.target.value)} />
                </label>
              )}
            </div>
            <div className="field" style={{ gap: 6 }}>
              <span className="field-label">{t("模型", "Model")}</span>
              <div className="row nowrap" style={{ gap: 8 }}>
                <input
                  type="text"
                  className="mono grow"
                  disabled={omniBusy || readOnly || demoMode}
                  value={asrCustomModelDraft}
                  onChange={(e) => setAsrCustomModelDraft(e.target.value)}
                  placeholder="whisper-1"
                />
                <button
                  type="button"
                  className="btn btn-sm btn-primary"
                  disabled={omniBusy || readOnly || demoMode || !asrCustomUrlDraft.trim()}
                  onClick={() => void handleSaveCustomAsrTemplate()}
                >
                  {t("保存端点", "Save endpoint")}
                </button>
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
            ? `${KEY_SOURCE_LABEL[omni?.deepseek_key_source ?? ""] ?? t("已配置", "Configured")}${omni?.deepseek_key_masked ? ` · ${omni.deepseek_key_masked}` : ""}`
            : t("未配置", "Not configured")}
        </span>
      </div>
      <div className="text-xs muted">{t("只有选择了 DeepSeek 的对话、语音识别或合成服务才需要此密钥。", "Only features that use DeepSeek need this key.")}</div>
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
          placeholder={deepseekKeyReady ? t("已保存（输入新 sk-... 覆盖）", "Saved (enter a new sk-... to replace)") : t("输入 DeepSeek sk-...", "Enter DeepSeek sk-...")}
          autoComplete="off"
          spellCheck={false}
        />
        <button
          type="button"
          className="btn btn-sm btn-subtle btn-icon"
          onClick={() => setShowDsKey((v) => !v)}
          title={showDsKey ? t("隐藏密钥", "Hide key") : t("显示密钥", "Show key")}
        >
          <Icon name={showDsKey ? "eyeOff" : "eye"} size={15} />
        </button>
        <button
          type="button"
          className="btn btn-sm btn-primary"
          disabled={omniBusy || readOnly || demoMode || !nativeDsKey.trim()}
          onClick={() => void handleSaveDeepSeekKey()}
        >{t("保存", "Save")}</button>
      </div>
      <div className="row between" style={{ gap: 8, flexWrap: "wrap" }}>
        <span className="text-xs muted">
          {showNativeDeepSeekKey
            ? fmt("保存位置：{0}（零钥匙串弹窗）", "Stored in {0} (no Keychain prompts)", secretStoreLabel)
            : t("也会自动复用 ~/.dsh/.credentials.yaml 或 DEEPSEEK_API_KEY 环境变量", "Also uses ~/.dsh/.credentials.yaml or the DEEPSEEK_API_KEY environment variable.")}
        </span>
        <button
          type="button"
          className="btn btn-sm btn-ghost"
          onClick={() => setSection("voice")}
        >{t("前往语音合成设置 →", "Open speech synthesis settings →")}</button>
      </div>
    </div>
  );

  const voiceFilterTabs = (
    [
      { id: "all", label: fmt("全部 ({0})", "All ({0})", voiceCounts.all), count: voiceCounts.all },
      { id: "plain_female", label: fmt("普通话女声 ({0})", "Mandarin female ({0})", voiceCounts.plain_female), count: voiceCounts.plain_female },
      { id: "plain_male", label: fmt("普通话男声 ({0})", "Mandarin male ({0})", voiceCounts.plain_male), count: voiceCounts.plain_male },
      { id: "dialect", label: fmt("中国方言 ({0})", "Chinese dialects ({0})", voiceCounts.dialect), count: voiceCounts.dialect },
      { id: "foreign_char", label: fmt("外语与角色 ({0})", "Other languages and characters ({0})", voiceCounts.foreign_char), count: voiceCounts.foreign_char },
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
            <h2 id="settings-modal-title" className="sheet-title">{t("系统设置", "Settings")}</h2>
            <span
              className="text-xs mono muted"
              title={`v${buildInfo.version} (${buildInfo.gitSha || "dev"}) · ${buildInfo.buildTime}${buildInfo.nativeAppVersion ? ` · App ${buildInfo.nativeAppVersion}` : ""}`}
            >
              v{buildInfo.nativeAppVersion || buildInfo.version}
              {buildInfo.buildTime ? ` · ${buildInfo.buildTime.slice(5)}` : ""}
            </span>
            {readOnly && <span className="settings-ro-pill">{t("监护只读", "Guardian · Read-only")}</span>}
          </div>
          <div className="row nowrap" style={{ gap: 4 }}>
            {onOpenOnboarding && (
              <button
                type="button"
                className="btn btn-sm btn-ghost"
                onClick={onOpenOnboarding}
                title={t("重新打开首次启动的配置引导", "Reopen initial setup")}
              >
                <Icon name="sparkle" size={14} />{t("新手引导", "Setup guide")}</button>
            )}
            <button
              type="button"
              className="btn btn-sm btn-ghost btn-icon"
              onClick={onClose}
              aria-label={t("关闭设置", "Close settings")}
            >
              <Icon name="close" size={16} />
            </button>
          </div>
        </header>

        <div className="settings-shell">
          <nav className="settings-nav" aria-label={t("设置分类导航", "Settings categories")}>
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
                    <strong>{t("当前为监护模式（只读）", "Guardian mode (read-only)")}</strong>{t("请先在顶部切回「调试」角色，再修改语音大脑、音色、机器人连接或 DSH 配置。", "Switch to Debug at the top to change speech models, voices, robot connections, or DSH settings.")}</div>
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
                            ? t("付费 API · 已就绪", "Paid API · Ready")
                            : t("付费 API · 待配置 Key", "Paid API · Key required")
                          : activeTtsProvider === "system"
                            ? t("零费用 · 离线", "Free · Offline")
                            : activeTtsProvider === "bailian"
                              ? fmt("{0} · 付费 API", "{0} · Paid API", omni?.tts_model ?? "qwen-audio-3.1-tts-flash")
                              : activeTtsProvider === "openrouter"
                                ? fmt("{0} · 付费 API", "{0} · Paid API", omni?.openrouter_model || openrouterModelDraft)
                                : omni?.custom_tts_base_url || t("未配置端点", "Endpoint not configured")}
                      </div>
                    </div>
                    <div className="row" style={{ gap: 10, flexWrap: "wrap" }}>
                      <Toggle
                        on={Boolean(omni?.speak_to_beni ?? true)}
                        disabled={omniBusy || readOnly || demoMode}
                        label={t("直出 Beni 扬声器", "Play through Beni’s speaker")}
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
                        {auditioningKey === `${activeTtsProvider}:current` ? t("试听中…", "Previewing…") : t("试听", "Preview")}
                      </button>
                    </div>
                  </div>
                  {voiceArch === "asr_worker_tts" && (
                    <p className="text-sm muted">
                      {t("开启「直出 Beni 扬声器」后，Beni 接到语音指令会先用当前对话语言简短应答，再给出完整回复。", "With speaker output on, Beni briefly acknowledges accepted voice commands in your conversation language before the full reply.")}
                    </p>
                  )}

                  {/* STEP 1: Provider Selection */}
                  <div className="tts-step-block">
                    <div className="tts-step-head">
                      <div className="tts-step-title">
                        <span className="tts-step-num">1</span>
                        <span>{t("选择语音引擎", "Choose a speech engine")}</span>
                      </div>
                    </div>

                    <div className="tts-provider-grid cols-3" role="radiogroup" aria-label={t("语音合成引擎", "Speech synthesis engine")}>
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
                          <span className={`voice-tag ${activeTtsProvider === "deepseek" ? "accent" : ""}`}>{t("默认", "Default")}</span>
                        </div>
                        <div className="arch-card-desc">{t("付费 API", "Paid API")}</div>
                        <div className="tts-provider-foot">
                          <StatusDot tone={deepseekKeyReady ? "ok" : "warn"} />
                          <span>
                            {deepseekKeyReady
                              ? KEY_SOURCE_LABEL[omni?.deepseek_key_source ?? ""] ?? t("已就绪", "Ready")
                              : t("待配置 Key", "Key required")}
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
                          <strong className="arch-card-title">{t("阿里云百炼", "Alibaba Cloud Model Studio")}</strong>
                          <span className={`voice-tag ${activeTtsProvider === "bailian" ? "accent" : ""}`}>{t("50+ 音色", "50+ voices")}</span>
                        </div>
                        <div className="arch-card-desc">{t("付费 API", "Paid API")}</div>
                        <div className="tts-provider-foot">
                          <StatusDot tone={omni?.configured ? "ok" : "warn"} />
                          <span>{omni?.configured ? t("已配置 Key", "Key configured") : t("待配置 Key", "Key required")}</span>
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
                          <strong className="arch-card-title">{t("系统默认", "System default")}</strong>
                          <span className={`voice-tag ${activeTtsProvider === "system" ? "accent" : ""}`}>{t("离线", "Offline")}</span>
                        </div>
                        <div className="arch-card-desc">{t("零费用", "Free")}</div>
                        <div className="tts-provider-foot">
                          <StatusDot tone={resolvedSystemVoice?.is_neural ? "ok" : "neutral"} />
                          <span>
                            {resolvedSystemVoice
                              ? resolvedSystemVoice.is_neural
                                ? fmt("{0} · 神经语音", "{0} · Neural voice", resolvedSystemVoice.name)
                                : resolvedSystemVoice.name
                              : fmt("{0} 系统语音", "{0} system voice", systemPlatformLabel)}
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
                          <span>{t("进阶设置", "Advanced settings")}</span>
                          {isAdvancedProvider && (
                            <span className="voice-tag accent">
                              {TTS_PROVIDER_LABEL[activeTtsProvider]}
                            </span>
                          )}
                        </div>
                        <span className="text-xs muted">
                          {advancedTtsOpen ? t("收起 ▴", "Collapse ▴") : t("OpenRouter / 自定义端点 ▾", "OpenRouter / custom endpoint ▾")}
                        </span>
                      </button>

                      {advancedTtsOpen && (
                        <div className="tts-advanced-body">
                          <div className="arch-grid cols-2" role="radiogroup" aria-label={t("进阶语音合成模板", "Advanced speech synthesis presets")}>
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
                                <span className={`voice-tag ${activeTtsProvider === "openrouter" ? "accent" : ""}`}>{t("付费 API", "Paid API")}</span>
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
                                <strong className="arch-card-title">{t("自定义端点", "Custom endpoint")}</strong>
                                <span className={`voice-tag ${activeTtsProvider === "custom" ? "accent" : ""}`}>{t("OpenAI 兼容", "OpenAI compatible")}</span>
                              </div>
                              <div className="arch-card-desc">{t("自定义 URL", "Custom URL")}</div>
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
                        <span>{t("配置音色与试听", "Configure and preview voices")}</span>
                      </div>
                      <span className="text-xs muted">{TTS_PROVIDER_LABEL[activeTtsProvider]}</span>
                    </div>

                    <div className="tts-panel-card">
                      {activeTtsProvider === "deepseek" ? (
                        <>
                          <div className="row between" style={{ gap: 8, flexWrap: "wrap" }}>
                            <div className="row" style={{ gap: 7 }}>
                              <StatusDot tone={deepseekKeyReady ? "ok" : "warn"} />
                              <strong style={{ fontSize: 13 }}>{t("DeepSeek 密钥", "DeepSeek key")}</strong>
                              <span className="text-xs muted">
                                {deepseekKeyReady
                                  ? `${KEY_SOURCE_LABEL[omni?.deepseek_key_source ?? ""] ?? t("已就绪", "Ready")}${omni?.deepseek_key_masked ? ` · ${omni.deepseek_key_masked}` : ""}`
                                  : t("未配置", "Not configured")}
                              </span>
                            </div>
                            <button
                              type="button"
                              className="btn btn-sm btn-ghost"
                              onClick={() => setSection("dsh")}
                            >{t("管理密钥 →", "Manage key →")}</button>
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
                                placeholder={t("输入 DeepSeek API Key (sk-...)", "Enter DeepSeek API key (sk-...)")}
                                autoComplete="off"
                                spellCheck={false}
                              />
                              <button
                                type="button"
                                className="btn btn-sm btn-subtle btn-icon"
                                onClick={() => setShowDsInlineKey((v) => !v)}
                                title={showDsInlineKey ? t("隐藏密钥", "Hide key") : t("显示密钥", "Show key")}
                              >
                                <Icon name={showDsInlineKey ? "eyeOff" : "eye"} size={15} />
                              </button>
                              <button
                                type="button"
                                className="btn btn-sm btn-primary"
                                disabled={omniBusy || readOnly || demoMode || !dsInlineKey.trim()}
                                onClick={() => void handleSaveDeepSeekKey(dsInlineKey)}
                              >{t("保存", "Save")}</button>
                            </div>
                          )}

                          <div className="field" style={{ gap: 8 }}>
                            <span className="field-label">{t("选择音色", "Choose voice")}</span>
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
                                          {v.gender === "female" ? t("女声", "Female") : t("男声", "Male")}
                                          {v.id === "stella" ? t(" · 默认", " · Default") : ""}
                                        </span>
                                      </div>
                                      <button
                                        type="button"
                                        className={`voice-card-play ${playing ? "playing" : ""}`}
                                        disabled={Boolean(auditioningKey) || demoMode || !deepseekKeyReady}
                                        title={fmt("试听 DeepSeek {0}", "Preview DeepSeek {0}", v.name)}
                                        aria-label={fmt("试听 {0}", "Preview {0}", v.name)}
                                        onClick={(e) => {
                                          e.stopPropagation();
                                          void handleAudition({
                                            provider: "deepseek",
                                            voice: v.id,
                                            text: fmt("你好呀，我是 {0}，正在用 DeepSeek 神经语音为你播报！", "Hi, I'm {0}, speaking with a DeepSeek neural voice!", v.name),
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
                                  {resolvedSystemVoice?.name || t("系统默认语音", "System default voice")}
                                </strong>
                                {resolvedSystemVoice?.is_neural && (
                                  <span className="voice-tag accent">{t("神经语音", "Neural voice")}</span>
                                )}
                              </div>
                              <span className="text-xs muted">{t("离线 · 零费用", "Offline · Free")}</span>
                            </div>
                          </div>

                          {resolvedSystemVoice && !resolvedSystemVoice.is_neural && (
                            <div className="notice warn" style={{ padding: "8px 12px" }}>
                              <div>
                                <strong>{t("当前为标准系统语音", "Using a standard system voice")}</strong>{t("可在「系统设置 → 辅助功能 → 朗读内容 → 系统声音」下载增强中文语音。", "Download enhanced Chinese voices in System Settings → Accessibility → Spoken Content → System Voice.")}</div>
                            </div>
                          )}

                          <div className="field" style={{ gap: 6 }}>
                            <span className="field-label">{t("指定系统语音（可选）", "System voice (optional)")}</span>
                            <div className="row nowrap" style={{ gap: 8 }}>
                              <input
                                type="text"
                                className="mono grow"
                                disabled={omniBusy || readOnly || demoMode}
                                value={systemVoiceDraft}
                                onChange={(e) => setSystemVoiceDraft(e.target.value)}
                                placeholder={t("留空自动选择", "Leave blank for automatic selection")}
                              />
                              <button
                                type="button"
                                className="btn btn-sm btn-subtle"
                                disabled={omniBusy || readOnly || demoMode}
                                onClick={() => void handleSaveSystemVoiceHint()}
                              >{t("应用", "Apply")}</button>
                            </div>
                          </div>
                        </>
                      ) : activeTtsProvider === "bailian" ? (
                        <>
                          <div className="form-grid-2">
                            <div className="field" style={{ gap: 6 }}>
                              <div className="row between" style={{ gap: 6 }}>
                                <span className="field-label">{t("阿里云百炼 API Key", "Model Studio API key")}</span>
                                <span className="text-xs" style={{ color: omni?.configured ? "var(--ok)" : "var(--warn)" }}>
                                  {omni?.configured && omni.api_key_masked ? fmt("已配置 · {0}", "Configured · {0}", omni.api_key_masked) : t("未配置", "Not configured")}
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
                                  placeholder={omni?.configured ? t("已保存（输入新 sk-... 覆盖）", "Saved (enter a new sk-... to replace)") : t("输入 DashScope sk-...", "Enter DashScope sk-...")}
                                  autoComplete="off"
                                  spellCheck={false}
                                />
                                <button
                                  type="button"
                                  className="btn btn-sm btn-subtle btn-icon"
                                  onClick={() => setShowBailianKey((v) => !v)}
                                  title={showBailianKey ? t("隐藏密钥", "Hide key") : t("显示密钥", "Show key")}
                                >
                                  <Icon name={showBailianKey ? "eyeOff" : "eye"} size={14} />
                                </button>
                                <button
                                  type="button"
                                  className="btn btn-sm btn-primary"
                                  disabled={omniBusy || readOnly || demoMode || !bailianApiKey.trim()}
                                  onClick={() => void handleSaveBailianKey()}
                                >{t("保存", "Save")}</button>
                              </div>
                            </div>

                            <div className="field" style={{ gap: 6 }}>
                              <span className="field-label">{t("百炼 TTS 模型", "Model Studio TTS model")}</span>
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
                                >{t("应用", "Apply")}</button>
                              </div>
                            </div>
                          </div>

                          <div className="field" style={{ gap: 10 }}>
                            <div className="row between" style={{ gap: 10, flexWrap: "wrap" }}>
                              <span className="field-label">
                                {usingAudio31Voice ? t("Qwen 3.1 音色库", "Qwen 3.1 voices") : t("Qwen3.8 Omni 音色库", "Qwen3.8 Omni voices")}{fmt("（{0} 种）", " ({0} voices)", bailianVoices.length)}</span>
                              <div className="voice-search-wrap">
                                <Icon name="search" size={13} />
                                <input
                                  type="text"
                                  className="voice-search-input"
                                  value={voiceSearch}
                                  onChange={(e) => setVoiceSearch(e.target.value)}
                                  placeholder={t("搜索音色名、ID 或风格…", "Search voice name, ID, or style…")}
                                />
                              </div>
                            </div>

                            <div className="voice-filters" role="tablist" aria-label={t("音色分类筛选", "Filter voices by category")}>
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
                                >{t("未找到匹配的音色，可清空搜索词或在下方手动输入音色 ID。", "No voices match. Clear the search or enter a voice ID below.")}</div>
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
                                            {v.gender === "female" ? t("女", "Female") : t("男", "Male")}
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
                                              ? fmt("试听 {0} ({1})", "Preview {0} ({1})", v.name, v.id)
                                              : t("需先保存阿里云百炼 API Key", "Save your Model Studio API key first")
                                          }
                                          aria-label={fmt("试听 {0}", "Preview {0}", v.name)}
                                          onClick={(e) => {
                                            e.stopPropagation();
                                            void handleAudition({
                                              provider: "bailian",
                                              voice: v.id,
                                              text: fmt("你好呀，我是{0}，正在通过班尼的扬声器试听音色！", "Hi, I'm {0}. You're hearing this voice through Beni’s speaker!", v.name),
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
                                    ? t("手动输入 Qwen 3.1 音色 ID（如 longanwen_v3.1）", "Enter a Qwen 3.1 voice ID (such as longanwen_v3.1)")
                                    : t("手动输入 Omni 音色 ID（如 Serena / Cici）", "Enter an Omni voice ID (such as Serena or Cici)")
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
                              >{t("应用", "Apply")}</button>
                            </div>
                          </div>
                        </>
                      ) : activeTtsProvider === "openrouter" ? (
                        <>
                          <div className="form-grid-2">
                            <div className="field" style={{ gap: 6 }}>
                              <span className="field-label">{t("OpenRouter 端点 URL", "OpenRouter endpoint URL")}</span>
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
                                    ? `${KEY_SOURCE_LABEL[omni.openrouter_key_source ?? ""] ?? t("已配置", "Configured")}${omni.openrouter_key_masked ? ` · ${omni.openrouter_key_masked}` : ""}`
                                    : t("未配置", "Not configured")}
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
                                      ? t("已配置（留空沿用）", "Configured (leave blank to keep)")
                                      : "sk-or-v1-..."
                                  }
                                  autoComplete="off"
                                  spellCheck={false}
                                />
                                <button
                                  type="button"
                                  className="btn btn-sm btn-subtle btn-icon"
                                  onClick={() => setShowOpenrouterKey((v) => !v)}
                                  title={showOpenrouterKey ? t("隐藏密钥", "Hide key") : t("显示密钥", "Show key")}
                                >
                                  <Icon name={showOpenrouterKey ? "eyeOff" : "eye"} size={14} />
                                </button>
                              </div>
                            </div>
                          </div>

                          <div className="field" style={{ gap: 6 }}>
                            <span className="field-label">{t("推荐模型", "Recommended model")}</span>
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
                            <span className="field-label">{t("音色选择（点击预置或手动输入）", "Choose a preset or enter a voice ID")}</span>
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
                                placeholder={t("alloy / nova / shimmer / 自定义 Voice ID", "alloy / nova / shimmer / custom voice ID")}
                              />
                              <button
                                type="button"
                                className="btn btn-sm btn-primary"
                                disabled={omniBusy || readOnly || demoMode}
                                onClick={() => void handleSaveOpenRouterTemplate()}
                              >{t("保存模板", "Save preset")}</button>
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
                                <span className="field-label">{t("API Key（可选）", "API key (optional)")}</span>
                                <span className="text-xs muted">
                                  {omni?.custom_tts_key_masked ? fmt("已保存 · {0}", "Saved · {0}", omni.custom_tts_key_masked) : t("可留空", "Optional")}
                                </span>
                              </div>
                              <div className="row nowrap" style={{ gap: 6 }}>
                                <input
                                  type={showCustomKey ? "text" : "password"}
                                  className="mono grow"
                                  disabled={omniBusy || readOnly || demoMode}
                                  value={customKeyDraft}
                                  onChange={(e) => setCustomKeyDraft(e.target.value)}
                                  placeholder={t("Bearer Token（可选）", "Bearer token (optional)")}
                                  autoComplete="off"
                                  spellCheck={false}
                                />
                                <button
                                  type="button"
                                  className="btn btn-sm btn-subtle btn-icon"
                                  onClick={() => setShowCustomKey((v) => !v)}
                                  title={showCustomKey ? t("隐藏密钥", "Hide key") : t("显示密钥", "Show key")}
                                >
                                  <Icon name={showCustomKey ? "eyeOff" : "eye"} size={14} />
                                </button>
                              </div>
                            </div>
                          </div>

                          <div className="form-grid-2">
                            <div className="field" style={{ gap: 6 }}>
                              <span className="field-label">{t("模型", "Model")}</span>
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
                              <span className="field-label">{t("音频格式", "Audio format")}</span>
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
                              >{t("保存自定义端点", "Save custom endpoint")}</button>
                            </div>
                          </div>
                        </>
                      )}

                      <div className="sheet-divider" />

                      {/* Shared Preview / Audition row */}
                      <div className="field" style={{ gap: 6 }}>
                        <div className="row between" style={{ gap: 8, flexWrap: "wrap" }}>
                          <span className="field-label">{t("试听", "Preview")}</span>
                          <span className="text-xs muted">
                            {connected ? t("Beni 扬声器", "Beni speaker") : t("本机预览", "Local preview")}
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
                            {auditioningKey ? t("合成中…", "Synthesizing…") : t("试听", "Preview")}
                          </button>
                        </div>
                      </div>
                    </div>
                  </div>

                  {/* Speaker output volume row (0%–150%, live mid-sentence Opus gain + soft limiter) */}
                  <div className="volume-row">
                    <div className="row between" style={{ gap: 8, flexWrap: "wrap" }}>
                      <div className="row" style={{ gap: 8 }}>
                        <span className="field-label">{t("Beni 扬声器音量", "Beni speaker volume")}</span>
                        <span className="text-sm mono" style={{ fontWeight: 700, color: "var(--accent)" }}>
                          {speakerVolumeDraft === 0
                            ? t("静音 (0%)", "Mute (0%)")
                            : speakerVolumeDraft > 100
                              ? fmt("{0}% 增强", "{0}% boosted", speakerVolumeDraft)
                              : `${speakerVolumeDraft}%`}
                        </span>
                      </div>
                      <div className="row" style={{ gap: 5, flexWrap: "wrap" }}>
                        {(
                          [
                            { pct: 0, label: t("静音", "Mute") },
                            { pct: 40, label: t("轻声", "Quiet") },
                            { pct: 70, label: t("适中", "Moderate") },
                            { pct: 100, label: t("标准", "Standard") },
                            { pct: 130, label: t("大声", "Loud") },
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
                      aria-label={t("Beni 扬声器音量", "Beni speaker volume")}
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
                      <span className="field-label">{t("机器人称呼", "Robot name")}</span>
                      <span className="text-xs muted">{t("自动注入系统提示词 · ASR 词表 · 离线声学唤醒", "Applied to the system prompt, ASR vocabulary, and offline wake detection")}</span>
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
                      <span className="text-xs muted">{t("默认 ", "Default ")}<strong className="mono">Beni</strong>{t("，可改为中文或英文昵称（如「团子」「Momo」）", ". Choose a Chinese or English nickname, such as Tuanzi or Momo.")}</span>
                    </div>
                  </div>

                  <div className="field" style={{ gap: 8 }}>
                    <div className="row between" style={{ flexWrap: "wrap", gap: 8 }}>
                      <div className="row" style={{ gap: 8, flexWrap: "wrap" }}>
                        <span className="field-label">{t("人设全文", "Personality text")}</span>
                        {!isNativeApp() && (
                          <span className="text-xs mono muted settings-path-chip" title={soulMeta?.path || "SOUL.md"}>
                            {soulMeta?.path || "SOUL.md"}
                          </span>
                        )}
                      </div>
                      <div className="row" style={{ gap: 8 }}>
                        <span className="text-xs muted">
                          {soulDirty
                            ? t("有未保存修改", "Unsaved changes")
                            : soulMeta?.is_customized
                              ? t("已自定义", "Custom")
                              : t("内置默认", "Built-in default")}
                          {" · "}
                          {soulDraft.length}{t(" 字", "  characters")}</span>
                      </div>
                    </div>
                    <div className="row" style={{ gap: 6, flexWrap: "wrap", alignItems: "center" }}>
                      <span className="text-xs muted">{t("预置人设模板：", "Personality presets")}</span>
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
                                title: fmt("已载入预置人设「{0}」", "Loaded personality preset “{0}”", preset.label),
                                detail: t("可继续按需微调文本，点击下方「保存并热生效」即可写入 SOUL.md。", "Edit the text, then choose Save and apply to write it to SOUL.md."),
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
                      placeholder={t("# SOUL.md — 人设与相处默契", "# SOUL.md — Personality and interaction")}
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
                    <span className="text-xs muted">{t("上方称呼会自动注入，正文只需描述性格与相处方式；保存后立即热生效。", "The name above is added automatically. Describe the personality and interaction style here. Changes apply when saved.")}</span>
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
                      <Icon name="refresh" size={13} />{t("恢复默认 SOUL.md", "Restore default SOUL.md")}</button>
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
                      >{t("撤销改动", "Discard edits")}</button>
                      <button
                        type="button"
                        className="btn btn-sm btn-primary"
                        disabled={readOnly || soulBusy || !soulDraft.trim()}
                        onClick={() => void handleSaveSoul()}
                      >
                        <Icon name="check" size={13} />
                        {soulBusy ? t("保存中…", "Saving…") : t("保存并热生效", "Save and apply")}
                      </button>
                    </div>
                  </div>
                </>
              ) : section === "wake" ? (
                <>
                  <MicDeviceSettingsCard demoMode={demoMode} notify={notify} />

                  {renderAsrProviderSection()}

                  <div className="row between" style={{ gap: 10 }}>
                    <span className="field-label">{t("语音触发模式", "Voice activation")}</span>
                    <Segmented<WakeMode>
                      compact
                      ariaLabel={t("语音触发模式", "Voice activation")}
                      value={wakeModeDraft}
                      onChange={(mode) => {
                        setWakeModeDraft(mode);
                        if (mode === "wake_word" && oneCommandDraft) setVadSilenceDraft(ONE_COMMAND_SILENCE_MS);
                      }}
                      options={[
                        { value: "wake_word", label: t("唤醒词触发（推荐）", "Wake word (recommended)") },
                        { value: "continuous", label: t("全免提连续对话", "Continuous hands-free") },
                        { value: "manual", label: t("仅手动按键", "Push to talk only") },
                      ]}
                    />
                  </div>

                  {wakeModeDraft === "wake_word" && (
                    <div className="field">
                      <label className="field-label" htmlFor="wake-command-count">{t("唤醒后", "After the wake word")}</label>
                      <select
                        id="wake-command-count"
                        disabled={readOnly || demoMode}
                        value={oneCommandDraft ? "one" : "follow_up"}
                        onChange={(e) => {
                          const one = e.target.value === "one";
                          setOneCommandDraft(one);
                          if (one) setVadSilenceDraft(ONE_COMMAND_SILENCE_MS);
                        }}
                      >
                        <option value="one">{t("只收一条指令", "Listen for one command")}</option>
                        <option value="follow_up">{t("允许连续对话", "Allow follow-up commands")}</option>
                      </select>
                      <p className="text-sm muted">
                        {oneCommandDraft
                          ? fmt("每条指令前先说唤醒词。停顿 {0} 秒后录音结束。只说唤醒词时，Beni 会回到待机状态。", "Say the wake word before each command. Recording ends after {0} seconds of silence. If you only say the name, Beni goes back to standby.", vadSilenceDraft / 1000)
                          : t("在连续对话窗口内，下一条指令可以省略唤醒词。", "During the follow-up window, you can give another command without repeating the wake word.")}
                      </p>
                    </div>
                  )}

                  {/* BENI-34 Offline Acoustic KWS + Silero Neural VAD status */}
                  <div className="enroll-box">
                    <div className="row between" style={{ gap: 10, flexWrap: "wrap" }}>
                      <div style={{ minWidth: 0 }}>
                        <div className="enroll-title">
                          <StatusDot tone={omni?.kws?.kws_ready || hasSystemVoice ? "ok" : "warn"} />{t("离线双阶段唤醒引擎", "Two-stage offline wake detection")}<span className="text-xs muted mono">
                            {omni?.kws?.kws_ready
                              ? hasSystemVoice
                                ? t("Sherpa-ONNX + Apple Neural 离线核验", "Sherpa-ONNX + offline Apple Neural verification")
                                : "Sherpa-ONNX zh-en"
                              : hasSystemVoice
                                ? t("Apple Neural 离线核验", "Offline Apple Neural verification")
                                : t("ASR 文本回退", "ASR text fallback")}
                          </span>
                          {omni?.kws?.neural_vad_ready && (
                            <span className="text-xs muted mono">{t("· Silero 神经 VAD", "· Silero neural VAD")}</span>
                          )}
                        </div>
                        <div className="text-sm muted">
                          {omni?.kws?.kws_ready || hasSystemVoice
                            ? fmt("实时连接可在本机检测「{0}」。单条指令模式下，HTTP 回退会通过语音识别检查整段录音中的唤醒词。", "The streaming connection can detect “{0}” locally. In one-command mode, HTTP fallback checks the full recording for the wake word using speech recognition.", omni?.robot_name || "Beni")
                            : t("当前通过语音识别检查录音中的唤醒词。", "Speech recognition checks the recording for the wake word.")}
                        </div>
                      </div>
                      <button
                        type="button"
                        className="btn btn-sm btn-subtle"
                        onClick={() => setSection("soul")}
                      >{t("修改称呼", "Change name")}</button>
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
                        <div className="enroll-title">{t("录制唤醒词", "Record wake word")}<span className="text-xs muted mono">{wakeTemplates.length}/6</span>
                        </div>
                        <div className="text-sm muted">{t("录下唤醒词可校准称呼和收音灵敏度。", "Record the wake word to calibrate Beni’s name and microphone sensitivity.")}</div>
                      </div>
                      <div className="row" style={{ gap: 6, flex: "none" }}>
                        <button
                          type="button"
                          className={`btn btn-sm ${enrolling ? "btn-danger-soft" : "btn-primary"}`}
                          disabled={enrolling || readOnly || demoMode}
                          onClick={() => void handleEnrollWakeSample()}
                        >
                          <Icon name="mic" size={13} />
                          {enrolling ? t("请念唤醒词…", "Say the wake word…") : t("录制样本", "Record sample")}
                        </button>
                        {wakeTemplates.length > 0 && (
                          <button
                            type="button"
                            className="btn btn-sm btn-ghost"
                            disabled={enrolling}
                            onClick={handleClearWakeTemplates}
                          >{t("清空", "Clear")}</button>
                        )}
                      </div>
                    </div>

                    {enrolling && (
                      <div className="enroll-live">
                        <StatusDot tone="accent" />
                        <span className="text-sm">{t("正在收音（说完自动结束，最长 2.4 秒）…", "Listening… Recording ends when you stop speaking or after 2.4 seconds.")}</span>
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
                              aria-label={fmt("删除样本 {0}", "Delete sample {0}", tpl.label)}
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
                      <span className="field-label">{t("唤醒词（逗号分隔）", "Wake words (comma-separated)")}</span>
                      <input
                        type="text"
                        disabled={readOnly || demoMode}
                        value={wakeWordsDraft}
                        onChange={(e) => setWakeWordsDraft(e.target.value)}
                        placeholder={t("Beni, 班尼, Hey Beni, Hi Beni", "Beni, Hey Beni, Hi Beni")}
                      />
                    </div>
                    {wakeModeDraft === "wake_word" && !oneCommandDraft && <div className="field">
                      <label className="field-label" htmlFor="wake-follow-up">{t("连续对话窗口（秒）", "Follow-up window (seconds)")}</label>
                      <input
                        id="wake-follow-up"
                        type="number"
                        min={5}
                        max={120}
                        disabled={readOnly || demoMode}
                        value={awakeSecsDraft}
                        onChange={(e) => setAwakeSecsDraft(e.target.value)}
                      />
                    </div>}
                  </div>

                  {!(wakeModeDraft === "wake_word" && oneCommandDraft) && <div className="field">
                    <span className="field-label">{t("唤醒应答语（留空只播提示音）", "Wake response (leave blank for a chime only)")}</span>
                    <input
                      type="text"
                      disabled={readOnly || demoMode}
                      value={wakeReplyDraft}
                      onChange={(e) => setWakeReplyDraft(e.target.value)}
                      placeholder={t("留空最快，或填「在」", "Leave blank for the fastest response, or enter “I'm here”")}
                    />
                  </div>}

                  <div className="voice-range-grid">
                    <div className="field">
                      <div className="row between">
                        <span className="field-label">{t("收音灵敏度（VAD 阈值）", "Microphone sensitivity (VAD threshold)")}</span>
                        <span className="text-sm mono muted">
                          {vadThresholdDraft.toFixed(3)}{t("（越小越灵敏）", " (lower is more sensitive)")}</span>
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
                        <span className="field-label">{t("说话停顿断句时长", "Pause before ending an utterance")}</span>
                        <span className="text-sm mono muted">{Math.round(vadSilenceDraft)} ms</span>
                      </div>
                      <input
                        type="range"
                        min={250}
                        max={ONE_COMMAND_SILENCE_MS}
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
                      label={t("说话时全身律动", "Move while speaking")}
                      title={t("站立说话时随语音节奏轻微律动，关闭则保持静止", "Beni sways gently when standing and speaking. Turn off to keep Beni still.")}
                      onToggle={handleToggleSpeechBodySway}
                    />
                  </div>

                  <label className="row between">{t("播报时的语音停止指令", "Spoken stops during playback")}<select
                      value={barge}
                      disabled={readOnly || demoMode}
                      onChange={(e) => setBarge(e.target.value as OmniPublicStatus["barge_in_mode"])}
                    >
                      <option value="on">{t("开启 · 监听停止指令", "On · Listen for stop commands")}</option>
                      <option value="shadow">{t("观察 · 仅记录人声检测", "Observe · Log speech detections only")}</option>
                      <option value="off">{t("关闭 · 半双工监听", "Off · Half-duplex listening")}</option>
                    </select>
                  </label>
                  <p className="text-sm muted">
                    {t("Beni 播报时会忽略普通说话声。在全双工免提模式下开启停止指令后，可说「别说了」停止播报。麦克风静音时，请使用「打断」按钮。", "Beni ignores ordinary speech during playback. With spoken stops and full-duplex hands-free listening on, say “Stop talking” to stop playback. When the mic is muted, use the Interrupt button.")}
                  </p>
                  <section aria-label={t("信号处理回声消除实时遥测", "Live acoustic echo cancellation telemetry")}>
                    <strong>{t("信号处理回声消除 (AEC)", "Acoustic echo cancellation (AEC)")}</strong>
                    <p className="text-sm muted">
                      {aecTelemetry
                        ? [
                            { full_duplex: t("全双工", "Full duplex"), shadow: t("观察", "Observe"), half_duplex: t("半双工", "Half duplex") }[
                              aecTelemetry.aec_mode
                            ],
                            aecTelemetry.delay_locked
                              ? fmt("时延 τ {0} ms", "Delay τ {0} ms", aecTelemetry.delay_ms.toFixed(1))
                              : t("时延未锁定", "Delay unlocked"),
                            fmt("漂移 {0} ppm", "Drift {0} ppm", aecTelemetry.drift_ppm.toFixed(0)),
                            `ERLE ${aecTelemetry.erle_db.toFixed(1)} dB`,
                            ...(typeof aecTelemetry.suppression_db === "number"
                              ? [fmt("抑制 {0} dB", "Suppression {0} dB", aecTelemetry.suppression_db.toFixed(1))]
                              : []),
                            `DTD ${aecTelemetry.dtd_state}`,
                            fmt("播报期间检测到人声 {0} 次", "Speech detections during playback: {0}", aecTelemetry.barge_in_count),
                          ].join(" · ")
                        : t("开启免提后显示实时遥测", "Turn on hands-free listening to see live telemetry")}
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
                          notify(t("已开始录制，30 秒后保存到 captures/", "Recording started. The file will be saved to captures/ after 30 seconds."));
                        } catch (e) {
                          notify((e as Error).message);
                        }
                      }}
                    >{t("录制 30s 三轨诊断 WAV", "Record a 30-second, three-track diagnostic WAV")}</button>
                  </section>
                  <div className="row between">
                    <Toggle
                      on={muteWhileSpeakingDraft}
                      disabled={readOnly || demoMode}
                      label={t("HTTP 回退时，播报期间静音", "Mute input during playback in HTTP fallback")}
                      onToggle={() => setMuteWhileSpeakingDraft((v) => !v)}
                    />
                  </div>

                  <details className="settings-hint-fold">
                    <summary>{t("为什么使用本机/外接麦克风收音？", "Why use a local or external microphone?")}</summary>
                    <p className="text-sm muted">{t("MONDO Beni 官方 SDK 仅提供主机→机身扬声器的单向音频通道（机身麦克风只上报音量电平，不上行原始音频）。开启顶部「免提唤醒」后，浏览器会用本机或外接麦常驻检测人声，全双工模式通过播报参考信号区分人声和回声。", "The MONDO Beni SDK streams audio from the host to Beni’s speaker. Its onboard microphone reports levels only. When hands-free listening is on, the browser listens through your local or external microphone. Full-duplex mode uses a playback reference to distinguish speech from echo.")}</p>
                  </details>
                </>
              ) : section === "dsh" ? (
                <>
                  <ChatGptAccountCard role={role} demoMode={demoMode} omni={omni} onOmniChange={onOmniChange} />
                  {renderDeepSeekKeyCard()}
                  <StreamingSettingsCard
                    role={role}
                    streaming={streaming}
                    onStreamingChange={onStreamingChange}
                    notify={notify}
                  />

                  <div className="dsh-diag-strip">
                    <div className="dsh-diag-cell">
                      <span className="muted text-sm">{t("运行状态", "Runtime status")}</span>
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
                        {dshStatus?.state ?? t("未检测", "Not detected")}
                        {dshStatus?.dsh_version ? ` · v${dshStatus.dsh_version}` : ""}
                      </strong>
                    </div>
                    <div className="dsh-diag-cell">
                      <span className="muted text-sm">{t("主页面控制台桥接", "Dashboard console bridge")}</span>
                      <strong>{dshStatus?.console_ready ? t("已就绪", "Ready") : t("等待中", "Waiting")}</strong>
                    </div>
                    <div className="dsh-diag-cell">
                      <span className="muted text-sm">BodyProtocol 2.1 UDS</span>
                      <strong>
                        {(dshStatus?.uds_clients?.length ?? 0) > 0
                          ? fmt("已桥接 ({0})", "Connected ({0})", dshStatus!.uds_clients.length)
                          : t("暂无客户端", "No clients")}
                      </strong>
                    </div>
                  </div>

                  {dshStatus?.mode === "embedded" ? (
                    <div className="notice ok" style={{ padding: "8px 12px" }}>
                      <div>
                        <strong>{t("已启用本机内嵌 DeepSeek Harness", "Embedded DeepSeek Harness enabled")}</strong>{t("保存上方密钥后即自动生效，无需额外启动外部服务。", "Save the key above to apply it. The embedded runtime starts locally.")}</div>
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
                        <span className="field-label">{t("回环监听端口", "Loopback port")}</span>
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
                            >{t("停止 DSH", "Stop DSH")}</button>
                          )}
                          <button
                            type="button"
                            className="btn btn-sm btn-primary"
                            disabled={dshBusy || readOnly || demoMode || !dshStatus?.dsh_available}
                            onClick={() => void handleDshStart(dshStatus?.state === "running")}
                          >
                            {dshBusy ? t("处理中…", "Working…") : dshStatus?.state === "running" ? t("应用并重启 DSH", "Apply and restart DSH") : t("启动 DSH", "Start DSH")}
                          </button>
                        </div>
                      )}
                    </div>
                  )}

                  <div className="sheet-divider" />

                  <div className="field">
                    <span className="field-label">{t("外部 DSH Web 地址（可选，留空使用本机托管）", "External DSH web URL (leave blank for local hosting)")}</span>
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
                      >{t("接入", "Connect")}</button>
                      {dshStatus?.external_url && (
                        <button
                          type="button"
                          className="btn btn-sm btn-ghost"
                          disabled={dshBusy || readOnly}
                          onClick={() => void handleDshExternal("")}
                        >{t("清除", "Clear")}</button>
                      )}
                    </div>
                  </div>

                  <div className="field">
                    <div className="row between" style={{ flexWrap: "wrap", gap: 6 }}>
                      <span className="field-label">{t("DSH 运行日志（launch token 已自动脱敏）", "DSH runtime logs (launch token redacted)")}</span>
                      <span className="text-sm muted mono settings-path-chip">
                        {dshStatus?.mode === "embedded"
                          ? fmt("内嵌运行时 v{0}", "Embedded runtime v{0}", dshStatus.dsh_version ?? "0.2.2-rc.5")
                          : dshStatus?.dsh_bin ?? t("未检测到本机 dsh", "Local dsh executable not found")}
                      </span>
                    </div>
                    <pre className="dsh-logs">
                      {(dshStatus?.recent_logs ?? []).length > 0
                        ? dshStatus!.recent_logs.join("\n")
                        : t("暂无日志输出。", "No log output yet.")}
                    </pre>
                  </div>

                  <details className="settings-hint-fold">
                    <summary>{t("进阶：语音对话架构与后台执行模型（", "Advanced speech architecture and background model (")}{activeArchMeta.title} · {omni?.worker_model ?? "deepseek-flash"}{t("）", ")")}</summary>
                    <div className="col-stack" style={{ gap: 12, marginTop: 10 }}>
                      <div className="field" style={{ gap: 8 }}>
                        <span className="field-label">{t("语音对话架构", "Voice conversation architecture")}</span>
                        <div className="arch-grid" role="radiogroup" aria-label={t("语音大脑架构", "Voice model architecture")}>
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
                              {voiceArch === "layered" ? t("前台实时语音模型", "Foreground realtime speech model") : t("端到端实时模型", "End-to-end realtime model")}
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
                            <span className="field-label">{t("后台执行大脑（DSH Worker）", "Background model (DSH worker)")}</span>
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
                              {omni?.worker_provider && omni.worker_model &&
                                !WORKER_MODELS.some(m => m.value === `${omni.worker_provider}::${omni.worker_model}`) &&
                                <option value={`${omni.worker_provider}::${omni.worker_model}`}>{omni.worker_provider} / {omni.worker_model}</option>}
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
                            <span className="field-label">{t("思考强度（Reasoning Effort）", "Reasoning effort")}</span>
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
                      <div className="text-xs muted mono">{t("当前链路：", "Active pipeline: ")}{activeArchMeta.title} · Worker {omni?.worker_model ?? "deepseek-flash"} ({activeEffortMeta.id}) → TTS {TTS_PROVIDER_LABEL[activeTtsProvider]}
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
                      <span className="muted text-sm">{t("DDS 桥接状态", "DDS bridge status")}</span>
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
                          ? t("运行中", "Running")
                          : ros2Status?.state === "error"
                            ? t("异常", "Error")
                            : t("未启动", "Stopped")}
                      </strong>
                    </div>
                    <div className="dsh-diag-cell">
                      <span className="muted text-sm">{t("ROS 2 节点全名", "Full ROS 2 node name")}</span>
                      <strong className="mono">
                        {ros2Status?.monitor.node_fqn ?? "/beni/beni_ros2_bridge"}
                      </strong>
                    </div>
                    <div className="dsh-diag-cell">
                      <span className="muted text-sm">{t("发布 / 接收计数", "Published / received")}</span>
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
                      label={t("守护进程启动时自动开启 ROS 2 桥接", "Start the ROS 2 bridge with the daemon")}
                      title={t("开启后每次启动 beni-daemon 会自动拉起内置 RTPS/DDS 节点", "Launch the built-in RTPS/DDS node each time beni-daemon starts")}
                      onToggle={() => setRos2AutoStart((v) => !v)}
                    />
                    <div className="row" style={{ gap: 8 }}>
                      {ros2Status?.state === "running" && (
                        <button
                          type="button"
                          className="btn btn-sm btn-danger-soft"
                          disabled={ros2Busy || readOnly || demoMode}
                          onClick={() => void handleRos2Stop()}
                        >{t("停止桥接", "Stop bridge")}</button>
                      )}
                      <button
                        type="button"
                        className="btn btn-sm btn-primary"
                        disabled={ros2Busy || readOnly || demoMode}
                        onClick={() => void handleRos2Start()}
                      >
                        <Icon name="play" size={13} />
                        {ros2Busy
                          ? t("处理中…", "Working…")
                          : ros2Status?.state === "running"
                            ? t("应用并重启桥接", "Apply and restart bridge")
                            : t("一键启动 ROS 2 桥接", "Start ROS 2 bridge")}
                      </button>
                    </div>
                  </div>

                  {ros2Status?.last_error && (
                    <div className="notice danger">
                      <div>
                        <strong>{t("最近异常", "Latest error")}</strong>
                        {displayDaemonError(ros2Status.last_error)}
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
                      <span className="field-label">{t("话题命名空间（Namespace）", "Topic namespace")}</span>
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
                      <span className="field-label">{t("节点名称（Node Name）", "Node name")}</span>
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
                      <span className="field-label">{t("相机图像上限帧率（FPS）", "Maximum camera frame rate (FPS)")}</span>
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
                      <span className="field-label">{t("cmd_vel 最大线速度映射（m/s）", "Maximum cmd_vel linear speed (m/s)")}</span>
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
                      <span className="field-label">{t("cmd_vel 最大角速度映射（rad/s）", "Maximum cmd_vel angular speed (rad/s)")}</span>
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
                      label={t("发布主摄 CompressedImage", "Publish main camera CompressedImage")}
                      title={t("转发主摄 JPEG 到 <ns>/camera/main/image_raw/compressed", "Forward main camera JPEGs to <ns>/camera/main/image_raw/compressed")}
                      onToggle={() => setRos2PubCam((v) => !v)}
                    />
                    <Toggle
                      on={ros2PubStereo}
                      disabled={readOnly || demoMode}
                      label={t("发布双目 CompressedImage", "Publish stereo CompressedImage")}
                      title={t("转发双目 JPEG 到 <ns>/camera/stereo/image_raw/compressed", "Forward stereo JPEGs to <ns>/camera/stereo/image_raw/compressed")}
                      onToggle={() => setRos2PubStereo((v) => !v)}
                    />
                  </div>

                  <div className="sheet-divider" />

                  <div className="field">
                    <div className="row between" style={{ flexWrap: "wrap", gap: 6 }}>
                      <span className="field-label">{t("终端快速互通命令（ROS 2 Humble / Jazzy）", "ROS 2 Humble / Jazzy terminal commands")}</span>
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
                      <span className="field-label">{t("连接本机 beni-daemon 地址（当前为浏览器仿真模式）", "Local beni-daemon URL (using browser simulation)")}</span>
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
                        >{t("连接本机", "Connect to local daemon")}</button>
                      </div>
                    </div>
                  )}

                  {connected && !demoMode && (
                    <div className="settings-key-card" style={{ gap: 8 }}>
                      <div className="row between" style={{ gap: 10, flexWrap: "wrap" }}>
                        <div className="row" style={{ gap: 7, minWidth: 0 }}>
                          <StatusDot tone="ok" />
                          <strong style={{ fontSize: 13 }}>{t("当前已连接机器人", "Connected to robot")}</strong>
                          {robotAddr && <span className="mono text-xs muted">{robotAddr}</span>}
                        </div>
                        <button
                          type="button"
                          className="btn btn-sm btn-danger-soft"
                          disabled={saving}
                          onClick={() => void handleDisconnect()}
                        >{t("断开连接", "Disconnect")}</button>
                      </div>
                    </div>
                  )}

                  <div className="row between" style={{ flexWrap: "wrap", gap: 8 }}>
                    <Segmented<InputTab>
                      compact
                      ariaLabel={t("输入方式", "Entry method")}
                      value={inputTab}
                      onChange={setInputTab}
                      options={[
                        { value: "form", label: t("表单填写", "Fill in form") },
                        { value: "json", label: t("一键粘贴 Mondo JSON", "Paste Mondo JSON") },
                      ]}
                    />
                    {meta && (
                      <span className="hw-item text-sm muted" style={{ alignItems: "center" }}>
                        <StatusDot tone={meta.has_private_key ? "ok" : "warn"} />
                        {isNativeApp() ? (
                          <span>{meta.has_private_key ? t("已保存本机配对凭据", "Pairing credentials saved locally") : t("尚未保存配对凭据", "No pairing credentials saved")}</span>
                        ) : (
                          <span className="mono settings-path-chip">{meta.credentials_path}</span>
                        )}
                      </span>
                    )}
                  </div>

                  {loading ? (
                    <div className="text-sm muted" style={{ padding: "24px 0", textAlign: "center" }}>{t("正在读取本机凭据配置…", "Reading local pairing settings…")}</div>
                  ) : inputTab === "json" ? (
                    <>
                      <div className="field">
                        <span className="field-label">{t("粘贴 Mondo App 导出的完整配对 JSON", "Paste the complete pairing JSON exported by the Mondo app")}</span>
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
                          <span className="field-label">{t("覆盖机器人 IP（可选）", "Override robot IP (optional)")}</span>
                          <input
                            type="text"
                            disabled={readOnly}
                            value={localIp}
                            onChange={(e) => setLocalIp(e.target.value)}
                            placeholder={t("例如 192.168.31.177", "For example, 192.168.31.177")}
                          />
                        </div>
                        <div className="field">
                          <span className="field-label">{t("端口", "Port")}</span>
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
                          <span className="field-label">{t("机器人局域网 IPv4", "Robot LAN IPv4")}</span>
                          <input
                            type="text"
                            disabled={readOnly}
                            value={localIp}
                            onChange={(e) => setLocalIp(e.target.value)}
                            placeholder={t("例如 192.168.31.177", "For example, 192.168.31.177")}
                          />
                        </div>
                        <div className="field">
                          <span className="field-label">{t("端口", "Port")}</span>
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
                        <span className="field-label">{t("设备序列号 (SN，可选)", "Device serial number (SN, optional)")}</span>
                        <input
                          type="text"
                          disabled={readOnly}
                          value={sn}
                          onChange={(e) => setSn(e.target.value)}
                          placeholder={t("例如 RAARD00000000000", "For example, RAARD00000000000")}
                        />
                      </div>

                      <div className="field">
                        <span className="field-label">{t("pair_id（支持 Base64 / UUID / Hex）", "pair_id (Base64, UUID, or hex)")}</span>
                        <input
                          type="text"
                          className="mono"
                          disabled={readOnly}
                          value={pairId}
                          onChange={(e) => setPairId(e.target.value)}
                          placeholder={t("16 字节配对 ID", "16-byte pairing ID")}
                        />
                      </div>

                      <div className="field">
                        <span className="field-label">{t("机器人公钥 device_public_key", "Robot public key (device_public_key)")}</span>
                        <input
                          type="text"
                          className="mono"
                          disabled={readOnly}
                          value={devicePubKey}
                          onChange={(e) => setDevicePubKey(e.target.value)}
                          placeholder={t("32 字节 X25519 公钥（Base64 或 Hex）", "32-byte X25519 public key (Base64 or hex)")}
                        />
                      </div>

                      <div className="field">
                        <div className="row between">
                          <span className="field-label">{t("客户端私钥 private_key", "Client private key (private_key)")}</span>
                          {meta?.has_private_key && (
                            <span className="text-sm" style={{ color: "var(--ok)" }}>{t("已安全保存（留空保持不变）", "Saved securely (leave blank to keep)")}</span>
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
                                ? fmt("已保存 {0} 字符私钥（受保护不回传，输入新值可替换）", "Saved {0}-character private key. The stored value is private. Enter a new key to replace it.", meta.private_key_len)
                                : t("粘贴 32 字节 X25519 私钥", "Paste 32-byte X25519 private key")
                            }
                            autoComplete="off"
                          />
                          <button
                            type="button"
                            className="btn btn-subtle btn-icon"
                            onClick={() => setShowPriv((v) => !v)}
                            title={showPriv ? t("隐藏私钥", "Hide private key") : t("显示私钥", "Show private key")}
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
                      label={t("SDK 压制板载生物性", "Suppress autonomous pet behavior")}
                      title={t("建连后切手动模式并中位保活，防止自动回落宠物模式", "Enter manual mode on connection and send neutral keepalives to prevent a return to pet mode")}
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
                                ? t("已开启 SDK 生物性压制", "SDK suppression of pet behavior enabled")
                                : t("已关闭 SDK 生物性压制", "SDK suppression of pet behavior disabled"),
                            ),
                          )
                          .catch((e) => {
                            setSuppressEgo(!next);
                            notify(fmt("切换生物性压制失败: {0}", "Could not change pet behavior setting: {0}", (e as Error).message));
                          })
                          .finally(() => setEgoBusy(false));
                      }}
                    />
                    <Toggle
                      on={speechBodySway}
                      disabled={readOnly || demoMode || swayBusy}
                      label={t("说话时全身律动", "Move while speaking")}
                      title={t("站立说话时随语音节奏轻微律动，关闭则保持静止", "Beni sways gently when standing and speaking. Turn off to keep Beni still.")}
                      onToggle={handleToggleSpeechBodySway}
                    />
                  </div>

                  <div className="row between">
                    <Toggle
                      on={enableStereo}
                      disabled={readOnly}
                      label={t("启用双目第二视频轨 (stereo)", "Enable second video track (stereo)")}
                      title={t("默认开启以支持新固件主摄+双目双轨；老固件可关闭（持久保存）", "Enabled by default for firmware with main and stereo tracks. Disable for older firmware. The preference is saved.")}
                      onToggle={() => setEnableStereo((v) => !v)}
                    />
                    <Toggle
                      on={zigzagStatus}
                      disabled={readOnly}
                      label={t("robot/status zigzag 编码", "robot/status zigzag encoding")}
                      onToggle={() => setZigzagStatus((v) => !v)}
                    />
                  </div>

                  {!readOnly && (
                    <div className="vq-settings-card">
                      <div className="vq-settings-card-head">
                        <div className="row" style={{ gap: 6 }}>
                          <Icon name="sliders" size={14} />
                          <strong>{t("图传画质、码率与双目流控制", "Video quality, bitrate, and stereo stream")}</strong>
                        </div>
                        <span className="text-xs muted">{t("可即时关闭双目、调目标码率或提升本地渲染画质", "Turn off stereo, adjust bitrate, or improve local rendering quality")}</span>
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
                            <span>{t("调试模式", "Debug mode")}</span>
                            {isMockConnected && <span className="voice-tag accent">{t("M2 仿真中", "M2 simulation active")}</span>}
                          </div>
                          <span className="text-xs muted">
                            {robotDebugOpen ? t("收起 ▴", "Collapse ▴") : t("本地 M2 仿真 ▾", "Local M2 simulator ▾")}
                          </span>
                        </button>

                        {robotDebugOpen && (
                          <div className="tts-advanced-body">
                            <div className="row between" style={{ gap: 10, flexWrap: "wrap" }}>
                              <div>
                                <strong style={{ fontSize: 13 }}>{t("本地 M2 仿真", "Local M2 simulator")}</strong>
                                <div className="text-xs muted">{t("无真机时启动本地协议仿真", "Run the protocol simulator without a robot")}</div>
                              </div>
                              <button
                                type="button"
                                className="btn btn-sm btn-subtle"
                                disabled={saving || isMockConnected}
                                onClick={() => void switchToMock()}
                              >
                                {isMockConnected ? t("已在 M2 仿真中", "Already using M2 simulator") : t("启动 M2 仿真", "Start M2 simulator")}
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
                    notify(fmt("请手动复制：{0}", "Copy manually: {0}", txt));
                  }
                };
                const refreshServerNet = () => {
                  setNetRefreshing(true);
                  void apiRequest<{ data: ServerNetworkInfo }>("/api/server/network", { role })
                    .then((res) => {
                      setServerNet(res.data);
                      setSelectedLanUrl(res.data.primary_lan_url || res.data.lan_urls[0]?.url || res.data.local_url);
                      notify(t("已刷新本机局域网访问地址", "Local network address refreshed"));
                    })
                    .catch((e) => notify(fmt("刷新地址失败: {0}", "Could not refresh address: {0}", (e as Error).message)))
                    .finally(() => setNetRefreshing(false));
                };

                return (
                <>
                  {runtimePlatform === "ios" || runtimePlatform === "android" ? (
                    <div className="notice ok" style={{ padding: "10px 12px" }}>
                      <div>
                        <strong>{runtimePlatform === "ios" ? t("iOS 本机独立模式", "Standalone iOS mode") : t("Android 本机独立模式", "Standalone Android mode")}</strong>{t("守护内核、硬件解码与 Agent 均在当前设备运行。", "The daemon, hardware decoder, and agent run on this device.")}</div>
                    </div>
                  ) : (
                    <>
                      {runtimePlatform === "macos" && (
                        <div className="notice ok" style={{ padding: "10px 12px" }}>
                          <div>
                            <strong>{t("macOS 本机独立模式（含 ROS 2 与局域网服务）", "Standalone macOS mode (ROS 2 and LAN service)")}</strong>{t("同一 Wi-Fi 下的手机 / iPad 可直接扫码连接。", "Phones and iPads on the same Wi-Fi can scan to connect.")}</div>
                        </div>
                      )}
                      {/* Server Mobile Web App Access: QR Code + LAN IP + Embedded Desktop App Simulator */}
                      <div className="mobile-access-card">
                    <div className="mobile-qr-col">
                      <div className="mobile-qr-frame">
                        <QrCodeSvg value={activeAccessUrl} size={138} label={fmt("扫码打开 {0}", "Scan to open {0}", activeAccessUrl)} />
                      </div>
                      <span className="mobile-qr-caption">{t("iPhone / iPad 相机扫码", "Scan with an iPhone or iPad camera")}</span>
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
                                ? fmt("局域网服务已就绪 ({0}:{1})", "LAN service ready ({0}:{1})", serverNet.bind_host, serverNet.port)
                                : fmt("当前仅本机监听 ({0}:{1})", "Listening locally only ({0}:{1})", serverNet.bind_host, serverNet.port)
                              : demoMode
                                ? t("浏览器仿真模式", "Browser simulation")
                                : t("移动 App 端局域网直连", "Mobile app LAN connection")}
                          </strong>
                        </div>
                        {!demoMode && (
                          <button
                            type="button"
                            className="btn btn-sm btn-ghost"
                            disabled={netRefreshing}
                            onClick={refreshServerNet}
                            title={t("重新检测本机局域网 IP", "Detect local network IP again")}
                          >
                            <Icon name="refresh" size={13} />{t("刷新", "Refresh")}</button>
                        )}
                      </div>

                      <div className="mobile-url-box">
                        <code className="mono">{activeAccessUrl}</code>
                        <button
                          type="button"
                          className="btn btn-sm btn-primary"
                          onClick={() => void copyText(activeAccessUrl, fmt("已复制访问地址：{0}", "Address copied: {0}", activeAccessUrl))}
                        >{t("复制地址", "Copy address")}</button>
                      </div>

                      {serverNet && serverNet.lan_urls.length > 1 && (
                        <div className="mobile-nic-pills" role="group" aria-label={t("切换局域网网卡 IP", "Select network interface IP")}>
                          {serverNet.lan_urls.map((ep) => (
                            <button
                              key={ep.url}
                              type="button"
                              className={`option-pill compact-pill ${activeAccessUrl === ep.url ? "selected" : ""}`}
                              onClick={() => setSelectedLanUrl(ep.url)}
                            >
                              {ep.ip}
                              {ep.primary ? t(" · 主网卡", " · Primary interface") : ""}
                            </button>
                          ))}
                        </div>
                      )}

                      {serverNet && !serverNet.lan_enabled && (
                        <div className="notice warn" style={{ padding: "8px 10px", fontSize: 12 }}>
                          <div>
                            <strong>{t("手机无法访问 127.0.0.1", "Phones cannot reach the host at 127.0.0.1")}</strong>{t("请用默认局域网模式重启服务：", "Restart the service in its default LAN mode:")}<code>beni-daemon daemon --host 0.0.0.0 --port {serverNet.port}</code>
                          </div>
                        </div>
                      )}

                      <span className="text-xs muted">{t("同一 Wi-Fi 下扫码或输入 IP 访问；iOS Safari 可「添加到主屏幕」。", "On the same Wi-Fi, scan the code or enter the IP. In iOS Safari, you can also choose Add to Home Screen.")}</span>

                      {viewport.layoutClass === "desktop" && (
                        <div className="mobile-sim-bar">
                          <span className="text-xs" style={{ fontWeight: 650, color: "var(--text)" }}>{t("App 端内嵌仿真预览：", "Preview the mobile app layout:")}</span>
                          <button
                            type="button"
                            className="btn btn-sm btn-subtle"
                            onClick={() => setAppPreviewDevice("phone")}
                          >
                            <Icon name="smartphone" size={13} />{t("iPhone 竖屏 (393×852)", "iPhone portrait (393×852)")}</button>
                          <button
                            type="button"
                            className="btn btn-sm btn-subtle"
                            onClick={() => setAppPreviewDevice("tablet")}
                          >
                            <Icon name="joystick" size={13} />{t("iPad 横屏 (1194×834)", "iPad landscape (1194×834)")}</button>
                          <a
                            className="btn btn-sm btn-ghost"
                            href={`${localPreviewOrigin}/?preview=phone`}
                            target="_blank"
                            rel="noopener noreferrer"
                          >
                            <Icon name="externalLink" size={13} />{t("新窗口", "New window")}</a>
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
                            <strong style={{ fontSize: 13 }}>{t("DeepSeek 单 Key（Agent + 语音识别 + 语音合成）", "DeepSeek shared key (agent, ASR, and TTS)")}</strong>
                            <span className="text-xs muted">
                              DeepSeek：{deepseekKeyReady ? t("已就绪", "Ready") : t("未配置", "Not configured")}
                              {omni?.configured ? fmt(" · 百炼：已配置 ({0})", " · Model Studio: configured ({0})", omni.api_key_masked ?? "") : ""}
                            </span>
                          </div>
                          <button
                            type="button"
                            className="btn btn-sm btn-subtle"
                            onClick={() => setSection("dsh")}
                          >{t("前往配置密钥 →", "Configure key →")}</button>
                        </div>
                        <div className="row between" style={{ gap: 10, flexWrap: "wrap" }}>
                          <div className="col-stack" style={{ gap: 3, minWidth: 0 }}>
                            <strong style={{ fontSize: 13 }}>{t("语音合成与音色", "Speech synthesis and voices")}</strong>
                            <span className="text-xs muted">{t("当前引擎：", "Current engine: ")}{TTS_PROVIDER_LABEL[activeTtsProvider]} · {activeProviderVoiceSummary}
                            </span>
                          </div>
                          <button
                            type="button"
                            className="btn btn-sm btn-subtle"
                            onClick={() => setSection("voice")}
                          >{t("前往配置语音引擎 →", "Configure speech engine →")}</button>
                        </div>
                      </div>
                    </>
                  )}

                  <div className="sheet-divider" />

                  <div className="field">
                    <span className="field-label">{t("驾驶面板操控模式", "Drive panel control layout")}</span>
                    <Segmented<DriveControlMode>
                      ariaLabel={t("驾驶操控模式", "Drive controls")}
                      value={mobilePrefs.driveControlMode}
                      onChange={(mode) => {
                        triggerHaptic("light");
                        setMobilePrefs({ driveControlMode: mode });
                      }}
                      options={[
                        { value: "auto", label: t("自动（触屏双摇杆）", "Automatic (dual sticks on touchscreens)") },
                        { value: "joystick", label: t("始终双摇杆", "Always show dual sticks") },
                        { value: "keyboard", label: t("始终 WASD 键帽", "Always show WASD keys") },
                      ]}
                    />
                    <span className="text-xs muted">{t("触屏或小屏默认双摇杆，驾驶面板右上角可随时切换。", "Touchscreens and small screens use dual sticks by default. Switch layouts at the top right of the drive panel.")}</span>
                  </div>

                  <div className="field">
                    <span className="field-label">{t("触屏布局", "Touch layout")}</span>
                    <div className="col-stack" style={{ gap: 10 }}>
                      <Toggle
                        on={mobilePrefs.show3dPip}
                        tone="accent"
                        label={t("叠加 3D 数字孪生小窗", "Overlay the 3D digital twin")}
                        title={t("以可折叠小窗叠加在主画面角落", "Show a collapsible 3D view in a corner of the main display")}
                        onToggle={() => {
                          const next = !mobilePrefs.show3dPip;
                          setMobilePrefs({ show3dPip: next });
                          triggerHaptic("light");
                        }}
                      />
                      <Toggle
                        on={mobilePrefs.autoLandscapeHud}
                        tone="accent"
                        label={t("手机横屏自动全屏驾驶", "Enter full-screen driving when the phone rotates to landscape")}
                        title={t("关闭时仅通过「全屏横屏」按钮手动进入", "When off, use the Full-screen landscape button to enter manually")}
                        onToggle={() => {
                          const next = !mobilePrefs.autoLandscapeHud;
                          setMobilePrefs({ autoLandscapeHud: next });
                          triggerHaptic("light");
                          notify(next ? t("已开启横屏自动全屏驾驶", "Automatic full-screen landscape driving enabled") : t("已关闭横屏自动全屏驾驶", "Automatic full-screen landscape driving disabled"));
                        }}
                      />
                      <Toggle
                        on={mobilePrefs.hapticsEnabled}
                        label={t("触觉震动反馈", "Haptic feedback")}
                        onToggle={() => setMobilePrefs({ hapticsEnabled: !mobilePrefs.hapticsEnabled })}
                      />
                      <Toggle
                        on={mobilePrefs.mobile3dPowerSaver}
                        label={t("移动端 3D 省电模式", "Mobile 3D power saving")}
                        onToggle={() => setMobilePrefs({ mobile3dPowerSaver: !mobilePrefs.mobile3dPowerSaver })}
                      />
                    </div>
                  </div>

                  {(onToggleTheme || onRoleChange || onToggleSafetyLock) && (
                    <>
                      <div className="sheet-divider" />
                      <div className="field">
                        <span className="field-label">{t("外观、角色与安全锁快捷控制", "Appearance, role, and safety lock")}</span>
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
                              {theme === "light" ? t("切换暗色模式", "Switch to dark mode") : t("切换亮色模式", "Switch to light mode")}
                            </button>
                          )}

                          {onRoleChange && (
                            <Segmented<UiRole>
                              compact
                              ariaLabel={t("权限主体", "Access role")}
                              value={role}
                              onChange={(r) => {
                                triggerHaptic("light");
                                onRoleChange(r);
                              }}
                              options={[
                                { value: "debug", label: t("调试模式", "Debug mode") },
                                { value: "guardian", label: t("监护模式", "Guardian mode") },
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
                              {safetyLocked ? t("安全锁：已开启（点击解锁）", "Safety lock on (click to unlock)") : t("安全锁：已解除（点击锁定）", "Safety lock off (click to lock)")}
                            </button>
                          )}
                        </div>
                      </div>
                    </>
                  )}

                  <div className="sheet-divider" />

                  <div className="field">
                    <span className="field-label">{t("关于 OhMyBeni 与运行环境", "About OhMyBeni and this runtime")}</span>
                    <div className="kv-matrix kv-responsive" style={{ gridTemplateColumns: "repeat(3, minmax(0, 1fr))" }}>
                      <div className="kv-cell">
                        <div className="kv-k">{t("版本 / 构建", "Version / build")}</div>
                        <div className="kv-v mono">
                          v{buildInfo.nativeAppVersion || buildInfo.version}
                          {buildInfo.gitSha ? ` (${buildInfo.gitSha})` : ""}
                        </div>
                      </div>
                      <div className="kv-cell">
                        <div className="kv-k">{t("构建时间", "Build time")}</div>
                        <div className="kv-v mono">{buildInfo.buildTime || t("开发态", "Development")}</div>
                      </div>
                      <div className="kv-cell">
                        <div className="kv-k">{t("运行宿主", "Runtime")}</div>
                        <div className="kv-v">
                          {runtimePlatform === "ios"
                            ? t("iOS 原生 App", "Native iOS app")
                            : runtimePlatform === "macos"
                              ? t("macOS 原生 App", "Native macOS app")
                              : runtimePlatform === "android"
                                ? t("Android 原生 App", "Native Android app")
                                : t("Web 浏览器", "Web browser")}
                        </div>
                      </div>
                    </div>

                    <div className="mobile-cap-grid">
                      {(
                        [
                          ["hardwareVideoDecoder", t("硬件 H.265 解码", "Hardware H.265 decoding")],
                          ["nativeAudioCapture", t("原生 16kHz AEC 采音", "Native 16 kHz microphone with AEC")],
                          ["systemTts", t("系统离线 TTS", "Offline system TTS")],
                          ["systemAsr", t("系统离线 ASR", "Offline system ASR")],
                          ["embeddedDsh", t("App 内嵌本机 DSH", "Embedded local DSH")],
                          ["remoteTunnel", t("远端 Agent 隧道", "Remote agent tunnel")],
                          ["localRos2", t("ROS 2 DDS 原生桥接", "Native ROS 2 DDS bridge")],
                        ] as const
                      ).map(([key, label]) => {
                        const ready = nativeCaps[key];
                        return (
                          <div key={key} className={`mobile-cap-chip ${ready ? "ready" : ""}`}>
                            <StatusDot tone={ready ? "ok" : "neutral"} />
                            <span>{label}</span>
                            <span className="text-xs muted">{ready ? t("原生就绪", "Native support ready") : t("Web 态", "Web mode")}</span>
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
                <span className="text-xs muted">{t("修改后点击右侧保存生效", "Save changes to apply them")}</span>
                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={omniBusy || readOnly || demoMode}
                  onClick={() => void handleSaveWakeSettings()}
                >
                  {omniBusy ? t("保存中…", "Saving…") : t("保存免提设置", "Save hands-free settings")}
                </button>
              </footer>
            )}

            {section === "ros2" && (
              <footer className="modal-foot">
                <span className="text-xs muted">{t("保存后会持久化到 secrets/ros2_config.json；若桥接运行中将自动热重启生效", "Settings are saved to secrets/ros2_config.json. An active bridge restarts automatically.")}</span>
                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={ros2Busy || readOnly || demoMode}
                  onClick={() => void handleRos2Save()}
                >
                  {ros2Busy ? t("保存中…", "Saving…") : t("保存 ROS 2 配置", "Save ROS 2 settings")}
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
                    >{t("断开连接", "Disconnect")}</button>
                  )}
                  <button
                    type="button"
                    className="btn btn-sm btn-subtle"
                    disabled={saving || readOnly}
                    onClick={() => void handleSave(false)}
                  >{t("仅保存", "Save only")}</button>
                </div>

                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={saving || readOnly}
                  onClick={() => void handleSave(true)}
                >
                  <Icon name="plug" size={15} />
                  {saving ? t("正在校验并连接…", "Validating and connecting…") : t("保存并立即连接真机", "Save and connect to robot")}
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
          aria-label={t("OhMyBeni App 端仿真预览", "OhMyBeni mobile app preview")}
          onClick={() => setAppPreviewDevice(null)}
        >
          <div className="app-sim-dialog" onClick={(e) => e.stopPropagation()}>
            <header className="app-sim-head">
              <div className="row" style={{ gap: 10 }}>
                <Icon name="smartphone" size={16} />
                <strong style={{ fontSize: 14 }}>{t("OhMyBeni App 端交互仿真预览", "Interactive OhMyBeni mobile app preview")}</strong>
                <Segmented<"phone" | "tablet">
                  compact
                  ariaLabel={t("切换仿真设备", "Switch simulated device")}
                  value={appPreviewDevice}
                  onChange={setAppPreviewDevice}
                  options={[
                    { value: "phone", label: t("iPhone 竖屏 (393×852)", "iPhone portrait (393×852)") },
                    { value: "tablet", label: t("iPad 横屏 (1194×834)", "iPad landscape (1194×834)") },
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
                  <Icon name="close" size={14} />{t("关闭仿真", "Close preview")}</button>
              </div>
            </header>

            <div className="app-sim-stage">
              <div className={`app-sim-bezel is-${appPreviewDevice}`}>
                <iframe
                  key={appPreviewDevice}
                  title={fmt("OhMyBeni {0} 仿真", "OhMyBeni {0} simulation", appPreviewDevice === "phone" ? "iPhone" : "iPad")}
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
