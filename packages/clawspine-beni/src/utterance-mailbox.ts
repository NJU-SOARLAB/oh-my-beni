import { randomUUID } from "node:crypto";

export type UtterancePriority = "normal" | "urgent" | "preempt";

export interface MailboxUtteranceInput {
  readonly text: string;
  readonly speaker?: string;
  readonly tone?: string;
  readonly speakingText?: string;
  readonly receivedAtMs?: number;
  readonly priority?: UtterancePriority;
  readonly timeZone?: string;
  readonly requestId?: string;
  readonly bypassCoalesce?: boolean;
}

export interface MailboxEntry {
  readonly id: string;
  readonly text: string;
  readonly speaker?: string;
  readonly tone?: string;
  readonly speakingText?: string;
  readonly receivedAtMs: number;
  readonly priority: UtterancePriority;
  readonly timeZone?: string;
  readonly requestId?: string;
}

export interface UtteranceMailboxConfig {
  /** Drop utterances older than TTL before flushing (default 35_000 ms, clamped 1_000..180_000). */
  readonly ttlMs?: number;
  /** Idle coalesce debounce window for normal voice utterances (default 400 ms, clamped 0..5_000). */
  readonly idleCoalesceMs?: number;
  /** Hard cap on repeated idle debounce deferral (default 2.5 * idleCoalesceMs). */
  readonly maxIdleCoalesceMs?: number;
  /** Maximum buffered pending utterances per session (default 20). */
  readonly maxPending?: number;
  /** Safety fallback timer after preempt cancel if no turn/end arrives (default 450 ms). */
  readonly preemptFallbackMs?: number;
}

export interface ResolvedMailboxConfig {
  readonly ttlMs: number;
  readonly idleCoalesceMs: number;
  readonly maxIdleCoalesceMs: number;
  readonly maxPending: number;
  readonly preemptFallbackMs: number;
}

export interface PackagedUtteranceFlush {
  readonly promptText: string;
  readonly entries: readonly MailboxEntry[];
  readonly count: number;
  readonly coalesced: boolean;
  readonly preempted: boolean;
  readonly droppedExpired: number;
  readonly timeZone?: string;
  readonly requestId: string;
}

export interface MailboxFlushSummary {
  readonly tsMs: number;
  readonly count: number;
  readonly coalesced: boolean;
  readonly preempted: boolean;
  readonly droppedExpired: number;
  readonly preview: string;
}

export interface MailboxStatusSnapshot {
  readonly config: {
    readonly ttlMs: number;
    readonly ttlSecs: number;
    readonly idleCoalesceMs: number;
    readonly maxPending: number;
  };
  readonly running: boolean;
  readonly flushing: boolean;
  readonly preemptPending: boolean;
  readonly pendingCount: number;
  readonly totalEnqueued: number;
  readonly totalFlushes: number;
  readonly totalCoalescedTurns: number;
  readonly totalCoalescedUtterances: number;
  readonly totalDroppedExpired: number;
  readonly totalPreemptions: number;
  readonly lastFlush: MailboxFlushSummary | null;
}

export interface MailboxEnqueueResult {
  readonly accepted: boolean;
  readonly queued: boolean;
  readonly pendingCount: number;
  readonly coalesced: boolean;
  readonly preempted: boolean;
  readonly droppedExpired: number;
  readonly flushPromise: Promise<MailboxFlushSummary | null> | null;
}

export interface UtteranceMailboxCallbacks {
  readonly onFlush: (packaged: PackagedUtteranceFlush) => Promise<void>;
  readonly onCancelTurn: () => void | Promise<void>;
  readonly onError?: (err: unknown) => void;
  readonly now?: () => number;
}

export const DEFAULT_MAILBOX_TTL_MS = 35_000;
export const DEFAULT_MAILBOX_IDLE_COALESCE_MS = 400;
export const DEFAULT_MAILBOX_MAX_PENDING = 20;
export const DEFAULT_MAILBOX_PREEMPT_FALLBACK_MS = 450;

function clampInt(val: number, min: number, max: number): number {
  if (!Number.isFinite(val)) return min;
  return Math.max(min, Math.min(max, Math.round(val)));
}

