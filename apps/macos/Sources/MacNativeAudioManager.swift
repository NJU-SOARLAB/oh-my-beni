import AVFoundation
import CoreAudio
import Darwin
import Foundation
import Speech
import os.log

/// Snapshot of a live macOS CoreAudio input device (Built-in, Bluetooth HFP/LE, USB, Continuity, Virtual).
struct MacAudioInputDeviceInfo: Sendable, Equatable {
    let deviceId: AudioDeviceID
    let uid: String
    let name: String
    let transport: String
    let sampleRate: Double
    let channels: Int
    let isDefault: Bool

    func toJsonObject() -> [String: Any] {
        [
            "uid": uid,
            "name": name,
            "transport": transport,
            "sampleRate": Int(sampleRate.rounded()),
            "channels": channels,
            "isDefault": isDefault,
        ]
    }
}

/// Real-time CoreAudio HAL monitor that tracks connected microphones (including Bluetooth HFP/LE mics
/// such as DJI Mic Mini / AirPods) and system default input switches so WKWebView can immediately
/// display and hot-switch microphones without getting stuck on a stale Built-in track.
final class MacAudioInputMonitor: @unchecked Sendable {
    private let queue = DispatchQueue(label: "com.soarlab.ohmybeni.macos.audioinputs", qos: .utility)
    private let lock = NSLock()
    private var devicesBlock: AudioObjectPropertyListenerBlock?
    private var defaultInputBlock: AudioObjectPropertyListenerBlock?
    private var debounceWork: DispatchWorkItem?
    private var onChange: (@Sendable ([MacAudioInputDeviceInfo]) -> Void)?
    private var started = false

    func start(onChange: @escaping @Sendable ([MacAudioInputDeviceInfo]) -> Void) {
        lock.lock()
        self.onChange = onChange
        if started {
            lock.unlock()
            scheduleRefresh(delay: 0.0)
            return
        }
        started = true

        let devBlock: AudioObjectPropertyListenerBlock = { [weak self] _, _ in
            self?.scheduleRefresh(delay: 0.25)
        }
        let defBlock: AudioObjectPropertyListenerBlock = { [weak self] _, _ in
            self?.scheduleRefresh(delay: 0.25)
        }
        self.devicesBlock = devBlock
        self.defaultInputBlock = defBlock
        lock.unlock()

        var devicesAddr = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyDevices,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        AudioObjectAddPropertyListenerBlock(
            AudioObjectID(kAudioObjectSystemObject),
            &devicesAddr,
            queue,
            devBlock
        )

        var defInAddr = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyDefaultInputDevice,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        AudioObjectAddPropertyListenerBlock(
            AudioObjectID(kAudioObjectSystemObject),
            &defInAddr,
            queue,
            defBlock
        )

        scheduleRefresh(delay: 0.0)
    }

    func refreshNow() {
        scheduleRefresh(delay: 0.0)
    }

    func stop() {
        lock.lock()
        let wasStarted = started
        started = false
        let devBlock = devicesBlock
        let defBlock = defaultInputBlock
        devicesBlock = nil
        defaultInputBlock = nil
        debounceWork?.cancel()
        debounceWork = nil
        onChange = nil
        lock.unlock()

        guard wasStarted else { return }

        if let devBlock {
            var devicesAddr = AudioObjectPropertyAddress(
                mSelector: kAudioHardwarePropertyDevices,
                mScope: kAudioObjectPropertyScopeGlobal,
                mElement: kAudioObjectPropertyElementMain
            )
            AudioObjectRemovePropertyListenerBlock(
                AudioObjectID(kAudioObjectSystemObject),
                &devicesAddr,
                queue,
                devBlock
            )
        }
        if let defBlock {
            var defInAddr = AudioObjectPropertyAddress(
                mSelector: kAudioHardwarePropertyDefaultInputDevice,
                mScope: kAudioObjectPropertyScopeGlobal,
                mElement: kAudioObjectPropertyElementMain
            )
            AudioObjectRemovePropertyListenerBlock(
                AudioObjectID(kAudioObjectSystemObject),
                &defInAddr,
                queue,
                defBlock
            )
        }
    }

