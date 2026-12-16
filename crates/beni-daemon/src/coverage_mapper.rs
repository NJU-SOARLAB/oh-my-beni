//! Real-time Spatial Coverage, 3D Stereo Voxel Mapping & Frame Quality Analyzer.
//!
//! Designed for Windows (and cross-platform) live data-collection workflows across both
//! indoor (room/lab) and outdoor (campus/plaza) scenes. Runs asynchronously off the
//! critical recording path so lossless H.265 / sensor capture is never blocked:
//!
//! 1. **Frame quality gating** (`zune-jpeg` pure-Rust decode):
//!    - Resolution-normalized Laplacian sharpness score (detects motion blur / fast turns)
//!    - Over-exposure & under-exposure ratios (crucial for outdoor sunlight / backlighting)
//!    - Visual novelty via 16x12 normalized thumbnail signature (detects redundant loitering)
//!    - Kinematic trust check from ESKF (`slip_detected`, high angular velocity)
//! 2. **Multi-view spatial coverage hash map** (unbounded sparse 2D grid + 3D surface voxels):
//!    - Tracks an 8-sector azimuth bitmask (`dir_mask`, 45 deg each) per cell/voxel so we
//!      distinguish *unexplored*, *under-observed (1-2 angles)*, *well-modeled (>=3 angles)*,
//!      and *over-sampled/redundant* areas.
//!    - Automatically detects boundary blind-spots / under-observed frontier clusters and
//!      guides the operator where to drive next.
//! 3. **Real-time stereo fisheye depth back-projection**:
//!    - Loads `stereo_calib.yaml` (or falls back to the calibrated Mondo Beni fisheye pair)
//!      and precomputes a fast 200x150 rectification LUT.
//!    - Runs 5x5 texture-filtered SAD + L-R consistency + subpixel disparity in pure Rust
//!      (~3-6 ms/frame) to project real 3D surfaces into the sparse voxel map and truncate 2D
//!      coverage rays accurately at walls/obstacles (never marking behind walls).
//! 4. **Lossless capture enrichment & multi-session continuation**:
//!    - Exports `coverage_report.json` and `keyframes_recommended.jsonl` alongside lossless
//!      `.h265` / `sensors.jsonl` when a SLAM recording stops.
//!    - Supports loading previous recordings back into the live map for multi-pass gap filling.

use anyhow::{anyhow, Context, Result};
use beni_protocol::OdomEstimate;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::f64::consts::{PI, TAU};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use tracing::{info, warn};

const RECT_W: usize = 200;
const RECT_H: usize = 150;
const STEREO_MAX_DISP: usize = 18;
const MAX_2D_CELLS: usize = 80_000;
const MAX_3D_VOXELS: usize = 180_000;
const MAX_STORED_KEYFRAMES: usize = 2_400;
const MAX_EVAL_LOG: usize = 20_000;

/// Scene preset controlling spatial granularity, depth ranges, and novelty thresholds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SceneProfile {
    Indoor,
    Outdoor,
}

impl Default for SceneProfile {
    fn default() -> Self {
        Self::Indoor
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MappingConfig {
    pub profile: SceneProfile,
    /// 2D coverage cell edge length (meters).
    pub cell_size_m: f32,
    /// 3D surface voxel edge length (meters).
    pub voxel_size_m: f32,
    /// Maximum frustum ray reach for 2D multi-view coverage (meters).
    pub max_frustum_range_m: f32,
    /// Maximum reliable stereo triangulation depth (meters).
    pub stereo_max_depth_m: f32,
    /// Minimum translation (m) to promote a new keyframe without rotation change.
    pub keyframe_trans_m: f32,
    /// Minimum heading/gimbal rotation (deg) to promote a new keyframe in place.
    pub keyframe_rot_deg: f32,
    /// Minimum distinct 45-deg azimuth sectors to mark a region as "modeled".
    pub modeled_min_sectors: u8,
    /// Minimum quality observations to mark a region as "modeled".
    pub modeled_min_views: u16,
    /// Redundant hits threshold before flagging a cell as over-captured.
    pub redundant_hits_threshold: u16,
    /// Enable real-time stereo disparity 3D voxel reconstruction.
    pub enable_stereo_depth: bool,
    /// If true, only accumulate coverage while a SLAM recording is active.
    pub record_only: bool,
    /// Optional circular geofence radius in meters (`0.0` = disabled) to keep autonomous scanning
    /// strictly inside the target area.
    #[serde(default)]
    pub geofence_radius_m: f32,
    /// Geofence center X in world odometry coordinates (meters).
    #[serde(default)]
    pub geofence_origin_x: f32,
    /// Geofence center Y in world odometry coordinates (meters).
    #[serde(default)]
    pub geofence_origin_y: f32,
}

impl MappingConfig {
    pub fn for_profile(profile: SceneProfile) -> Self {
        match profile {
            SceneProfile::Indoor => Self {
                profile: SceneProfile::Indoor,
                cell_size_m: 0.25,
                voxel_size_m: 0.06,
                max_frustum_range_m: 4.0,
                stereo_max_depth_m: 3.8,
                keyframe_trans_m: 0.25,
                keyframe_rot_deg: 12.0,
                modeled_min_sectors: 3,
                modeled_min_views: 3,
                redundant_hits_threshold: 20,
                enable_stereo_depth: true,
                record_only: false,
                geofence_radius_m: 0.0,
                geofence_origin_x: 0.0,
                geofence_origin_y: 0.0,
            },
            SceneProfile::Outdoor => Self {
                profile: SceneProfile::Outdoor,
                cell_size_m: 0.60,
                voxel_size_m: 0.20,
                max_frustum_range_m: 10.0,
                stereo_max_depth_m: 5.0,
                keyframe_trans_m: 0.65,
                keyframe_rot_deg: 14.0,
                modeled_min_sectors: 3,
                modeled_min_views: 3,
                redundant_hits_threshold: 24,
                enable_stereo_depth: true,
                record_only: false,
                geofence_radius_m: 0.0,
                geofence_origin_x: 0.0,
                geofence_origin_y: 0.0,
            },
        }
    }
}

impl Default for MappingConfig {
    fn default() -> Self {
        Self::for_profile(SceneProfile::Indoor)
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MappingConfigPatch {
    pub profile: Option<SceneProfile>,
    pub cell_size_m: Option<f32>,
    pub voxel_size_m: Option<f32>,
    pub max_frustum_range_m: Option<f32>,
    pub stereo_max_depth_m: Option<f32>,
    pub enable_stereo_depth: Option<bool>,
    pub record_only: Option<bool>,
    pub geofence_radius_m: Option<f32>,
    /// Set true to anchor the geofence center at the robot's current odometry `(x, y)`.
    pub anchor_geofence_here: Option<bool>,
}

/// Per-frame usefulness verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameVerdict {
    KeepKeyframe,
    KeepSupport,
    Redundant,
    Blurry,
    BadExposure,
    SlipOrShock,
}

impl FrameVerdict {
    pub fn is_useful(self) -> bool {
        matches!(self, Self::KeepKeyframe | Self::KeepSupport)
    }

    pub fn is_rejected(self) -> bool {
        matches!(self, Self::Blurry | Self::BadExposure | Self::SlipOrShock)
    }

    pub fn label_zh(self) -> &'static str {
        match self {
            Self::KeepKeyframe => "高价值新视角",
            Self::KeepSupport => "有效补充帧",
            Self::Redundant => "视角重复冗余",
            Self::Blurry => "画面模糊",
            Self::BadExposure => "曝光异常",
            Self::SlipOrShock => "打滑/晃动",
        }
    }
}

/// Visual quality metrics decoded from a real JPEG frame (or synthetic status in mock mode).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameQualityMetrics {
    pub source: String,
    pub width: u32,
    pub height: u32,
    /// Normalized sharpness score `0..100` (Laplacian variance).
    pub sharpness: f32,
    /// Fraction of pixels near saturation (`>= 246`), `0..100` %.
    pub overexposed_pct: f32,
    /// Fraction of pixels near black (`<= 12`), `0..100` %.
    pub underexposed_pct: f32,
    /// Mean luminance `0..255`.
    pub luma_mean: f32,
    /// Contrast (luminance standard deviation).
    pub contrast: f32,
    /// Visual novelty relative to nearest retained keyframe (`0..1`).
    pub visual_novelty: f32,
    /// True when computed from a real decoded camera image; false in telemetry-only/mock mode.
    pub from_real_image: bool,
}

impl Default for FrameQualityMetrics {
    fn default() -> Self {
        Self {
            source: "none".into(),
            width: 0,
            height: 0,
            sharpness: 0.0,
            overexposed_pct: 0.0,
            underexposed_pct: 0.0,
            luma_mean: 0.0,
            contrast: 0.0,
            visual_novelty: 0.0,
            from_real_image: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyframeMarker {
    pub id: u64,
    pub ts_ms: u64,
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub yaw: f32,
    pub cam_yaw: f32,
    pub verdict: FrameVerdict,
    pub sharpness: f32,
    pub new_cells: u32,
    pub new_voxels: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrontierSuggestion {
    pub x: f32,
    pub y: f32,
    pub dist_m: f32,
    pub rel_bearing_deg: f32,
    /// Turn angle ready for `beni_move_twist({ angle_deg })` (joystick right-positive: negative=left, positive=right).
    #[serde(default)]
    pub recommended_turn_deg: f32,
    /// Bold stride distance (m) suggested for `beni_move_twist({ distance_m })` toward this frontier.
    #[serde(default)]
    pub recommended_step_m: f32,
    pub sector_count: u8,
    pub cluster_cells: u32,
    pub hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LivePoseInfo {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub roll: f32,
    pub pitch: f32,
    pub yaw: f32,
    pub gimbal_yaw: f32,
    pub cam_yaw: f32,
    pub obstacle_m: Option<f32>,
    pub speed_ms: f32,
    pub yaw_rate_rads: f32,
    pub slip_detected: bool,
    pub pos_sigma_m: f32,
    pub distance_traveled_m: f32,
}

impl Default for LivePoseInfo {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            z: 0.0,
            roll: 0.0,
            pitch: 0.0,
            yaw: 0.0,
            gimbal_yaw: 0.0,
            cam_yaw: 0.0,
            obstacle_m: None,
            speed_ms: 0.0,
            yaw_rate_rads: 0.0,
            slip_detected: false,
            pos_sigma_m: 0.0,
            distance_traveled_m: 0.0,
        }
    }
}

/// Lightweight summary included in `DashboardSnapshot` and in full map payloads.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoverageSummary {
    pub profile: SceneProfile,
    pub cell_size_m: f32,
    pub voxel_size_m: f32,
    pub record_only: bool,
    pub stereo_depth_ready: bool,
    pub stereo_calib_source: String,
    #[serde(default)]
    pub rgb_calib_source: String,
    pub stereo_depth_frames: u64,
    pub total_eval_frames: u64,
    pub useful_frames: u64,
    pub keyframe_count: u64,
    pub redundant_frames: u64,
    pub rejected_frames: u64,
    pub useful_ratio: f32,
    pub redundant_ratio: f32,
    pub rejected_ratio: f32,
    pub total_cells: usize,
    pub partial_cells: usize,
    pub modeled_cells: usize,
    pub redundant_cells: usize,
    pub explored_area_m2: f32,
    pub modeled_area_m2: f32,
    pub partial_area_m2: f32,
    pub redundant_area_m2: f32,
    pub modeled_coverage_pct: f32,
    pub total_voxels: usize,
    pub modeled_voxels: usize,
    pub drift_risk: String,
    pub geofence_radius_m: f32,
    pub geofence_origin: [f32; 2],
    pub dist_from_geofence_origin_m: f32,
    pub outside_geofence: bool,
    pub last_verdict: Option<FrameVerdict>,
    pub last_quality: FrameQualityMetrics,
    pub coach_tone: String,
    pub coach_message: String,
    pub loaded_base_recording: Option<String>,
    pub updated_at_ms: u64,
}

impl Default for CoverageSummary {
    fn default() -> Self {
        let cfg = MappingConfig::default();
        Self {
            profile: cfg.profile,
            cell_size_m: cfg.cell_size_m,
            voxel_size_m: cfg.voxel_size_m,
            record_only: cfg.record_only,
            stereo_depth_ready: false,
            stereo_calib_source: "uninitialized".into(),
            rgb_calib_source: "uninitialized".into(),
            stereo_depth_frames: 0,
            total_eval_frames: 0,
            useful_frames: 0,
            keyframe_count: 0,
            redundant_frames: 0,
            rejected_frames: 0,
            useful_ratio: 0.0,
            redundant_ratio: 0.0,
            rejected_ratio: 0.0,
            total_cells: 0,
            partial_cells: 0,
            modeled_cells: 0,
            redundant_cells: 0,
            explored_area_m2: 0.0,
            modeled_area_m2: 0.0,
            partial_area_m2: 0.0,
            redundant_area_m2: 0.0,
            modeled_coverage_pct: 0.0,
            total_voxels: 0,
            modeled_voxels: 0,
            drift_risk: "low".into(),
            geofence_radius_m: cfg.geofence_radius_m,
            geofence_origin: [cfg.geofence_origin_x, cfg.geofence_origin_y],
            dist_from_geofence_origin_m: 0.0,
            outside_geofence: false,
            last_verdict: None,
            last_quality: FrameQualityMetrics::default(),
            coach_tone: "neutral".into(),
            coach_message: "连接 Beni 后移动或开启预览，实时显示已建模区域与未覆盖盲区".into(),
            loaded_base_recording: None,
            updated_at_ms: 0,
        }
    }
}

/// Full renderable state returned by `GET /api/mapping/state`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MappingStatePayload {
    pub config: MappingConfig,
    pub summary: CoverageSummary,
    pub pose: LivePoseInfo,
    /// Compact 2D coverage cells: `[ix, iy, status(1=partial,2=modeled,3=redundant), dir_mask, good_views, redundant_hits, r, g, b]`.
    pub cells: Vec<[i32; 9]>,
    /// Compact 3D surface voxels: `[vx, vy, vz, status(1=partial,2=modeled,3=redundant), dir_mask, r, g, b]`.
    pub voxels: Vec<[i32; 8]>,
    pub keyframes: Vec<KeyframeMarker>,
    pub frontiers: Vec<FrontierSuggestion>,
}

/// One record written to `keyframes_recommended.jsonl` when a SLAM capture finishes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameEvalLogEntry {
    pub eval_idx: u64,
    pub recv_unix_ms: u64,
    pub stereo_mono_ns: Option<u64>,
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub yaw: f32,
    pub cam_yaw: f32,
    pub verdict: FrameVerdict,
    pub keep: bool,
    pub sharpness: f32,
    pub overexposed_pct: f32,
    pub underexposed_pct: f32,
    pub visual_novelty: f32,
    pub slip_detected: bool,
    pub new_cells: u32,
    pub new_sectors: u32,
    pub new_voxels: u32,
    pub source: String,
}

#[derive(Debug, Clone, Copy)]
struct CoverageCell {
    dir_mask: u8,
    good_views: u16,
    redundant_hits: u16,
    min_dist_dm: u16,
    r_sum: u32,
    g_sum: u32,
    b_sum: u32,
    color_cnt: u16,
}

impl CoverageCell {
    fn new() -> Self {
        Self {
            dir_mask: 0,
            good_views: 0,
            redundant_hits: 0,
            min_dist_dm: u16::MAX,
            r_sum: 0,
            g_sum: 0,
            b_sum: 0,
            color_cnt: 0,
        }
    }

