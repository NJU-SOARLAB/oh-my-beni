import BeniMobile
import Foundation
import os.log

/// Swift wrapper around the embedded Rust `BeniMobile.xcframework` dynamic library.
/// Owns sandbox paths, loopback Axum server lifecycle, VideoToolbox H.265 bridge,
/// and system offline TTS/ASR callbacks.
final class BeniDaemonBridge: @unchecked Sendable {
    enum LifecycleEvent: UInt32 {
        case foreground = 0
        case background = 1
        case memoryWarning = 2
        case emergencyStop = 3
    }

    struct DshEnv: Decodable {
        let http_url: String
        let uds_path: String
        let console_token: String
        let omni_bridge_token: String
    }

    private let logger = Logger(subsystem: "com.soarlab.ohmybeni", category: "BeniDaemon")
    private var handle: OpaquePointer?
    private let audioManager: NativeAudioManager
    private var videoDecoder: VideoToolboxDecoder?

    let dataDir: URL
    let udsPath: String
    private(set) var httpPort: UInt16 = 0

    var dashboardUrl: URL? {
        guard httpPort > 0 else { return nil }
        return URL(string: "http://127.0.0.1:\(httpPort)/")
    }

    init(audioManager: NativeAudioManager) {
        self.audioManager = audioManager
        let appSupport = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? FileManager.default.temporaryDirectory
        self.dataDir = appSupport.appendingPathComponent("OhMyBeni", isDirectory: true)
        self.udsPath = Self.resolveSandboxUdsPath(
            tmpDir: NSTemporaryDirectory(),
            homeDir: NSHomeDirectory()
        )
    }

    /// Resolve a writable Unix domain socket path that fits safely within Darwin's
    /// 104-byte `sockaddr_un.sun_path` limit (<= 100 UTF-8 bytes) strictly inside the
    /// iOS App Sandbox. On physical iOS, `/var` symlinks to `/private/var`, saving 8 bytes
    /// and keeping `/var/mobile/Containers/Data/Application/<UUID>/tmp/b.s` at 84 bytes.
    static func resolveSandboxUdsPath(tmpDir: String, homeDir: String) -> String {
        let maxUdsUtf8Bytes = 100

        func stripPrivatePrefix(_ path: String) -> String {
            if path.hasPrefix("/private/var/") {
                return String(path.dropFirst("/private".count))
            }
            return path
        }

        let shortTmp = stripPrivatePrefix(tmpDir)
        let shortHome = stripPrivatePrefix(homeDir)

        let sandboxCandidates = [
            (shortTmp as NSString).appendingPathComponent("b.s"),
            ((shortHome as NSString).appendingPathComponent("tmp") as NSString).appendingPathComponent("b.s"),
            (shortHome as NSString).appendingPathComponent("b.s"),
        ]

        if let chosen = sandboxCandidates.first(where: { $0.utf8.count <= maxUdsUtf8Bytes }) {
            return chosen
        }

        #if targetEnvironment(simulator)
        // CoreSimulator sandbox paths include `/Users/.../CoreSimulator/Devices/<UUID>/...` (>160 bytes),
        // exceeding Darwin's 104-byte `sun_path` limit, while `/tmp` is writable on the macOS Simulator host.
        return "/tmp/ohmybeni-\(getpid()).sock"
        #else
        // On physical iOS, never fall back outside the App Sandbox (`/tmp` fails with EPERM).
        return sandboxCandidates.min(by: { $0.utf8.count < $1.utf8.count }) ?? sandboxCandidates[0]
        #endif
    }

    deinit {
        stop()
    }