    deinit {
        stop()
    }

    private func scheduleRefresh(delay: TimeInterval) {
        lock.lock()
        debounceWork?.cancel()
        let work = DispatchWorkItem { [weak self] in
            guard let self else { return }
            let list = Self.listAudioInputs()
            self.lock.lock()
            let cb = self.onChange
            self.lock.unlock()
            cb?(list)
        }
        debounceWork = work
        lock.unlock()

        if delay <= 0 {
            queue.async(execute: work)
        } else {
            queue.asyncAfter(deadline: .now() + delay, execute: work)
        }
    }

    static func listAudioInputs() -> [MacAudioInputDeviceInfo] {
        var propSize: UInt32 = 0
        var devicesAddr = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyDevices,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        guard AudioObjectGetPropertyDataSize(
            AudioObjectID(kAudioObjectSystemObject),
            &devicesAddr,
            0,
            nil,
            &propSize
        ) == noErr, propSize > 0 else {
            return []
        }

        let count = Int(propSize) / MemoryLayout<AudioDeviceID>.size
        var deviceIds = [AudioDeviceID](repeating: 0, count: count)
        guard AudioObjectGetPropertyData(
            AudioObjectID(kAudioObjectSystemObject),
            &devicesAddr,
            0,
            nil,
            &propSize,
            &deviceIds
        ) == noErr else {
            return []
        }

        var defaultInputId: AudioDeviceID = 0
        var defSize = UInt32(MemoryLayout<AudioDeviceID>.size)
        var defAddr = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyDefaultInputDevice,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        _ = AudioObjectGetPropertyData(
            AudioObjectID(kAudioObjectSystemObject),
            &defAddr,
            0,
            nil,
            &defSize,
            &defaultInputId
        )

        var results: [MacAudioInputDeviceInfo] = []
        results.reserveCapacity(deviceIds.count)

        for devId in deviceIds {
            let channels = inputChannelCount(for: devId)
            guard channels > 0 else { continue }
            guard isDeviceAlive(devId) else { continue }
            guard !isDeviceHidden(devId) else { continue }

            let uid = copyStringProperty(devId, selector: kAudioDevicePropertyDeviceUID) ?? ""
            let name = copyStringProperty(devId, selector: kAudioObjectPropertyName) ?? ""
            guard !uid.isEmpty, !name.isEmpty else { continue }

            // Skip WebKit/CoreAudio internal private aggregate devices.
            if uid.hasPrefix("CADefaultDeviceAggregate") || uid.contains("VPAUAggregate")
                || name.hasPrefix("CADefaultDeviceAggregate") || name.contains("VPAUAggregate")
            {
                continue
            }

            let transportCode = readUInt32Property(devId, selector: kAudioDevicePropertyTransportType) ?? 0
            let transport = classifyTransport(code: transportCode, uid: uid, name: name)
            let sampleRate = readFloat64Property(devId, selector: kAudioDevicePropertyNominalSampleRate) ?? 0

            results.append(
                MacAudioInputDeviceInfo(
                    deviceId: devId,
                    uid: uid,
                    name: name,
                    transport: transport,
                    sampleRate: sampleRate,
                    channels: channels,
                    isDefault: devId == defaultInputId
                )
            )
        }

        // Order: default first, then real hardware (Bluetooth / USB / Continuity / Built-in), then virtual drivers.
        let rank: (MacAudioInputDeviceInfo) -> Int = { dev in
            if dev.isDefault { return 0 }
            switch dev.transport {
            case "bluetooth": return 1
            case "usb": return 2
            case "headset": return 3
            case "built-in": return 4
            case "continuity": return 5
            case "other": return 6
            case "virtual": return 7
            default: return 6
            }
        }
        return results.sorted { lhs, rhs in
            let rl = rank(lhs)
            let rr = rank(rhs)
            if rl != rr { return rl < rr }
            return lhs.name.localizedCaseInsensitiveCompare(rhs.name) == .orderedAscending
        }
    }

