import { createHash, randomUUID } from "node:crypto";
import { link, mkdir, readFile, realpath, unlink, writeFile } from "node:fs/promises";
import * as nodeModule from "node:module";
import path from "node:path";
import { pathToFileURL } from "node:url";

const recordKey = "llm-pi-ai/openai";
const directScope = "chatgpt.tokens.use.direct";
const signInFailed = "ChatGPT sign-in failed. Try again on the computer running OhMyBeni.";
const signInErrors = {
  callback: "OhMyBeni could not open the local sign-in callback on port 1455. Cancel any other sign-in and try again.",
  network: "The harness could not reach OpenAI to finish sign-in. Check its network and proxy settings.",
  forbidden: "The token exchange returned HTTP 403. Check account and network access, then try again.",
  token: "The ChatGPT token exchange failed. Start sign-in again.",
  scope: "This account did not grant ChatGPT plan access. Check the selected account and its permissions.",
  save: "Sign-in succeeded, but the harness could not save the account. Check its credential store and try again.",
} as const;
const unavailable = "This harness does not support ChatGPT account sign-in.";
const modelsFailed = "Could not load the models available to this ChatGPT account.";

type Fields = Record<string, unknown>;
function fields(value: unknown): value is Fields {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Only fixed messages may cross from the provider and credential store to the browser. */
class SignInError extends Error {
  constructor(reason: keyof typeof signInErrors) { super(signInErrors[reason]); }
}

type LoginStage = "callback" | "browser" | "exchange";
function loginFailure(error: unknown, stage: LoginStage): Error {
  if (!fields(error)) return new Error(signInFailed);
  const message = typeof error.message === "string" ? error.message : "";
  if (stage === "callback" && (message.startsWith("Port 1455 is in use,") ||
    (error.port === 1455 && (error.syscall === "listen" || error.code === "ECONNREFUSED")))) {
    return new SignInError("callback");
  }
  if (stage !== "exchange") return new Error(signInFailed);
  const cause = fields(error.cause) ? error.cause : {};
  if (message.startsWith("OpenAI OAuth token request failed (403):") || error.status === 403 || cause.statusCode === 403 ||
    cause.message === "Proxy response (403) !== 200 when HTTP Tunneling") return new SignInError("forbidden");
  if (message === `OpenAI OAuth grant did not include ${directScope}` || message === "OpenAI OAuth token response has invalid scope") {
    return new SignInError("scope");
  }
  if (message === "fetch failed" || [error.code, cause.code].some(code => typeof code === "string" &&
    /^(?:UND_ERR_[A-Z_]+|ECONNREFUSED|ECONNRESET|ETIMEDOUT|ENETUNREACH|EHOSTUNREACH|ENOTFOUND|EAI_AGAIN)$/.test(code))) {
    return new SignInError("network");
  }
  if (/^OpenAI OAuth (?:token request failed \(\d{3}\):|token response )/.test(message)) return new SignInError("token");
  return new Error(signInFailed);
}

interface Grant extends Fields {
  type: "oauth";
  access: string;
  refresh: string;
  expires: number;
  clientId: string;
  scopes: string[];
}
function isGrant(value: unknown): value is Grant {
  return fields(value) && value.type === "oauth" && typeof value.access === "string" && !!value.access
    && typeof value.refresh === "string" && !!value.refresh && typeof value.clientId === "string" && !!value.clientId
    && typeof value.expires === "number" && Number.isFinite(value.expires)
    && Array.isArray(value.scopes) && value.scopes.includes(directScope);
}

interface Store {
  readRecord(key: string): Promise<unknown>;
  modifyRecord(key: string, update: (current: unknown) => Promise<unknown>): Promise<unknown>;
}
function grantFrom(record: unknown): Grant | undefined {
  return fields(record) && record.kind === "grant" && isGrant(record.payload) ? record.payload : undefined;
}
function isVacant(record: unknown): boolean {
  return record === undefined || (fields(record) && record.kind === "api-key" && record.key === undefined
    && (record.env === undefined || (fields(record.env) && !Object.keys(record.env).length)));
}
interface PiOAuth {
  login(interaction: {
    notify(event: { type: string; url?: string }): void;
    prompt(prompt: { signal?: AbortSignal }): Promise<string>;
    signal: AbortSignal;
  }, options: { getDeviceId(): string; agentName: string }): Promise<unknown>;
  refresh(grant: Grant, signal: AbortSignal): Promise<unknown>;
}

/** The CLI and its adapter own the installed version of pi-ai. Its provider subpaths are import-only. */
async function installedProvider(profileDir: string): Promise<PiOAuth> {
  if (typeof nodeModule.findPackageJSON !== "function") throw new Error(unavailable);
  const cli = process.argv[1] && await realpath(process.argv[1]).catch(() => undefined);
  for (const anchor of [cli, path.join(profileDir, "package.json")]) {
    if (!anchor) continue;
    try {
      const adapter = nodeModule.createRequire(anchor).resolve("@deepseek-ai/dsh-llm-pi-ai/package.json");
      const manifest = nodeModule.findPackageJSON("@earendil-works/pi-ai/providers/openai", pathToFileURL(adapter));
      if (!manifest) continue;
      const pkg = JSON.parse(await readFile(manifest, "utf8"));
      const entry = pkg.exports?.["./providers/openai"] ?? pkg.exports?.["./providers/*"];
      const target = typeof entry === "string" ? entry : entry?.import ?? entry?.default;
      if (typeof target !== "string" || !target.startsWith("./")) continue;
      const location = new URL(target.replace("*", "openai"), pathToFileURL(manifest));
      const { openaiProvider } = await import(location.href);
      const oauth = openaiProvider().auth?.oauth;
      if (typeof oauth?.login === "function" && typeof oauth.refresh === "function") return oauth;
    } catch { /* Another profile or an older adapter may lack the public provider export. */ }
  }
  throw new Error(unavailable);
}

async function installationId(dir: string): Promise<string> {
  const file = path.join(dir, "chatgpt-device-id");
  async function read(): Promise<string> {
    const id = (await readFile(file, "utf8")).trim();
    if (!/^[\da-f]{8}-[\da-f]{4}-4[\da-f]{3}-[89ab][\da-f]{3}-[\da-f]{12}$/i.test(id)) throw new Error(signInFailed);
    return id;
  }
  try { return await read(); } catch (error) { if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error; }
  await mkdir(dir, { recursive: true, mode: 0o700 });
  const id = randomUUID();
  const temporary = path.join(dir, `.chatgpt-device-id-${randomUUID()}`);
  await writeFile(temporary, `${id}\n`, { flag: "wx", mode: 0o600 });
  try {
    // Publish a complete file once, even if another profile process starts sign-in at the same time.
    await link(temporary, file);
    return id;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error;
    return await read();
  } finally { await unlink(temporary); }
}

export interface ChatGPTStatus {
  state: "unavailable" | "disconnected" | "pending" | "connected" | "failed" | "conflict";
  error?: string;
}
export interface ChatGPTModels { models: { id: string; name: string }[]; error?: string }
interface AccountOptions {
  credentials(): unknown;
  profileDir: string;
  configDir?: string;
  loadProvider?: () => Promise<PiOAuth>;
  fetch?: typeof fetch;
  timeoutMs?: number;
}
interface Attempt {
  controller: AbortController;
  url: Promise<{ url: string }>;
  done: Promise<void>;
}

/** Wait only for the SDK's browser callback. Abort also cancels the SDK's concurrent prompt. */
function waitForAbort(signal: AbortSignal): Promise<never> {
  return new Promise((_, reject) => {
    const abort = () => reject(new Error("ChatGPT sign-in cancelled."));
    if (signal.aborted) abort();
    else signal.addEventListener("abort", abort, { once: true });
  });
}

export class ChatGPTAccount {
  private provider?: Promise<PiOAuth>;
  private attempt?: Attempt;
  private disconnecting?: Promise<ChatGPTStatus>;
  private failure?: string;
  private readonly lifetime = new AbortController();
  private modelRequests = new AbortController();
  private grantDigest?: string;
  private catalogVersion = 0;

  // Another DSH profile can replace the grant in the shared credential store.
  // Keep the cache identity local and out of the public account status.
  get modelVersion(): number { return this.catalogVersion; }

  constructor(private readonly options: AccountOptions) {}

  private oauth(): Promise<PiOAuth> {
    return this.provider ??= (this.options.loadProvider?.() ?? installedProvider(this.options.profileDir));
  }
  private store(): Store {
    const store = this.options.credentials();
    if (!fields(store) || typeof store.readRecord !== "function" || typeof store.modifyRecord !== "function") {
      throw new Error(unavailable);
    }
    return store as unknown as Store;
  }
  async status(): Promise<ChatGPTStatus> {
    if (this.lifetime.signal.aborted) return { state: "unavailable" };
    try {
      await this.oauth();
      const record = await this.store().readRecord(recordKey);
      if (this.lifetime.signal.aborted) return { state: "unavailable" };
      const grant = grantFrom(record);
      const digest = grant && createHash("sha256").update(grant.access).digest("hex");
      if (digest !== this.grantDigest) {
        this.grantDigest = digest;
        this.catalogVersion++;
      }
      if (grant) return { state: "connected" };
      if (!isVacant(record)) return { state: "conflict" };
      if (this.attempt) return { state: "pending" };
      return this.failure ? { state: "failed", error: this.failure } : { state: "disconnected" };
    } catch { return { state: "unavailable", error: unavailable }; }
  }

  start(): Promise<{ url: string }> {
    if (this.lifetime.signal.aborted || this.disconnecting) return Promise.reject(new Error(unavailable));
    if (this.attempt) return this.attempt.url;
    this.failure = undefined;
    const controller = new AbortController();
    let resolve!: (reply: { url: string }) => void;
    let reject!: (error: Error) => void;
    const url = new Promise<{ url: string }>((onReady, onError) => { resolve = onReady; reject = onError; });
    const attempt: Attempt = { controller, url, done: Promise.resolve() };
    this.attempt = attempt;
    const timer = setTimeout(() => {
      this.failure = "ChatGPT sign-in timed out. Start again.";
      controller.abort();
    }, this.options.timeoutMs ?? 5 * 60_000);
    timer.unref();
    controller.signal.addEventListener("abort", () => reject(new Error(this.failure ?? "ChatGPT sign-in cancelled.")), { once: true });
    attempt.done = this.signIn(controller, resolve).catch((error: unknown) => {
      if (!controller.signal.aborted) this.failure = error instanceof SignInError ? error.message : signInFailed;
      reject(new Error(this.failure ?? "ChatGPT sign-in cancelled."));
    }).finally(() => {
      clearTimeout(timer);
      if (this.attempt === attempt) this.attempt = undefined;
    });
    return url;
  }

  private async signIn(controller: AbortController, ready: (reply: { url: string }) => void): Promise<void> {
    const { signal } = controller;
    const oauth = await this.oauth();
    const store = this.store();
    if (!isVacant(await store.readRecord(recordKey))) throw new Error(signInFailed);
    const host = process.env.PI_OAUTH_CALLBACK_HOST;
    if (host && host !== "127.0.0.1") throw new Error(signInFailed);
    const id = await installationId(this.options.configDir ?? path.join(this.options.profileDir, ".ohmybeni"));
    signal.throwIfAborted();
    let stage: LoginStage = "callback";
    let offered = false;
    const result = await oauth.login({
      signal,
      prompt: ({ signal: promptSignal }) => waitForAbort(promptSignal ? AbortSignal.any([signal, promptSignal]) : signal),
      notify: (event) => {
        if (signal.aborted) return;
        // Pi emits progress after validating the browser callback, just before its token POST.
        if (event.type === "progress" && offered) stage = "exchange";
        if (event.type !== "auth_url") return;
        const target = URL.parse(event.url ?? "");
        if (!target || target.origin !== "https://auth.openai.com" || target.pathname !== "/api/accounts/authorize"
          || target.username || target.password || target.searchParams.get("redirect_uri") !== "http://127.0.0.1:1455/auth/callback") {
          this.failure = signInFailed;
          controller.abort();
          return;
        }
        offered = true;
        stage = "browser";
        ready({ url: target.toString() });
      },
    }, { getDeviceId: () => id, agentName: "OhMyBeni" }).catch((error: unknown) => { throw loginFailure(error, stage); });
    signal.throwIfAborted();
    if (!offered || !isGrant(result)) throw new Error(signInFailed);
    const saved = await store.modifyRecord(recordKey, async (current) => {
      signal.throwIfAborted();
      return isVacant(current) ? { kind: "grant", payload: result } : undefined;
    }).catch(() => { throw new SignInError("save"); });
    if (grantFrom(saved)?.clientId !== result.clientId) throw new SignInError("save");
  }

  async cancel(): Promise<ChatGPTStatus> {
    const current = this.attempt;
    current?.controller.abort();
    await current?.done;
    return this.status();
  }

  disconnect(): Promise<ChatGPTStatus> {
    if (this.disconnecting) return this.disconnecting;
    this.modelRequests.abort();
    this.modelRequests = new AbortController();
    this.disconnecting = this.clearGrant().finally(() => { this.disconnecting = undefined; });
    return this.disconnecting;
  }

  private async clearGrant(): Promise<ChatGPTStatus> {
    const current = this.attempt;
    current?.controller.abort();
    await current?.done;
    this.failure = undefined;
    try {
      if (this.lifetime.signal.aborted) return { state: "unavailable" };
      await this.oauth();
      // A keyless DSH record means ambient authentication. Conditional replacement removes every
      // grant field atomically, preserving any unrelated key installed by another process.
      await this.store().modifyRecord(recordKey, async (record) => grantFrom(record) ? { kind: "api-key" } : undefined);
      return await this.status();
    } catch { return { state: "failed", error: "Could not disconnect the ChatGPT account." }; }
  }

  async models(): Promise<ChatGPTModels> {
    const signal = AbortSignal.any([this.lifetime.signal, this.modelRequests.signal, AbortSignal.timeout(10_000)]);
    try {
      if (this.disconnecting) return { models: [] };
      const store = this.store();
      let grant = grantFrom(await store.readRecord(recordKey));
      if (!grant) return { models: [] };
      if (grant.expires <= Date.now()) {
        const oauth = await this.oauth();
        const stored = await store.modifyRecord(recordKey, async (current) => {
          const latest = grantFrom(current);
          if (!latest || latest.expires > Date.now()) return undefined;
          signal.throwIfAborted();
          const refreshed = await oauth.refresh(latest, signal);
          if (!isGrant(refreshed) || refreshed.clientId !== latest.clientId) throw new Error(modelsFailed);
          return { kind: "grant", payload: refreshed };
        });
        grant = grantFrom(stored);
        if (!grant) return { models: [] };
      }
      signal.throwIfAborted();
      const response = await (this.options.fetch ?? fetch)("https://api.openai.com/v1/models", {
        headers: { authorization: `Bearer ${grant.access}`, accept: "application/json" },
        signal, redirect: "error", cache: "no-store",
      });
      if (!response.ok) { await response.body?.cancel(); throw new Error(modelsFailed); }
      const payload: unknown = await response.json();
      signal.throwIfAborted();
      if (!fields(payload) || !Array.isArray(payload.models)) throw new Error(modelsFailed);
      const models: ChatGPTModels["models"] = [];
      for (const item of payload.models) {
        if (fields(item) && item.visibility === "list" && typeof item.slug === "string" && item.slug
          && typeof item.display_name === "string" && item.display_name) models.push({ id: item.slug, name: item.display_name });
      }
      return { models };
    } catch { return { models: [], error: modelsFailed }; }
  }

  dispose(): void {
    this.lifetime.abort();
    this.attempt?.controller.abort();
  }
}
