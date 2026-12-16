import type { BodyClient, BodyEvent, ClientRole } from "@ohmybeni/protocol-ts";

export interface SessionBridgeHandlers {
  readonly sessionId: string;
  readonly onInterrupt: (event: BodyEvent) => void | Promise<void>;
  readonly onWake: (event: BodyEvent) => void | Promise<void>;
  readonly onAmbient: (event: BodyEvent) => void | Promise<void>;
  readonly onBargeIn?: (spokenText: string, interruptedBy?: string) => void | Promise<void>;
}

/**
 * ClawSpine v2.1 Session-Scoped EventBridge (RFC PR-3 / PR-4):
 * - Attaches ONLY to registered Beni agent sessions (ZERO global profile pollution for coding sessions!).
 * - Asymmetric Pause/Resume authority: ANY source can stop, ONLY guardian/debug principal can resume!
 *   (`beni-child-utterance` and `agent` are strictly rejected on resume.)
 * - Level routing: `interrupt -> steer`, `wake -> next-turn`, `ambient -> coalesce/inject`.
 * - Pre-step pruning removes superseded events (`goal_end`, older `epoch`, `newer_same_key`).
 */
export class BeniEventBridge {
  private readonly sessions = new Map<string, SessionBridgeHandlers>();
  private readonly pendingAmbient = new Map<string, BodyEvent[]>();
  private activeWakeSessionId: string | null = null;
  private unsubscribe: (() => void) | null = null;

  constructor(private readonly body: BodyClient) {}

  public start(): void {
    if (this.unsubscribe) return;
    this.unsubscribe = this.body.subscribe((ev) => {
      void this.dispatch(ev);
    });
  }

  public stop(): void {
    if (this.unsubscribe) {
      this.unsubscribe();
      this.unsubscribe = null;
    }
    this.sessions.clear();
    this.pendingAmbient.clear();
    this.activeWakeSessionId = null;
  }

  public attachSession(handlers: SessionBridgeHandlers): () => void {
    // Re-insert so Map iteration order keeps the most recently attached session last.
    this.sessions.delete(handlers.sessionId);
    this.sessions.set(handlers.sessionId, handlers);
    this.pendingAmbient.set(handlers.sessionId, []);
    this.activeWakeSessionId = handlers.sessionId;
    return () => {
      this.sessions.delete(handlers.sessionId);
      this.pendingAmbient.delete(handlers.sessionId);
      if (this.activeWakeSessionId === handlers.sessionId) {
        const keys = [...this.sessions.keys()];
        this.activeWakeSessionId = keys.length > 0 ? keys[keys.length - 1] : null;
      }
    };
  }

  /**
   * Mark a specific Beni session as the single active target for Wake events (`utterance`).
   * Prevents background/stale DSH sessions cached in memory from simultaneously replying & speaking!
   */
  public setActiveSession(sessionId: string | null): void {
    this.activeWakeSessionId = sessionId;
  }

  public getActiveSession(): string | null {
    if (this.activeWakeSessionId && this.sessions.has(this.activeWakeSessionId)) {
      return this.activeWakeSessionId;
    }
    const keys = [...this.sessions.keys()];
    return keys.length > 0 ? keys[keys.length - 1] : null;
  }

  public attachedSessionIds(): string[] {
    return [...this.sessions.keys()];
  }

  public isSessionAttached(sessionId: string): boolean {
    return this.sessions.has(sessionId);
  }

  /**
   * Asymmetric stop: ANY principal (`child-surface`, `agent`, `guardian`, `debug`) may stop immediately.
   */
  public async requestStop(principal: string, reason: string, hard = true) {
    return await this.body.stop({
      principal,
      source: principal === "agent" ? "agent" : "human",
      reason,
      hard,
    });
  }

  /**
   * Asymmetric resume: ONLY authenticated `guardian` or `debug` role may resume from PAUSED.
   * Child voice utterances (`beni-child-utterance`) and `agent` MUST NEVER resume a guardian/fast-stop pause!
   */
  public async requestResume(role: ClientRole, principal: string, reason?: string) {
    if (role !== "guardian" && role !== "debug") {
      throw new Error(
        `Forbidden resume by role=${role} (principal=${principal}): only guardian or debug may resume from PAUSED`,
      );
    }
    if (principal === "beni-child-utterance") {
      throw new Error("Forbidden: child voice utterance cannot resume a PAUSED robot");
    }
    return await this.body.resume({
      authorizedByHuman: true,
      authorizedBy: principal,
      principal,
      reason: reason ?? "Guardian authorized resume",
    });
  }

  private async dispatch(event: BodyEvent): Promise<void> {
    // Route `wake` events (e.g. voice utterances) to EXACTLY ONE active Beni session so cached
    // background DSH sessions never wake simultaneously and speak over each other!
    if (event.level === "wake") {
      const targetId = this.getActiveSession();
      if (!targetId) return;
      const handlers = this.sessions.get(targetId);
      if (handlers) {
        await handlers.onWake(event);
      }
      return;
    }

    // Interrupt & ambient events notify attached Beni sessions (never ordinary coding sessions).
    for (const [sessionId, handlers] of this.sessions.entries()) {
      if (event.type === "speech.barge_in" && handlers.onBargeIn) {
        const spoken = String(event.facts?.spokenText ?? "");
        const by = event.facts?.interruptedBy ? String(event.facts.interruptedBy) : undefined;
        await handlers.onBargeIn(spoken, by);
      }

      if (event.level === "interrupt") {
        await handlers.onInterrupt(event);
      } else {
        const queue = this.pendingAmbient.get(sessionId) ?? [];
        if (event.supersededBy === "newer_same_key" && event.coalesceKey) {
          const filtered = queue.filter((e) => e.coalesceKey !== event.coalesceKey);
          filtered.push(event);
          this.pendingAmbient.set(sessionId, filtered);
        } else {
          queue.push(event);
          this.pendingAmbient.set(sessionId, queue);
        }
        await handlers.onAmbient(event);
      }
    }
  }

  /**
   * `agent/pre-step` stale event pruner: drops events superseded by epoch change or ended goals,
   * returning only fresh ambient context items for the current inference step.
   */
  public drainFreshAmbientForStep(
    sessionId: string,
    currentEpoch: number,
    activeGoalIds: ReadonlySet<string>,
  ): BodyEvent[] {
    const queue = this.pendingAmbient.get(sessionId) ?? [];
    const fresh = queue.filter((ev) => {
      if (ev.epoch < currentEpoch && ev.supersededBy !== "never") {
        return false;
      }
      if (ev.supersededBy === "goal_end" && ev.goalId && !activeGoalIds.has(ev.goalId)) {
        return false;
      }
      return true;
    });
    this.pendingAmbient.set(sessionId, []);
    return fresh;
  }
}