    fn status(&self, cfg: &MappingConfig) -> i32 {
        let sectors = self.dir_mask.count_ones() as u8;
        if sectors >= cfg.modeled_min_sectors && self.good_views >= cfg.modeled_min_views {
            2 // Properly multi-view modeled (>=3 azimuth sectors) — never downgraded by revisit hits
        } else if self.redundant_hits >= cfg.redundant_hits_threshold {
            3 // Over-captured from only 1-2 angles; still needs other viewpoints!
        } else {
            1 // Partial / under-observed
        }
    }

    fn avg_rgb(&self) -> (u8, u8, u8) {
        if self.color_cnt == 0 {
            return (148, 163, 184);
        }
        let n = self.color_cnt as u32;
        (
            (self.r_sum / n).min(255) as u8,
            (self.g_sum / n).min(255) as u8,
            (self.b_sum / n).min(255) as u8,
        )
    }
}

#[derive(Debug, Clone, Copy)]
struct SurfaceVoxel {
    dir_mask: u8,
    obs_count: u16,
    r_sum: u32,
    g_sum: u32,
    b_sum: u32,
    color_cnt: u16,
    last_seen_seq: u32,
}

impl SurfaceVoxel {
    fn status(&self, cfg: &MappingConfig) -> i32 {
        let sectors = self.dir_mask.count_ones() as u8;
        if sectors >= cfg.modeled_min_sectors.saturating_sub(1).max(2) && self.obs_count >= 3 {
            2
        } else {
            1
        }
    }

    fn avg_rgb(&self) -> (u8, u8, u8) {
        if self.color_cnt == 0 {
            return (170, 178, 190);
        }
        let n = self.color_cnt as u32;
        (
            (self.r_sum / n).min(255) as u8,
            (self.g_sum / n).min(255) as u8,
            (self.b_sum / n).min(255) as u8,
        )
    }
}

/// Calibrated stereo fisheye parameters matching `datasets/calib_euroc/stereo_calib.yaml`.
#[derive(Debug, Clone, Deserialize)]
struct StereoCalibYaml {
    image_width: usize,
    image_height: usize,
    baseline_m: f64,
    #[serde(rename = "K_left")]
    k_left: [[f64; 3]; 3],
    #[serde(rename = "D_left")]
    d_left: [f64; 4],
    #[serde(rename = "K_right")]
    k_right: [[f64; 3]; 3],
    #[serde(rename = "D_right")]
    d_right: [f64; 4],
    #[serde(rename = "R1")]
    r1: [[f64; 3]; 3],
    #[serde(rename = "R2")]
    r2: [[f64; 3]; 3],
    #[serde(rename = "P1")]
    p1: [[f64; 4]; 3],
    #[serde(rename = "P2")]
    p2: [[f64; 4]; 3],
}

impl StereoCalibYaml {
    /// Built-in default calibrated parameters for Mondo Beni 640x480 fisheye stereo pair
    /// (`RMS=0.2656 px`, `baseline=59.93 mm`) so portable builds work out of the box.
    fn builtin_default() -> Self {
        Self {
            image_width: 640,
            image_height: 480,
            baseline_m: 0.059927,
            k_left: [
                [257.8599469255396, 0.0, 329.8460736072344],
                [0.0, 257.8697994176363, 231.55880344216126],
                [0.0, 0.0, 1.0],
            ],
            d_left: [
                0.2833963406241735,
                -0.0914563624929022,
                0.010359416240877689,
                -0.012984890104602553,
            ],
            k_right: [
                [255.94023856325487, 0.0, 327.7106127291167],
                [0.0, 255.97160370790255, 235.61272374879667],
                [0.0, 0.0, 1.0],
            ],
            d_right: [
                0.2796627053955432,
                -0.08489968024566857,
                0.005426901128350999,
                -0.011647473388845827,
            ],
            r1: [
                [0.9999965071543415, -0.0020760247952690716, 0.0016357873231715374],
                [0.002068686424035879, 0.9999878467849846, 0.0044751333845093385],
                [-0.0016450579309649008, -0.004471733822531076, 0.9999886486260853],
            ],
            r2: [
                [0.9999879912581985, 0.003942028163151475, 0.002911658179484359],
                [-0.003928963559467222, 0.9999822499792848, -0.004479170873667462],
                [-0.002929263515222966, 0.00446767728557613, 0.999985729535642],
            ],
            p1: [
                [265.4625345110367, 0.0, 337.4039470071334, 0.0],
                [0.0, 265.4625345110367, 230.182458132679, 0.0],
                [0.0, 0.0, 1.0, 0.0],
            ],
            p2: [
                [265.4625345110367, 0.0, 337.4039470071334, -15.908434881506782],
                [0.0, 265.4625345110367, 230.182458132679, 0.0],
                [0.0, 0.0, 1.0, 0.0],
            ],
        }
    }
}

/// Calibrated main RGB gimbal camera intrinsics & extrinsics relative to rectified left stereo (`cam0rect`).
#[derive(Debug, Clone, Deserialize)]
struct RgbCalibYaml {
    #[serde(default)]
    model: Option<String>,
    image_width: usize,
    image_height: usize,
    #[serde(rename = "K_main")]
    k_main: [[f64; 3]; 3],
    #[serde(rename = "D_main")]
    d_main: Vec<f64>,
    #[serde(rename = "R_main_cam0rect")]
    r_main_cam0rect: [[f64; 3]; 3],
    #[serde(rename = "t_main_cam0rect")]
    t_main_cam0rect: [f64; 3],
}

impl RgbCalibYaml {
    /// Built-in default calibrated main-RGB to `cam0rect` extrinsics (`RMS=2.80 px`, OV50H 960x720).
    fn builtin_default() -> Self {
        Self {
            model: Some("pinhole".into()),
            image_width: 960,
            image_height: 720,
            k_main: [
                [475.33528272502826, 0.0, 462.81978004741467],
                [0.0, 473.8906139347369, 367.50118942237833],
                [0.0, 0.0, 1.0],
            ],
            d_main: vec![
                0.0492856924639177,
                -0.07615889791214454,
                -0.0014094553834645086,
                -0.004042974634858554,
                0.0,
            ],
            r_main_cam0rect: [
                [0.9993762525058689, 0.013383735344073552, 0.03267998708025218],
                [-0.021279597013495185, 0.9667541061319672, 0.25482087243380286],
                [-0.028183056581373496, -0.25535734550864403, 0.9664358961754836],
            ],
            t_main_cam0rect: [
                -0.01177510390040516,
                0.07573943730994939,
                -0.04441818312664523,
            ],
        }
    }
}

struct RgbProjector {
    is_fisheye: bool,
    calib_w: f64,
    calib_h: f64,
    fx: f64,
    fy: f64,
    cx: f64,
    cy: f64,
    d: [f64; 5],
    r: [[f64; 3]; 3],
    t: [f64; 3],
    source_label: String,
}

impl RgbProjector {
    fn load_auto() -> Self {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(p) = std::env::var("BENI_RGB_CALIB") {
            if !p.trim().is_empty() {
                candidates.push(PathBuf::from(p));
            }
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                candidates.push(dir.join("rgb_calib.yaml"));
                candidates.push(dir.join("secrets/rgb_calib.yaml"));
            }
        }
        candidates.push(PathBuf::from("data/calibration_reference/rgb_calib.yaml"));
        candidates.push(PathBuf::from("rgb_calib.yaml"));
        candidates.push(PathBuf::from("datasets/slam-20261208-065250_euroc/rgb_calib.yaml"));
        candidates.push(PathBuf::from("datasets/calib_euroc/rgb_calib.yaml"));
        candidates.push(PathBuf::from("secrets/rgb_calib.yaml"));

        for path in candidates {
            if path.is_file() {
                if let Ok(raw) = std::fs::read_to_string(&path) {
                    if let Ok(calib) = serde_yaml::from_str::<RgbCalibYaml>(&raw) {
                        info!(
                            path = %path.display(),
                            model = calib.model.as_deref().unwrap_or("pinhole"),
                            "Loaded rgb_calib.yaml for live RGB point cloud coloring"
                        );
                        return Self::from_calib(&calib, path.to_string_lossy().to_string());
                    }
                }
            }
        }

        let def = RgbCalibYaml::builtin_default();
        Self::from_calib(&def, "builtin-beni-rgb-calib".into())
    }

    fn from_calib(c: &RgbCalibYaml, source_label: String) -> Self {
        let mut d = [0.0f64; 5];
        for (i, v) in c.d_main.iter().take(5).enumerate() {
            d[i] = *v;
        }
        let is_fisheye = c
            .model
            .as_deref()
            .map(|m| m.eq_ignore_ascii_case("fisheye"))
            .unwrap_or(false);
        Self {
            is_fisheye,
            calib_w: c.image_width.max(1) as f64,
            calib_h: c.image_height.max(1) as f64,
            fx: c.k_main[0][0],
            fy: c.k_main[1][1],
            cx: c.k_main[0][2],
            cy: c.k_main[1][2],
            d,
            r: c.r_main_cam0rect,
            t: c.t_main_cam0rect,
            source_label,
        }
    }

    /// Project a 3D point `(xc, yc, zc)` in rectified left-stereo frame (`cam0rect`) into the main
    /// gimbal RGB camera pixel `(u, v)`, accounting for live `gimbal_yaw_rad` (CCW / left positive).
    fn project_cam0_to_uv(
        &self,
        xc: f32,
        yc: f32,
        zc: f32,
        gimbal_yaw_rad: f32,
        img_w: usize,
        img_h: usize,
    ) -> Option<(usize, usize)> {
        let px = xc as f64;
        let py = yc as f64;
        let pz = zc as f64;
        // Transform from cam0rect into gimbal-zero main camera frame
        let x0 = self.r[0][0] * px + self.r[0][1] * py + self.r[0][2] * pz + self.t[0];
        let y0 = self.r[1][0] * px + self.r[1][1] * py + self.r[1][2] * pz + self.t[1];
        let z0 = self.r[2][0] * px + self.r[2][1] * py + self.r[2][2] * pz + self.t[2];

        // Apply active gimbal yaw rotation (positive = CCW/left in body frame = around -Y_cam)
        let (xm, ym, zm) = if gimbal_yaw_rad.abs() > 0.015 {
            let psi = gimbal_yaw_rad as f64;
            let c = psi.cos();
            let s = psi.sin();
            (x0 * c + z0 * s, y0, -x0 * s + z0 * c)
        } else {
            (x0, y0, z0)
        };
        if zm <= 0.18 || !zm.is_finite() {
            return None;
        }

        let xn = xm / zm;
        let yn = ym / zm;
        let r2 = xn * xn + yn * yn;
        let (xd, yd) = if self.is_fisheye {
            let r = r2.sqrt();
            if r > 1e-8 {
                let theta = r.atan();
                let t2 = theta * theta;
                let theta_d = theta
                    * (1.0
                        + self.d[0] * t2
                        + self.d[1] * t2 * t2
                        + self.d[2] * t2 * t2 * t2
                        + self.d[3] * t2 * t2 * t2 * t2);
                let scale = theta_d / r;
                (xn * scale, yn * scale)
            } else {
                (xn, yn)
            }
        } else {
            // Reject extreme off-axis rays where polynomial distortion diverges
            if r2 > 3.2 {
                return None;
            }
            let r4 = r2 * r2;
            let r6 = r4 * r2;
            let radial = 1.0 + self.d[0] * r2 + self.d[1] * r4 + self.d[4] * r6;
            (
                xn * radial + 2.0 * self.d[2] * xn * yn + self.d[3] * (r2 + 2.0 * xn * xn),
                yn * radial + self.d[2] * (r2 + 2.0 * yn * yn) + 2.0 * self.d[3] * xn * yn,
            )
        };

        let u_calib = self.fx * xd + self.cx;
        let v_calib = self.fy * yd + self.cy;
        let u = (u_calib * (img_w as f64 / self.calib_w)).round() as isize;
        let v = (v_calib * (img_h as f64 / self.calib_h)).round() as isize;
        if u >= 0 && v >= 0 && (u as usize) < img_w && (v as usize) < img_h {
            Some((u as usize, v as usize))
        } else {
            None
        }
    }

    fn sample_rgb(
        &self,
        xc: f32,
        yc: f32,
        zc: f32,
        gimbal_yaw_rad: f32,
        main_rgb: &[u8],
        main_w: usize,
        main_h: usize,
    ) -> Option<[u8; 3]> {
        let (u, v) = self.project_cam0_to_uv(xc, yc, zc, gimbal_yaw_rad, main_w, main_h)?;
        let off = (v * main_w + u) * 3;
        if off + 2 < main_rgb.len() {
            Some([main_rgb[off], main_rgb[off + 1], main_rgb[off + 2]])
        } else {
            None
        }
    }
}

struct StereoRectifyLut {
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
    fx_s: f64,
    fy_s: f64,
    cx_s: f64,
    cy_s: f64,
    baseline_m: f64,
    /// Flattened index into `src_w * src_h` per rectified pixel (`u32::MAX` = out of bounds).
    map_left: Vec<u32>,
    map_right: Vec<u32>,
    source_label: String,
}

