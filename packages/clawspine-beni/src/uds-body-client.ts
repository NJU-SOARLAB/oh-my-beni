import net from "node:net";
import { spawn, type ChildProcess } from "node:child_process";

/**
 * Normalize an IPC endpoint path across platforms:
 * - Unix: returns the filesystem UDS socket path unchanged.
 * - Windows: preserves `\\.\pipe\...` named pipe paths and deterministically maps
 *   legacy `.sock` paths into `\\.\pipe\...` (matching Rust `normalize_windows_pipe_path`).
 */
export function normalizeIpcPath(rawPath: string): string {
  const trimmed = rawPath.trim();
  if (process.platform !== "win32") {
    return trimmed;
  }
  if (/^[\\/]{2}\.[\\/]pipe[\\/]/i.test(trimmed)) {
    const rest = trimmed.slice(9).replaceAll("/", "\\");
    return `\\\\.\\pipe\\${rest}`;
  }
  const stripped = trimmed.replace(/^([A-Za-z]:)?[\\/]+/, "");
  const slug = stripped
    .replace(/[^A-Za-z0-9._-]/g, "-")
    .replace(/-+$/, "")
    .slice(0, 120);
  return `\\\\.\\pipe\\${slug || "beni"}`;
}
import type {
  BodyClient,
  BodyEvent,
  BodyGoal,
  BodyManifest,
  BodyState,
  CheckPlanResult,
  ClientRole,
  GoalWaitResult,
  HelloResult,
  JsonObject,
  LookResult,
  OnAttentionPolicy,
  SpeechCancelResult,
  SpeechChannel,
  WatchSpec,
} from "@ohmybeni/protocol-ts";
import { BODY_PROTOCOL_VERSION } from "@ohmybeni/protocol-ts";

export interface UdsBodyClientOptions {
  readonly udsPath: string;
  readonly mode?: "connectOnly" | "spawn";
  readonly spawnCommand?: readonly string[];
  readonly spawnCwd?: string;
  readonly clientId?: string;
  readonly role?: ClientRole;
  readonly autoReconnect?: boolean;
  readonly heartbeatMs?: number;
  readonly requestTimeoutMs?: number;
}

interface PendingRpc {
  resolve: (value: unknown) => void;
  reject: (err: Error) => void;
  timer: ReturnType<typeof setTimeout>;
}

/**
 * ClawSpine BodyProtocol 2.1 Unix Domain Socket NDJSON client.
 * Supports `connectOnly` (attaching to external persistent `beni-daemon`) and `spawn`,
 * v2.1 `hello` negotiation with v2.0 fallback, 1s heartbeat, exponential backoff reconnect,
 * `afterSeq` replay, and full `SpeechChannel`.
 */
export class UdsBodyClient implements BodyClient {
  private readonly opts: Required<
    Pick<
      UdsBodyClientOptions,
      "udsPath" | "mode" | "clientId" | "role" | "autoReconnect" | "heartbeatMs" | "requestTimeoutMs"
    >
  > & {
    spawnCommand?: readonly string[];
    spawnCwd?: string;
  };

  private socket: net.Socket | null = null;
  private child: ChildProcess | null = null;
  private rxBuffer = "";
  private nextId = 1;
  private readonly pending = new Map<number, PendingRpc>();
  private readonly listeners = new Set<(event: BodyEvent) => void>();
  private heartbeatTimer: ReturnType<typeof setInterval> | null = null;
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private backoffMs = 200;
  private disposed = false;
  private connected = false;
  private instanceId: string | undefined;
  private lastEventSeq = 0;
  private protocolVersion = "2.1";
  private features: string[] = [];

  public readonly speech: SpeechChannel;

