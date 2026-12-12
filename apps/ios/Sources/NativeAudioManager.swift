import AVFoundation
import Darwin
import Foundation
import Speech
import os.log

/// Metadata describing the resolved Apple system TTS voice on this iOS device.
struct SystemVoiceInfo: Encodable, Sendable {
    let name: String
    let identifier: String
    let quality: String
    let isNeural: Bool

    enum CodingKeys: String, CodingKey {
        case name, identifier, quality
        case isNeural = "is_neural"
    }
}

/// Snapshot of a live iOS AVAudioSession input port (Built-in Mic, Bluetooth HFP/LE, Wired Headset, USB).
struct IOSAudioInputDeviceInfo: Sendable, Equatable {
    let uid: String
    let name: String
    let transport: String
    let sampleRate: Int
    let channels: Int
    let isDefault: Bool

    func toJsonObject() -> [String: Any] {
        [
            "uid": uid,
            "name": name,
            "transport": transport,
            "sampleRate": sampleRate,
            "channels": channels,
            "isDefault": isDefault,
        ]
    }
}

/// Native iOS 26+ audio, offline TTS (`AVSpeechSynthesizer` -> 48 kHz mono Int16 PCM),
/// and offline ASR (`SpeechAnalyzer` / `SpeechTranscriber` + `SFSpeechRecognizer` fallback) manager.
final class NativeAudioManager: @unchecked Sendable {
    static let preferredGryphonNeuralId = "com.apple.ttsbundle.gryphon-neural_Linfei_zh-CN_premium"

    private let logger = Logger(subsystem: "com.soarlab.ohmybeni", category: "NativeAudio")
    private let sessionQueue = DispatchQueue(label: "com.soarlab.ohmybeni.audiosession", qos: .userInitiated)
    private let ttsQueue = DispatchQueue(label: "com.soarlab.ohmybeni.tts", qos: .userInitiated)
    private var synthesizer: AVSpeechSynthesizer?

    static func preferredVoice(localeID: String, voiceHint: String? = nil) -> AVSpeechSynthesisVoice? {
        if let hint = voiceHint?.trimmingCharacters(in: .whitespacesAndNewlines), !hint.isEmpty {
            let language = Locale(identifier: localeID).language.languageCode
            let candidates = AVSpeechSynthesisVoice.speechVoices().filter {
                Locale(identifier: $0.language).language.languageCode == language
            }
            if let match = candidates.first(where: { $0.identifier == hint })
                ?? candidates.first(where: { $0.name.localizedCaseInsensitiveContains(hint) || $0.identifier.localizedCaseInsensitiveContains(hint) }) {
                return match
            }
        }
        return localeID.hasPrefix("en") ? AVSpeechSynthesisVoice(language: localeID) : preferredChineseVoice()
    }

    /// Resolve the highest-quality Chinese voice available on this iOS device, prioritizing
    /// Apple's Gryphon neural voice (`Linfei` / `Voice 2`) -> `.premium` -> `.enhanced` -> default.
    static func preferredChineseVoice() -> AVSpeechSynthesisVoice? {
        let voices = AVSpeechSynthesisVoice.speechVoices()
        if let exact = AVSpeechSynthesisVoice(identifier: preferredGryphonNeuralId)
            ?? voices.first(where: { $0.identifier == preferredGryphonNeuralId })
        {
            return exact
        }
        let zhCn = voices.filter {
            let lang = $0.language.lowercased()
            return (lang == "zh-cn" || lang == "zh_cn") && !$0.identifier.contains("eloquence")
        }
        if let gryphon = zhCn.first(where: { $0.identifier.localizedCaseInsensitiveContains("gryphon-neural") && $0.quality == .premium })
            ?? zhCn.first(where: { $0.identifier.localizedCaseInsensitiveContains("gryphon-neural") && $0.quality == .enhanced })
            ?? zhCn.first(where: { $0.identifier.localizedCaseInsensitiveContains("gryphon-neural") })
        {
            return gryphon
        }
        if let premium = zhCn.first(where: { $0.quality == .premium }) {
            return premium
        }
        if let enhanced = zhCn.first(where: { $0.quality == .enhanced }) {
            return enhanced
        }
        let zhAny = voices.filter {
            $0.language.lowercased().hasPrefix("zh") && !$0.identifier.contains("eloquence")
        }
        if let anyNeural = zhAny.first(where: { $0.identifier.localizedCaseInsensitiveContains("gryphon-neural") })
            ?? zhAny.first(where: { $0.quality == .premium })
            ?? zhAny.first(where: { $0.quality == .enhanced })
        {
            return anyNeural
        }
        return AVSpeechSynthesisVoice(language: "zh-CN")
            ?? AVSpeechSynthesisVoice(language: Locale.current.identifier)
    }

