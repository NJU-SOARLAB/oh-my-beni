export interface FmragFloor {
  floor_uid: string;
  display_floor_id: number;
  z_min: number | null;
  z_max: number | null;
  bbox_min: [number, number, number] | null;
  bbox_max: [number, number, number] | null;
}

export interface FmragRoom {
  uid: string;
  floor_uid?: string | null;
  id: number;
  room_type: string;
  classification_status?: string;
  confidence?: number | null;
  reason?: string;
  functions?: string[];
  area_m2: number;
  entity_count?: number;
  centroid: [number, number, number];
  bbox_xy?: [number, number, number, number] | null;
  polygon: Array<[number, number]>;
}

export interface FmragEntity {
  uid: string;
  cid: number;
  label: string;
  score: number;
  is_structure: boolean;
  obs: number;
  pts: number;
  dynamic_state: string;
  room_uid?: string | null;
  room_type?: string;
  floor_uid?: string | null;
  centroid: [number, number, number];
  bbox_min: [number, number, number] | null;
  bbox_max: [number, number, number] | null;
  visual: string;
  visual_model?: string;
}

export interface FmragRelation {
  subject_uid: string;
  predicate: string;
  object_uid: string;
  confidence: number;
  source?: string;
}

export interface FmragDynamicEvent {
  event_uid: string;
  entity_uid?: string | null;
  related_entity_uid?: string | null;
  event_type: string;
  previous_state?: string;
  current_state?: string;
  frame_id?: number | null;
  room_uid?: string | null;
  centroid?: [number, number, number] | null;
  inserted_at?: number | null;
}

export interface FmragSceneCounts {
  floors: number;
  rooms: number;
  entities: number;
  objects: number;
  structures: number;
  visual_states: number;
  relations: number;
  events: number;
}

export interface FmragLiveSceneState {
  db_path?: string | null;
  session_id?: string | null;
  revision?: number | null;
  floor_z: number;
  floors: FmragFloor[];
  rooms: FmragRoom[];
  entities: FmragEntity[];
  relations: FmragRelation[];
  events: FmragDynamicEvent[];
  counts: FmragSceneCounts;
}

export interface FmragReplayDataset {
  id: string;
  name: string;
  format: string;
  dir: string;
  total_frames: number;
  nominal_hz: number;
  duration_s: number;
  has_stereo: boolean;
}

export interface FmragReplayState {
  active: boolean;
  paused: boolean;
  loop: boolean;
  rate_hz: number;
  playback_mode?: "realtime" | "all_frames" | string;
  speed_x?: number;
  actual_speed_x?: number;
  done: number;
  total: number;
  t_sec: number;
  duration_s: number;
  dataset_id?: string | null;
  dir?: string | null;
  error?: string | null;
}

export interface FmragVioStatus {
  enabled?: boolean;
  initialized?: boolean;
  source?: string;
  poses_received?: number;
  pgo_loops?: number;
  pgo_active?: boolean;
  bridge_connected?: boolean;
  last_pose_age_ms?: number | null;
}

export interface FmragSurfelDelta {
  ok?: boolean;
  type?: string;
  mode?: "live" | "offline" | string;
  epoch?: number;
  start_seq?: number;
  next_seq?: number;
  total_surfels?: number;
  batch_count?: number;
  coord_scale_m?: number;
  xyz_i16_b64?: string;
  rgb_u8_b64?: string;
  inst_rgb_u8_b64?: string;
  is_struct_u8_b64?: string;
  scale_u8_b64?: string;
  frame_seq?: number;
  frame_ms?: number;
  T_wc?: number[];
  pose_base?: { x: number; y: number; z: number; yaw: number };
  K_main?: { width: number; height: number; fx: number; fy: number; cx: number; cy: number };
  trail?: Array<[number, number, number]>;
  frames_ingested?: number;
  effective_fps?: number;
  frontend_fps?: number;
  last_stereo_ms?: number;
  depth_valid_pct?: number;
  vio?: FmragVioStatus | null;
  replay?: FmragReplayState | null;
}

export interface FmragQueryTarget {
  uid: string;
  owner_type?: string;
  label: string;
  floor?: string | number | null;
  room_uid?: string | null;
  room?: string | null;
  centroid?: [number, number, number] | null;
  visual_caption?: string | null;
  score?: number | null;
  cited?: boolean;
}