  constructor(options: UdsBodyClientOptions) {
    this.opts = {
      udsPath: options.udsPath,
      mode: options.mode ?? "connectOnly",
      clientId: options.clientId ?? `clawspine-${process.pid}-${Math.random().toString(16).slice(2, 8)}`,
      role: options.role ?? "agent",
      autoReconnect: options.autoReconnect ?? true,
      heartbeatMs: options.heartbeatMs ?? 1000,
      requestTimeoutMs: options.requestTimeoutMs ?? 10_000,
      spawnCommand: options.spawnCommand,
      spawnCwd: options.spawnCwd,
    };

    this.speech = {
      begin: async (options) => {
        const res = await this.rpc<{ streamId: string }>("speech.begin", { ...options });
        return { streamId: res.streamId };
      },
      push: async (streamId, textDelta) => {
        await this.rpc("speech.push", { streamId, textDelta });
      },
      end: async (streamId) => {
        const res = await this.rpc<{ spokenText: string }>("speech.end", { streamId });
        return { spokenText: res.spokenText ?? "" };
      },
      cancel: async (streamId, reason) => {
        const res = await this.rpc<{ spokenText: string }>("speech.cancel", { streamId, reason });
        return {
          spokenText: res.spokenText ?? "",
          cancelled: true,
        } satisfies SpeechCancelResult;
      },
    };
  }

  public isConnected(): boolean {
    return this.connected;
  }

  public currentInstanceId(): string | undefined {
    return this.instanceId;
  }

  public negotiatedProtocolVersion(): string {
    return this.protocolVersion;
  }

  public negotiatedFeatures(): readonly string[] {
    return this.features;
  }

  public async connect(): Promise<HelloResult> {
    if (this.opts.mode === "spawn" && !this.child && this.opts.spawnCommand?.length) {
      const [cmd, ...args] = this.opts.spawnCommand;
      this.child = spawn(cmd, args, {
        cwd: this.opts.spawnCwd,
        stdio: "ignore",
        windowsHide: true,
      });
    }

    try {
      await this.openSocket();
      this.backoffMs = 200;
      this.startHeartbeat();
      return await this.hello({
        clientId: this.opts.clientId,
        role: this.opts.role,
        afterSeq: this.lastEventSeq > 0 ? this.lastEventSeq : undefined,
      });
    } catch (err) {
      this.scheduleReconnect();
      throw err;
    }
  }

  private openSocket(): Promise<void> {
    return new Promise((resolve, reject) => {
      const sock = net.createConnection({ path: normalizeIpcPath(this.opts.udsPath) });
      const onErr = (err: Error) => {
        sock.destroy();
        reject(err);
      };
      sock.once("error", onErr);
      sock.once("connect", () => {
        sock.off("error", onErr);
        this.socket = sock;
        this.connected = true;
        this.rxBuffer = "";

        sock.on("data", (chunk) => this.onData(chunk.toString("utf8")));
        sock.on("close", () => this.onSocketClosed());
        sock.on("error", () => this.onSocketClosed());
        resolve();
      });
    });
  }

  private onData(chunk: string): void {
    this.rxBuffer += chunk;
    let nl = this.rxBuffer.indexOf("\n");
    while (nl !== -1) {
      const line = this.rxBuffer.slice(0, nl).trim();
      this.rxBuffer = this.rxBuffer.slice(nl + 1);
      if (line.length > 0) {
        this.handleLine(line);
      }
      nl = this.rxBuffer.indexOf("\n");
    }
  }

  private handleLine(line: string): void {
    let msg: Record<string, unknown>;
    try {
      msg = JSON.parse(line) as Record<string, unknown>;
    } catch {
      return;
    }

    if ("event" in msg && msg.event && typeof msg.event === "object") {
      const ev = msg.event as BodyEvent;
      if (typeof ev.seq === "number" && ev.seq > this.lastEventSeq) {
        this.lastEventSeq = ev.seq;
      }
      for (const fn of this.listeners) {
        try {
          fn(ev);
        } catch {
          // Isolate listener errors
        }
      }
      return;
    }

    if (typeof msg.id === "number") {
      const p = this.pending.get(msg.id);
      if (!p) return;
      clearTimeout(p.timer);
      this.pending.delete(msg.id);
      if (msg.ok) {
        p.resolve(msg.result);
      } else {
        p.reject(new Error(String(msg.error ?? "UDS RPC failed")));
      }
    }
  }