    static func resolvedVoiceInfo(localeID: String) -> SystemVoiceInfo? {
        guard let v = preferredVoice(localeID: localeID) else { return nil }
        let isGryphon = v.identifier.localizedCaseInsensitiveContains("gryphon-neural")
        let quality: String
        switch v.quality {
        case .premium:
            quality = "premium"
        case .enhanced:
            quality = isGryphon ? "gryphon-neural" : "enhanced"
        default:
            quality = isGryphon ? "gryphon-neural" : "default"
        }
        return SystemVoiceInfo(
            name: v.name,
            identifier: v.identifier,
            quality: quality,
            isNeural: isGryphon || v.quality == .premium || v.quality == .enhanced
        )
    }

    static func availableAudioInputs() -> [IOSAudioInputDeviceInfo] {
        let session = AVAudioSession.sharedInstance()
        let activeUid = session.currentRoute.inputs.first?.uid
        let rate = Int(session.sampleRate.rounded())
        let ports = session.availableInputs ?? []

        let mapped: [IOSAudioInputDeviceInfo] = ports.map { port in
            let transport: String
            switch port.portType {
            case .bluetoothHFP, .bluetoothLE, .bluetoothA2DP:
                transport = "bluetooth"
            case .builtInMic:
                transport = "built-in"
            case .headsetMic:
                transport = "headset"
            case .usbAudio:
                transport = "usb"
            default:
                transport = "other"
            }
            let channels = max(1, port.channels?.count ?? 1)
            return IOSAudioInputDeviceInfo(
                uid: port.uid,
                name: port.portName,
                transport: transport,
                sampleRate: rate > 0 ? rate : 16_000,
                channels: channels,
                isDefault: port.uid == activeUid
            )
        }
        return mapped.sorted { lhs, rhs in
            if lhs.isDefault != rhs.isDefault { return lhs.isDefault }
            if lhs.transport == "bluetooth" && rhs.transport != "bluetooth" { return true }
            if rhs.transport == "bluetooth" && lhs.transport != "bluetooth" { return false }
            return lhs.name.localizedCaseInsensitiveCompare(rhs.name) == .orderedAscending
        }
    }

    static func audioInputsJson() -> String {
        let arr = availableAudioInputs().map { $0.toJsonObject() }
        guard let data = try? JSONSerialization.data(withJSONObject: arr),
              let str = String(data: data, encoding: .utf8)
        else { return "[]" }
        return str
    }

    /// Configure AVAudioSession off the main thread for voice-first robot interaction
    /// (hardware AEC via `.voiceChat` + speaker routing + Bluetooth HFP + background keepalive).
    func configureAudioSession(active: Bool = true) {
        sessionQueue.async { [logger] in
            let session = AVAudioSession.sharedInstance()
            do {
                try session.setCategory(
                    .playAndRecord,
                    mode: .voiceChat,
                    options: [.defaultToSpeaker, .allowBluetoothHFP, .mixWithOthers]
                )
                try session.setPreferredSampleRate(16_000)
                try session.setPreferredIOBufferDuration(0.02)
                try session.setActive(active, options: active ? [] : [.notifyOthersOnDeactivation])
                let savedUid = UserDefaults.standard.string(forKey: "ohmybeni.preferredMicUid") ?? ""
                let savedLabel = UserDefaults.standard.string(forKey: "ohmybeni.preferredMicLabel") ?? ""
                if !savedUid.isEmpty || !savedLabel.isEmpty {
                    let target = (session.availableInputs ?? []).first(where: {
                        (!savedUid.isEmpty && $0.uid == savedUid)
                            || (!savedLabel.isEmpty && $0.portName == savedLabel)
                    })
                    try? session.setPreferredInput(target)
                }
                logger.info("Configured AVAudioSession (.playAndRecord / .voiceChat, active=\(active))")
            } catch {
                logger.error("AVAudioSession setup failed: \(error.localizedDescription, privacy: .public)")
            }
        }
    }

