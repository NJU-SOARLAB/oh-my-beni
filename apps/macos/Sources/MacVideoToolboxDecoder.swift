import CoreImage
import CoreMedia
import CoreVideo
import Foundation
import VideoToolbox
import os.log

/// Apple Silicon hardware-accelerated HEVC (H.265) Annex-B decoder powered by VideoToolbox.
/// Parses Annex-B VPS/SPS/PPS NALUs per camera (`main` / `stereo`), decodes via
/// `VTDecompressionSession` into native NV12 IOSurfaces, converts `CVImageBuffer` to JPEG
/// inside an `autoreleasepool` using GPU-backed `CIContext`, and feeds frames directly back
/// into Rust `VideoDecoderHub`.
///
/// Key HEVC stability guarantees:
/// - Never drops isolated P-frames mid-GOP (dropping even 1 P-frame breaks HEVC inter-prediction).
/// - Never tears down `VTDecompressionSession` on bitstream reference errors (`-12909`/`-17694`);
///   instead pauses orphaned P-frames, triggers a throttled RTCP PLI keyframe request, and resumes
///   cleanly on the next IRAP (`16...23`).
/// - Recreates `VTDecompressionSession` strictly on parameter changes or genuine session errors
///   (`-12903` `kVTInvalidSessionErr` / `-12911` `kVTVideoDecoderMalfunctionErr` / sleep-wake),
///   waiting cleanly for an IRAP keyframe before feeding a fresh empty DPB.
final class MacVideoToolboxDecoder: @unchecked Sendable {
    typealias DecodedJpegHandler = @Sendable (
        _ camera: String,
        _ jpeg: Data,
        _ width: UInt32,
        _ height: UInt32,
        _ tsMs: UInt64
    ) -> Void
    typealias KeyframeRequestHandler = @Sendable (_ camera: String) -> Void
    typealias EncodeParamsProvider = @Sendable () -> (jpegQuality: CGFloat, targetFps: Int)

    private final class CameraPipeline: @unchecked Sendable {
        let camera: String
        let encodeQueue: DispatchQueue
        let ciContext: CIContext
        var vps: Data?
        var sps: Data?
        var pps: Data?
        var formatDescription: CMVideoFormatDescription?
        var session: VTDecompressionSession?
        var needsKeyframe: Bool = true
        var lastKeyframeRequestAt: CFAbsoluteTime = 0
        var lastErrorLogAt: CFAbsoluteTime = 0
        var lastLoggedError: OSStatus = noErr
        var suppressedErrors: Int = 0
        var lastDiagLogAt: CFAbsoluteTime = 0
        var diagInAu: Int = 0
        var diagDecodedOk: Int = 0
        var diagJpegOut: Int = 0
        var diagErrBadData: Int = 0
        var diagErrRefMissing: Int = 0
        var diagErrSession: Int = 0
        var lastNalSummary: String = ""

        private let stateLock = NSLock()
        private var lastJpegSentAt: CFAbsoluteTime = 0
        private var encodingInFlight: Bool = false

        init(camera: String) {
            self.camera = camera
            self.encodeQueue = DispatchQueue(
                label: "com.soarlab.ohmybeni.macos.videotoolbox.encode.\(camera)",
                qos: .userInitiated
            )
            self.ciContext = CIContext(options: [
                .useSoftwareRenderer: false,
                .cacheIntermediates: false,
            ])
        }

        func tryBeginEncode(minInterval: CFAbsoluteTime) -> Bool {
            stateLock.lock()
            defer { stateLock.unlock() }
            guard !encodingInFlight else { return false }
            let now = CFAbsoluteTimeGetCurrent()
            if minInterval > 0, now - lastJpegSentAt < minInterval {
                return false
            }
            lastJpegSentAt = now
            encodingInFlight = true
            return true
        }

        func endEncode() {
            stateLock.lock()
            encodingInFlight = false
            stateLock.unlock()
        }

        deinit {
            if let s = session {
                VTDecompressionSessionInvalidate(s)
            }
        }
    }

    private let logger = Logger(subsystem: "com.soarlab.ohmybeni.macos", category: "VideoToolbox")
    private let queue = DispatchQueue(label: "com.soarlab.ohmybeni.macos.videotoolbox", qos: .userInteractive)
    private let colorSpace = CGColorSpaceCreateDeviceRGB()
    private let maxEmergencyBacklog = 120
    private let keyframeRequestInterval: CFAbsoluteTime = 1.2