    func start(staticDir: URL, bundledSoulUrl: URL?) throws -> UInt16 {
        if handle != nil {
            return httpPort
        }

        try FileManager.default.createDirectory(at: dataDir.appendingPathComponent("secrets", isDirectory: true), withIntermediateDirectories: true)

        // Seed sandbox SOUL.md from app bundle on first launch so edits persist cleanly
        let sandboxSoul = dataDir.appendingPathComponent("SOUL.md")
        if !FileManager.default.fileExists(atPath: sandboxSoul.path),
           let bundled = bundledSoulUrl,
           FileManager.default.fileExists(atPath: bundled.path)
        {
            try? FileManager.default.copyItem(at: bundled, to: sandboxSoul)
        }

        // Ensure the UDS parent directory exists inside the sandbox and remove any stale socket file
        let udsParentDir = (udsPath as NSString).deletingLastPathComponent
        if !udsParentDir.isEmpty {
            try FileManager.default.createDirectory(atPath: udsParentDir, withIntermediateDirectories: true)
        }
        try? FileManager.default.removeItem(atPath: udsPath)
        logger.info("Starting BeniMobile daemon with UDS path: \(self.udsPath, privacy: .public) (\(self.udsPath.utf8.count) bytes)")

        self.videoDecoder = VideoToolboxDecoder(
            onDecodedJpeg: { [weak self] camera, jpeg, width, height, tsMs in
                self?.pushDecodedJpeg(camera: camera, jpeg: jpeg, width: width, height: height, tsMs: tsMs)
            },
            onRequestKeyframe: { [weak self] camera in
                self?.requestVideoKeyframe(camera: camera)
            },
            encodeParamsProvider: { [weak self] in
                self?.videoEncodeParams() ?? (0.90, 30)
            }
        )

        // Export saved DeepSeek key into process env before daemon boot so DeepSeek TTS reuses the same key immediately.
        if let dsKey = KeychainStore.readDeepSeekApiKey(), !dsKey.isEmpty {
            setenv("DEEPSEEK_API_KEY", dsKey, 1)
        }

        // Export bundled Sherpa-ONNX KWS + Silero VAD model directory before daemon boot.
        let stagedKwsDir = staticDir.deletingLastPathComponent().appendingPathComponent("models/kws")
        if FileManager.default.fileExists(atPath: stagedKwsDir.path) {
            setenv("BENI_KWS_MODEL_DIR", stagedKwsDir.path, 1)
        }

        let defaults = UserDefaults.standard
        let useSystemTts = defaults.object(forKey: "ohmybeni.useSystemTts") as? Bool ?? false
        let useSystemAsr = defaults.object(forKey: "ohmybeni.useSystemAsr") as? Bool ?? false

        let ctxPtr = Unmanaged.passUnretained(self).toOpaque()
        var errorPtr: UnsafeMutablePointer<CChar>?

        let startedHandle: OpaquePointer? = dataDir.path.withCString { cDataDir in
            staticDir.path.withCString { cStaticDir in
                udsPath.withCString { cUds in
                    var cfg = BeniMobileConfig(
                        data_dir: cDataDir,
                        static_dir: cStaticDir,
                        uds_path: cUds,
                        listen_port: 8765,
                        companion_mode: true,
                        enable_system_tts: useSystemTts,
                        enable_system_asr: useSystemAsr,
                        callback_ctx: ctxPtr,
                        on_h265: beniMobileOnH265,
                        on_tts: nil,
                        on_asr: beniMobileOnAsr,
                        on_log: beniMobileOnLog
                    )
                    let h = beni_mobile_start_with_tts_locale(&cfg, false, false, beniMobileOnTts, &errorPtr)
                    if h == nil {
                        // Retry on ephemeral loopback port if 8765 is busy (e.g. Simulator sharing macOS loopback!)
                        if let e = errorPtr {
                            beni_mobile_free_string(e)
                            errorPtr = nil
                        }
                        cfg.listen_port = 0
                        return beni_mobile_start_with_tts_locale(&cfg, false, false, beniMobileOnTts, &errorPtr)
                    }
                    return h
                }
            }
        }

        guard let validHandle = startedHandle else {
            let msg: String
            if let e = errorPtr {
                msg = String(cString: e)
                beni_mobile_free_string(e)
            } else {
                msg = "Unknown BeniMobile startup failure"
            }
            throw NSError(domain: "BeniMobile", code: 1, userInfo: [NSLocalizedDescriptionKey: msg])
        }

        self.handle = validHandle
        self.httpPort = beni_mobile_http_port(validHandle)
        logger.info("BeniMobile daemon started on http://127.0.0.1:\(self.httpPort) (UDS: \(self.udsPath, privacy: .public), \(self.udsPath.utf8.count) bytes)")
        reportSystemTtsVoiceInfo(port: self.httpPort)
        return self.httpPort
    }

