//! Perceptual visual + voice change gate for the streaming sub-loop (`BENI-52`).
//!
//! Treats image and voice as first-class signals: when neither the scene nor voice/user state has
//! meaningfully changed since the last uploaded frame, uploads pause cleanly instead of burning
//! tokens on repeated `k` ticks.
//!
//! To stay robust in dynamic indoor environments (auto-exposure drift, flickering LEDs, JPEG
//! blocking, sensor grain), this never does naive pixel-by-pixel equality:
//! - Decodes only luma (`Y`) via pure-Rust `zune-jpeg` and box-averages down to a `32x24` grid.
//! - Computes a 64-bit `dHash` on a `9x8` blurred grid (immune to uniform brightness/contrast).
//! - Computes per-frame mean/std-normalized cell brightness and gradient energy on an `8x6` grid
//!   and counts **clustered** changed cells (4-connected pairs or strong single-patch spikes), so
//!   isolated flickering pixels are ignored while a waving hand or person entering triggers.
//! - Combines visual change with onboard semantic/physical cues (tracked `targets`, `odom` / yaw /
//!   gimbal / pitch / posture / obstacle distance) and voice/user activity.

use crate::video::FramePose;
use serde::Serialize;
use serde_json::Value;
use std::time::{Duration, Instant};
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

const GRID_W: usize = 32;
const GRID_H: usize = 24;
const CELLS_X: usize = 8;
const CELLS_Y: usize = 6;
const CELL_COUNT: usize = CELLS_X * CELLS_Y;
const CELL_W: usize = GRID_W / CELLS_X;
const CELL_H: usize = GRID_H / CELLS_Y;
const DHASH_W: usize = 9;
const DHASH_H: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChangeGateSensitivity {
    Low,
    #[default]
    Medium,
    High,
}

impl ChangeGateSensitivity {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "low" => Self::Low,
            "high" => Self::High,
            _ => Self::Medium,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Thresholds {
    /// Minimum normalized cell delta (`|d_mean| + 0.5 * |d_grad|`) to count as changed.
    cell_delta: f32,
    /// Single-cell strong delta that triggers even without a neighbor (e.g. distant hand wave).
    patch_spike: f32,
    /// Minimum number of clustered (4-connected) changed cells to trigger.
    min_clustered_cells: usize,
    /// Minimum 64-bit dHash Hamming distance to trigger global layout change.
    dhash_bits: u32,
    /// Minimum odometry displacement in meters.
    odom_m: f32,
    /// Minimum yaw/gimbal/pitch angular shift in degrees.
    angle_deg: f32,
    /// Minimum obstacle distance change in cm.
    obstacle_cm: i64,
    /// Minimum normalized target center shift (in 0..1000 quantized units).
    target_shift: i32,
    /// Minimum target area ratio change.
    target_area_ratio: f32,
}

impl ChangeGateSensitivity {
    fn thresholds(self) -> Thresholds {
        match self {
            Self::Low => Thresholds {
                cell_delta: 0.42,
                patch_spike: 1.45,
                min_clustered_cells: 5,
                dhash_bits: 10,
                odom_m: 0.06,
                angle_deg: 6.0,
                obstacle_cm: 12,
                target_shift: 75,
                target_area_ratio: 1.40,
            },
            Self::Medium => Thresholds {
                cell_delta: 0.30,
                patch_spike: 1.15,
                min_clustered_cells: 3,
                dhash_bits: 7,
                odom_m: 0.04,
                angle_deg: 4.0,
                obstacle_cm: 8,
                target_shift: 50,
                target_area_ratio: 1.25,
            },
            Self::High => Thresholds {
                cell_delta: 0.21,
                patch_spike: 0.85,
                min_clustered_cells: 2,
                dhash_bits: 5,
                odom_m: 0.025,
                angle_deg: 2.5,
                obstacle_cm: 5,
                target_shift: 30,
                target_area_ratio: 1.15,
            },
        }
    }
}

#[derive(Debug, Clone)]
pub struct VisualFingerprint {
    dhash: u64,
    cell_mean: [f32; CELL_COUNT],
    cell_grad: [f32; CELL_COUNT],
}

impl VisualFingerprint {
    /// Decode a JPEG to luma and extract an illumination-normalized compact fingerprint.
    /// Returns `None` if the bytes are not a valid JPEG (e.g. tiny synthetic test frames).
    pub fn from_jpeg(jpeg: &[u8]) -> Option<Self> {
        if jpeg.len() < 16 || jpeg[0] != 0xFF || jpeg[1] != 0xD8 {
            return None;
        }
        let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::Luma);
        let mut decoder = JpegDecoder::new_with_options(jpeg, opts);
        let pixels = decoder.decode().ok()?;
        let info = decoder.info()?;
        let w = info.width as usize;
        let h = info.height as usize;
        if w == 0 || h == 0 || pixels.len() < w * h {
            return None;
        }
        Some(Self::from_luma(&pixels[..w * h], w, h))
    }