    private let backlogLock = NSLock()
    private var pendingByCamera: [String: Int] = [:]

    private var pipelines: [String: CameraPipeline] = [:]
    private let onDecodedJpeg: DecodedJpegHandler
    private let onRequestKeyframe: KeyframeRequestHandler?
    private let encodeParamsProvider: EncodeParamsProvider?

    init(
        onDecodedJpeg: @escaping DecodedJpegHandler,
        onRequestKeyframe: KeyframeRequestHandler? = nil,
        encodeParamsProvider: EncodeParamsProvider? = nil
    ) {
        self.onDecodedJpeg = onDecodedJpeg
        self.onRequestKeyframe = onRequestKeyframe
        self.encodeParamsProvider = encodeParamsProvider
    }

    func decodeAnnexB(camera: String, annexB: Data, tsMs: UInt64) {
        let isPriority = Self.containsParameterSetOrIrap(annexB)
        backlogLock.lock()
        let pending = pendingByCamera[camera] ?? 0
        if pending >= maxEmergencyBacklog && !isPriority {
            backlogLock.unlock()
            queue.async { [weak self] in
                guard let self, let pipe = self.pipelines[camera] else { return }
                pipe.needsKeyframe = true
                self.requestKeyframeIfNeeded(for: pipe)
            }
            return
        }
        pendingByCamera[camera] = pending + 1
        backlogLock.unlock()

        queue.async { [weak self] in
            guard let self else { return }
            defer {
                self.backlogLock.lock()
                self.pendingByCamera[camera] = max(0, (self.pendingByCamera[camera] ?? 1) - 1)
                self.backlogLock.unlock()
            }
            self.processAccessUnit(camera: camera, annexB: annexB, tsMs: tsMs)
        }
    }

    /// Invalidates active `VTDecompressionSession`s (e.g. after macOS sleep/wake) while
    /// preserving cached VPS/SPS/PPS so decoding resumes cleanly on the next IRAP keyframe.
    func invalidateSessions() {
        queue.async { [weak self] in
            guard let self else { return }
            for (_, pipe) in self.pipelines {
                if let s = pipe.session {
                    VTDecompressionSessionInvalidate(s)
                    pipe.session = nil
                }
                pipe.needsKeyframe = true
                pipe.lastKeyframeRequestAt = 0
                self.requestKeyframeIfNeeded(for: pipe)
            }
        }
    }

    func reset() {
        queue.async { [weak self] in
            guard let self else { return }
            for (_, pipe) in self.pipelines {
                if let s = pipe.session {
                    VTDecompressionSessionInvalidate(s)
                }
            }
            self.pipelines.removeAll()
        }
    }

    private func requestKeyframeIfNeeded(for pipe: CameraPipeline) {
        let now = CFAbsoluteTimeGetCurrent()
        guard now - pipe.lastKeyframeRequestAt >= keyframeRequestInterval else { return }
        pipe.lastKeyframeRequestAt = now
        onRequestKeyframe?(pipe.camera)
    }

