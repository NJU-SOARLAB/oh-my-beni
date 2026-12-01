import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";
import {
  applyAgent,
  applyHost,
  attachBeniAgentSession,
  BeniEventBridge,
  BeniVoiceBridge,
  buildBeniAgentTools,
  buildBeniCompanionSystemPrompt,
  toConsoleDisplayItem,
  UdsBodyClient,
  type CordisLikeContext,
  type DshExactFetchRoute,
} from "../src/index.js";
import type { BodyEvent, BodyManifest, BodyState } from "@ohmybeni/protocol-ts";

function makeTempSock(): string {
  return path.join(os.tmpdir(), `ohmybeni-ts-test-${process.pid}-${Date.now()}-${Math.random().toString(16).slice(2, 6)}.sock`);
}

function startMockUdsServer(sockPath: string, opts?: { rejectHello?: boolean }) {
  const spokenChunks: string[] = [];
  let paused = false;
  const sockets = new Set<net.Socket>();

  const stateObj = (): BodyState => ({
    mode: paused ? "PAUSED" : "READY",
    pause: paused ? { by: "child", reason: "停下", sinceMs: Date.now() } : undefined,
    digest: { battery_soc: 88, localization: "none" },
  });

  const manifestObj: BodyManifest = {
    protocolVersion: "2.1",
    robotId: "beni-01",
    embodiment: "wheeled_biped",
    localization: "none",
    modalities: ["voice_egress", "led_14", "vision"],
    authorization: "per-skill",
    envelopeEnforcement: { hz: 50, by: "daemon" },
    frames: ["base_link", "gimbal_link"],
    cameras: ["main", "stereo"],
    signals: [{ name: "battery_soc", unit: "%", hz: 5 }],
    resources: ["base", "gimbal", "voice", "led", "camera"],
    skills: [],
    envelope: { maxSpeedCompanionMs: 0.4, minObstacleCm: 50 },
    supervision: "attended",
  };

  const server = net.createServer((sock) => {
    sockets.add(sock);
    sock.on("close", () => sockets.delete(sock));
    let buf = "";
    sock.on("data", (d) => {
      buf += d.toString("utf8");
      let nl = buf.indexOf("\n");
      while (nl !== -1) {
        const line = buf.slice(0, nl).trim();
        buf = buf.slice(nl + 1);
        if (line) {
          const req = JSON.parse(line) as { id: number; method: string; params: Record<string, unknown> };
          let reply: Record<string, unknown>;
          if (req.method === "hello") {
            reply = opts?.rejectHello
              ? { id: req.id, ok: false, error: "unknown method hello" }
              : {
                  id: req.id,
                  ok: true,
                  result: {
                    protocolVersion: "2.1",
                    instanceId: "mock-inst-1",
                    features: ["speech", "multi_client"],
                    role: req.params.role ?? "agent",
                  },
                };
          } else if (req.method === "ping") {
            reply = { id: req.id, ok: true, result: { pong: true } };
          } else if (req.method === "manifest") {
            reply = { id: req.id, ok: true, result: manifestObj };
          } else if (req.method === "state") {
            reply = { id: req.id, ok: true, result: stateObj() };
          } else if (req.method === "stop") {
            paused = true;
            reply = { id: req.id, ok: true, result: stateObj() };
          } else if (req.method === "resume") {
            paused = false;
            reply = { id: req.id, ok: true, result: stateObj() };
          } else if (req.method === "attention") {
            reply = { id: req.id, ok: true, result: { ok: true } };
          } else if (req.method === "speech.begin") {
            spokenChunks.length = 0;
            reply = { id: req.id, ok: true, result: { streamId: "sp-1" } };
          } else if (req.method === "speech.push") {
            spokenChunks.push(String(req.params.textDelta ?? ""));
            reply = { id: req.id, ok: true, result: { ok: true } };
          } else if (req.method === "speech.end" || req.method === "speech.cancel") {
            reply = { id: req.id, ok: true, result: { spokenText: spokenChunks.join("") } };
          } else {
            reply = { id: req.id, ok: true, result: {} };
          }
          sock.write(JSON.stringify(reply) + "\n");
        }
        nl = buf.indexOf("\n");
      }
    });
  });

  return new Promise<{
    close: () => Promise<void>;
    pushEvent: (ev: BodyEvent) => void;
  }>((resolve) => {
    server.listen(sockPath, () => {
      resolve({
        pushEvent(ev) {
          const line = JSON.stringify({ event: ev }) + "\n";
          for (const s of sockets) s.write(line);
        },
        close: () =>
          new Promise<void>((res) => {
            for (const s of sockets) s.destroy();
            server.close(() => {
              try {
                fs.unlinkSync(sockPath);
              } catch {
                // ignore
              }
              res();
            });
          }),
      });
    });
  });
}

