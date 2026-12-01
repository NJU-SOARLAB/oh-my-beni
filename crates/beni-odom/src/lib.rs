//! Pluggable Localization Modules for MONDO Beni (`crates/beni-odom`).
//!
//! Built-in loadable backends registered into `beni_protocol::LocalizationHost`:
//! - `wheel_eskf`: 15-state Error-State Kalman Filter (`[dp, dv, dtheta, db_g, db_a]`) with
//!   IMU strapdown prediction, 3D URDF wheel-contact updates, Mahalanobis slip gating,
//!   propagated covariance `P`, and external VIO/SLAM pose fusion.
//! - `wheel_kinematic`: Lightweight deterministic 3D URDF wheel-legged kinematics + SO(3)
//!   complementary tilt filter + online recursive gyro-Z bias observer.
//! - `external`: Pure external VIO / SLAM / MoCap pass-through adapter.
//! - `none`: Built into `LocalizationHost` (`NullLocalization`).

pub mod eskf;
pub mod external;
pub mod kinematic;
pub mod kinematics;
pub mod math15;

pub use eskf::WheelEskfModule;
pub use external::ExternalPoseModule;
pub use kinematic::WheelKinematicModule;
pub use kinematics::{leg_axle_fk, leg_axle_vel, quat_from_rpy_arr, rot_from_rpy};

use beni_protocol::{LocalizationHost, OdomConfig};

/// Default recommended loadable localization module ID.
pub const DEFAULT_ODOM_MODULE: &str = "wheel_eskf";

/// Register all built-in loadable localization modules into a `LocalizationHost`.
pub fn register_builtin_modules(host: &mut LocalizationHost) {
    host.register_factory(
        WheelEskfModule::info_static(),
        Box::new(|cfg: OdomConfig| Box::new(WheelEskfModule::new(cfg))),
    );
    host.register_factory(
        WheelKinematicModule::info_static(),
        Box::new(|cfg: OdomConfig| Box::new(WheelKinematicModule::new(cfg))),
    );
    host.register_factory(
        ExternalPoseModule::info_static(),
        Box::new(|cfg: OdomConfig| Box::new(ExternalPoseModule::new(cfg))),
    );
}