impl StereoRectifyLut {
    fn load_auto() -> Self {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(p) = std::env::var("BENI_STEREO_CALIB") {
            if !p.trim().is_empty() {
                candidates.push(PathBuf::from(p));
            }
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                candidates.push(dir.join("stereo_calib.yaml"));
                candidates.push(dir.join("secrets/stereo_calib.yaml"));
            }
        }
        candidates.push(PathBuf::from("data/calibration_reference/stereo_calib.yaml"));
        candidates.push(PathBuf::from("stereo_calib.yaml"));
        candidates.push(PathBuf::from("datasets/calib_euroc/stereo_calib.yaml"));
        candidates.push(PathBuf::from("secrets/stereo_calib.yaml"));

        for path in candidates {
            if path.is_file() {
                if let Ok(raw) = std::fs::read_to_string(&path) {
                    if let Ok(calib) = serde_yaml::from_str::<StereoCalibYaml>(&raw) {
                        info!(path = %path.display(), baseline_m = calib.baseline_m, "Loaded stereo_calib.yaml for live 3D voxel mapping");
                        return Self::from_calib(&calib, path.to_string_lossy().to_string());
                    }
                }
            }
        }

        let def = StereoCalibYaml::builtin_default();
        Self::from_calib(&def, "builtin-beni-fisheye-calib".into())
    }

    fn from_calib(c: &StereoCalibYaml, source_label: String) -> Self {
        let dst_w = RECT_W;
        let dst_h = RECT_H;
        let sx = c.image_width as f64 / dst_w as f64;
        let sy = c.image_height as f64 / dst_h as f64;

        let build_map = |k: &[[f64; 3]; 3], d: &[f64; 4], r_rect: &[[f64; 3]; 3], p: &[[f64; 4]; 3]| -> Vec<u32> {
            let mut out = vec![u32::MAX; dst_w * dst_h];
            let p_fx = p[0][0];
            let p_fy = p[1][1];
            let p_cx = p[0][2];
            let p_cy = p[1][2];
            let fx = k[0][0];
            let fy = k[1][1];
            let cx = k[0][2];
            let cy = k[1][2];

            for vy in 0..dst_h {
                let y_full = (vy as f64 + 0.5) * sy;
                let yp = (y_full - p_cy) / p_fy;
                for vx in 0..dst_w {
                    let x_full = (vx as f64 + 0.5) * sx;
                    let xp = (x_full - p_cx) / p_fx;

                    // R^T * [xp, yp, 1]^T
                    let rx = r_rect[0][0] * xp + r_rect[1][0] * yp + r_rect[2][0];
                    let ry = r_rect[0][1] * xp + r_rect[1][1] * yp + r_rect[2][1];
                    let rz = r_rect[0][2] * xp + r_rect[1][2] * yp + r_rect[2][2];
                    if rz <= 1e-6 {
                        continue;
                    }
                    let a = rx / rz;
                    let b = ry / rz;
                    let r = (a * a + b * b).sqrt();
                    let (xd, yd) = if r > 1e-8 {
                        let theta = r.atan();
                        let t2 = theta * theta;
                        let theta_d = theta
                            * (1.0
                                + d[0] * t2
                                + d[1] * t2 * t2
                                + d[2] * t2 * t2 * t2
                                + d[3] * t2 * t2 * t2 * t2);
                        let scale = theta_d / r;
                        (a * scale, b * scale)
                    } else {
                        (a, b)
                    };
                    let u = (fx * xd + cx).round() as isize;
                    let v = (fy * yd + cy).round() as isize;
                    if u >= 0 && v >= 0 && (u as usize) < c.image_width && (v as usize) < c.image_height {
                        out[vy * dst_w + vx] = (v as usize * c.image_width + u as usize) as u32;
                    }
                }
            }
            out
        };

        let map_left = build_map(&c.k_left, &c.d_left, &c.r1, &c.p1);
        let map_right = build_map(&c.k_right, &c.d_right, &c.r2, &c.p2);

        Self {
            src_w: c.image_width,
            src_h: c.image_height,
            dst_w,
            dst_h,
            fx_s: c.p1[0][0] / sx,
            fy_s: c.p1[1][1] / sy,
            cx_s: c.p1[0][2] / sx,
            cy_s: c.p1[1][2] / sy,
            baseline_m: c.baseline_m.abs().max(0.01),
            map_left,
            map_right,
            source_label,
        }
    }

    /// Rectify a stacked `640x960` (top=left, bottom=right) stereo RGB buffer and compute
    /// sparse high-confidence 3D camera-frame points `(x_c, y_c, z_c, r, g, b)` + per-column
    /// obstacle depth profile (in meters, indexed by rectified column `0..RECT_W`).
    /// When a synchronized main RGB frame is available, projects each stereo 3D point into the
    /// main RGB camera via `rgb_proj` to sample true color instead of monochrome grayscale!
    fn triangulate_stacked_rgb(
        &self,
        rgb: &[u8],
        img_w: usize,
        img_h: usize,
        max_depth_m: f32,
        main_frame: Option<(&[u8], usize, usize)>,
        rgb_proj: &RgbProjector,
        gimbal_yaw_rad: f32,
    ) -> Option<(Vec<[f32; 6]>, Vec<f32>)> {
        if img_w != self.src_w || img_h < self.src_h * 2 {
            return None;
        }
        let eye_pixels = self.src_w * self.src_h;
        if rgb.len() < eye_pixels * 2 * 3 {
            return None;
        }
        let left_rgb = &rgb[0..eye_pixels * 3];
        let right_rgb = &rgb[eye_pixels * 3..eye_pixels * 2 * 3];

        let n = self.dst_w * self.dst_h;
        let mut l_gray = vec![0u8; n];
        let mut r_gray = vec![0u8; n];
        let mut l_color = vec![[0u8; 3]; n];
        let mut l_valid = vec![false; n];
        let mut r_valid = vec![false; n];

        for i in 0..n {
            let ml = self.map_left[i];
            if ml != u32::MAX {
                let off = ml as usize * 3;
                let r = left_rgb[off];
                let g = left_rgb[off + 1];
                let b = left_rgb[off + 2];
                l_color[i] = [r, g, b];
                l_gray[i] = ((77u32 * r as u32 + 150u32 * g as u32 + 29u32 * b as u32) >> 8) as u8;
                l_valid[i] = true;
            }
            let mr = self.map_right[i];
            if mr != u32::MAX {
                let off = mr as usize * 3;
                let r = right_rgb[off];
                let g = right_rgb[off + 1];
                let b = right_rgb[off + 2];
                r_gray[i] = ((77u32 * r as u32 + 150u32 * g as u32 + 29u32 * b as u32) >> 8) as u8;
                r_valid[i] = true;
            }
        }

        let w = self.dst_w;
        let h = self.dst_h;
        let fb = (self.fx_s * self.baseline_m) as f32;
        let mut points = Vec::with_capacity(2400);
        let mut col_min_depth = vec![f32::INFINITY; w];

        // Stride 2x2 across rectified image -> ~4,500 candidate pixels, <4 ms pure Rust!
        let half = 2usize; // 5x5 patch
        for y in (half + 2..h - half - 2).step_by(2) {
            for x in (STEREO_MAX_DISP + half + 1..w - half - 1).step_by(2) {
                let idx = y * w + x;
                if !l_valid[idx] {
                    continue;
                }
                // Strict horizontal texture gradient check: stereo only resolves horizontal parallax,
                // so skip blank walls, glossy floor glare, and pure horizontal streaks.
                let gx = (l_gray[idx + 1] as i32 - l_gray[idx - 1] as i32).abs()
                    + (l_gray[idx + 2] as i32 - l_gray[idx - 2] as i32).abs();
                let gy = (l_gray[idx + w] as i32 - l_gray[idx - w] as i32).abs();
                if gx < 16 || gx + gy < 26 {
                    continue;
                }

                // Compute mean intensity of left 5x5 patch for illumination-invariant ZSAD
                let mut l_mean = 0i32;
                for dy in -(half as isize)..=(half as isize) {
                    let row = ((y as isize + dy) as usize) * w;
                    for dx in -(half as isize)..=(half as isize) {
                        l_mean += l_gray[row + (x as isize + dx) as usize] as i32;
                    }
                }
                l_mean /= 25;

                let mut best_d = 0usize;
                let mut best_cost = i32::MAX;
                let mut second_cost = i32::MAX;
                let mut costs = [i32::MAX; STEREO_MAX_DISP + 1];

                for d in 1..=STEREO_MAX_DISP {
                    let rx = x - d;
                    if !r_valid[y * w + rx] {
                        continue;
                    }
                    let mut r_mean = 0i32;
                    for dy in -(half as isize)..=(half as isize) {
                        let row = ((y as isize + dy) as usize) * w;
                        for dx in -(half as isize)..=(half as isize) {
                            r_mean += r_gray[row + (rx as isize + dx) as usize] as i32;
                        }
                    }
                    r_mean /= 25;

                    let mut cost = 0i32;
                    for dy in -(half as isize)..=(half as isize) {
                        let row = ((y as isize + dy) as usize) * w;
                        for dx in -(half as isize)..=(half as isize) {
                            let lv = l_gray[row + (x as isize + dx) as usize] as i32 - l_mean;
                            let rv = r_gray[row + (rx as isize + dx) as usize] as i32 - r_mean;
                            cost += (lv - rv).abs();
                        }
                    }
                    costs[d] = cost;
                    if cost < best_cost {
                        second_cost = best_cost;
                        best_cost = cost;
                        best_d = d;
                    } else if cost < second_cost {
                        second_cost = cost;
                    }
                }

                // Reject weak / ambiguous / repetitive-texture matches
                if best_d == 0 || best_cost > 185 {
                    continue;
                }
                if second_cost < i32::MAX && (second_cost as f32) < (best_cost as f32) * 1.18 + 16.0 {
                    continue;
                }

                // Reverse R->L consistency check at matched right pixel
                let rx_best = x - best_d;
                let mut rev_best_d = best_d;
                let mut rev_best_cost = best_cost;
                for d_rev in 1..=STEREO_MAX_DISP {
                    let lx_cand = rx_best + d_rev;
                    if lx_cand + half >= w || !l_valid[y * w + lx_cand] {
                        continue;
                    }
                    if d_rev == best_d {
                        continue;
                    }
                    let mut c_mean = 0i32;
                    let mut r_mean = 0i32;
                    for dy in -(half as isize)..=(half as isize) {
                        let row = ((y as isize + dy) as usize) * w;
                        for dx in -(half as isize)..=(half as isize) {
                            c_mean += l_gray[row + (lx_cand as isize + dx) as usize] as i32;
                            r_mean += r_gray[row + (rx_best as isize + dx) as usize] as i32;
                        }
                    }
                    c_mean /= 25;
                    r_mean /= 25;
                    let mut cost = 0i32;
                    for dy in -(half as isize)..=(half as isize) {
                        let row = ((y as isize + dy) as usize) * w;
                        for dx in -(half as isize)..=(half as isize) {
                            let lv = l_gray[row + (lx_cand as isize + dx) as usize] as i32 - c_mean;
                            let rv = r_gray[row + (rx_best as isize + dx) as usize] as i32 - r_mean;
                            cost += (lv - rv).abs();
                        }
                    }
                    if cost < rev_best_cost {
                        rev_best_cost = cost;
                        rev_best_d = d_rev;
                    }
                }
                if (rev_best_d as isize - best_d as isize).abs() > 1 {
                    continue;
                }

                // Parabolic subpixel disparity refinement
                let mut disp = best_d as f32;
                if best_d > 1 && best_d < STEREO_MAX_DISP {
                    let c_m = costs[best_d - 1];
                    let c_0 = costs[best_d];
                    let c_p = costs[best_d + 1];
                    if c_m < i32::MAX && c_p < i32::MAX {
                        let denom = 2 * (c_m - 2 * c_0 + c_p);
                        if denom > 0 {
                            let delta = ((c_m - c_p) as f32 / denom as f32).clamp(-0.5, 0.5);
                            disp += delta;
                        }
                    }
                }
                if disp < 1.15 {
                    continue;
                }

                let depth = fb / disp;
                if !depth.is_finite() || depth < 0.35 || depth > max_depth_m {
                    continue;
                }

                let xc = ((x as f64 - self.cx_s) / self.fx_s) as f32 * depth;
                let yc = ((y as f64 - self.cy_s) / self.fy_s) as f32 * depth;
                let rgb_px = main_frame
                    .and_then(|(mrgb, mw, mh)| {
                        rgb_proj.sample_rgb(xc, yc, depth, gimbal_yaw_rad, mrgb, mw, mh)
                    })
                    .unwrap_or(l_color[idx]);

                // Update horizontal obstacle range profile using mid-band rows (avoid floor/ceiling)
                if y >= h / 4 && y <= (h * 3) / 4 && depth < col_min_depth[x] {
                    col_min_depth[x] = depth;
                }

                points.push([
                    xc,
                    yc,
                    depth,
                    rgb_px[0] as f32,
                    rgb_px[1] as f32,
                    rgb_px[2] as f32,
                ]);
            }
        }

        Some((points, col_min_depth))
    }
}

/// Decoded visual summary from a JPEG frame (computed outside the state lock).
struct DecodedImageAnalysis {
    metrics: FrameQualityMetrics,
    signature: [f32; 192],
    avg_rgb: [u8; 3],
}

fn decode_jpeg_rgb(bytes: &[u8]) -> Option<(Vec<u8>, usize, usize)> {
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;
    use zune_jpeg::JpegDecoder;

    let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = JpegDecoder::new_with_options(bytes, opts);
    let pixels = decoder.decode().ok()?;
    let info = decoder.info()?;
    Some((pixels, info.width as usize, info.height as usize))
}

