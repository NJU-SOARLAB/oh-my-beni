#ifndef BENI_MOBILE_H
#define BENI_MOBILE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct BeniMobileHandle BeniMobileHandle;

/// Callback invoked when Beni streams a raw H.265 Annex-B access unit.
/// `camera`: "main" or "stereo" (UTF-8, NUL-terminated, valid only during callback).
/// `data` / `len`: raw H.265 Annex-B bytes (valid only during callback).
typedef void (*BeniH265Callback)(
    void *ctx,
    const char *camera,
    const uint8_t *data,
    size_t len,
    uint64_t ts_ms
);

/// Callback invoked when Beni wants platform-native offline TTS (e.g. AVSpeechSynthesizer).
/// Host MUST call `beni_mobile_complete_tts` with the same `req_id`.
typedef void (*BeniSystemTtsCallback)(
    void *ctx,
    uint64_t req_id,
    const char *text,
    const char *voice
);

/// As for BeniSystemTtsCallback, with the BCP 47 locale for this request.
/// A NULL locale uses the dashboard language. Copy strings before returning.
typedef void (*BeniLocalizedTtsCallback)(
    void *ctx,
    uint64_t req_id,
    const char *text,
    const char *voice,
    const char *locale
);

/// Callback invoked when Beni wants platform-native offline ASR (e.g. iOS 26 SpeechAnalyzer / SFSpeechRecognizer).
/// `pcm16k_le` / `len`: 16 kHz mono signed 16-bit little-endian PCM bytes (valid only during callback).
/// Host MUST call `beni_mobile_complete_asr` with the same `req_id`.
typedef void (*BeniSystemAsrCallback)(
    void *ctx,
    uint64_t req_id,
    const uint8_t *pcm16k_le,
    size_t len
);

/// Optional structured log callback.
typedef void (*BeniLogCallback)(void *ctx, const char *line);

typedef struct BeniMobileConfig {
    const char *data_dir;            /// Writable App sandbox directory (e.g. Application Support/OhMyBeni)
    const char *static_dir;          /// Bundled Dashboard web assets directory (index.html, assets/*)
    const char *uds_path;            /// Writable Unix Domain Socket path inside sandbox tmp/caches (< 100 bytes)
    uint16_t listen_port;            /// Preferred loopback HTTP port (0 = ephemeral OS port)
    bool companion_mode;             /// true = child-safe speed & motion caps enabled
    bool enable_system_tts;          /// Whether to prefer system offline TTS
    bool enable_system_asr;          /// Whether to prefer system offline ASR
    void *callback_ctx;              /// Opaque pointer forwarded to all callbacks
    BeniH265Callback on_h265;        /// Optional hardware video decoder callback
    BeniSystemTtsCallback on_tts;    /// Optional iOS AVSpeechSynthesizer callback
    BeniSystemAsrCallback on_asr;    /// Optional iOS SpeechAnalyzer/SFSpeechRecognizer callback
    BeniLogCallback on_log;          /// Optional log callback
} BeniMobileConfig;

/// Start the embedded `beni-daemon` runtime + Axum loopback server + UDS server.
/// Equivalent to `beni_mobile_start_ex(cfg, false, false, error_out)`.
/// Returns NULL on error (writing a heap-allocated UTF-8 message to `*error_out`; free with `beni_mobile_free_string`).
BeniMobileHandle *beni_mobile_start(const BeniMobileConfig *cfg, char **error_out);

/// Extended start allowing explicit LAN binding (`0.0.0.0` vs `127.0.0.1`) and
/// optional ROS 2 DDS bridge auto-start (when built with `--features ros2`, e.g. macOS).
/// Returns NULL on error (writing a heap-allocated UTF-8 message to `*error_out`; free with `beni_mobile_free_string`).
BeniMobileHandle *beni_mobile_start_ex(
    const BeniMobileConfig *cfg,
    bool bind_lan,
    bool auto_start_ros2,
    char **error_out
);

/// Like beni_mobile_start_ex. When provided, localized_tts replaces cfg->on_tts.
/// Receipt warmup may request different locales concurrently during startup.
BeniMobileHandle *beni_mobile_start_with_tts_locale(
    const BeniMobileConfig *cfg,
    bool bind_lan,
    bool auto_start_ros2,
    BeniLocalizedTtsCallback localized_tts,
    char **error_out
);

/// Actual loopback HTTP port (e.g. 8765 or ephemeral port). Returns 0 if handle is NULL.
uint16_t beni_mobile_http_port(const BeniMobileHandle *handle);

/// Heap-allocated JSON string with runtime launch parameters for embedded NodeMobile DSH:
/// `{ "http_url": "...", "uds_path": "...", "console_token": "...", "omni_bridge_token": "..." }`.
/// Free with `beni_mobile_free_string`.
char *beni_mobile_dsh_env_json(const BeniMobileHandle *handle);

/// Heap-allocated JSON array of active ASR hotword / contextual bias strings derived from
/// `robot_name` (SOUL settings) and user wake words (for Apple Speech `contextualStrings`).
/// Free with `beni_mobile_free_string`.
/** BCP 47 locale for the next speech request. The returned string is static. */
const char *beni_mobile_speech_locale(const BeniMobileHandle *handle);

char *beni_mobile_asr_hints_json(const BeniMobileHandle *handle);

/// Inject a hardware-decoded JPEG frame (from VideoToolbox) back into `VideoDecoderHub`.
void beni_mobile_push_decoded_jpeg(
    const BeniMobileHandle *handle,
    const char *camera,
    const uint8_t *jpeg_data,
    size_t jpeg_len,
    uint32_t width,
    uint32_t height,
    uint64_t ts_ms
);

/// Read current target JPEG quality (`60..=98`) and target display FPS (`10..=60`) lock-free.
void beni_mobile_get_video_encode_params(
    const BeniMobileHandle *handle,
    uint8_t *jpeg_quality_out,
    uint8_t *target_fps_out
);

/// Complete an asynchronous system TTS request started via `on_tts`.
/// Pass `error_msg == NULL` and valid `pcm48k_samples`/`sample_count` on success.
void beni_mobile_complete_tts(
    const BeniMobileHandle *handle,
    uint64_t req_id,
    const int16_t *pcm48k_samples,
    size_t sample_count,
    const char *error_msg
);

/// Complete an asynchronous system ASR request started via `on_asr`.
/// Pass `error_msg == NULL` and valid UTF-8 `transcript` on success.
void beni_mobile_complete_asr(
    const BeniMobileHandle *handle,
    uint64_t req_id,
    const char *transcript,
    const char *error_msg
);

/// Register the embedded NodeMobile DSH Console Bridge URL directly.
bool beni_mobile_register_embedded_dsh(
    const BeniMobileHandle *handle,
    const char *console_url,
    const char *console_token,
    const char *version
);

/// Notify Rust core of iOS lifecycle transitions:
/// 0 = foreground/active, 1 = background (triggers E-Stop if moving), 2 = memory warning.
void beni_mobile_on_lifecycle(const BeniMobileHandle *handle, uint32_t state);

/// Update system TTS/ASR preference flags directly from native UI/UserDefaults.
void beni_mobile_set_system_voice_prefs(
    const BeniMobileHandle *handle,
    bool use_system_tts,
    bool use_system_asr
);

/// Gracefully stop servers and free the handle.
void beni_mobile_stop(BeniMobileHandle *handle);

/// Free any string returned by `beni_mobile_*`.
void beni_mobile_free_string(char *ptr);

#ifdef __cplusplus
}
#endif

#endif /* BENI_MOBILE_H */