  private onSocketClosed(): void {
    this.connected = false;
    this.socket = null;
    this.stopHeartbeat();
    for (const [, p] of this.pending) {
      clearTimeout(p.timer);
      p.reject(new Error("UDS connection closed"));
    }
    this.pending.clear();
    this.scheduleReconnect();
  }

  private scheduleReconnect(): void {
    if (!this.disposed && this.opts.autoReconnect && !this.reconnectTimer) {
      const delay = this.backoffMs;
      this.backoffMs = Math.min(this.backoffMs * 2, 5000);
      this.reconnectTimer = setTimeout(() => {
        this.reconnectTimer = null;
        if (this.disposed) return;
        this.connect().catch(() => {
          // connect() schedules the next backoff cycle automatically
        });
      }, delay);
    }
  }

  private startHeartbeat(): void {
    this.stopHeartbeat();
    if (this.opts.heartbeatMs <= 0) return;
    this.heartbeatTimer = setInterval(() => {
      if (!this.connected) return;
      this.rpc("ping", {}).catch(() => {
        this.socket?.destroy();
      });
    }, this.opts.heartbeatMs);
  }

  private stopHeartbeat(): void {
    if (this.heartbeatTimer) {
      clearInterval(this.heartbeatTimer);
      this.heartbeatTimer = null;
    }
  }

