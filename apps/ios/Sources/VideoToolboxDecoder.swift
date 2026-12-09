import CoreImage
import CoreMedia
import CoreVideo
import Foundation
import VideoToolbox
import os.log

/// Hardware-accelerated HEVC (H.265) Annex-B decoder powered by Apple VideoToolbox.
/// Parses Annex-B VPS/SPS/PPS NALUs per camera (`main` / `stereo`), decodes via
/// `VTDecompressionSession` to native hardware NV12 (`420v`), converts `CVImageBuffer`
/// to JPEG on a bounded GPU-backed `CIContext` queue inside `autoreleasepool`, and feeds
/// frames directly back into Rust `VideoDecoderHub`.
///
/// Key HEVC stability guarantees:
/// - Never drops individual P-frames mid-GOP (dropping even 1 P-frame corrupts all subsequent
///   inter-predicted frames in the GOP and triggers `-12909`/`-17694` cascades).
/// - Never tears down `VTDecompressionSession` on bitstream reference errors (`-12909`/`-17694`);
///   instead pauses orphaned P-frames, triggers an immediate throttled RTCP PLI keyframe request,
///   and resumes cleanly on the next IRAP (`16...23`).
/// - Recreates `VTDecompressionSession` strictly on parameter changes or genuine session errors
///   (`-12903` `kVTInvalidSessionErr` / `-12911` `kVTVideoDecoderMalfunctionErr` / lifecycle reset),
///   strictly waiting for an IRAP keyframe before feeding a fresh empty DPB.
final class VideoToolboxDecoder: @unchecked Sendable {
    typealias DecodedJpegHandler = @Sendable (_ camera: String, _ jpeg: Data, _ width: UInt32, _ height: UInt32, _ tsMs: UInt64) -> Void
    typealias KeyframeRequestHandler = @Sendable (_ camera: String) -> Void
    typealias EncodeParamsProvider = @Sendable () -> (jpegQuality: CGFloat, targetFps: Int)

    private struct UncheckedSendable<T>: @unchecked Sendable {
        let value: T
    }

    private final class CameraPipeline {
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

        init(camera: String) {
            self.camera = camera
            self.encodeQueue = DispatchQueue(
                label: "com.soarlab.ohmybeni.videotoolbox.jpeg.\(camera)",
                qos: .userInitiated
            )
            self.ciContext = CIContext(options: [
                .useSoftwareRenderer: false,
                .cacheIntermediates: false,
            ])
        }

        deinit {
            if let s = session {
                VTDecompressionSessionInvalidate(s)
            }
        }
    }

    private let logger = Logger(subsystem: "com.soarlab.ohmybeni", category: "VideoToolbox")
    private let queue = DispatchQueue(label: "com.soarlab.ohmybeni.videotoolbox.decode", qos: .userInteractive)
    private let colorSpace = CGColorSpaceCreateDeviceRGB()
    private let maxEmergencyBacklog = 120
    private let keyframeRequestInterval: CFAbsoluteTime = 1.2
    private var pipelines: [String: CameraPipeline] = [:]
    private let stateLock = NSLock()
    private var lastJpegSentAt: [String: CFAbsoluteTime] = [:]
    private var pendingQueuedAUs: [String: Int] = [:]
    private var encodingCameras: Set<String> = []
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
        // Never drop isolated P-frames under normal 60fps load; only engage an emergency
        // OOM fuse if >2s of unconsumed AUs back up, cleanly switching to IRAP resync.
        stateLock.lock()
        let queued = pendingQueuedAUs[camera] ?? 0
        if queued >= maxEmergencyBacklog && !Self.containsParameterSetOrIrap(annexB) {
            stateLock.unlock()
            queue.async { [weak self] in
                guard let self, let pipe = self.pipelines[camera] else { return }
                pipe.needsKeyframe = true
                self.requestKeyframeIfNeeded(for: pipe)
            }
            return
        }
        pendingQueuedAUs[camera] = queued + 1
        stateLock.unlock()

