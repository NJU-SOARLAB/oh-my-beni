#!/usr/bin/env node
/**
 * Bootstrap a dedicated DeepSeek Harness (DSH) Web profile (`ohmybeni`) with
 * `@ohmybeni/protocol-ts` and `@ohmybeni/clawspine-beni` linked from this workspace.
 *
 * Strictly non-destructive:
 * - Never modifies the user's `desktop` or `web` DSH profiles.
 * - Preserves any user-authored edits in the target profile's `cordis.patch.yml`.
 */
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "..");

function parseArgs(argv) {
  const opts = {
    profile: process.env.OHMYBENI_DSH_PROFILE || "ohmybeni",
    dshBin: process.env.OHMYBENI_DSH_BIN || "",
    force: false,
    json: false,
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "--profile" && argv[i + 1]) opts.profile = argv[++i];
    else if (a === "--dsh-bin" && argv[i + 1]) opts.dshBin = argv[++i];
    else if (a === "--force") opts.force = true;
    else if (a === "--json") opts.json = true;
  }
  if (!/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(opts.profile) || opts.profile === "." || opts.profile === "..") {
    throw new Error(`Invalid DSH profile name: ${opts.profile}`);
  }
  return opts;
}

export function resolveDshHome() {
  const configured = process.env.DSH_HOME?.trim();
  if (!configured) return path.join(os.homedir(), ".dsh");
  if (configured === "~") return os.homedir();
  if (configured.startsWith("~/") || configured.startsWith("~\\")) {
    return path.join(os.homedir(), configured.slice(2));
  }
  return path.resolve(configured);
}

export function detectDshBinary(explicit = "") {
  const candidates = [];
  if (explicit) candidates.push(explicit);
  if (process.env.OHMYBENI_DSH_BIN) candidates.push(process.env.OHMYBENI_DSH_BIN);
  if (process.platform === "win32") {
    try {
      const found = execFileSync("where", ["dsh"], {
        encoding: "utf8",
        stdio: ["ignore", "pipe", "ignore"],
        windowsHide: true,
      });
      const lines = found
        .split(/\r?\n/)
        .map((s) => s.trim())
        .filter(Boolean);
      // Prefer .cmd / .exe over extensionless Unix shell shim
      lines.sort((a, b) => {
        const rank = (p) => (/\.(exe|cmd|bat)$/i.test(p) ? 0 : /\.ps1$/i.test(p) ? 2 : 1);
        return rank(a) - rank(b);
      });
      candidates.push(...lines);
    } catch {
      // not in PATH
    }
    if (process.env.APPDATA) {
      candidates.push(path.join(process.env.APPDATA, "npm", "dsh.cmd"));
      candidates.push(path.join(process.env.APPDATA, "npm", "dsh.exe"));
    }
    if (process.env.LOCALAPPDATA) {
      candidates.push(
        path.join(process.env.LOCALAPPDATA, "Programs", "DeepSeek Harness", "resources", "runtime", "cli", "bin", "dsh.cmd"),
        path.join(process.env.LOCALAPPDATA, "Programs", "DeepSeek Harness", "resources", "runtime", "cli", "bin", "dsh.exe"),
      );
    }
  } else {
    try {
      const found = execFileSync("which", ["dsh"], {
        encoding: "utf8",
        stdio: ["ignore", "pipe", "ignore"],
      }).trim();
      if (found) candidates.push(found);
    } catch {
      // not in PATH
    }
    if (process.platform === "darwin") {
      candidates.push(
        "/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh",
        path.join(os.homedir(), "Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh"),
      );
    }
    candidates.push(
      path.join(os.homedir(), ".local/bin/dsh"),
      "/usr/local/bin/dsh",
      "/opt/homebrew/bin/dsh",
    );
  }

  for (const c of candidates) {
    if (c && fs.existsSync(c)) {
      if (process.platform === "win32") {
        if (!/\.ps1$/i.test(c) && fs.statSync(c).isFile()) {
          return c;
        }
        continue;
      }
      try {
        fs.accessSync(c, fs.constants.X_OK);
        return c;
      } catch {
        // not executable
      }
    }
  }
  return null;
}

