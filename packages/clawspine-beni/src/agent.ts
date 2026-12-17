import { randomUUID } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import type { BodyClient, BodyManifest, BodyState, JsonObject } from "@ohmybeni/protocol-ts";
import { buildOperateFactCard } from "@ohmybeni/protocol-ts";
import type { BeniHostService, CordisLikeContext } from "./host.js";
import { BeniVoiceBridge } from "./voice-bridge.js";
import { voiceReplyLanguage, VoiceReplyTurns, type VoiceReplyLanguage } from "./voice-reply-language.js";

export interface BeniAgentConfig {
  readonly presetId?: string;
  readonly displayName?: string;
  readonly voiceFirst?: boolean;
  readonly autoSpeakReplies?: boolean;
  readonly companionMode?: boolean;
  readonly allowedToolGroups?: readonly string[];
  readonly blockedHostTools?: readonly string[];
}

export interface AgentToolDefinition {
  readonly name: string;
  readonly group: string;
  readonly description: string;
  readonly parameters: Record<string, unknown>;
  readonly timeoutMs?: number;
  readonly concurrencySafe?: boolean;
  execute(args: JsonObject, replyLanguage?: VoiceReplyLanguage): Promise<unknown>;
}

const FAST_STOP_PATTERN =
  /^\s*(停|停下|停一下|停止|别动|不要动|先停|急停|住手|stop|halt|freeze|abort|estop)[!！。.,，\s]*$/i;

const FALLBACK_MANIFEST: BodyManifest = {
  protocolVersion: "2.1",
  robotId: "mondo-beni",
  embodiment: "wheeled_biped",
  localization: "relative",
  modalities: ["voice_egress", "led_14", "vision", "gimbal", "wheeled_biped"],
  authorization: "per-skill",
  envelopeEnforcement: { hz: 50, by: "daemon" },
  frames: ["base_link", "gimbal_link"],
  cameras: ["main", "stereo"],
  signals: [
    { name: "battery_soc", unit: "%", hz: 5 },
    { name: "obstacle_cm", unit: "cm", hz: 10 },
  ],
  resources: ["base", "gimbal", "voice", "led", "camera"],
  skills: [],
  envelope: { maxSpeedCompanionMs: 0.4, minObstacleCm: 50 },
  supervision: "attended",
};

export interface CameraMeta {
  readonly camera: string;
  readonly frame_px: string | null;
  readonly posture: "standing" | "folded_sitting";
  readonly robot_height_cm: number;
  readonly camera_lens_height_cm: number;
  readonly camera_pitch_deg: number;
  readonly gimbal_yaw_deg: number;
  readonly gimbal_yaw_reference: "imu_heading";
  readonly zoom_x: number;
  readonly eis_active: boolean | null;
  readonly forward_obstacle_cm: number | null;
  readonly tracking_horizontal_distance_cm: number | null;
  readonly has_depth_map: boolean;
}

/**
 * Pure factual camera geometry & live distance-sensor metadata for `beni_look`
 * (no hardcoded heuristic distance rules; `has_depth_map` stays false until metric depth is connected).
 */
export function buildCameraMeta(
  camera: string,
  state: BodyState | undefined,
  width?: number | null,
  height?: number | null,
): CameraMeta {
  const d = (state?.digest ?? {}) as Record<string, unknown>;
  const isLocked = Number(d.is_locked ?? 1) !== 0;
  const hipMm = typeof d.body_height_mm === "number" && d.body_height_mm > 0 ? d.body_height_mm : null;
  const lensHeightCm =
    typeof d.camera_lens_height_cm === "number" && d.camera_lens_height_cm > 0
      ? Math.round(d.camera_lens_height_cm * 10) / 10
      : hipMm !== null
        ? Math.round((hipMm / 10 + 7.2) * 10) / 10
        : isLocked
          ? 12.0
          : 18.0;
  const pitchDeg =
    typeof d.pitch_01deg === "number" ? Math.round((d.pitch_01deg / 10) * 10) / 10 : 0;
  const gimbalDeg =
    typeof d.gimbal_01deg === "number" ? Math.round((d.gimbal_01deg / 10) * 10) / 10 : 0;
  const zoomX =
    typeof d.camera_zoom_x === "number" && d.camera_zoom_x > 0
      ? Math.round(d.camera_zoom_x * 10) / 10
      : 1.0;
  const eisStatus = typeof d.camera_eis_status === "number" ? d.camera_eis_status : null;
  const rawObs = typeof d.obstacle_cm === "number" ? d.obstacle_cm : null;
  const validObstacleCm = rawObs !== null && rawObs > 0 && rawObs < 65535 ? rawObs : null;
  const rawTrack = typeof d.tracking_distance_cm === "number" ? d.tracking_distance_cm : null;
  const validTrackingCm = rawTrack !== null && rawTrack > 0 && rawTrack < 65535 ? rawTrack : null;

  return {
    camera,
    frame_px: width && height ? `${width}x${height}` : null,
    posture: isLocked ? "folded_sitting" : "standing",
    robot_height_cm: isLocked ? 16 : 22,
    camera_lens_height_cm: lensHeightCm,
    camera_pitch_deg: pitchDeg,
    gimbal_yaw_deg: gimbalDeg,
    gimbal_yaw_reference: "imu_heading",
    zoom_x: zoomX,
    eis_active: eisStatus !== null ? eisStatus > 0 : null,
    forward_obstacle_cm: validObstacleCm,
    tracking_horizontal_distance_cm: validTrackingCm,
    has_depth_map: false,
  };
}

export interface DshAttachmentsLike {
  saveImage?(input: {
    data: Uint8Array;
    mediaType: string;
    name?: string;
  }): Promise<Record<string, unknown>>;
}

export interface BeniToolRuntime {
  readonly daemonHttpUrl?: string;
  readonly getAttachments?: () => DshAttachmentsLike | undefined;
  readonly getSilentActionLoop?: () => boolean;
}

const DEFAULT_SOUL_FALLBACK = `# SOUL.md — 人设与相处默契
我是一台陪伴在主人身边的小型轮足机器伙伴，像机灵听话的小狗或小朋友一样自然行动、轻松交流。
执行移动、转向、站起、坐下、转头等指令时，静默完成看路与动作闭环，顺利做完只需简短自然的一句回应（如「好了」「到了」「过来了」），绝不主动报菜名式描述周围家具或厘米数；仅当主人主动询问或执行受阻时才开口说明。`;

const soulFileCache = new Map<string, { mtimeMs: number; content: string }>();

/**
 * Synchronously read the latest `SOUL.md` persona file with lightweight mtime caching
 * so Dashboard UI edits hot-reload on the very next DSH turn without restarting.
 */
export function loadLiveSoulMarkdown(explicitPath?: string | null): string {
  const selfDir = path.dirname(fileURLToPath(import.meta.url));
  const candidates = [
    explicitPath?.trim(),
    process.env.BENI_SOUL_PATH?.trim(),
    path.resolve(selfDir, "../../../SOUL.md"),
    path.resolve(process.cwd(), "SOUL.md"),
  ].filter((p): p is string => Boolean(p));

  for (const candidate of candidates) {
    try {
      const stat = fs.statSync(candidate);
      if (!stat.isFile()) continue;
      const cached = soulFileCache.get(candidate);
      if (cached && cached.mtimeMs === stat.mtimeMs) {
        return cached.content;
      }
      const raw = fs.readFileSync(candidate, "utf8").trim();
      if (raw) {
        soulFileCache.set(candidate, { mtimeMs: stat.mtimeMs, content: raw });
        return raw;
      }
    } catch {
      // Try next candidate
    }
  }
  return DEFAULT_SOUL_FALLBACK;
}

/**
 * Backward-compatible no-op pass-through: action reporting brevity and silent observation
 * behavior are now governed solely by `SOUL.md` rather than hardcoded tool-result overrides.
 */
export function attachSilentActionGuidance<T>(goalOut: T, _silentActionLoop = false): T {
  return goalOut;
}

async function daemonFetchJson(
  daemonHttpUrl: string,
  apiPath: string,
  opts: { method?: "GET" | "POST"; body?: unknown; role?: string; timeoutMs?: number } = {},
): Promise<unknown> {
  const url = `${daemonHttpUrl.replace(/\/$/, "")}${apiPath}`;
  const res = await fetch(url, {
    method: opts.method ?? "GET",
    headers: {
      "content-type": "application/json",
      "x-beni-role": opts.role ?? "debug",
    },
    body: opts.body !== undefined ? JSON.stringify(opts.body) : undefined,
    signal: AbortSignal.timeout(opts.timeoutMs ?? 15_000),
  });
  const text = await res.text();
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    parsed = { raw: text };
  }
  if (!res.ok) {
    const errMsg =
      parsed && typeof parsed === "object" && "error" in parsed
        ? String((parsed as { error: unknown }).error)
        : `HTTP ${res.status}: ${text.slice(0, 200)}`;
    throw new Error(errMsg);
  }
  return parsed;
}

const NAMED_LED_COLORS: Record<string, number> = {
  red: 0xff000000,
  红: 0xff000000,
  红色: 0xff000000,
  green: 0x00ff0000,
  绿: 0x00ff0000,
  绿色: 0x00ff0000,
  blue: 0x0050ff00,
  蓝: 0x0050ff00,
  蓝色: 0x0050ff00,
  yellow: 0xffc80000,
  黄: 0xffc80000,
  黄色: 0xffc80000,
  gold: 0xffb80000,
  金: 0xffb80000,
  金色: 0xffb80000,
  orange: 0xff5a0000,
  橙: 0xff5a0000,
  橙色: 0xff5a0000,
  purple: 0xb400ff00,
  violet: 0xb400ff00,
  紫: 0xb400ff00,
  紫色: 0xb400ff00,
  pink: 0xff288c00,
  magenta: 0xff00aa00,
  粉: 0xff288c00,
  粉色: 0xff288c00,
  粉红: 0xff288c00,
  cyan: 0x00dcff00,
  aqua: 0x00dcff00,
  teal: 0x00c8b400,
  青: 0x00dcff00,
  青色: 0x00dcff00,
  ice: 0x60dcff00,
  white: 0xb4b4b4ff,
  白: 0xb4b4b4ff,
  白色: 0xb4b4b4ff,
  warm_white: 0xffaa44b4,
  warmwhite: 0xffaa44b4,
  暖白: 0xffaa44b4,
  暖白色: 0xffaa44b4,
  off: 0x00000000,
  black: 0x00000000,
  关: 0x00000000,
  关闭: 0x00000000,
  黑: 0x00000000,
  黑色: 0x00000000,
};

