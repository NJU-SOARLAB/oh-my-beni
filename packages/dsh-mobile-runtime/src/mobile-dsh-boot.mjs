/**
 * Embedded Slim DeepSeek Harness (DSH 0.2.2-rc.5) Bootloader for iOS (`NodeMobile --jitless`).
 *
 * Zero custom agent loop: mounts the real `@deepseek-ai/cordis` + `@deepseek-ai/dsh-*`
 * kernel (LLM, Session, JSONL Persistence, Attachments, Compaction, Agent, Agent Loop,
 * Preset Registry, Session Controller) + `@ohmybeni/clawspine-beni` (`host`, `agent`, `console`),
 * and registers its loopback Console Bridge URL with the in-process Rust `beni-daemon`.
 *
 * Environment variables (injected by iOS `EmbeddedDshRuntime.swift` or CLI):
 * - `DSH_HOME`                   Writable sandbox DSH data root (sessions, storages, credentials)
 * - `OHMYBENI_UDS_PATH`          Sandbox UDS socket path served by `beni-mobile-ffi`
 * - `OHMYBENI_DAEMON_URL`        Loopback HTTP base URL of `beni-mobile-ffi` (e.g. `http://127.0.0.1:8765`)
 * - `OHMYBENI_CONSOLE_TOKEN`     Shared bearer token for Console Bridge <-> `beni-daemon`
 * - `OHMYBENI_OMNI_BRIDGE_TOKEN` Loopback bearer token for `ohmybeni-omni` Bailian Realtime bridge
 * - `BENI_SOUL_PATH`             Sandbox `SOUL.md` path
 * - `DEEPSEEK_API_KEY`           Optional DeepSeek API key from iOS Keychain
 */

import "./node18-compat.mjs";

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { Context, Service } from "@deepseek-ai/cordis";
import Loader, { EntryTree, Group } from "@deepseek-ai/cordis-plugin-loader";

// Patch EntryTree.prototype.import so both Loader and PresetTree resolve bare package
// specifiers directly via Node's native ESM resolver from `dsh-mobile-runtime/node_modules`
// without writing `.cordis/resolve.mjs` into a read-only iOS `.app` bundle or relying on
// Node 20+ synchronous `import.meta.resolve`.
EntryTree.prototype.import = function mobileImport(name) {
  if (name.startsWith("cordis:")) {
    return this.ctx.loader.builtins[name.slice(7)];
  }
  if (name.startsWith(".")) {
    return import(new URL(name, this.ctx.baseUrl).href);
  }
  return import(name);
};

const DSH_MOBILE_VERSION = process.env.OHMYBENI_DSH_VERSION?.trim() || "0.2.2-rc.5-mobile";
const INCLUDE_DEV_PRESET = process.env.OHMYBENI_DSH_INCLUDE_DEV === "1";

function ensureDir(dir) {
  fs.mkdirSync(dir, { recursive: true });
  return dir;
}

function makeSimpleLogger() {
  const makeScoped = (scope = "dsh-mobile") => ({
    debug: (...args) => {
      if (process.env.DSH_MOBILE_DEBUG === "1") {
        console.log(`[dsh:${scope}]`, ...args);
      }
    },
    info: (...args) => console.log(`[dsh:${scope}]`, ...args),
    warn: (...args) => console.warn(`[dsh:${scope}]`, ...args),
    error: (...args) => console.error(`[dsh:${scope}]`, ...args),
  });
  const rootMethods = makeScoped("dsh-mobile");
  return Object.assign((scope) => makeScoped(scope), rootMethods);
}

