import Darwin
import Foundation
import os.log

/// Manages the bundled portable Node.js process running the real DeepSeek Harness
/// (`0.2.2-rc.5-macos` with both `beni-companion` and `beni-dev` presets).
/// Guarantees clean `SIGTERM -> SIGKILL` lifecycle management with zero orphan processes.
final class MacEmbeddedDshRuntime: @unchecked Sendable {
    struct LaunchConfig: Sendable {
        let nodeBinaryUrl: URL
        let bootScriptUrl: URL
        let dshHomeDir: URL
        let soulPath: String
        let env: MacBeniDaemonBridge.DshEnv
    }

    private let logger = Logger(subsystem: "com.soarlab.ohmybeni.macos", category: "EmbeddedDSH")
    private let lock = NSLock()
    private var process: Process?
    private var stdoutPipe: Pipe?
    private var stderrPipe: Pipe?
    private var lastConfig: LaunchConfig?
    private var isShuttingDown = false

    var isRunning: Bool {
        lock.lock()
        defer { lock.unlock() }
        return process?.isRunning ?? false
    }

    func start(config: LaunchConfig) {
        lock.lock()
        if isShuttingDown {
            lock.unlock()
            return
        }
        lastConfig = config
        if let existing = process, existing.isRunning {
            lock.unlock()
            return
        }
        lock.unlock()

        launchLocked(config: config)
    }

    func restart() {
        lock.lock()
        let cfg = lastConfig
        let shuttingDown = isShuttingDown
        lock.unlock()

        guard !shuttingDown, let cfg else { return }
        logger.info("Restarting bundled Node DSH runtime...")
        stopProcessOnly()
        launchLocked(config: cfg)
    }

    /// Synchronously stops the child Node DSH process (`SIGTERM` -> brief wait -> `SIGKILL`).
    /// Safe to invoke from `applicationWillTerminate` and `SIGINT`/`SIGTERM` handlers.
    func stop() {
        lock.lock()
        isShuttingDown = true
        lock.unlock()
        stopProcessOnly()
    }

    private func launchLocked(config: LaunchConfig) {
        guard FileManager.default.isExecutableFile(atPath: config.nodeBinaryUrl.path) else {
            logger.error("Bundled portable Node binary missing or not executable: \(config.nodeBinaryUrl.path, privacy: .public)")
            return
        }
        guard FileManager.default.fileExists(atPath: config.bootScriptUrl.path) else {
            logger.error("Embedded DSH boot script missing: \(config.bootScriptUrl.path, privacy: .public)")
            return
        }

        let workspaceDir = config.dshHomeDir.appendingPathComponent("workspace", isDirectory: true)
        try? FileManager.default.createDirectory(at: workspaceDir, withIntermediateDirectories: true)

        let proc = Process()
        proc.executableURL = config.nodeBinaryUrl
        proc.arguments = [config.bootScriptUrl.path]
        proc.currentDirectoryURL = workspaceDir

        // Build clean environment inheriting essential POSIX variables + DSH config
        var envVars: [String: String] = [:]
        let inherited = ProcessInfo.processInfo.environment
        for key in ["PATH", "LANG", "LC_ALL", "LC_CTYPE", "TMPDIR", "USER", "LOGNAME"] {
            if let val = inherited[key] {
                envVars[key] = val
            }
        }
        envVars["HOME"] = config.dshHomeDir.path
        envVars["DSH_HOME"] = config.dshHomeDir.path
        envVars["OHMYBENI_UDS_PATH"] = config.env.uds_path
        envVars["OHMYBENI_DAEMON_URL"] = config.env.http_url
        envVars["OHMYBENI_CONSOLE_TOKEN"] = config.env.console_token
        envVars["OHMYBENI_CONSOLE_PORT"] = "0"
        envVars["OHMYBENI_OMNI_BRIDGE_TOKEN"] = config.env.omni_bridge_token
        envVars["BENI_SOUL_PATH"] = config.soulPath
        envVars["OHMYBENI_DSH_VERSION"] = "0.2.2-rc.5-macos"
        envVars["OHMYBENI_DSH_INCLUDE_DEV"] = "1"
        envVars["NODE_NO_WARNINGS"] = "1"

        if let apiKey = MacKeychainStore.readDeepSeekApiKey(), !apiKey.isEmpty {
            envVars["DEEPSEEK_API_KEY"] = apiKey
        }
        proc.environment = envVars

        let outPipe = Pipe()
        let errPipe = Pipe()
        proc.standardOutput = outPipe
        proc.standardError = errPipe

        let log = self.logger
        outPipe.fileHandleForReading.readabilityHandler = { handle in
            let data = handle.availableData
            guard !data.isEmpty, let line = String(data: data, encoding: .utf8) else { return }
            let trimmed = line.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty {
                log.info("[DSH] \(trimmed, privacy: .public)")
            }
        }
        errPipe.fileHandleForReading.readabilityHandler = { handle in
            let data = handle.availableData
            guard !data.isEmpty, let line = String(data: data, encoding: .utf8) else { return }
            let trimmed = line.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty {
                log.warning("[DSH stderr] \(trimmed, privacy: .public)")
            }
        }

        proc.terminationHandler = { [weak self] terminated in
            outPipe.fileHandleForReading.readabilityHandler = nil
            errPipe.fileHandleForReading.readabilityHandler = nil
            log.notice("Bundled Node DSH exited with status \(terminated.terminationStatus) (reason \(terminated.terminationReason.rawValue))")
            guard let self else { return }
            self.lock.lock()
            if self.process === terminated {
                self.process = nil
                self.stdoutPipe = nil
                self.stderrPipe = nil
            }
            self.lock.unlock()
        }

        do {
            try proc.run()
            lock.lock()
            self.process = proc
            self.stdoutPipe = outPipe
            self.stderrPipe = errPipe
            lock.unlock()
            logger.info("Started bundled Node DSH (pid=\(proc.processIdentifier)) with OHMYBENI_DSH_VERSION=0.2.2-rc.5-macos")
        } catch {
            outPipe.fileHandleForReading.readabilityHandler = nil
            errPipe.fileHandleForReading.readabilityHandler = nil
            logger.error("Failed to launch bundled Node DSH: \(error.localizedDescription, privacy: .public)")
        }
    }

    private func stopProcessOnly() {
        lock.lock()
        let proc = process
        let outPipe = stdoutPipe
        let errPipe = stderrPipe
        process = nil
        stdoutPipe = nil
        stderrPipe = nil
        lock.unlock()

        outPipe?.fileHandleForReading.readabilityHandler = nil
        errPipe?.fileHandleForReading.readabilityHandler = nil

        guard let proc else { return }
        let pid = proc.processIdentifier
        guard pid > 0 else { return }

        if proc.isRunning {
            logger.info("Sending SIGTERM to bundled Node DSH (pid=\(pid))...")
            kill(pid, SIGTERM)

            let deadline = Date().addingTimeInterval(1.2)
            while proc.isRunning && Date() < deadline {
                usleep(25_000)
            }

            if proc.isRunning {
                logger.warning("Bundled Node DSH (pid=\(pid)) did not exit on SIGTERM; escalating to SIGKILL")
                kill(pid, SIGKILL)
                let killDeadline = Date().addingTimeInterval(0.4)
                while proc.isRunning && Date() < killDeadline {
                    usleep(15_000)
                }
            }
        }

        // Reap process cleanly to avoid zombie or orphan survival
        var status: Int32 = 0
        _ = waitpid(pid, &status, WNOHANG)
    }
}