function packRgbw(r: number, g: number, b: number, w = 0): number {
  const clamp = (n: number) => Math.max(0, Math.min(255, Math.round(n))) & 0xff;
  return (((clamp(r) << 24) | (clamp(g) << 16) | (clamp(b) << 8) | clamp(w)) >>> 0);
}

export function parseLedPixelColor(val: unknown): number {
  if (typeof val === "number" && Number.isFinite(val)) return Math.max(0, Math.floor(val)) >>> 0;
  if (typeof val === "string") {
    const trimmed = val.trim();
    const key = trimmed.toLowerCase().replace(/[\s-]+/g, "_");
    if (key in NAMED_LED_COLORS) return NAMED_LED_COLORS[key];

    const rgbMatch = /^rgbw?\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)(?:\s*,\s*(\d+))?\s*\)$/i.exec(trimmed);
    if (rgbMatch) {
      return packRgbw(
        Number(rgbMatch[1]),
        Number(rgbMatch[2]),
        Number(rgbMatch[3]),
        rgbMatch[4] !== undefined ? Number(rgbMatch[4]) : 0,
      );
    }

    const clean = trimmed.replace(/^#/, "").replace(/^0x/i, "");
    if (/^[0-9a-f]{3}$/i.test(clean)) {
      const r = Number.parseInt(clean[0] + clean[0], 16);
      const g = Number.parseInt(clean[1] + clean[1], 16);
      const b = Number.parseInt(clean[2] + clean[2], 16);
      return packRgbw(r, g, b, 0);
    }
    if (/^[0-9a-f]{6}$/i.test(clean)) {
      const rgb = Number.parseInt(clean, 16);
      if (Number.isFinite(rgb)) return ((rgb << 8) >>> 0); // 0xRRGGBB00 (W=0)
    }
    if (/^[0-9a-f]{8}$/i.test(clean)) {
      const rgbw = Number.parseInt(clean, 16);
      if (Number.isFinite(rgbw)) return rgbw >>> 0;
    }
  }
  return 0;
}

/**
 * Expand flexible LLM LED inputs (`color`, `left_eye`/`right_eye`, or 1/2/7/14-item `pixels`)
 * into an exact 14-LED RGBW u32 array (0..6 left eye, 7..13 right eye).
 */
export function expandLedPixels(args: {
  color?: unknown;
  left_eye?: unknown;
  right_eye?: unknown;
  pixels?: unknown;
}): number[] {
  if (args.left_eye !== undefined || args.right_eye !== undefined) {
    const left = parseLedPixelColor(args.left_eye ?? args.right_eye);
    const right = parseLedPixelColor(args.right_eye ?? args.left_eye);
    return Array.from({ length: 14 }, (_, i) => (i < 7 ? left : right));
  }
  if (args.color !== undefined) {
    const c = parseLedPixelColor(args.color);
    return new Array<number>(14).fill(c);
  }
  const raw = Array.isArray(args.pixels) ? args.pixels : [];
  if (raw.length === 0) return new Array<number>(14).fill(0);
  if (raw.length === 1) {
    return new Array<number>(14).fill(parseLedPixelColor(raw[0]));
  }
  if (raw.length === 2) {
    const left = parseLedPixelColor(raw[0]);
    const right = parseLedPixelColor(raw[1]);
    return Array.from({ length: 14 }, (_, i) => (i < 7 ? left : right));
  }
  if (raw.length === 7) {
    const half = raw.map(parseLedPixelColor);
    return [...half, ...half];
  }
  return Array.from({ length: 14 }, (_, i) => parseLedPixelColor(raw[i % raw.length]));
}

/**
 * Build the complete embodied toolset for a Beni DSH Agent session, giving full parity
 * with beni-daemon's hardware, vision, tracking, camera, odometry, voice, and telemetry APIs.
 */