fn analyze_rgb_quality(
    rgb: &[u8],
    width: usize,
    height: usize,
    crop_h: usize,
    source: &str,
) -> Option<DecodedImageAnalysis> {
    let eff_h = crop_h.min(height);
    if width < 16 || eff_h < 16 || rgb.len() < width * eff_h * 3 {
        return None;
    }

    // Downsample to fixed 160x120 grid for resolution-independent sharpness & exposure metrics
    const GW: usize = 160;
    const GH: usize = 120;
    let mut gray = [0.0f32; GW * GH];
    let mut over_cnt = 0u32;
    let mut under_cnt = 0u32;
    let mut luma_sum = 0.0f64;
    let mut luma_sq_sum = 0.0f64;
    let mut r_sum = 0u64;
    let mut g_sum = 0u64;
    let mut b_sum = 0u64;

    for gy in 0..GH {
        let sy = (gy * eff_h) / GH;
        let row_off = sy * width * 3;
        for gx in 0..GW {
            let sx = (gx * width) / GW;
            let off = row_off + sx * 3;
            let r = rgb[off] as u64;
            let g = rgb[off + 1] as u64;
            let b = rgb[off + 2] as u64;
            r_sum += r;
            g_sum += g;
            b_sum += b;
            let luma = 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32;
            gray[gy * GW + gx] = luma;
            if luma >= 246.0 {
                over_cnt += 1;
            } else if luma <= 12.0 {
                under_cnt += 1;
            }
            luma_sum += luma as f64;
            luma_sq_sum += (luma as f64) * (luma as f64);
        }
    }

    let n = (GW * GH) as f64;
    let luma_mean = (luma_sum / n) as f32;
    let contrast = ((luma_sq_sum / n) - (luma_mean as f64).powi(2))
        .max(0.0)
        .sqrt() as f32;

    // Discrete 4-neighbor Laplacian variance on interior pixels
    let mut lap_sum = 0.0f64;
    let mut lap_sq_sum = 0.0f64;
    let mut lap_n = 0u64;
    for y in 1..GH - 1 {
        let row = y * GW;
        for x in 1..GW - 1 {
            let c = gray[row + x];
            let lap = (4.0 * c
                - gray[row + x - 1]
                - gray[row + x + 1]
                - gray[row - GW + x]
                - gray[row + GW + x]) as f64;
            lap_sum += lap;
            lap_sq_sum += lap * lap;
            lap_n += 1;
        }
    }
    let lap_mean = lap_sum / (lap_n.max(1) as f64);
    let lap_var = ((lap_sq_sum / (lap_n.max(1) as f64)) - lap_mean * lap_mean).max(0.0);
    // Smooth nonlinear map into 0..100: var=150 -> ~35, var=600 -> ~68, var=1800 -> ~90
    let sharpness = (100.0 * (1.0 - (-lap_var / 520.0).exp())).clamp(0.0, 100.0) as f32;

    // 16x12 normalized thumbnail visual fingerprint for novelty / duplicate detection
    let mut sig = [0.0f32; 192];
    let mut sig_mean = 0.0f32;
    for by in 0..12 {
        for bx in 0..16 {
            let mut acc = 0.0f32;
            for dy in 0..10 {
                let row = (by * 10 + dy) * GW;
                for dx in 0..10 {
                    acc += gray[row + bx * 10 + dx];
                }
            }
            let v = acc / 100.0;
            sig[by * 16 + bx] = v;
            sig_mean += v;
        }
    }
    sig_mean /= 192.0;
    let mut norm_sq = 0.0f32;
    for v in &mut sig {
        *v -= sig_mean;
        norm_sq += *v * *v;
    }
    let inv_norm = if norm_sq > 1e-4 {
        1.0 / norm_sq.sqrt()
    } else {
        0.0
    };
    for v in &mut sig {
        *v *= inv_norm;
    }

    let total_px = (GW * GH) as u64;
    Some(DecodedImageAnalysis {
        metrics: FrameQualityMetrics {
            source: source.to_string(),
            width: width as u32,
            height: eff_h as u32,
            sharpness,
            overexposed_pct: (over_cnt as f32 * 100.0) / (total_px as f32),
            underexposed_pct: (under_cnt as f32 * 100.0) / (total_px as f32),
            luma_mean,
            contrast,
            visual_novelty: 1.0,
            from_real_image: true,
        },
        signature: sig,
        avg_rgb: [
            (r_sum / total_px).min(255) as u8,
            (g_sum / total_px).min(255) as u8,
            (b_sum / total_px).min(255) as u8,
        ],
    })
}

fn visual_novelty_against(sig: &[f32; 192], recent: &VecDeque<[f32; 192]>) -> f32 {
    if recent.is_empty() {
        return 1.0;
    }
    let mut max_sim = -1.0f32;
    for prev in recent {
        let mut dot = 0.0f32;
        for i in 0..192 {
            dot += sig[i] * prev[i];
        }
        if dot > max_sim {
            max_sim = dot;
        }
    }
    ((1.0 - max_sim.clamp(-1.0, 1.0)) * 0.5).clamp(0.0, 1.0)
}

#[derive(Debug, Clone)]
pub struct CoverageInputFrame {
    pub recv_unix_ms: u64,
    pub stereo_mono_ns: Option<u64>,
    pub odom: OdomEstimate,
    pub gimbal_yaw_rad: f32,
    pub obstacle_m: Option<f32>,
    pub main_jpeg: Option<Arc<Vec<u8>>>,
    pub stereo_jpeg: Option<Arc<Vec<u8>>>,
    pub main_seq: u64,
    pub stereo_seq: u64,
    pub recording_active: bool,
}

struct MapperInner {
    config: MappingConfig,
    cells: HashMap<(i32, i32), CoverageCell>,
    voxels: HashMap<(i32, i32, i32), SurfaceVoxel>,
    keyframes: Vec<KeyframeMarker>,
    recent_sigs: VecDeque<[f32; 192]>,
    eval_log: Vec<FrameEvalLogEntry>,
    last_pose: LivePoseInfo,
    last_kf_pose: Option<(f32, f32, f32)>, // x, y, cam_yaw
    last_integrated_pose: Option<(f32, f32, f32)>, // x, y, cam_yaw
    stationary_confirm_ticks: u8,
    last_main_seq: u64,
    last_stereo_seq: u64,
    last_motion_sample_pose: Option<(f32, f32, f32)>,
    last_eval_ms: u64,
    seq_counter: u32,
    total_eval_frames: u64,
    useful_frames: u64,
    keyframe_count: u64,
    redundant_frames: u64,
    rejected_frames: u64,
    stereo_depth_frames: u64,
    last_verdict: Option<FrameVerdict>,
    last_quality: FrameQualityMetrics,
    coach_tone: String,
    coach_message: String,
    loaded_base_recording: Option<String>,
    updated_at_ms: u64,
}

impl MapperInner {
    fn new(config: MappingConfig) -> Self {
        Self {
            config,
            cells: HashMap::with_capacity(4096),
            voxels: HashMap::with_capacity(8192),
            keyframes: Vec::with_capacity(512),
            recent_sigs: VecDeque::with_capacity(24),
            eval_log: Vec::with_capacity(1024),
            last_pose: LivePoseInfo::default(),
            last_kf_pose: None,
            last_integrated_pose: None,
            stationary_confirm_ticks: 0,
            last_main_seq: 0,
            last_stereo_seq: 0,
            last_motion_sample_pose: None,
            last_eval_ms: 0,
            seq_counter: 0,
            total_eval_frames: 0,
            useful_frames: 0,
            keyframe_count: 0,
            redundant_frames: 0,
            rejected_frames: 0,
            stereo_depth_frames: 0,
            last_verdict: None,
            last_quality: FrameQualityMetrics::default(),
            coach_tone: "neutral".into(),
            coach_message: "连接 Beni 后移动或开启预览，实时显示已建模区域与未覆盖盲区".into(),
            loaded_base_recording: None,
            updated_at_ms: 0,
        }
    }

    fn clear_map(&mut self) {
        self.cells.clear();
        self.voxels.clear();
        self.keyframes.clear();
        self.recent_sigs.clear();
        self.eval_log.clear();
        self.last_kf_pose = None;
        self.last_integrated_pose = None;
        self.stationary_confirm_ticks = 0;
        self.last_motion_sample_pose = None;
        self.seq_counter = 0;
        self.total_eval_frames = 0;
        self.useful_frames = 0;
        self.keyframe_count = 0;
        self.redundant_frames = 0;
        self.rejected_frames = 0;
        self.stereo_depth_frames = 0;
        self.last_verdict = None;
        self.last_quality = FrameQualityMetrics::default();
        self.loaded_base_recording = None;
        self.coach_tone = "neutral".into();
        self.coach_message = "地图已清空，开始移动机器人或录制以构建覆盖图".into();
    }

    fn clear_eval_log_only(&mut self) {
        self.eval_log.clear();
    }

    /// Minimum observation count required for a 3D stereo voxel to be considered confirmed
    /// (suppresses single-frame matching outliers on blank walls / reflective floors).
    fn min_confirmed_voxel_obs(&self) -> u16 {
        if self.stereo_depth_frames >= 8 {
            3
        } else if self.stereo_depth_frames >= 3 {
            2
        } else {
            1
        }
    }

    fn build_summary(&self, stereo_calib_source: &str, rgb_calib_source: &str) -> CoverageSummary {
        let mut partial_cells = 0usize;
        let mut modeled_cells = 0usize;
        let mut redundant_cells = 0usize;
        for c in self.cells.values() {
            match c.status(&self.config) {
                3 => redundant_cells += 1,
                2 => modeled_cells += 1,
                _ => partial_cells += 1,
            }
        }
        let cell_area = self.config.cell_size_m * self.config.cell_size_m;
        let total_cells = self.cells.len();
        let explored_area_m2 = total_cells as f32 * cell_area;
        // STRICT multi-view modeled coverage: ONLY cells observed from >= modeled_min_sectors (3)
        // distinct angles count toward modeled area & coverage %. Never count single-angle redundant cells!
        let modeled_area_m2 = modeled_cells as f32 * cell_area;
        let partial_area_m2 = partial_cells as f32 * cell_area;
        let redundant_area_m2 = redundant_cells as f32 * cell_area;
        let modeled_coverage_pct = if total_cells > 0 {
            (modeled_cells as f32 * 100.0) / (total_cells as f32)
        } else {
            0.0
        };

        let min_obs = self.min_confirmed_voxel_obs();
        let mut total_voxels = 0usize;
        let mut modeled_voxels = 0usize;
        for v in self.voxels.values() {
            if v.obs_count >= min_obs {
                total_voxels += 1;
                if v.status(&self.config) >= 2 {
                    modeled_voxels += 1;
                }
            }
        }

        let denom = self.total_eval_frames.max(1) as f32;
        let useful_ratio = if self.total_eval_frames > 0 {
            self.useful_frames as f32 / denom
        } else {
            0.0
        };
        let redundant_ratio = if self.total_eval_frames > 0 {
            self.redundant_frames as f32 / denom
        } else {
            0.0
        };
        let rejected_ratio = if self.total_eval_frames > 0 {
            self.rejected_frames as f32 / denom
        } else {
            0.0
        };

        let drift_risk = if self.last_pose.pos_sigma_m > 0.65 || self.last_pose.distance_traveled_m > 90.0 {
            "high"
        } else if self.last_pose.pos_sigma_m > 0.28 || self.last_pose.distance_traveled_m > 35.0 {
            "medium"
        } else {
            "low"
        };

        let dist_from_geofence_origin_m = (self.last_pose.x - self.config.geofence_origin_x)
            .hypot(self.last_pose.y - self.config.geofence_origin_y);
        let outside_geofence = self.config.geofence_radius_m > 0.1
            && dist_from_geofence_origin_m > self.config.geofence_radius_m;

        CoverageSummary {
            profile: self.config.profile,
            cell_size_m: self.config.cell_size_m,
            voxel_size_m: self.config.voxel_size_m,
            record_only: self.config.record_only,
            stereo_depth_ready: self.config.enable_stereo_depth,
            stereo_calib_source: stereo_calib_source.to_string(),
            rgb_calib_source: rgb_calib_source.to_string(),
            stereo_depth_frames: self.stereo_depth_frames,
            total_eval_frames: self.total_eval_frames,
            useful_frames: self.useful_frames,
            keyframe_count: self.keyframe_count,
            redundant_frames: self.redundant_frames,
            rejected_frames: self.rejected_frames,
            useful_ratio,
            redundant_ratio,
            rejected_ratio,
            total_cells,
            partial_cells,
            modeled_cells,
            redundant_cells,
            explored_area_m2,
            modeled_area_m2,
            partial_area_m2,
            redundant_area_m2,
            modeled_coverage_pct,
            total_voxels,
            modeled_voxels,
            drift_risk: drift_risk.to_string(),
            geofence_radius_m: self.config.geofence_radius_m,
            geofence_origin: [self.config.geofence_origin_x, self.config.geofence_origin_y],
            dist_from_geofence_origin_m,
            outside_geofence,
            last_verdict: self.last_verdict,
            last_quality: self.last_quality.clone(),
            coach_tone: self.coach_tone.clone(),
            coach_message: self.coach_message.clone(),
            loaded_base_recording: self.loaded_base_recording.clone(),
            updated_at_ms: self.updated_at_ms,
        }
    }

