export function voiceReplyLanguage(value: unknown): "en" | "zh" | undefined {
  return value === "en" || value === "zh" ? value : undefined;
}

export type VoiceReplyLanguage = NonNullable<ReturnType<typeof voiceReplyLanguage>>;

const prefix = "ohmybeni:mic:";
const typedPrefix = "ohmybeni:typed:";

/** DSH persists requestId as message.source.rpcId across queues and restarts. */
export function consoleRequestId(id: string, source: unknown, language: unknown): string {
  const selected = source === "voice" ? voiceReplyLanguage(language) : undefined;
  if (selected) return `${prefix}${selected}:${id}`;
  // Preserve idempotency while keeping ordinary caller-supplied IDs out of the mic namespace.
  return id.startsWith(prefix) || id.startsWith(typedPrefix) ? typedPrefix + id : id;
}

interface InputSource {
  kind?: string;
  rpcId?: string;
  replyLanguage?: unknown;
}

export class VoiceReplyTurns {
  private readonly active = new Map<string, { turn: number; language: VoiceReplyLanguage }>();

  claim(agentId: string, turn: number, source: InputSource | undefined): void {
    if (this.active.get(agentId)?.turn !== turn) this.active.delete(agentId);
    if (source?.kind !== "user" && source?.kind !== "retry" && source?.kind !== "beni-child-utterance") return;
    let language: VoiceReplyLanguage | undefined;
    if (source.kind === "beni-child-utterance") language = voiceReplyLanguage(source.replyLanguage);
    else if (source.rpcId?.startsWith(prefix)) {
      language = voiceReplyLanguage(source.rpcId.slice(prefix.length).split(":", 1)[0]);
    }
    if (language) this.active.set(agentId, { turn, language });
    else this.active.delete(agentId);
  }

  language(agentId: string, turn?: number): VoiceReplyLanguage | undefined {
    const current = this.active.get(agentId);
    return current && (turn === undefined || current.turn === turn) ? current.language : undefined;
  }

  clear(agentId: string): void {
    this.active.delete(agentId);
  }
}
