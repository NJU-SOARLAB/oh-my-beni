import { t } from "./i18n";
import type { OmniPublicStatus } from "./api";

/**
 * One-key "base provider" presets used by the onboarding wizard. Each preset points the agent
 * brain (DSH worker) at DeepSeek-V4.1-Flash on that provider and picks a matching voice stack.
 *
 * `workerProvider` must match the DSH route names in
 * `packages/dsh-mobile-runtime/src/mobile-dsh-boot.mjs` (`brainProxyRoutes`) and the daemon's
 * `brain_upstream` (crates/beni-daemon/src/omni_realtime.rs).
 */
export type BaseProviderId = "deepseek" | "bailian" | "bailian-token-plan" | "openrouter";

export interface BaseProvider {
  id: BaseProviderId;
  title: string;
  badge?: string;
  desc: string;
  keyLabel: string;
  keyPlaceholder: string;
  keyUrl: string;
  keyUrlLabel: string;
  workerProvider: string;
  workerModel: string;
}

const BAILIAN_WS_URL = "wss://dashscope.aliyuncs.com/api-ws/v1/realtime";
const TOKEN_PLAN_WS_URL = "wss://token-plan.cn-beijing.maas.aliyuncs.com/api-ws/v1/realtime";

export const BASE_PROVIDERS: BaseProvider[] = [
  {
    id: "bailian-token-plan",
    title: t("阿里云百炼 Token Plan", "Alibaba Cloud Model Studio Token Plan"),
    badge: t("推荐", "Recommended"),
    desc: t("一份订阅全包：DeepSeek-V4.1-Flash 大脑，加上千问语音识别与合成，按月额度不怕超支。", "One subscription covers DeepSeek-V4.1-Flash and Qwen speech recognition and synthesis, with a monthly quota."),
    keyLabel: t("Token Plan 专属 API Key", "Token Plan API key"),
    keyPlaceholder: "sk-sp-…",
    keyUrl: "https://help.aliyun.com/zh/model-studio/token-plan-personal-overview",
    keyUrlLabel: t("Token Plan 说明页", "Token Plan details"),
    workerProvider: "bailian",
    workerModel: "deepseek-v4.1-flash",
  },
  {
    id: "bailian",
    title: t("阿里云百炼", "Alibaba Cloud Model Studio"),
    desc: t("标准 API Key，按量计费。大脑用百炼上的 DeepSeek-V4.1-Flash，语音用百炼实时识别与合成。", "Pay as you go with a standard API key. Model Studio provides DeepSeek-V4.1-Flash and realtime speech recognition and synthesis."),
    keyLabel: t("阿里云百炼 API Key", "Model Studio API key"),
    keyPlaceholder: "sk-…",
    keyUrl: "https://bailian.console.aliyun.com/?tab=model#/api-key",
    keyUrlLabel: t("阿里云百炼控制台", "Alibaba Cloud Model Studio console"),
    workerProvider: "bailian",
    workerModel: "deepseek-v4.1-flash",
  },
  {
    id: "deepseek",
    title: t("DeepSeek 官方", "DeepSeek official"),
    desc: t("思考大脑和语音都走 DeepSeek 官方接口，一个密钥全部搞定。", "One DeepSeek API key covers reasoning and speech."),
    keyLabel: "DeepSeek API Key",
    keyPlaceholder: "sk-…",
    keyUrl: "https://platform.deepseek.com/api_keys",
    keyUrlLabel: "platform.deepseek.com",
    workerProvider: "deepseek-official",
    workerModel: "deepseek-flash",
  },
  {
    id: "openrouter",
    title: "OpenRouter",
    desc: t("思考大脑和语音都走 OpenRouter，适合已经在用 OpenRouter 的账号。", "Use your OpenRouter account for both reasoning and speech."),
    keyLabel: "OpenRouter API Key",
    keyPlaceholder: "sk-or-…",
    keyUrl: "https://openrouter.ai/keys",
    keyUrlLabel: "openrouter.ai/keys",
    workerProvider: "openrouter",
    workerModel: "deepseek/deepseek-v4.1-flash",
  },
];