export interface FmragQueryResult {
  ok?: boolean;
  pipeline?: string;
  question: string;
  answer: string;
  answer_validation?: string | null;
  answer_evidence_ids?: string[];
  grounded_targets: FmragQueryTarget[];
  evidence_count?: number;
  latency_ms?: number;
  db_path?: string;
}

export interface FmragStatusPayload {
  config: {
    agx_url: string;
    profile: string;
    vlm_lifecycle: string;
    stream_hz: number;
    include_stereo: boolean;
    sync_optimized_pose: boolean;
  };
  reachable: boolean;
  probe_rtt_ms?: number | null;
  probe_error?: string | null;
  remote_health?: {
    ok?: boolean;
    host?: string;
    device?: string;
    memory?: { total_gb: number; available_gb: number; used_gb: number };
    disk_data_avail_gb?: number;
    vlm?: { running: boolean; provider?: string; model?: string; endpoint?: string };
    clip_service?: {
      running: boolean;
      port?: number;
      model?: string;
      frontend?: string;
      edgesam_trt?: boolean;
      prompt_profile?: string | null;
      clip_verify_appliances?: boolean;
    };
    mapping_stack?: {
      running: boolean;
      mode?: string;
      profile?: string;
      output_dir?: string;
      frames_ingested?: number;
      effective_fps?: number;
      last_stereo_ms?: number;
      total_surfels?: number;
      last_frame_ms?: number | null;
      ros_connected?: boolean;
      d2slam2_running?: boolean;
      openvins_running?: boolean;
      vio?: FmragVioStatus | null;
      replay?: FmragReplayState | null;
    };
    rag_db?: {
      path?: string | null;
      exists?: boolean;
      counts?: { floors: number; rooms: number; entities: number; events: number };
    };
  } | null;
  stream: {
    streaming: boolean;
    frames_sent: number;
    frames_failed: number;
    frames_skipped_stale: number;
    frames_skipped_motion?: number;
    poses_synced_back: number;
    last_rtt_ms?: number | null;
    last_sent_ms?: number | null;
    last_sync_skew_ms?: number | null;
    last_error?: string | null;
  };
}

export const EMPTY_FMRAG_SCENE: FmragLiveSceneState = {
  db_path: null,
  session_id: null,
  revision: null,
  floor_z: -0.92,
  floors: [],
  rooms: [],
  entities: [],
  relations: [],
  events: [],
  counts: {
    floors: 0,
    rooms: 0,
    entities: 0,
    objects: 0,
    structures: 0,
    visual_states: 0,
    relations: 0,
    events: 0,
  },
};

const ROOM_PALETTE = [
  0x3b82f6, // blue
  0x10b981, // emerald
  0xf59e0b, // amber
  0xa855f7, // violet
  0x06b6d4, // cyan
  0xf43f5e, // rose
  0x84cc16, // lime
  0xec4899, // pink
];

const ROOM_COLOR_BY_TYPE: Record<string, number> = {
  office: 0x3b82f6,
  living_room: 0x10b981,
  storage_room: 0xf59e0b,
  corridor: 0x06b6d4,
  hallway: 0x06b6d4,
  kitchen: 0xf97316,
  bedroom: 0xa855f7,
  bathroom: 0x14b8a6,
  laboratory: 0x6366f1,
  dining_room: 0xec4899,
  conference_room: 0x2563eb,
  unknown: 0x64748b,
};

export function roomColorHex(roomType: string, roomIndex: number): number {
  const key = roomType.toLowerCase().trim().replace(/\s+/g, "_");
  if (ROOM_COLOR_BY_TYPE[key] !== undefined) return ROOM_COLOR_BY_TYPE[key];
  return ROOM_PALETTE[Math.abs(roomIndex) % ROOM_PALETTE.length];
}