    fn compute_frontiers(&self) -> Vec<FrontierSuggestion> {
        if self.cells.is_empty() && self.config.geofence_radius_m <= 0.1 {
            return Vec::new();
        }
        let cs = self.config.cell_size_m;
        let rx = self.last_pose.x;
        let ry = self.last_pose.y;
        let ryaw = self.last_pose.yaw;
        let gf_r = self.config.geofence_radius_m;
        let gf_ox = self.config.geofence_origin_x;
        let gf_oy = self.config.geofence_origin_y;
        let max_step = if matches!(self.config.profile, SceneProfile::Outdoor) {
            3.0f32
        } else {
            1.5f32
        };
        let min_step = if matches!(self.config.profile, SceneProfile::Outdoor) {
            1.0f32
        } else {
            0.75f32
        };

        // Group ALL under-modeled cells (status == 1 OR status == 3, i.e., sectors < modeled_min_sectors)
        // into coarse 4x4 clusters so single-view over-sampled areas still get revisited from new angles!
        let mut buckets: HashMap<(i32, i32), (f32, f32, u32, u32, u32)> = HashMap::new();
        for (&(ix, iy), cell) in &self.cells {
            let st = cell.status(&self.config);
            if st == 2 {
                continue;
            }
            let sectors = cell.dir_mask.count_ones();
            if sectors >= self.config.modeled_min_sectors as u32 {
                continue;
            }
            let has_unexplored_neighbor = [
                (ix + 1, iy),
                (ix - 1, iy),
                (ix, iy + 1),
                (ix, iy - 1),
            ]
            .iter()
            .any(|k| !self.cells.contains_key(k));
            let bx = ix.div_euclid(4);
            let by = iy.div_euclid(4);
            let entry = buckets.entry((bx, by)).or_insert((0.0, 0.0, 0, 0, 0));
            entry.0 += (ix as f32 + 0.5) * cs;
            entry.1 += (iy as f32 + 0.5) * cs;
            entry.2 += 1;
            entry.3 += sectors;
            if has_unexplored_neighbor {
                entry.4 += 1;
            }
        }

        let mut scored: Vec<(f32, FrontierSuggestion)> = Vec::new();
        for (sx, sy, cnt, sec_sum, edge_cnt) in buckets.into_values() {
            if cnt < 2 {
                continue;
            }
            let cx = sx / cnt as f32;
            let cy = sy / cnt as f32;
            if gf_r > 0.1 && (cx - gf_ox).hypot(cy - gf_oy) > gf_r {
                continue;
            }
            let dx = cx - rx;
            let dy = cy - ry;
            let dist_m = dx.hypot(dy);
            if dist_m < 0.45 {
                continue;
            }
            let world_bearing = dy.atan2(dx);
            let rel = wrap_angle_rad(world_bearing - ryaw);
            let rel_deg = rel.to_degrees();
            let recommended_turn_deg = (-rel_deg).round();
            let recommended_step_m = ((dist_m * 0.78).clamp(min_step, max_step) * 10.0).round() / 10.0;
            let avg_sec = ((sec_sum as f32 / cnt as f32).round() as u8).max(1);
            let dir_word = relative_dir_zh(rel_deg);
            let hint = if edge_cnt >= 2 {
                format!("{dir_word} {dist_m:.1}m · 仅 {avg_sec} 视角边界盲区，建议大步推进 {recommended_step_m:.1}m")
            } else {
                format!("{dir_word} {dist_m:.1}m · 仅 {avg_sec} 视角，需换侧补拍多视角")
            };
            // Favor larger, lower-sector, outer-ring clusters (1.2m..geofence_radius) over hovering near origin
            let sector_weight = if avg_sec <= 1 { 1.8 } else { 1.0 };
            let edge_bonus = if edge_cnt >= 2 { 1.35 } else { 1.0 };
            let dist_weight = if dist_m >= 1.1 && dist_m <= 4.5 {
                1.35
            } else if dist_m < 0.8 {
                0.55
            } else {
                1.0 / (1.0 + (dist_m - 4.5).max(0.0) * 0.18)
            };
            let score = (cnt as f32) * sector_weight * edge_bonus * dist_weight;
            scored.push((
                score,
                FrontierSuggestion {
                    x: cx,
                    y: cy,
                    dist_m,
                    rel_bearing_deg: rel_deg,
                    recommended_turn_deg,
                    recommended_step_m,
                    sector_count: avg_sec,
                    cluster_cells: cnt,
                    hint,
                },
            ));
        }

        // When a geofence is configured, probe 8 outer-ring sectors inside the geofence so
        // completely unexplored quadrants behind tables/chairs always surface as top exploration targets!
        if gf_r >= 1.5 {
            let probe_r = (gf_r * 0.72).clamp(1.2, gf_r - 0.35);
            let inv_cs = 1.0 / cs;
            for si in 0..8 {
                let ang = (si as f32) * (TAU as f32 / 8.0);
                let px = gf_ox + probe_r * ang.cos();
                let py = gf_oy + probe_r * ang.sin();
                let pix = (px * inv_cs).floor() as i32;
                let piy = (py * inv_cs).floor() as i32;
                let mut seen_nearby = 0u32;
                for ox in -2..=2 {
                    for oy in -2..=2 {
                        if self.cells.contains_key(&(pix + ox, piy + oy)) {
                            seen_nearby += 1;
                        }
                    }
                }
                if seen_nearby <= 3 {
                    let dx = px - rx;
                    let dy = py - ry;
                    let dist_m = dx.hypot(dy);
                    if dist_m >= 0.85 {
                        let world_bearing = dy.atan2(dx);
                        let rel = wrap_angle_rad(world_bearing - ryaw);
                        let rel_deg = rel.to_degrees();
                        let recommended_turn_deg = (-rel_deg).round();
                        let recommended_step_m =
                            ((dist_m * 0.75).clamp(min_step, max_step) * 10.0).round() / 10.0;
                        let dir_word = relative_dir_zh(rel_deg);
                        scored.push((
                            32.0 + (gf_r - dist_m * 0.2).max(0.0),
                            FrontierSuggestion {
                                x: px,
                                y: py,
                                dist_m,
                                rel_bearing_deg: rel_deg,
                                recommended_turn_deg,
                                recommended_step_m,
                                sector_count: 0,
                                cluster_cells: 16,
                                hint: format!("{dir_word} {dist_m:.1}m · 围栏内未探索盲区，建议绕过障碍前往推进 {recommended_step_m:.1}m"),
                            },
                        ));
                    }
                }
            }
        }

        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

        // Greedily pick up to 8 spatially diverse frontiers (>= 0.85m apart) so the AI has multiple
        // directions to choose from when one route is blocked by tables/chairs.
        let mut out: Vec<FrontierSuggestion> = Vec::with_capacity(8);
        for (_, cand) in scored {
            let too_close = out
                .iter()
                .any(|e| (e.x - cand.x).hypot(e.y - cand.y) < 0.85);
            if too_close {
                continue;
            }
            out.push(cand);
            if out.len() >= 8 {
                break;
            }
        }
        out
    }
}

fn wrap_angle_rad(a: f32) -> f32 {
    let mut r = (a + PI as f32) % (TAU as f32);
    if r < 0.0 {
        r += TAU as f32;
    }
    r - PI as f32
}

fn relative_dir_zh(rel_deg: f32) -> &'static str {
    if rel_deg.abs() <= 25.0 {
        "正前方"
    } else if rel_deg > 25.0 && rel_deg <= 75.0 {
        "左前方"
    } else if rel_deg > 75.0 && rel_deg <= 125.0 {
        "左侧"
    } else if rel_deg > 125.0 {
        "左后方"
    } else if rel_deg < -25.0 && rel_deg >= -75.0 {
        "右前方"
    } else if rel_deg < -75.0 && rel_deg >= -125.0 {
        "右侧"
    } else {
        "右后方"
    }
}

fn quat_rotate_vec(q: [f64; 4], v: [f64; 3]) -> [f64; 3] {
    // OdomEstimate.quat is [w, x, y, z]
    let [w, qx, qy, qz] = q;
    let norm = (w * w + qx * qx + qy * qy + qz * qz).sqrt();
    if !norm.is_finite() || norm < 1e-6 {
        return v;
    }
    let (w, x, y, z) = (w / norm, qx / norm, qy / norm, qz / norm);
    let tx = 2.0 * (y * v[2] - z * v[1]);
    let ty = 2.0 * (z * v[0] - x * v[2]);
    let tz = 2.0 * (x * v[1] - y * v[0]);
    [
        v[0] + w * tx + (y * tz - z * ty),
        v[1] + w * ty + (z * tx - x * tz),
        v[2] + w * tz + (x * ty - y * tx),
    ]
}

fn azimuth_sector(from_x: f32, from_y: f32, to_x: f32, to_y: f32) -> u8 {
    let ang = (from_y - to_y).atan2(from_x - to_x);
    let norm = ((ang + PI as f32) / (TAU as f32)).clamp(0.0, 0.99999);
    ((norm * 8.0) as u8) & 7
}

pub struct CoverageMapper {
    lut: Arc<StereoRectifyLut>,
    rgb_proj: Arc<RgbProjector>,
    inner: RwLock<MapperInner>,
}

impl CoverageMapper {
    pub fn new() -> Arc<Self> {
        let lut = Arc::new(StereoRectifyLut::load_auto());
        let rgb_proj = Arc::new(RgbProjector::load_auto());
        let inner = MapperInner::new(MappingConfig::default());
        Arc::new(Self {
            lut,
            rgb_proj,
            inner: RwLock::new(inner),
        })
    }

    pub fn config(&self) -> MappingConfig {
        self.inner
            .read()
            .map(|g| g.config.clone())
            .unwrap_or_default()
    }

    pub fn update_config(&self, patch: MappingConfigPatch) -> MappingConfig {
        let Ok(mut g) = self.inner.write() else {
            return MappingConfig::default();
        };
        let prev_cell = g.config.cell_size_m;
        let prev_voxel = g.config.voxel_size_m;

        if let Some(p) = patch.profile {
            if p != g.config.profile {
                let keep_record_only = g.config.record_only;
                let keep_stereo = g.config.enable_stereo_depth;
                let keep_gf_r = g.config.geofence_radius_m;
                let keep_gf_ox = g.config.geofence_origin_x;
                let keep_gf_oy = g.config.geofence_origin_y;
                g.config = MappingConfig::for_profile(p);
                g.config.record_only = keep_record_only;
                g.config.enable_stereo_depth = keep_stereo;
                g.config.geofence_radius_m = keep_gf_r;
                g.config.geofence_origin_x = keep_gf_ox;
                g.config.geofence_origin_y = keep_gf_oy;
            }
        }
        if let Some(cs) = patch.cell_size_m {
            g.config.cell_size_m = cs.clamp(0.10, 2.0);
        }
        if let Some(vs) = patch.voxel_size_m {
            g.config.voxel_size_m = vs.clamp(0.04, 1.0);
        }
        if let Some(r) = patch.max_frustum_range_m {
            g.config.max_frustum_range_m = r.clamp(1.5, 25.0);
        }
        if let Some(sd) = patch.stereo_max_depth_m {
            g.config.stereo_max_depth_m = sd.clamp(1.5, 8.0);
        }
        if let Some(en) = patch.enable_stereo_depth {
            g.config.enable_stereo_depth = en;
        }
        if let Some(ro) = patch.record_only {
            g.config.record_only = ro;
        }
        if let Some(gf_r) = patch.geofence_radius_m {
            g.config.geofence_radius_m = if gf_r <= 0.05 { 0.0 } else { gf_r.clamp(1.0, 200.0) };
        }
        if patch.anchor_geofence_here == Some(true) {
            g.config.geofence_origin_x = g.last_pose.x;
            g.config.geofence_origin_y = g.last_pose.y;
        }

        // Grid resolution change invalidates integer cell/voxel coordinates
        if (g.config.cell_size_m - prev_cell).abs() > 1e-4
            || (g.config.voxel_size_m - prev_voxel).abs() > 1e-4
        {
            g.clear_map();
            g.coach_message = match g.config.profile {
                SceneProfile::Indoor => {
                    format!(
                        "已切换室内精细模式（覆盖网格 {:.2}m / 3D 真彩点云 {:.2}m）",
                        g.config.cell_size_m, g.config.voxel_size_m
                    )
                }
                SceneProfile::Outdoor => {
                    format!(
                        "已切换室外大场景模式（覆盖网格 {:.2}m / 视锥 {:.1}m）",
                        g.config.cell_size_m, g.config.max_frustum_range_m
                    )
                }
            };
        }
        g.config.clone()
    }

    pub fn reset(&self) -> CoverageSummary {
        if let Ok(mut g) = self.inner.write() {
            g.clear_map();
            return g.build_summary(&self.lut.source_label, &self.rgb_proj.source_label);
        }
        CoverageSummary::default()
    }

    pub fn prepare_for_recording(&self, keep_existing_map: bool) {
        if let Ok(mut g) = self.inner.write() {
            if !keep_existing_map {
                g.clear_map();
            } else {
                g.clear_eval_log_only();
            }
        }
    }

    pub fn summary(&self) -> CoverageSummary {
        self.inner
            .read()
            .map(|g| g.build_summary(&self.lut.source_label, &self.rgb_proj.source_label))
            .unwrap_or_default()
    }