export function getBaseProvider(id: BaseProviderId): BaseProvider {
  return BASE_PROVIDERS.find((p) => p.id === id) ?? BASE_PROVIDERS[0];
}

/** Name the selected worker route, including the separate account sign-in. */
export function currentBaseProvider(omni: OmniPublicStatus | null): BaseProviderId | "chatgpt" | null {
  if (omni?.worker_provider === "bailian") return omni.bailian_token_plan ? "bailian-token-plan" : "bailian";
  if (omni?.worker_provider === "openrouter") return "openrouter";
  if (omni?.worker_provider === "openai") return "chatgpt";
  if (omni?.worker_provider === "deepseek-official" || omni?.worker_provider === "deepseek-account") return "deepseek";
  return null;
}

export function isBaseProviderKeyReady(
  id: BaseProviderId,
  omni: OmniPublicStatus | null,
  nativeDeepSeekSaved = false,
): boolean {
  if (id === "deepseek") return Boolean(omni?.deepseek_key_configured || nativeDeepSeekSaved);
  // Standard Bailian and Token Plan share one key slot but need different key types, so a stored
  // key only counts for the flavor it was saved as.
  if (id === "bailian") return Boolean(omni?.configured && !omni.bailian_token_plan);
  if (id === "bailian-token-plan") return Boolean(omni?.configured && omni.bailian_token_plan);
  return Boolean(omni?.openrouter_configured);
}

/**
 * Build the single `/api/omni/config` patch that applies a preset: brain route + model, the
 * matching voice (ASR/TTS) stack and a gatekeeper backend that works with the keys on hand.
 * `apiKey` may be empty when the provider's key is already stored.
 */
export function buildBaseProviderPatch(
  id: BaseProviderId,
  apiKey: string,
  opts: { hasDeepSeekKey: boolean },
): Record<string, unknown> {
  const p = getBaseProvider(id);
  const key = apiKey.trim();
  const patch: Record<string, unknown> = {
    voice_architecture: "asr_worker_tts",
    worker_provider: p.workerProvider,
    worker_model: p.workerModel,
    worker_reasoning_effort: "low",
  };
  // The DeepSeek-backed gatekeeper needs a DeepSeek key; without one fall back to what the chosen
  // provider can serve so every utterance does not start with a failed judge call.
  const gatekeeperWithoutDeepSeek = (fallback: string) => (opts.hasDeepSeekKey ? "deepseek" : fallback);

  if (id === "deepseek") {
    if (key) patch.deepseek_api_key = key;
    patch.tts_provider = "deepseek";
    patch.asr_provider = "deepseek";
    patch.gatekeeper_backend = "deepseek";
  } else if (id === "bailian" || id === "bailian-token-plan") {
    // Token Plan is a Bailian account on its own host with its own model names; the daemon tells
    // the two apart by `ws_base_url` and derives the chat / ASR / TTS endpoints from it.
    const tokenPlan = id === "bailian-token-plan";
    if (key) patch.api_key = key;
    patch.ws_base_url = tokenPlan ? TOKEN_PLAN_WS_URL : BAILIAN_WS_URL;
    patch.model = tokenPlan ? "qwen-audio-3.0-realtime-plus" : "qwen-audio-3.1-realtime-flash";
    patch.tts_model = tokenPlan ? "qwen-audio-3.0-tts-plus" : "qwen-audio-3.1-tts-flash";
    // Voice ids are model-specific: 3.0-plus only ships `longanlingxin` / `longanlufeng`.
    // Empty resets 3.1 to the daemon’s language-specific default.
    patch.tts_voice = tokenPlan ? "longanlingxin" : "";
    patch.asr_bailian_mode = "realtime_stream";
    patch.tts_provider = "bailian";
    patch.asr_provider = "bailian";
    patch.gatekeeper_backend = gatekeeperWithoutDeepSeek("deterministic_only");
  } else {
    if (key) patch.openrouter_api_key = key;
    patch.tts_provider = "openrouter";
    patch.asr_provider = "openrouter";
    patch.gatekeeper_backend = gatekeeperWithoutDeepSeek("gemini_audio");
  }
  return patch;
}
