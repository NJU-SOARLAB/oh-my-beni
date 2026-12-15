/**
 * ClawSpine BodyProtocol 2.1 cross-language contract (mirrors crates/beni-protocol/src/body_protocol.rs).
 * Shared between Rust `beni-daemon`, TypeScript `@ohmybeni/clawspine-beni`, and `@ohmybeni/dashboard`.
 */

export const BODY_PROTOCOL_VERSION = "2.1" as const;

export type JsonPrimitive = string | number | boolean | null;
export type JsonValue = JsonPrimitive | JsonObject | JsonValue[];
export interface JsonObject {
  [key: string]: JsonValue | undefined;
}

export type BodyMode = "READY" | "HOLD" | "PAUSED" | "FAULT";
export type GoalStatus = "accepted" | "running" | "succeeded" | "failed" | "preempted" | "held";
export type EventLevel = "ambient" | "wake" | "interrupt";
export type SupersededByRule = "goal_end" | "newer_same_key" | "never";
export type OnAttentionPolicy = "continue" | "slow";
export type PreemptiblePolicy = "anytime" | "at_safe_point";
export type OnOwnerDisconnectPolicy = "hold" | "continue";
export type ClientRole = "debug" | "guardian" | "agent" | "child-surface";

export interface SignalSpec {
  readonly name: string;
  readonly unit: string;
  readonly hz: number;
}

export interface EnvelopeEnforcement {
  readonly hz: number;
  readonly by: "daemon" | "firmware" | "adapter";
}

export interface SkillSpec {
  readonly name: string;
  readonly description: string;
  readonly params: Record<string, unknown>;
  readonly resources: readonly string[];
  readonly defaultWaitMs: number;
  readonly onAttention: OnAttentionPolicy;
  readonly preemptible: PreemptiblePolicy;
  readonly stage: "stable" | "experimental";
  readonly tier?: "T0" | "T1" | "T2" | "T3";
  readonly roles?: readonly string[];
  readonly onOwnerDisconnect?: OnOwnerDisconnectPolicy;
}

export interface BodyManifest {
  readonly protocolVersion?: string;
  readonly robotId: string;
  readonly embodiment: string;
  readonly localization?: "world" | "relative" | "none";
  readonly modalities?: readonly string[];
  readonly authorization?: "standing" | "per-skill";
  readonly envelopeEnforcement?: EnvelopeEnforcement;
  readonly frames: readonly string[];
  readonly cameras: readonly string[];
  readonly signals: readonly SignalSpec[];
  readonly resources: readonly string[];
  readonly skills: readonly SkillSpec[];
  readonly envelope: Readonly<JsonObject>;
  readonly supervision: "attended" | "unattended";
}

export interface BodyFaultInfo {
  readonly clearable: boolean;
  readonly reason: string;
  readonly needs?: string;
}

export interface BodyPauseInfo {
  readonly by: string;
  readonly reason: string;
  readonly sinceMs: number;
}

export interface BodyLinkInfo {
  readonly connected: boolean;
  readonly staleMs: number;
}

export interface BodyHealthItem {
  readonly code: string;
  readonly severity: number;
  readonly text: string;
}

export interface BodyGoal {
  readonly id: string;
  readonly skill: string;
  readonly params: JsonObject;
  readonly resources: readonly string[];
  readonly epoch: number;
  readonly deadlineMs?: number;
  readonly status: GoalStatus;
  readonly result?: JsonObject;
  readonly error?: string;
}

export interface BodyState {
  readonly mode: BodyMode;
  readonly fault?: BodyFaultInfo;
  readonly pause?: BodyPauseInfo;
  readonly link?: BodyLinkInfo;
  readonly health?: readonly BodyHealthItem[];
  readonly activeGoals?: readonly Pick<BodyGoal, "id" | "skill" | "resources" | "epoch" | "status">[];
  readonly digest: JsonObject;
}

export interface BodyImageFrame {
  readonly camera: string;
  readonly mediaType: "image/jpeg" | "image/png" | "image/webp";
  readonly bytes: Uint8Array;
  readonly width?: number;
  readonly height?: number;
  readonly capturedAtMs?: number;
}

export interface BodyEvent {
  readonly type: string;
  readonly goalId?: string;
  readonly epoch: number;
  readonly seq: number;
  readonly t: number;
  readonly level: EventLevel;
  readonly supersededBy: SupersededByRule;
  readonly coalesceKey?: string;
  readonly sourceClient?: string;
  readonly facts: JsonObject;
  readonly state: BodyState;
  readonly image?: BodyImageFrame;
}