function execDshSync(dshBin, args, options = {}) {
  const opts = { windowsHide: true, ...options };
  if (process.platform === "win32" && /\.(cmd|bat)$/i.test(dshBin)) {
    return execFileSync("cmd.exe", ["/d", "/s", "/c", dshBin, ...args], opts);
  }
  return execFileSync(dshBin, args, opts);
}

function ensureWindowsWorkspaceJunctions(profileDir, pkgMap) {
  if (process.platform !== "win32") return;
  for (const [pkgName, expectedDir] of pkgMap) {
    const installedDir = path.join(profileDir, "node_modules", ...pkgName.split("/"));
    let valid = false;
    try {
      valid =
        fs.existsSync(path.join(installedDir, "package.json")) &&
        fs.realpathSync(installedDir).toLowerCase() === fs.realpathSync(expectedDir).toLowerCase();
    } catch {
      valid = false;
    }
    if (!valid) {
      fs.mkdirSync(path.dirname(installedDir), { recursive: true });
      fs.rmSync(installedDir, { recursive: true, force: true });
      fs.symlinkSync(expectedDir, installedDir, "junction");
    }
  }
}

function getDshVersion(dshBin) {
  return execDshSync(dshBin, ["--version"], {
    encoding: "utf8",
    timeout: 15_000,
    stdio: ["ignore", "pipe", "pipe"],
  }).trim();
}

function ensureWebSurfaceAndBundleOrder(manifestPath) {
  if (!fs.existsSync(manifestPath)) return;
  const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
  const bundles = manifest?.dsh?.profile?.bundles;
  const base = "@deepseek-ai/dsh-base";
  const web = "@deepseek-ai/dsh-web-app";
  const beni = "@ohmybeni/clawspine-beni";
  if (!Array.isArray(bundles) || !bundles.includes(base)) return;

  const normalized = bundles.filter((b) => b !== web && b !== beni);
  const baseIdx = normalized.indexOf(base);
  normalized.splice(baseIdx + 1, 0, web);
  if (manifest.dependencies?.[beni]) {
    normalized.push(beni);
  }
  if (JSON.stringify(bundles) === JSON.stringify(normalized)) return;

  manifest.dsh.profile.bundles = normalized;
  const tmp = `${manifestPath}.ohmybeni-${process.pid}.tmp`;
  fs.writeFileSync(tmp, `${JSON.stringify(manifest, null, 2)}\n`, { mode: 0o600 });
  fs.renameSync(tmp, manifestPath);
}

function profileAlreadyLinked(manifestPath, pkgMap) {
  if (!fs.existsSync(manifestPath)) return false;
  try {
    const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
    const bundles = manifest?.dsh?.profile?.bundles;
    if (!Array.isArray(bundles)) return false;
    const baseIdx = bundles.indexOf("@deepseek-ai/dsh-base");
    const webIdx = bundles.indexOf("@deepseek-ai/dsh-web-app");
    const beniIdx = bundles.indexOf("@ohmybeni/clawspine-beni");
    if (baseIdx < 0 || webIdx !== baseIdx + 1 || beniIdx <= webIdx) return false;

    const profileDir = path.dirname(manifestPath);
    for (const [pkgName, expectedDir] of pkgMap) {
      const installedDir = path.join(profileDir, "node_modules", ...pkgName.split("/"));
      if (!fs.existsSync(path.join(installedDir, "package.json"))) return false;
      const a = fs.realpathSync(installedDir);
      const b = fs.realpathSync(expectedDir);
      if (process.platform === "win32" ? a.toLowerCase() !== b.toLowerCase() : a !== b) {
        return false;
      }
    }
    return true;
  } catch {
    return false;
  }
}

