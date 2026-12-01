//! CLI entry point for `beni-ros2-bridge`: Pure-Rust ROS 2 DDS bridge to `beni-daemon`.

use anyhow::Result;
use beni_ros2_bridge::bridge::{start_bridge, BridgeConfig};
use clap::Parser;
use tracing::info;

#[derive(Parser)]
#[command(
    name = "beni-ros2-bridge",
    version,
    about = "Cross-platform Pure-Rust ROS 2 DDS Bridge for MONDO Beni (connects to beni-daemon)"
)]
struct Cli {
    /// Base HTTP URL of running `beni-daemon`
    #[arg(long, env = "BENI_DAEMON_URL", default_value = "http://127.0.0.1:8765")]
    daemon_url: String,

    /// ROS 2 DDS Domain ID (interoperates directly with ROS_DOMAIN_ID)
    #[arg(long, env = "ROS_DOMAIN_ID", default_value_t = 0)]
    domain_id: u16,

    /// ROS 2 topic namespace prefix
    #[arg(long, default_value = "/beni")]
    namespace: String,

    /// ROS 2 node name
    #[arg(long, default_value = "beni_ros2_bridge")]
    node_name: String,

    /// Client role presented to beni-daemon (`debug` or `guardian`)
    #[arg(long, default_value = "debug")]
    role: String,

    /// Max linear velocity (m/s) mapping `/cmd_vel` linear.x=max to joystick 1.0
    #[arg(long, default_value_t = 0.8)]
    max_linear_vel: f64,

    /// Max angular velocity (rad/s) mapping `/cmd_vel` angular.z=max to joystick 1.0
    #[arg(long, default_value_t = 1.5)]
    max_angular_vel: f64,

    /// Disable publishing main camera `CompressedImage` frames
    #[arg(long)]
    no_camera: bool,

    /// Also publish stereo camera `CompressedImage` frames
    #[arg(long)]
    stereo_camera: bool,

    /// Max camera publish rate in FPS (0.5..30)
    #[arg(long, default_value_t = 10.0)]
    camera_max_fps: f32,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,beni_ros2_bridge=debug,rustdds=warn,ros2_client=warn".into()),
        )
        .init();

    let cli = Cli::parse();
    let cfg = BridgeConfig {
        daemon_http_url: cli.daemon_url,
        domain_id: cli.domain_id,
        namespace: cli.namespace,
        node_name: cli.node_name,
        role: cli.role,
        bearer_token: std::env::var("BENI_DEBUG_TOKEN").ok(),
        max_linear_vel_ms: cli.max_linear_vel,
        max_angular_vel_rads: cli.max_angular_vel,
        publish_camera: !cli.no_camera,
        publish_stereo_camera: cli.stereo_camera,
        camera_max_fps: cli.camera_max_fps,
    };

    let running = start_bridge(cfg).await?;
    info!("beni-ros2-bridge running. Press Ctrl+C to exit gracefully.");
    let _ = tokio::signal::ctrl_c().await;
    info!("Stopping beni-ros2-bridge...");
    running.stop();
    Ok(())
}