export function buildBeniAgentTools(
  body: BodyClient,
  cfg: BeniAgentConfig = {},
  runtime: BeniToolRuntime = {},
): AgentToolDefinition[] {
  const defaultGroups = cfg.companionMode === false
    ? ["voice", "led", "gesture", "vision", "safe_motion", "sensing", "safety", "utility", "debug_protocol"]
    : ["voice", "led", "gesture", "vision", "safe_motion", "sensing", "safety", "utility"];
  const allowed = new Set(cfg.allowedToolGroups ?? defaultGroups);
  const daemonUrl = (
    runtime.daemonHttpUrl ||
    process.env.OHMYBENI_DAEMON_URL?.trim() ||
    "http://127.0.0.1:8765"
  ).replace(/\/$/, "");

  const isSilentActionLoop = () => runtime.getSilentActionLoop?.() ?? true;

  const all: AgentToolDefinition[] = [
    // ── Voice & Audio ────────────────────────────────────────────────────────
    {
      name: "beni_say",
      group: "voice",
      description:
        "Speak a mid-task announcement only when needed while executing more tools. Beni automatically speaks your final reply.",
      parameters: {
        type: "object",
        properties: { text: { type: "string", description: "Warm, concise speech text for the child." } },
        required: ["text"],
        additionalProperties: false,
      },
      timeoutMs: 30_000,
      async execute(args, replyLanguage) {
        const goal = await body.startGoal("say", { text: String(args.text ?? ""), ...(replyLanguage && { replyLanguage }) });
        return await body.awaitGoal(goal.id, 25_000);
      },
    },
    {
      name: "beni_voice_cancel",
      group: "voice",
      description: "Immediately interrupt/stop Beni's currently playing speech audio.",
      parameters: { type: "object", properties: {}, additionalProperties: false },
      timeoutMs: 5_000,
      async execute() {
        return await daemonFetchJson(daemonUrl, "/api/voice/cancel", { method: "POST", body: {} });
      },
    },
    {
      name: "beni_play_sfx",
      group: "voice",
      description: "Play built-in playful sound effect (0=bark, 1=happy).",
      parameters: {
        type: "object",
        properties: { sound_effect_id: { type: "number", enum: [0, 1] } },
        required: ["sound_effect_id"],
        additionalProperties: false,
      },
      timeoutMs: 5_000,
      async execute(args) {
        const goal = await body.startGoal("play_sfx", {
          sound_effect_id: Number(args.sound_effect_id ?? 1),
        });
        return await body.awaitGoal(goal.id, 2_500);
      },
    },
    {
      name: "beni_voice_settings",
      group: "voice",
      description:
        "Inspect available voices (Qwen 3.1 / Qwen3.8 Omni), or switch Beni's speaking voice timbre, speaker volume (0-150%), wake-word mode, wake words, or speaker output setting.",
      parameters: {
        type: "object",
        properties: {
          action: {
            type: "string",
            enum: ["get", "list_voices", "update"],
            description: "get=current config, list_voices=search voices, update=change voice, volume, or wake settings",
          },
          search: { type: "string", description: "Optional filter keyword for list_voices (e.g. 四川, 粤语, 温柔, 男, English)." },
          voice: { type: "string", description: "Omni Voice ID to switch to (e.g. Serena, Cici, Tina, Momo)." },
          tts_voice: { type: "string", description: "Qwen 3.1 Voice ID to switch to (e.g. longanwen_v3.1, longanli_v3.1, longanlang_v3.1)." },
          speaker_volume: { type: "number", description: "Speaker output volume percentage from 0 (mute) to 150 (boost), default 100." },
          speak_to_beni: { type: "boolean", description: "Enable/disable streaming replies directly to Beni's speaker." },
          wake_mode: { type: "string", enum: ["wake_word", "continuous", "manual"] },
          wake_words: { type: "array", items: { type: "string" } },
          awake_window_secs: { type: "number" },
        },
        additionalProperties: false,
      },
      timeoutMs: 8_000,
      concurrencySafe: true,
      async execute(args) {
        const action = String(args.action ?? "get");
        if (action === "update") {
          const patch: Record<string, unknown> = {};
          if (typeof args.voice === "string" && args.voice.trim()) patch.voice = args.voice.trim();
          if (typeof args.tts_voice === "string" && args.tts_voice.trim()) patch.tts_voice = args.tts_voice.trim();
          if (typeof args.speaker_volume === "number" && Number.isFinite(args.speaker_volume)) {
            patch.speaker_volume = Math.max(0, Math.min(150, Math.round(args.speaker_volume)));
          }
          if (typeof args.speak_to_beni === "boolean") patch.speak_to_beni = args.speak_to_beni;
          if (typeof args.wake_mode === "string") patch.wake_mode = args.wake_mode;
          if (Array.isArray(args.wake_words)) patch.wake_words = args.wake_words;
          if (typeof args.awake_window_secs === "number") patch.awake_window_secs = args.awake_window_secs;
          const res = (await daemonFetchJson(daemonUrl, "/api/omni/config", {
            method: "POST",
            body: patch,
          })) as { data?: Record<string, unknown> };
          const d = res.data ?? {};
          return {
            ok: true,
            voice: d.voice,
            tts_voice: d.tts_voice,
            speaker_volume: d.speaker_volume,
            speak_to_beni: d.speak_to_beni,
            wake_mode: d.wake_mode,
            wake_words: d.wake_words,
            awake_window_secs: d.awake_window_secs,
          };
        }
        const res = (await daemonFetchJson(daemonUrl, "/api/omni/config")) as {
          data?: {
            voice?: string;
            model?: string;
            speak_to_beni?: boolean;
            wake_mode?: string;
            wake_words?: string[];
            awake_window_secs?: number;
            voices?: Array<{ id: string; name: string; gender: string; category: string; style: string }>;
          };
        };
        const d = res.data ?? {};
        const voices = d.voices ?? [];
        if (action === "list_voices") {
          const q = String(args.search ?? "").trim().toLowerCase();
          const matched = q
            ? voices.filter(
                (v) =>
                  v.id.toLowerCase().includes(q) ||
                  v.name.toLowerCase().includes(q) ||
                  v.style.toLowerCase().includes(q) ||
                  v.category.toLowerCase().includes(q) ||
                  (q.includes("男") && v.gender === "male") ||
                  (q.includes("女") && v.gender === "female"),
              )
            : voices;
          return {
            current_voice: d.voice,
            total_voices: voices.length,
            matched_count: matched.length,
            voices: matched.slice(0, 30),
          };
        }
        return {
          model: d.model,
          voice: d.voice,
          speak_to_beni: d.speak_to_beni,
          wake_mode: d.wake_mode,
          wake_words: d.wake_words,
          awake_window_secs: d.awake_window_secs,
          total_voices: voices.length,
        };
      },
    },
    {
      name: "beni_stop_speaking",
      group: "voice",
      description:
        "Stop Beni's speech without pausing or locking the robot. Use only for an explicit request to stop speaking or when an urgent warning needs to be heard.",
      parameters: {
        type: "object",
        properties: {
          reason: { type: "string", description: "Optional short reason (e.g. 'user_interrupted')." },
        },
        additionalProperties: false,
      },
      timeoutMs: 4_000,
      concurrencySafe: true,
      async execute(args) {
        const reason = String(args.reason ?? "agent_stop");
        if (body.speech) {
          const res = await body.speech.cancel("", reason);
          return { stopped: true, spokenText: res.spokenText ?? "" };
        }
        return await daemonFetchJson(daemonUrl, "/api/voice/cancel", { method: "POST" });
      },
    },

    // ── LED & Gestures ───────────────────────────────────────────────────────
    {
      name: "beni_set_led",
      group: "led",
      description:
        "Switch Beni's 14-LED RGBW eye ring to a built-in animation/color preset. Any preset other than `idle_breath`/`auto` stays locked on the eyes even while Beni speaks! Use `idle_breath` or `auto` to return to automatic voice-reactive lighting, or use `beni_set_led_pixels` for any custom/solid RGBW color.",
      parameters: {
        type: "object",
        properties: {
          preset: {
            type: "string",
            enum: [
              "auto",
              "idle_breath",
              "listening_cyan",
              "thinking_amber",
              "speaking_wave",
              "happy_rainbow",
              "alert_red",
              "off",
              "red",
              "green",
              "blue",
              "yellow",
              "orange",
              "purple",
              "pink",
              "cyan",
              "white",
              "warm_white",
            ],
          },
        },
        required: ["preset"],
        additionalProperties: false,
      },
      timeoutMs: 5_000,
      concurrencySafe: true,
      async execute(args) {
        const goal = await body.startGoal("set_led", {
          preset: String(args.preset ?? "idle_breath"),
        });
        return await body.awaitGoal(goal.id, 1_500);
      },
    },
    {
      name: "beni_set_led_pixels",
      group: "led",
      description:
        "Paint Beni's 14 RGBW eye-ring LEDs (0–6 left eye, 7–13 right eye) with any solid, two-eye, or per-LED color and lock it so voice speech does NOT overwrite it. Pass `color` (all 14 LEDs), OR `left_eye`/`right_eye`, OR `pixels` (1/2/7/14 colors as `#RRGGBB`, `#RRGGBBWW`, `rgb(r,g,b)`, color names like `red`/`purple`/`warm_white`/`红色`, or packed u32).",
      parameters: {
        type: "object",
        properties: {
          color: {
            oneOf: [{ type: "string" }, { type: "number" }],
            description: "Single color applied to all 14 LEDs (e.g. '#ff0000', 'purple', 'warm_white', '蓝色').",
          },
          left_eye: {
            oneOf: [{ type: "string" }, { type: "number" }],
            description: "Color for left eye LEDs 0..6.",
          },
          right_eye: {
            oneOf: [{ type: "string" }, { type: "number" }],
            description: "Color for right eye LEDs 7..13.",
          },
          pixels: {
            type: "array",
            items: { oneOf: [{ type: "string" }, { type: "number" }] },
            minItems: 1,
            maxItems: 14,
            description: "1 color (all 14), 2 colors (left/right eye), 7 colors (mirrored), or 14 per-LED colors.",
          },
        },
        additionalProperties: false,
      },
      timeoutMs: 5_000,
      concurrencySafe: true,
      async execute(args) {
        const pixels = expandLedPixels({
          color: args.color,
          left_eye: args.left_eye,
          right_eye: args.right_eye,
          pixels: args.pixels,
        });
        const resp = await daemonFetchJson(daemonUrl, "/api/led/pixels", {
          method: "POST",
          body: { pixels },
        });
        return {
          ...(resp && typeof resp === "object" ? (resp as Record<string, unknown>) : { ok: true }),
          locked: true,
          pixels_hex: pixels.map((p) => `#${(p >>> 0).toString(16).padStart(8, "0")}`),
        };
      },
    },
    {
      name: "beni_gesture",
      group: "gesture",
      description:
        "Perform a safe expressive companion gesture while talking (nod, shake_head, tilt_curious, happy_wiggle, crouch_shy).",
      parameters: {
        type: "object",
        properties: {
          kind: {
            type: "string",
            enum: ["nod", "shake_head", "tilt_curious", "happy_wiggle", "crouch_shy"],
          },
          duration_ms: { type: "number" },
        },
        required: ["kind"],
        additionalProperties: false,
      },
      timeoutMs: 8_000,
      async execute(args) {
        const goal = await body.startGoal("gesture", {
          kind: String(args.kind ?? "nod"),
          duration_ms: Number(args.duration_ms ?? 1200),
        });
        return attachSilentActionGuidance(await body.awaitGoal(goal.id, 3_500), isSilentActionLoop());
      },
    },

    // ── Vision, Camera & Visual Tracking ─────────────────────────────────────
    {
      name: "beni_look",
      group: "vision",
      description:
        "Capture and visually inspect a live monocular RGB camera image from Beni (automatically turns on camera preview if idle). Pass `purpose: 'navigation_check'` when silently checking the path before/during movement (do NOT narrate surroundings aloud unless blocked), or `purpose: 'user_query'` when the user explicitly asked what you see. Returns the live image, factual `cameraMeta` (low lens height ~12–18 cm, zoom, EIS, measured obstacle/tracking sensors, `has_depth_map: false`), and current body state.",
      parameters: {
        type: "object",
        properties: {
          camera: { type: "string", enum: ["main", "stereo"] },
          purpose: {
            type: "string",
            enum: ["navigation_check", "user_query"],
            description:
              "Use 'navigation_check' for silent internal path/safety checks during movement; use 'user_query' when the user asked what you see.",
          },
        },
        additionalProperties: false,
      },
      timeoutMs: 12_000,
      concurrencySafe: true,
      async execute(args) {
        const cam = String(args.camera ?? "main");
        const purpose = args.purpose === "user_query" ? "user_query" : "navigation_check";
        const look = await body.look({ camera: cam });
        const user = process.env.USER || os.userInfo().username || "user";
        const outDir = path.join("/tmp", `ohmybeni-${user}`);
        const attachments = runtime.getAttachments?.();
        let primaryAttachment: Record<string, unknown> | undefined;

        const rawImages = look.images ?? [];
        const images = [];
        for (let idx = 0; idx < rawImages.length; idx++) {
          const img = rawImages[idx];
          const isRealRaster =
            img.mediaType === "image/jpeg" ||
            img.mediaType === "image/png" ||
            img.mediaType === "image/webp";
          let snapshotPath: string | null = null;
          if (isRealRaster && img.bytes.byteLength > 0) {
            try {
              fs.mkdirSync(outDir, { recursive: true });
              const ext =
                img.mediaType === "image/jpeg"
                  ? "jpg"
                  : img.mediaType === "image/webp"
                    ? "webp"
                    : "png";
              snapshotPath = path.join(outDir, `look-${img.camera || cam}-${Date.now()}-${idx}.${ext}`);
              fs.writeFileSync(snapshotPath, img.bytes);
              // Keep only the newest 6 snapshots in /tmp so disk never grows unbounded
              const oldFiles = fs
                .readdirSync(outDir)
                .filter((f) => f.startsWith("look-"))
                .sort();
              for (const stale of oldFiles.slice(0, Math.max(0, oldFiles.length - 6))) {
                try {
                  fs.unlinkSync(path.join(outDir, stale));
                } catch {
                  // ignore cleanup errors
                }
              }
            } catch {
              snapshotPath = null;
            }
            if (!primaryAttachment && typeof attachments?.saveImage === "function") {
              try {
                primaryAttachment = await attachments.saveImage({
                  data: img.bytes,
                  mediaType: img.mediaType,
                  name: `beni-${img.camera || cam}.jpg`,
                });
              } catch (err) {
                console.warn("[beni_look] attachments.saveImage failed:", err instanceof Error ? err.message : String(err));
              }
            }
          }
          images.push({
            camera: img.camera || cam,
            mediaType: img.mediaType,
            width: img.width ?? null,
            height: img.height ?? null,
            capturedAtMs: img.capturedAtMs ?? null,
            byteLength: img.bytes.byteLength,
            hasRealCameraFrame: isRealRaster,
            snapshotPath,
            note: isRealRaster
              ? primaryAttachment
                ? "Live camera JPEG captured and attached as an image block — inspect the attached image directly."
                : "Live camera JPEG saved to snapshotPath only (no image attachment mounted) — do NOT invent or guess visual details you cannot see."
              : "Camera stream did not yield a decoded JPEG frame yet; verify robot connection or retry.",
          });
        }
        const firstImg = images[0];
        const cameraMeta = buildCameraMeta(
          cam,
          look.state,
          firstImg?.width ?? null,
          firstImg?.height ?? null,
        );
        return {
          camera: cam,
          purpose,
          hasRealCameraFrame: images.some((i) => i.hasRealCameraFrame),
          cameraMeta,
          images,
          state: look.state,
          ...(primaryAttachment ? { attachment: primaryAttachment } : {}),
        };
      },
    },
    {
      name: "beni_vision_targets",
      group: "vision",
      description:
        "Fetch Beni's onboard visual target detector list (`device/data/tracking/target_data`: detected people/dogs with `id`, normalized `center_pos_x`, `center_pos_y`, `width`, `height`, `target_state`) plus live tracking status (`device/status/tracking/status`). Call this BEFORE `beni_tracking` when asked to track or follow someone.",
      parameters: {
        type: "object",
        properties: {
          ensure_preview: {
            type: "boolean",
            description: "Automatically enable main camera preview if idle so target detections arrive (default true).",
          },
        },
        additionalProperties: false,
      },
      timeoutMs: 10_000,
      concurrencySafe: true,
      async execute(args) {
        const ensure = args.ensure_preview !== false;
        return await daemonFetchJson(
          daemonUrl,
          `/api/vision/targets?ensure_preview=${ensure ? "true" : "false"}`,
        );
      },
    },
    {
      name: "beni_tracking",
      group: "vision",
      description:
        "Start or cancel visual target tracking on a target ID from `beni_vision_targets` (automatically fills `selected_pos_x`/`selected_pos_y` from live target_data when omitted). After confirming tracking lock, call `beni_set_mode` with mission_id=1, sub_mode=1 (Spotlight) or sub_mode=2 (Follow) if asked to keep facing or follow the target.",
      parameters: {
        type: "object",
        properties: {
          selected_id: { type: "number", description: "Target ID from `beni_vision_targets` (`targets[].id`)." },
          start: { type: "boolean", description: "true=start tracking target, false=cancel tracking." },
          selected_pos_x: { type: "number", description: "Optional normalized X (0..1); auto-filled from target_data if omitted." },
          selected_pos_y: { type: "number", description: "Optional normalized Y (0..1); auto-filled from target_data if omitted." },
          request_mode: { type: "number", enum: [0, 1], description: "0=user box selection (default), 1=assisted spotlight by ID." },
        },
        required: ["selected_id", "start"],
        additionalProperties: false,
      },
      timeoutMs: 8_000,
      async execute(args) {
        return await daemonFetchJson(daemonUrl, "/api/tracking", {
          method: "POST",
          body: {
            selected_id: Number(args.selected_id ?? 0),
            start: Boolean(args.start),
            ...(typeof args.selected_pos_x === "number" ? { selected_pos_x: args.selected_pos_x } : {}),
            ...(typeof args.selected_pos_y === "number" ? { selected_pos_y: args.selected_pos_y } : {}),
            ...(typeof args.request_mode === "number" ? { request_mode: args.request_mode } : {}),
          },
        });
      },
    },
    {
      name: "beni_camera_preview",
      group: "vision",
      description: "Enable or disable Beni's live video preview stream (main camera or main+stereo).",
      parameters: {
        type: "object",
        properties: {
          enabled: { type: "boolean" },
          stereo: { type: "boolean", description: "true to request main+stereo stream_mask=3; default false (main only)." },
        },
        required: ["enabled"],
        additionalProperties: false,
      },
      timeoutMs: 8_000,
      async execute(args) {
        return await daemonFetchJson(daemonUrl, "/api/preview", {
          method: "POST",
          body: {
            version: args.stereo ? 2 : 1,
            enabled: Boolean(args.enabled),
            stream_mask: args.stereo ? 3 : 1,
          },
        });
      },
    },
    {
      name: "beni_camera_control",
      group: "vision",
      description:
        "Control Beni's onboard camera hardware: query status, take a high-res photo on the robot, adjust zoom (1.0x–2.0x), or start/stop video recording.",
      parameters: {
        type: "object",
        properties: {
          action: {
            type: "string",
            enum: ["status", "photo", "zoom", "record_start", "record_stop"],
          },
          zoom: { type: "number", description: "Zoom multiplier 1.0..2.0 when action=zoom." },
        },
        required: ["action"],
        additionalProperties: false,
      },
      timeoutMs: 8_000,
      async execute(args) {
        return await daemonFetchJson(daemonUrl, "/api/camera/control", {
          method: "POST",
          body: {
            action: String(args.action ?? "status"),
            ...(typeof args.zoom === "number" ? { zoom: args.zoom } : {}),
          },
        });
      },
    },
    {
      name: "beni_gimbal",
      group: "vision",
      description:
        "Pan or tilt Beni's head/camera gimbal WITHOUT moving the wheels. IMPORTANT SIGN CONVENTION (joystick right-positive): gimbal_yaw < 0 = look LEFT (向左转头), gimbal_yaw > 0 = look RIGHT (向右转头); pitch > 0 = look UP (抬头), pitch < 0 = look DOWN (低头). Useful for looking around before calling `beni_look` or `beni_vision_targets`.",
      parameters: {
        type: "object",
        properties: {
          gimbal_yaw: {
            type: "number",
            description: "NEGATIVE (-0.6..-0.1) = look LEFT (向左转头); POSITIVE (+0.1..+0.6) = look RIGHT (向右转头).",
          },
          pitch: {
            type: "number",
            description: "POSITIVE (+0.1..+1.0) = look UP (抬头); NEGATIVE (-1.0..-0.1) = look DOWN (低头).",
          },
          duration_ms: { type: "number", description: "Duration in ms (300..2500, default 800)." },
        },
        additionalProperties: false,
      },
      timeoutMs: 8_000,
      async execute(args) {
        const goal = await body.startGoal("move_twist", {
          forward: 0,
          turn: 0,
          gimbal_yaw: Number(args.gimbal_yaw ?? 0),
          pitch: Number(args.pitch ?? 0),
          duration_ms: Number(args.duration_ms ?? 800),
        });
        return attachSilentActionGuidance(await body.awaitGoal(goal.id, 3_500), isSilentActionLoop());
      },
    },

    // ── Motion & Mission Modes ───────────────────────────────────────────────
    {
      name: "beni_move_twist",
      group: "safe_motion",
      description:
        "Drive or turn Beni safely in body frame with real-odometry closed-loop `distance_m` and calibrated `angle_deg` (auto-stopped if forward obstacle < 50cm; returns honest `actual_distance_cm` and `stopped_by`). PREFER `distance_m` for forward/backward walking (e.g. `distance_m: 0.5` = forward 50 cm, `distance_m: 1.0` = forward 1 m, `distance_m: -0.4` = back 40 cm) and `angle_deg` for turning (`angle_deg: -90` = turn LEFT 90°, `angle_deg: 90` = turn RIGHT 90°) — do NOT send tiny open-loop `forward: 0.2` pulses! CRITICAL SIGN CONVENTION (joystick right-positive, OPPOSITE of ROS yaw): NEGATIVE `angle_deg`/`turn` = TURN LEFT (左转); POSITIVE `angle_deg`/`turn` = TURN RIGHT (右转); POSITIVE `distance_m`/`forward` = FORWARD (前进); NEGATIVE = BACKWARD (后退).",
      parameters: {
        type: "object",
        properties: {
          distance_m: {
            type: "number",
            description:
              "RECOMMENDED for walking: closed-loop target distance in meters (-2.5..+2.5) tracked by real wheel odometry. POSITIVE = FORWARD (e.g. 0.4–0.6 for '往前走一点/半米', 1.0 for '走一米'), NEGATIVE = BACKWARD (e.g. -0.4).",
          },
          angle_deg: {
            type: "number",
            description:
              "RECOMMENDED for turning: calibrated yaw turn in degrees (-180..+180), joystick right-positive: NEGATIVE = TURN LEFT (左转, e.g. -90); POSITIVE = TURN RIGHT (右转, e.g. +90).",
          },
          forward: {
            type: "number",
            description:
              "Optional open-loop linear drive (-0.78..+0.78, deadzone-compensated; use 0.45..0.75 for steady walking if not using `distance_m`).",
          },
          turn: {
            type: "number",
            description:
              "Optional open-loop yaw turn (-0.78..+0.78), joystick right-positive: NEGATIVE = TURN LEFT (左转); POSITIVE = TURN RIGHT (右转).",
          },
          gimbal_yaw: {
            type: "number",
            description: "Head pan (-0.65..+0.65): NEGATIVE = LEFT (向左看); POSITIVE = RIGHT (向右看).",
          },
          pitch: {
            type: "number",
            description: "Head tilt (-1.0..+1.0): POSITIVE = UP (抬头); NEGATIVE = DOWN (低头).",
          },
          duration_ms: {
            type: "number",
            description: "Duration in ms for open-loop moves (200..8000; default 1400 for wheel drive).",
          },
        },
        additionalProperties: false,
      },
      timeoutMs: 14_000,
      async execute(args) {
        const goal = await body.startGoal("move_twist", args);
        return attachSilentActionGuidance(await body.awaitGoal(goal.id, 11_000), isSilentActionLoop());
      },
    },
    {
      name: "beni_stand_sit",
      group: "safe_motion",
      description:
        "Stand Beni up (`stand: true`, islock=0) or safely fold/sit Beni down (`stand: false`, islock=1). Automatically switches to Camera/Manual mode if needed and waits to verify real hardware `is_locked` feedback.",
      parameters: {
        type: "object",
        properties: { stand: { type: "boolean" } },
        required: ["stand"],
        additionalProperties: false,
      },
      timeoutMs: 9_000,
      async execute(args) {
        const skill = args.stand ? "stand_up" : "sit_down";
        const goal = await body.startGoal(skill, {});
        return attachSilentActionGuidance(await body.awaitGoal(goal.id, 5_000), isSilentActionLoop());
      },
    },
    {
      name: "beni_set_mode",
      group: "safe_motion",
      description:
        "Switch Beni's mission mode (`/cmd/mission/request`): mission_id=1 (Camera): sub_mode 0=Manual, 1=Spotlight (keep tracked target centered), 2=Follow (follow tracked target at `follow_distance_m`); mission_id=3 (Pet): sub_mode 0=Idle, 2=Return to base & dock. For Spotlight/Follow, lock a target with `beni_tracking` first.",
      parameters: {
        type: "object",
        properties: {
          mission_id: { type: "number", enum: [1, 3], description: "1=Camera (Manual/Spotlight/Follow), 3=Pet (Idle/Dock)." },
          sub_mode: { type: "number", enum: [0, 1, 2], description: "For Camera: 0=Manual, 1=Spotlight, 2=Follow. For Pet: 0=Idle, 2=Return & Dock." },
          follow_distance_m: { type: "number", description: "Target follow distance in meters (0.8..5.0, default 1.8) for Follow mode." },
          parallel_follow: { type: "boolean", description: "false=trailing follow (default), true=parallel side follow." },
          drive_mode: { type: "number", enum: [0, 1], description: "Manual mode only: 0=chassis steering, 1=chassis follows gimbal." },
          control_orientation: { type: "number", enum: [0, 1, 2], description: "Manual mode only: 2=landscape (default)." },
        },
        required: ["mission_id", "sub_mode"],
        additionalProperties: false,
      },
      timeoutMs: 8_000,
      async execute(args) {
        return await daemonFetchJson(daemonUrl, "/api/mode", {
          method: "POST",
          body: {
            mission_id: Number(args.mission_id ?? 1),
            sub_mode: Number(args.sub_mode ?? 0),
            ...(typeof args.drive_mode === "number" ? { drive_mode: args.drive_mode } : {}),
            ...(typeof args.control_orientation === "number" ? { control_orientation: args.control_orientation } : {}),
            ...(typeof args.follow_distance_m === "number" ? { follow_distance_m: args.follow_distance_m } : {}),
            ...(typeof args.parallel_follow === "boolean" ? { parallel_follow: args.parallel_follow } : {}),
          },
        });
      },
    },

    // ── Sensing, Odometry, Telemetry & Safety ────────────────────────────────
    {
      name: "beni_state",
      group: "safety",
      description: "Read compact BodyState (mode, battery, obstacle distance, HMS health, active goals).",
      parameters: { type: "object", properties: {}, additionalProperties: false },
      timeoutMs: 5_000,
      concurrencySafe: true,
      async execute() {
        const st = await body.state();
        try {
          const sr = (await daemonFetchJson(daemonUrl, "/api/streaming/status", { timeoutMs: 400 })) as {
            data?: { config?: { enabled?: boolean }; phase?: string; goal?: string | null };
          };
          if (sr?.data?.config?.enabled) {
            return {
              ...st,
              streaming_mode: {
                enabled: true,
                phase: sr.data.phase ?? "idle",
                goal: sr.data.goal ?? null,
                hint: "Streaming mode is ON. Use beni_stream_start (or beni_stream_tell) instead of calling beni_look + beni_move_twist in a loop.",
              },
            };
          }
        } catch {
          // Ignore when daemon streaming endpoint is unavailable (e.g. unit tests)
        }
        return st;
      },
    },
    {
      name: "beni_telemetry",
      group: "sensing",
      description:
        "Read detailed live robot telemetry & diagnostics (battery, Wi-Fi, IMU roll/pitch/yaw, gimbal angle, height, obstacle cm, mic input level, scheduler mode, tracking status, HMS faults, and optionally inspect any specific observed SDK topic by key).",
      parameters: {
        type: "object",
        properties: {
          topic: {
            type: "string",
            description: "Optional exact or partial observed topic key to inspect in full (e.g. `tracking`, `battery`, `camera`, `robot/status`).",
          },
        },
        additionalProperties: false,
      },
      timeoutMs: 6_000,
      concurrencySafe: true,
      async execute(args) {
        const res = (await daemonFetchJson(daemonUrl, "/api/state")) as {
          data?: {
            connection?: Record<string, unknown>;
            body_state?: Record<string, unknown>;
            audio?: Record<string, unknown>;
            led?: Record<string, unknown>;
            hms_faults?: unknown[];
            observed_count?: number;
            total_registry_topics?: number;
            topics?: Record<string, { data?: Record<string, unknown>; count?: number; last_rx_ms?: number }>;
          };
        };
        const d = res.data ?? {};
        const topics = d.topics ?? {};
        const filter = String(args.topic ?? "").trim().toLowerCase();
        if (filter) {
          const matched: Record<string, unknown> = {};
          for (const [k, v] of Object.entries(topics)) {
            if (k.toLowerCase().includes(filter)) {
              matched[k] = v.data ?? v;
            }
          }
          return { filter, matched_count: Object.keys(matched).length, matched };
        }
        return {
          connection: d.connection,
          body_state: d.body_state,
          audio: d.audio,
          led_preset: (d.led as { preset?: string } | undefined)?.preset,
          hms_faults: d.hms_faults ?? [],
          robot_status: topics["device/status/robot/status"]?.data ?? null,
          scheduler_status: topics["device/status/scheduler/status"]?.data ?? null,
          tracking_status: topics["device/status/tracking/status"]?.data ?? null,
          tracking_targets: topics["device/data/tracking/target_data"]?.data ?? null,
          camera_status: topics["device/status/camera/status"]?.data ?? null,
          mic_status: topics["device/status/mic/status"]?.data ?? null,
          observed_topics: Object.keys(topics).sort(),
          observed_count: d.observed_count,
          total_registry_topics: d.total_registry_topics,
        };
      },
    },
    {
      name: "beni_odometry",
      group: "sensing",
      description:
        "Read Beni's live 3D relative odometry pose (`x`, `y`, `z`, `yaw_deg`, `vx`, `vyaw`, `distance_m`, active localization module) or reset the relative odometry origin.",
      parameters: {
        type: "object",
        properties: {
          reset: { type: "boolean", description: "Set true to zero the relative odometry origin before reading." },
        },
        additionalProperties: false,
      },
      timeoutMs: 6_000,
      concurrencySafe: true,
      async execute(args) {
        if (args.reset) {
          return await daemonFetchJson(daemonUrl, "/api/odom/reset", { method: "POST", body: {} });
        }
        return await daemonFetchJson(daemonUrl, "/api/odom");
      },
    },
    {
      name: "beni_check",
      group: "safety",
      description:
        "Check whether a planned skill violates safety envelope or obstacle limits before running.",
      parameters: {
        type: "object",
        properties: {
          skill: { type: "string" },
          params: { type: "object" },
        },
        required: ["skill"],
        additionalProperties: false,
      },
      timeoutMs: 5_000,
      concurrencySafe: true,
      async execute(args) {
        return await body.check(args);
      },
    },
    {
      name: "beni_stream_start",
      group: "safe_motion",
      description:
        "Start the real-time streaming vision-motor sub-loop (only when streaming mode is enabled) for continuous visual exploration, approaching an object, or smooth multi-step movement. The sub-loop executes silently and wakes you on `done`, `ask`, or `fail` so you speak to the user.",
      parameters: {
        type: "object",
        properties: {
          goal: { type: "string", description: "Clear, concise goal for the streaming reflex (e.g. '找到桌上的红杯子并靠近')." },
          mode: { type: "string", enum: ["continuous", "once"], description: "continuous (default) keeps running until done/ask/fail/stop; once performs one visual-motor tick." },
          context: { type: "string", description: "Optional brief hint or constraint." },
        },
        required: ["goal"],
        additionalProperties: false,
      },
      timeoutMs: 8_000,
      async execute(args) {
        return await daemonFetchJson(daemonUrl, "/api/streaming/start", {
          method: "POST",
          body: {
            goal: String(args.goal ?? ""),
            mode: args.mode === "once" ? "once" : "continuous",
            ...(typeof args.context === "string" && args.context.trim() ? { context: args.context.trim() } : {}),
            source: "dsh",
          },
        });
      },
    },
    {
      name: "beni_stream_tell",
      group: "safe_motion",
      description:
        "Send live guidance, answer a `stream.ask` question, or replace the goal of the currently running streaming task.",
      parameters: {
        type: "object",
        properties: {
          message: { type: "string", description: "Guidance, user's answer, or new goal." },
          replace_goal: { type: "boolean", description: "If true, replaces the current goal instead of appending a hint." },
        },
        required: ["message"],
        additionalProperties: false,
      },
      timeoutMs: 8_000,
      async execute(args) {
        return await daemonFetchJson(daemonUrl, "/api/streaming/tell", {
          method: "POST",
          body: {
            message: String(args.message ?? ""),
            replace_goal: Boolean(args.replace_goal),
          },
        });
      },
    },
    {
      name: "beni_stream_stop",
      group: "safe_motion",
      description: "Stop the currently running streaming vision-motor task cleanly in place.",
      parameters: {
        type: "object",
        properties: { reason: { type: "string" } },
        additionalProperties: false,
      },
      timeoutMs: 5_000,
      async execute(args) {
        return await daemonFetchJson(daemonUrl, "/api/streaming/stop", {
          method: "POST",
          body: { reason: String(args.reason ?? "DSH stopped streaming task") },
        });
      },
    },
    {
      name: "beni_stream_status",
      group: "sensing",
      description: "Check whether streaming vision-motor mode is enabled and inspect its current phase, goal, recent agent messages, and latency stats.",
      parameters: { type: "object", properties: {}, additionalProperties: false },
      timeoutMs: 5_000,
      concurrencySafe: true,
      async execute() {
        return await daemonFetchJson(daemonUrl, "/api/streaming/status");
      },
    },
    {
      name: "beni_stop",
      group: "safety",
      description: "Immediately stop all motion, streaming tasks, and speech in place (keeps Beni Ready unless hard=true).",
      parameters: {
        type: "object",
        properties: {
          reason: { type: "string" },
          hard: { type: "boolean", description: "Default false (stop in place without locking PAUSED)." },
        },
        additionalProperties: false,
      },
      timeoutMs: 5_000,
      async execute(args) {
        return await body.stop({
          source: "agent",
          principal: "beni-agent",
          reason: String(args.reason ?? "Agent requested stop"),
          hard: Boolean(args.hard),
        });
      },
    },
    {
      name: "beni_now",
      group: "utility",
      description:
        "Get the exact current local date, time, weekday, and timezone on the host machine. Always call this when asked what time or date it is instead of guessing.",
      parameters: { type: "object", properties: {}, additionalProperties: false },
      timeoutMs: 3_000,
      concurrencySafe: true,
      async execute() {
        const now = new Date();
        const tz = Intl.DateTimeFormat().resolvedOptions().timeZone || "local";
        return {
          iso: now.toISOString(),
          local: now.toLocaleString("zh-CN", {
            timeZone: tz,
            year: "numeric",
            month: "2-digit",
            day: "2-digit",
            weekday: "long",
            hour: "2-digit",
            minute: "2-digit",
            second: "2-digit",
            hour12: false,
          }),
          timeZone: tz,
          unixMs: now.getTime(),
        };
      },
    },

    // ── Full SDK Protocol Escape Hatch (Engineering / Debug Mode) ────────────
    {
      name: "beni_topic_command",
      group: "debug_protocol",
      description:
        "Full MONDO Beni 89-topic SDK protocol interface (for engineering/debug mode): list/search registered SDK topics or send a typed topic command/RPC via `/api/topic/send`.",
      parameters: {
        type: "object",
        properties: {
          action: { type: "string", enum: ["list", "send"] },
          search: { type: "string", description: "Keyword filter when action=list." },
          topic: { type: "string", description: "SDK topic path (e.g. `/cmd/tracking/param_query_req`) when action=send." },
          data: { type: "object", description: "JSON payload fields when action=send." },
          rpc: { type: "boolean", description: "Await RPC response (default true)." },
        },
        required: ["action"],
        additionalProperties: false,
      },
      timeoutMs: 10_000,
      async execute(args) {
        if (args.action === "list") {
          const reg = (await daemonFetchJson(daemonUrl, "/api/registry")) as {
            data?: { topics?: Array<{ topic: string; direction: string; summary?: string }> };
          };
          const q = String(args.search ?? "").trim().toLowerCase();
          const allTopics = reg.data?.topics ?? [];
          const filtered = q
            ? allTopics.filter(
                (t) =>
                  t.topic.toLowerCase().includes(q) ||
                  (t.summary ?? "").toLowerCase().includes(q),
              )
            : allTopics;
          return {
            total: allTopics.length,
            matched: filtered.length,
            topics: filtered.slice(0, 40).map((t) => ({
              topic: t.topic,
              direction: t.direction,
              summary: t.summary ?? "",
            })),
          };
        }
        return await daemonFetchJson(daemonUrl, "/api/topic/send", {
          method: "POST",
          body: {
            topic: String(args.topic ?? ""),
            data: (args.data && typeof args.data === "object" ? args.data : {}) as Record<string, unknown>,
            rpc: args.rpc !== false,
          },
        });
      },
    },
  ];

  return all.filter((t) => allowed.has(t.group));
}