function ensureOhmybeniProfilePatch(profileDir, profileName) {
  // Only manage the dedicated `ohmybeni*` profile overlay; never touch `desktop` or `web`!
  if (!profileName.startsWith("ohmybeni")) return;
  const patchPath = path.join(profileDir, "cordis.patch.yml");
  const original = fs.existsSync(patchPath) ? fs.readFileSync(patchPath, "utf8") : "";
  // DSH uses one catalog name for every locale. Upgrade only our generated model entries.
  const existing = original.replace(/^      ohmybeni-omni:\r?\n(?:^[ ]{8,}[^\n]*(?:\n|$))*/gm, (provider) =>
    provider
      .replace(/^(          - id: qwen3\.8-omni-flash-realtime\r?\n            name: Qwen3\.8 Omni Realtime) \(百炼实时语音\)(?=\r?$)/m, "$1")
      .replace(/^(          - id: qwen-audio-3\.1-realtime-flash\r?\n            name: Qwen-Audio-3\.1-Realtime-Flash) \(超低延迟实时语音\)(?=\r?$)/m, "$1"),
  );

  const hasPreset = /id:\s*agent-preset-registry\b/.test(existing);
  const hasDefaultModel = /id:\s*agent-default-model\b/.test(existing);
  const hasOmniProvider = /ohmybeni-omni\s*:/.test(existing);
  if (hasPreset && hasDefaultModel && hasOmniProvider) {
    if (original !== existing) fs.writeFileSync(patchPath, existing, { mode: 0o600 });
    return;
  }

  const blocks = [];
  const trimmed = existing.trim();
  const nonComment = trimmed
    .split("\n")
    .filter((l) => l.trim() && !l.trim().startsWith("#"))
    .join("\n")
    .trim();

  if (nonComment && nonComment !== "[]") {
    blocks.push(trimmed);
  } else {
    blocks.push(
      "# OhMyBeni dedicated DSH Web profile overlay",
      "# Defaults new sessions to `beni-companion` + `ohmybeni-omni/qwen3.8-omni-flash-realtime`",
      "# while keeping DeepSeek models & standard/ptc/beni-dev presets selectable.",
    );
  }

  if (!hasPreset) {
    blocks.push(
      [
        "- id: agent-preset-registry",
        "  config:",
        "    default: beni-companion",
      ].join("\n"),
    );
  }

  if (!hasOmniProvider) {
    // Route `ohmybeni-omni` to beni-daemon's local loopback Realtime SSE bridge.
    // Real Bailian credentials stay inside gitignored `secrets/bailian_realtime.json` on beni-daemon;
    // DSH only passes the per-boot loopback bearer token `OHMYBENI_OMNI_BRIDGE_TOKEN`.
    blocks.push(
      [
        "- id: llm-pi-ai",
        "  config:",
        "    providers:",
        "      ohmybeni-omni:",
        "        api: openai-completions",
        '        baseURL: !!js (process.env.OHMYBENI_DAEMON_URL || "http://127.0.0.1:8765") + "/api/omni/v1"',
        "        apiKeyEnv: OHMYBENI_OMNI_BRIDGE_TOKEN",
        "        maxRequestImageBytes: 6291456",
        "        maxRequestImages: 12",
        "        imageOffloadCountQuantum: 4",
        "        models:",
        "          - id: qwen3.8-omni-flash-realtime",
        "            name: Qwen3.8 Omni Realtime",
        "            contextWindow: 120000",
        "            maxTokens: 16384",
        "            input:",
        "              - text",
        "              - image",
        "          - id: qwen-audio-3.1-realtime-flash",
        "            name: Qwen-Audio-3.1-Realtime-Flash",
        "            contextWindow: 64000",
        "            maxTokens: 8192",
        "            input:",
        "              - text",
      ].join("\n"),
    );
  }

  if (!hasDefaultModel) {
    blocks.push(
      [
        "- id: agent-default-model",
        "  config:",
        "    provider: deepseek-official",
        "    model: deepseek-flash",
        "    reasoningEffort: low",
      ].join("\n"),
    );
  }

  fs.writeFileSync(patchPath, `${blocks.join("\n")}\n`, { mode: 0o600 });
}

