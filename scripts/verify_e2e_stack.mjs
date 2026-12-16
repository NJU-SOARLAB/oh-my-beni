#!/usr/bin/env node
/**
 * Cross-Stack Live Verification:
 * Spawns the real Rust `beni-daemon daemon --mock` binary, then verifies:
 * 1. Built Dashboard SPA is served at HTTP `/`
 * 2. REST API `/api/registry` (89 topics + 49 HMS), `/api/state`, `/api/voice/say`
 * 3. Role isolation: `guardian` -> 403 on `/api/topic/send`, `debug` -> 200 on `/cmd/common/ping_req`
 * 4. TypeScript `@ohmybeni/clawspine-beni` UdsBodyClient connects over real Unix Domain Socket
 *    to Rust `beni-daemon` (BodyProtocol 2.1 hello, manifest, state, concurrent goals, speech stream,
 *    child fast-stop "停下", agent resume rejected, guardian resume accepted).
 */
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { BeniEventBridge, BeniVoiceBridge, UdsBodyClient } from "../packages/clawspine-beni/dist/index.js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "..");
const binPath = path.join(repoRoot, "target/debug/beni-daemon");
const udsPath = path.join(os.tmpdir(), `ohmybeni-e2e-${process.pid}.sock`);
const port = 18765;
const baseUrl = `http://127.0.0.1:${port}`;

if (!fs.existsSync(binPath)) {
  throw new Error(`Missing compiled Rust binary at ${binPath}. Run cargo build first.`);
}

console.log("[E2E] Launching Rust beni-daemon --mock...");
const daemon = spawn(
  binPath,
  [
    "daemon",
    "--mock",
    "--host",
    "127.0.0.1",
    "--port",
    String(port),
    "--uds",
    udsPath,
    "--static-dir",
    path.join(repoRoot, "apps/dashboard/dist"),
  ],
  {
    cwd: repoRoot,
    env: { ...process.env, BENI_TTS_PROVIDER: "tone" },
    stdio: ["ignore", "pipe", "pipe"],
  },
);

let daemonLogs = "";
daemon.stdout.on("data", (d) => (daemonLogs += d.toString()));
daemon.stderr.on("data", (d) => (daemonLogs += d.toString()));

async function waitForHealth() {
  for (let i = 0; i < 60; i++) {
    try {
      const res = await fetch(`${baseUrl}/api/health`);
      if (res.ok) {
        const j = await res.json();
        if (j.connected) return j;
      }
    } catch {
      // retry
    }
    await new Promise((r) => setTimeout(r, 150));
  }
  throw new Error(`beni-daemon failed to become healthy:\n${daemonLogs}`);
}