describe("@ohmybeni/clawspine-beni RFC v2.1 gates", () => {
  it("cordis.patch.yml is strictly insert-only and never disables llm-deepseek", () => {
    const patchPath = path.resolve(import.meta.dirname, "../cordis.patch.yml");
    const raw = fs.readFileSync(patchPath, "utf8");
    const nonComment = raw
      .split("\n")
      .filter((l) => !l.trim().startsWith("#"))
      .join("\n");
    expect(nonComment).toContain("- insert:");
    expect(nonComment).not.toContain("llm-deepseek");
    expect(nonComment).not.toMatch(/disabled:\s*true/);
    expect(nonComment).toContain("preset-beni-companion");
    expect(nonComment).toContain("blockedHostTools");
  });

  it("UdsBodyClient negotiates v2.1 hello, falls back to v2.0, and streams speech + truncation", async () => {
    const sock1 = makeTempSock();
    const srv1 = await startMockUdsServer(sock1);
    const client = new UdsBodyClient({ udsPath: sock1, role: "agent", autoReconnect: false, heartbeatMs: 0 });
    const hello = await client.connect();
    expect(hello.protocolVersion).toBe("2.1");
    expect(hello.instanceId).toBe("mock-inst-1");

    const manifest = await client.manifest();
    expect(manifest.localization).toBe("none");
    const prompt = buildBeniCompanionSystemPrompt(manifest, true);
    expect(prompt).toContain("Localization: none");
    expect(prompt).toContain("per-skill");

    const notices: string[] = [];
    const voice = new BeniVoiceBridge(
      client,
      {
        onTruncationNotice(msg) {
          notices.push(msg);
        },
      },
      50,
    );
    await voice.onAssistantTextDelta("你好呀小朋友，");
    await voice.onAssistantTextDelta("今天想玩什么游戏？");
    const spoken = await voice.onBargeIn("child_barge_in");
    expect(spoken).toBe("你好呀小朋友，今天想玩什么游戏？");
    expect(notices[0]).toContain("[spoken-truncation]");
    expect(notices[0]).toContain("你好呀小朋友");

    await client.dispose();
    await srv1.close();

    // Legacy v2.0 fallback check
    const sock2 = makeTempSock();
    const srv2 = await startMockUdsServer(sock2, { rejectHello: true });
    const client2 = new UdsBodyClient({ udsPath: sock2, autoReconnect: false, heartbeatMs: 0 });
    const h2 = await client2.connect();
    expect(h2.protocolVersion).toBe("2.0");
    await client2.dispose();
    await srv2.close();
  });

  it("EventBridge isolates non-Beni sessions, enforces asymmetric pause/resume, and prunes stale events", async () => {
    const sock = makeTempSock();
    const srv = await startMockUdsServer(sock);
    const client = new UdsBodyClient({ udsPath: sock, role: "guardian", autoReconnect: false, heartbeatMs: 0 });
    await client.connect();

    const bridge = new BeniEventBridge(client);
    bridge.start();

    const woke: string[] = [];
    const steered: string[] = [];
    const detach = bridge.attachSession({
      sessionId: "beni-session-1",
      onInterrupt: (ev) => {
        steered.push(ev.type);
      },
      onWake: (ev) => {
        woke.push(String(ev.facts.text ?? ev.type));
      },
      onAmbient: () => {},
    });

    // Unattached coding session must NEVER be registered or affected
    expect(bridge.isSessionAttached("coding-session-99")).toBe(false);
    expect(bridge.isSessionAttached("beni-session-1")).toBe(true);

    // Asymmetric Stop / Resume checks
    const pausedState = await bridge.requestStop("beni-child-utterance", "停下");
    expect(pausedState.mode).toBe("PAUSED");

    await expect(bridge.requestResume("child-surface", "beni-child-utterance")).rejects.toThrow(/Forbidden/);
    await expect(bridge.requestResume("agent", "beni-agent")).rejects.toThrow(/Forbidden/);
    const resumedState = await bridge.requestResume("guardian", "mom");
    expect(resumedState.mode).toBe("READY");

    // Push wake & coalesced ambient events
    srv.pushEvent({
      type: "utterance",
      epoch: 2,
      seq: 10,
      t: Date.now(),
      level: "wake",
      supersededBy: "never",
      facts: { text: "班尼，讲个小恐龙的故事吧" },
      state: resumedState,
    });
    srv.pushEvent({
      type: "telemetry.tick",
      epoch: 1,
      seq: 11,
      t: Date.now(),
      level: "ambient",
      supersededBy: "newer_same_key",
      coalesceKey: "tel",
      facts: { soc: 80 },
      state: resumedState,
    });
    srv.pushEvent({
      type: "telemetry.tick",
      epoch: 2,
      seq: 12,
      t: Date.now(),
      level: "ambient",
      supersededBy: "newer_same_key",
      coalesceKey: "tel",
      facts: { soc: 81 },
      state: resumedState,
    });

    await new Promise((r) => setTimeout(r, 80));
    expect(woke).toEqual(["班尼，讲个小恐龙的故事吧"]);

    const fresh = bridge.drainFreshAmbientForStep("beni-session-1", 2, new Set());
    expect(fresh).toHaveLength(1);
    expect(fresh[0].facts.soc).toBe(81);

    // Companion toolset contains NO shell/fs/web/subagent tools
    const tools = buildBeniAgentTools(client, { companionMode: true });
    const toolNames = tools.map((t) => t.name);
    expect(toolNames).toContain("beni_say");
    expect(toolNames).toContain("beni_set_led");
    expect(toolNames).toContain("beni_gesture");
    expect(toolNames).not.toContain("bash");

    // Attach helper sanity & single-active-session wake routing (never broadcast utterance to multiple sessions!)
    const woke2: string[] = [];
    const woke3: string[] = [];
    const h = attachBeniAgentSession(
      {
        client,
        eventBridge: bridge,
        daemonHttpUrl: "http://127.0.0.1:8765",
        udsPath: sock,
        getManifest: () => client.manifest(),
        getState: () => client.state(),
        dispose: async () => {},
      },
      "beni-session-2",
      { companionMode: true },
      {
        onSteer: () => {},
        onWakeTurn: (txt) => {
          woke2.push(txt);
        },
        onAppendContext: () => {},
      },
    );
    const detach3 = bridge.attachSession({
      sessionId: "beni-session-3",
      onInterrupt: () => {},
      onWake: (ev) => {
        woke3.push(String(ev.facts.text ?? ev.type));
      },
      onAmbient: () => {},
    });
    expect(h.tools.length).toBeGreaterThan(5);

    // Explicitly select beni-session-2 as active -> ONLY beni-session-2 receives the utterance wake!
    bridge.setActiveSession("beni-session-2");
    srv.pushEvent({
      type: "utterance",
      epoch: 2,
      seq: 13,
      t: Date.now(),
      level: "wake",
      supersededBy: "never",
      facts: { text: "现在几点了" },
      state: resumedState,
    });
    await new Promise((r) => setTimeout(r, 80));
    expect(woke).toEqual(["班尼，讲个小恐龙的故事吧"]); // beni-session-1 must NOT wake again
    expect(woke2).toEqual(["现在几点了"]); // ONLY active beni-session-2 wakes
    expect(woke3).toEqual([]); // stale beni-session-3 must NOT wake

    detach3();
    h.dispose();

    detach();
    bridge.stop();
    await client.dispose();
    await srv.close();
  });

  it("applyHost + applyAgent bind cleanly to DSH 0.2.2-rc.5 Cordis contracts", async () => {
    const sock = makeTempSock();
    const srv = await startMockUdsServer(sock);

    const services = new Map<string, unknown>();
    const fetchRoutes = new Map<string, DshExactFetchRoute>();
    const registeredTools: Array<{ name: string; execute: (args: unknown) => Promise<unknown> }> = [];
    const promptSections: Array<{ name: string; text: string | ((ctx: unknown) => string) }> = [];
    const listeners = new Map<string, Array<(...args: unknown[]) => unknown>>();
    const effectCleanups: Array<() => void | Promise<void>> = [];

    const ctx: CordisLikeContext = {
      provide(name, value) {
        services.set(name, value);
        return () => services.delete(name);
      },
      get(name) {
        return services.get(name);
      },
      inject(deps, cb) {
        if (deps.every((d) => d === "connection" || services.has(d))) {
          const cleanup = cb(ctx);
          if (typeof cleanup === "function") effectCleanups.push(cleanup as () => void);
        }
      },
      effect(cb) {
        const res = cb();
        if (typeof res === "function") effectCleanups.push(res);
        return () => {};
      },
      on(event, fn) {
        const list = listeners.get(event) ?? [];
        list.push(fn);
        listeners.set(event, list);
        return () => {
          const cur = listeners.get(event) ?? [];
          listeners.set(
            event,
            cur.filter((f) => f !== fn),
          );
        };
      },
      connection: {
        fetch: {
          register(route) {
            fetchRoutes.set(route.path, route);
            return () => fetchRoutes.delete(route.path);
          },
        },
      },
      tools: {
        register(def) {
          registeredTools.push(
            def as unknown as {
              name: string;
              execute: (args: unknown) => Promise<unknown>;
              output?: { render?: (args: unknown, value: unknown) => Array<Record<string, unknown>> };
            },
          );
          return () => {};
        },
      },
      systemPrompt: {
        section(sec) {
          promptSections.push(sec);
          return () => {};
        },
      },
    };

    applyHost(ctx, { udsPath: sock, autoReconnect: false });
    await new Promise((r) => setTimeout(r, 80));

    expect(services.has("beniHost")).toBe(true);
    expect(fetchRoutes.has("/api/ohmybeni/state")).toBe(true);
    expect(fetchRoutes.has("/api/ohmybeni/stop")).toBe(true);

    const stateResp = await fetchRoutes.get("/api/ohmybeni/state")!.fetch(new Request("http://127.0.0.1/api/ohmybeni/state"));
    expect(stateResp.status).toBe(200);
    const stateJson = (await stateResp.json()) as { ok: boolean; connected: boolean };
    expect(stateJson.ok).toBe(true);
    expect(stateJson.connected).toBe(true);

    applyAgent(ctx, { presetId: "beni-companion", companionMode: true, voiceFirst: true });
    expect(registeredTools.map((t) => t.name)).toContain("beni_say");
    expect(registeredTools.map((t) => t.name)).toContain("beni_state");
    expect(promptSections.length).toBe(1);

    // Verify `beni_look` output.render emits a real DSH 0.2.2-rc.5 `{ type: "image", attachment }` block for `attachmentId`
    const lookTool = registeredTools.find((t) => t.name === "beni_look") as unknown as {
      output?: { render?: (args: unknown, value: unknown) => Array<Record<string, unknown>> };
    };
    const rendered = lookTool.output?.render?.({}, {
      camera: "main",
      hasRealCameraFrame: true,
      attachment: {
        attachmentId: "sha256:testdeadbeef",
        mediaType: "image/jpeg",
        bytes: 52459,
        width: 960,
        height: 720,
        name: "beni-main.jpg",
      },
    });
    expect(rendered).toHaveLength(2);
    expect(rendered?.[0]?.type).toBe("text");
    expect(String(rendered?.[0]?.text)).not.toContain("sha256:testdeadbeef");
    expect(rendered?.[1]).toEqual({
      type: "image",
      attachment: {
        attachmentId: "sha256:testdeadbeef",
        mediaType: "image/jpeg",
        bytes: 52459,
        width: 960,
        height: 720,
        name: "beni-main.jpg",
      },
    });

    // Emit real DSH 0.2.2-rc.5 `agent/created`, `agent/assistant-stream`, and `agent/inbox/inserted`
    const steered: unknown[] = [];
    const sent: unknown[] = [];
    const fakeAgent = {
      id: "agent-real-1",
      steer: (m: unknown) => steered.push(m),
      send: (m: unknown) => sent.push(m),
      inject: () => {},
    };
    for (const fn of listeners.get("agent/created") ?? []) fn({ agent: fakeAgent });

    // Stream assistant text delta -> triggers speech.begin/push/end on mock UDS daemon
    for (const fn of listeners.get("agent/assistant-stream") ?? []) {
      fn({ agent: fakeAgent, frame: { type: "chunk", turn: 1, chunk: { type: "text-delta", text: "你好呀！" } } });
      fn({ agent: fakeAgent, frame: { type: "end", turn: 1 } });
    }
    await new Promise((r) => setTimeout(r, 60));

    // Fast-stop regex via `agent/inbox/inserted`
    for (const fn of listeners.get("agent/inbox/inserted") ?? []) {
      fn({ agent: fakeAgent, message: { source: { kind: "user" }, content: [{ type: "text", text: "停下" }] } });
    }
    await new Promise((r) => setTimeout(r, 60));

    const stAfterStop = await fetchRoutes.get("/api/ohmybeni/state")!.fetch(new Request("http://127.0.0.1/api/ohmybeni/state"));
    const stAfterJson = (await stAfterStop.json()) as { state: { mode: string } };
    expect(stAfterJson.state.mode).toBe("PAUSED");

    for (const fn of effectCleanups.reverse()) await fn();
    await srv.close();
  });

  it("toConsoleDisplayItem extracts safe beni_look image attachments and ignores malformed ids", () => {
    const validHex = "a".repeat(64);
    const item = toConsoleDisplayItem({
      seq: 42,
      time: 1700000000000,
      type: "tool/result",
      data: {
        message: {
          toolCallId: "call-look-1",
          isError: false,
          content: [
            { type: "text", text: '{"camera":"main","hasRealCameraFrame":true}' },
            {
              type: "image",
              attachment: {
                attachmentId: `sha256:${validHex}`,
                mediaType: "image/jpeg",
                name: "beni-main.jpg",
              },
            },
            {
              type: "image",
              attachment: {
                attachmentId: "../../etc/passwd",
                mediaType: "image/png",
              },
            },
          ],
        },
      },
    });
    expect(item).not.toBeNull();
    expect(item?.kind).toBe("tool");
    expect(item?.callId).toBe("call-look-1");
    expect(item?.images).toEqual([
      {
        id: validHex,
        url: `/api/dsh/console/attachment?id=${validHex}&type=image%2Fjpeg`,
        mediaType: "image/jpeg",
        name: "beni-main.jpg",
      },
    ]);
  });
});
