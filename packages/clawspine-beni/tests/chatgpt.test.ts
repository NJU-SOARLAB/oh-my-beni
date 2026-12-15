import { mkdtemp, readFile, rm, stat, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ChatGPTAccount } from "../src/chatgpt.js";

type Options = ConstructorParameters<typeof ChatGPTAccount>[0];
type Provider = Awaited<ReturnType<NonNullable<Options["loadProvider"]>>>;
const url = "https://auth.openai.com/api/accounts/authorize?redirect_uri=http%3A%2F%2F127.0.0.1%3A1455%2Fauth%2Fcallback";
const key = "llm-pi-ai/openai";
const grant = (expires = Date.now() + 120_000) => ({
  type: "oauth", access: "test-access", refresh: "test-refresh", expires,
  clientId: "test-client", scopes: ["chatgpt.tokens.use.direct"],
});
const dirs: string[] = [];
const accounts: ChatGPTAccount[] = [];
afterEach(async () => {
  for (const account of accounts.splice(0)) account.dispose();
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
  vi.unstubAllEnvs();
});
async function fixture() {
  const profileDir = await mkdtemp(path.join(os.tmpdir(), "beni-chatgpt-test-"));
  dirs.push(profileDir);
  const data = new Map<string, unknown>();
  let queue = Promise.resolve();
  const store = {
    readRecord: async (id: string) => data.get(id),
    modifyRecord(id: string, update: (record: unknown) => Promise<unknown>) {
      const result = queue.then(async () => {
        const next = await update(data.get(id));
        if (next !== undefined) data.set(id, next);
        return data.get(id);
      });
      queue = result.then(() => undefined, () => undefined);
      return result;
    },
  };
  const login = vi.fn<Provider["login"]>(async interaction => {
    interaction.notify({ type: "auth_url", url });
    return grant();
  });
  const refresh = vi.fn<Provider["refresh"]>(async () => grant());
  const fetch = vi.fn<typeof globalThis.fetch>(async () => Response.json({ models: [] }));
  const create = (extra: Partial<Options> = {}) => {
    const account = new ChatGPTAccount({ profileDir, credentials: () => store,
      loadProvider: async () => ({ login, refresh }), fetch, ...extra });
    accounts.push(account);
    return account;
  };
  return { profileDir, data, login, refresh, fetch, create, account: create() };
}

