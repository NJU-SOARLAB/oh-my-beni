/**
 * Live end-to-end verification of the slim real DeepSeek Harness (`mobile-dsh-boot.mjs`)
 * under `node --jitless` (matching iOS `NodeMobile` V8 jitless execution!).
 */

import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import os from "node:os";
import { bootMobileDsh } from "../src/mobile-dsh-boot.mjs";

const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), "ohmybeni-dsh-jitless-"));
let registered = null;

// Ephemeral mock daemon HTTP receiver for `/api/dsh/embedded/register`
const mockDaemon = http.createServer((req, res) => {
  if (req.method === "POST" && req.url === "/api/dsh/embedded/register") {
    let raw = "";
    req.on("data", (c) => (raw += c));
    req.on("end", () => {
      registered = JSON.parse(raw);
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify({ ok: true, data: registered }));
    });
    return;
  }
  res.writeHead(200, { "content-type": "application/json" });
  res.end(JSON.stringify({ ok: true }));
});

await new Promise((resolve) => mockDaemon.listen(0, "127.0.0.1", resolve));
const daemonPort = mockDaemon.address().port;
const daemonUrl = `http://127.0.0.1:${daemonPort}`;
const token = "verify-token-jitless";

const { ctx } = await bootMobileDsh({
  dshHome: path.join(tmpRoot, "dsh-home"),
  daemonUrl,
  udsPath: path.join(tmpRoot, "beni.sock"),
  consoleToken: token,
  omniBridgeToken: "verify-omni-token",
});

// Wait up to 15s for `ohmybeni-console` to bind and register with mockDaemon
const deadline = Date.now() + 15_000;
while (!registered && Date.now() < deadline) {
  await new Promise((r) => setTimeout(r, 150));
}

if (!registered?.console_url) {
  console.error("[verify-jitless] FAIL: ohmybeni-console did not register within 15s");
  console.error("[verify-jitless] Provided services:", Object.keys(ctx.root?.reflect?.store || {}));
  process.exit(1);
}

console.log("[verify-jitless] Registered console:", registered);

// Query `/options`, `/sessions`, and create a `beni-companion` session!
const headers = { "x-ohmybeni-console-token": token, "content-type": "application/json" };
const optsRes = await fetch(`${registered.console_url}/options`, { headers });
const optsJson = await optsRes.json();
console.log("[verify-jitless] GET /options status:", optsRes.status, "presets:", optsJson.presets?.map((p) => p.id));

if (!optsRes.ok || !Array.isArray(optsJson.presets) || !optsJson.presets.some((p) => p.id === "beni-companion")) {
  console.error("[verify-jitless] FAIL: beni-companion preset missing in /options:", JSON.stringify(optsJson, null, 2));
  process.exit(1);
}

const newRes = await fetch(`${registered.console_url}/new`, {
  method: "POST",
  headers,
  body: JSON.stringify({ preset: "beni-companion" }),
});
const newJson = await newRes.json();
console.log("[verify-jitless] POST /new status:", newRes.status, "sessionId:", newJson.sessionId, "preset:", newJson.preset);

if (!newRes.ok || !newJson.sessionId) {
  console.error("[verify-jitless] FAIL: could not create session:", JSON.stringify(newJson, null, 2));
  process.exit(1);
}

const sessRes = await fetch(`${registered.console_url}/sessions`, { headers });
const sessJson = await sessRes.json();
console.log("[verify-jitless] GET /sessions count:", sessJson.items?.length);

await ctx.fiber?.dispose?.();
mockDaemon.close();
fs.rmSync(tmpRoot, { recursive: true, force: true });
console.log("[verify-jitless] PASS: Real DeepSeek Harness booted & served beni-companion under node --jitless!");
process.exit(0);