    /// Route iOS AVAudioSession input to a specific Bluetooth/USB/built-in microphone (or nil for automatic).
    func applyPreferredInput(uid: String, label: String) {
        let cleanUid = uid.trimmingCharacters(in: .whitespacesAndNewlines)
        let cleanLabel = label.trimmingCharacters(in: .whitespacesAndNewlines)
        if cleanUid.isEmpty && cleanLabel.isEmpty {
            UserDefaults.standard.removeObject(forKey: "ohmybeni.preferredMicUid")
            UserDefaults.standard.removeObject(forKey: "ohmybeni.preferredMicLabel")
        } else {
            UserDefaults.standard.set(cleanUid, forKey: "ohmybeni.preferredMicUid")
            UserDefaults.standard.set(cleanLabel, forKey: "ohmybeni.preferredMicLabel")
        }
        sessionQueue.async { [logger] in
            let session = AVAudioSession.sharedInstance()
            do {
                if cleanUid.isEmpty && cleanLabel.isEmpty {
                    try session.setPreferredInput(nil)
                    logger.info("Reset iOS preferred audio input to automatic")
                } else if let port = (session.availableInputs ?? []).first(where: {
                    (!cleanUid.isEmpty && $0.uid == cleanUid)
                        || (!cleanLabel.isEmpty && $0.portName == cleanLabel)
                }) {
                    try session.setPreferredInput(port)
                    logger.info("Set iOS preferred audio input to \(port.portName, privacy: .public)")
                } else {
                    try session.setPreferredInput(nil)
                }
            } catch {
                logger.error("Failed to set iOS preferred audio input: \(error.localizedDescription, privacy: .public)")
            }
        }
    }

    // MARK: - System Offline TTS (AVSpeechSynthesizer -> 48 kHz mono Int16 PCM for Beni Opus speaker)

    func synthesizePcm48k(
        text: String,
        voiceHint: String?,
        localeID: String,
        completion: @escaping @Sendable (Result<[Int16], Error>) -> Void
    ) {
        let cleaned = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleaned.isEmpty else {
            completion(.failure(NSError(domain: "OhMyBeniTTS", code: 1, userInfo: [NSLocalizedDescriptionKey: "Empty TTS text"])))
            return
        }

        ttsQueue.async { [weak self] in
            guard let self else { return }
            let synth = self.synthesizer ?? AVSpeechSynthesizer()
            self.synthesizer = synth

            let utterance = AVSpeechUtterance(string: cleaned)
            utterance.voice = NativeAudioManager.preferredVoice(localeID: localeID, voiceHint: voiceHint)
            // Keep natural neural prosody (pitchMultiplier = 1.0 avoids distortion on neural voices).
            utterance.rate = AVSpeechUtteranceDefaultSpeechRate
            utterance.pitchMultiplier = 1.0

            guard let targetFormat = AVAudioFormat(
                commonFormat: .pcmFormatInt16,
                sampleRate: 48_000,
                channels: 1,
                interleaved: true
            ) else {
                completion(.failure(NSError(domain: "OhMyBeniTTS", code: 2, userInfo: [NSLocalizedDescriptionKey: "Failed to build 48kHz PCM format"])))
                return
            }

            var accumulated: [Int16] = []
            var finished = false
            var converter: AVAudioConverter?
            var converterInputFormat: AVAudioFormat?

            synth.write(utterance) { buffer in
                guard !finished else { return }
                guard let pcmBuffer = buffer as? AVAudioPCMBuffer else { return }

                if pcmBuffer.frameLength == 0 {
                    finished = true
                    if accumulated.isEmpty {
                        completion(.failure(NSError(domain: "OhMyBeniTTS", code: 3, userInfo: [NSLocalizedDescriptionKey: "AVSpeechSynthesizer produced 0 PCM frames"])))
                    } else {
                        completion(.success(accumulated))
                    }
                    return
                }

                let srcFormat = pcmBuffer.format
                if converter == nil || converterInputFormat != srcFormat {
                    converter = AVAudioConverter(from: srcFormat, to: targetFormat)
                    converterInputFormat = srcFormat
                }

                if let conv = converter {
                    let ratio = targetFormat.sampleRate / max(srcFormat.sampleRate, 1.0)
                    let outCapacity = AVAudioFrameCount(ceil(Double(pcmBuffer.frameLength) * ratio)) + 64
                    guard let outBuf = AVAudioPCMBuffer(pcmFormat: targetFormat, frameCapacity: outCapacity) else {
                        return
                    }
                    var consumed = false
                    var convErr: NSError?
                    let status = conv.convert(to: outBuf, error: &convErr) { _, outStatus in
                        if consumed {
                            outStatus.pointee = .noDataNow
                            return nil
                        }
                        consumed = true
                        outStatus.pointee = .haveData
                        return pcmBuffer
                    }
                    if status != .error, outBuf.frameLength > 0, let ptr = outBuf.int16ChannelData?[0] {
                        let count = Int(outBuf.frameLength)
                        accumulated.append(contentsOf: UnsafeBufferPointer(start: ptr, count: count))
                    }
                }
            }
        }
    }