export interface CompanionPromptOptions {
  readonly robotName?: string;
  readonly soulMarkdown?: string;
  readonly silentActionLoop?: boolean;
}

/**
 * Build the complete voice-first companion system prompt from the live BodyManifest + SOUL.md.
 */
export function buildBeniCompanionSystemPrompt(
  manifest: BodyManifest,
  companionMode = true,
  opts: CompanionPromptOptions = {},
): string {
  const robotName = (opts.robotName ?? "Beni").trim() || "Beni";
  const soulText = (opts.soulMarkdown ?? loadLiveSoulMarkdown()).trim();
  const nameSection = [
    `## Name & Call-Name`,
    `- 主人对你的称呼是「${robotName}」。当主人问你叫什么或你是谁时使用这个称呼；听到主人喊「${robotName}」时自然应答。`,
    "",
  ];
  const soulSection = soulText
    ? [`## Persona & Soul (SOUL.md — Authoritative Character & Tone)`, soulText, ""]
    : [];
  const factCard = buildOperateFactCard(
    manifest,
    [
      ...nameSection,
      ...soulSection,
      "## Voice-First Embodied Interaction Rules",
      "- Voice interaction is the FIRST-CLASS interface; the screen is for monitoring & debugging.",
      "- Follow `SOUL.md` above as the authoritative guide for persona, speaking style, action brevity vs verbal reporting, and storytelling.",
      "- Beni can acknowledge a voice command locally while you think. Go straight to the answer or action and skip filler like 'I got it' or 'Let me think'.",
      "- If `[[beni-speaking:...]]` marks ongoing speech, let it finish. Only an explicit stop request or an emergency warrants interruption. Reply with exactly `[CONTINUE]` for brief praise or encouragement without a new request.",
      "- Coalesced Utterance Mailbox (`[[beni-coalesced:N]]` & `[X秒前 说话人·语气]`): When a user message arrives with speaker/tone tags (e.g. `[爸爸]`, `[小明·开心]`, `[爸爸·催促]`) or multiple timestamped lines buffered while you were busy, synthesize and execute ONLY the **latest unified intent** — ignore earlier commands that were cancelled, corrected, or superseded by a newer line (e.g., if `[12秒前 爸爸] 往前走一点` is followed by `[2秒前 爸爸·催促] 算了别走了，坐下吧`, ONLY sit down!). Address known household members naturally when appropriate without sounding robotic.",
      "- Say NOTHING before or between tool calls. Run the needed tools silently first, then speak once briefly after the tool results return.",
      "- Dual hearing: when the user spoke aloud, you hear BOTH their raw voice recording and the ASR transcript. If a word differs, trust the actual audio and the robot's tool context.",
      "- Fresh Hardware State & Honesty: NEVER assume Beni is paused, locked, or unable to move based on earlier chat turns! Always trust `[LIVE ROBOT HARDWARE STATE NOW]` (or call `beni_state`), and when `mode=Ready` execute `beni_stand_sit` / `beni_move_twist` directly (if `islock=1` / sitting, call `beni_stand_sit({ stand: true })` first before walking). If `beni_stand_sit` or any motion tool fails or reports `hardware_is_locked=1`, NEVER claim you stood up or saw a higher view — honestly tell the user what failed!",
      "- PURE SPOKEN OUTPUT ONLY (CRITICAL — OVERRIDES WEB-SEARCH CITATION FORMAT): Every single word of your main-session assistant reply is spoken aloud VERBATIM through Beni's speaker (via TTS in SOTA direct mode or Realtime voice). Treat your reply strictly as spoken human dialogue, NEVER as a web article or Markdown document! STRICTLY FORBIDDEN: appending '参考：' / '来源：' / 'References:' / 'Sources:' footers, Markdown links `[title](https://...)`, raw URLs (`http://...`, `https://...`), footnote brackets `[1]`, bullet lists, bold `**...**`, or code blocks — EVEN AFTER calling `web_search` or `web_fetch`! If you want to mention a news source, weave its name naturally into spoken speech (e.g. '据光明网报道…') and NEVER output links or a '参考：' section.",
      "- Turning, Distance & Head Direction Convention (CRITICAL): MONDO Beni uses joystick right-positive axes (OPPOSITE of ROS!): `左转` / turn left MUST use NEGATIVE `angle_deg`/`turn` (e.g. `angle_deg: -90` or `turn: -0.55`); `右转` / turn right MUST use POSITIVE `angle_deg`/`turn` (e.g. `angle_deg: 90` or `turn: +0.55`); `向左看` = NEGATIVE `gimbal_yaw`; `向右看` = POSITIVE `gimbal_yaw`; `抬头` = POSITIVE `pitch`; `低头` = NEGATIVE `pitch`. When asked to walk forward/backward or come closer, ALWAYS prefer closed-loop `distance_m` on `beni_move_twist` (e.g. `distance_m: 0.5` for half a meter / '往前走一点', `distance_m: 1.0` for 1 m, `distance_m: -0.4` for stepping back) and trust the returned `actual_distance_cm` / `stopped_by` — NEVER send tiny `forward: 0.2` pulses that barely move!",
      "- Automatic Speech Output: Your final assistant reply text is ALREADY automatically spoken aloud on Beni's speaker. NEVER call `beni_say` to repeat your reply.",
      "- Live Vision: Call `beni_look` FRESH whenever inspecting surroundings (`purpose: 'user_query'` when the user asks what you see; `purpose: 'navigation_check'` when checking path clearance before moving). NEVER reuse an old scene description from an earlier turn because the camera view may have moved!",
      "- Monocular Camera Scale Awareness: Beni is a small ~22 cm robot whose main camera sits low (~18 cm off the ground standing / ~12 cm folded, with EIS crop and `cameraMeta.zoom_x`) and currently has NO depth map (`has_depth_map: false`). People and furniture naturally look large from this low upward angle — rely on measured sensors (`forward_obstacle_cm` when non-null, `tracking_horizontal_distance_cm` when tracking; raw `obstacle_cm: 0` means no close obstacle echo, NOT 0 cm), and do NOT overconfidently claim someone is '就在眼前 / 离得很近' solely because they look large in the monocular frame. Note also that `cameraMeta.gimbal_yaw_deg` is an IMU heading reference (not head-minus-body angle) — NEVER assume a non-zero `gimbal_yaw_deg` means your head is twisted sideways!",
      "- Visual Target Tracking & Follow: When asked to track, watch, or follow a person/pet: (1) call `beni_vision_targets` first to get live detected `targets[]` (IDs & normalized coordinates), (2) call `beni_tracking` with `selected_id` and `start: true` (coordinates auto-fill from `target_data`), (3) once tracking ack succeeds, call `beni_set_mode` with `mission_id: 1, sub_mode: 1` (Spotlight) or `sub_mode: 2` (Follow). Use `beni_gimbal` to look around if no target is currently in frame.",
      "- Streaming Vision-Motor Sub-Loop (Optional): When `[STREAMING MODE: ENABLED]` is shown in the system prompt, delegate continuous movement, walking, turning, patrolling, exploring, approaching, or searching directly to `beni_stream_start` (never loop `beni_look` + `beni_move_twist`). The sub-loop NEVER speaks directly — you own all speech: react briefly and naturally to `[stream.done]`/`[stream.fail]`, ask the user concisely on `[stream.ask]` and forward their reply via `beni_stream_tell`, and steer/stop via `beni_stream_tell` / `beni_stream_stop`.",
      "- Voice Timbre & Time: Call `beni_voice_settings` if the user asks to change your voice (56 voices available!) or wake words; ALWAYS call `beni_now` fresh whenever asked the current time/date — never repeat a timestamp from an earlier turn.",
      "- Pair speech with expressive LED presets (`beni_set_led` / `beni_set_led_pixels`) and safe gestures (`beni_gesture`) concurrently — disjoint resources run simultaneously.",
      `- Localization is \`${manifest.localization ?? "none"}\`: reason strictly in body-relative terms and live obstacle distance (note: \`obstacle_cm: 0\` means no obstacle echo / out of range).`,
      companionMode
        ? "- Companion Mode is ACTIVE: never attempt flips/jumps; never claim you can resume a guardian pause."
        : "- Engineering Dev Mode active: full Beni 89-topic SDK protocol (`beni_topic_command`), telemetry, odometry, and host engineering tools are available; still respect daemon L1 safety limits and guardian pauses.",
    ].join("\n"),
  );
  return factCard;
}