export function resolveMailboxConfig(cfg: UtteranceMailboxConfig = {}): ResolvedMailboxConfig {
  const ttlMs = clampInt(cfg.ttlMs ?? DEFAULT_MAILBOX_TTL_MS, 1_000, 180_000);
  const idleCoalesceMs = clampInt(cfg.idleCoalesceMs ?? DEFAULT_MAILBOX_IDLE_COALESCE_MS, 0, 5_000);
  const defaultMaxIdle = idleCoalesceMs > 0 ? Math.max(idleCoalesceMs, Math.round(idleCoalesceMs * 2.5)) : 0;
  const maxIdleCoalesceMs = clampInt(cfg.maxIdleCoalesceMs ?? defaultMaxIdle, idleCoalesceMs, 15_000);
  const maxPending = clampInt(cfg.maxPending ?? DEFAULT_MAILBOX_MAX_PENDING, 2, 100);
  const preemptFallbackMs = clampInt(
    cfg.preemptFallbackMs ?? DEFAULT_MAILBOX_PREEMPT_FALLBACK_MS,
    50,
    5_000,
  );
  return { ttlMs, idleCoalesceMs, maxIdleCoalesceMs, maxPending, preemptFallbackMs };
}

function cleanMetaTag(raw: string | undefined, maxLen: number): string {
  if (!raw) return "";
  return raw.replace(/[\[\]\r\n]+/g, " ").trim().slice(0, maxLen);
}

function isNeutralTone(tone: string): boolean {
  const lower = tone.trim().toLowerCase();
  return !lower || lower === "平静" || lower === "neutral" || lower === "normal" || lower === "calm";
}

export function formatRelativeAgeZh(ageMs: number): string {
  const clamped = Math.max(0, ageMs);
  if (clamped < 1_500) return "刚刚";
  const secs = Math.max(1, Math.round(clamped / 1_000));
  if (secs < 60) return `${secs}秒前`;
  const mins = Math.floor(secs / 60);
  const remSecs = secs % 60;
  return remSecs > 0 ? `${mins}分${remSecs}秒前` : `${mins}分钟前`;
}

function buildSpeakerToneLabel(speaker?: string, tone?: string): string {
  const sp = cleanMetaTag(speaker, 32);
  const tn = cleanMetaTag(tone, 24);
  const expressiveTone = tn && !isNeutralTone(tn) ? tn : "";
  if (sp && expressiveTone) return `${sp}·${expressiveTone}`;
  if (sp) return sp;
  if (expressiveTone) return expressiveTone;
  return "";
}

/**
 * Format 1 or more surviving buffered utterances into a single structured prompt string
 * with relative timestamps and speaker/tone metadata so the main brain acts on the latest unified intent.
 */
export function formatPackagedUtterances(
  entries: readonly MailboxEntry[],
  nowMs: number,
  opts: { preempted?: boolean; droppedExpired?: number } = {},
): PackagedUtteranceFlush {
  if (entries.length === 0) {
    throw new Error("formatPackagedUtterances requires at least one entry");
  }
  const latest = entries[entries.length - 1];
  const latestSpeaking = cleanMetaTag(latest.speakingText, 100);
  const speakingPrefix = latestSpeaking ? `[[beni-speaking:${latestSpeaking}]]\n` : "";
  const timeZone = [...entries].reverse().find((e) => e.timeZone)?.timeZone;
  const requestId = latest.requestId || randomUUID();

  if (entries.length === 1) {
    const e = entries[0];
    const ageMs = Math.max(0, nowMs - e.receivedAtMs);
    const actor = buildSpeakerToneLabel(e.speaker, e.tone);
    const parts: string[] = [];
    if (ageMs >= 3_000) parts.push(formatRelativeAgeZh(ageMs));
    if (actor) parts.push(actor);
    const line = parts.length > 0 ? `[${parts.join(" ")}] ${e.text}` : e.text;
    return {
      promptText: `${speakingPrefix}${line}`,
      entries,
      count: 1,
      coalesced: false,
      preempted: Boolean(opts.preempted),
      droppedExpired: opts.droppedExpired ?? 0,
      timeZone,
      requestId,
    };
  }

  const lines = entries.map((e) => {
    const ageLabel = formatRelativeAgeZh(nowMs - e.receivedAtMs);
    const actor = buildSpeakerToneLabel(e.speaker, e.tone);
    const tag = actor ? `${ageLabel} ${actor}` : ageLabel;
    return `[${tag}] ${e.text}`;
  });

  const header = `[[beni-coalesced:${entries.length}]]\n以下是收到的 ${entries.length} 条连续语音消息（按时间顺序，请以最新统一意图为准，忽略已被推翻的旧指令）：`;
  return {
    promptText: `${speakingPrefix}${header}\n${lines.join("\n")}`,
    entries,
    count: entries.length,
    coalesced: true,
    preempted: Boolean(opts.preempted),
    droppedExpired: opts.droppedExpired ?? 0,
    timeZone,
    requestId,
  };
}