    // MARK: - System Offline ASR (iOS 26 SpeechAnalyzer / SpeechTranscriber + SFSpeechRecognizer fallback)

    func transcribePcm16k(
        pcm16kLe: Data,
        contextualStrings: [String] = [],
        localeID: String,
        completion: @escaping @Sendable (Result<String, Error>) -> Void
    ) {
        Task.detached(priority: .userInitiated) { [weak self] in
            guard let self else { return }
            do {
                let text = try await self.runOfflineAsr(
                    pcm16kLe: pcm16kLe,
                    contextualStrings: contextualStrings,
                    localeID: localeID
                )
                completion(.success(text))
            } catch {
                let detail = error as NSError
                if localeID.hasPrefix("en"), detail.domain != "OhMyBeniASR", Locale.preferredLanguages.first?.hasPrefix("en") == false {
                    let message = "Speech recognition failed. " + detail.localizedDescription
                    completion(.failure(NSError(domain: detail.domain, code: detail.code, userInfo: [
                        NSLocalizedDescriptionKey: message, NSUnderlyingErrorKey: detail,
                    ])))
                } else {
                    completion(.failure(error))
                }
            }
        }
    }

    private func runOfflineAsr(pcm16kLe: Data, contextualStrings: [String], localeID: String) async throws -> String {
        guard pcm16kLe.count >= 640 else {
            return ""
        }
        let wavUrl = try writeTempWav16k(pcm16kLe: pcm16kLe)
        defer { try? FileManager.default.removeItem(at: wavUrl) }

        // Path 1: iOS 26+ native SpeechAnalyzer + SpeechTranscriber (guarded by runtime symbol probe
        // so early iOS 26.0 runtimes missing SpeechTranscriber symbols fall back cleanly without crashing)
        if #available(iOS 26.0, *), Self.supportsSpeechAnalyzerRuntime() {
            if let text = try await trySpeechAnalyzer(wavUrl: wavUrl, contextualStrings: contextualStrings, localeID: localeID) {
                return text
            }
        }

