//! Pure cross-platform MONDO Beni SDK protocol layer & ClawSpine BodyProtocol 2.1 types.

pub mod body_protocol;
pub mod codec;
pub mod hms;
pub mod joystick;
pub mod localization;
pub mod registry;
pub mod sei;

pub use body_protocol::*;
pub use codec::{BeniCodec, DecodedEnvelope, UnknownField};
pub use hms::{ActiveFault, HmsSyncState};
pub use joystick::{
    build_camera_follow_mode_params, build_camera_manual_mode_params, JoystickFrame,
    CH_NEUTRAL, DEFAULT_HEIGHT_NEUTRAL, DEFAULT_ROLL_NEUTRAL, FLIP_PULSE_FRAMES,
    JUMP_PULSE_FRAMES, PITCH_NEUTRAL,
};
pub use localization::{
    ExternalPoseInput, ImuSampleInput, JointSampleInput, LocalizationHost, LocalizationKind,
    LocalizationModule, LocalizationModuleInfo, ModuleFactory, NullLocalization, OdomConfig,
    OdomEstimate, TrailPoint, URDF_HEAD_Z_M, URDF_HIP_Y_M, URDF_KNEE_Y_OFFSET_M, URDF_L1_THIGH_M,
    URDF_L2_SHANK_M, URDF_WHEEL_CONTACT_Y_OFFSET_M, URDF_WHEEL_HALF_TRACK_M,
    URDF_WHEEL_JOINT_Y_OFFSET_M, URDF_WHEEL_RADIUS_M, URDF_WHEEL_TRACK_M,
};
pub use registry::{DangerTier, Direction, FieldSpec, TopicRegistry, TopicSpec};
pub use sei::{build_stereo_sei_nalu, parse_stereo_sei, rbsp_escape, rbsp_unescape, StereoSeiMetadata};