export interface WatchSpec {
  readonly id: string;
  readonly when: string;
  readonly forMs?: number;
  readonly once?: boolean;
  readonly ttlMs?: number;
  readonly do?: "hold" | "slow";
}

export interface CheckPlanResult {
  readonly ok?: boolean;
  readonly reachable: boolean;
  readonly minClearanceM?: number;
  readonly estimatedDurationS?: number;
  readonly violations: readonly string[];
  readonly details?: JsonObject;
}

export interface LookResult {
  readonly state: BodyState;
  readonly images?: readonly BodyImageFrame[];
  readonly details?: JsonObject;
}

export interface GoalWaitResult {
  readonly goal: BodyGoal;
  readonly state: BodyState;
  readonly waitEndedBy: "completed" | "timeout" | "attention" | "cancelled";
  readonly attentionReason?: string;
  readonly image?: BodyImageFrame;
}

export interface SpeechCancelResult {
  readonly spokenText: string;
  readonly cancelled: boolean;
}

export interface SpeechChannel {
  begin(options?: { turnId?: string; emotion?: string; voice?: string; replyLanguage?: "en" | "zh" }): Promise<{ streamId: string }>;
  push(streamId: string, textDelta: string): Promise<void>;
  end(streamId: string): Promise<{ spokenText: string }>;
  cancel(streamId?: string, reason?: string): Promise<SpeechCancelResult>;
}

export interface HelloResult {
  readonly protocolVersion: string;
  readonly instanceId: string;
  readonly features: readonly string[];
  readonly role: ClientRole;
}

export interface BodyClient {
  hello?(params?: { clientId?: string; role?: ClientRole; afterSeq?: number }): Promise<HelloResult>;
  manifest(): Promise<BodyManifest>;
  state(): Promise<BodyState>;
  look(args: { camera?: string; find?: string }): Promise<LookResult>;
  check(plan: JsonObject): Promise<CheckPlanResult>;
  startGoal(skill: string, params: JsonObject, options?: { deadlineMs?: number }): Promise<BodyGoal>;
  awaitGoal(goalId: string, waitMs: number, signal?: AbortSignal): Promise<GoalWaitResult>;
  cancelGoal(goalId: string): Promise<BodyState>;
  attention(goalId: string, policy: OnAttentionPolicy): Promise<BodyState>;
  stop(options?: {
    scope?: readonly string[];
    reason?: string;
    hard?: boolean;
    source?: "agent" | "human";
    principal?: string;
  }): Promise<BodyState>;
  resume(options?: {
    authorizedByHuman?: boolean;
    authorizedBy?: string;
    principal?: string;
    reason?: string;
  }): Promise<BodyState>;
  watch(spec: WatchSpec): Promise<{ id: string }>;
  unwatch(id: string): Promise<{ removed: boolean }>;
  subscribe(onEvent: (event: BodyEvent) => void): () => void;
  readonly speech?: SpeechChannel;
  dispose?(): Promise<void> | void;
}

/**
 * Build a concise fact card respecting `manifest.authorization` (`standing` vs `per-skill`)
 * and truthful `envelopeEnforcement` metadata (ADR-001 / PR-1).
 */
export function buildOperateFactCard(manifest: BodyManifest, extraNotes?: string): string {
  const hz = manifest.envelopeEnforcement?.hz ?? 50;
  const by = manifest.envelopeEnforcement?.by ?? "daemon";
  const authLine =
    manifest.authorization === "per-skill"
      ? "Authorization: per-skill safety policy active. Only invoke published skills appropriate for the active role; respect guardian pauses and never assume standing autonomy for high-risk or physical motion."
      : "Standing authorization: any physical task requested by the user is authorized end-to-end inside the L1 envelope. Execute directly without asking repetitive confirmations.";

  const lines = [
    `# Robot Harness (${manifest.robotId} · ${manifest.embodiment})`,
    `Supervision: ${manifest.supervision}. Localization: ${manifest.localization ?? "none"}. Resources: ${manifest.resources.join(", ")}. Cameras: ${manifest.cameras.join(", ") || "none"}.`,
    `Deterministic L1 safety envelope (enforced at ${hz} Hz by ${by}): ${JSON.stringify(manifest.envelope)}.`,
    authLine,
    "Use `check(plan)` to verify safety constraints instead of guessing. Every action result and event includes a live `state` digest; avoid polling loops.",
    "Modes (daemon is single authority): READY (normal), HOLD (soft-held), PAUSED (guardian stop — voice cannot resume; only authenticated guardian channel clears), FAULT.",
    "Actions run as bounded-wait Goals: short actions return synchronously; long actions promote to background and wake you on completion or events.",
  ];
  if (extraNotes?.trim()) lines.push(extraNotes.trim());
  return lines.join("\n");
}
