import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { describe, expect, it, vi } from "vitest";
import { consoleRequestId, VoiceReplyTurns } from "../src/voice-reply-language.js";
import {
  applyAgent,
  applyConsoleBridge,
  applyHost,
  attachBeniAgentSession,
  BeniEventBridge,
  BeniVoiceBridge,
  buildBeniAgentTools,
  buildBeniCompanionSystemPrompt,
  buildCameraMeta,
  formatPackagedUtterances,
  formatRelativeAgeZh,
  loadLiveSoulMarkdown,
  expandLedPixels,
  parseLedPixelColor,
  toConsoleDisplayItem,
  UdsBodyClient,
  UtteranceMailbox,
  type CordisLikeContext,
  type DshExactFetchRoute,
  type PackagedUtteranceFlush,
} from "../src/index.js";
import type { BodyEvent, BodyManifest, BodyState } from "@ohmybeni/protocol-ts";

function makeTempSock(): string {
  return path.join(os.tmpdir(), `ohmybeni-ts-test-${process.pid}-${Date.now()}-${Math.random().toString(16).slice(2, 6)}.sock`);
}

function startMockUdsServer(sockPath: string, opts?: { rejectHello?: boolean }) {
  const spokenChunks: string[] = [];
  const speechBegins: Record<string, unknown>[] = [];
  const sayGoals: unknown[] = [];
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
            speechBegins.push(req.params);
            spokenChunks.length = 0;
            reply = { id: req.id, ok: true, result: { streamId: "sp-1" } };
          } else if (req.method === "startGoal" && req.params.skill === "say") {
            sayGoals.push(req.params.params);
            reply = { id: req.id, ok: true, result: { id: "say-test" } };
          } else if (req.method === "awaitGoal") {
            reply = { id: req.id, ok: true, result: { id: "say-test", status: "succeeded" } };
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
    speechBegins: Record<string, unknown>[];
    sayGoals: unknown[];
    close: () => Promise<void>;
    pushEvent: (ev: BodyEvent) => void;
  }>((resolve) => {
    server.listen(sockPath, () => {
      resolve({
        speechBegins,
        sayGoals,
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
    const registeredTools: Array<{ name: string; execute: (args: unknown, context?: unknown) => Promise<unknown> }> = [];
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

    applyHost(ctx, { udsPath: sock, autoReconnect: false, daemonHttpUrl: "test://offline" });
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

    const assemble = listeners.get("system-prompt/assemble")![0]!;
    const fetchSetting = vi.spyOn(globalThis, "fetch");
    try {
      let currentLang = "zh";
      let streamingEnabled = false;
      fetchSetting.mockImplementation(async (input) => {
        const url = String(input);
        if (url.includes("/api/settings/language")) {
          return Response.json({ ok: true, data: { language: currentLang } });
        }
        if (url.includes("/api/streaming/status")) {
          return Response.json({
            ok: true,
            data: {
              config: { enabled: streamingEnabled, provider: "deepseek-official", model: "deepseek-flash" },
              phase: "idle",
            },
          });
        }
        return Response.json({ ok: false }, { status: 404 });
      });
      for (const [language, expected] of [["zh", "Mandarin Chinese"], ["en", "English"]] as const) {
        currentLang = language;
        const prompt = await assemble({}, {}, async () => ({ sections: [] })) as {
          sections: Array<{ name: string; text: string }>;
        };
        expect(prompt.sections.find((s) => s.name === "ohmybeni:conversation-language")?.text)
          .toContain(expected);
        expect(prompt.sections.find((s) => s.name === "ohmybeni:streaming-mode")).toBeUndefined();
      }
      streamingEnabled = true;
      const streamPrompt = await assemble({}, {}, async () => ({ sections: [] })) as {
        sections: Array<{ name: string; text: string }>;
      };
      expect(streamPrompt.sections.find((s) => s.name === "ohmybeni:streaming-mode")?.text)
        .toContain("STREAMING MODE: ENABLED");
    } finally {
      fetchSetting.mockRestore();
    }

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

    // The same agent receives English/Chinese mic input then a typed turn. Enqueued future
    // input and runtime context have no effect on the language of the current model step.
    const fire = (event: string, payload: Record<string, unknown>) => {
      for (const fn of listeners.get(event) ?? []) fn({ agent: fakeAgent, ...payload });
    };
    for (const [index, selected] of (["en", "zh", undefined] as const).entries()) {
      const turn = index + 1;
      const source = index === 1
        ? { kind: "beni-child-utterance", replyLanguage: selected }
        : { kind: "user", rpcId: consoleRequestId("test", selected ? "voice" : "typed", selected) };
      fire("agent/inbox/claimed", { turn, message: { source } });
      fire("agent/inbox/inserted", { message: { source: { kind: "user", rpcId: "queued-typed" } } });
      fire("agent/inbox/claimed", { turn, message: { source: { kind: "runtime-context" } } });
      const fetchLanguage = vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
        const url = String(input);
        if (url.includes("/api/streaming/status")) {
          return Response.json({ ok: true, data: { config: { enabled: false }, phase: "idle" } });
        }
        return Response.json({ data: { language: "zh" } });
      });
      try {
        const prompt = await assemble({}, { agent: fakeAgent }, async () => ({ sections: [] })) as {
          sections: Array<{ name: string; text: string }>;
        };
        expect(prompt.sections.find((s) => s.name === "ohmybeni:conversation-language")?.text)
          .toContain(selected === "en" ? "English" : "Mandarin Chinese");
        const langCalls = fetchLanguage.mock.calls.filter(([input]) =>
          String(input).includes("/api/settings/language"),
        );
        expect(langCalls).toHaveLength(selected ? 0 : 1);
      } finally {
        fetchLanguage.mockRestore();
      }
      const sayTool = registeredTools.find((tool) => tool.name === "beni_say")!;
      await sayTool.execute({ text: "Announcement" }, { agent: fakeAgent, toolStep: {} });
      expect(srv.sayGoals.at(-1)).toEqual({ text: "Announcement", ...(selected && { replyLanguage: selected }) });
      await sayTool.execute({ text: "Diagnostic" }, { agent: fakeAgent });
      expect(srv.sayGoals.at(-1)).toEqual({ text: "Diagnostic" });
      fire("agent/assistant-stream", { frame: { type: "chunk", turn, chunk: { type: "text-delta", text: "Reply." } } });
      fire("agent/assistant-stream", { frame: { type: "end", turn } });
      fire("agent/status", { status: "idle" });
      await vi.waitFor(() => expect(srv.speechBegins).toHaveLength(turn));
      expect(srv.speechBegins[index]).toEqual({ turnId: String(turn), ...(selected && { replyLanguage: selected }) });
    }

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

  it("BeniVoiceBridge suppresses speech on [CONTINUE] and toConsoleDisplayItem hides speaking metadata", async () => {
    const sock = makeTempSock();
    const srv = await startMockUdsServer(sock);
    const client = new UdsBodyClient({ udsPath: sock, role: "agent", autoReconnect: false, heartbeatMs: 0 });
    await client.connect();

    const voice = new BeniVoiceBridge(client, { onTruncationNotice() {} }, 50);
    voice.onTurnStart();
    await voice.onAssistantTextDelta("[CON");
    await voice.onAssistantTextDelta("TINUE]");
    const silentRes = await voice.onAssistantTurnEnd();
    expect(silentRes).toBe("");
    expect(voice.isStreaming()).toBe(false);

    // Normal reply still streams cleanly
    voice.onTurnStart();
    await voice.onAssistantTextDelta("好的，我停下来听你说。");
    const spokenRes = await voice.onAssistantTurnEnd();
    expect(spokenRes).toBe("好的，我停下来听你说。");

    // Console display strips hidden `[[beni-speaking:...]]` cue and formats `[CONTINUE]`
    const userItem = toConsoleDisplayItem({
      seq: 50,
      type: "user/message",
      data: {
        source: { kind: "user" },
        content: [{ type: "text", text: "[[beni-speaking:从前有颗小星星]]\n讲得不错" }],
      },
    });
    expect(userItem?.text).toBe("讲得不错");

    const contItem = toConsoleDisplayItem({
      seq: 51,
      type: "assistant/message",
      data: { message: { content: [{ type: "text", text: "[CONTINUE]" }] } },
    });
    expect(contItem?.text).toBe("（继续当前播报）");

    await client.dispose();
    await srv.close();
  });

  it("buildCameraMeta and beni_look report factual camera geometry and sensor readings", async () => {
    const standingMeta = buildCameraMeta(
      "main",
      {
        mode: "READY",
        digest: {
          is_locked: 0,
          body_height_mm: 108,
          camera_lens_height_cm: 18.0,
          camera_zoom_x: 1.0,
          camera_eis_status: 1,
          obstacle_cm: 0,
          pitch_01deg: 0,
          gimbal_01deg: -1758,
          tracking_distance_cm: null,
        },
      },
      960,
      720,
    );
    expect(standingMeta.posture).toBe("standing");
    expect(standingMeta.camera_lens_height_cm).toBe(18);
    expect(standingMeta.frame_px).toBe("960x720");
    expect(standingMeta.eis_active).toBe(true);
    expect(standingMeta.forward_obstacle_cm).toBeNull();
    expect(standingMeta.has_depth_map).toBe(false);

    const foldedMeta = buildCameraMeta(
      "main",
      {
        mode: "READY",
        digest: {
          is_locked: 1,
          camera_zoom_x: 2.0,
          camera_eis_status: 0,
          obstacle_cm: 42,
          tracking_distance_cm: 165,
        },
      },
      960,
      720,
    );
    expect(foldedMeta.posture).toBe("folded_sitting");
    expect(foldedMeta.camera_lens_height_cm).toBe(12);
    expect(foldedMeta.zoom_x).toBe(2);
    expect(foldedMeta.forward_obstacle_cm).toBe(42);
    expect(foldedMeta.tracking_horizontal_distance_cm).toBe(165);

    const prompt = buildBeniCompanionSystemPrompt(
      {
        protocolVersion: "2.1",
        robotId: "mondo-beni",
        embodiment: "wheeled_biped",
        localization: "relative",
        modalities: ["vision"],
        authorization: "per-skill",
        envelopeEnforcement: { hz: 50, by: "daemon" },
        frames: ["base_link"],
        cameras: ["main"],
        signals: [],
        resources: ["camera"],
        skills: [],
        envelope: { maxSpeedCompanionMs: 0.4, minObstacleCm: 50 },
        supervision: "attended",
      },
      true,
    );
    expect(prompt).toContain("Monocular Camera Scale Awareness");
    expect(prompt).toContain("has_depth_map: false");

    const fakeBody = {
      look: async () => ({
        state: {
          mode: "READY" as const,
          digest: {
            is_locked: 0,
            body_height_mm: 108,
            camera_zoom_x: 1.0,
            camera_eis_status: 1,
            obstacle_cm: 0,
          },
        },
        images: [
          {
            camera: "main",
            mediaType: "image/jpeg" as const,
            bytes: new Uint8Array([0xff, 0xd8, 0xff, 0xd9]),
            width: 960,
            height: 720,
            capturedAtMs: Date.now(),
          },
        ],
      }),
    } as unknown as Parameters<typeof buildBeniAgentTools>[0];
    const lookTool = buildBeniAgentTools(fakeBody, { companionMode: true }).find((t) => t.name === "beni_look")!;
    const out = (await lookTool.execute({ camera: "main" })) as {
      cameraMeta?: { camera_lens_height_cm: number; forward_obstacle_cm: number | null; has_depth_map: boolean };
    };
    expect(out.cameraMeta?.camera_lens_height_cm).toBe(18);
    expect(out.cameraMeta?.forward_obstacle_cm).toBeNull();
    expect(out.cameraMeta?.has_depth_map).toBe(false);
  });

  it("parseLedPixelColor and expandLedPixels support hex, rgb, named colors, and 1/2/7-item broadcast", () => {
    expect(parseLedPixelColor("#ff0000")).toBe(0xff000000);
    expect(parseLedPixelColor("#f0a")).toBe(0xff00aa00);
    expect(parseLedPixelColor("#11223344")).toBe(0x11223344);
    expect(parseLedPixelColor("rgb(0, 255, 128)")).toBe(0x00ff8000);
    expect(parseLedPixelColor("purple")).toBe(0xb400ff00);
    expect(parseLedPixelColor("红色")).toBe(0xff000000);

    const solid = expandLedPixels({ color: "red" });
    expect(solid).toHaveLength(14);
    expect(solid.every((p) => p === 0xff000000)).toBe(true);

    const singleArray = expandLedPixels({ pixels: ["#00ff00"] });
    expect(singleArray).toHaveLength(14);
    expect(singleArray.every((p) => p === 0x00ff0000)).toBe(true);

    const dualEyes = expandLedPixels({ left_eye: "red", right_eye: "#0000ff" });
    expect(dualEyes.slice(0, 7).every((p) => p === 0xff000000)).toBe(true);
    expect(dualEyes.slice(7, 14).every((p) => p === 0x0000ff00)).toBe(true);

    const twoItemArray = expandLedPixels({ pixels: ["#ff0000", "#0000ff"] });
    expect(twoItemArray).toEqual(dualEyes);
  });

  it("beni_move_twist forwards closed-loop distance_m and calibrated angle_deg to move_twist goal", async () => {
    const started: Array<{ skill: string; params: Record<string, unknown> }> = [];
    const fakeBody = {
      startGoal: async (skill: string, params: Record<string, unknown>) => {
        started.push({ skill, params });
        return { goalId: `g-${started.length}`, skill, status: "running" as const, startedAtMs: Date.now() };
      },
      awaitGoal: async (goalId: string) => ({
        goalId,
        skill: "move_twist",
        status: "succeeded" as const,
        startedAtMs: Date.now(),
        result: {
          mode: "closed_loop_distance",
          actual_distance_cm: 50.4,
          stopped_by: "target_reached",
        },
      }),
    } as unknown as Parameters<typeof buildBeniAgentTools>[0];

    const moveTool = buildBeniAgentTools(fakeBody, { companionMode: true }).find((t) => t.name === "beni_move_twist")!;
    expect(moveTool).toBeDefined();

    const distRes = (await moveTool.execute({ distance_m: 0.5 })) as {
      status: string;
      result?: { actual_distance_cm?: number; stopped_by?: string };
    };
    expect(started[0]).toEqual({ skill: "move_twist", params: { distance_m: 0.5 } });
    expect(distRes.status).toBe("succeeded");
    expect(distRes.result?.actual_distance_cm).toBe(50.4);
    expect(distRes.result?.stopped_by).toBe("target_reached");

    await moveTool.execute({ angle_deg: -90 });
    expect(started[1]).toEqual({ skill: "move_twist", params: { angle_deg: -90 } });
  });

  it("injects live SOUL.md and robot_name cleanly without hardcoded self-name in SOUL.md", async () => {
    const soul = loadLiveSoulMarkdown();
    expect(soul).not.toContain("班尼");
    expect(soul).toContain("动作-观察静默闭环");

    const manifest: BodyManifest = {
      protocolVersion: "2.1",
      robotId: "mondo-beni",
      embodiment: "wheeled_biped",
      localization: "relative",
      modalities: ["vision", "voice_egress"],
      authorization: "per-skill",
      envelopeEnforcement: { hz: 50, by: "daemon" },
      frames: ["base_link"],
      cameras: ["main"],
      signals: [],
      resources: ["base", "camera"],
      skills: [],
      envelope: { maxSpeedCompanionMs: 0.4, minObstacleCm: 50 },
      supervision: "attended",
    };

    const promptSoul = buildBeniCompanionSystemPrompt(manifest, true, {
      robotName: "团子",
      soulMarkdown: "# SOUL.md\n自定义安静小狗人设",
    });
    expect(promptSoul).toContain("Name & Call-Name");
    expect(promptSoul).toContain("「团子」");
    expect(promptSoul).toContain("Persona & Soul (SOUL.md");
    expect(promptSoul).toContain("自定义安静小狗人设");
    expect(promptSoul).not.toContain("Silent Action-Observation Loop (DEFAULT ON");

    let callIdx = 0;
    const fakeBody = {
      look: async () => ({
        state: { mode: "READY" as const, digest: { is_locked: 0, obstacle_cm: 0 } },
        images: [
          {
            camera: "main",
            mediaType: "image/jpeg" as const,
            bytes: new Uint8Array([0xff, 0xd8, 0xff, 0xd9]),
            width: 960,
            height: 720,
            capturedAtMs: Date.now(),
          },
        ],
      }),
      startGoal: async (skill: string) => ({
        id: `g-${++callIdx}`,
        skill,
        status: "running" as const,
        startedAtMs: Date.now(),
      }),
      awaitGoal: async (id: string) => ({
        goal: {
          id,
          skill: "move_twist",
          status: "succeeded" as const,
          result: { actual_distance_cm: 49.2, stopped_by: "target_reached" },
        },
        waitEndedBy: "completed",
      }),
    } as unknown as Parameters<typeof buildBeniAgentTools>[0];

    const tools = buildBeniAgentTools(fakeBody, { companionMode: true });
    const lookTool = tools.find((t) => t.name === "beni_look")!;
    const moveTool = tools.find((t) => t.name === "beni_move_twist")!;

    // Action/observation verbosity is delegated to SOUL.md (no hardcoded silent_observation/reply_guidance overrides)
    const navLook = (await lookTool.execute({ camera: "main", purpose: "navigation_check" })) as {
      purpose?: string;
      silent_observation?: boolean;
      cameraMeta?: { gimbal_yaw_reference?: string };
    };
    expect(navLook.purpose).toBe("navigation_check");
    expect(navLook.silent_observation).toBeUndefined();
    expect(navLook.cameraMeta?.gimbal_yaw_reference).toBe("imu_heading");

    const okMove = (await moveTool.execute({ distance_m: 0.5 })) as {
      silent_action_loop?: boolean;
      reply_guidance?: string;
    };
    expect(okMove.silent_action_loop).toBeUndefined();
    expect(okMove.reply_guidance).toBeUndefined();

    // BeniVoiceBridge suppresses BOTH single- and double-bracket [SILENT]/[[CONTINUE]] directives without touching speech!
    const sock = makeTempSock();
    const srv = await startMockUdsServer(sock);
    const client = new UdsBodyClient({ udsPath: sock, role: "agent", autoReconnect: false, heartbeatMs: 0 });
    await client.connect();
    const voice = new BeniVoiceBridge(client, { onTruncationNotice() {} }, 50);
    voice.onTurnStart();
    await voice.onAssistantTextDelta("[SIL");
    await voice.onAssistantTextDelta("ENT]");
    expect(await voice.onAssistantTurnEnd()).toBe("");
    voice.onTurnStart();
    await voice.onAssistantTextDelta("[[CON");
    await voice.onAssistantTextDelta("TINUE]]");
    expect(await voice.onAssistantTurnEnd()).toBe("");
    expect(voice.isStreaming()).toBe(false);
    await client.dispose();
    await srv.close();
  });

  it("UtteranceMailbox coalesces 5 busy utterances into 1 structured turn with relative timestamps & speaker/tone", async () => {
    let clock = 1_700_000_000_000;
    const flushes: PackagedUtteranceFlush[] = [];
    let cancels = 0;

    const mailbox = new UtteranceMailbox(
      {
        now: () => clock,
        onFlush: async (pkg) => {
          flushes.push(pkg);
        },
        onCancelTurn: () => {
          cancels += 1;
        },
      },
      { ttlMs: 35_000, idleCoalesceMs: 400 },
    );

    // Session is currently running a long motion/tool turn
    mailbox.onTurnStart();
    expect(mailbox.isRunning()).toBe(true);

    const inputs = [
      { dt: 0, speaker: "爸爸", tone: "平静", text: "往前走一点" },
      { dt: 3_000, speaker: "爸爸", tone: "平静", text: "再往前一点" },
      { dt: 6_000, speaker: "小明", tone: "开心", text: "走过来找我" },
      { dt: 9_000, speaker: "爸爸", tone: "严肃", text: "小心前面的电线" },
      { dt: 10_000, speaker: "爸爸", tone: "催促", text: "算了别走了，坐下吧" },
    ];
    for (const item of inputs) {
      clock += item.dt === 0 ? 0 : 3_000;
      const res = mailbox.enqueue({
        text: item.text,
        speaker: item.speaker,
        tone: item.tone,
      });
      expect(res.accepted).toBe(true);
      expect(res.queued).toBe(true);
    }

    // ZERO prompts fired while busy!
    expect(flushes).toHaveLength(0);
    expect(cancels).toBe(0);
    expect(mailbox.pendingCount()).toBe(5);

    // 2 seconds later, active turn finishes -> ALL 5 utterances flush as ONE packaged turn!
    clock += 2_000;
    mailbox.onTurnEnd();
    await new Promise((r) => setTimeout(r, 20));

    expect(flushes).toHaveLength(1);
    expect(flushes[0].count).toBe(5);
    expect(flushes[0].coalesced).toBe(true);
    expect(flushes[0].promptText).toContain("[[beni-coalesced:5]]");
    expect(flushes[0].promptText).toContain("[14秒前 爸爸] 往前走一点");
    expect(flushes[0].promptText).toContain("[8秒前 小明·开心] 走过来找我");
    expect(flushes[0].promptText).toContain("[2秒前 爸爸·催促] 算了别走了，坐下吧");

    const st = mailbox.status();
    expect(st.totalCoalescedTurns).toBe(1);
    expect(st.totalCoalescedUtterances).toBe(5);
    expect(st.totalDroppedExpired).toBe(0);

    // toConsoleDisplayItem strips internal marker and exposes coalescedCount badge
    const display = toConsoleDisplayItem({
      seq: 88,
      type: "user/message",
      data: {
        source: { kind: "user" },
        content: [{ type: "text", text: flushes[0].promptText }],
      },
    });
    expect(display?.coalescedCount).toBe(5);
    expect(display?.text).not.toContain("[[beni-coalesced:5]]");
    expect(display?.text).toContain("[2秒前 爸爸·催促] 算了别走了，坐下吧");

    mailbox.dispose();
  });

  it("UtteranceMailbox prunes TTL-expired stale utterances and drops all-expired batches without firing a turn", async () => {
    let clock = 2_000_000_000_000;
    const flushes: PackagedUtteranceFlush[] = [];

    const mailbox = new UtteranceMailbox(
      {
        now: () => clock,
        onFlush: async (pkg) => {
          flushes.push(pkg);
        },
        onCancelTurn: () => {},
      },
      { ttlMs: 35_000, idleCoalesceMs: 0 },
    );

    // Case 1: Mix of stale (>35s) and fresh utterances
    mailbox.onTurnStart();
    mailbox.enqueue({ text: "两分钟前的旧指令", speaker: "爸爸" });
    clock += 40_000; // 40s passes -> first utterance expired
    mailbox.enqueue({ text: "现在的新指令", speaker: "小明", tone: "好奇" });
    clock += 2_000;
    mailbox.onTurnEnd();
    await new Promise((r) => setTimeout(r, 20));

    expect(flushes).toHaveLength(1);
    expect(flushes[0].count).toBe(1);
    expect(flushes[0].droppedExpired).toBe(1);
    expect(flushes[0].promptText).toContain("现在的新指令");
    expect(flushes[0].promptText).not.toContain("两分钟前的旧指令");

    // Case 2: ALL buffered utterances expire during a 2-minute turn -> 0 LLM calls!
    mailbox.enqueue({ text: "这条也会过期", speaker: "爸爸" });
    clock += 120_000;
    mailbox.onTurnEnd();
    await new Promise((r) => setTimeout(r, 20));

    expect(flushes).toHaveLength(1); // still 1, NO second flush fired!
    expect(mailbox.status().totalDroppedExpired).toBe(2);
    expect(mailbox.pendingCount()).toBe(0);

    // Case 3: Utterance arriving with already-stale receivedAtMs is immediately dropped
    const staleRes = mailbox.enqueue({ text: "迟到太久", receivedAtMs: clock - 60_000 });
    expect(staleRes.accepted).toBe(false);
    expect(staleRes.droppedExpired).toBe(1);

    mailbox.dispose();
  });

  it("UtteranceMailbox preempts active turns on INTERRUPT_AND_DISPATCH and supports fallback flush", async () => {
    let clock = 3_000_000_000_000;
    const flushes: PackagedUtteranceFlush[] = [];
    let cancels = 0;

    const mailbox = new UtteranceMailbox(
      {
        now: () => clock,
        onFlush: async (pkg) => {
          flushes.push(pkg);
        },
        onCancelTurn: () => {
          cancels += 1;
        },
      },
      { ttlMs: 35_000, idleCoalesceMs: 400, preemptFallbackMs: 60 },
    );

    mailbox.onTurnStart();
    mailbox.enqueue({ text: "往前走半米", speaker: "爸爸" });
    clock += 4_000;

    // Preempt arrives while busy -> cancels active turn immediately
    const preRes = mailbox.enqueue({
      text: "算了别走了，直接坐下吧",
      speaker: "爸爸",
      tone: "催促",
      priority: "preempt",
    });
    expect(preRes.accepted).toBe(true);
    expect(preRes.preempted).toBe(true);
    expect(cancels).toBe(1);
    expect(flushes).toHaveLength(0);

    // Runtime emits turn/end -> immediately flushes packaged intent with latest override
    mailbox.onTurnEnd();
    await new Promise((r) => setTimeout(r, 20));
    expect(flushes).toHaveLength(1);
    expect(flushes[0].preempted).toBe(true);
    expect(flushes[0].count).toBe(2);
    expect(flushes[0].promptText).toContain("算了别走了，直接坐下吧");

    // Preempt fallback timer: even if runtime never emits turn/end after cancel, fallback flushes cleanly!
    clock += 1_000;
    mailbox.enqueue({ text: "快停下来看看门口", speaker: "爸爸", priority: "preempt" });
    expect(cancels).toBe(2);
    await new Promise((r) => setTimeout(r, 95));
    expect(flushes).toHaveLength(2);
    expect(flushes[1].preempted).toBe(true);
    expect(flushes[1].promptText).toContain("快停下来看看门口");

    mailbox.dispose();
  });

  it("UtteranceMailbox merges rapid idle utterances within idleCoalesceMs and bypasses for urgent/console", async () => {
    const flushes: PackagedUtteranceFlush[] = [];
    const mailbox = new UtteranceMailbox(
      {
        onFlush: async (pkg) => {
          flushes.push(pkg);
        },
        onCancelTurn: () => {},
      },
      { ttlMs: 35_000, idleCoalesceMs: 55 },
    );

    // Two rapid normal voice fragments 20ms apart -> merged into ONE turn!
    const r1 = mailbox.enqueue({ text: "往前走一点", speaker: "小明" });
    expect(r1.queued).toBe(true);
    await new Promise((r) => setTimeout(r, 20));
    const r2 = mailbox.enqueue({ text: "然后左转看看", speaker: "小明" });
    expect(r2.queued).toBe(true);
    expect(r2.coalesced).toBe(true);
    expect(flushes).toHaveLength(0);

    await new Promise((r) => setTimeout(r, 85));
    expect(flushes).toHaveLength(1);
    expect(flushes[0].count).toBe(2);
    expect(flushes[0].coalesced).toBe(true);
    mailbox.onTurnEnd();

    // Urgent utterance bypasses idle debounce immediately (0 ms)
    const rUrgent = mailbox.enqueue({ text: "现在几点了", priority: "urgent" });
    expect(rUrgent.queued).toBe(false);
    await rUrgent.flushPromise;
    expect(flushes).toHaveLength(2);
    expect(flushes[1].count).toBe(1);

    // Formatting sanity checks
    expect(formatRelativeAgeZh(500)).toBe("刚刚");
    expect(formatRelativeAgeZh(12_000)).toBe("12秒前");
    expect(formatRelativeAgeZh(75_000)).toBe("1分15秒前");
    const singlePlain = formatPackagedUtterances(
      [{ id: "1", text: "你好", receivedAtMs: 1000, priority: "normal" }],
      1200,
    );
    expect(singlePlain.promptText).toBe("你好");

    // System prompt includes BENI-29 coalesced mailbox rule
    const prompt = buildBeniCompanionSystemPrompt(
      {
        protocolVersion: "2.1",
        robotId: "mondo-beni",
        embodiment: "wheeled_biped",
        localization: "relative",
        modalities: ["voice_egress"],
        authorization: "per-skill",
        envelopeEnforcement: { hz: 50, by: "daemon" },
        frames: ["base_link"],
        cameras: ["main"],
        signals: [],
        resources: ["base"],
        skills: [],
        envelope: { maxSpeedCompanionMs: 0.4, minObstacleCm: 50 },
        supervision: "attended",
      },
      true,
    );
    expect(prompt).toContain("Coalesced Utterance Mailbox");
    expect(prompt).toContain("latest unified intent");

    mailbox.dispose();
  });

  it("ConsoleBridge HTTP routes wire UtteranceMailbox (/prompt, /mailbox, /mailbox/config, /state, /cancel)", async () => {
    const sentPrompts: Array<{ text: string; mode: string; requestId: string }> = [];
    let cancelCalls = 0;
    let pushFrame: ((frame: { type: string; event?: Record<string, unknown> }) => void) | null = null;
    let seq = 1;

    let modelController: { catalog(): Promise<unknown> } | undefined;
    const fakeSessionController = {
      async create() {
        return { sessionId: "sess-mb-1", agentPreset: "beni-companion" };
      },
      async prompt(input: Record<string, unknown>) {
        const content = (input.content as Array<{ text?: string }>) ?? [];
        sentPrompts.push({ text: content[0]?.text ?? "", mode: String(input.mode ?? ""), requestId: String(input.requestId) });
        return { ok: true };
      },
      cancel() {
        cancelCalls += 1;
      },
      follow() {
        const queue: Array<{ type: string; records?: Array<Record<string, unknown>>; event?: Record<string, unknown> }> = [
          { type: "snapshot", records: [] },
        ];
        let resolveNext: (() => void) | null = null;
        pushFrame = (frame) => {
          queue.push(frame);
          resolveNext?.();
          resolveNext = null;
        };
        return {
          async *[Symbol.asyncIterator]() {
            while (true) {
              if (queue.length > 0) {
                yield queue.shift()!;
              } else {
                await new Promise<void>((res) => {
                  resolveNext = res;
                });
              }
            }
          },
        };
      },
      async events() {
        return { records: [], hasMore: false };
      },
      async projections() {
        return { values: { agentPreset: "beni-companion", sessionListMetadata: { blank: false } } };
      },
      async modelCatalog() {
        return { groups: [], default: { provider: "legacy", model: "test-model" } };
      },
      async selectModel() {
        return { selected: null };
      },
      async list() {
        return { items: [{ sessionId: "sess-mb-1", running: false }] };
      },
    };

    const cleanups: Array<() => void> = [];
    let consoleUrl = "";
    const origLog = console.log;
    console.log = (...args: unknown[]) => {
      const line = args.map(String).join(" ");
      const m = /ohmybeni-console:\s*(http:\/\/127\.0\.0\.1:\d+)/.exec(line);
      if (m) consoleUrl = m[1];
    };
    const prevDshHome = process.env.DSH_HOME;
    const tmpDshHome = fs.mkdtempSync(path.join(os.tmpdir(), "ohmybeni-cb-test-"));
    process.env.DSH_HOME = tmpDshHome;
    try {
      applyConsoleBridge(
        {
          sessionController: fakeSessionController,
          get(name: string) {
            return name === "modelController" ? modelController : undefined;
          },
          effect(cb) {
            const stop = cb();
            if (typeof stop === "function") cleanups.push(stop);
            return () => {};
          },
        } as unknown as Parameters<typeof applyConsoleBridge>[0],
        { port: 0, token: "test-tok", mailbox: { ttlMs: 35_000, idleCoalesceMs: 40 } },
      );

      for (let i = 0; i < 40 && !consoleUrl; i++) {
        await new Promise((r) => setTimeout(r, 15));
      }
      expect(consoleUrl).toMatch(/^http:\/\/127\.0\.0\.1:\d+$/);

      const headers = { "content-type": "application/json", "x-ohmybeni-console-token": "test-tok" };

      const options = async () => {
        const response = await fetch(`${consoleUrl}/options`, { headers });
        expect(response.status).toBe(200);
        return response.json();
      };
      expect((await options()).defaultModel.provider).toBe("legacy");
      modelController = { catalog: async () => ({ default: { provider: "current", model: "test-model" } }) };
      expect((await options()).defaultModel.provider).toBe("current");

      // 1. Update mailbox config live
      const cfgResp = await fetch(`${consoleUrl}/mailbox/config`, {
        method: "POST",
        headers,
        body: JSON.stringify({ ttl_secs: 45, idle_coalesce_ms: 50 }),
      });
      expect(cfgResp.status).toBe(200);
      const cfgJson = (await cfgResp.json()) as { mailbox: { config: { ttlSecs: number; idleCoalesceMs: number } } };
      expect(cfgJson.mailbox.config.ttlSecs).toBe(45);
      expect(cfgJson.mailbox.config.idleCoalesceMs).toBe(50);

      // 2. First typed console prompt sends immediately and creates session
      const p1 = await fetch(`${consoleUrl}/prompt`, {
        method: "POST",
        headers,
        body: JSON.stringify({ text: "往前走一米", requestId: "ohmybeni:mic:en:spoof", replyLanguage: "en" }),
      });
      expect(p1.status).toBe(200);
      expect(sentPrompts).toHaveLength(1);
      expect(sentPrompts[0].text).toBe("往前走一米");
      const admitted = new VoiceReplyTurns();
      admitted.claim("s", 1, { kind: "user", rpcId: sentPrompts[0].requestId });
      expect(admitted.language("s")).toBeUndefined();

      // Simulate DSH turn/start + user/assistant events
      pushFrame?.({ type: "event", event: { seq: seq++, type: "turn/start", data: { turn: 1 } } });
      pushFrame?.({
        type: "event",
        event: {
          seq: seq++,
          type: "assistant/message",
          data: { message: { content: [{ type: "text", text: "好的，正在往前走。" }] } },
        },
      });
      await new Promise((r) => setTimeout(r, 20));

      // 3. While busy, two voice utterances buffer in mailbox instead of calling sessionController.prompt!
      const v1 = await fetch(`${consoleUrl}/prompt`, {
        method: "POST",
        headers,
        body: JSON.stringify({ text: "向左转一点", speaker: "爸爸", source: "voice", replyLanguage: "en" }),
      });
      const v1Json = (await v1.json()) as { queued: boolean; pendingCount: number };
      expect(v1Json.queued).toBe(true);
      expect(v1Json.pendingCount).toBe(1);

      const v2 = await fetch(`${consoleUrl}/prompt`, {
        method: "POST",
        headers,
        body: JSON.stringify({ text: "算了别转了，直接坐下", speaker: "爸爸", tone: "催促", source: "voice", replyLanguage: "zh" }),
      });
      const v2Json = (await v2.json()) as { queued: boolean; pendingCount: number; coalesced: boolean };
      expect(v2Json.queued).toBe(true);
      expect(v2Json.pendingCount).toBe(2);
      expect(v2Json.coalesced).toBe(true);
      expect(sentPrompts).toHaveLength(1); // still only 1!

      // Check GET /state exposes mailbox & recentTurns for Gatekeeper
      const stResp = await fetch(`${consoleUrl}/state`, { headers });
      const stJson = (await stResp.json()) as {
        running: boolean;
        mailbox: { pendingCount: number };
        recentTurns: Array<{ role: string; text: string }>;
      };
      expect(stJson.running).toBe(true);
      expect(stJson.mailbox.pendingCount).toBe(2);
      expect(stJson.recentTurns.some((t) => t.role === "assistant" && t.text.includes("正在往前走"))).toBe(true);

      // 4. Turn ends -> both voice utterances flush as ONE coalesced turn!
      pushFrame?.({ type: "event", event: { seq: seq++, type: "turn/end", data: { turn: 1 } } });
      await new Promise((r) => setTimeout(r, 35));
      expect(sentPrompts).toHaveLength(2);
      expect(sentPrompts[1].text).toContain("[[beni-coalesced:2]]");
      expect(sentPrompts[1].text).toContain("算了别转了，直接坐下");
      expect(sentPrompts[1].text).not.toContain("ohmybeni:mic:");
      admitted.claim("s", 2, { kind: "user", rpcId: sentPrompts[1].requestId });
      expect(admitted.language("s", 2)).toBe("zh");

      // 5. POST /cancel clears buffered utterances too
      pushFrame?.({ type: "event", event: { seq: seq++, type: "turn/start", data: { turn: 2 } } });
      await new Promise((r) => setTimeout(r, 15));
      await fetch(`${consoleUrl}/prompt`, {
        method: "POST",
        headers,
        body: JSON.stringify({ text: "会被取消清除的指令", source: "voice" }),
      });
      const cancelResp = await fetch(`${consoleUrl}/cancel`, { method: "POST", headers, body: "{}" });
      const cancelJson = (await cancelResp.json()) as { accepted: boolean; clearedPending: number };
      expect(cancelJson.accepted).toBe(true);
      expect(cancelJson.clearedPending).toBe(1);
      expect(cancelCalls).toBe(1);
    } finally {
      console.log = origLog;
      if (prevDshHome === undefined) delete process.env.DSH_HOME;
      else process.env.DSH_HOME = prevDshHome;
      for (const stop of cleanups) stop();
      fs.rmSync(tmpDshHome, { recursive: true, force: true });
    }
  });
});