describe("ChatGPT subscription sign-in", () => {
  it("runs one browser flow and persists a private installation ID across reconnects", async () => {
    const { account, create, login, profileDir, data } = await fixture();
    expect(await account.status()).toEqual({ state: "disconnected" });
    const first = account.start();
    expect(account.start()).toBe(first);
    expect(await first).toEqual({ url });
    await vi.waitFor(async () => expect(await account.status()).toEqual({ state: "connected" }));
    expect(data.get(key)).toMatchObject({ kind: "grant", payload: { type: "oauth", clientId: "test-client" } });
    const file = path.join(profileDir, ".ohmybeni", "chatgpt-device-id");
    const id = (await readFile(file, "utf8")).trim();
    expect((await stat(file)).mode & 0o777).toBe(0o600);
    expect(login.mock.calls[0][1].agentName).toBe("OhMyBeni");
    expect(login.mock.calls[0][1].getDeviceId()).toBe(id);
    expect(await account.disconnect()).toEqual({ state: "disconnected" });
    expect(data.get(key)).toEqual({ kind: "api-key" });
    const next = create();
    await next.start();
    await vi.waitFor(async () => expect(await next.status()).toEqual({ state: "connected" }));
    expect(login.mock.calls[1][1].getDeviceId()).toBe(id);
  });
  it("keeps manual code entry pending until cancellation and releases the attempt", async () => {
    const { account, login, data } = await fixture();
    login.mockImplementation(async interaction => {
      interaction.notify({ type: "auth_url", url });
      return interaction.prompt({ signal: interaction.signal });
    });
    await account.start();
    expect(await account.status()).toEqual({ state: "pending" });
    expect(await account.cancel()).toEqual({ state: "disconnected" });
    expect(login.mock.calls[0][0].signal.aborted).toBe(true);
    expect(data.size).toBe(0);
  });
  it("times out and hides private error details before and after opening the browser", async () => {
    const { create, login } = await fixture();
    login.mockImplementationOnce(async i => i.prompt({ signal: i.signal }));
    const account = create({ timeoutMs: 25 });
    await expect(account.start()).rejects.toThrow(/timed out/);
    await vi.waitFor(async () => expect(await account.status()).toMatchObject({ state: "failed" }));
    login.mockImplementationOnce(async interaction => {
      interaction.notify({ type: "auth_url", url });
      throw new Error("test-only private provider response");
    });
    await account.start();
    await vi.waitFor(async () => expect(await account.status()).toMatchObject({ state: "failed" }));
    expect(JSON.stringify(await account.status())).not.toContain("private provider response");
  });
  it.each([
    new Error("Port 1455 is in use, probably by an unfinished login in another pi session or by the Codex CLI."),
    Object.assign(new Error("test-only private callback address"), { code: "EACCES", syscall: "listen", port: 1455 }),
  ])("identifies a failure to open the callback before issuing the URL", async error => {
    const { account, login } = await fixture();
    login.mockRejectedValueOnce(error);
    const expected = "OhMyBeni could not open the local sign-in callback on port 1455. Cancel any other sign-in and try again.";
    await expect(account.start()).rejects.toThrow(expected);
    await vi.waitFor(async () => expect(await account.status()).toEqual({ state: "failed", error: expected }));
  });
  it.each([
    [new TypeError("fetch failed", { cause: Object.assign(new Error("private proxy address"), { code: "ECONNREFUSED" }) }),
      "The harness could not reach OpenAI to finish sign-in. Check its network and proxy settings."],
    [new Error("OpenAI OAuth token request failed (403): private provider response"),
      "The token exchange returned HTTP 403. Check account and network access, then try again."],
    [new TypeError("fetch failed", { cause: { statusCode: 403, message: "private request headers" } }),
      "The token exchange returned HTTP 403. Check account and network access, then try again."],
    [new Error("OpenAI OAuth token request failed (400): private callback or token data"),
      "The ChatGPT token exchange failed. Start sign-in again."],
    [new Error("OpenAI OAuth grant did not include chatgpt.tokens.use.direct"),
      "This account did not grant ChatGPT plan access. Check the selected account and its permissions."],
    [new Error("private unrecognized provider error"), "ChatGPT sign-in failed. Try again on the computer running OhMyBeni."],
  ])("returns a fixed diagnostic after the callback", async (error, expected) => {
    const { account, login } = await fixture();
    login.mockImplementationOnce(async interaction => {
      interaction.notify({ type: "auth_url", url });
      interaction.notify({ type: "progress" });
      throw error;
    });
    expect(await account.start()).toEqual({ url });
    await vi.waitFor(async () => expect(await account.status()).toEqual({ state: "failed", error: expected }));
  });
  it("reports a failed credential write without exposing the store path or grant", async () => {
    const { create } = await fixture();
    const account = create({ credentials: () => ({
      readRecord: async () => undefined,
      modifyRecord: async () => { throw new Error("permission denied at a private path for a private grant"); },
    }) });
    await account.start();
    await vi.waitFor(async () => expect(await account.status()).toEqual({ state: "failed",
      error: "Sign-in succeeded, but the harness could not save the account. Check its credential store and try again." }));
  });
  it("preserves unrelated keys, custom grants, and credentials arriving during sign-in", async () => {
    const { account, login, data } = await fixture();
    for (const record of [{ kind: "api-key", key: "test-key" }, { kind: "api-key", env: { OPENAI_API_KEY: "test-env" } },
      { kind: "grant", payload: { type: "oauth", scopes: ["other"] } }]) {
      data.set(key, record);
      expect(await account.status()).toEqual({ state: "conflict" });
      await expect(account.start()).rejects.toThrow();
      expect(await account.disconnect()).toEqual({ state: "conflict" });
      expect(data.get(key)).toBe(record);
    }
    expect(login).not.toHaveBeenCalled();
    data.clear();
    const replacement = { kind: "api-key", key: "new-test-key" };
    login.mockImplementationOnce(async interaction => {
      interaction.notify({ type: "auth_url", url });
      data.set(key, replacement);
      return grant();
    });
    await account.start();
    expect(await account.disconnect()).toEqual({ state: "conflict" });
    expect(data.get(key)).toBe(replacement);
  });
  it("rejects foreign authorization URLs and non-loopback callback listeners", async () => {
    const { account, login } = await fixture();
    login.mockImplementation(async interaction => {
      interaction.notify({ type: "auth_url", url: "https://example.org/login" });
      return interaction.prompt({ signal: interaction.signal });
    });
    await expect(account.start()).rejects.toThrow();
    await vi.waitFor(async () => expect(await account.status()).toMatchObject({ state: "failed" }));
    vi.stubEnv("PI_OAUTH_CALLBACK_HOST", "0.0.0.0");
    await expect(account.start()).rejects.toThrow();
    expect(login).toHaveBeenCalledTimes(1);
  });
  it("reports absent providers and stores without exposing their errors", async () => {
    const { create } = await fixture();
    for (const options of [{ loadProvider: async () => { throw new Error("private path"); } }, { credentials: () => undefined }]) {
      const account = create(options);
      expect(await account.status()).toMatchObject({ state: "unavailable" });
      await expect(account.start()).rejects.toThrow(/^ChatGPT sign-in failed\./);
      expect(JSON.stringify(await account.status())).not.toContain("private path");
    }
  });
  it("invalidates catalog identity when another profile replaces the active grant", async () => {
    const { account, data } = await fixture();
    data.set(key, { kind: "grant", payload: grant() });
    expect(await account.status()).toEqual({ state: "connected" });
    const first = account.modelVersion;
    await account.status();
    expect(account.modelVersion).toBe(first);
    data.set(key, { kind: "grant", payload: { ...grant(), access: "another-account" } });
    expect(await account.status()).toEqual({ state: "connected" });
    expect(account.modelVersion).not.toBe(first);
  });
  it("requests only the signed-in account's visible models and preserves server ordering", async () => {
    const { account, data, fetch, refresh } = await fixture();
    data.set(key, { kind: "grant", payload: grant() });
    fetch.mockImplementationOnce(async () => Response.json({ models: [
      { slug: "z", display_name: "Z", visibility: "list" }, { slug: "hidden", display_name: "Hide", visibility: "hide" },
      { slug: "a", display_name: "A", visibility: "list" }, { slug: "bad", visibility: "list" },
    ] }));
    expect(await account.models()).toEqual({ models: [{ id: "z", name: "Z" }, { id: "a", name: "A" }] });
    expect(fetch).toHaveBeenCalledWith("https://api.openai.com/v1/models", expect.objectContaining({
      headers: { authorization: "Bearer test-access", accept: "application/json" }, redirect: "error", signal: expect.any(AbortSignal),
    }));
    expect(refresh).not.toHaveBeenCalled();
    await account.disconnect();
    expect(await account.models()).toEqual({ models: [] });
    expect(fetch).toHaveBeenCalledTimes(1);
  });
  it("refreshes once under the store lock and sanitizes model-list failures", async () => {
    const { account, data, fetch, refresh } = await fixture();
    data.set(key, { kind: "grant", payload: grant(1) });
    refresh.mockResolvedValue({ ...grant(), access: "new-test-token" });
    fetch.mockImplementation(async () => new Response("test-only provider secret", { status: 403 }));
    const results = await Promise.all([account.models(), account.models()]);
    expect(refresh).toHaveBeenCalledTimes(1);
    expect(fetch).toHaveBeenCalledTimes(2);
    expect(results[0]).toEqual({ models: [], error: "Could not load the models available to this ChatGPT account." });
    expect(results[1]).toEqual(results[0]);
    expect(data.get(key)).toMatchObject({ payload: { access: "new-test-token" } });
    expect(fetch.mock.calls[0][1]?.headers).toMatchObject({ authorization: "Bearer new-test-token" });
  });
});

