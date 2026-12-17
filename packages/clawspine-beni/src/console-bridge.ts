import http from "node:http";
import { createHash, randomUUID } from "node:crypto";
import { consoleRequestId } from "./voice-reply-language.js";
import { existsSync, readFileSync, unlinkSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import type { CordisLikeContext } from "./host.js";
import { ChatGPTAccount, type ChatGPTModels, type ChatGPTStatus } from "./chatgpt.js";
import {
  UtteranceMailbox,
  resolveMailboxConfig,
  type MailboxStatusSnapshot,
  type UtteranceMailboxConfig,
  type UtterancePriority,
} from "./utterance-mailbox.js";

export interface ConsoleBridgeConfig {
  readonly port?: number;
  readonly token?: string;
  readonly preset?: string;
  readonly mailbox?: UtteranceMailboxConfig;
}

interface DisplayToolCall {
  readonly id: string;
  readonly name: string;
  readonly args: string;
}

export interface DisplayImageAttachment {
  readonly id: string;
  readonly url: string;
  readonly mediaType: string;
  readonly name?: string;
}

export interface ConsoleDisplayItem {
  readonly seq: number;
  readonly time?: number;
  readonly kind: "user" | "assistant" | "tool" | "turn" | "approval" | "job";
  readonly text?: string;
  readonly reasoning?: string;
  readonly calls?: DisplayToolCall[];
  readonly images?: DisplayImageAttachment[];
  readonly turn?: number;
  readonly step?: number;
  readonly callId?: string | null;
  readonly error?: boolean | string | null;
  readonly phase?: string;
  readonly reason?: string | null;
  readonly id?: string;
  readonly toolName?: string | null;
  readonly outcome?: string | null;
  readonly label?: string;
  readonly status?: string | null;
  readonly coalescedCount?: number;
}

interface ConsoleModelCatalog {
  groups?: Array<{
    id: string;
    name: string;
    models?: Array<{
      id: string;
      name: string;
      reasoning?: { efforts?: Array<{ id: string; name: string }>; defaultEffort?: string };
    }>;
  }>;
  default?: unknown;
  failures?: Array<{ name: string; message: string }>;
  error?: string;
}

interface PiProviders {
  register(id: string, profile: { baseURL: string; displayName: string }): () => void;
}

interface SessionControllerLike {
  create(input: Record<string, unknown>): Promise<{ sessionId: string; agentPreset?: string }>;
  prompt(input: Record<string, unknown>, signal?: AbortSignal): Promise<unknown>;
  cancel(input: { sessionId: string }): void;
  follow(input: Record<string, unknown>, signal?: AbortSignal): AsyncIterable<{
    type: string;
    records?: Array<{ event?: Record<string, unknown> } & Record<string, unknown>>;
    event?: Record<string, unknown>;
    hasMore?: boolean;
  }>;
  events(
    input: Record<string, unknown>,
    signal?: AbortSignal,
  ): Promise<{ records?: Array<{ event?: Record<string, unknown> } & Record<string, unknown>>; hasMore?: boolean }>;
  projections(
    input: { sessionId: string },
    signal?: AbortSignal,
  ): Promise<{ values?: Record<string, unknown> }>;
  modelCatalog?(): Promise<ConsoleModelCatalog>;
  selectModel(input: Record<string, unknown>): Promise<{ selected?: unknown }>;
  list(
    input: Record<string, unknown>,
    signal?: AbortSignal,
  ): Promise<{
    items?: Array<{
      sessionId: string;
      origin?: string;
      cwd?: string;
      blank?: boolean;
      updatedAt?: number;
      running?: boolean;
      projections?: { values?: Record<string, unknown> };
    }>;
  }>;
}

interface AgentPresetsLike {
  defaultId?: string;
  list(): Promise<Array<{ id: string; name?: string; description?: string; broken?: string; failure?: unknown; error?: unknown; diagnostic?: unknown }>>;
}

const TEXT_LIMIT = 8000;
const ARGS_LIMIT = 4000;
const KEEP_ITEMS = 2500;
const INITIAL_ITEMS = 300;
const WAIT_MAX_S = 25;
const BODY_MAX = 65536;
const BATCH_MS = 30;
const SESSIONS_MAX = 40;

function truncate(text: unknown, limit: number): string {
  const s = String(text ?? "");
  return s.length > limit ? `${s.slice(0, limit)}\n…（已截断，共 ${s.length} 字符）` : s;
}

function textOf(content: unknown): string {
  if (typeof content === "string") return content;
  if (!Array.isArray(content)) return "";
  return content
    .filter((p): p is { type: string; text?: string } => Boolean(p && typeof p === "object" && (p as { type?: string }).type === "text"))
    .map((p) => p.text ?? "")
    .join("\n");
}

const ALLOWED_IMAGE_MIME = new Set(["image/jpeg", "image/png", "image/webp", "image/gif"]);
const SHA256_HEX_RE = /^[0-9a-f]{64}$/;

function normalizeAttachmentHex(raw: unknown): string | null {
  if (typeof raw !== "string") return null;
  const cleaned = raw.trim().replace(/^sha256:/i, "").toLowerCase();
  return SHA256_HEX_RE.test(cleaned) ? cleaned : null;
}

function safeImageMime(raw: unknown): string {
  return typeof raw === "string" && ALLOWED_IMAGE_MIME.has(raw) ? raw : "image/jpeg";
}

function sniffImageMime(buf: Buffer, fallback: string): string {
  if (buf.length >= 3 && buf[0] === 0xff && buf[1] === 0xd8 && buf[2] === 0xff) return "image/jpeg";
  if (buf.length >= 8 && buf[0] === 0x89 && buf[1] === 0x50 && buf[2] === 0x4e && buf[3] === 0x47) return "image/png";
  if (buf.length >= 12 && buf.subarray(0, 4).toString("ascii") === "RIFF" && buf.subarray(8, 12).toString("ascii") === "WEBP") {
    return "image/webp";
  }
  if (buf.length >= 6 && (buf.subarray(0, 6).toString("ascii") === "GIF87a" || buf.subarray(0, 6).toString("ascii") === "GIF89a")) {
    return "image/gif";
  }
  return fallback;
}

function imagesOf(content: unknown): DisplayImageAttachment[] {
  if (!Array.isArray(content)) return [];
  const out: DisplayImageAttachment[] = [];
  for (const part of content) {
    if (!part || typeof part !== "object") continue;
    const p = part as Record<string, unknown>;
    if (p.type !== "image") continue;
    const att = p.attachment && typeof p.attachment === "object" ? (p.attachment as Record<string, unknown>) : null;
    if (!att) continue;
    const hex = normalizeAttachmentHex(att.attachmentId ?? att.id);
    if (!hex) continue;
    const mediaType = safeImageMime(att.mediaType);
    const name = typeof att.name === "string" && att.name.trim() ? att.name.trim().slice(0, 120) : undefined;
    out.push({
      id: hex,
      url: `/api/dsh/console/attachment?id=${hex}&type=${encodeURIComponent(mediaType)}`,
      mediaType,
      ...(name ? { name } : {}),
    });
  }
  return out;
}

/** Normalize one durable DSH session event into a compact Dashboard console display item. */
export function toConsoleDisplayItem(event: Record<string, unknown> | undefined): ConsoleDisplayItem | null {
  if (!event || typeof event.seq !== "number") return null;
  const data = (event.data ?? {}) as Record<string, unknown>;
  const base = { seq: event.seq, time: typeof event.time === "number" ? event.time : undefined };
  switch (event.type) {
    case "user/message": {
      const srcKind = (data.source as { kind?: string } | undefined)?.kind;
      if (srcKind !== "user" && srcKind !== "beni-child-utterance") return null;
      const images = imagesOf(data.content);
      let rawText = textOf(data.content).replace(/^\[\[beni-speaking:[^\]]*\]\]\s*/i, "");
      let coalescedCount: number | undefined;
      const coalescedMatch = /^\[\[beni-coalesced:(\d+)\]\]\s*/i.exec(rawText);
      if (coalescedMatch) {
        const parsed = Number.parseInt(coalescedMatch[1], 10);
        if (Number.isFinite(parsed) && parsed >= 2) {
          coalescedCount = parsed;
        }
        rawText = rawText
          .slice(coalescedMatch[0].length)
          .replace(/^以下是收到的\s*\d+\s*条连续语音消息[^\n]*\n?/u, "");
      }
      return {
        ...base,
        kind: "user",
        text: truncate(rawText, TEXT_LIMIT),
        ...(images.length > 0 ? { images } : {}),
        ...(coalescedCount ? { coalescedCount } : {}),
      };
    }
    case "assistant/message": {
      const msg = (data.message ?? {}) as { content?: Array<Record<string, unknown>> };
      const blocks = Array.isArray(msg.content) ? msg.content : [];
      const rawAssistantText = blocks
        .filter((b) => b.type === "text")
        .map((b) => String(b.text ?? ""))
        .join("\n");
      const trimmedUpper = rawAssistantText.trim().toUpperCase();
      const text =
        trimmedUpper === "[CONTINUE]" || trimmedUpper === "[[CONTINUE]]"
          ? "（继续当前播报）"
          : trimmedUpper === "[SILENT]" || trimmedUpper === "[[SILENT]]"
            ? "（静默完成动作）"
            : rawAssistantText;
      const reasoning = blocks
        .filter((b) => b.type === "reasoning")
        .map((b) => String(b.text ?? ""))
        .join("\n");
      const calls: DisplayToolCall[] = blocks
        .filter((b) => b.type === "tool-call")
        .map((b) => ({
          id: String(b.id ?? ""),
          name: String(b.name ?? ""),
          args: truncate(b.arguments, ARGS_LIMIT),
        }));
      return {
        ...base,
        kind: "assistant",
        turn: typeof data.turn === "number" ? data.turn : undefined,
        step: typeof data.step === "number" ? data.step : undefined,
        text: truncate(text, TEXT_LIMIT),
        reasoning: truncate(reasoning, TEXT_LIMIT),
        calls,
      };
    }
    case "tool/result": {
      const msg = (data.message ?? {}) as Record<string, unknown>;
      const images = imagesOf(msg.content);
      return {
        ...base,
        kind: "tool",
        callId: String(msg.toolCallId ?? ""),
        error: Boolean(msg.isError),
        text: truncate(textOf(msg.content), TEXT_LIMIT),
        ...(images.length > 0 ? { images } : {}),
      };
    }
    case "turn/start":
      return {
        ...base,
        kind: "turn",
        phase: "start",
        turn: typeof data.turn === "number" ? data.turn : undefined,
      };
    case "turn/end": {
      const reason = data.reason as { kind?: string; error?: { message?: string } } | undefined;
      return {
        ...base,
        kind: "turn",
        phase: "end",
        turn: typeof data.turn === "number" ? data.turn : undefined,
        reason: reason?.kind ?? null,
        error: reason?.error?.message ?? null,
      };
    }
    case "approval/asked":
      return {
        ...base,
        kind: "approval",
        phase: "asked",
        id: String(data.id ?? ""),
        toolName: data.toolName ? String(data.toolName) : null,
        callId: data.callId ? String(data.callId) : null,
        reason: truncate(data.reason ?? "", 500),
      };
    case "approval/decided": {
      const outcome = (data.outcome as { kind?: string } | undefined)?.kind ?? data.kind ?? data.decision;
      return {
        ...base,
        kind: "approval",
        phase: "decided",
        id: String(data.id ?? ""),
        outcome: outcome ? String(outcome) : null,
      };
    }
    default:
      return null;
  }
}

