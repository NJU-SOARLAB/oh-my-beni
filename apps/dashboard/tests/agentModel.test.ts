import { beforeEach, describe, expect, it, vi } from "vitest";
import { apiRequest, dshConsoleRequest, type DshConsoleModel, type OmniPublicStatus } from "../src/api";
import { selectAgentModel } from "../src/agentModel";

vi.mock("../src/api", () => ({ apiRequest: vi.fn(), dshConsoleRequest: vi.fn() }));

const deepseek: DshConsoleModel = {
  id: "deepseek-flash",
  name: "DeepSeek-V4.1-Flash",
  provider: "deepseek-official",
  providerName: "DeepSeek",
  efforts: ["low", "high"].map((id) => ({ id, name: id })),
  defaultEffort: "high",
};
const gpt = { provider: "openai", model: "gpt-6.3-astra", reasoningEffort: "low" };
const flash = { provider: deepseek.provider, model: deepseek.id, reasoningEffort: "low" };
const omni = {
  voice_architecture: "asr_worker_tts",
  worker_provider: gpt.provider,
  worker_model: gpt.model,
  worker_reasoning_effort: "low",
  gatekeeper_backend: "deterministic_only",
  asr_provider: "system",
  tts_provider: "deepseek",
} as OmniPublicStatus;
const context = { role: "debug", demoMode: false, omni } as const;
const patch = { worker_provider: flash.provider, worker_model: flash.model, worker_reasoning_effort: "low" };

describe("Agent model picker", () => {
  beforeEach(() => {
    vi.resetAllMocks();
    vi.mocked(apiRequest).mockResolvedValue({ data: { ...omni, ...patch } });
    vi.mocked(dshConsoleRequest).mockResolvedValue({ sessionId: "existing", model: flash });
  });

  it("switches both text and voice to DeepSeek without touching speech providers", async () => {
    const result = await selectAgentModel(deepseek, context);
    expect(apiRequest).toHaveBeenCalledExactlyOnceWith("/api/omni/config", {
      method: "POST",
      role: "debug",
      body: patch,
    });
    expect(dshConsoleRequest).toHaveBeenCalledExactlyOnceWith("/options");
    expect(result.options.model).toEqual(flash);
    expect(result.config).toMatchObject({ ...patch, tts_provider: "deepseek", asr_provider: "system" });
  });

  it("an effort edit never reactivates a stale GPT worker", async () => {
    const high = { ...patch, worker_reasoning_effort: "high" };
    vi.mocked(apiRequest).mockResolvedValue({ data: { ...omni, ...high } });
    vi.mocked(dshConsoleRequest).mockResolvedValue({ model: { ...flash, reasoningEffort: "high" } });
    await selectAgentModel(deepseek, context, "high");
    expect(apiRequest).toHaveBeenCalledWith("/api/omni/config", expect.objectContaining({ body: high }));
  });

  it.each(["deepseek", "gemini_audio"] as const)("preserves %s filtering when switching to GPT", async (gatekeeper_backend) => {
    vi.mocked(apiRequest).mockResolvedValue({ data: { ...omni, gatekeeper_backend } });
    vi.mocked(dshConsoleRequest).mockResolvedValue({ model: gpt });
    await selectAgentModel(
      { ...deepseek, provider: gpt.provider, id: gpt.model, chatgpt: true },
      {
        ...context,
        omni: { ...omni, ...patch, gatekeeper_backend, worker_reasoning_effort: "off" },
      },
    );
    expect(apiRequest).toHaveBeenCalledWith(
      "/api/omni/config",
      expect.objectContaining({
        body: { worker_provider: gpt.provider, worker_model: gpt.model, worker_reasoning_effort: "low" },
      }),
    );
  });

  it("succeeds when a GPT worker switch keeps the cloud filter active", async () => {
    vi.mocked(apiRequest).mockResolvedValue({ data: { ...omni, gatekeeper_backend: "deepseek" } });
    vi.mocked(dshConsoleRequest).mockResolvedValue({ model: gpt });
    const result = await selectAgentModel({ ...deepseek, provider: gpt.provider, id: gpt.model }, context);
    expect(result.config?.gatekeeper_backend).toBe("deepseek");
  });

  it("preserves custom filters on independently configured OpenAI routes", async () => {
    vi.mocked(apiRequest).mockResolvedValue({ data: { ...omni, gatekeeper_backend: "deepseek" } });
    vi.mocked(dshConsoleRequest).mockResolvedValue({ model: gpt });
    await selectAgentModel({ ...deepseek, provider: gpt.provider, id: gpt.model, chatgpt: false }, context);
    expect(vi.mocked(apiRequest).mock.calls[0][1]?.body).not.toHaveProperty("gatekeeper_backend");
  });

  it.each([gpt, { ...flash, provider: "deepseek-account" }, { ...flash, model: "deepseek-v4-pro" }])(
    "reports a rejected or mismatched session selection %o",
    async (model) => {
      vi.mocked(dshConsoleRequest).mockResolvedValue({ model });
      await expect(selectAgentModel(deepseek, context)).rejects.toThrow();
    },
  );

  it("rejects a stale saved worker even if the current text session switched", async () => {
    vi.mocked(apiRequest).mockResolvedValue({ data: omni });
    await expect(selectAgentModel(deepseek, context)).rejects.toThrow();
  });

  it.each([
    { ...context, role: "guardian" as const },
    { ...context, demoMode: true },
    { ...context, omni: { ...omni, voice_architecture: "omni_direct" as const } },
  ])("keeps session-only selections out of the saved worker", async (ctx) => {
    await selectAgentModel(deepseek, ctx, "low");
    expect(apiRequest).not.toHaveBeenCalled();
    expect(dshConsoleRequest).toHaveBeenCalledWith("/model", { method: "POST", body: flash });
  });
});