    /// Build a fingerprint from a tightly packed 8-bit grayscale image.
    pub fn from_luma(luma: &[u8], width: usize, height: usize) -> Self {
        let mut grid = [0.0f32; GRID_W * GRID_H];
        for gy in 0..GRID_H {
            let y0 = gy * height / GRID_H;
            let y1 = ((gy + 1) * height / GRID_H).max(y0 + 1).min(height);
            for gx in 0..GRID_W {
                let x0 = gx * width / GRID_W;
                let x1 = ((gx + 1) * width / GRID_W).max(x0 + 1).min(width);
                let mut sum = 0u64;
                let mut count = 0u64;
                for y in y0..y1 {
                    let row = y * width;
                    for x in x0..x1 {
                        sum += luma[row + x] as u64;
                        count += 1;
                    }
                }
                grid[gy * GRID_W + gx] = if count > 0 {
                    sum as f32 / count as f32
                } else {
                    0.0
                };
            }
        }
        Self::from_grid(&grid)
    }

    fn from_grid(grid: &[f32; GRID_W * GRID_H]) -> Self {
        // 1. 64-bit dHash over a 9x8 box-averaged grid (invariant to global brightness/contrast).
        let mut dgrid = [0.0f32; DHASH_W * DHASH_H];
        for dy in 0..DHASH_H {
            let y0 = dy * GRID_H / DHASH_H;
            let y1 = ((dy + 1) * GRID_H / DHASH_H).max(y0 + 1).min(GRID_H);
            for dx in 0..DHASH_W {
                let x0 = dx * GRID_W / DHASH_W;
                let x1 = ((dx + 1) * GRID_W / DHASH_W).max(x0 + 1).min(GRID_W);
                let mut sum = 0.0f32;
                let mut n = 0.0f32;
                for y in y0..y1 {
                    for x in x0..x1 {
                        sum += grid[y * GRID_W + x];
                        n += 1.0;
                    }
                }
                dgrid[dy * DHASH_W + dx] = sum / n.max(1.0);
            }
        }
        let mut dhash = 0u64;
        let mut bit = 0u32;
        for dy in 0..DHASH_H {
            for dx in 0..(DHASH_W - 1) {
                if dgrid[dy * DHASH_W + dx] > dgrid[dy * DHASH_W + dx + 1] {
                    dhash |= 1u64 << bit;
                }
                bit += 1;
            }
        }

        // 2. Normalize frame luma `(v - mean) / std` with a floor so flat scenes don't amplify noise.
        let n = grid.len() as f32;
        let mean = grid.iter().copied().sum::<f32>() / n;
        let var = grid.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / n;
        let scale = var.sqrt().max(18.0);
        let mut norm = [0.0f32; GRID_W * GRID_H];
        for (dst, &src) in norm.iter_mut().zip(grid.iter()) {
            *dst = (src - mean) / scale;
        }

        // 3. Per-cell mean & edge gradient energy on the 8x6 grid.
        let mut cell_mean = [0.0f32; CELL_COUNT];
        let mut cell_grad = [0.0f32; CELL_COUNT];
        let cell_area = (CELL_W * CELL_H) as f32;
        for cy in 0..CELLS_Y {
            for cx in 0..CELLS_X {
                let mut msum = 0.0f32;
                let mut gsum = 0.0f32;
                for ly in 0..CELL_H {
                    let y = cy * CELL_H + ly;
                    let y_n = (y + 1).min(GRID_H - 1);
                    for lx in 0..CELL_W {
                        let x = cx * CELL_W + lx;
                        let x_n = (x + 1).min(GRID_W - 1);
                        let v = norm[y * GRID_W + x];
                        let gx = (norm[y * GRID_W + x_n] - v).abs();
                        let gy = (norm[y_n * GRID_W + x] - v).abs();
                        msum += v;
                        gsum += gx + gy;
                    }
                }
                let idx = cy * CELLS_X + cx;
                cell_mean[idx] = msum / cell_area;
                cell_grad[idx] = gsum / cell_area;
            }
        }

        Self {
            dhash,
            cell_mean,
            cell_grad,
        }
    }