    private func processAccessUnit(camera: String, annexB: Data, tsMs: UInt64) {
        let nalus = splitAnnexBNalus(annexB)
        guard !nalus.isEmpty else { return }

        let pipe = pipelines[camera] ?? {
            let p = CameraPipeline(camera: camera)
            pipelines[camera] = p
            return p
        }()

        var paramsChanged = false
        var hasIrap = false
        var vclNalus: [Data] = []
        var nalDesc: [String] = []
        vclNalus.reserveCapacity(nalus.count)
        nalDesc.reserveCapacity(nalus.count)

        for nalu in nalus {
            guard nalu.count >= 2 else { continue }
            let nalType = (nalu[0] >> 1) & 0x3F
            nalDesc.append("\(nalType):\(nalu.count)B")
            switch nalType {
            case 32: // VPS
                let clean = trimTrailingZeroBytes(nalu)
                if pipe.vps != clean {
                    pipe.vps = clean
                    paramsChanged = true
                }
            case 33: // SPS
                let clean = trimTrailingZeroBytes(nalu)
                if pipe.sps != clean {
                    pipe.sps = clean
                    paramsChanged = true
                }
            case 34: // PPS
                let clean = trimTrailingZeroBytes(nalu)
                if pipe.pps != clean {
                    pipe.pps = clean
                    paramsChanged = true
                }
            case 0..<32: // VCL slice NALUs only
                if (16...23).contains(nalType) {
                    hasIrap = true
                }
                vclNalus.append(nalu)
            default:
                continue
            }
        }

        pipe.diagInAu += 1
        pipe.lastNalSummary = nalDesc.joined(separator: ",")
        let diagNow = CFAbsoluteTimeGetCurrent()
        if pipe.diagInAu == 1 || diagNow - pipe.lastDiagLogAt >= 5.0 {
            pipe.lastDiagLogAt = diagNow
            logger.info("[VT-diag] \(camera, privacy: .public): in_au=\(pipe.diagInAu) decoded_ok=\(pipe.diagDecodedOk) jpeg_out=\(pipe.diagJpegOut) err_12909=\(pipe.diagErrBadData) err_17694=\(pipe.diagErrRefMissing) err_sess=\(pipe.diagErrSession) needs_kf=\(pipe.needsKeyframe) last_nals=[\(pipe.lastNalSummary, privacy: .public)]")
        }

        if paramsChanged || (pipe.session == nil && hasIrap) {
            if let vps = pipe.vps, let sps = pipe.sps, let pps = pipe.pps {
                configureSession(for: pipe, vps: vps, sps: sps, pps: pps)
            }
        }

        guard !vclNalus.isEmpty else { return }

        if pipe.needsKeyframe {
            if hasIrap {
                if pipe.session == nil, let vps = pipe.vps, let sps = pipe.sps, let pps = pipe.pps {
                    configureSession(for: pipe, vps: vps, sps: sps, pps: pps)
                }
                guard pipe.session != nil else {
                    requestKeyframeIfNeeded(for: pipe)
                    return
                }
                pipe.needsKeyframe = false
            } else {
                requestKeyframeIfNeeded(for: pipe)
                return
            }
        }

        guard let session = pipe.session, let fmt = pipe.formatDescription else {
            requestKeyframeIfNeeded(for: pipe)
            return
        }

        var hvccSize = 0
        for nalu in vclNalus { hvccSize += 4 + nalu.count }
        var hvcc = Data(capacity: hvccSize)
        for nalu in vclNalus {
            var beLen = UInt32(nalu.count).bigEndian
            withUnsafeBytes(of: &beLen) { hvcc.append(contentsOf: $0) }
            hvcc.append(nalu)
        }

        var blockBuffer: CMBlockBuffer?
        let statusAlloc = CMBlockBufferCreateWithMemoryBlock(
            allocator: kCFAllocatorDefault,
            memoryBlock: nil,
            blockLength: hvcc.count,
            blockAllocator: kCFAllocatorDefault,
            customBlockSource: nil,
            offsetToData: 0,
            dataLength: hvcc.count,
            flags: 0,
            blockBufferOut: &blockBuffer
        )
        guard statusAlloc == kCMBlockBufferNoErr, let block = blockBuffer else { return }

        let statusReplace = hvcc.withUnsafeBytes { rawBuf -> OSStatus in
            guard let base = rawBuf.baseAddress else { return -1 }
            return CMBlockBufferReplaceDataBytes(
                with: base,
                blockBuffer: block,
                offsetIntoDestination: 0,
                dataLength: hvcc.count
            )
        }
        guard statusReplace == kCMBlockBufferNoErr else { return }

        var sampleBuffer: CMSampleBuffer?
        var sampleSize = hvcc.count
        var timing = CMSampleTimingInfo(
            duration: CMTime.invalid,
            presentationTimeStamp: CMTime(value: Int64(tsMs), timescale: 1000),
            decodeTimeStamp: CMTime.invalid
        )
        let statusSample = CMSampleBufferCreateReady(
            allocator: kCFAllocatorDefault,
            dataBuffer: block,
            formatDescription: fmt,
            sampleCount: 1,
            sampleTimingEntryCount: 1,
            sampleTimingArray: &timing,
            sampleSizeEntryCount: 1,
            sampleSizeArray: &sampleSize,
            sampleBufferOut: &sampleBuffer
        )
        guard statusSample == noErr, let sbuf = sampleBuffer else { return }

        var infoFlags = VTDecodeInfoFlags()
        let decodeStatus = VTDecompressionSessionDecodeFrame(
            session,
            sampleBuffer: sbuf,
            flags: [._EnableAsynchronousDecompression],
            infoFlagsOut: &infoFlags
        ) { [weak self] status, _, imageBuffer, _, _ in
            guard let self else { return }
            if status != noErr {
                self.handleDecodeError(status, camera: camera, phase: "async")
                return
            }
            guard let pixelBuffer = imageBuffer else { return }
            self.queue.async { [weak self] in
                self?.pipelines[camera]?.diagDecodedOk += 1
            }
            self.handleDecodedPixelBuffer(pixelBuffer, pipe: pipe, tsMs: tsMs)
        }

        if decodeStatus != noErr {
            handleDecodeError(decodeStatus, camera: camera, phase: "sync")
        }
    }