        queue.async { [weak self] in
            guard let self else { return }
            defer {
                self.stateLock.lock()
                let cur = self.pendingQueuedAUs[camera] ?? 1
                self.pendingQueuedAUs[camera] = max(0, cur - 1)
                self.stateLock.unlock()
            }
            self.processAccessUnit(camera: camera, annexB: annexB, tsMs: tsMs)
        }
    }

    /// Invalidate active hardware decompression sessions (e.g. on iOS background/foreground or memory warning)
    /// while preserving cached VPS/SPS/PPS so the next IRAP keyframe seamlessly rebuilds a fresh session.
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
            self.stateLock.lock()
            self.lastJpegSentAt.removeAll()
            self.pendingQueuedAUs.removeAll()
            self.encodingCameras.removeAll()
            self.stateLock.unlock()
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
            // HEVC NAL unit type is bits [6:1] of byte 0: `(nalu[0] >> 1) & 0x3F`
            // VCL NAL units are strictly 0...31; non-VCL (32...63) include VPS/SPS/PPS/AUD/EOS/EOB/FD/SEI.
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
                // Skip non-VCL NALUs (AUD 35, EOS 36, EOB 37, FD 38, SEI 39/40, etc.)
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

        // If the session was invalidated or lost a reference frame, strictly wait for a real
        // IRAP keyframe while actively pulling PLI — never feed orphaned P-frames into an empty DPB.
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

        // Convert Annex-B VCL NALUs into HVCC 4-byte big-endian length-prefixed buffer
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
            self.enqueueDecodedPixelBuffer(pixelBuffer, pipe: pipe, camera: camera, tsMs: tsMs)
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
                // Genuine hardware session invalidation (e.g. background/foreground -12903): tear down
                // and rebuild cleanly on the next IRAP keyframe.
                if let old = pipe.session {
                    VTDecompressionSessionInvalidate(old)
                    pipe.session = nil
                }
                pipe.needsKeyframe = true
                pipe.lastKeyframeRequestAt = 0
                self.requestKeyframeIfNeeded(for: pipe)
            } else {
                // Bitstream reference errors (-12909 BadData / -17694 ReferenceMissing): keep the
                // healthy session alive, skip orphaned P-frames until the next IRAP, and request PLI.
                pipe.needsKeyframe = true
                self.requestKeyframeIfNeeded(for: pipe)
            }
        }
    }

    /// Release VideoToolbox's internal callback thread in <0.1ms and hold at most 1 CVPixelBuffer
    /// per camera on its dedicated `encodeQueue` so IOSurface pools never starve under 60fps load.
    private func enqueueDecodedPixelBuffer(_ pixelBuffer: CVImageBuffer, pipe: CameraPipeline, camera: String, tsMs: UInt64) {
        let params = encodeParamsProvider?() ?? (jpegQuality: 0.90, targetFps: 30)
        let clampedFps = max(10, min(60, params.targetFps))
        let clampedQuality = max(0.60, min(0.98, params.jpegQuality))
        let minInterval: CFAbsoluteTime = clampedFps >= 55 ? 0 : max(0, (1.0 / Double(clampedFps)) - 0.006)

        let now = CFAbsoluteTimeGetCurrent()
        stateLock.lock()
        let lastSent = lastJpegSentAt[camera] ?? 0
        guard (minInterval == 0 || now - lastSent >= minInterval), !encodingCameras.contains(camera) else {
            stateLock.unlock()
            return
        }
        lastJpegSentAt[camera] = now
        encodingCameras.insert(camera)
        stateLock.unlock()

        let wrapped = UncheckedSendable(value: pixelBuffer)
        let ciCtx = UncheckedSendable(value: pipe.ciContext)
        pipe.encodeQueue.async { [weak self] in
            guard let self else { return }
            defer {
                self.stateLock.lock()
                self.encodingCameras.remove(camera)
                self.stateLock.unlock()
            }
            autoreleasepool {
                let pb = wrapped.value
                let width = UInt32(CVPixelBufferGetWidth(pb))
                let height = UInt32(CVPixelBufferGetHeight(pb))
                let ciImage = CIImage(cvPixelBuffer: pb)
                let options: [CIImageRepresentationOption: Any] = [
                    kCGImageDestinationLossyCompressionQuality as CIImageRepresentationOption: clampedQuality,
                ]
                guard let jpeg = ciCtx.value.jpegRepresentation(of: ciImage, colorSpace: self.colorSpace, options: options) else {
                    return
                }
                self.queue.async { [weak self] in
                    self?.pipelines[camera]?.diagJpegOut += 1
                }
                self.onDecodedJpeg(camera, jpeg, width, height, tsMs)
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

        // Native Apple Silicon hardware HEVC output (NV12 420v): ~2.7x lower IOSurface memory bandwidth than 32BGRA.
        let attrs: [CFString: Any] = [
            kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary,
        ]
        var sessionOut: VTDecompressionSession?
        let createStatus = VTDecompressionSessionCreate(
            allocator: kCFAllocatorDefault,
            formatDescription: desc,
            decoderSpecification: nil,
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
        logger.info("Configured VideoToolbox HEVC decoder (NV12) for camera \(pipe.camera, privacy: .public)")
    }

    private func trimTrailingZeroBytes(_ data: Data) -> Data {
        var end = data.endIndex
        let minEnd = data.index(data.startIndex, offsetBy: min(2, data.count))
        while end > minEnd && data[data.index(before: end)] == 0 {
            end = data.index(before: end)
        }
        return end == data.endIndex ? data : Data(data[data.startIndex..<end])
    }

    private static func containsParameterSetOrIrap(_ data: Data) -> Bool {
        data.withUnsafeBytes { raw in
            guard let ptr = raw.bindMemory(to: UInt8.self).baseAddress else { return false }
            let count = raw.count
            var i = 0
            while i + 4 < count {
                if ptr[i] == 0 && ptr[i + 1] == 0 {
                    let nalIdx: Int
                    if ptr[i + 2] == 1 {
                        nalIdx = i + 3
                    } else if ptr[i + 2] == 0 && ptr[i + 3] == 1 {
                        nalIdx = i + 4
                    } else {
                        i += 1
                        continue
                    }
                    if nalIdx < count {
                        let nalType = (ptr[nalIdx] >> 1) & 0x3F
                        if (16...23).contains(nalType) || (32...34).contains(nalType) {
                            return true
                        }
                    }
                    i = nalIdx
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