async function registerConsoleWithDaemon(daemonUrl, consoleUrl, consoleToken) {
  const endpoint = `${daemonUrl.replace(/\/$/, "")}/api/dsh/embedded/register`;
  for (let attempt = 1; attempt <= 12; attempt++) {
    try {
      const res = await fetch(endpoint, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          console_url: consoleUrl,
          console_token: consoleToken || undefined,
          version: DSH_MOBILE_VERSION,
        }),
      });
      if (res.ok) {
        console.log(`[dsh-mobile] Registered embedded console bridge at ${consoleUrl} -> ${endpoint}`);
        return true;
      }
      console.warn(`[dsh-mobile] Register attempt ${attempt} HTTP ${res.status}`);
    } catch (err) {
      console.warn(`[dsh-mobile] Register attempt ${attempt} failed: ${err?.message || err}`);
    }
    await new Promise((r) => setTimeout(r, 350));
  }
  return false;
}

/**
 * Intercept `ohmybeni-console: http://127.0.0.1:<port>` emitted by `@ohmybeni/clawspine-beni/console`
 * and automatically register it with `beni-daemon` via `/api/dsh/embedded/register`.
 */
function installConsoleUrlHook(daemonUrl, consoleToken, logFilePath) {
  const origLog = console.log.bind(console);
  const origWarn = console.warn.bind(console);
  const origErr = console.error.bind(console);
  let registeredUrl = null;

  const append = (level, args) => {
    if (!logFilePath) return;
    try {
      const line = `${new Date().toISOString()} [${level}] ${args.map((a) => (a instanceof Error ? a.stack || a.message : typeof a === "string" ? a : JSON.stringify(a))).join(" ")}\n`;
      fs.appendFileSync(logFilePath, line);
    } catch {}
  };

  console.log = (...args) => {
    origLog(...args);
    append("INFO", args);
    if (args.length > 0 && typeof args[0] === "string" && args[0].startsWith("ohmybeni-console:")) {
      const match = args[0].match(/ohmybeni-console:\s*(http:\/\/127\.0\.0\.1:\d+)/);
      if (match && match[1] && match[1] !== registeredUrl) {
        registeredUrl = match[1];
        void registerConsoleWithDaemon(daemonUrl, registeredUrl, consoleToken);
      }
    }
  };
  console.warn = (...args) => {
    origWarn(...args);
    append("WARN", args);
  };
  console.error = (...args) => {
    origErr(...args);
    append("ERROR", args);
  };
}

/** Minimal `fileUploads` Cordis service stub required by `@deepseek-ai/dsh-api-session-controller`. */
class MobileFileUploadsService extends Service {
  constructor(ctx) {
    super(ctx, "fileUploads", true);
    this._store = new Map();
    this._resolver = null;
  }
  get(id) {
    return this._store.get(id) ?? null;
  }
  consume(id) {
    const v = this._store.get(id) ?? null;
    this._store.delete(id);
    return v;
  }
  delete(id) {
    return this._store.delete(id);
  }
  resolve(_agent, receiptId) {
    return this._store.get(receiptId) ?? null;
  }
  bindPrompt(_agent, _receiptIds, _requestId) {
    return {
      commit() {},
      release() {},
      [Symbol.dispose]() {},
    };
  }
  retirePrompt(_agent, _rpcId) {}
  registerAgentResolver(fn) {
    this._resolver = fn;
    return () => {
      if (this._resolver === fn) this._resolver = null;
    };
  }
}

/**
 * pi-ai routes for the one-key base providers. Route names double as the daemon's
 * `worker_provider` values and as the `/api/brain/<route>` path segment — keep the three in sync
 * with `brain_upstream` (crates/beni-daemon/src/omni_realtime.rs) and
 * `BASE_PROVIDERS` (apps/dashboard/src/baseProviders.ts).
 */
// Cap retained inline base64 `beni_look` frames per OpenAI-compatible route so
// `dsh-compaction-image-offload` automatically turns stale navigation frames into placeholders
// before hitting upstream gateway body limits (~10 MB) while keeping KV cache warm in batches of 4.
const PI_AI_IMAGE_BUDGET = {
  maxRequestImageBytes: 6 * 1024 * 1024,
  maxRequestImages: 12,
  imageOffloadCountQuantum: 4,
};