    @discardableResult
    func reportSystemTtsVoiceInfo(port: UInt16) -> SystemVoiceInfo? {
        guard port > 0,
              let info = NativeAudioManager.resolvedVoiceInfo(localeID: speechLocale),
              let url = URL(string: "http://127.0.0.1:\(port)/api/voice/system")
        else { return nil }
        var req = URLRequest(url: url)
        req.httpMethod = "POST"
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.timeoutInterval = 3.0
        let payload: [String: Any] = [
            "system_tts_voice_name": info.name,
            "system_tts_voice_id": info.identifier,
            "system_tts_voice_quality": info.quality,
            "system_tts_is_neural": info.isNeural,
        ]
        req.httpBody = try? JSONSerialization.data(withJSONObject: payload)
        URLSession.shared.dataTask(with: req) { _, _, _ in }.resume()
        return info
    }

    func fetchDshEnv() -> DshEnv? {
        guard let h = handle, let ptr = beni_mobile_dsh_env_json(h) else { return nil }
        defer { beni_mobile_free_string(ptr) }
        guard let data = String(cString: ptr).data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(DshEnv.self, from: data)
    }

    func videoEncodeParams() -> (jpegQuality: CGFloat, targetFps: Int) {
        guard let h = handle else { return (0.90, 30) }
        var q: UInt8 = 90
        var fps: UInt8 = 30
        beni_mobile_get_video_encode_params(h, &q, &fps)
        return (CGFloat(q) / 100.0, Int(fps))
    }

    func pushDecodedJpeg(camera: String, jpeg: Data, width: UInt32, height: UInt32, tsMs: UInt64) {
        guard let h = handle else { return }
        camera.withCString { cCam in
            jpeg.withUnsafeBytes { raw in
                guard let base = raw.bindMemory(to: UInt8.self).baseAddress else { return }
                beni_mobile_push_decoded_jpeg(h, cCam, base, jpeg.count, width, height, tsMs)
            }
        }
    }

    func requestVideoKeyframe(camera: String) {
        let port = httpPort
        guard port > 0, let url = URL(string: "http://127.0.0.1:\(port)/api/video/keyframe") else { return }
        var req = URLRequest(url: url)
        req.httpMethod = "POST"
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.timeoutInterval = 2.0
        req.httpBody = try? JSONSerialization.data(withJSONObject: ["camera": camera])
        URLSession.shared.dataTask(with: req) { _, _, _ in }.resume()
    }

    func setSystemVoicePrefs(useSystemTts: Bool?, useSystemAsr: Bool?) {
        let defaults = UserDefaults.standard
        let tts = useSystemTts ?? (defaults.object(forKey: "ohmybeni.useSystemTts") as? Bool ?? false)
        let asr = useSystemAsr ?? (defaults.object(forKey: "ohmybeni.useSystemAsr") as? Bool ?? false)
        defaults.set(tts, forKey: "ohmybeni.useSystemTts")
        defaults.set(asr, forKey: "ohmybeni.useSystemAsr")
        if let h = handle {
            beni_mobile_set_system_voice_prefs(h, tts, asr)
        }
    }

    func onLifecycle(_ event: LifecycleEvent) {
        if event == .background || event == .foreground || event == .memoryWarning {
            videoDecoder?.invalidateSessions()
        }
        guard let h = handle else { return }
        beni_mobile_on_lifecycle(h, event.rawValue)
        if event == .foreground && httpPort > 0 {
            reportSystemTtsVoiceInfo(port: httpPort)
        }
    }

    func stop() {
        videoDecoder?.reset()
        videoDecoder = nil
        if let h = handle {
            handle = nil
            beni_mobile_stop(h)
        }
    }

    // MARK: - Internal C Callback Trampolines

    fileprivate func handleH265(camera: String, data: Data, tsMs: UInt64) {
        videoDecoder?.decodeAnnexB(camera: camera, annexB: data, tsMs: tsMs)
    }