    static func audioInputsJson(from devices: [MacAudioInputDeviceInfo]? = nil) -> String {
        let list = devices ?? listAudioInputs()
        let arr = list.map { $0.toJsonObject() }
        guard let data = try? JSONSerialization.data(withJSONObject: arr),
              let str = String(data: data, encoding: .utf8)
        else { return "[]" }
        return str
    }

    private static func inputChannelCount(for deviceId: AudioDeviceID) -> Int {
        var size: UInt32 = 0
        var addr = AudioObjectPropertyAddress(
            mSelector: kAudioDevicePropertyStreamConfiguration,
            mScope: kAudioDevicePropertyScopeInput,
            mElement: kAudioObjectPropertyElementMain
        )
        guard AudioObjectGetPropertyDataSize(deviceId, &addr, 0, nil, &size) == noErr, size > 0 else {
            return 0
        }
        let raw = UnsafeMutableRawPointer.allocate(
            byteCount: Int(size),
            alignment: MemoryLayout<AudioBufferList>.alignment
        )
        defer { raw.deallocate() }
        guard AudioObjectGetPropertyData(deviceId, &addr, 0, nil, &size, raw) == noErr else {
            return 0
        }
        let list = UnsafeMutableAudioBufferListPointer(raw.assumingMemoryBound(to: AudioBufferList.self))
        var channels = 0
        for buf in list {
            channels += Int(buf.mNumberChannels)
        }
        return channels
    }

    private static func isDeviceAlive(_ deviceId: AudioDeviceID) -> Bool {
        (readUInt32Property(deviceId, selector: kAudioDevicePropertyDeviceIsAlive) ?? 1) != 0
    }

    private static func isDeviceHidden(_ deviceId: AudioDeviceID) -> Bool {
        (readUInt32Property(deviceId, selector: kAudioDevicePropertyIsHidden) ?? 0) != 0
    }