    /// Process one sampled observation tick (blocking CPU work — call from `spawn_blocking`).
    pub fn process_sample(&self, input: CoverageInputFrame) {
        let (cfg, prev_main_seq, prev_stereo_seq) = {
            let Ok(g) = self.inner.read() else {
                return;
            };
            (g.config.clone(), g.last_main_seq, g.last_stereo_seq)
        };

        let pose = LivePoseInfo {
            x: input.odom.x as f32,
            y: input.odom.y as f32,
            z: input.odom.z as f32,
            roll: input.odom.roll as f32,
            pitch: input.odom.pitch as f32,
            yaw: input.odom.yaw as f32,
            gimbal_yaw: input.gimbal_yaw_rad,
            cam_yaw: wrap_angle_rad(input.odom.yaw as f32 + input.gimbal_yaw_rad),
            obstacle_m: input.obstacle_m,
            speed_ms: (input.odom.vx.hypot(input.odom.vy)) as f32,
            yaw_rate_rads: input.odom.wz as f32,
            slip_detected: input.odom.slip_detected,
            pos_sigma_m: (input.odom.pose_cov_diag[0]
                .max(input.odom.pose_cov_diag[1])
                .max(0.0)
                .sqrt()) as f32,
            distance_traveled_m: input.odom.distance_traveled_m as f32,
        };

        if cfg.record_only && !input.recording_active {
            if let Ok(mut g) = self.inner.write() {
                g.last_pose = pose;
            }
            return;
        }

        // Decode newly arrived JPEG frames outside the state lock
        let has_new_main = input.main_jpeg.is_some() && input.main_seq != prev_main_seq;
        let has_new_stereo = input.stereo_jpeg.is_some() && input.stereo_seq != prev_stereo_seq;

        let mut img_analysis: Option<DecodedImageAnalysis> = None;
        let mut stereo_3d_pts: Vec<[f32; 6]> = Vec::new();
        let mut stereo_col_depths: Option<Vec<f32>> = None;

        // Decode main RGB once so it serves both image quality gating and true-RGB projection
        // onto triangulated monochrome stereo 3D points.
        let need_main_decode = has_new_main
            || (has_new_stereo && cfg.enable_stereo_depth && input.main_jpeg.is_some());
        let main_decoded = if need_main_decode {
            input.main_jpeg.as_ref().and_then(|jpeg| decode_jpeg_rgb(jpeg))
        } else {
            None
        };

        if has_new_main {
            if let Some((ref rgb, w, h)) = main_decoded {
                img_analysis = analyze_rgb_quality(rgb, w, h, h, "main_rgb");
            }
        }

        if has_new_stereo {
            if let Some(ref jpeg) = input.stereo_jpeg {
                if let Some((rgb, w, h)) = decode_jpeg_rgb(jpeg) {
                    if img_analysis.is_none() {
                        let eye_h = if h >= 960 { h / 2 } else { h };
                        img_analysis = analyze_rgb_quality(&rgb, w, eye_h, eye_h, "stereo_left");
                    }
                    if cfg.enable_stereo_depth {
                        let main_ref = main_decoded
                            .as_ref()
                            .map(|(mrgb, mw, mh)| (mrgb.as_slice(), *mw, *mh));
                        if let Some((pts, col_d)) = self.lut.triangulate_stacked_rgb(
                            &rgb,
                            w,
                            h,
                            cfg.stereo_max_depth_m,
                            main_ref,
                            &self.rgb_proj,
                            input.gimbal_yaw_rad,
                        ) {
                            stereo_3d_pts = pts;
                            stereo_col_depths = Some(col_d);
                        }
                    }
                }
            }
        }

        let mut g = match self.inner.write() {
            Ok(lock) => lock,
            Err(_) => return,
        };
        g.last_pose = pose.clone();
        g.last_main_seq = input.main_seq;
        g.last_stereo_seq = input.stereo_seq;

        // If no new real camera image arrived, only evaluate when in telemetry/mock mode
        // and the robot moved or rotated enough (or once per 1.2s while actively recording).
        if img_analysis.is_none() && stereo_3d_pts.is_empty() {
            let moved = g
                .last_motion_sample_pose
                .map(|(lx, ly, lyaw)| {
                    (pose.x - lx).hypot(pose.y - ly) >= cfg.cell_size_m * 0.45
                        || wrap_angle_rad(pose.cam_yaw - lyaw).abs() >= 0.14
                })
                .unwrap_or(true);
            let stale_rec =
                input.recording_active && input.recv_unix_ms.saturating_sub(g.last_eval_ms) >= 900;
            if !moved && !stale_rec {
                return;
            }
            g.last_motion_sample_pose = Some((pose.x, pose.y, pose.cam_yaw));
        }

        g.last_eval_ms = input.recv_unix_ms;
        g.seq_counter = g.seq_counter.wrapping_add(1);
        let seq_now = g.seq_counter;

        // Compute kinematic pose novelty against last retained keyframe
        let (trans_delta, rot_delta_deg) = g
            .last_kf_pose
            .map(|(kx, ky, kyaw)| {
                (
                    (pose.x - kx).hypot(pose.y - ky),
                    wrap_angle_rad(pose.cam_yaw - kyaw).abs().to_degrees(),
                )
            })
            .unwrap_or((999.0, 180.0));

        let mut quality = if let Some(ref ana) = img_analysis {
            let mut m = ana.metrics.clone();
            m.visual_novelty = visual_novelty_against(&ana.signature, &g.recent_sigs);
            m
        } else {
            // Telemetry-only / Mock fallback quality estimate derived from kinematics
            let blur_pen = (pose.yaw_rate_rads.abs() * 35.0 + pose.speed_ms * 12.0).min(65.0);
            FrameQualityMetrics {
                source: "odom_sim".into(),
                width: 0,
                height: 0,
                sharpness: (82.0 - blur_pen).clamp(15.0, 92.0),
                overexposed_pct: 0.0,
                underexposed_pct: 0.0,
                luma_mean: 128.0,
                contrast: 42.0,
                visual_novelty: ((trans_delta / cfg.keyframe_trans_m.max(0.1)) * 0.55
                    + (rot_delta_deg / cfg.keyframe_rot_deg.max(1.0)) * 0.45)
                    .clamp(0.0, 1.0),
                from_real_image: false,
            }
        };

        // Pre-classify hard quality rejections (blur / bad exposure / slip)
        let hard_reject = if pose.slip_detected || pose.yaw_rate_rads.abs() > 2.4 {
            Some(FrameVerdict::SlipOrShock)
        } else if quality.from_real_image
            && (quality.overexposed_pct > 22.0
                || quality.underexposed_pct > 45.0
                || quality.contrast < 8.5)
        {
            Some(FrameVerdict::BadExposure)
        } else if (quality.from_real_image && quality.sharpness < 16.0)
            || (!quality.from_real_image && pose.yaw_rate_rads.abs() > 1.75)
        {
            Some(FrameVerdict::Blurry)
        } else {
            None
        };

        let sample_rgb = img_analysis
            .as_ref()
            .map(|a| a.avg_rgb)
            .unwrap_or([125, 162, 152]);

        let mut new_cells = 0u32;
        let mut new_sectors = 0u32;
        let mut new_voxels = 0u32;
        let mut redundant_cell_hits = 0u32;
        let mut total_ray_hits = 0u32;

        // Detect stationary ticks (waiting/thinking/loitering) so we NEVER hallucinate new
        // noisy voxels or flood floor cells with fake pink redundancy while parked!
        let (step_trans, step_rot_deg) = g
            .last_integrated_pose
            .map(|(lx, ly, lyaw)| {
                (
                    (pose.x - lx).hypot(pose.y - ly),
                    wrap_angle_rad(pose.cam_yaw - lyaw).abs().to_degrees(),
                )
            })
            .unwrap_or((999.0, 180.0));
        let is_stationary_tick = g.last_integrated_pose.is_some()
            && step_trans < 0.05
            && step_rot_deg < 3.5
            && quality.visual_novelty < 0.12;

        let (wz_min, wz_max) = match cfg.profile {
            SceneProfile::Indoor => (0.04f32, 2.25f32),
            SceneProfile::Outdoor => (-0.15f32, 4.5f32),
        };
        let stereo_pose_stable = pose.yaw_rate_rads.abs() <= 0.85;

        // Only integrate spatial coverage when the frame is NOT hard-rejected
        if hard_reject.is_none() {
            if is_stationary_tick {
                // During the first 2 sharp stationary ticks after arriving at a new pose
                // (Move-Pause-Scan), confirm ALREADY-OBSERVED stereo voxels so real furniture/walls
                // reach multi-frame consistency (`obs_count >= 3`) while creating ZERO new noise
                // voxels and ZERO fake redundancy hits on floor cells!
                if g.stationary_confirm_ticks < 2 && !stereo_3d_pts.is_empty() && stereo_pose_stable {
                    g.stationary_confirm_ticks = g.stationary_confirm_ticks.saturating_add(1);
                    g.stereo_depth_frames += 1;
                    let inv_vs = 1.0 / cfg.voxel_size_m;
                    let q = input.odom.quat;
                    let tx = input.odom.x;
                    let ty = input.odom.y;
                    let tz = input.odom.z;
                    for pt in &stereo_3d_pts {
                        let p_body = [
                            pt[2] as f64 + 0.06,
                            -(pt[0] as f64) + 0.03,
                            -(pt[1] as f64) + 0.20,
                        ];
                        let p_w = quat_rotate_vec(q, p_body);
                        let wx = (p_w[0] + tx) as f32;
                        let wy = (p_w[1] + ty) as f32;
                        let wz = (p_w[2] + tz) as f32;
                        if !wx.is_finite() || !wy.is_finite() || !wz.is_finite() || wz < wz_min || wz > wz_max {
                            continue;
                        }
                        let vx = (wx * inv_vs).floor() as i32;
                        let vy = (wy * inv_vs).floor() as i32;
                        let vz = (wz * inv_vs).floor() as i32;
                        if let Some(vox) = g.voxels.get_mut(&(vx, vy, vz)) {
                            vox.obs_count = vox.obs_count.saturating_add(1);
                            if vox.color_cnt < 256 {
                                vox.r_sum += pt[3] as u32;
                                vox.g_sum += pt[4] as u32;
                                vox.b_sum += pt[5] as u32;
                                vox.color_cnt += 1;
                            }
                            vox.last_seen_seq = seq_now;
                        }
                    }
                }
            } else {
                g.last_integrated_pose = Some((pose.x, pose.y, pose.cam_yaw));
                g.stationary_confirm_ticks = 0;

                // 1. Real 3D stereo depth voxel back-projection (if stereo depth points available & pose stable)
                if !stereo_3d_pts.is_empty() && stereo_pose_stable {
                    g.stereo_depth_frames += 1;
                    let vs = cfg.voxel_size_m;
                    let inv_vs = 1.0 / vs;
                    let q = input.odom.quat;
                    let tx = input.odom.x;
                    let ty = input.odom.y;
                    let tz = input.odom.z;

                    for pt in &stereo_3d_pts {
                        // OpenCV cam (+X right, +Y down, +Z fwd) -> Beni REP-103 body (+X fwd, +Y left, +Z up)
                        let p_body = [
                            pt[2] as f64 + 0.06,
                            -(pt[0] as f64) + 0.03,
                            -(pt[1] as f64) + 0.20,
                        ];
                        let p_w = quat_rotate_vec(q, p_body);
                        let wx = (p_w[0] + tx) as f32;
                        let wy = (p_w[1] + ty) as f32;
                        let wz = (p_w[2] + tz) as f32;
                        if !wx.is_finite() || !wy.is_finite() || !wz.is_finite() || wz < wz_min || wz > wz_max {
                            continue;
                        }
                        let vx = (wx * inv_vs).floor() as i32;
                        let vy = (wy * inv_vs).floor() as i32;
                        let vz = (wz * inv_vs).floor() as i32;

                        let sector = azimuth_sector(pose.x, pose.y, wx, wy);
                        let bit = 1u8 << sector;
                        if let Some(vox) = g.voxels.get_mut(&(vx, vy, vz)) {
                            if (vox.dir_mask & bit) == 0 {
                                vox.dir_mask |= bit;
                                new_sectors += 1;
                            }
                            vox.obs_count = vox.obs_count.saturating_add(1);
                            if vox.color_cnt < 256 {
                                vox.r_sum += pt[3] as u32;
                                vox.g_sum += pt[4] as u32;
                                vox.b_sum += pt[5] as u32;
                                vox.color_cnt += 1;
                            }
                            vox.last_seen_seq = seq_now;
                        } else if g.voxels.len() < MAX_3D_VOXELS {
                            g.voxels.insert(
                                (vx, vy, vz),
                                SurfaceVoxel {
                                    dir_mask: bit,
                                    obs_count: 1,
                                    r_sum: pt[3] as u32,
                                    g_sum: pt[4] as u32,
                                    b_sum: pt[5] as u32,
                                    color_cnt: 1,
                                    last_seen_seq: seq_now,
                                },
                            );
                            new_voxels += 1;
                        }
                    }
                } else if stereo_3d_pts.is_empty() {
                    if let Some(obs_m) = pose.obstacle_m.filter(|d| *d >= 0.35 && *d <= cfg.max_frustum_range_m) {
                        // Fallback synthetic surface arc at obstacle_dis when stereo video is absent (e.g., Mock mode)
                        let vs = cfg.voxel_size_m;
                        let inv_vs = 1.0 / vs;
                        for ang_i in -3i32..=3i32 {
                            let a = pose.cam_yaw + (ang_i as f32) * 0.11;
                            let wx = pose.x + obs_m * a.cos();
                            let wy = pose.y + obs_m * a.sin();
                            let sector = azimuth_sector(pose.x, pose.y, wx, wy);
                            let bit = 1u8 << sector;
                            for z_step in 1..=3 {
                                let wz = z_step as f32 * vs + 0.05;
                                let key = (
                                    (wx * inv_vs).floor() as i32,
                                    (wy * inv_vs).floor() as i32,
                                    (wz * inv_vs).floor() as i32,
                                );
                                if let Some(vox) = g.voxels.get_mut(&key) {
                                    vox.dir_mask |= bit;
                                    vox.obs_count = vox.obs_count.saturating_add(1);
                                    vox.last_seen_seq = seq_now;
                                } else if g.voxels.len() < MAX_3D_VOXELS {
                                    g.voxels.insert(
                                        key,
                                        SurfaceVoxel {
                                            dir_mask: bit,
                                            obs_count: 1,
                                            r_sum: sample_rgb[0] as u32,
                                            g_sum: sample_rgb[1] as u32,
                                            b_sum: sample_rgb[2] as u32,
                                            color_cnt: 1,
                                            last_seen_seq: seq_now,
                                        },
                                    );
                                    new_voxels += 1;
                                }
                            }
                        }
                    }
                }

                // 2. 2D multi-view frustum raycasting (main RGB ~90 deg HFOV; stereo ~100 deg HFOV)
                let cs = cfg.cell_size_m;
                let inv_cs = 1.0 / cs;
                let half_fov = if stereo_col_depths.is_some() {
                    0.86f32 // ~98 deg stereo
                } else {
                    0.78f32 // ~90 deg main RGB
                };
                let n_rays = 23usize;
                let step = (cs * 0.72).max(0.12);
                let mut visited_this_frame: HashMap<(i32, i32), f32> = HashMap::with_capacity(96);

                for ri in 0..n_rays {
                    let frac = (ri as f32) / ((n_rays - 1) as f32);
                    let rel_ang = -half_fov + frac * (2.0 * half_fov);
                    let ray_ang = pose.cam_yaw + rel_ang;

                    let mut ray_max = cfg.max_frustum_range_m;
                    if let Some(ref col_d) = stereo_col_depths {
                        // Note: left of image (+rel_ang in REP-103) corresponds to small x column
                        let col_idx = (((1.0 - frac) * (col_d.len().saturating_sub(1)) as f32).round()
                            as usize)
                            .min(col_d.len().saturating_sub(1));
                        let c0 = col_idx.saturating_sub(3);
                        let c1 = (col_idx + 3).min(col_d.len() - 1);
                        let mut best_d = f32::INFINITY;
                        for &d in &col_d[c0..=c1] {
                            if d < best_d {
                                best_d = d;
                            }
                        }
                        if best_d.is_finite() {
                            ray_max = best_d.min(cfg.max_frustum_range_m);
                        }
                    } else if let Some(obs_m) = pose.obstacle_m {
                        if rel_ang.abs() < 0.35 && obs_m > 0.25 {
                            ray_max = ray_max.min(obs_m + cs * 0.6);
                        }
                    }

                    let ca = ray_ang.cos();
                    let sa = ray_ang.sin();
                    let mut dist = 0.25f32;
                    while dist <= ray_max {
                        let wx = pose.x + dist * ca;
                        let wy = pose.y + dist * sa;
                        let ix = (wx * inv_cs).floor() as i32;
                        let iy = (wy * inv_cs).floor() as i32;
                        visited_this_frame
                            .entry((ix, iy))
                            .and_modify(|prev| {
                                if dist < *prev {
                                    *prev = dist;
                                }
                            })
                            .or_insert(dist);
                        dist += step;
                    }
                }

                // Also stamp robot's own footprint cell so trajectory origin is covered
                let rix = (pose.x * inv_cs).floor() as i32;
                let riy = (pose.y * inv_cs).floor() as i32;
                visited_this_frame.entry((rix, riy)).or_insert(0.2);

                let pose_moved_enough = trans_delta >= cfg.keyframe_trans_m * 0.45
                    || rot_delta_deg >= cfg.keyframe_rot_deg * 0.45;

                for ((ix, iy), dist) in visited_this_frame {
                    total_ray_hits += 1;
                    let cx = (ix as f32 + 0.5) * cs;
                    let cy = (iy as f32 + 0.5) * cs;
                    let sector = azimuth_sector(pose.x, pose.y, cx, cy);
                    let bit = 1u8 << sector;
                    let dist_dm = (dist * 10.0).clamp(1.0, 60000.0) as u16;

                    if let Some(cell) = g.cells.get_mut(&(ix, iy)) {
                        let is_new_sector = (cell.dir_mask & bit) == 0;
                        if is_new_sector {
                            cell.dir_mask |= bit;
                            cell.good_views = cell.good_views.saturating_add(1);
                            new_sectors += 1;
                        } else if pose_moved_enough
                            && (cell.good_views < cfg.modeled_min_views
                                || dist_dm + 4 < cell.min_dist_dm)
                        {
                            cell.good_views = cell.good_views.saturating_add(1);
                        } else {
                            cell.redundant_hits = cell.redundant_hits.saturating_add(1);
                            redundant_cell_hits += 1;
                        }
                        if dist_dm < cell.min_dist_dm {
                            cell.min_dist_dm = dist_dm;
                        }
                        if cell.color_cnt < 64 {
                            cell.r_sum += sample_rgb[0] as u32;
                            cell.g_sum += sample_rgb[1] as u32;
                            cell.b_sum += sample_rgb[2] as u32;
                            cell.color_cnt += 1;
                        }
                    } else if g.cells.len() < MAX_2D_CELLS {
                        let mut cell = CoverageCell::new();
                        cell.dir_mask = bit;
                        cell.good_views = 1;
                        cell.min_dist_dm = dist_dm;
                        cell.r_sum = sample_rgb[0] as u32;
                        cell.g_sum = sample_rgb[1] as u32;
                        cell.b_sum = sample_rgb[2] as u32;
                        cell.color_cnt = 1;
                        g.cells.insert((ix, iy), cell);
                        new_cells += 1;
                        new_sectors += 1;
                    }
                }
            }
        }

        // Final usefulness verdict combining quality gate + stationary gate + spatial/visual novelty
        let redundant_frac = if total_ray_hits > 0 {
            redundant_cell_hits as f32 / total_ray_hits as f32
        } else {
            0.0
        };
        let pose_is_new_kf =
            trans_delta >= cfg.keyframe_trans_m || rot_delta_deg >= cfg.keyframe_rot_deg;

        let verdict = if let Some(rej) = hard_reject {
            rej
        } else if is_stationary_tick {
            FrameVerdict::Redundant
        } else if new_cells >= 3
            || (pose_is_new_kf && (new_sectors >= 4 || new_voxels >= 25 || quality.visual_novelty >= 0.14))
        {
            FrameVerdict::KeepKeyframe
        } else if new_cells > 0 || new_sectors >= 3 || (pose_is_new_kf && new_voxels >= 8) {
            FrameVerdict::KeepSupport
        } else if redundant_frac >= 0.72 || (!pose_is_new_kf && quality.visual_novelty < 0.08) {
            FrameVerdict::Redundant
        } else {
            FrameVerdict::KeepSupport
        };

        if matches!(verdict, FrameVerdict::KeepKeyframe) {
            g.last_kf_pose = Some((pose.x, pose.y, pose.cam_yaw));
            if let Some(ref ana) = img_analysis {
                if g.recent_sigs.len() >= 24 {
                    g.recent_sigs.pop_front();
                }
                g.recent_sigs.push_back(ana.signature);
            }
        }

        // Update counters
        g.total_eval_frames += 1;
        match verdict {
            FrameVerdict::KeepKeyframe => {
                g.useful_frames += 1;
                g.keyframe_count += 1;
            }
            FrameVerdict::KeepSupport => {
                g.useful_frames += 1;
            }
            FrameVerdict::Redundant => {
                g.redundant_frames += 1;
            }
            FrameVerdict::Blurry | FrameVerdict::BadExposure | FrameVerdict::SlipOrShock => {
                g.rejected_frames += 1;
            }
        }

        let eval_id = g.total_eval_frames;

        // Record visual keyframe marker (always store keyframes + sampled rejected/redundant flags)
        let should_store_marker = matches!(verdict, FrameVerdict::KeepKeyframe)
            || verdict.is_rejected()
            || (matches!(verdict, FrameVerdict::Redundant) && eval_id % 4 == 0);
        if should_store_marker {
            if g.keyframes.len() >= MAX_STORED_KEYFRAMES {
                // Keep spatial diversity by thinning the oldest half
                let mut thinned = Vec::with_capacity(MAX_STORED_KEYFRAMES);
                for (i, item) in g.keyframes.iter().enumerate() {
                    if i % 2 == 0 || i > MAX_STORED_KEYFRAMES / 2 {
                        thinned.push(item.clone());
                    }
                }
                g.keyframes = thinned;
            }
            g.keyframes.push(KeyframeMarker {
                id: eval_id,
                ts_ms: input.recv_unix_ms,
                x: pose.x,
                y: pose.y,
                z: pose.z,
                yaw: pose.yaw,
                cam_yaw: pose.cam_yaw,
                verdict,
                sharpness: quality.sharpness,
                new_cells,
                new_voxels,
            });
        }

        if g.eval_log.len() < MAX_EVAL_LOG {
            g.eval_log.push(FrameEvalLogEntry {
                eval_idx: eval_id,
                recv_unix_ms: input.recv_unix_ms,
                stereo_mono_ns: input.stereo_mono_ns,
                x: pose.x,
                y: pose.y,
                z: pose.z,
                yaw: pose.yaw,
                cam_yaw: pose.cam_yaw,
                verdict,
                keep: verdict.is_useful(),
                sharpness: quality.sharpness,
                overexposed_pct: quality.overexposed_pct,
                underexposed_pct: quality.underexposed_pct,
                visual_novelty: quality.visual_novelty,
                slip_detected: pose.slip_detected,
                new_cells,
                new_sectors,
                new_voxels,
                source: quality.source.clone(),
            });
        }

        // Compose live human-readable coaching hint
        let (tone, msg) = match verdict {
            FrameVerdict::KeepKeyframe => (
                "ok",
                if new_voxels > 0 {
                    format!("✓ 高价值新视角 · 新增 +{new_cells} 覆盖格 / +{new_voxels} 3D体素（清晰度 {:.0}）", quality.sharpness)
                } else {
                    format!("✓ 高价值新视角 · 新增 +{new_cells} 覆盖格 / +{new_sectors} 视角扇区", )
                },
            ),
            FrameVerdict::KeepSupport => (
                "info",
                format!("○ 有效补充视角 · 补齐 +{new_sectors} 方位观测（清晰度 {:.0}）", quality.sharpness),
            ),
            FrameVerdict::Redundant => (
                "warn",
                "⚠ 当前区域视角重复较多，建议向前推进或转动云台补拍未建模死角".to_string(),
            ),
            FrameVerdict::Blurry => (
                "danger",
                format!("✕ 画面模糊（清晰度 {:.0}），请放慢车速或转向速度", quality.sharpness),
            ),
            FrameVerdict::BadExposure => (
                "danger",
                if quality.overexposed_pct > 22.0 {
                    format!("✕ 画面过曝（{:.0}% 像素过曝），建议避开强光直射或调低曝光", quality.overexposed_pct)
                } else {
                    format!("✕ 画面过暗或缺乏纹理（欠曝 {:.0}%），请改善光照", quality.underexposed_pct)
                },
            ),
            FrameVerdict::SlipOrShock => (
                "danger",
                "✕ 检测到轮子打滑或剧烈旋转，当前段位姿可信度低，建议停顿 1 秒稳定".to_string(),
            ),
        };

        // Append outdoor drift advisory when distance or sigma gets large
        let final_msg = if matches!(cfg.profile, SceneProfile::Outdoor) && pose.distance_traveled_m > 50.0 {
            format!("{msg} · 室外里程 {:.0}m，建议适时回环", pose.distance_traveled_m)
        } else {
            msg
        };

        quality.visual_novelty = quality.visual_novelty.clamp(0.0, 1.0);
        g.last_verdict = Some(verdict);
        g.last_quality = quality;
        g.coach_tone = tone.to_string();
        g.coach_message = final_msg;
        g.updated_at_ms = input.recv_unix_ms;
    }