    var speechLocale: String {
        guard let handle, let locale = beni_mobile_speech_locale(handle) else { return "zh-CN" }
        return String(cString: locale)
    }

    fileprivate func handleTtsRequest(reqId: UInt64, text: String, voice: String?, locale: String?) {
        audioManager.synthesizePcm48k(text: text, voiceHint: voice, localeID: locale ?? speechLocale) { [weak self] result in
            guard let self, let h = self.handle else { return }
            switch result {
            case .success(let samples):
                samples.withUnsafeBufferPointer { buf in
                    beni_mobile_complete_tts(h, reqId, buf.baseAddress, buf.count, nil)
                }
            case .failure(let err):
                err.localizedDescription.withCString { cErr in
                    beni_mobile_complete_tts(h, reqId, nil, 0, cErr)
                }
            }
        }
    }

    private func fetchAsrHints() -> [String] {
        guard let h = handle, let ptr = beni_mobile_asr_hints_json(h) else { return [] }
        defer { beni_mobile_free_string(ptr) }
        guard let data = String(cString: ptr).data(using: .utf8),
              let arr = try? JSONDecoder().decode([String].self, from: data)
        else {
            return []
        }
        return arr
    }

    fileprivate func handleAsrRequest(reqId: UInt64, pcm16kLe: Data) {
        let hints = fetchAsrHints()
        audioManager.transcribePcm16k(pcm16kLe: pcm16kLe, contextualStrings: hints, localeID: speechLocale) { [weak self] result in
            guard let self, let h = self.handle else { return }
            switch result {
            case .success(let transcript):
                transcript.withCString { cTxt in
                    beni_mobile_complete_asr(h, reqId, cTxt, nil)
                }
            case .failure(let err):
                err.localizedDescription.withCString { cErr in
                    beni_mobile_complete_asr(h, reqId, nil, cErr)
                }
            }
        }
    }

    fileprivate func handleLog(_ line: String) {
        logger.info("\(line, privacy: .public)")
    }
}

private func beniMobileOnH265(
    ctx: UnsafeMutableRawPointer?,
    camera: UnsafePointer<CChar>?,
    data: UnsafePointer<UInt8>?,
    len: Int,
    tsMs: UInt64
) {
    guard let ctx, let data, len > 0 else { return }
    let bridge = Unmanaged<BeniDaemonBridge>.fromOpaque(ctx).takeUnretainedValue()
    let cam = camera.map { String(cString: $0) } ?? "main"
    let copy = Data(bytes: data, count: len)
    bridge.handleH265(camera: cam, data: copy, tsMs: tsMs)
}

private func beniMobileOnTts(
    ctx: UnsafeMutableRawPointer?,
    reqId: UInt64,
    text: UnsafePointer<CChar>?,
    voice: UnsafePointer<CChar>?,
    locale: UnsafePointer<CChar>?
) {
    guard let ctx, let text else { return }
    let bridge = Unmanaged<BeniDaemonBridge>.fromOpaque(ctx).takeUnretainedValue()
    let t = String(cString: text)
    let v = voice.map { String(cString: $0) }
    let language = locale.map { String(cString: $0) }
    bridge.handleTtsRequest(reqId: reqId, text: t, voice: v, locale: language)
}

private func beniMobileOnAsr(
    ctx: UnsafeMutableRawPointer?,
    reqId: UInt64,
    pcm16kLe: UnsafePointer<UInt8>?,
    len: Int
) {
    guard let ctx, let pcm16kLe, len > 0 else { return }
    let bridge = Unmanaged<BeniDaemonBridge>.fromOpaque(ctx).takeUnretainedValue()
    let copy = Data(bytes: pcm16kLe, count: len)
    bridge.handleAsrRequest(reqId: reqId, pcm16kLe: copy)
}

private func beniMobileOnLog(ctx: UnsafeMutableRawPointer?, line: UnsafePointer<CChar>?) {
    guard let ctx, let line else { return }
    let bridge = Unmanaged<BeniDaemonBridge>.fromOpaque(ctx).takeUnretainedValue()
    bridge.handleLog(String(cString: line))
}