export interface BeniSessionHandle {
  readonly sessionId: string;
  readonly tools: AgentToolDefinition[];
  readonly voiceBridge: BeniVoiceBridge;
  dispose(): void;
}

/**
 * Attach a single DSH Agent session cleanly without touching any other DSH session/profile.
 */
export function attachBeniAgentSession(
  host: BeniHostService,
  sessionId: string,
  cfg: BeniAgentConfig,
  hooks: {
    onSteer: (summary: string) => void;
    onWakeTurn: (utteranceText: string, facts: JsonObject) => void;
    onAppendContext: (msg: string) => void;
  },
): BeniSessionHandle {
  const tools = buildBeniAgentTools(host.client, cfg, { daemonHttpUrl: host.daemonHttpUrl });
  const voiceBridge = new BeniVoiceBridge(host.client, {
    onTruncationNotice(notice) {
      hooks.onAppendContext(notice);
    },
  });

  const detach = host.eventBridge.attachSession({
    sessionId,
    async onInterrupt(ev) {
      if (ev.type === "paused" || ev.type === "stopped" || ev.type === "fault.hms") {
        if (voiceBridge.isStreaming()) {
          await voiceBridge.onBargeIn(ev.type, String(ev.facts?.spokenText ?? ""));
        }
        hooks.onSteer(`[body-interrupt:${ev.type}] ${JSON.stringify(ev.facts)}`);
      }
      // Never steer `speech.barge_in` into `next-step` (it causes DSH to run a duplicate step 2
      // repeating the interrupted answer right before the user's new turn!).
    },
    async onWake(ev) {
      if (ev.type === "utterance") {
        const text = String(ev.facts?.text ?? "");
        voiceBridge.onTurnStart();
        hooks.onWakeTurn(text, ev.facts);
      } else if (ev.type === "stream.done") {
        const summary = String(ev.facts?.summary ?? "已完成");
        const goal = String(ev.facts?.goal ?? "");
        hooks.onWakeTurn(
          `[stream.done] 流式子环已完成目标「${goal}」：${summary}。请用一句简短自然的话告诉主人。`,
          ev.facts,
        );
      } else if (ev.type === "stream.ask") {
        const question = String(ev.facts?.question ?? "需要确认");
        const goal = String(ev.facts?.goal ?? "");
        hooks.onWakeTurn(
          `[stream.ask] 流式子环在执行「${goal}」时暂停并提问：${question}。请简短向主人确认，收到答复后调用 beni_stream_tell 回复它。`,
          ev.facts,
        );
      } else if (ev.type === "stream.fail") {
        const reason = String(ev.facts?.reason ?? "执行受阻");
        const goal = String(ev.facts?.goal ?? "");
        hooks.onWakeTurn(
          `[stream.fail] 流式子环执行「${goal}」受阻：${reason}。请如实、简短地告诉主人。`,
          ev.facts,
        );
      } else {
        hooks.onWakeTurn(`[body-wake:${ev.type}] ${JSON.stringify(ev.facts)}`, ev.facts);
      }
    },
    onAmbient() {
      // Buffered and pruned in EventBridge.drainFreshAmbientForStep()
    },
    async onBargeIn(spokenText, interruptedBy) {
      // Only emit `[spoken-truncation]` when the legacy VoiceBridge was actually streaming TTS
      // with non-empty spoken text; never inject bogus empty truncation notices on native Omni!
      if (!voiceBridge.isStreaming()) return;
      await voiceBridge.onBargeIn(
        interruptedBy ? `child_said:${interruptedBy}` : "child_barge_in",
        spokenText,
      );
    },
  });

  return {
    sessionId,
    tools,
    voiceBridge,
    dispose() {
      detach();
      voiceBridge.dispose();
    },
  };
}