export function entityColorHex(label: string, isStructure: boolean): number {
  const l = label.toLowerCase().trim();
  if (l === "door" || l === "double door") return 0x38bdf8;
  if (l === "window") return 0x67e8f9;
  if (isStructure || l === "wall" || l === "floor" || l === "ceiling") return 0x64748b;
  if (/(desk|table|counter|workbench|cabinet|wardrobe|shelf|bookshelf|bookcase|closet|drawer)/.test(l)) {
    return 0xf59e0b; // warm furniture amber
  }
  if (/(chair|stool|sofa|couch|bench|armchair|bed)/.test(l)) {
    return 0x34d399; // seating emerald
  }
  if (/(tv|television|monitor|screen|laptop|computer|keyboard|printer|projector|camera|robot)/.test(l)) {
    return 0x60a5fa; // electronics sky blue
  }
  if (/(lamp|light|chandelier|fan|air conditioner)/.test(l)) {
    return 0xfde047; // lighting yellow
  }
  if (/(box|cardboard|bin|trash|bucket|bag|backpack|bottle|cup|fire extinguisher)/.test(l)) {
    return 0xfb7185; // containers / props rose
  }
  if (/(plant|potted|flower|whiteboard|blackboard|mirror|picture|painting|poster)/.test(l)) {
    return 0xc084fc; // decor / fixtures violet
  }
  // Stable deterministic hue for arbitrary open-vocabulary classes
  let h = 0;
  for (let i = 0; i < l.length; i++) h = (h * 31 + l.charCodeAt(i)) >>> 0;
  const fallback = [0x38bdf8, 0xfb923c, 0x4ade80, 0xe879f9, 0x2dd4bf, 0xfbbf24];
  return fallback[h % fallback.length];
}

const ROOM_ZH: Record<string, string> = {
  office: "办公室",
  living_room: "客厅",
  storage_room: "储藏室",
  corridor: "走廊",
  hallway: "走廊",
  kitchen: "厨房",
  bedroom: "卧室",
  bathroom: "卫生间",
  dining_room: "餐厅",
  conference_room: "会议室",
  laboratory: "实验室",
  lobby: "大厅",
  unknown: "待分类房间",
};

export function formatRoomTitle(roomType: string, displayId?: number): string {
  const key = (roomType || "unknown").toLowerCase().trim().replace(/\s+/g, "_");
  const zh = ROOM_ZH[key];
  const prefix = displayId !== undefined ? `R${displayId} ` : "";
  return zh ? `${prefix}${zh} (${roomType})` : `${prefix}${roomType || "unknown"}`;
}

export function hexToCss(hex: number): string {
  return `#${hex.toString(16).padStart(6, "0")}`;
}

const ROOM_CONTOUR_PALETTE = [
  "#f05454", // coral red (matches R1 in reference)
  "#3dd598", // mint green (matches R2)
  "#4ea8de", // sky blue (matches R3)
  "#c084fc", // violet
  "#fbbf24", // amber
  "#f472b6", // rose
  "#22d3ee", // cyan
  "#a3e635", // lime
];

export function roomContourColor(roomIndex: number): string {
  return ROOM_CONTOUR_PALETTE[Math.abs(roomIndex) % ROOM_CONTOUR_PALETTE.length];
}

function hsvToRgb(h: number, s: number, v: number): [number, number, number] {
  const i = Math.floor(h * 6);
  const f = h * 6 - i;
  const p = v * (1 - s);
  const q = v * (1 - f * s);
  const t = v * (1 - (1 - f) * s);
  let r = 0;
  let g = 0;
  let b = 0;
  switch (i % 6) {
    case 0:
      r = v; g = t; b = p; break;
    case 1:
      r = q; g = v; b = p; break;
    case 2:
      r = p; g = v; b = t; break;
    case 3:
      r = p; g = q; b = v; break;
    case 4:
      r = t; g = p; b = v; break;
    default:
      r = v; g = p; b = q; break;
  }
  return [Math.round(r * 255), Math.round(g * 255), Math.round(b * 255)];
}

export function instanceVividRgb(cid: number, isStructure = false): [number, number, number] {
  if (isStructure) return [94, 103, 124];
  const hue = (Math.abs(cid) * 0.618033988749895) % 1.0;
  const sat = 0.78 + 0.16 * ((Math.abs(cid) % 3) / 2.0);
  const val = 0.88 + 0.1 * ((Math.floor(Math.abs(cid) / 3)) % 2);
  return hsvToRgb(hue, sat, val);
}

export function instanceVividCss(cid: number, isStructure = false): string {
  const [r, g, b] = instanceVividRgb(cid, isStructure);
  return `rgb(${r}, ${g}, ${b})`;
}