    private func handleDecodeError(_ status: OSStatus, camera: String, phase: String) {
        let fatalSessionErr =
            status == kVTInvalidSessionErr
            || status == kVTVideoDecoderMalfunctionErr
            || status == kVTParameterErr

        queue.async { [weak self] in
            guard let self, let pipe = self.pipelines[camera] else { return }
            if status == kVTVideoDecoderBadDataErr {
                pipe.diagErrBadData += 1
            } else if status == -17694 {
                pipe.diagErrRefMissing += 1
            } else if fatalSessionErr {
                pipe.diagErrSession += 1
            }
            let now = CFAbsoluteTimeGetCurrent()
            if status != pipe.lastLoggedError || now - pipe.lastErrorLogAt >= 2.0 {
                let extra = pipe.suppressedErrors > 0 ? " (suppressed=\(pipe.suppressedErrors))" : ""
                self.logger.error("VTDecompressionSession \(phase, privacy: .public) decode error on \(camera, privacy: .public): \(status)\(extra, privacy: .public) nals=[\(pipe.lastNalSummary, privacy: .public)]")
                pipe.lastLoggedError = status
                pipe.lastErrorLogAt = now
                pipe.suppressedErrors = 0
            } else {
                pipe.suppressedErrors += 1
            }

            if fatalSessionErr {
                if let old = pipe.session {
                    VTDecompressionSessionInvalidate(old)
                    pipe.session = nil
                }
                pipe.needsKeyframe = true
                pipe.lastKeyframeRequestAt = 0
                self.requestKeyframeIfNeeded(for: pipe)
            } else {
                pipe.needsKeyframe = true
                self.requestKeyframeIfNeeded(for: pipe)
            }
        }
    }

    private func trimTrailingZeroBytes(_ data: Data) -> Data {
        var end = data.endIndex
        let minEnd = data.index(data.startIndex, offsetBy: min(2, data.count))
        while end > minEnd && data[data.index(before: end)] == 0 {
            end = data.index(before: end)
        }
        return end == data.endIndex ? data : Data(data[data.startIndex..<end])
    }

    private func handleDecodedPixelBuffer(_ pixelBuffer: CVImageBuffer, pipe: CameraPipeline, tsMs: UInt64) {
        let params = encodeParamsProvider?() ?? (jpegQuality: 0.90, targetFps: 30)
        let clampedFps = max(10, min(60, params.targetFps))
        let clampedQuality = max(0.60, min(0.98, params.jpegQuality))
        // Subtract a 6 ms jitter margin so a 60 fps incoming H.265 stream hits exact ~30 fps
        // (every 2nd frame = 33.3 ms ± jitter) instead of slipping to 20 fps.
        let minInterval: CFAbsoluteTime = clampedFps >= 55 ? 0 : max(0, (1.0 / Double(clampedFps)) - 0.006)
        guard pipe.tryBeginEncode(minInterval: minInterval) else { return }

        nonisolated(unsafe) let buffer = pixelBuffer
        pipe.encodeQueue.async { [weak self] in
            defer { pipe.endEncode() }
            guard let self else { return }
            autoreleasepool {
                let width = UInt32(CVPixelBufferGetWidth(buffer))
                let height = UInt32(CVPixelBufferGetHeight(buffer))
                let ciImage = CIImage(cvPixelBuffer: buffer)
                let options: [CIImageRepresentationOption: Any] = [
                    kCGImageDestinationLossyCompressionQuality as CIImageRepresentationOption: clampedQuality,
                ]
                guard let jpeg = pipe.ciContext.jpegRepresentation(of: ciImage, colorSpace: self.colorSpace, options: options) else {
                    return
                }
                self.queue.async { [weak self] in
                    self?.pipelines[pipe.camera]?.diagJpegOut += 1
                }
                self.onDecodedJpeg(pipe.camera, jpeg, width, height, tsMs)
            }
        }
    }