/**
 * Session-scoped Pending Utterance Mailbox (BENI-29):
 * - Replaces per-utterance `mode: "queue"` FIFO stacking.
 * - Buffers utterances while the main DSH brain is busy (`running === true`), prunes expired entries
 *   beyond `ttlMs` (default 35 s), and flushes all surviving utterances as ONE packaged turn on `turn/end`.
 * - Coalesces rapid back-to-back idle voice utterances within `idleCoalesceMs` (default 400 ms).
 * - Handles high-priority preemption (`priority: "preempt"` / `INTERRUPT_AND_DISPATCH`) by cancelling
 *   the active turn and flushing the fresh intent immediately.
 */
export class UtteranceMailbox {
  private config: ResolvedMailboxConfig;
  private readonly callbacks: UtteranceMailboxCallbacks;
  private readonly now: () => number;

  private pending: MailboxEntry[] = [];
  private running = false;
  private flushing = false;
  private preemptPending = false;
  private turnEndedDuringFlush = false;
  private disposed = false;

  private idleTimer: ReturnType<typeof setTimeout> | null = null;
  private idleWindowStartMs: number | null = null;
  private preemptFallbackTimer: ReturnType<typeof setTimeout> | null = null;

  private totalEnqueued = 0;
  private totalFlushes = 0;
  private totalCoalescedTurns = 0;
  private totalCoalescedUtterances = 0;
  private totalDroppedExpired = 0;
  private droppedSinceLastFlush = 0;
  private totalPreemptions = 0;
  private lastFlush: MailboxFlushSummary | null = null;

  constructor(callbacks: UtteranceMailboxCallbacks, config: UtteranceMailboxConfig = {}) {
    this.callbacks = callbacks;
    this.config = resolveMailboxConfig(config);
    this.now = callbacks.now ?? (() => Date.now());
  }

  public getConfig(): ResolvedMailboxConfig {
    return this.config;
  }

  public updateConfig(patch: UtteranceMailboxConfig): ResolvedMailboxConfig {
    const merged: UtteranceMailboxConfig = {
      ttlMs: patch.ttlMs ?? this.config.ttlMs,
      idleCoalesceMs: patch.idleCoalesceMs ?? this.config.idleCoalesceMs,
      maxIdleCoalesceMs: patch.maxIdleCoalesceMs,
      maxPending: patch.maxPending ?? this.config.maxPending,
      preemptFallbackMs: patch.preemptFallbackMs ?? this.config.preemptFallbackMs,
    };
    this.config = resolveMailboxConfig(merged);
    return this.config;
  }

  /** Sync initial running state (e.g. after historical snapshot load) without firing flush side effects. */
  public syncRunning(running: boolean): void {
    this.running = running;
  }

  public isRunning(): boolean {
    return this.running;
  }

  public pendingCount(): number {
    this.pruneExpired(this.now());
    return this.pending.length;
  }

  public status(): MailboxStatusSnapshot {
    this.pruneExpired(this.now());
    return {
      config: {
        ttlMs: this.config.ttlMs,
        ttlSecs: Math.round(this.config.ttlMs / 1000),
        idleCoalesceMs: this.config.idleCoalesceMs,
        maxPending: this.config.maxPending,
      },
      running: this.running,
      flushing: this.flushing,
      preemptPending: this.preemptPending,
      pendingCount: this.pending.length,
      totalEnqueued: this.totalEnqueued,
      totalFlushes: this.totalFlushes,
      totalCoalescedTurns: this.totalCoalescedTurns,
      totalCoalescedUtterances: this.totalCoalescedUtterances,
      totalDroppedExpired: this.totalDroppedExpired,
      totalPreemptions: this.totalPreemptions,
      lastFlush: this.lastFlush,
    };
  }

  public onTurnStart(): void {
    if (this.disposed) return;
    this.running = true;
    this.clearIdleTimer();
  }

  public onTurnEnd(): void {
    if (this.disposed) return;
    this.running = false;
    this.clearPreemptFallbackTimer();
    const wasPreempt = this.preemptPending;
    this.preemptPending = false;
    if (this.flushing) {
      this.turnEndedDuringFlush = true;
      return;
    }
    if (this.pending.length > 0) {
      void this.flush(wasPreempt).catch((err) => this.callbacks.onError?.(err));
    }
  }

