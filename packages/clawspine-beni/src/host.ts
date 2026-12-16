import os from "node:os";
import path from "node:path";
import type { BodyClient, BodyManifest, BodyState, ClientRole } from "@ohmybeni/protocol-ts";
import { normalizeIpcPath, UdsBodyClient } from "./uds-body-client.js";
import { BeniEventBridge } from "./event-bridge.js";

export interface BeniHostConfig {
  readonly mode?: "connectOnly" | "spawn";
  readonly udsPath?: string;
  readonly daemonHttpUrl?: string;
  readonly role?: ClientRole;
  readonly autoReconnect?: boolean;
  readonly spawnCommand?: readonly string[];
  readonly spawnCwd?: string;
}

/** Exact Fetch route descriptor accepted by DSH 0.2.2-rc.5 `ctx.connection.fetch.register(route)`. */
export interface DshExactFetchRoute {
  readonly path: string;
  readonly methods: readonly string[];
  readonly requestBody: "buffered" | "streaming";
  readonly fetch: (req: Request) => Promise<Response> | Response;
}

/** Minimal structural Cordis 4 / DSH 0.2.2-rc.5 Context shape (zero hard runtime coupling). */
export interface CordisLikeContext {
  on?(event: string, listener: (...args: unknown[]) => unknown): () => void;
  set?(name: string, service: unknown): void;
  provide?(name: string, value: unknown): () => void;
  get?(name: string): unknown;
  effect?(
    callback: () => void | (() => void | Promise<void>) | Promise<void | (() => void | Promise<void>)>,
    label?: string,
  ): () => void;
  inject?(deps: readonly string[], callback: (ctx: CordisLikeContext) => unknown): unknown;
  logger?:
    | ((name: string) => { info(...a: unknown[]): void; warn(...a: unknown[]): void; error(...a: unknown[]): void })
    | { info(...a: unknown[]): void; warn(...a: unknown[]): void; error(...a: unknown[]): void };
  connection?: {
    fetch?: {
      register?(route: DshExactFetchRoute): () => void;
    };
  };
  tools?: {
    register?(definition: Record<string, unknown>): () => void;
  };
  systemPrompt?: {
    section?(section: {
      readonly name: string;
      readonly order: number;
      readonly text: string | ((context: unknown) => string);
    }): () => void;
  };
}

export interface BeniHostService {
  readonly client: UdsBodyClient;
  readonly eventBridge: BeniEventBridge;
  readonly daemonHttpUrl: string;
  readonly udsPath: string;
  getManifest(): Promise<BodyManifest>;
  getState(): Promise<BodyState>;
  dispose(): Promise<void>;
}

export function resolveDefaultUdsPath(raw?: string): string {
  const envOverride = process.env.OHMYBENI_UDS_PATH?.trim();
  if (envOverride) {
    return normalizeIpcPath(envOverride);
  }
  const user = process.env.USER || process.env.USERNAME || os.userInfo().username || "user";
  const safeUser = user.replace(/[^A-Za-z0-9._-]/g, "_");
  if (!raw) {
    if (process.platform === "win32") {
      return `\\\\.\\pipe\\ohmybeni-${safeUser}-beni`;
    }
    return path.join("/tmp", `ohmybeni-${user}`, "beni.sock");
  }
  return normalizeIpcPath(raw.replaceAll("${USER}", safeUser));
}

function resolveLogger(ctx: CordisLikeContext, scope: string) {
  if (typeof ctx.logger === "function") return ctx.logger(scope);
  return ctx.logger;
}

/**
 * ClawSpine v2.1 Host Plugin (`@ohmybeni/clawspine-beni/host`):
 * - Owns the single persistent `UdsBodyClient` to external Rust `beni-daemon` (`connectOnly` by default).
 * - Zero dual pause latch: `beni-daemon` is the single authority for `BodyState.mode` / `pause`.
 * - Registers exact HTTP status/control routes via DSH 0.2.2-rc.5 `ctx.connection.fetch.register(route)`
 *   (no DSH upstream patches needed!).
 */
export function createBeniHost(config: BeniHostConfig = {}): BeniHostService {
  const udsPath = resolveDefaultUdsPath(config.udsPath);
  const daemonHttpUrl = (
    process.env.OHMYBENI_DAEMON_URL?.trim() ||
    config.daemonHttpUrl ||
    "http://127.0.0.1:8765"
  ).replace(/\/$/, "");

  const client = new UdsBodyClient({
    udsPath,
    mode: config.mode ?? "connectOnly",
    role: config.role ?? "agent",
    autoReconnect: config.autoReconnect ?? true,
    spawnCommand: config.spawnCommand,
    spawnCwd: config.spawnCwd,
  });
  const eventBridge = new BeniEventBridge(client);
  eventBridge.start();

  return {
    client,
    eventBridge,
    daemonHttpUrl,
    udsPath,
    async getManifest() {
      return await client.manifest();
    },
    async getState() {
      return await client.state();
    },
    async dispose() {
      eventBridge.stop();
      await client.dispose();
    },
  };
}