        // Path 2: Fallback to SFSpeechRecognizer (on-device preferred)
        return try await runLegacySpeechRecognizer(wavUrl: wavUrl, contextualStrings: contextualStrings, localeID: localeID)
    }

    private static func supportsSpeechAnalyzerRuntime() -> Bool {
        let rtldDefault = UnsafeMutableRawPointer(bitPattern: -2)
        return dlsym(rtldDefault, "$s6Speech0A11TranscriberC11isAvailableSbvgZ") != nil
    }

    @available(iOS 26.0, *)
    private func trySpeechAnalyzer(wavUrl: URL, contextualStrings: [String], localeID: String) async throws -> String? {
        guard SpeechTranscriber.isAvailable else {
            return nil
        }
        let locale: Locale
        if let equivalent = await SpeechTranscriber.supportedLocale(equivalentTo: Locale(identifier: localeID)) {
            locale = equivalent
        } else {
            let supported = await SpeechTranscriber.supportedLocales
            guard let fallback = supported.first(where: {
                let id = $0.identifier.lowercased()
                if localeID == "en-US" { return id.hasPrefix("en") }
                return id == "zh-cn" || id == "zh_cn" || id.hasPrefix("zh-hans") || id.hasPrefix("zh_hans")
            }) ?? supported.first(where: { $0.language.languageCode?.identifier == Locale(identifier: localeID).language.languageCode?.identifier }) else {
                return nil
            }
            locale = fallback
        }

        // CRITICAL (BENI-32): Reserve locale BEFORE checking AssetInventory.status!
        // On iOS 26/27, unreserved installed assets report `.supported` instead of `.installed`.
        _ = try? await AssetInventory.reserve(locale: locale)

        let transcriber = SpeechTranscriber(locale: locale, preset: .transcription)
        let status = await AssetInventory.status(forModules: [transcriber])
        guard status == .installed else {
            // Trigger background download when supported on physical hardware, fall back for this turn
            if status == .supported {
                Task.detached(priority: .background) {
                    _ = try? await AssetInventory.reserve(locale: locale)
                    if let req = try? await AssetInventory.assetInstallationRequest(supporting: [transcriber]) {
                        try? await req.downloadAndInstall()
                    }
                }
            }
            return nil
        }

        let audioFile = try AVAudioFile(forReading: wavUrl)
        let options = SpeechAnalyzer.Options(priority: .userInitiated, modelRetention: .processLifetime)
        let analyzer = SpeechAnalyzer(modules: [transcriber], options: options)
        if !contextualStrings.isEmpty {
            let context = AnalysisContext()
            context.contextualStrings[.general] = contextualStrings
            try? await analyzer.setContext(context)
        }

        let collectTask = Task<String, Error> {
            var pieces: [String] = []
            for try await result in transcriber.results {
                if result.isFinal {
                    let s = String(result.text.characters).trimmingCharacters(in: .whitespacesAndNewlines)
                    if !s.isEmpty { pieces.append(s) }
                }
            }
            return pieces.joined()
        }

        _ = try await analyzer.analyzeSequence(from: audioFile)
        try await analyzer.finalizeAndFinishThroughEndOfInput()
        let transcript = try await collectTask.value
        return transcript
    }

    private func runLegacySpeechRecognizer(wavUrl: URL, contextualStrings: [String], localeID: String) async throws -> String {
        let authStatus = await withCheckedContinuation { cont in
            SFSpeechRecognizer.requestAuthorization { status in
                cont.resume(returning: status)
            }
        }
        guard authStatus == .authorized else {
            throw NSError(
                domain: "OhMyBeniASR",
                code: 10,
                userInfo: [NSLocalizedDescriptionKey: localeID.hasPrefix("en")
                    ? "Allow OhMyBeni to use Speech Recognition in Settings → Privacy & Security → Speech Recognition."
                    : "未授权 iOS 语音识别权限（请在系统设置中允许语音识别）"]
            )
        }
        guard let recognizer = SFSpeechRecognizer(locale: Locale(identifier: localeID)),
              recognizer.isAvailable
        else {
            throw NSError(
                domain: "OhMyBeniASR",
                code: 11,
                userInfo: [NSLocalizedDescriptionKey: localeID.hasPrefix("en")
                    ? "Speech recognition is currently unavailable on this device."
                    : "当前设备系统语音识别暂不可用"]
            )
        }

        let request = SFSpeechURLRecognitionRequest(url: wavUrl)
        request.shouldReportPartialResults = false
        if !contextualStrings.isEmpty {
            request.contextualStrings = contextualStrings
        }
        if recognizer.supportsOnDeviceRecognition {
            request.requiresOnDeviceRecognition = true
        }

        return try await withCheckedThrowingContinuation { cont in
            var settled = false
            recognizer.recognitionTask(with: request) { result, error in
                guard !settled else { return }
                if let error {
                    settled = true
                    cont.resume(throwing: error)
                    return
                }
                if let result, result.isFinal {
                    settled = true
                    cont.resume(returning: result.bestTranscription.formattedString.trimmingCharacters(in: .whitespacesAndNewlines))
                }
            }
        }
    }

    private func writeTempWav16k(pcm16kLe: Data) throws -> URL {
        let url = FileManager.default.temporaryDirectory
            .appendingPathComponent("beni-asr-\(UUID().uuidString).wav")
        let dataLen = UInt32(pcm16kLe.count)
        let riffLen = 36 &+ dataLen
        var wav = Data(capacity: 44 + pcm16kLe.count)
        wav.append(contentsOf: "RIFF".utf8)
        withUnsafeBytes(of: riffLen.littleEndian) { wav.append(contentsOf: $0) }
        wav.append(contentsOf: "WAVEfmt ".utf8)
        withUnsafeBytes(of: UInt32(16).littleEndian) { wav.append(contentsOf: $0) }
        withUnsafeBytes(of: UInt16(1).littleEndian) { wav.append(contentsOf: $0) }     // PCM
        withUnsafeBytes(of: UInt16(1).littleEndian) { wav.append(contentsOf: $0) }     // mono
        withUnsafeBytes(of: UInt32(16_000).littleEndian) { wav.append(contentsOf: $0) } // sample rate
        withUnsafeBytes(of: UInt32(32_000).littleEndian) { wav.append(contentsOf: $0) } // byte rate
        withUnsafeBytes(of: UInt16(2).littleEndian) { wav.append(contentsOf: $0) }     // block align
        withUnsafeBytes(of: UInt16(16).littleEndian) { wav.append(contentsOf: $0) }    // bits/sample
        wav.append(contentsOf: "data".utf8)
        withUnsafeBytes(of: dataLen.littleEndian) { wav.append(contentsOf: $0) }
        wav.append(pcm16kLe)
        try wav.write(to: url, options: .atomic)
        return url
    }
}
