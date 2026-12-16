import {
  apiRequest,
  dshConsoleRequest,
  type DshConsoleModel,
  type DshConsoleOptions,
  type OmniPublicStatus,
  type UiRole,
  type WorkerReasoningEffort,
} from "./api";
import { t } from "./i18n";

interface ModelContext {
  role: UiRole;
  demoMode: boolean;
  omni: OmniPublicStatus | null;
}

const workerProviders = new Set(["deepseek-official", "deepseek-account", "openai", "bailian", "openrouter"]);
const workerEfforts: readonly string[] = ["off", "low", "high", "max"];

// Voice turns reapply the saved worker route to the active DSH session. Change
// provider, model and effort in one operation, including on effort-only edits.
export async function selectAgentModel(
  target: DshConsoleModel,
  context: ModelContext,
  effort?: string,
): Promise<{ options: DshConsoleOptions; config?: OmniPublicStatus }> {
  const { provider, id: model, efforts, defaultEffort } = target;
  const { role, demoMode } = context;
  // Older bridges only report the provider. Use local filtering unless
  // the bridge explicitly identifies an independent OpenAI route.
  const chatgpt = provider === "openai" && target.chatgpt !== false;
  let config: OmniPublicStatus | undefined;
  let reasoningEffort = effort;
  const canSave = role === "debug" && !demoMode && workerProviders.has(provider);
  const omni =
    context.omni ??
    (canSave ? (await apiRequest<{ data: OmniPublicStatus }>("/api/omni/config", { role })).data : null);

  // DSH can offer extra effort levels (e.g. xhigh) only for the text session.
  if (
    canSave &&
    omni &&
    (omni.voice_architecture === "asr_worker_tts" || omni.voice_architecture === "layered") &&
    (!effort || workerEfforts.includes(effort))
  ) {
    reasoningEffort =
      effort ??
      [omni.worker_reasoning_effort, "low", defaultEffort, ...workerEfforts].find(
        (id): id is WorkerReasoningEffort =>
          !!id && workerEfforts.includes(id) && efforts.some((e) => e.id === id),
      );
    const result = await apiRequest<{ data: OmniPublicStatus }>("/api/omni/config", {
      method: "POST",
      role,
      body: {
        worker_provider: provider,
        worker_model: model,
        ...(chatgpt ? { gatekeeper_backend: "deterministic_only" } : {}),
        ...(reasoningEffort ? { worker_reasoning_effort: reasoningEffort } : {}),
      },
    });
    config = result.data;
  } else {
    await dshConsoleRequest("/model", { method: "POST", body: { provider, model, reasoningEffort } });
  }

  // A successful config write alone does not confirm which model DSH will use.
  const options = await dshConsoleRequest<DshConsoleOptions>("/options");
  if (
    options.model?.provider !== provider ||
    options.model.model !== model ||
    (reasoningEffort && options.model.reasoningEffort !== reasoningEffort) ||
    (config &&
      (config.worker_provider !== provider ||
        config.worker_model !== model ||
        (chatgpt && config.gatekeeper_backend !== "deterministic_only") ||
        (reasoningEffort && config.worker_reasoning_effort !== reasoningEffort)))
  ) {
    throw new Error(
      t(
        "会话未确认所选模型，请检查模型设置。",
        "The session did not confirm the selection. Check the model settings.",
      ),
    );
  }
  return { options, config };
}