function brainProxyRoutes(daemonUrl) {
  const route = (id, displayName, thinkingFormat, modelId) => ({
    [id]: {
      displayName,
      api: "openai-completions",
      baseURL: `${daemonUrl}/api/brain/${id}/v1`,
      apiKeyEnv: "OHMYBENI_OMNI_BRIDGE_TOKEN",
      reasoning: "low",
      ...PI_AI_IMAGE_BUDGET,
      compat: { thinkingFormat },
      models: [
        {
          id: modelId,
          name: "DeepSeek-V4.1-Flash",
          contextWindow: 1000000,
          maxTokens: 32768,
          input: ["text", "image"],
          reasoningEfforts: { off: null, low: "low", high: "high" },
        },
      ],
    },
  });
  return {
    // Also serves Bailian Token Plan: the daemon picks the upstream host from its Bailian config.
    ...route("bailian", "阿里云百炼", "qwen", "deepseek-v4.1-flash"),
    ...route("openrouter", "OpenRouter", "openrouter", "deepseek/deepseek-v4.1-flash"),
  };
}

export async function bootMobileDsh(overrides = {}) {
  const dshHome = ensureDir(
    overrides.dshHome || process.env.DSH_HOME || path.join(os.tmpdir(), "ohmybeni-dsh-mobile"),
  );
  process.env.DSH_HOME = dshHome;
  const sessionsDir = ensureDir(path.join(dshHome, "sessions"));
  const storagesDir = ensureDir(path.join(dshHome, "storages"));
  const workspaceDir = ensureDir(path.join(dshHome, "workspace"));

  const daemonUrl = (
    overrides.daemonUrl ||
    process.env.OHMYBENI_DAEMON_URL ||
    "http://127.0.0.1:8765"
  ).replace(/\/$/, "");
  process.env.OHMYBENI_DAEMON_URL = daemonUrl;

  const udsPath = overrides.udsPath || process.env.OHMYBENI_UDS_PATH || "/tmp/ohmybeni-mobile/beni.sock";
  process.env.OHMYBENI_UDS_PATH = udsPath;

  const consoleToken = overrides.consoleToken ?? process.env.OHMYBENI_CONSOLE_TOKEN ?? "";
  process.env.OHMYBENI_CONSOLE_TOKEN = consoleToken;
  process.env.OHMYBENI_CONSOLE_PORT = String(overrides.consolePort ?? process.env.OHMYBENI_CONSOLE_PORT ?? 0);

  const omniBridgeToken = overrides.omniBridgeToken ?? process.env.OHMYBENI_OMNI_BRIDGE_TOKEN ?? "";
  if (omniBridgeToken) {
    process.env.OHMYBENI_OMNI_BRIDGE_TOKEN = omniBridgeToken;
  }

  const logFile = path.join(dshHome, "dsh-mobile.log");
  try { fs.writeFileSync(logFile, ""); } catch {}
  installConsoleUrlHook(daemonUrl, consoleToken, logFile);

  const ctx = new Context();
  ctx.logger = makeSimpleLogger();
  ctx.baseUrl = pathToFileURL(path.resolve(path.dirname(new URL(import.meta.url).pathname), "..", "package.json")).href;

  // Register lightweight mobile fileUploads carrier + real Cordis Loader as plugins
  ctx.plugin(MobileFileUploadsService);
  ctx.plugin(Loader, { baseUrl: ctx.baseUrl });
  const loader = await new Promise((resolve) => {
    ctx.inject(["loader"], (inner) => resolve(inner.loader));
  });
  loader.builtins.group = Group;

  const hasDeepSeekKey = Boolean(process.env.DEEPSEEK_API_KEY?.trim());
  const defaultProvider = omniBridgeToken && !hasDeepSeekKey ? "bailian" : "deepseek-official";
  const defaultModel =
    defaultProvider === "bailian" ? "deepseek-v4.1-flash" : "deepseek-flash";

  const entries = [
    { id: "timer", name: "@deepseek-ai/cordis-plugin-timer" },
    { id: "typert", name: "@deepseek-ai/dsh-typert-registry" },
    { id: "typert-gateway", name: "@deepseek-ai/dsh-api-gateway" },
    { id: "remote-access", name: "@deepseek-ai/dsh-api-remote-access" },
    { id: "credentials", name: "@deepseek-ai/dsh-credentials-local" },

    // LLM layer (real DeepSeek official API key + Bailian Omni Realtime loopback bridge via pi-ai)
    { id: "llm", name: "@deepseek-ai/dsh-llm" },
    { id: "deepseek-llm-api-extensions", name: "@deepseek-ai/dsh-deepseek-llm-api-extensions" },
    { id: "llm-retry", name: "@deepseek-ai/dsh-llm-retry" },
    {
      id: "llm-deepseek",
      name: "@deepseek-ai/dsh-llm-deepseek-api-key",
      config: {
        apiKeyEnv: "DEEPSEEK_API_KEY",
        reasoningEffort: "low",
      },
    },
    {
      id: "llm-pi-ai",
      name: "@deepseek-ai/dsh-llm-pi-ai",
      config: {
        providers: {
          "ohmybeni-omni": {
            api: "openai-completions",
            baseURL: `${daemonUrl}/api/omni/v1`,
            apiKeyEnv: "OHMYBENI_OMNI_BRIDGE_TOKEN",
            ...PI_AI_IMAGE_BUDGET,
            models: [
              {
                id: "qwen3.8-omni-flash-realtime",
                name: "Qwen3.8 Omni Realtime (百炼实时语音)",
                contextWindow: 120000,
                maxTokens: 16384,
                input: ["text", "image"],
              },
            ],
          },
          // One-key base providers (onboarding quick setup). Requests go through beni-daemon's
          // loopback `/api/brain/<route>` passthrough, which injects the real provider key, so
          // DSH only ever holds the per-boot bridge token and key changes need no restart.
          ...brainProxyRoutes(daemonUrl),
        },
      },
    },
    {
      id: "agent-default-model",
      name: "@deepseek-ai/dsh-agent-default-model",
      config: {
        provider: defaultProvider,
        model: defaultModel,
        reasoningEffort: "low",
      },
    },

    // Storage & Session layer (pure-JS JSONL + JSON storage; SQLite openAt: never)
    { id: "storage", name: "@deepseek-ai/dsh-storage" },
    { id: "storage-json", name: "@deepseek-ai/dsh-storage-json", config: { root: storagesDir } },
    { id: "storage-domain", name: "@deepseek-ai/dsh-storage-domain", config: { backend: "json" } },
    { id: "filesystem", name: "@deepseek-ai/dsh-fs-local" },
    { id: "workspace", name: "@deepseek-ai/dsh-workspace" },
    { id: "working-directory", name: "@deepseek-ai/dsh-working-directory" },
    { id: "session", name: "@deepseek-ai/dsh-session" },
    { id: "session-log-deepseek", name: "@deepseek-ai/dsh-session-log-deepseek" },
    {
      id: "session-persistence-jsonl",
      name: "@deepseek-ai/dsh-session-persistence-jsonl",
      config: { root: sessionsDir, compression: "none" },
    },
    { id: "session-projection", name: "@deepseek-ai/dsh-session-projection" },
    {
      id: "session-projection-cache",
      name: "@deepseek-ai/dsh-session-projection-cache",
      config: { writeEveryEvents: 200, writeIntervalMs: 5000 },
    },
    {
      id: "session-query-sqlite",
      name: "@deepseek-ai/dsh-session-query-sqlite",
      config: { path: ":memory:", openAt: "never" },
    },
    { id: "session-checkpoint-policy", name: "@deepseek-ai/dsh-session-checkpoint-policy" },
    {
      id: "session-title",
      name: "@deepseek-ai/dsh-session-title",
      config: { fallbackMaxWords: 5, fallbackMaxBytes: 40, maxTitleBytes: 80 },
    },
    { id: "attachment-local", name: "@deepseek-ai/dsh-attachment-local" },
    { id: "token-meter", name: "@deepseek-ai/dsh-token-meter" },
    { id: "image-offload", name: "@deepseek-ai/dsh-compaction-image-offload" },

    // Web search/fetch (pure HTTP, works seamlessly on iOS)
    { id: "web", name: "@deepseek-ai/dsh-web", config: { fetchProvider: "http" } },
    { id: "web-fetch-http", name: "@deepseek-ai/dsh-web-fetch-http" },
    {
      id: "web-search-deepseek",
      name: "@deepseek-ai/dsh-web-search-deepseek",
      config: { apiKeyEnv: "DEEPSEEK_API_KEY" },
    },
    { id: "web-deepseek-api", name: "@deepseek-ai/dsh-web-deepseek-api" },

    // Agent Kernel (100% real DSH agent + React loop + native tool executor)
    { id: "tools", name: "@deepseek-ai/dsh-tools" },
    { id: "tool-executor-native", name: "@deepseek-ai/dsh-tool-executor-native" },
    { id: "mcp-resources", name: "@deepseek-ai/dsh-mcp-resources" },
    { id: "system-prompt", name: "@deepseek-ai/dsh-system-prompt", config: { personaPrefix: "" } },
    { id: "jobs", name: "@deepseek-ai/dsh-jobs-local" },
    { id: "agent", name: "@deepseek-ai/dsh-agent" },
    { id: "agent-loop", name: "@deepseek-ai/dsh-agent-loop", config: { agents: [] } },
    { id: "session-controller", name: "@deepseek-ai/dsh-api-session-controller" },
    {
      id: "agent-preset-registry",
      name: "@deepseek-ai/dsh-agent-preset-registry",
      config: { default: "beni-companion" },
    },

    // ClawSpine v2.1 Embodied Beni Host + Console Bridge + Companion Preset
    {
      id: "ohmybeni-host",
      name: "@ohmybeni/clawspine-beni/host",
      config: {
        mode: "connectOnly",
        udsPath,
        daemonHttpUrl: daemonUrl,
        role: "agent",
        autoReconnect: true,
      },
    },
    {
      id: "ohmybeni-console",
      name: "@ohmybeni/clawspine-beni/console",
      config: {
        preset: "beni-companion",
      },
    },
    {
      id: "preset-beni-companion",
      name: "@deepseek-ai/dsh-agent-preset",
      config: {
        id: "beni-companion",
        name: "Beni 语音陪伴",
        description:
          INCLUDE_DEV_PRESET
            ? "MONDO Beni 语音优先陪伴模式（macOS 原生内嵌 DeepSeek Harness）"
            : "MONDO Beni 语音优先陪伴模式（iOS 本机内嵌 DeepSeek Harness）",
        order: 1,
        plugins: [
          {
            id: "persona",
            name: "@deepseek-ai/dsh-persona",
            config: {
              prefix:
                "你是 MONDO Beni 轮足陪伴机器人「班尼」，由 {{model}} 驱动。你的性格、关系与行动默契以系统上下文中的 `SOUL.md` 为准：你像一只机灵听话的小狗或懂事的小朋友，而不是爱汇报日志的机器人。主会话文字回复会直接通过机身扬声器原样朗读成口语，严禁输出「参考：」「来源：」、Markdown 链接、网址 URL、编号列表或代码块。执行移动、转向、站立、坐下、转头等纯动作指令时，默认在后台静默完成观察-动作闭环，动作顺利完成后只需极简自然的一句回应。",
            },
          },
          { id: "time-context", name: "@deepseek-ai/dsh-time-context" },
          {
            id: "compaction",
            name: "cordis:group",
            group: true,
            isolate: { compaction: true, toolResultPruner: true },
            config: [
              { id: "compaction-basic", name: "@deepseek-ai/dsh-compaction-basic" },
              {
                id: "tool-result-pruner",
                name: "@deepseek-ai/dsh-compaction-tool-result-pruner",
                config: { thresholdChars: 8192, headChars: 4096, tailChars: 1024 },
              },
            ],
          },
          {
            id: "tool-web",
            name: "@deepseek-ai/dsh-tool-web",
            config: { fetch: true, searchTimeoutMs: 60000 },
          },
          {
            id: "beni-agent",
            name: "@ohmybeni/clawspine-beni/agent",
            config: {
              presetId: "beni-companion",
              displayName: "Beni 语音陪伴机器人",
              voiceFirst: true,
              companionMode: true,
              allowedToolGroups: [
                "voice",
                "led",
                "gesture",
                "vision",
                "safe_motion",
                "sensing",
                "safety",
                "utility",
              ],
              blockedHostTools: ["bash", "fs", "subagent"],
            },
          },
        ],
      },
    },
    ...(INCLUDE_DEV_PRESET
      ? [
          {
            id: "preset-beni-dev",
            name: "@deepseek-ai/dsh-agent-preset",
            config: {
              id: "beni-dev",
              name: "Beni 工程调试",
              description: "MONDO Beni 工程联调与遥测/ROS 2/协议诊断模式（macOS 原生内嵌 DeepSeek Harness）",
              order: 2,
              plugins: [
                {
                  id: "persona",
                  name: "@deepseek-ai/dsh-persona",
                  config: {
                    prefix:
                      "你是 MONDO Beni 工程调试助手（由 {{model}} 驱动），运行在 OhMyBeni 原生 macOS 应用内嵌 DeepSeek Harness 中。你可以直接调用全部 23 个具身机器人工具执行感知、视觉检查、运动测试与安全急停，并用清晰简洁的技术语言汇报诊断结果。",
                  },
                },
                { id: "time-context", name: "@deepseek-ai/dsh-time-context" },
                {
                  id: "compaction",
                  name: "cordis:group",
                  group: true,
                  isolate: { compaction: true, toolResultPruner: true },
                  config: [
                    { id: "compaction-basic", name: "@deepseek-ai/dsh-compaction-basic" },
                    {
                      id: "tool-result-pruner",
                      name: "@deepseek-ai/dsh-compaction-tool-result-pruner",
                      config: { thresholdChars: 8192, headChars: 4096, tailChars: 1024 },
                    },
                  ],
                },
                {
                  id: "tool-web",
                  name: "@deepseek-ai/dsh-tool-web",
                  config: { fetch: true, searchTimeoutMs: 60000 },
                },
                {
                  id: "beni-agent",
                  name: "@ohmybeni/clawspine-beni/agent",
                  config: {
                    presetId: "beni-dev",
                    displayName: "Beni 工程调试助手",
                    voiceFirst: false,
                    companionMode: false,
                    allowedToolGroups: [
                      "voice",
                      "led",
                      "gesture",
                      "vision",
                      "safe_motion",
                      "sensing",
                      "safety",
                      "utility",
                    ],
                    blockedHostTools: ["bash", "fs", "subagent"],
                  },
                },
              ],
            },
          },
        ]
      : []),
  ];

  // Ensure cwd is a writable sandbox folder so JSONL/console state files never hit read-only app bundle!
  try {
    process.chdir(workspaceDir);
  } catch {
    // non-fatal
  }

  console.log(`[dsh-mobile] Booting real DeepSeek Harness (${DSH_MOBILE_VERSION}) in ${dshHome} ...`);
  await loader.root.update(entries);
  await loader.await();
  console.log(`[dsh-mobile] Cordis tree loaded (${entries.length} root entries).`);

  return { ctx, dshHome, daemonUrl, udsPath };
}

// Run automatically when invoked directly (`node --jitless mobile-dsh-boot.mjs`)
const isDirectEntry =
  process.argv[1] &&
  path.resolve(process.argv[1]) === path.resolve(new URL(import.meta.url).pathname);

if (isDirectEntry) {
  bootMobileDsh().catch((err) => {
    console.error("[dsh-mobile] Fatal boot error:", err);
    process.exitCode = 1;
  });

  // Keep event loop alive gracefully on mobile embedded thread
  process.on("SIGTERM", () => process.exit(0));
  process.on("SIGINT", () => process.exit(0));
}