interface RecentTurnSummary {
  readonly role: "user" | "assistant";
  readonly text: string;
  readonly time?: number;
}

interface TrackedSession {
  sessionId: string;
  items: ConsoleDisplayItem[];
  recentTurns: RecentTurnSummary[];
  seqs: Set<number>;
  last: number;
  hasMore: boolean;
  running: boolean;
  preset: string | null;
  abort: AbortController;
  waiters: Set<() => void>;
  error: string | null;
  mailbox: UtteranceMailbox;
}

export const name = "ohmybeni-console";
export const inject = ["sessionController"];

/**
 * Same-Host Console Bridge Plugin (`@ohmybeni/clawspine-beni/console`):
 * Lets OhMyBeni Dashboard embed a crisp native Agent Console on the main page while sharing
 * the EXACT same DSH Host and session as the standalone full DSH Agent view!
 */
export function apply(
  ctx: CordisLikeContext & { sessionController?: SessionControllerLike },
  config: ConsoleBridgeConfig = {},
): void {
  const sessionController =
    (ctx.sessionController ?? ctx.get?.("sessionController")) as SessionControllerLike | undefined;
  if (!sessionController) return;

  const port = Number(process.env.OHMYBENI_CONSOLE_PORT ?? config.port ?? 0);
  const token = process.env.OHMYBENI_CONSOLE_TOKEN ?? config.token ?? "";
  const fallbackPreset = config.preset ?? "beni-companion";
  const dshHome = process.env.DSH_HOME || path.join(os.homedir(), ".dsh");
  const stateFile = path.join(dshHome, "ohmybeni-console.json");
  const cwd = process.cwd();

  let current: TrackedSession | null = null;
  let opening: Promise<TrackedSession | null> | null = null;
  const sessionWaiters = new Set<() => void>();
  let mailboxDefaults = resolveMailboxConfig(config.mailbox);

  const defaultMailboxSnapshot = (): MailboxStatusSnapshot => ({
    config: {
      ttlMs: mailboxDefaults.ttlMs,
      ttlSecs: Math.round(mailboxDefaults.ttlMs / 1000),
      idleCoalesceMs: mailboxDefaults.idleCoalesceMs,
      maxPending: mailboxDefaults.maxPending,
    },
    running: false,
    flushing: false,
    preemptPending: false,
    pendingCount: 0,
    totalEnqueued: 0,
    totalFlushes: 0,
    totalCoalescedTurns: 0,
    totalCoalescedUtterances: 0,
    totalDroppedExpired: 0,
    totalPreemptions: 0,
    lastFlush: null,
  });

  const service = <T,>(svcName: string): T | null => {
    try {
      return (ctx.get?.(svcName) as T | undefined) ?? null;
    } catch {
      return null;
    }
  };

  // Only the managed, token-protected console can initiate account linking.
  // Let the same pi-ai adapter that owns DSH's credential store send and refresh
  // Responses requests. The route exists only while the grant is present.
  const profile = process.env.OHMYBENI_DSH_PROFILE;
  const account = token && profile && /^[\w-][\w.-]*$/.test(profile) ? new ChatGPTAccount({
    credentials: () => service("credentials"),
    profileDir: path.join(dshHome, "profiles", profile),
  }) : null;
  const openaiEndpoint = "https://api.openai.com/v1";
  let withdraw: (() => void) | undefined;
  let disposed = false;
  let managedOpenAI = false;
  let catalogCache: {
    version: number;
    result: Promise<AccountChoices>;
    expiresAt?: number;
  } | undefined;
  let hasGrant = false;
  // A profile reload can change provider precedence while we are signed in.
  // Never let a third-party OpenAI-compatible endpoint receive this grant.
  if (account) ctx.on?.("llm-pi-ai/request-headers", (request, _headers, next) => {
    const destination = request as { provider: string; baseURL: string };
    if (hasGrant && destination.provider === "openai" && destination.baseURL !== openaiEndpoint) {
      throw new Error("ChatGPT requires the OpenAI Responses endpoint.");
    }
    return (next as () => unknown)();
  });
  const checkAccount = async (): Promise<ChatGPTStatus> => {
    const providers = service<PiProviders>("piAiProviders");
    const llm = service<{ listProviders(): Array<{ id: string }> }>("llm");
    if (!account || disposed || !providers?.register || !llm?.listProviders) return { state: "unavailable" };
    const status = await account.status();
    if (disposed) return { state: "unavailable" };
    hasGrant = status.state === "connected";
    // Avoid replacing an existing DSH route, including ones using an API key
    // from the environment rather than an inline credential record.
    if (!withdraw && llm.listProviders().some(p => p.id === "openai")) {
      managedOpenAI = false;
      return { state: "conflict" };
    }
    managedOpenAI = status.state !== "conflict";
    if (hasGrant) {
      withdraw ??= providers.register("openai", {
        displayName: "ChatGPT",
        baseURL: openaiEndpoint,
      });
    } else if (withdraw) {
      withdraw();
      withdraw = undefined;
      catalogCache = undefined;
    }
    return status;
  };

  // Serialize store reads with startup and sign-out so an old status cannot
  // restore a withdrawn route after a more recent disconnect.
  let checking = Promise.resolve();
  const syncAccount = () => {
    const result = checking.then(checkAccount);
    checking = result.then(() => {}, () => {});
    return result;
  };

  const readSaved = (): { sessions?: Record<string, string> } => {
    try {
      return (JSON.parse(readFileSync(stateFile, "utf8")) as { sessions?: Record<string, string> }) ?? {};
    } catch {
      return {};
    }
  };

  const savedSession = (): string | null => readSaved().sessions?.[cwd] ?? null;

  const saveSession = (id: string) => {
    const saved = readSaved();
    const sessions = { ...(saved.sessions ?? {}), [cwd]: id };
    try {
      writeFileSync(stateFile, `${JSON.stringify({ sessions }, null, 2)}\n`);
    } catch {
      // non-fatal
    }
  };

  const notify = (state: TrackedSession) => {
    for (const wake of state.waiters) wake();
    state.waiters.clear();
  };

  const notifySession = () => {
    for (const wake of sessionWaiters) wake();
    sessionWaiters.clear();
  };

  const closeState = (state: TrackedSession | null) => {
    if (!state) return;
    state.mailbox.dispose();
    state.abort.abort();
    notify(state);
  };

  const addEvent = (state: TrackedSession, event: Record<string, unknown> | undefined, live: boolean) => {
    if (!event || typeof event.seq !== "number" || state.seqs.has(event.seq)) return;
    state.seqs.add(event.seq);
    state.last = Math.max(state.last, event.seq);
    const item = toConsoleDisplayItem(event);
    if (!item) return;
    if (item.kind === "turn") {
      state.running = item.phase === "start";
      if (live) {
        if (item.phase === "start") {
          state.mailbox.onTurnStart();
        } else if (item.phase === "end") {
          state.mailbox.onTurnEnd();
        }
      }
    } else if ((item.kind === "user" || item.kind === "assistant") && item.text?.trim()) {
      const compact = item.text.replace(/\s+/g, " ").trim().slice(0, 140);
      if (compact) {
        state.recentTurns.push({ role: item.kind, text: compact, time: item.time });
        if (state.recentTurns.length > 6) {
          state.recentTurns.splice(0, state.recentTurns.length - 6);
        }
      }
    }
    state.items.push(item);
    if (state.items.length > KEEP_ITEMS) {
      state.items.splice(0, state.items.length - KEEP_ITEMS);
      state.hasMore = true;
    }
  };

  const openSessionStream = (sessionId: string): Promise<TrackedSession> => {
    const abort = new AbortController();
    let stateRef: TrackedSession | null = null;
    const mailbox = new UtteranceMailbox(
      {
        onFlush: async (packaged) => {
          await sessionController.prompt(
            {
              requestId: packaged.requestId,
              sessionId,
              mode: "queue",
              content: [{ type: "text", text: packaged.promptText }],
              clientTimeZone: packaged.timeZone,
            },
            abort.signal,
          );
          if (stateRef) notify(stateRef);
        },
        onCancelTurn: () => {
          sessionController.cancel({ sessionId });
        },
        onError: (err) => {
          if (stateRef && !abort.signal.aborted) {
            stateRef.error = String(err instanceof Error ? err.message : err);
            notify(stateRef);
          }
        },
      },
      mailboxDefaults,
    );
    const state: TrackedSession = {
      sessionId,
      items: [],
      recentTurns: [],
      seqs: new Set(),
      last: 0,
      hasMore: false,
      running: false,
      preset: null,
      abort,
      waiters: new Set(),
      error: null,
      mailbox,
    };
    stateRef = state;
    return new Promise((resolve, reject) => {
      void (async () => {
        let settled = false;
        try {
          const frames = sessionController.follow(
            {
              address: { kind: "session", sessionId },
              maxMessages: 400,
              turnWindow: { minMessages: 40, minTurns: 2 },
            },
            state.abort.signal,
          );
          for await (const frame of frames) {
            if (frame.type === "snapshot") {
              for (const rec of frame.records ?? []) addEvent(state, rec.event ?? rec, false);
              state.mailbox.syncRunning(state.running);
              state.hasMore = Boolean(frame.hasMore);
              if (!settled) {
                settled = true;
                resolve(state);
              }
            } else if (frame.type === "event") {
              addEvent(state, frame.event, true);
            } else {
              continue;
            }
            notify(state);
          }
        } catch (err) {
          if (state.abort.signal.aborted) return;
          state.error = String(err instanceof Error ? err.message : err);
          if (!settled) {
            settled = true;
            reject(err);
          }
          notify(state);
        }
      })();
    });
  };

  const readFacts = async (sessionId: string, signal?: AbortSignal) => {
    try {
      const read = await sessionController.projections(
        { sessionId },
        signal ?? AbortSignal.timeout(10_000),
      );
      const values = read?.values ?? {};
      const sel = (values.modelSelection ?? {}) as { next?: unknown; lastUsed?: unknown };
      const meta = (values.sessionListMetadata ?? {}) as { blank?: boolean };
      return {
        preset: typeof values.agentPreset === "string" ? values.agentPreset : null,
        model: sel.next ?? sel.lastUsed ?? null,
        blank: meta.blank !== false,
      };
    } catch {
      return { preset: null, model: null, blank: true };
    }
  };

  const selectSession = async (sessionId: string): Promise<TrackedSession> => {
    const previous = current;
    const state = await Promise.race([
      openSessionStream(sessionId),
      new Promise<never>((_, rej) => setTimeout(() => rej(new Error("follow timeout")), 20_000)),
    ]);
    if (previous !== state) closeState(previous);
    state.preset = (await readFacts(sessionId)).preset ?? state.preset;
    current = state;
    saveSession(sessionId);
    const beniHost = service<{ eventBridge?: { setActiveSession?: (id: string) => void } }>("beniHost");
    beniHost?.eventBridge?.setActiveSession?.(sessionId);
    notifySession();
    return state;
  };

  const createSession = async (agentPreset?: string): Promise<TrackedSession> => {
    const reuse =
      current && !current.error && current.items.length === 0 && (await readFacts(current.sessionId)).blank
        ? current.sessionId
        : undefined;
    const created = await sessionController.create({
      cwd,
      ...(agentPreset ? { agentPreset } : {}),
      ...(reuse ? { sessionId: reuse } : {}),
    });
    const state = await selectSession(created.sessionId);
    if (created.agentPreset) state.preset = created.agentPreset;
    return state;
  };

  const ensureSession = async (create: boolean): Promise<TrackedSession | null> => {
    if (current && !current.error) return current;
    if (opening) return opening;
    opening = (async () => {
      const saved = savedSession();
      if (saved) {
        try {
          return await selectSession(saved);
        } catch {
          // stale or deleted session -> create fresh if requested
        }
      }
      return create ? await createSession(fallbackPreset) : null;
    })();
    try {
      return await opening;
    } finally {
      opening = null;
    }
  };

  const stateOf = (state: TrackedSession | null) => ({
    sessionId: state?.sessionId ?? null,
    running: Boolean(state?.running || state?.mailbox.isRunning()),
    error: state?.error ?? null,
    preset: state?.preset ?? null,
    mailbox: state ? state.mailbox.status() : defaultMailboxSnapshot(),
    recentTurns: state ? state.recentTurns.slice(-4) : [],
  });

  const getOptions = async (signal?: AbortSignal) => {
    const presetsSvc = service<AgentPresetsLike>("agentPresets");
    const modelsSvc = service<{ catalog(): Promise<ConsoleModelCatalog> }>("modelController");
    const readCatalog = async (): Promise<ConsoleModelCatalog> => {
      if (modelsSvc) return modelsSvc.catalog();
      if (sessionController.modelCatalog) return sessionController.modelCatalog();
      return { error: "DSH model catalog unavailable" };
    };
    const [roster, catalog, facts] = await Promise.all([
      presetsSvc ? presetsSvc.list().catch(() => []) : Promise.resolve([]),
      readCatalog()
        .catch((err): ConsoleModelCatalog => ({ error: String(err instanceof Error ? err.message : err) })),
      current && !current.error
        ? readFacts(current.sessionId, signal)
        : Promise.resolve({ preset: null, model: null, blank: true }),
    ]);

    const models: Array<{
      provider: string;
      providerName: string;
      chatgpt?: boolean;
      id: string;
      name: string;
      efforts: Array<{ id: string; name: string }>;
      defaultEffort: string | null;
    }> = [];
    for (const group of catalog.groups ?? []) {
      for (const m of group.models ?? []) {
        models.push({
          provider: group.id,
          providerName: group.name,
          ...(group.id === "openai" ? { chatgpt: managedOpenAI } : {}),
          id: m.id,
          name: m.name,
          efforts: (m.reasoning?.efforts ?? []).map((e) => ({ id: e.id, name: e.name })),
          defaultEffort: m.reasoning?.defaultEffort ?? null,
        });
      }
    }

    return {
      ...stateOf(current),
      presets: (roster ?? []).map((row) => ({
        id: row.id,
        name: row.name || row.id,
        description: row.description || "",
        failed: Boolean(row.broken || row.failure || row.error || row.diagnostic),
      })),
      defaultPreset: presetsSvc?.defaultId ?? fallbackPreset,
      preset: facts.preset ?? current?.preset ?? null,
      models,
      defaultModel: catalog.default ?? null,
      model: facts.model ?? catalog.default ?? null,
      modelError:
        catalog.error ??
        (catalog.failures ?? []).map((f) => `${f.name}: ${f.message}`).join("；") ??
        null,
    };
  };

  type Options = Awaited<ReturnType<typeof getOptions>>;
  type AccountChoices = {
    models: Pick<Options["models"][number], "id" | "name" | "efforts" | "defaultEffort">[];
    unsupported?: ChatGPTModels["models"];
    error?: string;
  };
  const catalogError = "Could not load the models available to this ChatGPT account.";
  const readChoices = async (source: ChatGPTAccount, options?: Options): Promise<AccountChoices> => {
    const [available, installed] = await Promise.all([source.models(), options ?? getOptions()]);
    if (available.error) return { models: [], error: available.error };
    const supported = new Map(installed.models.filter(m => m.provider === "openai").map(m => [m.id, m]));
    if (!supported.size && installed.modelError) return { models: [], error: catalogError };
    // The account can offer a model before its installed pi-ai descriptor
    // supports Beni's tools. Show it separately in Settings.
    const unsupported = available.models.filter(m => !supported.has(m.id));
    const models = available.models.flatMap(({ id, name }) => {
      const model = supported.get(id);
      return model ? [{ id, name, efforts: model.efforts, defaultEffort: model.defaultEffort }] : [];
    });
    return { models, ...(unsupported.length ? { unsupported } : {}) };
  };

  // /model is also called on every voice turn. Reuse the verified intersection
  // for the current grant and share an in-flight refresh with the picker.
  const accountChoices = async (refresh = false, options?: Options): Promise<AccountChoices> => {
    if (!account || disposed || !withdraw) return { models: [] };
    const version = account.modelVersion;
    if (!catalogCache || catalogCache.version !== version ||
        (catalogCache.expiresAt !== undefined && (refresh || Date.now() >= catalogCache.expiresAt))) {
      catalogCache = { version, result: readChoices(account, options).catch(() => ({ models: [], error: catalogError })) };
    }
    const cached = catalogCache;
    const result = await cached.result;
    if (disposed || !withdraw || cached !== catalogCache || version !== account.modelVersion) return { models: [] };
    cached.expiresAt ??= Date.now() + (result.error ? 10_000 : 300_000);
    return result;
  };

  const getSessions = async (signal?: AbortSignal) => {
    const listed = await sessionController.list({}, signal);
    const currentId = current && !current.error ? current.sessionId : null;
    const items = (listed?.items ?? [])
      .filter(
        (item) =>
          item.origin !== "subagent" &&
          (!item.cwd || item.cwd === cwd) &&
          (!item.blank || item.sessionId === currentId),
      )
      .sort((a, b) => (b.updatedAt ?? 0) - (a.updatedAt ?? 0))
      .slice(0, SESSIONS_MAX)
      .map((item) => {
        const values = item.projections?.values ?? {};
        return {
          sessionId: item.sessionId,
          title: typeof values.title === "string" ? values.title : null,
          updatedAt: item.updatedAt ?? null,
          running: Boolean(item.running),
          preset: typeof values.agentPreset === "string" ? values.agentPreset : null,
        };
      });
    if (currentId && !items.some((i) => i.sessionId === currentId)) {
      items.unshift({
        sessionId: currentId,
        title: null,
        updatedAt: null,
        running: Boolean(current?.running),
        preset: current?.preset ?? null,
      });
    }
    return { sessionId: currentId, items };
  };

  const getEvents = async (url: URL, state: TrackedSession, signal: AbortSignal) => {
    const before = url.searchParams.get("before");
    if (before !== null) {
      const page = await sessionController.events(
        {
          address: { kind: "session", sessionId: state.sessionId },
          beforeSeq: Number(before),
          maxMessages: 200,
          turnWindow: { minMessages: 30, minTurns: 1 },
        },
        signal,
      );
      const items = (page.records ?? [])
        .map((rec) => toConsoleDisplayItem(rec.event ?? rec))
        .filter((x): x is ConsoleDisplayItem => x !== null);
      return { ...stateOf(state), items, hasMore: Boolean(page.hasMore), cursor: state.last };
    }

    const afterText = url.searchParams.get("after");
    if (afterText === null) {
      return {
        ...stateOf(state),
        items: state.items.slice(-INITIAL_ITEMS),
        hasMore: state.hasMore || state.items.length > INITIAL_ITEMS,
        cursor: state.last,
      };
    }

    const after = Number(afterText) || 0;
    const wait = Math.min(Math.max(Number(url.searchParams.get("wait")) || 0, 0), WAIT_MAX_S);
    const newer = () => state.items.filter((i) => i.seq > after);
    if (newer().length === 0 && wait > 0 && state.last <= after) {
      await new Promise<void>((resolve) => {
        const timer = setTimeout(resolve, wait * 1000);
        const wake = () => {
          clearTimeout(timer);
          resolve();
        };
        state.waiters.add(wake);
        signal.addEventListener("abort", wake, { once: true });
      });
      await new Promise((r) => setTimeout(r, BATCH_MS));
    }
    return { ...stateOf(state), items: newer(), cursor: Math.max(state.last, after) };
  };

  const reply = (res: http.ServerResponse, status: number, value: unknown) => {
    const data = Buffer.from(JSON.stringify(value));
    res.writeHead(status, {
      "Content-Type": "application/json; charset=utf-8",
      "Content-Length": data.length,
      "Cache-Control": "no-store",
    });
    res.end(data);
  };

  const readBody = (req: http.IncomingMessage, maxBytes = BODY_MAX): Promise<Record<string, unknown>> =>
    new Promise((resolve, reject) => {
      const chunks: Buffer[] = [];
      let size = 0;
      req.on("data", (chunk: Buffer) => {
        size += chunk.length;
        if (size > maxBytes) {
          reject(new Error("body too large"));
          req.destroy();
        } else {
          chunks.push(chunk);
        }
      });
      req.on("end", () => {
        try {
          resolve(chunks.length ? (JSON.parse(Buffer.concat(chunks).toString("utf8")) as Record<string, unknown>) : {});
        } catch (err) {
          reject(err);
        }
      });
      req.on("error", reject);
    });

  const handle = async (req: http.IncomingMessage, res: http.ServerResponse) => {
    const url = new URL(req.url ?? "/", "http://127.0.0.1");
    if (token && req.headers["x-ohmybeni-console-token"] !== token) {
      return reply(res, 403, { error: "console token required" });
    }
    const abort = new AbortController();
    res.on("close", () => abort.abort());
    try {
      if (req.method === "POST" && url.pathname === "/chatgpt") {
        if (!account || !service<PiProviders>("piAiProviders")?.register) {
          return reply(res, 200, { state: "unavailable" });
        }
        const { action } = await readBody(req);
        try {
          switch (action) {
            case "status":
              return reply(res, 200, await syncAccount());
            case "start": {
              const status = await syncAccount();
              if (["connected", "conflict", "unavailable"].includes(status.state)) return reply(res, 200, status);
              try {
                return reply(res, 200, { state: "pending", ...await account.start() });
              } catch {
                // Only the account's sanitized status is safe for a browser response.
                return reply(res, 200, await account.status());
              }
            }
            case "cancel":
              return reply(res, 200, await account.cancel());
            case "disconnect": {
              const status = await account.disconnect();
              if (status.state === "disconnected" || status.state === "conflict") await syncAccount();
              return reply(res, 200, status);
            }
            case "models": {
              if ((await syncAccount()).state !== "connected") return reply(res, 200, { models: [] });
              return reply(res, 200, await accountChoices(true));
            }
            default:
              return reply(res, 400, { error: "Unknown account action" });
          }
        } catch {
          return reply(res, 200, { state: "failed", error: "ChatGPT account operation failed." });
        }
      }
      if (req.method === "GET" && url.pathname === "/attachment") {
        const hex = normalizeAttachmentHex(url.searchParams.get("id"));
        if (!hex) return reply(res, 400, { error: "invalid attachment id" });
        const objPath = path.join(dshHome, "attachments", "v1", "objects", hex.slice(0, 2), hex);
        try {
          const data = readFileSync(objPath);
          const mime = sniffImageMime(data, safeImageMime(url.searchParams.get("type")));
          res.writeHead(200, {
            "Content-Type": mime,
            "Content-Length": data.length,
            "Cache-Control": "private, max-age=3600",
            "X-Content-Type-Options": "nosniff",
          });
          res.end(data);
          return;
        } catch {
          return reply(res, 404, { error: "attachment not found" });
        }
      }
      if (req.method === "GET" && url.pathname === "/state") {
        return reply(res, 200, stateOf(await ensureSession(false)));
      }
      if (req.method === "GET" && url.pathname === "/mailbox") {
        const state = await ensureSession(false);
        return reply(res, 200, {
          sessionId: state?.sessionId ?? null,
          mailbox: state ? state.mailbox.status() : defaultMailboxSnapshot(),
        });
      }
      if (req.method === "POST" && url.pathname === "/mailbox/config") {
        const body = await readBody(req);
        const ttlMs =
          typeof body.ttlMs === "number"
            ? body.ttlMs
            : typeof body.ttlSecs === "number"
              ? body.ttlSecs * 1000
              : typeof body.ttl_secs === "number"
                ? body.ttl_secs * 1000
                : undefined;
        const idleCoalesceMs =
          typeof body.idleCoalesceMs === "number"
            ? body.idleCoalesceMs
            : typeof body.idle_coalesce_ms === "number"
              ? body.idle_coalesce_ms
              : undefined;
        const maxPending =
          typeof body.maxPending === "number"
            ? body.maxPending
            : typeof body.max_pending === "number"
              ? body.max_pending
              : undefined;
        const patch: UtteranceMailboxConfig = {
          ...(ttlMs !== undefined ? { ttlMs } : {}),
          ...(idleCoalesceMs !== undefined ? { idleCoalesceMs } : {}),
          ...(maxPending !== undefined ? { maxPending } : {}),
        };
        mailboxDefaults = resolveMailboxConfig({ ...mailboxDefaults, ...patch });
        if (current) {
          current.mailbox.updateConfig(patch);
          notify(current);
        }
        return reply(res, 200, {
          ok: true,
          sessionId: current?.sessionId ?? null,
          mailbox: current ? current.mailbox.status() : defaultMailboxSnapshot(),
        });
      }
      if (req.method === "GET" && url.pathname === "/events") {
        let state = await ensureSession(false);
        const wait = Math.min(Math.max(Number(url.searchParams.get("wait")) || 0, 0), WAIT_MAX_S);
        if (!state && wait > 0 && url.searchParams.has("after")) {
          await new Promise<void>((resolve) => {
            const timer = setTimeout(resolve, wait * 1000);
            const wake = () => {
              clearTimeout(timer);
              resolve();
            };
            sessionWaiters.add(wake);
            abort.signal.addEventListener("abort", wake, { once: true });
          });
          state = await ensureSession(false);
        }
        if (!state) return reply(res, 200, { ...stateOf(null), items: [], hasMore: false, cursor: 0 });
        return reply(res, 200, await getEvents(url, state, abort.signal));
      }
      if (req.method === "POST" && url.pathname === "/prompt") {
        const body = await readBody(req);
        const text = typeof body.text === "string" ? body.text.trim() : "";
        if (!text) return reply(res, 400, { error: "消息为空" });
        const speakingText =
          typeof body.speakingText === "string"
            ? body.speakingText.replace(/[\[\]\r\n]+/g, " ").trim().slice(0, 100)
            : "";
        const rawSpeaker =
          typeof body.speaker === "string" && body.speaker.trim()
            ? body.speaker
            : typeof body.speakerName === "string"
              ? body.speakerName
              : "";
        const speaker = rawSpeaker.trim() || undefined;
        const tone = typeof body.tone === "string" ? body.tone.trim() : undefined;
        const priority: UtterancePriority =
          body.priority === "preempt" || body.mode === "steer"
            ? "preempt"
            : body.priority === "urgent"
              ? "urgent"
              : "normal";
        const bypassCoalesce =
          typeof body.bypassCoalesce === "boolean"
            ? body.bypassCoalesce
            : body.source !== "voice";
        const receivedAtMs =
          typeof body.receivedAtMs === "number"
            ? body.receivedAtMs
            : typeof body.received_at_ms === "number"
              ? body.received_at_ms
              : undefined;
        const state = await ensureSession(true);
        if (!state) return reply(res, 503, { error: "无法创建会话" });
        const enqueued = state.mailbox.enqueue({
          text,
          speaker,
          tone,
          speakingText: speakingText || undefined,
          receivedAtMs,
          priority,
          timeZone: typeof body.timeZone === "string" ? body.timeZone : undefined,
          requestId: consoleRequestId(
            typeof body.requestId === "string" && body.requestId ? body.requestId : randomUUID(),
            body.source, body.replyLanguage,
          ),
          bypassCoalesce,
        });
        notify(state);
        if (enqueued.flushPromise) {
          await enqueued.flushPromise;
        }
        return reply(res, 200, {
          accepted: enqueued.accepted,
          sessionId: state.sessionId,
          queued: enqueued.queued,
          pendingCount: enqueued.pendingCount,
          coalesced: enqueued.coalesced,
          preempted: enqueued.preempted,
          droppedExpired: enqueued.droppedExpired,
        });
      }
      if (req.method === "GET" && url.pathname === "/options") {
        // The model picker can open before /events. Restore the saved session
        // before exposing a catalog default as the user's current selection.
        await ensureSession(false);
        const status = await syncAccount();
        const options = await getOptions(abort.signal);
        if (managedOpenAI) {
          const choices: AccountChoices = status.state === "connected" ? await accountChoices(false, options) : { models: [] };
          const eligible = new Set(choices.models.map(m => m.id));
          options.models = options.models.filter(m => m.provider !== "openai" || eligible.has(m.id));
          if (choices.error && !options.modelError) options.modelError = choices.error;
        }
        return reply(res, 200, options);
      }
      if (req.method === "POST" && url.pathname === "/model") {
        const body = await readBody(req);
        if (typeof body.provider !== "string" || typeof body.model !== "string") {
          return reply(res, 400, { error: "需要 provider 与 model" });
        }
        if (body.provider === "openai") {
          const status = await syncAccount();
          if (managedOpenAI && (status.state !== "connected" || !(await accountChoices()).models.some(m => m.id === body.model))) {
            return reply(res, 409, { error: "Check ChatGPT sign-in and model selection." });
          }
        }
        const state = await ensureSession(true);
        if (!state) return reply(res, 503, { error: "会话不可用" });
        const selected = await sessionController.selectModel({
          sessionId: state.sessionId,
          provider: body.provider,
          model: body.model,
          ...(typeof body.reasoningEffort === "string" && body.reasoningEffort
            ? { reasoningEffort: body.reasoningEffort }
            : {}),
        });
        return reply(res, 200, { ...stateOf(state), model: selected.selected });
      }
      if (req.method === "POST" && url.pathname === "/llm/stream") {
        const body = await readBody(req, 8 * 1024 * 1024);
        const provider = typeof body.provider === "string" ? body.provider.trim() : "";
        const model = typeof body.model === "string" ? body.model.trim() : "";
        const system = typeof body.system === "string" ? body.system : undefined;
        const text = typeof body.text === "string" ? body.text : "";
        const imagesRaw = Array.isArray(body.images) ? body.images : [];
        const reasoningEffort =
          typeof body.reasoningEffort === "string" && body.reasoningEffort.trim() && body.reasoningEffort !== "none"
            ? body.reasoningEffort.trim()
            : undefined;
        const maxTokens =
          typeof body.maxTokens === "number" && Number.isFinite(body.maxTokens)
            ? Math.max(16, Math.min(2048, Math.round(body.maxTokens)))
            : 96;
        if (!provider || !model) {
          return reply(res, 400, { error: "需要 provider 与 model" });
        }
        if (provider === "openai") {
          const status = await syncAccount();
          if (managedOpenAI && status.state !== "connected") {
            return reply(res, 409, { error: "尚未登录 ChatGPT 账号，请先在设置中完成 OAuth 登录" });
          }
        }
        const llm = service<{
          stream?(opts: Record<string, unknown>): AsyncIterable<Record<string, unknown>>;
        }>("llm");
        if (!llm || typeof llm.stream !== "function") {
          return reply(res, 503, { error: "当前 DSH 实例未暴露 llm.stream 服务" });
        }
        const attachments = service<{
          saveImage?(input: { data: Uint8Array; mediaType: string; name?: string }): Promise<Record<string, unknown>>;
        }>("attachments");
        const content: Array<Record<string, unknown>> = [{ type: "text", text }];
        const ephemeralPaths: string[] = [];
        try {
          for (let i = 0; i < Math.min(imagesRaw.length, 4); i++) {
            const raw = imagesRaw[i];
            if (typeof raw !== "string" || !raw.trim()) continue;
            const b64 = raw.trim().replace(/^data:image\/[^;]+;base64,/i, "");
            const buf = Buffer.from(b64, "base64");
            if (buf.length < 4 || typeof attachments?.saveImage !== "function") continue;
            const mime = sniffImageMime(buf, "image/jpeg");
            const preHex = createHash("sha256").update(buf).digest("hex");
            const preObjPath = path.join(dshHome, "attachments", "v1", "objects", preHex.slice(0, 2), preHex);
            const existedBefore = existsSync(preObjPath);
            const ref = await attachments.saveImage({
              data: new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength),
              mediaType: mime,
              name: `stream-ephemeral-${i}.jpg`,
            });
            const hex = normalizeAttachmentHex(ref?.attachmentId ?? ref?.id);
            if (hex && !existedBefore) {
              const objPath = path.join(dshHome, "attachments", "v1", "objects", hex.slice(0, 2), hex);
              if (existsSync(objPath) && !ephemeralPaths.includes(objPath)) {
                ephemeralPaths.push(objPath);
              }
            }
            content.push({ type: "image", attachment: ref });
          }

          res.writeHead(200, {
            "Content-Type": "text/event-stream; charset=utf-8",
            "Cache-Control": "no-cache, no-store",
            Connection: "keep-alive",
            "X-Accel-Buffering": "no",
          });
          res.flushHeaders?.();

          const stream = llm.stream({
            provider,
            model,
            ...(system ? { system } : {}),
            messages: [{ role: "user", content }],
            ...(reasoningEffort ? { reasoningEffort } : {}),
            temperature: 0.1,
            maxTokens,
            signal: abort.signal,
            purpose: "streaming-reflex",
          });
          for await (const chunk of stream) {
            if (abort.signal.aborted || res.writableEnded) break;
            if (chunk?.type === "text-delta" && typeof chunk.text === "string" && chunk.text) {
              res.write(`data: ${JSON.stringify({ delta: chunk.text })}\n\n`);
            } else if (chunk?.type === "finish") {
              const reason = chunk.reason as string | { type?: string; message?: string } | undefined;
              const isErr =
                reason === "error" ||
                (reason && typeof reason === "object" && (reason.type === "error" || Boolean(reason.message)));
              if (isErr) {
                const msg =
                  typeof reason === "object" && reason?.message
                    ? String(reason.message)
                    : "DSH 流式推理失败";
                res.write(`data: ${JSON.stringify({ error: msg })}\n\n`);
              }
            }
          }
          if (!res.writableEnded) {
            res.write("data: [DONE]\n\n");
            res.end();
          }
        } catch (err) {
          if (!res.headersSent) {
            return reply(res, 500, { error: String(err instanceof Error ? err.message : err) });
          }
          if (!res.writableEnded && !abort.signal.aborted) {
            res.write(`data: ${JSON.stringify({ error: String(err instanceof Error ? err.message : err) })}\n\n`);
            res.end();
          }
        } finally {
          for (const p of ephemeralPaths) {
            try {
              unlinkSync(p);
            } catch {
              // Ignore already-removed ephemeral attachment
            }
          }
        }
        return;
      }
      if (req.method === "POST" && url.pathname === "/cancel") {
        const state = await ensureSession(false);
        if (!state) return reply(res, 200, { accepted: false, sessionId: null });
        const clearedPending = state.mailbox.clearPending();
        sessionController.cancel({ sessionId: state.sessionId });
        notify(state);
        return reply(res, 200, { accepted: true, sessionId: state.sessionId, clearedPending });
      }
      if (req.method === "POST" && url.pathname === "/new") {
        const body = await readBody(req);
        const state = await createSession(
          typeof body.preset === "string" && body.preset ? body.preset : fallbackPreset,
        );
        return reply(res, 200, stateOf(state));
      }
      if (req.method === "GET" && url.pathname === "/sessions") {
        return reply(res, 200, await getSessions(abort.signal));
      }
      if (req.method === "POST" && url.pathname === "/select") {
        const body = await readBody(req);
        if (typeof body.sessionId !== "string" || !body.sessionId) {
          return reply(res, 400, { error: "需要 sessionId" });
        }
        const list = await getSessions(abort.signal);
        if (!list.items.some((item) => item.sessionId === body.sessionId)) {
          return reply(res, 404, { error: "未找到当前工作区会话" });
        }
        return reply(res, 200, stateOf(await selectSession(body.sessionId)));
      }
      return reply(res, 404, { error: `unknown console route ${req.method} ${url.pathname}` });
    } catch (err) {
      return reply(res, 500, { error: String(err instanceof Error ? err.message : err) });
    }
  };

  const startServer = () => {
    if (account) void syncAccount().catch(() => {});
    const server = http.createServer((req, res) => {
      void handle(req, res);
    });
    server.listen(port, "127.0.0.1", () => {
      const addr = server.address();
      const boundPort = typeof addr === "object" && addr ? addr.port : port;
      console.log(`ohmybeni-console: http://127.0.0.1:${boundPort}`);
    });
    return () => {
      disposed = true;
      catalogCache = undefined;
      account?.dispose();
      withdraw?.();
      withdraw = undefined;
      server.close();
      notifySession();
      closeState(current);
      current = null;
    };
  };

  if (typeof ctx.effect === "function") {
    ctx.effect(startServer, "ohmybeni-console: embedded dashboard console bridge");
  } else {
    const stop = startServer();
    ctx.on?.("dispose", stop);
  }
}