  public rpc<T = unknown>(
    method: string,
    params: Record<string, unknown> = {},
    timeoutMs?: number,
  ): Promise<T> {
    if (!this.socket || !this.connected) {
      return Promise.reject(new Error(`UdsBodyClient not connected (method=${method})`));
    }
    const id = this.nextId++;
    const payload = JSON.stringify({ id, method, params }) + "\n";
    const effectiveTimeout = Math.max(1000, timeoutMs ?? this.opts.requestTimeoutMs);

    return new Promise<T>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`UDS RPC ${method} timed out after ${effectiveTimeout}ms`));
      }, effectiveTimeout);

      this.pending.set(id, {
        resolve: resolve as (v: unknown) => void,
        reject,
        timer,
      });

      this.socket!.write(payload, (err) => {
        if (err) {
          clearTimeout(timer);
          this.pending.delete(id);
          reject(err);
        }
      });
    });
  }

  public async hello(params?: {
    clientId?: string;
    role?: ClientRole;
    afterSeq?: number;
  }): Promise<HelloResult> {
    try {
      const res = await this.rpc<{
        protocolVersion: string;
        instanceId: string;
        features: string[];
        role: ClientRole;
      }>("hello", {
        protocolVersion: BODY_PROTOCOL_VERSION,
        clientId: params?.clientId ?? this.opts.clientId,
        role: params?.role ?? this.opts.role,
        afterSeq: params?.afterSeq,
        lastInstanceId: this.instanceId,
      });
      this.protocolVersion = res.protocolVersion ?? "2.1";
      this.instanceId = res.instanceId;
      this.features = res.features ?? [];
      return {
        protocolVersion: this.protocolVersion,
        instanceId: this.instanceId,
        features: this.features,
        role: res.role ?? this.opts.role,
      };
    } catch {
      // Graceful fallback for legacy v2.0 daemons without `hello`
      this.protocolVersion = "2.0";
      this.features = [];
      return {
        protocolVersion: "2.0",
        instanceId: "legacy-v20",
        features: [],
        role: this.opts.role,
      };
    }
  }

  public async manifest(): Promise<BodyManifest> {
    return await this.rpc<BodyManifest>("manifest");
  }

  public async state(): Promise<BodyState> {
    return await this.rpc<BodyState>("state");
  }

  public async look(args: { camera?: string; find?: string }): Promise<LookResult> {
    const wire = await this.rpc<{
      camera: string;
      mediaType: string;
      dataBase64: string;
      width?: number;
      height?: number;
      capturedAtMs?: number;
    }>("look", { camera: args.camera ?? "main", find: args.find });
    const st = await this.state();
    const bytes = new Uint8Array(Buffer.from(wire.dataBase64 ?? "", "base64"));
    return {
      state: st,
      images: [
        {
          camera: wire.camera,
          mediaType: (wire.mediaType as "image/jpeg" | "image/png" | "image/webp") ?? "image/png",
          bytes,
          width: wire.width,
          height: wire.height,
          capturedAtMs: wire.capturedAtMs,
        },
      ],
    };
  }

  public async check(plan: JsonObject): Promise<CheckPlanResult> {
    return await this.rpc<CheckPlanResult>("check", plan as Record<string, unknown>);
  }

  public async startGoal(
    skill: string,
    params: JsonObject,
    options?: { deadlineMs?: number },
  ): Promise<BodyGoal> {
    return await this.rpc<BodyGoal>("startGoal", {
      skill,
      params,
      deadlineMs: options?.deadlineMs,
    });
  }

  public async awaitGoal(
    goalId: string,
    waitMs: number,
    signal?: AbortSignal,
  ): Promise<GoalWaitResult> {
    if (signal?.aborted) {
      const st = await this.state();
      return {
        goal: {
          id: goalId,
          skill: "",
          params: {},
          resources: [],
          epoch: 0,
          status: "preempted",
        },
        state: st,
        waitEndedBy: "cancelled",
      };
    }
    const goal = await this.rpc<BodyGoal>(
      "awaitGoal",
      { goalId, timeoutMs: waitMs },
      Math.max(waitMs + 5_000, this.opts.requestTimeoutMs),
    );
    const st = await this.state();
    const done = goal.status !== "running" && goal.status !== "accepted";
    return {
      goal,
      state: st,
      waitEndedBy: done ? "completed" : "timeout",
    };
  }

  public async cancelGoal(goalId: string): Promise<BodyState> {
    await this.rpc("cancelGoal", { goalId });
    return await this.state();
  }

  public async attention(goalId: string, policy: OnAttentionPolicy): Promise<BodyState> {
    await this.rpc("attention", { goalId, kind: policy === "slow" ? "thinking" : "listening" });
    return await this.state();
  }

  public async stop(options?: {
    scope?: readonly string[];
    reason?: string;
    hard?: boolean;
    source?: "agent" | "human";
    principal?: string;
  }): Promise<BodyState> {
    return await this.rpc<BodyState>("stop", {
      by: options?.principal ?? options?.source ?? this.opts.clientId,
      reason: options?.reason ?? "stop requested",
      scope: options?.scope,
      hard: options?.hard,
    });
  }

  public async resume(options?: {
    authorizedByHuman?: boolean;
    authorizedBy?: string;
    principal?: string;
    reason?: string;
  }): Promise<BodyState> {
    return await this.rpc<BodyState>("resume", {
      by: options?.authorizedBy ?? options?.principal ?? this.opts.clientId,
      reason: options?.reason,
    });
  }

  public async watch(spec: WatchSpec): Promise<{ id: string }> {
    return await this.rpc<{ id: string }>("watch", spec as unknown as Record<string, unknown>);
  }

  public async unwatch(id: string): Promise<{ removed: boolean }> {
    await this.rpc("unwatch", { id });
    return { removed: true };
  }

  public async sendVoiceUtterance(text: string, speaker = "child"): Promise<unknown> {
    return await this.rpc("voice.utterance", { text, speaker });
  }

  public subscribe(onEvent: (event: BodyEvent) => void): () => void {
    this.listeners.add(onEvent);
    return () => {
      this.listeners.delete(onEvent);
    };
  }

  public async dispose(): Promise<void> {
    this.disposed = true;
    this.stopHeartbeat();
    if (this.reconnectTimer) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    this.socket?.destroy();
    this.socket = null;
    this.connected = false;
    if (this.child) {
      if (process.platform === "win32") {
        this.child.kill();
      } else {
        this.child.kill("SIGTERM");
      }
      this.child = null;
    }
  }
}