  public clearPending(): number {
    this.clearIdleTimer();
    this.clearPreemptFallbackTimer();
    this.preemptPending = false;
    const cleared = this.pending.length;
    this.pending = [];
    return cleared;
  }

  public dispose(): void {
    this.disposed = true;
    this.clearPending();
  }

  public enqueue(input: MailboxUtteranceInput): MailboxEnqueueResult {
    if (this.disposed) {
      return {
        accepted: false,
        queued: false,
        pendingCount: 0,
        coalesced: false,
        preempted: false,
        droppedExpired: 0,
        flushPromise: null,
      };
    }

    const nowMs = this.now();
    let droppedNow = this.pruneExpired(nowMs);
    const text = input.text.trim();
    if (!text) {
      return {
        accepted: false,
        queued: false,
        pendingCount: this.pending.length,
        coalesced: false,
        preempted: false,
        droppedExpired: droppedNow,
        flushPromise: null,
      };
    }

    const receivedAtMs =
      typeof input.receivedAtMs === "number" && Number.isFinite(input.receivedAtMs)
        ? input.receivedAtMs
        : nowMs;

    // Immediately reject an utterance that arrived already expired beyond TTL
    if (nowMs - receivedAtMs > this.config.ttlMs) {
      this.totalDroppedExpired += 1;
      droppedNow += 1;
      return {
        accepted: false,
        queued: false,
        pendingCount: this.pending.length,
        coalesced: false,
        preempted: false,
        droppedExpired: droppedNow,
        flushPromise: null,
      };
    }

    const priority: UtterancePriority = input.priority ?? "normal";
    const entry: MailboxEntry = {
      id: randomUUID(),
      text,
      speaker: cleanMetaTag(input.speaker, 32) || undefined,
      tone: cleanMetaTag(input.tone, 24) || undefined,
      speakingText: cleanMetaTag(input.speakingText, 100) || undefined,
      receivedAtMs,
      priority,
      timeZone: input.timeZone,
      requestId: input.requestId,
    };

    this.pending.push(entry);
    this.totalEnqueued += 1;
    if (this.pending.length > this.config.maxPending) {
      const normalIdx = this.pending.findIndex((e) => e.priority === "normal");
      this.pending.splice(normalIdx >= 0 ? normalIdx : 0, 1);
    }

    // 1. Preemption (`INTERRUPT_AND_DISPATCH` / explicit override / `steer`):
    //    Cancel active turn immediately and flush fresh intent as soon as turn settles.
    if (priority === "preempt") {
      this.totalPreemptions += 1;
      this.clearIdleTimer();
      if (this.running || this.flushing) {
        this.preemptPending = true;
        try {
          void Promise.resolve(this.callbacks.onCancelTurn()).catch((err) => this.callbacks.onError?.(err));
        } catch (err) {
          this.callbacks.onError?.(err);
        }
        this.armPreemptFallbackTimer();
        return {
          accepted: true,
          queued: true,
          pendingCount: this.pending.length,
          coalesced: this.pending.length >= 2,
          preempted: true,
          droppedExpired: droppedNow,
          flushPromise: null,
        };
      }
      const coalesced = this.pending.length >= 2;
      const flushPromise = this.flush(true);
      return {
        accepted: true,
        queued: false,
        pendingCount: 0,
        coalesced,
        preempted: true,
        droppedExpired: droppedNow,
        flushPromise,
      };
    }

    // 2. Busy mailbox coalescing: NEVER fire a parallel `queue` prompt while running!
    if (this.running || this.flushing || this.preemptPending) {
      this.clearIdleTimer();
      return {
        accepted: true,
        queued: true,
        pendingCount: this.pending.length,
        coalesced: this.pending.length >= 2,
        preempted: false,
        droppedExpired: droppedNow,
        flushPromise: null,
      };
    }

    // 3. Idle immediate flush (urgent / bypassCoalesce / idleCoalesceMs == 0)
    if (priority === "urgent" || input.bypassCoalesce || this.config.idleCoalesceMs <= 0) {
      this.clearIdleTimer();
      const coalesced = this.pending.length >= 2;
      const flushPromise = this.flush(false);
      return {
        accepted: true,
        queued: false,
        pendingCount: 0,
        coalesced,
        preempted: false,
        droppedExpired: droppedNow,
        flushPromise,
      };
    }

    // 4. Idle coalesce window: merge rapid back-to-back follow-up utterances into one turn
    if (this.idleWindowStartMs === null) {
      this.idleWindowStartMs = nowMs;
    }
    const remainingCap = Math.max(0, this.idleWindowStartMs + this.config.maxIdleCoalesceMs - nowMs);
    const delay = Math.min(this.config.idleCoalesceMs, remainingCap);
    this.scheduleIdleFlush(delay);
    return {
      accepted: true,
      queued: true,
      pendingCount: this.pending.length,
      coalesced: this.pending.length >= 2,
      preempted: false,
      droppedExpired: droppedNow,
      flushPromise: null,
    };
  }

