import Foundation
import NodeMobile
import os.log

/// Runs the real stripped-down DeepSeek Harness (`@deepseek-ai/cordis` + `@deepseek-ai/dsh-*` 0.2.2-rc.5
/// + `@ohmybeni/clawspine-beni`) inside the iOS app process using `NodeMobile.xcframework` (`--jitless`).
final class EmbeddedDshRuntime: @unchecked Sendable {
    private let logger = Logger(subsystem: "com.soarlab.ohmybeni", category: "EmbeddedDSH")
    private var started = false
    private let lock = NSLock()

    func startIfNeeded(
        bootScriptUrl: URL,
        dshHomeDir: URL,
        soulPath: String,
        env: BeniDaemonBridge.DshEnv
    ) {
        lock.lock()
        guard !started else {
            lock.unlock()
            return
        }
        started = true
        lock.unlock()

        try? FileManager.default.createDirectory(at: dshHomeDir, withIntermediateDirectories: true)

        // Populate POSIX env vars visible to Node's `process.env`
        setenv("DSH_HOME", dshHomeDir.path, 1)
        setenv("OHMYBENI_UDS_PATH", env.uds_path, 1)
        setenv("OHMYBENI_DAEMON_URL", env.http_url, 1)
        setenv("OHMYBENI_CONSOLE_TOKEN", env.console_token, 1)
        setenv("OHMYBENI_CONSOLE_PORT", "0", 1)
        setenv("OHMYBENI_OMNI_BRIDGE_TOKEN", env.omni_bridge_token, 1)
        setenv("BENI_SOUL_PATH", soulPath, 1)
        setenv("NODE_NO_WARNINGS", "1", 1)
        setenv("HOME", dshHomeDir.path, 1)

        if let apiKey = KeychainStore.readDeepSeekApiKey(), !apiKey.isEmpty {
            setenv("DEEPSEEK_API_KEY", apiKey, 1)
        }

        let scriptPath = bootScriptUrl.path
        let logger = self.logger

        let thread = Thread {
            logger.info("Starting NodeMobile (--jitless) with \(scriptPath, privacy: .public)")
            let args = ["node", "--jitless", scriptPath]
            let cStrings = args.map { strdup($0) }
            defer { cStrings.forEach { free($0) } }

            var argv: [UnsafeMutablePointer<CChar>?] = cStrings
            argv.append(nil)

            let exitCode = argv.withUnsafeMutableBufferPointer { buf in
                node_start(Int32(args.count), buf.baseAddress)
            }
            logger.notice("NodeMobile event loop exited with code \(exitCode)")
        }
        thread.name = "com.soarlab.ohmybeni.nodemobile"
        thread.qualityOfService = .userInitiated
        // V8 `--jitless` interpreter frames need a generous native stack on iOS (default secondary thread is only 512 KB!)
        thread.stackSize = 8 * 1024 * 1024
        thread.start()
    }
}