    private func configureSession(for pipe: CameraPipeline, vps: Data, sps: Data, pps: Data) {
        var fmtDesc: CMVideoFormatDescription?
        let status: OSStatus = vps.withUnsafeBytes { vpsRaw in
            sps.withUnsafeBytes { spsRaw in
                pps.withUnsafeBytes { ppsRaw in
                    guard
                        let vpsBase = vpsRaw.bindMemory(to: UInt8.self).baseAddress,
                        let spsBase = spsRaw.bindMemory(to: UInt8.self).baseAddress,
                        let ppsBase = ppsRaw.bindMemory(to: UInt8.self).baseAddress
                    else { return -1 }
                    let pointers: [UnsafePointer<UInt8>] = [vpsBase, spsBase, ppsBase]
                    let sizes: [Int] = [vps.count, sps.count, pps.count]
                    return CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                        allocator: kCFAllocatorDefault,
                        parameterSetCount: 3,
                        parameterSetPointers: pointers,
                        parameterSetSizes: sizes,
                        nalUnitHeaderLength: 4,
                        extensions: nil,
                        formatDescriptionOut: &fmtDesc
                    )
                }
            }
        }
        guard status == noErr, let desc = fmtDesc else {
            logger.error("Failed to create HEVC format description on \(pipe.camera, privacy: .public): \(status)")
            return
        }

        if let old = pipe.session {
            VTDecompressionSessionInvalidate(old)
            pipe.session = nil
        }

        let decoderSpec: [CFString: Any] = [
            kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder: kCFBooleanTrue as Any,
        ]
        let attrs: [CFString: Any] = [
            kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary,
        ]
        var sessionOut: VTDecompressionSession?
        let createStatus = VTDecompressionSessionCreate(
            allocator: kCFAllocatorDefault,
            formatDescription: desc,
            decoderSpecification: decoderSpec as CFDictionary,
            imageBufferAttributes: attrs as CFDictionary,
            outputCallback: nil,
            decompressionSessionOut: &sessionOut
        )
        guard createStatus == noErr, let created = sessionOut else {
            logger.error("Failed to create VTDecompressionSession on \(pipe.camera, privacy: .public): \(createStatus)")
            return
        }

        VTSessionSetProperty(created, key: kVTDecompressionPropertyKey_RealTime, value: kCFBooleanTrue)
        pipe.formatDescription = desc
        pipe.session = created
        pipe.needsKeyframe = true
        logger.info("Configured Apple Silicon VideoToolbox HEVC decoder (NV12) for camera \(pipe.camera, privacy: .public)")
    }

    private static func containsParameterSetOrIrap(_ data: Data) -> Bool {
        data.withUnsafeBytes { raw in
            guard let ptr = raw.bindMemory(to: UInt8.self).baseAddress else { return false }
            let count = raw.count
            var i = 0
            while i + 4 < count {
                if ptr[i] == 0 && ptr[i + 1] == 0 {
                    var bodyIdx = -1
                    if ptr[i + 2] == 1 {
                        bodyIdx = i + 3
                        i += 3
                    } else if ptr[i + 2] == 0 && ptr[i + 3] == 1 {
                        bodyIdx = i + 4
                        i += 4
                    } else {
                        i += 1
                        continue
                    }
                    if bodyIdx < count {
                        let nalType = (ptr[bodyIdx] >> 1) & 0x3F
                        if nalType == 32 || nalType == 33 || nalType == 34 || (16...23).contains(nalType) {
                            return true
                        }
                    }
                    continue
                }
                i += 1
            }
            return false
        }
    }

    private func splitAnnexBNalus(_ data: Data) -> [Data] {
        let bytes = [UInt8](data)
        let count = bytes.count
        guard count >= 4 else { return [] }

        var offsets: [(start: Int, scLen: Int)] = []
        var i = 0
        while i + 3 < count {
            if bytes[i] == 0 && bytes[i + 1] == 0 {
                if bytes[i + 2] == 1 {
                    offsets.append((i, 3))
                    i += 3
                    continue
                } else if i + 3 < count && bytes[i + 2] == 0 && bytes[i + 3] == 1 {
                    offsets.append((i, 4))
                    i += 4
                    continue
                }
            }
            i += 1
        }
        guard !offsets.isEmpty else { return [] }

        var nalus: [Data] = []
        nalus.reserveCapacity(offsets.count)
        for idx in 0..<offsets.count {
            let bodyStart = offsets[idx].start + offsets[idx].scLen
            let bodyEnd = (idx + 1 < offsets.count) ? offsets[idx + 1].start : count
            if bodyEnd > bodyStart {
                nalus.append(Data(bytes[bodyStart..<bodyEnd]))
            }
        }
        return nalus
    }
}