    /// Snapshot compact render payload for `GET /api/mapping/state`.
    pub fn snapshot_state(&self, max_cells: usize, max_voxels: usize) -> MappingStatePayload {
        let Ok(g) = self.inner.read() else {
            return MappingStatePayload {
                config: MappingConfig::default(),
                summary: CoverageSummary::default(),
                pose: LivePoseInfo::default(),
                cells: Vec::new(),
                voxels: Vec::new(),
                keyframes: Vec::new(),
                frontiers: Vec::new(),
            };
        };

        let summary = g.build_summary(&self.lut.source_label, &self.rgb_proj.source_label);
        let frontiers = g.compute_frontiers();

        let cell_stride = (g.cells.len() / max_cells.max(1)).max(1);
        let mut cells = Vec::with_capacity(g.cells.len().min(max_cells));
        for (idx, (&(ix, iy), c)) in g.cells.iter().enumerate() {
            if cell_stride > 1 && idx % cell_stride != 0 {
                continue;
            }
            let (r, gg, b) = c.avg_rgb();
            cells.push([
                ix,
                iy,
                c.status(&g.config),
                c.dir_mask as i32,
                c.good_views as i32,
                c.redundant_hits as i32,
                r as i32,
                gg as i32,
                b as i32,
            ]);
            if cells.len() >= max_cells {
                break;
            }
        }

        // Multi-frame consistency filter: emit only confirmed 3D points (`obs_count >= min_obs`)
        // so single-frame stereo outliers on blank walls / reflective floors never appear!
        let min_vox_obs = g.min_confirmed_voxel_obs();
        let confirmed_total = g.voxels.values().filter(|v| v.obs_count >= min_vox_obs).count();
        let vox_stride = (confirmed_total / max_voxels.max(1)).max(1);
        let mut voxels = Vec::with_capacity(confirmed_total.min(max_voxels));
        let mut kept_idx = 0usize;
        for (&(vx, vy, vz), v) in &g.voxels {
            if v.obs_count < min_vox_obs {
                continue;
            }
            let cur = kept_idx;
            kept_idx += 1;
            if vox_stride > 1 && cur % vox_stride != 0 {
                continue;
            }
            let (r, gg, b) = v.avg_rgb();
            voxels.push([
                vx,
                vy,
                vz,
                v.status(&g.config),
                v.dir_mask as i32,
                r as i32,
                gg as i32,
                b as i32,
            ]);
            if voxels.len() >= max_voxels {
                break;
            }
        }

        let kf_max = 600usize;
        let keyframes = if g.keyframes.len() <= kf_max {
            g.keyframes.clone()
        } else {
            let stride = (g.keyframes.len() / kf_max).max(1);
            g.keyframes
                .iter()
                .enumerate()
                .filter(|(i, _)| i % stride == 0 || *i + 60 >= g.keyframes.len())
                .map(|(_, k)| k.clone())
                .collect()
        };

        MappingStatePayload {
            config: g.config.clone(),
            summary,
            pose: g.last_pose.clone(),
            cells,
            voxels,
            keyframes,
            frontiers,
        }
    }

    /// Export `coverage_report.json` and `keyframes_recommended.jsonl` into a finished recording folder.
    pub async fn export_to_recording_dir(&self, dir: &Path) -> Result<()> {
        let (payload, eval_log) = {
            let g = self
                .inner
                .read()
                .map_err(|_| anyhow!("coverage mapper lock poisoned"))?;
            let state = self.snapshot_state(24_000, 32_000);
            (state, g.eval_log.clone())
        };

        if payload.summary.total_cells == 0 && eval_log.is_empty() {
            return Ok(());
        }

        let report_path = dir.join("coverage_report.json");
        let report_doc = json!({
            "format": "ohmybeni-coverage-report-v1",
            "config": payload.config,
            "summary": payload.summary,
            "frontiers": payload.frontiers,
            "keyframes": payload.keyframes,
            "cells": payload.cells,
            "voxels": payload.voxels,
        });
        let report_text = serde_json::to_string_pretty(&report_doc)?;
        tokio::fs::write(&report_path, format!("{report_text}\n"))
            .await
            .with_context(|| format!("write {}", report_path.display()))?;

        let kf_path = dir.join("keyframes_recommended.jsonl");
        let mut lines = String::with_capacity(eval_log.len() * 140);
        for item in &eval_log {
            if let Ok(line) = serde_json::to_string(item) {
                lines.push_str(&line);
                lines.push('\n');
            }
        }
        tokio::fs::write(&kf_path, lines)
            .await
            .with_context(|| format!("write {}", kf_path.display()))?;

        info!(
            dir = %dir.display(),
            cells = payload.cells.len(),
            voxels = payload.voxels.len(),
            eval_entries = eval_log.len(),
            "Exported SLAM coverage_report.json & keyframes_recommended.jsonl"
        );
        Ok(())
    }