function main() {
  const opts = parseArgs(process.argv.slice(2));
  const dshBin = detectDshBinary(opts.dshBin);
  if (!dshBin) {
    throw new Error(
      "未找到 DeepSeek Harness (`dsh`) 可执行文件。请安装 DeepSeek Harness 桌面版/CLI 或通过 OHMYBENI_DSH_BIN 指定路径。",
    );
  }
  const dshVersion = getDshVersion(dshBin);
  const dshHome = resolveDshHome();
  const profileDir = path.join(dshHome, "profiles", opts.profile);
  const manifestPath = path.join(profileDir, "package.json");

  const protocolDir = path.join(repoRoot, "packages/protocol-ts");
  const pluginDir = path.join(repoRoot, "packages/clawspine-beni");
  const themeDir = path.join(repoRoot, "packages/clawspine-beni/theme");
  if (!fs.existsSync(path.join(pluginDir, "dist/host.js"))) {
    throw new Error(
      `Missing compiled plugin dist at ${pluginDir}/dist/host.js. Run \`npm run build\` first.`,
    );
  }

  const pkgMap = [
    ["@ohmybeni/protocol-ts", protocolDir],
    ["@ohmybeni/clawspine-beni", pluginDir],
    ["@ohmybeni/dsh-theme", themeDir],
  ];

  // Step 1: Initialize profile from shipped `web` template if missing
  if (!fs.existsSync(manifestPath)) {
    execDshSync(dshBin, ["--profile", opts.profile, "--from-default-profile", "web", "--dump-config"], {
      cwd: repoRoot,
      stdio: ["ignore", "pipe", "pipe"],
      timeout: 30_000,
    });
  }

  // Step 2: Install / link workspace packages if needed
  if (opts.force || !profileAlreadyLinked(manifestPath, pkgMap)) {
    try {
      execDshSync(
        dshBin,
        ["plugin", "--profile", opts.profile, "add", protocolDir, pluginDir, themeDir],
        {
          cwd: repoRoot,
          stdio: ["ignore", "pipe", "pipe"],
          timeout: 90_000,
        },
      );
    } catch (err) {
      if (process.platform !== "win32") throw err;
      // On Windows across drives (e.g. C:\Users\...\.dsh -> D:\...), pnpm inside `dsh plugin add`
      // can emit broken relative symlinks before reconcile(). Repair them with directory junctions
      // and ensure manifest entries exist, then let Step 4's `--dump-config` validate strictly.
      if (fs.existsSync(manifestPath)) {
        const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
        manifest.dependencies = manifest.dependencies || {};
        for (const [pkgName, expectedDir] of pkgMap) {
          manifest.dependencies[pkgName] = `link:${expectedDir.replaceAll("\\", "/")}`;
        }
        const tmp = `${manifestPath}.ohmybeni-${process.pid}.tmp`;
        fs.writeFileSync(tmp, `${JSON.stringify(manifest, null, 2)}\n`);
        fs.renameSync(tmp, manifestPath);
      }
      ensureWindowsWorkspaceJunctions(profileDir, pkgMap);
    }
  }

  // Step 2b: Repair cross-drive Windows symlinks (e.g. C:\Users\...\.dsh -> D:\workspace\...) via junctions
  ensureWindowsWorkspaceJunctions(profileDir, pkgMap);

  // Step 3: Ensure bundle ordering & default Beni preset + Qwen Omni first model in dedicated profile
  ensureWebSurfaceAndBundleOrder(manifestPath);
  ensureOhmybeniProfilePatch(profileDir, opts.profile);

  // Step 4: Validate composed config via `dsh --profile <profile> --dump-config`
  const dumped = execDshSync(dshBin, ["--profile", opts.profile, "--dump-config"], {
    cwd: repoRoot,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
    timeout: 30_000,
  });

  const hasHost = dumped.includes("ohmybeni-host");
  const hasCompanion = dumped.includes("preset-beni-companion");
  const hasDev = dumped.includes("preset-beni-dev");
  if (!hasHost || !hasCompanion || !hasDev) {
    throw new Error(
      `DSH profile '${opts.profile}' composed without expected OhMyBeni rows (host=${hasHost}, companion=${hasCompanion}, dev=${hasDev})`,
    );
  }

  const summary = {
    ok: true,
    dshBin,
    dshVersion,
    profile: opts.profile,
    profileDir,
    presets: ["beni-companion", "beni-dev", "standard", "ptc"],
  };

  if (opts.json) {
    process.stdout.write(`${JSON.stringify(summary)}\n`);
  } else {
    console.log(
      `[OhMyBeni DSH] Ready: profile='${opts.profile}' (DSH ${dshVersion}) at ${profileDir}`,
    );
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    main();
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    const stderr = err && typeof err === "object" && "stderr" in err ? String(err.stderr || "") : "";
    if (process.argv.includes("--json")) {
      process.stdout.write(`${JSON.stringify({ ok: false, error: message, stderr: stderr.slice(0, 800) })}\n`);
    } else {
      console.error(`[OhMyBeni DSH] Bootstrap failed: ${message}`);
      if (stderr) console.error(stderr);
    }
    process.exitCode = 1;
  }
}
