//! Cross-platform L0 Beni SDK transport stack:
//! X25519/HKDF-SHA256 credentials, OpenSSL TLS 1.3 External PSK, Zenoh loopback byte-pump,
//! `str0m` WebRTC (H.265 + SEI + `beni` DataChannel), and full session state machine.

pub mod credentials;
pub mod psk_tls;
pub mod rtc;
pub mod session;
pub mod zenoh_pump;

pub use credentials::{BeniCredentials, BENI_DEFAULT_PORT, BENI_PSK_IDENTITY};
pub use psk_tls::{accept_psk_tls, build_mock_psk_tls_server_ctx, dial_psk_tls, TlsHandshakeReport};
pub use rtc::{
    accept_mock_robot_offer, discover_local_ipv4_for, normalize_target_bitrate_kbps,
    sanitize_beni_offer_sdp, sanitize_beni_offer_sdp_with_bitrate, PreparedClientRtc,
    ReceivedVideoAu, RtcStatsSnapshot, RunningRtcEndpoint, VideoTrackKind,
    MAX_VIDEO_BITRATE_KBPS, MIN_VIDEO_BITRATE_KBPS,
};
pub use session::{
    BeniClientSession, ConnectOptions, ConnectionStage, ConnectionTimeline, InboundPacket,
    StageTiming,
};
pub use zenoh_pump::{open_mock_zenoh_peer, ZenohPumpSession};