    /// Load a previously recorded dataset's coverage map back into live memory so the operator
    /// can visually inspect coverage gaps or perform multi-session gap-filling capture.
    pub async fn load_from_recording_dir(&self, recording_id: &str, dir: &Path) -> Result<CoverageSummary> {
        let report_path = dir.join("coverage_report.json");
        if report_path.is_file() {
            let raw = tokio::fs::read_to_string(&report_path).await?;
            let doc: Value = serde_json::from_str(&raw)?;
            let mut g = self
                .inner
                .write()
                .map_err(|_| anyhow!("coverage mapper lock poisoned"))?;
            if let Ok(cfg) = serde_json::from_value::<MappingConfig>(doc["config"].clone()) {
                g.config = cfg;
            }
            g.clear_map();

            if let Some(arr) = doc["cells"].as_array() {
                for row in arr {
                    if let Some(nums) = row.as_array() {
                        if nums.len() >= 9 {
                            let ix = nums[0].as_i64().unwrap_or(0) as i32;
                            let iy = nums[1].as_i64().unwrap_or(0) as i32;
                            let dir_mask = nums[3].as_i64().unwrap_or(1) as u8;
                            let good_views = nums[4].as_i64().unwrap_or(1) as u16;
                            let redundant_hits = nums[5].as_i64().unwrap_or(0) as u16;
                            let r = nums[6].as_i64().unwrap_or(148) as u32;
                            let gg = nums[7].as_i64().unwrap_or(163) as u32;
                            let b = nums[8].as_i64().unwrap_or(184) as u32;
                            g.cells.insert(
                                (ix, iy),
                                CoverageCell {
                                    dir_mask,
                                    good_views,
                                    redundant_hits,
                                    min_dist_dm: 20,
                                    r_sum: r,
                                    g_sum: gg,
                                    b_sum: b,
                                    color_cnt: 1,
                                },
                            );
                        }
                    }
                }
            }
            if let Some(arr) = doc["voxels"].as_array() {
                for row in arr {
                    if let Some(nums) = row.as_array() {
                        if nums.len() >= 8 {
                            let vx = nums[0].as_i64().unwrap_or(0) as i32;
                            let vy = nums[1].as_i64().unwrap_or(0) as i32;
                            let vz = nums[2].as_i64().unwrap_or(0) as i32;
                            let dir_mask = nums[4].as_i64().unwrap_or(1) as u8;
                            let r = nums[5].as_i64().unwrap_or(170) as u32;
                            let gg = nums[6].as_i64().unwrap_or(178) as u32;
                            let b = nums[7].as_i64().unwrap_or(190) as u32;
                            g.voxels.insert(
                                (vx, vy, vz),
                                SurfaceVoxel {
                                    dir_mask,
                                    obs_count: 3,
                                    r_sum: r,
                                    g_sum: gg,
                                    b_sum: b,
                                    color_cnt: 1,
                                    last_seen_seq: 1,
                                },
                            );
                        }
                    }
                }
            }
            if let Ok(kfs) = serde_json::from_value::<Vec<KeyframeMarker>>(doc["keyframes"].clone()) {
                g.keyframe_count = kfs.len() as u64;
                g.keyframes = kfs;
            }
            g.loaded_base_recording = Some(recording_id.to_string());
            g.coach_tone = "info".into();
            g.coach_message = format!(
                "已加载历史录包 {recording_id}（{} 网格 / {} 体素），可勾选「续采叠加」补拍死角",
                g.cells.len(),
                g.voxels.len()
            );
            return Ok(g.build_summary(&self.lut.source_label, &self.rgb_proj.source_label));
        }

        // Fallback: replay `sensors.jsonl` odom poses for legacy recordings captured before coverage_report.json
        let sensors_path = dir.join("sensors.jsonl");
        if !sensors_path.is_file() {
            return Err(anyhow!(
                "录包目录 {recording_id} 中既无 coverage_report.json 也无 sensors.jsonl"
            ));
        }

        let raw = tokio::fs::read_to_string(&sensors_path).await?;
        self.reset();
        let mut replayed = 0usize;
        let mut last_ts = 0u64;
        for line in raw.lines() {
            let Ok(v) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let Some(odom_val) = v.get("odom").filter(|o| !o.is_null()) else {
                continue;
            };
            let ts = v.get("recv_unix_ms").and_then(Value::as_u64).unwrap_or(0);
            if ts > 0 && ts.saturating_sub(last_ts) < 250 {
                continue;
            }
            last_ts = ts;
            let Ok(odom) = serde_json::from_value::<OdomEstimate>(odom_val.clone()) else {
                continue;
            };
            let gimy = v
                .pointer("/data/joints")
                .and_then(Value::as_array)
                .and_then(|arr| arr.last())
                .and_then(|j| j.get("position"))
                .and_then(Value::as_array)
                .and_then(|pos| pos.get(6))
                .and_then(Value::as_f64)
                .unwrap_or(0.0) as f32;
            self.process_sample(CoverageInputFrame {
                recv_unix_ms: ts,
                stereo_mono_ns: None,
                odom,
                gimbal_yaw_rad: gimy,
                obstacle_m: Some(2.6),
                main_jpeg: None,
                stereo_jpeg: None,
                main_seq: 0,
                stereo_seq: 0,
                recording_active: true,
            });
            replayed += 1;
            if replayed >= 1200 {
                break;
            }
        }

        if let Ok(mut g) = self.inner.write() {
            g.loaded_base_recording = Some(recording_id.to_string());
            g.coach_tone = "info".into();
            g.coach_message = format!(
                "已从历史 sensors.jsonl 重建 {recording_id} 的轨迹覆盖图（回放 {replayed} 帧，{} 网格）",
                g.cells.len()
            );
            return Ok(g.build_summary(&self.lut.source_label, &self.rgb_proj.source_label));
        }
        warn!("Failed to finalize legacy recording replay");
        Ok(self.summary())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_odom(x: f64, y: f64, yaw: f64, slip: bool) -> OdomEstimate {
        let half = yaw * 0.5;
        OdomEstimate {
            stamp_ns: 1_000_000,
            module_id: "wheel_eskf".into(),
            localization_kind: "relative".into(),
            x,
            y,
            z: 0.0,
            roll: 0.0,
            pitch: 0.0,
            yaw,
            quat: [half.cos(), 0.0, 0.0, half.sin()],
            vx: 0.3,
            vy: 0.0,
            vz: 0.0,
            wx: 0.0,
            wy: 0.0,
            wz: 0.0,
            distance_traveled_m: x.hypot(y),
            gyro_bias: [0.0; 3],
            accel_bias: [0.0; 3],
            stationary: false,
            grounded: true,
            slip_detected: slip,
            yaw_rate_residual_rads: 0.0,
            wheel_vel_discrepancy_ms: 0.0,
            mahalanobis_sq: 1.0,
            pose_cov_diag: [0.01; 6],
            twist_cov_diag: [0.01; 6],
            imu_samples: 100,
            joint_samples: 50,
            trail: Vec::new(),
        }
    }

    #[test]
    fn distinguishes_partial_modeled_redundant_and_slip_frames() {
        let mapper = CoverageMapper::new();

        // Walk around a target area centered around (1.8, 0.0) from 4 distinct directions
        let poses = [
            (0.0, 0.0, 0.0),
            (1.8, -1.8, PI * 0.5),
            (3.6, 0.0, PI),
            (1.8, 1.8, -PI * 0.5),
        ];
        for (i, &(x, y, yaw)) in poses.iter().enumerate() {
            mapper.process_sample(CoverageInputFrame {
                recv_unix_ms: 1000 + i as u64 * 1000,
                stereo_mono_ns: None,
                odom: make_odom(x, y, yaw, false),
                gimbal_yaw_rad: 0.0,
                obstacle_m: Some(2.6),
                main_jpeg: None,
                stereo_jpeg: None,
                main_seq: 0,
                stereo_seq: 0,
                recording_active: true,
            });
        }

        let state = mapper.snapshot_state(5000, 5000);
        assert!(state.summary.total_cells > 20, "should populate 2D coverage cells");
        assert!(
            state.summary.modeled_cells > 0,
            "overlapping multi-angle observations should produce modeled cells"
        );
        assert!(state.summary.useful_frames >= 4);

        // Slip frame should be classified as rejected
        mapper.process_sample(CoverageInputFrame {
            recv_unix_ms: 8000,
            stereo_mono_ns: None,
            odom: make_odom(1.8, 1.8, -PI * 0.5, true),
            gimbal_yaw_rad: 0.0,
            obstacle_m: Some(2.6),
            main_jpeg: None,
            stereo_jpeg: None,
            main_seq: 0,
            stereo_seq: 0,
            recording_active: true,
        });
        let st2 = mapper.summary();
        assert_eq!(st2.last_verdict, Some(FrameVerdict::SlipOrShock));
        assert_eq!(st2.rejected_frames, 1);

        // Repeatedly staying in exact same spot while recording should flag redundant
        for k in 0..3 {
            mapper.process_sample(CoverageInputFrame {
                recv_unix_ms: 10_000 + k * 1000,
                stereo_mono_ns: None,
                odom: make_odom(1.8, 1.8, -PI * 0.5, false),
                gimbal_yaw_rad: 0.0,
                obstacle_m: Some(2.6),
                main_jpeg: None,
                stereo_jpeg: None,
                main_seq: 0,
                stereo_seq: 0,
                recording_active: true,
            });
        }
        let st3 = mapper.summary();
        assert!(st3.redundant_frames >= 1);
    }

    #[test]
    fn switching_indoor_outdoor_preset_updates_granularity() {
        let mapper = CoverageMapper::new();
        assert_eq!(mapper.config().profile, SceneProfile::Indoor);
        let out = mapper.update_config(MappingConfigPatch {
            profile: Some(SceneProfile::Outdoor),
            ..Default::default()
        });
        assert_eq!(out.profile, SceneProfile::Outdoor);
        assert!(out.cell_size_m >= 0.55);
        assert!(out.max_frustum_range_m >= 9.0);
    }

    #[test]
    fn stereo_lut_initializes_valid_pixels() {
        let lut = StereoRectifyLut::from_calib(&StereoCalibYaml::builtin_default(), "test".into());
        let valid_l = lut.map_left.iter().filter(|&&v| v != u32::MAX).count();
        let valid_r = lut.map_right.iter().filter(|&&v| v != u32::MAX).count();
        assert!(valid_l > (RECT_W * RECT_H) / 2);
        assert!(valid_r > (RECT_W * RECT_H) / 2);
    }

    #[test]
    fn modeled_coverage_requires_multi_sector_and_never_counts_redundant_as_modeled() {
        let cfg = MappingConfig::for_profile(SceneProfile::Indoor);
        let mut single_view = CoverageCell::new();
        single_view.dir_mask = 0b0000_0001; // 1 sector only
        single_view.good_views = 1;
        single_view.redundant_hits = 50; // heavily over-captured from one angle
        assert_eq!(single_view.status(&cfg), 3);

        let mut modeled = CoverageCell::new();
        modeled.dir_mask = 0b0000_0111; // 3 distinct sectors
        modeled.good_views = 3;
        modeled.redundant_hits = 100; // revisited many times — MUST stay modeled (2), never pink (3)!
        assert_eq!(modeled.status(&cfg), 2);

        let mapper = CoverageMapper::new();
        // Stand still in one spot and collect 15 ticks: should have 0% modeled coverage and flag stationary ticks redundant
        for k in 0..15 {
            mapper.process_sample(CoverageInputFrame {
                recv_unix_ms: 1000 + k * 1000,
                stereo_mono_ns: None,
                odom: make_odom(0.0, 0.0, 0.0, false),
                gimbal_yaw_rad: 0.0,
                obstacle_m: Some(2.6),
                main_jpeg: None,
                stereo_jpeg: None,
                main_seq: 0,
                stereo_seq: 0,
                recording_active: true,
            });
        }
        let s = mapper.summary();
        assert_eq!(s.modeled_cells, 0, "single static pose must have 0 modeled cells");
        assert!(s.modeled_coverage_pct < 0.1, "single static pose must report 0% modeled coverage");
        assert!(s.redundant_frames >= 10, "stationary ticks must be flagged redundant");
        assert_eq!(s.redundant_cells, 0, "stationary ticks must not spam floor cell redundancy");
    }

    #[test]
    fn rgb_projector_projects_forward_point_and_respects_gimbal_yaw() {
        let proj = RgbProjector::from_calib(&RgbCalibYaml::builtin_default(), "test".into());
        let uv0 = proj.project_cam0_to_uv(0.0, 0.0, 1.5, 0.0, 960, 720);
        assert!(uv0.is_some(), "center point 1.5m ahead should project inside 960x720 main RGB");
        let (u0, v0) = uv0.unwrap();
        assert!(u0 > 300 && u0 < 660, "expected near horizontal center, got u={u0}");
        assert!(v0 > 180 && v0 < 600, "expected inside vertical frame, got v={v0}");

        // Turning gimbal LEFT (+0.35 rad) shifts a straight-ahead world point to the RIGHT in main RGB (+u)
        let uv_left = proj.project_cam0_to_uv(0.0, 0.0, 1.5, 0.35, 960, 720).unwrap();
        assert!(uv_left.0 > u0 + 80, "gimbal turning left should shift straight-ahead point right in image");
    }

    #[test]
    fn rgb_projector_supports_fisheye_4param_yaml() {
        let yaml_str = r#"
model: fisheye
image_width: 960
image_height: 720
K_main:
  - [470.0, 0.0, 480.0]
  - [0.0, 470.0, 360.0]
  - [0.0, 0.0, 1.0]
D_main: [-0.05, 0.01, -0.002, 0.0005]
R_main_cam0rect:
  - [1.0, 0.0, 0.0]
  - [0.0, 1.0, 0.0]
  - [0.0, 0.0, 1.0]
t_main_cam0rect: [0.0, 0.0, 0.0]
"#;
        let parsed: RgbCalibYaml = serde_yaml::from_str(yaml_str).expect("parse fisheye rgb_calib.yaml");
        let proj = RgbProjector::from_calib(&parsed, "fisheye-test".into());
        assert!(proj.is_fisheye);
        let (u, v) = proj.project_cam0_to_uv(0.2, -0.1, 1.5, 0.0, 960, 720).unwrap();
        assert!(u > 480 && u < 620 && v < 360 && v > 250);
    }
}