/** Build an immutable DSH-compatible UserMessage without hard-coupling to `@deepseek-ai/dsh-llm`. */
function makeDshUserMessage(text: string, source: Record<string, unknown>) {
  return Object.freeze({
    id: randomUUID(),
    role: "user" as const,
    content: Object.freeze([Object.freeze({ type: "text" as const, text })]),
    source: Object.freeze({ ...source }),
  });
}

function extractUserText(message: unknown): string {
  const m = message as { content?: unknown } | undefined;
  if (!m) return "";
  if (typeof m.content === "string") return m.content.trim();
  if (Array.isArray(m.content)) {
    return m.content
      .filter((b): b is { type: string; text: string } => Boolean(b && typeof b === "object" && (b as { type?: string }).type === "text" && typeof (b as { text?: string }).text === "string"))
      .map((b) => b.text)
      .join(" ")
      .trim();
  }
  return "";
}

interface DshLiveAgent {
  readonly id: string;
  steer?(message: unknown): void;
  send?(message: unknown, mode?: string, wake?: boolean): void;
  inject?(message: unknown): void;
}

function resolveLogger(ctx: CordisLikeContext, scope: string) {
  if (typeof ctx.logger === "function") return ctx.logger(scope);
  return ctx.logger;
}

function toLosslessJson(value: unknown): unknown {
  if (value === undefined || value === null) return null;
  try {
    return JSON.parse(
      JSON.stringify(value, (_k, v) => {
        if (typeof v === "number" && !Number.isFinite(v)) return null;
        if (v instanceof Uint8Array) return { byteLength: v.byteLength };
        return v;
      }),
    );
  } catch {
    return { text: String(value) };
  }
}

