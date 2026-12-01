import type { BodyClient } from "@ohmybeni/protocol-ts";

export interface VoiceBridgeCallbacks {
  readonly onTruncationNotice: (noticeMessage: string, spokenText: string) => void | Promise<void>;
  readonly onSpeakingChanged?: (speaking: boolean) => void;
}

/**
 * ClawSpine v2.1 VoiceBridge (Voice-First Citizen):
 * - Streams `agent/assistant-stream` text deltas into `body.speech.begin/push/end` for low-latency TTS.
 * - Anti-silence cue during tool-only turns (>600 ms without speech delta -> calls `attention("slow")` thinking LED).
 * - On barge-in interruption, calls `body.speech.cancel()` and appends a non-mutating
 *   `[spoken-truncation]` notice so the LLM knows exact `spokenText` heard by the child!
 */
export class BeniVoiceBridge {
  private activeStreamId: string | null = null;
  private toolSilenceTimer: ReturnType<typeof setTimeout> | null = null;
  private hasSpokenInTurn = false;
  private lastSpokenText = "";
  private opChain: Promise<void> = Promise.resolve();

  constructor(
    private readonly body: BodyClient,
    private readonly callbacks: VoiceBridgeCallbacks,
    private readonly antiSilenceMs = 600,
  ) {}

  public isStreaming(): boolean {
    return this.activeStreamId !== null;
  }

  public getLastSpokenText(): string {
    return this.lastSpokenText;
  }

  /** Called when an agent turn starts (e.g. after child utterance wakes the turn). */
  public onTurnStart(): void {
    this.hasSpokenInTurn = false;
    this.clearAntiSilenceTimer();
    this.toolSilenceTimer = setTimeout(() => {
      if (!this.hasSpokenInTurn && !this.activeStreamId) {
        void this.body.attention("turn", "slow").catch(() => {});
      }
    }, this.antiSilenceMs);
  }

  /** Called on every streamed assistant text delta from DSH `agent/assistant-stream` (strictly serialized FIFO). */
  public async onAssistantTextDelta(delta: string, turnId?: string): Promise<void> {
    if (!delta) return;
    if (!this.body.speech) return;
    const run = this.opChain.then(async () => {
      if (!this.body.speech) return;
      this.hasSpokenInTurn = true;
      this.clearAntiSilenceTimer();

      if (!this.activeStreamId) {
        const { streamId } = await this.body.speech.begin({ turnId });
        this.activeStreamId = streamId;
        this.callbacks.onSpeakingChanged?.(true);
      }
      await this.body.speech.push(this.activeStreamId, delta);
    });
    this.opChain = run.catch(() => {});
    return run;
  }

  /** Called when assistant turn completes naturally (waits for queued deltas to finish pushing first). */
  public async onAssistantTurnEnd(): Promise<string> {
    let spoken = "";
    const run = this.opChain.then(async () => {
      this.clearAntiSilenceTimer();
      if (!this.activeStreamId || !this.body.speech) {
        return;
      }
      const sid = this.activeStreamId;
      this.activeStreamId = null;
      const { spokenText } = await this.body.speech.end(sid);
      this.lastSpokenText = spokenText;
      spoken = spokenText;
      this.callbacks.onSpeakingChanged?.(false);
    });
    this.opChain = run.catch(() => {});
    await run;
    return spoken;
  }

  /**
   * Called on child barge-in or emergency stop: immediately stops TTS and emits a non-mutating
   * `[spoken-truncation]` note into session context without editing past assistant messages.
   */
  public async onBargeIn(reason = "child_barge_in", daemonSpokenText?: string): Promise<string> {
    this.clearAntiSilenceTimer();
    let spokenText = daemonSpokenText ?? "";
    const sid = this.activeStreamId;
    this.activeStreamId = null;

    if (sid && this.body.speech) {
      try {
        const res = await this.body.speech.cancel(sid, reason);
        if (res.spokenText) spokenText = res.spokenText;
      } catch {
        // Fallback to daemon-provided spokenText
      }
    }
    this.callbacks.onSpeakingChanged?.(false);
    this.lastSpokenText = spokenText;

    const notice = spokenText.trim()
      ? `[spoken-truncation] Interruption (${reason}). Child only heard: "${spokenText.trim()}"`
      : `[spoken-truncation] Interruption (${reason}) before speech output started.`;
    await this.callbacks.onTruncationNotice(notice, spokenText);
    return spokenText;
  }

  public dispose(): void {
    this.clearAntiSilenceTimer();
    this.activeStreamId = null;
  }

  private clearAntiSilenceTimer(): void {
    if (this.toolSilenceTimer) {
      clearTimeout(this.toolSilenceTimer);
      this.toolSilenceTimer = null;
    }
  }
}
