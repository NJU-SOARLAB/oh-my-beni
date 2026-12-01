import React, { useEffect, useMemo, useState } from "react";
import {
  apiRequest,
  enrollWakeSample,
  getDaemonBaseUrl,
  type CredentialsSettingsData,
  type DshStatusSnapshot,
  type OmniPublicStatus,
  type AecTelemetry,
  type OmniVoiceOption,
  type Ros2StatusSnapshot,
  type SaveCredentialsResponse,
  type UiRole,
  type VoiceArchitecture,
  type WakeMode,
  type WorkerReasoningEffort,
} from "../api";
import {
  extractAcousticFrames,
  loadWakeTemplates,
  recordWakeSamplePcm16k,
  saveWakeTemplates,
  type WakeAcousticTemplate,
} from "../hooks/wakeAcoustic";
import { Icon, Segmented, StatusDot, Toggle, type IconName } from "./ui";

export type SettingsSection = "voice" | "brain" | "timbre" | "wake" | "robot" | "dsh" | "ros2";
type ResolvedSection = "brain" | "timbre" | "wake" | "robot" | "dsh" | "ros2";

function normalizeSection(s?: SettingsSection): ResolvedSection {
  if (!s || s === "voice") return "brain";
  return s;
}

interface SettingsModalProps {
  open: boolean;
  initialSection?: SettingsSection;
  aecTelemetry: AecTelemetry | null;
  role: UiRole;
  demoMode: boolean;
  omni: OmniPublicStatus | null;
  onOmniChange: (next: OmniPublicStatus) => void;
  dshStatus: DshStatusSnapshot | null;
  onDshStatusChange: (next: DshStatusSnapshot) => void;
  ros2Status: Ros2StatusSnapshot | null;
  onRos2StatusChange: (next: Ros2StatusSnapshot) => void;
  onConnectDaemon: (url: string) => void;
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

const VOICE_ARCH_CARDS: Array<{
  id: VoiceArchitecture;
  title: string;
  badge: string;
  desc: string;
}> = [
  {
    id: "layered",
    title: "分层双脑",
    badge: "推荐",
    desc: "Realtime 语音前台秒回聊天，动作/视觉/查时间立刻派发 DeepSeek 后台执行并播报结果。",
  },
  {
    id: "asr_worker_tts",
    title: "SOTA 管线直连",
    badge: "最稳",
    desc: "Qwen3 ASR (~300ms) 直连 DeepSeek-V4.1-Flash 执行，结果经 Qwen-Audio-3.1-TTS 播报。",
  },
  {
    id: "omni_direct",
    title: "单模型端到端",
    badge: "直连",
    desc: "Qwen Realtime 单模型直接听原声、调工具并流式发声，可切 3.1 Realtime 或 3.8 Omni。",
  },
];

const REALTIME_MODELS: Array<{ id: string; label: string }> = [
  { id: "qwen-audio-3.1-realtime-flash", label: "Qwen-Audio-3.1-Realtime-Flash（3.1 音色）" },
  { id: "qwen3.8-omni-flash-realtime", label: "Qwen3.8-Omni-Flash-Realtime（全模态音色）" },
];

const WORKER_MODELS: Array<{ value: string; label: string }> = [
  { value: "deepseek-official::deepseek-flash", label: "DeepSeek-V4.1-Flash（Official）" },
  { value: "deepseek-account::deepseek-flash", label: "DeepSeek-V4.1-Flash（Account）" },
  { value: "deepseek-official::deepseek-v4-pro", label: "DeepSeek-V4-Pro（深度规划）" },
];

const REASONING_EFFORT_OPTIONS: Array<{ id: WorkerReasoningEffort; label: string }> = [
  { id: "off", label: "关闭思考（最快响应）" },
  { id: "low", label: "低（轻量思考）" },
  { id: "high", label: "高（深度推理）" },
  { id: "max", label: "最高（极限思考）" },
];

export const SettingsModal: React.FC<SettingsModalProps> = ({
  open,
  initialSection = "robot",
  role,
  demoMode,
  omni: omniProp,
  aecTelemetry,
  onOmniChange,
  dshStatus,
  onDshStatusChange,
  ros2Status,
  onRos2StatusChange,
  onConnectDaemon,
  onClose,
  notify,
}) => {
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
  const [auditioningVoice, setAuditioningVoice] = useState<string | null>(null);
  const [voiceFilter, setVoiceFilter] = useState<VoiceFilter>("all");
  const [voiceSearch, setVoiceSearch] = useState("");
  const [customVoice, setCustomVoice] = useState("");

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
  const [enableStereo, setEnableStereo] = useState(false);
  const [zigzagStatus, setZigzagStatus] = useState(true);
  const [suppressEgo, setSuppressEgo] = useState(true);
  const [egoBusy, setEgoBusy] = useState(false);
  const [rawJson, setRawJson] = useState("");
  const [feedback, setFeedback] = useState<{ tone: "ok" | "warn" | "danger"; title: string; detail: string } | null>(
    null,
  );

  const syncWakeDrafts = (d: OmniPublicStatus) => {
    setWakeModeDraft(d.wake_mode ?? "wake_word");
    setWakeWordsDraft(
      (d.wake_words ?? ["Beni", "班尼", "Hey Beni", "Hi Beni", "本尼"]).join(", "),
    );
    setAwakeSecsDraft(String(d.awake_window_secs ?? 15));
    setWakeReplyDraft(d.wake_reply_text ?? "");
    setVadThresholdDraft(d.vad_threshold ?? 0.012);
    setVadSilenceDraft(d.vad_silence_ms ?? 500);
    setBarge(d.barge_in_mode ?? "on");
    setMuteWhileSpeakingDraft(d.mute_while_speaking ?? true);
    setSpeakerVolumeDraft(d.speaker_volume ?? 100);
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
    setSection(normalizeSection(initialSection));
    setWakeTemplates(loadWakeTemplates());
    setDaemonUrl(getDaemonBaseUrl() || "http://127.0.0.1:8765");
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

  const voiceArch: VoiceArchitecture = omni?.voice_architecture ?? "layered";
  const realtimeModel = omni?.model ?? "qwen-audio-3.1-realtime-flash";
  const usingAudio31Voice = voiceArch === "asr_worker_tts" || realtimeModel.includes("3.1");
  const allVoices = usingAudio31Voice
    ? omni?.tts_voices && omni.tts_voices.length > 0
      ? omni.tts_voices
      : omni?.voices ?? []
    : omni?.voices ?? [];
  const activeVoiceId = usingAudio31Voice
    ? omni?.tts_voice || "longanwen_v3.1"
    : omni?.voice || "Serena";

  const voiceCounts = useMemo(() => {
    let plainFemale = 0;
    let plainMale = 0;
    let dialect = 0;
    let foreignChar = 0;
    for (const v of allVoices) {
      if (v.category === "plain" && v.gender === "female") plainFemale++;
      else if (v.category === "plain" && v.gender === "male") plainMale++;
      else if (v.category === "dialect") dialect++;
      else foreignChar++;
    }
    return {
      all: allVoices.length,
      plain_female: plainFemale,
      plain_male: plainMale,
      dialect,
      foreign_char: foreignChar,
    };
  }, [allVoices]);

  const filteredVoices = useMemo(() => {
    const q = voiceSearch.trim().toLowerCase();
    return allVoices.filter((v) => {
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
  }, [allVoices, voiceFilter, voiceSearch]);

  const activeVoiceInfo = useMemo(
    () => allVoices.find((v) => v.id === activeVoiceId) ?? null,
    [allVoices, activeVoiceId],
  );

  useEffect(() => {
    setVoiceFilter("all");
  }, [usingAudio31Voice]);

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
      } else if (connectNow && res.connect_error) {
        setFeedback({
          tone: "warn",
          title: res.saved ? "凭据已保存生效，但连接真机失败" : "连接未成功",
          detail: res.connect_error,
        });
        notify(`凭据已保存，但建连失败：${res.connect_error}`);
      } else {
        const msg = `配置已安全保存至 ${res.data.credentials_path}（权限 0600）`;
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
      voice_architecture?: VoiceArchitecture;
      model?: string;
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
      if (successMsg) {
        notify(successMsg);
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
        notify(`Qwen 3.1 音色已切换为 ${picked ? `${picked.name} (${picked.id})` : patch.tts_voice}`);
      } else if (patch.voice) {
        const picked = res.data.voices.find((v) => v.id === patch.voice);
        notify(`Omni 音色已切换为 ${picked ? `${picked.name} (${picked.id})` : patch.voice}`);
      } else if (patch.speak_to_beni !== undefined) {
        notify(`实时语音直出 Beni 扬声器已${res.data.speak_to_beni ? "开启" : "关闭"}`);
      } else if (patch.speaker_volume !== undefined) {
        notify(
          res.data.speaker_volume === 0
            ? "Beni 扬声器已静音 (0%)"
            : `Beni 扬声器音量已调至 ${res.data.speaker_volume}%`,
        );
      } else {
        notify("语音与免提唤醒设置已保存");
      }
    } catch (e) {
      notify(`更新实时语音配置失败: ${(e as Error).message}`);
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

  const handleOmniAudition = async (voiceOverride?: string) => {
    const targetVoice = voiceOverride || activeVoiceId;
    const info = allVoices.find((v) => v.id === targetVoice);
    setAuditioningVoice(targetVoice);
    try {
      await apiRequest("/api/omni/audition", {
        method: "POST",
        role,
        body: {
          voice: targetVoice,
          text: info
            ? `你好呀，我是${info.name}，现在正在通过班尼的扬声器试听音色！`
            : "你好呀，现在正在通过班尼的扬声器试听音色！",
        },
      });
      notify(`已在 Beni 扬声器试听 ${info ? `${info.name} (${targetVoice})` : targetVoice}`);
    } catch (e) {
      notify(`试听失败: ${(e as Error).message}`);
    } finally {
      setAuditioningVoice(null);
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
    REASONING_EFFORT_OPTIONS.find((e) => e.id === (omni?.worker_reasoning_effort ?? "off")) ??
    REASONING_EFFORT_OPTIONS[0];

  const navGroups: Array<{
    group: string;
    items: Array<{ id: ResolvedSection; icon: IconName; label: string; meta: string }>;
  }> = [
    {
      group: "语音与大脑",
      items: [
        {
          id: "brain",
          icon: "cpu",
          label: "大脑与模型",
          meta: activeArchMeta.title,
        },
        {
          id: "timbre",
          icon: "volume",
          label: "音色与音量",
          meta: `${activeVoiceInfo ? activeVoiceInfo.name : activeVoiceId} · ${speakerVolumeDraft}%`,
        },
        {
          id: "wake",
          icon: "mic",
          label: "免提与唤醒",
          meta:
            wakeModeDraft === "continuous"
              ? "全免提"
              : wakeModeDraft === "manual"
                ? "手动按键"
                : "唤醒词触发",
        },
      ],
    },
    {
      group: "连接与运行",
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
          label: "Agent / DSH",
          meta: dshStatus?.state === "running" ? "运行中" : dshStatus?.state ?? "未启动",
        },
        {
          id: "ros2",
          icon: "network",
          label: "ROS 2 桥接",
          meta:
            ros2Status?.state === "running"
              ? `运行中 · D${ros2Status.config.domain_id}`
              : `未启动 · D${ros2Status?.config.domain_id ?? 0}`,
        },
      ],
    },
  ];

  const paneTitle: Record<ResolvedSection, { title: string; subtitle: string }> = {
    brain: {
      title: "大脑与模型",
      subtitle: "热切换语音架构、前台实时模型、后台执行大脑与思考强度，无需重启。",
    },
    timbre: {
      title: "音色与音量",
      subtitle: "调节 Beni 机身扬声器音量，并切换或试听当前架构对应的官方音色库。",
    },
    wake: {
      title: "免提与唤醒",
      subtitle: "配置唤醒词、个人声学模板、麦克风收音灵敏度与防回声策略。",
    },
    robot: {
      title: "机器人与守护",
      subtitle: "配置 MONDO Beni 局域网配对凭据、连接地址与传输协议选项。",
    },
    dsh: {
      title: "Agent / DSH",
      subtitle: "管理本机托管的 DeepSeek Harness 服务、UDS 桥接与运行日志。",
    },
    ros2: {
      title: "ROS 2 DDS 桥接",
      subtitle: "纯 Rust RTPS/DDS 原生桥接：对外发布全量传感器/图像/里程计/TF/诊断，并接收全部标准运动与交互指令。",
    },
  };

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
            {readOnly && <span className="settings-ro-pill">监护只读</span>}
          </div>
          <button
            type="button"
            className="btn btn-sm btn-ghost btn-icon"
            onClick={onClose}
            aria-label="关闭设置"
          >
            <Icon name="close" size={16} />
          </button>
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

              {section === "brain" ? (
                <>
                  <div className="field" style={{ gap: 10 }}>
                    <span className="field-label">语音大脑架构</span>
                    <div className="arch-grid" role="radiogroup" aria-label="语音大脑架构">
                      {VOICE_ARCH_CARDS.map((card) => {
                        const selected = voiceArch === card.id;
                        return (
                          <button
                            key={card.id}
                            type="button"
                            role="radio"
                            aria-checked={selected}
                            disabled={omniBusy || readOnly || demoMode || !omni?.configured}
                            className={`arch-card ${selected ? "selected" : ""}`}
                            onClick={() => {
                              if (!selected) void handleOmniPatch({ voice_architecture: card.id });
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

                  <div className="sheet-divider" />

                  <div className="field" style={{ gap: 12 }}>
                    <span className="field-label">模型与推理配置</span>
                    <div className={`arch-model-row ${voiceArch === "layered" ? "cols-3" : ""}`}>
                      {voiceArch !== "asr_worker_tts" && (
                        <label className="arch-model-cell">
                          <span className="field-label">
                            {voiceArch === "layered" ? "前台实时语音模型" : "端到端实时模型"}
                          </span>
                          <select
                            disabled={omniBusy || readOnly || demoMode || !omni?.configured}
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
                            disabled={omniBusy || readOnly || demoMode || !omni?.configured}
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
                            disabled={omniBusy || readOnly || demoMode || !omni?.configured}
                            value={omni?.worker_reasoning_effort ?? "off"}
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
                  </div>

                  <div className="sheet-divider" />

                  <div className="settings-summary-strip">
                    <div className="settings-summary-main">
                      <div className="row" style={{ gap: 7 }}>
                        <StatusDot tone={omni?.configured ? "ok" : "warn"} />
                        <strong>当前生效链路</strong>
                        <span className="text-xs muted">
                          {omni?.configured && omni.api_key_masked
                            ? `百炼密钥 ${omni.api_key_masked}`
                            : "未配置百炼密钥"}
                        </span>
                      </div>
                      <div className="text-sm muted mono" style={{ lineHeight: 1.55 }}>
                        {voiceArch === "layered"
                          ? `前台 ${realtimeModel} → 后台 ${omni?.worker_model ?? "deepseek-flash"} (${activeEffortMeta.id}) → TTS ${omni?.tts_model ?? "qwen-audio-3.1-tts-flash"}`
                          : voiceArch === "asr_worker_tts"
                            ? `qwen3-asr-flash-realtime → ${omni?.worker_model ?? "deepseek-flash"} (${activeEffortMeta.id}) → ${omni?.tts_model ?? "qwen-audio-3.1-tts-flash"}`
                            : `端到端 ${realtimeModel}（直听直说与工具调用）`}
                      </div>
                    </div>
                    <button
                      type="button"
                      className="btn btn-sm btn-subtle"
                      onClick={() => setSection("timbre")}
                    >
                      调整音色与音量
                    </button>
                  </div>
                </>
              ) : section === "timbre" ? (
                <>
                  {/* Current voice + speaker output toggle + single audition CTA */}
                  <div className="voice-hero">
                    <div className="voice-hero-meta">
                      <div className="row" style={{ gap: 8 }}>
                        <StatusDot tone={omni?.configured ? "ok" : "warn"} />
                        <strong>
                          {activeVoiceInfo
                            ? `${activeVoiceInfo.name} (${activeVoiceInfo.id})`
                            : activeVoiceId}
                        </strong>
                        {activeVoiceInfo && (
                          <span className="text-xs muted">
                            {activeVoiceInfo.gender === "female" ? "女声" : "男声"} ·{" "}
                            {usingAudio31Voice ? "Qwen 3.1" : "Qwen 3.8 Omni"}
                          </span>
                        )}
                      </div>
                      <div className="text-sm muted">
                        {activeVoiceInfo ? activeVoiceInfo.style : "自定义音色"}
                      </div>
                    </div>
                    <div className="row" style={{ gap: 10 }}>
                      <Toggle
                        on={Boolean(omni?.speak_to_beni ?? true)}
                        disabled={omniBusy || readOnly || demoMode || !omni?.configured}
                        label="直出扬声器"
                        onToggle={() =>
                          void handleOmniPatch({ speak_to_beni: !(omni?.speak_to_beni ?? true) })
                        }
                      />
                      <button
                        type="button"
                        className="btn btn-sm btn-primary"
                        disabled={Boolean(auditioningVoice) || demoMode || !omni?.configured}
                        onClick={() => void handleOmniAudition()}
                      >
                        <Icon name="volume" size={14} />
                        {auditioningVoice === activeVoiceId ? "播报中…" : "试听当前"}
                      </button>
                    </div>
                  </div>

                  {/* Speaker output volume row (0%–150%, live mid-sentence Opus gain + soft limiter) */}
                  <div className="volume-row">
                    <div className="row between" style={{ gap: 8 }}>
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
                      <div className="row" style={{ gap: 5 }}>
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

                  <div className="sheet-divider" />

                  {/* Voice catalog picker */}
                  <div className="field" style={{ gap: 10 }}>
                    <div className="row between" style={{ gap: 10 }}>
                      <span className="field-label">
                        {usingAudio31Voice ? "Qwen 3.1 音色库" : "Qwen3.8 Omni 音色库"}（{allVoices.length}{" "}
                        种）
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

                    <div className="voice-grid voice-grid-tall">
                      {filteredVoices.length === 0 ? (
                        <div
                          className="text-sm muted"
                          style={{ gridColumn: "1 / -1", padding: "24px 0", textAlign: "center" }}
                        >
                          未找到匹配的音色，可清空搜索词或在下方手动输入音色 ID。
                        </div>
                      ) : (
                        filteredVoices.map((v) => {
                          const selected = activeVoiceId === v.id;
                          const playing = auditioningVoice === v.id;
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
                                if (omniBusy || readOnly || demoMode || !omni?.configured || selected) return;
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
                                  disabled={Boolean(auditioningVoice) || demoMode || !omni?.configured}
                                  title={`试听 ${v.name} (${v.id})`}
                                  aria-label={`试听 ${v.name}`}
                                  onClick={(e) => {
                                    e.stopPropagation();
                                    void handleOmniAudition(v.id);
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
                        disabled={omniBusy || readOnly || demoMode || !omni?.configured}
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
                        disabled={
                          omniBusy || readOnly || demoMode || !omni?.configured || !customVoice.trim()
                        }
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
              ) : section === "wake" ? (
                <>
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

                  {/* Personal wake-word acoustic enrollment */}
                  <div className="enroll-box">
                    <div className="row between" style={{ gap: 10 }}>
                      <div style={{ minWidth: 0 }}>
                        <div className="enroll-title">
                          录制我的唤醒词（声学秒唤醒 + 灵敏度校准）
                          <span className="text-xs muted mono">{wakeTemplates.length}/6 样本</span>
                        </div>
                        <div className="text-sm muted">
                          按平时语速念一遍「Hey Beni / Hi Beni / 班尼」，录制 2～3 遍可大幅提升本地秒唤醒与
                          ASR 命中率。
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

                  <div className="form-grid-2">
                    <div className="field">
                      <span className="field-label">唤醒词（逗号分隔，支持同音别名）</span>
                      <input
                        type="text"
                        disabled={readOnly || demoMode}
                        value={wakeWordsDraft}
                        onChange={(e) => setWakeWordsDraft(e.target.value)}
                        placeholder="Beni, 班尼, Hey Beni, Hi Beni"
                      />
                    </div>
                    <div className="field">
                      <span className="field-label">唤醒后连续对话窗口（秒）</span>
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
                    <span className="field-label">
                      仅喊唤醒词时的应答语（留空只播提示音，或填极短词如「在」）
                    </span>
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

                  <div className="row between">
                    <span
                      className="text-sm muted mono"
                      style={{ overflow: "hidden", textOverflow: "ellipsis" }}
                    >
                      UDS: {dshStatus?.uds_path ?? "/tmp/ohmybeni-$USER/beni.sock"}
                    </span>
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
                  </div>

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
                    <div className="row between">
                      <span className="field-label">DSH 运行日志（launch token 已自动脱敏）</span>
                      <span className="text-sm muted mono">{dshStatus?.dsh_bin ?? "未检测到本机 dsh"}</span>
                    </div>
                    <pre className="dsh-logs">
                      {(dshStatus?.recent_logs ?? []).length > 0
                        ? dshStatus!.recent_logs.join("\n")
                        : "暂无日志输出。"}
                    </pre>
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
                    <div className="row between">
                      <span className="field-label">终端快速互通命令（ROS 2 Humble / Jazzy）</span>
                      <span className="text-sm muted mono">
                        {ros2Status?.config_path ?? "secrets/ros2_config.json"}
                      </span>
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
              ) : (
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

                  <div className="row between">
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
                      <span className="hw-item text-sm muted">
                        <StatusDot tone={meta.has_private_key ? "ok" : "warn"} />
                        <span className="mono">{meta.credentials_path}</span>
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

                      <div className="form-grid-2">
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
                      <div className="form-grid-2">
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
                      label="SDK 压制板载生物性（建连切手动 + 中位保活 + 防回落宠物模式）"
                      title="开启后建连自动切相机手动模式 (mission=1, sub_mode=0)、启用 50 Hz 中位摇杆保活并在固件自主切回宠物模式时自动压回；关闭后立即停发空闲中位保活，恢复 Beni 原生自主行为"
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
                                ? "已开启 SDK 生物性压制（相机手动 + 中位 50 Hz 保活）"
                                : "已关闭 SDK 生物性压制（恢复 Beni 原生自主待机行为）",
                            ),
                          )
                          .catch((e) => {
                            setSuppressEgo(!next);
                            notify(`切换生物性压制失败: ${(e as Error).message}`);
                          })
                          .finally(() => setEgoBusy(false));
                      }}
                    />
                  </div>

                  <div className="row between">
                    <Toggle
                      on={enableStereo}
                      disabled={readOnly}
                      label="启用双目第二视频轨 (stereo)"
                      title="默认关闭以匹配单路主摄标准建连；需要双目拼接时开启"
                      onToggle={() => setEnableStereo((v) => !v)}
                    />
                    <Toggle
                      on={zigzagStatus}
                      disabled={readOnly}
                      label="robot/status zigzag 编码"
                      onToggle={() => setZigzagStatus((v) => !v)}
                    />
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
              )}
            </div>

            {section === "wake" && (
              <footer className="modal-foot">
                <span className="text-xs muted">修改唤醒词、VAD 灵敏度或应答语后点击右侧保存生效</span>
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
                <div className="row">
                  <button
                    type="button"
                    className="btn btn-sm btn-ghost"
                    disabled={saving}
                    onClick={() => void switchToMock()}
                  >
                    切回 M2 仿真
                  </button>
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
    </div>
  );
};
