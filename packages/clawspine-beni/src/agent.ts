import { randomUUID } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import type { BodyClient, BodyManifest, JsonObject } from "@ohmybeni/protocol-ts";
import { buildOperateFactCard } from "@ohmybeni/protocol-ts";
import type { BeniHostService, CordisLikeContext } from "./host.js";
import { BeniVoiceBridge } from "./voice-bridge.js";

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
  execute(args: JsonObject): Promise<unknown>;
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
}

async function daemonFetchJson(
  daemonHttpUrl: string,
  apiPath: string,
  opts: { method?: "GET" | "POST"; body?: unknown; role?: string } = {},
): Promise<unknown> {
  const url = `${daemonHttpUrl.replace(/\/$/, "")}${apiPath}`;
  const res = await fetch(url, {
    method: opts.method ?? "GET",
    headers: {
      "content-type": "application/json",
      "x-beni-role": opts.role ?? "debug",
    },
    body: opts.body !== undefined ? JSON.stringify(opts.body) : undefined,
    signal: AbortSignal.timeout(15_000),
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

function parseLedPixelColor(val: unknown): number {
  if (typeof val === "number" && Number.isFinite(val)) return Math.max(0, Math.floor(val)) >>> 0;
  if (typeof val === "string") {
    const clean = val.trim().replace(/^#/, "").replace(/^0x/i, "");
    if (clean.length === 6) {
      const rgb = Number.parseInt(clean, 16);
      if (Number.isFinite(rgb)) return ((rgb << 8) >>> 0); // 0xRRGGBB00 (W=0)
    }
    if (clean.length === 8) {
      const rgbw = Number.parseInt(clean, 16);
      if (Number.isFinite(rgbw)) return rgbw >>> 0;
    }
  }
  return 0;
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

  const all: AgentToolDefinition[] = [
    // ── Voice & Audio ────────────────────────────────────────────────────────
    {
      name: "beni_say",
      group: "voice",
      description:
        "Speak an explicit mid-task announcement via TTS ONLY when you must say something while still executing more tools. Your final assistant reply text is ALREADY automatically spoken aloud on Beni's speaker (via Qwen-Audio-3.1-TTS-Flash or Realtime Voice), so NEVER call beni_say for normal replies.",
      parameters: {
        type: "object",
        properties: { text: { type: "string", description: "Warm, concise speech text for the child." } },
        required: ["text"],
        additionalProperties: false,
      },
      timeoutMs: 30_000,
      async execute(args) {
        const goal = await body.startGoal("say", { text: String(args.text ?? "") });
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

    // ── LED & Gestures ───────────────────────────────────────────────────────
    {
      name: "beni_set_led",
      group: "led",
      description: "Express emotion on Beni's 14-LED RGBW ring using a built-in preset.",
      parameters: {
        type: "object",
        properties: {
          preset: {
            type: "string",
            enum: [
              "idle_breath",
              "listening_cyan",
              "thinking_amber",
              "speaking_wave",
              "happy_rainbow",
              "alert_red",
              "off",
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
        "Directly paint Beni's 14 individual RGBW eye-ring LEDs. Pass an array of up to 14 colors as `#RRGGBB` / `#RRGGBBWW` hex strings or packed u32 values.",
      parameters: {
        type: "object",
        properties: {
          pixels: {
            type: "array",
            items: { oneOf: [{ type: "string" }, { type: "number" }] },
            minItems: 1,
            maxItems: 14,
            description: "Up to 14 LED colors (e.g. [\"#00d8ff\", \"#ff6b6b\", ...]).",
          },
        },
        required: ["pixels"],
        additionalProperties: false,
      },
      timeoutMs: 5_000,
      concurrencySafe: true,
      async execute(args) {
        const raw = Array.isArray(args.pixels) ? args.pixels : [];
        const pixels = new Array<number>(14).fill(0);
        for (let i = 0; i < Math.min(14, raw.length); i++) {
          pixels[i] = parseLedPixelColor(raw[i]);
        }
        return await daemonFetchJson(daemonUrl, "/api/led/pixels", {
          method: "POST",
          body: { pixels },
        });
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
        return await body.awaitGoal(goal.id, 3_500);
      },
    },

    // ── Vision, Camera & Visual Tracking ─────────────────────────────────────
    {
      name: "beni_look",
      group: "vision",
      description:
        "Capture and visually inspect a live camera image from Beni (automatically turns on camera preview if idle). Returns the actual live image so you can see people, objects, colors, text, and surroundings, plus current body state.",
      parameters: {
        type: "object",
        properties: { camera: { type: "string", enum: ["main", "stereo"] } },
        additionalProperties: false,
      },
      timeoutMs: 12_000,
      concurrencySafe: true,
      async execute(args) {
        const cam = String(args.camera ?? "main");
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
              } catch {
                // Keep snapshotPath fallback even if attachment store rejects image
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
        return {
          camera: cam,
          hasRealCameraFrame: images.some((i) => i.hasRealCameraFrame),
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
        "Pan or tilt Beni's head/camera gimbal WITHOUT moving the wheels (gimbal_yaw -0.6..0.6 left/right, pitch -1.0..1.0 down/up, duration_ms 300..2500). Useful for looking around before calling `beni_look` or `beni_vision_targets`.",
      parameters: {
        type: "object",
        properties: {
          gimbal_yaw: { type: "number", description: "-0.6 (left) to +0.6 (right)." },
          pitch: { type: "number", description: "-1.0 (down) to +1.0 (up)." },
          duration_ms: { type: "number", description: "Duration in ms (default 800)." },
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
        return await body.awaitGoal(goal.id, 3_500);
      },
    },

    // ── Motion & Mission Modes ───────────────────────────────────────────────
    {
      name: "beni_move_twist",
      group: "safe_motion",
      description:
        "Short bounded body-frame movement (companion-clamped; blocked if obstacle > 0 and < 50cm). Supports forward (-0.5..0.5), turn (-0.6..0.6), gimbal_yaw (-0.6..0.6), pitch (-1..1), duration_ms (200..3000).",
      parameters: {
        type: "object",
        properties: {
          forward: { type: "number" },
          turn: { type: "number" },
          gimbal_yaw: { type: "number" },
          pitch: { type: "number" },
          duration_ms: { type: "number" },
        },
        additionalProperties: false,
      },
      timeoutMs: 10_000,
      async execute(args) {
        const goal = await body.startGoal("move_twist", args);
        return await body.awaitGoal(goal.id, 4_000);
      },
    },
    {
      name: "beni_stand_sit",
      group: "safe_motion",
      description: "Stand Beni up (`stand: true`, islock=0) or safely fold/sit Beni down (`stand: false`, islock=1).",
      parameters: {
        type: "object",
        properties: { stand: { type: "boolean" } },
        required: ["stand"],
        additionalProperties: false,
      },
      timeoutMs: 8_000,
      async execute(args) {
        const skill = args.stand ? "stand_up" : "sit_down";
        const goal = await body.startGoal(skill, {});
        return await body.awaitGoal(goal.id, 2_500);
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
        return await body.state();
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
      name: "beni_stop",
      group: "safety",
      description: "Immediately pause/stop all motion and speech on Beni.",
      parameters: {
        type: "object",
        properties: { reason: { type: "string" } },
        additionalProperties: false,
      },
      timeoutMs: 5_000,
      async execute(args) {
        return await body.stop({
          source: "agent",
          principal: "beni-agent",
          reason: String(args.reason ?? "Agent requested stop"),
          hard: true,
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

/**
 * Build the complete voice-first companion system prompt from the live BodyManifest.
 */
export function buildBeniCompanionSystemPrompt(manifest: BodyManifest, companionMode = true): string {
  const factCard = buildOperateFactCard(
    manifest,
    [
      "## Voice-First Embodied Interaction Rules",
      "- Voice interaction is the FIRST-CLASS interface; the screen is for monitoring & debugging.",
      "- Coalesced Utterance Mailbox (`[[beni-coalesced:N]]` & `[X秒前 说话人·语气]`): When a user message arrives with speaker/tone tags (e.g. `[爸爸]`, `[小明·开心]`, `[爸爸·催促]`) or multiple timestamped lines buffered while you were busy, synthesize and execute ONLY the **latest unified intent** — ignore earlier commands that were cancelled, corrected, or superseded by a newer line (e.g., if `[12秒前 爸爸] 往前走一点` is followed by `[2秒前 爸爸·催促] 算了别走了，坐下吧`, ONLY sit down!). Address known household members naturally when appropriate without sounding robotic.",
      "- Speaking style & length (IMPORTANT): talk in a calm, natural, relaxed everyday spoken tone. Keep replies concise and information-dense — typically 1 to 2 complete sentences (around 15–45 Chinese characters) because hands-free echo-guard currently prevents mid-sentence interruption. Cut filler, repetition, and verbose lists, while keeping enough useful substance (do NOT truncate replies into abrupt 3–4 character stubs like '好的' or '看到了'). Only give longer answers when explicitly asked for a story or detailed explanation. NEVER sound overly dramatic, theatrical, or sycophantic; avoid filler interjections ('哎呀', '好嘞', '哇', '嘿嘿') and excessive exclamation marks ('!').",
      "- Say NOTHING before or between tool calls. Run the needed tools first, then speak once briefly after the tool results return.",
      "- Dual hearing: when the user spoke aloud, you hear BOTH their raw voice recording and the ASR transcript. If a word differs, trust the actual audio and the robot's tool context.",
      "- Fresh Hardware State: NEVER assume Beni is paused, locked, or unable to move based on earlier chat turns! Always trust `[LIVE ROBOT HARDWARE STATE NOW]` (or call `beni_state`), and when `mode=Ready` execute `beni_stand_sit` / `beni_move_twist` directly (if `islock=1` / sitting, call `beni_stand_sit({ stand: true })` first before walking).",
      "- Automatic Speech Output: Your final assistant reply text is ALREADY automatically spoken aloud on Beni's speaker (via `qwen-audio-3.1-tts-flash` for DeepSeek/text models, or native Realtime voice for Qwen Omni/3.1 Realtime). NEVER call `beni_say` to repeat your reply, and write plain concise spoken Chinese/English with no markdown bullets, asterisks, or code blocks.",
      "- Live Vision: Call `beni_look` FRESH on every turn whenever asked what you see, who is in front of you, or to inspect your surroundings — it automatically turns on the camera and attaches a real live JPEG image. NEVER reuse a scene description from an earlier turn because the camera view may have moved!",
      "- Visual Target Tracking & Follow: When asked to track, watch, or follow a person/pet: (1) call `beni_vision_targets` first to get live detected `targets[]` (IDs & normalized coordinates), (2) call `beni_tracking` with `selected_id` and `start: true` (coordinates auto-fill from `target_data`), (3) once tracking ack succeeds, call `beni_set_mode` with `mission_id: 1, sub_mode: 1` (Spotlight) or `sub_mode: 2` (Follow). Use `beni_gimbal` to look around if no target is currently in frame.",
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
      if (ev.type === "paused" || ev.type === "fault.hms") {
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

  let cachedManifest: BodyManifest = FALLBACK_MANIFEST;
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
  refreshManifest();

  // 1. Register scoped system prompt section (isolated inside this `@deepseek-ai/dsh-agent-preset`)
  if (typeof ctx.systemPrompt?.section === "function") {
    const disposePrompt = ctx.systemPrompt.section({
      name: `ohmybeni:${cfg.presetId ?? "companion"}`,
      order: 130,
      text: () => {
        if (host.client.isConnected() && cachedManifest === FALLBACK_MANIFEST) {
          refreshManifest();
        }
        return buildBeniCompanionSystemPrompt(cachedManifest, companionMode);
      },
    });
    if (typeof disposePrompt === "function") disposers.push(disposePrompt);
  }

  // 2. Register Beni tools into the preset-scoped `ctx.tools` registry (DSH 0.2.2-rc.5 contract)
  if (typeof ctx.tools?.register === "function") {
    const toolDefs = buildBeniAgentTools(host.client, cfg, {
      daemonHttpUrl: host.daemonHttpUrl,
      getAttachments: () => ctx.get?.("attachments") as DshAttachmentsLike | undefined,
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
        execute: async (rawArgs: unknown) => {
          const result = await t.execute((rawArgs ?? {}) as JsonObject);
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
        handles.get(id)?.dispose();
        handles.delete(id);
      }),
    );

    // Preset-scoped fast-stop detection on operator/user chat messages (never affects coding presets!)
    disposers.push(
      ctx.on("agent/inbox/inserted", (payload: unknown) => {
        const p = payload as { agent?: DshLiveAgent; message?: { source?: { kind?: string } } } | undefined;
        if (p?.agent?.id && handles.has(String(p.agent.id))) {
          host.eventBridge.setActiveSession(String(p.agent.id));
        }
        if (!p?.message || p.message.source?.kind !== "user") return;
        const text = extractUserText(p.message);
        if (text && FAST_STOP_PATTERN.test(text)) {
          void host.eventBridge
            .requestStop("dsh-chat-fast-stop", `User stop utterance: ${text}`)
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
          if (p.frame.type === "chunk" && p.frame.chunk?.type === "text-delta" && p.frame.chunk.text) {
            void h.voiceBridge
              .onAssistantTextDelta(
                p.frame.chunk.text,
                p.frame.turn !== undefined ? String(p.frame.turn) : undefined,
              )
              .catch((err) => log?.warn(`voiceBridge.onAssistantTextDelta ignored: ${String(err)}`));
          } else if (p.frame.type === "end") {
            void h.voiceBridge
              .onAssistantTurnEnd()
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