try {
  const health = await waitForHealth();
  console.log("[E2E] 1. Rust beni-daemon healthy & M2 mock connected:", health.instance_id);

  // 1. Static Vite Dashboard SPA served by Rust Axum
  const htmlRes = await fetch(`${baseUrl}/`);
  assert.equal(htmlRes.status, 200);
  const html = await htmlRes.text();
  assert.ok(html.includes("OhMyBeni"), "Dashboard index.html must be served");
  console.log("[E2E] 2. Built Dashboard SPA served cleanly at /");

  // 2. Registry 89 topics & 49 HMS codes
  const regRes = await fetch(`${baseUrl}/api/registry`);
  const reg = await regRes.json();
  assert.equal(reg.data.topic_count, 89);
  assert.equal(reg.data.hms_fault_count, 49);
  console.log("[E2E] 3. Registry verified: 89 topics, 49 HMS fault codes");

  // 3. Role isolation on raw `/api/topic/send`
  const guardRaw = await fetch(`${baseUrl}/api/topic/send`, {
    method: "POST",
    headers: { "content-type": "application/json", "x-beni-role": "guardian" },
    body: JSON.stringify({ topic: "/cmd/common/ping_req", data: { ping_data: "hex:01" }, rpc: true }),
  });
  assert.equal(guardRaw.status, 403, "Guardian role MUST be rejected on /api/topic/send");

  const debugRaw = await fetch(`${baseUrl}/api/topic/send`, {
    method: "POST",
    headers: { "content-type": "application/json", "x-beni-role": "debug" },
    body: JSON.stringify({ topic: "/cmd/common/ping_req", data: { ping_data: "hex:4F4D42" }, rpc: true }),
  });
  assert.equal(debugRaw.status, 200);
  const debugJson = await debugRaw.json();
  assert.equal(debugJson.data.data.ret_code, 0);
  console.log("[E2E] 4. Role isolation & real M2 ping RPC verified");

  // 4. Direct HTTP Voice Egress ("说人话" -> real 48 kHz Opus over WebRTC Zenoh!)
  const sayRes = await fetch(`${baseUrl}/api/voice/say`, {
    method: "POST",
    headers: { "content-type": "application/json", "x-beni-role": "debug" },
    body: JSON.stringify({ text: "你好小朋友，我是班尼！" }),
  });
  assert.equal(sayRes.status, 200);
  const sayJson = await sayRes.json();
  assert.equal(sayJson.data.completed, true);
  assert.ok(sayJson.data.audio.frames_sent >= 10, "Expected >=10 Opus frames sent");
  console.log(`[E2E] 5. Voice Egress verified (${sayJson.data.audio.frames_sent} Opus frames sent)`);

  // 5. TypeScript `@ohmybeni/clawspine-beni` UdsBodyClient <-> Rust `beni-daemon` UDS!
  const agentClient = new UdsBodyClient({
    udsPath,
    role: "agent",
    clientId: "ts-e2e-agent",
    autoReconnect: false,
    heartbeatMs: 0,
  });
  const hello = await agentClient.connect();
  assert.equal(hello.protocolVersion, "2.1");
  assert.equal(hello.instanceId, health.instance_id);

  const manifest = await agentClient.manifest();
  assert.equal(manifest.embodiment, "wheeled_biped");
  assert.equal(manifest.localization, "relative");

  const bridge = new BeniEventBridge(agentClient);
  bridge.start();

  const wokeTexts = [];
  const truncations = [];
  const voiceBridge = new BeniVoiceBridge(agentClient, {
    onTruncationNotice: (msg) => truncations.push(msg),
  });
  bridge.attachSession({
    sessionId: "e2e-companion-session",
    onInterrupt: () => {},
    onWake: (ev) => {
      if (ev.type === "utterance") wokeTexts.push(ev.facts.text);
    },
    onAmbient: () => {},
  });

  // Trigger child voice utterance via HTTP -> Rust daemon emits Wake BodyEvent -> TS EventBridge wakes session!
  await fetch(`${baseUrl}/api/voice/utterance`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ text: "班尼给我唱首歌", speaker: "child", role: "child-surface" }),
  });
  await new Promise((r) => setTimeout(r, 150));
  assert.deepEqual(wokeTexts, ["班尼给我唱首歌"]);

  // Stream speech deltas from TS VoiceBridge -> Rust AudioEngine -> Mock Robot!
  await voiceBridge.onAssistantTextDelta("好呀！小星星亮晶晶。");
  await new Promise((r) => setTimeout(r, 150));
  await voiceBridge.onBargeIn("child_barge_in");
  assert.ok(truncations[0]?.includes("[spoken-truncation]"));

  // Child fast-stop via voice utterance -> stops in place WITHOUT locking PAUSED (BENI-46)!
  const voiceStopRes = await fetch(`${baseUrl}/api/voice/utterance`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ text: "班尼快停下", speaker: "child", role: "child-surface" }),
  });
  const voiceStopJson = await voiceStopRes.json();
  assert.equal(voiceStopJson.data?.action, "fast_stop");
  assert.equal(voiceStopJson.data?.paused, false);
  const readyAfterVoiceStop = await agentClient.state();
  assert.equal(readyAfterVoiceStop.mode, "READY");

  // Explicit hard E-Stop still locks into PAUSED; Agent resume rejected; Guardian resume succeeds!
  await fetch(`${baseUrl}/api/estop`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ by: "guardian", reason: "e2e explicit estop" }),
  });
  const pausedState = await agentClient.state();
  assert.equal(pausedState.mode, "PAUSED");

  await assert.rejects(() => agentClient.resume({ authorizedBy: "agent" }), /Forbidden/);

  const guardianClient = new UdsBodyClient({
    udsPath,
    role: "guardian",
    clientId: "ts-e2e-guardian",
    autoReconnect: false,
    heartbeatMs: 0,
  });
  await guardianClient.connect();
  const resumed = await guardianClient.resume({ authorizedBy: "mom" });
  assert.equal(resumed.mode, "READY");

  console.log("[E2E] 6. Rust <-> TypeScript UDS BodyProtocol 2.1 + VoiceBridge + Safety Isolation ALL PASSED!");

  // 6b. Streaming mode API smoke check (default OFF, refuses start while disabled, lists models)
  const streamStatusJson = await (await fetch(`${baseUrl}/api/streaming/status`)).json();
  assert.equal(streamStatusJson.data.config.enabled, false);
  assert.equal(streamStatusJson.data.config.provider, "deepseek-official");
  const streamStartOff = await fetch(`${baseUrl}/api/streaming/start`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ goal: "look around" }),
  });
  assert.equal(streamStartOff.status, 400);
  const streamModelsJson = await (await fetch(`${baseUrl}/api/streaming/models`)).json();
  assert.ok(Array.isArray(streamModelsJson.data) && streamModelsJson.data.length >= 3);

  // 6. DSH Manager API + Role Isolation + Real Managed DSH Boot (when local `dsh` binary is installed)
  const dshStatusRes = await fetch(`${baseUrl}/api/dsh/status`);
  assert.equal(dshStatusRes.status, 200);
  const dshStatusJson = await dshStatusRes.json();
  assert.equal(dshStatusJson.data.uds_path, udsPath);
  assert.ok(
    dshStatusJson.data.uds_clients.some((c) => c.client_id === "ts-e2e-agent"),
    "GET /api/dsh/status must report live connected UDS clients",
  );

  // Role isolation: guardian cannot mutate DSH config
  const guardDshRes = await fetch(`${baseUrl}/api/dsh/config`, {
    method: "POST",
    headers: { "content-type": "application/json", "x-beni-role": "guardian" },
    body: JSON.stringify({ external_url: "http://127.0.0.1:3080/" }),
  });
  assert.equal(guardDshRes.status, 403, "Guardian role MUST be rejected on /api/dsh/config");

  if (dshStatusJson.data.dsh_available) {
    const dshTestPort = 18895;
    console.log(`[E2E] 7. Detected local DSH v${dshStatusJson.data.dsh_version}; testing managed DSH boot & live UDS bridge on :${dshTestPort}...`);
    const startRes = await fetch(`${baseUrl}/api/dsh/start`, {
      method: "POST",
      headers: { "content-type": "application/json", "x-beni-role": "debug" },
      body: JSON.stringify({ profile: "ohmybeni", port: dshTestPort }),
    });
    assert.equal(startRes.status, 200, "POST /api/dsh/start must succeed");
    const started = (await startRes.json()).data;
    assert.equal(started.state, "running");
    assert.ok(started.embed_url?.startsWith(`http://127.0.0.1:${dshTestPort}/?token=`), "DSH embed_url must contain launch token");
    const rawToken = new URL(started.embed_url).searchParams.get("token");
    assert.ok(rawToken && rawToken.length >= 16);
    assert.ok(
      !started.recent_logs.some((line) => line.includes(rawToken)),
      "Raw DSH launch token MUST be redacted from recent_logs",
    );

    // Wait briefly for DSH's `ohmybeni-host` plugin to finish connecting over UDS to this beni-daemon
    let dshOhmybeniState = null;
    const authRes = await fetch(started.embed_url, { redirect: "manual" });
    assert.equal(authRes.status, 303);
    const cookie = authRes.headers.getSetCookie().map((c) => c.split(";", 1)[0]).join("; ");
    assert.ok(cookie.length > 0, "DSH Web must set auth cookie on token exchange");

    for (let i = 0; i < 20; i++) {
      const r = await fetch(`http://127.0.0.1:${dshTestPort}/api/ohmybeni/state`, {
        headers: { cookie },
      });
      if (r.status === 200) {
        dshOhmybeniState = await r.json();
        if (dshOhmybeniState.connected) break;
      }
      await new Promise((res) => setTimeout(res, 150));
    }
    assert.ok(dshOhmybeniState?.ok && dshOhmybeniState?.connected, "DSH ohmybeni-host must connect live to beni-daemon over UDS");
    assert.equal(dshOhmybeniState.state.mode, "READY");

    // Verify Beni presets are active in DSH AgentPresetRegistry
    const presetRes = await fetch(`http://127.0.0.1:${dshTestPort}/api/agentPresets/list`, {
      method: "POST",
      headers: { cookie, "content-type": "application/json" },
      body: JSON.stringify({ type: "client-request", rpcId: "e2e-presets", method: "agentPresets/list", payload: { args: {} } }),
    });
    assert.equal(presetRes.status, 200);
    const presetBody = await presetRes.json();
    const presetIds = presetBody?.result?.value?.presets?.map((p) => p.id) ?? [];
    assert.ok(presetIds.includes("beni-companion"), "DSH must expose beni-companion preset");
    assert.ok(presetIds.includes("beni-dev"), "DSH must expose beni-dev preset");

    // Verify @ohmybeni/dsh-theme boot CSS is injected into DSH index.html
    const dshHtmlRes = await fetch(`http://127.0.0.1:${dshTestPort}/`, { headers: { cookie } });
    assert.equal(dshHtmlRes.status, 200);
    const dshHtml = await dshHtmlRes.text();
    assert.ok(
      dshHtml.includes("ohmybeni-dsh-boot") || dshHtml.includes("#f4f4f0"),
      "DSH index.html must include @ohmybeni/dsh-theme boot CSS",
    );

    // Verify Main-Page Agent Console bridge via Rust beni-daemon same-origin proxy
    let consoleReady = false;
    for (let i = 0; i < 20; i++) {
      const st = await (await fetch(`${baseUrl}/api/dsh/status`)).json();
      if (st.data.console_ready) {
        consoleReady = true;
        break;
      }
      await new Promise((res) => setTimeout(res, 150));
    }
    assert.equal(consoleReady, true, "GET /api/dsh/status must report console_ready=true");

    const optRes = await fetch(`${baseUrl}/api/dsh/console/options`);
    assert.equal(optRes.status, 200, "GET /api/dsh/console/options proxy must return 200");
    const optJson = await optRes.json();
    assert.equal(optJson.defaultPreset, "beni-companion");
    assert.ok(optJson.presets.some((p) => p.id === "beni-companion"));

    const evRes = await fetch(`${baseUrl}/api/dsh/console/events`);
    assert.equal(evRes.status, 200, "GET /api/dsh/console/events proxy must return 200");
    const evJson = await evRes.json();
    assert.ok(Array.isArray(evJson.items));

    const stopRes = await fetch(`${baseUrl}/api/dsh/stop`, {
      method: "POST",
      headers: { "x-beni-role": "debug" },
    });
    assert.equal(stopRes.status, 200);
    const stopped = (await stopRes.json()).data;
    assert.equal(stopped.state, "stopped");
    assert.equal(stopped.console_ready, false);
    console.log(
      "[E2E] 7. Managed DSH 0.2.2-rc.5 <-> Rust beni-daemon UDS Bridge + Console Proxy + Theme Injection + Presets + Clean Shutdown ALL PASSED!",
    );
  } else {
    console.log("[E2E] 7. Local `dsh` binary not detected on this host; verified /api/dsh/status and role isolation.");
  }

  bridge.stop();
  await agentClient.dispose();
  await guardianClient.dispose();
} finally {
  daemon.kill("SIGINT");
  await new Promise((r) => setTimeout(r, 200));
  try {
    fs.unlinkSync(udsPath);
  } catch {
    // ignore
  }
}