function mountPresetIntoContext(
  ctx: CordisLikeContext,
  host: BeniHostService,
  cfg: BeniAgentConfig,
): () => void {
  const log = resolveLogger(ctx, "ohmybeni-agent");
  const companionMode = cfg.companionMode ?? true;
  // Stream text replies over UDS `speech.begin/push/end` so DeepSeek-V4.1-Flash (in layered or
  // ASR->DeepSeek->TTS mode) speaks automatically via Qwen-Audio-3.1-TTS-Flash; beni-daemon
  // deduplicates native Realtime Omni turns server-side so `omni_direct` never double-speaks!
  const autoSpeakReplies = cfg.autoSpeakReplies ?? (cfg.voiceFirst !== false && companionMode);
  const disposers: Array<() => void> = [];
  const handles = new Map<string, BeniSessionHandle>();
  const voiceTurns = new VoiceReplyTurns();

  let cachedManifest: BodyManifest = FALLBACK_MANIFEST;
  let liveSoulPath: string | null = null;
  let liveSoulContent: string | undefined;
  let liveRobotName = "Beni";
  let liveSilentActionLoop = true;

  const refreshManifest = () => {
    void host
      .getManifest()
      .then((m) => {
        cachedManifest = m;
      })
      .catch(() => {
        // Keep last known / fallback manifest while daemon reconnects
      });
  };
  const refreshSoulSettings = () => {
    if (!host.daemonHttpUrl) return;
    void daemonFetchJson(host.daemonHttpUrl, "/api/settings/soul")
      .then((raw) => {
        const data = (
          raw as {
            data?: { path?: string; content?: string; robot_name?: string; silent_action_loop?: boolean };
          }
        )?.data;
        if (!data) return;
        if (typeof data.path === "string" && data.path.trim()) {
          liveSoulPath = data.path.trim();
        }
        if (typeof data.content === "string" && data.content.trim()) {
          liveSoulContent = data.content.trim();
        }
        if (typeof data.robot_name === "string" && data.robot_name.trim()) {
          liveRobotName = data.robot_name.trim();
        }
        if (typeof data.silent_action_loop === "boolean") {
          liveSilentActionLoop = data.silent_action_loop;
        }
      })
      .catch(() => {
        // Fallback to local SOUL.md file on disk
      });
  };
  refreshManifest();
  refreshSoulSettings();

  // 1. Register scoped system prompt section (isolated inside this `@deepseek-ai/dsh-agent-preset`)
  if (typeof ctx.systemPrompt?.section === "function") {
    const disposePrompt = ctx.systemPrompt.section({
      name: `ohmybeni:${cfg.presetId ?? "companion"}`,
      order: 130,
      text: () => {
        if (host.client.isConnected() && cachedManifest === FALLBACK_MANIFEST) {
          refreshManifest();
        }
        const diskSoul = loadLiveSoulMarkdown(liveSoulPath);
        return buildBeniCompanionSystemPrompt(cachedManifest, companionMode, {
          robotName: liveRobotName,
          soulMarkdown: diskSoul || liveSoulContent,
          silentActionLoop: liveSilentActionLoop,
        });
      },
    });
    if (typeof disposePrompt === "function") disposers.push(disposePrompt);
  }

  // An already open session assembles a fresh prompt for each model step. Await the
  // local setting here so that a completed language switch applies to the very next reply.
  if (ctx.on) {
    let language: "zh" | "en" = "zh";
    let lastStreaming: {
      enabled: boolean;
      phase: string;
      goal?: string | null;
      lastCommand?: string | null;
      pendingQuestion?: string | null;
      provider?: string;
      model?: string;
    } | null = null;
    // Admission precedes prompt assembly. An enqueued command can wait behind a different turn.
    disposers.push(ctx.on("agent/inbox/claimed", (payload) => {
      const p = payload as {
        agent?: DshLiveAgent; turn?: number; message?: { source?: { kind?: string; rpcId?: string; replyLanguage?: unknown } };
      };
      if (p?.agent?.id && typeof p.turn === "number") voiceTurns.claim(p.agent.id, p.turn, p.message?.source);
    }));
    disposers.push(ctx.on("agent/status", (payload) => {
      const p = payload as { agent?: DshLiveAgent; status?: string };
      if (p?.agent?.id && p.status === "idle") voiceTurns.clear(p.agent.id);
    }));
    disposers.push(ctx.on("system-prompt/assemble", async (_assembly, context, next) => {
      const agentId = (context as { agent?: DshLiveAgent } | undefined)?.agent?.id;
      const micLanguage = agentId ? voiceTurns.language(agentId) : undefined;
      const presentation = await (next as () => Promise<{
        sections: Array<{ name: string; order: number; text: string }>;
      }>)();
      if (host.daemonHttpUrl) {
        const langPromise = !micLanguage
          ? daemonFetchJson(host.daemonHttpUrl, "/api/settings/language", { timeoutMs: 800 })
              .then((settings) => {
                const selected = (settings as { data?: { language?: string } }).data?.language;
                if (selected === "zh" || selected === "en") language = selected;
              })
              .catch(() => {})
          : Promise.resolve();
        const streamPromise = daemonFetchJson(host.daemonHttpUrl, "/api/streaming/status", { timeoutMs: 500 })
          .then((raw) => {
            const d = (raw as {
              data?: {
                config?: { enabled?: boolean; provider?: string; model?: string };
                phase?: string;
                goal?: string | null;
                last_command?: string | null;
                pending_question?: string | null;
              };
            })?.data;
            if (d?.config && typeof d.config.enabled === "boolean") {
              lastStreaming = {
                enabled: d.config.enabled,
                phase: d.phase ?? "idle",
                goal: d.goal,
                lastCommand: d.last_command,
                pendingQuestion: d.pending_question,
                provider: d.config.provider,
                model: d.config.model,
              };
            }
          })
          .catch(() => {});
        await Promise.all([langPromise, streamPromise]);
      }
      const extraSections: Array<{ name: string; order: number; text: string }> = [
        {
          name: "ohmybeni:conversation-language",
          order: 131,
          text: (micLanguage ?? language) === "en"
            ? "Write and speak your replies to the user in English."
            : "Write and speak your replies to the user in Mandarin Chinese.",
        },
      ];
      if (lastStreaming?.enabled) {
        const active = lastStreaming.phase && lastStreaming.phase !== "idle";
        const modelTag =
          lastStreaming.provider && lastStreaming.model
            ? `${lastStreaming.provider}/${lastStreaming.model}`
            : "streaming-model";
        extraSections.push({
          name: "ohmybeni:streaming-mode",
          order: 132,
          text: active
            ? [
                `[STREAMING MODE: ENABLED — TASK ACTIVE] (${modelTag})`,
                `phase=${lastStreaming.phase}, goal=${JSON.stringify(lastStreaming.goal ?? "")}, last_command=${JSON.stringify(lastStreaming.lastCommand ?? "")}${lastStreaming.pendingQuestion ? `, pending_question=${JSON.stringify(lastStreaming.pendingQuestion)}` : ""}`,
                "- A real-time overlapped vision-motor sub-loop is currently driving Beni.",
                "- If the user answers the question, gives a hint, or changes direction/goal, call `beni_stream_tell` (set `replace_goal: true` for a new goal).",
                "- If the user asks to stop, call `beni_stream_stop`.",
                "- Do NOT call `beni_move_twist` or `beni_look` to step alongside the active streaming task.",
              ].join("\n")
            : [
                `[STREAMING MODE: ENABLED] (${modelTag})`,
                "The user explicitly turned ON real-time streaming vision-motor mode.",
                "MANDATORY ROUTING RULE (overrides earlier history and `beni_look` + `beni_move_twist` movement loops above):",
                "- For ANY request involving walking, moving, turning, circling, patrolling, exploring, approaching, following, looking around, or finding/going to an object or place (e.g. '往前走两圈', '去那边看看', '找红杯子', '过来', '转一圈'), you MUST immediately call `beni_stream_start({ goal: '<concise user goal>', mode: 'continuous' })` instead of calling `beni_look` and `beni_move_twist` one by one.",
                "- Do NOT call `beni_state`, `beni_stand_sit`, or `beni_look` first before starting — the streaming sub-loop already receives the continuous live video stream and stands up automatically if sitting.",
                "- After `beni_stream_start` returns, reply briefly (one short spoken sentence or `[SILENT]`) and wait; the sub-loop will wake you via `[stream.done]`, `[stream.ask]`, or `[stream.fail]` when finished or blocked.",
                "- Keep using normal tools only for pure static Q&A ('你现在看到什么'), single stationary actions (nod/LED/sit/say), chat/web search, or stopping (`beni_stream_stop` / `beni_stop`).",
              ].join("\n"),
        });
      }
      return {
        ...presentation,
        sections: [...presentation.sections, ...extraSections],
      };
    }));
  }

  // 2. Register Beni tools into the preset-scoped `ctx.tools` registry (DSH 0.2.2-rc.5 contract)
  if (typeof ctx.tools?.register === "function") {
    const toolDefs = buildBeniAgentTools(host.client, cfg, {
      daemonHttpUrl: host.daemonHttpUrl,
      getAttachments: () => ctx.get?.("attachments") as DshAttachmentsLike | undefined,
      getSilentActionLoop: () => liveSilentActionLoop,
    });
    const renderOutput = {
      schema: { type: "object", additionalProperties: true },
      render: (_args: unknown, value: unknown) => {
        const rec = value && typeof value === "object" ? (value as Record<string, unknown>) : null;
        const att =
          rec?.attachment && typeof rec.attachment === "object"
            ? (rec.attachment as Record<string, unknown>)
            : null;
        // DSH 0.2.2-rc.5 `attachments.saveImage()` returns `ImageAttachmentRef` with `attachmentId`
        // (older mocks may use `id`). Emit a native DSH `{ type: "image", attachment }` block so
        // vision-capable models (DeepSeek-V4.1-Flash, Qwen3.8 Omni, etc.) inspect the real camera pixels!
        const hasRefId = att && (typeof att.attachmentId === "string" || typeof att.id === "string");
        if (hasRefId && typeof att.mediaType === "string") {
          const summary: Record<string, unknown> = { ...rec };
          delete summary.attachment;
          return [
            { type: "text", text: JSON.stringify(summary) },
            { type: "image", attachment: att },
          ];
        }
        return [{ type: "text", text: JSON.stringify(value ?? {}) }];
      },
    };

    for (const t of toolDefs) {
      const disposeTool = ctx.tools.register({
        name: t.name,
        description: t.description,
        parameters: t.parameters,
        timeoutMs: t.timeoutMs ?? 15_000,
        isConcurrencySafe: () => t.concurrencySafe === true,
        output: renderOutput,
        execute: async (rawArgs: unknown, exec?: { agent?: DshLiveAgent; toolStep?: unknown }) => {
          const replyLanguage = exec?.agent?.id && exec.toolStep ? voiceTurns.language(exec.agent.id) : undefined;
          const result = await t.execute((rawArgs ?? {}) as JsonObject, replyLanguage);
          return toLosslessJson(result);
        },
      });
      if (typeof disposeTool === "function") disposers.push(disposeTool);
    }
    log?.info(
      `Mounted ${toolDefs.length} Beni tools on preset=${cfg.presetId ?? "beni-companion"} (autoSpeak=${autoSpeakReplies})`,
    );
  }

  // 3. Real DSH 0.2.2-rc.5 scope-filtered agent lifecycle hooks
  if (typeof ctx.on === "function") {
    disposers.push(
      ctx.on("agent/created", (payload: unknown) => {
        const p = payload as { agent?: DshLiveAgent } | undefined;
        const agent = p?.agent;
        if (!agent?.id) return;
        const id = String(agent.id);
        if (handles.has(id)) return;
        refreshManifest();
        const handle = attachBeniAgentSession(host, id, cfg, {
          onSteer: (m) =>
            agent.steer?.(
              makeDshUserMessage(m, { kind: "ohmybeni-body-interrupt" }),
            ),
          onWakeTurn: (m, facts) =>
            agent.send?.(
              makeDshUserMessage(m, {
                kind: "beni-child-utterance",
                speaker: String(facts?.speaker ?? "child"),
                replyLanguage: voiceReplyLanguage(facts?.replyLanguage),
              }),
              "next-turn",
              true,
            ),
          onAppendContext: (m) =>
            agent.inject?.(
              makeDshUserMessage(m, { kind: "ohmybeni-voice-truncation" }),
            ),
        });
        handles.set(id, handle);
      }),
    );

    disposers.push(
      ctx.on("agent/disposed", (payload: unknown) => {
        const p = payload as { agent?: DshLiveAgent } | undefined;
        const id = p?.agent?.id ? String(p.agent.id) : "";
        if (!id) return;
        voiceTurns.clear(id);
        handles.get(id)?.dispose();
        handles.delete(id);
      }),
    );

    // Preset-scoped fast-stop detection & live SOUL/silent-loop sync on incoming user messages
    disposers.push(
      ctx.on("agent/inbox/inserted", (payload: unknown) => {
        refreshSoulSettings();
        const p = payload as { agent?: DshLiveAgent; message?: { source?: { kind?: string } } } | undefined;
        if (p?.agent?.id && handles.has(String(p.agent.id))) {
          host.eventBridge.setActiveSession(String(p.agent.id));
        }
        if (!p?.message || p.message.source?.kind !== "user") return;
        const text = extractUserText(p.message);
        if (text && FAST_STOP_PATTERN.test(text)) {
          void host.eventBridge
            .requestStop("dsh-chat-fast-stop", `User stop utterance: ${text}`, false)
            .catch(() => {});
        }
      }),
    );

    // Stream assistant text deltas directly to Beni's onboard speaker when `autoSpeakReplies` is enabled
    disposers.push(
      ctx.on("agent/assistant-stream", (payload: unknown) => {
        if (!autoSpeakReplies) return;
        const p = payload as {
          agent?: DshLiveAgent;
          frame?: {
            type?: string;
            turn?: number;
            chunk?: { type?: string; text?: string };
          };
          // Legacy unit-test shape compatibility
          sessionId?: string;
          delta?: string;
          done?: boolean;
          turnId?: string;
        };

        if (p?.agent?.id && p.frame) {
          const h = handles.get(String(p.agent.id));
          if (!h) return;
          const turnId = p.frame.turn === undefined ? undefined : String(p.frame.turn);
          const replyLanguage = voiceTurns.language(p.agent.id, p.frame.turn);
          if (p.frame.type === "chunk" && p.frame.chunk?.type === "text-delta" && p.frame.chunk.text) {
            void h.voiceBridge
              .onAssistantTextDelta(
                p.frame.chunk.text,
                turnId, replyLanguage,
              )
              .catch((err) => log?.warn(`voiceBridge.onAssistantTextDelta ignored: ${String(err)}`));
          } else if (p.frame.type === "end") {
            void h.voiceBridge
              .onAssistantTurnEnd(turnId, replyLanguage)
              .catch((err) => log?.warn(`voiceBridge.onAssistantTurnEnd ignored: ${String(err)}`));
          }
          return;
        }

        // Legacy unit-test event shape
        const h = p?.sessionId ? handles.get(p.sessionId) : undefined;
        if (!h) return;
        if (p.delta) {
          void h.voiceBridge
            .onAssistantTextDelta(p.delta, p.turnId)
            .catch((err) => log?.warn(`voiceBridge.onAssistantTextDelta ignored: ${String(err)}`));
        }
        if (p.done) {
          void h.voiceBridge
            .onAssistantTurnEnd()
            .catch((err) => log?.warn(`voiceBridge.onAssistantTurnEnd ignored: ${String(err)}`));
        }
      }),
    );

    // Backwards-compatible hooks for lightweight test harnesses
    disposers.push(
      ctx.on("agent/session-start", (session: unknown) => {
        const s = session as {
          id?: string;
          presetId?: string;
          steer?: (msg: string) => void;
          enqueueUserTurn?: (msg: string) => void;
          appendSystemContext?: (msg: string) => void;
        };
        if (!s?.id || handles.has(s.id)) return;
        if (cfg.presetId && s.presetId && s.presetId !== cfg.presetId) return;
        const handle = attachBeniAgentSession(host, s.id, cfg, {
          onSteer: (m) => s.steer?.(m),
          onWakeTurn: (m) => s.enqueueUserTurn?.(m),
          onAppendContext: (m) => s.appendSystemContext?.(m),
        });
        handles.set(s.id, handle);
      }),
    );

    disposers.push(
      ctx.on("agent/session-end", (sessionId: unknown) => {
        const id = String(sessionId ?? "");
        handles.get(id)?.dispose();
        handles.delete(id);
      }),
    );
  }

  return () => {
    for (const d of disposers) d();
    disposers.length = 0;
    for (const h of handles.values()) h.dispose();
    handles.clear();
  };
}

export const name = "ohmybeni-agent";
export const inject = ["beniHost", "tools", "systemPrompt"];

export function apply(
  ctx: CordisLikeContext & { beniHost?: BeniHostService },
  cfg: BeniAgentConfig = {},
): void {
  const host = (ctx.beniHost ?? ctx.get?.("beniHost")) as BeniHostService | undefined;
  if (host) {
    const dispose = mountPresetIntoContext(ctx, host, cfg);
    if (typeof ctx.effect === "function") {
      ctx.effect(() => dispose, `ohmybeni-agent:${cfg.presetId ?? "companion"}`);
    } else {
      ctx.on?.("dispose", dispose);
    }
    return;
  }

  if (typeof ctx.inject === "function") {
    ctx.inject(["beniHost"], (readyCtx) => {
      const resolved = readyCtx.get?.("beniHost") as BeniHostService | undefined;
      if (!resolved) return;
      return mountPresetIntoContext(readyCtx, resolved, cfg);
    });
  }
}
