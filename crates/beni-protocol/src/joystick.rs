use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

pub const CH_MIN: u16 = 0;
pub const CH_MAX: u16 = 2000;
pub const CH_NEUTRAL: u16 = 1000;
pub const PITCH_MIN: u8 = 0;
pub const PITCH_MAX: u8 = 62;
pub const PITCH_NEUTRAL: u8 = 31;

/// Undocumented neutral candidates for roll (6b) & height (5b); runtime-configurable after G10.
pub const DEFAULT_ROLL_NEUTRAL: u8 = 31;
pub const DEFAULT_HEIGHT_NEUTRAL: u8 = 15;

pub const JUMP_PULSE_FRAMES: u32 = 10;
pub const FLIP_PULSE_FRAMES: u32 = 9;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoystickFrame {
    pub channel0: u16,            // bits 0-10  (11b) forward/reverse
    pub channel1: u16,            // bits 11-21 (11b) steering
    pub channel2: u16,            // bits 22-32 (11b) gimbal yaw
    pub channel3: u8,             // bits 33-38 (6b)  pitch
    pub roll: u8,                 // bits 39-44 (6b)  body roll
    pub height: u8,               // bits 45-49 (5b)  height
    pub jump_cmd: u8,             // bit  50    (1b)
    pub flip_cmd: u8,             // bits 51-53 (3b)  0=none,1=F,2=B,3=L,4=R
    pub max_speed: u8,            // bits 54-55 (2b)  0=slow,1=std,2=sport
    pub nav_flag: u8,             // bits 56-57 (2b)  0=off,1=OA,2=auto-jump
    pub ispause: u8,              // bit  58    (1b)  1=estop/pause
    pub islock: u8,               // bit  59    (1b)  0=stand,1=fold (SAFE default=1!)
    pub pitch_input_is_stick: u8, // bit  60    (1b)
    pub third_person_mode: u8,    // bit  61    (1b)
    pub jump_mode: u8,            // bit  62    (1b)  1+jump_cmd=1 => standing long jump
    pub no_liveview: u8,          // bit  63    (1b)
}

impl Default for JoystickFrame {
    fn default() -> Self {
        Self::neutral(1, 0, 1, 0, DEFAULT_ROLL_NEUTRAL, DEFAULT_HEIGHT_NEUTRAL)
    }
}

impl JoystickFrame {
    pub fn neutral(
        islock: u8,
        ispause: u8,
        nav_flag: u8,
        max_speed: u8,
        roll_neutral: u8,
        height_neutral: u8,
    ) -> Self {
        Self {
            channel0: CH_NEUTRAL,
            channel1: CH_NEUTRAL,
            channel2: CH_NEUTRAL,
            channel3: PITCH_NEUTRAL,
            roll: roll_neutral,
            height: height_neutral,
            jump_cmd: 0,
            flip_cmd: 0,
            max_speed,
            nav_flag,
            ispause,
            islock,
            pitch_input_is_stick: 0,
            third_person_mode: 0,
            jump_mode: 0,
            no_liveview: 0,
        }
    }

    pub fn pack(&self) -> u64 {
        let mut v = 0u64;
        v |= ((self.channel0.min(0x7FF)) as u64) << 0;
        v |= ((self.channel1.min(0x7FF)) as u64) << 11;
        v |= ((self.channel2.min(0x7FF)) as u64) << 22;
        v |= ((self.channel3.min(0x3F)) as u64) << 33;
        v |= ((self.roll.min(0x3F)) as u64) << 39;
        v |= ((self.height.min(0x1F)) as u64) << 45;
        v |= u64::from(self.jump_cmd != 0) << 50;
        v |= ((self.flip_cmd & 0x7) as u64) << 51;
        v |= ((self.max_speed & 0x3) as u64) << 54;
        v |= ((self.nav_flag & 0x3) as u64) << 56;
        v |= u64::from(self.ispause != 0) << 58;
        v |= u64::from(self.islock != 0) << 59;
        v |= u64::from(self.pitch_input_is_stick != 0) << 60;
        v |= u64::from(self.third_person_mode != 0) << 61;
        v |= u64::from(self.jump_mode != 0) << 62;
        v |= u64::from(self.no_liveview != 0) << 63;
        v
    }

    pub fn unpack(u: u64) -> Self {
        Self {
            channel0: ((u >> 0) & 0x7FF) as u16,
            channel1: ((u >> 11) & 0x7FF) as u16,
            channel2: ((u >> 22) & 0x7FF) as u16,
            channel3: ((u >> 33) & 0x3F) as u8,
            roll: ((u >> 39) & 0x3F) as u8,
            height: ((u >> 45) & 0x1F) as u8,
            jump_cmd: ((u >> 50) & 0x1) as u8,
            flip_cmd: ((u >> 51) & 0x7) as u8,
            max_speed: ((u >> 54) & 0x3) as u8,
            nav_flag: ((u >> 56) & 0x3) as u8,
            ispause: ((u >> 58) & 0x1) as u8,
            islock: ((u >> 59) & 0x1) as u8,
            pitch_input_is_stick: ((u >> 60) & 0x1) as u8,
            third_person_mode: ((u >> 61) & 0x1) as u8,
            jump_mode: ((u >> 62) & 0x1) as u8,
            no_liveview: ((u >> 63) & 0x1) as u8,
        }
    }
}

/// Build 9-byte Camera/Manual `mode_params`.
/// Guards against the documented pitfall where `control_orientation=1` (portrait) forces `drive_mode=0`.
pub fn build_camera_manual_mode_params(
    drive_mode: u8,
    speed_radius_priority: u8,
    control_orientation: u8,
) -> Result<[u8; 9]> {
    if drive_mode == 1 && control_orientation == 1 {
        bail!("control_orientation=1 (portrait) forces drive_mode=0; use control_orientation=2 (landscape)");
    }
    Ok([
        drive_mode,
        0,
        speed_radius_priority,
        0,
        control_orientation,
        0,
        0,
        0,
        0,
    ])
}

/// Build 9-byte Camera/Follow `mode_params` (mission_id=1, sub_mode=2).
pub fn build_camera_follow_mode_params(
    parallel: bool,
    distance_m: f32,
    angle_deg: i16,
    orbit_dir: u8,
    route: u8,
) -> [u8; 9] {
    let mut out = [0u8; 9];
    out[0] = u8::from(parallel);
    out[1..5].copy_from_slice(&distance_m.to_le_bytes());
    out[5..7].copy_from_slice(&angle_deg.to_le_bytes());
    out[7] = orbit_dir;
    out[8] = route;
    out
}