describe("managed dashboard ChatGPT route", () => {
  it("restores the actual model before /events and keeps a DeepSeek switch in the same session", async () => {
    const { apply } = await import("../src/console-bridge.js");
    const home = await mkdtemp(path.join(os.tmpdir(), "beni-saved-session-"));
    dirs.push(home);
    vi.stubEnv("DSH_HOME", home);
    vi.stubEnv("OHMYBENI_CONSOLE_PORT", "0");
    vi.stubEnv("OHMYBENI_CONSOLE_TOKEN", "test-console");
    const sessionId = "saved-session";
    await writeFile(path.join(home, "ohmybeni-console.json"), JSON.stringify({
      sessions: { [process.cwd()]: sessionId },
    }));
    const previous = { provider: "openai", model: "gpt-6.3-astra" };
    const target = { provider: "deepseek-official", model: "deepseek-flash", reasoningEffort: "low" };
    let next = previous;
    const selectModel = vi.fn(async ({ sessionId: _, ...selected }) => {
      next = selected as typeof previous;
      return { selected };
    });
    let address = "";
    let stop: (() => void) | undefined;
    const logs = vi.spyOn(console, "log").mockImplementation((event: string) => {
      if (event.startsWith("ohmybeni-console: ")) address = event.split(" ")[1];
    });
    try {
      apply({
        sessionController: {
          async *follow() { yield { type: "snapshot", records: [] }; },
          projections: async () => ({ values: { modelSelection: { next, lastUsed: previous } } }),
          modelCatalog: async () => ({ default: { provider: "deepseek-account", model: "deepseek-flash" } }),
          selectModel,
        } as never,
        effect: callback => {
          stop = callback() as () => void;
          return stop;
        },
      });
      await vi.waitFor(() => expect(address).toMatch(/^http:\/\/127\.0\.0\.1:/));
      const headers = { "x-ohmybeni-console-token": "test-console", "content-type": "application/json" };
      const options = () => fetch(address + "/options", { headers }).then(r => r.json());
      expect(await options()).toMatchObject({ sessionId, model: previous });
      const result = await fetch(address + "/model", { method: "POST", headers, body: JSON.stringify(target) });
      expect(result.status).toBe(200);
      expect(selectModel).toHaveBeenCalledWith({ sessionId, ...target });
      expect(await options()).toMatchObject({ sessionId, model: target });
    } finally {
      stop?.();
      logs.mockRestore();
    }
  });

  it.each(["options", "model", "shutdown"])("checks saved account before %s completes", async first => {
    const { apply } = await import("../src/console-bridge.js");
    const home = await mkdtemp(path.join(os.tmpdir(), "beni-saved-account-"));
    dirs.push(home);
    vi.stubEnv("DSH_HOME", home);
    vi.stubEnv("OHMYBENI_DSH_PROFILE", "ohmybeni-test");
    vi.stubEnv("OHMYBENI_CONSOLE_PORT", "0");
    vi.stubEnv("OHMYBENI_CONSOLE_TOKEN", "test-console");
    const { promise, resolve } = Promise.withResolvers<void>();
    const status = vi.spyOn(ChatGPTAccount.prototype, "status").mockImplementation(async () => {
      await promise;
      return { state: "connected" };
    });
    const load = vi.spyOn(ChatGPTAccount.prototype, "models").mockResolvedValue({
      models: [{ id: "eligible", name: "A" }],
    });
    const register = vi.fn(() => vi.fn());
    const services: Record<string, unknown> = {
      piAiProviders: { register },
      llm: { listProviders: () => [] },
      modelController: { catalog: async () => ({
        groups: [
          { id: "openai", name: "ChatGPT", models: [{ id: "eligible", name: "A" }, { id: "other", name: "B" }] },
          { id: "deepseek-official", name: "DeepSeek", models: [{ id: "flash", name: "Flash" }] },
        ],
      }) },
    };
    let address = "";
    let stop: (() => void) | undefined;
    vi.spyOn(console, "log").mockImplementation((event: string) => {
      if (event.startsWith("ohmybeni-console: ")) address = event.split(" ")[1];
    });
    const headers = { "x-ohmybeni-console-token": "test-console", "content-type": "application/json" };
    const options = () => fetch(address + "/options", { headers }).then(r => r.json());
    const post = (route: string, body: unknown) => fetch(address + route, {
      method: "POST", headers, body: JSON.stringify(body),
    });
    const select = (model: string) => post("/model", { provider: "openai", model });
    const selectModel = vi.fn(async selected => ({ selected }));
    try {
      apply({
        sessionController: {
          create: async () => ({ sessionId: "session" }),
          async *follow() { yield { type: "snapshot", records: [] }; },
          projections: async () => ({ values: {} }),
          selectModel,
        } as never,
        get: name => services[name],
        effect: callback => {
          stop = callback() as () => void;
          return stop;
        },
      });
      await vi.waitFor(() => expect(address).toMatch(/^http:\/\/127\.0\.0\.1:/));
      expect(status).toHaveBeenCalledTimes(1);
      if (first === "shutdown") {
        stop?.();
        stop = undefined;
        resolve();
        await new Promise<void>(done => setImmediate(done));
        expect(register).not.toHaveBeenCalled();
        return;
      }
      const initial = first === "options" ? options() : select("other");
      resolve();
      if (first === "model") expect((await initial).status).toBe(409);
      const list = first === "options" ? await initial : await options();
      expect(list.models).toMatchObject([{ id: "eligible", chatgpt: true }, { id: "flash" }]);
      expect((await select("other")).status).toBe(409);
      expect(selectModel).not.toHaveBeenCalled();
      expect((await select("eligible")).status).toBe(200);
      expect(load).toHaveBeenCalledTimes(1);
      // A failed refresh revokes previous choices without hiding unrelated providers.
      load.mockResolvedValueOnce({ models: [], error: "Catalog unavailable" });
      expect(await (await post("/chatgpt", { action: "models" })).json()).toMatchObject({ models: [], error: "Catalog unavailable" });
      expect((await options()).models).toMatchObject([{ id: "flash" }]);
      expect((await select("eligible")).status).toBe(409);
      expect(selectModel).toHaveBeenCalledTimes(1);
      await post("/chatgpt", { action: "models" });
      expect((await select("eligible")).status).toBe(200);
    } finally {
      resolve();
      stop?.();
      vi.restoreAllMocks();
    }
  });

  it("protects existing routes and distinguishes account access from the installed model catalog", async () => {
    const { apply } = await import("../src/console-bridge.js");
    const home = await mkdtemp(path.join(os.tmpdir(), "beni-account-console-"));
    dirs.push(home);
    vi.stubEnv("DSH_HOME", home);
    vi.stubEnv("OHMYBENI_DSH_PROFILE", "ohmybeni-test");
    vi.stubEnv("OHMYBENI_CONSOLE_PORT", "0");
    vi.stubEnv("OHMYBENI_CONSOLE_TOKEN", "test-console");
    let address = "";
    let stop: (() => void) | undefined;
    const logs = vi.spyOn(console, "log").mockImplementation((event: string) => {
      if (event.startsWith("ohmybeni-console: ")) address = event.split(" ")[1];
    });
    const status = vi.spyOn(ChatGPTAccount.prototype, "status").mockResolvedValue({ state: "disconnected" });
    const astra = { id: "gpt-6.3-astra", name: "GPT-6.3-Astra" };
    const catalog = [{ id: "eligible", name: "A" }, { id: "other", name: "B" }];
    vi.spyOn(ChatGPTAccount.prototype, "models").mockResolvedValue({
      models: [{ id: "eligible", name: "GPT" }, astra],
    });
    vi.spyOn(ChatGPTAccount.prototype, "disconnect").mockImplementation(async () => {
      status.mockResolvedValue({ state: "disconnected" });
      return { state: "disconnected" };
    });
    const withdraw = vi.fn();
    const register = vi.fn(() => withdraw);
    let existing = true;
    const services: Record<string, unknown> = {
      piAiProviders: { register },
      llm: { listProviders: () => existing ? [{ id: "openai" }] : [] },
      modelController: { catalog: async () => ({
        groups: [{ id: "openai", name: "ChatGPT", models: catalog }],
      }) },
    };
    const send = (action: string, token = "test-console") => fetch(address + "/chatgpt", {
      method: "POST", body: JSON.stringify({ action }),
      headers: { "x-ohmybeni-console-token": token, "content-type": "application/json" },
    });
    try {
      apply({
        sessionController: {} as never,
        get: name => services[name],
        effect: callback => {
          stop = callback() as () => void;
          return stop;
        },
      });
      await vi.waitFor(() => expect(address).toMatch(/^http:\/\/127\.0\.0\.1:/));
      expect((await send("status", "wrong")).status).toBe(403);
      expect(await (await send("start")).json()).toEqual({ state: "conflict" });
      expect(register).not.toHaveBeenCalled();
      const options = () => fetch(address + "/options", {
        headers: { "x-ohmybeni-console-token": "test-console" },
      }).then(r => r.json());
      expect((await options()).models).toMatchObject([{ id: "eligible", chatgpt: false }, { id: "other", chatgpt: false }]);
      expect(ChatGPTAccount.prototype.models).not.toHaveBeenCalled();
      existing = false;
      status.mockResolvedValue({ state: "conflict" });
      expect((await options()).models).toMatchObject([{ id: "eligible", chatgpt: false }, { id: "other", chatgpt: false }]);
      status.mockResolvedValue({ state: "connected" });
      expect(await (await send("status")).json()).toEqual({ state: "connected" });
      expect(await (await send("models")).json()).toEqual({
        models: [{ id: "eligible", name: "GPT", efforts: [], defaultEffort: null }],
        unsupported: [astra],
      });
      expect(register).toHaveBeenCalledExactlyOnceWith("openai", {
        displayName: "ChatGPT", baseURL: "https://api.openai.com/v1",
      });
      for (const model of ["other", astra.id]) {
        const selection = await fetch(address + "/model", {
          method: "POST", headers: { "x-ohmybeni-console-token": "test-console" },
          body: JSON.stringify({ provider: "openai", model }),
        });
        expect(selection.status).toBe(409);
      }
      catalog.push({ id: astra.id, name: "GPT-6.3 Astra" });
      expect(await (await send("models")).json()).toEqual({
        models: [
          { id: "eligible", name: "GPT", efforts: [], defaultEffort: null },
          { ...astra, efforts: [], defaultEffort: null },
        ],
      });
      expect(await (await send("disconnect")).json()).toEqual({ state: "disconnected" });
      expect(withdraw).toHaveBeenCalledTimes(1);
      expect((await options()).models).toEqual([]);
      status.mockResolvedValue({ state: "connected" });
      vi.mocked(ChatGPTAccount.prototype.models).mockResolvedValue({ models: [{ id: "other", name: "B" }] });
      expect((await options()).models).toMatchObject([{ id: "other", chatgpt: true }]);
    } finally {
      stop?.();
      logs.mockRestore();
      vi.restoreAllMocks();
    }
  });
});