export const name = "ohmybeni-host";

function registerOhmybeniFetchRoutes(
  connCtx: CordisLikeContext,
  host: BeniHostService,
): Array<() => void> {
  const register = connCtx.connection?.fetch?.register;
  if (typeof register !== "function") return [];

  const routes: DshExactFetchRoute[] = [
    {
      path: "/api/ohmybeni/state",
      methods: ["GET"],
      requestBody: "buffered",
      fetch: async () => {
        try {
          const st = await host.client.state();
          return Response.json({
            ok: true,
            connected: host.client.isConnected(),
            daemonHttpUrl: host.daemonHttpUrl,
            udsPath: host.udsPath,
            state: st,
          });
        } catch (err) {
          return Response.json(
            {
              ok: false,
              connected: false,
              daemonHttpUrl: host.daemonHttpUrl,
              udsPath: host.udsPath,
              error: String(err),
            },
            { status: 503 },
          );
        }
      },
    },
    {
      path: "/api/ohmybeni/manifest",
      methods: ["GET"],
      requestBody: "buffered",
      fetch: async () => {
        try {
          const manifest = await host.client.manifest();
          return Response.json({ ok: true, manifest });
        } catch (err) {
          return Response.json({ ok: false, error: String(err) }, { status: 503 });
        }
      },
    },
    {
      path: "/api/ohmybeni/stop",
      methods: ["POST"],
      requestBody: "buffered",
      fetch: async (req) => {
        const body = (await req.json().catch(() => ({}))) as { by?: string; reason?: string };
        const st = await host.eventBridge.requestStop(
          body.by ?? "dsh-ui",
          body.reason ?? "DSH UI E-Stop",
        );
        return Response.json({ ok: true, state: st });
      },
    },
    {
      path: "/api/ohmybeni/resume",
      methods: ["POST"],
      requestBody: "buffered",
      fetch: async (req) => {
        const body = (await req.json().catch(() => ({}))) as { by?: string; reason?: string };
        try {
          const st = await host.eventBridge.requestResume(
            "guardian",
            body.by ?? "dsh-ui",
            body.reason ?? "DSH UI Guardian Resume",
          );
          return Response.json({ ok: true, state: st });
        } catch (err) {
          return Response.json({ ok: false, error: String(err) }, { status: 403 });
        }
      },
    },
  ];

  const disposers: Array<() => void> = [];
  for (const route of routes) {
    try {
      const dispose = register(route);
      if (typeof dispose === "function") disposers.push(dispose);
    } catch {
      // Ignore duplicate route registration across hot reloads
    }
  }
  return disposers;
}

export function apply(ctx: CordisLikeContext, config: BeniHostConfig = {}): void {
  const log = resolveLogger(ctx, "ohmybeni-host");
  const host = createBeniHost(config);

  const disposeService =
    typeof ctx.provide === "function" ? ctx.provide("beniHost", host) : undefined;
  if (!disposeService) {
    ctx.set?.("beniHost", host);
  }

  // Connect asynchronously so DSH startup never blocks if beni-daemon starts a second later
  host.client.connect().then(
    (hello) =>
      log?.info(
        `Connected to beni-daemon (v${hello.protocolVersion}, instance=${hello.instanceId})`,
      ),
    (err) =>
      log?.warn(
        `beni-daemon not yet reachable at ${host.udsPath}; will auto-reconnect: ${String(err)}`,
      ),
  );

  // Register exact DSH 0.2.2-rc.5 Fetch routes once `connection` service is mounted
  const routeDisposers: Array<() => void> = [];
  if (typeof ctx.inject === "function") {
    ctx.inject(["connection"], (connCtx) => {
      const registered = registerOhmybeniFetchRoutes(connCtx, host);
      return () => {
        for (const d of registered) d();
      };
    });
  } else {
    routeDisposers.push(...registerOhmybeniFetchRoutes(ctx, host));
  }

  const cleanup = async () => {
    for (const d of routeDisposers) d();
    routeDisposers.length = 0;
    disposeService?.();
    await host.dispose();
  };

  if (typeof ctx.effect === "function") {
    ctx.effect(() => cleanup, "ohmybeni-host: UDS BodyClient & routes");
  } else {
    ctx.on?.("dispose", () => {
      void cleanup();
    });
  }
}

export type { BodyClient };