    fn compare(&self, other: &Self, th: Thresholds) -> (u32, usize, f32, f32) {
        let dhash_dist = (self.dhash ^ other.dhash).count_ones();
        let mut active = [false; CELL_COUNT];
        let mut max_cell = 0.0f32;
        let mut sum_top = 0.0f32;
        for i in 0..CELL_COUNT {
            let d = (self.cell_mean[i] - other.cell_mean[i]).abs()
                + 0.30 * (self.cell_grad[i] - other.cell_grad[i]).abs();
            if d > max_cell {
                max_cell = d;
            }
            if d >= th.cell_delta {
                active[i] = true;
                sum_top += d;
            }
        }
        // Only count cells that share a 4-connected edge with another active cell so a lone
        // blinking indicator LED or minor flicker does not count as scene motion.
        let mut clustered = 0usize;
        for cy in 0..CELLS_Y {
            for cx in 0..CELLS_X {
                let idx = cy * CELLS_X + cx;
                if !active[idx] {
                    continue;
                }
                let has_neighbor = (cx > 0 && active[idx - 1])
                    || (cx + 1 < CELLS_X && active[idx + 1])
                    || (cy > 0 && active[idx - CELLS_X])
                    || (cy + 1 < CELLS_Y && active[idx + CELLS_X]);
                if has_neighbor {
                    clustered += 1;
                }
            }
        }
        let dhash_ratio = dhash_dist as f32 / th.dhash_bits.max(1) as f32;
        let cell_ratio = clustered as f32 / th.min_clustered_cells.max(1) as f32;
        let patch_ratio = max_cell / th.patch_spike.max(0.05);
        let energy_hint = (sum_top / (th.cell_delta * 6.0).max(0.1)).min(1.0) * 0.6;
        let score = dhash_ratio.max(cell_ratio).max(patch_ratio).max(energy_hint).clamp(0.0, 2.0) / 2.0;
        (dhash_dist, clustered, max_cell, (score * 100.0).round() / 100.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetSig {
    pub id: i64,
    pub cx: i32,
    pub cy: i32,
    pub area: i32,
}

/// Extract compact quantized signatures from `device/status/tracking/target_info`.
pub fn extract_target_sigs(telem: &Value) -> Vec<TargetSig> {
    let Some(arr) = telem.get("targets").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len().min(8));
    for (idx, item) in arr.iter().take(8).enumerate() {
        let Some(obj) = item.as_object() else { continue };
        let id = obj
            .get("id")
            .or_else(|| obj.get("track_id"))
            .or_else(|| obj.get("target_id"))
            .and_then(Value::as_i64)
            .unwrap_or(idx as i64);
        let f = |k: &str| obj.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        let x = f("x").max(f("left"));
        let y = f("y").max(f("top"));
        let w = f("w").max(f("width")).max((f("right") - x).max(0.0));
        let h = f("h").max(f("height")).max((f("bottom") - y).max(0.0));
        let (cx_raw, cy_raw) = if obj.contains_key("cx") || obj.contains_key("center_x") {
            (f("cx").max(f("center_x")), f("cy").max(f("center_y")))
        } else {
            (x + w * 0.5, y + h * 0.5)
        };
        // Handle both normalized (0..1) and pixel/1000 coordinates gracefully.
        let scale = if cx_raw.abs() <= 1.5 && cy_raw.abs() <= 1.5 && w <= 1.5 && h <= 1.5 {
            1000.0
        } else {
            1.0
        };
        out.push(TargetSig {
            id,
            cx: (cx_raw * scale).round() as i32,
            cy: (cy_raw * scale).round() as i32,
            area: ((w * scale) * (h * scale)).round().max(1.0) as i32,
        });
    }
    out.sort_by_key(|t| t.id);
    out
}

#[derive(Debug, Clone, Default)]
pub struct SceneSignals {
    pub pose: Option<FramePose>,
    pub obstacle_cm: Option<u64>,
    pub is_locked: u64,
    pub targets: Vec<TargetSig>,
    pub voice_seq: u64,
    pub user_speaking: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct GateParams {
    pub enabled: bool,
    pub sensitivity: ChangeGateSensitivity,
    pub heartbeat_ms: u64,
}

#[derive(Debug, Clone)]
pub struct GateDecision {
    pub allow: bool,
    pub reason: String,
    pub visual_score: f32,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ChangeGateSnapshot {
    pub enabled: bool,
    pub paused: bool,
    pub sensitivity: String,
    pub heartbeat_ms: u64,
    pub skipped_unchanged: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visual_score: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_upload_ago_ms: Option<u64>,
}

struct Anchor {
    uploaded_at: Instant,
    fingerprint: Option<VisualFingerprint>,
    signals: SceneSignals,
}

#[derive(Default)]
pub struct ChangeGate {
    anchor: Option<Anchor>,
    last_visual_score: Option<f32>,
    paused: bool,
    last_reason: Option<String>,
}

fn angle_diff_deg(a: f32, b: f32) -> f32 {
    let mut d = (a - b) % 360.0;
    if d > 180.0 {
        d -= 360.0;
    } else if d < -180.0 {
        d += 360.0;
    }
    d.abs()
}

fn targets_changed(prev: &[TargetSig], cur: &[TargetSig], th: Thresholds) -> bool {
    if prev.len() != cur.len() {
        return true;
    }
    for (a, b) in prev.iter().zip(cur.iter()) {
        if a.id != b.id {
            return true;
        }
        if (a.cx - b.cx).abs() >= th.target_shift || (a.cy - b.cy).abs() >= th.target_shift {
            return true;
        }
        let lo = a.area.min(b.area).max(1) as f32;
        let hi = a.area.max(b.area).max(1) as f32;
        if hi / lo >= th.target_area_ratio {
            return true;
        }
    }
    false
}

fn pose_changed(prev: &SceneSignals, cur: &SceneSignals, th: Thresholds) -> bool {
    if prev.is_locked != cur.is_locked {
        return true;
    }
    if let (Some(a), Some(b)) = (prev.obstacle_cm, cur.obstacle_cm) {
        if a > 0 && b > 0 && (a as i64 - b as i64).abs() >= th.obstacle_cm {
            return true;
        }
    } else if prev.obstacle_cm.is_some_and(|v| v > 0) != cur.obstacle_cm.is_some_and(|v| v > 0) {
        return true;
    }
    if let (Some(a), Some(b)) = (prev.pose, cur.pose) {
        let dist = ((a.x_m - b.x_m).powi(2) + (a.y_m - b.y_m).powi(2)).sqrt();
        if dist >= th.odom_m {
            return true;
        }
        if angle_diff_deg(a.yaw_deg, b.yaw_deg) >= th.angle_deg
            || angle_diff_deg(a.gimbal_deg, b.gimbal_deg) >= th.angle_deg
            || angle_diff_deg(a.pitch_deg, b.pitch_deg) >= th.angle_deg
        {
            return true;
        }
    }
    false
}

impl ChangeGate {
    /// Reset the anchor (e.g. when switching goal or clearing history).
    pub fn reset(&mut self) {
        self.anchor = None;
        self.paused = false;
        self.last_reason = None;
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn evaluate_and_record(
        &mut self,
        now: Instant,
        params: GateParams,
        jpeg: Option<&[u8]>,
        signals: SceneSignals,
        has_pending: bool,
        is_once: bool,
        motion_lease_active: bool,
    ) -> GateDecision {
        let fp = jpeg.and_then(VisualFingerprint::from_jpeg);
        self.evaluate_with_fp(now, params, fp, signals, has_pending, is_once, motion_lease_active)
    }

    pub fn evaluate_with_fp(
        &mut self,
        now: Instant,
        params: GateParams,
        fp: Option<VisualFingerprint>,
        signals: SceneSignals,
        has_pending: bool,
        is_once: bool,
        motion_lease_active: bool,
    ) -> GateDecision {
        let th = params.sensitivity.thresholds();
        let mut visual_score = 0.0f32;

        let forced_reason: Option<String> = if !params.enabled {
            Some("gate_off".into())
        } else if has_pending {
            Some("pending_user".into())
        } else if is_once {
            Some("once".into())
        } else if signals.user_speaking {
            Some("voice_active".into())
        } else if motion_lease_active {
            Some("motion_lease".into())
        } else if self.anchor.is_none() {
            Some("first_frame".into())
        } else {
            None
        };

        let decision = if let Some(reason) = forced_reason {
            if let (Some(anchor), Some(cur_fp)) = (&self.anchor, &fp) {
                if let Some(ref prev_fp) = anchor.fingerprint {
                    visual_score = prev_fp.compare(cur_fp, th).3;
                }
            }
            GateDecision {
                allow: true,
                reason,
                visual_score,
            }
        } else {
            let anchor = self.anchor.as_ref().unwrap();
            if signals.voice_seq != anchor.signals.voice_seq {
                GateDecision {
                    allow: true,
                    reason: "voice".into(),
                    visual_score,
                }
            } else if params.heartbeat_ms > 0
                && now.saturating_duration_since(anchor.uploaded_at)
                    >= Duration::from_millis(params.heartbeat_ms)
            {
                GateDecision {
                    allow: true,
                    reason: "heartbeat".into(),
                    visual_score,
                }
            } else if targets_changed(&anchor.signals.targets, &signals.targets, th) {
                GateDecision {
                    allow: true,
                    reason: "target".into(),
                    visual_score,
                }
            } else if pose_changed(&anchor.signals, &signals, th) {
                GateDecision {
                    allow: true,
                    reason: "pose".into(),
                    visual_score,
                }
            } else {
                match (&anchor.fingerprint, &fp) {
                    (Some(prev_fp), Some(cur_fp)) => {
                        let (dhash_dist, clustered, max_cell, score) = prev_fp.compare(cur_fp, th);
                        visual_score = score;
                        if dhash_dist >= th.dhash_bits {
                            GateDecision {
                                allow: true,
                                reason: format!("dhash:{dhash_dist}"),
                                visual_score,
                            }
                        } else if clustered >= th.min_clustered_cells {
                            GateDecision {
                                allow: true,
                                reason: format!("scene:{clustered}cells"),
                                visual_score,
                            }
                        } else if max_cell >= th.patch_spike {
                            GateDecision {
                                allow: true,
                                reason: "scene_patch".into(),
                                visual_score,
                            }
                        } else {
                            GateDecision {
                                allow: false,
                                reason: "unchanged".into(),
                                visual_score,
                            }
                        }
                    }
                    // Tiny/unparseable frames (e.g. offline synthetic test bytes): never drop silently.
                    _ => GateDecision {
                        allow: true,
                        reason: "decode_bypass".into(),
                        visual_score,
                    },
                }
            }
        };

        self.last_visual_score = Some(decision.visual_score);
        self.last_reason = Some(decision.reason.clone());
        if decision.allow {
            self.paused = false;
            self.anchor = Some(Anchor {
                uploaded_at: now,
                fingerprint: fp,
                signals,
            });
        } else {
            self.paused = true;
        }
        decision
    }

    pub fn snapshot(
        &self,
        now: Instant,
        params: GateParams,
        skipped_unchanged: u64,
    ) -> ChangeGateSnapshot {
        ChangeGateSnapshot {
            enabled: params.enabled,
            paused: params.enabled && self.paused,
            sensitivity: params.sensitivity.as_str().to_string(),
            heartbeat_ms: params.heartbeat_ms,
            skipped_unchanged,
            last_reason: self.last_reason.clone(),
            visual_score: self.last_visual_score,
            last_upload_ago_ms: self
                .anchor
                .as_ref()
                .map(|a| now.saturating_duration_since(a.uploaded_at).as_millis() as u64),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_room(w: usize, h: usize, gain: f32, bias: f32) -> Vec<u8> {
        let mut out = vec![0u8; w * h];
        for y in 0..h {
            for x in 0..w {
                // Soft structured background (wall + floor + vertical door frame).
                let base = if y > (h * 2) / 3 {
                    95.0
                } else if x > w / 4 && x < w / 3 {
                    60.0
                } else {
                    145.0
                };
                out[y * w + x] = (base * gain + bias).clamp(0.0, 255.0) as u8;
            }
        }
        out
    }

    fn params(sens: ChangeGateSensitivity) -> GateParams {
        GateParams {
            enabled: true,
            sensitivity: sens,
            heartbeat_ms: 20_000,
        }
    }

    #[test]
    fn skips_identical_and_exposure_shifted_and_single_pixel_noise() {
        let mut gate = ChangeGate::default();
        let t0 = Instant::now();
        let p = params(ChangeGateSensitivity::Medium);
        let base = make_room(64, 48, 1.0, 0.0);
        let d0 = gate.evaluate_with_fp(
            t0,
            p,
            Some(VisualFingerprint::from_luma(&base, 64, 48)),
            SceneSignals::default(),
            false,
            false,
            false,
        );
        assert!(d0.allow && d0.reason == "first_frame");

        // Exact same scene -> pause.
        let d1 = gate.evaluate_with_fp(
            t0 + Duration::from_secs(2),
            p,
            Some(VisualFingerprint::from_luma(&base, 64, 48)),
            SceneSignals::default(),
            false,
            false,
            false,
        );
        assert!(!d1.allow && d1.reason == "unchanged", "{d1:?}");
        assert!(gate.is_paused());

        // Uniform exposure/brightness shift (+35 luma, 1.2x gain) -> still paused.
        let bright = make_room(64, 48, 1.15, 25.0);
        let d2 = gate.evaluate_with_fp(
            t0 + Duration::from_secs(4),
            p,
            Some(VisualFingerprint::from_luma(&bright, 64, 48)),
            SceneSignals::default(),
            false,
            false,
            false,
        );
        assert!(!d2.allow && d2.reason == "unchanged", "{d2:?}");

        // Tiny isolated LED flicker (2x2 pixels in one corner) -> still paused.
        let mut flicker = base.clone();
        for y in 2..4 {
            for x in 2..4 {
                flicker[y * 64 + x] = 255;
            }
        }
        let d3 = gate.evaluate_with_fp(
            t0 + Duration::from_secs(6),
            p,
            Some(VisualFingerprint::from_luma(&flicker, 64, 48)),
            SceneSignals::default(),
            false,
            false,
            false,
        );
        assert!(!d3.allow && d3.reason == "unchanged", "{d3:?}");
    }

    #[test]
    fn allows_person_entering_voice_activity_pose_and_heartbeat() {
        let mut gate = ChangeGate::default();
        let t0 = Instant::now();
        let p = params(ChangeGateSensitivity::Medium);
        let base = make_room(64, 48, 1.0, 0.0);
        let fp_base = VisualFingerprint::from_luma(&base, 64, 48);
        gate.evaluate_with_fp(t0, p, Some(fp_base.clone()), SceneSignals::default(), false, false, false);

        // A dark figure walks into the right side of the room (16x28 block).
        let mut person = base.clone();
        for y in 12..40 {
            for x in 42..58 {
                person[y * 64 + x] = 25;
            }
        }
        let fp_person = VisualFingerprint::from_luma(&person, 64, 48);
        let d_scene = gate.evaluate_with_fp(
            t0 + Duration::from_secs(2),
            p,
            Some(fp_person.clone()),
            SceneSignals::default(),
            false,
            false,
            false,
        );
        assert!(d_scene.allow && d_scene.reason != "unchanged", "{d_scene:?}");

        // Voice event sequence increments while image is unchanged -> allow immediately.
        let mut sig_voice = SceneSignals::default();
        sig_voice.voice_seq = 1;
        let d_voice = gate.evaluate_with_fp(
            t0 + Duration::from_secs(3),
            p,
            Some(fp_person.clone()),
            sig_voice.clone(),
            false,
            false,
            false,
        );
        assert!(d_voice.allow && d_voice.reason == "voice", "{d_voice:?}");

        // Robot turns 10 degrees -> allow.
        let mut sig_pose = sig_voice.clone();
        sig_pose.pose = Some(FramePose { yaw_deg: 0.0, ..Default::default() });
        gate.evaluate_with_fp(t0 + Duration::from_secs(4), p, Some(fp_person.clone()), sig_pose.clone(), false, false, true);
        sig_pose.pose = Some(FramePose { yaw_deg: 10.0, ..Default::default() });
        let d_pose = gate.evaluate_with_fp(
            t0 + Duration::from_secs(5),
            p,
            Some(fp_person.clone()),
            sig_pose.clone(),
            false,
            false,
            false,
        );
        assert!(d_pose.allow && d_pose.reason == "pose", "{d_pose:?}");

        // Heartbeat expires after 20s of complete stillness -> allow.
        let d_hb = gate.evaluate_with_fp(
            t0 + Duration::from_secs(26),
            p,
            Some(fp_person),
            sig_pose,
            false,
            false,
            false,
        );
        assert!(d_hb.allow && d_hb.reason == "heartbeat", "{d_hb:?}");
    }

    #[test]
    fn target_shift_and_gate_off_always_allow() {
        let mut gate = ChangeGate::default();
        let t0 = Instant::now();
        let p = params(ChangeGateSensitivity::Medium);
        let fp = VisualFingerprint::from_luma(&make_room(64, 48, 1.0, 0.0), 64, 48);
        let mut sig = SceneSignals {
            targets: vec![TargetSig { id: 1, cx: 400, cy: 500, area: 12000 }],
            ..Default::default()
        };
        gate.evaluate_with_fp(t0, p, Some(fp.clone()), sig.clone(), false, false, false);
        sig.targets[0].cx = 480;
        let d_t = gate.evaluate_with_fp(t0 + Duration::from_secs(1), p, Some(fp.clone()), sig.clone(), false, false, false);
        assert!(d_t.allow && d_t.reason == "target", "{d_t:?}");

        let off = GateParams { enabled: false, ..p };
        let d_off = gate.evaluate_with_fp(t0 + Duration::from_secs(2), off, Some(fp), sig, false, false, false);
        assert!(d_off.allow && d_off.reason == "gate_off", "{d_off:?}");
    }
}
