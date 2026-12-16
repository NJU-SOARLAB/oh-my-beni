import type { OmniPublicStatus } from "../api";

type WakeSettings = Pick<OmniPublicStatus, "wake_mode" | "awake_window_secs"> | null;

export const ONE_COMMAND_SILENCE_MS = 2000;

export function isOneCommandWake(settings: WakeSettings): boolean {
  return settings?.wake_mode === "wake_word" && settings.awake_window_secs === 0;
}

export function silenceEndsCapture(
  settings: Pick<OmniPublicStatus, "wake_mode" | "awake_window_secs" | "vad_silence_ms"> | null,
  lastVoiceAt: number,
  now: number,
): boolean {
  const pauseMs = settings?.vad_silence_ms ?? (isOneCommandWake(settings) ? ONE_COMMAND_SILENCE_MS : 500);
  return now - lastVoiceAt >= pauseMs;
}

/** A follow-up window is shared across captures only when the selected mode allows it. */
export class WakeWindow {
  private deadline = 0;

  clear(): void {
    this.deadline = 0;
  }

  remainingMs(settings: WakeSettings, now: number): number {
    return isOneCommandWake(settings) ? 0 : Math.max(0, this.deadline - now);
  }

  afterPlayback(settings: WakeSettings, now: number, echoTailMs: number): void {
    if (isOneCommandWake(settings)) {
      this.clear();
      return;
    }
    const duration = (settings?.awake_window_secs ?? 30) * 1000;
    this.deadline = Math.max(this.deadline, now + echoTailMs + duration);
  }

  afterWakeOrCommand(settings: WakeSettings, now: number, reportedSeconds?: number): number {
    if (isOneCommandWake(settings)) {
      this.clear();
      return 0;
    }
    const seconds = reportedSeconds ?? settings?.awake_window_secs ?? 30;
    this.deadline = now + seconds * 1000;
    return seconds;
  }

  httpAwake(settings: WakeSettings, now: number): boolean | undefined {
    if (isOneCommandWake(settings)) return undefined;
    return settings?.wake_mode === "continuous" || this.remainingMs(settings, now) > 0;
  }
}