    private static func copyStringProperty(_ deviceId: AudioDeviceID, selector: AudioObjectPropertySelector) -> String? {
        var addr = AudioObjectPropertyAddress(
            mSelector: selector,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        guard AudioObjectHasProperty(deviceId, &addr) else { return nil }
        var ref: Unmanaged<CFString>?
        var size = UInt32(MemoryLayout<Unmanaged<CFString>?>.size)
        let status = AudioObjectGetPropertyData(deviceId, &addr, 0, nil, &size, &ref)
        guard status == noErr, let cfStr = ref?.takeRetainedValue() else { return nil }
        return cfStr as String
    }

    private static func readUInt32Property(_ deviceId: AudioDeviceID, selector: AudioObjectPropertySelector) -> UInt32? {
        var addr = AudioObjectPropertyAddress(
            mSelector: selector,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        guard AudioObjectHasProperty(deviceId, &addr) else { return nil }
        var value: UInt32 = 0
        var size = UInt32(MemoryLayout<UInt32>.size)
        guard AudioObjectGetPropertyData(deviceId, &addr, 0, nil, &size, &value) == noErr else { return nil }
        return value
    }

    private static func readFloat64Property(_ deviceId: AudioDeviceID, selector: AudioObjectPropertySelector) -> Float64? {
        var addr = AudioObjectPropertyAddress(
            mSelector: selector,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        guard AudioObjectHasProperty(deviceId, &addr) else { return nil }
        var value: Float64 = 0
        var size = UInt32(MemoryLayout<Float64>.size)
        guard AudioObjectGetPropertyData(deviceId, &addr, 0, nil, &size, &value) == noErr else { return nil }
        return value
    }

    private static func classifyTransport(code: UInt32, uid: String, name: String) -> String {
        switch code {
        case kAudioDeviceTransportTypeBluetooth, kAudioDeviceTransportTypeBluetoothLE:
            return "bluetooth"
        case kAudioDeviceTransportTypeBuiltIn:
            return "built-in"
        case kAudioDeviceTransportTypeUSB:
            return "usb"
        case kAudioDeviceTransportTypeVirtual, kAudioDeviceTransportTypeAggregate:
            return "virtual"
        default:
            break
        }
        // Continuity Camera / iPhone mic uses FourCC 'ccwd' / 'ccwl' / 'ccap' on macOS 13+.
        let fourCC = String(
            bytes: [
                UInt8((code >> 24) & 0xFF),
                UInt8((code >> 16) & 0xFF),
                UInt8((code >> 8) & 0xFF),
                UInt8(code & 0xFF),
            ],
            encoding: .ascii
        ) ?? ""
        if fourCC.hasPrefix("cc") {
            return "continuity"
        }
        let lowerName = name.lowercased()
        let lowerUid = uid.lowercased()
        if lowerUid.contains("virtual") || lowerName.contains("virtual") || lowerName.contains("blackhole") {
            return "virtual"
        }
        if lowerName.contains("bluetooth") || lowerName.contains("airpods") || lowerName.contains("dji mic") {
            return "bluetooth"
        }
        return "other"
    }
}

/// Metadata describing the resolved Apple system TTS voice on this Mac.
struct MacSystemVoiceInfo: Encodable, Sendable {
    let name: String
    let identifier: String
    let quality: String
    let isNeural: Bool

    enum CodingKeys: String, CodingKey {
        case name, identifier, quality
        case isNeural = "is_neural"
    }
}

/// Native macOS offline TTS (`AVSpeechSynthesizer.write` -> 48 kHz mono Int16 PCM)
/// and offline ASR (macOS 26+ `SpeechAnalyzer`/`SpeechTranscriber` guarded by runtime
/// `dlsym` probe + `-weak_framework Speech`, falling back cleanly to `SFSpeechRecognizer`).
final class MacNativeAudioManager: @unchecked Sendable {
    static let preferredGryphonNeuralId = "com.apple.ttsbundle.gryphon-neural_Linfei_zh-CN_premium"

    private let logger = Logger(subsystem: "com.soarlab.ohmybeni.macos", category: "NativeAudio")
    private let activeLock = NSLock()
    private var activeTasks: [UUID: MacTtsSynthesisTask] = [:]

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

    /// Resolve the highest-quality Chinese voice available on this Mac, explicitly prioritizing
    /// Apple's built-in Gryphon neural voice (`Linfei` / `Voice 2`) over legacy compact `Tingting`.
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

    static func resolvedVoiceInfo(localeID: String) -> MacSystemVoiceInfo? {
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
        return MacSystemVoiceInfo(
            name: v.name,
            identifier: v.identifier,
            quality: quality,
            isNeural: isGryphon || v.quality == .premium || v.quality == .enhanced
        )
    }

    // MARK: - System Offline TTS (AVSpeechSynthesizer.write -> 48 kHz mono Int16 PCM)

    func synthesizePcm48k(
        text: String,
        voiceHint: String?,
        localeID: String,
        completion: @escaping @Sendable (Result<[Int16], Error>) -> Void
    ) {
        let cleaned = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleaned.isEmpty else {
            completion(.failure(NSError(domain: "OhMyBeniMacTTS", code: 1, userInfo: [NSLocalizedDescriptionKey: "Empty TTS text"])))
            return
        }

        let taskId = UUID()
        let task = MacTtsSynthesisTask(
            text: cleaned,
            voiceHint: voiceHint,
            localeID: localeID,
            logger: logger
        ) { [weak self] result in
            if let self {
                self.activeLock.lock()
                self.activeTasks.removeValue(forKey: taskId)
                self.activeLock.unlock()
            }
            completion(result)
        }

        activeLock.lock()
        activeTasks[taskId] = task
        activeLock.unlock()

        // Drive AVSpeechSynthesizer from the main queue so AppKit's RunLoop always pumps audio callbacks.
        DispatchQueue.main.async {
            task.start()
        }
    }

    // MARK: - System Offline ASR (macOS 26 SpeechAnalyzer / SpeechTranscriber + SFSpeechRecognizer fallback)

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
                if localeID.hasPrefix("en"), detail.domain != "OhMyBeniMacASR", Locale.preferredLanguages.first?.hasPrefix("en") == false {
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

        // Path 1: macOS 26+ native SpeechAnalyzer + SpeechTranscriber (guarded by runtime symbol probe
        // so macOS 15 or runtimes without SpeechTranscriber symbols fall back cleanly without crashing).
        if #available(macOS 26.0, *), Self.supportsSpeechAnalyzerRuntime() {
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

    @available(macOS 26.0, *)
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
        // On macOS 26/27, unreserved installed assets report `.supported` instead of `.installed`.
        _ = try? await AssetInventory.reserve(locale: locale)

        let transcriber = SpeechTranscriber(locale: locale, preset: .transcription)
        let status = await AssetInventory.status(forModules: [transcriber])
        guard status == .installed else {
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
        return try await collectTask.value
    }

    private func runLegacySpeechRecognizer(wavUrl: URL, contextualStrings: [String], localeID: String) async throws -> String {
        let authStatus = await withCheckedContinuation { cont in
            SFSpeechRecognizer.requestAuthorization { status in
                cont.resume(returning: status)
            }
        }
        guard authStatus == .authorized else {
            throw NSError(
                domain: "OhMyBeniMacASR",
                code: 10,
                userInfo: [NSLocalizedDescriptionKey: localeID.hasPrefix("en")
                    ? "Allow OhMyBeni to use Speech Recognition in System Settings → Privacy & Security → Speech Recognition."
                    : "未授权 macOS 语音识别权限（请在「系统设置 → 隐私与安全性 → 语音识别」中允许 OhMyBeni）"]
            )
        }
        guard let recognizer = SFSpeechRecognizer(locale: Locale(identifier: localeID)),
              recognizer.isAvailable
        else {
            throw NSError(
                domain: "OhMyBeniMacASR",
                code: 11,
                userInfo: [NSLocalizedDescriptionKey: localeID.hasPrefix("en")
                    ? "Speech recognition is currently unavailable on this Mac."
                    : "当前 Mac 系统语音识别暂不可用"]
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
            let gate = OnceFlag()
            recognizer.recognitionTask(with: request) { result, error in
                if let error {
                    if gate.claim() {
                        cont.resume(throwing: error)
                    }
                    return
                }
                if let result, result.isFinal {
                    if gate.claim() {
                        cont.resume(returning: result.bestTranscription.formattedString.trimmingCharacters(in: .whitespacesAndNewlines))
                    }
                }
            }
        }
    }

    private func writeTempWav16k(pcm16kLe: Data) throws -> URL {
        let url = FileManager.default.temporaryDirectory
            .appendingPathComponent("beni-mac-asr-\(UUID().uuidString).wav")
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

/// Thread-safe one-shot latch for Swift 6 `@Sendable` callbacks.
private final class OnceFlag: @unchecked Sendable {
    private let lock = NSLock()
    private var claimed = false

    func claim() -> Bool {
        lock.lock()
        defer { lock.unlock() }
        guard !claimed else { return false }
        claimed = true
        return true
    }
}

/// Self-contained per-utterance `AVSpeechSynthesizer` synthesis runner that handles both
/// trailing zero-length buffers and `didFinish` / `didCancel` delegate callbacks cleanly.
private final class MacTtsSynthesisTask: NSObject, AVSpeechSynthesizerDelegate, @unchecked Sendable {
    private let text: String
    private let localeID: String
    private let voiceHint: String?
    private let logger: Logger
    private let completion: @Sendable (Result<[Int16], Error>) -> Void

    private let stateLock = NSLock()
    private var synthesizer: AVSpeechSynthesizer?
    private var converter: AVAudioConverter?
    private var converterInputFormat: AVAudioFormat?
    private var accumulated: [Int16] = []
    private var finished = false
    private var timeoutWork: DispatchWorkItem?

    private static let targetFormat = AVAudioFormat(
        commonFormat: .pcmFormatInt16,
        sampleRate: 48_000,
        channels: 1,
        interleaved: true
    )

    init(
        text: String,
        voiceHint: String?,
        localeID: String,
        logger: Logger,
        completion: @escaping @Sendable (Result<[Int16], Error>) -> Void
    ) {
        self.text = text
        self.localeID = localeID
        self.voiceHint = voiceHint
        self.logger = logger
        self.completion = completion
        super.init()
    }

    func start() {
        guard let targetFormat = Self.targetFormat else {
            finish(with: .failure(NSError(domain: "OhMyBeniMacTTS", code: 2, userInfo: [NSLocalizedDescriptionKey: "Failed to create 48kHz PCM format"])))
            return
        }

        let synth = AVSpeechSynthesizer()
        synth.delegate = self

        let utterance = AVSpeechUtterance(string: text)
        utterance.voice = MacNativeAudioManager.preferredVoice(localeID: localeID, voiceHint: voiceHint)
        // Keep natural neural prosody (pitchMultiplier = 1.0 avoids metallic distortion on Gryphon neural voices).
        utterance.rate = AVSpeechUtteranceDefaultSpeechRate
        utterance.pitchMultiplier = 1.0

        let timeout = DispatchWorkItem { [weak self] in
            self?.finishFromCurrentBuffer(reason: "AVSpeechSynthesizer synthesis timed out")
        }

        stateLock.lock()
        self.synthesizer = synth
        self.timeoutWork = timeout
        stateLock.unlock()

        DispatchQueue.global(qos: .userInitiated).asyncAfter(deadline: .now() + 20.0, execute: timeout)

        synth.write(utterance) { [weak self] buffer in
            guard let self, let pcmBuffer = buffer as? AVAudioPCMBuffer else { return }
            self.handleBuffer(pcmBuffer, targetFormat: targetFormat)
        }
    }

    private func handleBuffer(_ pcmBuffer: AVAudioPCMBuffer, targetFormat: AVAudioFormat) {
        stateLock.lock()
        if finished {
            stateLock.unlock()
            return
        }

        if pcmBuffer.frameLength == 0 {
            let samples = accumulated
            finished = true
            let timeout = timeoutWork
            timeoutWork = nil
            synthesizer?.delegate = nil
            synthesizer = nil
            stateLock.unlock()

            timeout?.cancel()
            if samples.isEmpty {
                completion(.failure(NSError(domain: "OhMyBeniMacTTS", code: 3, userInfo: [NSLocalizedDescriptionKey: "AVSpeechSynthesizer produced 0 PCM frames"])))
            } else {
                completion(.success(samples))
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
            if let outBuf = AVAudioPCMBuffer(pcmFormat: targetFormat, frameCapacity: outCapacity) {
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
                } else if let convErr {
                    logger.debug("AVAudioConverter error: \(convErr.localizedDescription, privacy: .public)")
                }
            }
        }
        stateLock.unlock()
    }

    func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didFinish utterance: AVSpeechUtterance) {
        finishFromCurrentBuffer(reason: "AVSpeechSynthesizer finished with 0 PCM frames")
    }

    func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didCancel utterance: AVSpeechUtterance) {
        finishFromCurrentBuffer(reason: "AVSpeechSynthesizer cancelled")
    }

    private func finishFromCurrentBuffer(reason: String) {
        stateLock.lock()
        guard !finished else {
            stateLock.unlock()
            return
        }
        finished = true
        let samples = accumulated
        let timeout = timeoutWork
        timeoutWork = nil
        synthesizer?.delegate = nil
        synthesizer = nil
        stateLock.unlock()

        timeout?.cancel()
        if samples.isEmpty {
            completion(.failure(NSError(domain: "OhMyBeniMacTTS", code: 4, userInfo: [NSLocalizedDescriptionKey: reason])))
        } else {
            completion(.success(samples))
        }
    }

    private func finish(with result: Result<[Int16], Error>) {
        stateLock.lock()
        guard !finished else {
            stateLock.unlock()
            return
        }
        finished = true
        let timeout = timeoutWork
        timeoutWork = nil
        synthesizer?.delegate = nil
        synthesizer = nil
        stateLock.unlock()

        timeout?.cancel()
        completion(result)
    }
}
