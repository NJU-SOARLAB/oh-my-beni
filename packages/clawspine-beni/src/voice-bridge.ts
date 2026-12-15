import type { BodyClient } from "@ohmybeni/protocol-ts";
import type { VoiceReplyLanguage } from "./voice-reply-language.js";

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
const SILENT_DIRECTIVE_TOKENS = [
  "[CONTINUE]",
  "[[CONTINUE]]",
  "[SILENT]",
  "[[SILENT]]",
] as const;

function isSilentTokenPrefix(upper: string): boolean {
  return SILENT_DIRECTIVE_TOKENS.some((tok) => tok.startsWith(upper) || upper === tok);
}

function isExactSilentToken(upper: string): boolean {
  return (SILENT_DIRECTIVE_TOKENS as readonly string[]).includes(upper);
}

export class BeniVoiceBridge {
  private activeStreamId: string | null = null;
  private toolSilenceTimer: ReturnType<typeof setTimeout> | null = null;
  private hasSpokenInTurn = false;
  private lastSpokenText = "";
  private pendingDirectiveBuf = "";
  private decidedDirectSpeech = false;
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
    this.pendingDirectiveBuf = "";
    this.decidedDirectSpeech = false;
    this.clearAntiSilenceTimer();
    this.toolSilenceTimer = setTimeout(() => {
      if (!this.hasSpokenInTurn && !this.activeStreamId) {
        void this.body.attention("turn", "slow").catch(() => {});
      }
    }, this.antiSilenceMs);
  }

  /** Called on every streamed assistant text delta from DSH `agent/assistant-stream` (strictly serialized FIFO). */
  public async onAssistantTextDelta(delta: string, turnId?: string, replyLanguage?: VoiceReplyLanguage): Promise<void> {
    if (!delta) return;
    if (!this.body.speech) return;
    const run = this.opChain.then(async () => {
      if (!this.body.speech) return;
      this.clearAntiSilenceTimer();

      // Hold back ONLY if the reply begins with `[` so an Agent `[CONTINUE]` decision
      // never calls `body.speech.begin()` and never interrupts ongoing story playback!
      let toPush = delta;
      if (!this.decidedDirectSpeech) {
        this.pendingDirectiveBuf += delta;
        const trimmedStart = this.pendingDirectiveBuf.trimStart();
        if (trimmedStart.length === 0) {
          return;
        }
        const upper = trimmedStart.toUpperCase();
        if (isSilentTokenPrefix(upper)) {
          return;
        }
        this.decidedDirectSpeech = true;
        toPush = this.pendingDirectiveBuf;
        this.pendingDirectiveBuf = "";
      }

      this.hasSpokenInTurn = true;
      if (!this.activeStreamId) {
        const { streamId } = await this.body.speech.begin({ turnId, ...(replyLanguage && { replyLanguage }) });
        this.activeStreamId = streamId;
        this.callbacks.onSpeakingChanged?.(true);
      }
      await this.body.speech.push(this.activeStreamId, toPush);
    });
    this.opChain = run.catch(() => {});
    return run;
  }

  /** Called when assistant turn completes naturally (waits for queued deltas to finish pushing first). */
  public async onAssistantTurnEnd(turnId?: string, replyLanguage?: VoiceReplyLanguage): Promise<string> {
    let spoken = "";
    const run = this.opChain.then(async () => {
      this.clearAntiSilenceTimer();
      // If buffered directive turned out NOT to be `[CONTINUE]`, flush it now; if it IS `[CONTINUE]`, stay silent!
      if (!this.decidedDirectSpeech && this.pendingDirectiveBuf.trim()) {
        const residual = this.pendingDirectiveBuf;
        this.pendingDirectiveBuf = "";
        this.decidedDirectSpeech = true;
        if (!isExactSilentToken(residual.trim().toUpperCase()) && this.body.speech) {
          this.hasSpokenInTurn = true;
          const { streamId } = await this.body.speech.begin({ turnId, ...(replyLanguage && { replyLanguage }) });
          this.activeStreamId = streamId;
          this.callbacks.onSpeakingChanged?.(true);
          await this.body.speech.push(this.activeStreamId, residual);
        }
      }
      this.pendingDirectiveBuf = "";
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