  /** Manually prune expired entries and flush immediately if idle (useful for tests or explicit triggers). */
  public async flushNow(preempted = false): Promise<MailboxFlushSummary | null> {
    return this.flush(preempted);
  }

  private pruneExpired(nowMs: number): number {
    if (this.pending.length === 0) return 0;
    const before = this.pending.length;
    this.pending = this.pending.filter((e) => nowMs - e.receivedAtMs <= this.config.ttlMs);
    const dropped = before - this.pending.length;
    if (dropped > 0) {
      this.totalDroppedExpired += dropped;
      this.droppedSinceLastFlush += dropped;
    }
    return dropped;
  }

  private async flush(preempted: boolean): Promise<MailboxFlushSummary | null> {
    if (this.disposed) return null;
    this.clearIdleTimer();
    this.clearPreemptFallbackTimer();

    if (this.flushing) {
      return null;
    }

    const nowMs = this.now();
    this.pruneExpired(nowMs);
    if (this.pending.length === 0) {
      return null;
    }

    const droppedExpired = this.droppedSinceLastFlush;
    this.droppedSinceLastFlush = 0;
    const batch = this.pending.splice(0, this.pending.length);
    const packaged = formatPackagedUtterances(batch, nowMs, { preempted, droppedExpired });

    this.flushing = true;
    this.running = true;
    this.turnEndedDuringFlush = false;
    this.totalFlushes += 1;
    if (packaged.coalesced) {
      this.totalCoalescedTurns += 1;
      this.totalCoalescedUtterances += packaged.count;
    }
    const summary: MailboxFlushSummary = {
      tsMs: nowMs,
      count: packaged.count,
      coalesced: packaged.coalesced,
      preempted: packaged.preempted,
      droppedExpired: packaged.droppedExpired,
      preview: packaged.entries[packaged.entries.length - 1].text.slice(0, 80),
    };
    this.lastFlush = summary;

    try {
      await this.callbacks.onFlush(packaged);
      return summary;
    } catch (err) {
      this.running = false;
      this.callbacks.onError?.(err);
      throw err;
    } finally {
      this.flushing = false;
      const endedEarly = this.turnEndedDuringFlush;
      this.turnEndedDuringFlush = false;
      if (endedEarly && !this.running && !this.disposed && this.pending.length > 0) {
        const nextPreempt = this.preemptPending;
        this.preemptPending = false;
        void this.flush(nextPreempt).catch((err) => this.callbacks.onError?.(err));
      }
    }
  }

  private scheduleIdleFlush(delayMs: number): void {
    if (this.idleTimer) {
      clearTimeout(this.idleTimer);
      this.idleTimer = null;
    }
    this.idleTimer = setTimeout(() => {
      this.idleTimer = null;
      this.idleWindowStartMs = null;
      if (!this.running && !this.flushing && !this.disposed && this.pending.length > 0) {
        void this.flush(false).catch((err) => this.callbacks.onError?.(err));
      }
    }, Math.max(0, delayMs));
  }

  private clearIdleTimer(): void {
    if (this.idleTimer) {
      clearTimeout(this.idleTimer);
      this.idleTimer = null;
    }
    this.idleWindowStartMs = null;
  }

  private armPreemptFallbackTimer(): void {
    this.clearPreemptFallbackTimer();
    this.preemptFallbackTimer = setTimeout(() => {
      this.preemptFallbackTimer = null;
      if (this.disposed || !this.preemptPending) return;
      this.preemptPending = false;
      this.running = false;
      if (!this.flushing && this.pending.length > 0) {
        void this.flush(true).catch((err) => this.callbacks.onError?.(err));
      }
    }, this.config.preemptFallbackMs);
  }

  private clearPreemptFallbackTimer(): void {
    if (this.preemptFallbackTimer) {
      clearTimeout(this.preemptFallbackTimer);
      this.preemptFallbackTimer = null;
    }
  }
}
